//! Synthetic mapped endpoints, actual WDDM paging callbacks, deferred
//! consumer, volatile producer, receipt path and interrupt callbacks.
//! The fill has the 2472 log's size. Its bytes are not from that log.
use super::*;
use crate::{
    dma::DmaAllocation,
    hw_exec::primary::{Padding, PaddingAlias, Registration, Start},
};
use nv_win_abi::wddm::PciResourceBar;
use nv_win_core::{
    fifo::{NV_VIRTUAL_FUNCTION_DOORBELL_BAR0 as BELL, USERD_GP_PUT},
    scheduler::{
        copy::{primary::Binding, Channel, Engine},
        query::Paging,
        semaphore::{Layout, Topology},
    },
    wddm_state::PAGING_NODE as NODE,
};

fn dma(n: usize) -> DmaAllocation {
    unsafe { DmaAllocation::alloc_coherent(n, u64::MAX) }.unwrap()
}

#[test]
fn cold_single_member_padding_preserves_mapping_bounds_and_survives_alias_reuse() {
    use nv_win_core::scheduler::copy::primary::Failure;
    let mut storage = dma(0x3000);
    let start = core::ptr::NonNull::new(storage.as_mut_ptr()).unwrap();
    let cpu = unsafe { start.add(4) };
    unsafe { start.as_ptr().write_bytes(0x9d, 0x3000) };
    for (ptr, size) in [
        (cpu, 8191),
        (unsafe { cpu.add(1) }, 8192),
        (cpu, usize::MAX),
    ] {
        assert!(matches!(
            unsafe { Padding::initialize_cold(ptr, size) },
            Err(Failure::Mapping)
        ));
    }
    let image = || unsafe { core::slice::from_raw_parts(start.as_ptr(), 0x3000) };
    assert!(image().iter().all(|&b| b == 0x9d));
    let pad = unsafe { Padding::initialize_cold(cpu, 0x2ffc) }.unwrap();
    let mut expected = std::vec![0x9d; 0x3000];
    expected[4..4 + 0x2000].fill(0);
    for i in 0..20 {
        let dst = 4 + 0x1f60 + 8 * i;
        expected[dst..dst + 4].copy_from_slice(&0x2001_0002u32.to_le_bytes());
    }
    assert_eq!(image(), expected);
    for bad in [0, 2, u64::MAX - 3, u64::MAX - 8191] {
        assert!(matches!(
            unsafe { pad.mapped_at(1, 2, 3, bad) },
            Err(Failure::Mapping)
        ));
    }
    for (client, device, va) in [(0, 2, 3), (1, 0, 3), (1, 2, 0)] {
        assert!(matches!(
            unsafe { pad.mapped_at(client, device, va, 0x15000000) },
            Err(Failure::Ownership)
        ));
    }
    // Mark a byte in the synthetic view after initialization to detect
    // any later clearing during a second directory registration.
    unsafe { cpu.as_ptr().add(1024).write_volatile(0xac) };
    expected[4 + 1024] = 0xac;
    for (va, gpu) in [(3, 0x15000000), (4, 0x14000000)] {
        unsafe { pad.mapped_at(1, 2, va, gpu) }.unwrap();
        assert_eq!(image(), expected);
    }
}

fn test_pad(allocation: &mut DmaAllocation, gpu: u64) -> Option<PaddingAlias> {
    let cpu = core::ptr::NonNull::new(allocation.as_mut_ptr()).unwrap();
    let pad = unsafe { Padding::initialize_cold(cpu, allocation.size()) }.unwrap();
    unsafe { pad.mapped_at(5, 6, 7, gpu) }.ok()
}

fn with_primary(
    f: impl FnOnce(&mut WddmAdapterContext, &mut WddmContextWrapper, &mut DmaAllocation, usize) + Send,
) {
    with_adapter(|ctx| {
        let bar = PciResourceBar {
            physical_address: 0x10000,
            size: 0x1000000,
            ..Default::default()
        };
        ctx.bar0_map = unsafe { MappedBar0::map(bar) }.unwrap();
        ctx.hw_exec = unsafe { HwExecManager::alloc_uninit() };
        assert!(!ctx.hw_exec.is_null());
        let mut c = context(ctx);
        c.policy.class = 0;
        c.node_ordinal = NODE;
        let lane = gp_lane(NODE, 0).unwrap();
        ctx.lanes[lane].submitted.store(48, Ordering::Release);
        ctx.lanes[lane].completed.store(48, Ordering::Release);
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        ch.in_use = true;
        ch.context_handle = c.handle;
        ch.node_ordinal = NODE;
        ch.test_client(5);
        ch.chan_handle = 7;
        ch.work_submit_token = 11;
        ch.gpfifo_va = 0x20000000 - 0x20000;
        ch.fence_pb_va = 0x20000000;
        ch.gpfifo_dma = Some(dma(0x2b000));
        ch.userd_dma = Some(dma(0x1000));
        let mut table = dma(65536);
        let engine = Engine {
            role: 0x1d,
            class: 0xcab5,
            flags: 0x1020e,
            preferred: true,
            bits: (1 << 25) | (1 << 45),
            cap66: true,
        };
        // This is the 17-node fixture, mapped to our compact paging node.
        let channel = Channel {
            node: 12,
            member: 0,
            flags: 0xed,
            registered_base: 0x30000000,
            mapped_bytes: 65536,
            reserved_target: 0x15000000,
            reserved_count: 96,
            tracking_base: Some(ch.fence_pb_va),
        };
        let b = Binding {
            engine,
            channel,
            capacity: 16384,
            pb_base: ch.fence_pb_va + 128,
            usable: 10176,
        };
        let mut layout = Layout::default();
        layout
            .initialize(
                Topology {
                    nodes: 17,
                    engines: 1,
                    members: 1,
                },
                16384,
                engine.bits,
                None,
            )
            .unwrap();
        // This fixture supplies a cold adapter, independently of the
        // channel binding below. Published-stream replay is already live.
        layout
            .cold_stores(table.size() as u64, |index, value| {
                inject(&mut table, 4 * index as usize, value);
            })
            .unwrap();
        assert_eq!(sample(&table, 0x3f0), 0xfeed);
        let mut pad = dma(0x2000);
        let paging = Paging::select(&[0x1d; 17], 12, engine.bits, 0x3200).unwrap();
        // Reject both in-range (including compact logical ordinal 5)
        // and out-of-range physical nodes before cold tracking_init.
        for wrong in [NODE, 2, 16, 17, u32::MAX] {
            let mut bad_binding = b;
            bad_binding.channel.node = wrong;
            let reg = Registration {
                binding: bad_binding,
                layout: layout.clone(),
                paging,
                cpu: core::ptr::NonNull::new(table.as_mut_ptr()).unwrap(),
                bytes: table.size(),
                padding: test_pad(&mut pad, b.channel.reserved_target).unwrap(),
                rows: 4,
                channel_flags: 0x1826,
            };
            assert_eq!(
                unsafe { ch.bind_primary(reg, Start::Cold) },
                Err(nv_win_core::scheduler::copy::primary::Failure::Ownership),
                "bind_primary physical node {wrong}"
            );
            assert!(!ch.primary_bound());
            assert_eq!(sample(ch.gpfifo_dma.as_ref().unwrap(), 0x20040), 0);
        }
        let reg = Registration {
            binding: b,
            layout,
            paging,
            cpu: core::ptr::NonNull::new(table.as_mut_ptr()).unwrap(),
            bytes: table.size(),
            padding: test_pad(&mut pad, b.channel.reserved_target).unwrap(),
            rows: 4,
            channel_flags: 0x1826,
        };
        unsafe { ch.bind_primary(reg, Start::Cold) }.unwrap();
        ch.ready = true;
        f(ctx, &mut c, &mut table, lane);
        unsafe {
            core::ptr::drop_in_place(ctx.hw_exec);
            ExFreePoolWithTag(ctx.hw_exec.cast(), NVWIN_POOL_TAG);
            ctx.bar0_map.unmap();
        }
        ctx.hw_exec = null_mut();
    });
}

fn sample(d: &DmaAllocation, byte: usize) -> u32 {
    assert!(byte + 4 <= d.size());
    unsafe { d.as_ptr().add(byte).cast::<u32>().read_volatile() }
}

fn inject(d: &mut DmaAllocation, byte: usize, value: u32) {
    assert!(byte + 4 <= d.size());
    unsafe {
        d.as_mut_ptr().add(byte).cast::<u32>().write_volatile(value);
    }
}

// Keep channel creation, scheduler table, actual WDDM callbacks and
// release on the same test thread and the same physical-provider mock.
impl WddmAdapterContext {
    pub(crate) fn with_test_adapter(f: impl FnOnce(&mut Self) + Send) {
        with_adapter(f);
    }

    pub(crate) fn check_registered_fill(
        &mut self,
        hw: &mut HwExecManager,
        bar: &mut MappedBar0,
        table: &mut DmaAllocation,
        pad: &DmaAllocation,
        device: u32,
    ) {
        self.preemption_caps.update_architecture(0x1b0, 2);
        let mut c = context(self);
        c.device = device as usize;
        c.handle = self.wddm_state.system_context().unwrap();
        c.node_ordinal = NODE;
        c.policy.class = 0;
        let root = hw.vaspaces[0].root_pd2_pa;
        self.wddm_state
            .publish_context_root(c.handle, root, 0x50004)
            .unwrap();
        let system = hw.installed_directory(0).unwrap();
        assert!(self.wddm_state.publish_installed(c.handle, system));
        assert_eq!(hw.find_channel(c.handle), Some(0));
        let lane = gp_lane(NODE, 0).unwrap();
        self.lanes[lane].submitted.store(48, Ordering::Release);
        self.lanes[lane].completed.store(48, Ordering::Release);
        let mut trace = InterruptTrace::default();
        set_trace(self, &mut trace);
        assert!(self.hw_exec.is_null());
        self.hw_exec = from_mut(hw);
        core::mem::swap(&mut self.bar0_map, bar);

        // A distinct canary detects a missing kick after the initial bind.
        self.bar0_map.write32(BELL, 0);
        let mut private = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(self, &mut c, &mut private, 49), 0);
        assert_eq!(self.d3d_q[0].sequence, 1);
        unsafe { service_deferred_submissions(self) };
        assert_eq!(self.d3d_q_head.load(Ordering::Acquire), 1);
        assert_eq!(self.bar0_map.read32(BELL), 0x400d0007);
        {
            let manager = unsafe { &*self.hw_exec };
            let ch = &manager.channels[0];
            let mapping = manager.queue_mapping(0).unwrap();
            let gp = unsafe { core::slice::from_raw_parts(mapping.as_ptr().cast::<u64>(), 102) };
            // 140e4c840 initial bind occupies entry zero and the first
            // four PB words. The cold group must preserve both.
            let pb = ch.fence_pb_va + 128;
            assert_eq!(gp[0], (16u64 << 40) | pb);
            assert_eq!(gp[1], (88u64 << 40) | (pb + 16));
            assert_eq!(gp[2], 1 << 63);
            // Resolve all repeated four-byte descriptors against the
            // same private mapping, independently of PB and scheduler.
            assert_eq!(pad.size(), 0x2000);
            for &entry in &gp[3..99] {
                assert_eq!(entry >> 40, 4);
                let offset = (entry & ((1 << 40) - 1)).checked_sub(0x15000000).unwrap();
                assert_eq!(offset, 0);
                assert_eq!(sample(pad, offset as usize), 0);
            }
            assert_eq!(sample(pad, 0x1ff8), 0x2001_0002);
            assert_eq!(gp[99], 0x540000400000);
            assert_eq!(gp[100], (24u64 << 40) | (pb + 104));
            assert_eq!(gp[101], 0);
            let work = self.tracking[lane].front().unwrap().work;
            assert_eq!((work.push_start, work.push_end), (4, 26));
            assert_eq!((work.first, work.last), (99, 100));
            assert_eq!(ch.gp_put, 101);
            assert_eq!(
                sample(ch.userd_dma.as_ref().unwrap(), USERD_GP_PUT as usize),
                101
            );
            let stream = unsafe {
                core::slice::from_raw_parts(mapping.as_ptr().add(0x20080).cast::<u32>(), 32)
            };
            assert_eq!(
                stream,
                &[
                    0x20018000, 0xcab5, 0x2001a000, 1, 0x20050017, 0x30000200, 0, 0, 0, 0x1003,
                    0x20050017, 0x30000640, 0, 1, 0, 1, 0x20050017, 0x300004f0, 0, 0xfeed, 0,
                    0x1000, 0x2001801e, 1, 0x2001800d, 0x28000000, 0x20038090, 0, 0x30000200, 1,
                    0x200180c0, 0x4c
                ]
            );
        }
        assert_eq!(sample(table, 0x4f0), 0xfeed);
        assert_eq!(sample(table, 0x200), 0);
        assert!(trace.packets.is_empty());
        // Synthetic device observations. Gate, early progress, a stale
        // receipt on another row, and the OS fence must never retire this.
        for (offset, value) in [
            (0x0a0, 1),
            (0x180, 1),
            (0x640, 1),
            (0x200, u32::MAX),
            (0x200, 49),
        ] {
            inject(table, offset, value);
            unsafe { service_deferred_submissions(self) };
            assert!(trace.packets.is_empty());
            assert_eq!(self.lanes[lane].completed.load(Ordering::Acquire), 48);
        }
        inject(table, 0x200, 1);
        unsafe {
            service_deferred_submissions(self);
            service_deferred_submissions(self);
        }
        assert_eq!(trace.packets.len(), 1);
        assert_eq!(&trace.packets[0][..4], &[1, 49, NODE, 0]);
        assert_eq!(self.lanes[lane].completed.load(Ordering::Acquire), 49);
        assert_eq!(self.tracking[lane].outstanding(), 0);
        assert_eq!(
            retained_directories(&self.paging_batches, &self.tracking),
            0
        );
        self.hw_exec = null_mut();
        core::mem::swap(&mut self.bar0_map, bar);
        self.dxgk_interface = DxgkInterface::empty();
        self.wddm_state.withdraw_context_root(c.handle);
    }
}

#[test]
fn fill_group_and_measured_receipt() {
    with_primary(|ctx, c, table, lane| {
        let mut trace = InterruptTrace::default();
        set_trace(ctx, &mut trace);
        let mut private = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(ctx, c, &mut private, 49), 0);
        assert_eq!(ctx.d3d_q[0].sequence, 1);
        unsafe { service_deferred_submissions(ctx) };
        assert_eq!(ctx.d3d_q_head.load(Ordering::Acquire), 1);
        let ch = unsafe { &(*ctx.hw_exec).channels[0] };
        let gp = unsafe {
            core::slice::from_raw_parts(ch.gpfifo_dma.as_ref().unwrap().as_ptr().cast::<u64>(), 100)
        };
        let work = ctx.tracking[lane].front().unwrap().work;
        assert_eq!((work.push_start, work.push_end), (0, 22));
        assert_eq!((work.first, work.last), (98, 99));
        assert_eq!(&gp[..2], &[0x580020000080, 1 << 63]);
        assert_eq!(&gp[2..98], &[0x40015000000; 96]);
        assert_eq!(&gp[98..], &[0x540000400000, 0x1800200000d8]);
        assert_eq!(
            sample(ch.userd_dma.as_ref().unwrap(), USERD_GP_PUT as usize),
            100
        );
        assert_eq!(ctx.bar0_map.read32(BELL), 11);
        let pb = ch.gpfifo_dma.as_ref().unwrap();
        assert_eq!(sample(pb, 0x20040), u32::MAX);
        let schedule =
            unsafe { core::slice::from_raw_parts(pb.as_ptr().add(0x20080).cast::<u32>(), 28) };
        assert_eq!(
            schedule,
            &[
                0x20050017, 0x30000180, 0, 0, 0, 0x1003, 0x20050017, 0x30000500, 0, 1, 0, 1,
                0x20050017, 0x300003f0, 0, 0xfeed, 0, 0x1000, 0x2001801e, 1, 0x2001800d,
                0x28000000, 0x20038090, 0, 0x30000180, 1, 0x200180c0, 0x4c
            ]
        );
        assert_eq!(sample(table, 0x180), 0);
        assert!(trace.packets.is_empty());
        // Early progress, gate, another row's receipt, OS fence, stale, and ahead.
        for (offset, value) in [
            (0x0a0, 1),
            (0x200, 1),
            (0x500, 1),
            (0x3f0, 0xfeed),
            (0x180, 49),
            (0x180, u32::MAX),
            (0x180, 2),
        ] {
            inject(table, offset, value);
            unsafe { service_deferred_submissions(ctx) };
            assert!(trace.packets.is_empty());
            assert_eq!(ctx.lanes[lane].completed.load(Ordering::Acquire), 48);
        }
        trace.fail_sync = true;
        inject(table, 0x180, 1);
        unsafe { service_deferred_submissions(ctx) };
        assert!(trace.packets.is_empty());
        assert!(ctx.tracking[lane].ready());
        assert_eq!(ctx.tracking[lane].cursors().processed, 0);
        trace.fail_sync = false;
        unsafe {
            service_deferred_submissions(ctx);
            service_deferred_submissions(ctx);
        }
        assert_eq!(ctx.tracking[lane].cursors().processed, 1);
        assert_eq!(trace.packets.len(), 1);
        assert_eq!(&trace.packets[0][..4], &[1, 49, NODE, 0]);
        assert_eq!(ctx.lanes[lane].completed.load(Ordering::Acquire), 49);
        assert_eq!(ctx.tracking[lane].cursors().cleaned, 1);
        assert_eq!(ctx.tracking[lane].outstanding(), 0);
    });
}

#[test]
fn discarded_node_zero_submission_does_not_block_paging_fifo() {
    with_primary(|ctx, c, table, lane| {
        let mut trace = InterruptTrace::default();
        set_trace(ctx, &mut trace);
        // Simulate a node-0 item queued at d3d_q[0] whose tracking record was
        // already discarded (e.g. by ResetEngine) before the consumer ran.
        let slot0 = &mut ctx.d3d_q[0];
        *slot0 = unsafe { core::mem::zeroed() };
        slot0.kind = scheduler::SUBMIT;
        slot0.ch = 999;
        slot0.node_ord = 0;
        slot0.eng_ord = 0;
        slot0.fence_id = 1;
        slot0.ticket = 1;
        ctx.lanes[0].queued.store(1, Ordering::Release);
        ctx.d3d_q_tail.store(1, Ordering::Release);

        // Enqueue an unrelated 84-byte paging fill behind it at d3d_q[1].
        let mut private = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(ctx, c, &mut private, 49), 0);
        assert_eq!(ctx.d3d_q_tail.load(Ordering::Acquire), 2);

        // Consumer must discard the dead node-0 head without fabricating any
        // node-0 completion, and immediately issue the paging fill behind it.
        unsafe { service_deferred_submissions(ctx) };
        assert_eq!(ctx.d3d_q_head.load(Ordering::Acquire), 2);
        assert_eq!(ctx.lanes[0].queued.load(Ordering::Acquire), 0);
        assert_eq!(ctx.lanes[0].completed.load(Ordering::Acquire), 0);
        assert_eq!(ctx.bar0_map.read32(BELL), 11);
        let ch = unsafe { &(*ctx.hw_exec).channels[0] };
        assert_eq!(ch.gp_put, 100);
        assert!(trace.packets.is_empty());

        // Real receipt at node-12 completion offset 0x180 retires fence 49.
        inject(table, 0x180, 1);
        unsafe {
            service_deferred_submissions(ctx);
            service_deferred_submissions(ctx);
        }
        assert_eq!(trace.packets.len(), 1);
        assert_eq!(&trace.packets[0][..4], &[1, 49, NODE, 0]);
        assert_eq!(ctx.lanes[lane].completed.load(Ordering::Acquire), 49);
    });
}

#[test]
fn permanently_rejected_primary_item_does_not_wedge_subsequent_paging() {
    with_primary(|ctx, c, table, lane| {
        let mut trace = InterruptTrace::default();
        set_trace(ctx, &mut trace);
        // Enqueue two paging fills; corrupt the first slot's indexed flag so
        // the primary_bound branch permanently rejects it.
        let mut p1 = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(ctx, c, &mut p1, 49), 0);
        ctx.d3d_q[0].indexed = true;
        let mut p2 = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(ctx, c, &mut p2, 50), 0);
        assert_eq!(ctx.d3d_q_tail.load(Ordering::Acquire), 2);

        unsafe { service_deferred_submissions(ctx) };
        assert_eq!(ctx.d3d_q_head.load(Ordering::Acquire), 2);
        assert_eq!(ctx.lanes[lane].queued.load(Ordering::Acquire), 0);
        // The permanently rejected first record is consumed without fabricating
        // completion; the second submission behind it is still issued, and
        // same-lane retirement refuses to skip past the rejected predecessor.
        assert!(ctx.tracking[lane].record(ctx.d3d_q[0].ticket).is_none());
        let second = ctx.tracking[lane].record(ctx.d3d_q[1].ticket).unwrap();
        assert!(second.issued);
        assert_eq!(ctx.bar0_map.read32(BELL), 11);
        assert!(trace.packets.is_empty());
        assert_eq!(ctx.lanes[lane].completed.load(Ordering::Acquire), 48);

        inject(table, 0x180, 2);
        unsafe {
            service_deferred_submissions(ctx);
            service_deferred_submissions(ctx);
        }
        assert!(trace.packets.is_empty());
        assert_eq!(ctx.lanes[lane].completed.load(Ordering::Acquire), 48);
    });
}

#[test]
fn unmappable_node_zero_submission_does_not_block_paging_fifo() {
    with_primary(|ctx, c, table, lane| {
        let mut trace = InterruptTrace::default();
        set_trace(ctx, &mut trace);
        // Set up a ready ordinary node-0 channel in slot 1 whose VA space has
        // no mapping for 0xdead_0000, so stage_group permanently fails.
        let mut pb0 = dma(0x2_0000);
        inject(&mut pb0, 0x40, 0);
        let mut sem0 = dma(0x1000);
        inject(&mut sem0, 0, 0);
        let sem0_va = sem0.as_ptr() as u64;
        let ch0 = unsafe { &mut (*ctx.hw_exec).channels[1] };
        ch0.in_use = true;
        ch0.ready = true;
        ch0.context_handle = 77;
        ch0.node_ordinal = 0;
        ch0.test_client(5);
        ch0.chan_handle = 9;
        ch0.work_submit_token = 13;
        ch0.gpfifo_va = 0x2100_0000;
        ch0.fence_pb_va = 0x2200_0000;
        ch0.gpfifo_dma = Some(dma(0x4_0000));
        ch0.fence_pb_dma = Some(pb0);
        ch0.sem_dma = Some(sem0);
        ch0.userd_dma = Some(dma(0x1000));
        ch0.sem_cpu_va.store(sem0_va, Ordering::Release);

        // Queue a node-0 D3D submission with an unmapped gp_va at d3d_q[0].
        let ticket0 = RecordSource {
            paging: None,
            policy: nv_win_core::wddm_state::context::Policy {
                class: 0,
                grants: 0,
                primary_flags: 0,
                limit_ms: 2000,
            },
            kind: 0,
            present: true,
            contextless: false,
        }
        .queue(&ctx.lanes[0], &mut ctx.tracking[0], 1, 1, 77, true)
        .expect("lane 0 tracking has room for test submission");
        let slot0 = &mut ctx.d3d_q[0];
        *slot0 = unsafe { core::mem::zeroed() };
        slot0.kind = scheduler::SUBMIT;
        slot0.ch = 77;
        slot0.node_ord = 0;
        slot0.eng_ord = 0;
        slot0.fence_id = 1;
        slot0.sequence = 1;
        slot0.ticket = ticket0;
        slot0.gp_va = 0xdead_0000;
        slot0.gp_count = 1;
        ctx.lanes[0].queued.store(1, Ordering::Release);
        ctx.d3d_q_tail.store(1, Ordering::Release);

        // Queue an unrelated 84-byte paging fill behind it at d3d_q[1].
        let mut private = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(ctx, c, &mut private, 49), 0);
        assert_eq!(ctx.d3d_q_tail.load(Ordering::Acquire), 2);

        // Consumer must reject and consume node 0's unmappable submission
        // without fabricating completion, and dispatch the paging fill behind it.
        unsafe { service_deferred_submissions(ctx) };
        assert_eq!(ctx.d3d_q_head.load(Ordering::Acquire), 2);
        assert_eq!(ctx.lanes[0].queued.load(Ordering::Acquire), 0);
        assert_eq!(ctx.lanes[0].completed.load(Ordering::Acquire), 0);
        assert_eq!(ctx.bar0_map.read32(BELL), 11);
        let ch = unsafe { &(*ctx.hw_exec).channels[0] };
        assert_eq!(ch.gp_put, 100);
        assert!(trace.packets.is_empty());

        inject(table, 0x180, 1);
        unsafe {
            service_deferred_submissions(ctx);
            service_deferred_submissions(ctx);
        }
        assert_eq!(trace.packets.len(), 1);
        assert_eq!(&trace.packets[0][..4], &[1, 49, NODE, 0]);
        assert_eq!(ctx.lanes[lane].completed.load(Ordering::Acquire), 49);
    });
}

#[test]
fn partial_primary_publication_blocks_software_reset() {
    with_primary(|ctx, c, _table, lane| {
        ctx.adapter.lifecycle = nv_win_core::gpu::AdapterLifecycle::Started;
        ctx.access.bind();
        let mut trace = InterruptTrace::default();
        set_trace(ctx, &mut trace);
        let mut private = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(ctx, c, &mut private, 49), 0);
        // Stall after prefix PUT so producer.busy() is true.
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        inject(ch.gpfifo_dma.as_mut().unwrap(), 0x20040, 5);
        unsafe { service_deferred_submissions(ctx) };
        let ch = unsafe { &(*ctx.hw_exec).channels[0] };
        assert_eq!(ch.gp_put, 1);
        // Even if tracking records were cleared separately, pending_channel_dma
        // must still observe the live partial primary publication and block
        // ResetFromTimeout from discarding FIFO state.
        ctx.tracking[lane].discard();
        assert!(!ctx.tracking[lane].unresolved_dma());
        assert_eq!(
            unsafe { dxgk_ddi_reset_from_timeout(from_mut(ctx).cast()) },
            NtStatus::UNSUCCESSFUL.raw()
        );
        assert_eq!(ctx.d3d_q_head.load(Ordering::Acquire), 0);
        assert_eq!(ctx.d3d_q_tail.load(Ordering::Acquire), 1);
    });
}

#[test]
fn legacy_dispatch_replaces_indexed_identity_on_the_physical_lane_only() {
    use nv_win_core::{scheduler::publication::Cache, wddm_state::GP_PRODUCER};
    for (defer, work, present) in [
        (false, true, true),
        (true, true, true),
        (true, true, false),
        (false, false, true),
    ] {
        with_adapter(move |ctx| {
            let bar = PciResourceBar {
                physical_address: 0x10000,
                size: 0x1000000,
                ..Default::default()
            };
            ctx.bar0_map = unsafe { MappedBar0::map(bar) }.unwrap();
            ctx.hw_exec = unsafe { HwExecManager::alloc_uninit() };
            assert!(!ctx.hw_exec.is_null());
            let mut c = context(ctx);
            c.physical_adapter = 2;
            let lane = gp_lane(c.node_ordinal, c.physical_adapter).unwrap();
            let hw = unsafe { &mut *ctx.hw_exec };
            let ch = &mut hw.channels[0];
            ch.in_use = present;
            ch.ready = true;
            ch.context_handle = c.handle;
            ch.test_client(5);
            ch.chan_handle = 7;
            ch.siblings[GP_PRODUCER].chan_handle = 11;
            ch.work_submit_token = 13;
            ch.gpfifo_dma = Some(dma(0x2b000));
            ch.userd_dma = Some(dma(0x1000));
            ch.fence_pb_va = 0x20000000;
            ch.fence_pb_dma = Some(dma(0x10000));
            ch.sem_va = 0x21000000;
            let mut sem = dma(4096);
            ch.sem_cpu_va
                .store(sem.as_mut_ptr() as u64, Ordering::Release);
            ch.sem_dma = Some(sem);
            hw.publish_channel(lane, 0, true, 17, 33);
            let prior = Cache {
                owner: 17,
                context: 33,
                client: 5,
                channel: 11,
            };
            assert_eq!(hw.cached_pair(lane), prior);
            let mut a: DxgkArgSubmitCommand = unsafe { core::mem::zeroed() };
            a.h_context = from_mut(&mut c).cast();
            a.dma_buffer_virtual_address = 0x400000;
            a.dma_buffer_size = if work { 84 } else { 0 };
            a.dma_buffer_submission_end_offset = a.dma_buffer_size;
            a.submission_fence_id = 1;
            ctx.gsp_lock.word.store(u32::from(defer), Ordering::Release);
            assert_eq!(
                unsafe { dxgk_ddi_submit_command(from_mut(ctx).cast(), &a) },
                0
            );
            if defer {
                assert_eq!(unsafe { (*ctx.hw_exec).cached_pair(lane) }, prior);
                ctx.gsp_lock.word.store(0, Ordering::Release);
                unsafe {
                    service_deferred_submissions(ctx);
                }
            }
            let hw = unsafe { &*ctx.hw_exec };
            let expected = if work && present {
                assert_eq!(hw.channels[0].gp_put, 2);
                Cache {
                    owner: c.device,
                    context: c.handle,
                    client: 5,
                    channel: 7,
                }
            } else {
                prior
            };
            assert_eq!(hw.cached_pair(lane), expected);
            assert_eq!(hw.cached_pair(0), Cache::default());
            unsafe {
                core::ptr::drop_in_place(ctx.hw_exec);
                ExFreePoolWithTag(ctx.hw_exec.cast(), NVWIN_POOL_TAG);
                ctx.bar0_map.unmap();
            }
            ctx.hw_exec = null_mut();
        });
    }
}

#[test]
fn a_partial_publication_is_pinned_and_resumes_once() {
    with_primary(|ctx, c, table, lane| {
        let mut trace = InterruptTrace::default();
        set_trace(ctx, &mut trace);
        let mut private = [0u8; paging::PRIVATE_SIZE];
        assert_eq!(enqueue_paging_fill(ctx, c, &mut private, 49), 0);
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        inject(ch.gpfifo_dma.as_mut().unwrap(), 0x20040, 5);
        unsafe {
            service_deferred_submissions(ctx);
        }
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        assert_eq!(ch.gp_put, 1);
        assert_eq!(ctx.d3d_q_head.load(Ordering::Acquire), 0);
        assert_eq!(ctx.lanes[lane].queued.load(Ordering::Acquire), 1);
        assert!(ctx.tracking[lane].unresolved_dma());
        let first = ctx.tracking[lane].front().unwrap();
        assert!(!first.issued && !first.finished && first.channel == 7);
        assert_eq!(first.work, Default::default());
        let time = first.issue_ticks;
        let pair = |ctx: &WddmAdapterContext| unsafe { (*ctx.hw_exec).cached_pair(lane) };
        assert_eq!(pair(ctx), Default::default());
        inject(table, 0x180, 1);
        unsafe {
            service_deferred_submissions(ctx);
        }
        assert!(!ctx.tracking[lane].ready());
        assert!(trace.packets.is_empty());
        inject(table, 0x180, 0);
        let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
        inject(ch.gpfifo_dma.as_mut().unwrap(), 0x20040, 128);
        unsafe {
            service_deferred_submissions(ctx);
        }
        let ch = unsafe { &(*ctx.hw_exec).channels[0] };
        assert_eq!(ch.gp_put, 100);
        assert_eq!(ctx.d3d_q_head.load(Ordering::Acquire), 1);
        let first = ctx.tracking[lane].front().unwrap();
        assert!(first.issued && !first.finished);
        assert_eq!(first.issue_ticks, time);
        assert_eq!((first.work.push_start, first.work.push_end), (0, 22));
        assert_eq!((first.work.first, first.work.last), (98, 99));
        let accepted = nv_win_core::scheduler::publication::Cache {
            owner: c.device,
            context: c.handle,
            client: 5,
            channel: 7,
        };
        assert_eq!(pair(ctx), accepted);
        assert!(trace.packets.is_empty());
        inject(table, 0x180, 1);
        unsafe {
            service_deferred_submissions(ctx);
        }
        assert_eq!(trace.packets, [[1, 49, NODE, 0, 0, 0]]);
        assert_eq!(pair(ctx), accepted);
    });
}

#[path = "../../src/nvidia/examples/compare_paging/input.rs"]
mod input;

#[derive(Default, Debug)]
struct Comparison {
    groups: usize,
    work: usize,
    markers: u32,
    slots: usize,
    words: usize,
    gp_differences: usize,
    pb_differences: usize,
    first_slot: Option<usize>,
    first_word: Option<usize>,
    premature: usize,
    publication_faults: usize,
}
fn compare<T: PartialEq>(first: &mut Option<usize>, actual: &[T], expected: &[T]) -> usize {
    (0..actual.len().max(expected.len()))
        .filter(|&i| {
            if actual.get(i) == expected.get(i) {
                return false;
            }
            first.get_or_insert(i);
            true
        })
        .count()
}

// A fresh hardware executor and mock storage for each observation. Feed
// only the request side into the production worker. Compare the response
// after publication, without reading work commands or supplying a receipt.
fn replay(ctx: &mut WddmAdapterContext, line: &str, r: &mut Comparison) -> Option<()> {
    let (row, fence) = line.trim_end().rsplit_once(' ')?;
    let fence = fence.parse::<u32>().ok()?;
    let a = input::parse(row)?;
    let b = Binding {
        channel: a.channel,
        engine: a.engine,
        capacity: a.capacity,
        pb_base: a.pb_base,
        usable: a.usable,
    };
    let raw = a.channel.tracking_base?;
    if a.capacity != 16384
        || a.capacity_words != 16384
        || a.usable != 10176
        || a.channel.flags != 0xed
        || a.channel.reserved_count != 96
        || a.engine.flags != 0x1020e
        || a.engine.role != 0x1d
        || a.engine.class != 0xcab5
        || !a.engine.preferred
        || a.topology.members != 1
        || a.topology.engines != 1
        || a.channel.member != 0
        || a.channel.node >= a.topology.nodes
        || a.topology.nodes > 32
        || !a.engine.cap66
        || a.pb_base != raw.checked_add(128)?
        || a.work.is_empty()
        || fence == 0
    {
        return None;
    }
    let mut layout = Layout::default();
    layout
        .initialize(a.topology, a.capacity_words, a.engine.bits, None)
        .ok()?;
    // Only compare traffic through the first response. There is no
    // speculative preceding completion or GPU execution on this device.
    let mut pad = dma(0x2000);
    let padding = test_pad(&mut pad, b.channel.reserved_target)?;
    let mut storage = dma(65536);
    let c = context(ctx);
    let index = gp_lane(NODE, 0)?;
    ctx.hw_exec = unsafe { HwExecManager::alloc_uninit() };
    assert!(!ctx.hw_exec.is_null());
    let ch = unsafe { &mut (*ctx.hw_exec).channels[0] };
    ch.in_use = true;
    ch.context_handle = c.handle;
    ch.node_ordinal = NODE;
    ch.test_client(5);
    ch.chan_handle = 7;
    ch.work_submit_token = 11;
    ch.gpfifo_va = raw.checked_sub(0x20000)?;
    ch.fence_pb_va = raw;
    ch.gpfifo_dma = Some(dma(0x2b000));
    ch.userd_dma = Some(dma(0x1000));
    inject(ch.gpfifo_dma.as_mut().unwrap(), 0x20040, u32::MAX);
    inject(
        ch.userd_dma.as_mut().unwrap(),
        USERD_GP_PUT as usize,
        a.first,
    );
    ch.gp_put = a.first;
    let roles = [0x1d; 32];
    let paging = Paging::select(
        &roles[..a.topology.nodes as usize],
        a.channel.node,
        a.engine.bits,
        0x3200,
    )?;
    let reg = Registration {
        binding: b,
        layout,
        paging,
        cpu: core::ptr::NonNull::new(storage.as_mut_ptr()).unwrap(),
        bytes: storage.size(),
        padding,
        rows: 4,
        channel_flags: 0x1826,
    };
    let ok = unsafe {
        ch.bind_primary(
            reg,
            Start::Published {
                put: a.first,
                cursor: a.cursor,
                free: 0,
            },
        )
    }
    .is_ok();
    if ok {
        ch.ready = true;
        ctx.bar0_map.write32(BELL, 0);
        ctx.lanes[index] = SchedulerLane::new();
        ctx.tracking[index].clear();
        ctx.d3d_q_head.store(0, Ordering::Release);
        let source = RecordSource {
            paging: Some(paging::completion::Snapshot {
                directories: 0,
                sequence: 0,
                callback: true,
            }),
            policy: nv_win_core::wddm_state::context::Policy {
                class: 0,
                grants: 0,
                primary_flags: 4,
                limit_ms: 2000,
            },
            kind: 0,
            present: true,
            contextless: false,
        };
        let slot = &mut ctx.d3d_q[0];
        *slot = unsafe { core::mem::zeroed() };
        for (out, d) in slot.pre_gp.iter_mut().zip(&a.work) {
            *out = d.0;
        }
        slot.pre_n = a.work.len() as u16;
        slot.kind = scheduler::SUBMIT;
        slot.ticket = source
            .queue(
                &ctx.lanes[index],
                &mut ctx.tracking[index],
                a.seq,
                fence,
                c.handle,
                true,
            )
            .expect("lane tracking has room for test submission");
        slot.sequence = a.seq;
        slot.lane = index as u8;
        slot.ch = c.handle;
        slot.node_ord = NODE;
        slot.fence_id = fence;
        ctx.lanes[index].queued.store(1, Ordering::Release);
        ctx.d3d_q_tail.store(1, Ordering::Release);
        unsafe { service_deferred_submissions(ctx) };
        let ch = unsafe { &(*ctx.hw_exec).channels[0] };
        let next = sample(ch.userd_dma.as_ref().unwrap(), USERD_GP_PUT as usize);
        let count = next.wrapping_sub(a.first) & (a.capacity - 1);
        let p = ch.gpfifo_dma.as_ref().unwrap().as_ptr().cast::<u64>();
        let gp = (0..count)
            .map(|i| unsafe { p.add(((i + a.first) % a.capacity) as usize).read_volatile() })
            .collect::<std::vec::Vec<_>>();
        let at = if a.usable - a.cursor <= 120 {
            0
        } else {
            a.cursor as usize
        };
        let pb = ch.gpfifo_dma.as_ref().unwrap();
        let words = (0..28)
            .map(|i| sample(pb, 0x20080 + 4 * (at + i)))
            .collect::<std::vec::Vec<_>>();
        r.groups += 1;
        r.work += a.work.len();
        r.markers += a.markers;
        r.slots += gp.len();
        r.words += words.len();
        r.gp_differences += compare(&mut r.first_slot, &gp, &a.slots);
        r.pb_differences += compare(&mut r.first_word, &words, &a.observed);
        r.premature += usize::from(
            ctx.tracking[index].ready() || ctx.lanes[index].completed.load(Ordering::Acquire) != 0,
        );
        r.publication_faults += usize::from(
            next >= a.capacity
                || next != ch.gp_put
                || ctx.bar0_map.read32(BELL) != 11
                || ctx.d3d_q_head.load(Ordering::Acquire) != 1
                || !ctx.tracking[index].unresolved_dma(),
        );
    }
    unsafe {
        core::ptr::drop_in_place(ctx.hw_exec);
        ExFreePoolWithTag(ctx.hw_exec.cast(), NVWIN_POOL_TAG);
    }
    ctx.hw_exec = null_mut();
    ok.then_some(())
}

#[test]
fn primary_stream() {
    use std::io::{BufRead, Read};
    with_adapter(|ctx| {
        let bar = PciResourceBar {
            physical_address: 0x10000,
            size: 0x1000000,
            ..Default::default()
        };
        ctx.bar0_map = unsafe { MappedBar0::map(bar) }.unwrap();
        let mut r = Comparison::default();
        if std::env::var_os("NVWIN_PRIMARY_STREAM").is_some() {
            let mut input = std::io::stdin().lock();
            loop {
                let mut line = std::string::String::new();
                let n = input.by_ref().take(50001).read_line(&mut line).unwrap();
                if n == 0 {
                    break;
                }
                assert!(
                    n <= 50000 && line.ends_with('\n') && replay(ctx, &line, &mut r).is_some(),
                    "invalid or unsupported observation"
                );
            }
            std::println!("WORKER {r:?}");
            assert!(
                r.groups > 0
                    && r.gp_differences + r.pb_differences + r.premature + r.publication_faults
                        == 0
            );
        } else {
            let mut v = input::sample();
            v.push(49);
            let line = |v: &[u64]| {
                v.iter()
                    .map(std::string::ToString::to_string)
                    .collect::<std::vec::Vec<_>>()
                    .join(" ")
            };
            replay(ctx, &line(&v), &mut r).unwrap();
            assert_eq!((r.groups, r.work, r.slots, r.words), (1, 3, 102, 28));
            assert_eq!(
                r.gp_differences + r.pb_differences + r.premature + r.publication_faults,
                0
            );
            // Alter each end of both observations, preserving request.
            let pb = 27 + v[26] as usize + 1;
            let gp = pb + 28 + 1;
            for i in [pb, pb + 27, gp, gp + 101] {
                v[i] ^= 1;
                let mut bad = Comparison::default();
                replay(ctx, &line(&v), &mut bad).unwrap();
                v[i] ^= 1;
                assert_eq!(bad.gp_differences + bad.pb_differences, 1);
                if i >= gp {
                    assert_eq!(bad.first_slot, Some(i - gp));
                } else {
                    assert_eq!(bad.first_word, Some(i - pb));
                }
            }
            assert!(replay(ctx, &line(&v[..v.len() - 1]), &mut r).is_none());
        }
        unsafe {
            ctx.bar0_map.unmap();
        }
    });
}
