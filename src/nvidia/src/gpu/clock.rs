//! 621.01 DF77F0 and E467B0. Device interpolation and WDDM calibration
//! retain separate counters. Never substitute a secondary register when
//! the active member lacks its required mapping.
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
use nv_win_abi::NtStatus;

#[derive(Default)]
pub struct Cache {
    pub sampled: AtomicU64,
    pub ticks: AtomicU64,
    pub gpu: AtomicU64,
    pub frequency: AtomicU64,
}

#[derive(Clone, Copy)]
pub struct Member<'a> {
    pub cache: &'a Cache,
    pub legacy: bool,
    pub secondary: bool,
    /// Capability 65. Independent of the existence of either mapping.
    pub use_secondary: bool,
    pub force: bool,
    pub interval_ms: u32,
}

pub struct Adapter<'a> {
    pub emulator: bool,
    pub emulator_override: bool,
    pub nodes: u32,
    pub root: Member<'a>,
    /// Set only for linked adapter selection. Otherwise the parent
    /// supplies both mapping and cache independently of engine ordinal.
    pub linked: Option<&'a [Member<'a>]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Register {
    LegacyHigh,
    LegacyLow,
    MemberHigh,
    MemberLow,
}
impl Register {
    pub fn offset(self) -> u32 {
        match self {
            Self::LegacyHigh => 0x410,
            Self::LegacyLow => 0x400,
            Self::MemberHigh => 4,
            Self::MemberLow => 0,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Field {
    Frequency,
    Gpu,
    Cpu,
}

/// Nonpaged provider. The level change covers the presample counter,
/// coherent read and cache refresh. All mappings and capabilities must
/// remain stable through it. No sleeping or allocation at raised IRQL.
pub trait Port {
    fn level(&mut self) -> u8;
    fn raise(&mut self, to: u8) -> u8;
    fn restore(&mut self, level: u8);
    fn counter(&mut self) -> (u64, i64);
    fn read(&mut self, member: u32, reg: Register) -> u32;
    fn timestamp(&mut self) -> u64;
    fn assert_failed(&mut self);
    fn report(&mut self, category: u32, reason: u32);
    fn store(&mut self, field: Field, value: u64);
}

fn failed(p: &mut impl Port, code: u32) -> u64 {
    p.assert_failed();
    p.report(0x40972b52, code);
    p.report(0x38972b52, code);
    0
}
impl Member<'_> {
    pub fn sample(&self, p: &mut impl Port, index: u32, fresh: bool) -> u64 {
        let (high, low) = if self.use_secondary {
            if !self.secondary {
                p.report(0x38972b52, 0x28ca0000);
                return 0;
            }
            (Register::MemberHigh, Register::MemberLow)
        } else {
            if !self.legacy {
                return failed(p, 0x28d10000);
            }
            (Register::LegacyHigh, Register::LegacyLow)
        };
        let previous = (p.level() < 13).then(|| p.raise(13));
        let value = self.acquire(p, index, fresh, high, low);
        if let Some(level) = previous {
            p.restore(level);
        }
        value
    }
    fn acquire(
        &self,
        p: &mut impl Port,
        index: u32,
        fresh: bool,
        high: Register,
        low: Register,
    ) -> u64 {
        let (now, hz) = p.counter();
        let c = self.cache;
        if !fresh && !self.force && hz > 0 {
            let previous = c.sampled.load(Relaxed);
            let ticks = now.wrapping_sub(c.ticks.load(Relaxed));
            // The integer quotient is truncated before multiplication.
            let elapsed = ticks.wrapping_mul(1_000_000_000_000 / hz as u64) / 1000;
            if previous != 0 && elapsed < u64::from(self.interval_ms) * 1_000_000 {
                return previous.wrapping_add(elapsed);
            }
        }
        let mut hi = p.read(index, high);
        for _ in 0..3 {
            let lo = p.read(index, low);
            let next = p.read(index, high);
            if hi == next {
                let value = (u64::from(hi) << 32) | u64::from(lo);
                if value == u64::MAX {
                    return failed(p, 0x29210000);
                }
                c.ticks.store(now, Relaxed);
                c.sampled.store(value, Relaxed);
                return value;
            }
            hi = next;
        }
        failed(p, 0x29140000)
    }
}
impl Adapter<'_> {
    /// The callback forces a new sample. The unselected parent's timer
    /// gate is checked before touching the selected member's registers.
    pub fn calibrate(&self, p: &mut impl Port, node: u32, engine: u32) -> NtStatus {
        if self.emulator && !self.emulator_override {
            return NtStatus::INVALID_PARAMETER;
        }
        let (member, index) = match self.linked {
            Some(members) => {
                let Some(m) = members.get(engine as usize) else {
                    p.assert_failed();
                    // Do not continue with a null member.
                    return NtStatus::INVALID_PARAMETER;
                };
                (*m, engine)
            }
            None => (self.root, 0),
        };
        if node > self.nodes {
            p.assert_failed();
        }
        if node <= self.nodes && self.root.legacy {
            const HZ: u64 = 1_000_000_000;
            p.store(Field::Frequency, HZ);
            let gpu = member.sample(p, index, true);
            p.store(Field::Gpu, gpu);
            let cpu = p.timestamp();
            p.store(Field::Cpu, cpu);
            member.cache.gpu.store(gpu, Relaxed);
            member.cache.frequency.store(HZ, Relaxed);
        } else {
            p.report(0x38690be5, 0xed1440);
            let cpu = p.timestamp();
            p.store(Field::Cpu, cpu);
            p.store(Field::Frequency, member.cache.frequency.load(Relaxed));
            p.store(Field::Gpu, member.cache.gpu.load(Relaxed));
        }
        NtStatus::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Test {
        level: u8,
        now: u64,
        regs: [u32; 7],
        reads: usize,
        reason: u32,
        asserts: u32,
        secondary: bool,
    }
    impl Port for Test {
        fn level(&mut self) -> u8 {
            self.level
        }
        fn raise(&mut self, to: u8) -> u8 {
            assert!(self.level < 13);
            assert_eq!(to, 13);
            core::mem::replace(&mut self.level, to)
        }
        fn restore(&mut self, level: u8) {
            assert_eq!(self.level, 13);
            self.level = level;
        }
        fn counter(&mut self) -> (u64, i64) {
            assert!(self.level >= 13);
            (self.now, 10_000_000)
        }
        fn read(&mut self, index: u32, r: Register) -> u32 {
            assert_eq!(index, 1);
            assert!(self.level >= 13);
            let expected = if self.secondary {
                [Register::MemberHigh, Register::MemberLow]
            } else {
                [Register::LegacyHigh, Register::LegacyLow]
            };
            assert_eq!(r, expected[self.reads % 2]);
            self.reads += 1;
            self.regs[self.reads - 1]
        }
        fn timestamp(&mut self) -> u64 {
            panic!()
        }
        fn report(&mut self, _: u32, reason: u32) {
            self.reason = reason;
        }
        fn assert_failed(&mut self) {
            self.asserts += 1;
        }
        fn store(&mut self, _: Field, _: u64) {
            panic!()
        }
    }
    fn member(cache: &Cache) -> Member<'_> {
        Member {
            cache,
            legacy: true,
            secondary: false,
            use_secondary: false,
            force: false,
            interval_ms: 100,
        }
    }

    #[test]
    fn third_pair_is_usable_and_expiration_is_strict() {
        let c = Cache::default();
        let m = member(&c);
        let mut p = Test {
            regs: [1, 8, 2, 9, 3, 10, 3],
            now: 17,
            level: 2,
            ..Test::default()
        };
        let value = (3u64 << 32) | 10;
        assert_eq!(m.sample(&mut p, 1, false), value);
        assert_eq!((p.level, p.reads, p.asserts), (2, 7, 0));
        p.now += 999_999;
        assert_eq!(m.sample(&mut p, 1, false), value + 99_999_900);
        assert_eq!(c.ticks.load(Relaxed), 17);
        p.reads = 0;
        p.now += 1;
        p.regs = [0, 42, 0, 0, 0, 0, 0];
        assert_eq!(m.sample(&mut p, 1, false), 42);
        assert_eq!((p.level, p.reads), (2, 3));
        p.reads = 0;
        p.regs[1] = 13;
        assert_eq!(Member { force: true, ..m }.sample(&mut p, 1, false), 13);
    }

    #[test]
    fn failures_do_not_refresh_or_substitute_a_window() {
        let c = Cache::default();
        c.sampled.store(5, Relaxed);
        let mut m = Member {
            use_secondary: true,
            ..member(&c)
        };
        let mut p = Test {
            level: 14,
            now: 1,
            secondary: true,
            ..Test::default()
        };
        assert_eq!(m.sample(&mut p, 1, false), 0);
        assert_eq!((p.reason, p.reads, p.asserts), (0x28ca0000, 0, 0));
        m.secondary = true;
        for (regs, reason, n) in [
            ([1, 2, 3, 4, 5, 6, 7], 0x29140000, 7),
            ([u32::MAX; 7], 0x29210000, 3),
        ] {
            p.regs = regs;
            p.reads = 0;
            assert_eq!(m.sample(&mut p, 1, true), 0);
            assert_eq!((p.reason, p.reads, p.level), (reason, n, 14));
            assert_eq!(c.sampled.load(Relaxed), 5);
            assert_eq!(c.ticks.load(Relaxed), 0);
        }
        assert_eq!(p.asserts, 2);
    }
}
