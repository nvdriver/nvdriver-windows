//! Per (node, physical member) launch history. The dispatch owner
//! serializes the row. Completion releases holds but retains the last
//! selection. Historical IDs never grant access to live objects.
use core::sync::atomic::{AtomicU32, Ordering};

#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
pub struct Cache {
    pub owner: usize,
    pub context: u32,
    pub client: u32,
    pub channel: u32,
}

/// The client always comes from the first column, even on member > 0.
#[derive(Clone, Copy)]
pub struct Source {
    pub has_clients: bool,
    pub client: u32,
    pub channel: u32,
}

impl Source {
    /// 14009F0F0. Diagnostics are independent and do not veto the read.
    pub fn first_client(self, mut diagnostic: impl FnMut()) -> u32 {
        if !self.has_clients {
            diagnostic();
        }
        if self.client == 0 {
            diagnostic();
        }
        if !self.has_clients {
            diagnostic();
        }
        self.client
    }

    pub fn identity(self) -> u64 {
        crate::wddm_state::gp_identity(self.client, self.channel)
    }
}

impl Cache {
    /// 140E58EFA. An invalidated row bypasses the getter entirely.
    pub fn matches(&self, source: Source, diagnostic: impl FnMut(&Self)) -> bool {
        let mut report = diagnostic;
        self.client != 0
            && self.client == source.first_client(|| report(self))
            && self.channel == source.channel
    }

    /// 140E3AFC9 and 140E3B34C. The new owner is visible to the
    /// diagnostic while the old client, channel and context remain.
    pub fn publish(
        &mut self,
        owner: usize,
        context: u32,
        source: Source,
        mut diagnostic: impl FnMut(&Self),
    ) {
        self.owner = owner;
        self.client = source.first_client(|| diagnostic(self));
        self.channel = source.channel;
        self.context = context;
    }

    pub fn identity(&self) -> u64 {
        crate::wddm_state::gp_identity(self.client, self.channel)
    }

    /// 140E5148E. The channel and both companions survive invalidation.
    pub fn invalidate(&mut self) {
        self.client = 0;
    }
}

/// 140E3AF85. The optional age comes from the submission object.
/// Both comparisons are unsigned. The override still needs a context
/// and the adapter enable byte.
pub struct Gate {
    pub enabled: bool,
    pub age: Option<u32>,
    pub threshold: u32,
    pub flags: u32,
}

impl Gate {
    pub fn special(&self, context: u32) -> bool {
        context != 0
            && self.enabled
            && (self.age.is_some_and(|age| age < self.threshold) || self.flags & 0x8010 != 0)
    }
}

/// 140E3B02E and 140E3B3B4. A special record loses its channel
/// reference. Only the row counter follows it to the high pass.
#[must_use = "retain until the high pass retires this record"]
pub struct Hold<'a> {
    row: &'a AtomicU32,
    channel: Option<&'a AtomicU32>,
}

impl<'a> Hold<'a> {
    pub fn charge(row: &'a AtomicU32, channel: Option<&'a AtomicU32>) -> Self {
        if let Some(h) = channel {
            h.fetch_add(1, Ordering::SeqCst);
        }
        row.fetch_add(1, Ordering::SeqCst);
        Self { row, channel }
    }

    pub fn retire(self) {
        if let Some(h) = self.channel {
            h.fetch_sub(1, Ordering::SeqCst);
        }
        self.row.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_launch_between_two_indexed_queries_changes_the_transition() {
        let mut row = Cache::default();
        let producer = Source {
            has_clients: true,
            client: 7,
            channel: 8,
        };
        let primary = Source {
            channel: 9,
            ..producer
        };
        row.publish(1, 2, producer, |_| panic!());
        assert!(row.matches(producer, |_| panic!()));
        row.publish(1, 3, primary, |_| panic!());
        assert!(!row.matches(producer, |_| panic!()));
        assert!(row.matches(primary, |_| panic!()));
        assert!(!row.matches(
            Source {
                client: 9,
                ..primary
            },
            |_| panic!()
        ));
        row.invalidate();
        assert_eq!((row.owner, row.context, row.channel), (1, 3, 9));
        let absent = Source {
            has_clients: false,
            client: 0,
            channel: 10,
        };
        assert!(!row.matches(absent, |_| panic!()));
        let mut calls = 0;
        row.publish(5, 4, absent, |old| {
            calls += 1;
            assert_eq!((old.owner, old.context, old.channel), (5, 3, 9));
        });
        assert_eq!(calls, 3);
        assert_eq!((row.owner, row.context, row.channel), (5, 4, 10));
    }

    #[test]
    fn special_and_ordinary_holds_retire_independently() {
        let mut gate = Gate {
            enabled: true,
            age: Some(3),
            threshold: 3,
            flags: 0,
        };
        assert!(!gate.special(1));
        gate.threshold = 0x8000_0000;
        assert!(gate.special(1));
        gate.age = None;
        assert!(!gate.special(1));
        gate.flags = 0x8000;
        assert!(gate.special(1));
        assert!(!gate.special(0));
        gate.enabled = false;
        assert!(!gate.special(1));
        let row = AtomicU32::new(0);
        let channel = AtomicU32::new(0);
        let counts = || (row.load(Ordering::SeqCst), channel.load(Ordering::SeqCst));
        let ordinary = Hold::charge(&row, Some(&channel));
        let special = Hold::charge(&row, None);
        assert_eq!(counts(), (2, 1));
        special.retire();
        assert_eq!(counts(), (1, 1));
        ordinary.retire();
        assert_eq!(counts(), (0, 0));
    }
}
