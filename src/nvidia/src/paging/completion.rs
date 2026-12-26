//! Paging manager publication on the two retirement paths. The WDDM
//! submission fence, tracking ticket and build sequence are independent.
use crate::scheduler::SubmissionRecord;

/// Owned fields from 140e3a4f3..55d. Only the known paging initializer
/// installs 140e50410. Never call through an address in private storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Referenced external directories. Never stored in the private DMA block.
    pub directories: u64,
    pub sequence: u32,
    pub callback: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Processed,
    Cleaned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Adapter,
    Ready,
}

/// 1419a3d4a. Shared by all lanes belonging to the same manager.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct Progress {
    pub issued: [u32; 8],
    pub completed: [u32; 8],
}

impl Progress {
    /// The low callback samples member zero before publishing the cleanup
    /// fence and before rewriting the ticket of this record.
    pub fn signal_cleanup(&self, record: &SubmissionRecord, mut signal: impl FnMut(Event)) {
        if record.eligible() && record.paging.is_some_and(|s| s.callback) {
            signal(Event::Adapter);
            if self.completed[0] >= self.issued[0] {
                signal(Event::Ready);
            }
        }
    }
    /// 140e408b5 and 140e40364. Both assignments follow the fence store.
    /// Cleanup can temporarily revisit an older sequence, including on wrap.
    pub fn publish_ticket(&mut self, member: u32, record: &SubmissionRecord) {
        if record.eligible()
            && record.private_kind == 0
            && let Some(snapshot) = record.paging
            && let Some(value) = self.completed.get_mut(member as usize)
        {
            *value = snapshot.sequence;
        }
    }

    /// Combined convenience for consumers without a separate fence store.
    pub fn apply(
        &mut self,
        phase: Phase,
        member: u32,
        record: &SubmissionRecord,
        signal: impl FnMut(Event),
    ) {
        if member as usize >= self.completed.len() {
            return;
        }
        if phase == Phase::Cleaned {
            self.signal_cleanup(record, signal);
        }
        self.publish_ticket(member, record);
    }
}
