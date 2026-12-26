//! E38120 primary admission. Selection persists across calls even
//! when a later validation failure prevents the submission.
pub mod primary;
pub mod secondary;

use super::{Failure, Range, Report};

pub const INVALID_PARAMETER: u32 = 0xc000_000d;

pub trait Channel {
    fn flags(&self) -> u32;
    fn descriptor_bit(&self, bit: u8) -> bool;
    fn raw_limit(&self) -> u32;
}

/// E49CA0. The two tests resolve the descriptor independently.
pub fn capacity(channel: &impl Channel) -> u32 {
    if channel.descriptor_bit(16) && !channel.descriptor_bit(7) {
        channel.raw_limit().min(0x180)
    } else {
        channel.raw_limit()
    }
}

/// The context pins the owner and its node table across the call.
/// The selection word belongs to the auxiliary channel (H.8E0).
/// The caller serializes access with the rest of the submission.
pub trait Context: Report {
    fn member(&mut self) -> u32;
    fn descriptor(&mut self) -> Option<u32>;
    fn extended_end(&mut self) -> bool;
    fn load_fence(&mut self);
    fn filter_supported(&mut self) -> bool;
    fn selection(&mut self) -> u32;
    fn store_selection(&mut self, mask: u32);
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Exclusion {
    pub first: u32,
    pub count: u32,
    pub flags: u32,
}

pub struct Input<'a> {
    pub start: u32,
    pub end: u32,
    pub total: u32,
    /// Present precisely when F.388 bit 9 enables F.3A8.
    pub exclusions: Option<&'a [Exclusion; 8]>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Selection {
    member: u32,
    ranges: [Range; 9],
    length: usize,
}

impl Selection {
    pub fn member(&self) -> u32 {
        self.member
    }
    pub fn ranges(&self) -> &[Range] {
        &self.ranges[..self.length]
    }
    fn retain(&mut self, first: u32, count: u32) {
        self.ranges[self.length] = Range { first, count };
        self.length += 1;
    }

    fn filter(&mut self, io: &mut impl Context, total: u32, exclusions: &[Exclusion; 8]) {
        let bit = 1u32.wrapping_shl(self.member);
        let mut first = 0;
        let mut count = total;
        for e in exclusions {
            if e.count == 0 {
                break;
            }
            let end = e.first.wrapping_add(e.count);
            if end <= first {
                continue;
            }
            if e.flags & (1 << 29) == 0 {
                let mask = io.selection() & !bit;
                io.store_selection(mask);
            }
            if e.flags & (1 << 30) == 0 && io.selection() & bit == 0 {
                continue;
            }
            let mask = io.selection() | bit;
            io.store_selection(mask);
            if e.first <= first {
                let removed = end - first;
                if removed >= count {
                    return;
                }
                count -= removed;
            } else {
                self.retain(first, e.first - first);
                let limit = first.wrapping_add(count);
                if end >= limit {
                    return;
                }
                count = limit - end;
            }
            first = end;
        }
        self.retain(first, count);
    }
}

fn reject(io: &mut impl Context, why: Failure) -> Result<Selection, u32> {
    io.invalid(why);
    io.diagnostic();
    Err(INVALID_PARAMETER)
}

impl Input<'_> {
    /// Stops at the tracking destination lookup. An admitted empty
    /// range set is distinct from both rejection and GPU completion.
    pub fn select(&self, channel: &impl Channel, io: &mut impl Context) -> Result<Selection, u32> {
        if channel.flags() & 4 == 0 {
            io.diagnostic();
        }
        let member = io.member();
        if self.start >= self.total || self.start >= self.end || self.total > capacity(channel) {
            return reject(io, Failure::Admission);
        }
        let extended = io.descriptor().is_some_and(|d| d & (1 << 16) != 0) && io.extended_end();
        if !extended && u64::from(self.end) > ((u64::from(self.total) + 3) & !3) {
            return reject(io, Failure::Admission);
        }
        io.load_fence();
        if self.total > capacity(channel) {
            io.load_fence();
            let current = capacity(channel);
            return reject(
                io,
                Failure::ChangedLimit {
                    requested: self.total,
                    current,
                },
            );
        }
        io.load_fence();
        let mut selected = Selection {
            member,
            ranges: [Range { first: 0, count: 0 }; 9],
            length: 0,
        };
        if let Some(exclusions) = self.exclusions {
            if !io.filter_supported() {
                return reject(io, Failure::Admission);
            }
            if !io.filter_supported() {
                io.diagnostic();
            }
            selected.filter(io, self.total, exclusions);
            for (i, r) in selected.ranges().iter().enumerate() {
                if r.first > self.total || r.count > self.total {
                    return reject(
                        io,
                        Failure::Range {
                            index: i as u32,
                            count: r.count,
                            total: self.total,
                        },
                    );
                }
            }
        } else {
            selected.retain(0, self.total);
        }
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Limits {
        flags: u32,
        remaining: [u32; 3],
        reads: Cell<usize>,
    }
    impl Channel for Limits {
        fn flags(&self) -> u32 {
            4
        }
        fn descriptor_bit(&self, n: u8) -> bool {
            self.flags & (1 << n) != 0
        }
        fn raw_limit(&self) -> u32 {
            let i = self.reads.get();
            self.reads.set(i + 1);
            self.remaining[i]
        }
    }
    fn limits() -> Limits {
        Limits {
            flags: 0x1020e,
            remaining: [3776; 3],
            reads: Cell::new(0),
        }
    }
    #[derive(Default)]
    struct Port {
        get: u32,
        word: u64,
        raw: u64,
        reads: u32,
        bases: u32,
        entry: Option<u64>,
        output: Option<u32>,
        writes: usize,
        selection: u32,
        failure: Option<Failure>,
        diagnostics: u32,
        fences: u32,
        extended: bool,
    }
    impl Report for Port {
        fn diagnostic(&mut self) {
            assert!(self.failure.is_some());
            self.diagnostics += 1;
        }
        fn invalid(&mut self, why: Failure) {
            self.failure = Some(why);
        }
    }
    impl Context for Port {
        fn member(&mut self) -> u32 {
            33
        }
        fn descriptor(&mut self) -> Option<u32> {
            Some(65536)
        }
        fn extended_end(&mut self) -> bool {
            self.extended
        }
        fn load_fence(&mut self) {
            self.fences += 1
        }
        fn filter_supported(&mut self) -> bool {
            true
        }
        fn selection(&mut self) -> u32 {
            self.selection
        }
        fn store_selection(&mut self, value: u32) {
            self.selection = value
        }
    }
    fn select(p: &mut Port, exclusion: Exclusion) -> Result<Selection, u32> {
        let mut rows = [Exclusion::default(); 8];
        rows[0] = exclusion;
        Input {
            start: 0,
            end: 8,
            total: 8,
            exclusions: Some(&rows),
        }
        .select(&limits(), p)
    }
    #[test]
    fn active_descriptor_limit_depends_on_both_bits() {
        let mut l = limits();
        assert_eq!(capacity(&l), 384);
        l.flags |= 128;
        assert_eq!(capacity(&l), 3776);
        l.flags = 0;
        assert_eq!(capacity(&l), 3776);
    }
    #[test]
    fn extended_end_cannot_bypass_repeated_capacity_check() {
        let mut l = limits();
        l.remaining = [20, 7, 6];
        let mut p = Port {
            extended: true,
            ..Port::default()
        };
        let input = Input {
            start: 0,
            end: 9,
            total: 8,
            exclusions: None,
        };
        assert_eq!(input.select(&l, &mut p), Err(INVALID_PARAMETER));
        assert_eq!((p.fences, p.diagnostics, l.reads.get()), (2, 1, 3));
        assert_eq!(
            p.failure,
            Some(Failure::ChangedLimit {
                requested: 8,
                current: 6
            })
        );
    }
    #[test]
    fn oversized_prefix_keeps_selected_member_for_the_next_call() {
        let mut p = Port {
            selection: 16,
            ..Port::default()
        };
        let mut e = Exclusion {
            first: 12,
            count: 1,
            flags: 1 << 30,
        };
        assert_eq!(select(&mut p, e), Err(INVALID_PARAMETER));
        assert_eq!(
            p.failure,
            Some(Failure::Range {
                index: 0,
                count: 12,
                total: 8
            })
        );
        assert_eq!(p.selection, 18);
        e.first = 2;
        e.flags = 1 << 29;
        let selected = select(&mut p, e).unwrap();
        assert_eq!(
            selected.ranges(),
            [Range { first: 0, count: 2 }, Range { first: 3, count: 5 }]
        );
        e.flags = 0;
        assert_eq!(
            select(&mut p, e).unwrap().ranges(),
            [Range { first: 0, count: 8 }]
        );
        assert_eq!(p.selection, 16);
    }
    #[test]
    fn full_removal_and_wrapped_end_are_distinct() {
        let mut p = Port::default();
        let mut e = Exclusion {
            first: 0,
            count: 8,
            flags: 1 << 30,
        };
        assert!(select(&mut p, e).unwrap().ranges().is_empty());
        e.first = u32::MAX;
        e.count = 1;
        e.flags = 0;
        assert_eq!(
            select(&mut p, e).unwrap().ranges(),
            [Range { first: 0, count: 8 }]
        );
        assert_eq!(p.selection, 2);
    }
    #[test]
    fn nine_ranges_fit_eight_interior_exclusions() {
        let rows = core::array::from_fn(|i| Exclusion {
            first: i as u32 * 2 + 1,
            count: 1,
            flags: 1 << 30,
        });
        let selection = Input {
            start: 0,
            end: 17,
            total: 17,
            exclusions: Some(&rows),
        }
        .select(&limits(), &mut Port::default())
        .unwrap();
        assert_eq!(selection.ranges().len(), 9);
        for (i, r) in selection.ranges().iter().enumerate() {
            assert_eq!(
                *r,
                Range {
                    first: 2 * i as u32,
                    count: 1
                }
            );
        }
    }

    use super::primary::{Device, Outcome};
    use crate::{
        paging::table::Tracking,
        scheduler::{
            push::{Buffer, Writer},
            ring::{Controller, Event, Get, Ring, RingError},
            staging::{Operation, Request},
        },
    };
    impl Controller for Port {
        fn sample(&mut self, _: Get) -> u32 {
            self.get
        }
        fn issue(&mut self, e: Event) {
            if let Event::Slot(_, w) = e {
                self.entry = Some(w.0)
            }
        }
    }
    impl Writer for Port {
        fn reservation_warning(&mut self) {
            panic!()
        }
        fn write(&mut self, _: u32, words: &[u32]) {
            self.writes += words.len()
        }
    }
    impl<'a> Device<'a> for Port {
        type Transfer = Operation<'a>;
        fn mode(&mut self) -> u32 {
            0
        }
        fn member_zero(&mut self) -> bool {
            false
        }
        fn context_count(&mut self) -> u32 {
            panic!()
        }
        fn stream_count(&mut self) -> u32 {
            panic!()
        }
        fn exclusion_word(&mut self) -> u64 {
            panic!()
        }
        fn saved(&mut self) -> u32 {
            panic!()
        }
        fn save(&mut self, _: u32) {
            panic!()
        }
        fn cap66(&mut self) -> bool {
            panic!()
        }
        fn process_base(&mut self) -> u64 {
            self.bases += 1;
            0x10000
        }
        fn process_extent(&mut self) -> u64 {
            0x80
        }
        fn raw(&mut self) -> u64 {
            self.raw
        }
        fn stride(&mut self) -> u32 {
            0x8000_0001
        }
        fn packed(&mut self, i: u32) -> Result<u64, RingError> {
            assert_eq!(i, 0);
            self.reads += 1;
            Ok(self.word)
        }
        fn cursor(&mut self, value: u32) {
            assert!(self.output.replace(value).is_none())
        }
        fn prepare(
            &mut self,
            source: u64,
            ranges: &'a [Range],
        ) -> Result<Self::Transfer, RingError> {
            assert_eq!(source, self.raw + 8 * 0x8000_0021);
            Request {
                source,
                ranges,
                padding: 0x2200001000,
                reserve: 4,
                descriptor_flags: 0x1028e,
            }
            .address(0x23ffffffc0)
        }
    }

    fn resources() -> (Tracking, Buffer, Ring) {
        (
            Tracking {
                base: 0x4400,
                rows: 4,
                next: 0,
            },
            Buffer::new(0x1400000000, 512, 0, 0, 0).unwrap(),
            Ring::new(4, 32, 31, 31, 32, false).unwrap(),
        )
    }
    fn one(p: &mut Port) -> Selection {
        Input {
            start: 0,
            end: 1,
            total: 1,
            exclusions: None,
        }
        .select(&limits(), p)
        .unwrap()
    }

    #[test]
    fn packed_retry_keeps_validated_entry_and_preinsert_cursor() {
        let mut p = Port {
            word: (1 << 42) | 0x2013,
            get: 0,
            ..Port::default()
        };
        let (mut t, mut b, _) = resources();
        let mut r = Ring::new(4, 32, 31, 31, 1, false).unwrap();
        let selection = one(&mut p);
        let mut work = selection.primary(false, 5, &t);
        assert_eq!(
            work.advance(&limits(), &mut b, &mut r, &mut t, &mut p),
            Err(RingError::Pending)
        );
        assert_eq!(
            (p.reads, p.bases, p.output, p.entry),
            (1, 2, Some(31), None)
        );
        p.word = 0x10000;
        p.get = 1;
        for _ in 0..2 {
            assert_eq!(
                work.advance(&limits(), &mut b, &mut r, &mut t, &mut p),
                Ok(Outcome::Status(0))
            );
        }
        assert_eq!(
            (p.reads, p.bases, p.entry, r.published()),
            (1, 2, Some((1 << 42) | 0x2010), 0)
        );
    }

    #[test]
    fn private_last_byte_reports_both_failures_before_publication() {
        let mut p = Port {
            word: (1 << 42) | 0xfffd,
            ..Port::default()
        };
        let (mut t, mut b, mut r) = resources();
        let selection = one(&mut p);
        let out =
            selection
                .primary(false, 0, &t)
                .advance(&limits(), &mut b, &mut r, &mut t, &mut p);
        assert_eq!(out, Ok(Outcome::Status(INVALID_PARAMETER)));
        assert_eq!(
            p.failure,
            Some(Failure::Packed {
                address: 0xfffd,
                bytes: 4
            })
        );
        assert_eq!(
            (p.diagnostics, p.output, p.entry, p.fences),
            (2, None, None, 3)
        );
    }

    #[test]
    fn empty_selection_still_validates_raw_source_and_preserves_output() {
        for (raw, status) in [(0, INVALID_PARAMETER), (0x10000, INVALID_PARAMETER), (1, 0)] {
            let mut p = Port {
                raw,
                ..Port::default()
            };
            let (mut t, mut b, mut r) = resources();
            let selection = select(
                &mut p,
                Exclusion {
                    first: 0,
                    count: 8,
                    flags: 1 << 30,
                },
            )
            .unwrap();
            let out =
                selection
                    .primary(false, 0, &t)
                    .advance(&limits(), &mut b, &mut r, &mut t, &mut p);
            assert_eq!(out, Ok(Outcome::Status(status)));
            assert_eq!(
                (p.bases, p.output, p.entry),
                (u32::from(raw != 0), None, None)
            );
        }
    }

    #[test]
    fn raw_stride_feeds_the_real_address_producer() {
        let mut p = Port {
            raw: 0x20000,
            ..Port::default()
        };
        let (mut t, mut b, mut r) = resources();
        let mut l = limits();
        l.flags |= 128;
        let selection = one(&mut p);
        let out = selection
            .primary(false, 0, &t)
            .advance(&l, &mut b, &mut r, &mut t, &mut p);
        assert_eq!(out, Ok(Outcome::Status(0)));
        assert_eq!((p.bases, p.output, r.published()), (1, Some(5), 6));
        assert!(p.writes > 23);
    }
}
