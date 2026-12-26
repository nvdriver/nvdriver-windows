//! Submissions of hardware queues between `DxgkDdiSubmitCommandToHwQueue`
//! and their channel. The DDI may run at DISPATCH_LEVEL and cannot wait for
//! `gsp_lock`, so it appends here; whoever holds `gsp_lock` next drains in
//! order. Everything here is guarded by `state_lock`; all zero is empty.
//!
//! Stock 621.47 (`140e38be0`) pushes the DMA buffer range as GP entries on
//! the queue's channel. The progress fence is written by the user-mode
//! driver in that buffer: stock sets only `ContextSchedulingSupported` in the
//! node flags (`1419511f0`), not `RingBufferFenceRelease`. The channel
//! semaphore written after each range only tells us when the GPU is done.

use nv_win_core::scheduler::hw_queue::{Table, CAPACITY};

/// Submissions waiting or running, over all queues: room for every queue at
/// twice the in-flight limit the node reports, as a buffer may be retired here
/// after Dxgkrnl saw its progress fence.
pub(crate) const RING: usize = CAPACITY * 16;
/// Largest range one GP entry can name.
const CHUNK: u32 = 0x7f_fffc;
/// GP entries per submission.
pub(crate) const MAX_CHUNKS: usize = 8;

#[derive(Clone, Copy)]
struct Work {
    handle: u32,
    key: u32,
    size: u32,
    /// Channel semaphore value; zero while waiting for the channel.
    fence: u32,
    progress: u64,
    va: u64,
}

impl Work {
    const EMPTY: Self = Self {
        handle: 0,
        key: 0,
        size: 0,
        fence: 0,
        progress: 0,
        va: 0,
    };
}

pub(crate) struct Run {
    work: [Work; RING],
    len: usize,
    /// (queue handle, last channel semaphore value used).
    fences: [(u32, u32); CAPACITY],
}

/// What the channel did with a submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sent {
    Yes,
    /// No ring space: keep it, and everything behind it on this queue.
    Busy,
    /// No channel any more.
    Gone,
}

/// The channels of the queues.
pub(crate) trait Channels {
    /// The semaphore value the channel of `key` reached; `None` without one.
    fn completed(&mut self, key: u32) -> Option<u32>;
    fn submit(&mut self, key: u32, entries: &[u64], fence: u32) -> Sent;
}

/// The GP entries of `size` bytes at `va`; `None` for a range that cannot be
/// named.
pub(crate) fn entries(va: u64, size: u32) -> Option<([u64; MAX_CHUNKS], usize)> {
    use nv_win_core::channels::{GpEntry, HostFormat};
    let mut out = [0; MAX_CHUNKS];
    let (mut at, mut left, mut n) = (va, size, 0);
    while left != 0 {
        let len = left.min(CHUNK);
        let format = HostFormat::Hopper { segment_base: 0 };
        *out.get_mut(n)? = GpEntry::encode(format, at, len, false).ok()?.0;
        at = at.checked_add(u64::from(len))?;
        left -= len;
        n += 1;
    }
    (n != 0).then_some((out, n))
}

/// Whether the private data of a submission asks only for what is done here.
/// The header and the flag are READ in 621.47 `140e63580`: bit 2 of the byte
/// at `+0x178` selects a ring the user-mode driver fills itself, which is not
/// supported. A header of `0x10` bytes has no such field.
pub(crate) fn admits(private: &[u8]) -> bool {
    let word = |at: usize| {
        private
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    word(0) == Some(nv_win_abi::wddm::NVL_ESC_SIGNATURE)
        && private.get(6..8) == Some(&[1, 0])
        && word(8) == Some(0)
        && match word(0xc) {
            Some(0x10) => true,
            Some(offset) if offset > 0x10 => private.len() >= 0x180 && private[0x178] & 4 == 0,
            _ => false,
        }
}

/// Whether the private data of a kernel submission (paging or present flag)
/// is a driver record: stock `140e61790` takes a record type below 6 at `+0`.
/// `DxgkDdiSignalMonitoredFence` writes type 5 there.
pub(crate) fn admits_kernel(private: &[u8]) -> bool {
    private
        .get(..4)
        .is_some_and(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) < 6)
}

impl Run {
    /// Appends a submission; false when the ring is full.
    pub(crate) fn push(
        &mut self,
        handle: u32,
        key: u32,
        progress: u64,
        va: u64,
        size: u32,
    ) -> bool {
        let Some(slot) = self.work.get_mut(self.len) else {
            return false;
        };
        *slot = Work {
            handle,
            key,
            size,
            fence: 0,
            progress,
            va,
        };
        self.len += 1;
        true
    }

    /// Drops what still waits on a queue that may start nothing more. It is
    /// not reported as finished.
    pub(crate) fn drop_waiting(&mut self, handle: u32) {
        self.retain(|work| work.fence != 0 || work.handle != handle);
    }

    /// Drops everything of a destroyed or lost queue.
    pub(crate) fn forget(&mut self, handle: u32) {
        self.retain(|work| work.handle != handle);
        for slot in &mut self.fences {
            if slot.0 == handle {
                *slot = (0, 0);
            }
        }
    }

    fn retain(&mut self, mut keep: impl FnMut(&Work) -> bool) {
        let mut n = 0;
        for i in 0..self.len {
            if keep(&self.work[i]) {
                self.work[n] = self.work[i];
                n += 1;
            }
        }
        self.work[n..self.len].fill(Work::EMPTY);
        self.len = n;
    }

    /// The queue's slot in `fences`. There are as many slots as queues, and
    /// `forget` frees them.
    fn fence_slot(&mut self, handle: u32) -> Option<&mut (u32, u32)> {
        let found = self
            .fences
            .iter()
            .position(|slot| slot.0 == handle)
            .or_else(|| self.fences.iter().position(|slot| slot.0 == 0));
        self.fences.get_mut(found?)
    }

    /// Retires what the GPU finished and submits what waits, in order.
    /// Returns how many submissions still wait for ring space.
    pub(crate) fn drain(&mut self, table: &mut Table, gpu: &mut impl Channels) -> usize {
        self.retain(|work| {
            if work.fence == 0 {
                return true;
            }
            match gpu.completed(work.key) {
                Some(reached) if reached.wrapping_sub(work.fence) < 0x8000_0000 => {
                    table.finished(work.handle, work.progress);
                    false
                }
                Some(_) => true,
                None => false,
            }
        });
        let mut waiting = 0;
        // Queues with waiting work already passed over in this round.
        let mut blocked = [0u32; CAPACITY];
        let mut blocked_len = 0;
        let mut i = 0;
        while i < self.len {
            let work = self.work[i];
            i += 1;
            if work.fence != 0 {
                continue;
            }
            let behind = blocked[..blocked_len].contains(&work.handle);
            let sent = match entries(work.va, work.size) {
                _ if behind => Sent::Busy,
                None => Sent::Gone,
                Some((list, n)) => match self.fence_slot(work.handle) {
                    Some(slot) => {
                        let fence = slot.1.checked_add(1).unwrap_or(1);
                        let sent = gpu.submit(work.key, &list[..n], fence);
                        if sent == Sent::Yes {
                            *slot = (work.handle, fence);
                            self.work[i - 1].fence = fence;
                        }
                        sent
                    }
                    None => Sent::Gone,
                },
            };
            match sent {
                Sent::Yes => {}
                Sent::Busy => {
                    waiting += 1;
                    if !behind && blocked_len < CAPACITY {
                        blocked[blocked_len] = work.handle;
                        blocked_len += 1;
                    }
                }
                Sent::Gone => {
                    self.work.copy_within(i..self.len, i - 1);
                    self.len -= 1;
                    self.work[self.len] = Work::EMPTY;
                    i -= 1;
                }
            }
        }
        waiting
    }
}
