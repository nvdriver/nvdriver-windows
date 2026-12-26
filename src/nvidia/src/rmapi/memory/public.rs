//! 621.01 ordinary RM escape services. A successful outer delivery is
//! independent of the RM status embedded in each payload.
use super::{objects::Owner, put, system};
use crate::rmapi::RmServer;
use nv_win_abi::{
    wddm::{esc_id, RmIdleChannels, RmMapMemory, RmMapMemoryDma, RmUnmapMemory, RmUnmapMemoryDma},
    NvStatus, Wire,
};

pub enum Idle<'a> {
    Array {
        release: bool,
        source: u64,
        bytes: u32,
        temporary: &'a mut u64,
    },
    /// Root control 283h. Handle arrays contain only provider tokens.
    Control {
        client: u32,
        parameters: &'a mut [u8; 48],
    },
}

/// 14015C770. On a partial failure, cleanup includes any non-null token
/// written by the failing acquisition and runs in acquisition order.
pub fn idle(b: &mut RmIdleChannels, mut service: impl FnMut(Idle<'_>) -> NvStatus) {
    let Some(bytes) = b.count.checked_mul(4) else {
        b.status = NvStatus::INVALID_ARGUMENT.0;
        return;
    };
    let sources = [b.clients, b.devices, b.channels];
    let mut tokens = [0u64; 3];
    let mut status = NvStatus::OK;
    if b.flags & 0xf0 == 0 && bytes != 0 {
        for (source, temporary) in sources.into_iter().zip(&mut tokens) {
            status = service(Idle::Array {
                release: false,
                source,
                bytes,
                temporary,
            });
            if status != NvStatus::OK {
                break;
            }
        }
    }
    if status == NvStatus::OK {
        let mut p = [0; 48];
        put(&mut p, 0, b.h_device);
        put(&mut p, 4, b.h_channel);
        put(&mut p, 8, b.count);
        for (i, v) in tokens.iter().enumerate() {
            p[16 + 8 * i..24 + 8 * i].copy_from_slice(&v.to_le_bytes());
        }
        put(&mut p, 40, b.flags);
        put(&mut p, 44, b.timeout);
        status = service(Idle::Control {
            client: b.h_client,
            parameters: &mut p,
        });
    }
    for (source, temporary) in sources.into_iter().zip(&mut tokens) {
        if *temporary != 0 {
            service(Idle::Array {
                release: true,
                source,
                bytes,
                temporary,
            });
        }
    }
    b.status = status.0;
}

/// Device services, supplied only for an attached registration. Public
/// mapping policy and user address handling belong to this provider.
pub type Service = fn(u32, Request<'_>) -> NvStatus;
pub enum Request<'a> {
    Idle(Idle<'a>),
    Initial {
        client: u32,
        device: u32,
        handle: u32,
        bytes: u64,
        address: &'a mut u64,
        owner: &'a Owner,
    },
    Cpu {
        request: &'a RmMapMemory,
        owner: Option<&'a Owner>,
        address: &'a mut u64,
    },
    UnmapCpu(&'a RmUnmapMemory, Option<&'a Owner>),
    Gpu {
        request: &'a RmMapMemoryDma,
        dma: Option<&'a Owner>,
        memory: Option<&'a Owner>,
        address: &'a mut u64,
    },
    UnmapGpu {
        client: u32,
        selector: u32,
        device: u32,
        flags: u32,
        address: u64,
        length: u64,
        dma: Option<&'a Owner>,
    },
}

impl RmServer {
    pub fn set_memory_service(&mut self, service: Option<Service>) {
        if self.registration.attached() {
            self.registration.memory_service = service;
        }
    }
    fn memory_service(&self, request: Request<'_>) -> NvStatus {
        self.registration
            .memory_service
            .map_or(NvStatus::NOT_SUPPORTED, |service| {
                service(self.gpu_id(), request)
            })
    }

    fn system_memory(&mut self, packet: &mut [u8; 48]) {
        let class = super::word(packet, 12);
        if class != 0x3e {
            let status = match class {
                0x70 | 0x71 | 0x40 | 0x3f | 0x81..=0x83 | 0x76 => NvStatus::NOT_SUPPORTED,
                _ => NvStatus::INVALID_CLASS,
            };
            put(packet, 40, status.0);
            return;
        }
        system::dispatch(packet, |op| match op {
            system::Request::Allocate(a) => self.heap_allocation(a, self.heap_source()),
            system::Request::Map {
                client,
                device,
                handle,
                bytes,
                address,
            } => {
                let Some(owner) = self.memory_owner(client, handle) else {
                    return NvStatus::OBJECT_NOT_FOUND;
                };
                self.memory_service(Request::Initial {
                    client,
                    device,
                    handle,
                    bytes,
                    address,
                    owner,
                })
            }
            system::Request::Free { client, handle } => self.free_object(client, handle),
        });
    }

    fn cpu_admission(&self, c: u32, h: u32) -> Result<(), NvStatus> {
        if !self.has_client(c) {
            return Err(NvStatus::INVALID_OBJECT_HANDLE);
        }
        self.object_index(c, h).map(|_| ())
    }

    fn dma_admission(&self, c: u32, dma: u32, memory: u32, device: u32) -> Result<(), NvStatus> {
        if !self.has_client(c) {
            return Err(NvStatus::INVALID_OBJECT_HANDLE);
        }
        self.object_index(c, dma)?;
        self.object_index(c, memory)?;
        self.object_index(c, device)?;
        Ok(())
    }

    pub(in crate::rmapi) fn memory_escape(
        &mut self,
        id: u32,
        b: &mut [u8],
    ) -> Result<(), NvStatus> {
        let invalid = |_| NvStatus::INVALID_ARGUMENT;
        match id {
            esc_id::RM_ALLOC_MEMORY | esc_id::RM_ALLOC_MEMORY64 => {
                self.system_memory(b.try_into().map_err(|_| NvStatus::INVALID_ARGUMENT)?);
            }
            esc_id::RM_IDLE_CHANNELS => {
                let mut p = RmIdleChannels::decode(b).map_err(invalid)?;
                idle(&mut p, |op| self.memory_service(Request::Idle(op)));
                p.encode(b).map_err(invalid)?;
            }
            esc_id::RM_MAP_MEMORY => {
                let mut p = RmMapMemory::decode(b).map_err(invalid)?;
                let status = match self.cpu_admission(p.h_client, p.h_memory) {
                    Err(st) => st,
                    Ok(()) => {
                        let owner = self.memory_owner(p.h_client, p.h_memory);
                        let mut address = p.linear_address;
                        let status = self.memory_service(Request::Cpu {
                            request: &p,
                            owner,
                            address: &mut address,
                        });
                        // 14027444B publishes the record only after success.
                        if status == NvStatus::OK {
                            p.linear_address = address;
                        }
                        status
                    }
                };
                p.status = status.0;
                p.encode(b).map_err(invalid)?;
            }
            esc_id::RM_UNMAP_MEMORY => {
                let mut p = RmUnmapMemory::decode(b).map_err(invalid)?;
                p.status = match self.cpu_admission(p.h_client, p.h_memory) {
                    Err(st) => st,
                    Ok(()) => self.memory_service(Request::UnmapCpu(
                        &p,
                        self.memory_owner(p.h_client, p.h_memory),
                    )),
                }
                .0;
                p.encode(b).map_err(invalid)?;
            }
            esc_id::RM_MAP_MEMORY_DMA => {
                let mut p = RmMapMemoryDma::decode(b).map_err(invalid)?;
                let st = if p.length == 0 {
                    NvStatus(0x2e)
                } else if let Err(st) =
                    self.dma_admission(p.h_client, p.h_dma, p.h_memory, p.h_device)
                {
                    st
                } else {
                    let dma = self.memory_owner(p.h_client, p.h_dma);
                    let memory = self.memory_owner(p.h_client, p.h_memory);
                    let mut address = p.dma_offset;
                    let status = self.memory_service(Request::Gpu {
                        request: &p,
                        dma,
                        memory,
                        address: &mut address,
                    });
                    // 1402CA016 also publishes the result on child failure.
                    p.dma_offset = address;
                    status
                };
                p.status = st.0;
                p.encode(b).map_err(invalid)?;
            }
            esc_id::RM_UNMAP_MEMORY_DMA => {
                let mut p = RmUnmapMemoryDma::decode(b).map_err(invalid)?;
                // 1402CA1E0 omits the memory handle. Resolve the selector
                // and the device even when +0C is stale.
                let st = if !self.has_client(p.h_client) {
                    NvStatus::INVALID_OBJECT_HANDLE
                } else if let Err(st) = self
                    .object_index(p.h_client, p.h_dma)
                    .and_then(|_| self.object_index(p.h_client, p.h_device))
                {
                    st
                } else {
                    let dma = self.memory_owner(p.h_client, p.h_dma);
                    self.memory_service(Request::UnmapGpu {
                        client: p.h_client,
                        selector: p.h_dma,
                        device: p.h_device,
                        flags: p.flags,
                        address: p.dma_offset,
                        length: p.length,
                        dma,
                    })
                };
                p.status = st.0;
                p.encode(b).map_err(invalid)?;
            }
            _ => return Err(NvStatus::INVALID_ARGUMENT),
        }
        Ok(())
    }
}
