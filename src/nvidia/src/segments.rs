//! WDDM segment roles for the single-member discrete profile.
//!
//! 621.01 1419b3da0 inserts coherent system memory (C0) before the
//! CPU-visible local range (D0). At 1419b577d the ordinary aperture B0
//! aliases C0. This profile has no indexed ranges, C8, D8 or extra B8.
//! Private selector bits, one-based VidMm IDs, zero-based KMT indices
//! and GMMU aperture encodings have separate meanings.

use crate::mmu::Aperture;

pub const COUNT: u32 = 2;
pub const APERTURE: u32 = 1;
pub const LOCAL: u32 = 2;
pub const APERTURE_MASK: u32 = 1 << (APERTURE - 1);
pub const LOCAL_MASK: u32 = 1 << (LOCAL - 1);

/// `DXGK_CPUHOSTAPERTURE` of the local segment. 621.47 1419a2e44..
/// 1419a2e60: the CPU address is the BAR1 base plus the offset of the
/// range reserved in the BAR1 address space, and the length is in
/// 64 KiB units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostAperture {
    pub physical: u64,
    pub pages: u32,
}

/// Segment zero supplies host PFNs in the implicit system segment.
pub const fn gmmu_aperture(segment_id: u32) -> Aperture {
    if segment_id == LOCAL {
        Aperture::Video
    } else {
        Aperture::SystemCoherent
    }
}

/// Preserve the current WPR2/FRTS/heap exclusion pending a complete
/// reservation inventory. The measured stock local limit is different.
pub const fn local_bytes(bar1_bytes: u64) -> u64 {
    if bar1_bytes < 1 << 20 {
        0x1000_0000
    } else if bar1_bytes < 30 << 30 {
        bar1_bytes
    } else {
        30 << 30
    }
}

/// First byte of the driver's own part on a 32 GiB board.
const LARGE_OWN: u64 = 30 << 30;
/// GR global buffers 64 MiB, ZCull images 128 MiB, `MAIN` images 256 MiB and
/// the BAR1 tables 8 MiB, in this order. The preemption buffers come after
/// them and fit only on a 32 GiB board; a smaller one leaves them unbound.
pub const OWN_BYTES: u64 = 456 << 20;

/// Video memory the driver keeps: `[own, end)`. Windows gets the part below
/// `own`, GSP-RM the part from `end` up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Division {
    pub own: u64,
    pub end: u64,
}

/// Divide `fb_bytes` of video memory (0: not reported yet).
///
/// From 30 GiB up this is the GB202 profile, unchanged. On a smaller board the driver's
/// part ends at `align_down(fb_bytes - 192 MiB, 64 MiB)`: GSP-RM on a GB203
/// with 24467 MiB starts its own area 145.6 MiB below the end (measured by
/// AcidSecs on an RTX PRO 4000 Blackwell with `FB_GET_INFO_V2`).
pub const fn division(fb_bytes: u64) -> Division {
    const MIB: u64 = 1 << 20;
    if fb_bytes < 2048 * MIB || fb_bytes >= LARGE_OWN {
        return Division {
            own: LARGE_OWN,
            end: fb_bytes,
        };
    }
    let end = (fb_bytes - 192 * MIB) & !(64 * MIB - 1);
    Division {
        own: end - OWN_BYTES,
        end,
    }
}

/// Size of the local segment, before [`local_bytes`].
///
/// The segment is not `CpuVisible`: the CPU reaches it through the host
/// aperture, a range of BAR1. So a board that reported its size offers all
/// video memory below the driver's part, also behind a small BAR1. Without a
/// report the old limit stays, the BAR1 size.
pub const fn local_span(bar1_bytes: u64, fb_bytes: u64) -> u64 {
    let own = division(fb_bytes).own;
    if fb_bytes >= 2048 << 20 || bar1_bytes >= own {
        own
    } else {
        bar1_bytes
    }
}

pub const fn aperture_bytes(measured: Option<u64>) -> u64 {
    match measured {
        Some(bytes) => bytes,
        None => 8 << 30,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selectors {
    pub read: u8,
    pub write: u8,
    pub preferred: u8,
    pub explicit: u8,
}

impl Selectors {
    // 1418c7c9d and 1418c7e97 check the outer header, 1418d62d9
    // validates three full dwords before 1418ca132 reads the low bytes.
    pub fn decode(private: &[u8]) -> Option<Self> {
        if private.len() != 0x24a {
            return None;
        }
        let word = |i: usize| u32::from_le_bytes(private[i..i + 4].try_into().unwrap());
        if word(0) != nv_win_abi::wddm::NVL_ESC_SIGNATURE
            || word(4) >> 16 != 1
            || word(8) != 0x24a
            || word(12) == 0
        {
            return None;
        }
        let (read, write, preferred) = (word(0x72), word(0x76), word(0x7a));
        let combined = read | write | preferred;
        if combined & !0xeb != 0
            || !preferred.is_power_of_two()
            || (word(0x20) & 0x10000 != 0 && combined & 0x80 != 0)
        {
            return None;
        }
        Some(Self {
            read: read as u8,
            write: write as u8,
            preferred: preferred as u8,
            explicit: if word(0x1e6) == 5 { private[0x7e] } else { 0 },
        })
    }

    /// 1418d12a0..13da. In particular, (read=2, write=8) does
    /// not grant write access even though 8 folds to 2.
    pub(crate) fn fold(&mut self) {
        fn fold(s: u8) -> u8 {
            if s & 8 == 0 {
                s
            } else {
                (s & !8) | 2
            }
        }
        self.write = fold(self.write & self.read);
        self.read = fold(self.read);
        self.preferred = fold(self.preferred);
        if self.read == 0 && self.write == 0 {
            self.read = 2;
            self.write = 2;
        }
        if self.preferred == 0 {
            self.preferred = 2;
        }
    }

    pub(crate) fn force(&mut self, value: u8) {
        self.read = value;
        self.write = value;
        self.preferred = value;
    }

    /// 1419389c0, 1418cee60 and 1418d1665. A nonzero explicit ID on
    /// type 5 replaces both masks. A missing provider has no capacity.
    pub fn resolve(self, remove_local: bool) -> Placement {
        let mask = |s: u8| {
            if self.explicit != 0 {
                return match u32::from(self.explicit) {
                    APERTURE => APERTURE_MASK,
                    LOCAL => LOCAL_MASK,
                    _ => 0,
                };
            }
            let mut m = 0;
            if s & 0x6a != 0 {
                m |= APERTURE_MASK;
            }
            if s & 1 != 0 && !remove_local {
                m |= LOCAL_MASK;
            }
            m
        };
        let read = mask(self.read);
        let write = mask(self.write);
        let preferred = self.pack(read & write);
        Placement {
            read,
            write,
            preferred,
            eviction: APERTURE_MASK,
        }
    }

    // 1418cf3f0, 1418cfbd0, 1418d5830. Five 5-bit IDs at a 6-bit
    // pitch. A newly constructed allocation has all direction bits zero.
    // B0 and C0 can name the same ID and both produce entries.
    fn pack(self, eligible: u32) -> u32 {
        let mut bits = 0;
        let mut cursor = 0;
        let mut emit = |selector: u8, promote: bool| {
            let id = match selector {
                1 if eligible & LOCAL_MASK != 0 => LOCAL,
                2 | 8 if eligible & APERTURE_MASK != 0 => APERTURE,
                0x20 | 0x40 => APERTURE,
                _ => return,
            };
            bits |= id << (6 * cursor);
            cursor += 1;
            if promote {
                cursor = cursor.max(2);
            }
        };
        emit(self.preferred, true);
        let rest = self.read & self.write & !self.preferred;
        if rest & 1 != 0 {
            emit(1, true);
        }
        // B8 (0x80) is absent on this provider.
        if rest & 0x2a != 0 {
            emit(2, false);
        }
        if rest & 0x40 != 0 {
            emit(0x40, false);
        }
        if (2..=4).contains(&cursor) {
            bits |= ((bits >> ((cursor - 1) * 6)) & 31) << 24;
        }
        bits
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub read: u32,
    pub write: u32,
    pub preferred: u32,
    pub eviction: u32,
}

impl Placement {
    /// 1418d1855..18ff accepts the first nonzero capacity covering
    /// the allocation. The scan uses the union, unlike the ranking.
    pub fn fits(self, size: u64, local: u64, aperture: u64) -> bool {
        let allowed = self.read | self.write;
        (allowed & APERTURE_MASK != 0 && aperture != 0 && size <= aperture)
            || (allowed & LOCAL_MASK != 0 && local != 0 && size <= local)
    }
}

#[cfg(test)]
mod division_tests {
    use super::*;
    const MIB: u64 = 1 << 20;

    #[test]
    fn a_32_gib_board_keeps_its_layout() {
        for fb in [0x7_f5f0_0000u64, 32607 * MIB, 32 << 30] {
            assert_eq!(
                division(fb),
                Division {
                    own: 30 << 30,
                    end: fb
                }
            );
            assert_eq!(local_span(32 << 30, fb), 30 << 30);
            assert_eq!(local_span(256 * MIB, fb), 30 << 30);
        }
        // Not reported yet: the old limit, and no window of the driver fits.
        assert_eq!(local_span(32 << 30, 0), 30 << 30);
        assert_eq!(local_span(256 * MIB, 0), 256 * MIB);
        assert_eq!(division(0).end, 0);
    }

    #[test]
    fn a_smaller_board_keeps_its_top_from_windows() {
        for total in [8151u64, 12227, 16303, 24467] {
            let fb = total * MIB;
            let d = division(fb);
            assert_eq!(d.end - d.own, OWN_BYTES);
            assert_eq!(d.end % (64 * MIB), 0);
            // More than the 145.6 MiB that GSP-RM used on 24467 MiB.
            assert!(fb - d.end >= 192 * MIB && fb - d.end < 256 * MIB);
            // With Resizable BAR or a 256 MiB BAR1 alike.
            for bar1 in [256 * MIB, fb, 16 << 30, 32 << 30] {
                assert_eq!(local_bytes(local_span(bar1, fb)), d.own);
            }
        }
    }
}
