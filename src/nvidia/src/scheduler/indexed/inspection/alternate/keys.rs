//! DCFCC0 and DCF2E0. A stored controller key and a key constructed
//! from a matching pair are distinct. Validate both at their use sites.
use super::super::emission::Routing;
pub mod registry;

pub trait Keys {
    fn validate(&mut self, key: &mut u32) -> bool;
    fn resolve(&mut self, identity: [u32; 3]) -> u32;
}

/// The parent and virtual controller getter serve both kinds of search.
/// The owner pins the selected controller for the entire call.
pub trait Controllers {
    type Owner: Copy + Eq;
    type Controller: Copy;
    fn current(&self) -> Self::Controller;
    fn parent(&self, controller: Self::Controller) -> Self::Owner;
    fn controller(&mut self, adapter: Self::Owner) -> Self::Controller;
}

/// Registry and table owners pin their current objects through each
/// access. An active bitmap bit must have a corresponding table entry.
pub trait Directory: Routing + Controllers + registry::Locator<Adapter = Self::Owner> {
    type Entry: Copy;
    fn substitute(&self, adapter: Self::Adapter) -> Option<Self::Adapter>;
    fn number(&self, adapter: Self::Adapter) -> u16;
    fn flags_c2d(&self, adapter: Self::Adapter) -> u8;
    fn count(&self, controller: Self::Controller) -> u32;
    fn word(&self, controller: Self::Controller, bank: u32, word: u32) -> u32;
    fn entry(&self, controller: Self::Controller, index: u16) -> Self::Entry;
    fn external(&self, entry: Self::Entry) -> u32;
    fn stored(&self, entry: Self::Entry) -> u32;
    fn identity(&self, entry: Self::Entry) -> [u32; 3];
}

const MISS: u32 = 0xffff;

fn tag<D: Directory>(p: &D, adapter: D::Adapter) -> u16 {
    p.number(adapter).wrapping_add(1)
}
fn owner<D: Directory>(p: &D, c: D::Controller) -> D::Adapter {
    let a = p.parent(c);
    p.substitute(a).unwrap_or(a)
}

fn active<D: Directory>(p: &D, c: D::Controller, index: u16) -> bool {
    let i = u32::from(index);
    i < 208 && (0..2).any(|bank| p.word(c, bank, i >> 5) & (1 << (i & 31)) != 0)
}

fn accepted<D: Directory>(p: &D, c: D::Controller, key: u32) -> bool {
    tag(p, owner(p, c)) == (key >> 16) as u16 && active(p, c, key as u16)
}

/// DCF3F0. Keep the chosen tag source for this search. A stored
/// key may select an entirely different ordinal from the matching ID.
pub fn lookup<D: Directory>(p: &mut D, id: u32) -> u32 {
    let c = p.current();
    if p.flags_c2d(p.parent(c)) & 1 == 0 {
        p.diagnostic();
    }
    let a = owner(p, c);
    let expected = tag(p, a);
    let count = p.count(c);
    // The owner is sampled even beyond the eligible bitmap. Stop at
    // one full 16-bit scan if the provider has a malformed bound.
    for ordinal in 0..count.min(65536) {
        let i = ordinal as u16;
        if expected == tag(p, a) && active(p, c, i) {
            let e = p.entry(c, i);
            if p.external(e) == id {
                return p.stored(e);
            }
        }
    }
    MISS
}

/// DCF130. Reacquire the controller for every bound and candidate.
/// The middle DWORD is ignored. A missing registry owner returns zero.
pub fn construct<D: Directory>(p: &mut D, id: [u32; 3]) -> u32 {
    let Some(a) = p.locate(id[0]) else {
        return 0;
    };
    let Some(selected) = p.substitute(a) else {
        return 0;
    };
    let prefix = u32::from(tag(p, selected)) << 16;
    for i in 0..=u16::MAX {
        let Some(current) = p.substitute(a) else {
            return 0;
        };
        let c = p.controller(current);
        if u32::from(i) >= p.count(c) {
            return MISS;
        }
        let Some(candidate) = p.substitute(a) else {
            return 0;
        };
        let c = p.controller(candidate);
        let key = prefix | u32::from(i);
        let data = if accepted(p, c, key) {
            p.identity(p.entry(c, i))
        } else {
            [u32::MAX, u32::MAX, 0]
        };
        if data[0] == id[0] && data[2] == id[2] {
            return key;
        }
    }
    // A malformed count must not restart a 16-bit scan forever.
    MISS
}
impl<D: Directory> Keys for D {
    fn validate(&mut self, key: &mut u32) -> bool {
        if *key == 0 {
            return false;
        }
        let stored = lookup(self, *key);
        accepted(self, self.current(), stored)
    }
    fn resolve(&mut self, id: [u32; 3]) -> u32 {
        let Some(a) = self.locate(id[0]) else {
            return 0;
        };
        let key = construct(self, id);
        let Some(current) = self.substitute(a) else {
            return 0;
        };
        let c = self.controller(current);
        if accepted(self, c, key) {
            self.external(self.entry(c, key as u16))
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    #[derive(Default)]
    struct Table {
        number: u16,
        count: u32,
        bits: [[u32; 7]; 2],
        stored: u32,
        tags: Cell<u32>,
        diagnosed: u32,
        resolutions: u32,
        gets: u32,
        stale: bool,
        missing_second: bool,
    }
    impl Routing for Table {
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
    impl registry::Locator for Table {
        type Adapter = u8;
        fn locate(&mut self, id: u32) -> Option<u8> {
            self.resolutions += 1;
            (id != 0 && !(self.missing_second && self.resolutions == 2)).then_some(0)
        }
    }
    impl Controllers for Table {
        type Owner = u8;
        type Controller = ();
        fn current(&self) {}
        fn parent(&self, _: ()) -> u8 {
            0
        }
        fn controller(&mut self, a: u8) {
            assert_eq!(a, 1);
            self.gets += 1;
        }
    }
    impl Directory for Table {
        type Entry = u16;
        fn substitute(&self, _: u8) -> Option<u8> {
            Some(1)
        }
        fn number(&self, a: u8) -> u16 {
            assert_eq!(a, 1);
            self.tags.set(self.tags.get() + 1);
            self.number
                .wrapping_add(u16::from(self.stale && self.tags.get() > 1))
        }
        fn flags_c2d(&self, _: u8) -> u8 {
            0
        }
        fn count(&self, _: ()) -> u32 {
            self.count
        }
        fn word(&self, _: (), bank: u32, i: u32) -> u32 {
            self.bits[bank as usize][i as usize]
        }
        fn entry(&self, _: (), i: u16) -> u16 {
            i
        }
        fn external(&self, i: u16) -> u32 {
            100 + u32::from(i)
        }
        fn stored(&self, _: u16) -> u32 {
            self.stored
        }
        fn identity(&self, i: u16) -> [u32; 3] {
            [9, 3, i.into()]
        }
    }
    #[test]
    fn stored_ordinal_and_tag_are_validated_again() {
        let mut p = Table {
            number: u16::MAX,
            count: 1,
            stored: 207,
            ..Default::default()
        };
        p.bits[0][0] = 1;
        p.bits[1][6] = u32::MAX;
        let mut id = 100;
        assert!(p.validate(&mut id));
        p.stored = 208;
        assert!(!p.validate(&mut id));
        p.stored = 0x10000;
        assert!(!p.validate(&mut id));
        assert!(!p.validate(&mut 0));
        assert_eq!((p.diagnosed, id), (3, 100));
    }
    #[test]
    fn owner_rechecked_beyond_the_last_bit_and_stale_entries_skipped() {
        let mut p = Table {
            count: 210,
            stale: true,
            ..Default::default()
        };
        p.bits[0][0] = 1;
        assert_eq!(lookup(&mut p, 100), MISS);
        assert_eq!(p.tags.get(), 211);
    }
    #[test]
    fn inverse_reacquires_controller_and_never_compares_middle_word() {
        let mut p = Table {
            count: 2,
            ..Default::default()
        };
        p.bits[1][0] = 2;
        assert_eq!(p.resolve([9, u32::MAX, 1]), 101);
        assert_eq!((p.resolutions, p.gets), (2, 5));
        assert_eq!(construct(&mut p, [u32::MAX, 1, 0]), 0x10000);
        assert_eq!(construct(&mut p, [0, 1, 0]), 0);
    }
    #[test]
    fn missing_inner_owner_returns_zero_key_before_outer_validation() {
        let mut p = Table {
            number: u16::MAX,
            missing_second: true,
            ..Default::default()
        };
        p.bits[0][0] = 1;
        assert_eq!(p.resolve([9, 2, 7]), 100);
        assert_eq!((p.resolutions, p.gets), (2, 1));
    }
}
