//! 621.01 queue setup, tested with synthetic DMA and register storage.
use nv_win_core::gpu::ga10x_gsp::{Queues, R620QueueConfig};
use nv_win_core::gpu::gsp_queue::{ConnectError, MessageRing, QueuePort, RxConnection};

fn word(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap())
}

fn address(buf: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap())
}

#[test]
fn tx_header_table_and_arguments_describe_the_same_allocation() {
    for (enlarged, tx, rx, ptes, total, count) in [
        (false, 0x1000, 0x41000, 193, 0xc1000, 63),
        (true, 0x2000, 0x182000, 513, 0x202000, 383),
    ] {
        let config = R620QueueConfig {
            enlarged,
            ..Default::default()
        };
        let q = Queues::r620(config);
        assert_eq!(
            (q.cmdq, q.msgq, q.ptes, q.total_bytes()),
            (tx, rx, ptes, total)
        );
        assert_eq!((q.command_count, q.message_count), (count, 127));
        assert_eq!(q.cmdq_entry(count - 1) + 4096, rx);
        assert_eq!(q.msgq_entry(126) + 4096, total);
        let dma = 0x4_7317_f000;
        let mut memory = vec![0; total as usize];
        let t = tx as usize;
        memory[t..t + 32].fill(0xab);
        memory[rx as usize] = 0xbb;
        q.write_headers_r620(&mut memory, dma).unwrap();
        for i in 0..ptes {
            assert_eq!(address(&memory, i as usize * 8), dma + i * 4096);
        }
        assert!(memory[ptes as usize * 8..t].iter().all(|&x| x == 0));
        assert_eq!(memory[rx as usize], 0xbb);
        assert_eq!(
            core::array::from_fn(|i| word(&memory, t + 4 * i)),
            [2, (rx - tx) as u32, 4096, count, 4096, 0, 0, 0]
        );
        let mut args = [0x55; 208];
        q.write_rm_args_r620(&mut args, dma).unwrap();
        assert_eq!(
            (address(&args, 24), address(&args, 32), address(&args, 40)),
            (dma, tx, rx)
        );
        assert_eq!(word(&args, 68), ptes as u32);
        assert_eq!(&args[200..], &[0x55; 8]);
        let mut short = vec![0x93; t + 4095];
        assert!(q.write_headers_r620(&mut short, dma).is_err());
        assert!(q.write_headers_r620(&mut memory, dma + 1).is_err());
        assert!(short.iter().all(|&x| x == 0x93));
    }
}

#[test]
fn status_override_clamps_before_rounding_with_dword_wrap() {
    let legacy = Queues::new(0x40000);
    assert_eq!(
        (legacy.command_count, legacy.message_count, legacy.ptes),
        (63, 63, 129)
    );
    for (kib, bytes) in [
        (0, 65536),
        (64, 65536),
        (65, 69632),
        (68, 69632),
        (69, 73728),
        (0x003f_fffc, 0xffff_f000),
        (0x003f_fffd, 0),
        (0x0040_0000, 65536),
        (u32::MAX, 0),
    ] {
        let q = Queues::r620(R620QueueConfig {
            enlarged: false,
            status_kib: Some(kib),
            encrypted: true,
        });
        assert_eq!(q.msgq_bytes, bytes);
        assert_eq!(q.message_count, (bytes.saturating_sub(4096) / 4096) as u32);
        assert_eq!(q.command_count, 63);
        let mut args = [0; 200];
        q.write_rm_args_r620(&mut args, 0x1000).unwrap();
        assert_eq!(word(&args, 16), 1);
        assert_eq!(word(&args, 48), 40);
    }
}

#[derive(Default)]
struct Port(Vec<u32>);
impl QueuePort for Port {
    fn peer(&self) -> u32 {
        panic!("RX admission must not sample the producer")
    }
    fn publish(&mut self, v: u32) {
        self.0.push(v)
    }
}

fn header(words: [u32; 5]) -> [u8; 32] {
    let mut h = [0x85; 32];
    for (b, w) in h.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        b.copy_from_slice(&w.to_le_bytes());
    }
    h
}

#[test]
fn invalid_rx_snapshots_retry_without_publishing_or_advancing() {
    use ConnectError::*;
    let mut port = Port::default();
    let mut c = RxConnection::default();
    for (size, step, tx, want) in [
        (0, 15, false, SmallElement),
        (15, 16, false, ShortQueue),
        (32, 16, false, MissingCommand),
    ] {
        assert_eq!(
            c.connect(size, step, tx, Some(|| panic!("early read")), &mut port),
            Err(want)
        );
    }
    assert_eq!(
        c.connect(
            65536,
            4096,
            true,
            None::<fn() -> Option<[u8; 32]>>,
            &mut port
        ),
        Err(MissingBacking)
    );
    assert!(!c.bound());
    assert_eq!(
        c.connect(65536, 4096, true, Some(|| None), &mut port),
        Err(Copy)
    );
    assert!(c.bound());
    for (fields, want) in [
        ([0, 0, 0, 0, 31], EarlyOffset),
        ([0, 0, 0, 0, 61441], LateOffset),
        ([0, 0, 0, 0, 32], QueueSize),
        ([0, 65536, 0, 0, 32], ElementSize),
        ([1, 65536, 4096, 0, 32], Version),
        ([2, 65536, 4096, 16, 33], Count),
    ] {
        assert_eq!(
            c.connect(65536, 4096, true, Some(|| Some(header(fields))), &mut port),
            Err(want)
        );
        assert!(!c.connected());
        assert!(port.0.is_empty());
    }
    let good = header([0xabcd0002, 65536, 4096, 15, 33]);
    assert_eq!(
        c.connect(65536, 4096, true, Some(|| Some(good)), &mut port),
        Ok(MessageRing {
            offset: 33,
            count: 15
        })
    );
    assert!(c.connected());
    assert_eq!(
        c.connect(0, 0, false, Some(|| panic!("already connected")), &mut port),
        Err(AlreadyConnected)
    );
    assert_eq!(port.0, [0]);
}
