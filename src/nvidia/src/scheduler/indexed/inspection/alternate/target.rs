//! DCD3B0 and DA3080. Rejection in the eight-slot cache falls back
//! to the complete table, where a hit may also acquire an assignment.
use super::{keys::Controllers, Target};

pub trait Lookup {
    fn target(&mut self, id: u32) -> Option<Target>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Test {
    First,
    Second,
}

/// The controller owns every populated slot through the end of the
/// lookup. The counted table must contain a record for every index.
/// Assignment may replace the manager or change the assigned value
/// even when its return status indicates failure.
pub trait Table: Controllers {
    type Record: Copy;
    type Manager: Copy;
    type History: Copy;
    type Profile: Copy;
    fn global_enabled(&self) -> bool;
    fn owner_count(&self) -> u32;
    fn global(&self) -> Option<Self::Owner>;
    fn mode(&self, owner: Self::Owner) -> u32;
    fn cached(&self, controller: Self::Controller, slot: u32) -> Option<Self::Record>;
    fn key(&self, record: Self::Record) -> u32;
    fn bypass(&self, record: Self::Record) -> bool;
    fn records(&self, controller: Self::Controller) -> u32;
    fn load_fence(&mut self);
    fn record(&self, controller: Self::Controller, index: u32) -> Self::Record;
    fn irql(&self) -> u8;
    fn own_parent(&self, record: Self::Record) -> bool;
    fn assigned(&self, record: Self::Record) -> u32;
    fn profile(&self, record: Self::Record) -> Option<Self::Profile>;
    fn matches(&mut self, profile: Self::Profile, test: Test) -> bool;
    fn requested(&self, record: Self::Record) -> bool;
    fn assign(&mut self, record: Self::Record) -> u32;
    fn manager(&self, controller: Self::Controller) -> Option<Self::Manager>;
    fn history(&self, manager: Self::Manager) -> Option<Self::History>;
    fn touch(&mut self, history: Self::History, id: u32);
    fn target_state(&self, record: Self::Record) -> u32;
}

fn selected<T: Table>(p: &mut T) -> T::Controller {
    let enabled = p.global_enabled();
    let mut owner = p.parent(p.current());
    if enabled && p.owner_count() > 1 {
        if let Some(global) = p.global() {
            if global != owner && p.mode(global) == 1 {
                owner = global;
            }
        }
    }
    p.controller(owner)
}

fn prepare<T: Table>(p: &mut T, c: T::Controller, record: T::Record) {
    if p.irql() >= 2 || p.own_parent(record) || p.assigned(record) != 0 {
        return;
    }
    let eligible = p.profile(record).is_some_and(|profile| {
        p.matches(profile, Test::First)
            && p.profile(record)
                .is_some_and(|next| p.matches(next, Test::Second))
    });
    if !eligible && !p.requested(record) {
        return;
    }
    let _ = p.assign(record);
    if let Some(history) = p.manager(c).and_then(|m| p.history(m)) {
        p.touch(history, p.assigned(record));
    }
}

pub fn find<T: Table>(p: &mut T, id: u32) -> Option<T::Record> {
    let c = selected(p);
    for i in 0..8 {
        if let Some(r) = p.cached(c, i) {
            if p.key(r) == id {
                if !p.bypass(r) {
                    return Some(r);
                }
                break;
            }
        }
    }
    let n = p.records(c);
    if n == 0 {
        return None;
    }
    p.load_fence();
    for i in 0..n {
        let r = p.record(c, i);
        if p.key(r) == id {
            prepare(p, c, r);
            return Some(r);
        }
    }
    None
}

impl<T: Table> Lookup for T {
    fn target(&mut self, id: u32) -> Option<Target> {
        let record = find(self, id)?;
        let state = self.target_state(record);
        // D970A0 does not read an assigned ID for an inactive target.
        let id = if state == 0 { 0 } else { self.assigned(record) };
        Some(Target { state, id })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Device {
        reject: bool,
        level: u8,
        count: u32,
        fences: u32,
        calls: u32,
        profiles: u32,
        updated: Option<u32>,
        selected: bool,
        result: u32,
    }

    impl Controllers for Device {
        type Owner = bool;
        type Controller = bool;
        fn current(&self) -> bool {
            false
        }
        fn parent(&self, c: bool) -> bool {
            c
        }
        fn controller(&mut self, a: bool) -> bool {
            self.selected = a;
            a
        }
    }

    impl Table for Device {
        type Record = u32;
        type Manager = ();
        type History = ();
        type Profile = u32;
        fn global_enabled(&self) -> bool {
            true
        }
        fn owner_count(&self) -> u32 {
            2
        }
        fn global(&self) -> Option<bool> {
            Some(true)
        }
        fn mode(&self, a: bool) -> u32 {
            u32::from(a)
        }
        fn cached(&self, c: bool, i: u32) -> Option<u32> {
            assert!(c && i <= 2);
            [None, Some(1), Some(2)][i as usize]
        }
        fn key(&self, _: u32) -> u32 {
            7
        }
        fn bypass(&self, r: u32) -> bool {
            assert_eq!(r, 1);
            self.reject
        }
        fn records(&self, c: bool) -> u32 {
            assert!(c);
            self.count
        }
        fn load_fence(&mut self) {
            self.fences += 1;
        }
        fn record(&self, c: bool, i: u32) -> u32 {
            assert!(c);
            assert_eq!(i, 0);
            1
        }
        fn irql(&self) -> u8 {
            self.level
        }
        fn own_parent(&self, _: u32) -> bool {
            assert!(self.level < 2);
            false
        }
        fn assigned(&self, _: u32) -> u32 {
            if self.calls == 0 {
                0
            } else {
                self.result
            }
        }
        fn profile(&self, _: u32) -> Option<u32> {
            Some(self.profiles)
        }
        fn matches(&mut self, p: u32, k: Test) -> bool {
            assert_eq!(p, u32::from(k == Test::Second));
            self.profiles += 1;
            true
        }
        fn requested(&self, _: u32) -> bool {
            panic!()
        }
        fn assign(&mut self, r: u32) -> u32 {
            assert_eq!(r, 1);
            self.calls += 1;
            0x8000_0000
        }
        fn manager(&self, c: bool) -> Option<()> {
            assert!(c && self.calls == 1);
            Some(())
        }
        fn history(&self, _: ()) -> Option<()> {
            Some(())
        }
        fn touch(&mut self, _: (), id: u32) {
            self.updated = Some(id)
        }
        fn target_state(&self, r: u32) -> u32 {
            r
        }
    }

    #[test]
    fn cache_hit_never_assigns() {
        let mut d = Device::default();
        assert_eq!(d.target(7), Some(Target { state: 1, id: 0 }));
        assert!(d.selected);
        assert_eq!((d.fences, d.calls, d.updated), (0, 0, None));
    }

    #[test]
    fn rejected_hit_skips_later_cache_slots_and_empty_table() {
        let mut d = Device {
            reject: true,
            ..Device::default()
        };
        assert_eq!(d.target(7), None);
        assert_eq!((d.fences, d.calls), (0, 0));
    }

    #[test]
    fn full_table_can_return_rejected_record_at_dispatch_level() {
        let mut d = Device {
            reject: true,
            level: 2,
            count: 1,
            ..Device::default()
        };
        assert_eq!(d.target(7), Some(Target { state: 1, id: 0 }));
        assert_eq!((d.fences, d.calls, d.updated), (1, 0, None));
    }

    #[test]
    fn failure_still_reloads_manager_and_assigned_value() {
        for result in [0, 91] {
            let mut d = Device {
                reject: true,
                level: 1,
                count: 2,
                result,
                ..Device::default()
            };
            assert_eq!(
                d.target(7),
                Some(Target {
                    state: 1,
                    id: result
                })
            );
            assert_eq!(
                (d.fences, d.profiles, d.calls, d.updated),
                (1, 2, 1, Some(result))
            );
        }
    }
}
