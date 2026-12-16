//! Read-only pre-GSP (Maxwell/Pascal/Volta) card-state probe for the StartDevice refusal path.
//!
//! [`PreGspStateProbe::read`] takes BAR0 as `&impl MmioAccess`, so it cannot call `write32`: it
//! performs exactly the [`PROBE_REGISTERS`] reads, in that order, and nothing else. It answers
//! the first VFIO question of #86 step 3: did the firmware (OVMF GOP / system BIOS) leave the
//! card POSTed, how much VRAM does it report, is a WPR/VPR selector set, and is a PMU or SEC2
//! falcon running.
//!
//! Register sources (Linux production tree `nvdriver-gp102-332` at `c47cf337`):
//! - `0x000000`, `0x000200`, `0x100ce0`, `0x10a100`, `0x087100`: the read-only register
//!   inventory, `src/nvidia/kernel/adapter_start.rs:199-223` ("performs no writes", `:225`).
//! - `0x02240c` (`NV_PTOP_SCRATCH0`, bit 1 devinit completed) and the posted test:
//!   `src/nvidia/src/gpu/legacy_hal.rs:1345-1354` (`is_pascal_devinit_completed`), as checked
//!   before the GP102 signed runtime in `src/nvidia/kernel/adapter_start.rs:2966-2975`.
//! - `0x100ce0` decoding: `src/nvidia/src/mmu/vram.rs:12` and `:36-44` (`usable_bytes`), read by
//!   the GP102 path at `src/nvidia/kernel/adapter_start.rs:3002`.
//! - `0x100cd4` (WPR info) and `0x100cd0` (VPR info): Linux reads the WPR1/WPR2 bounds only
//!   after writing the index (`src/nvidia/kernel/gp107_firmware.rs:1057-1076` `wpr_bounds`,
//!   `src/nvidia/src/mmu/vram.rs:614-631`). This probe writes nothing, so it only takes the
//!   plain read both paths start with (current selector in `[3:0]`, `gp107_firmware.rs:1058`,
//!   `vram.rs:614`, `:621`). The WPR1/WPR2 bounds themselves are NOT read.
//! - `0x101000` (strap; RAM configuration strap `[5:2]`): `src/nvidia/src/gpu/gp10x_mclk_p0.rs:990`,
//!   `src/nvidia/kernel/gp107_pmu.rs:2928`.
//! - `0x10ebb0`: not read by the Linux tree. Taken from our bench cold read of both GTX 1080 Ti
//!   (GP102) cards (`0x40210f02`; `[4:0]` = 2, the presumed RAMMAP group). Logged raw only.
//! - Falcon `CPUCTL` bit 4 is `HALTED` (`src/nvidia/src/gpu/gsp_hs_falcon.rs:135`). Logged raw;
//!   this module draws no running/halted conclusion from it.
#![forbid(unsafe_code)]

use crate::gpu::MmioAccess;

/// `NV_PMC_BOOT_0`.
pub const REG_BOOT_0: u32 = 0x0000_0000;
/// `NV_PTOP_SCRATCH0`: bit 1 = VBIOS devinit completed (card POSTed).
pub const REG_DEVINIT_STATUS: u32 = 0x0002_240c;
/// `NV_PTOP_SCRATCH0_DEVINIT_COMPLETED`.
pub const DEVINIT_COMPLETED: u32 = 1 << 1;
/// `NV_PMC_ENABLE`.
pub const REG_PMC_ENABLE: u32 = 0x0000_0200;
/// Local memory range (`LOCAL_MEMORY_RANGE` in the Linux tree).
pub const REG_LOCAL_MEMORY_RANGE: u32 = 0x0010_0ce0;
/// WPR info register (indexed; read here at its current index only).
pub const REG_WPR_INFO: u32 = 0x0010_0cd4;
/// VPR info register (indexed; read here at its current index only).
pub const REG_VPR_INFO: u32 = 0x0010_0cd0;
/// Boot strap word.
pub const REG_STRAP: u32 = 0x0010_1000;
/// FB register `0x10ebb0` (bench cold-read source only, see module docs).
pub const REG_FB_10EBB0: u32 = 0x0010_ebb0;
/// PMU falcon `CPUCTL`.
pub const REG_PMU_CPUCTL: u32 = 0x0010_a100;
/// SEC2 falcon `CPUCTL`.
pub const REG_SEC2_CPUCTL: u32 = 0x0008_7100;

/// Every BAR0 offset [`PreGspStateProbe::read`] touches, in read order. Nothing else is accessed.
pub const PROBE_REGISTERS: [u32; 10] = [
    REG_BOOT_0,
    REG_DEVINIT_STATUS,
    REG_PMC_ENABLE,
    REG_LOCAL_MEMORY_RANGE,
    REG_WPR_INFO,
    REG_VPR_INFO,
    REG_STRAP,
    REG_FB_10EBB0,
    REG_PMU_CPUCTL,
    REG_SEC2_CPUCTL,
];

/// `true` for the values a BAR0 read returns when the register did not answer: all-ones
/// (no decode / surprise removal) and `0xbadfXXXX` (PRI error from an unpowered or absent unit).
pub const fn is_unreadable(raw: u32) -> bool {
    raw == u32::MAX || (raw >> 16) == 0xbadf
}

/// Linux `usable_bytes` (`src/nvidia/src/mmu/vram.rs:36-44`): `[9:4]` scaled by `2^([3:0]+20)`,
/// minus one sixteenth when bit 30 (ECC) is set.
pub const fn local_memory_usable_bytes(raw: u32) -> u64 {
    let bytes = (((raw >> 4) & 0x3f) as u64) << ((raw & 15) + 20);
    if raw & (1 << 30) != 0 {
        bytes / 16 * 15
    } else {
        bytes
    }
}

/// Raw values of [`PROBE_REGISTERS`] (40 bytes; safe to hold on a kernel stack).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreGspStateProbe {
    pub boot0: u32,
    pub devinit_status: u32,
    pub pmc_enable: u32,
    pub local_memory_range: u32,
    pub wpr_info: u32,
    pub vpr_info: u32,
    pub strap: u32,
    pub fb_10ebb0: u32,
    pub pmu_cpuctl: u32,
    pub sec2_cpuctl: u32,
}

impl PreGspStateProbe {
    /// Reads [`PROBE_REGISTERS`] in order. `io` is shared-borrowed: no write is possible.
    /// PASSIVE_LEVEL or above; no waits, no allocation.
    pub fn read(io: &impl MmioAccess) -> Self {
        Self {
            boot0: io.read32(REG_BOOT_0),
            devinit_status: io.read32(REG_DEVINIT_STATUS),
            pmc_enable: io.read32(REG_PMC_ENABLE),
            local_memory_range: io.read32(REG_LOCAL_MEMORY_RANGE),
            wpr_info: io.read32(REG_WPR_INFO),
            vpr_info: io.read32(REG_VPR_INFO),
            strap: io.read32(REG_STRAP),
            fb_10ebb0: io.read32(REG_FB_10EBB0),
            pmu_cpuctl: io.read32(REG_PMU_CPUCTL),
            sec2_cpuctl: io.read32(REG_SEC2_CPUCTL),
        }
    }

    /// Linux `is_pascal_devinit_completed` (`legacy_hal.rs:1350-1354`): `None` when `0x2240c`
    /// did not answer (all-ones or a `0xbad.....` sentinel), else bit 1.
    pub const fn posted(&self) -> Option<bool> {
        let v = self.devinit_status;
        if v == u32::MAX || (v >> 20) == 0xbad {
            None
        } else {
            Some(v & DEVINIT_COMPLETED != 0)
        }
    }

    /// Usable VRAM from `0x100ce0`, or `None` when it did not answer.
    pub const fn vram_bytes(&self) -> Option<u64> {
        if is_unreadable(self.local_memory_range) {
            None
        } else {
            Some(local_memory_usable_bytes(self.local_memory_range))
        }
    }
}

/// Capacity of each formatted probe line (`klog::record_str` keeps at most 160 bytes).
pub const PROBE_LINE_CAP: usize = 160;

/// Which of the two klog lines to format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeLine {
    /// Identity, POST, engine enables, VRAM, straps.
    Card,
    /// WPR/VPR current-index words and falcon `CPUCTL`.
    Protection,
}

struct Writer<'a> {
    buf: &'a mut [u8; PROBE_LINE_CAP],
    len: usize,
}

impl Writer<'_> {
    fn push(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.len == self.buf.len() {
                return;
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    fn hex8(&mut self, val: u32) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.push(b"0x");
        for i in (0..8).rev() {
            self.push(&[HEX[((val >> (i * 4)) & 0xf) as usize]]);
        }
    }

    fn dec(&mut self, mut val: u64) {
        let mut digits = [0u8; 20];
        let mut n = 0;
        loop {
            digits[n] = b'0' + (val % 10) as u8;
            n += 1;
            val /= 10;
            if val == 0 {
                break;
            }
        }
        while n > 0 {
            n -= 1;
            self.push(&[digits[n]]);
        }
    }

    /// ` name=0x........`, or ` name=n/r(0x........)` for an unreadable value.
    fn reg(&mut self, name: &[u8], raw: u32) {
        self.push(b" ");
        self.push(name);
        self.push(b"=");
        if is_unreadable(raw) {
            self.push(b"n/r(");
            self.hex8(raw);
            self.push(b")");
        } else {
            self.hex8(raw);
        }
    }
}

/// Formats one probe line into `buf` and returns its length (ASCII, no terminator).
///
/// - `Card`: `card: boot0=0x... post=0x... posted=yes|no|n/r pmc=0x... fb=0x...
///   vram=<N>MiB|n/r strap=0x... r10ebb0=0x...`
/// - `Protection`: `wpr: wpr_info=0x... vpr_info=0x... pmu_cpuctl=0x...
///   sec2_cpuctl=0x... (read-only, no index writes)`
///
/// Unreadable values (all-ones, `0xbadfXXXX`) print as `n/r(0x........)`.
pub fn format_probe_line(
    probe: &PreGspStateProbe,
    line: ProbeLine,
    buf: &mut [u8; PROBE_LINE_CAP],
) -> usize {
    let mut w = Writer { buf, len: 0 };
    match line {
        ProbeLine::Card => {
            w.push(b"card:");
            w.reg(b"boot0", probe.boot0);
            w.reg(b"post", probe.devinit_status);
            w.push(match probe.posted() {
                Some(true) => b" posted=yes",
                Some(false) => b" posted=no",
                None => b" posted=n/r",
            });
            w.reg(b"pmc", probe.pmc_enable);
            w.reg(b"fb", probe.local_memory_range);
            w.push(b" vram=");
            match probe.vram_bytes() {
                Some(bytes) => {
                    w.dec(bytes >> 20);
                    w.push(b"MiB");
                }
                None => w.push(b"n/r"),
            }
            w.reg(b"strap", probe.strap);
            w.reg(b"r10ebb0", probe.fb_10ebb0);
        }
        ProbeLine::Protection => {
            w.push(b"wpr:");
            w.reg(b"wpr_info", probe.wpr_info);
            w.reg(b"vpr_info", probe.vpr_info);
            w.reg(b"pmu_cpuctl", probe.pmu_cpuctl);
            w.reg(b"sec2_cpuctl", probe.sec2_cpuctl);
            w.push(b" (read-only, no index writes)");
        }
    }
    w.len
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use core::cell::Cell;

    /// Fake BAR0: answers from a fixed table, records every read and every write.
    pub(crate) struct FakeBar0 {
        regs: [(u32, u32); 10],
        reads: Cell<[u32; 32]>,
        nreads: Cell<usize>,
        pub(crate) writes: [(u32, u32); 8],
        pub(crate) nwrites: usize,
    }

    impl FakeBar0 {
        pub(crate) fn new(values: [u32; 10]) -> Self {
            let mut regs = [(0, 0); 10];
            for (slot, (&reg, &val)) in regs.iter_mut().zip(PROBE_REGISTERS.iter().zip(&values)) {
                *slot = (reg, val);
            }
            Self {
                regs,
                reads: Cell::new([0; 32]),
                nreads: Cell::new(0),
                writes: [(0, 0); 8],
                nwrites: 0,
            }
        }
        fn reads(&self) -> ([u32; 32], usize) {
            (self.reads.get(), self.nreads.get())
        }
    }

    impl MmioAccess for FakeBar0 {
        fn read32(&self, offset: u32) -> u32 {
            let mut log = self.reads.get();
            let n = self.nreads.get();
            log[n] = offset;
            self.reads.set(log);
            self.nreads.set(n + 1);
            self.regs
                .iter()
                .find(|(r, _)| *r == offset)
                .map_or(0xbadf_1100, |&(_, v)| v)
        }
        fn write32(&mut self, offset: u32, value: u32) {
            self.writes[self.nwrites] = (offset, value);
            self.nwrites += 1;
        }
    }

    /// Bench cold read, both GTX 1080 Ti (GP102) cards after a full power-off, BAR0 reads only:
    /// BOOT_0 `0x132000a1`, `0x2240c` 0, FB range `0xbadf3000`, `0x10ebb0` `0x40210f02`,
    /// `0x101000` `0x00400080`. PMC_ENABLE and the two CPUCTL words were not in that read and are
    /// synthetic here (PMU/SEC2 are FB-side units, so they get the same PRI error).
    pub(crate) const GP102_COLD: [u32; 10] = [
        0x1320_00a1, // boot0
        0x0000_0000, // 0x2240c
        0x4000_0100, // PMC_ENABLE (synthetic)
        0xbadf_3000, // 0x100ce0
        0xbadf_3000, // 0x100cd4
        0xbadf_3000, // 0x100cd0
        0x0040_0080, // 0x101000
        0x4021_0f02, // 0x10ebb0
        0xbadf_3000, // PMU CPUCTL (synthetic)
        0xbadf_3000, // SEC2 CPUCTL (synthetic)
    ];

    /// Synthetic warm (VBIOS-POSTed) GP102: devinit bit set, 11 GiB (`0x100ce0` = `0xba`,
    /// `11 << (10 + 20)`), WPR/VPR current index 0, PMU and SEC2 halted. Not a recorded read.
    pub(crate) const GP102_POSTED: [u32; 10] = [
        0x1320_00a1,
        0x0000_0002,
        0x5c6c_f1e1,
        0x0000_00ba,
        0x0000_0000,
        0x0000_0000,
        0x0040_0080,
        0x4021_0f02,
        0x0000_0010,
        0x0000_0010,
    ];

    fn line(probe: &PreGspStateProbe, which: ProbeLine) -> ([u8; PROBE_LINE_CAP], usize) {
        let mut buf = [0u8; PROBE_LINE_CAP];
        let n = format_probe_line(probe, which, &mut buf);
        (buf, n)
    }

    #[test]
    fn probe_reads_exactly_the_fixed_set_in_order_and_never_writes() {
        for fixture in [GP102_COLD, GP102_POSTED] {
            let bar0 = FakeBar0::new(fixture);
            let probe = PreGspStateProbe::read(&bar0);
            let (reads, n) = bar0.reads();
            assert_eq!(&reads[..n], &PROBE_REGISTERS[..]);
            assert_eq!(bar0.nwrites, 0, "probe must not write BAR0");
            assert_eq!(&bar0.writes[..bar0.nwrites], &[] as &[(u32, u32)]);
            assert_eq!(probe.boot0, 0x1320_00a1);
        }
    }

    #[test]
    fn probe_register_set_has_no_index_or_write_side_registers_beyond_the_plain_reads() {
        // The WPR/VPR info registers are only read at their current index; the indexed
        // WPR1/WPR2 bounds (selectors 2..=5) would need a write and are not in the set.
        assert_eq!(
            PROBE_REGISTERS
                .iter()
                .filter(|&&r| r == REG_WPR_INFO || r == REG_VPR_INFO)
                .count(),
            2
        );
        let mut sorted = PROBE_REGISTERS;
        sorted.sort_unstable();
        assert!(sorted.windows(2).all(|w| w[0] != w[1]), "no duplicates");
    }

    #[test]
    fn gp102_bench_cold_read_formats_as_cold_with_unreadable_fb() {
        let probe = PreGspStateProbe::read(&FakeBar0::new(GP102_COLD));
        assert_eq!(probe.posted(), Some(false));
        assert_eq!(probe.vram_bytes(), None);
        let (buf, n) = line(&probe, ProbeLine::Card);
        assert_eq!(
            &buf[..n],
            &b"card: boot0=0x132000a1 post=0x00000000 posted=no pmc=0x40000100 \
fb=n/r(0xbadf3000) vram=n/r strap=0x00400080 r10ebb0=0x40210f02"[..]
        );
        let (buf, n) = line(&probe, ProbeLine::Protection);
        assert_eq!(
            &buf[..n],
            &b"wpr: wpr_info=n/r(0xbadf3000) vpr_info=n/r(0xbadf3000) \
pmu_cpuctl=n/r(0xbadf3000) sec2_cpuctl=n/r(0xbadf3000) (read-only, no index writes)"[..]
        );
    }

    #[test]
    fn gp102_posted_formats_11_gib_and_posted() {
        let probe = PreGspStateProbe::read(&FakeBar0::new(GP102_POSTED));
        assert_eq!(probe.posted(), Some(true));
        assert_eq!(probe.vram_bytes(), Some(11 << 30));
        let (buf, n) = line(&probe, ProbeLine::Card);
        assert_eq!(
            &buf[..n],
            &b"card: boot0=0x132000a1 post=0x00000002 posted=yes pmc=0x5c6cf1e1 \
fb=0x000000ba vram=11264MiB strap=0x00400080 r10ebb0=0x40210f02"[..]
        );
        let (buf, n) = line(&probe, ProbeLine::Protection);
        assert_eq!(
            &buf[..n],
            &b"wpr: wpr_info=0x00000000 vpr_info=0x00000000 pmu_cpuctl=0x00000010 \
sec2_cpuctl=0x00000010 (read-only, no index writes)"[..]
        );
    }

    #[test]
    fn all_ones_card_is_unreadable_everywhere() {
        let probe = PreGspStateProbe::read(&FakeBar0::new([u32::MAX; 10]));
        assert_eq!(probe.posted(), None);
        assert_eq!(probe.vram_bytes(), None);
        let (buf, n) = line(&probe, ProbeLine::Card);
        assert!(
            buf[..n].starts_with(b"card: boot0=n/r(0xffffffff) post=n/r(0xffffffff) posted=n/r")
        );
        assert!(n < PROBE_LINE_CAP, "worst case must not truncate");
        let (_, n) = line(&probe, ProbeLine::Protection);
        assert!(n < PROBE_LINE_CAP, "worst case must not truncate");
    }

    #[test]
    fn unreadable_rules() {
        assert!(is_unreadable(u32::MAX));
        assert!(is_unreadable(0xbadf_3000));
        assert!(is_unreadable(0xbadf_1100));
        assert!(!is_unreadable(0xbad0_0000));
        assert!(!is_unreadable(0));
        assert!(!is_unreadable(0x4021_0f02));
        // Posted follows the Linux predicate (any `0xbad.....`), stricter than the formatter.
        let mut p = PreGspStateProbe::read(&FakeBar0::new(GP102_POSTED));
        p.devinit_status = 0xbad0_0002;
        assert_eq!(p.posted(), None);
    }

    #[test]
    fn local_memory_decode_matches_linux_usable_bytes() {
        assert_eq!(local_memory_usable_bytes(0xba), 11 << 30);
        assert_eq!(local_memory_usable_bytes(0x8a), 8 << 30);
        // ECC (bit 30) keeps fifteen sixteenths.
        assert_eq!(
            local_memory_usable_bytes((1 << 30) | 0x8a),
            (8u64 << 30) / 16 * 15
        );
        assert_eq!(local_memory_usable_bytes(0), 0);
    }
}
