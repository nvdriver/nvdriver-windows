//! E4BA20 preparation shared by ordinary and indexed submissions.
//! The owner serializes the PB, GP, tracking state and channel mapping.
//! Returning here leaves the control and padding staged for later PUT.

use super::{
    indexed::Preparation,
    push::{self, Buffer, Writer},
    ring::{Ring, RingError},
};
use crate::{channels::GpEntry, paging::table::Tracking};

/// A bound engine may use the ordinary copy encoder only when its
/// selector is known to force the short release on subchannel four.
pub(super) fn copy_channel(role: u32, preferred: bool, cap25: bool) -> bool {
    (preferred && cap25) || matches!(role, 0x0b..=0x10)
}

pub trait Device: Writer {
    fn cap25(&mut self) -> bool;
    fn preferred(&mut self) -> bool;
    /// DFFF30 and E28270 both recheck the ordinal. None denotes
    /// an ordinal outside the current descriptor table.
    fn role(&mut self) -> Option<u32>;
    fn bit5(&mut self) -> bool;
    fn virtual_role(&mut self) -> u32;
    fn fallback(&mut self);
    fn tracking(&mut self) -> &mut Tracking;
    fn reserved(&mut self) -> u32;
    fn padding(&mut self) -> u64;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Selection {
    pub subchannel: u32,
    pub extended: bool,
}

impl Selection {
    pub fn resolve(io: &mut impl Device, requested: bool) -> Self {
        let short = Self {
            subchannel: 4,
            extended: false,
        };
        if io.cap25() && io.preferred() {
            return short;
        }
        // Resolve each comparison independently. The special test
        // above precedes even the first descriptor lookup.
        for role in 0xb..=0x10 {
            if io.role() == Some(role) {
                return short;
            }
        }
        for role in [1, 0x16, 0x17] {
            if io.role() == Some(role) {
                return Self {
                    subchannel: u32::from(!io.bit5()),
                    extended: requested,
                };
            }
        }
        for role in [0x18, 0x24] {
            if io.role() == Some(role) {
                return Self {
                    subchannel: 1,
                    extended: requested,
                };
            }
        }
        if matches!(
            io.role(),
            Some(0x0a | 0x13..=0x15 | 0x19..=0x1a | 0x1e..=0x23 | 0x25..=0x2e | 0x35..=0x3b)
        ) || io.virtual_role() == 0x1c
        {
            return Self {
                subchannel: 5,
                extended: requested,
            };
        }
        io.fallback();
        Self {
            subchannel: 3,
            extended: false,
        }
    }
}

#[derive(Clone, Copy)]
enum Step {
    Release,
    Wait(u64, u32),
    Publish,
    Control,
    Refresh(u32),
    Pad,
    Done,
}

#[must_use]
pub struct Operation {
    selection: Selection,
    step: Step,
}

impl Operation {
    pub fn begin(io: &mut impl Device, requested: bool) -> Self {
        Self {
            selection: Selection::resolve(io, requested),
            step: Step::Release,
        }
    }
    pub fn selection(&self) -> Selection {
        self.selection
    }

    /// Only a Pending result can be resumed. Never repeat a committed
    /// release, sequence increment, control descriptor or credit sample.
    pub fn advance(
        &mut self,
        b: &mut Buffer,
        r: &mut Ring,
        io: &mut impl Device,
    ) -> Result<(), RingError> {
        use Step::*;
        let selector = self.selection.subchannel;
        let sub = selector << 13;
        loop {
            self.step = match self.step {
                Release if self.selection.extended && r.flags() & 0x80 != 0 => {
                    b.reserve(r, io, 8)?;
                    let t = io.tracking();
                    t.next = t.next.wrapping_add(1);
                    let address = if t.base != 0 && t.rows > 3 {
                        t.base.wrapping_add(96)
                    } else {
                        0
                    };
                    let (words, n) = push::extended_release(selector, address, t.next);
                    b.commit(io, &words[..n])?;
                    Wait(address, io.tracking().next)
                }
                Release => {
                    let (words, n) = push::release(r.flags() & 0x40 != 0, sub);
                    b.append(r, io, n as u32, &words[..n])?;
                    Publish
                }
                Wait(address, value) => {
                    let wide = r.flags() & 4 != 0;
                    let (words, n) = push::semaphore(wide, sub, address, value, u32::from(!wide));
                    b.append(r, io, 6, &words[..n])?;
                    Publish
                }
                Publish => {
                    b.publish(r, io)?;
                    Control
                }
                Control => {
                    r.append(io, GpEntry(1 << 63))?;
                    Refresh(io.reserved())
                }
                Refresh(count) => {
                    if count > r.capacity() {
                        return Err(RingError::InvalidCount);
                    }
                    r.refresh(io, count)?;
                    Pad
                }
                Pad => {
                    let target = io.padding();
                    let count = io.reserved();
                    r.pad(io, target, count)?;
                    Done
                }
                Done => return Ok(()),
            }
        }
    }
}

/// The indexed prefix owns this slot on the selected controller until
/// its preparation retires or the enclosing submission is withdrawn.
pub trait Owner: Device {
    fn pending_preparation(&mut self) -> &mut Option<Operation>;
}
impl<I: Owner> Preparation for I {
    fn prepare(&mut self, b: &mut Buffer, r: &mut Ring, enabled: bool) -> Result<(), RingError> {
        let mut op = self
            .pending_preparation()
            .take()
            .unwrap_or_else(|| Operation::begin(self, enabled));
        let result = op.advance(b, r, self);
        if result == Err(RingError::Pending) {
            *self.pending_preparation() = Some(op)
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::ring::{Controller, Event, Get};

    #[derive(Default)]
    struct Bus {
        role: u32,
        queries: u32,
        fallbacks: u32,
        cap: bool,
        bit: bool,
        get: u32,
        stores: u32,
        fences: u32,
        reads: u32,
        writes: [[u32; 8]; 2],
        packets: usize,
        state: Option<Operation>,
        tracking: Option<Tracking>,
    }
    impl Device for Bus {
        fn cap25(&mut self) -> bool {
            self.cap
        }
        fn preferred(&mut self) -> bool {
            true
        }
        fn role(&mut self) -> Option<u32> {
            self.queries += 1;
            Some(self.role)
        }
        fn virtual_role(&mut self) -> u32 {
            self.role
        }
        fn fallback(&mut self) {
            self.fallbacks += 1
        }
        fn bit5(&mut self) -> bool {
            self.bit
        }
        fn tracking(&mut self) -> &mut Tracking {
            self.tracking.as_mut().unwrap()
        }
        fn reserved(&mut self) -> u32 {
            self.reads += 1;
            4
        }
        fn padding(&mut self) -> u64 {
            0x2000
        }
    }
    impl Owner for Bus {
        fn pending_preparation(&mut self) -> &mut Option<Operation> {
            &mut self.state
        }
    }
    impl Controller for Bus {
        fn sample(&mut self, source: Get) -> u32 {
            assert_eq!(source, Get::Userd);
            self.get
        }
        fn issue(&mut self, event: Event) {
            match event {
                Event::Slot(_, _) => self.stores += 1,
                Event::Fence => self.fences += 1,
                _ => {}
            }
        }
    }
    impl Writer for Bus {
        fn reservation_warning(&mut self) {
            panic!()
        }
        fn write(&mut self, _: u32, words: &[u32]) {
            self.writes[self.packets][..words.len()].copy_from_slice(words);
            self.packets += 1
        }
    }

    #[test]
    fn preferred_override_precedes_role_and_suppresses_extended() {
        let mut io = Bus {
            cap: true,
            role: 0x1d,
            ..Bus::default()
        };
        assert_eq!(
            Selection::resolve(&mut io, true),
            Selection {
                subchannel: 4,
                extended: false
            }
        );
        assert_eq!(io.queries, 0);
        io.cap = false;
        assert_eq!(
            Selection::resolve(&mut io, true),
            Selection {
                subchannel: 3,
                extended: false
            }
        );
        assert_eq!((io.queries, io.fallbacks), (12, 1));
        io.role = 0x1c;
        assert_eq!(
            Selection::resolve(&mut io, true),
            Selection {
                subchannel: 5,
                extended: true
            }
        );
        io.role = 0x17;
        for bit in [true, false] {
            io.bit = bit;
            assert_eq!(
                Selection::resolve(&mut io, true),
                Selection {
                    subchannel: u32::from(!bit),
                    extended: true
                }
            );
        }
        assert_eq!(io.fallbacks, 1);
    }

    #[test]
    fn indexed_retries_resume_at_wrapped_wait_control_then_bulk_credit() {
        let mut io = Bus {
            role: 0x23,
            tracking: Some(Tracking {
                base: 0x2_ffff_ffe0,
                rows: 4,
                next: u32::MAX,
            }),
            ..Bus::default()
        };
        let mut r = Ring::new(0x84, 32, 30, 30, 1, false).unwrap();
        let mut b = Buffer::new(0x1400000000, 512, 500, 500, 0).unwrap();
        for (get, slots, reads) in [(31, 0, 0), (1, 2, 0), (3, 3, 1)] {
            io.get = get;
            assert_eq!(io.prepare(&mut b, &mut r, true), Err(RingError::Pending));
            assert!(io.state.is_some());
            assert_eq!(
                (io.stores, io.reads, io.tracking.unwrap().next),
                (slots, reads, 0)
            );
        }
        io.get = 5;
        assert_eq!(io.prepare(&mut b, &mut r, true), Ok(()));
        assert!(io.state.is_none());
        assert_eq!(
            (io.queries, io.packets, io.stores, io.fences, io.reads),
            (12, 2, 7, 3, 2)
        );
        assert_eq!(
            io.writes[0],
            [0x20038090, 3, 64, 0, 0x200180c1, 0, 0x200180c1, 0x30000]
        );
        assert_eq!(io.writes[1], [0x2005a017, 64, 3, 0, 0, 0, 0, 0]);
        assert_eq!((r.staged(), r.published(), r.free()), (5, 0, 0));
    }
}
