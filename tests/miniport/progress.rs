//! Synthetic BAR0. Compare only the already selected F10/F14 pair.
//! The other reads keep the unrelated FB and TLB loops idle.
use super::flush_tlb_gb202;
use core::cell::Cell;
use nv_win_core::gpu::MmioAccess;

struct Pair<'a> {
    request: u32,
    replies: &'a [u32],
    reads: Cell<usize>,
}

impl MmioAccess for Pair<'_> {
    fn read32(&self, offset: u32) -> u32 {
        let n = self.reads.get();
        match offset {
            0x0007_0000 | 0x00b8_30b0 => {
                assert_eq!(n, 0);
                0
            }
            0x00b8_0f10 => {
                assert_eq!(n, 0, "resampled request");
                self.reads.set(1);
                self.request
            }
            0x00b8_0f14 => {
                assert_ne!(n, 0, "missing request sample");
                self.reads.set(n + 1);
                *self.replies.get(n - 1).expect("extra completion read")
            }
            _ => panic!("unexpected read {offset:#x}"),
        }
    }

    fn write32(&mut self, offset: u32, _value: u32) {
        assert_eq!(self.reads.get(), 0);
        assert!(matches!(offset, 0x0007_0000 | 0x00b8_30b0));
    }
}

fn check(request: u32, replies: &[u32]) {
    let mut pair = Pair {
        request,
        replies,
        reads: Cell::new(0),
    };
    flush_tlb_gb202(&mut pair);
    assert_eq!(pair.reads.get(), replies.len() + 1);
}

/// Registers for `retire_translations_gb202`: what the invalidate
/// register reads after a trigger, and the cache completion sample.
struct Invalidate {
    status: u32,
    request: u32,
    completed: u32,
    triggers: Cell<u32>,
}

impl MmioAccess for Invalidate {
    fn read32(&self, offset: u32) -> u32 {
        match offset {
            0x0007_0000 => 0,
            0x00b8_30b0 if self.triggers.get() == 0 => 0,
            0x00b8_30b0 => self.status,
            0x00b8_0f10 => self.request,
            0x00b8_0f14 => self.completed,
            _ => panic!("unexpected read {offset:#x}"),
        }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        if offset == 0x00b8_30b0 {
            assert_eq!(value, 0x8000_00c3);
            self.triggers.set(self.triggers.get() + 1);
        }
    }
}

// Pages are released only after an invalidate the hardware reported
// complete: trigger clear, not skipped, cache invalidate not pending.
#[test]
fn retirement_requires_a_completed_invalidate() {
    for (status, request, completed, done) in [
        (0, 5, 5, true),
        (0, 5, 0x8000_0092, true),
        (0x8000_0000, 5, 5, false),
        (0x4000_0000, 5, 5, false),
        (0, 5, 0x8000_0005, false),
        (u32::MAX, u32::MAX, u32::MAX, false),
    ] {
        let mut bar = Invalidate {
            status,
            request,
            completed,
            triggers: Cell::new(0),
        };
        assert_eq!(
            super::retire_translations_gb202(&mut bar),
            done,
            "{status:#x} {request:#x} {completed:#x}"
        );
        assert!(bar.triggers.get() >= 2);
    }
}

/// The first invalidate completes; every later one stays pending.
struct SecondPassPending {
    triggers: Cell<u32>,
}

impl MmioAccess for SecondPassPending {
    fn read32(&self, offset: u32) -> u32 {
        match offset {
            0x0007_0000 => 0,
            0x00b8_30b0 if self.triggers.get() <= 1 => 0,
            0x00b8_30b0 => 0x8000_0000,
            0x00b8_0f10 | 0x00b8_0f14 => 5,
            _ => panic!("unexpected read {offset:#x}"),
        }
    }

    fn write32(&mut self, offset: u32, value: u32) {
        if offset == 0x00b8_30b0 {
            assert_eq!(value, 0x8000_00c3);
            self.triggers.set(self.triggers.get() + 1);
        }
    }
}

// The verdict is the second pass's own: a first pass that completed does
// not allow the pages to be reused when the second one timed out.
#[test]
fn retirement_fails_when_only_the_first_pass_completes() {
    let mut bar = SecondPassPending {
        triggers: Cell::new(0),
    };
    assert!(!super::retire_translations_gb202(&mut bar));
    assert_eq!(bar.triggers.get(), 2);
}

// 621.01 1409F733E and 140A1EED5 both include zero and 8Ch.
#[test]
fn busy_equality_still_requires_another_sample() {
    check(17, &[0x8000_0011, 0x8000_0011, 17]);
    check(0x8000_0001, &[0x8000_0001, 1]);
}

#[test]
fn busy_window_has_an_inclusive_upper_bound() {
    check(0x8d, &[0x8000_0001, 0x8000_0000]);
    check(0x7fff_ffff, &[0x8000_0000]);
    check(1, &[0x8000_0002]);
}

#[test]
fn pending_distance_wraps_in_the_low_31_bits() {
    check(0, &[0xffff_ff74, 0xffff_ffff, 0x8000_0000, 0]);
    check(0x8000_0000, &[0xffff_ff73]);
    check(0, &[0x7fff_ffff]);
}

#[test]
fn adapter_indices_use_one_queued_lock_and_restore_irql() {
    use crate::{host, nt};
    use nv_win_core::scheduler::indices::{Access, Bank, Operation};
    let m = unsafe { super::HwExecManager::alloc_uninit() };
    assert!(!m.is_null());
    let indices = unsafe { &mut (*m).indices };
    host::set_irql(1);
    host::trace_begin();
    for i in 0..128 {
        assert_eq!(indices.change(Bank::Secondary, Operation::Reserve), Some(i));
    }
    assert_eq!(indices.change(Bank::Secondary, Operation::Reserve), None);
    assert_eq!(indices.change(Bank::Channel, Operation::Reserve), Some(0));
    assert_eq!(
        indices.change(Bank::Secondary, Operation::Release(44)),
        Some(44)
    );
    assert_eq!(
        indices.change(Bank::Secondary, Operation::Reserve),
        Some(44)
    );
    let events = host::trace_end();
    assert_eq!(unsafe { nt::KeGetCurrentIrql() }, 1);
    host::set_irql(0);
    assert_eq!(events.len(), 132 * 2);
    let addr = events[0].1;
    for pair in events.chunks_exact(2) {
        assert_eq!(
            pair,
            [(3, addr, nt::DISPATCH_LEVEL), (4, addr, nt::DISPATCH_LEVEL)]
        );
    }
    unsafe {
        core::ptr::drop_in_place(m);
        nt::ExFreePoolWithTag(m.cast(), nt::NVWIN_POOL_TAG);
    }
}

/// A routed inline list (621.47 140e5ea49..140e5ecd9) writes to the
/// channel of every subcontext it names. Each of them must have ring space
/// and a retired completion record before any entry is published.
#[test]
fn routed_inline_list_waits_for_a_busy_sibling() {
    use super::{HwExecManager, Readiness};
    use crate::dma::{DmaAllocation, DEFAULT_DMA_MAX_PHYS};
    use crate::nt;
    use core::sync::atomic::Ordering;
    use nv_win_core::wddm_state::{gp_completion_offset, INLINE_ROUTES};

    let m = unsafe { HwExecManager::alloc_uninit() };
    assert!(!m.is_null());
    let hw = unsafe { &mut *m };
    let dma = |bytes| unsafe { DmaAllocation::alloc_coherent(bytes, DEFAULT_DMA_MAX_PHYS) };
    let fence = 7u32;
    {
        let ch = &mut hw.channels[0];
        ch.ready = true;
        ch.rm_client = 1;
        ch.chan_handle = 2;
        ch.work_submit_token = 3;
        ch.num_siblings = 2;
        ch.fence_pb_va = 0x1_0000_0000;
        ch.gpfifo_dma = dma(0x1000);
        ch.userd_dma = dma(0x1000);
        ch.fence_pb_dma = dma(0x10000);
        ch.sem_dma = dma(0x1000);
        let sem = ch.sem_dma.as_mut().unwrap().as_mut_ptr() as u64;
        ch.sem_cpu_va.store(sem, Ordering::Release);
        for (s, sib) in ch.siblings.iter_mut().take(2).enumerate() {
            sib.ready = true;
            sib.chan_handle = 0x10 + s as u32;
            sib.work_submit_token = 0x20 + s as u32;
            sib.fence_pb_va = 0x2_0000_0000 + ((s as u64) << 20);
            sib.gpfifo_dma = dma(0x8000);
            sib.userd_dma = dma(0x1000);
            sib.fence_pb_dma = dma(0x10000);
            sib.sem_dma = dma(0x1000);
            let sem = sib.sem_dma.as_mut().unwrap().as_mut_ptr() as u64;
            sib.sem_cpu_va.store(sem, Ordering::Release);
        }
    }
    let check = |hw: &HwExecManager, routes: Option<&[u16; INLINE_ROUTES]>, entries: usize| unsafe {
        hw.group_readiness(0, fence, 0, entries, false, &[], routes)
    };
    // One entry for the channel and nine for subcontext 0.
    let mut long = [0u16; INLINE_ROUTES];
    long[0] = 1;
    long[1] = 9;
    assert_eq!(check(hw, Some(&long), 10), Readiness::Ready);

    // Subcontext 0 still owns the completion record this fence would
    // reuse: fence 5 is assigned and its semaphore has only reached 3.
    let slot = gp_completion_offset(fence) + 36;
    {
        let sib = &mut hw.channels[0].siblings[0];
        let pb = sib.fence_pb_dma.as_mut().unwrap().as_mut_ptr();
        unsafe { pb.add(slot).cast::<u32>().write_volatile(5) };
        let sem = sib.sem_dma.as_mut().unwrap().as_mut_ptr();
        unsafe { sem.cast::<u32>().write_volatile(3) };
    }
    assert_eq!(check(hw, Some(&long), 10), Readiness::Busy);
    // Without the routes the same list is seen as the channel's alone.
    assert_eq!(check(hw, None, 10), Readiness::Ready);
    // A list that does not write to the busy subcontext is not held back.
    let mut other = [0u16; INLINE_ROUTES];
    other[0] = 1;
    other[2] = 3;
    assert_eq!(check(hw, Some(&other), 4), Readiness::Ready);
    // The record retires when the semaphore reaches the assigned fence.
    {
        let sem = hw.channels[0].siblings[0].sem_dma.as_mut().unwrap();
        unsafe { sem.as_mut_ptr().cast::<u32>().write_volatile(5) };
    }
    assert_eq!(check(hw, Some(&long), 10), Readiness::Ready);

    // No ring space left on subcontext 1: PUT is one entry behind GET.
    {
        let sib = &mut hw.channels[0].siblings[1];
        sib.gp_put = 0x7ff;
        let pb = sib.fence_pb_dma.as_mut().unwrap().as_mut_ptr();
        unsafe { pb.add(0x40).cast::<u32>().write_volatile(0x800) };
    }
    assert_eq!(check(hw, Some(&other), 4), Readiness::Busy);
    assert_eq!(check(hw, Some(&long), 10), Readiness::Ready);

    // A subcontext whose channel was never constructed cannot take work:
    // the submission is refused whole, before any entry is published.
    let mut absent = [0u16; INLINE_ROUTES];
    absent[0] = 1;
    absent[6] = 1;
    assert_eq!(check(hw, Some(&absent), 2), Readiness::Rejected);

    unsafe {
        core::ptr::drop_in_place(m);
        nt::ExFreePoolWithTag(m.cast(), nt::NVWIN_POOL_TAG);
    }
}

/// A channel in the last slot can host a group: the slot-plus-one tag of
/// its guest does not fit eight bits. The guests of a context are the
/// contexts whose records its destruction withdraws with its own.
#[test]
fn the_guests_of_a_group_are_found_for_every_host_slot() {
    use super::{HwExecManager, MAX_HW_CHANNELS};
    use crate::nt;

    let m = unsafe { HwExecManager::alloc_uninit() };
    assert!(!m.is_null());
    let hw = unsafe { &mut *m };
    let host = MAX_HW_CHANNELS - 1;
    hw.channels[host].in_use = true;
    hw.channels[host].context_handle = 0x10;
    for (slot, context) in [(0, 0x20), (7, 0x30)] {
        hw.channels[slot].in_use = true;
        hw.channels[slot].context_handle = context;
        hw.channels[slot].guest_of = u16::try_from(host + 1).unwrap();
    }
    // In a group of its own, and a released slot that still carries a tag.
    hw.channels[1].in_use = true;
    hw.channels[1].context_handle = 0x40;
    hw.channels[2].context_handle = 0x50;
    hw.channels[2].guest_of = u16::try_from(host + 1).unwrap();
    assert!(hw.guest_contexts(0x10).eq([0x20, 0x30]));
    assert_eq!(hw.guest_contexts(0x20).count(), 0);
    assert_eq!(hw.guest_contexts(0x40).count(), 0);
    assert_eq!(hw.guest_contexts(0x99).count(), 0);
    unsafe { nt::ExFreePoolWithTag(m.cast(), nt::NVWIN_POOL_TAG) };
}

/// Only an answered refusal says the firmware does not name the buffers.
#[test]
fn a_lost_preemption_bind_reply_is_not_a_refusal() {
    use super::{gfxp_bind_outcome, GfxpBind};
    use nv_win_abi::NvStatus;

    assert_eq!(gfxp_bind_outcome(Ok(NvStatus::OK)), GfxpBind::Bound);
    assert_eq!(
        gfxp_bind_outcome(Ok(NvStatus::NOT_SUPPORTED)),
        GfxpBind::Refused
    );
    assert_eq!(gfxp_bind_outcome(Err(NvStatus::TIMEOUT)), GfxpBind::Unknown);
    assert_eq!(
        gfxp_bind_outcome(Err(NvStatus::NOT_SUPPORTED)),
        GfxpBind::Unknown
    );
}
