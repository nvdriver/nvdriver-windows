//! Logical copy roles share a physical engine with an ordinary descriptor.
//! These are projections of the data used by 1419402a0 and 141945350.
//! The caller retains each parent's class, engine, and full attachment.
const BLOCKED: u32 = 0x0208_0000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopySource {
    /// Ordinal from the role map. Out-of-range entries are absent.
    pub ordinal: u32,
    /// Descriptor +04 and first DWORD of the attachment at +30.
    pub flags: u32,
    pub attachment: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyAlias {
    pub role: u32,
    pub source: u32,
    pub flags: u32,
    pub attachment: u32,
}

impl CopySource {
    const fn alias(self, role: u32, cap50: bool) -> CopyAlias {
        // The dedicated descriptor takes the clear-bit-14 path even
        // with cap50. The other three use the capability itself.
        let bit14 = role != 0x1d && cap50;
        let flags = (self.flags & !0x4004) | if bit14 { 0x4000 } else { 4 };
        let mut attachment = self.attachment & !0x10;
        if role == 0x1d {
            attachment |= 2;
        } else if bit14 {
            attachment |= 0x10;
        }
        CopyAlias {
            role,
            source: self.ordinal,
            flags,
            attachment,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyAliases {
    rows: [Option<CopyAlias>; 4],
    count: usize,
}

impl CopyAliases {
    /// The three inputs are the mapped B, C and D sources in *role*
    /// order. The policy bits are A+C2C.bit7 and the stored result of
    /// 140e4fca0 (A+4AC8.bit0). None means the dedicated append would
    /// overflow the 31-entry WDDM table. Never publish a truncated trio.
    pub const fn select(
        nodes: u32,
        sources: [CopySource; 3],
        cap50: bool,
        multiple: bool,
        helper: bool,
    ) -> Option<Self> {
        if nodes > 31 {
            return None;
        }
        let mut out = Self {
            rows: [None; 4],
            count: 0,
        };
        let mut seen = false;
        let mut first = None;
        let mut middle = None;
        let mut eligible = 0;
        let mut i = 0;
        while i < 3 {
            let src = sources[i];
            if src.ordinal < nodes {
                // 1419403ab checks the first *present* descriptor,
                // even when later descriptors are eligible.
                if src.flags & BLOCKED == 0 {
                    if !seen && cap50 {
                        if nodes == 31 {
                            return None;
                        }
                        out.rows[0] = Some(src.alias(0x1d, cap50));
                        out.count = 1;
                    }
                    if first.is_none() {
                        first = Some(src);
                    }
                    if i == 1 {
                        middle = Some(src);
                    }
                    eligible += 1;
                }
                seen = true;
            }
            i += 1;
        }
        // 141940493 reserves an additional slot beyond the three clones.
        if (multiple && eligible > 1 || helper && eligible > 0)
            && nodes + out.count as u32 + 4 <= 31
        {
            let shared = match (middle, first) {
                (Some(s), _) | (_, Some(s)) => s,
                _ => return None,
            };
            let mut i = 0;
            while i < 3 {
                let parent = if eligible == 3 { sources[i] } else { shared };
                out.rows[out.count] = Some(parent.alias(0xe + i as u32, cap50));
                out.count += 1;
                i += 1;
            }
        }
        Some(out)
    }

    pub const fn count(&self) -> usize {
        self.count
    }

    pub const fn get(&self, index: usize) -> Option<CopyAlias> {
        if index < self.count {
            self.rows[index]
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn source(ordinal: u32, flags: u32) -> CopySource {
        CopySource {
            ordinal,
            flags,
            attachment: 0x1b0,
        }
    }

    const MISSING: CopySource = source(31, 0);
    const B: CopySource = source(4, 0x1420a);
    const C: CopySource = source(5, 0x1420a);
    const D: CopySource = source(6, 0x1420a);

    #[test]
    fn matching_621_aliases_inherit_their_own_ordinary_source() {
        let a = CopyAliases::select(16, [B, C, MISSING], true, false, true).unwrap();
        assert_eq!(a.count(), 4);
        assert_eq!(
            a.get(0),
            Some(CopyAlias {
                role: 0x1d,
                source: 4,
                flags: 0x1020e,
                attachment: 0x1a2
            })
        );
        for i in 1..4 {
            assert_eq!(
                a.get(i),
                Some(CopyAlias {
                    role: 13 + i as u32,
                    source: 5,
                    flags: 0x1420a,
                    attachment: 0x1b0
                })
            );
        }
        assert_eq!(a.get(4), None);
        let trio = CopyAliases::select(16, [B, C, D], false, true, false).unwrap();
        for i in 0..3 {
            assert_eq!(
                trio.get(i),
                Some(CopyAlias {
                    role: 14 + i as u32,
                    source: 4 + i as u32,
                    flags: 0x1020e,
                    attachment: 0x1a0
                })
            );
        }
    }

    #[test]
    fn first_present_can_block_paging_without_blocking_the_trio() {
        for mask in [1 << 19, 1 << 25, 0x0208_0000] {
            let a = CopyAliases::select(16, [source(4, mask), C, D], true, true, false).unwrap();
            assert_eq!(a.count(), 3);
            assert_eq!(a.get(0).unwrap().role, 14);
            assert_eq!(a.get(2).unwrap().source, 5);
            let b = CopyAliases::select(16, [B, source(5, mask), D], true, false, true).unwrap();
            for i in 0..4 {
                assert_eq!(b.get(i).unwrap().source, 4);
            }
        }
        let single = CopyAliases::select(16, [MISSING, C, MISSING], true, true, false).unwrap();
        assert_eq!(single.count(), 1);
        assert_eq!(single.get(0).unwrap().source, 5);
        assert_eq!(
            CopyAliases::select(16, [MISSING; 3], true, true, true)
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn trio_is_atomic_and_reserves_one_more_descriptor() {
        for (n, enabled, count) in [
            (26, true, 4),
            (27, true, 1),
            (27, false, 3),
            (28, false, 0),
            (30, true, 1),
        ] {
            let a = CopyAliases::select(n, [B, C, D], enabled, true, false).unwrap();
            assert_eq!(a.count(), count);
        }
        assert!(CopyAliases::select(31, [B, C, D], true, true, false).is_none());
        assert!(CopyAliases::select(32, [MISSING; 3], false, false, false).is_none());
    }
}
