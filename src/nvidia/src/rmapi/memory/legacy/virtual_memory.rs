//! Class 70h virtual memory. A successful attachment transfers the
//! descriptor to the object, even if forwarding subsequently fails.
use super::{word, NvStatus, Owner, RmServer};
use crate::rmapi::memory::local::descriptor::Virtual;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub selector: u32,
    pub attached: bool,
    pub forwarded: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Local,
    Missing,
    Direct,
    Packed,
}

pub enum Request<'a> {
    MmuEnd(&'a mut u64),
    Resolve {
        handle: u32,
        last: &'a mut u64,
    },
    Acquire {
        base: u64,
        bytes: u64,
    },
    Attach,
    Release,
    Routing(&'a mut Route),
    Forward {
        route: Route,
        parameters: &'a mut [u8; 24],
    },
    Link(u32),
}

/// At 140552390 the non-null existing-object input bypasses construction.
/// Failure after attachment belongs to the enclosing factory's unwind.
#[inline(never)]
pub fn construct(
    p: &mut [u8; 24],
    existing: bool,
    state: &mut State,
    mut call: impl FnMut(State, Request<'_>) -> NvStatus,
) -> NvStatus {
    if existing {
        return NvStatus::OK;
    }
    let base = u64::from_le_bytes(p[..8].try_into().unwrap());
    let limit = u64::from_le_bytes(p[8..16].try_into().unwrap());
    let selector = word(p, 16);
    let explicit = !matches!(selector, 0 | u32::MAX);
    let mut end = 0;
    if explicit {
        let status = call(
            *state,
            Request::Resolve {
                handle: selector,
                last: &mut end,
            },
        );
        if status != NvStatus::OK {
            return status;
        }
        end = end.wrapping_add(1);
    } else {
        let status = call(*state, Request::MmuEnd(&mut end));
        if status != NvStatus::OK {
            return status;
        }
        if end == 0 {
            return NvStatus(0x40);
        }
        if selector == u32::MAX {
            end = 1 << 40;
        }
    }
    if limit != 0 {
        if limit >= end {
            return NvStatus(0x2e);
        }
        end = limit + 1;
    }
    if base >= end {
        return NvStatus(0x37);
    }
    let status = call(
        *state,
        Request::Acquire {
            base,
            bytes: end - base,
        },
    );
    if status != NvStatus::OK {
        return status;
    }
    let status = call(*state, Request::Attach);
    if status != NvStatus::OK {
        call(*state, Request::Release);
        return status;
    }
    state.attached = true;
    state.selector = selector;
    let mut route = Route::Local;
    let status = call(*state, Request::Routing(&mut route));
    if status != NvStatus::OK {
        return status;
    }
    if matches!(route, Route::Direct | Route::Packed) {
        let status = call(
            *state,
            Request::Forward {
                route,
                parameters: p,
            },
        );
        if status != NvStatus::OK {
            return status;
        }
    }
    if route != Route::Local {
        state.forwarded = true;
    }
    p[8..16].copy_from_slice(&(end - 1).to_le_bytes());
    if explicit {
        call(*state, Request::Link(selector));
    }
    NvStatus::OK
}

#[derive(Clone, Copy, Debug)]
pub struct Object {
    pub gpu: u32,
    pub client: u32,
    pub parent: u32,
    pub handle: u32,
}

/// A provider retains the virtual descriptor until its owner is released.
/// On final release, detach the active view before directly releasing the
/// descriptor (14054FC00). No local framebuffer reservation participates.
#[derive(Clone, Copy)]
pub struct Provider {
    pub end: fn(gpu: u32) -> u64,
    pub acquire: fn(Object, &Virtual<&mut [u8]>) -> Result<Owner, NvStatus>,
    pub attach: fn(Object, &Owner) -> NvStatus,
    pub route: fn(Object, &Owner, State) -> Route,
    pub forward: fn(Object, &Owner, Route, &mut [u8; 24]) -> NvStatus,
    pub link: fn(Object, u32) -> NvStatus,
}

/// Stage only the scalar record on the kernel stack. The provider copies
/// it to retained storage and supplies its own GPU and method references.
#[inline(never)]
fn acquire(provider: Provider, key: Object, base: u64, bytes: u64) -> Result<Owner, NvStatus> {
    let mut record = [0; 0x190];
    let d = Virtual::new(base, bytes, |n| record.get_mut(..n))?;
    (provider.acquire)(key, &d)
}

impl RmServer {
    pub fn set_virtual_memory_provider(&mut self, source: Option<Provider>) {
        if self.registration.attached() {
            self.registration.virtual_memory = source;
        }
    }

    pub(in crate::rmapi) fn virtual_allocation(
        &mut self,
        client: u32,
        parent: u32,
        handle: &mut u32,
        params: &mut [u8],
    ) -> NvStatus {
        let Ok(p) = params.try_into() else {
            return NvStatus::INVALID_ARGUMENT;
        };
        self.owned_allocation(client, parent, handle, 0x70, |server, selected| {
            let key = Object {
                gpu: server.gpu_id(),
                client,
                parent,
                handle: selected,
            };
            let mut owner = None;
            let mut state = State::default();
            let result = construct(p, false, &mut state, |state, op| {
                if let Request::Resolve { handle, last } = op {
                    return match server.virtual_limit(client, handle) {
                        Ok(value) => {
                            *last = value;
                            NvStatus::OK
                        }
                        Err(status) => status,
                    };
                }
                let Some(provider) = server.registration.virtual_memory else {
                    return NvStatus::NOT_SUPPORTED;
                };
                match op {
                    Request::MmuEnd(end) => *end = (provider.end)(key.gpu),
                    Request::Acquire { base, bytes } => match acquire(provider, key, base, bytes) {
                        Ok(d) => owner = Some(d),
                        Err(status) => return status,
                    },
                    Request::Release => drop(owner.take()),
                    Request::Link(selector) => return (provider.link)(key, selector),
                    action => {
                        let Some(record) = owner.as_ref() else {
                            return NvStatus(0x40);
                        };
                        match action {
                            Request::Attach => return (provider.attach)(key, record),
                            Request::Routing(out) => *out = (provider.route)(key, record, state),
                            Request::Forward { route, parameters } => {
                                return (provider.forward)(key, record, route, parameters)
                            }
                            _ => return NvStatus::INVALID_ARGUMENT,
                        }
                    }
                }
                NvStatus::OK
            });
            if result != NvStatus::OK {
                return Err(result);
            }
            owner.ok_or(NvStatus(0x40))
        })
    }
}
