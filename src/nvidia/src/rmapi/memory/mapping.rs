//! Single-member adapter mappings. These services take the internal
//! dispatch variant and have distinct packets from process aliases.
use super::{put, Backing, Failure, Handles, NvStatus, Policy, Resource, Single};
use crate::rmapi::process::transport::blocked;

/// The provider owns both address spaces. The CPU value is an opaque
/// identifier for a retained mapping, never a pointer to dereference here.
/// A successful nonnull CPU reply must cover the caller's initialization.
pub trait Maps: Single {
    fn gpu_map(&mut self, packet: &mut [u8; 64]) -> NvStatus;
    fn cpu_map(&mut self, packet: &mut [u8; 48]) -> NvStatus;
    fn cpu_unmap(&mut self, packet: &mut [u8; 32], adapter_active: bool) -> NvStatus;
    fn zero(&mut self, cpu: u64, bytes: u32);
}

fn put64(b: &mut [u8], i: usize, value: u64) {
    b[i..i + 8].copy_from_slice(&value.to_le_bytes());
}

pub(super) fn address(b: &[u8], i: usize, status: NvStatus) -> u64 {
    if status == NvStatus::OK {
        u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
    } else {
        0
    }
}

pub(super) fn gpu_packet(
    owner: Handles,
    dma: u32,
    handle: u32,
    length: u64,
    flags: u32,
    gpu: u64,
) -> [u8; 64] {
    let mut b = [0; 64];
    put(&mut b, 0, owner.client);
    put(&mut b, 4, owner.device);
    put(&mut b, 8, dma);
    put(&mut b, 12, handle);
    put64(&mut b, 24, length);
    put(&mut b, 32, flags);
    put64(&mut b, 48, gpu);
    put(&mut b, 56, NvStatus::NOT_SUPPORTED.0);
    b
}

/// 141962CC0 and 1419630B0, with a single client.
pub(super) fn unmap_packet(owner: Handles, dma: u32, handle: u32, gpu: u64) -> [u8; 48] {
    let mut b = [0; 48];
    put(&mut b, 0, owner.client);
    put(&mut b, 4, owner.device);
    put(&mut b, 8, dma);
    put(&mut b, 12, handle);
    b[24..32].copy_from_slice(&gpu.to_le_bytes());
    put(&mut b, 40, NvStatus::NOT_SUPPORTED.0);
    b
}

pub(super) fn cpu_packet(owner: Handles, handle: u32, length: u64) -> [u8; 48] {
    let mut b = [0; 48];
    put(&mut b, 0, owner.client);
    put(&mut b, 4, owner.subdevice);
    put(&mut b, 8, handle);
    put64(&mut b, 24, length);
    put(&mut b, 40, NvStatus::NOT_SUPPORTED.0);
    b
}

pub(super) fn cpu_unmap_packet(owner: Handles, handle: u32, cpu: u64) -> [u8; 32] {
    let mut b = [0; 32];
    put(&mut b, 0, owner.client);
    put(&mut b, 4, owner.subdevice);
    put(&mut b, 8, handle);
    put64(&mut b, 16, cpu);
    put(&mut b, 24, NvStatus::NOT_SUPPORTED.0);
    b
}

impl Backing {
    /// 1419621E0. Offset zero. A rejected request also clears the seed.
    pub fn map_gpu(
        &self,
        p: &mut impl Maps,
        dma: u32,
        length: u64,
        flags: u32,
        gpu: &mut u64,
    ) -> Option<NvStatus> {
        if blocked(p) {
            *gpu = 0;
            return None;
        }
        let mut b = gpu_packet(self.owner, dma, self.handle, length, flags, *gpu);
        let status = p.gpu_map(&mut b);
        *gpu = address(&b, 48, status);
        Some(status)
    }

    /// 141961E00. Only a dispatched call writes the CPU output.
    pub fn map_cpu(&self, p: &mut impl Maps, length: u64, cpu: &mut u64) -> Option<NvStatus> {
        if blocked(p) {
            return None;
        }
        let mut b = cpu_packet(self.owner, self.handle, length);
        let status = p.cpu_map(&mut b);
        *cpu = address(&b, 32, status);
        Some(status)
    }

    /// 1419629F0. Adapter state selects the third argument, never a veto.
    pub fn unmap_cpu(&self, p: &mut impl Maps, cpu: u64) -> NvStatus {
        let mut b = cpu_unmap_packet(self.owner, self.handle, cpu);
        p.cpu_unmap(&mut b, p.state().0 != 0)
    }
}

/// Inputs to 1418C65A2 after scheduler layout initialization.
pub struct Table {
    pub mode: u32,
    /// Scheduler +5A0, independent of the allocation mode.
    pub storage_mode: u32,
    pub words: u32,
    pub dma: u32,
    pub gpu: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Backing(Failure),
    Gpu(Option<NvStatus>),
    /// Includes an OK response with no usable CPU alias.
    Cpu(Option<NvStatus>),
}

/// Primary table only. Auxiliary aliases and control registrations have
/// separate lifetimes. Even a failed mapping can own a live allocation.
#[must_use]
pub struct Scheduler {
    backing: Option<Backing>,
    words: u32,
    gpu: u64,
    cpu: u64,
}

impl Table {
    /// Return the partial owner on every exit. The caller is responsible
    /// for explicit teardown after the last GPU access has retired.
    pub fn acquire(
        self,
        p: &mut impl Maps,
        owner: Handles,
        policy: Policy,
    ) -> (Scheduler, Result<(), Error>) {
        let mut table = Scheduler {
            backing: None,
            words: self.words,
            gpu: self.gpu,
            cpu: 0,
        };
        let result = table.initialize(self, p, owner, policy);
        (table, result)
    }
}

impl Scheduler {
    fn initialize(
        &mut self,
        request: Table,
        p: &mut impl Maps,
        owner: Handles,
        policy: Policy,
    ) -> Result<(), Error> {
        let resource = Resource::Scheduler {
            mode: request.mode,
            words: self.words,
        };
        let backing = self
            .backing
            .insert(resource.acquire(p, owner, policy).map_err(Error::Backing)?);
        let bytes = self.words << 2;
        let flags = if request.storage_mode == 0x40 {
            0x110
        } else {
            0x100
        };
        let status = backing.map_gpu(p, request.dma, u64::from(bytes), flags, &mut self.gpu);
        if status != Some(NvStatus::OK) {
            return Err(Error::Gpu(status));
        }
        let mut cpu = 0;
        let status = backing.map_cpu(p, u64::from(backing.extent as u32), &mut cpu);
        if cpu == 0 {
            return Err(Error::Cpu(status));
        }
        p.zero(cpu, bytes);
        self.cpu = cpu;
        Ok(())
    }

    pub fn handle(&self) -> u32 {
        self.backing.as_ref().map_or(0, Backing::handle)
    }
    pub fn cpu(&self) -> u64 {
        self.cpu
    }
    /// This value survives release. Alone it confers no mapping rights.
    pub fn gpu(&self) -> u64 {
        self.gpu
    }
    pub fn words(&self) -> u32 {
        self.words
    }

    /// 1418C743A, after any control and auxiliary cleanup. No separate
    /// DMA release for the scheduler's borrowed selector.
    pub fn release(&mut self, p: &mut impl Maps) {
        if self.handle() != 0 {
            let cpu = core::mem::take(&mut self.cpu);
            if let Some(backing) = self.backing.as_ref() {
                if cpu != 0 {
                    backing.unmap_cpu(p, cpu);
                }
                backing.release_inner(p);
                self.backing = None;
            }
        }
        self.words = 0;
    }
}
