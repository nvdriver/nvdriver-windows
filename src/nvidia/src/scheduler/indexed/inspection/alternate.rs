//! DCB020. Returning false, selecting an absent resource and retaining
//! the existing resource are three distinct results at DA41D8.
pub mod keys;
pub mod target;
use super::{emission::Routing, resources::View};

pub trait Groups: View + Routing {
    fn destinations(&mut self) -> u32;
    fn load_fence(&mut self);
    fn members(&self) -> u32;
}

pub trait Alternate: Groups {
    fn alternate(
        &mut self,
        group: u32,
        resource: &mut Option<Self::Resource>,
        index: &mut u32,
    ) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target {
    pub state: u32,
    pub id: u32,
}

/// The controller holds the source tables, membership ranges and
/// group objects throughout lookup. Only expose enabled ranges.
pub trait Provider: Groups + keys::Keys + target::Lookup {
    fn mapping_key(&self, source: u32, ordinal: u32) -> u32;
    fn enabled(&self) -> bool;
    fn key_count(&self) -> u32;
    fn key_at(&self, ordinal: u32) -> u32;
    fn search_id(&self) -> u32;
    fn dimensions(&self, set: u32) -> Option<[u16; 3]>;
    fn identifier(&self, set: u32, index: u32) -> u32;
    fn owner_id(&self, member: Option<u32>) -> u32;
    fn group_count(&self, destination: u32) -> u32;
}

/// D97570. Store before validation. A diagnostic that returns does
/// not change the lookup status. Miss leaves the output untouched.
pub fn forward(io: &mut impl Provider, destination: u32, key: &mut u32) -> u32 {
    for i in 0..io.sources() {
        for j in 0..io.count(i) {
            if io.destination(i, j) == destination {
                *key = io.mapping_key(i, j);
                if !io.validate(key) {
                    io.diagnostic();
                }
                return 0;
            }
        }
    }
    0x80000000
}

/// DA3670. Only the first four membership ranges participate.
fn contains(io: &impl Provider, id: u32) -> bool {
    for set in 0..4 {
        let Some(shape) = io.dimensions(set) else {
            continue;
        };
        let count = shape.into_iter().map(u32::from).fold(1, u32::wrapping_mul);
        if (0..count).any(|index| io.identifier(set, index) == id) {
            return true;
        }
    }
    false
}

fn effective(io: &mut impl Provider, id: u32) -> u32 {
    if !contains(io, id) {
        return id;
    }
    let Some(t) = io.target(id) else {
        return id;
    };
    if t.state == 0 {
        return id;
    }
    let member = if io.flags_c2c() & 128 != 0 && io.members() != 0 {
        io.load_fence();
        Some(0)
    } else {
        None
    };
    io.resolve([io.owner_id(member), 0, t.id])
}

/// D970A0. The inverse search still traverses the mappings in forward
/// order. A replaced zero ID fails without retrying the original.
pub fn inverse(io: &mut impl Provider, id: u32, index: &mut u32) -> bool {
    let id = effective(io, id);
    if id == 0 {
        return false;
    }
    for i in 0..io.sources() {
        for j in 0..io.count(i) {
            if io.mapping_key(i, j) == id {
                *index = io.destination(i, j);
                if *index >= io.destinations() {
                    io.diagnostic();
                }
                return true;
            }
        }
    }
    false
}

/// D8EBB0 uses the group's own count and includes types that D8EC20
/// excludes. A null entry diagnoses and is reloaded before continuing.
fn find<P: Provider>(io: &mut P, index: u32, kind: u32) -> Option<P::Resource> {
    let mut j = 0;
    while j < io.group_count(index) {
        if io.entry(index, j).is_none() {
            io.diagnostic();
        }
        if let Some(r) = io.entry(index, j) {
            if io.kind(r) == kind {
                return Some(r);
            }
        }
        j += 1;
    }
    None
}
impl<P: Provider> Alternate for P {
    fn alternate(
        &mut self,
        group: u32,
        resource: &mut Option<Self::Resource>,
        index: &mut u32,
    ) -> bool {
        let mut key = 0;
        if forward(self, group, &mut key) != 0 || !self.enabled() {
            return false;
        }
        if !(0..self.key_count()).any(|k| self.key_at(k) == key) {
            return false;
        }
        let id = self.search_id();
        if !inverse(self, id, index) {
            return false;
        }
        let selector = if key == self.key_at(1) {
            0x11
        } else if key == self.key_at(0) {
            0x10
        } else {
            return true;
        };
        *resource = find(self, *index, selector);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Maps {
        enabled: bool,
        validate: u32,
        keys: [u32; 3],
        normalized: Option<u32>,
        diagnostics: u32,
        fences: u32,
        restore: bool,
    }
    impl View for Maps {
        type Resource = u32;
        fn flags_8a68(&self) -> u32 {
            panic!()
        }
        fn sources(&self) -> u32 {
            2
        }
        fn count(&self, _: u32) -> u32 {
            2
        }
        fn destination(&self, i: u32, j: u32) -> u32 {
            2 * i + j
        }
        fn blocked(&self, _: u32) -> u32 {
            panic!()
        }
        fn capacity(&self) -> u32 {
            panic!()
        }
        fn entry(&self, h: u32, j: u32) -> Option<u32> {
            assert_eq!(h, 1);
            match j {
                0 => None,
                1 => Some(16),
                2 if self.restore => Some(17),
                _ => None,
            }
        }
        fn kind(&self, r: u32) -> u32 {
            r
        }
        fn state(&self, _: u32) -> u32 {
            panic!()
        }
        fn head(&self, _: u32) -> u32 {
            panic!()
        }
        fn key(&self, _: u32, _: u32) -> u32 {
            panic!()
        }
        fn attributes(&self, _: u32, _: u32) -> u32 {
            panic!()
        }
    }
    impl Routing for Maps {
        fn flags_c2c(&self) -> u8 {
            128
        }
        fn flags_3b6c(&self) -> u8 {
            panic!()
        }
        fn diagnostic(&mut self) {
            self.diagnostics += 1;
        }
        fn member_mapping(&self) -> bool {
            panic!()
        }
    }
    impl Groups for Maps {
        fn destinations(&mut self) -> u32 {
            2
        }
        fn load_fence(&mut self) {
            self.fences += 1;
        }
        fn members(&self) -> u32 {
            1
        }
    }
    impl keys::Keys for Maps {
        fn validate(&mut self, k: &mut u32) -> bool {
            self.validate += 1;
            *k != 5
        }
        fn resolve(&mut self, id: [u32; 3]) -> u32 {
            assert_eq!(id, [12, 0, 45]);
            self.normalized.unwrap()
        }
    }
    impl target::Lookup for Maps {
        fn target(&mut self, id: u32) -> Option<Target> {
            assert_eq!(id, 9);
            Some(Target { state: 1, id: 45 })
        }
    }
    impl Provider for Maps {
        fn mapping_key(&self, i: u32, j: u32) -> u32 {
            [5, 9, 9, 11][(2 * i + j) as usize]
        }
        fn enabled(&self) -> bool {
            self.enabled
        }
        fn key_count(&self) -> u32 {
            3
        }
        fn key_at(&self, i: u32) -> u32 {
            self.keys[i as usize]
        }
        fn search_id(&self) -> u32 {
            9
        }
        fn dimensions(&self, set: u32) -> Option<[u16; 3]> {
            (set == 3 && self.normalized.is_some()).then_some([1, 1, 2])
        }
        fn identifier(&self, set: u32, i: u32) -> u32 {
            assert_eq!(set, 3);
            8 + i
        }
        fn owner_id(&self, m: Option<u32>) -> u32 {
            assert_eq!(m, Some(0));
            12
        }
        fn group_count(&self, h: u32) -> u32 {
            assert_eq!(h, 1);
            3
        }
    }
    #[test]
    fn forward_key_is_checked_even_when_alternate_is_disabled() {
        let mut p = Maps::default();
        let mut r = Some(7);
        let mut i = 99;
        assert!(!p.alternate(0, &mut r, &mut i));
        assert_eq!((p.validate, p.diagnostics, r, i), (1, 1, Some(7), 99));
        assert_eq!(forward(&mut p, 4, &mut i), 0x80000000);
        assert_eq!(i, 99);
    }
    #[test]
    fn priority_and_unchanged_resource_are_distinct_from_null() {
        let mut p = Maps {
            enabled: true,
            keys: [3, 4, 5],
            ..Default::default()
        };
        let mut r = Some(7);
        let mut i = 99;
        assert!(p.alternate(0, &mut r, &mut i));
        assert_eq!((r, i), (Some(7), 1));
        p.keys = [5, 4, 3];
        assert!(p.alternate(0, &mut r, &mut i));
        assert_eq!(r, Some(16));
        p.keys = [5, 5, 3];
        assert!(p.alternate(0, &mut r, &mut i));
        assert_eq!(r, None);
        p.restore = true;
        assert!(p.alternate(0, &mut r, &mut i));
        assert_eq!(r, Some(17));
        // Four failed validations and four null entries across the three group scans.
        assert_eq!(p.diagnostics, 8);
    }
    #[test]
    fn normalized_zero_stops_and_out_of_range_inverse_still_writes() {
        let mut p = Maps {
            normalized: Some(0),
            ..Default::default()
        };
        let mut i = 70;
        assert!(!inverse(&mut p, 9, &mut i));
        assert_eq!(i, 70);
        p.normalized = Some(11);
        assert!(inverse(&mut p, 9, &mut i));
        assert_eq!((i, p.diagnostics, p.fences), (3, 1, 2));
    }
}
