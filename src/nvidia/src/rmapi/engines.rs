//! R620 public RM engine IDs. These are independent of WDDM node ordinals.
use crate::wddm_state::GrPartners;
use nv_win_abi::NvStatus;

pub const CAPACITY: usize = 84;
pub const SIZE: usize = 4 + 4 * CAPACITY;
pub const ATTR_SIZE: usize = 3 * 4 * CAPACITY;
// 621.01 0x14031bdb0, physical RM API with internal handles only.
pub const STUBBED_CE_CMD: u32 = 0x2080_2a06;

/// 1402D1530. Map a resolved hardware selector to the public RM ID.
/// Alternate CE numbers 64..83 are accepted as inputs only.
pub(crate) const fn public_id(selector: u32) -> u32 {
    match selector {
        0..=18 => selector,
        19..=28 => selector + 33,
        29..=39 => selector - 10,
        40 => 63,
        41..=62 => selector - 11,
        63 => 62,
        64..=83 | 0x8000_0000..=u32::MAX => 0,
        _ => 84,
    }
}

/// 1402D1F10. RM accepts both copy engine namespaces. The stored
/// selector is shared with class lookup and the FIFO record table.
pub(crate) const fn internal_id(id: u32) -> u32 {
    match id {
        0..=18 => id,
        19..=29 => id + 10,
        30..=51 => id + 11,
        52..=61 => id - 33,
        62 => 63,
        63 => 40,
        64..=83 => id - 55,
        _ => 84,
    }
}

/// 141942bd0..c84. The WDDM templates address a compact *ordered*
/// list. Do not confuse the template selector with its public engine,
/// or the two GR-associated engines with standalone copy channels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyMap(u64);

impl CopyMap {
    pub fn new(enabled: u64, partners: GrPartners) -> Self {
        let excluded = 1u64.checked_shl(partners.primary).unwrap_or(0)
            | 1u64.checked_shl(partners.secondary).unwrap_or(0);
        Self(enabled & crate::wddm_state::COPY_ENGINES & !excluded)
    }

    pub fn resolve(self, selector: u32) -> Option<u32> {
        let rank = match selector {
            9..=18 => selector - 9,
            52..=61 => selector - 42,
            _ => return None,
        };
        let mut remaining = self.0;
        for _ in 0..rank {
            remaining &= remaining.checked_sub(1)?;
        }
        (remaining != 0).then_some(remaining.trailing_zeros())
    }

    /// 141940920 templates 69..89 and 141942ced. Cloned descriptors
    /// inherit a resolved engine and never participate in this lookup.
    pub fn ordinary(self, role: u32) -> Option<u32> {
        match role {
            0x0b..=0x0d => self.resolve(role - 2),
            _ => None,
        }
    }
}

fn copy_instance(id: u8) -> Option<u8> {
    match id {
        9..=18 => Some(id - 9),
        52..=61 => Some(id - 42),
        64..=83 => Some(id - 64),
        _ => None,
    }
}

pub const ATTR_CMD: u32 = 0x2080_0184;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EngineInventory {
    // WDDM mask selection and the local class constructor consume
    // different projections of the same two 20800147 replies.
    queried: bool,
    partners: Option<GrPartners>,
    related: [Result<u32, NvStatus>; 2],
    ids: [u8; CAPACITY],
    count: u8,
    status: NvStatus,
}

impl EngineInventory {
    pub const EMPTY: Self = Self {
        queried: false,
        partners: None,
        related: [Err(NvStatus::NOT_SUPPORTED); 2],
        ids: [0; CAPACITY],
        count: 0,
        status: NvStatus::NOT_SUPPORTED,
    };

    /// Use the negotiated subdevice, never a caller-provided handle. No
    /// previous boot's inventory survives an incomplete discovery.
    #[inline(never)]
    pub fn discover(
        &mut self,
        mut read: impl FnMut(u32, &mut [u8]) -> Result<NvStatus, NvStatus>,
    ) -> NvStatus {
        *self = Self::EMPTY;
        // The host RM class list excludes CEs without a backing engine.
        // Sync at device startup only. This command can refresh CE state.
        let mut mask = [0; 4];
        self.status = read(STUBBED_CE_CMD, &mut mask).unwrap_or_else(|s| s);
        if self.status != NvStatus::OK {
            return self.status;
        }
        let mut bytes = [0; SIZE];
        self.status = read(
            super::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2,
            &mut bytes,
        )
        .unwrap_or_else(|s| s);
        if self.status == NvStatus::OK {
            self.status = self.load(&bytes, u32::from_le_bytes(mask));
        }
        self.status
    }

    /// R620 Blackwell2 attach at PASSIVE_LEVEL. In 621.47 the 3D class
    /// (CE97) enables both GR0 queries, including on GB203 (14197A9BE,
    /// 1419786CB). Keep their individual statuses for 906F0101.
    pub fn discover_for_wddm(
        &mut self,
        mut read: impl FnMut(u32, &mut [u8]) -> Result<NvStatus, NvStatus>,
    ) -> NvStatus {
        let status = self.discover(&mut read);
        if status == NvStatus::OK {
            self.discover_associations(read);
        }
        status
    }

    /// Resolve the two GR0 associations on the negotiated subdevice.
    /// The caller holds the adapter lifetime guard at PASSIVE_LEVEL.
    /// Never interpret a failed 1404A9BC0's fallback array as success.
    #[inline(never)]
    pub fn discover_associations(
        &mut self,
        mut read: impl FnMut(u32, &mut [u8]) -> Result<NvStatus, NvStatus>,
    ) {
        self.related = [Err(NvStatus::NOT_SUPPORTED); 2];
        self.queried = true;
        self.partners = None;
        let mut scratch = [0; SIZE];
        self.partners = GrPartners::discover(&mut scratch, |cmd, p| {
            if cmd == super::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2 {
                return self.write(p) == NvStatus::OK;
            }
            let queue = crate::le::idx::u32(p, 8) as usize;
            let status = read(cmd, p).unwrap_or_else(|s| s);
            if status != NvStatus::OK {
                self.related[queue] = Err(status);
                return false;
            }
            self.related[queue] = self.resolve_related(p);
            true
        });
    }

    /// 1403D7B40 and 1405AC94F. The traversal tests class presence on
    /// each owner. Its result count retains duplicate associations, even
    /// when a WDDM availability mask would collapse them into one bit.
    fn resolve_related(&self, p: &[u8]) -> Result<u32, NvStatus> {
        let n = crate::le::idx::u32(p, 12) as usize;
        let ids = p[16..]
            .as_chunks::<4>()
            .0
            .get(..n)
            .ok_or(NvStatus::INVALID_DATA)?;
        let mut eligible = ids
            .iter()
            .map(|w| u32::from_le_bytes(*w))
            .filter(|&id| self.registered(internal_id(id)));
        let engine = eligible.next().ok_or(NvStatus(0x40))?;
        if eligible.next().is_some() {
            return Err(NvStatus(0x40));
        }
        Ok(engine)
    }

    pub fn associations_queried(&self) -> bool {
        self.queried
    }
    pub fn gr_partners(&self) -> Option<GrPartners> {
        self.partners
    }
    pub fn gr_related(&self, index: u32) -> Result<u32, NvStatus> {
        self.related
            .get(index as usize)
            .copied()
            .ok_or(NvStatus::INVALID_ARGUMENT)?
    }

    fn load(&mut self, bytes: &[u8; SIZE], stubbed: u32) -> NvStatus {
        let count = crate::le::idx::u32(bytes, 0) as usize;
        if count > CAPACITY {
            return NvStatus(0x40);
        }
        if count == 0 {
            return NvStatus::INVALID_DATA;
        }
        let mut seen = [0u64; 2];
        let mut kept = 0;
        for slot in &bytes[4..].as_chunks::<4>().0[..count] {
            let id = u32::from_le_bytes(*slot) as usize;
            if !(1..CAPACITY).contains(&id) {
                return NvStatus::INVALID_DATA;
            }
            let bit = 1u64 << (id % 64);
            if seen[id / 64] & bit != 0 {
                return NvStatus::INVALID_DATA;
            }
            seen[id / 64] |= bit;
            // 0x14031be68 removes all classes keyed by 0x793ceb00 | i
            // before 0x14012b250 rebuilds the ordered engine list. Project
            // this onto the current physical list, including aliased IDs.
            if copy_instance(id as u8).is_some_and(|i| stubbed & (1u32 << i) != 0) {
                continue;
            }
            self.ids[kept] = id as u8;
            kept += 1;
        }
        if kept == 0 {
            return NvStatus::INVALID_DATA;
        }
        self.count = kept as u8;
        NvStatus::OK
    }

    // 0x14196b520..56f, 0x141957ef8..f15. Membership is computed
    // from the final IDs, including any remapped copy engines.
    pub(crate) fn registered(&self, selector: u32) -> bool {
        self.status == NvStatus::OK
            && self.ids[..usize::from(self.count)]
                .iter()
                .any(|&id| internal_id(u32::from(id)) == selector)
    }

    pub fn copy_map(&self) -> Option<CopyMap> {
        let partners = self.gr_partners()?;
        Some(CopyMap::new(self.mask()[0], partners))
    }

    pub fn mask(&self) -> [u64; 2] {
        let mut bits = [0; 2];
        for &id in &self.ids[..self.count as usize] {
            bits[usize::from(id / 64)] |= 1u64 << (id % 64);
        }
        bits
    }

    /// Wire size of both `NV2080_CTRL_GPU_GET_ENGINES_PARAMS` (`0x2080_0123`) and
    /// `NV2080_CTRL_GPU_GET_ENGINE_CLASSLIST_PARAMS` (`0x2080_0124`): 16 bytes.
    pub const V1_SIZE: usize = 16;

    pub fn write(&self, out: &mut [u8]) -> NvStatus {
        if out.len() != SIZE {
            return NvStatus::INVALID_ARGUMENT;
        }
        if self.status != NvStatus::OK {
            return self.status;
        }
        crate::le::idx::put_u32(out, 0, u32::from(self.count));
        for (slot, &id) in out[4..].as_chunks_mut::<4>().0.iter_mut().zip(&self.ids) {
            *slot = u32::from(id).to_le_bytes();
        }
        NvStatus::OK
    }

    /// Snapshots discovered engine IDs as little-endian `u32` words for the
    /// `PASSIVE_LEVEL` `NV2080_CTRL_CMD_GPU_GET_ENGINES` (`0x2080_0123`) user-copy path (#297).
    pub fn write_v1_list_bytes(&self, out: &mut [u8; CAPACITY * 4]) -> Result<usize, NvStatus> {
        if self.status != NvStatus::OK {
            return Err(self.status);
        }
        let n = usize::from(self.count);
        for (slot, &id) in out.as_chunks_mut::<4>().0.iter_mut().zip(&self.ids[..n]) {
            *slot = u32::from(id).to_le_bytes();
        }
        Ok(n)
    }

    /// Stock `subdeviceCtrlCmdGpuGetEngines_IMPL` (`0x2080_0123`, 16 B: `+0x00 engineCount`,
    /// `+0x08 engineList NvP64`, issue `#297`):
    /// - `engineList == 0`: writes `engineCount` and returns `OK`.
    /// - `engineList != 0 && engineCount < count`: returns `BUFFER_TOO_SMALL` (`0x02`) untouched.
    /// - `engineList != 0 && engineCount >= count`: caller must marshal `engineList` at `PASSIVE_LEVEL`.
    pub fn write_v1(&self, params: &mut [u8]) -> NvStatus {
        if params.len() != Self::V1_SIZE {
            return NvStatus(0x3a);
        }
        if self.status != NvStatus::OK {
            return self.status;
        }
        let count = u32::from(self.count);
        let requested = crate::le::idx::u32(params, 0);
        let list_ptr = crate::le::idx::u64(params, 8);
        if list_ptr == 0 {
            crate::le::idx::put_u32(params, 0, count);
            return NvStatus::OK;
        }
        if requested < count {
            return NvStatus::BUFFER_TOO_SMALL;
        }
        NvStatus::NOT_SUPPORTED
    }

    /// Stock `subdeviceCtrlCmdGpuGetEngineClasslist_IMPL` (`0x2080_0124`, 16 B:
    /// `+0x00 engineType`, `+0x04 numClasses`, `+0x08 classList NvP64`, issue `#297`):
    /// `NV2080_ENGINE_TYPE_NULL` (`0`), out-of-range engine IDs, and engines absent from the
    /// discovered inventory return `INVALID_ARGUMENT` (`0x1f`) via `gpuXlateClientEngineIdToEngDesc`.
    pub fn check_engine_classlist(&self, params: &[u8]) -> NvStatus {
        if params.len() != Self::V1_SIZE {
            return NvStatus(0x3a);
        }
        let engine_type = crate::le::idx::u32(params, 0);
        if engine_type == 0 || engine_type >= CAPACITY as u32 {
            return NvStatus::INVALID_ARGUMENT;
        }
        if self.status == NvStatus::OK && !self.registered(internal_id(engine_type)) {
            return NvStatus::INVALID_ARGUMENT;
        }
        NvStatus::NOT_SUPPORTED
    }

    /// CPU comparison only. A separate compact KMT query supplies membership,
    /// never the ordered answer under test. 621.01 enabled discovery records
    /// at 0x140eabbb0 in order after translation at 0x1402d1530.
    /// Reject ambiguous aliases and unrecognized bits instead of losing them.
    pub fn from_compact_mask(mut mask: [u64; 2]) -> Result<Self, NvStatus> {
        let mut inv = Self::EMPTY;
        let order = (1..=18u8)
            .chain(52..=61)
            .chain(19..=26)
            .chain([35, 27, 28, 29, 63, 34, 38])
            .chain(43..=51)
            .chain([62]);
        for base in order {
            let alias = copy_instance(base);
            let id = if let Some(bit) = alias.filter(|bit| mask[1] & (1u64 << bit) != 0) {
                mask[1] &= !(1u64 << bit);
                64 + bit
            } else if mask[0] & (1u64 << base) != 0 {
                mask[0] &= !(1u64 << base);
                base
            } else {
                continue;
            };
            inv.ids[inv.count as usize] = id;
            inv.count += 1;
        }
        if mask != [0, 0] || inv.count == 0 {
            return Err(NvStatus::INVALID_DATA);
        }
        inv.status = NvStatus::OK;
        Ok(inv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enumeration_order_and_compact_mask() {
        let bits = [
            (1 << 1) | (1 << 19) | (1 << 35) | (1 << 27) | (1 << 63) | (1 << 34) | (1 << 62),
            1 | (1 << 19),
        ];
        let expected = [1, 64, 83, 19, 35, 27, 63, 34, 62];
        let inv = EngineInventory::from_compact_mask(bits).unwrap();
        assert_eq!(inv.mask(), bits);
        let mut out = [0xcc; SIZE];
        assert_eq!(inv.write(&mut out), NvStatus::OK);
        assert_eq!(out[0], expected.len() as u8);
        for (i, x) in expected.iter().enumerate() {
            assert_eq!(out[4 + i * 4], *x);
        }
        assert!(out[4 + expected.len() * 4..].iter().all(|&x| x == 0));
        for bad in [
            [1 << 9, 1],
            [1 << 52, 1 << 10],
            [0, 1 << 20],
            [1, 0],
            [0, 0],
        ] {
            assert!(EngineInventory::from_compact_mask(bad).is_err());
        }
    }
    #[test]
    fn refresh_copy_classes_before_enumeration() {
        let mut inv = EngineInventory::EMPTY;
        let ids = [1, 9, 10, 18, 52, 54, 61, 19, 35, 63];
        for mask in [0x8008_0401u32, 0] {
            let mut calls = 0;
            let status = inv.discover(|cmd, p| {
                assert!(p.iter().all(|&x| x == 0));
                match calls {
                    0 => {
                        assert_eq!((cmd, p.len()), (0x20802a06, 4));
                        p.copy_from_slice(&mask.to_le_bytes());
                    }
                    1 => {
                        assert_eq!((cmd, p.len()), (0x20800170, SIZE));
                        p[0] = ids.len() as u8;
                        for (slot, &id) in p[4..].as_chunks_mut::<4>().0.iter_mut().zip(&ids) {
                            slot[0] = id;
                        }
                    }
                    _ => unreachable!(),
                }
                calls += 1;
                Ok(NvStatus::OK)
            });
            assert_eq!((status, calls), (NvStatus::OK, 2));
            let kept: &[u8] = if mask == 0 {
                &ids
            } else {
                &[1, 10, 18, 54, 19, 35, 63]
            };
            assert_eq!(&inv.ids[..usize::from(inv.count)], kept);
            assert!(inv.ids[kept.len()..].iter().all(|&x| x == 0));
        }
        assert_eq!(
            inv.discover(|cmd, p| {
                if cmd == STUBBED_CE_CMD {
                    p.copy_from_slice(&0x80001u32.to_le_bytes());
                } else {
                    p[0] = 4;
                    p[4] = 64;
                    p[8] = 74;
                    p[12] = 83;
                    p[16] = 1;
                }
                Ok(NvStatus::OK)
            }),
            NvStatus::OK
        );
        assert_eq!(inv.mask(), [2, 1 << 10]);
        assert_eq!(
            inv.discover(|cmd, _| Ok(if cmd == STUBBED_CE_CMD {
                NvStatus::OK
            } else {
                NvStatus::NOT_SUPPORTED
            })),
            NvStatus::NOT_SUPPORTED
        );
        assert_eq!(inv.mask(), [0, 0]);
        assert_eq!(
            inv.discover(|cmd, _| {
                assert_eq!(cmd, STUBBED_CE_CMD);
                Ok(NvStatus::INVALID_ARGUMENT)
            }),
            NvStatus::INVALID_ARGUMENT
        );
        assert_eq!(inv.mask(), [0, 0]);
    }
    #[test]
    fn gb203_attach_resolves_the_paging_copy_engine() {
        use crate::rmapi::{channel_engine, ChannelEngine};

        // 10de:2c05 inventory at the failed node 5 submit; synthetic GR partners.
        let ids = [1, 9, 13, 14, 19, 28, 29, 34, 38, 44, 51];
        let mut inv = EngineInventory::EMPTY;
        let mut calls = [STUBBED_CE_CMD, 0x2080_0170, 0x2080_0147, 0x2080_0147].into_iter();
        let status = inv.discover_for_wddm(|cmd, p| {
            assert_eq!(calls.next(), Some(cmd));
            match cmd {
                STUBBED_CE_CMD => {}
                0x2080_0170 => {
                    p[0] = ids.len() as u8;
                    for (slot, id) in p[4..].as_chunks_mut::<4>().0.iter_mut().zip(ids) {
                        slot[0] = id;
                    }
                }
                0x2080_0147 => {
                    p[12] = 1;
                    p[16] = [9, 14][p[8] as usize];
                }
                _ => unreachable!(),
            }
            Ok(NvStatus::OK)
        });
        assert_eq!(status, NvStatus::OK);
        assert_eq!(channel_engine(5, Some(&inv)), Some(ChannelEngine::Copy(13)));
        assert_eq!(calls.next(), None);

        let status = inv.discover_for_wddm(|cmd, _| {
            assert_eq!(cmd, STUBBED_CE_CMD);
            Err(NvStatus::TIMEOUT)
        });
        assert_eq!(status, NvStatus::TIMEOUT);
        assert!(!inv.associations_queried());
        assert_eq!(channel_engine(5, Some(&inv)), None);
    }

    #[test]
    fn stale_or_partial_discovery_is_never_published() {
        let mut inv = EngineInventory::EMPTY;
        let mut out = [0xaa; SIZE];
        assert_eq!(
            inv.discover(|cmd, p| {
                if cmd == STUBBED_CE_CMD {
                    return Ok(NvStatus::OK);
                }
                assert_eq!((cmd, p.len()), (0x20800170, 0x154));
                p[0] = 2;
                p[4] = 72;
                p[8] = 1;
                Ok(NvStatus::OK)
            }),
            NvStatus::OK
        );
        assert_eq!(inv.mask(), [2, 256]);
        assert_eq!(inv.write(&mut out[..8]), NvStatus::INVALID_ARGUMENT);
        assert_eq!(
            inv.discover(|_, _| Err(NvStatus::TIMEOUT)),
            NvStatus::TIMEOUT
        );
        assert_eq!(inv.mask(), [0, 0]);
        assert_eq!(inv.write(&mut out), NvStatus::TIMEOUT);
        for (count, a, b) in [
            (0, 0, 0),
            (2, 1, 1),
            (1, 84, 0),
            (2, 1, 0),
            (1, 128, 0),
            (85, 0, 0),
        ] {
            let status = inv.discover(|cmd, p| {
                if cmd == STUBBED_CE_CMD {
                    return Ok(NvStatus::OK);
                }
                p[0] = count;
                p[4] = a;
                p[8] = b;
                Ok(NvStatus::OK)
            });
            assert_ne!(status, NvStatus::OK);
            assert_eq!(inv.mask(), [0, 0]);
            assert_eq!(inv.write(&mut out), status);
        }
        assert_eq!(out, [0xaa; SIZE]);
    }
}

#[cfg(test)]
#[test]
fn compact_response_and_user_controls_share_an_inventory() {
    let mut server = super::RmServer::new();
    let mut out = [0; SIZE];
    let cmd = super::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2;
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd, &mut out),
        NvStatus::NOT_SUPPORTED
    );
    server.engines = EngineInventory::from_compact_mask([2, 1 << 4]).unwrap();
    assert_eq!(
        server.dispatch_control_params(None, 1, 1, cmd, &mut out),
        NvStatus::INVALID_CLIENT
    );
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd, &mut out),
        NvStatus::OK
    );
    assert_eq!([out[0], out[4], out[8]], [2, 1, 68]);
    let mut compact = [0; nv_win_abi::wddm::UMDRIVERPRIVATE_COMPACT_SIZE];
    super::fill_umdriver_private_with_inventory(
        None,
        1,
        0x600,
        server.cpu_info(),
        &server.engines,
        0,
        &mut compact,
    )
    .unwrap();
    assert_eq!(&compact[0x1c..0x24], &2u64.to_le_bytes());
    assert_eq!(&compact[0x24..0x2c], &16u64.to_le_bytes());
    extern crate std;
    let mut full = std::vec![0xcc;nv_win_abi::wddm::UMDRIVERPRIVATE_SIZE_621];
    for (bytes, mib) in [
        (0, 0u32),
        ((9u64 << 20) - 1, 8),
        (9 << 20, 16),
        (u64::MAX, 0),
    ] {
        super::fill_umdriver_private_with_inventory(
            None,
            1,
            0x600,
            server.cpu_info(),
            &server.engines,
            bytes,
            &mut full,
        )
        .unwrap();
        assert_eq!(&full[0x48..0x4c], &mib.to_le_bytes());
        assert_eq!(&full[0x1d3..0x1e3], &compact[0x1c..0x2c]);
    }
    let mut attrs = [0xcc; ATTR_SIZE];
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, ATTR_CMD, &mut attrs),
        NvStatus(0x1b)
    );
    assert_eq!(attrs, [0xcc; ATTR_SIZE]);
    server.init_zeroed();
    assert_eq!(server.engines.mask(), [0, 0]);
}

#[test]
fn get_engines_v1_and_engine_classlist_match_stock() {
    let mut server = super::RmServer::new();
    let cmd_v2 = super::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES_V2;
    let cmd_v1 = super::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINES;
    let cmd_cls = super::controls::cmd::NV2080_CTRL_CMD_GPU_GET_ENGINE_CLASSLIST;

    let mut inv_reply = [0u8; SIZE];
    inv_reply[0..4].copy_from_slice(&3u32.to_le_bytes());
    inv_reply[4..8].copy_from_slice(&1u32.to_le_bytes()); // GR0
    inv_reply[8..12].copy_from_slice(&9u32.to_le_bytes()); // COPY0
    inv_reply[12..16].copy_from_slice(&13u32.to_le_bytes()); // COPY4
    assert_eq!(
        server.engines.discover(|c, out| {
            if c == STUBBED_CE_CMD {
                out.copy_from_slice(&0u32.to_le_bytes());
            } else if c == cmd_v2 {
                out.copy_from_slice(&inv_reply);
            }
            Ok(NvStatus::OK)
        }),
        NvStatus::OK
    );

    // 0x2080_0123 with engineList == NULL returns engineCount = 3 and status OK.
    let mut p = [0u8; EngineInventory::V1_SIZE];
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd_v1, &mut p),
        NvStatus::OK
    );
    assert_eq!(u32::from_le_bytes(p[0..4].try_into().unwrap()), 3);

    // 0x2080_0123 with engineList != NULL and engineCount = 2 < 3 returns BUFFER_TOO_SMALL (0x02) untouched.
    let mut small = [0u8; EngineInventory::V1_SIZE];
    small[0..4].copy_from_slice(&2u32.to_le_bytes());
    small[8..16].copy_from_slice(&0x20000u64.to_le_bytes());
    let before = small;
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd_v1, &mut small),
        NvStatus::BUFFER_TOO_SMALL
    );
    assert_eq!(small, before);

    // Wrong parameter size returns INVALID_PARAM_STRUCT (0x3a).
    let mut short = [0u8; 8];
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd_v1, &mut short),
        NvStatus(0x3a)
    );

    // write_v1_list_bytes exports the 3 engine IDs in order.
    let mut list_bytes = [0u8; CAPACITY * 4];
    assert_eq!(server.engines.write_v1_list_bytes(&mut list_bytes), Ok(3));
    assert_eq!(
        [
            u32::from_le_bytes(list_bytes[0..4].try_into().unwrap()),
            u32::from_le_bytes(list_bytes[4..8].try_into().unwrap()),
            u32::from_le_bytes(list_bytes[8..12].try_into().unwrap()),
        ],
        [1, 9, 13]
    );

    // 0x2080_0124 with zero input (NV2080_ENGINE_TYPE_NULL) or absent engine returns INVALID_ARGUMENT (0x1f).
    let mut zero_cls = [0u8; EngineInventory::V1_SIZE];
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd_cls, &mut zero_cls),
        NvStatus::INVALID_ARGUMENT
    );
    let mut missing_cls = [0u8; EngineInventory::V1_SIZE];
    missing_cls[0..4].copy_from_slice(&10u32.to_le_bytes());
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd_cls, &mut missing_cls),
        NvStatus::INVALID_ARGUMENT
    );
    // Registered engine returns NOT_SUPPORTED (class list query not yet populated).
    let mut present_cls = [0u8; EngineInventory::V1_SIZE];
    present_cls[0..4].copy_from_slice(&1u32.to_le_bytes());
    assert_eq!(
        server.dispatch_control_params(None, 0, 0, cmd_cls, &mut present_cls),
        NvStatus::NOT_SUPPORTED
    );
}
