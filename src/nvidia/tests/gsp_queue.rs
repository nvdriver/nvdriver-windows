//! Regression vectors from the 621.01 TX and RX helpers, on synthetic pages.
//! IO is a counter script, independent of the fake GSP's own ring arithmetic.

use nv_win_abi::NvStatus;
use nv_win_core::gpu::gsp_live::GspLiveQueue;
use nv_win_core::gpu::gsp_rpc::*;
use nv_win_core::gpu::gsp_transport::*;
use nv_win_core::gpu::MmioAccess;
use std::cell::RefCell;

#[derive(Default)]
struct Registers {
    samples: RefCell<Vec<u32>>,
    reads: RefCell<Vec<u32>>,
    writes: Vec<(u32, u32)>,
}

impl Registers {
    fn from_samples(samples: &[u32]) -> Self {
        Self {
            samples: RefCell::new(samples.iter().copied().rev().collect()),
            ..Self::default()
        }
    }
}

impl MmioAccess for Registers {
    fn read32(&self, offset: u32) -> u32 {
        self.reads.borrow_mut().push(offset);
        self.samples
            .borrow_mut()
            .pop()
            .expect("unplanned peer read")
    }
    fn write32(&mut self, offset: u32, value: u32) {
        self.writes.push((offset, value));
    }
}

fn message() -> Vec<u8> {
    let mut buf = vec![0; MSG_PAGE_BYTES];
    let rpc = RpcHeader::request(func::GSP_RM_CONTROL, 2, 13, 0);
    pack_message_620(&mut buf, NVDM_TYPE_RM_RPC, &rpc, &[4, 9], false, None).unwrap();
    buf
}

#[test]
fn fully_occupied_and_empty_are_distinct() {
    let mut q = QueueRing::new(3);
    assert_eq!(q.reserve(3), Ok(0));
    assert_eq!(q.write_ptr, 3);
    assert_eq!(q.reserve(1), Err(Error::QueueFull));
    q.consume(4);
    assert_eq!(q.read_ptr, 0);
    q.consume(2);
    assert_eq!(q.reserve(2), Ok(0));
    assert_eq!(q.write_ptr, 5);
    assert_eq!(q.free_pages(), 0);
}

#[test]
fn command_queue_reuses_validated_peer_without_a_probe() {
    // The first full publication is a cache hit. Only a miss reads 110c04.
    let mut io = Registers::from_samples(&[0xffffeeee, 8, 0]);
    let mut q = GspLiveQueue::new(8);
    assert_eq!(q.submit_and_ring(&mut io, 8), Ok(1));
    assert!(io.reads.borrow().is_empty());
    assert_eq!(
        q.submit_and_ring(&mut io, 1),
        Err(NvStatus::INSUFFICIENT_RESOURCES)
    );
    assert_eq!(q.submit_and_ring(&mut io, 8), Ok(2));
    // Invalid zero with previously full occupancy resets the cached peer.
    assert_eq!(q.submit_and_ring(&mut io, 1), Ok(3));
    assert_eq!(*io.reads.borrow(), [NV_PGSP_CMDQ_TAIL_0; 3]);
    assert_eq!(
        io.writes,
        [
            (NV_PGSP_QUEUE_HEAD_0, 8),
            (NV_PGSP_QUEUE_HEAD_0, 16),
            (NV_PGSP_QUEUE_HEAD_0, 17)
        ]
    );
}

#[test]
fn tx_uses_the_final_slot_then_publishes_a_monotonic_count() {
    let mut io = Registers::from_samples(&[1]);
    let mut q = RingIndices::new(1);
    let mut buf = vec![0; MSG_PAGE_BYTES];
    let mut scratch = buf.clone();
    for i in 0..2 {
        assert_eq!(
            send_rpc_620(
                &mut io,
                &mut q,
                0,
                &mut buf,
                &mut scratch,
                func::GSP_RM_CONTROL,
                &[i],
                0
            ),
            Ok(u32::from(i))
        );
        assert_eq!(unpack_message_620(&buf, false).unwrap().2, &[i]);
    }
    assert_eq!(*io.reads.borrow(), [NV_PGSP_CMDQ_TAIL_0]);
    assert_eq!(
        io.writes,
        [(NV_PGSP_QUEUE_HEAD_0, 1), (NV_PGSP_QUEUE_HEAD_0, 2)]
    );
}

#[test]
fn absolute_counters_wrap_before_modulo_for_non_power_of_two_geometry() {
    let mut ring = vec![0; 7 * MSG_PAGE_BYTES];
    let mut data = vec![7; 2 * MSG_PAGE_BYTES];
    data[MSG_PAGE_BYTES..].fill(9);
    assert_eq!(write_ring_pages(&mut ring, 7, u32::MAX, &data), Ok(1));
    assert_eq!(ring[3 * MSG_PAGE_BYTES], 7);
    assert_eq!(ring[0], 9);
    let mut readback = vec![0; 2 * MSG_PAGE_BYTES];
    read_ring_pages(&ring, 7, u32::MAX, 2, &mut readback).unwrap();
    assert_eq!(readback, data);
}

#[test]
fn rx_full_batch_consumes_each_fresh_page_once() {
    let mut io = Registers::from_samples(&[2]);
    let mut ring = message().repeat(2);
    let mut scratch = vec![0; MSG_PAGE_BYTES];
    let mut q = RingIndices::new(2);
    for i in 0..2 {
        let (_, rpc, len) = recv_rpc_620(&mut io, &mut q, 0, &mut ring, &mut scratch)
            .unwrap()
            .unwrap();
        assert_eq!((rpc.sequence, len), (13, 2));
        assert_eq!(
            &ring[i * MSG_PAGE_BYTES..][..4],
            &MCTP_MAGIC_SEEN.to_le_bytes()
        );
        assert_eq!(&scratch[..4], &MCTP_MAGIC.to_le_bytes());
    }
    assert_eq!(*io.reads.borrow(), [NV_PGSP_QUEUE_TAIL_0]);
    assert_eq!(
        io.writes,
        [(NV_PGSP_MSGQ_TAIL_0, 1), (NV_PGSP_MSGQ_TAIL_0, 2)]
    );
}

#[test]
fn stale_budget_is_separate_from_three_envelope_attempts() {
    for stale in [1, 16, 17] {
        let mut io = Registers::from_samples(&[18]);
        let mut q = RingIndices::new(32);
        let mut ring = message().repeat(32);
        for slot in ring
            .as_chunks_mut::<MSG_PAGE_BYTES>()
            .0
            .iter_mut()
            .take(stale)
        {
            slot[..4].copy_from_slice(&MCTP_MAGIC_SEEN.to_le_bytes());
        }
        let mut scratch = vec![0; MSG_PAGE_BYTES];
        let result = recv_rpc_620(&mut io, &mut q, 0, &mut ring, &mut scratch);
        if stale == 17 {
            assert_eq!(result, Err(NvStatus::INVALID_DATA));
        } else {
            assert!(matches!(result, Ok(Some(_))));
        }
        assert_eq!(io.writes.len(), (stale + 1).min(17));
        assert_eq!(*io.reads.borrow(), [NV_PGSP_QUEUE_TAIL_0]);
    }
}

#[test]
fn invalid_envelope_consumes_one_without_marking_it_fresh() {
    let mut io = Registers::from_samples(&[1]);
    let mut q = RingIndices::new(4);
    let mut ring = message().repeat(4);
    let mut scratch = vec![0; MSG_PAGE_BYTES];
    ring[4..8].fill(0);
    assert_eq!(
        recv_rpc_620(&mut io, &mut q, 0, &mut ring, &mut scratch),
        Err(NvStatus(0x3a))
    );
    assert_eq!(&ring[..4], &MCTP_MAGIC.to_le_bytes());
    assert_eq!(io.writes, [(NV_PGSP_MSGQ_TAIL_0, 1)]);
}

#[test]
fn partial_envelope_retries_then_attempts_to_consume_the_whole_message() {
    let mut io = Registers::from_samples(&[1; 5]);
    let mut q = RingIndices::new(4);
    let mut ring = message().repeat(4);
    ring[4..8].copy_from_slice(&4097u32.to_le_bytes());
    let mut scratch = vec![0; 2 * MSG_PAGE_BYTES];
    assert_eq!(
        recv_rpc_620(&mut io, &mut q, 0, &mut ring, &mut scratch),
        Err(NvStatus(0xffff))
    );
    assert_eq!(*io.reads.borrow(), [NV_PGSP_QUEUE_TAIL_0; 5]);
    assert!(io.writes.is_empty());
    assert_eq!(&ring[..4], &MCTP_MAGIC.to_le_bytes());
}

#[test]
fn nvdm_cannot_use_page_padding_beyond_the_declared_frame() {
    let mut buf = message();
    buf[4..8].copy_from_slice(&57u32.to_le_bytes());
    assert_eq!(unpack_raw_620(&buf, false), Err(Error::BadLength));
    assert_eq!(unpack_message_620(&buf, false), Err(Error::BadLength));
}

#[test]
fn all_ones_is_valid_at_wrap_and_an_impossible_sample_preserves_the_peer() {
    use nv_win_core::gpu::gsp_queue::{MessageCursor, Registers as Port};
    let mut io = Registers::from_samples(&[u32::MAX, 0x10000, 1]);
    let mut rx = MessageCursor::from_counters(8, u32::MAX - 1, u32::MAX - 1).unwrap();
    let mut port = Port::messages(&mut io, 2).unwrap();
    assert_eq!(rx.slot(0, &port), Some(6));
    assert_eq!(rx.slot(1, &port), None);
    assert_eq!(rx.cached_peer(), u32::MAX);
    assert_eq!(rx.available(), 1);
    assert_eq!(rx.slot(2, &port), Some(0));
    assert!(rx.advance(3, &mut port));
    assert_eq!(*io.reads.borrow(), [NV_PGSP_QUEUE_TAIL_0 + 16; 3]);
    assert_eq!(io.writes, [(NV_PGSP_MSGQ_TAIL_0 + 16, 1)]);
}

#[test]
fn partial_command_staging_times_out_without_releasing_the_prefix() {
    use nv_win_core::gpu::gsp_queue::{CommandQueue, PageWait, Registers as Port};
    #[derive(Default)]
    struct Timer {
        starts: Vec<bool>,
        retries: u32,
    }
    impl PageWait for Timer {
        fn start(&mut self, previous: bool) {
            self.starts.push(previous);
        }
        fn retry(&mut self) -> bool {
            if self.retries == 0 {
                return false;
            }
            self.retries -= 1;
            true
        }
    }
    let mut io = Registers::from_samples(&[0, 0, 1]);
    let mut port = Port::commands(Some(&mut io), 0).unwrap();
    let mut q = CommandQueue::new(2);
    let mut pages = vec![0; 2 * MSG_PAGE_BYTES];
    let mut timer = Timer::default();
    q.send(&mut port, &mut pages[..], &[1; 56], &mut timer)
        .unwrap();
    let mut frame = vec![2; MSG_PAGE_BYTES + 1];
    assert_eq!(
        q.send(&mut port, &mut pages[..], &frame, &mut timer),
        Err(NvStatus(3))
    );
    assert_eq!(q.failures(), 1);
    assert_eq!(q.cursor().position(), 1);
    assert_eq!((pages[0], pages[MSG_PAGE_BYTES]), (1, 2));
    frame.fill(3);
    timer.retries = 1;
    q.send(&mut port, &mut pages[..], &frame, &mut timer)
        .unwrap();
    assert_eq!(q.failures(), 0);
    assert_eq!((pages[0], pages[MSG_PAGE_BYTES]), (3, 3));
    assert!(pages[1..MSG_PAGE_BYTES].iter().all(|&b| b == 0));
    assert_eq!(timer.starts, [false, false, false, true, false]);
    assert_eq!(*io.reads.borrow(), [NV_PGSP_CMDQ_TAIL_0; 3]);
    assert_eq!(
        io.writes,
        [(NV_PGSP_QUEUE_HEAD_0, 1), (NV_PGSP_QUEUE_HEAD_0, 3)]
    );
}

#[test]
fn primary_chunk_is_independently_decodable() {
    let rpc = RpcHeader::request(func::GSP_RM_CONTROL, 0x18000, 14, 0);
    let mut frame = vec![0; MSG_PAGE_BYTES];
    let (length, _) = pack_rpc_chunk_620(&mut frame, NVDM_TYPE_RM_RPC, &rpc, &[8; 24]).unwrap();
    let (kind, body) = unpack_raw_620(&frame[..length], false).unwrap();
    assert_eq!(kind, NVDM_TYPE_RM_RPC);
    assert_eq!(body.len(), RPC_HEADER_BYTES + 24);
    let expected = RpcHeader {
        length: body.len() as u32,
        ..rpc
    };
    assert_eq!(RpcHeader::decode(body).unwrap(), expected);
    assert_eq!(unpack_message_620(&frame, false).unwrap().1, expected);
}

#[test]
fn failed_command_publication_consumes_only_the_rpc_sequence() {
    let mut io = Registers::from_samples(&[0, 1]);
    let mut q = RingIndices::new(1);
    q.next_seq = u32::MAX - 1;
    let mut mem = vec![0; MSG_PAGE_BYTES];
    let mut scratch = mem.clone();
    for (n, expected) in [Ok(u32::MAX - 1), Err(NvStatus(3)), Ok(0)]
        .into_iter()
        .enumerate()
    {
        let result = send_rpc_620(
            &mut io,
            &mut q,
            0,
            &mut mem,
            &mut scratch,
            0x4c,
            &[n as u8],
            0,
        );
        assert_eq!(result, expected);
    }
    assert_eq!(q.next_seq, 1);
    assert_eq!(
        io.writes,
        [(NV_PGSP_QUEUE_HEAD_0, 1), (NV_PGSP_QUEUE_HEAD_0, 2)]
    );
}

#[test]
fn packed_first_record_exposes_only_fragment_bytes() {
    let mut mem = vec![0; MSG_PAGE_BYTES];
    let h = RpcHeader::request(0x4c, 0x30000, 13, 0);
    let (len, _) = pack_rpc_chunk_620(&mut mem, NVDM_TYPE_RM_RPC, &h, &[2; 44]).unwrap();
    let (_, primary, bytes) = unpack_message_620(&mem[..len], false).unwrap();
    assert_eq!((primary.length, bytes), (76, &[2; 44][..]));
}

#[test]
fn fragmented_send_reports_provider_failure_after_the_primary() {
    let mut io = Registers::from_samples(&[0]);
    let mut q = RingIndices::new(1);
    let mut mem = vec![0; MSG_PAGE_BYTES];
    let mut scratch = mem.clone();
    let result = send_rpc_fragmented_620(
        &mut io,
        &mut q,
        0,
        &mut mem,
        &mut scratch,
        0x4c,
        &[5; 96],
        0,
        96,
    );
    assert_eq!(result, Err(NvStatus(0xffff)));
    assert_eq!(q.next_seq, 2);
    assert_eq!(io.writes, [(NV_PGSP_QUEUE_HEAD_0, 1)]);
}
