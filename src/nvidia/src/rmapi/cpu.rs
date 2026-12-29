//! CPU snapshot backing NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO and the two
//! corresponding adapter-private DWORDs. Stock 621.01 PE analysis in
//! analysis/closed-driver-621/wddm-submission-audit.md.
use nv_win_abi::NvStatus;

#[derive(Clone, Copy)]
pub struct CpuInfo {
    first: [u32; 8],
    name: [u8; 52],
    family: u32,
    model: u32,
    stepping: u8,
    leaf4_cores: u32,
}

impl CpuInfo {
    pub const EMPTY: Self = Self {
        first: [0; 8],
        name: [0; 52],
        family: 0,
        model: 0,
        stepping: 0,
        leaf4_cores: 0,
    };

    /// 0x1402dda60. Bytes following the one-byte fields are caller padding.
    pub fn write_control(&self, out: &mut [u8]) -> NvStatus {
        if out.len() < 0x6c {
            return NvStatus::INVALID_ARGUMENT;
        }
        self.write_private_prefix(&mut out[..0x58]);
        out[0x58..0x5c].copy_from_slice(&self.model.to_le_bytes());
        out[0x5c] = self.stepping;
        out[0x60..0x64].copy_from_slice(&self.leaf4_cores.to_le_bytes());
        // The observed single-adapter VM has no platform or device extension.
        out[0x64] = 0;
        out[0x68..0x6c].fill(0);
        NvStatus::OK
    }

    /// 621.47 `0x14195db60` (`parity.md` A04): writes the first `0x58` bytes of
    /// `NV0000_CTRL_CMD_SYSTEM_GET_CPU_INFO` (`type` through `family`) into
    /// `KMTQAITYPE_UMDRIVERPRIVATE +0x1573..+0x15cb`.
    #[inline(never)]
    pub fn write_private_prefix(&self, out: &mut [u8]) {
        if out.len() < 0x58 {
            return;
        }
        for (slot, value) in out[..32].as_chunks_mut::<4>().0.iter_mut().zip(self.first) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        out[32..0x54].copy_from_slice(&self.name);
        out[0x54..0x58].copy_from_slice(&self.family.to_le_bytes());
    }

    pub(super) fn adapter_words(&self) -> [u32; 2] {
        [self.first[0] | (self.first[1] << 8), self.first[2]]
    }

    // 0x1401cbf20. Platform reads are provided by the caller only at start.
    #[inline(never)]
    pub fn detect(
        cpuid: impl Fn(u32, u32) -> [u32; 4],
        active: u32,
        os_fxsave: bool,
        xcr0: u64,
        mhz: u32,
    ) -> Self {
        let mut info = Self::EMPTY;
        let [highest, b, c, d] = cpuid(0, 0);
        let mut vendor = [0; 12];
        for (slot, value) in vendor.as_chunks_mut::<4>().0.iter_mut().zip([b, d, c]) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        let [a, b, c, d] = cpuid(1, 0);
        let family = (a >> 8) & 15;
        let low = (a >> 4) & 15;
        info.family = family + if family == 15 { (a >> 20) & 255 } else { 0 };
        info.model = low
            | if matches!(family, 6 | 15) {
                (a >> 12) & 0xf0
            } else {
                0
            };
        info.stepping = (a & 15) as u8;
        let mut caps = 0u32;
        for (flag, cap) in [(23, 1), (15, 0x800), (19, 0x1000), (25, 0x10)] {
            if d & (1 << flag) != 0 {
                caps |= cap;
            }
        }
        if d & (3 << 24) == 3 << 24 {
            if os_fxsave {
                caps |= 2;
                if d & (1 << 26) != 0 {
                    caps |= 8;
                }
                for (flag, cap) in [(0, 0x4000), (19, 0x20000), (20, 0x40000)] {
                    if c & (1 << flag) != 0 {
                        caps |= cap;
                    }
                }
            }
            if c & (3 << 27) == 3 << 27 && xcr0 & 6 != 0 {
                caps |= 0x80000;
            }
        }
        if highest >= 7 && cpuid(7, 0)[1] & (1 << 9) != 0 {
            caps |= 0x100000;
        }
        if d & 16 != 0 {
            info.first[2] = mhz;
        }
        let ext = cpuid(0x8000_0000, 0)[0];
        if ext >= 0x8000_0004 {
            for leaf in 0..3 {
                let dst = &mut info.name[leaf * 16..leaf * 16 + 16];
                for (word, data) in dst
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(cpuid(0x8000_0002 + leaf as u32, 0))
                {
                    word.copy_from_slice(&data.to_le_bytes());
                }
            }
            // Stock shifts the visible prefix left in place and does not
            // insert a new terminator before the old tail.
            let start = info.name.iter().position(|&v| v != b' ').unwrap_or(48);
            let end = info.name.iter().position(|&v| v == 0).unwrap_or(48);
            if start < end {
                info.name.copy_within(start..end, 0);
            }
        }
        let n = active.max(1);
        info.first[6] = n;
        info.first[7] = n;
        match &vendor {
            b"GenuineIntel" => {
                // PE 0x1401cc770, model dispatch at 0x1401cc7d2.
                info.first[0] = match family {
                    5 => 1 + u32::from(low == 4),
                    6 => {
                        if low >= 7 {
                            caps |= 0x8000;
                        }
                        match info.model {
                            1 => 3,
                            3 => 4,
                            5 => 5,
                            6 => 6,
                            7 => 7,
                            15 => 0x10,
                            0x16 => 0x11,
                            0x17 => 0x12,
                            0x1c => 0x13,
                            0x8f => 0x14,
                            _ => 8,
                        }
                    }
                    15 => {
                        if low <= 1 {
                            caps |= 0x100;
                        }
                        9
                    }
                    _ => 0,
                };
                if (4..0x8000_0000).contains(&highest) {
                    for i in 0..20 {
                        let [a, b, c, _] = cpuid(4, i);
                        if i == 0 {
                            info.leaf4_cores = (a >> 26) + 1;
                        }
                        match a & 31 {
                            0 => break,
                            1 | 3 => {}
                            _ => continue,
                        }
                        let line = (b & 0xfff) + 1;
                        let bytes = ((b >> 22) + 1)
                            .wrapping_mul(((b >> 12) & 0x3ff) + 1)
                            .wrapping_mul(c.wrapping_add(1))
                            .wrapping_mul(line);
                        info.first[5] = line;
                        if (a >> 5) & 7 == 1 {
                            info.first[3] = bytes >> 10;
                        } else {
                            info.first[4] = info.first[4].max(bytes >> 10);
                        }
                    }
                }
                if d & (1 << 28) != 0 {
                    let threads = if highest >= 11 {
                        cpuid(11, 0)[1] & 0xffff
                    } else {
                        0
                    };
                    let cores = if let Some(threads) = core::num::NonZeroU32::new(threads) {
                        (cpuid(11, 1)[1] & 0xffff) / threads
                    } else if highest >= 4 {
                        info.leaf4_cores
                    } else {
                        n
                    };
                    info.first[7] = cores.clamp(1, n);
                    caps |= 0x10000;
                }
            }
            b"AuthenticAMD" => {
                // 0x1401cc3e0 decodes the family F type separately from
                // the architectural display family used by topology.
                info.first[0] = match family {
                    5 => match low {
                        0..=5 => 0x30,
                        6 | 7 => 0x31,
                        8 => 0x32,
                        9 => 0x33,
                        _ => 0,
                    },
                    6 => 0x34,
                    15 => match (a >> 16) & 0xff0 {
                        0 => 0x35,
                        0x10 => 0x36,
                        0x20 => 0x37,
                        _ => 0x38,
                    },
                    _ => 0,
                };
                if ext >= 0x8000_0001 {
                    let edx = cpuid(0x8000_0001, 0)[3];
                    if edx & (1 << 31) != 0 {
                        caps |= 4;
                    }
                    if edx & (1 << 30) != 0 {
                        caps |= 0x200;
                    }
                    if edx & (1 << 22) != 0 {
                        caps |= 0x410;
                    }
                }
                if ext >= 0x8000_0006 {
                    let ecx = cpuid(0x8000_0005, 0)[2];
                    info.first[3] = ecx >> 24;
                    info.first[4] = cpuid(0x8000_0006, 0)[2] >> 16;
                    info.first[5] = ecx & 255;
                }
                if info.family == 0x17 {
                    let logical = if d & (1 << 28) != 0 {
                        n.max((b >> 16) & 255)
                    } else {
                        n
                    };
                    info.first[7] = (logical >> 1).max(1);
                }
            }
            _ => {
                if info.name[0] == 0 {
                    info.name[..12].copy_from_slice(&vendor);
                }
            }
        }
        info.first[1] = caps & 0xffff_f9fa;
        info
    }
}

/// 0x1400f0290. Use a bounded sample of the same counter and wrapping
/// low TSC word. Abandon measurement if the counter stops advancing.
#[inline(never)]
pub fn measure_mhz(mut counter: impl FnMut() -> (u64, u64), mut tsc: impl FnMut() -> u32) -> u32 {
    let (start, freq) = counter();
    if freq > 500_000_000 {
        return (freq.saturating_add(500_000) / 1_000_000) as u32;
    }
    if freq < 1024 {
        return 0;
    }
    let before = tsc();
    let mut work = 1_234_567u32;
    for _ in 0..1024 {
        for _ in 0..5000 {
            work = core::hint::black_box(work) / 123;
        }
        let (now, rate) = counter();
        let Some(dt) = now.checked_sub(start) else {
            return 0;
        };
        if rate != freq || dt > u64::MAX / 1_000_000 {
            return 0;
        }
        if dt >= freq >> 10 {
            let cycles = u64::from(tsc().wrapping_sub(before));
            return ((cycles * freq + dt * 500_000) / (dt * 1_000_000)) as u32;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amd_cache_and_capabilities_round_trip() {
        let cpu = CpuInfo::detect(
            |leaf, _| match leaf {
                0 => [16, 0x6874_7541, 0x444d_4163, 0x6974_6e65],
                1 => [0x00b4_0f40, 16 << 16, 0x1818_0001, 0x1788_8010],
                7 => [0, 1 << 9, 0, 0],
                0x8000_0000 => [0x8000_0006, 0, 0, 0],
                0x8000_0005 => [0, 0, 0x4000_0040, 0],
                0x8000_0006 => [0, 0, 512 << 16, 0],
                _ => [0; 4],
            },
            16,
            true,
            6,
            4292,
        );
        assert_eq!(cpu.first, [0x38, 0x1e581a, 4292, 64, 512, 64, 16, 16]);
        assert_eq!(cpu.adapter_words(), [0x1e58_1a38, 4292]);
        assert_eq!((cpu.family, cpu.model, cpu.stepping), (0x1a, 0x44, 0));
        let mut data = [0xa5; 109];
        assert_eq!(
            cpu.write_control(&mut data[..107]),
            NvStatus::INVALID_ARGUMENT
        );
        assert_eq!(data, [0xa5; 109]);
        assert_eq!(cpu.write_control(&mut data), NvStatus::OK);
        for i in [0x5d, 0x65] {
            assert_eq!(data[i..i + 3], [0xa5; 3]);
        }
        assert_eq!(data[108], 0xa5);
    }

    #[test]
    fn intel_topology_and_caps_obey_os_and_feature_gates() {
        let cpu = |os, xcr| {
            CpuInfo::detect(
                |leaf, index| match (leaf, index) {
                    (0, _) => [11, 0x756e_6547, 0x6c65_746e, 0x4965_6e69],
                    (1, _) => [0x806f2, 0, 3 << 27, 0x1700_0000],
                    (4, 0) => [(7 << 26) | 0x21, (7 << 22) | 63, 63, 0],
                    (4, 1) => [0x43, (7 << 22) | 63, 511, 0],
                    (11, 0) => [0, 2, 0, 0],
                    (11, 1) => [0, 16, 0, 0],
                    _ => [0; 4],
                },
                12,
                os,
                xcr,
                4999,
            )
        };
        let all = cpu(true, 6);
        assert_eq!(all.first, [0x14, 0x9801a, 0, 32, 256, 64, 12, 8]);
        assert_eq!(all.leaf4_cores, 8);
        assert_eq!(cpu(false, 0).first[1], 0x18010);
        assert_eq!(cpu(false, 2).first[1], 0x98010);
    }

    #[test]
    fn frequency_uses_wrapping_tsc_delta_and_checks_counter() {
        assert_eq!(measure_mhz(|| (0, 4_291_800_000), || panic!()), 4292);
        let mut t = [u32::MAX - 19, 4_291_980].into_iter();
        let mut n = [0, 10_000].into_iter();
        assert_eq!(
            measure_mhz(|| (n.next().unwrap(), 10_000_000), || t.next().unwrap()),
            4292
        );
        assert_eq!(measure_mhz(|| (0, 0), || panic!()), 0);
    }
}
