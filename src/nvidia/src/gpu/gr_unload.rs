//! The GV100 Graphics StateUnload: `_nv033671rm` and its body `_nv033670rm`
//! with the GV100 function-table bodies they reach (Graphics+da8
//! `_nv031798rm`, +4e0 `_nv032727rm`, +4e8 `_nv032725rm`, +bf8 `_nv031795rm`,
//! +e68 `_nv033430rm`).
//!
//! Compared with the original instructions by
//! `tools/check_gpu_graphics_unload_binary.py`. The physical transcript ends
//! before any unload, so nothing here has transcript evidence.
//!
//! The unload turns reporting off: the control word, the per-TPC and per-GPC
//! exception enables, the LTC interrupt enables, the PGRAPH interrupt and
//! exception enables and the FECS host interrupt enable. It does not undo the
//! netlist writes, the buffer addresses, the floorsweep counts, the ZBC
//! tables or the clock-gating tables of the load.
use super::gr_load_sequence::{self as load, Error, Gpc, Idle, Io, MAX_TPC_PER_GPC};
use nv_win_abi::NvStatus;

fn tpc(gpc_index: u32, index: u32) -> u32 {
    0x504000 + 0x8000 * gpc_index + 0x800 * index
}

/// State the unload reads.
#[derive(Clone, Copy, Debug)]
pub struct Inputs<'a> {
    /// GRinfo+570 records; only the TPC count (+0, `_nv033002rm`) is read.
    /// The count of records is what Graphics+c78 returns.
    pub gpcs: &'a [Gpc],
    /// Graphics+160c.
    pub three_d: bool,
    /// Graphics+188c.
    pub gr_188c: u32,
    /// Graphics+1620 non-zero: StateLoad ran.
    pub gr_1620: bool,
    /// GPU+91d: with Graphics not loaded the two Falcon functions still run.
    pub gpu_91d: bool,
    pub idle: Idle,
    pub refused: Refused,
}

/// Each `true` field makes [`unload`] return `Error::Unsupported` before any access.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Refused {
    /// Graphics+45f4: `_nv013583rm` runs first.
    pub gr_45f4: bool,
    /// Graphics+f8: `_nv033168rm` runs after the LTC enables.
    pub gr_f8: bool,
    /// `_nv041838rm` true or a non-zero Graphics instance: instance selection.
    pub mig_or_instance: bool,
}

/// The Falcon objects and the FECS context exchange, besides `load::Io`.
pub trait UnloadIo: Io {
    /// `_nv027643rm(gpu, Graphics+15e8, flags)`; the value it returns.
    fn fecs_027643(&mut self, flags: u32) -> Result<NvStatus, Self::Unavailable>;
    /// The function at +88 of the Graphics+15f0 object (`_nv029887rm`).
    fn gpccs_method_88(&mut self, flags: u32) -> Result<NvStatus, Self::Unavailable>;
    /// `_nv033702rm(gpu, graphics)`: FECS saves and unloads the current context.
    fn fecs_context_unload_033702(&mut self) -> Result<(), Self::Unavailable>;
}

/// What `_nv033671rm` leaves in the Graphics object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unloaded {
    /// What `_nv033671rm` returns: the idle wait's status when it failed,
    /// else what the body or the Falcon functions returned.
    pub status: NvStatus,
    /// Graphics+1620 afterwards: always clear.
    pub gr_1620: bool,
    /// The body ran and cleared Graphics+1591. With `false` the byte keeps its value.
    pub gr_1591_cleared: bool,
}

fn refusal(inputs: &Inputs<'_>) -> Option<&'static str> {
    let checks = [
        (inputs.refused.gr_45f4, "Graphics+45f4"),
        (inputs.refused.gr_f8, "Graphics+f8"),
        (inputs.refused.mig_or_instance, "MIG or a non-zero instance"),
        (inputs.gpcs.len() > 32, "GPC count"),
        (
            inputs
                .gpcs
                .iter()
                .any(|gpc| gpc.tpc_count > MAX_TPC_PER_GPC),
            "unit index above the register-unit tables",
        ),
    ];
    checks
        .iter()
        .find(|(refuse, _)| *refuse)
        .map(|(_, text)| *text)
}

/// `_nv033670rm(gpu, graphics, flags)`. Always returns 0 on a GV100 whose
/// register units exist.
fn body<I: UnloadIo>(
    io: &mut I,
    inputs: &Inputs<'_>,
    flags: u32,
) -> Result<(), Error<I::Unavailable>> {
    let write =
        |io: &mut I, offset: u32, value: u32| io.write(offset, value).map_err(Error::Unavailable);
    write(io, 0x400500, 0)?;
    // Graphics+e68 _nv033430rm: a current context is bit 31 of 0x409b00.
    if flags & 1 != 0 && io.read(0x409b00).map_err(Error::Unavailable)? & 0x8000_0000 != 0 {
        io.fecs_context_unload_033702()
            .map_err(Error::Unavailable)?;
    }
    for (index, record) in inputs.gpcs.iter().enumerate() {
        let index = index as u32;
        for unit in 0..record.tpc_count {
            write(io, tpc(index, unit) + 0x508, 0)?;
            write(io, tpc(index, unit) + 0x50c, 0)?;
        }
        write(io, 0x502c90 + 0x8000 * index, 0)?;
        write(io, 0x502c94 + 0x8000 * index, 0)?;
    }
    // Graphics+da8 _nv031798rm; MemorySystem+b08 (_nv044740rm) is the LTC count.
    if inputs.three_d {
        let count = io.read(0x12006c).map_err(Error::Unavailable)? & 0x1f;
        let mut base = 0x410204u32;
        for _ in 0..count {
            write(io, base, 0)?;
            write(io, base.wrapping_add(4), 0)?;
            base = base.wrapping_add(inputs.gr_188c);
        }
    }
    for offset in [0x40013c, 0x400138, 0x400118, 0x400130] {
        write(io, offset, 0)?;
    }
    write(io, 0x40011c, 0)?; // Graphics+4e0 _nv032727rm(.., 0)
    write(io, 0x400134, 0)?; // Graphics+4e8 _nv032725rm(.., 0)
    write(io, 0x400124, 0)?;
    write(io, 0x409c24, 0)?; // Graphics+bf8 _nv031795rm
    io.fecs_027643(flags).map_err(Error::Unavailable)?;
    if !inputs.gpcs.is_empty() {
        io.gpccs_method_88(flags).map_err(Error::Unavailable)?;
    }
    Ok(())
}

/// `_nv033671rm(gpu, graphics, flags)` for Graphics instance 0 without MIG.
///
/// `done` is bit 0 of the dword at +25c of the GraphicsManager record: when
/// set the original returns 0 without touching anything, and so does this
/// (`Ok(None)`). The body runs whatever the idle wait returned.
pub fn unload<I: UnloadIo>(
    io: &mut I,
    inputs: &Inputs<'_>,
    flags: u32,
    done: bool,
) -> Result<Option<Unloaded>, Error<I::Unavailable>> {
    if let Some(text) = refusal(inputs) {
        return Err(Error::Unsupported(text));
    }
    if done {
        return Ok(None);
    }
    if !inputs.gr_1620 {
        let mut status = NvStatus::OK;
        if inputs.gpu_91d {
            let fecs = io.fecs_027643(flags).map_err(Error::Unavailable)?;
            let gpccs = io.gpccs_method_88(flags).map_err(Error::Unavailable)?;
            status = if fecs == NvStatus::OK { gpccs } else { fecs };
        }
        return Ok(Some(Unloaded {
            status,
            gr_1620: false,
            gr_1591_cleared: false,
        }));
    }
    io.timeout_start().map_err(Error::Unavailable)?;
    let wait = load::wait_idle(io, &inputs.idle)?;
    body(io, inputs, flags)?;
    Ok(Some(Unloaded {
        status: wait,
        gr_1620: false,
        gr_1591_cleared: true,
    }))
}

#[cfg(test)]
#[path = "gr_unload_tests.rs"]
mod tests;
