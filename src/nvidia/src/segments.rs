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

/// Dynamic local segment size bounded by GSP-RM's contiguous unreserved VRAM ceiling
/// (minus KMD internal windows) and `bar1_bytes`, preventing ReBAR WPR2 overruns on
/// 8–32 GiB GPUs.
pub const fn local_bytes_for_layout(bar1_bytes: u64, usable_fb_end: u64) -> u64 {
    if usable_fb_end >= (1 << 30) {
        crate::gpu::vram_layout::KmdFbWindows::compute(usable_fb_end, bar1_bytes).wddm_local_bytes
    } else {
        local_bytes(bar1_bytes)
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
