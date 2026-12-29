//! R620 checked register access using aperture zero, instance zero.
//! The provider owns the mapping, synchronization and GPU-specific services.
//! This is the checked access path, separate from the low-level DWORD load.

use nv_win_abi::NvStatus;

pub mod recovery;
pub use recovery::Recover;
mod report;
pub use report::*;
mod write;
pub use write::*;

/// Legacy BAR0 mirror of PCI function-0 configuration space (`NV_PBUS_PCI_NV_0`).
pub const PCFG_BASE: u32 = 0x88000;

/// Fallible 32-bit BAR0 register I/O boundary shared by hardware state machines.
pub trait RegisterIo {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus>;
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus>;
    /// Makes a command-queue update visible to the device before the producer
    /// head register is rung. Hosts backed by non-coherent DMA must override
    /// this; register-only mocks use the no-op default.
    fn publish_cmdq(&mut self, _ring: &[u8]) -> Result<(), NvStatus> {
        Ok(())
    }
    /// Refreshes a message-queue ring from device-written DMA before it is
    /// decoded. Hosts backed by non-coherent DMA must override this;
    /// register-only mocks use the no-op default.
    fn refresh_msgq(&mut self, _ring: &mut [u8]) -> Result<(), NvStatus> {
        Ok(())
    }
    /// [`super::sm_errors::SmErrors::stamp`] for the SM errors of the context that is read next.
    fn sm_error_stamp(&mut self) -> u64 {
        0
    }
    /// Keeps the error of a shader processor (SM) for the context with this instance block. Called
    /// before the registers are cleared; must not wait.
    fn sm_error(&mut self, _instance: u64, _error: &super::sm_errors::SmError) {}
}

/// Sampling boundaries of 14012D2C0 for both checked reads and writes.
pub trait Validation {
    /// Save the optional G+27D0 object's +120 byte before any callback.
    fn dependent(&self) -> bool;
    /// Any of A52, A53, A54 or A65.
    fn blocked(&self) -> bool;
    fn enabled(&self) -> bool;
    fn check(&mut self, offset: u32) -> NvStatus;
    /// 140125570 returns true when both A41 and A42 are clear.
    fn unrestricted(&self) -> bool;
    fn state(&self) -> u32;
    fn pci_present(&mut self) -> bool;
    /// AA4 or A87. Sample after a failed PCI predicate.
    fn override_active(&self) -> bool;
    fn a44(&self) -> bool;
    fn state_error(&mut self);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registration {
    pub flags: u32,
    pub aperture: u32,
    pub instance: u32,
    pub first: u32,
    pub last: u32,
}

/// Intrusive registration list shared by read and write dispatchers.
/// Callbacks may change an entry's flags and successor during a walk.
pub trait List {
    type Key: Copy;
    fn first(&self) -> Option<Self::Key>;
    fn next(&self, key: Self::Key) -> Option<Self::Key>;
    fn registration(&self, key: Self::Key) -> Registration;
}

pub trait Traversal: List {
    /// None denotes a null function. Width and preceding flags are inputs.
    fn invoke(&mut self, key: Self::Key, offset: u32, width: u32, flags: u32) -> Option<u32>;
}

// Both traversals consume the pre-call range and the post-call flags
// and successor. A missing callback still contributes its node's flags.
fn walk<L: List>(
    list: &mut L,
    offset: u32,
    mut invoke: impl FnMut(&mut L, L::Key, u32) -> Option<u32>,
) -> (u32, u32) {
    let mut item = list.first();
    let mut flags = 0;
    let mut value = 0;
    while let Some(key) = item {
        let before = list.registration(key);
        if before.flags & 4 == 0
            && before.aperture == 0
            && before.instance == 0
            && (before.first..=before.last).contains(&offset)
        {
            let result = invoke(list, key, flags);
            let current = list.registration(key).flags;
            if current & 1 != 0
                && let Some(v) = result
            {
                value = v;
            }
            flags |= current;
        }
        item = list.next(key);
    }
    (flags, value)
}

/// The last supplying read callback wins. Requires a pinned list.
/// Use observe_read to manage walker references and final cleanup.
pub fn observe(list: &mut impl Traversal, offset: u32) -> Option<u32> {
    let (flags, value) = walk(list, offset, |l, k, f| l.invoke(k, offset, 32, f));
    (flags & 1 != 0).then_some(value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub base: u32,
    pub length: u32,
}

impl Window {
    /// Installed discovery method 1409B5880.
    pub const GB202: Self = Self {
        base: 0x92000,
        length: 0x1000,
    };

    /// 140170A80 and 140170BD0 use a wrapping 32-bit end and a
    /// widened offset + 4. No partial DWORD can be claimed.
    pub fn relative(self, offset: u32, extended: bool) -> Option<u32> {
        let length = if extended { self.length } else { 0x30 };
        let end = self.base.wrapping_add(length);
        if offset < self.base || u64::from(offset) + 4 > u64::from(end) {
            return None;
        }
        Some(offset - self.base)
    }
}

/// Shared eligibility and address translation for 140170A80 and 140170BD0.
pub trait WindowAccess {
    /// The +21F0 object exists and either F80 or both global bytes are set.
    fn window_enabled(&self) -> bool;
    fn discover(&mut self) -> Option<Window>;
    fn extended(&self) -> bool;
    fn mapped(&self) -> bool;
    /// 5473 set, 5469 and 5468 clear.
    fn redirect_18(&self) -> bool;
    fn above_dispatch(&mut self) -> bool;
}

enum Route {
    Aperture(u32),
    Window(u32),
    Consumed,
}

fn route(io: &mut impl WindowAccess, offset: u32) -> Route {
    let direct = Route::Aperture(offset >> 2);
    if !io.window_enabled() {
        return direct;
    }
    let Some(w) = io.discover() else {
        return direct;
    };
    let extended = io.extended();
    let Some(relative) = w.relative(offset, extended) else {
        return direct;
    };
    if !io.mapped() {
        return direct;
    }
    if relative == 0x18 && io.redirect_18() {
        Route::Window(0x1c)
    } else if extended && io.above_dispatch() {
        Route::Consumed
    } else {
        Route::Window(relative)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryCause {
    AllOnes,
    ConfirmedBad,
}

/// Operations on a live, retained GPU and its aperture-zero descriptor.
/// Direct reads include 140170A80 window handling. Observers run only in
/// the outer dispatcher. Recovery and diagnostics do not supply a value.
pub trait Aperture: Validation + WindowAccess + BadRead + Recover {
    /// G+A5E and the optional G+22B8 object chain.
    fn redirect(&mut self, offset: u32) -> Option<u32>;
    /// Count one read, acquire/cache descriptor zero and return G+A66.
    fn begin_read(&mut self) -> bool;
    fn observe(&mut self, offset: u32) -> Option<u32>;
    /// Resolve descriptor zero again before a 1401706A0 access.
    fn refresh(&mut self);
    fn load(&mut self, dword_index: u32) -> u32;
    fn read_window(&mut self, relative: u32) -> u32;
}

/// 14012D2C0 returns a status and a separate substitution value.
/// None means access can proceed.
pub fn rejection(io: &mut impl Validation, offset: u32) -> Option<(NvStatus, u32)> {
    let dependent = io.dependent();
    if io.blocked() {
        return Some((NvStatus(0x10), u32::MAX));
    }
    if !io.enabled() {
        return Some((NvStatus(0x0f), u32::MAX));
    }
    let status = io.check(offset);
    if status != NvStatus::OK {
        return Some((status, 0));
    }
    if io.unrestricted() {
        return None;
    }
    match io.state() {
        1 => return None,
        3 if io.pci_present() => return None,
        _ => {}
    }
    if io.override_active() || dependent || io.a44() {
        return None;
    }
    io.state_error();
    Some((NvStatus(0x11), u32::MAX))
}

// 1400EF7E0 uses the supplied descriptor. A handled window failure
// remains handled even if the window returns all ones.
fn direct(io: &mut impl Aperture, offset: u32) -> u32 {
    match route(io, offset) {
        Route::Aperture(index) => io.load(index),
        Route::Window(relative) => io.read_window(relative),
        Route::Consumed => 0,
    }
}

fn refreshed(io: &mut impl Aperture, offset: u32) -> u32 {
    io.refresh();
    direct(io, offset)
}

/// 14012E61A. A null wrapper returns 3Dh without counting an attempt.
pub fn read_optional_gb202(io: Option<&mut impl Aperture>, offset: u32) -> u32 {
    io.map_or(0x3d, |io| read_gb202(io, offset))
}

/// 14012E5F0. GB202 selector 41h, role 1, slot +698 returns offset zero.
/// A failed precheck and a redirected or direct read bypass postprocessing.
pub fn read_gb202(io: &mut impl Aperture, offset: u32) -> u32 {
    if let Some(v) = io.redirect(offset) {
        return v;
    }
    if io.begin_read() {
        return direct(io, offset);
    }
    if let Some((_, v)) = rejection(io, offset) {
        return v;
    }
    let mut value = io.observe(offset).unwrap_or_else(|| direct(io, offset));
    if value == u32::MAX && refreshed(io, 0) == u32::MAX {
        io.recover(RecoveryCause::AllOnes);
        value = refreshed(io, offset);
    }
    if value & 0xfff0_0000 == 0xbad0_0000 {
        io.report_bad(offset, value);
    }
    value
}
