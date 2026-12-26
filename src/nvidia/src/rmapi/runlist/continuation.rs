//! RealTimeRunlist after E576B0 work. Both paths check the same
//! outstanding sequences. Only the indexed path reselects its
//! coordinates and gates the check on builder status.
use super::Policy;
use core::num::NonZeroI64;

#[derive(Clone, Copy)]
pub struct Selection {
    pub node: u32,
    pub member: u32,
    pub channel: u64,
    pub private_flags: Option<u32>,
}

pub trait Selectors {
    fn node(&self) -> u32;
    fn member(&mut self) -> u32;
    fn diagnostic(&mut self);
    fn load_fence(&mut self);
}

/// The two service boundaries in E576B0. Timing never replaces the
/// status returned from the selected builder.
pub trait Continuation: Selectors {
    fn mismatch(&mut self, selection: Selection) -> bool;
    fn timing(&mut self);
}

pub fn indexed(p: &mut impl Continuation, flags: u32, channel: u64, status: u32) -> u32 {
    if status as i32 >= 0 {
        p.load_fence();
        let selection = Selection {
            node: p.node(),
            member: p.member(),
            channel,
            private_flags: Some(flags),
        };
        if p.mismatch(selection) {
            p.load_fence();
            p.timing();
        }
    }
    status
}

/// Called after E546C0. Even a saved negative status reaches the
/// consistency check and the last cursor read on the ordinary path.
pub trait Ordinary: Continuation {
    fn cap45(&self) -> bool;
    fn staged(&self) -> u32;
}
pub fn ordinary(
    p: &mut impl Ordinary,
    selection: Selection,
    status: u32,
    after: u64,
    last: &mut u32,
) -> u32 {
    if p.mismatch(selection) {
        p.timing();
    }
    if p.cap45() && after == 0 {
        p.diagnostic();
    }
    *last = p.staged();
    status
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    MissingChannelFlag(u32),
    ElapsedHigh(u32),
    BelowLimit { elapsed: u32, limit: u32 },
}

/// The scheduler owner retains the channel, device and register mapping.
/// Sequence reads are at member zero. The two time calls use the same
/// performance counter, first with a frequency output and then without.
pub trait Runtime: Selectors {
    fn policy(&self) -> &Policy;
    fn granted(&self) -> bool;
    fn ordinal(&mut self, role: u32) -> u32;
    fn flags_3b6c(&self) -> u8;
    fn channel_flags(&self, channel: u64) -> u32;
    fn claimed(&mut self, node: u32) -> u32;
    fn submitted(&mut self, node: u32) -> u32;
    fn report(&mut self, report: Report);
    /// The HAL frequency must be positive.
    fn sample(&mut self) -> (i64, NonZeroI64);
    fn last_request(&self) -> i64;
    /// Store DWORD one to the device's mapped offset 2638h.
    fn request(&mut self);
    fn counter(&mut self) -> i64;
    fn set_last_request(&mut self, counter: i64);
}

fn outstanding(p: &mut impl Runtime, node: u32) -> bool {
    node < 31 && p.claimed(node) != p.submitted(node)
}

impl<T: Runtime> Continuation for T {
    /// E50D00 resolves the alternate first but compares it last.
    fn mismatch(&mut self, s: Selection) -> bool {
        if self.policy().enabled() == 0
            || s.private_flags.unwrap_or(0) & 0x400 == 0
            || !self.granted()
            || s.member != 0
            || self.ordinal(0x16) != s.node
            || self.flags_3b6c() & 8 != 0
        {
            return false;
        }
        if self.channel_flags(s.channel) & 8 == 0 {
            self.diagnostic();
            self.report(Report::MissingChannelFlag(0x407df502));
            self.report(Report::MissingChannelFlag(0x387df502));
            return false;
        }
        let alternate = self.ordinal(0x17);
        let primary = self.ordinal(1);
        outstanding(self, primary) || outstanding(self, alternate)
    }

    /// E53FB0 and E0DCD0. Clamp in signed counter space before the
    /// wrapping multiply. Diagnostics precede the low DWORD comparison.
    fn timing(&mut self) {
        let (now, frequency) = self.sample();
        let prior = self.last_request();
        let elapsed = if now <= prior {
            0
        } else {
            now.wrapping_sub(prior)
                .wrapping_mul(1000)
                .wrapping_div(frequency.get()) as u64
        };
        if elapsed >> 32 != 0 {
            self.report(Report::ElapsedHigh((elapsed >> 32) as u32));
        }
        let elapsed = elapsed as u32;
        if elapsed >= self.policy().limit_ms() {
            self.request();
            let counter = self.counter();
            self.set_last_request(counter);
        } else {
            self.load_fence();
            self.report(Report::BelowLimit {
                elapsed,
                limit: self.policy().limit_ms(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::settings::Runlist;
    use std::vec::Vec;

    struct Bus {
        policy: Policy,
        roles: Vec<u32>,
        reads: Vec<u32>,
        reports: Vec<Report>,
        prior: i64,
        now: i64,
        requested: bool,
        fences: usize,
        mismatch: bool,
    }
    impl Bus {
        fn new() -> Self {
            Self {
                policy: Policy::new(Runlist {
                    enabled: 1,
                    limit_ms: 5,
                }),
                roles: Vec::new(),
                reads: Vec::new(),
                reports: Vec::new(),
                prior: 100,
                now: 105,
                requested: false,
                fences: 0,
                mismatch: true,
            }
        }
    }
    impl Selectors for Bus {
        fn node(&self) -> u32 {
            3
        }
        fn member(&mut self) -> u32 {
            0
        }
        fn diagnostic(&mut self) {
            panic!()
        }
        fn load_fence(&mut self) {
            self.fences += 1;
        }
    }
    impl Runtime for Bus {
        fn policy(&self) -> &Policy {
            &self.policy
        }
        fn granted(&self) -> bool {
            true
        }
        fn ordinal(&mut self, key: u32) -> u32 {
            self.roles.push(key);
            match key {
                0x16 => 3,
                0x17 => 4,
                1 => 5,
                _ => panic!(),
            }
        }
        fn flags_3b6c(&self) -> u8 {
            0
        }
        fn channel_flags(&self, h: u64) -> u32 {
            assert_eq!(h, 12);
            8
        }
        fn claimed(&mut self, n: u32) -> u32 {
            self.reads.push(n);
            77
        }
        fn submitted(&mut self, n: u32) -> u32 {
            self.reads.push(100 + n);
            if n == 5 && !self.mismatch {
                77
            } else {
                78
            }
        }
        fn report(&mut self, r: Report) {
            self.reports.push(r);
        }
        fn sample(&mut self) -> (i64, NonZeroI64) {
            (self.now, NonZeroI64::new(1000).unwrap())
        }
        fn last_request(&self) -> i64 {
            self.prior
        }
        fn request(&mut self) {
            assert!(!self.requested);
            self.requested = true;
        }
        fn counter(&mut self) -> i64 {
            assert!(self.requested);
            107
        }
        fn set_last_request(&mut self, c: i64) {
            self.prior = c;
        }
    }
    impl Ordinary for Bus {
        fn cap45(&self) -> bool {
            true
        }
        fn staged(&self) -> u32 {
            9
        }
    }

    #[test]
    fn equality_publishes_before_a_second_sample_and_preserves_builder_status() {
        let mut bus = Bus::new();
        assert_eq!(indexed(&mut bus, 0x400, 12, 0x80000000), 0x80000000);
        assert!(bus.roles.is_empty());
        assert_eq!(indexed(&mut bus, 0x400, 12, 7), 7);
        assert_eq!(bus.roles, [0x16, 0x17, 1]);
        assert_eq!(bus.reads, [5, 105]);
        assert_eq!((bus.prior, bus.fences), (107, 2));
    }

    #[test]
    fn negative_ordinary_builder_reaches_the_alternate_and_clamps_a_reversed_counter() {
        let mut bus = Bus::new();
        bus.now = 99;
        bus.mismatch = false;
        let selection = Selection {
            node: 3,
            member: 0,
            channel: 12,
            private_flags: Some(0x400),
        };
        let mut last = 1;
        assert_eq!(
            ordinary(&mut bus, selection, 0xc000009a, 1, &mut last),
            0xc000009a
        );
        assert_eq!((bus.prior, last, bus.fences), (100, 9, 1));
        assert_eq!(bus.reads, [5, 105, 4, 104]);
        assert_eq!(
            bus.reports,
            [Report::BelowLimit {
                elapsed: 0,
                limit: 5
            }]
        );
        assert!(!bus.requested);
    }

    #[test]
    fn high_bits_report_precedes_the_unsigned_low_word_decision() {
        let mut bus = Bus::new();
        bus.now = bus.prior + (1i64 << 32) + 4;
        bus.timing();
        assert_eq!(
            bus.reports,
            [
                Report::ElapsedHigh(1),
                Report::BelowLimit {
                    elapsed: 4,
                    limit: 5
                }
            ]
        );
        assert!(!bus.requested);
    }
}
