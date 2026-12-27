//! Original020155 pool construction/publish/reset lifecycle. Full020153 image
//! production is concrete in clock_level; canonical graph/provider ownership
//! must still be bound before any actual pool publication.
//! Existing type200 storage is looked up, never invented or allocated here.
use super::clock_pool::{self, Io as PoolIo, PoolId};
use nv_win_abi::NvStatus;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParentId(pub core::num::NonZeroU32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub index: u8,
    pub offset: usize,
    pub predecessor: Option<usize>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistryValue {
    Value(u32),
    ProviderFailure(NvStatus),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Backend(NvStatus),
    Reset(clock_pool::Error),
}
pub trait Io: PoolIo {
    /// Actual GPU1f70 handle, captured before lookup and construction. None is
    /// an observed null pointer, not a missing/unavailable provider.
    fn parent_1f70(&mut self) -> Result<Option<ParentId>, NvStatus>;
    /// Read live190a only after levels/registry, from the captured parent.
    fn parent_190a(&mut self, parent: ParentId) -> Result<bool, NvStatus>;
    /// Original029329 linked object store lookup at ClockManager800,type200.
    /// Missing required preallocated storage is an outer error, never an empty
    /// new pool or an implicit zero allocation.
    fn lookup_type200(&mut self) -> Result<PoolId, NvStatus>;
    /// Execute the ENTIRE selected020153 level factory via clock_level::Producer
    /// with actual parent/VBIOS/memory/clock state, then retain actual node/object
    /// bindings. Unavailable ownership/provider stages must fail. The isolated
    /// native helper subgraph alone cannot return Ok or substitute for this body.
    fn construct_level(&mut self, pool: PoolId, level: Level) -> Result<(), NvStatus>;
    /// Outer Err=unavailable provider. ProviderFailure=actually executed failed
    /// original registry read, which takes the original ffffffff fallback.
    fn rm_clk2_enable(&mut self) -> Result<RegistryValue, NvStatus>;
    fn protected_slots_1498(&mut self) -> Result<u64, NvStatus>;
    fn registry_value_notice(&mut self, value: u32) -> Result<(), NvStatus>;
    fn disabled_slot_notice(&mut self, slot: usize, protected: u64) -> Result<(), NvStatus>;
    fn existing_pool_notice(&mut self, pool: PoolId) -> Result<(), NvStatus>;
    /// Actual ClockManager8a0 ownership publication; retain all backing resources
    /// through reset/removal. No successful stub or partially built pool.
    fn publish_pool(&mut self, pool: PoolId) -> Result<(), NvStatus>;
}
// Original020198 for exactly one-bit requests from020155. No general mask
// inference or assumed contiguous slot order (bit13=>21,bit21=>26).
const BIT_SLOT: [usize; 32] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 21, 14, 15, 16, 17, 18, 19, 20, 26, 22, 23, 24, 25,
    31, 32, 33, 34, 35, 36,
];
pub fn initialize<B: Io>(io: &mut B) -> Result<(), Error> {
    let current = io.current_pool().map_err(Error::Backend)?;
    if current.is_none() {
        let parent = io.parent_1f70().map_err(Error::Backend)?;
        let pool = io.lookup_type200().map_err(Error::Backend)?;
        for index in 0..8_u8 {
            let offset = 0x910 + usize::from(index) * 0x5370;
            io.construct_level(
                pool,
                Level {
                    index,
                    offset,
                    predecessor: if index == 0 {
                        None
                    } else {
                        Some(offset - 0x5370)
                    },
                },
            )
            .map_err(Error::Backend)?;
        }
        let mut enable = match io.rm_clk2_enable().map_err(Error::Backend)? {
            RegistryValue::Value(v) => {
                io.registry_value_notice(v).map_err(Error::Backend)?;
                v
            }
            RegistryValue::ProviderFailure(status) => {
                if status == NvStatus::OK {
                    return Err(Error::Backend(NvStatus(0x40)));
                }
                u32::MAX
            }
        };
        if match parent {
            None => true,
            Some(p) => io.parent_190a(p).map_err(Error::Backend)?,
        } {
            enable &= !0x40;
        }
        for (bit, slot) in BIT_SLOT.into_iter().enumerate() {
            if enable & (1_u32 << bit) == 0 {
                let protected = io.protected_slots_1498().map_err(Error::Backend)?;
                if (protected >> slot) & 1 == 0 {
                    if io.pool(pool).map_err(Error::Backend)?.slots[0][slot].is_some() {
                        io.disabled_slot_notice(slot, protected)
                            .map_err(Error::Backend)?;
                    }
                    let p = io.pool(pool).map_err(Error::Backend)?;
                    for level in &mut p.slots {
                        level[slot] = None;
                    }
                }
            }
        }
        io.pool(pool).map_err(Error::Backend)?.depth = 8;
        io.publish_pool(pool).map_err(Error::Backend)?;
    } else if let Some(pool) = current {
        io.existing_pool_notice(pool).map_err(Error::Backend)?;
    }
    // Originalselected+218=021074. A reset failure retains actual publication /
    // prior state, rather than reporting success or inventing teardown.
    clock_pool::reset_present(io).map_err(Error::Reset)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use clock_pool::{MethodId, Node, NodeId, Object, ObjectId, Pool, Record, LEVELS, SLOTS};
    use core::num::NonZeroU32;
    use std::vec::Vec;
    include!("clock_factory_oracle.rs");
    fn nz(v: u32) -> NonZeroU32 {
        NonZeroU32::new(v).unwrap()
    }
    struct Store {
        pool: Pool,
        nodes: Vec<Node>,
        objects: Vec<Object>,
        current: Option<PoolId>,
        seed: u32,
        parent: u8,
        registry_fail: bool,
        lookups: u32,
        registry_reads: u32,
        levels: Vec<Level>,
        trace: Vec<u32>,
        publish: u32,
        fail_level: Option<u8>,
        fail_callback: Option<usize>,
        missing_registry: bool,
    }
    impl PoolIo for Store {
        fn current_pool(&mut self) -> Result<Option<PoolId>, NvStatus> {
            Ok(self.current)
        }
        fn pool(&mut self, id: PoolId) -> Result<&mut Pool, NvStatus> {
            assert_eq!(id.0.get(), 1);
            Ok(&mut self.pool)
        }
        fn node(&mut self, id: NodeId) -> Result<&mut Node, NvStatus> {
            self.nodes
                .get_mut(id.0.get() as usize - 1)
                .ok_or(NvStatus::NOT_SUPPORTED)
        }
        fn object(&mut self, id: ObjectId) -> Result<&mut Object, NvStatus> {
            self.objects
                .get_mut(id.0.get() as usize - 1)
                .ok_or(NvStatus::NOT_SUPPORTED)
        }
        fn deactivate(&mut self, id: ObjectId, method: MethodId) -> Result<(), NvStatus> {
            assert_eq!(method.0.get(), 1);
            if self.fail_callback == Some(self.trace.len()) {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            self.trace.push(id.0.get());
            Ok(())
        }
    }
    impl Io for Store {
        fn registry_value_notice(&mut self, _value: u32) -> Result<(), NvStatus> {
            Ok(())
        }
        fn disabled_slot_notice(&mut self, _slot: usize, _protected: u64) -> Result<(), NvStatus> {
            Ok(())
        }
        fn existing_pool_notice(&mut self, _pool: PoolId) -> Result<(), NvStatus> {
            Ok(())
        }

        fn parent_1f70(&mut self) -> Result<Option<ParentId>, NvStatus> {
            Ok((self.parent != 0).then_some(ParentId(nz(1))))
        }
        fn parent_190a(&mut self, id: ParentId) -> Result<bool, NvStatus> {
            assert_eq!(id.0.get(), 1);
            Ok(self.parent == 2)
        }
        fn lookup_type200(&mut self) -> Result<PoolId, NvStatus> {
            self.lookups += 1;
            Ok(PoolId(nz(1)))
        }
        fn construct_level(&mut self, id: PoolId, level: Level) -> Result<(), NvStatus> {
            assert_eq!(id.0.get(), 1);
            assert_eq!(usize::from(level.index), self.levels.len());
            assert_eq!(level.offset, 0x910 + usize::from(level.index) * 0x5370);
            assert_eq!(
                level.predecessor,
                if level.index == 0 {
                    None
                } else {
                    Some(level.offset - 0x5370)
                }
            );
            self.levels.push(level);
            if self.fail_level == Some(level.index) {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            populate(self, usize::from(level.index));
            Ok(())
        }
        fn rm_clk2_enable(&mut self) -> Result<RegistryValue, NvStatus> {
            self.registry_reads += 1;
            if self.missing_registry {
                return Err(NvStatus::NOT_SUPPORTED);
            }
            Ok(if self.registry_fail {
                RegistryValue::ProviderFailure(NvStatus(0x51))
            } else {
                RegistryValue::Value(self.seed.wrapping_mul(0x9e3779b9) ^ 0xa5a55a5a)
            })
        }
        fn protected_slots_1498(&mut self) -> Result<u64, NvStatus> {
            Ok((u64::from(self.seed.wrapping_mul(0x12345)) << 17) ^ 0x0000000123456789)
        }
        fn publish_pool(&mut self, id: PoolId) -> Result<(), NvStatus> {
            assert_eq!(self.pool.depth, 8);
            assert!(self.current.is_none());
            assert_eq!(self.levels.len(), 8);
            self.current = Some(id);
            self.publish += 1;
            Ok(())
        }
    }
    fn populate(io: &mut Store, level: usize) {
        for slot in 0..SLOTS {
            let i = level * SLOTS + slot;
            io.pool.slots[level][slot] = if io.seed == 0 || (i * 13 + io.seed as usize * 7) % 5 < 2
            {
                Some(NodeId(nz(i as u32 + 1)))
            } else {
                None
            };
        }
    }
    fn store(existing: bool, parent: u8, registry_fail: bool, seed: u32) -> Store {
        let mut io = Store {
            pool: Pool {
                records: core::array::from_fn(|i| Record {
                    valid: if i % 4 == (seed & 3) as usize {
                        0
                    } else {
                        0x10203040 + i as u32
                    },
                    word_4: 0x23456789 + i as u32,
                    word_8: 0x87654321 ^ i as u32,
                    flags_c: 0x89abcdef ^ (seed << 8) ^ i as u32,
                }),
                slots: [[None; SLOTS]; LEVELS],
                depth: if existing { (seed % 9) as u8 } else { 0 },
                word_820: 0x1122334455667788,
                word_828: 0xaabbccddeeff0011,
            },
            nodes: (0..LEVELS * SLOTS)
                .map(|i| Node {
                    object: Some(ObjectId(nz(i as u32 + 1))),
                    flags_28: 0xa5 ^ (i * 3 + seed as usize) as u8,
                })
                .collect(),
            objects: (0..LEVELS * SLOTS)
                .map(|_| Object {
                    method_8: Some(MethodId(nz(1))),
                })
                .collect(),
            current: existing.then_some(PoolId(nz(1))),
            seed,
            parent,
            registry_fail,
            lookups: 0,
            registry_reads: 0,
            levels: Vec::new(),
            trace: Vec::new(),
            publish: 0,
            fail_level: None,
            fail_callback: None,
            missing_registry: false,
        };
        if existing {
            for level in 0..LEVELS {
                populate(&mut io, level);
            }
        }
        io
    }
    fn mix(hash: &mut u64, value: u32) {
        for b in value.to_le_bytes() {
            *hash = (*hash ^ u64::from(b)).wrapping_mul(1099511628211);
        }
    }
    #[test]
    fn original_c_1536_parent_lifecycle_policy_and_reset_cases() {
        let mut hash = 14695981039346656037_u64;
        let mut cases = 0;
        for existing in [false, true] {
            for parent in 0..3 {
                for registry_fail in [false, true] {
                    for seed in 0..128 {
                        let mut io = store(existing, parent, registry_fail, seed);
                        initialize(&mut io).unwrap();
                        for id in &io.trace {
                            mix(&mut hash, *id);
                        }
                        for v in [
                            io.lookups,
                            io.registry_reads,
                            io.levels.len() as u32,
                            u32::from(io.current.is_some()),
                            u32::from(io.pool.depth),
                        ] {
                            mix(&mut hash, v);
                        }
                        for r in &io.pool.records {
                            for v in [r.valid, r.word_4, r.word_8, r.flags_c] {
                                mix(&mut hash, v);
                            }
                        }
                        for (i, n) in io.nodes.iter().enumerate() {
                            mix(&mut hash, u32::from(n.flags_28));
                            mix(
                                &mut hash,
                                io.pool.slots[i / SLOTS][i % SLOTS].map_or(0, |id| id.0.get()),
                            );
                        }
                        for v in [io.pool.word_820, io.pool.word_828] {
                            mix(&mut hash, v as u32);
                            mix(&mut hash, (v >> 32) as u32);
                        }
                        assert_eq!(io.publish, u32::from(!existing));
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, ORIGINAL_CASES);
        assert_eq!(hash, ORIGINAL_HASH);
    }
    #[test]
    fn unresolved_level_or_registry_never_publishes_partial_pool() {
        let mut io = store(false, 1, false, 0);
        io.fail_level = Some(3);
        assert_eq!(
            initialize(&mut io),
            Err(Error::Backend(NvStatus::NOT_SUPPORTED))
        );
        assert_eq!(io.levels.len(), 4);
        assert!(io.current.is_none());
        assert_eq!(io.registry_reads, 0);
        assert_eq!(io.publish, 0);
        assert!(io.trace.is_empty());
        assert!(io.pool.slots[2].iter().all(Option::is_some));
        assert!(io.pool.slots[3].iter().all(Option::is_none));
        let mut io = store(false, 1, false, 0);
        io.missing_registry = true;
        assert_eq!(
            initialize(&mut io),
            Err(Error::Backend(NvStatus::NOT_SUPPORTED))
        );
        assert_eq!(io.levels.len(), 8);
        assert!(io.current.is_none());
        assert_eq!(io.publish, 0);
    }
    #[test]
    fn unavailable_reset_retains_original_published_state_and_completed_nodes() {
        let mut io = store(false, 1, true, 0);
        io.fail_callback = Some(1);
        assert_eq!(
            initialize(&mut io),
            Err(Error::Reset(clock_pool::Error::Backend(
                NvStatus::NOT_SUPPORTED
            )))
        );
        assert_eq!(io.publish, 1);
        assert!(io.current.is_some());
        assert_eq!(io.pool.depth, 8);
        assert_eq!(io.trace, [260]);
        assert_eq!(io.pool.records[1].flags_c, 0x89abcd01);
        assert_eq!(io.pool.word_820, 0x1122334455667788);
    }
}
