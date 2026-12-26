//! Lock-free validity for live telemetry shared between the runtime worker and RM readers.

use core::hint::spin_loop;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const GPU_SLOT_EMPTY: u32 = u32::MAX;

/// One atomically claimed GPU ID shared by independent telemetry slots.
pub struct GpuSlotKey(AtomicU32);

impl GpuSlotKey {
    pub const fn empty() -> Self {
        Self(AtomicU32::new(GPU_SLOT_EMPTY))
    }

    pub fn load(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }

    /// Reclaims this slot back to the empty sentinel so a future GPU ID can reuse it.
    ///
    /// Callers using a raw `&[GpuSlotKey]` slice directly must ensure no concurrent
    /// [`find_or_claim_gpu_slot`] call is in flight while clearing a slot; otherwise two
    /// slots could claim the same GPU ID. Use [`GpuSlotTable`] when slot reclamation can
    /// interleave with concurrent claims.
    pub fn clear(&self) {
        self.0.store(GPU_SLOT_EMPTY, Ordering::Release);
    }
}

/// Fixed-capacity GPU telemetry slot table that serializes slot claims and reclamation
/// while keeping read-only [`Self::find`] lookups lock-free.
///
/// Serializing `find_or_claim` and `clear` under a short non-blocking guard prevents the
/// `[Y, EMPTY]` interleaving where clearing slot 0 while another caller is scanning past it
/// could otherwise leave the same GPU ID claimed in two slots. Callers must not invoke
/// mutating methods from a higher IRQL/interrupt context that can preempt another mutator
/// on the same CPU.
pub struct GpuSlotTable<const N: usize> {
    keys: [GpuSlotKey; N],
    mutating: AtomicBool,
}

impl<const N: usize> GpuSlotTable<N> {
    pub const fn new() -> Self {
        Self {
            keys: [const { GpuSlotKey::empty() }; N],
            mutating: AtomicBool::new(false),
        }
    }

    fn with_guard<R>(&self, f: impl FnOnce(&[GpuSlotKey; N]) -> R) -> R {
        while self
            .mutating
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            spin_loop();
        }
        struct Guard<'a>(&'a AtomicBool);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = Guard(&self.mutating);
        f(&self.keys)
    }

    /// Lock-free lookup of a previously claimed slot for `gpu_id`.
    pub fn find(&self, gpu_id: u32) -> Option<usize> {
        find_gpu_slot(&self.keys, gpu_id)
    }

    /// Finds the existing slot for `gpu_id` (lock-free fast path) or claims the first empty
    /// slot under the table's mutation guard so no GPU ID can ever occupy two slots.
    pub fn find_or_claim(&self, gpu_id: u32) -> Option<usize> {
        if gpu_id == GPU_SLOT_EMPTY {
            return None;
        }
        if let Some(index) = find_gpu_slot(&self.keys, gpu_id) {
            return Some(index);
        }
        self.with_guard(|keys| find_or_claim_gpu_slot(keys, gpu_id))
    }

    /// Reclaims `index` back to the empty sentinel under the table's mutation guard.
    pub fn clear(&self, index: usize) {
        if index >= N {
            return;
        }
        self.with_guard(|keys| keys[index].clear());
    }

    /// Reads the raw GPU ID (or empty sentinel) stored at `index`.
    pub fn load(&self, index: usize) -> Option<u32> {
        self.keys.get(index).map(GpuSlotKey::load)
    }
}

impl<const N: usize> Default for GpuSlotTable<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Finds the slot for `gpu_id` or claims the first empty slot. Sharing this keying rule keeps
/// independently published per-GPU facts on the same Release/Acquire identity protocol.
///
/// Safe for concurrent claims when no slot is cleared concurrently; when slot reclamation
/// can run concurrently with claims, use [`GpuSlotTable::find_or_claim`].
pub fn find_or_claim_gpu_slot(keys: &[GpuSlotKey], gpu_id: u32) -> Option<usize> {
    if gpu_id == GPU_SLOT_EMPTY {
        return None;
    }
    if let Some(index) = keys.iter().position(|key| key.load() == gpu_id) {
        return Some(index);
    }
    for (index, key) in keys.iter().enumerate() {
        match key
            .0
            .compare_exchange(GPU_SLOT_EMPTY, gpu_id, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Some(index),
            Err(existing) if existing == gpu_id => return Some(index),
            Err(_) => {}
        }
    }
    None
}

/// Finds a previously claimed slot for `gpu_id`.
pub fn find_gpu_slot(keys: &[GpuSlotKey], gpu_id: u32) -> Option<usize> {
    if gpu_id == GPU_SLOT_EMPTY {
        return None;
    }
    keys.iter().position(|key| key.load() == gpu_id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Unread = 0,
    Valid = 1,
    Failed = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFailure {
    Unreadable,
}

/// Keeps the prior validity when a supplied live sample is below the MCLK floor.
pub const fn sampled_state(previous: State, sample_khz: u32, decoded: State) -> State {
    if sample_khz == 0 || sample_khz >= 400_000 {
        decoded
    } else {
        previous
    }
}

/// State after a readable sample the decoder cannot decode (unsupported route, unlocked PLL):
/// a device whose read already failed stays `Failed` until a successful sample restores `Valid`,
/// so a stale clock is never republished; otherwise it is `Unread` and keeps the seed.
pub const fn undecodable_sample_state(previous: State) -> State {
    match previous {
        State::Failed => State::Failed,
        _ => State::Unread,
    }
}

#[cfg(test)]
#[path = "telemetry_validity_tests.rs"]
mod tests;

#[cfg(test)]
mod clear_tests {
    extern crate std;

    use super::{find_gpu_slot, find_or_claim_gpu_slot, GpuSlotKey, GpuSlotTable, GPU_SLOT_EMPTY};
    use std::sync::Barrier;

    #[test]
    fn gpu_slot_key_clear_preserves_other_owner_and_allows_reuse() {
        let keys = [GpuSlotKey::empty(), GpuSlotKey::empty()];
        assert_eq!(find_or_claim_gpu_slot(&keys, 41), Some(0));
        assert_eq!(find_or_claim_gpu_slot(&keys, 42), Some(1));

        keys[0].clear();
        assert_eq!(keys[0].load(), GPU_SLOT_EMPTY);
        assert_eq!(find_gpu_slot(&keys, 41), None);
        assert_eq!(find_gpu_slot(&keys, 42), Some(1));
        // Existing GPU 42 must keep slot 1 instead of claiming cleared slot 0.
        assert_eq!(find_or_claim_gpu_slot(&keys, 42), Some(1));
        assert_eq!(keys[0].load(), GPU_SLOT_EMPTY);

        // Reclaimed slot 0 can be reused by a new GPU without disturbing slot 1.
        assert_eq!(find_or_claim_gpu_slot(&keys, 43), Some(0));
        assert_eq!(find_gpu_slot(&keys, 43), Some(0));
        assert_eq!(find_gpu_slot(&keys, 42), Some(1));
        assert_eq!(find_or_claim_gpu_slot(&keys, 44), None);
    }

    #[test]
    fn gpu_slot_table_prevents_duplicate_keys_under_concurrent_clear_and_claim() {
        // Stress the `[Y, EMPTY]` interleaving: thread A claims X while thread B clears Y
        // from slot 0 and also claims X. Both threads must agree on a single slot and X must
        // never appear in both slots.
        for iter in 0..2000u32 {
            let table: GpuSlotTable<2> = GpuSlotTable::new();
            let y = 1000 + iter * 2;
            let x = y + 1;
            assert_eq!(table.find_or_claim(y), Some(0));

            let start = Barrier::new(2);
            let (slot_a, slot_b) = std::thread::scope(|s| {
                let h_a = s.spawn(|| {
                    start.wait();
                    table.find_or_claim(x)
                });
                let h_b = s.spawn(|| {
                    start.wait();
                    table.clear(0);
                    table.find_or_claim(x)
                });
                (h_a.join().unwrap(), h_b.join().unwrap())
            });

            let slot_a = slot_a.expect("thread A must obtain a slot for X");
            let slot_b = slot_b.expect("thread B must obtain a slot for X");
            assert_eq!(slot_a, slot_b, "duplicate slots claimed on iter {iter}");
            let count_x = (0..2).filter(|&i| table.load(i) == Some(x)).count();
            assert_eq!(count_x, 1, "GPU X appeared {count_x} times on iter {iter}");
            assert_eq!(table.find(x), Some(slot_a));
        }
    }
}
