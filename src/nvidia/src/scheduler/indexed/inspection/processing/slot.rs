//! E7B7F0.D0 -> B480. The record status is copied first. Only the
//! counter read is indirect and must use the identity in that copy.
use super::{super::emission::Routing, Record};

pub trait Busy<R> {
    fn busy(&mut self, record: Record<R>) -> bool;
}

/// A resource owner supplies the pinned 558h region of a record
/// and resolves its counter identities within that same lifetime.
/// Bind only to resources that use this virtual provider.
pub trait Counter<R>: Routing {
    fn copy_status(&mut self, resource: R, index: u32, out: &mut [u8; 0x288]);
    fn read_counter(&mut self, identity: u64) -> u32;
}

impl<R, T: Counter<R>> Busy<R> for T {
    #[inline(never)]
    fn busy(&mut self, record: Record<R>) -> bool {
        if record.index >= 64 || record.slot >= 8 {
            self.diagnostic();
            return true;
        }
        let mut bytes = [0u8; 0x288];
        self.copy_status(record.resource, record.index, &mut bytes);
        let i = 0x140 + 40 * record.slot as usize;
        let identity = u64::from_le_bytes(core::array::from_fn(|j| bytes[i + 8 + j]));
        if identity == 0 || bytes[i] == 0 {
            return true;
        }
        let threshold = u32::from_le_bytes(core::array::from_fn(|j| bytes[i + 32 + j]));
        self.read_counter(identity) >= threshold
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Port {
        member: u32,
        enabled: u8,
        counter: u64,
        threshold: u32,
        live: u32,
        copies: u32,
        reads: u32,
        diagnosed: u32,
    }
    impl Routing for Port {
        fn flags_c2c(&self) -> u8 {
            panic!()
        }
        fn flags_3b6c(&self) -> u8 {
            panic!()
        }
        fn member_mapping(&self) -> bool {
            panic!()
        }
        fn diagnostic(&mut self) {
            self.diagnosed += 1;
        }
    }
    const ID: u64 = 0x0102030400000000;
    impl Counter<u32> for Port {
        fn copy_status(&mut self, r: u32, index: u32, out: &mut [u8; 0x288]) {
            assert_eq!((r, index), (9, 63));
            self.copies += 1;
            let i = 0x140 + 40 * self.member as usize;
            out[i] = self.enabled;
            out[i + 8..i + 16].copy_from_slice(&self.counter.to_le_bytes());
            out[i + 32..i + 36].copy_from_slice(&self.threshold.to_le_bytes());
            self.enabled = 0;
            self.threshold = 0;
            self.counter = 0;
        }
        fn read_counter(&mut self, id: u64) -> u32 {
            assert_eq!(id, ID);
            self.reads += 1;
            self.live
        }
    }
    #[test]
    fn enabled_counter_is_sampled_after_the_copy_and_equality_is_busy() {
        for member in 0..8 {
            for (live, threshold) in [
                (0, 0),
                (0x7fffffff, 0x80000000),
                (0x80000000, 1),
                (u32::MAX, u32::MAX),
            ] {
                let mut p = Port {
                    member,
                    enabled: 128,
                    counter: ID,
                    threshold,
                    live,
                    ..Default::default()
                };
                assert_eq!(
                    p.busy(Record {
                        resource: 9,
                        index: 63,
                        slot: member
                    }),
                    live >= threshold
                );
                assert_eq!((p.copies, p.reads, p.diagnosed), (1, 1, 0));
            }
        }
    }

    #[test]
    fn absent_disabled_and_invalid_slots_never_consume_a_counter() {
        let mut p = Port::default();
        let mut r = Record {
            resource: 9,
            index: 63,
            slot: 0,
        };
        p.enabled = 1;
        assert!(p.busy(r));
        p.counter = ID;
        assert!(p.busy(r));
        r.slot = 8;
        assert!(p.busy(r));
        r.slot = 0;
        r.index = 64;
        assert!(p.busy(r));
        assert_eq!((p.copies, p.reads, p.diagnosed), (2, 0, 2));
    }
}
