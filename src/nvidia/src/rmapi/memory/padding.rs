//! Adapter padding target at 1418A8270. Call once on an empty single
//! member, then retire private VA aliases before releasing the target.
use super::{mapping::Maps, put, word, Backing, Failure, Handles, NvStatus, Policy, Resource};
use crate::rmapi::process::transport;

pub const BYTES: usize = 0x2000;
const TAG: u32 = 0xff08_000b;
const SEED: u32 = 0xff00_00ff;
const DMA_TAG: u32 = 0x4c44_444d;

/// The first synchronization object belongs to the adapter at +20.
/// It is distinct from the transport's multiple-member lock.
pub trait PadMaps: Maps {
    fn wait(&mut self) -> i32;
    fn unlock(&mut self);
    fn system_memory(&mut self, packet: &mut [u8; 48]) -> NvStatus;
    fn gpu_unmap(&mut self, packet: &mut [u8; 48]) -> NvStatus;
    fn store(&mut self, cpu: u64, offset: usize, word: u32);
}

/// Member zero. The full allocation must already have been zeroed.
pub fn write_tail(mut store: impl FnMut(usize, u32)) {
    for offset in (0x1f60..BYTES).step_by(8) {
        store(offset, 0x2001_0002);
        store(offset + 4, 0);
    }
}

#[derive(Clone, Copy)]
pub enum Route {
    Local,
    /// D021 set. The adapter lends its existing selector at +667C.
    System {
        dma: u32,
        option: u8,
    },
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Wait(i32),
    Backing(Failure),
    Empty,
    Selector(Option<NvStatus>),
    System(Option<NvStatus>),
    Gpu(Option<NvStatus>),
    Cpu(Option<NvStatus>),
}

/// The reported byte count survives the destruction of all aliases.
#[must_use]
#[derive(Default)]
pub struct Padding {
    backing: Option<Backing>,
    dma: u32,
    gpu: u64,
    extent: u64,
    cpu: u64,
    bytes: u32,
}

struct Reservation {
    handle: u32,
    address: u64,
    extent: u64,
}

fn reserve(
    p: &mut impl PadMaps,
    owner: Handles,
    tag: u32,
    seed: u32,
    extent: u64,
    d020: bool,
) -> Result<Reservation, Error> {
    let mut b = [0; 184];
    let flags = 0xa0002 | if d020 { 0x2000_0000 } else { 0 } | if seed != 0 { 0x4000 } else { 0 };
    put(&mut b, 8, 2);
    put(&mut b, 40, tag);
    put(&mut b, 44, seed);
    put(&mut b, 52, flags);
    put(&mut b, 56, 0x80_0004);
    b[88..96].copy_from_slice(&extent.to_le_bytes());
    put(&mut b, 128, 0x4000_0000);
    b[136..144].copy_from_slice(&0xff_ffff_ffffu64.to_le_bytes());
    put(&mut b, 144, 9);
    let status = transport::send_memory(p, owner, &mut b);
    if status != Some(NvStatus::OK) {
        return Err(Error::Selector(status));
    }
    Ok(Reservation {
        handle: word(&b, 44),
        address: u64::from_le_bytes(b[104..112].try_into().unwrap()),
        extent: u64::from_le_bytes(b[88..96].try_into().unwrap()),
    })
}

fn drop_selector(p: &mut impl PadMaps, owner: Handles, tag: u32, handle: u32) {
    transport::release(p, core::iter::once(owner), tag, handle, 3);
}

impl Route {
    /// The configuration byte at D020 affects both reservation routes.
    /// Return state on failure too, including the published logical size.
    pub fn acquire(
        self,
        p: &mut impl PadMaps,
        owner: Handles,
        policy: Policy,
        d020: bool,
    ) -> (Padding, Result<(), Error>) {
        let mut target = Padding::default();
        let selected = match self {
            Self::Local => target.local(p, owner, policy, d020),
            Self::System { dma, option } => {
                let status = p.wait();
                if status < 0 {
                    return (target, Err(Error::Wait(status)));
                }
                let result = target.system(p, owner, dma, option, d020);
                p.unlock();
                result
            }
        };
        let result = selected.and_then(|()| target.initialize(p));
        (target, result)
    }
}

impl Padding {
    /// 1418A9AF0, 1418AEDB0. Publish neither allocation until mapped.
    fn local(
        &mut self,
        p: &mut impl PadMaps,
        owner: Handles,
        policy: Policy,
        d020: bool,
    ) -> Result<(), Error> {
        let backing = Resource::Padding
            .acquire(p, owner, policy)
            .map_err(Error::Backing)?;
        let bytes = u64::from(backing.extent as u32);
        let selected = if bytes == 0 {
            Err(Error::Empty)
        } else {
            reserve(p, owner, DMA_TAG, 0, (bytes + 4095) & !4095, d020).and_then(|dma| {
                let status = backing.map_gpu(p, dma.handle, bytes, 0, &mut self.gpu);
                if status != Some(NvStatus::OK) {
                    drop_selector(p, owner, DMA_TAG, dma.handle);
                    return Err(Error::Gpu(status));
                }
                self.dma = dma.handle;
                self.extent = dma.extent;
                Ok(())
            })
        };
        if let Err(err) = selected {
            if backing.handle() != 0 {
                backing.release(p);
            }
            return Err(err);
        }
        self.backing = Some(backing);
        Ok(())
    }

    /// 1418A9880. The temporary reservation is withdrawn even before
    /// issuing 14195EB90 for class 3E. Only its reply seeds the GPU map.
    fn system(
        &mut self,
        p: &mut impl PadMaps,
        owner: Handles,
        dma: u32,
        option: u8,
        d020: bool,
    ) -> Result<(), Error> {
        let temp = reserve(p, owner, TAG, SEED, BYTES as u64, d020)?;
        drop_selector(p, owner, TAG, temp.handle);
        if transport::blocked(p) {
            return Err(Error::System(None));
        }
        let mut b = super::system::packet(
            owner,
            temp.handle,
            0x2000 | (u32::from(option ^ 1) << 4),
            BYTES as u64 - 1,
        );
        let status = p.system_memory(&mut b);
        if status != NvStatus::OK {
            return Err(Error::System(Some(status)));
        }
        let backing = Backing {
            owner,
            tag: TAG,
            handle: temp.handle,
            extent: BYTES as u64,
        };
        self.gpu = temp.address;
        let status = backing.map_gpu(p, dma, BYTES as u64, 0x8100, &mut self.gpu);
        if status != Some(NvStatus::OK) {
            // The output handle hasn't been published at 1418A9A6F.
            transport::free(p, core::iter::once(owner), SEED, false);
            return Err(Error::Gpu(status));
        }
        self.extent = BYTES as u64;
        self.backing = Some(backing);
        Ok(())
    }

    fn initialize(&mut self, p: &mut impl PadMaps) -> Result<(), Error> {
        self.bytes = BYTES as u32;
        let status = self
            .backing
            .as_ref()
            .and_then(|a| a.map_cpu(p, BYTES as u64, &mut self.cpu));
        if self.cpu == 0 {
            self.release(p);
            return Err(Error::Cpu(status));
        }
        p.zero(self.cpu, self.bytes);
        write_tail(|offset, word| p.store(self.cpu, offset, word));
        Ok(())
    }

    pub fn handle(&self) -> u32 {
        self.backing.as_ref().map_or(0, Backing::handle)
    }
    pub fn dma(&self) -> u32 {
        self.dma
    }
    pub fn gpu(&self) -> u64 {
        self.gpu
    }
    pub fn extent(&self) -> u64 {
        self.extent
    }
    pub fn cpu(&self) -> u64 {
        self.cpu
    }
    pub fn bytes(&self) -> u32 {
        self.bytes
    }

    /// 1418B0EE0 always continues after a failed unmap or release.
    pub fn release(&mut self, p: &mut impl PadMaps) {
        if let Some(a) = &self.backing {
            if self.cpu != 0 {
                a.unmap_cpu(p, self.cpu);
                self.cpu = 0;
            }
            if a.handle != 0 {
                if self.dma != 0 {
                    let mut b = super::mapping::unmap_packet(a.owner, self.dma, a.handle, self.gpu);
                    p.gpu_unmap(&mut b);
                    drop_selector(p, a.owner, DMA_TAG, self.dma);
                }
                a.release_inner(p);
            }
        }
        self.gpu = 0;
        self.dma = 0;
        self.extent = 0;
        self.backing = None;
    }
}
