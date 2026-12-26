//! Pre-Hopper L2 sysmem eviction, FB flush wait, Turing/Ampere BAR1 instance-block rebind,
//! VF TLB invalidation, failure diagnostics, and BAR1 round-trip probe helpers.
//!
//! Ported from `nvdriver/nvdriver` `1980a846` (`#231`) and `a7e2a488` (`#228`)
//! (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::chip_arch::{ArchFamily, BootId};
use nv_win_abi::NvStatus;

/// `NV_UFLUSH_FB_FLUSH`: writing 1 starts an FB flush, busy while bits `1:0` are set.
pub const UFLUSH_FB_FLUSH: u32 = 0x0007_0000;
/// `NV_UFLUSH_L2_FLUSH_DIRTY`: writing 1 flushes dirty L2 lines before sysmem eviction.
pub const L2_FLUSH_DIRTY: u32 = 0x0007_0010;
/// `NV_PBUS_BAR1_BLOCK` and `NV_PBUS_BIND_STATUS`.
pub const PBUS_BAR1_BLOCK: u32 = 0x0000_1704;
pub const PBUS_BIND_STATUS: u32 = 0x0000_1710;
/// `NV_VIRTUAL_FUNCTION_PRIV_L2_SYSMEM_INVALIDATE` (pre-Hopper Turing/Ampere/Ada).
pub const VF_L2_SYSMEM_INVALIDATE: u32 = 0x00b8_0f00;
/// VF BAR1 bind registers (`tu102/dev_vm.h`, base `0xb8_0000`).
pub const VF_BAR1_BLOCK: u32 = 0x00b8_0f40;
pub const VF_BIND_STATUS: u32 = 0x00b8_0f50;
/// VF PRI MMU fault diagnostic registers (`tu102/dev_vm.h`).
pub const VF_MMU_FAULT_ADDR_LO: u32 = 0x00b8_3080;
pub const VF_MMU_FAULT_ADDR_HI: u32 = 0x00b8_3084;
pub const VF_MMU_FAULT_INST_LO: u32 = 0x00b8_3088;
pub const VF_MMU_FAULT_INST_HI: u32 = 0x00b8_308c;
pub const VF_MMU_FAULT_INFO: u32 = 0x00b8_3090;
pub const VF_MMU_FAULT_STATUS: u32 = 0x00b8_3094;
/// `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE_PDB` / `_UPPER_PDB` / `_INVALIDATE` (VF PRI).
pub const VF_MMU_INVALIDATE_PDB: u32 = 0x00b8_30a0;
pub const VF_MMU_INVALIDATE_UPPER_PDB: u32 = 0x00b8_30a4;
pub const VF_MMU_INVALIDATE: u32 = 0x00b8_30b0;

/// Turing BAR1 TLB invalidate command (`TRIGGER | ALL_VA | HUBTLB_ONLY | SYS_MEMBAR | ACK_GLOBALLY`).
pub const TURING_BAR1_INVALIDATE_ENTRIES: u32 = 0x8000_00c5;

const FB_FLUSH_BUSY: u32 = 0b11;
const FB_FLUSH_FAST_READS: u32 = 1000;
const FB_FLUSH_TIMEOUT_US: u64 = 100_000;

/// Turing/pre-Hopper MMU invalidate barrier bits: `SYS_MEMBAR` (bit 6) | `ACK_GLOBALLY` (bit 7).
pub const TLB_INVALIDATE_MEMBAR_WAR: u32 = (1 << 6) | (1 << 7);

/// Returns `true` when `word` is a PRI error response (`0xbad0_0000..=0xbadf_ffff`).
#[inline]
pub const fn is_pri_error_word(word: u32) -> bool {
    (word & 0xfff0_0000) == 0xbad0_0000
}

/// Returns `true` when `word` is either a PRI error response or PCIe bus loss (`0xffff_ffff`).
#[inline]
pub const fn is_pri_or_bus_error(word: u32) -> bool {
    word == u32::MAX || is_pri_error_word(word)
}

/// Returns `true` when client TLB invalidations on `family` require `SYS_MEMBAR | ACK_GLOBALLY`
/// (`#231`: required on Turing `TU10x`/`TU11x`, no-op on Ampere/Ada 580).
pub const fn needs_turing_membar_war(family: ArchFamily) -> bool {
    matches!(family, ArchFamily::Turing)
}

/// Builds a `NV_VIRTUAL_FUNCTION_PRIV_MMU_INVALIDATE` command word (`ALL_VA`, optional `ALL_PDB`,
/// and optional `SYS_MEMBAR | ACK_GLOBALLY` barrier bits).
pub const fn vf_tlb_invalidate_cmd(all_pdb: bool, membar_war: bool) -> u32 {
    let mut cmd = 0x8000_0001u32; // TRIGGER | ALL_VA
    if all_pdb {
        cmd |= 1 << 1; // ALL_PDB
    }
    if membar_war {
        cmd |= TLB_INVALIDATE_MEMBAR_WAR;
    }
    cmd
}

/// VF PRI MMU TLB invalidation descriptor covering all PDBs, a targeted VRAM/sysmem PDB, or
/// Turing/Ampere BAR1 HUBTLB invalidations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VfTlbInvalidate {
    /// Every PDB; `true` adds [`TLB_INVALIDATE_MEMBAR_WAR`].
    AllPdbs(bool),
    /// One VRAM PDB; `true` adds [`TLB_INVALIDATE_MEMBAR_WAR`].
    VideoPdb(u64, bool),
    /// One sysmem PDB (zero-FB families); `true` adds [`TLB_INVALIDATE_MEMBAR_WAR`].
    SysmemPdb(u64, bool),
    /// Turing BAR1 HUBTLB invalidate (`0x8000_00c5`: `SYS_MEMBAR | ACK_GLOBALLY`).
    TuringBar1(u64),
    /// Ampere GA10x BAR1 HUBTLB invalidate (`TRIGGER | ALL_VA | HUBTLB_ONLY | NON_LINK_TLBS`).
    AmpereBar1(u64),
}

impl VfTlbInvalidate {
    /// Issues the VF PRI TLB invalidation sequence (`wait -> optional PDB/UPPER_PDB -> trigger -> wait`).
    pub fn issue<E>(
        self,
        wait: impl Fn() -> Result<(), E>,
        mut write: impl FnMut(u32, u32),
    ) -> Result<(), E> {
        const PDB_APERTURE_SYS_MEM: u32 = 1 << 1;
        const TRIGGER_ALL_VA: u32 = 0x8000_0001;
        const ALL_PDBS: u32 = 1 << 1;
        const HUBTLB_ONLY: u32 = 1 << 2;
        const NON_LINK_TLBS: u32 = 2 << 15;

        let war = |on: bool| if on { TLB_INVALIDATE_MEMBAR_WAR } else { 0 };
        let (pdb, aperture_bit, command) = match self {
            Self::AllPdbs(w) => (None, 0, TRIGGER_ALL_VA | ALL_PDBS | war(w)),
            Self::VideoPdb(p, w) => (Some(p), 0, TRIGGER_ALL_VA | war(w)),
            Self::SysmemPdb(p, w) => (Some(p), PDB_APERTURE_SYS_MEM, TRIGGER_ALL_VA | war(w)),
            Self::TuringBar1(p) => (Some(p), 0, TURING_BAR1_INVALIDATE_ENTRIES),
            Self::AmpereBar1(p) => (Some(p), 0, TRIGGER_ALL_VA | HUBTLB_ONLY | NON_LINK_TLBS),
        };
        wait()?;
        if let Some(pdb) = pdb {
            write(
                VF_MMU_INVALIDATE_PDB,
                (((pdb >> 12) as u32) << 4) | aperture_bit,
            );
            write(VF_MMU_INVALIDATE_UPPER_PDB, ((pdb >> 40) as u32) & 0xf_ffff);
        }
        write(VF_MMU_INVALIDATE, command);
        wait()
    }
}

/// Pre-Hopper (Turing/Ampere/Ada) L2 sysmem eviction sequence: flushes dirty L2 lines
/// (`0x7_0010`) then invalidates L2 sysmem lines (`0xb8_0f00`), matching stock
/// `kern_mem_sys_gm107.c:117-128` and `kern_mem_sys_gm200.c:91-110`.
///
/// Stops immediately if either register reads `u32::MAX` (GPU lost off the PCIe bus).
/// Returns the first register that failed to complete, or `None` when both succeeded.
pub fn pre_hopper_evict_sysmem(
    mut read: impl FnMut(u32) -> u32,
    mut write: impl FnMut(u32, u32),
    mut expired: impl FnMut() -> bool,
) -> Option<u32> {
    const PENDING_OR_OUTSTANDING: u32 = 0b11;
    let mut stuck = None;
    for reg in [L2_FLUSH_DIRTY, VF_L2_SYSMEM_INVALIDATE] {
        write(reg, 1);
        let mut timed_out = false;
        loop {
            match read(reg) {
                u32::MAX => return stuck.or(Some(reg)),
                v if (v & PENDING_OR_OUTSTANDING) == 0 => break,
                _ if timed_out => {
                    stuck = stuck.or(Some(reg));
                    break;
                }
                _ => {
                    timed_out = expired();
                    core::hint::spin_loop();
                }
            }
        }
    }
    stuck
}

/// Waits for an FB flush started by writing `1` to [`UFLUSH_FB_FLUSH`]: up to
/// [`FB_FLUSH_FAST_READS`] fast polls without consulting the clock, then up to
/// [`FB_FLUSH_TIMEOUT_US`] microseconds with `pause` between polls.
///
/// - Returns `Ok(())` once `FB_FLUSH_BUSY` clears.
/// - Returns `Err(NvStatus::INVALID_DATA)` immediately on a PRI error word (`0xbad0_0000..=0xbadf_ffff`).
/// - Returns `Err(NvStatus::TIMEOUT)` immediately on `u32::MAX` (GPU off the PCIe bus) or when
///   the deadline expires while still busy.
pub fn fb_flush_wait(
    mut read: impl FnMut() -> u32,
    mut now_ns: impl FnMut() -> u64,
    mut pause: impl FnMut(),
) -> Result<(), NvStatus> {
    let mut settled = || match read() {
        u32::MAX => Some(Err(NvStatus::TIMEOUT)),
        v if is_pri_error_word(v) => Some(Err(NvStatus::INVALID_DATA)),
        v if (v & FB_FLUSH_BUSY) == 0 => Some(Ok(())),
        _ => None,
    };
    for _ in 0..FB_FLUSH_FAST_READS {
        if let Some(done) = settled() {
            return done;
        }
    }
    let end = now_ns().saturating_add(FB_FLUSH_TIMEOUT_US * 1000);
    loop {
        if let Some(done) = settled() {
            return done;
        }
        if now_ns() > end {
            return settled().unwrap_or(Err(NvStatus::TIMEOUT));
        }
        pause();
    }
}

/// Snapshot of BAR1 bind and VF PRI MMU fault registers captured on Turing / GA10x failure
/// (`#228`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar1FailureDiag {
    pub vf_bar1_block: u32,
    pub vf_bind_status: u32,
    pub pbus_bar1_block: u32,
    pub pbus_bind_status: u32,
    pub fault_addr: u64,
    pub fault_inst: u64,
    pub fault_info: u32,
    pub fault_status: u32,
}

/// Mockable BAR1 root write, FB flush, instance-block bind, and TLB invalidate transport.
pub trait Bar1RootIo {
    fn read_reg(&self, reg: u32) -> u32;
    fn write_reg(&self, reg: u32, value: u32);
    /// CPU write-combining flush (`osFlushCpuWriteCombineBuffer`) after writing `VF_BAR1_BLOCK`.
    fn flush_writes(&self);
    /// Architecture-matched FB / sysmembar flush before rebinding or invalidating.
    fn flush_fb(&mut self) -> Result<(), NvStatus>;
    fn read_fb32(&self, addr: u64) -> u32;
    fn read_root(&self, addr: u64) -> u64;
    fn write_root(&self, addr: u64, entry: u64);
    fn poll_bind(&self, done: impl FnMut() -> bool) -> bool;
    fn invalidate_wait(&self) -> Result<(), NvStatus>;
}

/// BAR1 invalidation & instance-block rebind strategy per GPU family (`#228`).
///
/// - `Turing`: flushes FB, rebinds `VF_BAR1_BLOCK` (`0xb8_0f40`/`0xb8_0f50`, matching
///   `kbusBar1InstBlkBind_TU102`), and issues [`VfTlbInvalidate::TuringBar1`].
/// - `Ampere` (`GA10x`, `implementation != 0`): flushes FB, rebinds `VF_BAR1_BLOCK`, and issues
///   [`VfTlbInvalidate::AmpereBar1`].
/// - `AllPdbs` (`GA100` and all other families): flushes FB and issues generic `AllPdbs`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bar1Invalidate {
    AllPdbs = 0,
    Turing = 1,
    Ampere = 2,
}

impl Bar1Invalidate {
    /// Architecture dispatch from decoded `BootId`.
    pub const fn from_boot(chip: BootId) -> Self {
        match chip.arch_family() {
            Some(ArchFamily::Turing) => Self::Turing,
            Some(ArchFamily::Ampere) if chip.implementation != 0 => Self::Ampere,
            _ => Self::AllPdbs,
        }
    }

    /// Invalidates BAR1 translations without rebinding the instance block.
    pub fn issue(self, io: &impl Bar1RootIo, pdb: u64) -> Result<(), NvStatus> {
        let command = match self {
            Self::Turing => VfTlbInvalidate::TuringBar1(pdb),
            Self::Ampere => VfTlbInvalidate::AmpereBar1(pdb),
            Self::AllPdbs => VfTlbInvalidate::AllPdbs(false),
        };
        command.issue(
            || io.invalidate_wait(),
            |reg, value| io.write_reg(reg, value),
        )
    }

    /// Rejects a saved Turing or GA10x root if either 32-bit half reads as all ones.
    pub const fn root_entry_readable(self, entry: u64) -> bool {
        match self {
            Self::AllPdbs => true,
            Self::Turing | Self::Ampere => {
                entry as u32 != u32::MAX && (entry >> 32) as u32 != u32::MAX
            }
        }
    }

    fn update_bar1_root(
        self,
        io: &mut impl Bar1RootIo,
        root: u64,
        entry: u64,
        fb_len: u64,
    ) -> Result<(), NvStatus> {
        io.write_root(root, entry);
        // Drain PRAMIN writes and flush FB/L2 before rebinding or invalidating.
        if self == Self::AllPdbs {
            let _ = io.read_fb32(root);
        } else if io.read_root(root) != entry {
            return Err(NvStatus::INVALID_DATA);
        }
        io.flush_fb()?;
        if matches!(self, Self::Turing | Self::Ampere) {
            rebind_bar1(io, root, fb_len)?;
        }
        self.issue(io, root)
    }

    /// Installs `new` at `root`, runs `verify`, and on failure captures diagnostics via
    /// `on_failure` *before* rolling back to `old`. Returns `(primary_err, rollback_result)`.
    #[allow(clippy::too_many_arguments)]
    pub fn replace_bar1_root<I: Bar1RootIo>(
        self,
        io: &mut I,
        root: u64,
        old: u64,
        new: u64,
        fb_len: u64,
        verify: impl FnOnce(&mut I) -> Result<(), NvStatus>,
        on_failure: impl FnOnce(&I),
    ) -> Result<(), (NvStatus, Result<(), NvStatus>)> {
        if let Err(e) = self
            .update_bar1_root(io, root, new, fb_len)
            .and_then(|()| verify(io))
        {
            on_failure(io);
            return Err((e, self.update_bar1_root(io, root, old, fb_len)));
        }
        Ok(())
    }

    /// Restores a previously saved BAR1 root entry (flushing FB, rebinding on Turing/GA10x,
    /// and invalidating BAR1 TLBs).
    pub fn restore_bar1_root(
        self,
        io: &mut impl Bar1RootIo,
        root: u64,
        old: u64,
        fb_len: u64,
    ) -> Result<(), NvStatus> {
        self.update_bar1_root(io, root, old, fb_len)
    }

    /// Captures BAR1 bind registers (`0xb8_0f40`/`0xb8_0f50`, `0x1704`/`0x1710`) and VF PRI
    /// MMU fault registers (`0xb8_3080..=0xb8_3094`) when Turing or GA10x BAR1 setup fails.
    pub fn read_failure_diag(self, io: &impl Bar1RootIo) -> Option<Bar1FailureDiag> {
        match self {
            Self::Turing | Self::Ampere => {
                let vf_bar1_block = io.read_reg(VF_BAR1_BLOCK);
                let vf_bind_status = io.read_reg(VF_BIND_STATUS);
                let pbus_bar1_block = io.read_reg(PBUS_BAR1_BLOCK);
                let pbus_bind_status = io.read_reg(PBUS_BIND_STATUS);
                let fault_status = io.read_reg(VF_MMU_FAULT_STATUS);
                let fault_info = io.read_reg(VF_MMU_FAULT_INFO);
                let fault_lo = u64::from(io.read_reg(VF_MMU_FAULT_ADDR_LO));
                let fault_hi = u64::from(io.read_reg(VF_MMU_FAULT_ADDR_HI));
                let inst_lo = u64::from(io.read_reg(VF_MMU_FAULT_INST_LO));
                let inst_hi = u64::from(io.read_reg(VF_MMU_FAULT_INST_HI));
                Some(Bar1FailureDiag {
                    vf_bar1_block,
                    vf_bind_status,
                    pbus_bar1_block,
                    pbus_bind_status,
                    fault_addr: (fault_hi << 32) | fault_lo,
                    fault_inst: (inst_hi << 32) | inst_lo,
                    fault_info,
                    fault_status,
                })
            }
            Self::AllPdbs => None,
        }
    }
}

/// Re-fetches the enabled video-memory BAR1 instance block (`VF_BAR1_BLOCK`), verifying it names
/// `root` as its PDB at `+0x200..+0x208`, waiting for `VF_BIND_STATUS` idle before and after.
fn rebind_bar1(io: &impl Bar1RootIo, root: u64, fb_len: u64) -> Result<(), NvStatus> {
    let value = io.read_reg(VF_BAR1_BLOCK);
    let block = u64::from(value & 0x0fff_ffff) << 12;
    if value >> 31 != 1 || ((value >> 28) & 3) != 0 || block.saturating_add(0x208) > fb_len {
        return Err(NvStatus::INVALID_DATA);
    }
    let pdb = (u64::from(io.read_fb32(block + 0x204)) << 32)
        | u64::from(io.read_fb32(block + 0x200) & 0xffff_f000);
    if pdb != root {
        return Err(NvStatus::INVALID_DATA);
    }
    wait_bind_idle(io)?;
    io.write_reg(VF_BAR1_BLOCK, value);
    io.flush_writes();
    wait_bind_idle(io)
}

fn wait_bind_idle(io: &impl Bar1RootIo) -> Result<(), NvStatus> {
    let mut pri = false;
    let done = io.poll_bind(|| {
        let status = io.read_reg(VF_BIND_STATUS);
        pri = is_pri_or_bus_error(status);
        pri || (status & 3) == 0
    });
    if pri {
        Err(NvStatus::INVALID_DATA)
    } else if done {
        Ok(())
    } else {
        Err(NvStatus::TIMEOUT)
    }
}

/// Runs `activate`; on error, invokes `on_failure` (with any inner diagnostic snapshot captured
/// before rollback/unmap) prior to `recover`.
#[inline(always)]
pub fn activate_with_failure_diag<C, E, D>(
    ctx: &mut C,
    activate: impl FnOnce(&mut C) -> Result<(), (E, Option<D>)>,
    on_failure: impl FnOnce(&C, Option<D>),
    recover: impl FnOnce(&mut C, E) -> Result<(), E>,
) -> Result<(), E> {
    if let Err((e, diag)) = activate(ctx) {
        on_failure(ctx, diag);
        return recover(ctx, e);
    }
    Ok(())
}

/// Mockable BAR0 / FB-flush / PCI BAR1 transport for [`bar1_roundtrip_probe_with`].
pub trait Bar1RoundtripIo {
    fn bar1_map(&mut self, bar1_va: u64, bytes: u64) -> Result<(), NvStatus>;
    fn bar1_unmap(&mut self);
    fn bar1_read32(&mut self, offset: u64, value: &mut u32) -> Result<(), NvStatus>;
    fn bar1_write32(&mut self, offset: u64, value: u32) -> Result<(), NvStatus>;
    fn bar0_read32(&mut self, phys: u64) -> u32;
    fn bar0_write32(&mut self, phys: u64, value: u32);
    fn flush_fb(&mut self) -> Result<(), NvStatus>;
}

/// Probe pattern written via BAR0 (`phys + 0`) and read back through BAR1.
pub const PROBE_BAR0_PATTERN: u32 = 0x6a10_2b1a;
/// Probe pattern written via BAR1 (`+4`) and read back through BAR0 (`phys + 4`).
pub const PROBE_BAR1_PATTERN: u32 = 0x51de_0ba1;

/// Runs the BAR0 <-> BAR1 round-trip probe at `(phys, bar1_va)`:
/// maps a 4 KiB BAR1 window, writes [`PROBE_BAR0_PATTERN`] to `phys` and clears `phys + 4` via
/// BAR0 before draining PRAMIN and flushing FB, checks all three BAR1 ops, always unmaps BAR1,
/// and zeroes both words before returning.
pub fn bar1_roundtrip_probe_with(
    io: &mut impl Bar1RoundtripIo,
    phys: u64,
    bar1_va: u64,
) -> Result<(u32, u32), NvStatus> {
    io.bar1_map(bar1_va, 0x1000)
        .map_err(|_| NvStatus::INVALID_DATA)?;
    io.bar0_write32(phys, PROBE_BAR0_PATTERN);
    io.bar0_write32(phys + 4, 0);
    let _ = io.bar0_read32(phys);
    if let Err(e) = io.flush_fb() {
        io.bar1_unmap();
        io.bar0_write32(phys, 0);
        io.bar0_write32(phys + 4, 0);
        return Err(e);
    }
    let (mut got, mut flush) = (0u32, 0u32);
    let bar1_ok = io.bar1_read32(0, &mut got).is_ok()
        && io.bar1_write32(4, PROBE_BAR1_PATTERN).is_ok()
        && io.bar1_read32(4, &mut flush).is_ok();
    io.bar1_unmap();
    if !bar1_ok {
        io.bar0_write32(phys, 0);
        io.bar0_write32(phys + 4, 0);
        return Err(NvStatus::INVALID_DATA);
    }
    let back = io.bar0_read32(phys + 4);
    io.bar0_write32(phys, 0);
    io.bar0_write32(phys + 4, 0);
    Ok((got, back))
}

/// Base BAR0 offset of the `NV_PRAMIN` VRAM window (`0x0070_0000`).
pub const NV_PRAMIN_BASE: u32 = 0x0070_0000;

/// Architecture-matched page-table write flush strategy (`#219`, `nvdriver/nvdriver@721f6bf6`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PtWriteFlushMode {
    /// Stock `kbusFlushSingle_GV100` (`bReadCpuPointerToFlush`) on Turing, Ampere, and Ada
    /// with video memory: full memory fence + one read through the CPU mapping used for writes
    /// (PRAMIN when used, plus BAR1 WC drain), with no `NV_UFLUSH_FB_FLUSH` write/poll.
    CpuMappingRead,
    /// Zero-FB chips and chips past Ada (Hopper/Blackwell/Rubin) keep `NV_UFLUSH_FB_FLUSH`.
    FbFlush,
}

/// Selects the stock page-table write flush strategy for `(family, zero_fb)` (`#219`).
pub const fn pt_write_flush_mode(family: ArchFamily, zero_fb: bool) -> PtWriteFlushMode {
    if zero_fb {
        return PtWriteFlushMode::FbFlush;
    }
    match family {
        ArchFamily::Turing | ArchFamily::Ampere | ArchFamily::Ada => {
            PtWriteFlushMode::CpuMappingRead
        }
        _ => PtWriteFlushMode::FbFlush,
    }
}

/// Mockable transport for [`flush_pt_writes_with`].
pub trait PtWriteFlushIo {
    /// Full CPU memory fence ordering page-table writes before the flush read.
    fn fence(&self);
    /// Reads one dword through `NV_PRAMIN` (`NV_PRAMIN_BASE`), returning an error only on a
    /// transport/bus failure (VRAM contents themselves are arbitrary data).
    fn read_pramin0(&mut self) -> Result<(), NvStatus>;
    /// Drains the BAR1 write-combining buffer via one read through the CPU mapping.
    fn drain_bar1_wc(&mut self) -> Result<(), NvStatus>;
    /// Issues and waits for `NV_UFLUSH_FB_FLUSH`.
    fn fb_flush(&mut self) -> Result<(), NvStatus>;
}

/// Flushes page-table writes according to `mode` (`#219`, `nvdriver/nvdriver@721f6bf6`).
///
/// If `*pramin_used` is set, performs one `NV_PRAMIN` read and clears `*pramin_used` **only**
/// after the read succeeds (so a failed read leaves the PRAMIN flush owed). Always propagates
/// BAR1 drain failures; issues `fb_flush()` only under [`PtWriteFlushMode::FbFlush`].
pub fn flush_pt_writes_with(
    mode: PtWriteFlushMode,
    pramin_used: &mut bool,
    io: &mut impl PtWriteFlushIo,
) -> Result<(), NvStatus> {
    io.fence();
    if *pramin_used {
        io.read_pramin0()?;
        *pramin_used = false;
    }
    io.drain_bar1_wc()?;
    match mode {
        PtWriteFlushMode::CpuMappingRead => Ok(()),
        PtWriteFlushMode::FbFlush => io.fb_flush(),
    }
}

/// Returns whether unmapping a page with `(is_sysmem, is_volatile)` on `family` requires an L2
/// sysmem eviction after TLB invalidation (`#213`, `kmemsysNeedInvalidateGpuCacheOnUnmap_T194`
/// and `nvdriver/nvdriver@c01804f2`).
///
/// Applies to Ampere and Ada for non-volatile (GPU-cached) system memory; Turing evicts at map
/// time and Hopper+ are excluded.
pub const fn needs_l2_invalidate_at_unmap(
    family: ArchFamily,
    is_sysmem: bool,
    is_volatile: bool,
) -> bool {
    matches!(family, ArchFamily::Ampere | ArchFamily::Ada) && is_sysmem && !is_volatile
}

/// Per-VA-space tracker for L2 sysmem evictions owed by unmaps of GPU-cached system memory
/// (`#213`, `nvdriver/nvdriver@c01804f2`).
///
/// Keeping this flag per VA space ensures a failed TLB invalidate on one VA space cannot be
/// prematurely cleared by an eviction on a different VA space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VasL2EvictTracker {
    evict_owed: bool,
}

impl VasL2EvictTracker {
    pub const fn new() -> Self {
        Self { evict_owed: false }
    }

    pub const fn is_owed(&self) -> bool {
        self.evict_owed
    }

    /// Records an unmap of a page with known `(is_sysmem, is_volatile)` attributes.
    /// Does nothing until the GPU has seen at least one GPU-cached sysmem mapping.
    pub fn note_unmap(
        &mut self,
        family: ArchFamily,
        gpu_seen_cached_sysmem: bool,
        is_sysmem: bool,
        is_volatile: bool,
    ) {
        if gpu_seen_cached_sysmem && needs_l2_invalidate_at_unmap(family, is_sysmem, is_volatile) {
            self.evict_owed = true;
        }
    }

    /// Records an unmap or sparse-range teardown that drops page tables without reading every PTE.
    /// Owes an eviction on Ampere/Ada once the GPU has seen any GPU-cached sysmem mapping.
    pub fn note_unread_unmap(&mut self, family: ArchFamily, gpu_seen_cached_sysmem: bool) {
        if gpu_seen_cached_sysmem && matches!(family, ArchFamily::Ampere | ArchFamily::Ada) {
            self.evict_owed = true;
        }
    }

    /// Settles an owed L2 sysmem eviction after a VA-space TLB invalidation.
    ///
    /// - When `tlb_ok` is `false`, does not call `evict` and keeps `evict_owed` set.
    /// - When nothing is owed, returns `Ok(false)` without touching the L2.
    /// - When `tlb_ok` is `true` and an eviction is owed, calls `evict()` and clears `evict_owed`
    ///   only on `Ok(())`, returning `Ok(true)`.
    pub fn settle_after_tlb_invalidate<E>(
        &mut self,
        tlb_ok: bool,
        evict: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        if !tlb_ok || !self.evict_owed {
            return Ok(false);
        }
        evict()?;
        self.evict_owed = false;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::cell::{Cell, RefCell};
    use std::vec::Vec;

    fn run_fb_flush_wait(busy_reads: u64, busy_val: u32) -> (Result<(), NvStatus>, u64, u64) {
        let mut reads = 0u64;
        let mut pauses = 0u64;
        let clock = Cell::new(0u64);
        let res = fb_flush_wait(
            || {
                reads += 1;
                if reads <= busy_reads {
                    busy_val
                } else {
                    0
                }
            },
            || clock.get(),
            || {
                pauses += 1;
                assert!(pauses <= 200, "fb_flush_wait exceeded bounded pause count");
                clock.set(clock.get() + 1_000_000);
            },
        );
        (res, reads, pauses)
    }

    #[test]
    fn fb_flush_wait_completes_fast_timed_times_out_and_handles_pri_and_bus_loss() {
        // Fast-path completion before consulting the clock.
        assert_eq!(run_fb_flush_wait(2, 0b10), (Ok(()), 3, 0));

        // Timed completion after exceeding FB_FLUSH_FAST_READS (reaches pause()).
        let fast = u64::from(FB_FLUSH_FAST_READS);
        assert_eq!(run_fb_flush_wait(fast + 5, 0b01), (Ok(()), fast + 6, 5));

        // Still busy past the 100 ms timeout returns TIMEOUT (101 pauses at 1 ms/pause,
        // plus one final post-expiry read).
        let (res, reads, pauses) = run_fb_flush_wait(u64::MAX, 0b01);
        assert_eq!(res, Err(NvStatus::TIMEOUT));
        assert_eq!(pauses, 101);
        assert_eq!(reads, fast + 101 + 2);

        // Late completion on the final read right after the deadline returns Ok(()).
        assert_eq!(
            run_fb_flush_wait(fast + 101 + 1, 0b01),
            (Ok(()), fast + 101 + 2, 101)
        );

        // Immediate bus loss (`u32::MAX`) -> TIMEOUT; PRI error (`0xbadf_xxxx`) -> INVALID_DATA.
        assert_eq!(
            run_fb_flush_wait(u64::MAX, u32::MAX),
            (Err(NvStatus::TIMEOUT), 1, 0)
        );
        assert_eq!(
            run_fb_flush_wait(u64::MAX, 0xbadf_5040),
            (Err(NvStatus::INVALID_DATA), 1, 0)
        );

        // Bus lost after transitioning into the timed wait loop.
        let mut reads = 0u32;
        assert_eq!(
            fb_flush_wait(
                || {
                    reads += 1;
                    if reads <= FB_FLUSH_FAST_READS {
                        1
                    } else {
                        u32::MAX
                    }
                },
                || 0,
                || panic!("paused after bus loss"),
            ),
            Err(NvStatus::TIMEOUT)
        );
        assert_eq!(reads, FB_FLUSH_FAST_READS + 1);
    }

    #[test]
    fn pre_hopper_evict_sysmem_order_timeout_and_bus_loss() {
        let log = RefCell::new(Vec::new());
        let mut reads = [1u32, 2, 0, 0].into_iter();
        let r = pre_hopper_evict_sysmem(
            |reg| {
                log.borrow_mut().push((reg, 0));
                reads.next().unwrap()
            },
            |reg, v| log.borrow_mut().push((reg, v)),
            || false,
        );
        assert_eq!(r, None);
        assert_eq!(
            *log.borrow(),
            [
                (L2_FLUSH_DIRTY, 1),
                (L2_FLUSH_DIRTY, 0),
                (L2_FLUSH_DIRTY, 0),
                (L2_FLUSH_DIRTY, 0),
                (VF_L2_SYSMEM_INVALIDATE, 1),
                (VF_L2_SYSMEM_INVALIDATE, 0),
            ]
        );

        let writes = RefCell::new(Vec::new());
        assert_eq!(
            pre_hopper_evict_sysmem(|_| 1, |reg, _| writes.borrow_mut().push(reg), || true),
            Some(L2_FLUSH_DIRTY)
        );
        assert_eq!(*writes.borrow(), [L2_FLUSH_DIRTY, VF_L2_SYSMEM_INVALIDATE]);

        let mut reads = [0u32, 1, 0].into_iter();
        assert_eq!(
            pre_hopper_evict_sysmem(|_| reads.next().unwrap(), |_, _| {}, || true),
            None
        );

        assert_eq!(
            pre_hopper_evict_sysmem(|_| u32::MAX, |_, _| {}, || panic!("polled after bus loss")),
            Some(L2_FLUSH_DIRTY)
        );
    }

    #[test]
    fn turing_tlb_invalidate_membar_war_and_bar1_arch_dispatch() {
        assert!(needs_turing_membar_war(ArchFamily::Turing));
        assert!(!needs_turing_membar_war(ArchFamily::Ampere));
        assert!(!needs_turing_membar_war(ArchFamily::Blackwell2));

        assert_eq!(vf_tlb_invalidate_cmd(true, false), 0x8000_0003);
        assert_eq!(vf_tlb_invalidate_cmd(true, true), 0x8000_00c3);
        assert_eq!(vf_tlb_invalidate_cmd(false, false), 0x8000_0001);
        assert_eq!(vf_tlb_invalidate_cmd(false, true), 0x8000_00c1);

        // Architecture dispatch for Bar1Invalidate.
        let tu102 = BootId::decode(0x1620_00a1, 0x1620_00a1);
        let ga100 = BootId::decode(0x1700_00a1, 0x1700_00a1);
        let ga102 = BootId::decode(0x1720_00a1, 0x1720_00a1);
        let gb202 = BootId::decode(0x1b20_00a1, 0x1b20_00a1);
        assert_eq!(Bar1Invalidate::from_boot(tu102), Bar1Invalidate::Turing);
        assert_eq!(Bar1Invalidate::from_boot(ga100), Bar1Invalidate::AllPdbs);
        assert_eq!(Bar1Invalidate::from_boot(ga102), Bar1Invalidate::Ampere);
        assert_eq!(Bar1Invalidate::from_boot(gb202), Bar1Invalidate::AllPdbs);

        assert!(Bar1Invalidate::Turing.root_entry_readable(0x1234_5678_0000_1001));
        assert!(!Bar1Invalidate::Turing.root_entry_readable(0xffff_ffff_0000_1001));
        assert!(!Bar1Invalidate::Ampere.root_entry_readable(0x0000_0001_ffff_ffff));
    }

    #[test]
    fn vf_tlb_invalidate_issue_covers_all_variants_upper_pdb_and_wait_failure() {
        // 45-bit PDB (bits above 40 are nonzero: 0x12 in UPPER_PDB, 0xabcd_ef50 in PDB).
        const PDB_45B: u64 = 0x0000_12ab_cdef_5000;
        const LO_VID: u32 = 0xabcd_ef50;
        const LO_SYS: u32 = 0xabcd_ef52; // bit 1 = PDB_APERTURE_SYS_MEM
        const HI: u32 = 0x0000_0012;

        let cases: &[(VfTlbInvalidate, &[(u32, u32)])] = &[
            (
                VfTlbInvalidate::AllPdbs(false),
                &[(VF_MMU_INVALIDATE, 0x8000_0003)],
            ),
            (
                VfTlbInvalidate::AllPdbs(true),
                &[(VF_MMU_INVALIDATE, 0x8000_00c3)],
            ),
            (
                VfTlbInvalidate::VideoPdb(PDB_45B, false),
                &[
                    (VF_MMU_INVALIDATE_PDB, LO_VID),
                    (VF_MMU_INVALIDATE_UPPER_PDB, HI),
                    (VF_MMU_INVALIDATE, 0x8000_0001),
                ],
            ),
            (
                VfTlbInvalidate::VideoPdb(PDB_45B, true),
                &[
                    (VF_MMU_INVALIDATE_PDB, LO_VID),
                    (VF_MMU_INVALIDATE_UPPER_PDB, HI),
                    (VF_MMU_INVALIDATE, 0x8000_00c1),
                ],
            ),
            (
                VfTlbInvalidate::SysmemPdb(PDB_45B, false),
                &[
                    (VF_MMU_INVALIDATE_PDB, LO_SYS),
                    (VF_MMU_INVALIDATE_UPPER_PDB, HI),
                    (VF_MMU_INVALIDATE, 0x8000_0001),
                ],
            ),
            (
                VfTlbInvalidate::SysmemPdb(PDB_45B, true),
                &[
                    (VF_MMU_INVALIDATE_PDB, LO_SYS),
                    (VF_MMU_INVALIDATE_UPPER_PDB, HI),
                    (VF_MMU_INVALIDATE, 0x8000_00c1),
                ],
            ),
            (
                VfTlbInvalidate::TuringBar1(PDB_45B),
                &[
                    (VF_MMU_INVALIDATE_PDB, LO_VID),
                    (VF_MMU_INVALIDATE_UPPER_PDB, HI),
                    (VF_MMU_INVALIDATE, TURING_BAR1_INVALIDATE_ENTRIES),
                ],
            ),
            (
                VfTlbInvalidate::AmpereBar1(PDB_45B),
                &[
                    (VF_MMU_INVALIDATE_PDB, LO_VID),
                    (VF_MMU_INVALIDATE_UPPER_PDB, HI),
                    (VF_MMU_INVALIDATE, 0x8001_0005),
                ],
            ),
        ];

        for &(variant, expected_writes) in cases {
            let waits = Cell::new(0u32);
            let mut writes = Vec::new();
            let res: Result<(), NvStatus> = variant.issue(
                || {
                    waits.set(waits.get() + 1);
                    Ok(())
                },
                |reg, val| writes.push((reg, val)),
            );
            assert_eq!(res, Ok(()), "{variant:?}");
            assert_eq!(waits.get(), 2, "{variant:?}");
            assert_eq!(writes.as_slice(), expected_writes, "{variant:?}");
        }

        // A failed initial wait must prevent every register write.
        let mut writes = Vec::new();
        assert_eq!(
            VfTlbInvalidate::AmpereBar1(PDB_45B).issue(
                || Err(NvStatus::TIMEOUT),
                |reg, val| writes.push((reg, val)),
            ),
            Err(NvStatus::TIMEOUT)
        );
        assert!(writes.is_empty());

        // A failed post-trigger wait returns the error after issuing all writes.
        let waits = Cell::new(0u32);
        let mut writes = Vec::new();
        assert_eq!(
            VfTlbInvalidate::AmpereBar1(PDB_45B).issue(
                || {
                    let n = waits.get();
                    waits.set(n + 1);
                    if n == 0 {
                        Ok(())
                    } else {
                        Err(NvStatus::TIMEOUT)
                    }
                },
                |reg, val| writes.push((reg, val)),
            ),
            Err(NvStatus::TIMEOUT)
        );
        assert_eq!(writes.len(), 3);
    }

    struct MockBar1Root {
        root_val: Cell<u64>,
        inst_block: u64,
        root_pdb: u64,
        bind_status: u32,
        ops: RefCell<Vec<&'static str>>,
        writes: RefCell<Vec<(u32, u32)>>,
    }

    impl Bar1RootIo for MockBar1Root {
        fn read_reg(&self, reg: u32) -> u32 {
            match reg {
                VF_BAR1_BLOCK => (1u32 << 31) | ((self.inst_block >> 12) as u32 & 0x0fff_ffff),
                VF_BIND_STATUS => self.bind_status,
                PBUS_BAR1_BLOCK => 0x8000_0100,
                PBUS_BIND_STATUS => 0,
                VF_MMU_FAULT_ADDR_LO => 0xdead_b000,
                VF_MMU_FAULT_ADDR_HI => 0x0000_0001,
                VF_MMU_FAULT_INST_LO => 0x0020_0000,
                VF_MMU_FAULT_INST_HI => 0,
                VF_MMU_FAULT_INFO => 0x0000_0012,
                VF_MMU_FAULT_STATUS => 0x8000_0001,
                _ => 0,
            }
        }
        fn write_reg(&self, reg: u32, value: u32) {
            self.writes.borrow_mut().push((reg, value));
            if reg == VF_BAR1_BLOCK {
                self.ops.borrow_mut().push("rebind");
            } else if reg == VF_MMU_INVALIDATE {
                self.ops.borrow_mut().push("invalidate");
            }
        }
        fn flush_writes(&self) {
            self.ops.borrow_mut().push("flush_wc");
        }
        fn flush_fb(&mut self) -> Result<(), NvStatus> {
            self.ops.borrow_mut().push("flush_fb");
            Ok(())
        }
        fn read_fb32(&self, addr: u64) -> u32 {
            if addr == self.inst_block + 0x200 {
                self.root_pdb as u32
            } else if addr == self.inst_block + 0x204 {
                (self.root_pdb >> 32) as u32
            } else {
                0
            }
        }
        fn read_root(&self, _addr: u64) -> u64 {
            self.ops.borrow_mut().push("read_root");
            self.root_val.get()
        }
        fn write_root(&self, _addr: u64, entry: u64) {
            self.ops.borrow_mut().push("write_root");
            self.root_val.set(entry);
        }
        fn poll_bind(&self, mut done: impl FnMut() -> bool) -> bool {
            done()
        }
        fn invalidate_wait(&self) -> Result<(), NvStatus> {
            Ok(())
        }
    }

    #[test]
    fn turing_replace_bar1_root_flushes_fb_rebinds_and_captures_diag_before_rollback() {
        let root_pdb = 0x1000_0000u64;
        let mut io = MockBar1Root {
            root_val: Cell::new(0x1111),
            inst_block: 0x0020_0000,
            root_pdb,
            bind_status: 0,
            ops: RefCell::new(Vec::new()),
            writes: RefCell::new(Vec::new()),
        };

        // Successful Turing replace: write -> read -> flush_fb -> rebind -> flush_wc -> invalidate.
        assert_eq!(
            Bar1Invalidate::Turing.replace_bar1_root(
                &mut io,
                root_pdb,
                0x1111,
                0x2222,
                0x4000_0000,
                |_| Ok(()),
                |_| panic!("unexpected failure diag"),
            ),
            Ok(())
        );
        assert_eq!(
            *io.ops.borrow(),
            [
                "write_root",
                "read_root",
                "flush_fb",
                "rebind",
                "flush_wc",
                "invalidate",
            ]
        );
        assert!(io
            .writes
            .borrow()
            .contains(&(VF_MMU_INVALIDATE, TURING_BAR1_INVALIDATE_ENTRIES)));

        // Verify failure captures diagnostics BEFORE rollback restores old root.
        io.ops.borrow_mut().clear();
        let mut diag = None;
        let res = Bar1Invalidate::Turing.replace_bar1_root(
            &mut io,
            root_pdb,
            0x1111,
            0x3333,
            0x4000_0000,
            |_| Err(NvStatus::INVALID_DATA),
            |r| {
                assert_eq!(r.root_val.get(), 0x3333, "diag must run before rollback");
                diag = Bar1Invalidate::Turing.read_failure_diag(r);
            },
        );
        assert_eq!(res, Err((NvStatus::INVALID_DATA, Ok(()))));
        assert_eq!(io.root_val.get(), 0x1111);
        let d = diag.expect("Turing failure diag captured");
        assert_eq!(d.fault_addr, 0x0000_0001_dead_b000);
        assert_eq!(d.fault_inst, 0x0020_0000);
        assert_eq!(d.fault_status, 0x8000_0001);
        assert_eq!(Bar1Invalidate::AllPdbs.read_failure_diag(&io), None);
    }

    #[test]
    fn bar1_roundtrip_probe_and_failure_diag_wrapper_clean_up_on_errors() {
        struct MockRoundtrip {
            word0: u32,
            word1: u32,
            flush_err: Option<NvStatus>,
            bar1_write_err: bool,
            mapped: bool,
        }
        impl Bar1RoundtripIo for MockRoundtrip {
            fn bar1_map(&mut self, _: u64, _: u64) -> Result<(), NvStatus> {
                self.mapped = true;
                Ok(())
            }
            fn bar1_unmap(&mut self) {
                self.mapped = false;
            }
            fn bar1_read32(&mut self, off: u64, value: &mut u32) -> Result<(), NvStatus> {
                *value = if off == 0 { self.word0 } else { self.word1 };
                Ok(())
            }
            fn bar1_write32(&mut self, off: u64, value: u32) -> Result<(), NvStatus> {
                if self.bar1_write_err {
                    return Err(NvStatus::INVALID_DATA);
                }
                if off == 0 {
                    self.word0 = value;
                } else {
                    self.word1 = value;
                }
                Ok(())
            }
            fn bar0_read32(&mut self, phys: u64) -> u32 {
                if phys == 0x4000 {
                    self.word0
                } else {
                    self.word1
                }
            }
            fn bar0_write32(&mut self, phys: u64, value: u32) {
                if phys == 0x4000 {
                    self.word0 = value;
                } else {
                    self.word1 = value;
                }
            }
            fn flush_fb(&mut self) -> Result<(), NvStatus> {
                self.flush_err.map_or(Ok(()), Err)
            }
        }

        // Happy path zeroes both probe words and unmaps BAR1.
        let mut ok_io = MockRoundtrip {
            word0: 0x11,
            word1: PROBE_BAR1_PATTERN,
            flush_err: None,
            bar1_write_err: false,
            mapped: false,
        };
        assert_eq!(
            bar1_roundtrip_probe_with(&mut ok_io, 0x4000, 0x8000),
            Ok((PROBE_BAR0_PATTERN, PROBE_BAR1_PATTERN))
        );
        assert!(!ok_io.mapped);
        assert_eq!((ok_io.word0, ok_io.word1), (0, 0));

        // Flush failure unmaps and zeroes both words.
        let mut flush_fail = MockRoundtrip {
            word0: 0x11,
            word1: PROBE_BAR1_PATTERN,
            flush_err: Some(NvStatus::TIMEOUT),
            bar1_write_err: false,
            mapped: false,
        };
        assert_eq!(
            bar1_roundtrip_probe_with(&mut flush_fail, 0x4000, 0x8000),
            Err(NvStatus::TIMEOUT)
        );
        assert!(!flush_fail.mapped);
        assert_eq!((flush_fail.word0, flush_fail.word1), (0, 0));

        // BAR1 write failure unmaps and zeroes both words.
        let mut write_fail = MockRoundtrip {
            word0: 0,
            word1: PROBE_BAR1_PATTERN,
            flush_err: None,
            bar1_write_err: true,
            mapped: false,
        };
        assert_eq!(
            bar1_roundtrip_probe_with(&mut write_fail, 0x4000, 0x8000),
            Err(NvStatus::INVALID_DATA)
        );
        assert!(!write_fail.mapped);
        assert_eq!((write_fail.word0, write_fail.word1), (0, 0));

        // activate_with_failure_diag runs on_failure before recover.
        let mut events = Vec::new();
        let r: Result<(), NvStatus> = activate_with_failure_diag(
            &mut events,
            |log| {
                log.push("activate");
                Err((NvStatus::INVALID_DATA, Some(0xdead_0001u32)))
            },
            |log, diag| {
                assert_eq!(diag, Some(0xdead_0001));
                assert_eq!(log.as_slice(), ["activate"]);
            },
            |log, err| {
                log.push("recover");
                Err(err)
            },
        );
        assert_eq!(r, Err(NvStatus::INVALID_DATA));
        assert_eq!(events, ["activate", "recover"]);
    }

    #[test]
    fn pt_write_flush_mode_and_failure_semantics() {
        assert_eq!(
            pt_write_flush_mode(ArchFamily::Turing, false),
            PtWriteFlushMode::CpuMappingRead
        );
        assert_eq!(
            pt_write_flush_mode(ArchFamily::Ampere, false),
            PtWriteFlushMode::CpuMappingRead
        );
        assert_eq!(
            pt_write_flush_mode(ArchFamily::Ada, false),
            PtWriteFlushMode::CpuMappingRead
        );
        assert_eq!(
            pt_write_flush_mode(ArchFamily::Ampere, true),
            PtWriteFlushMode::FbFlush
        );
        assert_eq!(
            pt_write_flush_mode(ArchFamily::Hopper, false),
            PtWriteFlushMode::FbFlush
        );
        assert_eq!(
            pt_write_flush_mode(ArchFamily::Blackwell2, false),
            PtWriteFlushMode::FbFlush
        );

        struct MockPtFlush {
            ops: RefCell<Vec<&'static str>>,
            pramin_err: Option<NvStatus>,
            bar1_err: Option<NvStatus>,
            fb_err: Option<NvStatus>,
        }
        impl PtWriteFlushIo for MockPtFlush {
            fn fence(&self) {
                self.ops.borrow_mut().push("fence");
            }
            fn read_pramin0(&mut self) -> Result<(), NvStatus> {
                self.ops.borrow_mut().push("pramin");
                self.pramin_err.map_or(Ok(()), Err)
            }
            fn drain_bar1_wc(&mut self) -> Result<(), NvStatus> {
                self.ops.borrow_mut().push("bar1_wc");
                self.bar1_err.map_or(Ok(()), Err)
            }
            fn fb_flush(&mut self) -> Result<(), NvStatus> {
                self.ops.borrow_mut().push("fb_flush");
                self.fb_err.map_or(Ok(()), Err)
            }
        }

        // CpuMappingRead (Turing/Ampere/Ada with VRAM): fence -> pramin -> bar1_wc, NO fb_flush.
        let mut io = MockPtFlush {
            ops: RefCell::new(Vec::new()),
            pramin_err: None,
            bar1_err: None,
            fb_err: None,
        };
        let mut pramin_used = true;
        assert_eq!(
            flush_pt_writes_with(PtWriteFlushMode::CpuMappingRead, &mut pramin_used, &mut io),
            Ok(())
        );
        assert!(!pramin_used);
        assert_eq!(*io.ops.borrow(), ["fence", "pramin", "bar1_wc"]);

        // Failed PRAMIN read fails the flush and keeps pramin_used owed.
        let mut io_fail_pramin = MockPtFlush {
            ops: RefCell::new(Vec::new()),
            pramin_err: Some(NvStatus::INVALID_DATA),
            bar1_err: None,
            fb_err: None,
        };
        let mut owed = true;
        assert_eq!(
            flush_pt_writes_with(
                PtWriteFlushMode::CpuMappingRead,
                &mut owed,
                &mut io_fail_pramin
            ),
            Err(NvStatus::INVALID_DATA)
        );
        assert!(owed, "failed PRAMIN read must leave pramin_used owed");
        assert_eq!(*io_fail_pramin.ops.borrow(), ["fence", "pramin"]);

        // Failed BAR1 drain propagates error after PRAMIN succeeded.
        let mut io_fail_bar1 = MockPtFlush {
            ops: RefCell::new(Vec::new()),
            pramin_err: None,
            bar1_err: Some(NvStatus::TIMEOUT),
            fb_err: None,
        };
        let mut pramin_ok = true;
        assert_eq!(
            flush_pt_writes_with(
                PtWriteFlushMode::CpuMappingRead,
                &mut pramin_ok,
                &mut io_fail_bar1
            ),
            Err(NvStatus::TIMEOUT)
        );
        assert!(!pramin_ok);
        assert_eq!(*io_fail_bar1.ops.borrow(), ["fence", "pramin", "bar1_wc"]);

        // FbFlush (Hopper+/Blackwell or ZERO_FB): runs fb_flush after drain_bar1_wc.
        let mut io_fb = MockPtFlush {
            ops: RefCell::new(Vec::new()),
            pramin_err: None,
            bar1_err: None,
            fb_err: None,
        };
        let mut no_pramin = false;
        assert_eq!(
            flush_pt_writes_with(PtWriteFlushMode::FbFlush, &mut no_pramin, &mut io_fb),
            Ok(())
        );
        assert_eq!(*io_fb.ops.borrow(), ["fence", "bar1_wc", "fb_flush"]);
    }

    #[test]
    fn vas_l2_evict_tracker_scopes_evictions_per_va_space_and_family() {
        assert!(needs_l2_invalidate_at_unmap(
            ArchFamily::Ampere,
            true,
            false
        ));
        assert!(needs_l2_invalidate_at_unmap(ArchFamily::Ada, true, false));
        assert!(!needs_l2_invalidate_at_unmap(
            ArchFamily::Ampere,
            true,
            true
        ));
        assert!(!needs_l2_invalidate_at_unmap(
            ArchFamily::Ampere,
            false,
            false
        ));
        assert!(!needs_l2_invalidate_at_unmap(
            ArchFamily::Turing,
            true,
            false
        ));
        assert!(!needs_l2_invalidate_at_unmap(
            ArchFamily::Hopper,
            true,
            false
        ));
        assert!(!needs_l2_invalidate_at_unmap(
            ArchFamily::Blackwell2,
            true,
            false
        ));

        let mut vas_a = VasL2EvictTracker::new();
        let mut vas_b = VasL2EvictTracker::new();

        // Until the GPU has seen any cached sysmem mapping, nothing is owed.
        vas_a.note_unmap(ArchFamily::Ada, false, true, false);
        vas_a.note_unread_unmap(ArchFamily::Ada, false);
        assert!(!vas_a.is_owed());

        // Cached sysmem unmap on Ada marks vas_a owed; VRAM unmap on vas_b owes nothing.
        vas_a.note_unmap(ArchFamily::Ada, true, true, false);
        vas_b.note_unmap(ArchFamily::Ada, true, false, false);
        assert!(vas_a.is_owed());
        assert!(!vas_b.is_owed());

        // Failed TLB invalidate keeps vas_a owed without touching L2.
        let mut evicts = 0u32;
        assert_eq!(
            vas_a.settle_after_tlb_invalidate::<NvStatus>(false, || {
                evicts += 1;
                Ok(())
            }),
            Ok(false)
        );
        assert!(vas_a.is_owed());
        assert_eq!(evicts, 0);

        // Unrelated vas_b settles nothing and cannot clear vas_a.
        assert_eq!(
            vas_b.settle_after_tlb_invalidate::<NvStatus>(true, || {
                evicts += 1;
                Ok(())
            }),
            Ok(false)
        );
        assert!(vas_a.is_owed());
        assert_eq!(evicts, 0);

        // Failed L2 eviction preserves owed flag; subsequent success clears it.
        assert_eq!(
            vas_a.settle_after_tlb_invalidate(true, || {
                evicts += 1;
                Err(NvStatus::TIMEOUT)
            }),
            Err(NvStatus::TIMEOUT)
        );
        assert!(vas_a.is_owed());
        assert_eq!(evicts, 1);

        assert_eq!(
            vas_a.settle_after_tlb_invalidate::<NvStatus>(true, || {
                evicts += 1;
                Ok(())
            }),
            Ok(true)
        );
        assert!(!vas_a.is_owed());
        assert_eq!(evicts, 2);

        // Unread sparse/mapper unmap owes eviction on Ampere once cached sysmem was seen.
        vas_b.note_unread_unmap(ArchFamily::Ampere, true);
        assert!(vas_b.is_owed());
        // Hopper+ unread unmap does not owe L2 eviction.
        let mut vas_c = VasL2EvictTracker::new();
        vas_c.note_unread_unmap(ArchFamily::Blackwell2, true);
        assert!(!vas_c.is_owed());
    }
}
