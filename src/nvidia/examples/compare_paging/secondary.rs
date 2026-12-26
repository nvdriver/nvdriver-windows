//! Service channel replay, including GP boundaries on push buffer wrap.
//! Receive only a verified, fully bracketed publication from the caller.

use super::{differences, Mock};
use nv_win_core::{
    paging::{
        paired::{Bank, Mapping},
        table::Tracking,
    },
    scheduler::{
        push::{Buffer, Writer},
        ring::Ring,
        semaphore::Descriptor,
        service::{Binding, Request},
    },
};

impl Writer for Mock {
    fn reservation_warning(&mut self) {
        self.reservation_warnings += 1;
    }
    fn write(&mut self, _: u32, words: &[u32]) {
        self.payload.extend_from_slice(words);
    }
}

#[derive(Debug, Default)]
pub(super) struct Secondary {
    pub rejected: usize,
    compared: usize,
    gp: usize,
    words: usize,
    gp_differences: usize,
    word_differences: usize,
    first_gp: Option<usize>,
    first_word: Option<usize>,
}

impl Secondary {
    pub fn failed(&self) -> bool {
        self.rejected != 0 || self.gp_differences != 0 || self.word_differences != 0
    }

    pub fn compare(&mut self, line: &str) -> Option<()> {
        let mut fields = line.split_ascii_whitespace();
        let mut next = || fields.next()?.parse::<u64>().ok();
        macro_rules! word {
            () => {
                u32::try_from(next()?).ok()?
            };
        }
        if word!() != 5 {
            return None;
        }
        let mapping = Mapping {
            base: next()?,
            mapped_bytes: u64::from(word!()) * 4,
            descriptor: Descriptor {
                base_words: word!(),
                count: word!(),
                stride_bytes: word!(),
            },
            engines: word!(),
            engine: word!(),
        };
        let bank = match word!() {
            0 => Bank::Register,
            1 => Bank::Release,
            _ => return None,
        };
        let sequence = word!();
        let cap66 = match word!() {
            0 => false,
            1 => true,
            _ => return None,
        };
        let binding = match word!() {
            0 => Binding::Subchannel1(word!()),
            1 => Binding::Subchannel2(word!()),
            _ => return None,
        };
        let tokens = [word!(), word!()];
        let flags = word!();
        let mut tracking = Tracking {
            base: next()?,
            rows: word!(),
            next: word!(),
        };
        let pb = next()?;
        let usable = word!();
        let cursor = word!();
        let credit = word!();
        let capacity = word!();
        let slot = word!();
        // Entry profile requires an idle, enabled controller with
        // sufficient independent GP credits for this isolated response.
        if flags & !0x1ff != 0 || flags & 2 != 0 || !(16..=1 << 20).contains(&capacity) {
            return None;
        }
        let mut ring = Ring::new(flags, capacity, slot, slot, capacity, true).ok()?;
        let mut buffer = Buffer::new(pb, usable, cursor, cursor, credit).ok()?;
        let mut mock = Mock::default();
        let mut issue = Request {
            mapping,
            bank,
            sequence,
            tokens,
            binding,
            cap66,
        }
        .begin()
        .ok()?;
        issue
            .advance(&mut buffer, &mut ring, &mut tracking, &mut mock)
            .ok()?;

        let count = word!();
        if !(1..=9).contains(&count) {
            return None;
        }
        let slots: Vec<_> = (0..count).map(|_| next()).collect::<Option<_>>()?;
        let count = word!();
        if !(1..=39).contains(&count) {
            return None;
        }
        let observed: Vec<_> = (0..count).map(|_| Some(word!())).collect::<Option<_>>()?;
        if mock.reservation_warnings != 0 || fields.next().is_some() {
            return None;
        }
        self.compared += 1;
        self.gp += slots.len();
        self.words += observed.len();
        self.gp_differences += differences(&mock.gp, &slots, &mut self.first_gp);
        self.word_differences += differences(&mock.payload, &observed, &mut self.first_word);
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(values: &[u64]) -> Option<Secondary> {
        let mut d = Secondary::default();
        d.compare(
            &values
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(" "),
        )?;
        Some(d)
    }

    #[test]
    fn split_response_checks_header_targets_tokens_and_descriptor_boundaries() {
        let mut values = vec![
            5,
            0x0012_3456_7000,
            16384,
            592,
            4,
            32,
            1,
            0,
            0,
            7,
            1,
            1,
            0x5e0001,
            0x40000010,
            0x40000012,
            0xed,
            0x0044_3210_0000,
            4,
            35,
            0x0075_4320_1000,
            96,
            68,
            0,
            16,
            15,
            2,
            0x5475_4320_1110,
            0x4875_4320_1000,
            39,
            0x20050017,
            0x34567940,
            0x12,
            7,
            0,
            0x1000,
            0x20014000,
            0x5e0001,
            0x200406c0,
            0x44,
            0x32100060,
            36,
            0x1000f010,
            0x20050017,
            0x32100060,
            0x44,
            36,
            0,
            0,
            0x2001a080,
            0x40000010,
            0x200406c0,
            0x44,
            0x32100060,
            37,
            0x1000f010,
            0x20050017,
            0x32100060,
            0x44,
            37,
            0,
            0,
            0x2001a080,
            0x40000012,
            0x200406c0,
            0x12,
            0x34567960,
            8,
            0x1000f010,
        ];
        let correct = check(&values).unwrap();
        assert!(!correct.failed());
        assert_eq!((correct.gp, correct.words), (2, 39));
        for i in 0..values.len() {
            assert!(check(&values[..i]).is_none());
        }
        for i in 0..39 {
            values[i + 29] ^= 1;
            let d = check(&values).unwrap();
            assert!(d.failed());
            assert_eq!((d.first_word, d.word_differences), (Some(i), 1));
            values[i + 29] ^= 1;
        }
        for i in [26, 27] {
            values[i] ^= 4;
            let d = check(&values).unwrap();
            assert_eq!((d.first_gp, d.gp_differences), (Some(i - 26), 1));
            values[i] ^= 4;
        }
        for (i, v) in [
            (2, 0),
            (7, 1),
            (8, 2),
            (10, 2),
            (11, 2),
            (12, 0),
            (15, 2),
            (21, 97),
            (23, 2),
            (25, 0),
            (28, 40),
        ] {
            let mut bad = values.clone();
            bad[i] = v;
            assert!(check(&bad).is_none());
        }
    }
}
