use super::*;
use crate::{rmapi::memory::control::Event, settings::Runlist};
use nv_win_abi::NvStatus;

struct Owner(Slot);
type Table<'a> = Matrix<'a, Owner>;

#[derive(Default)]
struct Adapter {
    objects: [cleanup::Objects; 4],
    reaper: Reaper,
    flags: [Fields; 4],
    constructed: usize,
    pending: Option<Slot>,
    failure: Option<Slot>,
    reuse: bool,
    private: bool,
    selector: selector::Context,
    selector_flags: Option<u32>,
    last_fault: u32,
    last_report: u32,
    change_permission: bool,
    mutex: bool,
    locked: Option<usize>,
    destroyed: usize,
    stops: usize,
    count: usize,
    sequence: u32,
    policy_checks: usize,
    applied: Option<(Slot, u32)>,
    queries: u64,
    releases: u32,
    events: u64,
    references: core::sync::atomic::AtomicU32,
}

fn index(slot: Slot) -> usize {
    2 * slot.node + slot.member
}

impl Setup for Adapter {
    fn graphics_flags(&mut self) -> u32 {
        self.policy_checks += 1;
        1 << 19
    }
    fn adapter_flags(&self) -> u32 {
        0
    }
    fn state(&self) -> (u8, u8) {
        (u8::from(self.reuse), 0)
    }
    fn diagnostic(&mut self) {}
    fn control(&mut self, _: Event<'_>) -> NvStatus {
        panic!()
    }
    fn report(&mut self, _: u32, _: u32) {
        panic!()
    }
}

impl Service for Adapter {
    type Handle = Owner;
    fn nodes(&mut self) -> usize {
        2
    }
    fn members(&self) -> usize {
        2
    }
    fn filtered(&self) -> bool {
        true
    }
    fn descriptor(&mut self, node: usize) -> Descriptor {
        Descriptor {
            role: if node == 0 { 0x1d } else { 0xb },
            flags: self.selector_flags.unwrap_or(8),
        }
    }
    fn base(&self) -> u32 {
        0
    }
    fn fault(&mut self, _: u32, r: u32) {
        if self.selector_flags.is_some() {
            self.last_fault = r;
        } else {
            assert_eq!(r, 0x1b630000);
        }
    }
    fn construct(&mut self, s: Slot, a: Allocation) -> Option<Owner> {
        assert_eq!(a.bytes, 0xa80);
        self.flags[index(s)] = Fields {
            flags: 32,
            flags_360: 0,
            group_index: 0xffff,
            ..Default::default()
        };
        self.constructed += 1;
        Some(Owner(s))
    }
    fn fields(&mut self, h: &Owner) -> &mut Fields {
        &mut self.flags[index(h.0)]
    }
    fn prepare(&mut self, m: &Table, h: &Owner, seed: u32) -> bool {
        assert_eq!(m.get(h.0).is_some(), self.reuse);
        assert_eq!(seed, 0xff020000);
        assert_eq!(self.fields(h).group_index, 0);
        assert_eq!(self.fields(h).flags_360 & 1, 1);
        true
    }
    fn activate(&mut self, _: &Table, h: &Owner) -> bool {
        use crate::rmapi::memory::{aliases::buffer::Membership, Policy};
        let flags = self.descriptor(h.0.node).flags;
        let policy = Policy {
            capabilities: 0,
            global_enabled: false,
            adapter_enabled: false,
        };
        let members = [Membership::default(); 2];
        let decision = self
            .fields(h)
            .activation(policy, &members, flags, 13)
            .unwrap();
        if decision.bypass {
            return true;
        }
        self.fields(h).flags_360 |= 16;
        self.count += 1;
        Some(h.0) != self.failure
    }
    fn dispatch(&mut self, h: &Owner, mode: u32) {
        assert_eq!(mode, 6);
        self.sequence = self.sequence * 10 + 1 + index(h.0) as u32;
    }
    fn wait(&mut self) {
        assert!(self.locked.is_none() && !self.mutex);
        self.mutex = true;
    }
    fn current(&self, h: &Owner) -> bool {
        assert!(self.mutex);
        self.pending == Some(h.0)
    }
    fn clear_current(&mut self) {
        assert!(self.mutex);
        self.pending = None;
    }
    fn release(&mut self) {
        assert!(self.mutex);
        self.mutex = false;
    }
    fn acquire_node(&mut self, node: usize) -> u8 {
        assert!(!self.mutex && self.locked.replace(node).is_none());
        1
    }
    fn decrement_active(&mut self) {
        assert!(self.locked.is_some());
        self.count -= 1;
    }
    fn release_node(&mut self, n: usize, old: u8) {
        assert_eq!((self.locked.take(), old), (Some(n), 1));
    }
    fn stop(&mut self, m: &Table, h: &Owner) {
        assert!(self.locked.is_none() && !self.mutex);
        assert_eq!(
            m.get(h.0).is_some(),
            if self.private {
                self.reuse
            } else {
                self.failure != Some(h.0)
            }
        );
        assert_eq!(self.fields(h).flags & 2, 0);
        self.stops += 1;
    }
    fn cleanup(
        &mut self,
        _: &Table,
        h: &Owner,
    ) -> (&mut cleanup::Objects, &mut dyn cleanup::Provider) {
        assert!(!self.mutex && self.locked.is_none());
        (&mut self.objects[index(h.0)], &mut self.reaper)
    }
    fn destroy(&mut self, m: &Table, h: Owner) {
        assert_eq!(m.get(h.0).is_some(), self.private && self.reuse);
        self.destroyed += 1;
        if self.change_permission {
            self.selector.flags_2d0 ^= 2;
        }
    }
}

fn exercise(reuse: bool) {
    let mut rows = [const { [const { None }; MEMBERS] }; 2];
    let mut m = Matrix::new(&mut rows);
    let mut p = Adapter::default();
    let policy = Policy::new(Runlist {
        enabled: 1,
        limit_ms: 5,
    });
    let slot = Slot { node: 1, member: 0 };
    if reuse {
        m.initialize(&mut p, &policy, &[], &[]).unwrap();
        m.initialize(&mut p, &policy, &[], &[]).unwrap();
        assert_eq!(p.constructed, 4);
        assert_eq!(p.flags[2].flags, 0x1063);
        m.dispatch(&mut p);
        assert_eq!(p.sequence, 1324);
        p.reuse = true;
        m.shutdown(&mut p);
        assert_eq!((p.count, p.destroyed, p.stops), (0, 0, 4));
        assert!(m.get(slot).is_some());
    }
    let checks = p.policy_checks;
    p.pending = Some(slot);
    p.failure = Some(slot);
    assert_eq!(
        m.initialize(&mut p, &policy, &[], &[]),
        Err(Failure::Initialization(slot))
    );
    assert_eq!(p.policy_checks, checks);
    assert_eq!((p.pending, p.destroyed, p.count), (None, 1, 2));
    assert!(m.get(slot).is_none());
    assert!(m.get(Slot { node: 0, member: 1 }).is_some());
    p.reuse = false;
    m.shutdown(&mut p);
    m.shutdown(&mut p);
    assert_eq!((p.count, p.destroyed), (0, p.constructed));
}

#[test]
fn fresh_failure_preserves_prior_children() {
    exercise(false);
}
#[test]
fn retained_failure_unpublishes_before_detach_and_skips_policy() {
    exercise(true);
}

impl context::Factory for Adapter {
    fn member(&mut self) -> usize {
        0
    }
    fn construct_owned(&mut self, slot: Slot, a: Allocation) -> Option<Owner> {
        self.private = true;
        self.construct(slot, a)
    }
    fn factory_report(&mut self, c: u32, r: u32) {
        if c == 0x385f67b4 {
            assert_eq!(self.selector.flags_234 & 8, 0);
            self.last_report = r;
        } else {
            assert_eq!((c, r), (0x38972b52, 0x1bfe0000));
        }
    }
}

#[test]
fn private_client_selection_activation_and_withdrawal() {
    use crate::mmu::activation::Handles;
    let slot = Slot { node: 0, member: 0 };
    for fail in [false, true] {
        let mut p = Adapter {
            failure: fail.then_some(slot),
            ..Default::default()
        };
        let mut rows = [const { [const { None }; MEMBERS] }; 2];
        let m = Matrix::new(&mut rows);
        let request = context::Request {
            node: 0,
            context_node: 0,
            kind: 0,
            flags_234: 8,
            requested: 99,
            suppress_descriptor: false,
            force_group: false,
        };
        let out = request.create(
            &m,
            &mut p,
            &[Handles {
                client: 111,
                ..Default::default()
            }],
        );
        assert!(m.get(slot).is_none());
        if fail {
            assert!(matches!(out, Err(context::Error::Initialization)));
        } else {
            let o = out.unwrap();
            let f = p.fields(o.handle());
            assert_eq!(
                (f.flags, f.group_index, f.client, f.requested),
                (0x1826, 0, 111, 99)
            );
            o.retire(&m, &mut p);
        }
        assert_eq!((p.destroyed, p.stops, p.count), (1, 1, 0));
    }
}

impl selector::Selector for Adapter {
    fn context(&mut self) -> &mut selector::Context {
        &mut self.selector
    }
}

#[test]
fn cached_selection_precedes_mandatory_factory_and_preserves_the_slot() {
    use selector::{Choice, Error};
    let slot = Slot { node: 0, member: 0 };
    let mut rows = [const { [const { None }; MEMBERS] }; 2];
    rows[0][0] = Some(Owner(slot));
    let m = Matrix::new(&mut rows);
    let mut p = Adapter {
        selector_flags: Some(0x41),
        ..Default::default()
    };
    p.selector.flags_234 = 0x108;
    assert!(matches!(
        m.select(&mut p, &[], false, false),
        Err(Error::Unavailable(0x6bf0000))
    ));
    assert_eq!(p.selector.flags_234, 0x108);
    p.selector.flags_2d0 = 2;
    let selected = m.select(&mut p, &[], false, false).unwrap();
    assert!(core::ptr::eq(selected.handle(), m.get(slot).unwrap()));
    assert!(matches!(selected, Choice::Cached { fallback: None, .. }));
    assert_eq!((p.selector.flags_234, p.last_report), (0x100, 0x6b90000));
    p.selector_flags = Some(0x40);
    assert!(matches!(
        m.select(&mut p, &[], false, false),
        Err(Error::Unavailable(0x6d20000))
    ));
    assert_eq!((p.constructed, p.destroyed), (0, 0));
}

#[test]
fn failed_factory_rechecks_fallback_after_destruction() {
    use crate::mmu::activation::Handles;
    use selector::{Choice, Error};
    let slot = Slot { node: 0, member: 0 };
    for populated in [true, false] {
        let mut rows = [const { [const { None }; MEMBERS] }; 2];
        if populated {
            rows[0][0] = Some(Owner(slot));
        }
        let m = Matrix::new(&mut rows);
        let mut p = Adapter {
            selector_flags: Some(0x1020e),
            failure: Some(slot),
            change_permission: true,
            reuse: populated,
            ..Default::default()
        };
        p.selector.flags_234 = 8;
        let selected = m.select(
            &mut p,
            &[Handles {
                client: 111,
                ..Default::default()
            }],
            false,
            false,
        );
        if populated {
            assert!(matches!(
                selected,
                Ok(Choice::Cached {
                    fallback: Some(context::Error::Initialization),
                    ..
                })
            ));
        } else {
            assert!(matches!(
                selected,
                Err(Error::Empty(Some(context::Error::Initialization)))
            ));
        }
        assert_eq!(
            (p.stops, p.destroyed, p.selector.flags_234, p.last_report),
            (1, 1, 0, 0x6fb0000)
        );
        assert_eq!(m.get(slot).is_some(), populated);
    }
}

impl primary::Provider for Adapter {
    fn token(&mut self) -> u64 {
        17
    }
    fn report_missing(
        &mut self,
        slot: &mut primary::Primary<'_, Owner>,
        code: u32,
        level: u32,
        status: u32,
        token: u64,
    ) {
        assert!(slot.current.is_none());
        assert_eq!(
            (code, level, status, token),
            (0x2000080f, 1, 0xc000000d, 17)
        );
        self.last_report = code;
    }
    fn owner_context(&mut self) -> Option<u64> {
        self.queries += 1;
        Some(self.queries)
    }
    fn suppress(&mut self, owner: u64) -> bool {
        assert_eq!(owner, 2);
        true
    }
    fn review(&mut self) {
        self.policy_checks += 1;
    }
    fn dispatch_primary(&mut self, slot: &mut primary::Primary<'_, Owner>) {
        static REPLACEMENT: Owner = Owner(Slot { node: 1, member: 1 });
        let old = slot.current.replace(primary::Source::Member(&REPLACEMENT));
        assert!(matches!(
            old,
            Some(primary::Source::Selected(selector::Choice::Cached { .. }))
        ));
        self.sequence += 1;
    }
    fn extra(&self) -> u32 {
        77
    }
    fn apply(&mut self, h: &Owner, value: u32) {
        self.applied = Some((h.0, value));
    }
}

#[test]
fn primary_reloads_identity_after_dispatch_and_direct_borrow_skips_it() {
    let s = Slot { node: 0, member: 0 };
    let mut rows = [const { [const { None }; MEMBERS] }; 2];
    rows[0][0] = Some(Owner(s));
    let m = Matrix::new(&mut rows);
    let mut first = [const { None }; MEMBERS];
    first[0] = Some(Owner(s));
    let second = [const { None }; MEMBERS];
    let tables = || primary::Tables {
        first: &first,
        second: &second,
        version: 0x2100,
        alternate: false,
    };
    let mut p = Adapter {
        selector_flags: Some(1),
        ..Default::default()
    };
    p.selector.flags_2d0 = 2;
    let mut slot = primary::Primary { current: None };
    let result = slot.publish(&m, &mut p, &[], tables());
    assert!(result.error.is_none() && result.displaced.is_none());
    assert_eq!(p.applied.take(), Some((Slot { node: 1, member: 1 }, 77)));
    p.selector.flags_2d0 = 4;
    let result = slot.publish(&m, &mut p, &[], tables());
    assert_eq!(result.displaced.unwrap().handle().0.node, 1);
    assert_eq!(slot.current.as_ref().unwrap().handle().0, s);
    assert_eq!((p.sequence, p.applied), (1, None));
}

#[test]
fn primary_defers_dispatch_and_unpublishes_before_reporting_failure() {
    let s = Slot { node: 0, member: 0 };
    let mut rows = [const { [const { None }; MEMBERS] }; 2];
    rows[0][0] = Some(Owner(s));
    let m = Matrix::new(&mut rows);
    let empty = [const { None }; MEMBERS];
    let tables = || primary::Tables {
        first: &empty,
        second: &empty,
        version: 0,
        alternate: false,
    };
    let mut p = Adapter {
        selector_flags: Some(1),
        ..Default::default()
    };
    p.flags[0].flags = 0x1826 | 0x80;
    p.selector.flags_2d0 = 2;
    let mut slot = primary::Primary { current: None };
    let result = slot.publish(&m, &mut p, &[], tables());
    assert!(result.error.is_none());
    assert_eq!(p.flags[0].flags, 0x18b6);
    assert_eq!(p.applied, Some((s, 77)));
    p.selector.node = 1;
    let result = slot.publish(&m, &mut p, &[], tables());
    assert!(result.error.is_some() && result.displaced.is_some());
    assert!(slot.current.is_none());
    assert_eq!(
        (p.queries, p.last_report, p.policy_checks, p.sequence),
        (2, 0x2000080f, 0, 0)
    );
}

#[test]
fn membership_order_duplicate_diagnostic_and_last_departure() {
    use core::sync::atomic::{AtomicU32, Ordering};
    use membership::{Change, Link, Members};
    let mut links: [Link; 4] = core::array::from_fn(Link::detached);
    let count = AtomicU32::new(0);
    let mut errors = 0;
    let mut diag = || errors += 1;
    let mut list = Members {
        head: 0,
        node: 1,
        links: &mut links,
        count: &count,
    };
    for node in [2, 3, 1] {
        list.node = node;
        assert_eq!(list.insert(&mut diag), Ok(Change::Changed));
    }
    list.node = 3;
    assert_eq!(list.insert(&mut diag), Ok(Change::Unchanged));
    assert_eq!(list.remove(&mut diag), Ok(Change::Changed));
    assert_eq!(list.remove(&mut diag), Ok(Change::Unchanged));
    assert_eq!(
        list.links[0],
        Link {
            next: 2,
            previous: 1
        }
    );
    assert_eq!(list.links[2].next, 1);
    assert_eq!(list.links[1].previous, 2);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    for node in [2, 1] {
        list.node = node;
        list.remove(&mut diag).unwrap();
    }
    assert_eq!(errors, 2);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(links, core::array::from_fn(Link::detached));
}

#[test]
fn inconsistent_neighbors_leave_both_links_and_count_intact() {
    use core::sync::atomic::{AtomicU32, Ordering};
    use membership::{Error, Link, Members};
    let mut links = [Link::detached(0), Link::detached(0)];
    let original = links;
    let count = AtomicU32::new(1);
    let mut list = Members {
        head: 0,
        node: 1,
        links: &mut links,
        count: &count,
    };
    assert_eq!(list.remove(&mut || panic!()), Err(Error::Inconsistent));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(links, original);
}

impl membership::Registry for Adapter {
    fn channel_node(&self, h: &Owner) -> u16 {
        h.0.node as u16
    }
    fn with_members<T>(
        &mut self,
        _: &Owner,
        f: impl FnOnce(membership::Members<'_>, &mut dyn FnMut()) -> T,
    ) -> T {
        use membership::{Link, Members};
        let mut links = if self.references.load(core::sync::atomic::Ordering::SeqCst) == 0 {
            [Link::detached(0), Link::detached(1)]
        } else {
            [Link::detached(1), Link::detached(0)]
        };
        f(
            Members {
                links: &mut links,
                head: 0,
                node: 1,
                count: &self.references,
            },
            &mut || panic!(),
        )
    }
}
impl retirement::Retirement for Adapter {
    type Endpoint = u8;
    type Object = u8;
    fn embedded(&mut self) {
        self.events = 1;
    }
    fn descriptors(&mut self) {
        self.events = self.events * 10 + 2;
    }
    fn device(&mut self) -> u8 {
        2
    }
    fn service(&mut self, device: u8) -> u8 {
        assert_eq!(device, 2);
        3
    }
    fn unregister(&mut self, s: u8) {
        assert_eq!(s, 3);
        self.events = self.events * 10 + 3;
    }
    fn attached(&mut self) -> bool {
        false
    }
    fn owner_service(&mut self) -> u8 {
        4
    }
    fn observer(&mut self, _: u8) -> Option<u8> {
        None
    }
    fn notify(&mut self, _: u8) {
        panic!()
    }
    fn listener(&mut self, _: u8) -> Option<u8> {
        None
    }
    fn disconnect(&mut self, _: u8) {
        panic!()
    }
    fn members_now(&self, h: &Owner) -> u32 {
        if h.0.node == 0 {
            self.references.load(core::sync::atomic::Ordering::SeqCst)
        } else {
            0
        }
    }
    fn report_secondary(&mut self, _: u32, _: u32, _: &Owner) {
        panic!()
    }
    fn delete(&mut self, obj: u8) {
        self.events = self.events * 10 + u64::from(obj);
    }
    fn clear(&mut self, slot: retirement::Slot) {
        use retirement::Slot::*;
        self.events = self.events * 10
            + match slot {
                Secondary => {
                    assert_eq!(self.destroyed, 1);
                    4
                }
                Primary => {
                    self.releases += 1;
                    5
                }
                First => 7,
                Last => 9,
            };
    }
}

#[test]
fn last_context_retires_secondary_before_primary_and_clears_objects_after_deletion() {
    use crate::mmu::activation::Handles;
    use core::sync::atomic::Ordering;
    for count in [1, 2] {
        let mut p = Adapter {
            selector_flags: Some(8),
            ..Default::default()
        };
        p.references.store(count, Ordering::SeqCst);
        let mut rows = [const { [const { None }; MEMBERS] }; 2];
        let m = Matrix::new(&mut rows);
        p.selector.flags_234 = 8;
        let clients = [Handles {
            client: 111,
            ..Default::default()
        }];
        let primary = m.select(&mut p, &clients, false, false).unwrap();
        p.selector.node = 1;
        let secondary = m.select(&mut p, &clients, false, true).unwrap();
        p.selector.node = 0;
        let mut x = retirement::Context {
            primary: primary::Primary {
                current: Some(primary::Source::Selected(primary)),
            },
            secondary: Some(secondary),
            first: Some(6),
            last: Some(8),
        };
        let retained = x.retire(&m, &mut p).unwrap();
        assert_eq!(p.references.load(Ordering::SeqCst), count - 1);
        assert!(x.primary.current.is_none() && x.first.is_none() && x.last.is_none());
        assert_eq!(p.releases, 1);
        if count == 1 {
            assert!(x.secondary.is_none() && retained.primary.is_none());
            assert_eq!((p.events, p.destroyed, p.count), (123456789, 2, 0));
        } else {
            assert!(x.secondary.is_some() && retained.primary.is_some());
            assert_eq!((p.events, p.destroyed, p.count), (12356789, 0, 2));
        }
    }
}

use crate::scheduler::schedule::{Dispatch, Group, GroupOutcome, Observer};
impl Observer for Adapter {
    fn diagnostic(&mut self) {
        self.policy_checks += 1;
    }
    fn report(&mut self, _: u32, _: u32, _: Option<u32>) {
        panic!()
    }
    fn request(&mut self, h: u32, c: u32, v: &mut [u8]) -> Dispatch {
        assert_eq!((h, c), (11, 0xa06c0103));
        self.events = self.events * 10000 + u64::from_le_bytes(v.try_into().unwrap());
        Dispatch::Returned(NvStatus::NOT_SUPPORTED)
    }
}
impl admission::Admission for Adapter {
    type Device = u8;
    type Manager = u8;
    type Object = u8;
    fn adapter(&mut self) -> u8 {
        2
    }
    fn policy(&self, _: u8) -> admission::Policy {
        admission::Policy {
            entry: 1,
            mask: 1,
            ..Default::default()
        }
    }
    fn role(&mut self, _: u8, _: u32) -> u32 {
        0x18
    }
    fn manager(&mut self, _: u8) -> Option<u8> {
        Some(3)
    }
    fn eligible(&mut self, m: u8, index: u32, flags: u32) -> bool {
        assert_eq!((m, index, flags), (3, u32::MAX, 0));
        true
    }
    fn register(&mut self, m: u8) -> bool {
        assert_eq!(m, 3);
        !self.change_permission
    }
    fn with_group<R>(&mut self, f: impl FnOnce(Group, &mut dyn Observer) -> R) -> Option<R> {
        Some(f(
            Group {
                handle: 11,
                index: 0,
            },
            self,
        ))
    }
    fn first_object(&mut self, allocation: Allocation) -> Option<u8> {
        assert_eq!(
            (allocation.bytes, allocation.flags, allocation.tag),
            (16, 0x200, 0x4942764e)
        );
        self.failure.is_none().then_some(6)
    }
    fn last_object(&mut self, first: &u8) -> Option<u8> {
        assert_eq!(*first, 6);
        self.queries += 1;
        None
    }
    fn missing_primary(&mut self, _: u8, _: u64, _: u32, _: u32, _: u32, _: u32) {
        panic!()
    }
    fn initialize_process(&mut self) -> bool {
        panic!()
    }
    fn initialize_owner(&mut self) -> bool {
        panic!()
    }
}

#[test]
fn linked_context_and_first_object_survive_late_registration_failure() {
    use core::sync::atomic::Ordering;
    for kind in [0, 1] {
        for fail in [true, false] {
            let s = Slot { node: 0, member: 0 };
            let mut rows = [const { [const { None }; MEMBERS] }; 2];
            rows[0][0] = Some(Owner(s));
            let m = Matrix::new(&mut rows);
            let mut p = Adapter {
                selector_flags: Some(1),
                failure: fail.then_some(s),
                change_permission: kind == 0,
                ..Default::default()
            };
            p.flags[0].flags = 1;
            p.selector.flags_2d0 = 3;
            p.selector.kind = kind;
            let mut x = retirement::Context {
                primary: primary::Primary { current: None },
                secondary: None,
                first: None,
                last: None,
            };
            let empty = [const { None }; MEMBERS];
            let out = x.admit(
                &m,
                &mut p,
                &[],
                primary::Tables {
                    first: &empty,
                    second: &empty,
                    version: 0,
                    alternate: false,
                },
                admission::Input {
                    flags_18: 1,
                    ..Default::default()
                },
            );
            assert!(x.primary.current.is_some());
            assert_eq!(p.references.load(Ordering::SeqCst), 1);
            assert!(x.last.is_none());
            if fail {
                assert_eq!(out.result, Err(admission::Error::Allocation));
                assert!(x.first.is_none());
                assert_eq!(p.last_fault, 0xb60000);
            } else if kind == 0 {
                assert_eq!(out.result, Err(admission::Error::Registration));
                assert_eq!(x.first, Some(6));
                assert_eq!(p.events, 40_000_125);
                let rejected = Some(GroupOutcome::Requested(Dispatch::Returned(
                    NvStatus::NOT_SUPPORTED,
                )));
                assert_eq!(
                    (out.effects.initial, out.effects.policy),
                    (rejected, rejected)
                );
            } else {
                assert_eq!(out.result, Ok(()));
                assert_eq!((p.queries, p.events), (1, 0));
            }
            let retained = x.retire(&m, &mut p).unwrap();
            assert!(retained.primary.is_some());
            assert_eq!(p.references.load(Ordering::SeqCst), 0);
        }
    }
}

use cleanup::{Association, Event as FreeEvent, Objects};
use membership::Link;

#[derive(Default)]
struct Reaper {
    order: u32,
    linked: bool,
    locked: bool,
    links: Option<[Link; 2]>,
    calls: usize,
    pending: [u32; 3],
    packets: [[u32; 3]; 12],
    diagnostics: usize,
    retained: bool,
}
impl cleanup::Selection for Reaper {
    fn configured(&self) -> bool {
        true
    }
    fn suppress_child(&self) -> bool {
        false
    }
}
impl cleanup::Dispatch for Reaper {
    fn adapter(&self) -> Option<(u32, u8)> {
        self.retained.then_some((4, 2))
    }
    fn observe(&mut self, _: &Objects, e: FreeEvent<'_>) {
        match e {
            FreeEvent::Trace { id: 0x105, packet } => {
                self.pending = core::array::from_fn(|i| {
                    u32::from_le_bytes(packet[i * 4..i * 4 + 4].try_into().unwrap())
                });
                assert_eq!(&packet[12..], &0x56u32.to_le_bytes());
            }
            FreeEvent::Diagnostic => self.diagnostics += 1,
            _ => {}
        }
    }
    fn release(&mut self, o: &mut Objects, client: u32, object: u32, c: [u8; 40]) -> NvStatus {
        assert!(!self.locked && !self.linked);
        assert_eq!((client, object), (self.pending[0], self.pending[2]));
        assert_eq!(&c[..8], &[2, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&c[8..16], &o.backing.to_le_bytes());
        self.packets[self.calls] = self.pending;
        self.calls += 1;
        if self.calls == 1 {
            NvStatus::NOT_SUPPORTED
        } else {
            NvStatus::OK
        }
    }
}
impl cleanup::Provider for Reaper {
    fn binding(&mut self) -> usize {
        self.linked as usize
    }
    fn role(&mut self) -> u32 {
        1
    }
    fn wait(&mut self, k: usize) -> Association<'_> {
        assert_eq!(k, 1);
        self.locked = true;
        Association::new(self.links.as_mut().unwrap(), 0, 1).unwrap()
    }
    fn unlock(&mut self) {
        assert!(self.locked);
        self.locked = false;
        assert_eq!(self.links.unwrap(), [Link::detached(0), Link::detached(1)]);
    }
    fn reference(&mut self, k: usize) {
        assert_eq!(k, 1);
        self.order = self.order * 10 + 1;
    }
    fn dereference(&mut self, k: usize) {
        assert_eq!(k, 1);
        assert!(!self.locked && self.linked);
        self.order = self.order * 10 + 2;
    }
    fn store(&mut self, k: usize) {
        assert!(!self.locked);
        self.order = self.order * 10 + 3;
        self.linked = k != 0;
    }
}

#[test]
fn stop_retires_both_handles_and_ancestors_after_a_failed_free() {
    use crate::mmu::activation::Handles;
    let mut rows = [const { [const { None }; MEMBERS] }; 2];
    let m = Matrix::new(&mut rows);
    let mut p = Adapter {
        private: true,
        ..Default::default()
    };
    p.reaper.linked = true;
    p.reaper.links = Some([Link::detached(1), Link::detached(0)]);
    let o = &mut p.objects[0];
    o.set_counts(2, 1).unwrap();
    assert!(o.set_counts(1, 9).is_err());
    o.client_child = 9;
    o.device_child = 8;
    o.backing = 0x1_0000_0020;
    o.rows[0] = Handles {
        client: 1,
        device: 2,
        subdevice: 3,
    };
    o.rows[1] = Handles {
        client: 4,
        device: 5,
        subdevice: 6,
    };
    o.extra = 7;
    m.detach(&mut p, 0, &Owner(Slot { node: 0, member: 0 }));
    let o = &p.objects[0];
    assert_eq!(
        (o.client_child, o.device_child, o.backing, o.extra),
        (0, 0, 0, 0)
    );
    assert_eq!(o.rows[0], Handles::default());
    assert_eq!(o.rows[1].subdevice, 6);
    assert_eq!(p.reaper.diagnostics, 1);
    assert_eq!(
        &p.reaper.packets[..p.reaper.calls],
        &[
            [1, 1, 9],
            [4, 4, 9],
            [1, 2, 8],
            [4, 5, 8],
            [1, 3, 7],
            [1, 2, 3],
            [1, 1, 2],
            [4, 4, 5],
            [1, 1, 1],
            [4, 4, 4]
        ]
    );
}

#[test]
fn retained_client_survives_only_the_conditional_inner_release() {
    use crate::mmu::activation::Handles;
    let mut r = Reaper {
        retained: true,
        ..Default::default()
    };
    let mut o = Objects::default();
    o.set_counts(1, 1).unwrap();
    o.rows[0] = Handles {
        client: 10,
        device: 20,
        subdevice: 30,
    };
    o.markers = [5, 6];
    o.backing = 11;
    o.inherited = true;
    o.release_channel(&mut r, 0);
    o.inherited = false;
    o.release_channel(&mut r, 0xffff_fffe);
    assert_eq!(r.calls, 0);
    o.release_namespace(&mut r, true);
    assert_eq!(o.rows[0].client, 10);
    assert_eq!(o.backing, 11);
    assert_eq!(o.markers, [u32::MAX; 2]);
    assert_eq!(r.packets[0], [10, 0xff1f0000, 0xff1f0001]);
    assert_eq!(r.calls, 4);
    o.release_channel(&mut r, u32::MAX);
    assert_eq!((r.calls, o.rows[0].client, o.backing), (5, 0, 0));
}

#[test]
fn replacing_a_binding_with_itself_preserves_the_reference() {
    let mut p = Reaper::default();
    cleanup::replace(&mut p, 1);
    cleanup::replace(&mut p, 1);
    cleanup::replace(&mut p, 0);
    assert_eq!(p.order, 1312323);
    assert!(!p.linked);
}
