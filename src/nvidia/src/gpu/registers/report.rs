//! GB202 G+2F8 diagnostic dispatch. State belongs to the GPU and spans reads.
use super::{refreshed, Aperture, NvStatus, RecoveryCause};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BadWindow {
    pub count: u32,
    pub timestamp: u64,
    pub offset: u32,
    pub value: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    FirstBit(u8),
    RepeatedBitZero,
    SecondBit24,
    SecondCode(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diagnostic {
    Suppressed { offset: u32, value: u32, count: u32 },
    Individual { offset: u32, value: u32 },
    QueryFailure { selector: u32, status: NvStatus },
    CheckFailure { site: u32, status: NvStatus },
    Words(u32, u32),
    Detail(Detail),
    Report { code: u32, detail: Detail },
    Notify { event: u32, code: u16 },
}

/// The installed callback can also be intercepted at +2F8 for a replay.
pub trait BadRead {
    fn report_bad(&mut self, offset: u32, value: u32);
}

/// Provider service boundaries for the installed GB202 methods. A failed
/// query can leave its output untouched or change it before returning.
pub trait Diagnostics {
    fn query(&mut self, selector: u32, output: &mut u32) -> NvStatus;
    fn ticks(&mut self) -> u64;
    fn bad_window(&mut self) -> &mut BadWindow;
    fn emit(&mut self, event: Diagnostic);
}

fn query(io: &mut impl Diagnostics, selector: u32, site: u32) -> u32 {
    let mut word = 0;
    let status = io.query(selector, &mut word);
    if status != NvStatus::OK {
        io.emit(Diagnostic::QueryFailure { selector, status });
        io.emit(Diagnostic::CheckFailure { site, status });
    }
    word
}

fn detail(io: &mut impl Diagnostics, detail: Detail) {
    io.emit(Diagnostic::Detail(detail));
    io.emit(Diagnostic::Report { code: 0x6e, detail });
}

/// 140680D60. The second bit-zero report is a separate diagnostic.
fn confirmed(io: &mut (impl Aperture + Diagnostics)) {
    let first = query(io, 0x2b4, 0x1cf);
    let second = query(io, 0x2b8, 0x1d0);
    io.emit(Diagnostic::Words(first, second));
    for bit in (0..=7).chain(10..=24).chain([30, 31]) {
        if first & (1 << bit) != 0 {
            detail(io, Detail::FirstBit(bit));
        }
    }
    if first & 1 != 0 {
        detail(io, Detail::RepeatedBitZero);
    }
    if second & (1 << 24) != 0 {
        detail(io, Detail::SecondBit24);
    }
    let code = (second >> 25) as u8;
    if code != 0 {
        detail(io, Detail::SecondCode(code));
    }
    io.recover(RecoveryCause::ConfirmedBad);
    io.emit(Diagnostic::Notify {
        event: 0xa3,
        code: 0x6e,
    });
}

impl<T: Aperture + Diagnostics> BadRead for T {
    /// 1406805A0 and 140680BF0. Both secondary probes use a fresh mapping.
    fn report_bad(&mut self, offset: u32, value: u32) {
        const SPECIAL: u32 = 0xbadf_0200;
        if value == SPECIAL && refreshed(self, 0) == SPECIAL {
            return confirmed(self);
        }
        if refreshed(self, 0x10f100) & 0xe == 0 {
            return;
        }
        let now = self.ticks();
        let previous = *self.bad_window();
        if offset != previous.offset
            || value != previous.value
            || now.wrapping_sub(previous.timestamp) >= 1_000_000_000
        {
            if previous.count > 2 {
                self.emit(Diagnostic::Suppressed {
                    offset: previous.offset,
                    value: previous.value,
                    count: previous.count - 2,
                });
            }
            *self.bad_window() = BadWindow {
                count: 0,
                timestamp: now,
                offset,
                value,
            };
        }
        let state = self.bad_window();
        state.count = state.count.wrapping_add(1);
        if state.count <= 2 {
            self.emit(Diagnostic::Individual { offset, value });
        }
    }
}
