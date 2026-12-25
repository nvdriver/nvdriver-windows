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

/// A group lives as long as any channel in it. The direct context of a
/// device is destroyed while the compute context whose channel joined its
/// group still has work: the compute channel is not touched, and the slot
/// of the direct channel stays, without a context, as the group's holder.
/// The host is in the last slot: its slot-plus-one tag does not fit eight
/// bits. No request goes to the firmware for any of this (no session is
/// passed, and a release without one fails with the slot kept as it was).
#[test]
fn a_group_outlives_the_context_that_made_it() {
    use super::{HwExecManager, MAX_HW_CHANNELS};
    use crate::{nt, pci::MappedBar0};
    use core::sync::atomic::Ordering;

    let m = unsafe { HwExecManager::alloc_uninit() };
    assert!(!m.is_null());
    let hw = unsafe { &mut *m };
    let mut bar = MappedBar0::unmapped();
    hw.vaspaces[0].in_use = true;
    let host = MAX_HW_CHANNELS - 1;
    let tag = u16::try_from(host + 1).unwrap();
    assert_eq!(usize::from(tag), MAX_HW_CHANNELS);
    let direct = |hw: &mut HwExecManager, slot: usize, context: u32, group: u32| {
        let c = &mut hw.channels[slot];
        c.in_use = true;
        c.ready = true;
        c.context_handle = context;
        c.node_ordinal = 3;
        c.tsg_handle = group;
        c.chan_handle = group + 1;
        c.share_handle = group + 2;
    };
    direct(hw, host, 0x10, 0x700);
    for (slot, context) in [(0, 0x20), (7, 0x30)] {
        let c = &mut hw.channels[slot];
        c.in_use = true;
        c.ready = true;
        c.context_handle = context;
        c.node_ordinal = 4;
        c.tsg_handle = 0x700;
        c.chan_handle = 0x710 + slot as u32;
        c.guest_of = tag;
        c.submitted_fence.store(5, Ordering::Release);
        c.notified_fence.store(3, Ordering::Release);
    }
    assert!(hw.channels[host].may_host(0) && hw.has_guests(host));
    assert!(!hw.channels[0].may_host(0) && !hw.has_guests(0));

    // Host first, guests alive.
    unsafe { hw.destroy_channel(None, &mut bar, 0, 0x10) };
    let h = &hw.channels[host];
    assert!(h.in_use && h.orphan && !h.ready);
    assert_eq!(
        (h.context_handle, h.tsg_handle, h.chan_handle),
        (0, 0x700, 0x701)
    );
    assert_eq!(h.share_handle, 0x702);
    assert!(
        !h.may_host(0),
        "a group without its context takes no member"
    );
    assert!(hw.find_channel(0x10).is_none());
    for (slot, context) in [(0usize, 0x20), (7, 0x30)] {
        let c = &hw.channels[slot];
        assert!(c.in_use && c.ready && c.guest_of == tag);
        assert_eq!(hw.find_channel(context), Some(slot));
        // What it has outstanding is still there to complete.
        assert_eq!(c.submitted_fence.load(Ordering::Acquire), Some(5));
        assert_eq!(c.notified_fence.load(Ordering::Acquire), Some(3));
    }
    // A second destroy of the gone context finds nothing, and the zero
    // handle of the holder names no context.
    unsafe { hw.destroy_channel(None, &mut bar, 0, 0x10) };
    unsafe { hw.destroy_channel(None, &mut bar, 0, 0) };
    assert!(hw.channels[host].in_use && hw.channels[host].orphan);
    assert!(hw.channels[0].ready && hw.channels[7].ready);

    // A new direct context of the device gets a group of its own, and the
    // compute contexts made after it join that one.
    direct(hw, 3, 0x11, 0x800);
    assert!(hw.channels[3].may_host(0));
    assert_eq!(
        (0..MAX_HW_CHANNELS)
            .filter(|&i| hw.channels[i].may_host(0))
            .collect::<std::vec::Vec<_>>(),
        [3]
    );
    assert!(!hw.has_guests(3) && hw.has_guests(host));

    // A guest first, with its host alive: the host is not touched. (No
    // session: the guest's own release stops before its first request and
    // the slot stays, withdrawn, so the group still has two members.)
    unsafe { hw.destroy_channel(None, &mut bar, 0, 0x20) };
    assert!(hw.channels[0].in_use && !hw.channels[0].ready);
    assert!(hw.channels[3].ready && hw.channels[7].ready);
    assert!(hw.has_guests(host) && hw.channels[host].orphan);

    // The holder goes only when the last member has gone.
    hw.channels[0].in_use = false;
    assert!(hw.has_guests(host));
    hw.channels[7].in_use = false;
    assert!(!hw.has_guests(host));
    // Its release is the ordinary one; without a session it is refused and
    // the slot keeps the group.
    unsafe { hw.destroy_slot(None, &mut bar, 0, host, false) };
    assert!(hw.channels[host].in_use && hw.channels[host].orphan);
    assert_eq!(hw.channels[host].tsg_handle, 0x700);

    for c in hw.channels.iter_mut() {
        c.in_use = false;
    }
    hw.vaspaces[0].in_use = false;
    unsafe { nt::ExFreePoolWithTag(m.cast(), nt::NVWIN_POOL_TAG) };
}

/// The direct context is destroyed while its own work is unfinished (a hung
/// direct channel) and an idle compute context is still in its group. The
/// holder's channels are stopped; when that does not succeed (here: no
/// session) the holder stays counted as unfinished work although its
/// fences are cleared, so the timeout path sees it. A holder that was idle
/// is left alone and counts as nothing.
#[test]
fn a_hung_holder_stays_visible_to_the_timeout_path() {
    use super::{HwExecManager, MAX_HW_CHANNELS};
    use crate::{nt, pci::MappedBar0};
    use core::sync::atomic::Ordering;

    let m = unsafe { HwExecManager::alloc_uninit() };
    assert!(!m.is_null());
    let hw = unsafe { &mut *m };
    let mut bar = MappedBar0::unmapped();
    hw.vaspaces[0].in_use = true;
    let pair = |hw: &mut HwExecManager, host: usize, guest: usize, context: u32, group: u32| {
        let c = &mut hw.channels[host];
        c.in_use = true;
        c.ready = true;
        c.context_handle = context;
        c.node_ordinal = 3;
        c.tsg_handle = group;
        c.chan_handle = group + 1;
        let g = &mut hw.channels[guest];
        g.in_use = true;
        g.ready = true;
        g.context_handle = context + 1;
        g.node_ordinal = 4;
        g.tsg_handle = group;
        g.chan_handle = group + 2;
        g.guest_of = u16::try_from(host + 1).unwrap();
    };
    // Hung host, idle guest.
    pair(hw, 2, 5, 0x10, 0x700);
    hw.channels[2].submitted_fence.store(9, Ordering::Release);
    hw.channels[2].notified_fence.store(4, Ordering::Release);
    // Idle host, idle guest.
    pair(hw, 8, 9, 0x20, 0x800);
    assert!(hw.channels[2].unfinished() && !hw.channels[8].unfinished());

    unsafe { hw.destroy_channel(None, &mut bar, 0, 0x10) };
    unsafe { hw.destroy_channel(None, &mut bar, 0, 0x20) };

    let hung = &hw.channels[2];
    assert!(hung.in_use && hung.orphan && hung.holder_stuck && !hung.holder_stopped);
    assert_eq!(hung.submitted_fence.load(Ordering::Acquire), None);
    assert!(hung.unfinished(), "cleared fences must not hide the work");
    let idle = &hw.channels[8];
    assert!(idle.in_use && idle.orphan && !idle.holder_stuck && !idle.holder_stopped);
    assert!(!idle.unfinished());
    // The guests are untouched either way.
    for guest in [5, 9] {
        assert!(hw.channels[guest].ready && !hw.channels[guest].unfinished());
    }
    assert_eq!(
        (0..MAX_HW_CHANNELS)
            .filter(|&i| hw.channels[i].unfinished())
            .collect::<std::vec::Vec<_>>(),
        [2]
    );
    // A released slot forgets it.
    hw.channels[2].retire_storage(None);
    assert!(!hw.channels[2].holder_stuck && !hw.channels[2].unfinished());

    for c in hw.channels.iter_mut() {
        c.in_use = false;
    }
    hw.vaspaces[0].in_use = false;
    unsafe { nt::ExFreePoolWithTag(m.cast(), nt::NVWIN_POOL_TAG) };
}

/// Timeout recovery and teardown drop every record first, so there the
/// channels that joined a group are released before the group's owner and
/// no slot is left holding a group. Without a session nothing can be
/// released: the member is quarantined, and the owner, as the holder of a
/// group that still has it, is quarantined with it. Neither is live work.
#[test]
fn recovery_takes_a_group_down_members_first() {
    use super::{HwExecManager, MAX_HW_CHANNELS};
    use crate::{nt, pci::MappedBar0};

    let m = unsafe { HwExecManager::alloc_uninit() };
    assert!(!m.is_null());
    let hw = unsafe { &mut *m };
    let mut bar = MappedBar0::unmapped();
    hw.vaspaces[0].in_use = true;
    for (slot, context, guest_of) in [(2usize, 0x10, 0u16), (5, 0x20, 3)] {
        let c = &mut hw.channels[slot];
        c.in_use = true;
        c.ready = true;
        c.context_handle = context;
        c.tsg_handle = 0x700;
        c.chan_handle = 0x701 + slot as u32;
        c.guest_of = guest_of;
    }
    unsafe { hw.destroy_slot(None, &mut bar, 0, 2, true) };
    // Both withdrawn; the member's release was attempted first.
    assert!(!hw.channels[5].ready && !hw.channels[2].ready);
    assert!(hw.channels[5].in_use && hw.channels[2].in_use);
    assert!(hw.channels[2].orphan && !hw.channels[5].orphan);
    assert!(hw.channels[2].stuck && hw.channels[5].stuck);
    assert_eq!(hw.channels[5].guest_of, 3, "still a member of the group");
    assert!(!hw.channels[2].unfinished() && !hw.channels[5].unfinished());
    assert!(hw.find_channel(0x20).is_none());
    // Out of range and free slots are ignored.
    unsafe { hw.destroy_slot(None, &mut bar, 0, MAX_HW_CHANNELS, true) };
    unsafe { hw.destroy_slot(None, &mut bar, 0, 9, true) };
    for c in hw.channels.iter_mut() {
        c.in_use = false;
    }
    hw.vaspaces[0].in_use = false;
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
