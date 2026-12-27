//! Selected020551 software construction. This creates the actual resource list
//! through017001 and applies registry/display/MemorySystem mutations in original
//! order. All storage and hardware/registry leaf services have real Rust owners;
//! missing providers cannot become absent registry values or default hardware.
use super::{clock_factory::RegistryValue, clock_resources};
use core::num::{NonZeroU32, NonZeroU64};
use nv_win_abi::NvStatus;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryKey {
    IsoHubMclkSwitch,
    FbTrainingCmos,
    FbTrainingCml,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Backend(NvStatus),
    Resource(clock_resources::Failure),
    TrainingRecordBudget,
}
pub trait Io: clock_resources::Io {
    fn validate_owners(&mut self, gpu: NonZeroU64, clock: NonZeroU64) -> Result<(), NvStatus>;
    fn clear_global_98(&mut self) -> Result<(), NvStatus>;
    fn registry(&mut self, gpu: NonZeroU64, key: RegistryKey) -> Result<RegistryValue, NvStatus>;
    fn notice(&mut self, args: &[u64]) -> Result<(), NvStatus>;
    fn memory_notification_050291(
        &mut self,
        gpu: NonZeroU64,
        captured_owner: u64,
        arg2: u32,
        arg3: u32,
    ) -> Result<(), NvStatus>;
    fn read_1078(&mut self, gpu: NonZeroU64) -> Result<u32, NvStatus>;
    /// Caller storage safety bound, not an original timeout/status.
    fn training_record_limit(&self) -> NonZeroU32;
}
fn add(base: u64, offset: u64) -> Result<u64, Failure> {
    base.checked_add(offset)
        .ok_or(Failure::Backend(NvStatus(0x40)))
}
fn registry<B: Io>(io: &mut B, gpu: NonZeroU64, key: RegistryKey) -> Result<Option<u32>, Failure> {
    match io.registry(gpu, key).map_err(Failure::Backend)? {
        RegistryValue::Value(value) => Ok(Some(value)),
        RegistryValue::ProviderFailure(status) if status != NvStatus::OK => Ok(None),
        RegistryValue::ProviderFailure(_) => Err(Failure::Backend(NvStatus(0x40))),
    }
}
/// Return value is the executed original status; outer errors are unavailable
/// Rust ownership/services or malformed logical images, never original success.
/// Original allocations and mutations remain retained on every failure.
pub fn initialize<B: Io>(
    io: &mut B,
    gpu: NonZeroU64,
    clock: NonZeroU64,
    walk_budget: NonZeroU32,
) -> Result<NvStatus, Failure> {
    let backend = Failure::Backend;
    io.validate_owners(gpu, clock).map_err(backend)?;
    let gpu = gpu.get();
    let clk = clock.get();
    let memory = io.load(add(gpu, 0x1ec0)?, 64).map_err(backend)?;
    let captured_owner = io.load(add(gpu, 0x2068)?, 64).map_err(backend)?;
    io.clear_global_98().map_err(backend)?;
    let head = NonZeroU64::new(add(clk, 0x800)?).ok_or(backend(NvStatus(0x40)))?;
    for (kind, size, site) in [
        (0x100, 0x6c0, Some(0x20921000)),
        (0x200, 0x2a498, Some(0x20a41000)),
        (0x30f, 0x14, None),
    ] {
        if clock_resources::allocate(io, head, kind, size, walk_budget)
            .map_err(Failure::Resource)?
            .is_none()
        {
            if let Some(site) = site {
                io.notice(&[0xea8aa9b, site, u64::from(size)])
                    .map_err(backend)?;
            }
            return Ok(NvStatus(0x51));
        }
    }
    // Actual029329 type100 lookup, including original head/list order. It may
    // find an earlier type100 allocation; do not substitute the just-created one.
    let mut node = io.load(head.get(), 64).map_err(backend)?;
    let mut policy = None;
    for _ in 0..walk_budget.get() {
        if node == 0 {
            break;
        }
        if io.load(node, 32).map_err(backend)? == 0x100 {
            policy = Some(io.load(add(node, 8)?, 64).map_err(backend)?);
            break;
        }
        node = io.load(add(node, 0x10)?, 64).map_err(backend)?;
    }
    let policy = policy.filter(|v| *v != 0).ok_or(backend(NvStatus(0x40)))?;
    let mode = io.load(add(clk, 0x7e0)?, 8).map_err(backend)?;
    let display = io.load(add(gpu, 0x1f70)?, 64).map_err(backend)?;
    io.store(
        add(policy, 0x64c)?,
        32,
        if mode == 0 { 750000 } else { 1200000 },
    )
    .map_err(backend)?;
    let gpu_token = NonZeroU64::new(gpu).ok_or(backend(NvStatus(0x40)))?;
    if let Some(value) = registry(io, gpu_token, RegistryKey::IsoHubMclkSwitch)? {
        io.notice(&[0xea8aa9b, 0x21071000, u64::from(value)])
            .map_err(backend)?;
        if display != 0 {
            let mode = value & 0xf;
            if mode == 0 {
                io.notice(&[0xea8aa9b, 0x210f0000]).map_err(backend)?;
            } else {
                let child = io.load(add(display, 0x1ed8)?, 64).map_err(backend)?;
                io.store(add(policy, 0x638)?, 32, u64::from((value >> 8) & 0xff))
                    .map_err(backend)?;
                io.store(add(policy, 0x634)?, 32, u64::from(mode))
                    .map_err(backend)?;
                io.store(add(policy, 0x63c)?, 32, u64::from((value >> 16) & 0xff))
                    .map_err(backend)?;
                let six_or_seven = mode.wrapping_sub(6) < 2;
                io.store(
                    add(display, 0x1969)?,
                    8,
                    u64::from((value & 0xe) == 4 || six_or_seven),
                )
                .map_err(backend)?;
                if value & 0x10 == 0 {
                    io.store(add(display, 0x196d)?, 8, 0).map_err(backend)?;
                    io.store(add(display, 0x1970)?, 16, 0).map_err(backend)?;
                }
                if value & 0x20 == 0 {
                    io.store(add(display, 0x1973)?, 8, 0).map_err(backend)?;
                }
                if child != 0 {
                    io.store(
                        add(child, 0x447)?,
                        8,
                        u64::from((value & 0xe) == 2 || six_or_seven),
                    )
                    .map_err(backend)?;
                    io.store(add(child, 0x448)?, 8, u64::from((value & 9) == 1))
                        .map_err(backend)?;
                }
            }
        }
    }
    let flags = io.load(add(policy, 0x640)?, 32).map_err(backend)? as u32;
    io.store(add(policy, 0x640)?, 32, u64::from(flags | 0x20))
        .map_err(backend)?;
    if io.load(add(policy, 0x638)?, 32).map_err(backend)? != 0 {
        io.notice(&[0xea8aa9b, 0x21561000]).map_err(backend)?;
    }
    if io.load(add(policy, 0x63c)?, 32).map_err(backend)? != 0 {
        io.notice(&[0xea8aa9b, 0x215d1000]).map_err(backend)?;
    }
    if let Some(value) = registry(io, gpu_token, RegistryKey::FbTrainingCmos)? {
        let current_memory = io.load(add(gpu, 0x1ec0)?, 64).map_err(backend)?;
        io.notice(&[0xea8aa9b, 0x21691000, u64::from(value)])
            .map_err(backend)?;
        io.store(add(policy, 0x658)?, 32, u64::from(value | 0x80000000))
            .map_err(backend)?;
        let mut value = value | 0x80000000;
        if value & 0x200 != 0 {
            let flags = io.load(add(current_memory, 0x4388)?, 64).map_err(backend)?;
            io.store(add(current_memory, 0x4388)?, 64, flags | 0x80000000000000)
                .map_err(backend)?;
            value = io.load(add(policy, 0x658)?, 32).map_err(backend)? as u32;
        }
        let mut mask = if value & 0x400 != 0 { 0x100 } else { 0 };
        if value & 0x800 != 0 {
            mask = (mask & !0xff) | 0x80;
        }
        let count = io.load(add(current_memory, 0x4394)?, 32).map_err(backend)?;
        // Original count is a 32-bit unsigned bit pattern for loop length.
        // Each record is 0xe0 bytes; checked storage rejects absent records.
        if count > u64::from(io.training_record_limit().get()) {
            return Err(Failure::TrainingRecordBudget);
        }
        for index in 0..count {
            let target = add(current_memory, 0x43a8 + index * 0xe0)?;
            let flags = io.load(target, 32).map_err(backend)?;
            io.store(target, 32, flags | mask).map_err(backend)?;
        }
    }
    if let Some(value) = registry(io, gpu_token, RegistryKey::FbTrainingCml)? {
        io.notice(&[0xea8aa9b, 0x219f1000, u64::from(value)])
            .map_err(backend)?;
        io.store(add(policy, 0x65c)?, 32, u64::from(value | 0x80000000))
            .map_err(backend)?;
    }
    let kind = io.load(add(memory, 0x4384)?, 32).map_err(backend)? as u32;
    if kind.wrapping_sub(8) & 0xfffffff7 == 0 {
        io.memory_notification_050291(gpu_token, captured_owner, 4, 1)
            .map_err(backend)?;
    }
    if io.load(add(gpu, 0x921)?, 8).map_err(backend)? == 0
        && io.read_1078(gpu_token).map_err(backend)? & 0x20 == 0
    {
        io.store(add(clk, 0x7d3)?, 16, 1).map_err(backend)?;
    }
    let flags = io.load(add(clk, 0x1070)?, 32).map_err(backend)?;
    io.store(add(clk, 0x1070)?, 32, flags | 0x10)
        .map_err(backend)?;
    Ok(NvStatus::OK)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{vec, vec::Vec};
    const GPU: u64 = 0x24000000;
    const CLOCK: u64 = GPU + 0x10000;
    const MEMORY: u64 = GPU + 0x20000;
    const DISPLAY: u64 = GPU + 0x30000;
    const CHILD: u64 = GPU + 0x40000;
    const ARENA: u64 = GPU + 0x50000;
    include!("clock_preinit_original_vectors.rs");
    struct Backend {
        bytes: Vec<u8>,
        next: u64,
        allocations: u32,
        fail: u32,
        missing: u32,
        values: [u32; 3],
        strap: u32,
        unavailable: bool,
        cleared: bool,
    }
    impl Backend {
        fn fixture(case: u32) -> Self {
            let pattern = if case & 1 != 0 { 0xa5 } else { 0 };
            let mut b = Self {
                bytes: vec![pattern; 0x100000],
                next: ARENA,
                allocations: 0,
                fail: if case < 64 { case % 8 } else { 99 },
                missing: (case / 8) % 8,
                values: [
                    (case % 16)
                        | ((case & 3) << 4)
                        | (((case * 7) & 255) << 8)
                        | (((case * 13) & 255) << 16),
                    [0, 0x200, 0x400, 0x800, 0xe00][case as usize % 5],
                    case.wrapping_mul(0x9e3779b9),
                ],
                strap: if case & 32 != 0 { 0x20 } else { 0 },
                unavailable: false,
                cleared: false,
            };
            for (address, width, value) in [
                (CLOCK + 0x800, 64, 0),
                (GPU + 0x1ec0, 64, MEMORY),
                (GPU + 0x2068, 64, 0x12345678),
                (
                    GPU + 0x1f70,
                    64,
                    if !(case / 4).is_multiple_of(3) {
                        DISPLAY
                    } else {
                        0
                    },
                ),
                (
                    DISPLAY + 0x1ed8,
                    64,
                    if (case / 4) % 3 == 2 { CHILD } else { 0 },
                ),
                (MEMORY + 0x4384, 32, [0, 8, 16, 13][case as usize % 4]),
                (MEMORY + 0x4394, 32, u64::from(case % 4)),
                (CLOCK + 0x7e0, 8, u64::from((case >> 2) & 1)),
                (GPU + 0x921, 8, u64::from((case >> 4) & 1)),
            ] {
                clock_resources::Io::store(&mut b, address, width, value).unwrap();
            }
            b
        }
        fn hash(&self) -> u64 {
            let mut h = 14695981039346656037u64;
            for (base, length) in [
                (GPU, 0x2070),
                (CLOCK, 0x1ec8),
                (MEMORY, 0x5000),
                (DISPLAY, 0x2000),
                (CHILD, 0x500),
                (ARENA, 0x30000),
            ] {
                for byte in &self.bytes[(base - GPU) as usize..(base - GPU) as usize + length] {
                    h = (h ^ u64::from(*byte)).wrapping_mul(1099511628211);
                }
            }
            h
        }
    }
    impl clock_resources::Io for Backend {
        fn allocate(&mut self, bytes: u32) -> Result<Option<NonZeroU64>, NvStatus> {
            let index = self.allocations;
            self.allocations += 1;
            if index == self.fail {
                return Ok(None);
            }
            let address = self.next;
            self.next += (u64::from(bytes) + 15) & !15;
            Ok(NonZeroU64::new(address))
        }
        fn zero(&mut self, address: NonZeroU64, bytes: u32) -> Result<(), NvStatus> {
            let offset = (address.get() - GPU) as usize;
            self.bytes[offset..offset + bytes as usize].fill(0);
            Ok(())
        }
        fn free(&mut self, _: NonZeroU64) -> Result<(), NvStatus> {
            Ok(())
        }
        fn load(&mut self, address: u64, width: u8) -> Result<u64, NvStatus> {
            let offset = address.checked_sub(GPU).ok_or(NvStatus(0x40))? as usize;
            let slice = self
                .bytes
                .get(offset..offset + usize::from(width / 8))
                .ok_or(NvStatus(0x40))?;
            Ok(slice
                .iter()
                .enumerate()
                .fold(0, |v, (i, b)| v | (u64::from(*b) << (i * 8))))
        }
        fn store(&mut self, address: u64, width: u8, value: u64) -> Result<(), NvStatus> {
            let offset = address.checked_sub(GPU).ok_or(NvStatus(0x40))? as usize;
            let slice = self
                .bytes
                .get_mut(offset..offset + usize::from(width / 8))
                .ok_or(NvStatus(0x40))?;
            for (i, byte) in slice.iter_mut().enumerate() {
                *byte = (value >> (i * 8)) as u8;
            }
            Ok(())
        }
        fn allocation_failure_notice(&mut self, site: u32) -> Result<(), NvStatus> {
            assert!(!self.unavailable);
            assert!(site == 0x55 || site == 0x60);
            Ok(())
        }
    }
    impl Io for Backend {
        fn validate_owners(&mut self, gpu: NonZeroU64, clock: NonZeroU64) -> Result<(), NvStatus> {
            assert_eq!(gpu.get(), GPU);
            assert_eq!(clock.get(), CLOCK);
            Ok(())
        }
        fn clear_global_98(&mut self) -> Result<(), NvStatus> {
            self.cleared = true;
            Ok(())
        }
        fn registry(&mut self, _: NonZeroU64, key: RegistryKey) -> Result<RegistryValue, NvStatus> {
            if self.unavailable {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            let i = match key {
                RegistryKey::IsoHubMclkSwitch => 0,
                RegistryKey::FbTrainingCmos => 1,
                RegistryKey::FbTrainingCml => 2,
            };
            Ok(if self.missing & (1 << i) != 0 {
                RegistryValue::ProviderFailure(NvStatus(0x51))
            } else {
                RegistryValue::Value(self.values[i])
            })
        }
        fn notice(&mut self, _: &[u64]) -> Result<(), NvStatus> {
            Ok(())
        }
        fn memory_notification_050291(
            &mut self,
            gpu: NonZeroU64,
            owner: u64,
            arg2: u32,
            arg3: u32,
        ) -> Result<(), NvStatus> {
            assert_eq!((gpu.get(), owner, arg2, arg3), (GPU, 0x12345678, 4, 1));
            Ok(())
        }
        fn read_1078(&mut self, _: NonZeroU64) -> Result<u32, NvStatus> {
            Ok(self.strap)
        }
        fn training_record_limit(&self) -> NonZeroU32 {
            NonZeroU32::new(4).unwrap()
        }
    }
    #[test]
    fn full_preinit_matches_original_instructions_with_allocations_and_live_images() {
        for &(case, hash, status, allocations) in ORIGINAL_VECTORS {
            let mut b = Backend::fixture(case);
            assert_eq!(
                initialize(
                    &mut b,
                    NonZeroU64::new(GPU).unwrap(),
                    NonZeroU64::new(CLOCK).unwrap(),
                    NonZeroU32::new(16).unwrap()
                ),
                Ok(NvStatus(status)),
                "case{case}"
            );
            assert!(b.cleared);
            assert_eq!(b.allocations, allocations, "case{case}");
            assert_eq!(b.hash(), hash, "case{case}");
        }
    }
    #[test]
    fn unavailable_registry_retains_real_allocations_and_is_not_executed_absence() {
        let mut b = Backend::fixture(64);
        b.unavailable = true;
        assert_eq!(
            initialize(
                &mut b,
                NonZeroU64::new(GPU).unwrap(),
                NonZeroU64::new(CLOCK).unwrap(),
                NonZeroU32::new(16).unwrap()
            ),
            Err(Failure::Backend(NvStatus::NOT_SUPPORTED))
        );
        assert_eq!(b.allocations, 6);
        assert_ne!(
            clock_resources::Io::load(&mut b, CLOCK + 0x800, 64).unwrap(),
            0
        );
        assert_eq!(
            clock_resources::Io::load(&mut b, CLOCK + 0x1070, 32).unwrap(),
            0
        );
    }
}
