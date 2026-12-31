//! Exercise the same volatile accessors, queue and dispatcher as the KMD
//! with BAR and coherent allocations backed only by the host test heap.
use super::*;

struct Fixture {
    session: *mut GspRuntimeSession,
    bar: MappedBar0,
}
impl Fixture {
    fn new() -> Self {
        Self::with_bar(0x112000)
    }
    fn with_bar(size: u32) -> Self {
        let session = unsafe { GspRuntimeSession::alloc_uninit() };
        assert!(!session.is_null());
        let bar = unsafe {
            MappedBar0::map(PciResourceBar {
                bar_index: 0,
                flags: 0,
                physical_address: 0x1000,
                size: size.into(),
            })
        }
        .unwrap();
        let fixture = Self { session, bar };
        let s = unsafe { &mut *fixture.session };
        s.shm_dma = unsafe {
            DmaAllocation::alloc_coherent(s.queues.total_bytes() as usize, DEFAULT_DMA_MAX_PHYS)
        };
        assert!(s.shm_dma.is_some());
        fixture
    }
    fn page(&mut self, slot: u32) -> &mut [u8] {
        let s = unsafe { &mut *self.session };
        let off = s.queues.msgq_entry(slot) as usize;
        let mem = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
        &mut mem[off..off + MSG_PAGE_BYTES]
    }
    fn inject(&mut self, slot: u32, seq: u32) {
        let rpc = RpcHeader::request(func::GSP_RM_CONTROL, 1, seq, 0);
        pack_message_620(
            self.page(slot),
            NVDM_TYPE_RM_RPC,
            &rpc,
            &[0xcd],
            false,
            None,
        )
        .unwrap();
    }
    fn receive(&mut self) -> Result<Option<Msg620>, NvStatus> {
        unsafe { &mut *self.session }.recv_msg_620(&mut self.bar, 0)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            self.bar.unmap();
            GspRuntimeSession::destroy(self.session);
        }
    }
}

impl GspRuntimeSession {
    pub(crate) fn mock_subscription(&mut self) {
        assert!(self.rusd_dma.is_none());
        self.rusd_dma =
            unsafe { DmaAllocation::alloc_coherent(GSP_PAGE as usize, DEFAULT_DMA_MAX_PHYS) };
        self.ready = true;
        self.rusd_polling = true;
    }

    pub(crate) fn mock_shared_readings(&mut self, temp_stamp: u64) {
        let buf = unsafe { self.rusd_dma.as_mut().unwrap().as_bytes_mut() };
        buf[0x48..0x50].copy_from_slice(&1u64.to_le_bytes());
        buf[0x54..0x58].copy_from_slice(&180_000u32.to_le_bytes());
        buf[0x5c..0x60].copy_from_slice(&405_000u32.to_le_bytes());
        buf[0x64..0x68].copy_from_slice(&600_000u32.to_le_bytes());
        buf[0x8f8..0x900].copy_from_slice(&1u64.to_le_bytes());
        buf[0x904..0x908].copy_from_slice(&575_000u32.to_le_bytes());
        buf[0x908..0x910].copy_from_slice(&temp_stamp.to_le_bytes());
        buf[0x910..0x914].copy_from_slice(&(42u32 << 8).to_le_bytes());
        buf[0x9c0..0x9c8].copy_from_slice(&1u64.to_le_bytes());
        buf[0x9c8..0x9cc].copy_from_slice(&150_000u32.to_le_bytes());
    }
}

#[test]
fn shared_readings_require_the_whole_subscription_and_a_live_session() {
    use nv_win_core::gpu::gsp_rpc::{RmControlHeader, RM_CONTROL_HEADER_BYTES};
    for rejected in [None, Some(0), Some(1), Some(2)] {
        let mut f = Fixture::new();
        let count = rejected.unwrap_or(2) + 1;
        for slot in 0..=count {
            let cmd = if slot == 0 || slot == count {
                0x2080_0afe
            } else {
                0x2080_0aff
            };
            let mut hdr = RmControlHeader::request(11, 22, cmd, 0, 0);
            if rejected == Some(slot) {
                hdr.status = NvStatus::NOT_SUPPORTED.0;
            }
            let mut body = [0; RM_CONTROL_HEADER_BYTES];
            hdr.encode(&[], &mut body).unwrap();
            let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, body.len() as u32, slot, 0);
            rpc.rpc_result = 0;
            pack_message_620(f.page(slot), NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        }
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, count);
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 11;
        s.internal_subdevice = 22;
        let result = unsafe { s.start_readings(&mut f.bar) };
        assert_eq!(
            result,
            rejected.map_or(Ok(()), |_| Err(NvStatus::NOT_SUPPORTED))
        );
        assert_eq!(s.shared_temperature(), None);
        assert_eq!(s.shared_power_deci_pct(), None);
        let dma = s.rusd_dma.as_ref().unwrap().phys_addr();
        s.mock_shared_readings(1);
        let commands = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
        for slot in 0..count {
            let off =
                s.queues.cmdq_entry(slot) as usize + MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
            let expected = match slot {
                0 => rusd::init_params(true, dma),
                _ => rusd::set_data_poll_params(rusd::PollRequest {
                    mask: if slot == 1 { 0 } else { 0x5f },
                    interval_ms: 250,
                }),
            };
            let p = off + RM_CONTROL_HEADER_BYTES;
            assert_eq!(commands[p..p + 16], expected);
        }
        assert_eq!(s.shared_temperature(), rejected.is_none().then_some(420));
        assert_eq!(s.shared_power_deci_pct(), rejected.is_none().then_some(260));
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, count + 1);
        s.stop_readings(&mut f.bar);
        assert!(s.rusd_dma.is_some());
        assert_eq!(s.shared_temperature(), None);
        assert_eq!(s.shared_power_deci_pct(), None);
        let off = s.queues.cmdq_entry(count) as usize + MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
        let commands = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
        let p = off + RM_CONTROL_HEADER_BYTES;
        assert_eq!(
            &commands[off + 8..off + 12],
            &rusd::CMD_INIT_USER_SHARED_DATA.to_le_bytes()
        );
        assert_eq!(commands[p..p + 16], [0; 16]);
        s.ready = false;
        assert_eq!(s.shared_temperature(), None);
        assert_eq!(s.shared_power_deci_pct(), None);
        s.release_inactive();
        assert!(s.rusd_dma.is_none());
    }
}

#[test]
fn stale_then_fresh_releases_both_dma_slots_in_one_call() {
    let mut f = Fixture::new();
    f.inject(0, 1);
    f.inject(1, 2);
    f.page(0)[..4].copy_from_slice(&MCTP_MAGIC_SEEN.to_le_bytes());
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);
    assert!(matches!(f.receive(),Ok(Some(Msg620::Rpc(h,1)))if h.sequence==2));
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 2);
    assert_eq!(&f.page(1)[..4], &MCTP_MAGIC_SEEN.to_le_bytes());
}

#[test]
fn bad_rpc_body_does_not_steal_the_next_completion() {
    let mut f = Fixture::new();
    f.inject(0, 7);
    f.inject(1, 8);
    f.page(0)[MSG_ELEM_HDR_620_NO_ENC + 4] ^= 1;
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);
    assert!(matches!(f.receive(), Err(NvStatus::INVALID_DATA)));
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 1);
    assert_eq!(&f.page(0)[..4], &MCTP_MAGIC_SEEN.to_le_bytes());
    assert!(matches!(f.receive(),Ok(Some(Msg620::Rpc(h,1)))if h.sequence==8));
}

#[test]
fn malformed_transport_releases_one_unmarked_page() {
    let mut f = Fixture::new();
    f.inject(0, 0);
    f.page(0)[4..8].fill(0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    assert!(matches!(f.receive(), Err(NvStatus(0x3a))));
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 1);
    assert_eq!(
        &f.page(0)[..4],
        &nv_win_core::gpu::gsp_rpc::MCTP_MAGIC.to_le_bytes()
    );
}

#[test]
fn two_turns_publish_all_63_slots_and_do_not_overwrite_an_unread_page() {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    let cap = s.queues.command_count;
    assert_eq!(cap, 63);
    for seq in 0..cap {
        assert_eq!(
            s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[seq as u8]),
            Ok(seq)
        );
    }
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), cap);
    f.bar.write32(NV_PGSP_CMDQ_TAIL_0, 0xffffeeee);
    assert_eq!(
        s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[0xff]),
        Err(NvStatus(3))
    );
    assert_eq!(s.rpc_seq, cap + 1);
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), cap);
    let first = s.queues.cmdq_entry(0) as usize;
    let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    assert_eq!(mem[first + MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES], 0);
    f.bar.write32(NV_PGSP_CMDQ_TAIL_0, cap);
    for seq in cap + 1..=2 * cap {
        assert_eq!(
            s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[seq as u8]),
            Ok(seq)
        );
    }
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 2 * cap);
}

// Synthetic plaintext GSP messages, with no PCI or firmware access.
// Exercise the same queue, caller buffer and result as the miniport.
const METHOD: u32 = 0x906f_0102;
fn control_exchange(
    cmd: u32,
    rm: u32,
    flags: u32,
    returned: u32,
    transport: u32,
) -> (Result<NvStatus, NvStatus>, [u8; 16], [u32; 10]) {
    const H: usize = 0x28;
    let mut f = Fixture::new();
    let mut body = [0u8; H + 16];
    for (i, v) in [11, 22, cmd, rm, returned, flags, 0x800, 0]
        .iter()
        .enumerate()
    {
        body[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
    }
    body[H..].fill(0xcc);
    let first = body.len();
    let mut r = RpcHeader::request(func::GSP_RM_CONTROL, first as u32, 0, 0);
    r.rpc_result = transport;
    pack_message_620(f.page(0), NVDM_TYPE_RM_RPC, &r, &body[..first], false, None).unwrap();
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    let s = unsafe { &mut *f.session };
    s.ready = true;
    let mut arg = [0x5a; 16];
    let status = s.forward_rm_control_obj_live(&mut f.bar, 11, 22, cmd, &mut arg);
    let start = s.queues.cmdq_entry(0) as usize + MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
    let mem = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
    let header = core::array::from_fn(|i| {
        u32::from_le_bytes(mem[start + i * 4..start + i * 4 + 4].try_into().unwrap())
    });
    (status, arg, header)
}

#[test]
fn failed_inline_control_preserves_the_input_without_return_data() {
    let (result, data, _) = control_exchange(METHOD, 0x56, 2, 16, 0);
    assert_eq!((result, data), (Ok(NvStatus(0x56)), [0x5a; 16]));
}

#[test]
fn failed_segmented_control_checks_the_same_return_bit() {
    for flags in [0, 1, 2, 3] {
        long_control(false, 0, 0, 0x57, flags);
    }
}

#[test]
fn error_copyback_method_has_an_explicit_request_bit() {
    for (cmd, expected) in [(METHOD, 0), (0x0073_0108, 1), (0xa084_0105, 1)] {
        let (result, data, header) = control_exchange(cmd, 0x56, 1, 16, 0);
        assert_eq!((result, data), (Ok(NvStatus(0x56)), [0xcc; 16]));
        assert_eq!(header, [11, 22, cmd, 0, 16, expected, 0, 0, 0, 0]);
    }
}

#[test]
fn flat_copyback_uses_the_complete_request_extent() {
    let (result, data, _) = control_exchange(METHOD, 0, 0, 4, 0);
    assert_eq!((result, data), (Ok(NvStatus::OK), [0xcc; 16]));
}

#[test]
fn generic_control_uses_transport_status_before_method_copyback() {
    for (raw, want) in [
        (0x56, 0x56),
        (0xff10_0009, 0xff10_0009),
        (0xff00_0000, 0xffff),
        (u32::MAX, 0xffff),
    ] {
        let (result, data, _) = control_exchange(METHOD, 0, 1, 16, raw);
        assert_eq!((result, data), (Ok(NvStatus(want)), [0x5a; 16]));
    }
}

#[test]
fn trial_reply_clock_is_opt_in_and_follows_the_published_request() {
    use crate::host::QPC_READS;
    use crate::hw_exec::EXP_GIVEN;
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    for (mask, spin) in [
        (0, false),
        (0x2000_0000, true),
        (0x4000_0000, false),
        (0x6000_0000, true),
        (0x0800_0000, false),
        (0x6800_0000, false),
    ] {
        EXP_GIVEN.set(Some(mask));
        let before = QPC_READS.get();
        s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[1])
            .unwrap();
        assert_eq!(QPC_READS.get() != before, spin, "TX {mask:x}");
        EXP_GIVEN.set(Some(mask ^ 0x2000_0000));
        let before = QPC_READS.get();
        assert!(matches!(s.recv_msg_620(&mut f.bar, 0), Ok(None)));
        assert_eq!(QPC_READS.get(), before);
        assert!(matches!(s.recv_msg_620(&mut f.bar, 3), Ok(None)));
        assert_eq!(QPC_READS.get() != before, spin, "RX {mask:x}");
    }
    EXP_GIVEN.set(None);
}

#[test]
fn polling_ends_at_the_request_budget_and_stays_asleep_across_slices() {
    use crate::host::{set_ticks, trace_begin, trace_end, QPC_READS, QPC_STEP};
    use crate::hw_exec::EXP_GIVEN;
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    EXP_GIVEN.set(Some(0x2000_0000));
    set_ticks(0);
    s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[1])
        .unwrap();
    // At 10 MHz, start one microsecond before cutoff and advance 1 us per poll.
    set_ticks((i64::from(REPLY_SPIN_US.load(Ordering::Relaxed)) - 1) * 10);
    QPC_STEP.set(10);
    let before = QPC_READS.get() as usize;
    trace_begin();
    assert!(matches!(s.recv_msg_620(&mut f.bar, 5), Ok(None)));
    assert_eq!(trace_end(), [(9, before + 2, 0), (9, before + 3, 0)]);
    trace_begin();
    assert!(matches!(s.recv_msg_620(&mut f.bar, 3), Ok(None)));
    assert_eq!(trace_end(), [(9, before + 5, 0), (9, before + 6, 0)]);
    QPC_STEP.set(0);
    set_ticks(0);
    EXP_GIVEN.set(None);
}

#[test]
fn expired_pause_leaves_the_late_reply_for_a_zero_wait_drain() {
    crate::hw_exec::EXP_GIVEN.set(Some(0x2000_0000));
    let mut f = Fixture::new();
    f.inject(0, 0);
    let s = unsafe { &mut *f.session };
    crate::host::set_ticks(0);
    assert_eq!(
        s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[1]),
        Ok(0)
    );
    assert_eq!(
        s.reply_spin_until_us,
        u64::from(REPLY_SPIN_US.load(Ordering::Relaxed))
    );
    crate::host::reply_after_first_poll(1);
    // The host clock advances 1 us per read: start, pre-pause, expiry.
    assert!(matches!(s.recv_msg_620(&mut f.bar, 2), Ok(None)));
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_TAIL_0), 1);
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 0);
    assert!(matches!(f.receive(), Ok(Some(Msg620::Rpc(_, 1)))));
    assert!(matches!(f.receive(), Ok(None)));
}

#[test]
fn failed_rpc_send_consumes_the_sequence_and_keeps_the_ring_cursor() {
    crate::hw_exec::EXP_GIVEN.set(Some(0x2000_0000));
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    for n in 0..s.queues.command_count {
        assert_eq!(
            s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[1]),
            Ok(n)
        );
    }
    let head = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
    let until = s.reply_spin_until_us;
    let reads = crate::host::QPC_READS.get();
    crate::host::set_ticks(100_000);
    s.rpc_seq = u32::MAX;
    assert_eq!(
        s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[1]),
        Err(NvStatus(3))
    );
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), head);
    assert_eq!(s.reply_spin_until_us, until);
    // Only the existing GspTxWait log timestamp.
    assert_eq!(crate::host::QPC_READS.get(), reads + 1);
    crate::host::set_ticks(0);
    assert_eq!(s.rpc_seq, 0);
}

fn expect_fragments(len: usize) {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.rpc_seq = u32::MAX;
    for (i, b) in s.wire_buf[..len].iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let result = s.push_wire_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, len);
    assert_eq!(result, Ok(u32::MAX));
    let mut page = 0;
    let mut pos = 0;
    let mut seq = u32::MAX;
    let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    const BODY: usize = 0x10000 - 0x18 - 0x20;
    while pos < len {
        let take = (len - pos).min(BODY);
        let start = s.queues.cmdq_entry(page) as usize + 0x18;
        let h = RpcHeader::decode(&mem[start..start + 0x20]).unwrap();
        let (op, status) = if pos == 0 {
            (func::GSP_RM_CONTROL, u32::MAX)
        } else {
            (0x47, 0)
        };
        assert_eq!(
            (h.function, h.length, h.sequence),
            (op, take as u32 + 0x20, seq)
        );
        assert_eq!(
            (h.rpc_result, h.rpc_result_private, h.cpu_rm_gfid),
            (status, status, 0)
        );
        assert!(mem[start + 0x20..start + 0x20 + take] == s.wire_buf[pos..pos + take]);
        seq = seq.wrapping_add(1);
        page += ((take + 0x38) as u32).div_ceil(4096);
        pos += take;
    }
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), page);
    assert_eq!(s.rpc_seq, seq);
}

#[test]
fn command_capacity_includes_exact_transport_and_rpc_headers() {
    for len in [1, 61440, 61441, 65479, 65480, 65481, 130960, 130961, 131072] {
        expect_fragments(len);
    }
}

#[test]
fn continuation_headers_have_fresh_status_and_no_primary_gfid() {
    use nv_win_core::gpu::gsp_rpc::ContinuationSplitter;
    let mut chunks = ContinuationSplitter::new(0x4c, &[1; 45], u32::MAX, 33, 64).unwrap();
    let (a, _) = chunks.next_chunk().unwrap();
    let (b, _) = chunks.next_chunk().unwrap();
    assert_eq!(
        (a.cpu_rm_gfid, a.rpc_result, a.sequence),
        (33, u32::MAX, u32::MAX)
    );
    assert_eq!(
        (
            b.function,
            b.sequence,
            b.cpu_rm_gfid,
            b.rpc_result,
            b.rpc_result_private
        ),
        (0x47, 0, 0, 0, 0)
    );
    assert!(chunks.next_chunk().is_none());
}

// A full-size response spans sixteen data pages. The terminal
// continuation is the only source for the final transport result.
fn long_control(early: bool, first_result: u32, last_result: u32, method_result: u32, flags: u32) {
    let mut f = Fixture::new();
    const N: usize = 65_456;
    const PREFIX: usize = 65_480;
    let mut reply = std::vec![0xcc;0x28+N];
    for (i, value) in [11, 22, METHOD, method_result, N as u32, flags, 0, 0, 0, 0]
        .into_iter()
        .enumerate()
    {
        reply[4 * i..4 * i + 4].copy_from_slice(&value.to_le_bytes());
    }
    let seq = u32::MAX;
    let mut h = RpcHeader::request(0x4c, PREFIX as u32, seq, 0);
    h.rpc_result = first_result;
    let mut pages = std::vec![0u8;65536];
    let (_, count) = pack_message_620(
        &mut pages,
        NVDM_TYPE_RM_RPC,
        &h,
        &reply[..PREFIX],
        false,
        None,
    )
    .unwrap();
    assert_eq!(count, 16);
    for slot in 0..count {
        let o = slot as usize * 4096;
        f.page(slot).copy_from_slice(&pages[o..o + 4096]);
    }
    let mut slot = count;
    if early {
        let mut stale = RpcHeader::request(0x47, 16, 1, 0);
        stale.rpc_result = 0;
        pack_message_620(
            f.page(slot),
            NVDM_TYPE_RM_RPC,
            &stale,
            &[0x4d; 16],
            false,
            None,
        )
        .unwrap();
        slot += 1;
    }
    let mut part = RpcHeader::request(0x47, 16, 0, 0);
    part.rpc_result = last_result;
    pack_message_620(
        f.page(slot),
        NVDM_TYPE_RM_RPC,
        &part,
        &reply[PREFIX..],
        false,
        None,
    )
    .unwrap();
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, slot + 1);
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.rpc_seq = seq;
    let mut params = std::vec![0x84;N];
    let st = s.forward_rm_control_obj_live(&mut f.bar, 11, 22, METHOD, &mut params);
    let want = match last_result {
        0 => method_result,
        0xff00_0000..=u32::MAX => 0xffff,
        other => other,
    };
    assert_eq!(st, Ok(NvStatus(want)));
    let result_byte = if last_result == 0 && (method_result == 0 || flags & 1 != 0) {
        0xcc
    } else {
        0x84
    };
    assert!(params.iter().all(|x| *x == result_byte));
    assert_eq!(s.rpc_seq, 1);
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), slot + 1);
}

#[test]
fn expected_wrapped_continuation_cannot_be_replaced_by_a_future_sequence() {
    long_control(true, 0, 0, 0, 0);
}

#[test]
fn segmented_transport_returns_final_result_before_control_copyback() {
    for (first, last) in [(0, 0x51), (0, 0xff10_0009), (0xffff, 0), (0x56, 0x65)] {
        long_control(false, first, last, 0, 0);
    }
}

impl Fixture {
    fn inject_init(&mut self, slot: u32, sequence: u64, status: u32, data: &[u8]) {
        let hdr = GmcApiHeader::response(gmcapi_cmd::GSP_INIT, data.len() as u32, sequence, status);
        pack_gmcapi_620(self.page(slot), &hdr, data).unwrap();
    }

    fn wait_init(&mut self, count: u32, expected: u32) -> Result<(), NvStatus> {
        self.bar.write32(NV_PGSP_QUEUE_TAIL_0, count);
        let s = unsafe { &mut *self.session };
        s.phase = BootPhase::RegistrySent;
        s.wait_for_init(&mut self.bar, expected, 5000)
    }
}

#[test]
fn init_reply_must_match_both_command_and_the_entire_sequence() {
    let mut f = Fixture::new();
    f.inject_init(0, 0x1_0000_0002, 0, &0x0100_0000_0000_0ff0u64.to_le_bytes());
    f.inject_init(1, 1, 0x42, &[]);
    f.inject_init(2, 2, 0, &0x0abc_0010_0000_0ff0u64.to_le_bytes());
    assert_eq!(f.wait_init(3, 2), Ok(()));
    let s = unsafe { &*f.session };
    assert_eq!(s.static_info.internal_client, 0x0abc0010);
    assert!(s.ready);
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 3);
}

#[test]
fn init_event_does_not_replace_the_command_reply() {
    let mut f = Fixture::new();
    let mut rpc = RpcHeader::request(event::GSP_INIT_DONE, 0, 5, 0);
    rpc.rpc_result = 0;
    pack_message_620(f.page(0), NVDM_TYPE_RM_RPC, &rpc, &[], false, None).unwrap();
    f.inject_init(1, 7, 0x42, &[]);
    assert_eq!(f.wait_init(2, 7), Err(NvStatus(0x42)));
    assert!(!unsafe { (*f.session).ready });
}

#[test]
fn init_reply_decoder_errors_do_not_publish_readiness() {
    for (record, status) in [
        (0x0000_0000_6000_0001u64, 0x24),
        (0x0000_0001_2000_0001, 0x5b),
        (0x0000_0001_0001_0ff0, 0x1f),
    ] {
        let mut f = Fixture::new();
        f.inject_init(0, 7, 0, &record.to_le_bytes());
        assert_eq!(f.wait_init(1, 7), Err(NvStatus(status)));
        assert!(!unsafe { (*f.session).ready });
    }
}

#[test]
fn init_correlates_despite_missing_diagnostic_response_bit() {
    let mut f = Fixture::new();
    let mut hdr = GmcApiHeader::request(gmcapi_cmd::GSP_INIT, 0, 7, 0x1d);
    hdr.command |= 0x8000_0000;
    pack_gmcapi_620(f.page(0), &hdr, &[]).unwrap();
    f.inject_init(1, 7, 0x42, &[]);
    assert_eq!(f.wait_init(2, 7), Err(NvStatus(0x1d)));
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 1);
}

#[test]
fn init_enforces_request_capacity_before_command_status() {
    let mut f = Fixture::new();
    let hdr = GmcApiHeader::response(gmcapi_cmd::GSP_INIT, 0xc001, 7, 0x42);
    pack_gmcapi_620(f.page(0), &hdr, &[]).unwrap();
    assert_eq!(f.wait_init(1, 7), Err(NvStatus(0x9e)));
    assert!(!unsafe { (*f.session).ready });
}

#[test]
fn init_never_decodes_a_truncated_reply_as_success() {
    let mut f = Fixture::new();
    let hdr = GmcApiHeader::response(gmcapi_cmd::GSP_INIT, 8, 7, 0);
    pack_gmcapi_620(f.page(0), &hdr, &[]).unwrap();
    assert!(f.wait_init(1, 7).is_err());
    assert!(!unsafe { (*f.session).ready });
}

impl Fixture {
    fn inject_legacy_event(&mut self, slot: u32, function: u32, result: u32) {
        // A valid older protocol stream targeting a word in the fake BAR.
        let words = [4u32, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x200, 0x1234_5678];
        let payload = words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<std::vec::Vec<_>>();
        let mut rpc = RpcHeader::request(function, payload.len() as u32, 37, 0);
        rpc.rpc_result = result;
        pack_message_620(
            self.page(slot),
            NVDM_TYPE_RM_RPC,
            &rpc,
            &payload,
            false,
            None,
        )
        .unwrap();
    }
}

#[test]
fn init_unmatched_legacy_event_failure_is_diagnostic() {
    let mut f = Fixture::new();
    f.inject_legacy_event(0, event::GSP_INIT_DONE, 0x1d);
    f.inject_init(1, 9, 0x42, &[]);
    assert_eq!(f.wait_init(2, 9), Err(NvStatus(0x42)));
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 2);
}

#[test]
fn init_r620_does_not_run_the_older_cpu_sequencer() {
    let mut f = Fixture::new();
    f.inject_legacy_event(0, event::GSP_RUN_CPU_SEQUENCER, 0);
    f.inject_init(1, 9, 0x42, &[]);
    assert_eq!(f.wait_init(2, 9), Err(NvStatus(0x42)));
    assert_eq!(f.bar.read32(0x200), 0);
}

#[test]
fn init_r620_rpc_waits_also_leave_legacy_cpu_events_inert() {
    let mut f = Fixture::new();
    f.inject_legacy_event(0, event::GSP_RUN_CPU_SEQUENCER, 0);
    let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, 0, 0, 0);
    rpc.rpc_result = 0;
    pack_message_620(f.page(1), NVDM_TYPE_RM_RPC, &rpc, &[], false, None).unwrap();
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);
    let s = unsafe { &mut *f.session };
    s.ready = true;
    assert_eq!(
        s.send_live_rpc(&mut f.bar, func::GSP_RM_CONTROL, &mut [], 5000),
        Ok(NvStatus::OK)
    );
    assert_eq!(f.bar.read32(0x200), 0);
}

#[test]
fn r620_init_error_keeps_ordered_external_effects_and_pinned_dma() {
    let mut f = Fixture::new();
    let stream = [
        0x300b_0000_0000_0210_u64,
        0x1807_0000_0000_0210,
        0x0000_0001_2000_1050,
        0x0000_0001_0000_0042,
        0x0000_0abc_0000_0ff0,
        0x0000_0000_6000_0001,
        0x2e0d_0000_0000_0210,
    ]
    .into_iter()
    .flat_map(u64::to_le_bytes)
    .collect::<std::vec::Vec<_>>();
    f.inject_init(0, 4, 0, &stream);
    let s = unsafe { &mut *f.session };
    s.ucodes_radix3_dma = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
    assert!(s.ucodes_radix3_dma.is_some());
    assert_eq!(f.wait_init(1, 4), Err(NvStatus(0x24)));
    let s = unsafe { &*f.session };
    assert!(!s.ready);
    assert!(s.ucodes_radix3_dma.is_some());
    assert_eq!(s.sizing_unit, 0x0000_0001_0000_0042);
    assert_eq!(s.interfaces.version(), 0x1807_0000);
    assert_eq!(s.interfaces.secondary(0xa0), Some(0x1807));
    assert_eq!(s.config.info().internal_client, 0xabc);
    assert_eq!(s.static_info.internal_client, 0);
}

#[test]
fn r620_init_success_replaces_stale_config_and_retires_dma() {
    let mut f = Fixture::new();
    f.inject_init(
        0,
        u32::MAX as u64,
        0,
        &0x0123_4567_0000_0ff2u64.to_le_bytes(),
    );
    let s = unsafe { &mut *f.session };
    s.config
        .decode(&0x0100_0000_0000_0ff0u64.to_le_bytes(), |_| {})
        .unwrap();
    s.static_info = s.config.info();
    s.ucodes_radix3_dma = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
    assert!(s.ucodes_radix3_dma.is_some());
    s.wait_for_init(&mut f.bar, u32::MAX, 0)
        .expect_err("queue is empty");
    assert!(!s.ready);
    assert!(s.ucodes_radix3_dma.is_some());
    assert_eq!(f.wait_init(1, u32::MAX), Ok(()));
    let s = unsafe { &*f.session };
    assert_eq!(s.internal_subdevice, 0x0123_4567);
    assert_eq!(s.static_info.internal_client, 0);
    assert!(s.ucodes_radix3_dma.is_none());
    assert!(s.ready);
    assert_eq!(s.phase, BootPhase::Ready);
}

#[test]
fn r620_init_completion_precedes_sampled_timeout() {
    let mut f = Fixture::new();
    f.inject_init(0, 5, 0x42, &[]);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    let s = unsafe { &mut *f.session };
    assert_eq!(s.wait_for_init(&mut f.bar, 5, 0), Err(NvStatus(0x42)));
}

#[test]
fn firmware_can_fill_all_127_rx_slots_then_wrap_without_touching_tx() {
    let mut f = Fixture::new();
    let layout = unsafe { &*f.session }.queues;
    assert_eq!((layout.command_count, layout.message_count), (63, 127));
    let last_tx = layout.cmdq_entry(62) as usize;
    (unsafe { (*f.session).shm_dma.as_mut().unwrap().as_bytes_mut() })
        [last_tx..last_tx + MSG_PAGE_BYTES]
        .fill(0x5d);
    for slot in 0..127 {
        f.inject(slot, slot + 1);
    }
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 127);
    for seq in 1..=127 {
        assert!(matches!(f.receive(),Ok(Some(Msg620::Rpc(h,1))) if h.sequence==seq));
        assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), seq);
    }
    f.inject(0, 128);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 128);
    assert!(matches!(f.receive(),Ok(Some(Msg620::Rpc(h,1))) if h.sequence==128));
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 128);
    let bytes = unsafe { (*f.session).shm_dma.as_mut().unwrap().as_bytes_mut() };
    assert!(bytes[last_tx..last_tx + MSG_PAGE_BYTES]
        .iter()
        .all(|&x| x == 0x5d));
}

#[test]
fn uuid_requires_a_complete_ready_reply_and_nonzero_bytes() {
    for (marker, malformed) in [(0u8, false), (0x6a, true), (0xc7, false)] {
        let mut f = Fixture::new();
        let mut bytes = [marker; 32];
        bytes[..8].copy_from_slice(&0x0000_0010_3000_2002u64.to_le_bytes());
        bytes[24..].copy_from_slice(&0x0000_0000_6000_0001u64.to_le_bytes());
        f.inject_init(0, 7, 0, &bytes[..if malformed { 32 } else { 24 }]);
        assert_eq!(
            f.wait_init(1, 7),
            if malformed {
                Err(NvStatus(0x24))
            } else {
                Ok(())
            }
        );
        let s = unsafe { &mut *f.session };
        assert_eq!(s.config.uuid(), (marker != 0).then_some([marker; 16]));
        assert_eq!(
            s.ordinary_uuid(),
            (!malformed && marker != 0).then_some([marker; 16])
        );
        s.ready = false;
        assert_eq!(s.ordinary_uuid(), None);
    }
}

// Synthetic replies exercise the real command queue and channel constructor.
// No successful schedule or completion is injected. At each allocation boundary
// the final request is rejected and only its accepted ancestors may be freed.
// Host-only allocation provider. The resource is admitted here, then
// resolved through the same local route and cursor as the miniport.
#[derive(Default)]
struct ServiceChildren {
    padding: Option<(DmaAllocation, crate::hw_exec::primary::Padding)>,
    parent: u32,
    calls: std::vec::Vec<u32>,
    fail: usize,
    child: Option<nv_win_core::rmapi::channel::Object>,
    copy: Option<nv_win_core::rmapi::channel::Object>,
}
impl crate::hw_exec::primary::Children for ServiceChildren {
    fn create(&mut self, client: u32, parent: u32, class: u32) -> Result<u32, NvStatus> {
        assert_eq!((client, parent, class), (123, self.parent, 0x5080));
        self.calls.push(class);
        if self.fail == 1 {
            return Err(NvStatus(0x56));
        }
        Ok(parent + 2)
    }
    fn query(&mut self, client: u32, parent: u32, cmd: u32, p: &mut [u8; 16]) -> NvStatus {
        assert_eq!((client, parent, cmd), (123, self.parent, 0x906f0101));
        let h = u32::from_le_bytes(p[..4].try_into().unwrap());
        assert_eq!(p[4..], [0; 12]);
        self.calls.push(h);
        if self.fail == self.calls.len() {
            return NvStatus(0x56);
        }
        nv_win_core::rmapi::channel::query(client, p, |n| {
            if n == parent + 1 {
                self.copy
            } else if n == parent + 2 {
                self.child
            } else {
                None
            }
        })
    }
    fn release(&mut self, client: u32, parent: u32, h: u32) -> NvStatus {
        assert_eq!((client, parent, h), (123, self.parent, self.parent + 2));
        self.calls.push(0xffff);
        if self.fail == 4 {
            NvStatus(0x56)
        } else {
            NvStatus::OK
        }
    }
}

const SERVICE_CAPS: u64 = (1 << 25) | (1 << 43) | (1 << 45);

fn cold_scheduler(table: &mut DmaAllocation) -> crate::hw_exec::primary::SchedulerTable {
    scheduler_with_caps(table, SERVICE_CAPS)
}

fn scheduler_with_profile(
    table: &mut DmaAllocation,
    nodes: u32,
    preferred: u32,
    caps: u64,
) -> crate::hw_exec::primary::SchedulerTable {
    use nv_win_core::scheduler::{
        query::Paging,
        semaphore::{Layout, Topology},
    };
    let mut layout = Layout::default();
    layout
        .initialize(
            Topology {
                nodes,
                engines: 1,
                members: 1,
            },
            16384,
            caps,
            None,
        )
        .unwrap();
    let roles = [0x1d; 32];
    let paging = Paging::select(&roles[..nodes as usize], preferred, caps, 0x3200).unwrap();
    let cpu = core::ptr::NonNull::new(table.as_mut_ptr()).unwrap();
    unsafe {
        crate::hw_exec::primary::SchedulerTable::initialize_cold(layout, paging, cpu, table.size())
    }
    .unwrap()
}

fn scheduler_with_caps(
    table: &mut DmaAllocation,
    caps: u64,
) -> crate::hw_exec::primary::SchedulerTable {
    scheduler_with_profile(table, 21, 16, caps)
}

fn paging_view(
    s: &GspRuntimeSession,
    owner: &mut ServiceChildren,
    scheduler: crate::hw_exec::primary::SchedulerTable,
) -> crate::hw_exec::primary::Surface {
    use crate::hw_exec::primary::Surface;
    use nv_win_core::{
        rmapi::channel::{Cursor, Route},
        scheduler::copy::{Channel, Engine},
    };
    let engines = s.r620_engines.as_ref().unwrap();
    let route = Route::group(13).unwrap();
    let mut cursor = Cursor::NEW;
    owner.copy = Some(
        cursor
            .assign(route.registration(0xcab5, engines).unwrap(), |_| false)
            .unwrap(),
    );
    owner.child = Some(
        cursor
            .assign(route.registration(0x5080, engines).unwrap(), |_| false)
            .unwrap(),
    );
    let engine = Engine {
        role: 0x1d,
        class: 0xcab5,
        flags: 0x1020e,
        bits: SERVICE_CAPS,
        preferred: true,
        cap66: true,
    };
    let channel = Channel {
        node: 16,
        member: 0,
        flags: 0xed,
        registered_base: 0x30000000,
        mapped_bytes: 65536,
        reserved_target: 0x15000000,
        reserved_count: 96,
        tracking_base: None,
    };
    // This coherent host allocation stands in for the adapter-owned
    // 8 KiB mapping. The private VA is synthetic and held until FREE.
    let (_, pad) = owner.padding.get_or_insert_with(|| {
        let mut storage =
            unsafe { DmaAllocation::alloc_coherent(0x2000, DEFAULT_DMA_MAX_PHYS) }.unwrap();
        let cpu = core::ptr::NonNull::new(storage.as_mut_ptr()).unwrap();
        let pad = unsafe { crate::hw_exec::primary::Padding::initialize_cold(cpu, storage.size()) }
            .unwrap();
        (storage, pad)
    });
    let padding = unsafe { pad.mapped_at(123, 234, 345, 0x15000000) }.unwrap();
    Surface {
        children: core::ptr::NonNull::from(owner),
        engine,
        channel,
        scheduler,
        padding,
    }
}

fn install_surface(
    hw: &mut crate::hw_exec::HwExecManager,
    s: &GspRuntimeSession,
    owner: &mut ServiceChildren,
    table: &mut DmaAllocation,
    mdl: bool,
    page_kind: nv_win_core::wddm_state::PagingQueueKind,
) {
    let view = paging_view(s, owner, cold_scheduler(table));
    use crate::dma::physical::tests as backing;
    hw.physical = if mdl {
        backing::legacy::provider()
    } else {
        backing::provider()
    };
    unsafe { hw.install_paging_surface(0, 123, 234, view, page_kind) }.unwrap();
    check_provider(mdl, false);
}

// The mock RM has acknowledged 90F1 and SET_PAGE_DIRECTORY.
// DMA for the upper levels is needed only by the readback tests.
fn bound_directory(va: &mut crate::hw_exec::HwVaSpace, handle: u32) {
    va.in_use = true;
    va.record_directory(123, 234, handle);
    va.root_pd2_pa = 0x1234000 + u64::from(handle - 345) * 4096;
    va.root_ap = nv_win_core::mmu::Aperture::SystemCoherent;
    va.pd_bound = true;
}

#[test]
fn inactive_directories_cannot_supply_an_alias_or_reserve_a_queue() {
    use crate::dma::physical::tests as backing;
    use crate::hw_exec::HwExecManager;
    use nv_win_core::rmapi::engines::EngineInventory;
    use nv_win_core::scheduler::copy::primary::Failure;
    use nv_win_core::wddm_state::PagingQueueKind;
    for detached in [false, true] {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.r620_engines = Some(EngineInventory::from_compact_mask([0x6202, 0]).unwrap());
        s.static_info.internal_client = 123;
        s.static_info.internal_device = 234;
        s.ready = true;
        let mut owner = ServiceChildren::default();
        let mut table =
            unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        let hw = unsafe { &mut *manager };
        let va = &mut hw.vaspaces[0];
        bound_directory(va, 345);
        va.kmd_pd1_dma = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
        va.kmd_pd0_dma = Some(private_pd0());
        assert!(hw.private_pde(0).is_some());
        if detached {
            hw.reclaim_directory(0, 1, Some(s), &mut f.bar);
            assert_eq!(hw.vaspaces[0].root_pd2_pa, 0);
        } else {
            hw.vaspaces[0].pd_bound = false;
        }
        assert!(hw.vaspaces[0].in_use);
        hw.physical = backing::provider();
        let kind = PagingQueueKind::from_policy(true, false);
        let view = paging_view(s, &mut owner, cold_scheduler(&mut table));
        let pde = hw.private_pde(0);
        let entrance = unsafe { hw.install_paging_surface(0, 123, 234, view, kind) };
        assert_eq!(
            (pde, entrance),
            (None, Err(Failure::Ownership)),
            "detached={detached}"
        );
        backing::expect("");
        let next = hw.next_rm_handle;
        assert!(unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, 0, 0, 0) }.is_none());
        assert_eq!(hw.next_rm_handle, next);
        assert_eq!(queue_pages(hw), 0);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 0);
        // Unavailable for use still means eligible for original-owner FREE.
        release_directory_replies(hw, &mut f, |_| {});
        unsafe {
            core::ptr::drop_in_place(manager);
            ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
        }
    }
}

#[test]
fn paging_surface_rejects_a_different_directory_owner_before_allocation() {
    use crate::dma::physical::tests as backing;
    use crate::hw_exec::HwExecManager;
    use nv_win_core::rmapi::engines::EngineInventory;
    use nv_win_core::scheduler::copy::primary::Failure;
    use nv_win_core::wddm_state::PagingQueueKind;
    let f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.r620_engines = Some(EngineInventory::from_compact_mask([0x6202, 0]).unwrap());
    let mut owner = ServiceChildren::default();
    let mut table = unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    bound_directory(&mut hw.vaspaces[0], 345);
    hw.physical = backing::provider();
    let kind = PagingQueueKind::from_policy(true, false);
    // The preferred engine profile requires cap45. A different
    // layout can resolve +520 but has no dedicated +538 rows.
    let mut short = unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
    let missing = scheduler_with_caps(&mut short, SERVICE_CAPS & !(1 << 45));
    let view = paging_view(s, &mut owner, missing);
    assert_eq!(
        unsafe { hw.install_paging_surface(0, 123, 234, view, kind) },
        Err(Failure::Mapping)
    );
    backing::expect("");
    let scheduler = cold_scheduler(&mut table);
    // Out-of-range physical selection must fail before any cold stores.
    {
        use nv_win_core::scheduler::{
            query::Paging,
            semaphore::{Layout, Topology},
        };
        let mut untouched =
            unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
        unsafe { untouched.as_mut_ptr().write_bytes(0x5a, untouched.size()) };
        let mut layout = Layout::default();
        layout
            .initialize(
                Topology {
                    nodes: 17,
                    engines: 1,
                    members: 1,
                },
                16384,
                SERVICE_CAPS,
                None,
            )
            .unwrap();
        let paging21 = Paging::select(&[0x1d; 21], 17, SERVICE_CAPS, 0x3200).unwrap();
        let cpu = core::ptr::NonNull::new(untouched.as_mut_ptr()).unwrap();
        assert!(matches!(
            unsafe {
                crate::hw_exec::primary::SchedulerTable::initialize_cold(
                    layout,
                    paging21,
                    cpu,
                    untouched.size(),
                )
            },
            Err(Failure::Mapping)
        ));
        assert!(unsafe { untouched.as_bytes() }.iter().all(|&b| b == 0x5a));
    }
    // 21 physical nodes, preferred 16. A row inside this allocation can
    // belong to another engine, including the compact logical ordinal.
    for node in [
        nv_win_core::wddm_state::PAGING_NODE,
        2,
        12,
        15,
        17,
        21,
        u32::MAX,
    ] {
        let mut view = paging_view(s, &mut owner, scheduler.clone());
        view.channel.node = node;
        assert_eq!(
            unsafe { hw.install_paging_surface(0, 123, 234, view, kind) },
            Err(Failure::Ownership),
            "physical node {node}"
        );
        assert!(hw.queue_mapping(0).is_none());
        backing::expect("");
    }
    // 17 physical nodes, preferred 12: reject compact logical 5 and 21-node 16.
    let mut table17 =
        unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
    let scheduler17 = scheduler_with_profile(&mut table17, 17, 12, SERVICE_CAPS);
    for node in [nv_win_core::wddm_state::PAGING_NODE, 2, 11, 16, 17] {
        let mut view = paging_view(s, &mut owner, scheduler17.clone());
        view.channel.node = node;
        assert_eq!(
            unsafe { hw.install_paging_surface(0, 123, 234, view, kind) },
            Err(Failure::Ownership),
            "17-node physical node {node}"
        );
        assert!(hw.queue_mapping(0).is_none());
        backing::expect("");
    }
    // The repeated descriptor starts at offset zero of a separate
    // 8 KiB object. A shifted target still passes alignment checks.
    let mut shifted = paging_view(s, &mut owner, scheduler.clone());
    shifted.channel.reserved_target += 4;
    assert_eq!(
        unsafe { hw.install_paging_surface(0, 123, 234, shifted, kind) },
        Err(Failure::Mapping)
    );
    backing::expect("");
    for (client, device, handle) in [(1, 234, 345), (123, 2, 345), (123, 234, 3)] {
        let mut view = paging_view(s, &mut owner, scheduler.clone());
        let (_, pad) = owner.padding.as_ref().unwrap();
        view.padding = unsafe { pad.mapped_at(client, device, handle, 0x15000000) }.unwrap();
        assert_eq!(
            unsafe { hw.install_paging_surface(0, 123, 234, view, kind) },
            Err(Failure::Ownership)
        );
        backing::expect("");
    }
    for address in [0x2fffe004, 0x30000000, 0x3000fffc] {
        let mut view = paging_view(s, &mut owner, scheduler.clone());
        let (_, pad) = owner.padding.as_ref().unwrap();
        view.padding = unsafe { pad.mapped_at(123, 234, 345, address) }.unwrap();
        view.channel.reserved_target = address;
        assert_eq!(
            unsafe { hw.install_paging_surface(0, 123, 234, view, kind) },
            Err(Failure::Mapping)
        );
        backing::expect("");
    }
    // Simulate an already-closed gate on another node. Neither a
    // rejected nor a successful registration may reopen it.
    unsafe {
        table
            .as_mut_ptr()
            .add(0x3f0)
            .cast::<u32>()
            .write_volatile(0xf00d)
    };
    for (client, device) in [(456, 234), (123, 0), (123, 567)] {
        hw.vaspaces[0].record_directory(client, device, 345);
        let view = paging_view(s, &mut owner, scheduler.clone());
        assert_eq!(
            unsafe { hw.install_paging_surface(0, 123, 234, view, kind) },
            Err(Failure::Ownership)
        );
        assert!(hw.queue_mapping(0).is_none());
        backing::expect("");
    }
    hw.vaspaces[0].record_directory(123, 234, 345);
    let view = paging_view(s, &mut owner, scheduler);
    unsafe { hw.install_paging_surface(0, 123, 234, view, kind) }.unwrap();
    assert_eq!(
        unsafe { table.as_ptr().add(0x3f0).cast::<u32>().read_volatile() },
        0xf00d
    );
    backing::expect("CMOA");
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    backing::expect("CMOAFLUD");
}

#[test]
fn production_paging_provider_acquires_maps_submits_and_tears_down() {
    use crate::dma::physical::tests as backing;
    use crate::hw_exec::HwExecManager;
    use nv_win_core::fifo::NV_VIRTUAL_FUNCTION_DOORBELL_BAR0 as BELL;
    use nv_win_core::gpu::gsp_rpc::{FreePayload, RmAllocHeader, RmControlHeader};
    use nv_win_core::rmapi::engines::EngineInventory;
    use nv_win_core::scheduler::copy::primary::Failure;
    use nv_win_core::wddm_state::{PagingQueueKind, PAGING_NODE};

    let before = crate::host::pool_balance();
    let mut f = Fixture::with_bar(0x1000000);
    let mut msg_slot = 0u32;
    let push_reply = |f: &mut Fixture, msg_slot: &mut u32, function: u32, payload: &[u8]| {
        let mut rpc = RpcHeader::request(function, payload.len() as u32, *msg_slot, 0);
        rpc.rpc_result = 0;
        pack_message_620(
            f.page(*msg_slot),
            NVDM_TYPE_RM_RPC,
            &rpc,
            payload,
            false,
            None,
        )
        .unwrap();
        *msg_slot += 1;
        crate::host::script_reply_tail(Some(*msg_slot));
    };
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.r620_engines = Some(EngineInventory::from_compact_mask([0x6202, 0]).unwrap());
    s.ready = true;

    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    hw.physical = backing::provider();
    for (slot, handle) in [(0usize, 345u32), (1usize, 346u32)] {
        bound_directory(&mut hw.vaspaces[slot], handle);
        hw.vaspaces[slot].kmd_pd1_dma =
            unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
        hw.vaspaces[slot].kmd_pd0_dma = Some(private_pd0());
    }

    let kind = PagingQueueKind::from_policy(true, false);
    // Without discovered GR-copy associations, channel_engine cannot resolve PAGING_NODE.
    assert_eq!(
        unsafe { hw.ensure_paging_surface(0, s, kind) },
        Err(Failure::Unsupported)
    );
    assert!(hw.adapter_scheduler_dma().is_none());
    backing::expect("");

    let mut inventory = EngineInventory::from_compact_mask([0x6202, 0]).unwrap();
    inventory.discover_associations(|_, p| {
        if p[8] == 0 {
            p[12] = 1;
            p[16] = 9;
        }
        Ok(NvStatus::OK)
    });
    s.r620_engines = Some(inventory);
    unsafe { hw.ensure_paging_surface(0, s, kind) }.unwrap();
    backing::expect("CMOA");

    // Verify adapter-wide scheduler (9 nodes, selected ordinal 5) and padding aliases.
    let sched_ptr = hw.adapter_scheduler_dma().unwrap().as_ptr();
    let pad_ptr = hw.adapter_padding_dma().unwrap().as_ptr();
    assert_eq!(hw.adapter_scheduler_dma().unwrap().size(), 65536);
    assert_eq!(hw.adapter_padding_dma().unwrap().size(), 0x2000);
    // 9-node table: d[0] completion at 5*32 = 0xa0, d[2] gate at 288+144+5*16 = 0x200.
    assert_eq!(
        unsafe { sched_ptr.add(0xa0).cast::<u32>().read_volatile() },
        0
    );
    assert_eq!(
        unsafe { sched_ptr.add(0x200).cast::<u32>().read_volatile() },
        0xfeed
    );
    assert_eq!(
        unsafe { pad_ptr.add(0x1f60).cast::<u32>().read_volatile() },
        0x2001_0002
    );
    // PD0[200] holds the 16 scheduler pages (0..16) and 2 padding pages (32..34).
    let leaf0 = hw.vaspaces[0].kmd_gr_pts[200].as_ref().unwrap();
    let ptes0 = unsafe { core::slice::from_raw_parts(leaf0.as_ptr().cast::<u64>(), 512) };
    assert!(ptes0[0..16].iter().all(|&p| p & 1 != 0));
    assert!(ptes0[16..32].iter().all(|&p| p == 0));
    assert!(ptes0[32..34].iter().all(|&p| p & 1 != 0));
    assert!(ptes0[34..].iter().all(|&p| p == 0));

    // Modify another row's gate (node 0 gate at 288+144 = 0x1b0); idempotent call preserves it.
    unsafe {
        hw.adapter_scheduler_dma()
            .unwrap()
            .as_ptr()
            .cast_mut()
            .add(0x1b0)
            .cast::<u32>()
            .write_volatile(0xf00d);
    }
    unsafe { hw.ensure_paging_surface(0, s, kind) }.unwrap();
    assert_eq!(
        unsafe { sched_ptr.add(0x1b0).cast::<u32>().read_volatile() },
        0xf00d
    );
    backing::expect("CMOA");

    // Enqueue standard GSP replies for one paging channel creation.
    let push_create = |f: &mut Fixture, msg_slot: &mut u32, group: u32, enable_status: u32| {
        let ch = group + 1;
        for i in 0..5u32 {
            let mut body = [0u8; 64];
            let (function, len) = if i < 3 {
                let h = RmAllocHeader {
                    client: 123,
                    parent: if i == 0 { 234 } else { group + i - 1 },
                    object: group + i,
                    class: [0xa06c, 0xca6f, 0xcab5][i as usize],
                    status: 0,
                    params_size: 0,
                };
                (func::GSP_RM_ALLOC, h.encode(&[], &mut body).unwrap())
            } else if i == 3 {
                let h = RmControlHeader::request(123, ch, 0xc36f0108, 4, 0);
                (
                    func::GSP_RM_CONTROL,
                    h.encode(&0x400d0007u32.to_le_bytes(), &mut body).unwrap(),
                )
            } else {
                let mut h = RmControlHeader::request(123, group, 0xa06c0101, 3, 0);
                h.status = enable_status;
                (
                    func::GSP_RM_CONTROL,
                    h.encode(&[1, 0, 0], &mut body).unwrap(),
                )
            };
            push_reply(f, msg_slot, function, &body[..len]);
        }
    };

    let group0 = hw.next_rm_handle;
    push_create(&mut f, &mut msg_slot, group0, 0);
    f.bar.write32(BELL, 0);
    let idx0 = unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, PAGING_NODE, 0, 0) }.unwrap();
    assert_eq!(idx0, 0);
    assert!(hw.channels[0].ready);
    assert!(hw.channels[0].primary_bound());
    assert_eq!(f.bar.read32(BELL), 0x400d0007);
    let mapping0 = hw.queue_mapping(0).unwrap();
    let pb0 =
        unsafe { core::slice::from_raw_parts(mapping0.as_ptr().add(0x20080).cast::<u32>(), 4) };
    assert_eq!(pb0, &[0x20018000, 0xcab5, 0x2001a000, 1]);

    // Receipt reads only node 5 completion (0xa0), ignoring other rows.
    assert_eq!(hw.channels[0].primary_receipt(), Some(0));
    unsafe {
        sched_ptr
            .cast_mut()
            .add(0x180)
            .cast::<u32>()
            .write_volatile(7);
    }
    assert_eq!(hw.channels[0].primary_receipt(), Some(0));
    unsafe {
        sched_ptr
            .cast_mut()
            .add(0xa0)
            .cast::<u32>()
            .write_volatile(3);
    }
    assert_eq!(hw.channels[0].primary_receipt(), Some(3));

    // A second VA cannot install while a paging channel is still live.
    assert_eq!(
        unsafe { hw.ensure_paging_surface(1, s, kind) },
        Err(Failure::Ownership)
    );

    // Cleanly release channel 0 (STOP, FREE copy, local 5080 release, FREE channel, FREE group).
    let push_release = |f: &mut Fixture, msg_slot: &mut u32, group: u32| {
        let mut body = [0u8; 64];
        let stop = RmControlHeader::request(123, group + 1, 0xa06f0112, 1, 0);
        let n = stop.encode(&[0], &mut body).unwrap();
        push_reply(f, msg_slot, func::GSP_RM_CONTROL, &body[..n]);
        for (parent, object) in [(group + 1, group + 2), (group, group + 1), (234, group)] {
            let n = FreePayload {
                client: 123,
                parent,
                object,
                status: 0,
            }
            .encode(&mut body)
            .unwrap();
            push_reply(f, msg_slot, func::FREE, &body[..n]);
        }
    };
    push_release(&mut f, &mut msg_slot, group0);
    unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
    assert!(!hw.channels[0].in_use);

    // Second VA now installs, reusing adapter backing without reseeding gate 0x1b0.
    unsafe { hw.ensure_paging_surface(1, s, kind) }.unwrap();
    assert_eq!(hw.adapter_scheduler_dma().unwrap().as_ptr(), sched_ptr);
    assert_eq!(hw.adapter_padding_dma().unwrap().as_ptr(), pad_ptr);
    assert_eq!(
        unsafe { sched_ptr.add(0x1b0).cast::<u32>().read_volatile() },
        0xf00d
    );

    // Failed group enable on VA 1 retains cold tracking seed and blocks readiness.
    let group1 = hw.next_rm_handle;
    push_create(&mut f, &mut msg_slot, group1, 0x56);
    f.bar.write32(BELL, 0);
    assert!(unsafe { hw.ensure_channel_live(s, &mut f.bar, 12, PAGING_NODE, 1, 0) }.is_none());
    // VA 0 still holds its own slot 0 until reclaimed. The slots of VA 1
    // are its own, and the table slot of the released channel is free.
    assert!(hw.channels[0].in_use);
    assert_eq!((hw.channels[0].vaspace_idx, hw.channels[0].va_slot), (1, 0));
    assert!(!hw.channels[1].in_use);
    assert!(!hw.channels[0].ready);
    assert!(hw.channels[0].primary_bound());
    assert_eq!(f.bar.read32(BELL), 0);
    let mapping1 = hw.queue_mapping(1).unwrap();
    assert_eq!(
        unsafe { mapping1.as_ptr().add(0x20040).cast::<u32>().read_volatile() },
        u32::MAX
    );

    // Full teardown releases channel 1 and both VA directories, then drops adapter provider.
    push_release(&mut f, &mut msg_slot, group1);
    for va_h in [345u32, 346u32] {
        let mut body = [0u8; 64];
        let n = FreePayload {
            client: 123,
            parent: 234,
            object: va_h,
            status: 0,
        }
        .encode(&mut body)
        .unwrap();
        push_reply(&mut f, &mut msg_slot, func::FREE, &body[..n]);
    }
    assert!(unsafe { HwExecManager::teardown_and_free(manager, Some(s), &mut f.bar) });
    crate::host::script_reply_tail(None);
    drop(f);
    assert_eq!(crate::host::pool_balance(), before);
}

fn check_provider(mdl: bool, closed: bool) {
    use crate::dma::physical::tests as backing;
    if mdl {
        backing::legacy::expect(if closed { "PMUF" } else { "PM" });
    } else {
        backing::expect(if closed { "CMOAFLUD" } else { "CMOA" });
    }
}

// Match get_or_create_vaspace: both halves of every unused dual PDE
// carry the Ver3 invalid sentinel. A zero-filled directory is different.
fn private_pd0() -> DmaAllocation {
    let mut pd = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) }.unwrap();
    for entry in unsafe { pd.as_bytes_mut() }.as_chunks_mut::<8>().0 {
        entry.copy_from_slice(&0x10u64.to_le_bytes());
    }
    pd
}

fn set_parent(hw: &mut crate::hw_exec::HwExecManager, slot: usize, words: [u64; 2]) {
    let pd = hw.vaspaces[0].kmd_pd0_dma.as_mut().unwrap();
    let dst = &mut unsafe { pd.as_bytes_mut() }[slot * 16..][..16];
    dst.copy_from_slice(words.map(u64::to_le_bytes).as_flattened());
}

/// Registers that report every invalidate complete at the first read.
/// The fixture's own BAR never does: it has no such register.
struct Settled;
impl nv_win_core::gpu::MmioAccess for Settled {
    fn read32(&self, _: u32) -> u32 {
        0
    }
    fn write32(&mut self, _: u32, _: u32) {}
}

fn queue_pages(hw: &crate::hw_exec::HwExecManager) -> usize {
    hw.vaspaces[0]
        .kmd_gr_pts
        .iter()
        .flatten()
        .map(|pt| {
            unsafe { pt.as_bytes() }
                .as_chunks::<8>()
                .0
                .iter()
                .filter(|x| x[0] & 1 != 0)
                .count()
        })
        .sum()
}

// Synthetic pages, same count and three physical runs as the 621.01
// registered queue. Compare all bits, including neighbors in the same
// leaf. Filtering for valid entries loses their actual positions.
fn check_queue_words(hw: &crate::hw_exec::HwExecManager, flags: u64) {
    // First primary GP slot at FF_F800_0000h, separate from GR storage.
    let leaf = hw.vaspaces[0].kmd_gr_pts[192].as_ref().unwrap();
    let bytes = unsafe { leaf.as_bytes() };
    assert_eq!(bytes.len(), 4096);
    for (i, &word) in bytes.as_chunks::<8>().0.iter().enumerate() {
        let run = match i {
            0..=6 => 0,
            7..=24 => 0x20000,
            _ => 1u64 << 36,
        };
        let expected = if i < 43 {
            ((0x1000 + i as u64 + run) << 12) | flags
        } else {
            0
        };
        assert_eq!(u64::from_le_bytes(word), expected, "primary leaf word {i}");
    }
    assert_eq!(queue_pages(hw), 43);
}

fn check_queue_frames(hw: &crate::hw_exec::HwExecManager) {
    check_queue_words(hw, 0x08f);
}

fn check_copy_channel(node: u32, engine: Option<u32>, failed: usize, ids: &[u32]) {
    fail_copy_channel(node, engine, failed, ids, Construction::Refused);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Construction {
    Refused,
    OuterError,
    Invalid,
    WrongOwner(usize),
    Lost,
    Free(usize),
}
impl Construction {
    fn ambiguous(self) -> bool {
        !matches!(self, Self::Refused | Self::OuterError | Self::Free(_))
    }
    /// The firmware answered the request with a status, in the reply's
    /// own header or in the result word of its RPC header. Build 2561: the
    /// firmware of the RTX 5090 reports a refused allocation in the latter.
    fn refused(self) -> bool {
        matches!(self, Self::Refused | Self::OuterError)
    }
}

fn fail_copy_channel(
    node: u32,
    engine: Option<u32>,
    failed: usize,
    ids: &[u32],
    fault: Construction,
) {
    use crate::hw_exec::HwExecManager;
    use nv_win_core::gpu::gsp_rpc::{
        unpack_message_620, FreePayload, RmAllocHeader, FREE_PAYLOAD_BYTES, RM_ALLOC_HEADER_BYTES,
    };
    use nv_win_core::rmapi::engines::EngineInventory;
    // The BAR0 window (`70_0000h`) must lie inside the mapping when the
    // driver reaches video memory through BAR1.
    let mut f = if MAIN_IN_VIDEO.get() {
        Fixture::with_bar(0x80_0000)
    } else {
        Fixture::new()
    };
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let first = hw.next_rm_handle;
    let classes = [(0xa06c, 0x0c, 0x20), (0xca6f, 0x88, 0x178), (0xcab5, 4, 8)];
    let owner = |index: usize| {
        if index == 0 {
            234
        } else {
            first + index as u32 - 1
        }
    };
    let free = |index: usize| {
        let mut body = [0; FREE_PAYLOAD_BYTES];
        FreePayload {
            client: 123,
            parent: owner(index),
            object: first + index as u32,
            status: 0,
        }
        .encode(&mut body)
        .unwrap();
        body
    };
    let count = if engine.is_some() { 2 * failed + 1 } else { 0 };
    let issued = match fault {
        Construction::Refused | Construction::OuterError => count,
        Construction::Free(index) => {
            assert!(index < failed);
            failed + 2 + index
        }
        _ => failed + 1,
    };
    let received = issued - usize::from(fault == Construction::Lost);
    // `received` may exceed `classes.len()` because rollback frees follow allocations.
    #[allow(clippy::needless_range_loop)]
    for i in 0..received {
        let mut body = [0; RM_ALLOC_HEADER_BYTES];
        let (function, bytes) = if i <= failed {
            let header = RmAllocHeader {
                client: 123,
                parent: owner(i),
                object: first + i as u32,
                class: classes[i].0,
                status: if i == failed { 0x56 } else { 0 },
                params_size: 0,
            };
            (func::GSP_RM_ALLOC, header.encode(&[], &mut body).unwrap())
        } else {
            body[..FREE_PAYLOAD_BYTES].copy_from_slice(&free(count - i - 1));
            (func::FREE, FREE_PAYLOAD_BYTES)
        };
        let mut bytes = bytes;
        if i == failed {
            match fault {
                Construction::Invalid => bytes -= 1,
                Construction::WrongOwner(field) => body[4 * field] ^= 1,
                _ => {}
            }
        }
        let mut rpc = RpcHeader::request(function, bytes as u32, i as u32, 0);
        rpc.rpc_result = if i == failed && fault == Construction::OuterError
            || i > failed && fault == Construction::Free(i - failed - 1)
        {
            0x56
        } else {
            0
        };
        pack_message_620(
            f.page(i as u32),
            NVDM_TYPE_RM_RPC,
            &rpc,
            &body[..bytes],
            false,
            None,
        )
        .unwrap();
    }
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, received as u32);
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.ready = true;
    if !ids.is_empty() {
        let mut inventory = EngineInventory::from_compact_mask([
            ids.iter().fold(0, |mask, &id| mask | 1u64 << id),
            0,
        ])
        .unwrap();
        inventory.discover_associations(|cmd, p| {
            assert_eq!(cmd, 0x2080_0147);
            if p[8] == 0 {
                p[12] = 1;
                p[16] = 9;
            }
            Ok(NvStatus::OK)
        });
        assert_eq!(inventory.gr_partners().unwrap().primary, 9);
        s.r620_engines = Some(inventory);
    }
    bound_directory(&mut hw.vaspaces[0], 345);
    hw.vaspaces[0].kmd_pd0_dma = Some(private_pd0());
    assert!(hw.vaspaces[0].kmd_pd0_dma.is_some());
    let mut table = unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
    let mut children = ServiceChildren {
        parent: first + 1,
        ..Default::default()
    };
    let registered = engine.is_some() && node == nv_win_core::wddm_state::PAGING_NODE;
    if registered {
        let kind = nv_win_core::wddm_state::PagingQueueKind::from_policy(false, false);
        install_surface(hw, s, &mut children, &mut table, false, kind);
        if failed == 0 {
            for pair in [[0x10, 0x55501c], [0x55501c, 0x10]] {
                set_parent(hw, 192, pair);
                assert!(unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 0) }.is_none());
                assert_eq!(hw.next_rm_handle, first);
                assert_eq!(queue_pages(hw), 0);
                let pd = hw.vaspaces[0].kmd_pd0_dma.as_ref().unwrap();
                let raw = unsafe { pd.as_bytes() };
                assert_eq!(
                    &raw[192 * 16..][..16],
                    pair.map(u64::to_le_bytes).as_flattened()
                );
            }
            // Primary slot zero occupies the first 43 entries at
            // FF_F800_0000h. A collision at the very last page must
            // preserve every preceding page and consume no RM handle.
            let mut pt =
                unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) }.unwrap();
            let last = unsafe { pt.as_mut_ptr().cast::<u64>().add(42) };
            unsafe { last.write_volatile(0x12345001) };
            set_parent(hw, 192, [0x10, 0x101c]);
            hw.vaspaces[0].kmd_gr_pts[192] = Some(pt);
            assert!(unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 0) }.is_none());
            assert_eq!(hw.next_rm_handle, first);
            assert_eq!(queue_pages(hw), 1);
            assert_eq!(unsafe { last.read_volatile() }, 0x12345001);
            check_provider(false, false);
            hw.vaspaces[0].kmd_gr_pts[192].take();
            set_parent(hw, 192, [0x10, 0x10]);
        }
    }
    let result = unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 0) };
    if registered {
        // This fixture explicitly requests fresh kind selection.
        check_queue_words(hw, 0x68f);
        if failed == 2 && fault.ambiguous() {
            assert_eq!(children.calls, [0x5080, first + 3]);
        } else if failed == 2 {
            assert_eq!(children.calls, [0x5080, first + 3, 0xffff]);
        } else {
            assert!(children.calls.is_empty());
        }
        let before = hw.next_rm_handle;
        // The failed queue still owns those translations. No slot reuse.
        assert!(unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 0) }.is_none());
        assert_eq!(before, hw.next_rm_handle);
    }
    assert_eq!(result, None);
    if fault.refused() {
        assert!(hw.channels.iter().all(|ch| !ch.in_use));
    } else {
        let ch = &hw.channels[0];
        assert!(ch.in_use && !ch.ready, "lost owner {failed} {fault:?}");
        assert_eq!(hw.find_channel(11), None);
        assert_eq!(ch.context_handle, 11);
        assert_eq!(ch.tsg_handle, first);
        let channel =
            (failed >= 1 && fault.ambiguous()) || (failed == 2 && fault == Construction::Free(0));
        assert_eq!(ch.chan_handle, if channel { first + 1 } else { 0 });
        let child = failed == 2 && fault.ambiguous();
        assert_eq!(ch.copy_handle, if child { first + 2 } else { 0 });
        assert!(ch.instance_dma.is_some() && ch.userd_dma.is_some() && ch.mthdbuf_dma.is_some());
        assert_eq!(ch.gpfifo_dma.is_some(), !registered);
        let before = hw.next_rm_handle;
        assert!(unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 0) }.is_none());
        assert_eq!(before, hw.next_rm_handle);
        // Repeated destroy must not retry an ambiguous command, release
        // the directory, or recycle its storage on behalf of this owner.
        for _ in 0..2 {
            unsafe { hw.destroy_channel(Some(s), &mut f.bar, 0, 11) };
            assert!(hw.channels[0].in_use && hw.channels[0].instance_dma.is_some());
            assert!(hw.vaspaces[0].in_use);
            assert_eq!(hw.vaspaces[0].gsp_vaspace_handle, 345);
            if registered {
                check_queue_words(hw, 0x68f);
            }
        }
    }
    if engine.is_none() {
        assert!(hw.vaspaces[0].kmd_gr_pts.iter().all(Option::is_none));
        assert_eq!(hw.next_rm_handle, first);
    }
    // No live session to release the synthetic directory. Verify
    // retention, then drop the fixture's own mock tree explicitly.
    assert!(!unsafe { HwExecManager::teardown_and_free(manager, None, &mut f.bar) });
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    if registered {
        crate::dma::physical::tests::expect("CMOAFLUD");
    }
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), issued as u32);
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), received as u32);
    let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    // `issued` may exceed `classes.len()` because rollback frees follow allocations.
    #[allow(clippy::needless_range_loop)]
    for i in 0..issued {
        let start = s.queues.cmdq_entry(i as u32) as usize;
        let (kind, rpc, bytes) =
            unpack_message_620(&mem[start..start + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!((kind, rpc.sequence), (NVDM_TYPE_RM_RPC, i as u32));
        if i <= failed {
            assert_eq!(rpc.function, func::GSP_RM_ALLOC);
            let (h, p) = RmAllocHeader::decode(bytes).unwrap();
            let (class, field, size) = classes[i];
            if registered && class == 0xca6f {
                assert_eq!(u32::from_le_bytes(p[16..20].try_into().unwrap()), 16384);
            }
            assert_eq!(
                h,
                RmAllocHeader {
                    client: 123,
                    parent: owner(i),
                    object: first + i as u32,
                    class,
                    status: 0,
                    params_size: size
                }
            );
            assert_eq!(
                u32::from_le_bytes(p[field..field + 4].try_into().unwrap()),
                engine.unwrap()
            );
        } else {
            assert_eq!(rpc.function, func::FREE);
            assert_eq!(bytes, free(count - i - 1));
        }
    }
}

#[test]
fn ambiguous_allocations_preserve_every_pending_copy_owner() {
    let ids = [1, 9, 13, 14, 19, 22, 28, 29, 34, 38, 46, 51, 63];
    for (node, engine) in [(2, 14), (1, 13)] {
        for stage in 0..3 {
            for fault in [Construction::Invalid, Construction::Lost] {
                fail_copy_channel(node, Some(engine), stage, &ids, fault);
            }
            for field in 0..4 {
                fail_copy_channel(
                    node,
                    Some(engine),
                    stage,
                    &ids,
                    Construction::WrongOwner(field),
                );
            }
        }
    }
}

// A reply whose RPC result word carries the status is the firmware's
// answer to that allocation: nothing exists, and the construction is
// unwound as after a status in the reply's own header.
#[test]
fn a_refusal_in_the_rpc_result_word_unwinds_like_any_refusal() {
    let ids = [1, 9, 13, 14, 19, 22, 28, 29, 34, 38, 46, 51, 63];
    for (node, engine) in [(2, 14), (1, 13)] {
        for stage in 0..3 {
            fail_copy_channel(node, Some(engine), stage, &ids, Construction::OuterError);
        }
    }
}

#[test]
fn rollback_stops_at_the_first_failed_parent_free() {
    let ids = [1, 9, 13, 14, 19, 22, 28, 29, 34, 38, 46, 51, 63];
    for (node, engine) in [(2, 14), (1, 13)] {
        for stage in 1..3 {
            for index in 0..stage {
                fail_copy_channel(node, Some(engine), stage, &ids, Construction::Free(index));
            }
        }
    }
}

#[test]
fn copy_channel_allocations_use_the_descriptor_engine_at_every_level() {
    let ids = [1, 9, 13, 14, 19, 22, 28, 29, 34, 38, 46, 51, 63];
    for (node, engine) in [(1, 13), (2, 14), (5, 13), (6, 14), (7, 14), (8, 14)] {
        for failed in 0..3 {
            check_copy_channel(node, Some(engine), failed, &ids);
        }
    }
}

#[test]
fn missing_or_reserved_copy_engines_issue_no_requests_or_mappings() {
    check_copy_channel(1, None, 0, &[]);
    check_copy_channel(1, None, 0, &[1, 9]);
    check_copy_channel(2, None, 0, &[1, 9, 13]);
    check_copy_channel(5, None, 0, &[1, 9]);
    for node in 6..=8 {
        check_copy_channel(node, None, 0, &[1, 9, 13]);
    }
}

// Feed a synthetic RAMIN readback through the last step of SetRoot.
// No command execution, firmware result or hardware completion is implied.
fn verify_copy_directory(hw: &mut crate::hw_exec::HwExecManager, service: bool, flush: bool) {
    use nv_win_core::wddm_state::directory::Installed;
    let pd4 = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) }.unwrap();
    let pa = pd4.phys_addr();
    hw.vaspaces[0].pd4_dma = Some(pd4);
    let root = hw.vaspaces[0].root_pd2_pa;
    let ch = &mut hw.channels[0];
    let tracking = ch.fence_pb_va;
    let ramin = unsafe {
        ch.instance_dma
            .as_mut()
            .unwrap()
            .as_mut_ptr()
            .add(0x200)
            .cast::<u64>()
    };
    for wrong in [0, pa, pa | 0x805, root | 0x806] {
        unsafe { ramin.write_volatile(wrong) };
        assert_eq!(hw.installed_directory(0), None);
    }
    unsafe { ramin.write_volatile(pa | 0x806) };
    let expected = Installed::coherent(root, 0, pa, pa | 0x806, tracking).unwrap();
    assert_eq!(
        hw.installed_directory(0),
        Some(expected),
        "service={service}"
    );
    // Aligned aliases can be valid addresses and still name the wrong row.
    hw.channels[0].fence_pb_va += 4096;
    assert_eq!(hw.installed_directory(0), None);
    if service {
        hw.channels[0].gpfifo_va += 4096;
        assert_eq!(hw.installed_directory(0), None);
        hw.channels[0].gpfifo_va -= 4096;
        hw.channels[0].fence_pb_va = tracking;
        hw.channels[0].context_handle += 1;
        assert_eq!(hw.installed_directory(0), None);
        hw.channels[0].context_handle -= 1;
        hw.channels[0].fence_pb_dma =
            unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
        assert_eq!(hw.installed_directory(0), None);
        hw.channels[0].fence_pb_dma.take();
    } else {
        hw.channels[0].fence_pb_va = tracking;
        let private = hw.channels[0].fence_pb_dma.take();
        assert_eq!(hw.installed_directory(0), None);
        hw.channels[0].fence_pb_dma = private;
    }
    assert_eq!(hw.installed_directory(0), Some(expected));
    if flush {
        hw.check_copy_flush(0);
    }
    let pd4 = hw.vaspaces[0].pd4_dma.take();
    assert_eq!(hw.installed_directory(0), None);
    hw.vaspaces[0].pd4_dma = pd4;
}

#[test]
fn directory_readback_accepts_each_tracking_owner() {
    copy_enable_attempt(0, 0x400d0007, false, 0, true);
    for mdl in [false, true] {
        copy_attempt(0, 0x400d0007, true, 0, true, None, mdl);
    }
}

// The fixture supplies statuses but never executes or retires GPU work.
fn copy_enable_attempt(token_status: u32, token: u32, service: bool, fail: usize, enabled: bool) {
    copy_attempt(token_status, token, service, fail, enabled, None, false)
}

fn copy_attempt(
    token_status: u32,
    token: u32,
    service: bool,
    fail: usize,
    enabled: bool,
    release: Option<ReleaseCase>,
    mdl: bool,
) {
    run_copy_attempt(
        (token_status, token),
        service,
        fail,
        enabled,
        release,
        mdl,
        None,
    );
}

#[test]
fn registered_start_fill_receipt_and_release() {
    for mdl in [false, true] {
        crate::dxgk::WddmAdapterContext::with_test_adapter(move |ctx| {
            let before = crate::host::pool_balance();
            let device = ctx.wddm_state.create_device(0).unwrap();
            let handle = ctx
                .wddm_state
                .create_context(device, nv_win_core::wddm_state::PAGING_NODE, 1)
                .unwrap();
            assert!(ctx.wddm_state.publish_system_context(handle));
            run_copy_attempt(
                (0, 0x400d0007),
                true,
                0,
                true,
                Some(ReleaseCase::Clean),
                mdl,
                Some((ctx, device)),
            );
            assert_eq!(ctx.wddm_state.destroy_context(handle), NvStatus::OK);
            assert_eq!(ctx.wddm_state.destroy_device(device), NvStatus::OK);
            assert_eq!(crate::host::pool_balance(), before);
        });
    }
}

fn run_copy_attempt(
    (token_status, token): (u32, u32),
    service: bool,
    fail: usize,
    enabled: bool,
    release: Option<ReleaseCase>,
    mdl: bool,
    adapter: Option<(&mut crate::dxgk::WddmAdapterContext, u32)>,
) {
    use crate::hw_exec::HwExecManager;
    use nv_win_core::fifo::{NV_VIRTUAL_FUNCTION_DOORBELL_BAR0 as BELL, USERD_GP_PUT};
    use nv_win_core::gpu::gsp_rpc::{unpack_message_620, RmAllocHeader, RmControlHeader};
    use nv_win_core::rmapi::engines::EngineInventory;
    let mut f = Fixture::with_bar(0x1000000);
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let group = hw.next_rm_handle;
    let channel = group + 1;
    let asked = fail == 0 && token_status == 0 && token != 0;
    let count = if asked {
        5
    } else if (1..=2).contains(&fail) {
        2
    } else if fail != 0 {
        3
    } else {
        4
    };
    for i in 0..count {
        let mut body = [0; 64];
        let (function, len) = if i < 3 {
            let h = RmAllocHeader {
                client: 123,
                parent: if i == 0 { 234 } else { group + i - 1 },
                object: group + i,
                class: [0xa06c, 0xca6f, 0xcab5][i as usize],
                status: 0,
                params_size: 0,
            };
            (func::GSP_RM_ALLOC, h.encode(&[], &mut body).unwrap())
        } else {
            let mut h = if i == 3 {
                RmControlHeader::request(123, channel, 0xc36f0108, 4, 0)
            } else {
                RmControlHeader::request(123, group, 0xa06c0101, 3, 0)
            };
            h.status = if i == 3 {
                token_status
            } else if enabled {
                0
            } else {
                0x56
            };
            let word = token.to_le_bytes();
            let p = if i == 3 { &word[..] } else { &[1, 0, 0][..] };
            (func::GSP_RM_CONTROL, h.encode(p, &mut body).unwrap())
        };
        let mut rpc = RpcHeader::request(function, len as u32, i, 0);
        rpc.rpc_result = 0;
        pack_message_620(f.page(i), NVDM_TYPE_RM_RPC, &rpc, &body[..len], false, None).unwrap();
    }
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, count);
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.ready = true;
    let mut inventory = EngineInventory::from_compact_mask([0x6202, 0]).unwrap();
    inventory.discover_associations(|_, p| {
        if p[8] == 0 {
            p[12] = 1;
            p[16] = 9;
        }
        Ok(NvStatus::OK)
    });
    s.r620_engines = Some(inventory);
    bound_directory(&mut hw.vaspaces[0], 345);
    hw.vaspaces[0].kmd_pd0_dma = Some(private_pd0());
    let mut table = unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
    let mut owner = ServiceChildren {
        parent: channel,
        fail,
        ..Default::default()
    };
    if service {
        let kind = nv_win_core::wddm_state::PagingQueueKind::from_policy(true, false);
        install_surface(hw, s, &mut owner, &mut table, mdl, kind);
    }
    let context = adapter
        .as_ref()
        .map_or(11, |(ctx, _)| ctx.wddm_state.system_context().unwrap());
    let result = unsafe {
        hw.ensure_channel_live(
            s,
            &mut f.bar,
            context,
            nv_win_core::wddm_state::PAGING_NODE,
            0,
            0,
        )
    };
    assert_eq!(result, enabled.then_some(0));
    assert_eq!(hw.find_channel(context), enabled.then_some(0));
    if enabled {
        verify_copy_directory(hw, service, release.is_none());
        let head = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
        let next = hw.next_rm_handle;
        let held = crate::host::pool_balance();
        let node = nv_win_core::wddm_state::PAGING_NODE;
        hw.vaspaces[0].pd_bound = false;
        assert_eq!(
            unsafe { hw.ensure_channel_live(s, &mut f.bar, context, node, 0, 0) },
            None
        );
        hw.vaspaces[0].pd_bound = true;
        // A cached context is still in the original RM namespace.
        for (client, device) in [(456, 234), (123, 567), (0, 234), (123, 0), (123, 234)] {
            s.static_info.internal_client = client;
            s.static_info.internal_device = device;
            let found = unsafe { hw.ensure_channel_live(s, &mut f.bar, context, node, 0, 0) };
            assert_eq!(found, ((client, device) == (123, 234)).then_some(0));
        }
        if service {
            assert!(
                unsafe { hw.ensure_channel_live(s, &mut f.bar, context, node, 0, 1) }.is_none()
            );
        }
        assert_eq!(hw.next_rm_handle, next);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), head);
        assert_eq!(crate::host::pool_balance(), held);
    }
    let ch = &hw.channels[0];
    assert!(ch.in_use);
    assert_eq!(ch.ready, enabled);
    assert_eq!(ch.gp_put, u32::from(enabled));
    assert_eq!(f.bar.read32(BELL), if enabled { token } else { 0 });
    if service {
        let expected = [0x5080, channel + 2, channel + 1];
        assert_eq!(owner.calls, &expected[..if fail == 0 { 3 } else { fail }]);
        check_queue_frames(hw);
        assert!(ch.gpfifo_dma.is_none());
        let gp = hw.queue_mapping(0).unwrap();
        assert_eq!(
            (
                gp.size(),
                ch.fence_pb_va == ch.gpfifo_va + 131072,
                queue_pages(hw)
            ),
            (176128, true, 43)
        );
        assert!(ch.fence_pb_dma.is_none() && ch.sem_dma.is_none());
        // E30480 initializes the cold queue before the group request.
        // A denied enable retains this view without admitting submissions.
        let bytes = unsafe { core::slice::from_raw_parts(gp.as_ptr(), gp.size()) };
        if asked {
            assert_eq!(&bytes[0x20040..0x20044], &u32::MAX.to_le_bytes());
        }
        assert_eq!(ch.primary_bound(), asked);
        if !enabled {
            assert_eq!(ch.primary_receipt(), None);
            assert_eq!(&bytes[..8], &[0; 8]);
        }
        if enabled {
            let put = unsafe {
                ch.userd_dma
                    .as_ref()
                    .unwrap()
                    .as_ptr()
                    .add(USERD_GP_PUT as usize)
                    .cast::<u32>()
                    .read_volatile()
            };
            assert_eq!(put, 1);
            assert_eq!(
                u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                (16u64 << 40) | (ch.fence_pb_va + 128)
            );
            for (i, w) in [0x20018000u32, 0xcab5, 0x2001a000, 1].iter().enumerate() {
                let at = 0x20080 + i * 4;
                assert_eq!(&bytes[at..at + 4], &w.to_le_bytes());
            }
            // 1418b52d5 runs before the first EDh acquire. The 21-node
            // fixture uses node 16, member 0. The gate isn't a receipt.
            let word = |off| unsafe { table.as_ptr().add(off).cast::<u32>().read_volatile() };
            assert_eq!(word(0x4f0), 0xfeed);
            assert_eq!(word(0x8a0), 0);
            assert_eq!(word(0x640), 0);
            assert_eq!(ch.primary_receipt(), Some(0));
        }
    }
    if let Some((ctx, device)) = adapter {
        let (pad, _) = owner.padding.as_ref().unwrap();
        ctx.check_registered_fill(hw, &mut f.bar, &mut table, pad, device);
        check_queue_frames(hw);
        check_provider(mdl, false);
    }
    let sent = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
    let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    let commands: std::vec::Vec<_> = (3..sent)
        .map(|i| {
            let off = s.queues.cmdq_entry(i) as usize;
            let (_, rpc, p) = unpack_message_620(&mem[off..off + MSG_PAGE_BYTES], false).unwrap();
            assert_eq!((rpc.function, rpc.sequence), (func::GSP_RM_CONTROL, i));
            let (h, b) = RmControlHeader::decode(p).unwrap();
            (h.object, h.cmd, b)
        })
        .collect();
    let mut expected = if fail == 0 {
        std::vec![(channel, 0xc36f0108, &[0; 4][..])]
    } else {
        std::vec![]
    };
    if asked {
        expected.push((group, 0xa06c0101, &[1, 0, 0][..]));
    }
    assert_eq!(commands, expected);
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), count);
    if let Some(case) = release {
        if case == ReleaseCase::Adapter {
            stop_adapter(manager, &mut f, count, group, mdl);
            return;
        }
        retire_copy(hw, &mut f, &mut owner, case, count, service);
        if service {
            check_provider(mdl, false);
        }
        if case == ReleaseCase::Clean {
            if service {
                retire_directory(hw, &mut f, mdl);
            } else {
                // Withdraw the synthetic second user. A retained
                // directory now owns these mappings independently.
                hw.channels[1].in_use = false;
                retire_private_directory(hw, &mut f, 96);
            }
        } else {
            let pinned = crate::host::pool_balance();
            let head = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
            // Previously a failed service release kept the channel in
            // use but the adapter-wide path then destroyed its page table.
            assert!(!unsafe { HwExecManager::teardown_and_free(manager, None, &mut f.bar) });
            assert_eq!(
                crate::host::pool_balance(),
                pinned,
                "lost owner for {case:?}"
            );
            let held = unsafe { &*manager };
            assert!(held.channels[0].in_use && held.vaspaces[0].in_use);
            if service {
                assert_eq!(queue_pages(held), 43);
                check_provider(mdl, false);
            }
            assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), head);
        }
    }
    // No poller or hardware. No dependency on successful scheduling for ownership.
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    if service {
        check_provider(mdl, true);
    }
}

// The service is withdrawn under the manager lock before releasing any
// children (621.01 140e00760). These are fault injections on our delegated
// backend. A response to FREE is not a physical completion observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReleaseCase {
    Adapter,
    NoSession,
    WrongClient,
    Stop,
    Copy,
    Software,
    Channel,
    Group,
    Clean,
}

fn retire_copy(
    hw: &mut crate::hw_exec::HwExecManager,
    f: &mut Fixture,
    owner: &mut ServiceChildren,
    case: ReleaseCase,
    first: u32,
    service: bool,
) {
    use nv_win_core::gpu::gsp_rpc::{unpack_message_620, FreePayload, RmControlHeader};
    use ReleaseCase::*;
    let context = hw.channels[0].context_handle;
    let channel = owner.parent;
    let group = channel - 1;
    let mut expected = std::vec::Vec::new();
    for step in [Stop, Copy, Channel, Group] {
        if matches!(case, NoSession | WrongClient) {
            break;
        }
        let slot = first + expected.len() as u32;
        let mut body = [0; 64];
        let (function, len) = if step == Stop {
            let h = RmControlHeader::request(123, channel, 0xa06f0112, 1, 0);
            (func::GSP_RM_CONTROL, h.encode(&[0], &mut body).unwrap())
        } else {
            let (parent, object) = match step {
                Copy => (channel, channel + 1),
                Channel => (group, channel),
                Group => (234, group),
                _ => unreachable!(),
            };
            (
                func::FREE,
                FreePayload {
                    client: 123,
                    parent,
                    object,
                    status: 0,
                }
                .encode(&mut body)
                .unwrap(),
            )
        };
        let mut rpc = RpcHeader::request(function, len as u32, slot, 0);
        rpc.rpc_result = if step == case { 0x56 } else { 0 };
        pack_message_620(
            f.page(slot),
            NVDM_TYPE_RM_RPC,
            &rpc,
            &body[..len],
            false,
            None,
        )
        .unwrap();
        expected.push((function, body[..len].to_vec()));
        if step == case || step == Copy && case == Software {
            break;
        }
    }
    if case == Software {
        owner.fail = 4;
    }
    let s = unsafe { &mut *f.session };
    if case == WrongClient {
        s.static_info.internal_client += 1;
    }
    let shared = !service && case == Clean;
    if shared {
        hw.channels[1].in_use = true;
        hw.channels[1].vaspace_idx = 0;
        hw.channels[1].context_handle = 12;
        assert_eq!(queue_pages(hw), 96);
    }
    let before = crate::host::pool_balance();
    let limit = first + expected.len() as u32;
    crate::host::script_reply_tail(Some(limit));
    unsafe {
        hw.destroy_channel(
            (case != NoSession).then_some(&mut *s),
            &mut f.bar,
            if shared { 0 } else { u64::MAX },
            context,
        );
    }
    crate::host::script_reply_tail(None);
    if shared {
        // Only instance, USERD, method buffer and error notifier are
        // unmapped. All 96 private leaves must still have an owner.
        assert!(hw.vaspaces[0].in_use && hw.channels[1].in_use);
        assert_eq!(queue_pages(hw), 96);
        assert_eq!(
            before - crate::host::pool_balance(),
            4,
            "mapped DMA dropped"
        );
    }
    let ch = &hw.channels[0];
    assert!(
        !ch.ready && hw.find_channel(context).is_none(),
        "admission after {case:?}"
    );
    assert!(!ch.primary_bound(), "producer after {case:?}");
    assert_eq!(ch.in_use, case != Clean, "missing owner after {case:?}");
    assert_eq!(ch.userd_dma.is_some(), case != Clean);
    if service {
        assert!(ch.gpfifo_dma.is_none());
        assert!(hw.queue_mapping(0).is_some());
        assert_eq!(queue_pages(hw), 43);
    } else {
        assert_eq!(ch.gpfifo_dma.is_some(), case != Clean);
        assert!(hw.queue_mapping(0).is_none());
    }
    assert_eq!(
        f.bar.read32(NV_PGSP_QUEUE_HEAD_0),
        limit,
        "unexpected release after {case:?}"
    );
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), limit);
    let emitted = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    for (n, (func, body)) in expected.iter().enumerate() {
        let slot = first + n as u32;
        let at = s.queues.cmdq_entry(slot) as usize;
        let (_, rpc, payload) =
            unpack_message_620(&emitted[at..at + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!((rpc.sequence, rpc.function), (slot, *func));
        assert_eq!(payload, body);
    }
    let released = service && matches!(case, Software | Channel | Group | Clean);
    assert_eq!(
        owner.calls.iter().filter(|&&h| h == 0xffff).count(),
        usize::from(released)
    );
    if matches!(case, Stop | Copy | Software | Channel | Group | Clean) {
        // An ambiguous failure cannot be retried against a recycled handle.
        unsafe {
            hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, context);
        }
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), limit);
        assert_eq!(
            owner.calls.iter().filter(|&&h| h == 0xffff).count(),
            usize::from(released)
        );
    }
}

fn retire_private_directory(hw: &mut crate::hw_exec::HwExecManager, f: &mut Fixture, pages: usize) {
    let held = crate::host::pool_balance();
    let check = |hw: &crate::hw_exec::HwExecManager| {
        assert_eq!(queue_pages(hw), pages);
        assert_eq!(crate::host::pool_balance(), held);
    };
    check(hw);
    release_directory_replies(hw, f, check);
    assert!(hw.vaspaces[0].kmd_gr_pts.iter().all(Option::is_none));
    assert!(crate::host::pool_balance() < held);
}

fn release_directory_replies(
    hw: &mut crate::hw_exec::HwExecManager,
    f: &mut Fixture,
    check: impl Fn(&crate::hw_exec::HwExecManager),
) {
    use nv_win_core::gpu::gsp_rpc::FreePayload;
    let start = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
    // The retirement mask must protect private and registered mappings alike.
    hw.reclaim_directory(0, 1, Some(unsafe { &mut *f.session }), &mut f.bar);
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), start);
    assert!(hw.take_retired_queue().is_none());
    check(hw);
    for (slot, status) in [(start, 0x56), (start + 1, 0)] {
        let mut body = [0; 64];
        let n = FreePayload {
            client: 123,
            parent: 234,
            object: 345,
            status: 0,
        }
        .encode(&mut body)
        .unwrap();
        let mut header = RpcHeader::request(func::FREE, n as u32, slot, 0);
        header.rpc_result = status;
        pack_message_620(
            f.page(slot),
            NVDM_TYPE_RM_RPC,
            &header,
            &body[..n],
            false,
            None,
        )
        .unwrap();
        crate::host::script_reply_tail(Some(slot + 1));
        hw.reclaim_directory(0, 0, Some(unsafe { &mut *f.session }), &mut f.bar);
        crate::host::script_reply_tail(None);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), slot + 1);
        assert_eq!(hw.vaspaces[0].in_use, status != 0);
        if status != 0 {
            check(hw);
            assert!(hw.take_retired_queue().is_none());
        }
    }
}

// The simulated RM owns the directory beyond channel release. A
// retained directory or a failed release must keep all 43 pages pinned.
fn retire_directory(hw: &mut crate::hw_exec::HwExecManager, f: &mut Fixture, mdl: bool) {
    let start = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
    // A recycled session must never free another client's VA.
    let session = unsafe { &mut *f.session };
    for (client, device) in [(987, 234), (123, 987)] {
        session.static_info.internal_client = client;
        session.static_info.internal_device = device;
        hw.reclaim_directory(0, 0, Some(session), &mut f.bar);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), start, "foreign release");
        check_queue_frames(hw);
    }
    session.static_info.internal_client = 123;
    session.static_info.internal_device = 234;
    release_directory_replies(hw, f, |hw| {
        check_queue_frames(hw);
        check_provider(mdl, false);
    });
    check_provider(mdl, false);
    assert_eq!(queue_pages(hw), 0);
    crate::host::set_irql(2);
    let blocked = hw.take_retired_queue();
    crate::host::set_irql(0);
    assert!(blocked.is_none());
    let retired = hw.take_retired_queue().unwrap();
    assert!(hw.take_retired_queue().is_none());
    check_provider(mdl, false);
    drop(retired);
    check_provider(mdl, true);
}

#[test]
fn registered_release_withdraws_before_freeing_children() {
    use ReleaseCase::*;
    for case in [
        Software,
        NoSession,
        WrongClient,
        Stop,
        Copy,
        Channel,
        Group,
        Clean,
    ] {
        for mdl in [false, true] {
            let before = crate::host::pool_balance();
            copy_attempt(0, 0x400d0007, true, 0, true, Some(case), mdl);
            assert_eq!(crate::host::pool_balance(), before);
        }
    }
}

#[test]
fn grouped_copy_obtains_a_submit_token_before_its_single_schedule() {
    for service in [false, true] {
        copy_enable_attempt(0x56, 0, service, 0, false);
        copy_enable_attempt(0, 0, service, 0, false);
        copy_enable_attempt(0, 0x400d_0007, service, 0, false);
    }
}

#[test]
fn rejected_group_retires_cold_registered_queue_without_publication() {
    for mdl in [false, true] {
        let before = crate::host::pool_balance();
        copy_attempt(0, 0x400d0007, true, 0, false, Some(ReleaseCase::Clean), mdl);
        assert_eq!(crate::host::pool_balance(), before);
    }
}

#[test]
fn service_requires_both_owned_bindings_then_publishes_once() {
    for fail in 1..=3 {
        copy_enable_attempt(0, 0x400d0007, true, fail, false);
    }
    copy_enable_attempt(0, 0x400d0007, true, 0, true);
}

// Script replies through the first rejected token or group enable,
// so no kick is possible. These are the existing port's physical
// channels. Logical GP descriptors do not identify group owners.
fn gr_token_failure(stop: usize, release: Option<usize>) {
    gr_construction(stop, release, None, false);
}

std::thread_local! {
    // Give the manager a BAR1 and a framebuffer length, so `MAIN` takes
    // its video-memory slot instead of system pages.
    static MAIN_IN_VIDEO: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
    // Build with the default layout (the context channel and its sibling
    // channels on context shares) instead of the layout of 2552, which the
    // fixtures below were written for and `EXP_OLD_LAYOUT` keeps.
    static DEFAULT_LAYOUT: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

const PROMOTE: u32 = 0x2080_012b;
const TOKEN: u32 = 0xc36f_0108;
const ENABLE: u32 = 0xa06c_0101;
const SHARE: u32 = 0x9067;

fn graphics_channel(g: u32, a: u32) -> [(u32, u32, u32); 8] {
    [
        (0xca6f, a, g),
        (0xcab5, a + 1, a),
        (0xcd40, a + 2, a),
        (0x902d, a + 3, a),
        (0xce97, a + 4, a),
        (0xcec0, a + 5, a),
        (PROMOTE, 999, 0),
        (TOKEN, a, 0),
    ]
}

fn graphics_group(g: u32, a: u32) -> std::vec::Vec<(u32, u32, u32)> {
    let mut packets = std::vec![(0xa06c, g, 234), (SHARE, g + 1, g)];
    packets.extend(graphics_channel(g, a));
    // The primary channel also creates the group's context images.
    packets.insert(3, (PROMOTE, 999, 0));
    packets
}

const STATIC_GR: u32 = 0x2080_0a32;
const GR_RESERVE: u64 = 30 << 30;

fn gr_replies(
    f: &mut Fixture,
    g: u32,
    packets: &[(u32, u32, u32)],
    fail: Option<usize>,
    refusal: bool,
    global_sizes: &[[u32; 3]],
) {
    use nv_win_core::gpu::gsp_rpc::{RmAllocHeader, RmControlHeader};
    let mut sizes = global_sizes.iter();
    for (i, &(op, object, parent)) in packets.iter().enumerate() {
        let mut body = [0; 0x700];
        let (function, len) = if parent != 0 {
            let h = RmAllocHeader {
                client: 123,
                parent,
                object,
                class: op,
                status: if refusal && fail == Some(i) { 0x56 } else { 0 },
                params_size: 0,
            };
            // An allocation without a known outcome: a reply one byte
            // short of its header.
            let short = usize::from(!refusal && fail == Some(i));
            (
                func::GSP_RM_ALLOC,
                h.encode(&[], &mut body).unwrap() - short,
            )
        } else {
            let t;
            let mut props;
            let p = match op {
                STATIC_GR => {
                    props = [0u8; 0x680];
                    // Match gr_setup's MAIN after 64 subcontext headers and its PATCH.
                    props[..4].copy_from_slice(&(0x201000u32 - 64 * 4096).to_le_bytes());
                    props[0x80..0x84].copy_from_slice(&4096u32.to_le_bytes());
                    for (pair, size) in props[0x88..]
                        .as_chunks_mut::<8>()
                        .0
                        .iter_mut()
                        .zip(sizes.next().unwrap())
                    {
                        pair[..4].copy_from_slice(&size.to_le_bytes());
                    }
                    props[0x8c..0x90].copy_from_slice(&65536u32.to_le_bytes());
                    &props[..]
                }
                PROMOTE => &[0; 0x230][..],
                TOKEN => {
                    t = (0x4000_0000 | (object - g)).to_le_bytes();
                    &t[..]
                }
                ENABLE => &[1, 0, 0][..],
                _ => unreachable!(),
            };
            let mut h = RmControlHeader::request(123, object, op, p.len() as u32, 0);
            if fail == Some(i) {
                h.status = 0x56;
            }
            (func::GSP_RM_CONTROL, h.encode(p, &mut body).unwrap())
        };
        let mut rpc = RpcHeader::request(function, len as u32, i as u32, 0);
        rpc.rpc_result = if !refusal && fail == Some(i) && parent == 0 {
            0x56
        } else {
            0
        };
        pack_message_620(
            f.page(i as u32),
            NVDM_TYPE_RM_RPC,
            &rpc,
            &body[..len],
            false,
            None,
        )
        .unwrap();
    }
}

fn gr_setup(s: &mut GspRuntimeSession, hw: &mut crate::hw_exec::HwExecManager) {
    use nv_win_core::rmapi::engines::EngineInventory;
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.static_info.internal_subdevice = 999;
    s.ready = true;
    let mut inventory = EngineInventory::from_compact_mask([0x6202, 0]).unwrap();
    inventory.discover_associations(|_, p| {
        if p[8] == 0 {
            p[12] = 1;
            p[16] = 9;
        }
        Ok(NvStatus::OK)
    });
    s.r620_engines = Some(inventory);
    bound_directory(&mut hw.vaspaces[0], 345);
    hw.vaspaces[0].kmd_pd0_dma = Some(private_pd0());
    hw.gr_global.queried = true;
    // Cross a table boundary with MAIN and leave a 64 KiB alignment
    // gap before PATCH. Check every word, including that gap.
    hw.gr_global.main_size = 0x201000;
    hw.gr_global.patch_size = 4096;
}

fn gr_construction(stop: usize, release: Option<usize>, pending: Option<usize>, refusal: bool) {
    gr_with_globals(stop, release, pending, refusal, None);
}

fn gr_with_globals(
    stop: usize,
    release: Option<usize>,
    pending: Option<usize>,
    refusal: bool,
    global: Option<(u64, u64)>,
) {
    use crate::hw_exec::HwExecManager;
    use nv_win_core::gpu::gsp_rpc::{unpack_message_620, RmAllocHeader, RmControlHeader};
    let mut f = Fixture::new();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let g = hw.next_rm_handle;
    let default_layout = DEFAULT_LAYOUT.get();
    crate::hw_exec::EXP_GIVEN.set(Some(if default_layout {
        0
    } else {
        crate::hw_exec::EXP_OLD_LAYOUT
    }));
    // The default layout adds a share before the context channel
    // and another before the first sibling on the direct queue.
    let node = if default_layout { 3 } else { 0 };
    let shares = u32::from(default_layout);
    let a = g + 1 + shares;
    let b = g + 7 + 2 * shares;
    let c = g + 9 + 2 * shares;
    let mut packets = graphics_group(g, a);
    packets.extend([
        (SHARE, a + 6, g),
        (0xca6f, b, g),
        (0xcec0, b + 1, b),
        (PROMOTE, 999, 0),
        (TOKEN, b, 0),
        (0xca6f, c, g),
        (0xcec0, c + 1, c),
        (PROMOTE, 999, 0),
        (TOKEN, c, 0),
        (ENABLE, g, 0),
    ]);
    if !default_layout {
        packets.retain(|p| p.0 != SHARE);
    }
    let mut first_promotion = packets.iter().position(|p| p.0 == PROMOTE).unwrap() as u32;
    if global.is_some() {
        packets.insert(first_promotion as usize, (STATIC_GR, 999, 0));
        first_promotion += 1;
    }
    let cutoff = pending.unwrap_or_else(|| {
        packets
            .iter()
            .enumerate()
            .filter(|(_, p)| matches!(p.0, TOKEN | ENABLE))
            .nth(stop)
            .unwrap()
            .0
    });
    let packets = &packets[..=cutoff];
    let count = packets.len() as u32;
    gr_replies(
        &mut f,
        g,
        packets,
        Some(cutoff),
        pending.is_none() || refusal,
        &[[4097, 0, 0]],
    );
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, count);
    let s = unsafe { &mut *f.session };
    gr_setup(s, hw);
    if let Some((length, _)) = global {
        hw.gr_global.queried = false;
        s.static_info.fb_length = length;
        hw.vaspaces[0].next_gr_va = crate::hw_exec::KMD_GR_VA_BASE;
    }
    let video = MAIN_IN_VIDEO.get();
    if video {
        // Video memory behind a BAR0 window, with the instance block
        // and root GSP-RM leaves bound.
        #[derive(Default)]
        struct Card {
            window: u32,
            block: (u32, u32),
            memory: std::collections::HashMap<u64, u32>,
        }
        impl Card {
            fn at(&self, offset: u32) -> u64 {
                nv_win_core::mmu::window::base_of(self.window) + u64::from(offset - 0x70_0000)
            }
            fn qword(&self, fb: u64) -> u64 {
                let word = |at| u64::from(self.memory.get(&at).copied().unwrap_or(0xdead_beef));
                word(fb) | (word(fb + 4) << 32)
            }
        }
        impl nv_win_core::gpu::MmioAccess for Card {
            fn read32(&self, offset: u32) -> u32 {
                match offset {
                    0x10_fd40 => self.window,
                    0xb8_0f60 => self.block.0,
                    0xb8_0f64 => self.block.1,
                    0x70_0000..0x80_0000 => self
                        .memory
                        .get(&self.at(offset))
                        .copied()
                        .unwrap_or(0xdead_beef),
                    _ => 0,
                }
            }
            fn write32(&mut self, offset: u32, value: u32) {
                match offset {
                    0x10_fd40 => self.window = value,
                    0x70_0000..0x80_0000 => {
                        let at = self.at(offset);
                        self.memory.insert(at, value);
                    }
                    _ => {}
                }
            }
        }
        let (physical, bytes, tables) = (0x60_0000_0000u64, 0x4000_0000u64, 0x7_9c00_0000u64);
        let mut card = Card {
            window: 0x0007_f5e0,
            block: (0xefd7_0200, 7),
            ..Card::default()
        };
        for (at, word) in [
            (0x7_efd7_0200u64, 0xefb6_2800u32),
            (0x7_efd7_0204, 7),
            (0x7_efd7_0208, 0),
            (0x7_efd7_020c, 0xcafe_ca11),
            (0x7_efb6_2000, 0xefb6_1012),
            (0x7_efb6_2004, 7),
        ] {
            card.memory.insert(at, word);
        }
        let mut probe = crate::bar1::Bar1::new();
        // A root other than the one the static info names is left alone.
        assert!(!unsafe {
            probe.start(
                &mut card,
                physical,
                bytes,
                tables,
                0x7_efb6_3000,
                0x7_8c00_0000,
                false,
            )
        });
        assert_eq!(card.qword(0x7_efb6_2000), 0x7_efb6_1012);
        assert!(!card.memory.contains_key(&tables));
        // Fresh pool behind every BAR1 mapping fails the translation
        // probe: the tables are written, hooked, and the root entry is
        // put back.
        assert!(!unsafe {
            probe.start(
                &mut card,
                physical,
                bytes,
                tables,
                0x7_efb6_2000,
                0x7_8c00_0000,
                false,
            )
        });
        assert!(!probe.usable() && !probe.bound() && probe.host_aperture().is_none());
        assert_eq!(card.window, 0x0007_f5e0);
        assert_eq!(card.qword(0x7_efb6_2000), 0x7_efb6_1012);
        // PD3 -> PD2 -> PD1 -> two PD0 pages -> big tables at the next
        // 64 KiB boundary; the probe's two entries are cleared again.
        assert_eq!(card.qword(tables), 0x7_9c00_1012);
        assert_eq!(card.qword(tables + 0x1000), 0x7_9c00_2012);
        assert_eq!(card.qword(tables + 0x2000), 0x7_9c00_3012);
        assert_eq!(card.qword(tables + 0x2008), 0x7_9c00_4012);
        assert_eq!(card.qword(tables + 0x2010), 0);
        assert_eq!(card.qword(tables + 0x3000), 0x7_9c01_0012);
        assert_eq!(card.qword(tables + 0x3008), 0);
        assert_eq!(card.qword(tables + 0x4ff0), 0x7_9c02_ff12);
        // 1 GiB less the 32 MiB reserve: the driver window starts at
        // entry 7936 of the second chunk.
        assert_eq!(card.qword(tables + 0x2_0000 + 7936 * 8), 0);
        assert_eq!(card.qword(0x7_8c00_0000), 0);
        let bar1 = std::boxed::Box::leak(std::boxed::Box::new(crate::bar1::Bar1::proven(
            physical, bytes, tables,
        )));
        let mutex =
            std::boxed::Box::leak(std::boxed::Box::new(crate::sync::DispatchMutex::uninit()));
        unsafe { mutex.init() };
        assert!(bar1.usable() && bar1.host_aperture().is_none());
        // A range whose page count times 64 KiB leaves 64 bits is refused
        // before any entry is stored.
        assert!(bar1.open_window(&mut card, 0, usize::MAX).is_none());
        assert!(bar1
            .open_window(&mut card, u64::MAX - 0xfff, 0x2000)
            .is_none());
        hw.bar1 = bar1;
        hw.bar1_mutex = mutex;
        s.static_info.fb_length = 0x7_f000_0000;
    }
    let result = unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 9) };
    if let Some((length, first)) = global {
        let table = hw.vaspaces[0].kmd_gr_pts[0].as_ref().unwrap();
        let words = unsafe { table.as_bytes() }.as_chunks::<8>().0;
        for (i, expected) in [first, first + 4096, 0].into_iter().enumerate() {
            assert_eq!(u64::from_le_bytes(words[i]), expected, "FB {length:#x}");
        }
    }
    for (table, index) in [(32, 0), (33, 512)] {
        let pt = hw.vaspaces[0].kmd_gr_pts[table].as_ref().unwrap();
        for (i, bytes) in unsafe { pt.as_bytes() }
            .as_chunks::<8>()
            .0
            .iter()
            .enumerate()
        {
            let expected = match index + i {
                page @ 0..=512 if video => 0x7_8c00_0691 + page as u64 * 4096,
                page @ 0..=512 => 0x1695 + page as u64 * 4096,
                528 => 0x1695,
                _ => 0,
            };
            assert_eq!(u64::from_le_bytes(*bytes), expected);
        }
    }
    let sent = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
    let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    let mut observed = std::vec::Vec::new();
    for i in 0..sent {
        let off = s.queues.cmdq_entry(i) as usize;
        let (_, rpc, p) = unpack_message_620(&mem[off..off + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc.sequence, i);
        observed.push(match rpc.function {
            func::GSP_RM_ALLOC => {
                let (h, _) = RmAllocHeader::decode(p).unwrap();
                (h.class, h.object, h.parent)
            }
            func::GSP_RM_CONTROL => {
                let (h, params) = RmControlHeader::decode(p).unwrap();
                if i == first_promotion {
                    // First entry of the initializing promotion: MAIN,
                    // not mapped, with its memory type.
                    let (pa, attr) = if video {
                        (0x7_8c00_0000u64, 4)
                    } else {
                        (0x1000, 5)
                    };
                    assert_eq!(&params[0x30..0x38], &pa.to_le_bytes());
                    assert_eq!(&params[0x40..0x48], &0x201000u64.to_le_bytes());
                    assert_eq!(params[0x48..0x50], [attr, 0, 0, 0, 0, 0, 1, 1]);
                }
                (h.cmd, h.object, 0)
            }
            other => (other, 0, 0),
        });
    }
    assert_eq!(observed, packets);
    assert_eq!(result, None);
    assert!(hw.find_channel(11).is_none());
    assert!(hw.channels[0].in_use && !hw.channels[0].ready);
    let ch = &hw.channels[0];
    if let Some(at) = pending {
        assert_eq!(ch.tsg_handle, g);
        assert_eq!(ch.chan_handle, a);
        assert!(ch.instance_dma.is_some() && ch.gpfifo_dma.is_some());
        assert_eq!(ch.main_ctx_dma.is_some(), !video);
        for (index, retained) in [
            (3, ch.copy_handle),
            (4, ch.i2m_handle),
            (5, ch.twod_handle),
            (6, ch.gr3d_handle),
            (7, ch.compute_handle),
        ] {
            assert_eq!(retained, if at >= index { packets[index].1 } else { 0 });
        }
        for (index, slot) in [(10, nv_win_core::wddm_state::GP_PRODUCER), (14, 2)] {
            let sib = &ch.siblings[slot];
            assert_eq!(
                sib.chan_handle,
                if at > index || at == index && !refusal {
                    packets[index].1
                } else {
                    0
                }
            );
            assert_eq!(
                sib.compute_handle,
                if at > index { packets[index + 1].1 } else { 0 }
            );
            assert_eq!(
                sib.instance_dma.is_some(),
                at > index || at == index && !refusal
            );
            assert_eq!(sib.gpfifo_dma.is_some(), at >= index);
            assert!(!sib.ready);
        }
        assert!(unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 9) }.is_none());
        if refusal {
            let members = if at == 10 { 1 } else { 2 };
            assert_eq!(queue_pages(hw), 96 + 514 + 25 * members);
            let rejected = &hw.channels[0].siblings[if at == 10 {
                nv_win_core::wddm_state::GP_PRODUCER
            } else {
                2
            }];
            assert!(rejected.fence_pb_dma.is_some() && rejected.sem_dma.is_some());
        } else if packets[at].2 != 0 {
            unsafe { hw.destroy_channel(Some(s), &mut f.bar, 0, 11) };
        }
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), count);
        assert!(hw.channels[0].in_use && hw.vaspaces[0].in_use);
        unsafe {
            core::ptr::drop_in_place(manager);
            ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
        }
        return;
    }
    assert_eq!(ch.gp_put, 0);
    assert_eq!(ch.num_siblings, stop.saturating_sub(1) as u8);
    assert_eq!(ch.work_submit_token != 0, stop > 0);
    for (i, slot) in [nv_win_core::wddm_state::GP_PRODUCER, 2]
        .iter()
        .copied()
        .enumerate()
    {
        let sib = &ch.siblings[slot];
        assert_eq!(sib.chan_handle != 0, stop > i);
        assert_eq!(sib.gpfifo_dma.is_some(), stop > i);
        assert_eq!(sib.work_submit_token != 0, stop > i + 1);
        assert!(!sib.ready);
        assert_eq!(sib.gp_put, 0);
    }
    assert_eq!(
        unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, node, 0, 9) },
        None
    );
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), sent);
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), count);
    if let Some(case) = HUNG_RELEASE.get() {
        hung_release(manager, &mut f, g, count, case);
    } else if let Some(fail) = release {
        let global_pages = if global.is_some() { 2 } else { 0 };
        gr_release(hw, &mut f, g, count, fail, global_pages);
    }
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
}

#[test]
fn global_gr_max_wire_size_rounds_without_wrap_and_rejects_dma_overflow() {
    let mut props = [0; 0xd0];
    props[0x88..0x8c].copy_from_slice(&u32::MAX.to_le_bytes());
    let spec = nv_win_core::wddm_state::GrBufferSpec::global(&props, 0).unwrap();
    assert_eq!(spec.size, 1usize << 32);
    assert_eq!(spec.aligned_base(u64::MAX - 4095, spec.size), None);
}

#[test]
fn global_gr_pages_fit_the_reported_framebuffer_or_use_coherent_dma() {
    const END: u64 = GR_RESERVE + 8192;
    // The host gives DMA physical address 0x1000, aligned up to 64 KiB.
    for (length, first) in [
        (0, 0x10695),
        // A smaller board keeps them at its own top, not in system memory.
        // 15736 MiB of 16 GiB, 30008 MiB of the last size below the reserve.
        (16 << 30, 0x3_d780_0691),
        (GR_RESERVE - 1, 0x7_5380_0691),
        (END - 1, 0x10695),
        (END, GR_RESERVE | 0x691),
        (32 << 30, GR_RESERVE | 0x691),
        (u64::MAX, GR_RESERVE | 0x691),
    ] {
        let before = crate::host::pool_balance();
        gr_with_globals(3, Some(15), None, false, Some((length, first)));
        assert_eq!(crate::host::pool_balance(), before);
    }
}

#[test]
fn global_gr_retry_discards_unpublished_pages_after_dma_failure() {
    use crate::hw_exec::{HwExecManager, EXP_GIVEN, EXP_OLD_LAYOUT, KMD_GR_VA_BASE};
    let before = crate::host::pool_balance();
    let mut f = Fixture::new();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let g = hw.next_rm_handle;
    let packets = [
        (0xa06c, g, 234),
        (0xca6f, g + 1, g),
        (STATIC_GR, 999, 0),
        (0xa06c, g + 2, 234),
        (0xca6f, g + 3, g + 2),
        (STATIC_GR, 999, 0),
        (PROMOTE, 999, 0),
    ];
    // The second channel needs two pages for ID 3 and no longer requests IDs 4 or 5.
    gr_replies(
        &mut f,
        g,
        &packets,
        Some(6),
        true,
        &[[4096; 3], [4097, 0, 0]],
    );
    let s = unsafe { &mut *f.session };
    gr_setup(s, hw);
    hw.gr_global.queried = false;
    hw.vaspaces[0].next_gr_va = KMD_GR_VA_BASE;
    s.static_info.fb_length = GR_RESERVE + 8191;
    let old = EXP_GIVEN.replace(Some(EXP_OLD_LAYOUT));
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 3);
    // Ten allocations for the private queue, then ID 4 succeeds and ID 5 fails.
    crate::host::fail_allocation(12);
    assert_eq!(
        unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, 0, 0, 9) },
        None
    );
    crate::host::fail_allocation(0);
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 3);
    assert!(!hw.gr_global.queried);
    assert_eq!(hw.gr_global.vram_pa[0], GR_RESERVE);
    assert!(hw.gr_global.bufs[1].is_some() && hw.gr_global.bufs[2].is_none());
    assert!(hw.vaspaces[0].global_gr_vas.iter().all(|&va| va == 0));

    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, packets.len() as u32);
    assert_eq!(
        unsafe { hw.ensure_channel_live(s, &mut f.bar, 12, 0, 0, 9) },
        None
    );
    EXP_GIVEN.set(old);
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), packets.len() as u32);
    assert!(hw.gr_global.queried);
    assert_eq!(hw.gr_global.vram_pa[0], 0);
    assert!(hw.gr_global.bufs[0].is_some() && hw.gr_global.bufs[1].is_none());
    assert_eq!(hw.vaspaces[0].global_gr_vas[0], KMD_GR_VA_BASE);
    let pt = hw.vaspaces[0].kmd_gr_pts[0].as_ref().unwrap();
    let words = unsafe { pt.as_bytes() }.as_chunks::<8>().0;
    assert_eq!(u64::from_le_bytes(words[0]), 0x10695);
    assert_eq!(u64::from_le_bytes(words[1]), 0x11695);
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    drop(f);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn lazy_group_starts_only_after_both_tokens() {
    use crate::hw_exec::{HwExecManager, Materialized, EXP_GIVEN};
    use nv_win_core::fifo::NV_VIRTUAL_FUNCTION_DOORBELL_BAR0 as BELL;
    #[derive(PartialEq)]
    enum Case {
        Success,
        DenySecond,
        StaleSession,
        FailedGuest,
    }
    use Case::*;
    for case in [Success, DenySecond, StaleSession, FailedGuest] {
        let before = crate::host::pool_balance();
        let mut f = Fixture::with_bar(0x1000000);
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        let hw = unsafe { &mut *manager };
        let g = hw.next_rm_handle;
        let mut packets = graphics_group(g, g + 2);
        packets.push((ENABLE, g, 0));
        let primary = packets.len();
        packets.push((SHARE, g + 8, g));
        packets.extend(graphics_channel(g, g + 9));
        packets.extend(graphics_channel(g, g + 15));
        let second_token = packets.len() - 1;
        // Even an unexpected schedule gets a reply, so an extra send is visible.
        packets.push((ENABLE, g, 0));
        gr_replies(
            &mut f,
            g,
            &packets,
            (case == DenySecond).then_some(second_token),
            true,
            &[],
        );
        let s = unsafe { &mut *f.session };
        gr_setup(s, hw);
        let old = EXP_GIVEN.replace(Some(0));
        crate::host::script_reply_tail(Some(packets.len() as u32));
        assert_eq!(
            unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, 3, 0, 6) },
            Some(0)
        );
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), primary as u32);
        assert_eq!(hw.channels[0].lazy_pending, 6);
        match case {
            StaleSession => s.static_info.internal_subdevice += 1,
            FailedGuest => {
                hw.quarantined_member_for_test(1, 0);
                hw.channels[1].lazy_failed = 2;
            }
            _ => {}
        }
        f.bar.write32(BELL, 0);
        let result = unsafe { hw.materialize_members(Some(s), &mut f.bar, 0, 6) };
        crate::host::script_reply_tail(None);
        EXP_GIVEN.set(old);
        let ch = &hw.channels[0];
        assert_eq!(ch.lazy_pending, 0);
        let sent = f.bar.read32(NV_PGSP_QUEUE_HEAD_0) as usize;
        if matches!(case, StaleSession | FailedGuest) {
            assert_eq!(sent, primary);
            assert_eq!(ch.siblings[0].chan_handle, 0);
        } else {
            assert_ne!(ch.siblings[0].work_submit_token, 0);
            assert_ne!(ch.siblings[1].chan_handle, 0);
            assert_eq!(ch.siblings[1].work_submit_token == 0, case == DenySecond);
            assert_eq!(sent, packets.len() - usize::from(case == DenySecond));
        }
        if case != Success {
            assert_eq!(result, Materialized::Failed);
            assert_eq!(ch.lazy_failed, 6);
            assert_eq!(f.bar.read32(BELL), 0);
        } else {
            assert_eq!(result, Materialized::Ready);
            assert_eq!(ch.lazy_failed, 0);
            assert_eq!(f.bar.read32(BELL), ch.siblings[1].work_submit_token);
        }
        for sib in &ch.siblings[..2] {
            assert_eq!(sib.ready, case == Success);
            assert_eq!(sib.gp_put, u32::from(case == Success));
        }
        unsafe {
            core::ptr::drop_in_place(manager);
            ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
        }
        drop(f);
        assert_eq!(crate::host::pool_balance(), before);
    }
}

#[test]
fn incomplete_gr_objects_and_members_keep_their_ancestry() {
    for at in [3, 4, 5, 6, 7, 10, 11, 14, 15] {
        gr_construction(0, None, Some(at), false);
    }
}

#[test]
fn failed_promotion_retains_backing_before_any_rollback() {
    for at in [2, 8, 12, 16] {
        gr_construction(0, None, Some(at), false);
    }
}

// 621.47 141923bb0 keeps MAIN in the local video-memory segment. The
// promotion states that type (host 140465c3a, firmware 13839c8) and the
// mapping uses the video aperture.
#[test]
fn main_context_image_takes_a_video_memory_slot_when_bar1_reaches_it() {
    MAIN_IN_VIDEO.set(true);
    gr_token_failure(3, None);
    gr_construction(0, None, Some(8), false);
    MAIN_IN_VIDEO.set(false);
}

#[test]
fn gr_construction_orders_member_tokens() {
    for stop in 0..4 {
        gr_token_failure(stop, None);
    }
}

// The layout that is on without a `Trial` key (2562): the context channel
// is on a share of its group, its sibling channels on a second one. The
// requests are those of the old layout with the two shares added, each
// before the first channel that names it.
#[test]
fn the_default_layout_asks_for_a_share_before_the_channels_that_name_it() {
    DEFAULT_LAYOUT.set(true);
    for stop in 0..4 {
        gr_token_failure(stop, None);
    }
    DEFAULT_LAYOUT.set(false);
}

#[test]
fn denied_group_member_retains_its_already_mapped_private_buffers() {
    for at in [10, 14] {
        let before = crate::host::pool_balance();
        gr_construction(0, None, Some(at), true);
        assert_eq!(crate::host::pool_balance(), before);
    }
}

// 621.01 1402fa195, 1402fe277 and 1402e3e24. Both release wrappers
// preserve the same header result. P+0c is read for a diagnostic only.
#[test]
fn release_uses_the_provider_result_independent_of_the_diagnostic_word() {
    use nv_win_core::gpu::gsp_rpc::{FreePayload, FREE_PAYLOAD_BYTES};
    for (raw, returned) in [
        (0, 0),
        (0x56, 0x56),
        (0xfeffffff, 0xfeffffff),
        (0xff000000, 0xffff),
        (0xff100009, 0xff100009),
        (0xffffffff, 0xffff),
    ] {
        for diagnostic in [None, Some(0), Some(0x40), Some(0x56)] {
            let mut f = Fixture::new();
            let mut bytes = [0; FREE_PAYLOAD_BYTES];
            let len = diagnostic.map_or(0, |status| {
                FreePayload {
                    client: 1,
                    parent: 2,
                    object: 3,
                    status,
                }
                .encode(&mut bytes)
                .unwrap()
            });
            let mut rpc = RpcHeader::request(func::FREE, len as u32, 0, 0);
            rpc.rpc_result = raw;
            pack_message_620(
                f.page(0),
                NVDM_TYPE_RM_RPC,
                &rpc,
                &bytes[..len],
                false,
                None,
            )
            .unwrap();
            f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
            let s = unsafe { &mut *f.session };
            s.ready = true;
            assert_eq!(
                s.forward_rm_free_live(&mut f.bar, 1, 2, 3),
                Ok(NvStatus(returned)),
                "provider {raw:x}, diagnostic {diagnostic:?}"
            );
            assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), 1);
        }
    }
}

#[test]
fn delegated_channel_with_no_session_keeps_siblings_and_dma() {
    use crate::hw_exec::HwExecManager;
    let initial = crate::host::pool_balance();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    let hw = unsafe { &mut *manager };
    let mut bar = MappedBar0::unmapped();
    hw.vaspaces[0].in_use = true;
    let ch = &mut hw.channels[0];
    ch.in_use = true;
    ch.ready = true;
    ch.context_handle = 12;
    ch.chan_handle = 73;
    ch.tsg_handle = 72;
    ch.num_siblings = 1;
    ch.siblings[0].chan_handle = 74;
    ch.siblings[0].sem_dma = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
    ch.userd_dma = unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
    assert_eq!(crate::host::pool_balance(), initial + 3);
    unsafe { hw.destroy_channel(None, &mut bar, 0, 12) };
    let ch = &hw.channels[0];
    assert!(ch.in_use && !ch.ready);
    assert_eq!(ch.siblings[0].chan_handle, 74);
    assert!(ch.siblings[0].sem_dma.is_some() && ch.userd_dma.is_some());
    assert!(hw.vaspaces[0].in_use);
    assert_eq!(crate::host::pool_balance(), initial + 3);
    // Discard this artificial tree only at fixture shutdown.
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    assert_eq!(crate::host::pool_balance(), initial);
}

#[test]
fn delegated_release_rejects_ambiguous_replies_and_preserves_parents() {
    use ReleaseCase::*;
    for case in [Stop, Copy, Channel, Group, NoSession, WrongClient, Clean] {
        let before = crate::host::pool_balance();
        copy_attempt(0, 0x400d0007, false, 0, true, Some(case), false);
        assert_eq!(crate::host::pool_balance(), before);
    }
}

// Start from the real allocation path with two member channels. No
// successful scheduling or simulated hardware retirement is required.
// This is the port's delegated transport, distinct from local RM.
fn gr_release(
    hw: &mut crate::hw_exec::HwExecManager,
    f: &mut Fixture,
    group: u32,
    first: u32,
    fail: usize,
    global_pages: usize,
) {
    use nv_win_core::gpu::gsp_rpc::{unpack_message_620, FreePayload, RmControlHeader};
    let a = group + 1;
    let b = group + 7;
    let c = group + 9;
    // Siblings are stored by engine slot, 2 before 31. The STOPs
    // precede eviction, channel children, channel and group release.
    let mut script = std::vec::Vec::new();
    for channel in [c, b, a] {
        let mut buf = [0; 64];
        let n = RmControlHeader::request(123, channel, 0xa06f0112, 1, 0)
            .encode(&[0], &mut buf)
            .unwrap();
        script.push((func::GSP_RM_CONTROL, buf[..n].to_vec()));
    }
    let eviction = [1u32, 123, 0, 123, a].map(u32::to_le_bytes);
    let mut buf = [0; 64];
    let n = RmControlHeader::request(123, 999, 0x2080012c, 20, 0)
        .encode(eviction.as_flattened(), &mut buf)
        .unwrap();
    script.push((func::GSP_RM_CONTROL, buf[..n].to_vec()));
    for (parent, object) in [
        (a, a + 5),
        (a, a + 4),
        (a, a + 2),
        (a, a + 3),
        (a, a + 1),
        (group, a),
        (c, c + 1),
        (group, c),
        (b, b + 1),
        (group, b),
        (234, group),
    ] {
        let n = FreePayload {
            client: 123,
            parent,
            object,
            status: 0,
        }
        .encode(&mut buf)
        .unwrap();
        script.push((func::FREE, buf[..n].to_vec()));
    }
    assert_eq!(script.len(), 15);
    let expected = (fail + 1).min(script.len());
    let limit = first + expected as u32;
    for (i, (func, payload)) in script.iter().take(expected).enumerate() {
        let seq = first + i as u32;
        let mut rpc = RpcHeader::request(*func, payload.len() as u32, seq, 0);
        rpc.rpc_result = if i == fail { 0x56 } else { 0 };
        pack_message_620(f.page(seq), NVDM_TYPE_RM_RPC, &rpc, payload, false, None).unwrap();
    }
    let before = crate::host::pool_balance();
    let s = unsafe { &mut *f.session };
    crate::host::script_reply_tail(Some(limit));
    unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
    crate::host::script_reply_tail(None);
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), limit, "release {fail}");
    assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), limit);
    let bytes = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    for (i, (func, body)) in script.iter().take(expected).enumerate() {
        let seq = first + i as u32;
        let off = s.queues.cmdq_entry(seq) as usize;
        let (_, rpc, payload) =
            unpack_message_620(&bytes[off..off + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!((rpc.sequence, rpc.function), (seq, *func), "index {i}");
        assert_eq!(payload, body, "index {i}");
    }
    let held = fail < script.len();
    assert_eq!(hw.channels[0].in_use, held);
    assert_eq!(hw.channels[0].userd_dma.is_some(), held);
    assert!(hw.find_channel(11).is_none());
    assert!(hw.vaspaces[0].in_use);
    if held {
        assert_eq!(crate::host::pool_balance(), before);
        unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), limit);
        assert_eq!(crate::host::pool_balance(), before);
    } else {
        // Primary loses four unaliased allocations, each member
        // loses three. The entries of the slot are invalid; both sets
        // of queue pages and MAIN/PATCH stay until the invalidate is
        // reported complete.
        assert_eq!(before - crate::host::pool_balance(), 4 + 2 * 3);
        assert_eq!(queue_pages(hw), global_pages);
        let held = crate::host::pool_balance();
        hw.settle_private(0, &mut f.bar);
        assert_eq!(crate::host::pool_balance(), held);
        assert_eq!(hw.slot_reservations(0), (1, 2));
        // Complete: three queue allocations, MAIN, PATCH, three for each
        // member and the reservation go, with the slot and both ranges.
        hw.settle_private(0, &mut Settled);
        assert_eq!(held - crate::host::pool_balance(), 3 + 2 + 2 * 3 + 1);
        assert_eq!(hw.slot_reservations(0), (0, 0));
        retire_private_directory(hw, f, global_pages);
    }
}

std::thread_local! {
    // Replace the scripted release of `gr_construction` by `hung_release`.
    static HUNG_RELEASE: core::cell::Cell<Option<Hung>> = const { core::cell::Cell::new(None) };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hung {
    /// Issue 277 as measured: `HwHung` logged, DestroyContext, the first
    /// stop gets no reply, then the timeout reset finds a firmware that
    /// answers again.
    Logged,
    /// The same without `HwHung`: the waiting stop gets no reply.
    Unlogged,
    /// The firmware answers and refuses every stop and the eviction of a
    /// channel known hung: the objects are freed all the same.
    RefusedStops,
    /// The firmware answers the retry but refuses the channel free.
    RefusedFree,
    /// The idle holder of a group is ended after its last member, inside a
    /// bounded pass: its release is cut short by the same bound.
    HolderOutOfTime,
    /// Two quarantined channels: the first asked about gets no reply, and
    /// the pass goes on to the second.
    SkippedSilent,
    /// Three quarantined channels and a firmware that stays silent: the
    /// next pass starts after the first silent one, so the third is asked.
    RotatedScan,
    /// The pass's time is used up in the middle of a release that the
    /// firmware answers: nothing more is sent, and the next pass resumes.
    OutOfTime,
    /// The retry's channel free gets no reply, the firmware frees the
    /// channel afterwards, and the repeated free finds no object.
    DelayedFree,
    /// The channel owns a group in which a channel of another context is
    /// quarantined: the owner is its holder, quarantined with it by the
    /// timeout path, and asked about only after the member is gone.
    HeldGroup,
    /// The last quarantined member is released and its holder, which was
    /// not quarantined, gets no reply: one request in that call, no more.
    SilentHolder,
}

/// The release script of the three-channel group: (function, payload).
fn release_script(group: u32, immediate: u8) -> std::vec::Vec<(u32, std::vec::Vec<u8>)> {
    use nv_win_core::gpu::gsp_rpc::{FreePayload, RmControlHeader};
    let (a, b, c) = (group + 1, group + 7, group + 9);
    let mut script = std::vec::Vec::new();
    let mut buf = [0; 64];
    for channel in [c, b, a] {
        let n = RmControlHeader::request(123, channel, 0xa06f0112, 1, 0)
            .encode(&[immediate], &mut buf)
            .unwrap();
        script.push((func::GSP_RM_CONTROL, buf[..n].to_vec()));
    }
    let eviction = [1u32, 123, 0, 123, a].map(u32::to_le_bytes);
    let n = RmControlHeader::request(123, 999, 0x2080012c, 20, 0)
        .encode(eviction.as_flattened(), &mut buf)
        .unwrap();
    script.push((func::GSP_RM_CONTROL, buf[..n].to_vec()));
    for (parent, object) in [
        (a, a + 5),
        (a, a + 4),
        (a, a + 2),
        (a, a + 3),
        (a, a + 1),
        (group, a),
        (c, c + 1),
        (group, c),
        (b, b + 1),
        (group, b),
        (234, group),
    ] {
        let n = FreePayload {
            client: 123,
            parent,
            object,
            status: 0,
        }
        .encode(&mut buf)
        .unwrap();
        script.push((func::FREE, buf[..n].to_vec()));
    }
    script
}

/// Checks that the commands from `first` on are exactly `expected`.
fn sent_matches(f: &Fixture, first: u32, expected: &[(u32, std::vec::Vec<u8>)]) {
    use nv_win_core::gpu::gsp_rpc::unpack_message_620;
    let s = unsafe { &*f.session };
    assert_eq!(
        f.bar.read32(NV_PGSP_QUEUE_HEAD_0),
        first + expected.len() as u32
    );
    let bytes = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    for (i, (func, body)) in expected.iter().enumerate() {
        let seq = first + i as u32;
        let off = s.queues.cmdq_entry(seq) as usize;
        let (_, rpc, payload) =
            unpack_message_620(&bytes[off..off + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!((rpc.sequence, rpc.function), (seq, *func), "index {i}");
        assert_eq!(payload, body, "index {i}");
    }
}

fn hung_release(
    manager: *mut crate::hw_exec::HwExecManager,
    f: &mut Fixture,
    group: u32,
    first: u32,
    case: Hung,
) {
    use crate::hw_exec::HwExecManager;
    use core::sync::atomic::Ordering;
    let hw = unsafe { &mut *manager };
    let s = unsafe { &mut *f.session };
    let before = crate::host::pool_balance();
    let reply = |f: &mut Fixture, seq: u32, entry: &(u32, std::vec::Vec<u8>), result: u32| {
        let mut rpc = RpcHeader::request(entry.0, entry.1.len() as u32, seq, 0);
        rpc.rpc_result = result;
        pack_message_620(f.page(seq), NVDM_TYPE_RM_RPC, &rpc, &entry.1, false, None).unwrap();
    };
    let forced = release_script(group, 1);
    if case == Hung::SilentHolder {
        hw.quarantined_member_for_test(9, 0);
        unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
        assert!(hw.channels[0].orphan && !hw.channels[0].stuck);
        // The member goes without a request (its objects are gone). The
        // holder ends with it, and its first stop gets no reply: it is
        // quarantined, and this call does not ask about it again.
        let waiting = release_script(group, 0);
        crate::host::script_reply_tail(Some(first));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (1, 1)
        );
        sent_matches(f, first, &waiting[..1]);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), first + 1);
        assert!(!hw.channels[9].in_use);
        assert!(hw.channels[0].in_use && hw.channels[0].stuck);
        assert_eq!(hw.stuck_channels(), 1);
        // The firmware comes back: the late reply is dropped by sequence
        // and the next call releases the holder.
        reply(f, first, &waiting[0], 0);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, first + 1);
        let base = first + 1;
        for (i, entry) in forced.iter().enumerate() {
            reply(f, base + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(base + forced.len() as u32));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (1, 1)
        );
        crate::host::script_reply_tail(None);
        sent_matches(f, base, &forced);
        assert!(!hw.channels[0].in_use && hw.stuck_channels() == 0);
        return;
    }
    if case == Hung::HeldGroup {
        // A channel of another context joined this group, and its release
        // did not finish: quarantined, still a member in RM.
        let guest = 9;
        let g = &mut hw.channels[guest];
        g.in_use = true;
        g.stuck = true;
        g.node_ordinal = 4;
        g.tsg_handle = group;
        g.guest_of = 1;
        // DestroyContext of the owner: the holder of the group, nothing of
        // it is stopped or freed (it was idle).
        unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
        let ch = &hw.channels[0];
        assert!(ch.in_use && ch.orphan && !ch.stuck && !ch.unfinished());
        assert_eq!((hw.stuck_channels(), hw.has_guests(0)), (1, true));
        // Timeout recovery comes for the group: the holder is quarantined
        // with its member, and neither is live work.
        unsafe { hw.destroy_slot(Some(s), &mut f.bar, u64::MAX, 0, true) };
        let ch = &hw.channels[0];
        assert!(ch.in_use && ch.orphan && ch.stuck && !ch.unfinished());
        assert!(ch.userd_dma.is_some() && ch.tsg_handle == group);
        assert_eq!(hw.stuck_channels(), 2);
        // While the member is there the holder is not asked about: the
        // group cannot be freed under it. The member's own retry is
        // refused on the host here (it has no session identity).
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (2, 0)
        );
        assert!(!unsafe { HwExecManager::teardown_and_free(manager, Some(s), &mut f.bar) });
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), first);
        assert_eq!(crate::host::pool_balance(), before);
        // The member is released: the next pass releases the holder, with
        // immediate stops, and the group with it.
        hw.channels[guest].in_use = false;
        hw.channels[guest].stuck = false;
        hw.channels[guest].guest_of = 0;
        for (i, entry) in forced.iter().enumerate() {
            reply(f, first + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(first + forced.len() as u32));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (1, 1)
        );
        crate::host::script_reply_tail(None);
        sent_matches(f, first, &forced);
        let ch = &hw.channels[0];
        assert!(!ch.in_use && !ch.stuck && !ch.orphan && ch.userd_dma.is_none());
        assert_eq!(hw.stuck_channels(), 0);
        return;
    }
    if case == Hung::HolderOutOfTime {
        // DestroyContext of the owner while a member of another context is
        // in the group: the idle holder stays.
        let guest = 9;
        let g = &mut hw.channels[guest];
        g.in_use = true;
        g.stuck = true;
        g.node_ordinal = 4;
        g.tsg_handle = group;
        g.guest_of = 1;
        unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
        assert!(hw.channels[0].orphan && !hw.channels[0].stuck);
        // The member is gone. The pass that released it ends the holder
        // under the pass's bound, as `recover_stuck_within` sets it; the
        // firmware would answer every request.
        hw.channels[guest].in_use = false;
        hw.channels[guest].stuck = false;
        hw.channels[guest].guest_of = 0;
        let waiting = release_script(group, 0);
        for (i, entry) in waiting.iter().enumerate() {
            reply(f, first + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(first + waiting.len() as u32));
        let deadline = crate::hw_exec::now_us() + OUT_OF_TIME_US;
        unsafe { hw.end_group_until(Some(s), &mut f.bar, u64::MAX, Some(0), 11, deadline) };
        // Cut short between two requests: the holder is quarantined, not
        // released without a bound.
        let sent = (f.bar.read32(NV_PGSP_QUEUE_HEAD_0) - first) as usize;
        assert!(sent < waiting.len(), "sent {sent}");
        let ch = &hw.channels[0];
        assert!(ch.in_use && ch.stuck && ch.userd_dma.is_some());
        assert_eq!(hw.stuck_channels(), 1);
        crate::host::script_reply_tail(None);
        // What is left is for later passes; teardown keeps the tree.
        assert!(!unsafe { HwExecManager::teardown_and_free(manager, None, &mut f.bar) });
        return;
    }
    if case == Hung::RefusedStops {
        // Known hung: the stops are immediate, and their status and the
        // eviction's are not a gate (stock frees without any stop).
        hw.channels[0].hung_logged.store(1, Ordering::Release);
        for (i, entry) in forced.iter().enumerate() {
            reply(f, first + i as u32, entry, if i < 4 { 0x56 } else { 0 });
        }
        crate::host::script_reply_tail(Some(first + forced.len() as u32));
        unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
        crate::host::script_reply_tail(None);
        sent_matches(f, first, &forced);
        assert!(!hw.channels[0].in_use && hw.stuck_channels() == 0);
        return;
    }
    // DestroyContext on the hung engine. The firmware does not answer the
    // first stop (measured: 506 ms on the first member, 0xa06f0112).
    let waiting = release_script(group, 0);
    let stop = if case == Hung::Unlogged {
        &waiting[0]
    } else {
        hw.channels[0].hung_logged.store(1, Ordering::Release);
        &forced[0]
    };
    crate::host::script_reply_tail(Some(first));
    unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
    // One request, one timeout: the other two stops are not sent.
    sent_matches(f, first, core::slice::from_ref(stop));
    let ch = &hw.channels[0];
    assert!(ch.in_use && ch.stuck && !ch.ready);
    assert_eq!((ch.context_handle, ch.stuck_context), (0, 11));
    assert!(ch.userd_dma.is_some() && ch.tsg_handle == group);
    assert_eq!(hw.stuck_channels(), 1);
    assert!(hw.find_channel(11).is_none());
    assert_eq!(crate::host::pool_balance(), before);
    // The context is gone: a second destroy finds nothing and asks nothing.
    unsafe { hw.destroy_channel(Some(s), &mut f.bar, u64::MAX, 11) };
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), first + 1);
    if case == Hung::RotatedScan {
        let fake = |hw: &mut HwExecManager, slot: usize| {
            let other = group + 0x100 * slot as u32;
            hw.quarantined_member_for_test(slot, 0);
            hw.channels[slot].guest_of = 0;
            hw.channels[slot].tsg_handle = other;
            let mut buf = [0u8; 16];
            let n = nv_win_core::gpu::gsp_rpc::FreePayload {
                client: 123,
                parent: 234,
                object: other,
                status: 0,
            }
            .encode(&mut buf)
            .unwrap();
            (func::FREE, buf[..n].to_vec())
        };
        let free9 = fake(hw, 9);
        let free12 = fake(hw, 12);
        // A silent firmware: slots 0 and 9 are asked, and the pass ends at
        // the second request without a reply. Slot 12 is not reached.
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (3, 0)
        );
        sent_matches(f, first + 1, &[forced[0].clone(), free9.clone()]);
        // Still silent: the pass starts after slot 0, so slot 12 has its
        // turn and slot 0 waits.
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (3, 0)
        );
        sent_matches(f, first + 3, &[free9.clone(), free12.clone()]);
        assert_eq!(hw.stuck_channels(), 3);
        // The firmware comes back: the five late replies are dropped by
        // sequence. The pass starts after slot 9: 12, then 0, then 9.
        for (i, entry) in [stop, &forced[0], &free9, &free9, &free12]
            .into_iter()
            .enumerate()
        {
            reply(f, first + i as u32, entry, 0);
        }
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, first + 5);
        let base = first + 5;
        let mut all = std::vec![free12];
        all.extend_from_slice(&forced);
        all.push(free9);
        for (i, entry) in all.iter().enumerate() {
            reply(f, base + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(base + all.len() as u32));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (3, 3)
        );
        crate::host::script_reply_tail(None);
        sent_matches(f, base, &all);
        assert_eq!(hw.stuck_channels(), 0);
        return;
    }
    if case == Hung::OutOfTime {
        // The firmware answers again: the late stop reply, then every
        // request of the release in step.
        reply(f, first, stop, 0);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, first + 1);
        let base = first + 1;
        for (i, entry) in forced.iter().enumerate() {
            reply(f, base + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(base + forced.len() as u32));
        // A pass with almost no time: it ends between two requests that
        // would both have been answered.
        assert_eq!(
            unsafe { hw.recover_stuck_within(Some(s), &mut f.bar, u64::MAX, OUT_OF_TIME_US) },
            (1, 0)
        );
        let sent = (f.bar.read32(NV_PGSP_QUEUE_HEAD_0) - base) as usize;
        assert!(sent > 0 && sent < forced.len(), "sent {sent}");
        sent_matches(f, base, &forced[..sent]);
        assert!(hw.channels[0].in_use && hw.channels[0].stuck);
        // The next passes resume where the last one ended: what was
        // answered (stops, eviction, frees) is not sent again, so passes
        // this short still reach the end, one after the other.
        let mut passes = 1;
        while hw.stuck_channels() != 0 {
            let before = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
            let r =
                unsafe { hw.recover_stuck_within(Some(s), &mut f.bar, u64::MAX, OUT_OF_TIME_US) };
            passes += 1;
            assert!(passes < 30 && f.bar.read32(NV_PGSP_QUEUE_HEAD_0) > before);
            assert_eq!(r.0, 1);
        }
        assert!(passes > 2, "passes {passes}");
        crate::host::script_reply_tail(None);
        sent_matches(f, base, &forced);
        assert!(!hw.channels[0].in_use && hw.stuck_channels() == 0);
        return;
    }
    if case == Hung::SkippedSilent {
        // A second quarantined channel in a later slot, in a group of its
        // own; all that is left of it in the firmware is that group.
        let other = group + 0x100;
        hw.quarantined_member_for_test(9, 0);
        hw.channels[9].guest_of = 0;
        hw.channels[9].tsg_handle = other;
        let mut buf = [0u8; 16];
        let n = nv_win_core::gpu::gsp_rpc::FreePayload {
            client: 123,
            parent: 234,
            object: other,
            status: 0,
        }
        .encode(&mut buf)
        .unwrap();
        let free = (func::FREE, buf[..n].to_vec());
        // The firmware does not answer the stop for slot 0 within its wait
        // (request first + 1). The free for slot 9 (first + 2) is answered,
        // after the two stop replies that come late and are dropped by
        // sequence. The pass does not end at the missing reply.
        reply(f, first, stop, 0);
        reply(f, first + 1, &forced[0], 0);
        reply(f, first + 2, &free, 0);
        crate::host::script_reply_jump(first + 3);
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (2, 1)
        );
        sent_matches(f, first + 1, &[forced[0].clone(), free]);
        assert!(hw.channels[0].in_use && hw.channels[0].stuck);
        assert!(!hw.channels[9].in_use);
        assert_eq!(hw.stuck_channels(), 1);
        // The firmware answers for slot 0 as well.
        let base = first + 3;
        for (i, entry) in forced.iter().enumerate() {
            reply(f, base + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(base + forced.len() as u32));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (1, 1)
        );
        crate::host::script_reply_tail(None);
        sent_matches(f, base, &forced);
        assert!(!hw.channels[0].in_use && hw.stuck_channels() == 0);
        return;
    }
    // A retry against a firmware that is still silent costs one request
    // and leaves the quarantine as it is. It is always immediate.
    assert_eq!(
        unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
        (1, 0)
    );
    sent_matches(f, first + 1, &forced[..1]);
    assert!(hw.channels[0].in_use && hw.channels[0].stuck);
    assert_eq!(crate::host::pool_balance(), before);
    // Teardown keeps the tree while a channel is quarantined.
    assert!(!unsafe { HwExecManager::teardown_and_free(manager, Some(s), &mut f.bar) });
    sent_matches(f, first + 2, &forced[..1]);
    // The firmware comes back: the three late stop replies arrive first
    // and are dropped by sequence, then every request is answered.
    for i in 0..3 {
        reply(f, first + i, stop, 0);
    }
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, first + 3);
    let base = first + 3;
    let fail = if case == Hung::RefusedFree {
        9
    } else {
        usize::MAX
    };
    if case == Hung::DelayedFree {
        // Nine requests answered, the channel free (index 9) is not.
        for (i, entry) in forced.iter().take(9).enumerate() {
            reply(f, base + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(base + 9));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (1, 0)
        );
        sent_matches(f, base, &forced[..10]);
        let ch = &hw.channels[0];
        assert!(ch.in_use && ch.stuck && ch.userd_dma.is_some());
        assert_eq!((ch.compute_handle, ch.chan_handle), (0, group + 1));
        // The late success arrives and is dropped by sequence. The free is
        // sent again and finds no object (0x57): the channel is gone, and
        // the pass goes on to the other members and the group. The stops
        // and the eviction were answered and are not sent again.
        reply(f, base + 9, &forced[9], 0);
        let next = base + 10;
        let again = forced[9..].to_vec();
        for (i, entry) in again.iter().enumerate() {
            reply(f, next + i as u32, entry, if i == 0 { 0x57 } else { 0 });
        }
        crate::host::script_reply_tail(Some(next + again.len() as u32));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (1, 1)
        );
        sent_matches(f, next, &again);
        crate::host::script_reply_tail(None);
        let ch = &hw.channels[0];
        assert!(!ch.in_use && !ch.stuck && ch.userd_dma.is_none());
        assert_eq!(hw.stuck_channels(), 0);
        return;
    }
    let sent = forced.len().min(fail.saturating_add(1));
    for (i, entry) in forced.iter().take(sent).enumerate() {
        reply(f, base + i as u32, entry, if i == fail { 0x56 } else { 0 });
    }
    crate::host::script_reply_tail(Some(base + sent as u32));
    let result = unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) };
    sent_matches(f, base, &forced[..sent]);
    if case == Hung::RefusedFree {
        // Answered and refused: still quarantined, memory kept, and the
        // children already freed are not freed twice on the next pass.
        assert_eq!(result, (1, 0));
        let ch = &hw.channels[0];
        assert!(ch.in_use && ch.stuck && ch.userd_dma.is_some());
        assert_eq!((ch.compute_handle, ch.chan_handle), (0, group + 1));
        let next = base + sent as u32;
        // The stops and the eviction were answered and are not repeated;
        // the five children that are gone are skipped.
        let again = forced[9..].to_vec();
        for (i, entry) in again.iter().enumerate() {
            reply(f, next + i as u32, entry, 0);
        }
        crate::host::script_reply_tail(Some(next + again.len() as u32));
        assert_eq!(
            unsafe { hw.recover_stuck(Some(s), &mut f.bar, u64::MAX) },
            (1, 1)
        );
        sent_matches(f, next, &again);
    } else {
        assert_eq!(result, (1, 1));
    }
    crate::host::script_reply_tail(None);
    let ch = &hw.channels[0];
    assert!(!ch.in_use && !ch.stuck && ch.userd_dma.is_none());
    assert_eq!((ch.stuck_context, hw.stuck_channels()), (0, 0));
    assert!(before > crate::host::pool_balance());
    assert!(hw.vaspaces[0].in_use);
}

#[test]
fn a_stop_without_a_reply_quarantines_the_channel_and_a_later_pass_releases_it() {
    let before = crate::host::pool_balance();
    for case in [Hung::Logged, Hung::Unlogged] {
        HUNG_RELEASE.set(Some(case));
        gr_token_failure(3, None);
        HUNG_RELEASE.set(None);
        assert_eq!(crate::host::pool_balance(), before, "{case:?}");
    }
}

#[test]
fn a_channel_known_hung_is_freed_when_its_stops_are_refused() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::RefusedStops));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn a_refused_free_keeps_the_quarantine_and_the_next_pass_resumes() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::RefusedFree));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn a_free_answered_late_is_not_asked_for_forever() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::DelayedFree));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn a_pass_skips_a_channel_that_gets_no_reply_and_asks_the_others() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::SkippedSilent));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn a_silent_channel_does_not_keep_the_later_ones_from_their_turn() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::RotatedScan));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

/// Microseconds of the host test clock, which moves with every reading.
const OUT_OF_TIME_US: u64 = 30;

#[test]
fn a_pass_out_of_time_sends_nothing_more_and_the_next_one_resumes() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::OutOfTime));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn a_quarantined_member_keeps_its_group_holder_until_it_is_released() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::HeldGroup));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn a_holder_ended_inside_a_bounded_pass_is_cut_short_by_the_bound() {
    HUNG_RELEASE.set(Some(Hung::HolderOutOfTime));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
}

#[test]
fn a_holder_that_gets_no_reply_is_asked_once_in_a_recovery_call() {
    let before = crate::host::pool_balance();
    HUNG_RELEASE.set(Some(Hung::SilentHolder));
    gr_token_failure(3, None);
    HUNG_RELEASE.set(None);
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn grouped_release_checks_every_member_control_and_free_reply() {
    let before = crate::host::pool_balance();
    for fail in 0..=15 {
        gr_token_failure(3, Some(fail));
        assert_eq!(crate::host::pool_balance(), before);
    }
}

#[test]
fn directory_refuses_foreign_rm_owner() {
    copy_attempt(
        0,
        0x400d0007,
        true,
        0,
        true,
        Some(ReleaseCase::Clean),
        false,
    );
}

#[test]
fn lost_directory_reply_does_not_allow_a_duplicate_free() {
    use crate::hw_exec::HwExecManager;
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.ready = true;
    let before = crate::host::pool_balance();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    let hw = unsafe { &mut *manager };
    bound_directory(&mut hw.vaspaces[0], 345);
    hw.vaspaces[0].kmd_pd0_dma = Some(private_pd0());
    // The command is published, but there is no reply.
    for _ in 0..2 {
        hw.reclaim_directory(0, 0, Some(s), &mut f.bar);
        assert!(hw.vaspaces[0].in_use);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 1);
        assert_eq!(crate::host::pool_balance(), before + 2);
    }
    assert!(!unsafe { HwExecManager::teardown_and_free(manager, Some(s), &mut f.bar) });
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 1);
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    assert_eq!(crate::host::pool_balance(), before);
}

// Use the adapter-wide path without a prior DestroyContext. Reject
// directory release once. Only its owner may be retried after rejection.
fn stop_adapter(
    manager: *mut crate::hw_exec::HwExecManager,
    f: &mut Fixture,
    first: u32,
    group: u32,
    mdl: bool,
) {
    use crate::hw_exec::HwExecManager;
    use nv_win_core::gpu::gsp_rpc::{unpack_message_620, FreePayload, RmControlHeader};
    let channel = group + 1;
    let mut script = std::vec::Vec::new();
    let mut buf = [0; 64];
    let n = RmControlHeader::request(123, channel, 0xa06f0112, 1, 0)
        .encode(&[0], &mut buf)
        .unwrap();
    script.push((func::GSP_RM_CONTROL, buf[..n].to_vec()));
    for (parent, object) in [
        (channel, channel + 1),
        (group, channel),
        (234, group),
        (234, 345),
        (234, 345),
    ] {
        let n = FreePayload {
            client: 123,
            parent,
            object,
            status: 0,
        }
        .encode(&mut buf)
        .unwrap();
        script.push((func::FREE, buf[..n].to_vec()));
    }
    for (i, (function, body)) in script.iter().enumerate() {
        let slot = first + i as u32;
        let mut rpc = RpcHeader::request(*function, body.len() as u32, slot, 0);
        rpc.rpc_result = if i == 4 { 0x56 } else { 0 };
        pack_message_620(f.page(slot), NVDM_TYPE_RM_RPC, &rpc, body, false, None).unwrap();
    }
    let s = unsafe { &mut *f.session };
    for (count, freed) in [(5, false), (6, true)] {
        crate::host::script_reply_tail(Some(first + count));
        let result = unsafe { HwExecManager::teardown_and_free(manager, Some(s), &mut f.bar) };
        crate::host::script_reply_tail(None);
        assert_eq!(result, freed);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), first + count);
        assert_eq!(f.bar.read32(NV_PGSP_MSGQ_TAIL_0), first + count);
        check_provider(mdl, freed);
        if !freed {
            let held = unsafe { &*manager };
            assert!(!held.channels[0].in_use);
            assert!(held.vaspaces[0].in_use);
            check_queue_frames(held);
        }
    }
    let bytes = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    for (i, (func, body)) in script.iter().enumerate() {
        let seq = first + i as u32;
        let off = s.queues.cmdq_entry(seq) as usize;
        let (_, rpc, payload) =
            unpack_message_620(&bytes[off..off + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!((rpc.sequence, rpc.function), (seq, *func));
        assert_eq!(payload, body);
    }
}

#[test]
fn adapter_stop_retries_only_rejected_directory_after_service_release() {
    let before = crate::host::pool_balance();
    for mdl in [false, true] {
        copy_attempt(
            0,
            0x400d0007,
            true,
            0,
            true,
            Some(ReleaseCase::Adapter),
            mdl,
        );
        assert_eq!(crate::host::pool_balance(), before);
    }
}

#[test]
fn initial_directory_requires_both_rm_owners_before_reserving_pages() {
    use crate::hw_exec::HwExecManager;
    use nv_win_core::mmu::Aperture;

    let check = |(client, device)| {
        let mut f = Fixture::new();
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        let hw = unsafe { &mut *manager };
        let handle = hw.next_rm_handle;
        let s = unsafe { &mut *f.session };
        s.static_info.internal_client = client;
        s.static_info.internal_device = device;
        s.ready = true;
        let result =
            unsafe { hw.bind_vaspace_live(s, &mut f.bar, 0x1234000, 0, Aperture::SystemCoherent) };
        let observed = (
            result,
            hw.next_rm_handle.wrapping_sub(handle),
            f.bar.read32(NV_PGSP_QUEUE_HEAD_0),
            hw.vaspaces.iter().any(|v| v.in_use || v.pd4_dma.is_some()),
        );
        unsafe {
            core::ptr::drop_in_place(manager);
            ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
        }
        observed
    };
    let observations = [(123, 0), (0, 234), (0, 0)].map(check);
    assert_eq!(observations, [(None, 0, 0, false); 3]);
}

#[test]
fn unresolved_directory_allocation_blocks_reuse_and_a_second_request() {
    use crate::hw_exec::HwExecManager;
    use nv_win_core::{
        gpu::gsp_rpc::{RmAllocHeader, RM_ALLOC_HEADER_BYTES},
        mmu::Aperture,
    };
    for fault in [
        Construction::Invalid,
        Construction::WrongOwner(1),
        Construction::Lost,
    ] {
        let mut f = Fixture::new();
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        let hw = unsafe { &mut *manager };
        let handle = hw.next_rm_handle;
        if fault != Construction::Lost {
            let mut bytes = [0u8; RM_ALLOC_HEADER_BYTES];
            RmAllocHeader {
                client: 123,
                parent: if fault == Construction::WrongOwner(1) {
                    567
                } else {
                    234
                },
                object: handle,
                class: 0x90f1,
                status: 0x56,
                params_size: 0,
            }
            .encode(&[], &mut bytes)
            .unwrap();
            let len = bytes.len() - usize::from(fault == Construction::Invalid);
            let mut rpc = RpcHeader::request(func::GSP_RM_ALLOC, len as u32, 0, 0);
            rpc.rpc_result = if fault == Construction::OuterError {
                0x56
            } else {
                0
            };
            pack_message_620(
                f.page(0),
                NVDM_TYPE_RM_RPC,
                &rpc,
                &bytes[..len],
                false,
                None,
            )
            .unwrap();
            f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
        }
        let s = unsafe { &mut *f.session };
        s.static_info.internal_client = 123;
        s.static_info.internal_device = 234;
        s.ready = true;
        for _ in 0..2 {
            assert_eq!(
                unsafe {
                    hw.bind_vaspace_live(s, &mut f.bar, 0x1234000, 0, Aperture::SystemCoherent)
                },
                None
            );
            let va = &hw.vaspaces[0];
            assert!(va.in_use && !va.pd_bound && va.pd4_dma.is_some());
            assert_eq!(va.gsp_vaspace_handle, handle, "{fault:?}");
            assert_eq!(hw.next_rm_handle, handle + 1);
            assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 1);
        }
        // The pending handle still has a number, but must never have a
        // surface attached until a confirmed allocation owns it.
        s.r620_engines = Some(
            nv_win_core::rmapi::engines::EngineInventory::from_compact_mask([0x6202, 0]).unwrap(),
        );
        let mut owner = ServiceChildren::default();
        let mut table =
            unsafe { DmaAllocation::alloc_coherent(65536, DEFAULT_DMA_MAX_PHYS) }.unwrap();
        let view = paging_view(s, &mut owner, cold_scheduler(&mut table));
        hw.physical = crate::dma::physical::tests::provider();
        let kind = nv_win_core::wddm_state::PagingQueueKind::from_policy(true, false);
        assert_eq!(
            unsafe { hw.install_paging_surface(0, 123, 234, view, kind) },
            Err(nv_win_core::scheduler::copy::primary::Failure::Ownership)
        );
        crate::dma::physical::tests::expect("");
        assert!(!unsafe { HwExecManager::teardown_and_free(manager, Some(s), &mut f.bar) });
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 1);
        unsafe {
            core::ptr::drop_in_place(manager);
            ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
        }
    }
}

// The two primary extents live in different 2 MiB leaf tables. A late
// table fault must not publish even one reference to temporary storage.
#[test]
fn private_queue_mapping_is_all_or_nothing() {
    use crate::hw_exec::HwExecManager;
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.ready = true;
    let before = crate::host::pool_balance();
    // Four unaliased allocations, three mapped, the reservation and
    // both leaf tables. Also reject a collision at the final entry.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Fault {
        Allocation(usize),
        Leaf,
        ForeignParent,
        WrongParent,
    }
    use Fault::*;
    for fault in (1..=10)
        .map(Allocation)
        .chain([Leaf, ForeignParent, WrongParent])
    {
        let manager = unsafe { HwExecManager::alloc_uninit() };
        assert!(!manager.is_null());
        let hw = unsafe { &mut *manager };
        let va = &mut hw.vaspaces[0];
        bound_directory(va, 345);
        va.kmd_pd0_dma = Some(private_pd0());
        let first = hw.next_rm_handle;
        if fault == Leaf {
            // Occupied semaphore, the last page of the last extent.
            let mut pt =
                unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) }.unwrap();
            unsafe {
                pt.as_mut_ptr()
                    .cast::<u64>()
                    .add(31)
                    .write_volatile(0x777001)
            };
            va.kmd_gr_pts[252] = Some(pt);
            set_parent(hw, 252, [0x10, 0x101c]);
        } else if matches!(fault, ForeignParent | WrongParent) {
            // The directory can already refer to another leaf table.
            // Never replace a descriptor we did not allocate.
            if fault == WrongParent {
                va.kmd_gr_pts[252] =
                    unsafe { DmaAllocation::alloc_coherent(4096, DEFAULT_DMA_MAX_PHYS) };
            }
            set_parent(hw, 252, [0x10, 0x55501c]);
        } else if let Allocation(n) = fault {
            crate::host::fail_allocation(n);
        }
        let result = unsafe { hw.ensure_channel_live(s, &mut f.bar, 11, 0, 0, 0) };
        crate::host::fail_allocation(0);
        assert!(result.is_none());
        assert_eq!(
            queue_pages(hw),
            usize::from(fault == Leaf),
            "fault {fault:?}"
        );
        assert_eq!(hw.next_rm_handle, first);
        assert!(hw.channels.iter().all(|ch| !ch.in_use));
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), 0);
        if matches!(fault, ForeignParent | WrongParent) {
            let pd = hw.vaspaces[0].kmd_pd0_dma.as_ref().unwrap();
            assert_eq!(
                unsafe { pd.as_ptr().cast::<u64>().add(2 * 252 + 1).read_volatile() },
                0x55501c
            );
        }
        if fault == Leaf {
            let leaf = hw.vaspaces[0].kmd_gr_pts[252].as_ref().unwrap();
            assert_eq!(
                unsafe { leaf.as_ptr().cast::<u64>().add(31).read_volatile() },
                0x777001
            );
        }
        unsafe {
            core::ptr::drop_in_place(manager);
            ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
        }
        assert_eq!(crate::host::pool_balance(), before);
    }
}

#[test]
fn shared_directory_keeps_private_queue_backing_through_release() {
    let before = crate::host::pool_balance();
    copy_attempt(0x56, 0, false, 0, false, Some(ReleaseCase::Clean), false);
    assert_eq!(crate::host::pool_balance(), before);
}

// A confirmed refusal can recycle the RM slot immediately. The entries
// of its private slot are written invalid at the next creation in that
// directory; the backing and the slot wait for a completed invalidate,
// which this BAR never reports.
#[test]
fn private_aliases_are_withdrawn_across_channel_slot_reuse() {
    use crate::hw_exec::HwExecManager;

    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.ready = true;
    let before = crate::host::pool_balance();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let empty = crate::host::pool_balance();
    for (vi, slot) in [(0, 0), (0, 1), (1, 0), (0, 2), (0, 0)] {
        let va = &mut hw.vaspaces[vi];
        if !va.in_use {
            bound_directory(va, 345 + vi as u32);
            va.kmd_pd0_dma = Some(private_pd0());
        }
        refuse_private_group(hw, &mut f, vi);
        assert!(hw.channels.iter().all(|ch| !ch.in_use));
        let va = &hw.vaspaces[vi];
        for (table, width) in [(192, 64), (252, 32)] {
            let pt = va.kmd_gr_pts[table].as_ref().unwrap();
            for (i, word) in unsafe { pt.as_bytes() }
                .as_chunks::<8>()
                .0
                .iter()
                .enumerate()
            {
                // Each mock DMA begins at 1000h. The final tracking
                // page is a separate allocation after 31 PB pages.
                let expected = if i >= (slot + 1) * width || i < slot * width {
                    0
                } else if width == 32 && i % width == 31 {
                    0x168d
                } else {
                    0x168d + (i % width) as u64 * 4096
                };
                assert_eq!(u64::from_le_bytes(*word), expected);
            }
        }
        if slot == 2 {
            assert_eq!(hw.slot_reservations(0), (3, 0));
            retire_private_directory(hw, &mut f, 96);
            assert!(hw.vaspaces[1].in_use);
            assert!(hw.vaspaces[1].kmd_gr_pts[192].is_some());
            // The untouched second directory owns PD0, two tables,
            // three mapped allocations and one reservation.
            assert_eq!(crate::host::pool_balance(), empty + 7);
        }
    }
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    assert_eq!(crate::host::pool_balance(), before);
}

fn refuse_private_group(hw: &mut crate::hw_exec::HwExecManager, f: &mut Fixture, vi: usize) {
    use nv_win_core::gpu::gsp_rpc::{RmAllocHeader, RM_ALLOC_HEADER_BYTES};
    let seq = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
    // The mocked firmware has consumed every earlier command.
    f.bar.write32(NV_PGSP_CMDQ_TAIL_0, seq);
    let mut body = [0; RM_ALLOC_HEADER_BYTES];
    RmAllocHeader {
        client: 123,
        parent: 234,
        object: hw.next_rm_handle,
        class: 0xa06c,
        status: 0x56,
        params_size: 0,
    }
    .encode(&[], &mut body)
    .unwrap();
    let mut rpc = RpcHeader::request(func::GSP_RM_ALLOC, body.len() as u32, seq, 0);
    rpc.rpc_result = 0;
    pack_message_620(f.page(seq), NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, seq + 1);
    let result = unsafe { hw.ensure_channel_live(&mut *f.session, &mut f.bar, 11, 0, vi, 0) };
    assert!(result.is_none());

    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), seq + 1);
}

// The adapter's table has more slots than one address space has private
// ranges. A channel takes the first free slot of each: its addresses
// follow the slot in its own address space, whatever the table index.
#[test]
fn adapter_slots_outnumber_and_do_not_select_the_slots_of_an_address_space() {
    use crate::hw_exec::{HwExecManager, MAX_HW_CHANNELS, MAX_VA_CHANNELS};
    const _: () = assert!(MAX_HW_CHANNELS >= 4 * MAX_VA_CHANNELS);
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.ready = true;
    let before = crate::host::pool_balance();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let empty = crate::host::pool_balance();
    let va = &mut hw.vaspaces[0];
    bound_directory(va, 345);
    va.kmd_pd0_dma = Some(private_pd0());
    // Another address space holds every table slot the old table had,
    // and with them all of its own slots.
    for (i, ch) in hw.channels[..MAX_VA_CHANNELS].iter_mut().enumerate() {
        ch.in_use = true;
        ch.vaspace_idx = 1;
        ch.va_slot = i;
        ch.context_handle = 100 + i as u32;
    }
    // The group is attempted (the mocked firmware refuses it) and its
    // queue is mapped at the first slot of address space 0.
    refuse_private_group(hw, &mut f, 0);
    assert_eq!(queue_pages(hw), 96);
    assert!(hw.channels[MAX_VA_CHANNELS..].iter().all(|c| !c.in_use));
    // A live channel of address space 0 keeps its slot there: the next
    // group takes the one after the two used so far.
    let own = MAX_HW_CHANNELS - 1;
    hw.channels[own].in_use = true;
    hw.channels[own].vaspace_idx = 0;
    hw.channels[own].va_slot = 1;
    hw.channels[own].context_handle = 12;
    refuse_private_group(hw, &mut f, 0);
    // The entries of the first, released slot are invalid by now. Its
    // pages and the slot wait for an invalidate this BAR never completes.
    assert_eq!(queue_pages(hw), 96);
    // With every table slot taken nothing is sent, mapped or allocated.
    for (offset, ch) in hw.channels[MAX_VA_CHANNELS..own].iter_mut().enumerate() {
        ch.in_use = true;
        ch.vaspace_idx = 2;
        ch.va_slot = (MAX_VA_CHANNELS + offset) % MAX_VA_CHANNELS;
    }
    let held = crate::host::pool_balance();
    let handle = hw.next_rm_handle;
    let head = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
    f.bar.write32(NV_PGSP_CMDQ_TAIL_0, head);
    let result = unsafe { hw.ensure_channel_live(&mut *f.session, &mut f.bar, 11, 0, 0, 0) };
    assert!(result.is_none());
    assert_eq!(queue_pages(hw), 0);
    assert_eq!(crate::host::pool_balance(), held);
    assert_eq!(hw.next_rm_handle, handle);
    assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), head);
    // The report names every slot and both address-space views.
    let mut report = [0u8; crate::hw_exec::SLOT_REPORT_MAX];
    let n = hw.slot_report(&mut report).unwrap();
    let word = |at: usize| u32::from_le_bytes(report[at..at + 4].try_into().unwrap());
    assert_eq!(
        [word(0), word(4), word(8), word(12)],
        [1, MAX_HW_CHANNELS as u32, MAX_HW_CHANNELS as u32, 1]
    );
    let slots = 16 + MAX_HW_CHANNELS * crate::hw_exec::SLOT_RECORD_BYTES;
    assert_eq!(n, slots + crate::hw_exec::VA_RECORD_BYTES);
    let last = slots - crate::hw_exec::SLOT_RECORD_BYTES;
    assert_eq!([word(last), word(last + 4)], [own as u32, 12]);
    // Node 0, address space 0, slot 1 in it, no video-memory slot.
    assert_eq!(report[last + 16..last + 20], [0, 0, 1, 0]);
    // Address space 0: one live channel, two reserved private slots.
    assert_eq!(report[slots..slots + 4], [0, 1, 2, 0]);
    assert_eq!(word(slots + 4), 345);
    assert!(hw.slot_report(&mut report[..n - 1]).is_none());
    for ch in hw.channels.iter_mut() {
        ch.in_use = false;
    }
    // PD0, one GP leaf, one fence leaf, then three DMA allocations and a
    // reservation for each of the two published slots.
    assert_eq!(crate::host::pool_balance(), empty + 3 + 4 * 2);
    retire_private_directory(hw, &mut f, 0);
    assert_eq!(crate::host::pool_balance(), empty);
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    assert_eq!(crate::host::pool_balance(), before);
}

// The backing of a rejected group outlives it while the invalidate of its
// withdrawn entries is not reported complete (this BAR never reports it).
// Exercise the last slot of the last leaf, a wrapped command queue,
// and the no-space path while another context still owns the directory.
#[test]
fn private_directory_churn_with_a_peer_and_delayed_retirement() {
    use crate::hw_exec::{HwExecManager, MAX_HW_CHANNELS, MAX_VA_CHANNELS};
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.static_info.internal_client = 123;
    s.static_info.internal_device = 234;
    s.ready = true;
    let before = crate::host::pool_balance();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let empty = crate::host::pool_balance();
    let va = &mut hw.vaspaces[0];
    bound_directory(va, 345);
    va.kmd_pd0_dma = Some(private_pd0());
    // The peer holds the last slot of the table and of the address space.
    let peer = MAX_HW_CHANNELS - 1;
    let last = MAX_VA_CHANNELS - 1;
    hw.channels[peer].in_use = true;
    hw.channels[peer].vaspace_idx = 0;
    hw.channels[peer].va_slot = last;
    hw.channels[peer].context_handle = 12;
    for count in 1..=last {
        refuse_private_group(hw, &mut f, 0);
        // Only the newest slot still has entries.
        assert_eq!(queue_pages(hw), 96);
        assert_eq!(hw.slot_reservations(0), (count, 0));
        assert!(hw.channels[peer].in_use);
        assert!(hw.channels[..peer].iter().all(|c| !c.in_use));
    }
    for count in [last, MAX_VA_CHANNELS] {
        let held = crate::host::pool_balance();
        let handle = hw.next_rm_handle;
        let head = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);
        f.bar.write32(NV_PGSP_CMDQ_TAIL_0, head);
        let result = unsafe { hw.ensure_channel_live(&mut *f.session, &mut f.bar, 11, 0, 0, 0) };
        assert!(result.is_none());
        if count == last {
            hw.reclaim_directory(0, 0, Some(unsafe { &mut *f.session }), &mut f.bar);
            assert!(hw.channels[peer].in_use);
        }
        assert_eq!(queue_pages(hw), 0);
        assert_eq!(hw.slot_reservations(0), (count, 0));
        assert_eq!(crate::host::pool_balance(), held);
        assert_eq!(hw.next_rm_handle, handle);
        assert_eq!(f.bar.read32(NV_PGSP_QUEUE_HEAD_0), head);
        if count == last {
            hw.channels[peer].in_use = false;
            refuse_private_group(hw, &mut f, 0);
            assert_eq!(queue_pages(hw), 96);
        }
    }
    // PD0, eight GP leaves, four fence leaves, three DMA allocations
    // plus a reservation for each published slot.
    assert_eq!(
        crate::host::pool_balance(),
        empty + 13 + 4 * MAX_VA_CHANNELS as isize
    );
    retire_private_directory(hw, &mut f, 0);
    assert_eq!(crate::host::pool_balance(), empty);
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    assert_eq!(crate::host::pool_balance(), before);
}

// Issue 170: one address space that creates and releases a channel 1,000
// times. With the invalidate reported complete each release gives the
// pages and the slot back, so every round takes the first slot again and
// a peer keeps its own.
#[test]
fn private_slot_returns_after_a_completed_invalidate() {
    use crate::hw_exec::{HwExecManager, MAX_HW_CHANNELS};
    let before = crate::host::pool_balance();
    let manager = unsafe { HwExecManager::alloc_uninit() };
    assert!(!manager.is_null());
    let hw = unsafe { &mut *manager };
    let va = &mut hw.vaspaces[0];
    bound_directory(va, 345);
    va.kmd_pd0_dma = Some(private_pd0());
    // A living peer has slot 1 and a reservation of its own.
    let peer = MAX_HW_CHANNELS - 1;
    hw.channels[peer].in_use = true;
    hw.channels[peer].vaspace_idx = 0;
    hw.channels[peer].va_slot = 1;
    hw.channels[peer].context_handle = 12;
    hw.test_ordinary(peer, 123, 234);
    let mut idle = None;
    // The mocked firmware queue does not wrap: a fresh one every 40 rounds.
    for batch in 0..25 {
        let outside = crate::host::pool_balance();
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.static_info.internal_client = 123;
        s.static_info.internal_device = 234;
        s.ready = true;
        let fixture = crate::host::pool_balance() - outside;
        for round in 0..40 {
            refuse_private_group(hw, &mut f, 0);
            assert_eq!(hw.slot_reservations(0), (2, 0), "round {batch}.{round}");
            assert_eq!(queue_pages(hw), 96);
            for (table, width) in [(192, 64), (252, 32)] {
                let pt = hw.vaspaces[0].kmd_gr_pts[table].as_ref().unwrap();
                let words = unsafe { pt.as_bytes() }.as_chunks::<8>().0;
                assert!(words[..width].iter().all(|w| w[0] & 1 != 0));
                assert!(words[width..].iter().all(|w| *w == [0; 8]));
            }
            hw.settle_private(0, &mut Settled);
            assert_eq!(hw.slot_reservations(0), (1, 0));
            assert_eq!(queue_pages(hw), 0);
            // Nothing accumulates: the same balance after every round.
            let now = crate::host::pool_balance() - fixture;
            assert_eq!(*idle.get_or_insert(now), now, "round {batch}.{round}");
        }
        if batch == 24 {
            assert!(hw.channels[peer].in_use);
            hw.channels[peer].in_use = false;
            hw.settle_private(0, &mut Settled);
            assert_eq!(hw.slot_reservations(0), (0, 0));
            retire_private_directory(hw, &mut f, 0);
        }
    }
    unsafe {
        core::ptr::drop_in_place(manager);
        ExFreePoolWithTag(manager.cast(), NVWIN_POOL_TAG);
    }
    assert_eq!(crate::host::pool_balance(), before);
}

#[test]
fn a_spent_control_budget_sends_nothing() {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    while now_us() < 2 {}
    s.control_deadline_us = 1;
    let mut arg = [0x5a; 16];
    let status = s.forward_rm_control_obj_live(&mut f.bar, 11, 22, 0x2080_852b, &mut arg);
    assert_eq!(status, Err(NvStatus::TIMEOUT));
    assert_eq!(arg, [0x5a; 16]);
    let start = s.queues.cmdq_entry(0) as usize;
    let mem = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
    assert!(mem[start..start + 0x80].iter().all(|&b| b == 0));
}

#[test]
fn a_control_budget_ends_the_reply_wait_early() {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    let start = now_us();
    s.control_deadline_us = start + 20_000;
    let mut arg = [0u8; 16];
    // No reply is scripted: the wait ends at the budget, not at the 500 ms of a request.
    let status = s.forward_rm_control_obj_live(&mut f.bar, 11, 22, 0x2080_852b, &mut arg);
    assert_eq!(status, Err(NvStatus::TIMEOUT));
    assert!(now_us() - start < 100_000, "{}", now_us() - start);
}

#[test]
fn a_silent_firmware_costs_one_thermal_poll_its_budget_and_no_verdict_on_the_channels() {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.static_info.internal_client = 11;
    s.internal_subdevice = 22;
    let mut buf = std::vec![0u8; ThermalSource::BUFFER];
    for poll in 1..=3u8 {
        let start = now_us();
        let sample = unsafe { s.poll_thermal(&mut f.bar, &mut buf) };
        let spent = now_us() - start;
        assert!(sample.reading.gpu_mc.is_none());
        assert_eq!(sample.source, 0);
        // One budget for all requests of the poll, not 500 ms for each.
        assert!(
            spent < ThermalSource::POLL_BUDGET_US + 50_000,
            "poll {poll}: {spent}"
        );
        assert_eq!(s.control_deadline_us, 0);
        // A probe cut short by the budget decides nothing, three times at most.
        assert_eq!(
            matches!(s.thermal, ThermalSource::Unprobed),
            poll < 3,
            "poll {poll}"
        );
    }
    assert!(matches!(s.thermal, ThermalSource::Single));
    // The longest poll is kept for the state report, and forgotten with the session.
    let longest = u64::from(s.thermal_poll_max_us());
    assert!(
        (ThermalSource::POLL_BUDGET_US / 2..ThermalSource::POLL_BUDGET_US + 50_000)
            .contains(&longest),
        "{longest}"
    );
    s.forget_session_facts();
    assert_eq!(s.thermal_poll_max_us(), 0);
}

/// Measured on the RTX 5090: a back off restored 575 W over the user's 500 W, the card
/// heated and the workload was stopped. A back off never raises a limit.
#[test]
fn a_power_limit_at_or_below_the_default_is_not_restored() {
    use nv_win_core::gpu::oc_watchdog::Restored;
    use nv_win_core::rmapi::set_gate;
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.static_info.internal_client = 11;
    s.internal_subdevice = 22;
    let mut table = std::vec![0u8; set_gate::POWER_POLICY_TABLE_SIZE];
    for (at, mw) in [(0x8f4, 400_000u32), (0x8f8, 575_000), (0x8fc, 600_000)] {
        table[at..at + 4].copy_from_slice(&mw.to_le_bytes());
    }
    s.power_range = set_gate::PowerRange::from_table(&table);
    s.power_default_mw = set_gate::power_default_in_table(&table);
    assert_eq!(s.power_default(), (Some(575_000), false, false));

    let sent = |s: &mut GspRuntimeSession| {
        let start = s.queues.cmdq_entry(0) as usize;
        let mem = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
        mem[start..start + 0x80].iter().any(|&b| b != 0)
    };
    // A set as the dispatchers make it: the range check, then the outcome of the forward.
    let set = |s: &mut GspRuntimeSession, bar: &mut MappedBar0, mw, sent| {
        let request = set_gate::power_limit_request(mw);
        let vetted = s.vet_set_control(bar, set_gate::POWER_LIMIT_SET, &request);
        s.note_set_result(set_gate::POWER_LIMIT_SET, &vetted.and(sent));
        vetted
    };
    for mw in [500_000, 575_000] {
        assert_eq!(set(s, &mut f.bar, mw, Ok(NvStatus::OK)), Ok(()));
        assert_eq!(s.power_default(), (Some(575_000), true, false), "{mw}");
        assert_eq!(
            s.restore_power_default(&mut f.bar),
            Restored::NothingToRestore
        );
        assert!(!sent(s), "{mw}: nothing goes to the firmware");
    }
    // A set the range check refuses (above the maximum) raises nothing either.
    assert!(set(s, &mut f.bar, 650_000, Ok(NvStatus::OK)).is_err());
    assert_eq!(s.power_default(), (Some(575_000), true, false));
    // Raised and then lowered again: the firmware accepted 500 W, so nothing is owed.
    assert_eq!(set(s, &mut f.bar, 600_000, Ok(NvStatus::OK)), Ok(()));
    assert_eq!(s.power_default(), (Some(575_000), true, true));
    assert_eq!(set(s, &mut f.bar, 500_000, Ok(NvStatus::OK)), Ok(()));
    assert_eq!(s.power_default(), (Some(575_000), true, false));
    assert_eq!(
        s.restore_power_default(&mut f.bar),
        Restored::NothingToRestore
    );
    assert!(!sent(s));
    // A lowering the firmware did not accept leaves the raise in place.
    assert_eq!(set(s, &mut f.bar, 600_000, Ok(NvStatus::OK)), Ok(()));
    for refused in [Ok(NvStatus::INVALID_ARGUMENT), Err(NvStatus::TIMEOUT)] {
        assert_eq!(set(s, &mut f.bar, 500_000, refused), Ok(()));
        assert_eq!(s.power_default(), (Some(575_000), true, true));
    }
    // A raise that went unanswered may have taken effect.
    s.power_raised = false;
    assert_eq!(set(s, &mut f.bar, 600_000, Err(NvStatus::TIMEOUT)), Ok(()));
    assert_eq!(s.power_default(), (Some(575_000), true, true));
    // A set above the default is taken back; with a silent firmware the restore fails
    // and stays owed.
    s.control_deadline_us = now_us() + 20_000;
    assert_eq!(s.restore_power_default(&mut f.bar), Restored::Failed);
    s.control_deadline_us = 0;
    assert!(sent(s));
    assert_eq!(s.power_default(), (Some(575_000), true, true));
}

// The fatal state, the unanswered count, the ECC acknowledgement and the
// shutdown unload, on the same fake ring.
fn fake_now() -> u64 {
    unsafe { crate::nt::KeQueryUnbiasedInterruptTime() }
}

fn sent_rpc(f: &mut Fixture, slot: u32) -> RpcHeader {
    let s = unsafe { &mut *f.session };
    let start = s.queues.cmdq_entry(slot) as usize + MSG_ELEM_HDR_620_NO_ENC;
    let mem = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
    RpcHeader::decode(&mem[start..start + RPC_HEADER_BYTES]).unwrap()
}

#[test]
fn a_fatal_event_ends_the_wait_and_refuses_every_later_request() {
    for id in [event::PMU_HALTED, event::FORCED_DRIVER_SHUTDOWN] {
        let mut f = Fixture::new();
        f.inject_legacy_event(0, id, 0);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
        let s = unsafe { &mut *f.session };
        s.ready = true;
        let start = fake_now();
        // The request is sent, the event arrives instead of the reply,
        // and the wait is over long before its 500 ms.
        assert_eq!(
            s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
            Err(NvStatus::RESET_REQUIRED)
        );
        assert!(fake_now() - start < 1_000_000, "{id:#x}");
        assert!(s.health.fatal());
        assert_eq!(s.health.unanswered(), 0);
        let (seq, head) = (s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0));
        assert_eq!((seq, head), (1, 1));
        // Nothing further is sent by any of the four request paths.
        let mut arg = [0u8; 16];
        assert_eq!(
            s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
            Err(NvStatus::RESET_REQUIRED)
        );
        assert_eq!(
            s.forward_rm_control_obj_live(&mut f.bar, 11, 22, METHOD, &mut arg),
            Err(NvStatus::RESET_REQUIRED)
        );
        assert_eq!(
            s.send_live_rpc(&mut f.bar, func::NOP, &mut arg, 1000),
            Err(NvStatus::RESET_REQUIRED)
        );
        assert_eq!(
            s.forward_rm_alloc_live(&mut f.bar, 11, 22, 33, 0x80, &mut arg),
            AllocReceipt::Absent(NvStatus::RESET_REQUIRED)
        );
        assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (seq, head));
        // A stop does not talk to it either. While the processor has not
        // halted it is the same fatal firmware, and stays refused.
        unsafe { s.stop_live(&mut f.bar) };
        assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (seq, head));
        assert!(!s.ready && s.health.fatal());
        // Once it has halted, the stop ends the fatal state for the next
        // start.
        s.ready = true;
        f.bar.write32(NV_PGSP_RISCV_CPUCTL, RISCV_CPUCTL_HALTED);
        unsafe { s.stop_live(&mut f.bar) };
        assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (seq, head));
        assert!(!s.ready && !s.health.fatal());
    }
}

#[test]
fn the_third_unanswered_request_in_a_row_gives_gsp_rm_up() {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    for n in 1..=2 {
        assert_eq!(
            s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
            Err(NvStatus::TIMEOUT)
        );
        assert_eq!((s.health.unanswered(), s.health.fatal()), (n, false));
    }
    // An answer starts the run again.
    let mut reply = RpcHeader::request(func::FREE, 16, s.rpc_seq, 0);
    reply.rpc_result = 0;
    pack_message_620(f.page(0), NVDM_TYPE_RM_RPC, &reply, &[0; 16], false, None).unwrap();
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    let s = unsafe { &mut *f.session };
    assert_eq!(
        s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
        Ok(NvStatus::OK)
    );
    assert_eq!(s.health.unanswered(), 0);
    let mut arg = [0u8; 16];
    assert_eq!(
        s.forward_rm_control_obj_live(&mut f.bar, 11, 22, METHOD, &mut arg),
        Err(NvStatus::TIMEOUT)
    );
    assert_eq!(
        s.forward_rm_alloc_live(&mut f.bar, 11, 22, 33, 0x80, &mut arg),
        AllocReceipt::Unresolved(NvStatus::TIMEOUT)
    );
    assert!(!s.health.fatal());
    assert_eq!(
        s.send_live_rpc(&mut f.bar, func::NOP, &mut arg, 1000),
        Err(NvStatus::TIMEOUT)
    );
    assert!(s.health.fatal());
    let seq = s.rpc_seq;
    assert_eq!(
        s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
        Err(NvStatus::RESET_REQUIRED)
    );
    assert_eq!(s.rpc_seq, seq);
}

#[test]
fn an_ecc_fast_path_event_is_acknowledged_once_without_a_wait() {
    crate::hw_exec::EXP_GIVEN.set(Some(0x2000_0000));
    let mut f = Fixture::new();
    // An unsolicited event cannot renew another request's polling budget.
    let s = unsafe { &mut *f.session };
    s.reply_spin = true;
    s.reply_spin_until_us = 17;
    let reads = crate::host::QPC_READS.get();
    f.inject_legacy_event(0, event::ECC_POSSIBLE_ERR_FAST_PATH, 0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    let start = fake_now();
    assert!(matches!(
        f.receive(),
        Ok(Some(Msg620::Rpc(h, 0))) if h.function == event::ECC_POSSIBLE_ERR_FAST_PATH
    ));
    assert!(fake_now() - start < 10_000);
    let ack = sent_rpc(&mut f, 0);
    assert_eq!(
        (ack.function, ack.length as usize, ack.sequence),
        (func::ECC_NOTIFIER_WRITE_ACK, RPC_HEADER_BYTES, 0)
    );
    let s = unsafe { &mut *f.session };
    assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (1, 1));
    assert_eq!(s.reply_spin_until_us, 17);
    assert!(s.reply_spin);
    // Only the existing GspEccAck log timestamp.
    assert_eq!(crate::host::QPC_READS.get(), reads + 1);
    assert!(!s.health.fatal());
    // No second acknowledgement without a second event.
    assert!(matches!(f.receive(), Ok(None)));
    let s = unsafe { &mut *f.session };
    assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (1, 1));
}

#[test]
fn no_ecc_acknowledgement_goes_to_a_fatal_firmware_or_a_gone_gpu() {
    // The ECC event is queued behind the event that makes GSP-RM fatal.
    let mut f = Fixture::new();
    f.inject_legacy_event(0, event::PMU_HALTED, 0);
    f.inject_legacy_event(1, event::ECC_POSSIBLE_ERR_FAST_PATH, 0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);
    assert!(matches!(f.receive(), Ok(Some(Msg620::Rpc(h, _))) if h.function == event::PMU_HALTED));
    assert!(matches!(
        f.receive(),
        Ok(Some(Msg620::Rpc(h, 0))) if h.function == event::ECC_POSSIBLE_ERR_FAST_PATH
    ));
    let s = unsafe { &mut *f.session };
    assert!(s.health.fatal());
    assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (0, 0));
    assert_eq!(s.ecc_acks_owed, 0, "dropped, not kept for later");

    // The same for a GPU that is gone.
    let mut f = Fixture::new();
    f.inject_legacy_event(0, event::ECC_POSSIBLE_ERR_FAST_PATH, 0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    unsafe { GspRuntimeSession::mark_gone(f.session) };
    assert!(matches!(f.receive(), Ok(Some(Msg620::Rpc(..)))));
    let s = unsafe { &mut *f.session };
    assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (0, 0));
    assert_eq!(s.ecc_acks_owed, 0);
}

#[test]
fn an_ecc_acknowledgement_never_waits_for_a_ring_slot() {
    let mut f = Fixture::new();
    // Fill the command ring: the firmware in this fixture reads nothing.
    // The acknowledgement path itself is the nonblocking sender.
    let s = unsafe { &mut *f.session };
    s.ecc_acks_owed = u8::MAX;
    let start = fake_now();
    s.flush_ecc_acks(&mut f.bar);
    assert!(
        fake_now() - start < 100_000,
        "filling the ring must not wait"
    );
    let owed = s.ecc_acks_owed;
    assert!(owed > 0 && owed < u8::MAX, "the ring did not fill: {owed}");
    let sent = u32::from(u8::MAX - owed);
    assert_eq!(
        s.rpc_seq, sent,
        "a sequence number only for what was published"
    );
    let head = f.bar.read32(NV_PGSP_QUEUE_HEAD_0);

    // An ECC event with the ring full: the zero-time receive returns the
    // event at once, the acknowledgement stays owed and nothing is spent.
    s.ecc_acks_owed = 0;
    f.inject_legacy_event(0, event::ECC_POSSIBLE_ERR_FAST_PATH, 0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    let start = fake_now();
    assert!(matches!(
        f.receive(),
        Ok(Some(Msg620::Rpc(h, 0))) if h.function == event::ECC_POSSIBLE_ERR_FAST_PATH
    ));
    assert!(
        fake_now() - start < 10_000,
        "a full ring must not stall the receive"
    );
    let s = unsafe { &mut *f.session };
    assert_eq!(s.ecc_acks_owed, 1);
    assert_eq!(
        (s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)),
        (sent, head)
    );
    // The next receive tries again, still without waiting, and still owes
    // exactly one.
    let start = fake_now();
    assert!(matches!(f.receive(), Ok(None)));
    assert!(fake_now() - start < 10_000);
    let s = unsafe { &mut *f.session };
    assert_eq!((s.ecc_acks_owed, s.rpc_seq), (1, sent));
    // Once GSP-RM is fatal the debt is dropped instead of sent.
    s.health.set_fatal();
    let _ = f.receive();
    let s = unsafe { &mut *f.session };
    assert_eq!((s.ecc_acks_owed, s.rpc_seq), (0, sent));
}

#[test]
fn a_gpu_that_is_gone_gets_no_request() {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    unsafe { GspRuntimeSession::mark_gone(s) };
    let mut arg = [0u8; 16];
    assert_eq!(
        s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
        Err(NvStatus::GPU_IS_LOST)
    );
    assert_eq!(
        s.forward_rm_control_obj_live(&mut f.bar, 11, 22, METHOD, &mut arg),
        Err(NvStatus::GPU_IS_LOST)
    );
    assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (0, 0));
    unsafe { s.shutdown_unload(&mut f.bar) };
    assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (0, 0));
    assert!(!s.ready);
}

fn sent_unload(f: &mut Fixture, slot: u32) -> (u32, u64) {
    let s = unsafe { &mut *f.session };
    let start = s.queues.cmdq_entry(slot) as usize;
    let mem = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
    let (kind, body) = unpack_raw_620(&mem[start..start + MSG_PAGE_BYTES], false).unwrap();
    assert_eq!(kind, NVDM_TYPE_GMCAPI);
    let header = GmcApiHeader::decode(body).unwrap();
    assert_eq!(header.size, 8);
    let flags = u64::from_le_bytes(
        body[GMCAPI_HEADER_BYTES..GMCAPI_HEADER_BYTES + 8]
            .try_into()
            .unwrap(),
    );
    (header.command_id(), flags)
}

#[test]
fn shutdown_unload_sends_flags_8_and_waits_only_for_the_processor() {
    // The processor reports suspended (mailbox 0 bit 31) or halted.
    for (register, value) in [
        (NV_PGSP_FALCON_MAILBOX0, 1u32 << 31),
        (NV_PGSP_RISCV_CPUCTL, RISCV_CPUCTL_HALTED),
    ] {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.fsp_sent = true;
        // The register changes only after the request: a bit that was
        // set before it proves nothing about this unload.
        let start = fake_now();
        crate::host::script_register_after_send(register, value);
        unsafe { s.shutdown_unload(&mut f.bar) };
        assert!(fake_now() - start < 1_000_000);
        assert_eq!(
            sent_unload(&mut f, 0),
            (gmcapi_cmd::GSP_UNLOAD, gmcapi_cmd::UNLOAD_SHUTDOWN)
        );
        let s = unsafe { &mut *f.session };
        assert!(!s.ready && s.fsp_sent && s.shm_dma.is_some());
        assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (1, 1));
        // A later D0 or a second D3 sends nothing.
        unsafe { s.shutdown_unload(&mut f.bar) };
        assert_eq!(
            s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!((s.rpc_seq, f.bar.read32(NV_PGSP_QUEUE_HEAD_0)), (1, 1));
    }
}

#[test]
fn shutdown_unload_gives_up_after_its_bound_and_keeps_the_dma() {
    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.fsp_sent = true;
    let start = fake_now();
    unsafe { s.shutdown_unload(&mut f.bar) };
    let waited = (fake_now() - start) / 10;
    assert!((3_000_000..3_200_000).contains(&waited), "{waited}");
    assert!(!s.ready && s.shm_dma.is_some());
    assert_eq!(sent_unload(&mut f, 0).1, 8);
}

// RECOVERY_ACTION and GSP_LOCKDOWN_NOTICE are kept by whichever receive
// consumed them, and a restart of GSP-RM begins with none.
#[test]
fn recovery_and_lockdown_events_are_kept_until_the_next_start() {
    let mut f = Fixture::new();
    // The payload starts with the dwords 4 and 3: type 4 (bus reset)
    // with a true flag, and a non-zero lockdown byte.
    f.inject_legacy_event(0, event::RECOVERY_ACTION, 0);
    f.inject_legacy_event(1, event::GSP_LOCKDOWN_NOTICE, 0);
    f.inject_legacy_event(2, event::TRIGGER_BUGCHECK, 0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 3);
    for id in [
        event::RECOVERY_ACTION,
        event::GSP_LOCKDOWN_NOTICE,
        event::TRIGGER_BUGCHECK,
    ] {
        assert!(matches!(f.receive(), Ok(Some(Msg620::Rpc(h, _))) if h.function == id));
    }
    let s = unsafe { &mut *f.session };
    assert!(s.recovery.bus_reset && s.lockdown);
    assert_eq!(s.recovery.action(), 6);
    // Neither is a fatal state: requests are still sent.
    assert!(!s.health.fatal());
    s.ready = true;
    f.bar.write32(NV_PGSP_RISCV_CPUCTL, RISCV_CPUCTL_HALTED);
    unsafe { s.stop_live(&mut f.bar) };
    assert_eq!(s.recovery.action(), 0);
    assert!(!s.lockdown);
}

impl Fixture {
    fn inject_error_log(&mut self, slot: u32, text: &[u8]) {
        let mut payload = std::vec![0u8; 272];
        payload[0..4].copy_from_slice(&79u32.to_le_bytes());
        payload[16..16 + text.len()].copy_from_slice(text);
        let rpc = RpcHeader::request(event::OS_ERROR_LOG, payload.len() as u32, 38, 0);
        pack_message_620(
            self.page(slot),
            NVDM_TYPE_RM_RPC,
            &rpc,
            &payload,
            false,
            None,
        )
        .unwrap();
    }
}

fn klog_count(needle: &[u8]) -> usize {
    let mut out = std::vec![0u8; 1 << 20];
    let n = crate::klog::read_into(&mut out);
    out[..n]
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

// The Xid text of an OS_ERROR_LOG is recorded by the receive that
// consumed it: a reply wait (where it used to be lost) or the drain.
#[test]
fn error_log_text_is_recorded_once_from_a_reply_wait_and_from_the_drain() {
    let mut f = Fixture::new();
    f.inject_error_log(0, b"xid-in-reply-wait-7741");
    // The wait ends on the fatal event behind it, with no reply.
    f.inject_legacy_event(1, event::PMU_HALTED, 0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);
    let s = unsafe { &mut *f.session };
    s.ready = true;
    assert_eq!(
        s.forward_rm_free_live(&mut f.bar, 11, 22, 33),
        Err(NvStatus::RESET_REQUIRED)
    );
    assert_eq!(klog_count(b"GspErr xid-in-reply-wait-7741"), 1);

    let mut f = Fixture::new();
    f.inject_error_log(0, b"xid-in-drain-7742");
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.drain_events_to_klog(&mut f.bar);
    assert_eq!(klog_count(b"GspErr xid-in-drain-7742"), 1);
}

fn klog_text() -> std::string::String {
    let mut out = std::vec![0u8; 1 << 20];
    let n = crate::klog::read_into(&mut out);
    std::string::String::from_utf8_lossy(&out[..n]).into_owned()
}

/// Issue 277: the fault notice is recorded with its payload and the fault
/// registers, the message is delivered as before, and nothing is written to
/// a fault register.
///
/// The log is one ring shared by every test of this binary, so records of
/// other tests can push these four out between the receive and the read.
/// The round is repeated until one read holds all four.
#[test]
fn the_fault_notice_is_recorded_and_changes_nothing() {
    use nv_win_core::gpu::fault_notice::{Registers, GMC_MMU_FAULT_QUEUED};
    let r = Registers::vf_window();
    let seeds = [
        (r.get, 0x7711_0001u32),
        (r.put, 0x7711_0002),
        (r.status, 0x7711_0003),
        (r.info, 0x7711_0004),
        (r.addr_lo, 0x7711_0005),
        (r.addr_hi, 0x7711_0006),
        (r.inst_lo, 0x7711_0007),
        (r.inst_hi, 0x7711_0008),
    ];
    let mut payload = [0u8; 28];
    for (i, word) in payload.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *word = (0x6600_0000u32 + i as u32).to_le_bytes();
    }
    let expected = [
        "GspMmuQ a=0x0000001c b=0x66000000 c=0x66000001 d=0x66000002",
        "GspMmuQ2 a=0x66000003 b=0x66000004 c=0x66000005 d=0x66000006",
        "GspMmuR a=0x77110001 b=0x77110002 c=0x77110003 d=0x77110004",
    ];
    let mut seen = false;
    for _ in 0..200 {
        let mut f = Fixture::with_bar(0x00c0_0000);
        for (reg, value) in seeds {
            f.bar.write32(reg, value);
        }
        let hdr = GmcApiHeader::request(GMC_MMU_FAULT_QUEUED, payload.len() as u32, 0, 0);
        pack_gmcapi_620(f.page(0), &hdr, &payload).unwrap();
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
        match f.receive() {
            Ok(Some(Msg620::GmcApi(h, plen))) => {
                assert_eq!(h.command_id(), GMC_MMU_FAULT_QUEUED);
                assert_eq!(plen, payload.len());
            }
            _ => panic!("the notice was not delivered"),
        }
        let log = klog_text();
        for (reg, value) in seeds {
            assert_eq!(f.bar.read32(reg), value);
        }
        if expected.iter().all(|line| log.contains(line)) {
            seen = true;
            break;
        }
        std::thread::yield_now();
    }
    assert!(seen, "the three fault records never appeared together");
    // The address and instance registers are a constant on the card: not logged.
    assert!(!klog_text().contains("GspMmuA a=0x77110005"));
}

fn rpc_event(f: &mut Fixture, slot: u32, function: u32, words: &[u32]) {
    let payload = words
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .collect::<std::vec::Vec<_>>();
    let rpc = RpcHeader::request(function, payload.len() as u32, 41, 0);
    pack_message_620(f.page(slot), NVDM_TYPE_RM_RPC, &rpc, &payload, false, None).unwrap();
}

/// Issue 277: the firmware's recovery event is recorded whole, so that a
/// capture names the channel it blamed and the fault block it carried.
#[test]
fn the_recovery_event_is_recorded_whole() {
    // 49 bytes more than a whole number of records: the last word is partial.
    let words: std::vec::Vec<u32> = (0..13).map(|i| 0x5c00_0100 + i).collect();
    let expected = [
        "GspRc a=0x5c000100 b=0x5c000101 c=0x5c000104",
        "GspRcA a=0x00000034 b=0x5c000100 c=0x5c000101 d=0x5c000102",
        "GspRcW a=0x00000003 b=0x5c000103 c=0x5c000104 d=0x5c000105",
        "GspRcW a=0x00000006 b=0x5c000106 c=0x5c000107 d=0x5c000108",
        "GspRcW a=0x00000009 b=0x5c000109 c=0x5c00010a d=0x5c00010b",
        "GspRcW a=0x0000000c b=0x5c00010c c=0x00000000 d=0x00000000",
    ];
    let mut seen = false;
    for _ in 0..200 {
        let mut f = Fixture::new();
        rpc_event(&mut f, 0, event::RC_TRIGGERED, &words);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
        assert!(matches!(f.receive(), Ok(Some(Msg620::Rpc(_, 52)))));
        assert_eq!(unsafe { &*f.session }.rc_events, 1);
        let log = klog_text();
        if expected.iter().all(|line| log.contains(line)) {
            seen = true;
            break;
        }
        std::thread::yield_now();
    }
    assert!(seen, "the recovery records never appeared together");
}

/// Issue 277: an event without a decoder is recorded raw only after a fault
/// notice, and the print stream never is.
#[test]
fn undecoded_events_are_recorded_only_after_a_fault_notice() {
    use nv_win_core::gpu::fault_notice::GMC_MMU_FAULT_QUEUED;
    const BEFORE: &str = "c=0x5e000001 d=0x5e000002";
    const AFTER: &str = "GspEvRaw a=0x00001029 b=0x0000000c c=0x5e000011 d=0x5e000012";
    const PRINT: &str = "c=0x5e000021 d=0x5e000022";
    const GMC: &str = "GspGmcRaw a=0x00040002 b=0x00000004 c=0x5e000031";
    let mut seen = false;
    for _ in 0..200 {
        let mut f = Fixture::with_bar(0x00c0_0000);
        rpc_event(
            &mut f,
            0,
            event::PMU_HALTED,
            &[0x5e00_0001, 0x5e00_0002, 0x5e00_0003],
        );
        let hdr = GmcApiHeader::request(GMC_MMU_FAULT_QUEUED, 0, 0, 0);
        pack_gmcapi_620(f.page(1), &hdr, &[]).unwrap();
        rpc_event(
            &mut f,
            2,
            event::PMU_HALTED,
            &[0x5e00_0011, 0x5e00_0012, 0x5e00_0013],
        );
        rpc_event(
            &mut f,
            3,
            event::UCODE_LIBOS_PRINT,
            &[0x5e00_0021, 0x5e00_0022, 0x5e00_0023],
        );
        let hdr = GmcApiHeader::request(0x0004_0002, 4, 0, 0);
        pack_gmcapi_620(f.page(4), &hdr, &0x5e00_0031u32.to_le_bytes()).unwrap();
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 5);
        for _ in 0..5 {
            assert!(matches!(f.receive(), Ok(Some(_))));
        }
        let log = klog_text();
        assert!(!log.contains(BEFORE));
        assert!(!log.contains(PRINT));
        if log.contains(AFTER) && log.contains(GMC) {
            seen = true;
            break;
        }
        std::thread::yield_now();
    }
    assert!(seen, "the raw records never appeared together");
}

/// Any other GMCAPI event leaves no fault record.
#[test]
fn another_gmc_event_leaves_no_fault_record() {
    let mut f = Fixture::new();
    let hdr = GmcApiHeader::request(0x0004_0002, 4, 0, 0);
    pack_gmcapi_620(f.page(0), &hdr, &0x5a5a_1234u32.to_le_bytes()).unwrap();
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    assert!(matches!(f.receive(), Ok(Some(Msg620::GmcApi(_, 4)))));
    assert!(!klog_text().contains("b=0x5a5a1234"));
}

/// `0x2080_01b2` (`GPU_GET_RECOVERY_ACTION`) answers from the live `GspRuntimeSession::recovery`
/// flags derived from `RECOVERY_ACTION` events without sending an RPC to GSP-RM (#208).
#[test]
fn recovery_action_escape_reports_live_gsp_recovery_flags_without_rpc() {
    use nv_win_abi::wddm::{
        esc_id, NvlEscapeHeader, RmControlInlineHeader, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_STATUS_SUCCESS, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::Wire;

    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    // `inject_legacy_event` payload starts with dwords (4, 3): type 4 (bus reset), true -> action 6.
    f.inject_legacy_event(0, event::RECOVERY_ACTION, 0);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);
    assert!(matches!(f.receive(), Ok(Some(Msg620::Rpc(_, _)))));
    let s = unsafe { &mut *f.session };
    assert_eq!(s.recovery.action(), 6);

    let mut rm = std::boxed::Box::new(RmServer::new());
    let total = NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE + 4;
    let mut buf = std::vec![0u8; total];
    NvlEscapeHeader {
        signature: NVL_ESC_SIGNATURE,
        version: NVL_ESC_VERSION_1_2,
        size: total as u32,
        client_signature: NVL_ESC_CLIENT_SIGNATURE,
        escape_id: esc_id::RM_CONTROL_INLINE,
        reserved0: [0; 3],
        context_id: 0,
        reserved1: [0; 3],
    }
    .encode(&mut buf[..NVL_ESC_HEADER_BYTES])
    .unwrap();
    RmControlInlineHeader {
        h_client: 0,
        h_object: 0,
        cmd: nv_win_core::rmapi::stock_local::GPU_RECOVERY_ACTION,
        params_size: 4,
        status: 0,
    }
    .encode(&mut buf[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE])
    .unwrap();
    buf[total - 4..total].fill(0xa5);

    let written = unsafe { s.dispatch_escape(&mut f.bar, &mut rm, None, &mut buf) }.unwrap();
    assert_eq!(written, total);
    assert_eq!(
        u32::from_le_bytes(buf[0x2c..0x30].try_into().unwrap()),
        NVL_ESC_STATUS_SUCCESS
    );
    let ch = RmControlInlineHeader::decode(
        &buf[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE],
    )
    .unwrap();
    assert_eq!(ch.status, NvStatus::OK.0);
    assert_eq!(
        u32::from_le_bytes(buf[total - 4..total].try_into().unwrap()),
        6
    );
    assert_eq!(
        s.rpc_seq, 0,
        "0x2080_01b2 must be answered locally with zero RPCs"
    );
}

/// `0x2080_123d` (`GR_GET_SM_ISSUE_THROTTLE_CTRL`) queries GSP-RM's internal static list
/// (`0x2080_0b05`) on the internal subdevice: `NOT_SUPPORTED` leaves the caller buffer untouched,
/// a populated reply serves GR0's entries (ignoring GR1), and wrong sizes return `0x3a` without RPC.
#[test]
fn sm_issue_throttle_ctrl_queries_internal_static_list() {
    use nv_win_core::gpu::gsp_rpc::RM_CONTROL_HEADER_BYTES;
    use nv_win_core::rmapi::kernel_graphics as kgr;

    let run = |reply_status: u32,
               gr0: &[(u32, u32)],
               params: &mut [u8]|
     -> (Result<NvStatus, NvStatus>, u32) {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        let total = RM_CONTROL_HEADER_BYTES + kgr::INTERNAL_STATIC_SM_ISSUE_THROTTLE_BYTES;
        let mut reply = std::vec![0u8; total];
        for (i, v) in [
            s.static_info.internal_client,
            s.internal_subdevice,
            kgr::CMD_INTERNAL_STATIC_GET_SM_ISSUE_THROTTLE_CTRL,
            reply_status,
            kgr::INTERNAL_STATIC_SM_ISSUE_THROTTLE_BYTES as u32,
            0,
            0,
            0,
            0,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            reply[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        let body = &mut reply[RM_CONTROL_HEADER_BYTES..];
        body[0..4].copy_from_slice(&(gr0.len() as u32).to_le_bytes());
        for (i, &(idx, data)) in gr0.iter().enumerate() {
            body[4 + 8 * i..8 + 8 * i].copy_from_slice(&idx.to_le_bytes());
            body[8 + 8 * i..12 + 8 * i].copy_from_slice(&data.to_le_bytes());
        }
        // Populate GR1 with non-zero data to confirm only GR0 is read.
        body[kgr::SM_ISSUE_THROTTLE_LIST_BYTES..kgr::SM_ISSUE_THROTTLE_LIST_BYTES + 4]
            .copy_from_slice(&1u32.to_le_bytes());

        let mut h = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, 0, 0);
        h.rpc_result = 0;
        let mut pages = std::vec![0u8; 20 * 4096];
        let (_, count) =
            pack_message_620(&mut pages, NVDM_TYPE_RM_RPC, &h, &reply, false, None).unwrap();
        for slot in 0..count {
            let o = slot as usize * 4096;
            f.page(slot).copy_from_slice(&pages[o..o + 4096]);
        }
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, count);

        let res =
            s.forward_rm_control_live(&mut f.bar, kgr::CMD_GET_SM_ISSUE_THROTTLE_CTRL, params);
        (res, s.rpc_seq)
    };

    // Wrong size returns INVALID_PARAM_STRUCT (0x3a) without sending any RPC.
    let mut short = [0xa5u8; 16];
    let (res, seq) = run(0, &[], &mut short);
    assert_eq!((res, seq), (Ok(NvStatus(0x3a)), 0));
    assert!(short.iter().all(|&b| b == 0xa5));

    // GSP-RM answers NOT_SUPPORTED (e.g., GA102): NOT_SUPPORTED with caller buffer untouched.
    let mut untouched = std::vec![0xa5u8; kgr::SM_ISSUE_THROTTLE_LIST_BYTES];
    let (res, seq) = run(NvStatus::NOT_SUPPORTED.0, &[], &mut untouched);
    assert_eq!((res, seq), (Ok(NvStatus::NOT_SUPPORTED), 1));
    assert!(untouched.iter().all(|&b| b == 0xa5));

    // GSP-RM returns a GR0 list: size 0 copies GR0 out and ignores GR1.
    let mut out = std::vec![0u8; kgr::SM_ISSUE_THROTTLE_LIST_BYTES];
    let (res, seq) = run(0, &[(5, 0x55), (6, 0x66)], &mut out);
    assert_eq!((res, seq), (Ok(NvStatus::OK), 1));
    let rd = |off: usize| u32::from_le_bytes(out[off..off + 4].try_into().unwrap());
    assert_eq!(
        [rd(0), rd(4), rd(8), rd(12), rd(16), rd(20)],
        [2, 5, 0x55, 6, 0x66, 0]
    );
}

/// `NV2080_CTRL_CMD_FB_STATS_GET` (`0x2080_132f`, 9,728 B) writes the global totals and CPU-RM
/// entry from the decoded R620 static config, then fetches GSP-RM's entry via internal control
/// `NV2080_CTRL_CMD_GSP_FB_STATS_GET` (`0x2080_132a`, 4,848 B).
#[test]
fn fb_stats_get_writes_cpu_entry_and_fetches_gsp_entry() {
    use nv_win_core::gpu::fb_heap_gmc::{
        CMD_FB_STATS_GET, CMD_GSP_FB_STATS_GET, FB_STATS_BYTES, FB_STATS_ENTRY_BYTES,
        FB_STATS_GSP_ENTRY,
    };
    use nv_win_core::gpu::gsp_rpc::RM_CONTROL_HEADER_BYTES;

    let encode_init = || -> std::vec::Vec<u8> {
        fn push_imm(out: &mut std::vec::Vec<u8>, tag: u16, scope: u16, v: u32) {
            let hdr = u64::from(tag) | (u64::from(scope) << 16) | (u64::from(v) << 32);
            out.extend_from_slice(&hdr.to_le_bytes());
        }
        fn push_u64(out: &mut std::vec::Vec<u8>, tag: u16, scope: u16, v: u64) {
            let hdr = u64::from(tag) | (u64::from(scope) << 16) | (2u64 << 28) | (1u64 << 32);
            out.extend_from_slice(&hdr.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        let mut out = std::vec::Vec::new();
        // fb_length = 0x5_ff40_0000 (24 GiB - 12 MiB), 3 regions: usable + untagged + GSP carveout.
        push_u64(&mut out, 0x1010, 0, 0x5_ff40_0000);
        push_imm(&mut out, 0x10, 0, 3);
        // Region 0: usable
        push_u64(&mut out, 0x1011, 0, 0);
        push_u64(&mut out, 0x1012, 0, 0x5_e6f0_0000 - 1);
        push_u64(&mut out, 0x1013, 0, 0);
        push_imm(&mut out, 0x13, 0, 0);
        // Region 1: untagged reserved
        push_u64(&mut out, 0x1011, 1, 0x5_e6f0_0000);
        push_u64(&mut out, 0x1012, 1, 0x5_ed4a_0000 - 1);
        push_u64(&mut out, 0x1013, 1, 0x65a_0000);
        push_imm(&mut out, 0x13, 1, 0);
        // Region 2: GSP carveout (tag 1)
        push_u64(&mut out, 0x1011, 2, 0x5_ed4a_0000);
        push_u64(&mut out, 0x1012, 2, 0x5_fa47_0000 - 1);
        push_u64(&mut out, 0x1013, 2, 0x9f0_0000);
        push_imm(&mut out, 0x13, 2, 1);
        out
    };

    let run = |with_regions: bool,
               reply_status: u32,
               gsp_reserved_heap: u64,
               params: &mut [u8]|
     -> (Result<NvStatus, NvStatus>, u32, Option<[u32; 3]>) {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;
        if with_regions {
            let tlv = encode_init();
            s.config.decode(&tlv, |_| {}).unwrap();
        }

        let total = RM_CONTROL_HEADER_BYTES + FB_STATS_ENTRY_BYTES;
        let mut reply = std::vec![0u8; total];
        for (i, v) in [
            s.static_info.internal_client,
            s.internal_subdevice,
            CMD_GSP_FB_STATS_GET,
            reply_status,
            FB_STATS_ENTRY_BYTES as u32,
            0,
            0,
            0,
            0,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            reply[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        let body = &mut reply[RM_CONTROL_HEADER_BYTES..];
        body[0..8].copy_from_slice(&gsp_reserved_heap.to_le_bytes());
        body[8..16].copy_from_slice(&(gsp_reserved_heap / 2).to_le_bytes());
        body[16..24].copy_from_slice(&0x100_0000u64.to_le_bytes());

        let mut h = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, 0, 0);
        h.rpc_result = 0;
        let mut pages = std::vec![0u8; 8 * 4096];
        let (_, count) =
            pack_message_620(&mut pages, NVDM_TYPE_RM_RPC, &h, &reply, false, None).unwrap();
        for slot in 0..count {
            let o = slot as usize * 4096;
            f.page(slot).copy_from_slice(&pages[o..o + 4096]);
        }
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, count);

        let res = s.forward_rm_control_live(&mut f.bar, CMD_FB_STATS_GET, params);
        // Inspect the (client, object, cmd) sent in the first CMDQ RPC element when an RPC was issued.
        let sent = if s.rpc_seq > 0 {
            let start =
                s.queues.cmdq_entry(0) as usize + MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
            let mem = unsafe { s.shm_dma.as_mut().unwrap().as_bytes_mut() };
            let rd = |i: usize| {
                u32::from_le_bytes(mem[start + i * 4..start + i * 4 + 4].try_into().unwrap())
            };
            Some([rd(0), rd(1), rd(2)])
        } else {
            None
        };
        (res, s.rpc_seq, sent)
    };

    // Wrong size returns INVALID_PARAM_STRUCT (0x3a) with zero RPCs.
    let mut short = [0xa5u8; 64];
    let (res, seq, sent) = run(true, 0, 0, &mut short);
    assert_eq!((res, seq, sent), (Ok(NvStatus(0x3a)), 0, None));
    assert!(short.iter().all(|&b| b == 0xa5));

    // Missing regions returns GENERIC (0xffff) with zero RPCs and leaves buffer untouched.
    let mut missing = std::vec![0xa5u8; FB_STATS_BYTES];
    let (res, seq, sent) = run(false, 0, 0, &mut missing);
    assert_eq!((res, seq, sent), (Ok(NvStatus(0xffff)), 0, None));
    assert!(missing.iter().all(|&b| b == 0xa5));

    // Decoded regions write CPU-RM stats and fetch GSP-RM's entry via CMD_GSP_FB_STATS_GET.
    let mut out = std::vec![0x5au8; FB_STATS_BYTES];
    let (res, seq, sent) = run(true, 0, 0x380_0000, &mut out);
    assert_eq!(
        (res, seq, sent),
        (
            Ok(NvStatus::OK),
            1,
            Some([0xc1d0_0001, 0x2080_0001, CMD_GSP_FB_STATS_GET]),
        )
    );
    let rd64 = |off: usize| u64::from_le_bytes(out[off..off + 8].try_into().unwrap());
    let expected_usable = 0x5_e6f0_0000 - 0x3_0000;
    let base_heap = nv_win_core::gpu::fb_heap_gmc::reserved_heap(expected_usable, 0, 0);
    let expected_heap = nv_win_core::gpu::fb_heap_gmc::reserved_heap(
        expected_usable,
        0,
        nv_win_core::gpu::fb_heap_gmc::GB20X_CLIENT_CONTEXT_RESERVE,
    );
    assert_eq!(
        expected_heap,
        base_heap + nv_win_core::gpu::fb_heap_gmc::GB20X_CLIENT_CONTEXT_RESERVE
    );
    let expected_total = 25_757_220_864u64;
    let expected_os = expected_total - (0x65a_0000 + 0xcfd_0000) - 0x3_0000 - expected_heap;
    assert_eq!(rd64(0), expected_total);
    assert_eq!(rd64(8), expected_os);
    assert_eq!(rd64(16), 0x9f0_0000);
    assert_eq!(rd64(24), 0x65a_0000);
    assert_eq!(rd64(32), expected_heap);
    assert_eq!(rd64(32 + 8), expected_heap);
    assert_eq!(rd64(32 + 16), 0x3_0000); // CPU-RM reserved (display enabled)
                                         // Owner 2 (`CONTEXT_BUFFER`) includes GB20X_CLIENT_CONTEXT_RESERVE (+50 MiB).
    let mut base_out = std::vec![0u8; FB_STATS_BYTES];
    let mut base_pma = nv_win_core::gpu::fb_heap_gmc::PmaRegions::default();
    base_pma.add_region(0, 0x5_e6f0_0000 - 1, 0, false).unwrap();
    assert!(nv_win_core::gpu::fb_heap_gmc::FbStats {
        fb_length: 0x5_ff40_0000,
        limit: 0,
        regions: nv_win_core::gpu::fb_heap_gmc::ReservedRegions {
            total: 0x65a_0000 + 0xcfd_0000,
            gsp_carveout: 0x9f0_0000,
            untagged: 0x65a_0000,
        },
        cut: base_pma.cpu_rm_cut(
            0,
            nv_win_core::gpu::fb_heap_gmc::cpu_rm_reserved(true, true),
            0,
        ),
        access_map: 0,
        extra_context: 0,
        used: 0,
    }
    .write(&mut base_out));
    let ctx_off = 32 + 24 + 24 + 16;
    let base_ctx = u64::from_le_bytes(base_out[ctx_off..ctx_off + 8].try_into().unwrap());
    assert_eq!(
        rd64(ctx_off),
        base_ctx + nv_win_core::gpu::fb_heap_gmc::GB20X_CLIENT_CONTEXT_RESERVE
    );
    assert_eq!(rd64(FB_STATS_GSP_ENTRY), 0x380_0000);
    assert_eq!(rd64(FB_STATS_GSP_ENTRY + 8), 0x1c0_0000);
    assert_eq!(rd64(FB_STATS_GSP_ENTRY + 16), 0x100_0000);
}

/// Issue #278: `GspRuntimeSession::dispatch_escape` must validate `(h_client, h_object)`
/// ownership against `RmServer` before forwarding any control over the GSP ring.
/// A second client naming the first client's device or subdevice receives `OBJECT_NOT_FOUND`
/// (`0x57`) with zero RPCs, and an unknown client receives `INVALID_CLIENT` (`0x22`).
#[test]
fn dispatch_escape_enforces_client_handle_scoping_before_gsp() {
    use nv_win_abi::wddm::{
        esc_id, NvlEscapeHeader, RmAlloc21, RmControlInlineHeader, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_STATUS_SUCCESS, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::Wire;
    use nv_win_core::rmapi::{rm_class, RmServer};

    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.static_info.internal_client = 0xc1d0_0001;
    s.internal_subdevice = 0x2080_0001;
    let mut rm = std::boxed::Box::new(RmServer::new());

    let alloc = |rm: &mut RmServer, h_root: u32, h_parent: u32, h_new: u32, class: u32| -> u32 {
        let total = NVL_ESC_HEADER_BYTES + RmAlloc21::SIZE;
        let mut buf = std::vec![0u8; total];
        NvlEscapeHeader {
            signature: NVL_ESC_SIGNATURE,
            version: NVL_ESC_VERSION_1_2,
            size: total as u32,
            client_signature: NVL_ESC_CLIENT_SIGNATURE,
            escape_id: esc_id::RM_ALLOC_NVOS21,
            reserved0: [0; 3],
            context_id: 0,
            reserved1: [0; 3],
        }
        .encode(&mut buf[..NVL_ESC_HEADER_BYTES])
        .unwrap();
        RmAlloc21 {
            h_root,
            h_parent,
            h_new,
            class,
            params: 0,
            status: 0,
            _pad: 0,
        }
        .encode(&mut buf[NVL_ESC_HEADER_BYTES..])
        .unwrap();
        rm.dispatch_nvl_escape(None, &mut buf).unwrap();
        let out = RmAlloc21::decode(&buf[NVL_ESC_HEADER_BYTES..]).unwrap();
        assert_eq!(out.status, NvStatus::OK.0);
        out.h_new
    };

    let client_a = alloc(&mut rm, 0, 0, 0, rm_class::NV01_ROOT_CLIENT);
    let dev_a = alloc(
        &mut rm,
        client_a,
        client_a,
        0x0080_0001,
        rm_class::NV01_DEVICE_0,
    );
    let sub_a = alloc(
        &mut rm,
        client_a,
        dev_a,
        0x2080_0001,
        rm_class::NV20_SUBDEVICE_0,
    );
    let client_b = alloc(&mut rm, 0, 0, 0, rm_class::NV01_ROOT_CLIENT);

    let send_ctrl = |s: &mut GspRuntimeSession,
                     bar: &mut crate::pci::MappedBar0,
                     rm: &mut RmServer,
                     h_client: u32,
                     h_object: u32,
                     cmd: u32|
     -> u32 {
        let total = NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE + 16;
        let mut buf = std::vec![0u8; total];
        NvlEscapeHeader {
            signature: NVL_ESC_SIGNATURE,
            version: NVL_ESC_VERSION_1_2,
            size: total as u32,
            client_signature: NVL_ESC_CLIENT_SIGNATURE,
            escape_id: esc_id::RM_CONTROL_INLINE,
            reserved0: [0; 3],
            context_id: 0,
            reserved1: [0; 3],
        }
        .encode(&mut buf[..NVL_ESC_HEADER_BYTES])
        .unwrap();
        RmControlInlineHeader {
            h_client,
            h_object,
            cmd,
            params_size: 16,
            status: 0,
        }
        .encode(&mut buf[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE])
        .unwrap();
        let written = unsafe { s.dispatch_escape(bar, rm, None, &mut buf) }.unwrap();
        assert_eq!(written, total);
        assert_eq!(
            u32::from_le_bytes(buf[0x2c..0x30].try_into().unwrap()),
            NVL_ESC_STATUS_SUCCESS
        );
        RmControlInlineHeader::decode(
            &buf[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE],
        )
        .unwrap()
        .status
    };

    // Flat GSP-forwarded control (0x2080_0104) and host-walked gpu_info (0x2080_0102):
    // client_b naming client_a's device or subdevice must be rejected with 0x57 and 0 RPCs.
    assert_eq!(
        send_ctrl(s, &mut f.bar, &mut rm, client_b, sub_a, 0x2080_0104),
        NvStatus::OBJECT_NOT_FOUND.0
    );
    assert_eq!(
        send_ctrl(s, &mut f.bar, &mut rm, client_b, dev_a, 0x0080_0201),
        NvStatus::OBJECT_NOT_FOUND.0
    );
    assert_eq!(
        send_ctrl(
            s,
            &mut f.bar,
            &mut rm,
            client_b,
            sub_a,
            nv_win_core::rmapi::gpu_info::CMD
        ),
        NvStatus::OBJECT_NOT_FOUND.0
    );
    // Unknown client handle must be rejected with 0x22 and 0 RPCs.
    assert_eq!(
        send_ctrl(s, &mut f.bar, &mut rm, 0xdead_beef, sub_a, 0x2080_0104),
        NvStatus::INVALID_CLIENT.0
    );
    assert_eq!(
        s.rpc_seq, 0,
        "rejected client/object handles must never reach GSP-RM"
    );
}

#[test]
fn ce_get_caps_v2_translates_to_physical_caps_and_preserves_caller_engine() {
    use nv_win_core::gpu::gsp_rpc::{unpack_message_620, RM_CONTROL_HEADER_BYTES};
    use nv_win_core::rmapi::controls::{cmd, NV2080_CTRL_CE_GET_CAPS_V2_BYTES};

    let run = |reply_status: u32,
               reply_caps: [u8; 2],
               params: &mut [u8]|
     -> (Result<NvStatus, NvStatus>, u32, Option<(u32, u32)>) {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        let total = RM_CONTROL_HEADER_BYTES + NV2080_CTRL_CE_GET_CAPS_V2_BYTES;
        let mut reply = std::vec![0u8; total];
        for (i, v) in [
            s.static_info.internal_client,
            s.internal_subdevice,
            cmd::NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS,
            reply_status,
            NV2080_CTRL_CE_GET_CAPS_V2_BYTES as u32,
            0,
            0,
            0,
            0,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            reply[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        reply[RM_CONTROL_HEADER_BYTES + 4] = reply_caps[0];
        reply[RM_CONTROL_HEADER_BYTES + 5] = reply_caps[1];

        let mut h = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, 0, 0);
        h.rpc_result = 0;
        let mut pages = std::vec![0u8; 4096];
        let (_, count) =
            pack_message_620(&mut pages, NVDM_TYPE_RM_RPC, &h, &reply, false, None).unwrap();
        f.page(0).copy_from_slice(&pages);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, count);

        let res =
            s.forward_rm_control_live(&mut f.bar, cmd::NV2080_CTRL_CMD_CE_GET_CAPS_V2, params);
        let sent = if s.rpc_seq > 0 {
            let off = s.queues.cmdq_entry(0) as usize;
            let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
            let (_, _, rpc_body) =
                unpack_message_620(&mem[off..off + MSG_PAGE_BYTES], false).unwrap();
            let sent_cmd = u32::from_le_bytes(rpc_body[8..12].try_into().unwrap());
            let sent_engine = u32::from_le_bytes(
                rpc_body[RM_CONTROL_HEADER_BYTES..RM_CONTROL_HEADER_BYTES + 4]
                    .try_into()
                    .unwrap(),
            );
            Some((sent_cmd, sent_engine))
        } else {
            None
        };
        (res, s.rpc_seq, sent)
    };

    // Wrong length -> INVALID_PARAM_STRUCT (0x3a) with zero RPCs.
    let mut short = [0xa5u8; 6];
    assert_eq!(
        run(0, [0xfe, 0x03], &mut short),
        (Ok(NvStatus(0x3a)), 0, None)
    );
    assert!(short.iter().all(|&b| b == 0xa5));

    // Non-copy engine -> NOT_SUPPORTED (0x56) with zero RPCs.
    let mut bad_eng = [0u8; 8];
    bad_eng[0..4].copy_from_slice(&0x01u32.to_le_bytes());
    assert_eq!(
        run(0, [0xfe, 0x03], &mut bad_eng),
        (Ok(NvStatus::NOT_SUPPORTED), 0, None)
    );

    // COPY0 (0x09) translates to CE_GET_PHYSICAL_CAPS (0x2080_2a07) and copies capsTbl[0..2].
    let mut copy0 = [0u8; 8];
    copy0[0..4].copy_from_slice(&0x09u32.to_le_bytes());
    assert_eq!(
        run(0, [0xef, 0x03], &mut copy0),
        (
            Ok(NvStatus::OK),
            1,
            Some((cmd::NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS, 0x09))
        )
    );
    assert_eq!(u32::from_le_bytes(copy0[0..4].try_into().unwrap()), 0x09);
    assert_eq!(&copy0[4..6], &[0xef, 0x03]);

    // COMP_DECOMP_COPY10 (0x4a) normalizes to COPY10 (0x34) for GSP-RM while preserving caller's 0x4a.
    let mut comp10 = [0xffu8; 8];
    comp10[0..4].copy_from_slice(&0x4au32.to_le_bytes());
    assert_eq!(
        run(0, [0x2c, 0x0b], &mut comp10),
        (
            Ok(NvStatus::OK),
            1,
            Some((cmd::NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS, 0x34))
        )
    );
    assert_eq!(u32::from_le_bytes(comp10[0..4].try_into().unwrap()), 0x4a);
    assert_eq!(&comp10[4..6], &[0x2c, 0x0b]);

    // Stubbed CE refused by GSP-RM -> propagates NOT_SUPPORTED and leaves capsTbl zeroed.
    let mut stub = [0xffu8; 8];
    stub[0..4].copy_from_slice(&0x12u32.to_le_bytes());
    assert_eq!(
        run(NvStatus::NOT_SUPPORTED.0, [0xaa, 0xbb], &mut stub),
        (
            Ok(NvStatus::NOT_SUPPORTED),
            1,
            Some((cmd::NV2080_CTRL_CMD_CE_GET_PHYSICAL_CAPS, 0x12))
        )
    );
    assert_eq!(&stub[4..6], &[0, 0]);
}

#[test]
fn register_hotplug_event_live_allocates_enables_and_tracks_post_event() {
    use nv_win_core::gpu::gsp_event::{
        EVENT_ACTION_REPEAT, NV0005_ALLOC_PARAMETERS_BYTES, NV01_EVENT_KERNEL_CALLBACK_EX,
        NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION, NV2080_CTRL_EVENT_SET_NOTIFICATION_BYTES,
        NV2080_NOTIFIERS_HOTPLUG, NV2080_NOTIFIERS_RC_ERROR,
    };
    use nv_win_core::gpu::gsp_rpc::{
        event, unpack_message_620, RmAllocHeader, RM_ALLOC_HEADER_BYTES, RM_CONTROL_HEADER_BYTES,
    };

    let push_alloc_reply = |f: &mut Fixture,
                            slot: u32,
                            seq: u32,
                            client: u32,
                            parent: u32,
                            object: u32,
                            status: u32| {
        let mut body = [0u8; RM_ALLOC_HEADER_BYTES + NV0005_ALLOC_PARAMETERS_BYTES];
        let hdr = RmAllocHeader {
            client,
            parent,
            object,
            class: NV01_EVENT_KERNEL_CALLBACK_EX,
            status,
            params_size: NV0005_ALLOC_PARAMETERS_BYTES as u32,
        };
        hdr.encode(&[0u8; NV0005_ALLOC_PARAMETERS_BYTES], &mut body)
            .unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_ALLOC, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        f.page(slot).copy_from_slice(&page);
    };

    let push_notify_reply =
        |f: &mut Fixture, slot: u32, seq: u32, client: u32, subdevice: u32, status: u32| {
            let total = RM_CONTROL_HEADER_BYTES + NV2080_CTRL_EVENT_SET_NOTIFICATION_BYTES;
            let mut body = std::vec![0u8; total];
            for (i, v) in [
                client,
                subdevice,
                NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION,
                status,
                NV2080_CTRL_EVENT_SET_NOTIFICATION_BYTES as u32,
                0,
                0,
                0,
                0,
                0,
            ]
            .into_iter()
            .enumerate()
            {
                body[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
            }
            let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, seq, 0);
            rpc.rpc_result = 0;
            let mut page = [0u8; MSG_PAGE_BYTES];
            pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
            f.page(slot).copy_from_slice(&page);
        };

    // 1. Happy path: allocates NV01_EVENT_KERNEL_CALLBACK_EX (0x007e) with 24-byte
    //    NV0005_ALLOC_PARAMETERS (notifyIndex=1), enables ACTION_REPEAT (2) via 0x2080_0301,
    //    is idempotent on repeat calls, and tracks incoming POST_EVENT hotplug notices.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE,
            0,
        );
        push_notify_reply(&mut f, 1, 1, 0xc1d0_0001, 0x2080_0001, 0);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);

        assert_eq!(s.register_hotplug_event_live(&mut f.bar), Ok(NvStatus::OK));
        assert!(s.hotplug_registered);
        assert_eq!(
            s.hotplug_event_handle,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE
        );
        assert_eq!(s.rpc_seq, 2);

        // Idempotent second call sends zero RPCs.
        assert_eq!(s.register_hotplug_event_live(&mut f.bar), Ok(NvStatus::OK));
        assert_eq!(s.rpc_seq, 2);

        // Verify exact wire contents of both emitted RPCs.
        let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
        let off0 = s.queues.cmdq_entry(0) as usize;
        let (_, rpc0, body0) =
            unpack_message_620(&mem[off0..off0 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc0.function, func::GSP_RM_ALLOC);
        let (alloc_req, alloc_params) = RmAllocHeader::decode(body0).unwrap();
        assert_eq!(alloc_req.client, 0xc1d0_0001);
        assert_eq!(alloc_req.parent, 0x2080_0001);
        assert_eq!(
            alloc_req.object,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE
        );
        assert_eq!(alloc_req.class, NV01_EVENT_KERNEL_CALLBACK_EX);
        assert_eq!(alloc_params.len(), NV0005_ALLOC_PARAMETERS_BYTES);
        assert_eq!(
            u32::from_le_bytes(alloc_params[0..4].try_into().unwrap()),
            0xc1d0_0001
        );
        assert_eq!(
            u32::from_le_bytes(alloc_params[4..8].try_into().unwrap()),
            0
        );
        assert_eq!(
            u32::from_le_bytes(alloc_params[8..12].try_into().unwrap()),
            NV01_EVENT_KERNEL_CALLBACK_EX
        );
        assert_eq!(
            u32::from_le_bytes(alloc_params[12..16].try_into().unwrap()),
            NV2080_NOTIFIERS_HOTPLUG
        );

        let off1 = s.queues.cmdq_entry(1) as usize;
        let (_, rpc1, body1) =
            unpack_message_620(&mem[off1..off1 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc1.function, func::GSP_RM_CONTROL);
        assert_eq!(
            u32::from_le_bytes(body1[8..12].try_into().unwrap()),
            NV2080_CTRL_CMD_EVENT_SET_NOTIFICATION
        );
        let ctrl_params = &body1[RM_CONTROL_HEADER_BYTES..];
        assert_eq!(ctrl_params.len(), NV2080_CTRL_EVENT_SET_NOTIFICATION_BYTES);
        assert_eq!(
            u32::from_le_bytes(ctrl_params[0..4].try_into().unwrap()),
            NV2080_NOTIFIERS_HOTPLUG
        );
        assert_eq!(
            u32::from_le_bytes(ctrl_params[4..8].try_into().unwrap()),
            EVENT_ACTION_REPEAT
        );

        // Inject one hotplug POST_EVENT and one unrelated RC_ERROR POST_EVENT.
        let mut post_hp = [0u8; 32];
        post_hp[0..4].copy_from_slice(&0xc1d0_0001u32.to_le_bytes());
        post_hp[4..8]
            .copy_from_slice(&GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE.to_le_bytes());
        post_hp[8..12].copy_from_slice(&NV2080_NOTIFIERS_HOTPLUG.to_le_bytes());
        post_hp[12..16].copy_from_slice(&0x0000_0008u32.to_le_bytes());
        let rpc_hp = RpcHeader::request(event::POST_EVENT, post_hp.len() as u32, 0, 0);
        pack_message_620(f.page(2), NVDM_TYPE_RM_RPC, &rpc_hp, &post_hp, false, None).unwrap();

        let mut post_rc = post_hp;
        post_rc[8..12].copy_from_slice(&NV2080_NOTIFIERS_RC_ERROR.to_le_bytes());
        post_rc[12..16].copy_from_slice(&0x0000_0099u32.to_le_bytes());
        let rpc_rc = RpcHeader::request(event::POST_EVENT, post_rc.len() as u32, 0, 0);
        pack_message_620(f.page(3), NVDM_TYPE_RM_RPC, &rpc_rc, &post_rc, false, None).unwrap();
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 4);

        assert!(f.receive().unwrap().is_some());
        assert_eq!(s.hotplug_events, 1);
        assert_eq!(s.last_hotplug_data, 0x0000_0008);
        assert!(f.receive().unwrap().is_some());
        assert_eq!(
            s.hotplug_events, 1,
            "non-hotplug POST_EVENT must not increment hotplug_events"
        );
        assert_eq!(s.last_hotplug_data, 0x0000_0008);
    }

    // 2. Refused event alloc returns status directly and sends zero SET_NOTIFICATION RPCs.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE,
            0x51,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        assert_eq!(
            s.register_hotplug_event_live(&mut f.bar),
            Ok(NvStatus(0x51))
        );
        assert!(!s.hotplug_registered);
        assert_eq!(s.hotplug_event_handle, 0);
        assert_eq!(s.rpc_seq, 1);
    }

    // 3. Accepted alloc followed by refused SET_NOTIFICATION caches the event handle so a retry
    //    only sends SET_NOTIFICATION without re-allocating 0x007e.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE,
            0,
        );
        push_notify_reply(
            &mut f,
            1,
            1,
            0xc1d0_0001,
            0x2080_0001,
            NvStatus::NOT_SUPPORTED.0,
        );
        push_notify_reply(&mut f, 2, 2, 0xc1d0_0001, 0x2080_0001, 0);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 3);

        assert_eq!(
            s.register_hotplug_event_live(&mut f.bar),
            Ok(NvStatus::NOT_SUPPORTED)
        );
        assert!(!s.hotplug_registered);
        assert_eq!(
            s.hotplug_event_handle,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE
        );
        assert_eq!(s.rpc_seq, 2);

        assert_eq!(s.register_hotplug_event_live(&mut f.bar), Ok(NvStatus::OK));
        assert!(s.hotplug_registered);
        assert_eq!(s.rpc_seq, 3);
    }

    // 4. Unresolved event alloc (mismatched reply tuple -> AllocReceipt::Unresolved) blocks
    //    subsequent retries (neither another alloc nor SET_NOTIFICATION is sent), and starting
    //    a fresh firmware session (forget_session_facts) clears the unresolved guard.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            0xdead_007e, // mismatched object handle -> INVALID_DATA -> AllocReceipt::Unresolved
            0,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        assert_eq!(
            s.register_hotplug_event_live(&mut f.bar),
            Err(NvStatus::INVALID_DATA)
        );
        assert!(!s.hotplug_registered);
        assert_eq!(s.hotplug_event_handle, 0);
        assert_eq!(s.rpc_seq, 1);

        // Retrying on the same session must send neither another alloc nor SET_NOTIFICATION.
        assert_eq!(
            s.register_hotplug_event_live(&mut f.bar),
            Err(NvStatus(0x40))
        );
        assert_eq!(
            s.rpc_seq, 1,
            "unresolved hotplug alloc must block both re-alloc and SET_NOTIFICATION"
        );

        // A fresh firmware session clears the guard and allows registration to succeed.
        s.forget_session_facts();
        push_alloc_reply(
            &mut f,
            1,
            1,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE,
            0,
        );
        push_notify_reply(&mut f, 2, 2, 0xc1d0_0001, 0x2080_0001, 0);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 3);

        assert_eq!(s.register_hotplug_event_live(&mut f.bar), Ok(NvStatus::OK));
        assert!(s.hotplug_registered);
        assert_eq!(
            s.hotplug_event_handle,
            GspRuntimeSession::INTERNAL_HOTPLUG_EVENT_HANDLE
        );
        assert_eq!(s.rpc_seq, 3);
    }
}

#[test]
fn disp_common_0073_lazy_alloc_reuse_refusal_and_unresolved_paths() {
    use nv_win_core::gpu::gsp_rpc::{
        unpack_message_620, RmAllocHeader, RM_ALLOC_HEADER_BYTES, RM_CONTROL_HEADER_BYTES,
    };

    let push_alloc_reply = |f: &mut Fixture,
                            slot: u32,
                            seq: u32,
                            client: u32,
                            parent: u32,
                            object: u32,
                            class: u32,
                            status: u32| {
        let mut body = [0u8; RM_ALLOC_HEADER_BYTES];
        let hdr = RmAllocHeader {
            client,
            parent,
            object,
            class,
            status,
            params_size: 0,
        };
        hdr.encode(&[], &mut body).unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_ALLOC, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        f.page(slot).copy_from_slice(&page);
    };

    let push_ctrl_reply = |f: &mut Fixture,
                           slot: u32,
                           seq: u32,
                           client: u32,
                           object: u32,
                           cmd: u32,
                           status: u32,
                           params: &[u8]| {
        let total = RM_CONTROL_HEADER_BYTES + params.len();
        let mut body = std::vec![0u8; total];
        for (i, v) in [
            client,
            object,
            cmd,
            status,
            params.len() as u32,
            0,
            0,
            0,
            0,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            body[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        body[RM_CONTROL_HEADER_BYTES..].copy_from_slice(params);
        let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        f.page(slot).copy_from_slice(&page);
    };

    // 1. First 0x0073_0102 lazily allocates NV04_DISPLAY_COMMON (0x0073) under
    //    (internal_client, internal_device) with 0-byte params and forwards the control;
    //    second 0x0073_0107 reuses the cached handle with zero extra ALLOC RPCs.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;
        s.internal_subdevice = 0x2080_0001;

        let mut heads_out = [0u8; 12];
        heads_out[8..12].copy_from_slice(&4u32.to_le_bytes());
        let mut supported_out = [0u8; 12];
        supported_out[4..8].copy_from_slice(&0x0000_001fu32.to_le_bytes());

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x0080_0001,
            GspRuntimeSession::INTERNAL_DISP_COMMON_HANDLE,
            GspRuntimeSession::INTERNAL_DISP_COMMON_CLASS,
            0,
        );
        push_ctrl_reply(
            &mut f,
            1,
            1,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_DISP_COMMON_HANDLE,
            0x0073_0102,
            0,
            &heads_out,
        );
        push_ctrl_reply(
            &mut f,
            2,
            2,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_DISP_COMMON_HANDLE,
            0x0073_0107,
            0,
            &supported_out,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 3);

        let mut p1 = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x0073_0102, &mut p1),
            Ok(NvStatus::OK)
        );
        assert_eq!(
            s.internal_disp_common,
            GspRuntimeSession::INTERNAL_DISP_COMMON_HANDLE
        );
        assert_eq!(u32::from_le_bytes(p1[8..12].try_into().unwrap()), 4);
        assert_eq!(s.rpc_seq, 2);

        let mut p2 = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x0073_0107, &mut p2),
            Ok(NvStatus::OK)
        );
        assert_eq!(u32::from_le_bytes(p2[4..8].try_into().unwrap()), 0x1f);
        assert_eq!(
            s.rpc_seq, 3,
            "second 0x0073 control must reuse cached internal_disp_common without re-allocating"
        );

        let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
        let off0 = s.queues.cmdq_entry(0) as usize;
        let (_, rpc0, body0) =
            unpack_message_620(&mem[off0..off0 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc0.function, func::GSP_RM_ALLOC);
        let (alloc_req, alloc_params) = RmAllocHeader::decode(body0).unwrap();
        assert_eq!(alloc_req.client, 0xc1d0_0001);
        assert_eq!(alloc_req.parent, 0x0080_0001);
        assert_eq!(
            alloc_req.object,
            GspRuntimeSession::INTERNAL_DISP_COMMON_HANDLE
        );
        assert_eq!(
            alloc_req.class,
            GspRuntimeSession::INTERNAL_DISP_COMMON_CLASS
        );
        assert!(alloc_params.is_empty());

        let off1 = s.queues.cmdq_entry(1) as usize;
        let (_, rpc1, body1) =
            unpack_message_620(&mem[off1..off1 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc1.function, func::GSP_RM_CONTROL);
        assert_eq!(
            u32::from_le_bytes(body1[4..8].try_into().unwrap()),
            GspRuntimeSession::INTERNAL_DISP_COMMON_HANDLE
        );
        assert_eq!(
            u32::from_le_bytes(body1[8..12].try_into().unwrap()),
            0x0073_0102
        );
    }

    // 2. GSP-RM refusal of NV04_DISPLAY_COMMON (e.g. displayless GPU) returns Ok(NOT_SUPPORTED)
    //    without caching the handle or sending the control RPC.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x0080_0001,
            GspRuntimeSession::INTERNAL_DISP_COMMON_HANDLE,
            GspRuntimeSession::INTERNAL_DISP_COMMON_CLASS,
            NvStatus::NOT_SUPPORTED.0,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        let mut p = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x0073_0102, &mut p),
            Ok(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(s.internal_disp_common, 0);
        assert_eq!(s.rpc_seq, 1);
    }

    // 3. Unresolved allocation (mismatched reply tuple -> INVALID_DATA) blocks subsequent
    //    allocation attempts on the same firmware session with NV_ERR_INVALID_STATE (0x40).
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x0080_0001,
            0xdead_0073,
            GspRuntimeSession::INTERNAL_DISP_COMMON_CLASS,
            0,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        let mut p = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x0073_0102, &mut p),
            Err(NvStatus::INVALID_DATA)
        );
        assert_eq!(s.internal_disp_common, 0);
        assert_eq!(s.rpc_seq, 1);
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x0073_0102, &mut p),
            Err(NvStatus(0x40))
        );
        assert_eq!(
            s.rpc_seq, 1,
            "unresolved single-instance 0x0073 must not issue a second alloc"
        );
    }

    // 4. Oversized control params or missing internal_device fail before issuing any RPC.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0;

        let mut p = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x0073_0101, &mut p),
            Err(NvStatus::NOT_SUPPORTED)
        );
        s.static_info.internal_device = 0x0080_0001;
        let mut huge = std::vec![0u8; s.wire_buf.len()];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x0073_0101, &mut huge),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(s.rpc_seq, 0);
    }
}

#[test]
fn zbc_clear_9096_lazy_alloc_reuse_refusal_and_unresolved_paths() {
    use nv_win_abi::wddm::{
        esc_id, NvlEscapeHeader, RmControlInlineHeader, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_STATUS_SUCCESS, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::Wire;
    use nv_win_core::gpu::gsp_rpc::{
        unpack_message_620, RmAllocHeader, RM_ALLOC_HEADER_BYTES, RM_CONTROL_HEADER_BYTES,
    };

    let push_alloc_reply = |f: &mut Fixture,
                            slot: u32,
                            seq: u32,
                            client: u32,
                            parent: u32,
                            object: u32,
                            class: u32,
                            status: u32| {
        let mut body = [0u8; RM_ALLOC_HEADER_BYTES];
        let hdr = RmAllocHeader {
            client,
            parent,
            object,
            class,
            status,
            params_size: 0,
        };
        hdr.encode(&[], &mut body).unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_ALLOC, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        f.page(slot).copy_from_slice(&page);
    };

    let push_ctrl_reply = |f: &mut Fixture,
                           slot: u32,
                           seq: u32,
                           client: u32,
                           object: u32,
                           cmd: u32,
                           status: u32,
                           params: &[u8]| {
        let total = RM_CONTROL_HEADER_BYTES + params.len();
        let mut body = std::vec![0u8; total];
        for (i, v) in [
            client,
            object,
            cmd,
            status,
            params.len() as u32,
            0,
            0,
            0,
            0,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            body[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        body[RM_CONTROL_HEADER_BYTES..].copy_from_slice(params);
        let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        f.page(slot).copy_from_slice(&page);
    };

    // 1. First 0x9096_0106 lazily allocates GF100_ZBC_CLEAR (0x9096) under
    //    (internal_client, internal_subdevice) with 0-byte params and forwards the control;
    //    second 0x9096_0107 reuses the cached handle with zero extra ALLOC RPCs.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;
        s.internal_subdevice = 0x2080_0001;

        let mut size_out = [0u8; 12];
        size_out[0..4].copy_from_slice(&1u32.to_le_bytes());
        size_out[4..8].copy_from_slice(&30u32.to_le_bytes());
        size_out[8..12].copy_from_slice(&1u32.to_le_bytes());
        let mut entry_out = [0u8; 56];
        entry_out[40..44].copy_from_slice(&1u32.to_le_bytes());
        entry_out[44..48].copy_from_slice(&7u32.to_le_bytes());

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_CLASS,
            0,
        );
        push_ctrl_reply(
            &mut f,
            1,
            1,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE,
            0x9096_0106,
            0,
            &size_out,
        );
        push_ctrl_reply(
            &mut f,
            2,
            2,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE,
            0x9096_0107,
            0,
            &entry_out,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 3);

        let mut p1 = [0u8; 12];
        p1[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x9096_0106, &mut p1),
            Ok(NvStatus::OK)
        );
        assert_eq!(
            s.internal_zbc_clear,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE
        );
        assert_eq!(u32::from_le_bytes(p1[0..4].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(p1[4..8].try_into().unwrap()), 30);
        assert_eq!(s.rpc_seq, 2);

        let mut p2 = [0u8; 56];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x9096_0107, &mut p2),
            Ok(NvStatus::OK)
        );
        assert_eq!(u32::from_le_bytes(p2[44..48].try_into().unwrap()), 7);
        assert_eq!(
            s.rpc_seq, 3,
            "second 0x9096 control must reuse cached internal_zbc_clear without re-allocating"
        );

        let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
        let off0 = s.queues.cmdq_entry(0) as usize;
        let (_, rpc0, body0) =
            unpack_message_620(&mem[off0..off0 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc0.function, func::GSP_RM_ALLOC);
        let (alloc_req, alloc_params) = RmAllocHeader::decode(body0).unwrap();
        assert_eq!(alloc_req.client, 0xc1d0_0001);
        assert_eq!(alloc_req.parent, 0x2080_0001);
        assert_eq!(
            alloc_req.object,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE
        );
        assert_eq!(alloc_req.class, GspRuntimeSession::INTERNAL_ZBC_CLEAR_CLASS);
        assert!(alloc_params.is_empty());

        let off1 = s.queues.cmdq_entry(1) as usize;
        let (_, rpc1, body1) =
            unpack_message_620(&mem[off1..off1 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc1.function, func::GSP_RM_CONTROL);
        assert_eq!(
            u32::from_le_bytes(body1[4..8].try_into().unwrap()),
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE
        );
        assert_eq!(
            u32::from_le_bytes(body1[8..12].try_into().unwrap()),
            0x9096_0106
        );
    }

    // 2. GSP-RM refusal of GF100_ZBC_CLEAR returns Ok(NOT_SUPPORTED) without caching
    //    the handle or sending the control RPC.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_CLASS,
            NvStatus::NOT_SUPPORTED.0,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        let mut p = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x9096_0106, &mut p),
            Ok(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(s.internal_zbc_clear, 0);
        assert_eq!(s.rpc_seq, 1);
    }

    // 3. Unresolved allocation (mismatched reply tuple -> INVALID_DATA) blocks subsequent
    //    allocation attempts on the same firmware session with NV_ERR_INVALID_STATE (0x40).
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            0xdead_9096,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_CLASS,
            0,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        let mut p = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x9096_0106, &mut p),
            Err(NvStatus::INVALID_DATA)
        );
        assert_eq!(s.internal_zbc_clear, 0);
        assert_eq!(s.rpc_seq, 1);
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x9096_0106, &mut p),
            Err(NvStatus(0x40))
        );
        assert_eq!(
            s.rpc_seq, 1,
            "unresolved 0x9096 fixed handle must not issue a second alloc"
        );
    }

    // 4. Oversized control params or missing internal_subdevice fail before issuing any RPC.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0;

        let mut p = [0u8; 12];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x9096_0106, &mut p),
            Err(NvStatus::NOT_SUPPORTED)
        );
        s.internal_subdevice = 0x2080_0001;
        let mut huge = std::vec![0u8; s.wire_buf.len()];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, 0x9096_0106, &mut huge),
            Err(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(s.rpc_seq, 0);
    }

    // 5. End-to-end OpenGL RM_CONTROL_INLINE escape with kernel-issued handles
    //    (0xff02_0010, 0xff1f_e002) and 0x9096_0106 (#297) forwards live to GSP-RM.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;
        s.internal_subdevice = 0x2080_0001;

        let mut size_out = [0u8; 12];
        size_out[0..4].copy_from_slice(&1u32.to_le_bytes());
        size_out[4..8].copy_from_slice(&2u32.to_le_bytes());
        size_out[8..12].copy_from_slice(&2u32.to_le_bytes());

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_CLASS,
            0,
        );
        push_ctrl_reply(
            &mut f,
            1,
            1,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_ZBC_CLEAR_HANDLE,
            0x9096_0106,
            0,
            &size_out,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);

        const ESC_LEN: usize = NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE + 12;
        let mut esc = [0u8; ESC_LEN];
        NvlEscapeHeader {
            signature: NVL_ESC_SIGNATURE,
            version: NVL_ESC_VERSION_1_2,
            size: ESC_LEN as u32,
            client_signature: NVL_ESC_CLIENT_SIGNATURE,
            escape_id: esc_id::RM_CONTROL_INLINE,
            reserved0: [0; 3],
            context_id: 0,
            reserved1: [0; 3],
        }
        .encode(&mut esc[..NVL_ESC_HEADER_BYTES])
        .unwrap();
        RmControlInlineHeader {
            h_client: 0xff02_0010,
            h_object: 0xff1f_e002,
            cmd: 0x9096_0106,
            params_size: 12,
            status: 0x1234_5678,
        }
        .encode(&mut esc[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE])
        .unwrap();
        esc[NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE + 8..ESC_LEN]
            .copy_from_slice(&2u32.to_le_bytes());

        let mut srv = std::boxed::Box::new(nv_win_core::rmapi::RmServer::new());
        assert_eq!(
            unsafe { s.dispatch_escape(&mut f.bar, &mut srv, None, &mut esc) },
            Ok(ESC_LEN)
        );
        assert_eq!(
            u32::from_le_bytes(esc[0x2c..0x30].try_into().unwrap()),
            NVL_ESC_STATUS_SUCCESS
        );
        let reply_hdr = RmControlInlineHeader::decode(
            &esc[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE],
        )
        .unwrap();
        assert_eq!(reply_hdr.status, NvStatus::OK.0);
        let reply_params = &esc[NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE..ESC_LEN];
        assert_eq!(
            u32::from_le_bytes(reply_params[0..4].try_into().unwrap()),
            1
        );
        assert_eq!(
            u32::from_le_bytes(reply_params[4..8].try_into().unwrap()),
            2
        );
        assert_eq!(
            u32::from_le_bytes(reply_params[8..12].try_into().unwrap()),
            2
        );
        assert_eq!(s.rpc_seq, 2);
    }
}

#[test]
fn nv40_i2c_402c_lazy_alloc_reuse_refusal_unresolved_and_finn_0105_paths() {
    use nv_win_core::gpu::gsp_rpc::{
        unpack_message_620, RmAllocHeader, RM_ALLOC_HEADER_BYTES, RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::gpu::hwmon_12vhpwr as i2c;

    let push_alloc_reply = |f: &mut Fixture,
                            slot: u32,
                            seq: u32,
                            client: u32,
                            parent: u32,
                            object: u32,
                            class: u32,
                            status: u32| {
        let mut body = [0u8; RM_ALLOC_HEADER_BYTES];
        RmAllocHeader {
            client,
            parent,
            object,
            class,
            status,
            params_size: 0,
        }
        .encode(&[], &mut body)
        .unwrap();
        let mut rpc = RpcHeader::request(func::GSP_RM_ALLOC, body.len() as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        f.page(slot).copy_from_slice(&page);
    };

    let push_ctrl_reply = |f: &mut Fixture,
                           slot: u32,
                           seq: u32,
                           client: u32,
                           object: u32,
                           cmd: u32,
                           status: u32,
                           flags: u32,
                           params: &[u8]| {
        let total = RM_CONTROL_HEADER_BYTES + params.len();
        let mut body = std::vec![0u8; total];
        for (i, v) in [
            client,
            object,
            cmd,
            status,
            params.len() as u32,
            flags,
            0,
            0,
            0,
            0,
        ]
        .into_iter()
        .enumerate()
        {
            body[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        body[RM_CONTROL_HEADER_BYTES..].copy_from_slice(params);
        let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, seq, 0);
        rpc.rpc_result = 0;
        let mut page = [0u8; MSG_PAGE_BYTES];
        pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
        f.page(slot).copy_from_slice(&page);
    };

    // 1. First 0x402c_0101 lazily allocates NV40_I2C (0x402c) under
    //    (internal_client, internal_subdevice) with 0-byte params and returns stock RTX 5090
    //    port info bytes; subsequent FINN-serialized 0x402c_0105 read reuses internal_i2c
    //    with RM_CONTROL_FLAG_SERIALIZED (0x2), decodes 24-byte reply, and error 0x14 leaves
    //    caller buffer untouched.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;
        s.internal_subdevice = 0x2080_0001;

        // Stock 621.47 RTX 5090 0x402c_0101 port info bytes (#268).
        let stock_ports: [u8; 16] = [
            0x01, 0x11, 0x01, 0x17, 0x17, 0x17, 0x17, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x10,
        ];
        // Golden 88-byte FINN reply carrying 24 IT8915FN pin bytes.
        let expected_24: [u8; 24] = [
            0x2f, 0x44, 0x16, 0xa8, 0x2f, 0x3a, 0x17, 0x0c, 0x2f, 0x30, 0x17, 0x70, 0x2f, 0x26,
            0x17, 0xd4, 0x2f, 0x1c, 0x18, 0x38, 0x2f, 0x12, 0x18, 0x9c,
        ];
        let mut finn_reply = [0u8; i2c::FINN_I2C_BUFFER_24_BYTES];
        let reply_req = i2c::I2cBufferRwRequest {
            port_id: 3,
            flags: 0,
            device_address: 0x56,
            write: true, // write helper fills payload bytes into FINN reply bitstream
            war_flags: 0,
            register_address: 0x80,
            message_length: 24,
            message_ptr: 1,
        };
        assert_eq!(
            i2c::encode_i2c_buffer_rw_finn(&reply_req, Some(&expected_24), &mut finn_reply),
            Some(i2c::FINN_I2C_BUFFER_24_BYTES)
        );

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_I2C_HANDLE,
            GspRuntimeSession::INTERNAL_I2C_CLASS,
            0,
        );
        push_ctrl_reply(
            &mut f,
            1,
            1,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_I2C_HANDLE,
            i2c::CMD_I2C_GET_PORT_INFO,
            0,
            0,
            &stock_ports,
        );
        push_ctrl_reply(
            &mut f,
            2,
            2,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_I2C_HANDLE,
            i2c::CMD_I2C_TRANSACTION,
            0,
            i2c::RM_CONTROL_FLAG_SERIALIZED,
            &finn_reply,
        );
        // Fourth RPC: I2C error (0x14) with no payload echo-back (as measured on non-Astral 5090).
        push_ctrl_reply(
            &mut f,
            3,
            3,
            0xc1d0_0001,
            GspRuntimeSession::INTERNAL_I2C_HANDLE,
            i2c::CMD_I2C_TRANSACTION,
            0x14,
            i2c::RM_CONTROL_FLAG_SERIALIZED,
            &[],
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 4);

        let mut p1 = [0u8; 16];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, i2c::CMD_I2C_GET_PORT_INFO, &mut p1),
            Ok(NvStatus::OK)
        );
        assert_eq!(p1, stock_ports);
        assert_eq!(s.internal_i2c, GspRuntimeSession::INTERNAL_I2C_HANDLE);
        assert_eq!(i2c::parse_i2c_usable_port_mask(&p1), 0b0111_1010);
        assert_eq!(s.rpc_seq, 2);

        // Pointer-bearing 0x402c_0105 / 0x402c_0102 must be refused on the flat path.
        let mut flat_96 = [0u8; 96];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, i2c::CMD_I2C_TRANSACTION, &mut flat_96),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(s.rpc_seq, 2);

        // FINN-serialized 0x402c_0105 read reuses cached internal_i2c and decodes 24 bytes.
        let read_req = i2c::I2cBufferRwRequest {
            port_id: 3,
            flags: 0,
            device_address: 0x56,
            write: false,
            war_flags: 0,
            register_address: 0x80,
            message_length: 24,
            message_ptr: 0x10000,
        };
        let mut msg = [0u8; 24];
        assert_eq!(
            s.forward_i2c_buffer_rw_live(&mut f.bar, &read_req, &mut msg),
            Ok(NvStatus::OK)
        );
        assert_eq!(msg, expected_24);
        assert_eq!(s.rpc_seq, 3);

        // Verify cmdq entry 2 carried RM_CONTROL_FLAG_SERIALIZED (0x2) and 88-byte FINN payload.
        let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
        let off2 = s.queues.cmdq_entry(2) as usize;
        let (_, rpc2, body2) =
            unpack_message_620(&mem[off2..off2 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc2.function, func::GSP_RM_CONTROL);
        assert_eq!(
            u32::from_le_bytes(body2[4..8].try_into().unwrap()),
            GspRuntimeSession::INTERNAL_I2C_HANDLE
        );
        assert_eq!(
            u32::from_le_bytes(body2[8..12].try_into().unwrap()),
            i2c::CMD_I2C_TRANSACTION
        );
        assert_eq!(
            u32::from_le_bytes(body2[16..20].try_into().unwrap()),
            i2c::FINN_I2C_BUFFER_24_BYTES as u32
        );
        assert_eq!(
            u32::from_le_bytes(body2[20..24].try_into().unwrap()),
            i2c::RM_CONTROL_FLAG_SERIALIZED
        );

        // Status 0x14 (no I2C slave) leaves caller buffer untouched.
        let mut sentinel = [0xa5u8; 24];
        assert_eq!(
            s.forward_i2c_buffer_rw_live(&mut f.bar, &read_req, &mut sentinel),
            Ok(NvStatus(0x14))
        );
        assert_eq!(sentinel, [0xa5u8; 24]);
        assert_eq!(s.rpc_seq, 4);
    }

    // 2. GSP-RM refusal of NV40_I2C returns Ok(NOT_SUPPORTED) without caching or sending control.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            GspRuntimeSession::INTERNAL_I2C_HANDLE,
            GspRuntimeSession::INTERNAL_I2C_CLASS,
            NvStatus::NOT_SUPPORTED.0,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        let mut p = [0u8; 16];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, i2c::CMD_I2C_GET_PORT_INFO, &mut p),
            Ok(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(s.internal_i2c, 0);
        assert_eq!(s.rpc_seq, 1);
    }

    // 3. Unresolved NV40_I2C allocation blocks subsequent attempts with 0x40.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.internal_subdevice = 0x2080_0001;

        push_alloc_reply(
            &mut f,
            0,
            0,
            0xc1d0_0001,
            0x2080_0001,
            0xdead_402c,
            GspRuntimeSession::INTERNAL_I2C_CLASS,
            0,
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 1);

        let mut p = [0u8; 16];
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, i2c::CMD_I2C_GET_PORT_INFO, &mut p),
            Err(NvStatus::INVALID_DATA)
        );
        assert_eq!(s.internal_i2c, 0);
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, i2c::CMD_I2C_GET_PORT_INFO, &mut p),
            Err(NvStatus(0x40))
        );
        assert_eq!(s.rpc_seq, 1);
    }
}

#[test]
fn cuda_limit_control_translates_refcounts_and_disables_on_teardown() {
    use nv_win_abi::wddm::{
        esc_id, NvlEscapeHeader, RmAlloc21, RmControlInlineHeader, NVL_ESC_CLIENT_SIGNATURE,
        NVL_ESC_HEADER_BYTES, NVL_ESC_SIGNATURE, NVL_ESC_VERSION_1_2,
    };
    use nv_win_abi::{RmFree, Wire};
    use nv_win_core::gpu::cuda_limit::{
        CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
        CMD_PERF_CUDA_LIMIT_SET_CONTROL, NV_ERR_INVALID_REQUEST, NV_ERR_INVALID_STATE,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, unpack_message_620, RmControlHeader, RpcHeader, MSG_PAGE_BYTES,
        NVDM_TYPE_RM_RPC, RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::rmapi::{rm_class, RmServer};

    let make_hdr = |escape_id: u32, size: usize| NvlEscapeHeader {
        signature: NVL_ESC_SIGNATURE,
        version: NVL_ESC_VERSION_1_2,
        size: size as u32,
        client_signature: NVL_ESC_CLIENT_SIGNATURE,
        escape_id,
        reserved0: [0; 3],
        context_id: 0,
        reserved1: [0; 3],
    };

    let push_ctrl_reply =
        |f: &mut Fixture, slot: u32, seq: u32, cmd: u32, status: u32, params: &[u8]| {
            let total = RM_CONTROL_HEADER_BYTES + params.len();
            let mut body = std::vec![0u8; total];
            let hdr = RmControlHeader {
                client: 0xc1d0_0001,
                object: 0x0080_0001,
                cmd,
                status,
                params_size: params.len() as u32,
                flags: 0,
                metadata: [0, 0],
            };
            hdr.encode(params, &mut body).unwrap();
            let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, total as u32, seq, 0);
            rpc.rpc_result = 0;
            let mut page = [0u8; MSG_PAGE_BYTES];
            pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
            f.page(slot).copy_from_slice(&page);
        };

    let alloc_client_device = |rm: &mut RmServer, pid: u64, dev_handle: u32| -> u32 {
        let mut h_client = 0u32;
        rm.with_caller_priv(pid, false, |srv| {
            let mut buf = [0u8; NVL_ESC_HEADER_BYTES + RmAlloc21::SIZE];
            let hdr = make_hdr(esc_id::RM_ALLOC_NVOS21, buf.len());
            hdr.encode(&mut buf[..NVL_ESC_HEADER_BYTES]).unwrap();
            let alloc_root = RmAlloc21 {
                h_root: 0,
                h_parent: 0,
                h_new: 0,
                class: rm_class::NV01_ROOT_CLIENT,
                params: 0,
                status: 0,
                _pad: 0,
            };
            alloc_root.encode(&mut buf[NVL_ESC_HEADER_BYTES..]).unwrap();
            srv.dispatch_nvl_escape(None, &mut buf).unwrap();
            let root_out = RmAlloc21::decode(&buf[NVL_ESC_HEADER_BYTES..]).unwrap();
            assert_eq!(root_out.status, NvStatus::OK.0);
            h_client = root_out.h_new;

            let alloc_dev = RmAlloc21 {
                h_root: h_client,
                h_parent: h_client,
                h_new: dev_handle,
                class: rm_class::NV01_DEVICE_0,
                params: 0,
                status: 0,
                _pad: 0,
            };
            alloc_dev.encode(&mut buf[NVL_ESC_HEADER_BYTES..]).unwrap();
            srv.dispatch_nvl_escape(None, &mut buf).unwrap();
            let dev_out = RmAlloc21::decode(&buf[NVL_ESC_HEADER_BYTES..]).unwrap();
            assert_eq!(dev_out.status, NvStatus::OK.0);
        });
        h_client
    };

    // 1. Multi-caller per-device isolation + exited caller cleanup:
    //    Caller A enables (0 -> 1 sends 0x0080_2009 [1], header-only NV_OK),
    //    Caller B underflow returns NV_ERR_INVALID_REQUEST without affecting A,
    //    Caller B enables locally (no duplicate RPC),
    //    Caller A exits via release_process_client (keeps limit on for live B),
    //    Caller B disables (last active caller -> sends 0x0080_2009 [0]).
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;

        let mut rm = RmServer::new();
        let client_a = alloc_client_device(&mut rm, 1001, 0x0080_000a);
        let client_b = alloc_client_device(&mut rm, 2002, 0x0080_000b);

        // Caller-less forward_rm_control_live never forwards untranslated 0x0080_1909.
        assert_eq!(
            s.forward_rm_control_live(&mut f.bar, CMD_PERF_CUDA_LIMIT_SET_CONTROL, &mut [1]),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(s.rpc_seq, 0);

        push_ctrl_reply(
            &mut f,
            0,
            0,
            CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
            0,
            &[],
        );
        push_ctrl_reply(
            &mut f,
            1,
            1,
            CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
            0,
            &[0],
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);

        // Invalid length and underflow fail locally.
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[]),
            Ok(NvStatus::INVALID_ARGUMENT)
        );
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[0]),
            Ok(NV_ERR_INVALID_REQUEST)
        );
        assert_eq!(s.rpc_seq, 0);

        // Caller A enables (0 -> 1 sends 0x0080_2009 [1]) + nested enable (local).
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[1]),
            Ok(NvStatus::OK)
        );
        assert_eq!(s.rpc_seq, 1);
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[1]),
            Ok(NvStatus::OK)
        );
        assert_eq!(s.rpc_seq, 1);

        // Caller B disabling before enabling returns NV_ERR_INVALID_REQUEST (isolated from A).
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_b, 0x0080_000b, &[0]),
            Ok(NV_ERR_INVALID_REQUEST)
        );

        // Caller B enables while A is active -> local NV_OK (no redundant 0x0080_2009).
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_b, 0x0080_000b, &[1]),
            Ok(NvStatus::OK)
        );
        assert_eq!(s.rpc_seq, 1);

        // Caller A exits without disabling -> frees A's device, B stays active, no disable queued.
        assert!(rm.release_process_client(1001));
        assert!(!rm.has_pending_cuda_limit_disables());
        assert!(rm.has_active_cuda_limit());

        // Caller B disables -> last active caller, so 0x0080_2009 [0] is sent!
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_b, 0x0080_000b, &[0]),
            Ok(NvStatus::OK)
        );
        assert_eq!(s.rpc_seq, 2);
        assert!(!rm.has_active_cuda_limit());

        let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
        for (slot, want_val) in [(0u32, 1u8), (1u32, 0u8)] {
            let off_q = s.queues.cmdq_entry(slot) as usize;
            let (_, rpc, body) =
                unpack_message_620(&mem[off_q..off_q + MSG_PAGE_BYTES], false).unwrap();
            assert_eq!(rpc.function, func::GSP_RM_CONTROL);
            let (req, req_params) = RmControlHeader::decode(body).unwrap();
            assert_eq!(req.client, 0xc1d0_0001);
            assert_eq!(req.object, 0x0080_0001);
            assert_eq!(req.cmd, CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL);
            assert_eq!(req.params_size, 1);
            assert_eq!(req_params, &[want_val]);
        }
    }

    // 2. Exited solo caller queues 0x0080_2004, and failed/lost GPU rejects even nested
    //    requests via refusal() before touching host refcount.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;

        let mut rm = RmServer::new();
        let client_a = alloc_client_device(&mut rm, 3003, 0x0080_000a);

        push_ctrl_reply(
            &mut f,
            0,
            0,
            CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
            0,
            &[],
        );
        push_ctrl_reply(
            &mut f,
            1,
            1,
            CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE,
            NV_ERR_INVALID_STATE.0,
            &[],
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);

        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[1]),
            Ok(NvStatus::OK)
        );
        assert_eq!(s.rpc_seq, 1);

        // Fatal GPU refusal must reject a nested [1] or [0] before local completion.
        s.health.set_fatal();
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[1]),
            Err(NvStatus::RESET_REQUIRED)
        );
        assert_eq!(s.rpc_seq, 1);

        // Restore healthy session and exit caller A -> queues 0x0080_2004 and drains cleanly.
        s.health = nv_win_core::gpu::gsp_rpc::SessionHealth::new();
        assert!(rm.release_process_client(3003));
        assert!(rm.has_pending_cuda_limit_disables());
        s.drain_cuda_limit_disables_live(&mut f.bar, &mut rm);
        assert!(!rm.has_pending_cuda_limit_disables());
        assert!(!rm.has_active_cuda_limit());
        assert_eq!(s.rpc_seq, 2);

        let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
        let off1 = s.queues.cmdq_entry(1) as usize;
        let (_, rpc1, body1) =
            unpack_message_620(&mem[off1..off1 + MSG_PAGE_BYTES], false).unwrap();
        assert_eq!(rpc1.function, func::GSP_RM_CONTROL);
        let (req1, req1_params) = RmControlHeader::decode(body1).unwrap();
        assert_eq!(req1.cmd, CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE);
        assert_eq!(req1.params_size, 0);
        assert!(req1_params.is_empty());
    }

    // 3. Explicit dispatch_escape(RM_CONTROL_INLINE 0x0080_1909) + dispatch_escape(RM_FREE)
    //    synchronously drains 0x0080_2004, and truncated reply marks desynced.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;

        let mut rm = RmServer::new();
        let client_a = alloc_client_device(&mut rm, 4004, 0x0080_000a);

        // Slot 0 (seq 0): truncated reply (< RM_CONTROL_HEADER_BYTES) -> INVALID_DATA + desynced.
        {
            let short = [0u8; 8];
            let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, short.len() as u32, 0, 0);
            rpc.rpc_result = 0;
            let mut page = [0u8; MSG_PAGE_BYTES];
            pack_message_620(&mut page, NVDM_TYPE_RM_RPC, &rpc, &short, false, None).unwrap();
            f.page(0).copy_from_slice(&page);
        }
        // Slot 1 (seq 1): RM_FREE drains 0x0080_2004 -> NV_OK.
        push_ctrl_reply(
            &mut f,
            1,
            1,
            CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE,
            NvStatus::OK.0,
            &[],
        );
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 2);

        let mut ctrl_buf = [0u8; NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE + 1];
        let ctrl_hdr = make_hdr(esc_id::RM_CONTROL_INLINE, ctrl_buf.len());
        ctrl_hdr
            .encode(&mut ctrl_buf[..NVL_ESC_HEADER_BYTES])
            .unwrap();
        let ch = RmControlInlineHeader {
            h_client: client_a,
            h_object: 0x0080_000a,
            cmd: CMD_PERF_CUDA_LIMIT_SET_CONTROL,
            params_size: 1,
            status: 0,
        };
        ch.encode(
            &mut ctrl_buf[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE],
        )
        .unwrap();
        ctrl_buf[NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE] = 1;
        unsafe { s.dispatch_escape(&mut f.bar, &mut rm, None, &mut ctrl_buf) }.unwrap();
        let ch_out = RmControlInlineHeader::decode(
            &ctrl_buf[NVL_ESC_HEADER_BYTES..NVL_ESC_HEADER_BYTES + RmControlInlineHeader::SIZE],
        )
        .unwrap();
        assert_eq!(ch_out.status, NvStatus::INVALID_DATA.0);
        assert!(rm.has_active_cuda_limit());

        // Freeing the device via RM_FREE synchronously drains 0x0080_2004.
        let mut free_buf = [0u8; NVL_ESC_HEADER_BYTES + RmFree::SIZE];
        let free_hdr = make_hdr(esc_id::RM_FREE, free_buf.len());
        free_hdr
            .encode(&mut free_buf[..NVL_ESC_HEADER_BYTES])
            .unwrap();
        let rf = RmFree {
            h_root: client_a,
            h_parent: client_a,
            h_object: 0x0080_000a,
            status: 0,
        };
        rf.encode(&mut free_buf[NVL_ESC_HEADER_BYTES..]).unwrap();
        unsafe { s.dispatch_escape(&mut f.bar, &mut rm, None, &mut free_buf) }.unwrap();
        assert!(!rm.has_pending_cuda_limit_disables());
        assert!(!rm.has_active_cuda_limit());
        assert_eq!(s.rpc_seq, 2);
    }

    // 4. A desynced caller must never disable the shared firmware limit while another caller
    //    holds it, and the split take -> send_cuda_limit_disable_rpc -> settle drain works
    //    without borrowing RmServer across the RPC.
    {
        let mut f = Fixture::new();
        let s = unsafe { &mut *f.session };
        s.ready = true;
        s.static_info.internal_client = 0xc1d0_0001;
        s.static_info.internal_device = 0x0080_0001;

        let mut rm = RmServer::new();
        let client_a = alloc_client_device(&mut rm, 5001, 0x0080_000a);
        let client_b = alloc_client_device(&mut rm, 5002, 0x0080_000b);

        // Slot 0: A enable [1] succeeds.
        push_ctrl_reply(
            &mut f,
            0,
            0,
            CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
            0,
            &[],
        );
        // Slot 1: A disable [0] gets a truncated reply -> A becomes desynced with refcnt == 0.
        let mut rpc_trunc = RpcHeader::request(func::GSP_RM_CONTROL, 16, 1, 0);
        rpc_trunc.rpc_result = 0;
        let mut page_trunc = [0u8; MSG_PAGE_BYTES];
        pack_message_620(
            &mut page_trunc,
            NVDM_TYPE_RM_RPC,
            &rpc_trunc,
            &[0u8; 16],
            false,
            None,
        )
        .unwrap();
        f.page(1).copy_from_slice(&page_trunc);
        // Slot 2: B enable [1] succeeds.
        push_ctrl_reply(
            &mut f,
            2,
            2,
            CMD_INTERNAL_PERF_CUDA_LIMIT_SET_CONTROL,
            0,
            &[],
        );
        // Slot 3: B exit -> split 0x0080_2004 drain succeeds.
        push_ctrl_reply(&mut f, 3, 3, CMD_INTERNAL_PERF_CUDA_LIMIT_DISABLE, 0, &[]);
        f.bar.write32(NV_PGSP_QUEUE_TAIL_0, 4);

        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[1]),
            Ok(NvStatus::OK)
        );
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[0]),
            Err(NvStatus::INVALID_DATA)
        );
        // B enables the limit -> confirmed active device count is now 1.
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_b, 0x0080_000b, &[1]),
            Ok(NvStatus::OK)
        );
        assert_eq!(s.rpc_seq, 3);

        // Desynced A sends another [0]: MUST complete locally without forwarding [0] to firmware,
        // keeping B's firmware limit intact!
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[0]),
            Ok(NvStatus::OK)
        );
        assert_eq!(s.rpc_seq, 3);
        assert!(rm.has_active_cuda_limit());

        // Subsequent [0] from A now sees refcnt == 0 and returns INVALID_REQUEST locally.
        assert_eq!(
            s.set_cuda_limit_for_caller(&mut f.bar, &mut rm, client_a, 0x0080_000a, &[0]),
            Ok(NV_ERR_INVALID_REQUEST)
        );
        assert_eq!(s.rpc_seq, 3);

        // B exits -> queues 0x0080_2004; drain via the split take -> RPC -> settle protocol.
        assert!(rm.release_process_client(5002));
        assert!(rm.take_pending_cuda_limit_disable());
        let rpc_res = s.send_cuda_limit_disable_rpc(&mut f.bar).unwrap();
        rm.settle_pending_cuda_limit_disable(rpc_res);
        assert!(!rm.has_pending_cuda_limit_disables());
        assert!(!rm.has_active_cuda_limit());
        assert_eq!(s.rpc_seq, 4);
    }
}

#[test]
fn clock_offsets_discover_apply_restore_and_preserve_underclock() {
    use nv_win_core::gpu::gsp_clk_offset::{
        CLK_DOMAIN_GPCCLK, CLK_DOMAIN_MCLK, CMD_CLK_DOMAINS_GET_CONTROL, CMD_CLK_DOMAINS_GET_INFO,
        CMD_CLK_DOMAINS_SET_CONTROL, CONTROL_BYTES, GET_INFO_BYTES_R620,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, RmControlHeader, RpcHeader, NVDM_TYPE_RM_RPC,
        RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::gpu::oc_watchdog::Restored;

    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.static_info.internal_client = 0xc1d0_0001;
    s.internal_subdevice = 0x2080_0001;

    let push_reply =
        |f: &mut Fixture, slot: u32, seq: u32, cmd: u32, status: u32, payload: &[u8]| {
            let mut body = std::vec![0u8; RM_CONTROL_HEADER_BYTES + payload.len()];
            RmControlHeader {
                client: 0xc1d0_0001,
                object: 0x2080_0001,
                cmd,
                status,
                params_size: payload.len() as u32,
                flags: 0,
                metadata: [0, 0],
            }
            .encode(payload, &mut body)
            .unwrap();
            let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, body.len() as u32, seq, 0);
            rpc.rpc_result = 0;
            let mut pages = std::vec![0u8; 4096 * 2];
            let (_, count) =
                pack_message_620(&mut pages, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
            for k in 0..count {
                f.page(slot + k)
                    .copy_from_slice(&pages[k as usize * 4096..(k as usize + 1) * 4096]);
            }
            slot + count
        };

    // Build R620 0x2080_9029 GET_INFO (908 B, 12-byte header with +0x08 = 1):
    // GPCCLK at slot 0 ([-500, +300] MHz), MCLK at slot 4 ([-1000, +1500] MHz).
    let mut info = [0u8; GET_INFO_BYTES_R620];
    info[0..4].copy_from_slice(&0x11u32.to_le_bytes()); // objMask: slots 0 and 4
    info[4..8].copy_from_slice(&0x11u32.to_le_bytes()); // prog_mask: slots 0 and 4
    info[8..12].copy_from_slice(&1u32.to_le_bytes()); // R620 extra header u32
    let put_info = |buf: &mut [u8], idx: usize, domain: u32, min_khz: i32, max_khz: i32| {
        let off = 12 + idx * 28;
        buf[off..off + 4].copy_from_slice(&0x03u32.to_le_bytes()); // 3X_PROG
        buf[off + 4..off + 8].copy_from_slice(&domain.to_le_bytes());
        buf[off + 16..off + 20].copy_from_slice(&(max_khz as u32).to_le_bytes());
        buf[off + 20..off + 24].copy_from_slice(&(min_khz as u32).to_le_bytes());
    };
    put_info(&mut info, 0, CLK_DOMAIN_GPCCLK, -500_000, 300_000);
    put_info(&mut info, 4, CLK_DOMAIN_MCLK, -1_000_000, 1_500_000);

    let mut ctrl = [0u8; CONTROL_BYTES];
    ctrl[0..4].copy_from_slice(&0x11u32.to_le_bytes());
    ctrl[4..8].copy_from_slice(&0x11u32.to_le_bytes());

    // After the initial apply (+150 MHz GPC, -200 MHz effective MCLK), firmware reports
    // +150_000 kHz on slot 0 and -100_000 kHz on slot 4 in GET_CONTROL.
    let mut ctrl_applied = ctrl;
    let delta_off = |slot: usize| 8 + slot * 48 + 8;
    ctrl_applied[delta_off(0)..delta_off(0) + 4].copy_from_slice(&150_000i32.to_le_bytes());
    ctrl_applied[delta_off(4)..delta_off(4) + 4].copy_from_slice(&(-100_000i32).to_le_bytes());

    let mut next_slot = 0u32;
    // 1) Initial apply (+150 MHz GPC, -200 MHz effective MCLK): GET_INFO (seq 0), GET_CONTROL (seq 1), SET_CONTROL (seq 2).
    next_slot = push_reply(&mut f, next_slot, 0, CMD_CLK_DOMAINS_GET_INFO, 0, &info);
    next_slot = push_reply(&mut f, next_slot, 1, CMD_CLK_DOMAINS_GET_CONTROL, 0, &ctrl);
    next_slot = push_reply(&mut f, next_slot, 2, CMD_CLK_DOMAINS_SET_CONTROL, 0, &ctrl);
    // 2) Watchdog restore_clocks_default: cached GET_INFO reused, GET_CONTROL (seq 3) returns applied deltas, SET_CONTROL (seq 4).
    next_slot = push_reply(
        &mut f,
        next_slot,
        3,
        CMD_CLK_DOMAINS_GET_CONTROL,
        0,
        &ctrl_applied,
    );
    next_slot = push_reply(&mut f, next_slot, 4, CMD_CLK_DOMAINS_SET_CONTROL, 0, &ctrl);
    // 3) External 0x2080_d031 changing MCLK delta (seq 5).
    next_slot = push_reply(&mut f, next_slot, 5, CMD_CLK_DOMAINS_SET_CONTROL, 0, &ctrl);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, next_slot);

    let applied = s.apply_clock_offsets_live(&mut f.bar, 150, -200).unwrap();
    assert_eq!(applied.gpc_khz, 150_000);
    // MCLK effective MHz scales at 500 kHz/MHz (-200 MHz effective == -100_000 kHz real).
    assert_eq!(applied.mclk_khz, -100_000);
    assert_eq!(applied.patched_mask, 3);
    assert_eq!(s.clock_override_state(), (150, -200, 0));
    assert_eq!(s.rpc_seq, 3);
    // Verify the outgoing 0x2080_9029 GET_INFO request (cmdq slot 0) used the R620 908-byte size.
    let info_hdr_off = s.queues.cmdq_entry(0) as usize + MSG_ELEM_HDR_620_NO_ENC + RPC_HEADER_BYTES;
    let mem0 = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    let sent_info_cmd = u32::from_le_bytes(
        mem0[info_hdr_off + 8..info_hdr_off + 12]
            .try_into()
            .unwrap(),
    );
    let sent_info_size = u32::from_le_bytes(
        mem0[info_hdr_off + 16..info_hdr_off + 20]
            .try_into()
            .unwrap(),
    );
    assert_eq!(sent_info_cmd, CMD_CLK_DOMAINS_GET_INFO);
    assert_eq!(sent_info_size, GET_INFO_BYTES_R620 as u32);

    // Idempotent repeat sends zero RPCs.
    let noop = s.apply_clock_offsets_live(&mut f.bar, 150, -200).unwrap();
    assert_eq!(noop.patched_mask, 0);
    assert_eq!(s.rpc_seq, 3);

    // Watchdog back-off restores ONLY raised GPCCLK (+150 -> 0) and preserves negative MCLK (-200).
    assert_eq!(s.restore_clocks_default(&mut f.bar), Restored::Done);
    assert_eq!(s.clock_override_state(), (0, -200, 0));
    assert_eq!(s.rpc_seq, 5);
    // Verify the outgoing restore SET_CONTROL (cmdq slot 4) zeroed GPCCLK and kept MCLK = -100_000 kHz.
    let restore_start = s.queues.cmdq_entry(4) as usize
        + MSG_ELEM_HDR_620_NO_ENC
        + RPC_HEADER_BYTES
        + RM_CONTROL_HEADER_BYTES;
    let mem = unsafe { s.shm_dma.as_ref().unwrap().as_bytes() };
    let restore_ctrl = &mem[restore_start..restore_start + CONTROL_BYTES];
    assert_eq!(
        nv_win_core::gpu::gsp_clk_offset::read_control_domain_delta_khz(restore_ctrl, 0),
        Some(0)
    );
    assert_eq!(
        nv_win_core::gpu::gsp_clk_offset::read_control_domain_delta_khz(restore_ctrl, 4),
        Some(-100_000)
    );

    // Second restore sees no raised or uncertain domain -> NothingToRestore with zero RPCs.
    assert_eq!(
        s.restore_clocks_default(&mut f.bar),
        Restored::NothingToRestore
    );
    assert_eq!(s.rpc_seq, 5);

    // External 0x2080_d031 writing +50_000 kHz on MCLK yields host MCLK ownership.
    let mut ext = ctrl;
    ext[8 + 4 * 48 + 8..8 + 4 * 48 + 12].copy_from_slice(&50_000i32.to_le_bytes());
    assert_eq!(
        s.forward_rm_control_live(&mut f.bar, CMD_CLK_DOMAINS_SET_CONTROL, &mut ext),
        Ok(NvStatus::OK)
    );
    assert_eq!(s.clock_override_state(), (0, 0, 0));
}

#[test]
fn full_cmdq_underclock_send_failure_does_not_mark_uncertain_or_clear_underclock() {
    use nv_win_core::gpu::gsp_clk_offset::{
        CLK_DOMAIN_GPCCLK, CLK_DOMAIN_MCLK, CMD_CLK_DOMAINS_GET_CONTROL, CMD_CLK_DOMAINS_GET_INFO,
        CMD_CLK_DOMAINS_SET_CONTROL, CONTROL_BYTES, GET_INFO_BYTES_R620,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, RmControlHeader, RpcHeader, NVDM_TYPE_RM_RPC,
        RM_CONTROL_HEADER_BYTES,
    };
    use nv_win_core::gpu::oc_watchdog::Restored;

    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.static_info.internal_client = 0xc1d0_0001;
    s.internal_subdevice = 0x2080_0001;

    let push_reply =
        |f: &mut Fixture, slot: u32, seq: u32, cmd: u32, status: u32, payload: &[u8]| {
            let mut body = std::vec![0u8; RM_CONTROL_HEADER_BYTES + payload.len()];
            RmControlHeader {
                client: 0xc1d0_0001,
                object: 0x2080_0001,
                cmd,
                status,
                params_size: payload.len() as u32,
                flags: 0,
                metadata: [0, 0],
            }
            .encode(payload, &mut body)
            .unwrap();
            let mut rpc = RpcHeader::request(func::GSP_RM_CONTROL, body.len() as u32, seq, 0);
            rpc.rpc_result = 0;
            let mut pages = std::vec![0u8; 4096 * 2];
            let (_, count) =
                pack_message_620(&mut pages, NVDM_TYPE_RM_RPC, &rpc, &body, false, None).unwrap();
            for k in 0..count {
                f.page(slot + k)
                    .copy_from_slice(&pages[k as usize * 4096..(k as usize + 1) * 4096]);
            }
            slot + count
        };

    let mut info = [0u8; GET_INFO_BYTES_R620];
    info[0..4].copy_from_slice(&0x11u32.to_le_bytes());
    info[4..8].copy_from_slice(&0x11u32.to_le_bytes());
    info[8..12].copy_from_slice(&1u32.to_le_bytes());
    for (idx, domain, min_khz, max_khz) in [
        (0usize, CLK_DOMAIN_GPCCLK, -500_000i32, 300_000i32),
        (4usize, CLK_DOMAIN_MCLK, -1_000_000i32, 1_500_000i32),
    ] {
        let off = 12 + idx * 28;
        info[off..off + 4].copy_from_slice(&0x03u32.to_le_bytes());
        info[off + 4..off + 8].copy_from_slice(&domain.to_le_bytes());
        info[off + 16..off + 20].copy_from_slice(&(max_khz as u32).to_le_bytes());
        info[off + 20..off + 24].copy_from_slice(&(min_khz as u32).to_le_bytes());
    }
    let mut ctrl = [0u8; CONTROL_BYTES];
    ctrl[0..4].copy_from_slice(&0x11u32.to_le_bytes());
    ctrl[4..8].copy_from_slice(&0x11u32.to_le_bytes());

    let mut next_slot = 0u32;
    next_slot = push_reply(&mut f, next_slot, 0, CMD_CLK_DOMAINS_GET_INFO, 0, &info);
    next_slot = push_reply(&mut f, next_slot, 1, CMD_CLK_DOMAINS_GET_CONTROL, 0, &ctrl);
    next_slot = push_reply(&mut f, next_slot, 2, CMD_CLK_DOMAINS_SET_CONTROL, 0, &ctrl);
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, next_slot);

    // Establish confirmed negative MCLK underclock (-200 MHz effective).
    let applied = s.apply_clock_offsets_live(&mut f.bar, 0, -200).unwrap();
    assert_eq!(applied.mclk_khz, -100_000);
    assert_eq!(s.clock_override_state(), (0, -200, 0));

    // Fill all remaining cmdq slots so the next SET_CONTROL (after GET_CONTROL) hits a full ring.
    // Leave exactly 1 free slot for GET_CONTROL so SET_CONTROL fails inside push_wire_rpc!
    let cap = s.queues.command_count;
    let already_used = s.commands.cursor().position();
    for i in already_used..cap - 1 {
        let _ = s.push_rpc(Some(&mut f.bar), func::GSP_RM_CONTROL, &[i as u8]);
    }
    let get_ctrl_seq = s.rpc_seq;
    next_slot = push_reply(
        &mut f,
        next_slot,
        get_ctrl_seq,
        CMD_CLK_DOMAINS_GET_CONTROL,
        0,
        &ctrl,
    );
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, next_slot);
    // Make CMDQ_TAIL unreadable/bus-fault so the full-ring check fails immediately without waiting.
    f.bar.write32(NV_PGSP_CMDQ_TAIL_0, 0xffffeeee);

    let seq_before_fail = s.rpc_seq;
    assert_eq!(
        s.apply_clock_offsets_live(&mut f.bar, 0, -300),
        Err(NvStatus(0xffff))
    );
    // rpc_seq advanced for GET_CONTROL (+1) and the failed SET_CONTROL (+1), yet SET_CONTROL
    // never published; confirmed underclock must remain clean and untouched by thermal back-off.
    assert_eq!(s.rpc_seq, seq_before_fail + 2);
    assert_eq!(s.clock_override_state(), (0, -200, 0));
    assert!(!s.clk_mem_tracker.uncertain);
    assert_eq!(
        s.restore_clocks_default(&mut f.bar),
        Restored::NothingToRestore
    );
}

#[test]
fn gpc_clk_max_ceiling_applies_segmented_e0af_and_clears_with_206f() {
    use nv_win_core::gpu::gsp_clk_offset::{
        CMD_PERF_LIMITS_SET_STATUS_V2, CMD_PERF_LOCKED_CLOCKS_RESET,
        PERF_LIMITS_SET_STATUS_V2_BYTES, PERF_LOCKED_CLOCKS_RESET_BYTES,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, RmControlHeader, RpcHeader, NVDM_TYPE_RM_RPC,
        RM_CONTROL_HEADER_BYTES, RPC_HEADER_BYTES, RPC_MAX_LENGTH_620,
    };
    use nv_win_core::gpu::oc_watchdog::Restored;

    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.static_info.internal_client = 0xc1d0_0001;
    s.internal_subdevice = 0x2080_0001;

    let push_segmented_reply = |f: &mut Fixture, mut slot: u32, seq: u32, cmd: u32, len: usize| {
        let mut body = std::vec![0u8; RM_CONTROL_HEADER_BYTES + len];
        let payload = std::vec![0u8; len];
        RmControlHeader {
            client: 0xc1d0_0001,
            object: 0x2080_0001,
            cmd,
            status: 0,
            params_size: len as u32,
            flags: 0,
            metadata: [0, 0],
        }
        .encode(&payload, &mut body)
        .unwrap();
        let max_chunk = RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES;
        let mut off = 0usize;
        let mut cur_seq = seq;
        while off < body.len() {
            let take = (body.len() - off).min(max_chunk);
            let op = if off == 0 {
                func::GSP_RM_CONTROL
            } else {
                func::CONTINUATION_RECORD
            };
            let mut rpc = RpcHeader::request(op, take as u32, cur_seq, 0);
            rpc.rpc_result = 0;
            cur_seq = cur_seq.wrapping_add(1);
            let mut pages = std::vec![0u8; 4096 * 16];
            let (_, count) = pack_message_620(
                &mut pages,
                NVDM_TYPE_RM_RPC,
                &rpc,
                &body[off..off + take],
                false,
                None,
            )
            .unwrap();
            for k in 0..count {
                f.page(slot + k)
                    .copy_from_slice(&pages[k as usize * 4096..(k as usize + 1) * 4096]);
            }
            slot += count;
            off += take;
        }
        slot
    };

    let mut next_slot = 0u32;
    // Seq 0..1: apply 2400 MHz ceiling (segmented 80,904 B reply across 2 RPC chunks).
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        0,
        CMD_PERF_LIMITS_SET_STATUS_V2,
        PERF_LIMITS_SET_STATUS_V2_BYTES,
    );
    // Seq 2..3: clear ceiling to 0 via 0x2080_e0af (2 RPC chunks).
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        2,
        CMD_PERF_LIMITS_SET_STATUS_V2,
        PERF_LIMITS_SET_STATUS_V2_BYTES,
    );
    // Seq 4: companion 0x2080_206f locked-clocks reset (12 B, 1 RPC chunk).
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        4,
        CMD_PERF_LOCKED_CLOCKS_RESET,
        PERF_LOCKED_CLOCKS_RESET_BYTES,
    );
    // Seq 5..6: re-apply 2500 MHz ceiling.
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        5,
        CMD_PERF_LIMITS_SET_STATUS_V2,
        PERF_LIMITS_SET_STATUS_V2_BYTES,
    );
    // Seq 7: external 0x2080_206f (client=2) clears host ceiling ownership.
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        7,
        CMD_PERF_LOCKED_CLOCKS_RESET,
        PERF_LOCKED_CLOCKS_RESET_BYTES,
    );
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, next_slot);

    assert_eq!(s.apply_gpc_clk_max_live(&mut f.bar, 2400), Ok(2_400_000));
    assert_eq!(s.clock_override_state(), (0, 0, 2400));
    assert_eq!(s.rpc_seq, 2);

    // Thermal back-off must never raise/clear a lowered GPC ceiling.
    assert_eq!(
        s.restore_clocks_default(&mut f.bar),
        Restored::NothingToRestore
    );
    assert_eq!(s.rpc_seq, 2);

    // Explicit clear to 0 sends both 0x2080_e0af (DISABLED) and companion 0x2080_206f.
    assert_eq!(s.apply_gpc_clk_max_live(&mut f.bar, 0), Ok(0));
    assert_eq!(s.clock_override_state(), (0, 0, 0));
    assert_eq!(s.rpc_seq, 5);

    // Re-apply 2500 MHz, then an external 0x2080_206f (client = 2) yields host ceiling ownership.
    assert_eq!(s.apply_gpc_clk_max_live(&mut f.bar, 2500), Ok(2_500_000));
    assert_eq!(s.clock_override_state(), (0, 0, 2500));
    let mut reset = [0u8; PERF_LOCKED_CLOCKS_RESET_BYTES];
    reset[0..4].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(
        s.forward_rm_control_live(&mut f.bar, CMD_PERF_LOCKED_CLOCKS_RESET, &mut reset),
        Ok(NvStatus::OK)
    );
    assert_eq!(s.clock_override_state(), (0, 0, 0));
}

#[test]
fn gpc_clk_max_failed_companion_reset_remains_retryable() {
    use nv_win_core::gpu::gsp_clk_offset::{
        CMD_PERF_LIMITS_SET_STATUS_V2, CMD_PERF_LOCKED_CLOCKS_RESET,
        PERF_LIMITS_SET_STATUS_V2_BYTES, PERF_LOCKED_CLOCKS_RESET_BYTES,
    };
    use nv_win_core::gpu::gsp_rpc::{
        func, pack_message_620, RmControlHeader, RpcHeader, NVDM_TYPE_RM_RPC,
        RM_CONTROL_HEADER_BYTES, RPC_HEADER_BYTES, RPC_MAX_LENGTH_620,
    };

    let mut f = Fixture::new();
    let s = unsafe { &mut *f.session };
    s.ready = true;
    s.static_info.internal_client = 0xc1d0_0001;
    s.internal_subdevice = 0x2080_0001;

    let push_segmented_reply =
        |f: &mut Fixture, mut slot: u32, seq: u32, cmd: u32, status: u32, len: usize| {
            let mut body = std::vec![0u8; RM_CONTROL_HEADER_BYTES + len];
            let payload = std::vec![0u8; len];
            RmControlHeader {
                client: 0xc1d0_0001,
                object: 0x2080_0001,
                cmd,
                status,
                params_size: len as u32,
                flags: 0,
                metadata: [0, 0],
            }
            .encode(&payload, &mut body)
            .unwrap();
            let max_chunk = RPC_MAX_LENGTH_620 - RPC_HEADER_BYTES;
            let mut off = 0usize;
            let mut cur_seq = seq;
            while off < body.len() {
                let take = (body.len() - off).min(max_chunk);
                let op = if off == 0 {
                    func::GSP_RM_CONTROL
                } else {
                    func::CONTINUATION_RECORD
                };
                let mut rpc = RpcHeader::request(op, take as u32, cur_seq, 0);
                rpc.rpc_result = 0;
                cur_seq = cur_seq.wrapping_add(1);
                let mut pages = std::vec![0u8; 4096 * 16];
                let (_, count) = pack_message_620(
                    &mut pages,
                    NVDM_TYPE_RM_RPC,
                    &rpc,
                    &body[off..off + take],
                    false,
                    None,
                )
                .unwrap();
                for k in 0..count {
                    f.page(slot + k)
                        .copy_from_slice(&pages[k as usize * 4096..(k as usize + 1) * 4096]);
                }
                slot += count;
                off += take;
            }
            slot
        };

    let mut next_slot = 0u32;
    // Seq 0..1: apply 2400 MHz ceiling.
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        0,
        CMD_PERF_LIMITS_SET_STATUS_V2,
        0,
        PERF_LIMITS_SET_STATUS_V2_BYTES,
    );
    // Seq 2..3: clear ceiling to 0 via 0x2080_e0af succeeds.
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        2,
        CMD_PERF_LIMITS_SET_STATUS_V2,
        0,
        PERF_LIMITS_SET_STATUS_V2_BYTES,
    );
    // Seq 4: companion 0x2080_206f fails with NV_ERR_GENERIC (0x40).
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        4,
        CMD_PERF_LOCKED_CLOCKS_RESET,
        0x40,
        PERF_LOCKED_CLOCKS_RESET_BYTES,
    );
    // Seq 5..6 + 7: retry clear-to-0 succeeds on both 0x2080_e0af and companion 0x2080_206f.
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        5,
        CMD_PERF_LIMITS_SET_STATUS_V2,
        0,
        PERF_LIMITS_SET_STATUS_V2_BYTES,
    );
    next_slot = push_segmented_reply(
        &mut f,
        next_slot,
        7,
        CMD_PERF_LOCKED_CLOCKS_RESET,
        0,
        PERF_LOCKED_CLOCKS_RESET_BYTES,
    );
    f.bar.write32(NV_PGSP_QUEUE_TAIL_0, next_slot);

    assert_eq!(s.apply_gpc_clk_max_live(&mut f.bar, 2400), Ok(2_400_000));
    assert_eq!(s.apply_gpc_clk_max_live(&mut f.bar, 0), Err(NvStatus(0x40)));
    assert!(s.gpc_max_uncertain);
    assert_eq!(s.clock_override_state(), (0, 0, 2400));

    // Advance CMDQ tail so the 63-slot ring has room for the retry 20-page 0x2080_e0af.
    f.bar
        .write32(NV_PGSP_CMDQ_TAIL_0, s.commands.cursor().position());
    assert_eq!(s.apply_gpc_clk_max_live(&mut f.bar, 0), Ok(0));
    assert!(!s.gpc_max_uncertain);
    assert_eq!(s.clock_override_state(), (0, 0, 0));
    assert_eq!(s.rpc_seq, 8);
}

/// #157: on GB202 the two words of the device identifier (`GPU_GET_INFO_V2` indices 0x23
/// and 0x24) are read from the chip's register pair and nothing is sent to the firmware.
/// Any other chip, and a pair that reads as a bus error, leaves both to the firmware.
#[test]
fn gpu_info_pdi_words_are_read_from_the_gb202_register_pair() {
    use nv_win_core::rmapi::gpu_info::{PHYSICAL, SIZE};
    let rd = |p: &[u8], at: usize| u32::from_le_bytes(p[at..at + 4].try_into().unwrap());
    let list = |indices: &[u32]| {
        let mut p = std::vec![0u8; SIZE];
        p[..4].copy_from_slice(&(indices.len() as u32).to_le_bytes());
        for (i, index) in indices.iter().enumerate() {
            p[4 + i * 8..8 + i * 8].copy_from_slice(&index.to_le_bytes());
        }
        p
    };
    let mut f = Fixture::with_bar(0x82_1000);
    let s = unsafe { &mut *f.session };

    // MEASURED on the RTX 5090: boot word and the two register values stock returns.
    f.bar.write32(0, 0x1b20_00a1);
    f.bar.write32(0x82_0344, 0x876b_b717);
    f.bar.write32(0x82_0348, 0x4396_bf1b);
    let mut p = list(&[0x23, 0x24, 0x1c]);
    assert_eq!(
        s.gpu_info_host_pass(&mut f.bar, &mut p, 9),
        Some(NvStatus::OK)
    );
    assert_eq!((rd(&p, 4), rd(&p, 8)), (0x23, 0x876b_b717));
    assert_eq!((rd(&p, 12), rd(&p, 16)), (0x24, 0x4396_bf1b));
    assert_eq!((rd(&p, 20), rd(&p, 24)), (0x1c, 9));
    assert_eq!(s.rpc_seq, 0, "no request to the firmware");

    // A pair that cannot be read is not an identifier: the firmware, as before.
    f.bar.write32(0x82_0348, 0xbadf_1100);
    let mut p = list(&[0x23, 0x24]);
    assert_eq!(s.gpu_info_host_pass(&mut f.bar, &mut p, 9), None);
    assert_eq!(rd(&p, 4), 0x23 | PHYSICAL);
    assert_eq!(rd(&p, 12), 0x24 | PHYSICAL);

    // Another chip (GB203) with the same register contents: unchanged behaviour.
    f.bar.write32(0x82_0348, 0x4396_bf1b);
    f.bar.write32(0, 0x1b30_00a1);
    let mut p = list(&[0x23, 0x24]);
    assert_eq!(s.gpu_info_host_pass(&mut f.bar, &mut p, 9), None);
    assert_eq!(rd(&p, 4), 0x23 | PHYSICAL);
    assert_eq!(rd(&p, 12), 0x24 | PHYSICAL);
    assert_eq!(s.rpc_seq, 0);
}
