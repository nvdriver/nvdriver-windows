//! DA7A10. A controller owns groups of resources and each resource
//! holds a circular history. Eligibility uses a single key, whereas
//! processing also requires the second key from the submission.
use super::{Eligibility, Private, Provider};

/// The controller pins the mapping and resource tables during the call.
pub trait Owner: Provider {
    fn view(&self, controller: Self::Controller) -> impl View + '_;
}

impl<T: Owner> Eligibility for T {
    fn eligible(&mut self, controller: Self::Controller, private: &Private) -> bool {
        eligible(&self.view(controller), &private.resource_keys)
    }
}

/// Read an existing pinned table. Each resource is a borrowed identity.
/// Slots are 0..64. The physical table stride is 17 pointers per group.
pub trait View {
    type Resource: Copy;
    fn flags_8a68(&self) -> u32;
    fn sources(&self) -> u32;
    fn count(&self, source: u32) -> u32;
    fn destination(&self, source: u32, ordinal: u32) -> u32;
    fn blocked(&self, destination: u32) -> u32;
    fn capacity(&self) -> u32;
    fn entry(&self, destination: u32, index: u32) -> Option<Self::Resource>;
    fn kind(&self, resource: Self::Resource) -> u32;
    fn state(&self, resource: Self::Resource) -> u32;
    fn head(&self, resource: Self::Resource) -> u32;
    fn key(&self, resource: Self::Resource, slot: u32) -> u32;
    fn attributes(&self, resource: Self::Resource, slot: u32) -> u32;
}

/// D972F0. A miss preserves the output, including during enumeration.
pub fn map(v: &impl View, source: u32, ordinal: u32, out: &mut u32) -> bool {
    if source >= v.sources() || ordinal >= v.count(source) {
        return false;
    }
    *out = v.destination(source, ordinal);
    true
}

/// D8EC20. Each lookup starts at the beginning of the group and
/// stops at its first absent entry, even if capacity extends past it.
pub fn resource<V: View>(v: &V, destination: u32, ordinal: u32) -> Option<V::Resource> {
    let mut current = u32::MAX;
    let mut i = 0;
    while i < v.capacity() {
        let r = v.entry(destination, i)?;
        i += 1;
        if matches!(v.kind(r), 0xfffffff7 | 0x10 | 0x11) {
            continue;
        }
        if v.state(r) == 1 {
            current = current.wrapping_add(1);
        }
        if current == ordinal {
            return Some(r);
        }
    }
    None
}

/// DA7510. Return the newest match even if the caller will veto it.
pub fn latest<V: View>(v: &V, r: V::Resource, key: u32) -> Option<u32> {
    let head = v.head(r);
    (1..=64)
        .map(|d| head.wrapping_sub(d) & 63)
        .find(|&slot| v.key(r, slot) == key)
}

/// D96280. A vetoed match advances to a different resource.
fn permits(v: &impl View, destination: u32, key: u32) -> bool {
    let mut ordinal = 0;
    while let Some(r) = resource(v, destination, ordinal) {
        if latest(v, r, key).is_some_and(|slot| v.attributes(r, slot) & 8 == 0) {
            return true;
        }
        ordinal += 1;
    }
    false
}

pub fn eligible(v: &impl View, keys: &[u32; 4]) -> bool {
    if v.flags_8a68() & 4 != 0 {
        return false;
    }
    for (source, &key) in keys.iter().enumerate() {
        if key == 0 {
            continue;
        }
        let mut dest = 0;
        let mut ordinal = 0;
        while map(v, source as u32, ordinal, &mut dest) {
            if v.blocked(dest) == 0 && permits(v, dest, key) {
                return true;
            }
            ordinal += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Tables {
        second: bool,
        gap: bool,
        flag: bool,
        blocked: bool,
    }
    impl View for Tables {
        type Resource = u32;
        fn flags_8a68(&self) -> u32 {
            u32::from(self.flag) << 2
        }
        fn sources(&self) -> u32 {
            2
        }
        fn count(&self, i: u32) -> u32 {
            assert!(i < 2);
            i
        }
        fn destination(&self, i: u32, j: u32) -> u32 {
            assert_eq!((i, j), (1, 0));
            3
        }
        fn blocked(&self, h: u32) -> u32 {
            assert_eq!(h, 3);
            u32::from(self.blocked) << 16
        }
        fn capacity(&self) -> u32 {
            6
        }
        fn entry(&self, h: u32, i: u32) -> Option<u32> {
            assert_eq!(h, 3);
            (!(i == 3 && self.gap || i == 5 && !self.second)).then_some(i)
        }
        fn kind(&self, r: u32) -> u32 {
            [0xfffffff7, 0x10, 0x11, 18, 1, 0][r as usize]
        }
        fn state(&self, r: u32) -> u32 {
            assert!(r >= 3);
            if r == 3 {
                2
            } else {
                1
            }
        }
        fn head(&self, r: u32) -> u32 {
            assert!(r >= 4);
            0
        }
        fn key(&self, r: u32, s: u32) -> u32 {
            if s == 0 || (s == 63 && r == 4) {
                9
            } else {
                0
            }
        }
        fn attributes(&self, r: u32, s: u32) -> u32 {
            assert!(s == 63 || s == 0);
            if r == 4 && s == 63 {
                8
            } else {
                4
            }
        }
    }

    #[test]
    fn miss_preserves_output_and_first_null_ends_group() {
        let mut t = Tables::default();
        let mut out = 19;
        for (i, j) in [(0, 0), (1, 1), (2, 0), (u32::MAX, 0)] {
            assert!(!map(&t, i, j, &mut out));
            assert_eq!(out, 19);
        }
        assert!(map(&t, 1, 0, &mut out));
        assert_eq!(out, 3);
        assert_eq!(resource(&t, out, u32::MAX), Some(3));
        assert_eq!(resource(&t, out, 0), Some(4));
        t.gap = true;
        assert_eq!(resource(&t, out, 0), None);
    }

    #[test]
    fn vetoed_newest_match_advances_to_next_resource() {
        let mut t = Tables::default();
        assert_eq!(latest(&t, 4, 9), Some(63));
        assert_eq!(latest(&t, 5, 9), Some(0));
        let keys = [0, 9, 9, 9];
        assert!(!eligible(&t, &keys));
        t.second = true;
        assert!(eligible(&t, &keys));
        assert!(!eligible(&t, &[0, 0, 9, 9]));
        t.blocked = true;
        assert!(!eligible(&t, &keys));
        t.blocked = false;
        t.flag = true;
        assert!(!eligible(&t, &keys));
    }
}
