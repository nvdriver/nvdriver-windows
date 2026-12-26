//! 140305A50. The primary allocator lock serializes writers. Readers
//! sample each counter with its own sequence word. The owner selects
//! the linked or inline record and keeps both alive until detach.
use super::Notification;
use core::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};
use nv_win_abi::NvStatus;

const TAG: u64 = 0xff00_0000_0000_0000;

#[derive(Default)]
#[repr(C)]
pub struct Records {
    pub kib_sequence: AtomicU64,
    reserved: AtomicU32,
    pub kib: AtomicU32,
    pub byte_sequence: AtomicU64,
    pub baseline: AtomicU64,
    pub available: AtomicU64,
}
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(Records, kib) == 0xc);
    assert!(offset_of!(Records, byte_sequence) == 0x10);
    assert!(offset_of!(Records, baseline) == 0x18);
    assert!(offset_of!(Records, available) == 0x20);
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diagnostic {
    Begin,
    End,
    Resolve(NvStatus),
}

#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub present: bool,
    pub disabled: bool,
    pub secondary: bool,
    pub gpu_flag: bool,
    pub secondary_flag: bool,
}

/// Per-index fields protected by the optional partition lock.
pub struct Adjustment {
    pub capacity: u64,
    pub usage: u64,
}

/// A missing partition lock invokes the operation once with None.
/// Otherwise the guard covers both publications in their entirety.
/// Resolve is per call, even when the provider normally returns index 0.
pub trait Context {
    fn records(&self) -> &Records;
    fn policy(&self) -> Policy;
    fn resolve(&self) -> Result<u32, NvStatus>;
    fn enabled(&self, index: u32) -> bool;
    fn with_partition(&self, index: u32, f: impl FnOnce(Option<Adjustment>));
    fn report(&self, diagnostic: Diagnostic);
}

pub struct Publisher<C>(pub C);

impl<C: Context> Notification for Publisher<C> {
    fn publish(&mut self, available_pages: u64) {
        let c = &self.0;
        let bytes = available_pages << 16;
        let p = c.policy();
        if p.present
            && c.resolve().is_ok_and(|i| c.enabled(i))
            && !p.disabled
            && !(p.secondary && p.gpu_flag && p.secondary_flag)
        {
            match c.resolve() {
                Ok(i) => c.with_partition(i, |adjustment| self.write(bytes, adjustment)),
                Err(status) => c.report(Diagnostic::Resolve(status)),
            }
        } else {
            self.write(bytes, None);
        }
    }
}

impl<C: Context> Publisher<C> {
    fn write(&self, bytes: u64, adjustment: Option<Adjustment>) {
        let first = self.begin(|r| &r.byte_sequence);
        first.available.store(bytes, Ordering::Relaxed);
        self.end(&self.0.records().byte_sequence);
        if let Some(a) = adjustment {
            let total = a
                .capacity
                .wrapping_sub(first.baseline.load(Ordering::Relaxed))
                .wrapping_add(a.usage)
                .wrapping_add(bytes);
            let second = self.begin(|r| &r.kib_sequence);
            second.kib.store((total >> 10) as u32, Ordering::Relaxed);
            self.end(&self.0.records().kib_sequence);
        }
    }

    // 1402D6860 and 1402D67F0 reselect storage separately. Use a
    // portable full fence for the post-atomic store fence in each.
    fn begin(&self, field: fn(&Records) -> &AtomicU64) -> &Records {
        let records = self.0.records();
        let seq = field(records);
        if seq.load(Ordering::Relaxed) == 0 {
            seq.swap(TAG | 1, Ordering::SeqCst);
        } else {
            seq.fetch_add(1, Ordering::SeqCst);
        }
        fence(Ordering::SeqCst);
        let observed = seq.load(Ordering::Relaxed);
        if observed != 0 && (observed < TAG || observed & 1 == 0) {
            self.0.report(Diagnostic::Begin);
        }
        records
    }
    fn end(&self, seq: &AtomicU64) {
        seq.fetch_add(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let observed = seq.load(Ordering::Relaxed);
        if observed == 0 || (observed >= TAG && observed & 1 != 0) {
            self.0.report(Diagnostic::End);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use Ordering::SeqCst;

    #[derive(Default)]
    struct Fixture {
        storage: Records,
        lookups: Cell<u32>,
        locks: Cell<u32>,
        reads: Cell<u32>,
        fail: u32,
        enabled: bool,
        report: Cell<Option<Diagnostic>>,
    }
    impl Context for Fixture {
        fn policy(&self) -> Policy {
            Policy {
                present: true,
                ..Policy::default()
            }
        }
        fn resolve(&self) -> Result<u32, NvStatus> {
            let n = self.lookups.get() + 1;
            self.lookups.set(n);
            if n == self.fail {
                Err(NvStatus(0x57))
            } else {
                Ok(if self.enabled { n } else { 0 })
            }
        }
        fn enabled(&self, i: u32) -> bool {
            assert_eq!(i, u32::from(self.enabled));
            self.enabled
        }
        fn records(&self) -> &Records {
            self.reads.set(self.reads.get() + 1);
            &self.storage
        }
        fn with_partition(&self, i: u32, f: impl FnOnce(Option<Adjustment>)) {
            assert_eq!(i, 2);
            assert_eq!(self.reads.get(), 0);
            self.locks.set(self.locks.get() + 1);
            f(Some(Adjustment {
                capacity: 4096,
                usage: 2048,
            }));
            assert_eq!(self.reads.get(), 4);
            assert_eq!(self.storage.kib_sequence.load(SeqCst), TAG + 2);
            assert_eq!(self.storage.byte_sequence.load(SeqCst), TAG + 2);
        }
        fn report(&self, d: Diagnostic) {
            self.report.set(Some(d));
        }
    }

    #[test]
    fn both_sequences_finish_inside_the_second_lookup_lock() {
        let mut p = Publisher(Fixture {
            enabled: true,
            ..Fixture::default()
        });
        p.0.storage.baseline.store(1024, SeqCst);
        p.publish(181);
        assert_eq!(p.0.storage.available.load(SeqCst), 11862016);
        assert_eq!(p.0.storage.kib.load(SeqCst), 11589);
        assert_eq!(p.0.locks.get(), 1);
        assert_eq!(p.0.report.get(), None);
    }

    #[test]
    fn first_failure_skips_only_secondary_and_second_aborts_both() {
        for fail in [1, 2] {
            let mut p = Publisher(Fixture {
                fail,
                enabled: true,
                ..Fixture::default()
            });
            p.0.storage.kib.store(71, SeqCst);
            p.0.storage.available.store(11, SeqCst);
            p.publish(181);
            assert_eq!(p.0.lookups.get(), fail);
            assert_eq!(p.0.locks.get(), 0);
            assert_eq!(p.0.storage.kib.load(SeqCst), 71);
            assert_eq!(p.0.storage.kib_sequence.load(SeqCst), 0);
            assert_eq!(
                p.0.storage.available.load(SeqCst),
                if fail == 1 { 11862016 } else { 11 }
            );
            assert_eq!(
                p.0.report.get(),
                (fail == 2).then_some(Diagnostic::Resolve(NvStatus(0x57)))
            );
        }
    }

    #[test]
    fn disabled_partition_still_publishes_bytes_and_reuses_tag() {
        let mut p = Publisher(Fixture::default());
        for (i, count) in [181, 180, 179, 180, 181].into_iter().enumerate() {
            p.publish(count);
            assert_eq!(p.0.storage.available.load(SeqCst), count << 16);
            assert_eq!(
                p.0.storage.byte_sequence.load(SeqCst),
                TAG + 2 * (i as u64 + 1)
            );
        }
        assert_eq!(p.0.storage.kib_sequence.load(SeqCst), 0);
        assert_eq!(p.0.report.get(), None);
    }
}
