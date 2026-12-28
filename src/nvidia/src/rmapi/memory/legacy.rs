//! 621.01 parameterless allocation and context-DMA packet conversion.
//! The public client, the allocation parent and the first constructor
//! argument can name three different objects.
use super::{objects::Owner, put, word};
use crate::gpu::ProbedIdentity;
use crate::rmapi::{allocation, rm_class, RmServer};
use nv_win_abi::{
    wddm::{esc_id, RmAllocContextDma2, RmAllocObject, RmBindContextDma},
    NvStatus, Wire,
};

pub mod context;
use context::worker::{self, Backing, Progress};
pub mod virtual_memory;

pub enum Request<'a> {
    Allocate {
        client: u32,
        parent: u32,
        handle: &'a mut u32,
        class: u32,
        parameters: &'a mut [u8],
    },
    Control {
        client: u32,
        object: u32,
        command: u32,
        parameters: &'a mut [u8],
    },
}

// 1403D5380 and 1403D5310. A failed class lookup still permits fallback.
fn property(
    client: u32,
    handle: u32,
    selector: u32,
    send: &mut impl FnMut(Request<'_>) -> NvStatus,
) -> Result<u32, NvStatus> {
    let mut p = [0; 16];
    put(&mut p, 0, handle);
    put(&mut p, 4, selector);
    let st = send(Request::Control {
        client,
        object: client,
        command: 0xd02,
        parameters: &mut p,
    });
    if st == NvStatus::OK {
        Ok(word(&p, 8))
    } else {
        Err(st)
    }
}

fn context(p: &mut RmAllocContextDma2, mut send: impl FnMut(Request<'_>) -> NvStatus) -> NvStatus {
    let client = p.h_client;
    let parent = match property(client, p.h_memory, 1, &mut send) {
        Ok(parent) => parent,
        Err(st) => return st,
    };
    let mut params = [0; 32];
    let (class, length, at) = if property(client, p.h_memory, 2, &mut send) == Ok(0x70) {
        (0x70, 24, 0)
    } else {
        put(&mut params, 0, p.h_sub_device);
        put(&mut params, 4, p.flags);
        put(&mut params, 8, p.h_memory);
        (p.h_class, 32, 16)
    };
    params[at..at + 8].copy_from_slice(&p.offset.to_le_bytes());
    params[at + 8..at + 16].copy_from_slice(&p.limit.to_le_bytes());
    send(Request::Allocate {
        client,
        parent,
        handle: &mut p.h_object_new,
        class,
        parameters: &mut params[..length],
    })
}

/// 14015C360, 14015C480 and 14015C4C0. Transport and embedded RM status
/// are independent. Only the allocation handle is passed by reference.
#[inline(never)]
pub fn dispatch(
    id: u32,
    b: &mut [u8],
    mut send: impl FnMut(Request<'_>) -> NvStatus,
) -> Result<(), NvStatus> {
    let invalid = |_| NvStatus::INVALID_ARGUMENT;
    match id {
        esc_id::RM_ALLOC_OBJECT => {
            let mut p = RmAllocObject::decode(b).map_err(invalid)?;
            p.status = send(Request::Allocate {
                client: p.h_client,
                parent: p.h_parent,
                handle: &mut p.h_new,
                class: p.class,
                parameters: &mut [],
            })
            .0;
            p.encode(b).map_err(invalid)
        }
        esc_id::RM_ALLOC_CONTEXT_DMA2 => {
            let mut p = RmAllocContextDma2::decode(b).map_err(invalid)?;
            p.status = context(&mut p, send).0;
            p.encode(b).map_err(invalid)
        }
        esc_id::RM_BIND_CONTEXT_DMA => {
            let mut p = RmBindContextDma::decode(b).map_err(invalid)?;
            p.status = if property(p.h_client, p.h_ctx_dma, 2, &mut send) == Ok(0x70) {
                NvStatus::OK.0
            } else {
                send(Request::Control {
                    client: p.h_client,
                    object: p.h_ctx_dma,
                    command: BIND,
                    parameters: &mut p.h_channel.to_le_bytes(),
                })
                .0
            };
            p.encode(b).map_err(invalid)
        }
        _ => Err(NvStatus::INVALID_ARGUMENT),
    }
}

pub const BIND: u32 = 0x20102;

/// The provider retains any backing needed beyond this construction.
/// Aliases share its owner independently of the submitted client handle.
pub struct Construction<'a> {
    pub gpu: u32,
    pub client: u32,
    pub parent: u32,
    pub handle: u32,
    pub class: u32,
    pub parameters: &'a [u8],
    pub memory: Option<&'a Owner>,
    pub initial: &'a context::State,
}
pub struct Binding<'a> {
    pub gpu: u32,
    pub client: u32,
    pub context: &'a Owner,
    pub target: u32,
    pub target_class: Option<u32>,
}

#[derive(Clone, Copy)]
pub struct Provider {
    /// Retain the inherited object and backing before 1405B42A0.
    pub prepare: fn(&Construction<'_>) -> Result<(Owner, Backing), NvStatus>,
    pub step: fn(&Construction<'_>, &Owner, &Progress, worker::Request<'_>) -> NvStatus,
    /// Publish the completed state before registering the dependency.
    pub publish: fn(&Owner, &Progress),
    /// 140401C30 takes the source and dependent references in this order.
    pub link: fn(client: u32, memory: u32, context: u32) -> NvStatus,
    pub irql: fn() -> u8,
    pub bind: fn(Binding<'_>) -> NvStatus,
}

impl RmServer {
    pub fn set_context_dma_provider(&mut self, source: Option<Provider>) {
        if self.registration.attached() {
            self.registration.context_dma = source;
        }
    }

    // 1405B4FC0. A type match at <= APC_LEVEL ends this operation.
    // Otherwise the device performs policy, wait and display binding.
    pub(in crate::rmapi) fn bind_context(&self, client: u32, handle: u32, target: u32) -> NvStatus {
        let Ok(index) = self.object_index(client, handle) else {
            return NvStatus::OBJECT_NOT_FOUND;
        };
        if self.objects[index].class_id != 2 {
            return NvStatus::NOT_SUPPORTED;
        }
        let Some(provider) = self.registration.context_dma else {
            return NvStatus::NOT_SUPPORTED;
        };
        let Some(context) = self.memory_owner(client, handle) else {
            return NvStatus::NOT_SUPPORTED;
        };
        let class = self
            .object_index(client, target)
            .ok()
            .map(|i| self.objects[i].class_id);
        if (provider.irql)() <= 1 && class.map(allocation::family) == Some(0x906f) {
            return NvStatus::OK;
        }
        (provider.bind)(Binding {
            gpu: self.gpu_id(),
            client,
            context,
            target,
            target_class: class,
        })
    }

    #[inline(never)]
    pub(in crate::rmapi) fn context_allocation(
        &mut self,
        client: u32,
        parent: u32,
        handle: &mut u32,
        class: u32,
        parameters: &[u8],
    ) -> NvStatus {
        if class != 2 {
            return NvStatus::NOT_SUPPORTED;
        }
        let Ok(params): Result<&[u8; 32], _> = parameters.try_into() else {
            return NvStatus::NOT_SUPPORTED;
        };
        self.owned_allocation(client, parent, handle, class, |server, selected| {
            let provider = server.registration.context_dma;
            let make = |initial: &context::State, memory: Option<&Owner>| {
                let source = provider.ok_or(NvStatus::NOT_SUPPORTED)?;
                let construction = Construction {
                    gpu: server.gpu_id(),
                    client,
                    parent,
                    handle: selected,
                    class,
                    parameters,
                    initial,
                    memory,
                };
                let (owner, backing) = (source.prepare)(&construction)?;
                let mut progress = Progress::new(*initial);
                let status = worker::run(&mut progress, backing, |state, op| {
                    (source.step)(&construction, &owner, state, op)
                });
                if status != NvStatus::OK {
                    return Err(status);
                }
                (source.publish)(&owner, &progress);
                Ok(owner)
            };
            context::initialize(
                &mut None,
                parent,
                params,
                |h| {
                    let i = server.object_index(client, h)?;
                    Ok((server.objects[i].h_parent, i))
                },
                |s, i| {
                    let o = &server.objects[i];
                    if !context::memory_class(o.class_id) {
                        return Err(NvStatus(0x31));
                    }
                    make(s, server.memory_owner(client, o.h_object))
                },
                |i, _| {
                    // Success from make implies a registered constructor.
                    let Some(source) = provider else {
                        return NvStatus::NOT_SUPPORTED;
                    };
                    (source.link)(client, server.objects[i].h_object, selected)
                },
            )
        })
    }

    fn legacy_allocate(
        &mut self,
        client: u32,
        parent: u32,
        handle: &mut u32,
        class: u32,
        params: &mut [u8],
    ) -> NvStatus {
        let Some(rule) = allocation::lookup(class) else {
            return NvStatus::INVALID_CLASS;
        };
        // 1403D5650 rejects a missing required pointer. The nonempty
        // converter can supply a different size than the class descriptor.
        if params.is_empty() && !rule.accepts_size(0) {
            return NvStatus::INVALID_ARGUMENT;
        }
        if class == 0x70 && params.len() == 24 {
            return self.virtual_allocation(client, parent, handle, params);
        }
        if !params.is_empty() {
            return self.context_allocation(client, parent, handle, class, params);
        }
        if !matches!(
            class,
            rm_class::NV01_ROOT | rm_class::NV01_ROOT_NON_PRIV | rm_class::NV01_ROOT_CLIENT
        ) && !self.has_client(client)
        {
            return NvStatus::INVALID_OBJECT_HANDLE;
        }
        self.allocate_selected(client, parent, handle, class, None)
            .map_or_else(|e| e, |_| NvStatus::OK)
    }

    pub(in crate::rmapi) fn legacy_escape(
        &mut self,
        identity: Option<ProbedIdentity>,
        id: u32,
        b: &mut [u8],
    ) -> Result<(), NvStatus> {
        dispatch(id, b, |op| match op {
            Request::Allocate {
                client,
                parent,
                handle,
                class,
                parameters,
            } => self.legacy_allocate(client, parent, handle, class, parameters),
            Request::Control {
                client,
                object,
                command,
                parameters,
            } => self.dispatch_control_params(identity, client, object, command, parameters),
        })
    }
}
