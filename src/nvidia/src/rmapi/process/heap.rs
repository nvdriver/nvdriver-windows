//! Adapter requests under the private namespace lock. Only the attached
//! GPU's constructor is shared. Client references and owners stay private.
use super::{transport::Single, Namespace, NvStatus, RmServer};
use crate::rmapi::memory::{mapping::Maps, objects::Owner, padding::PadMaps, system, Packet};

pub enum Mapping<'a> {
    /// 14015D71F, slot +18 of the allocation context.
    Initial {
        client: u32,
        device: u32,
        handle: u32,
        bytes: u64,
        address: &'a mut u64,
    },
    Gpu(&'a mut [u8; 64]),
    Cpu(&'a mut [u8; 48]),
    UnmapCpu(&'a mut [u8; 32], bool),
    UnmapGpu(&'a mut [u8; 48]),
}

/// The platform resolves references through the supplied namespace for
/// every mapping. Only established, retained CPU mappings can be written.
pub trait Backend {
    fn state(&self) -> (u8, u8);
    fn map(&mut self, namespace: &Namespace, request: Mapping<'_>) -> NvStatus;
    fn zero(&mut self, cpu: u64, bytes: u32);
    fn store(&mut self, cpu: u64, offset: usize, word: u32);
    fn wait(&mut self) -> i32;
    fn unlock(&mut self);
}

/// Hold the device registration stable over the operation. Dropping
/// this borrow does not release memory or retire any GPU mappings.
pub struct Heap<'a, B> {
    namespace: &'a mut Namespace,
    adapter: &'a RmServer,
    backend: &'a mut B,
}

impl Namespace {
    /// For standalone users with sufficient stack. Kernel owners use
    /// init_zeroed directly on the nonpaged allocation.
    pub fn standalone() -> Self {
        let mut server = RmServer::new();
        server.init_zeroed();
        Self { server }
    }

    pub fn heap<'a, B: Backend>(
        &'a mut self,
        adapter: &'a RmServer,
        backend: &'a mut B,
    ) -> Heap<'a, B> {
        Heap {
            namespace: self,
            adapter,
            backend,
        }
    }

    pub fn memory(&self, client: u32, handle: u32) -> Option<&Owner> {
        self.server.memory_owner(client, handle)
    }
}

impl<B: Backend> Single for Heap<'_, B> {
    fn state(&self) -> (u8, u8) {
        self.backend.state()
    }
    fn heap_packet(&mut self, b: &mut Packet) -> NvStatus {
        self.namespace
            .server
            .heap_request(None, b, self.adapter.heap_source())
    }
    fn free_packet(&mut self, b: &mut [u8; 16]) -> NvStatus {
        let client = u32::from_le_bytes(b[..4].try_into().unwrap());
        let handle = u32::from_le_bytes(b[8..12].try_into().unwrap());
        let status = self.namespace.free(client, handle);
        b[12..].copy_from_slice(&status.0.to_le_bytes());
        status
    }
}

impl<B: Backend> Maps for Heap<'_, B> {
    fn gpu_map(&mut self, b: &mut [u8; 64]) -> NvStatus {
        self.backend.map(self.namespace, Mapping::Gpu(b))
    }
    fn cpu_map(&mut self, b: &mut [u8; 48]) -> NvStatus {
        self.backend.map(self.namespace, Mapping::Cpu(b))
    }
    fn cpu_unmap(&mut self, b: &mut [u8; 32], active: bool) -> NvStatus {
        self.backend
            .map(self.namespace, Mapping::UnmapCpu(b, active))
    }
    fn zero(&mut self, cpu: u64, bytes: u32) {
        self.backend.zero(cpu, bytes)
    }
}

impl<B: Backend> PadMaps for Heap<'_, B> {
    fn wait(&mut self) -> i32 {
        self.backend.wait()
    }
    fn unlock(&mut self) {
        self.backend.unlock()
    }
    fn system_memory(&mut self, b: &mut [u8; 48]) -> NvStatus {
        system::dispatch(b, |op| match op {
            system::Request::Allocate(a) => self
                .namespace
                .server
                .heap_allocation(a, self.adapter.heap_source()),
            system::Request::Map {
                client,
                device,
                handle,
                bytes,
                address,
            } => self.backend.map(
                self.namespace,
                Mapping::Initial {
                    client,
                    device,
                    handle,
                    bytes,
                    address,
                },
            ),
            system::Request::Free { client, handle } => self.namespace.free(client, handle),
        })
    }
    fn gpu_unmap(&mut self, b: &mut [u8; 48]) -> NvStatus {
        self.backend.map(self.namespace, Mapping::UnmapGpu(b))
    }
    fn store(&mut self, cpu: u64, offset: usize, word: u32) {
        self.backend.store(cpu, offset, word)
    }
}
