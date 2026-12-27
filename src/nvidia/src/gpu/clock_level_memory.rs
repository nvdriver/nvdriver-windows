//! Concrete caller/heap-owned image transport for the full clock level producer.
//! Address values identify retained image regions; none are dereferenced as host
//! pointers. Unknown regions fail, and read-only images cannot receive stores.
use super::{
    clock_factory::Level,
    clock_inputs::{CacheServices, ObjectOwner, PartitionIo, PartitionOwners},
    clock_level::{Images, Io},
    gv100::power::FusePolicy,
    registers::RegisterIo,
};
use core::num::{NonZeroU32, NonZeroU64};
use nv_win_abi::NvStatus;
const INVALID: NvStatus = NvStatus(0x40);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Gpu,
    ClockManager,
    Pool,
    MemorySystem,
    Display,
    Table,
    Other,
    /// Independently encoded, partial typed facts. Unencoded fields are absent,
    /// even if their backing padding bytes happen to contain zero.
    GpuClockFacts,
    ClockManagerFacts,
    MemorySystemClockFacts,
    FuseClockFacts,
    BusClockFacts,
    DisplayClockFacts,
}
pub struct Region<'a> {
    pub owner: NonZeroU32,
    pub address: NonZeroU64,
    pub role: Role,
    pub writable: bool,
    pub bytes: &'a mut [u8],
}
/// Borrowed exclusive backing; construction allocates neither synthetic objects
/// nor large stack images. All regions and actual initial bytes are mandatory.
pub struct Memory<'slots, 'image> {
    owner: NonZeroU32,
    regions: &'slots mut [Region<'image>],
}
impl<'slots, 'image> Memory<'slots, 'image> {
    pub fn bind(
        owner: NonZeroU32,
        regions: &'slots mut [Region<'image>],
    ) -> Result<Self, NvStatus> {
        for (i, region) in regions.iter().enumerate() {
            let begin = region.address.get();
            let end = begin
                .checked_add(region.bytes.len() as u64)
                .ok_or(INVALID)?;
            if region.owner != owner || region.bytes.is_empty() || end >= 0xff00000000000000 {
                return Err(INVALID);
            }
            for other in &regions[..i] {
                let other_begin = other.address.get();
                let other_end = other_begin
                    .checked_add(other.bytes.len() as u64)
                    .ok_or(INVALID)?;
                if begin < other_end && other_begin < end {
                    return Err(INVALID);
                }
            }
        }
        Ok(Self { owner, regions })
    }
    fn locate(&self, address: u64, length: usize) -> Result<(usize, usize), NvStatus> {
        let end = address.checked_add(length as u64).ok_or(INVALID)?;
        self.regions
            .iter()
            .enumerate()
            .find_map(|(index, region)| {
                let base = region.address.get();
                let limit = base + region.bytes.len() as u64;
                (address >= base && end <= limit)
                    .then_some((index, (address.wrapping_sub(base)) as usize))
            })
            .ok_or(NvStatus::NOT_SUPPORTED)
    }
    fn fact_access(region: &Region<'_>, offset: usize, length: usize) -> bool {
        let fields: &[(usize, usize)] = match region.role {
            Role::GpuClockFacts => &[
                (0x921, 1),
                (0x1e78, 8),
                (0x1ec0, 8),
                (0x1f70, 8),
                (0x1f78, 8),
                (0x2068, 8),
            ],
            Role::ClockManagerFacts => &[
                (0x138, 8),
                (0x140, 8),
                (0x218, 8),
                (0x7d3, 2),
                (0x7e0, 1),
                (0x800, 8),
                (0x810, 18 * 8),
                (0x8a0, 8),
                (0x1070, 4),
                (0x1300, 4),
                (0x1498, 16),
            ],
            Role::MemorySystemClockFacts => &[(0x8c0, 8), (0x4384, 4)],
            Role::FuseClockFacts => &[(0x118, 8)],
            Role::BusClockFacts => &[(0x664, 4)],
            Role::DisplayClockFacts => &[(0x190a, 1)],
            _ => return true,
        };
        fields
            .iter()
            .any(|&(start, bytes)| offset >= start && offset + length <= start + bytes)
    }
    pub fn load(&self, address: u64, width: u8) -> Result<u64, NvStatus> {
        if ![8, 16, 32, 64].contains(&width) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let length = usize::from(width / 8);
        let (index, offset) = self.locate(address, length)?;
        if !Self::fact_access(&self.regions[index], offset, length) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let mut value = 0;
        for (i, byte) in self.regions[index].bytes[offset..offset + length]
            .iter()
            .enumerate()
        {
            value |= u64::from(*byte) << (i * 8);
        }
        Ok(value)
    }
    pub fn store(&mut self, address: u64, width: u8, value: u64) -> Result<(), NvStatus> {
        if ![8, 16, 32, 64].contains(&width) {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let length = usize::from(width / 8);
        let (index, offset) = self.locate(address, length)?;
        let region = &mut self.regions[index];
        if !Self::fact_access(region, offset, length) {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        if !region.writable {
            return Err(INVALID);
        }
        for (i, byte) in region.bytes[offset..offset + length].iter_mut().enumerate() {
            *byte = (value >> (i * 8)) as u8;
        }
        Ok(())
    }
    fn require(
        &self,
        address: u64,
        length: usize,
        role: Role,
        writable: bool,
    ) -> Result<(), NvStatus> {
        let (index, _) = self.locate(address, length)?;
        let region = &self.regions[index];
        let actual_role = match region.role {
            Role::GpuClockFacts => Role::Gpu,
            Role::ClockManagerFacts => Role::ClockManager,
            Role::MemorySystemClockFacts => Role::MemorySystem,
            Role::DisplayClockFacts => Role::Display,
            Role::FuseClockFacts | Role::BusClockFacts => Role::Other,
            other => other,
        };
        if region.role != role && actual_role != role || writable && !region.writable {
            return Err(INVALID);
        }
        Ok(())
    }
    pub fn validate_region(
        &self,
        address: u64,
        length: usize,
        role: Role,
        writable: bool,
    ) -> Result<(), NvStatus> {
        self.require(address, length, role, writable)
    }
    pub fn owner(&self) -> NonZeroU32 {
        self.owner
    }
}
/// Small real providers, not a delegate for any object/level constructor.
/// Their owning GPU must match all retained regions and FUSE/bus tokens.
pub trait Services: CacheServices + RegisterIo {
    fn log_047869(&mut self, args: &[u64]) -> Result<(), NvStatus>;
    fn diagnostic_046745(&mut self, site: u32) -> Result<(), NvStatus>;
    fn clock_assert_020158(&mut self) -> Result<(), NvStatus>;
}
pub struct Backend<'a, 'image, B: Services> {
    memory: Memory<'a, 'image>,
    services: &'a mut B,
}
impl<'a, 'image, B: Services> Backend<'a, 'image, B> {
    pub fn bind(memory: Memory<'a, 'image>, services: &'a mut B) -> Result<Self, NvStatus> {
        if memory.owner != services.gpu_owner() {
            return Err(INVALID);
        }
        Ok(Self { memory, services })
    }
    pub(crate) fn provider(&mut self) -> &mut B {
        self.services
    }
    pub fn memory(&self) -> &Memory<'a, 'image> {
        &self.memory
    }
}
impl<B: Services> PartitionIo for Backend<'_, '_, B> {
    fn gpu_owner(&self) -> NonZeroU32 {
        self.memory.owner
    }
    fn fuse_query_118(&mut self, fuse: ObjectOwner, key: u32) -> Result<FusePolicy, NvStatus> {
        self.services.fuse_query_118(fuse, key)
    }
    fn bus_count_664(&mut self, bus: ObjectOwner) -> Result<u32, NvStatus> {
        self.services.bus_count_664(bus)
    }
    fn query_failure_diagnostic(&mut self, status: NvStatus) -> Result<(), NvStatus> {
        self.services.query_failure_diagnostic(status)
    }
    fn zero_count_diagnostic(&mut self) -> Result<(), NvStatus> {
        self.services.zero_count_diagnostic()
    }
}
impl<B: Services> CacheServices for Backend<'_, '_, B> {
    fn capture_partition_owners(&mut self) -> Result<PartitionOwners, NvStatus> {
        self.services.capture_partition_owners()
    }
    fn memory_engine_mask_8c0(&mut self) -> Result<u64, NvStatus> {
        self.services.memory_engine_mask_8c0()
    }
    fn cache_query_failure_diagnostic(&mut self, status: NvStatus) -> Result<(), NvStatus> {
        self.services.cache_query_failure_diagnostic(status)
    }
}
impl<B: Services> RegisterIo for Backend<'_, '_, B> {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.services.read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.services.write32(offset, value)
    }
}
impl<B: Services> Io for Backend<'_, '_, B> {
    fn validate_images(&mut self, images: Images, _level: Level) -> Result<(), NvStatus> {
        if self.services.gpu_owner() != self.memory.owner {
            return Err(INVALID);
        }
        self.memory.require(images.gpu, 0x1f80, Role::Gpu, false)?;
        self.memory
            .require(images.clock, 0x1304, Role::ClockManager, false)?;
        self.memory
            .require(images.cache, 0x2a491, Role::Pool, true)?;
        self.memory
            .require(images.level, 0x5370, Role::Pool, true)?;
        if let Some(parent) = images.parent {
            self.memory.require(parent, 0x5370, Role::Pool, false)?;
        }
        // Actual MemorySystem child and data accessed by045098/engine query.
        let memory = self.memory.load(images.gpu + 0x1ec0, 64)?;
        self.memory
            .require(memory, 0x4388, Role::MemorySystem, false)
    }
    fn load(&mut self, address: u64, width: u8) -> Result<u64, NvStatus> {
        self.memory.load(address, width)
    }
    fn store(&mut self, address: u64, width: u8, value: u64) -> Result<(), NvStatus> {
        self.memory.store(address, width, value)
    }
    fn table_lookup_020418(&mut self, clock: u64, index: u32) -> Result<Option<u64>, NvStatus> {
        let offset = u64::from(index)
            .checked_mul(8)
            .and_then(|offset| offset.checked_add(0x810))
            .and_then(|offset| clock.checked_add(offset))
            .ok_or(INVALID)?;
        self.memory
            .require(clock, 0x818, Role::ClockManager, false)?;
        let mut value = self.memory.load(offset, 64)?;
        if value == 0 {
            value = self.memory.load(clock + 0x810, 64)?;
        }
        if value == 0 {
            self.services
                .log_047869(&[0xe22393e, 0x41b1000, u64::from(index)])?;
            return Ok(None);
        }
        self.memory.require(value, 1, Role::Table, false)?;
        Ok(Some(value))
    }
    fn log_047869(&mut self, args: &[u64]) -> Result<(), NvStatus> {
        self.services.log_047869(args)
    }
    fn diagnostic_046745(&mut self, site: u32) -> Result<(), NvStatus> {
        self.services.diagnostic_046745(site)
    }
    fn clock_assert_020158(&mut self) -> Result<(), NvStatus> {
        self.services.clock_assert_020158()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn nz(x: u32) -> NonZeroU32 {
        NonZeroU32::new(x).unwrap()
    }
    fn address(x: u64) -> NonZeroU64 {
        NonZeroU64::new(x).unwrap()
    }
    #[test]
    fn actual_region_aliasing_width_bounds_and_permissions_are_enforced() {
        let mut source = [1_u8; 32];
        let mut writable = [0xa5_u8; 32];
        let mut regions = [
            Region {
                owner: nz(1),
                address: address(0x1000),
                role: Role::Gpu,
                writable: false,
                bytes: &mut source,
            },
            Region {
                owner: nz(1),
                address: address(0x2000),
                role: Role::Pool,
                writable: true,
                bytes: &mut writable,
            },
        ];
        let mut memory = Memory::bind(nz(1), &mut regions).unwrap();
        memory.store(0x2001, 16, 0x1234).unwrap();
        assert_eq!(memory.load(0x2000, 32), Ok(0xa51234a5));
        assert_eq!(memory.store(0x1000, 32, 0), Err(INVALID));
        assert_eq!(memory.load(0x1000, 7), Err(NvStatus::INVALID_ARGUMENT));
        assert_eq!(memory.load(0x1fff, 16), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(memory.load(0x201f, 16), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(memory.load(u64::MAX, 64), Err(INVALID));
        assert_eq!(memory.require(0x2000, 32, Role::Pool, true), Ok(()));
        assert_eq!(memory.require(0x2000, 32, Role::Table, false), Err(INVALID));
    }
    #[test]
    fn distinct_rust_slices_cannot_claim_overlapping_or_cross_owner_identities() {
        let mut first = [1_u8; 8];
        let mut second = [2_u8; 8];
        let mut regions = [
            Region {
                owner: nz(1),
                address: address(0x1000),
                role: Role::Gpu,
                writable: false,
                bytes: &mut first,
            },
            Region {
                owner: nz(1),
                address: address(0x1004),
                role: Role::Table,
                writable: false,
                bytes: &mut second,
            },
        ];
        assert!(matches!(Memory::bind(nz(1), &mut regions), Err(INVALID)));
        regions[1].address = address(0x2000);
        regions[1].owner = nz(2);
        assert!(matches!(Memory::bind(nz(1), &mut regions), Err(INVALID)));
    }
}
