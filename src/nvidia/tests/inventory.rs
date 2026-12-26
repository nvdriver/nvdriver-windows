//! 621.01 GB202 child, class and engine order. Synthetic allocations only.
use nv_win_abi::NvStatus;
use nv_win_core::gpu::inventory::{
    requests, Binding, DisplayInputs, Filter, Inventory, Order, Pass, Storage, GPU, INACTIVE,
};
use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

#[derive(Default)]
struct Pool {
    allocations: Vec<usize>,
    freed: Rc<RefCell<Vec<usize>>>,
    fail: usize,
}
struct Block {
    data: Vec<u8>,
    index: usize,
    freed: Rc<RefCell<Vec<usize>>>,
}
impl AsRef<[u8]> for Block {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}
impl AsMut<[u8]> for Block {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        self.freed.borrow_mut().push(self.index)
    }
}
impl Storage for Pool {
    type Buffer = Block;
    fn allocate(&mut self, n: usize) -> Option<Block> {
        self.allocations.push(n);
        let index = self.allocations.len();
        if index == self.fail {
            return None;
        }
        Some(Block {
            data: vec![0; n],
            index,
            freed: self.freed.clone(),
        })
    }
}
fn initial() -> (Inventory<Block>, Pool) {
    let mut s = Inventory::default();
    let mut p = Pool::default();
    s.build_orders(&mut p).unwrap();
    s.build_active(&mut p).unwrap();
    (s, p)
}
#[test]
fn requests_are_distinct_from_phase_visits() {
    let mut eligible = BTreeSet::new();
    let mut slots = BTreeSet::new();
    for (pass, n, used) in [(Pass::Early, 11, 10), (Pass::Main, 187, 124)] {
        let r = requests(pass).collect::<Vec<_>>();
        assert_eq!(r.len(), n);
        assert_eq!(r.iter().filter(|r| r.eligible).count(), used);
        for request in r {
            assert!(slots.insert(request.slot));
            if request.eligible {
                assert!(eligible.insert(request.key))
            }
        }
    }
    assert_eq!(slots, (0..198).collect());
    let (s, _) = initial();
    let orders = [
        Order::Initialize,
        Order::Load,
        Order::Unload,
        Order::Destroy,
    ]
    .map(|o| s.order(o).collect::<Vec<_>>());
    let visited = orders[0].iter().copied().collect::<BTreeSet<_>>();
    assert_eq!(visited.len(), 120);
    assert!(visited.is_subset(&eligible));
    assert_eq!(eligible.difference(&visited).count(), 14);
    for (list, ix) in orders.iter().zip([40, 44, 75, 75]) {
        assert_eq!(list.len(), 120);
        assert_eq!(list[ix], 0x87fb9600);
        assert_eq!(list.iter().copied().collect::<BTreeSet<_>>(), visited);
    }
    let diff = |a: usize, b: usize| {
        orders[a]
            .iter()
            .zip(&orders[b])
            .filter(|(x, y)| x != y)
            .count()
    };
    assert_eq!(diff(0, 1), 35);
    assert_eq!(diff(2, 3), 22);
    assert_eq!(
        orders[2]
            .iter()
            .rev()
            .zip(&orders[1])
            .filter(|(x, y)| x != y)
            .count(),
        2
    );
}
#[test]
fn allocation_failures_keep_only_the_correct_generation() {
    for (fail, release) in [
        (1, &[][..]),
        (2, &[1]),
        (3, &[1, 2]),
        (4, &[1, 2, 3]),
        (5, &[1, 4, 2, 3]),
        (6, &[1, 4, 2, 3, 5]),
    ] {
        let mut s = Inventory::default();
        let mut p = Pool {
            fail,
            ..Default::default()
        };
        let result = s.build_orders(&mut p);
        assert_eq!(s.phase_count(), 120);
        if fail <= 5 {
            assert_eq!(result, Err(NvStatus(0x51)));
            assert_eq!(s.registered().len(), 0);
            assert_eq!(p.freed.borrow().as_slice(), release);
        } else {
            result.unwrap();
            assert_eq!(s.build_active(&mut p), Err(NvStatus(0x51)));
            assert_eq!(s.registered().len(), 193);
            assert!(p.freed.borrow().is_empty());
        }
        assert_eq!(s.active().len(), 0);
        assert_eq!(s.refresh_engines(), NvStatus(0x40));
        drop(s);
        assert_eq!(p.freed.borrow().as_slice(), release);
    }
    let (mut s, mut p) = initial();
    assert_eq!(p.allocations, [480, 480, 480, 480, 1544, 1512]);
    assert_eq!(s.active().len(), 189);
    s.allocate_engines(&mut p).unwrap();
    s.prepare_filter(&mut p, |buf| {
        buf[..4].copy_from_slice(b"906f");
        true
    });
    assert_eq!(&p.allocations[6..], &[228, 256, 8]);
    drop(s);
    assert_eq!(*p.freed.borrow(), [8, 1, 4, 2, 3, 5, 7, 6, 9]);
}
#[test]
fn conditional_display_membership_count_and_short_output() {
    for flags in 0u32..32 {
        for value in [None, Some(0), Some(1), Some(2)] {
            let (mut s, mut p) = initial();
            s.prepare_filter(&mut p, |_| false);
            let mut queries = 0;
            let inputs = DisplayInputs {
                has_22b8: flags & 2 != 0,
                child_1722: (flags & 4 != 0).then_some(flags & 8 != 0),
                flag_5d93: flags & 16 != 0,
                f80: flags & 1 != 0,
            };
            s.filter_display(inputs, || {
                queries += 1;
                value
            });
            let eligible = flags & 2 == 0 && flags & 12 != 4;
            let a083 = eligible && (flags & 16 != 0 || value == Some(1));
            assert_eq!(queries, usize::from(eligible && flags & 16 == 0));
            assert_eq!(s.contains(0xa083), a083);
            assert_eq!(s.contains(0xde), flags & 1 == 0);
            let mut n = 0;
            assert_eq!(s.enumerate(INACTIVE, &mut n, None), NvStatus::OK);
            assert_eq!(n, 140 + u32::from(a083) - (flags & 1));
            let mut out = [0xbaad; 200];
            n = 2;
            assert_eq!(
                s.enumerate(INACTIVE, &mut n, Some(&mut out)),
                NvStatus(0x3a)
            );
            assert_eq!(n, 2);
            assert_eq!(&out[..3], &[0x0f, 0x906f, 0xbaad]);
        }
    }
}

#[test]
fn suppression_keeps_raw_membership_and_caches_negative_results() {
    for failure in [0, 7, 8] {
        let (mut s, mut p) = initial();
        p.fail = failure;
        s.prepare_filter(&mut p, |buf| {
            let list = b"0xA083, 100000000,CE97;";
            buf[..list.len()].copy_from_slice(list);
            true
        });
        s.prepare_filter(&mut p, |_| panic!("retried a cached result"));
        let entries = s.suppressions().collect::<Vec<_>>();
        assert!(s.contains(0xa083));
        if failure == 0 {
            assert_eq!(entries, [0, 0xa083, 0, 0xce97, 0])
        } else {
            assert!(entries.is_empty())
        }
        for id in [0, 0xa083, 0xce97] {
            assert_eq!(s.classes(INACTIVE).any(|x| x == id), failure != 0);
        }
    }
}

#[test]
fn removals_update_the_cache_and_restore_the_correct_pairs() {
    let (mut s, mut p) = initial();
    s.allocate_engines(&mut p).unwrap();
    s.prepare_filter(&mut p, |_| false);
    assert_eq!(s.refresh_engines(), NvStatus::OK);
    assert_eq!(s.engine_ids().len(), 31);
    assert!(s.supports_engine(1, false));
    let owner = 0xd334df00;
    let pair = Binding {
        owner,
        class: 0xce97,
    };
    s.remove(Filter::Pair(pair));
    assert!(!s.cache_valid());
    assert!(!s.supports_engine(1, false));
    assert!(s.supports_engine(1, true));
    assert!(s.contains(pair.class));
    s.restore(Filter::Class(pair.class));
    assert!(!s.active().any(|r| r == pair));
    s.restore(Filter::Pair(pair));
    assert_eq!(
        s.active().filter(|r| r.class == pair.class).last(),
        Some(pair)
    );
    assert_eq!(s.active().len(), 189);
    s.remove(Filter::Class(pair.class));
    s.restore(Filter::Class(pair.class));
    assert_eq!(s.active().last(), Some(pair));
    s.remove(Filter::Owner(owner));
    assert_eq!(s.refresh_engines(), NvStatus::OK);
    assert!(!s.supports_engine(1, true));
    s.restore(Filter::Owner(owner));
    s.refresh_engines();
    assert!(s.supports_engine(1, false));
    assert!(s.classes(GPU).any(|x| x == 0xa083));
    s.restore(Filter::Owner(owner));
    assert!(s.cache_valid());
    s.remove(Filter::Class(0xdeadbeef));
    assert!(!s.cache_valid());
}
#[test]
fn load_and_full_removals_have_different_lifetimes() {
    let (mut s, mut p) = initial();
    s.allocate_engines(&mut p).unwrap();
    s.prepare_filter(&mut p, |_| false);
    let key = 0x793ceb00;
    s.disable_load(key);
    for o in [Order::Load, Order::Unload] {
        assert!(!s.order(o).any(|x| x == key))
    }
    for o in [Order::Initialize, Order::Destroy] {
        assert!(s.order(o).any(|x| x == key))
    }
    s.restore(Filter::Owner(key));
    s.refresh_engines();
    assert_eq!(s.disable(key, true, |k| k == key), NvStatus::OK);
    assert!(s.supports_engine(9, false));
    for o in [
        Order::Initialize,
        Order::Destroy,
        Order::Load,
        Order::Unload,
    ] {
        assert_eq!(s.order(o).filter(|&x| x == INACTIVE).count(), 1);
        assert!(!s.order(o).any(|x| x == key));
    }
    assert_eq!(
        s.disable(key, false, |_| panic!("unexpected predicate")),
        NvStatus::OK
    );
    assert!(!s.supports_engine(9, true));
}
