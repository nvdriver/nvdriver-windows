//! Legacy reset dependencies and engine progress. Only a role selects
//! a group. The returned bits are logical node ordinals.
const GRAPHICS: u64 = 0x0000_0010_01c0_0003;
const MULTIMEDIA: u64 = 0x0fe0_7fef_c438_0404;
const SINGLE: u64 = 0x0000_0000_2201_f800;

fn member(mask: u64, role: u32) -> bool {
    role < 64 && mask & (1u64 << role) != 0
}

/// Topology fields at 3058h and 305ch. The preferred descriptor is
/// looked up in the role map, independently of the ordinal scan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Paging {
    pub ordinal: u32,
    pub mirror: Option<u32>,
    adjust: bool,
}

impl Paging {
    /// 141944d00. A missing capability or candidate leaves both caller
    /// fields untouched. Flags 19 and 25 do not disqualify a candidate.
    pub const fn select(roles: &[u32], preferred: u32, caps: u64, model: u32) -> Option<Self> {
        if caps & (1 << 25) == 0 {
            return None;
        }
        let mut ordinal = preferred;
        if ordinal as usize >= roles.len() {
            ordinal = 0;
            loop {
                if ordinal as usize >= roles.len() {
                    return None;
                }
                if matches!(roles[ordinal as usize], 0x0b..=0x10 | 0x1d) {
                    break;
                }
                ordinal += 1;
            }
        }
        Some(Self {
            ordinal,
            mirror: if model >= 0x2100 { Some(ordinal) } else { None },
            adjust: caps & (1 << 50) != 0,
        })
    }

    /// 141944e45..e82. This updates descriptor +4 only. The attachment
    /// at +30 is normalized separately when constructing a clone.
    pub const fn flags(self, node: u32, original: u32) -> u32 {
        if self.adjust && node == self.ordinal && original & 0x0208_0000 == 0 {
            (original & !0x4000) | 4
        } else {
            original
        }
    }
}

/// 1419a98f1..9ad9 and the two selector tables immediately after it.
/// The Windows callback supplies an ordinal into the active node list.
pub fn dependent_mask(roles: &[u32], node: u32) -> Option<u64> {
    let selected = *roles.get(node as usize)?;
    let group = if member(GRAPHICS, selected) {
        GRAPHICS
    } else if member(MULTIMEDIA, selected) {
        MULTIMEDIA
    } else if member(SINGLE, selected) {
        return Some(1u64.wrapping_shl(node));
    } else {
        return Some(1u64.wrapping_shl(roles.len() as u32).wrapping_sub(1));
    };
    Some(roles.iter().enumerate().fold(0u64, |mask, (index, &role)| {
        if member(group, role) {
            mask | 1u64.wrapping_shl(index as u32)
        } else {
            mask
        }
    }))
}

/// 141903b62, 141903df0 and 14196e8e4..91f. X+235.4 is
/// independent of the conditional class-five X+234.5.
pub const fn timeout_ms(extended: bool, cap38: bool, compute: bool) -> u32 {
    if !extended {
        2000
    } else if cap38 && compute {
        u32::MAX
    } else {
        60000
    }
}

/// 14196e830..948. The first pending record requires adapter,
/// device, context and channel. A missing reference bypasses the
/// detector. The signed delta and final unsigned comparison are
/// significant for counter wrap, including negative clock samples.
#[derive(Clone, Copy, Default)]
pub struct Progress {
    pub submitted: u32,
    pub processed: u32,
    pub issue_ticks: Option<u64>,
    pub completion_ticks: u64,
    pub limit_ms: u32,
}

impl Progress {
    pub fn timed_out(self, now: i64, frequency: i64) -> bool {
        if self.submitted.wrapping_sub(self.processed) as i32 <= 0 || frequency <= 0 {
            return false;
        }
        let Some(issue) = self.issue_ticks else {
            return false;
        };
        let start = (issue as i64).max(self.completion_ticks as i64);
        let elapsed = now.wrapping_sub(start).wrapping_mul(1000) / frequency;
        elapsed as u32 >= self.limit_ms
    }

    pub fn status(self, old: u32, now: i64, frequency: i64) -> u32 {
        (old & !1) | u32::from(!self.timed_out(now, frequency))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_use_ordinal_bits_in_the_supplied_order() {
        let nodes = [11, 1, 0x36, 2, 0x17, 0x18, 0x24, 0x1d, 0x3b, 0x3c];
        for (n, expected) in [
            (0, 1),
            (1, 0x72),
            (2, 0x10c),
            (3, 0x10c),
            (4, 0x72),
            (5, 0x72),
            (6, 0x72),
            (7, 128),
            (8, 0x10c),
            (9, 1023),
        ] {
            assert_eq!(dependent_mask(&nodes, n), Some(expected));
        }
        assert_eq!(dependent_mask(&nodes, 10), None);
    }

    #[test]
    fn status_uses_the_later_progress_sample_and_preserves_upper_bits() {
        let p = Progress {
            submitted: 0,
            processed: u32::MAX,
            issue_ticks: Some(100),
            completion_ticks: 300,
            limit_ms: 2000,
        };
        assert_eq!(p.status(0x82, 2299, 1000), 0x83);
        assert_eq!(p.status(0x83, 2300, 1000), 0x82);
        assert_eq!(p.status(0x83, 299, 1000), 0x82);
        for (extended, cap, compute, ms) in [
            (false, true, true, 2000),
            (true, false, true, 60000),
            (true, true, false, 60000),
            (true, true, true, u32::MAX),
        ] {
            let q = Progress {
                limit_ms: timeout_ms(extended, cap, compute),
                ..p
            };
            assert!(!q.timed_out(299 + i64::from(ms), 1000));
            assert!(q.timed_out(300 + i64::from(ms), 1000));
        }
        assert!(!Progress {
            issue_ticks: None,
            ..p
        }
        .timed_out(3000, 1000));
        assert!(!Progress { processed: 0, ..p }.timed_out(3000, 1000));
    }
}

#[cfg(test)]
mod paging_tests {
    use super::Paging;

    #[test]
    fn preferred_and_fallback_preserve_distinct_owners_and_flags() {
        let roles = [
            1, 22, 26, 34, 11, 12, 10, 20, 21, 54, 33, 39, 23, 36, 24, 28, 29, 14, 15, 16, 59,
        ];
        let caps = (1 << 25) | (1 << 50);
        let p = Paging::select(&roles, 16, caps, 0x3200).unwrap();
        assert_eq!((p.ordinal, p.mirror), (16, Some(16)));
        assert_eq!(p.flags(4, 0x1420a), 0x1420a);
        assert_eq!(p.flags(16, 0x1420a), 0x1020e);
        let fallback = Paging::select(&roles, u32::MAX, caps, 0x2000).unwrap();
        assert_eq!((fallback.ordinal, fallback.mirror), (4, None));
        assert_eq!(fallback.flags(4, 0x1420a), 0x1020e);
        for flag in [1 << 19, 1 << 25] {
            assert_eq!(fallback.flags(4, 0x1420a | flag), 0x1420a | flag);
        }
        assert_eq!(Paging::select(&roles, 16, 0, 0x3200), None);
        assert_eq!(Paging::select(&[1, 7, 18], 3, caps, 0x2100), None);
        let p = Paging::select(&roles, 99, 1 << 25, 0x2100).unwrap();
        assert_eq!(p.mirror, Some(4));
        assert_eq!(p.flags(4, 0x1420a), 0x1420a);
    }
}
