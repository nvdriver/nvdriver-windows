//! BAR0 PROM BIT `'B'` (`BIOSDATA`) VBIOS version reader (`#236`).
//!
//! Ported from `nvdriver/nvdriver` `read_prom_bios_version` (`8a1d6efc`, Linux PR #2159)
//! using 32-bit BAR0 reads over `NV_PROM_DATA` (`0x0030_0000`, 1 MiB) with zero stack ROM
//! buffers (kernel stack frames stay well below the 1 KiB budget).

use crate::gpu::thermal_sensor::is_pri_fault_word;
use crate::gpu::MmioAccess;

/// BAR0 offset of the GPU PROM window (`NV_PROM_DATA`, 1 MiB).
pub const PROM_BASE: u32 = 0x0030_0000;
/// Size of the `NV_PROM_DATA` BAR0 window (1 MiB).
pub const PROM_BYTES: u32 = 0x0010_0000;
/// Minimum BAR0 span required to cover the BIT scan + `BIOSDATA` offset window (`0x30_0000..0x31_0000`).
pub const PROM_MIN_BAR0_BYTES: u64 = (PROM_BASE + 0x1_0000) as u64;

const BIT_SIG: [u8; 6] = [0xff, 0xb8, b'B', b'I', b'T', 0x00];
const BIT_TOKEN_BIOSDATA: u8 = 0x42; // 'B'
const BIT_SCAN_LIMIT: u32 = 0x1000;
const BIT_MAX_TOKENS: u32 = 64;
const BIOSDATA_MAX_OFFSET: u32 = 0x1_0000;

/// VBIOS revision decoded from the PROM BIT `'B'` (`BIOSDATA`) token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VbiosVersion {
    /// 32-bit packed BIOS version (`major<<24 | minor<<16 | subminor<<8 | rev`, e.g. `0x9802_2e00`).
    pub version: u32,
    /// 8-bit OEM revision (e.g. `0x01`).
    pub oem_version: u8,
}

impl VbiosVersion {
    /// Reads `(version, oem_version)` from BAR0 PROM (`0x0030_0000`) through 32-bit MMIO reads.
    ///
    /// Returns `None` immediately on a PRI fault / unmapped BAR0 (`0xbad0_xxxx..0xbadf_ffff` or
    /// `0xffff_ffff`), when no valid BIT `'B'` token is present in the first 4 KiB, or when
    /// `version` is `0` or `u32::MAX`.
    #[inline(never)]
    pub fn read_from_mmio(io: &impl MmioAccess) -> Option<Self> {
        let first = io.read32(PROM_BASE);
        if is_pri_fault_word(first) {
            return None;
        }
        let mut reader = CachedPromWord {
            io,
            cached_aligned: 0,
            cached_word: first,
            faulted: false,
        };
        read_prom_bios_version_with(|off, reject_all_ones| reader.read_u8(off, reject_all_ones))
    }

    /// Reads `(version, oem_version)` from an in-memory ROM image slice.
    pub fn read_from_slice(rom: &[u8]) -> Option<Self> {
        read_prom_bios_version_with(|off, _| rom.get(off as usize).copied())
    }

    /// Formats `self` as the 14-byte uppercase ASCII VBIOS string `"XX.XX.XX.XX.XX"`
    /// (for example `(0x9802_2e00, 0x01)` -> `b"98.02.2E.00.01"`).
    pub const fn format_ascii(self) -> [u8; 14] {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let b0 = ((self.version >> 24) & 0xff) as usize;
        let b1 = ((self.version >> 16) & 0xff) as usize;
        let b2 = ((self.version >> 8) & 0xff) as usize;
        let b3 = (self.version & 0xff) as usize;
        let b4 = self.oem_version as usize;
        [
            HEX[b0 >> 4],
            HEX[b0 & 0xf],
            b'.',
            HEX[b1 >> 4],
            HEX[b1 & 0xf],
            b'.',
            HEX[b2 >> 4],
            HEX[b2 & 0xf],
            b'.',
            HEX[b3 >> 4],
            HEX[b3 & 0xf],
            b'.',
            HEX[b4 >> 4],
            HEX[b4 & 0xf],
        ]
    }
}

struct CachedPromWord<'a, I: MmioAccess> {
    io: &'a I,
    cached_aligned: u32,
    cached_word: u32,
    faulted: bool,
}

impl<I: MmioAccess> CachedPromWord<'_, I> {
    /// Reads one PROM byte via a 32-bit BAR0 read cache.
    ///
    /// Any `0xbad0_0000..=0xbadf_ffff` PRI fault word latches `faulted` and fails
    /// immediately. When `reject_all_ones` is set (used for `BIOSDATA` reads),
    /// `0xffff_ffff` (PCIe master-abort / unmapped BAR0 span) also latches `faulted`,
    /// whereas `0xffff_ffff` erased-flash padding during the pre-BIT scan is tolerated.
    #[inline(always)]
    fn read_u8(&mut self, off: u32, reject_all_ones: bool) -> Option<u8> {
        if self.faulted || off >= PROM_BYTES {
            return None;
        }
        let aligned = off & !3;
        if aligned != self.cached_aligned {
            let word = self.io.read32(PROM_BASE + aligned);
            if (word & 0xfff0_0000) == 0xbad0_0000 || (reject_all_ones && word == u32::MAX) {
                self.faulted = true;
                return None;
            }
            self.cached_word = word;
            self.cached_aligned = aligned;
        } else if reject_all_ones && self.cached_word == u32::MAX {
            self.faulted = true;
            return None;
        }
        Some(((self.cached_word >> ((off & 3) * 8)) & 0xff) as u8)
    }
}

fn read_prom_bios_version_with(
    mut read_u8: impl FnMut(u32, bool) -> Option<u8>,
) -> Option<VbiosVersion> {
    let mut bit_off = None;
    let mut off = 0u32;
    while off <= BIT_SCAN_LIMIT - 12 {
        let mut matched = true;
        let mut j = 0u32;
        while j < 6 {
            if read_u8(off + j, false) != Some(BIT_SIG[j as usize]) {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched {
            bit_off = Some(off);
            break;
        }
        off += 1;
    }
    let bit_off = bit_off?;
    let hdr_sz = u32::from(read_u8(bit_off + 8, false)?);
    let tok_sz = u32::from(read_u8(bit_off + 9, false)?);
    let tok_cnt = u32::from(read_u8(bit_off + 10, false)?);
    if hdr_sz < 12 || tok_sz < 6 || tok_cnt == 0 || tok_cnt > BIT_MAX_TOKENS {
        return None;
    }
    let dir_end = bit_off
        .checked_add(hdr_sz)?
        .checked_add(tok_cnt.checked_mul(tok_sz)?)?;
    if dir_end > PROM_BYTES {
        return None;
    }

    let mut i = 0u32;
    while i < tok_cnt {
        let p = bit_off + hdr_sz + i * tok_sz;
        if read_u8(p, false)? == BIT_TOKEN_BIOSDATA {
            let lo = u32::from(u16::from_le_bytes([
                read_u8(p + 4, false)?,
                read_u8(p + 5, false)?,
            ]));
            let dptr = if tok_sz >= 8 {
                lo | (u32::from(u16::from_le_bytes([
                    read_u8(p + 6, false)?,
                    read_u8(p + 7, false)?,
                ])) << 16)
            } else {
                lo
            };
            if dptr < BIOSDATA_MAX_OFFSET {
                let version = u32::from_le_bytes([
                    read_u8(dptr, true)?,
                    read_u8(dptr + 1, true)?,
                    read_u8(dptr + 2, true)?,
                    read_u8(dptr + 3, true)?,
                ]);
                let oem_version = read_u8(dptr + 4, true)?;
                if version != 0 && version != u32::MAX {
                    return Some(VbiosVersion {
                        version,
                        oem_version,
                    });
                }
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct FakeProm {
        rom: [u8; 0x1200],
        reads: Cell<usize>,
        fault_word: Option<u32>,
        fault_at_or_after: Option<(u32, u32)>,
    }

    impl FakeProm {
        fn new() -> Self {
            Self {
                rom: [0u8; 0x1200],
                reads: Cell::new(0),
                fault_word: None,
                fault_at_or_after: None,
            }
        }
    }

    impl MmioAccess for FakeProm {
        fn read32(&self, offset: u32) -> u32 {
            self.reads.set(self.reads.get() + 1);
            if let Some(word) = self.fault_word {
                return word;
            }
            let Some(off) = offset.checked_sub(PROM_BASE) else {
                return u32::MAX;
            };
            if let Some((threshold, word)) = self.fault_at_or_after {
                if off >= threshold {
                    return word;
                }
            }
            let idx = off as usize;
            if idx + 4 > self.rom.len() {
                return u32::MAX;
            }
            u32::from_le_bytes([
                self.rom[idx],
                self.rom[idx + 1],
                self.rom[idx + 2],
                self.rom[idx + 3],
            ])
        }
        fn write32(&mut self, _offset: u32, _value: u32) {}
    }

    fn install_bit(rom: &mut [u8], bit_off: usize, tok_sz: u8, dptr: u32, version: u32, oem: u8) {
        rom[0] = 0x55;
        rom[1] = 0xaa;
        rom[bit_off..bit_off + 6].copy_from_slice(&BIT_SIG);
        rom[bit_off + 8] = 12; // header_size
        rom[bit_off + 9] = tok_sz;
        rom[bit_off + 10] = 2; // 2 tokens
        let t0 = bit_off + 12;
        rom[t0] = b'I';
        let t1 = t0 + usize::from(tok_sz);
        rom[t1] = BIT_TOKEN_BIOSDATA;
        rom[t1 + 1] = 2; // data version
        rom[t1 + 4..t1 + 6].copy_from_slice(&(dptr as u16).to_le_bytes());
        if tok_sz >= 8 {
            rom[t1 + 6..t1 + 8].copy_from_slice(&((dptr >> 16) as u16).to_le_bytes());
        }
        let d = dptr as usize;
        if d + 5 <= rom.len() {
            rom[d..d + 4].copy_from_slice(&version.to_le_bytes());
            rom[d + 4] = oem;
        }
    }

    #[test]
    fn reads_and_formats_vbios_version_from_prom_bit_header() {
        // RTX 5090 GB202 style 6-byte token at an unaligned BIT offset (0x1b7).
        let mut prom = FakeProm::new();
        install_bit(&mut prom.rom, 0x1b7, 6, 0x0501, 0x9802_2e00, 0x01);
        let v = VbiosVersion::read_from_mmio(&prom).expect("BIOSDATA version");
        assert_eq!(
            v,
            VbiosVersion {
                version: 0x9802_2e00,
                oem_version: 0x01,
            }
        );
        assert_eq!(&v.format_ascii(), b"98.02.2E.00.01");
        assert_eq!(VbiosVersion::read_from_slice(&prom.rom), Some(v));

        // RTX 5060 GB205 style 8-byte token (32-bit data pointer).
        let mut prom8 = FakeProm::new();
        install_bit(&mut prom8.rom, 0x200, 8, 0x0800, 0x9805_5f00, 0xc7);
        let v8 = VbiosVersion::read_from_mmio(&prom8).expect("8-byte token BIOSDATA");
        assert_eq!(&v8.format_ascii(), b"98.05.5F.00.C7");

        // Erased-flash 0xffff_ffff padding before the BIT signature must not abort the scan.
        let mut prom_pad = FakeProm::new();
        prom_pad.rom[0x10..0x20].fill(0xff);
        install_bit(&mut prom_pad.rom, 0x200, 6, 0x0600, 0x9802_2e00, 0x01);
        assert_eq!(
            VbiosVersion::read_from_mmio(&prom_pad),
            Some(VbiosVersion {
                version: 0x9802_2e00,
                oem_version: 0x01,
            })
        );
    }

    #[test]
    fn rejects_pri_faults_and_invalid_bit_headers() {
        // PRI fault / unmapped BAR0 returns None on the very first read without scanning 4 KiB.
        for fault in [u32::MAX, 0xbadf_5040, 0xbad0_0100] {
            let mut prom = FakeProm::new();
            prom.fault_word = Some(fault);
            assert_eq!(VbiosVersion::read_from_mmio(&prom), None);
            assert_eq!(prom.reads.get(), 1);
        }

        // PRI fault occurring after a valid BIT header (during BIOSDATA read) must be rejected
        // rather than decoded as a fake BIOS revision.
        for (threshold, fault) in [
            (0x0500, 0xbadf_5040),
            (0x0504, 0xbadf_5040),
            (0x0500, u32::MAX),
            (0x0504, u32::MAX),
        ] {
            let mut prom = FakeProm::new();
            install_bit(&mut prom.rom, 0x180, 6, 0x0500, 0x9802_2e00, 0x01);
            prom.fault_at_or_after = Some((threshold, fault));
            assert_eq!(VbiosVersion::read_from_mmio(&prom), None);
        }

        // Zero or all-ones version is rejected.
        for bad_ver in [0u32, u32::MAX] {
            let mut prom = FakeProm::new();
            install_bit(&mut prom.rom, 0x180, 6, 0x0400, bad_ver, 0x01);
            assert_eq!(VbiosVersion::read_from_mmio(&prom), None);
        }

        // Token count > 64 or data pointer >= 0x10000 is rejected.
        let mut prom = FakeProm::new();
        install_bit(&mut prom.rom, 0x180, 8, 0x1_0000, 0x9802_2e00, 0x01);
        assert_eq!(VbiosVersion::read_from_mmio(&prom), None);

        let mut prom_many = FakeProm::new();
        install_bit(&mut prom_many.rom, 0x180, 6, 0x0400, 0x9802_2e00, 0x01);
        prom_many.rom[0x180 + 10] = 65;
        assert_eq!(VbiosVersion::read_from_mmio(&prom_many), None);
    }
}
