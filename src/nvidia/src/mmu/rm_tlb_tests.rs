extern crate std;
use super::*;
use std::vec::Vec;
mod original {
    include!("rm_tlb_vectors.rs");
}
#[derive(Default)]
struct Time {
    now: u64,
    step: u64,
    reset: bool,
    attached: bool,
    reset918: u16,
    reset926: bool,
}
impl crate::gpu::timeout::Io for Time {
    fn monotonic_ns(&mut self) -> Result<u64, NvStatus> {
        let now = self.now;
        self.now += self.step;
        Ok(now)
    }
    fn tick_resolution_ns(&mut self) -> Result<u64, NvStatus> {
        Ok(1)
    }
    fn gpu_state(
        &mut self,
        gpu: crate::gpu::timeout::GpuId,
    ) -> Result<crate::gpu::timeout::GpuState, NvStatus> {
        assert_eq!(gpu, crate::gpu::timeout::GpuId(3));
        Ok(crate::gpu::timeout::GpuState {
            attached_915: self.attached,
            reset_917: self.reset,
            reset_918: self.reset918,
            reset_926: self.reset926,
            emulation_90e: false,
            timer_present: false,
        })
    }
    fn timer_candidates(
        &mut self,
        _: crate::gpu::timeout::GpuId,
    ) -> Result<crate::gpu::timeout::TimerCandidates, NvStatus> {
        panic!("OS-clock binding requested GPU timer")
    }
    fn gpu_time_ns(&mut self, _: crate::gpu::timeout::GpuId) -> Result<u64, NvStatus> {
        panic!("unexpected GPU time")
    }
    fn gpu_delay_ns(&mut self, _: crate::gpu::timeout::GpuId, _: u64) -> Result<(), NvStatus> {
        panic!("unexpected GPU delay")
    }
    fn os_delay_us(&mut self, _: u32) -> Result<(), NvStatus> {
        panic!("unexpected OS delay")
    }
    fn yield_cpu(
        &mut self,
        _: Option<crate::gpu::timeout::GpuId>,
        _: bool,
    ) -> Result<(), NvStatus> {
        panic!("bypassed yield")
    }
    fn thread_timeout(
        &mut self,
        _: Option<crate::gpu::timeout::GpuId>,
    ) -> Result<NvStatus, NvStatus> {
        panic!("bypassed thread timeout")
    }
    fn journal_timeout(
        &mut self,
        _: Option<crate::gpu::timeout::GpuId>,
        _: u32,
    ) -> Result<(), NvStatus> {
        panic!("bypassed journal")
    }
    fn log_gpu_deadline(&mut self, _: u64, _: u64) -> Result<(), NvStatus> {
        panic!("unexpected GPU log")
    }
}
fn session() -> crate::gpu::timeout::Session {
    use crate::gpu::timeout::{self, Data, GpuId, Session};
    Session::new(
        Data {
            default_us: 1,
            default_flags: timeout::OS_TIMER
                | timeout::BYPASS_THREAD_STATE
                | timeout::BYPASS_JOURNAL
                | timeout::BYPASS_CPU_YIELD,
            gpu: Some(GpuId(3)),
        },
        core::num::NonZeroU32::new(4).unwrap(),
    )
}

struct Registers {
    statuses: Vec<u32>,
    reads: usize,
    writes: Vec<(u32, u32)>,
}
impl RegisterIo for Registers {
    fn read32(&mut self, _: u32) -> Result<u32, NvStatus> {
        let v = self.statuses[self.reads.min(self.statuses.len() - 1)];
        self.reads += 1;
        Ok(v)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.writes.push((offset, value));
        Ok(())
    }
}
#[derive(Default)]
struct Services {
    resets: u32,
    failure: bool,
    blocked: bool,
}
impl FlushServices for Services {
    fn reset_current_thread_timeout(&mut self) -> Result<NvStatus, NvStatus> {
        self.resets += 1;
        if self.failure {
            Err(NvStatus(0x40))
        } else {
            Ok(NvStatus(0x40))
        }
    }
    fn blocked_91e(&mut self, _: GpuId) -> Result<bool, NvStatus> {
        Ok(self.blocked)
    }
}
#[test]
fn original_leaf_reads_status_and_noncompletion_skips_match() {
    for row in original::VECTORS {
        let complete = match row.kind {
            0 => 0x10000,
            1 => 0x8000,
            _ => 0,
        };
        let busy = if row.kind == 2 { 3 } else { 0 };
        let states = match row.trail {
            0 => std::vec![complete],
            1 | 2 => std::vec![busy, complete],
            3 => std::vec![busy, busy, complete],
            _ => std::vec![busy, busy],
        };
        let mut r = Registers {
            statuses: states,
            reads: 0,
            writes: Vec::new(),
        };
        let mut t = Time {
            attached: row.attached,
            reset: row.reset == 1,
            reset918: if row.reset == 2 { 0x100 } else { 0 },
            reset926: row.reset == 4,
            step: if row.trail == 2 || row.trail == 4 {
                2000
            } else {
                0
            },
            ..Time::default()
        };
        let mut session = session();
        if row.trail == 3 {
            session = Session::new(
                timeout::Data {
                    default_us: 1,
                    default_flags: timeout::BYPASS_CPU_YIELD
                        | timeout::BYPASS_JOURNAL
                        | timeout::BYPASS_THREAD_STATE,
                    gpu: Some(GpuId(3)),
                },
                core::num::NonZeroU32::new(8).unwrap(),
            );
        }
        session.begin(&mut t).unwrap();
        let mut op = Invalidate::coherent_root(GpuId(3), 0x100000).unwrap();
        op.remaining = 8;
        op.phase = match row.kind {
            0 => Phase::Space,
            1 => Phase::Ack,
            _ => Phase::FlushStart,
        };
        let mut svc = Services::default();
        if row.kind == 2 {
            let start = op.poll(&mut r, &mut t, &mut session, &mut svc).unwrap();
            if row.reset != 0 || !row.attached {
                assert_eq!(start, Poll::Skipped);
                assert_eq!(r.reads, 0);
                continue;
            }
        }
        let mut outcome = 0;
        for _ in 0..10 {
            match op.poll(&mut r, &mut t, &mut session, &mut svc) {
                Err(Error::Executed(s)) => {
                    outcome = s.0;
                    break;
                }
                Ok(Poll::Skipped) => break,
                Ok(_) => {
                    if (row.kind == 0 && op.phase == Phase::Ack)
                        || (row.kind == 1 && op.phase == Phase::FlushStart)
                        || (row.kind == 2 && op.phase == Phase::FlushStart)
                    {
                        break;
                    }
                }
                Err(e) => panic!("unexpected {e:?}"),
            }
        }
        assert_eq!(
            outcome, row.status,
            "kind{} trail{} reset{} attached{}",
            row.kind, row.trail, row.reset, row.attached
        );
        // Native FB timeout emits two diagnostic rereads; state machine retains the
        // error for the diagnostic owner instead of claiming those callbacks ran.
        let expected_reads = if row.kind == 2 && row.trail == 4 {
            row.reads - 2
        } else {
            row.reads
        };
        assert_eq!(r.reads as u32, expected_reads);
        let _native_checks = row.checks;
    }
}
#[test]
fn actual_target_high_command_pair_flushes_and_unavailable_reset() {
    let mut r = Registers {
        statuses: std::vec![0x10000, 0x8000, 0, 0],
        reads: 0,
        writes: Vec::new(),
    };
    let mut t = Time {
        attached: true,
        ..Time::default()
    };
    let mut s = session();
    let mut svc = Services::default();
    let mut op = Invalidate::coherent_root(GpuId(3), 0x123456789000).unwrap();
    op.begin(&mut t, &mut s).unwrap();
    for _ in 0..10 {
        if op.poll(&mut r, &mut t, &mut s, &mut svc).unwrap() == Poll::Complete {
            break;
        }
    }
    assert_eq!(op.phase(), Phase::Complete);
    assert_eq!(svc.resets, 2);
    assert_eq!(
        r.writes,
        std::vec![
            (0x100cb8, 0x34567890),
            (0x100cec, 0x12),
            (0x100cbc, 0x800000c1),
            (0x70000, 1),
            (0x70000, 1)
        ]
    );
    let mut op = Invalidate::coherent_root(GpuId(3), 0).unwrap();
    op.phase = Phase::FlushStart;
    svc.failure = true;
    let before = r.writes.len();
    assert_eq!(
        op.poll(&mut r, &mut t, &mut s, &mut svc),
        Err(Error::Service(NvStatus(0x40)))
    );
    assert_eq!(r.writes.len(), before);
    assert_eq!(op.phase(), Phase::Failed);
    assert!(matches!(
        Invalidate::coherent_root(GpuId(3), 1),
        Err(Error::Address)
    ));
}

// Independent combined owner: the entire poll receives one mutable reference.
struct Combined {
    registers: Registers,
    timing: Time,
    services: Services,
    trace: Vec<&'static str>,
    yields: u32,
    thread_checks: u32,
}
impl RegisterIo for Combined {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.trace.push("read");
        self.registers.read32(offset)
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.trace.push("write");
        self.registers.write32(offset, value)
    }
}
impl timeout::Io for Combined {
    fn monotonic_ns(&mut self) -> Result<u64, NvStatus> {
        self.trace.push("monotonic_ns");
        self.timing.monotonic_ns()
    }
    fn tick_resolution_ns(&mut self) -> Result<u64, NvStatus> {
        self.trace.push("tick_resolution_ns");
        self.timing.tick_resolution_ns()
    }
    fn gpu_state(&mut self, gpu: timeout::GpuId) -> Result<timeout::GpuState, NvStatus> {
        self.trace.push("gpu_state");
        self.timing.gpu_state(gpu)
    }
    fn timer_candidates(
        &mut self,
        gpu: timeout::GpuId,
    ) -> Result<timeout::TimerCandidates, NvStatus> {
        self.trace.push("timer_candidates");
        self.timing.timer_candidates(gpu)
    }
    fn gpu_time_ns(&mut self, gpu: timeout::GpuId) -> Result<u64, NvStatus> {
        self.trace.push("gpu_time_ns");
        self.timing.gpu_time_ns(gpu)
    }
    fn gpu_delay_ns(&mut self, gpu: timeout::GpuId, duration: u64) -> Result<(), NvStatus> {
        self.trace.push("gpu_delay_ns");
        self.timing.gpu_delay_ns(gpu, duration)
    }
    fn os_delay_us(&mut self, duration: u32) -> Result<(), NvStatus> {
        self.trace.push("os_delay_us");
        self.timing.os_delay_us(duration)
    }
    fn yield_cpu(
        &mut self,
        gpu: Option<timeout::GpuId>,
        bypass_journal: bool,
    ) -> Result<(), NvStatus> {
        self.trace.push("yield_cpu");
        assert_eq!(gpu, Some(GpuId(3)));
        let _quiet = bypass_journal;
        self.yields += 1;
        Ok(())
    }
    fn thread_timeout(&mut self, gpu: Option<timeout::GpuId>) -> Result<NvStatus, NvStatus> {
        self.trace.push("thread_timeout");
        assert_eq!(gpu, Some(GpuId(3)));
        self.thread_checks += 1;
        Ok(NvStatus::OK)
    }
    fn journal_timeout(
        &mut self,
        gpu: Option<timeout::GpuId>,
        source_line: u32,
    ) -> Result<(), NvStatus> {
        self.trace.push("journal_timeout");
        assert_eq!(gpu, Some(GpuId(3)));
        assert!(matches!(source_line, 0xb2 | 0xdd | 0x2a3));
        Ok(())
    }
    fn log_gpu_deadline(&mut self, current: u64, deadline: u64) -> Result<(), NvStatus> {
        self.trace.push("log_gpu_deadline");
        self.timing.log_gpu_deadline(current, deadline)
    }
}
impl FlushServices for Combined {
    fn reset_current_thread_timeout(&mut self) -> Result<NvStatus, NvStatus> {
        self.trace.push("reset");
        self.services.reset_current_thread_timeout()
    }
    fn blocked_91e(&mut self, gpu: GpuId) -> Result<bool, NvStatus> {
        self.trace.push("blocked");
        self.services.blocked_91e(gpu)
    }
}
#[test]
fn combined_owner_preserves_reset_clock_trigger_order_and_failed_service_boundary() {
    let mut c = Combined {
        registers: Registers {
            statuses: std::vec![0x10000, 0x8000, 3, 0, 0],
            reads: 0,
            writes: Vec::new(),
        },
        timing: Time {
            attached: true,
            ..Time::default()
        },
        services: Services::default(),
        trace: Vec::new(),
        yields: 0,
        thread_checks: 0,
    };
    let mut session = session();
    let mut op = Invalidate::coherent_root(GpuId(3), 0x100000).unwrap();
    op.begin(&mut c, &mut session).unwrap();
    assert_eq!(
        c.trace,
        std::vec!["gpu_state", "tick_resolution_ns", "monotonic_ns"]
    );
    c.trace.clear();
    for _ in 0..12 {
        if op.poll_on(&mut c, &mut session).unwrap() == Poll::Complete {
            break;
        }
    }
    assert_eq!(op.phase(), Phase::Complete);
    assert_eq!(c.services.resets, 2);
    let start = c.trace.iter().position(|event| *event == "reset").unwrap();
    assert_eq!(
        &c.trace[start..start + 6],
        &[
            "reset",
            "tick_resolution_ns",
            "monotonic_ns",
            "write",
            "gpu_state",
            "blocked"
        ]
    );
    let mut op = Invalidate::coherent_root(GpuId(3), 0x100000).unwrap();
    op.phase = Phase::FlushStart;
    c.services.failure = true;
    c.trace.clear();
    let before = c.registers.writes.len();
    assert_eq!(
        op.poll_on(&mut c, &mut session),
        Err(Error::Service(NvStatus(0x40)))
    );
    assert_eq!(op.phase(), Phase::Failed);
    assert_eq!(c.registers.writes.len(), before);
    assert_eq!(c.trace, std::vec!["reset"]);
}

mod timeout_original {
    include!("rm_tlb_timeout_vectors.rs");
}
#[test]
fn native_root_policy_uses_local_deadline_and_paired_flushes_restore_default_thread_checks() {
    use timeout_original::{FLUSH_REQUEST, ROOT_REQUEST};
    assert_eq!(
        ROOT_REQUEST,
        (
            0,
            timeout::DEFAULT | timeout::BYPASS_THREAD_STATE | timeout::BYPASS_CPU_YIELD
        )
    );
    assert_eq!(FLUSH_REQUEST, (0, 0));
    let mut c = Combined {
        registers: Registers {
            statuses: std::vec![0, 0],
            reads: 0,
            writes: Vec::new(),
        },
        timing: Time {
            attached: true,
            step: 2000,
            ..Time::default()
        },
        services: Services::default(),
        trace: Vec::new(),
        yields: 0,
        thread_checks: 0,
    };
    let data = || timeout::Data {
        default_us: 1,
        default_flags: timeout::OS_TIMER,
        gpu: Some(GpuId(3)),
    };
    let mut session = Session::new(data(), core::num::NonZeroU32::new(8).unwrap());
    let mut op = Invalidate::coherent_root(GpuId(3), 0x100000).unwrap();
    op.begin(&mut c, &mut session).unwrap();
    // Default flags0 would consult the successful thread check and never reach
    // this elapsed local deadline. Original0x105 bypasses both thread and yield.
    assert_eq!(
        op.poll_on(&mut c, &mut session),
        Err(Error::Executed(timeout::EXPIRED))
    );
    assert_eq!(c.yields, 0);
    assert_eq!(c.thread_checks, 0);
    let mut token = timeout::Token::start(&mut c, &data(), ROOT_REQUEST.0, ROOT_REQUEST.1).unwrap();
    assert_eq!(token.flags(), 0x10d);
    assert_eq!(
        token.check(&mut c, &data(), 0xb2).unwrap(),
        timeout::EXPIRED
    );
    // Space and Ack share the one original040843 deadline: readiness of
    // Space does not restart it before Ack's later busy check.
    c.timing.now = 0;
    c.timing.step = 600;
    c.registers.statuses = std::vec![0, 0x10000, 0];
    c.registers.reads = 0;
    let mut shared = Invalidate::coherent_root(GpuId(3), 0x100000).unwrap();
    shared.begin(&mut c, &mut session).unwrap();
    assert_eq!(shared.poll_on(&mut c, &mut session), Ok(Poll::Pending));
    assert_eq!(shared.poll_on(&mut c, &mut session), Ok(Poll::Pending));
    assert_eq!(shared.phase(), Phase::Ack);
    assert_eq!(
        shared.poll_on(&mut c, &mut session),
        Err(Error::Executed(timeout::EXPIRED))
    );
    assert_eq!(c.yields, 0);
    assert_eq!(c.thread_checks, 0);
    c.timing.step = 2000;
    // Each actual FB flush invokes default(0,0), restoring ordinary thread
    // semantics. Even after its local deadline, successful thread policy wins.
    c.timing.now = 0;
    c.registers.statuses = std::vec![3, 0, 3, 0];
    c.registers.reads = 0;
    let mut op = Invalidate::coherent_root(GpuId(3), 0x100000).unwrap();
    op.phase = Phase::FlushStart;
    for _ in 0..8 {
        if op.poll_on(&mut c, &mut session).unwrap() == Poll::Complete {
            break;
        }
    }
    assert_eq!(op.phase(), Phase::Complete);
    assert_eq!(c.services.resets, 2);
    assert_eq!(c.yields, 2);
    assert_eq!(c.thread_checks, 2);
    let flush = timeout::Token::start(&mut c, &data(), FLUSH_REQUEST.0, FLUSH_REQUEST.1).unwrap();
    assert_eq!(flush.flags(), 0xa);
}
