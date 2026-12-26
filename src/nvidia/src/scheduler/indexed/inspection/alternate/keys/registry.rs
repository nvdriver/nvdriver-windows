//! DF7510. The registry mutex protects traversal. The caller must
//! independently keep any returned adapter alive through its last use.

pub trait Locator {
    type Adapter: Copy;
    fn locate(&mut self, id: u32) -> Option<Self::Adapter>;
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum Link<A> {
    Missing,
    Head,
    Adapter(A),
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum Issue {
    MissingFirst,
    MissingLast,
    UnexpectedFirst,
    UnexpectedLast,
    SplitSingleton,
    CoincidentEnds(u32),
    Count { recorded: u32, walked: u32 },
}

impl Issue {
    pub const fn code(self) -> u32 {
        match self {
            Self::MissingFirst => 0x3ae2_0000,
            Self::MissingLast => 0x3ae8_0000,
            Self::UnexpectedFirst => 0x3af0_0000,
            Self::UnexpectedLast => 0x3af5_0000,
            Self::SplitSingleton => 0x3afd_0000,
            Self::CoincidentEnds(_) => 0x3b05_1000,
            Self::Count { .. } => 0x3b13_1100,
        }
    }
}

/// The owner must support an indefinite nonalertable kernel wait here.
/// The list is stable while held. Capacity is the actual backing limit,
/// independent of the recorded count under inspection.
pub trait Registry {
    type Adapter: Copy + Eq;
    fn wait(&mut self);
    fn release(&mut self);
    fn capacity(&self) -> u32;
    fn first(&self) -> Link<Self::Adapter>;
    fn last(&self) -> Link<Self::Adapter>;
    fn recorded(&self) -> u32;
    fn next(&self, a: Self::Adapter) -> Link<Self::Adapter>;
    fn kind(&self, a: Self::Adapter) -> u32;
    fn id(&self, a: Self::Adapter) -> u32;
    fn state(&self, a: Self::Adapter) -> u32;
    fn inconsistent(&mut self);
    fn report(&mut self, event: u32, issue: Issue);
}

fn reject(r: &mut impl Registry, issue: Issue) -> bool {
    r.inconsistent();
    for event in [0x4097_2b52, 0x3897_2b52] {
        let detail = match issue {
            Issue::CoincidentEnds(_) => Issue::CoincidentEnds(r.recorded()),
            Issue::Count { walked, .. } => Issue::Count {
                recorded: r.recorded(),
                walked,
            },
            _ => issue,
        };
        r.report(event, detail);
    }
    false
}

// DF8E70. A well formed empty list silently declines traversal. Only
// multiple entries require a forward count. This does not check backlinks.
fn populated(r: &mut impl Registry) -> bool {
    let first = r.first();
    if first == Link::Missing {
        return reject(r, Issue::MissingFirst);
    }
    let last = r.last();
    if last == Link::Missing {
        return reject(r, Issue::MissingLast);
    }
    match r.recorded() {
        0 if first != Link::Head => reject(r, Issue::UnexpectedFirst),
        0 if last != first => reject(r, Issue::UnexpectedLast),
        0 => false,
        1 if first != last => reject(r, Issue::SplitSingleton),
        1 => true,
        n if first == last => reject(r, Issue::CoincidentEnds(n)),
        _ => {
            let mut cursor = first;
            let mut walked = 0;
            let limit = r.capacity();
            while let Link::Adapter(a) = cursor {
                if walked == limit {
                    return false;
                }
                cursor = r.next(a);
                walked += 1;
            }
            if cursor != Link::Head {
                return false;
            }
            let recorded = r.recorded();
            recorded == walked || reject(r, Issue::Count { recorded, walked })
        }
    }
}

fn search<R: Registry>(r: &mut R, id: u32) -> Option<R::Adapter> {
    let first = r.first();
    let mut cursor = if populated(r) { first } else { Link::Missing };
    let mut remaining = r.capacity();
    loop {
        if !populated(r) {
            let _ = r.first();
            return None;
        }
        let Link::Adapter(a) = cursor else {
            return None;
        };
        if remaining == 0 {
            return None;
        }
        remaining -= 1;
        if matches!(r.kind(a), 1 | 4) && r.id(a) == id {
            // A disabled first match shadows later duplicates.
            return (r.state(a) == 1).then_some(a);
        }
        if !populated(r) {
            let _ = r.first();
            return None;
        }
        cursor = r.next(a);
        if cursor == first {
            return None;
        }
    }
}

impl<R: Registry> Locator for R {
    type Adapter = R::Adapter;
    fn locate(&mut self, id: u32) -> Option<R::Adapter> {
        if id == 0 {
            return None;
        }
        self.wait();
        let selected = search(self, id);
        self.release();
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use Link::*;

    struct Table {
        links: [Link<usize>; 4],
        states: [u32; 2],
        count: u32,
        lock: i32,
        releases: usize,
        reads: Cell<usize>,
        issues: usize,
        reports: [Option<(u32, Issue)>; 4],
    }

    impl Table {
        fn pair() -> Self {
            Self {
                links: [Adapter(0), Adapter(1), Adapter(1), Head],
                states: [0, 1],
                count: 2,
                lock: 0,
                releases: 0,
                reads: Cell::new(0),
                issues: 0,
                reports: [None; 4],
            }
        }
    }

    impl Registry for Table {
        type Adapter = usize;
        fn wait(&mut self) {
            assert_eq!(self.lock, 0);
            self.lock += 1;
        }
        fn release(&mut self) {
            assert_eq!(self.lock, 1);
            self.lock -= 1;
            self.releases += 1;
        }
        fn capacity(&self) -> u32 {
            2
        }
        fn first(&self) -> Link<usize> {
            assert_eq!(self.lock, 1);
            self.links[0]
        }
        fn last(&self) -> Link<usize> {
            self.links[1]
        }
        fn recorded(&self) -> u32 {
            self.count
        }
        fn next(&self, i: usize) -> Link<usize> {
            self.reads.set(self.reads.get() + 1);
            self.links[i + 2]
        }
        fn kind(&self, i: usize) -> u32 {
            [4, 1][i]
        }
        fn id(&self, _: usize) -> u32 {
            7
        }
        fn state(&self, i: usize) -> u32 {
            self.states[i]
        }
        fn inconsistent(&mut self) {
            self.issues += 1;
        }
        fn report(&mut self, event: u32, issue: Issue) {
            assert_eq!(self.lock, 1);
            let slot = self.reports.iter_mut().find(|s| s.is_none()).unwrap();
            *slot = Some((event, issue));
        }
    }

    #[test]
    fn zero_skips_wait_and_first_match_owns_state_check() {
        let mut t = Table::pair();
        assert_eq!(t.locate(0), None);
        assert_eq!(t.releases, 0);
        assert_eq!(t.locate(7), None);
        assert_eq!(t.reads.get(), 4);
        t.states[0] = 1;
        assert_eq!(t.locate(7), Some(0));
        assert_eq!(t.releases, 2);
        assert_eq!(t.lock, 0);
    }

    #[test]
    fn missing_id_rechecks_header_and_each_advance() {
        let mut t = Table::pair();
        assert_eq!(t.locate(8), None);
        assert_eq!(t.reads.get(), 14);
        assert_eq!(t.releases, 1);
        assert_eq!(t.issues, 0);
    }

    #[test]
    fn count_mismatch_reports_twice_per_validation_under_lock() {
        let mut t = Table::pair();
        t.count = 3;
        assert_eq!(t.locate(7), None);
        assert_eq!(t.issues, 2);
        let issue = Issue::Count {
            recorded: 3,
            walked: 2,
        };
        assert_eq!(issue.code(), 0x3b13_1100);
        for &pair in t.reports.as_chunks::<2>().0 {
            assert_eq!(
                pair,
                [Some((0x4097_2b52, issue)), Some((0x3897_2b52, issue))]
            );
        }
        assert_eq!(t.releases, 1);
    }

    #[test]
    fn empty_and_singleton_head_return_without_diagnostics() {
        let mut t = Table::pair();
        t.links = [Head; 4];
        for n in [0, 1] {
            t.count = n;
            assert_eq!(t.locate(7), None);
        }
        assert_eq!(t.issues, 0);
        assert_eq!(t.reads.get(), 0);
        assert_eq!(t.releases, 2);
    }

    #[test]
    fn orphan_cycle_stops_at_backing_bound() {
        let mut t = Table::pair();
        t.links[3] = Adapter(0);
        assert_eq!(t.locate(7), None);
        assert_eq!(t.reads.get(), 4);
        assert_eq!(t.releases, 1);
    }
}
