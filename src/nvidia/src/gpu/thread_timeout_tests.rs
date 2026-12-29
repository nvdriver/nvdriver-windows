extern crate std;
use super::*;
use std::{vec, vec::Vec};
struct Os {
    now: u64,
    calls: Vec<&'static str>,
    fail: Option<&'static str>,
    schedule_status: NvStatus,
}
impl Os {
    fn new(now: u64) -> Self {
        Self {
            now,
            calls: Vec::new(),
            fail: None,
            schedule_status: NvStatus::OK,
        }
    }
    fn call(&mut self, name: &'static str) -> Result<(), NvStatus> {
        self.calls.push(name);
        if self.fail == Some(name) {
            Err(NvStatus::NOT_SUPPORTED)
        } else {
            Ok(())
        }
    }
}
impl Services for Os {
    fn monotonic_ns(&mut self) -> Result<u64, NvStatus> {
        self.call("time")?;
        Ok(self.now)
    }
    fn delay_us(&mut self, us: u32) -> Result<(), NvStatus> {
        assert_eq!(us, 100);
        self.call("delay")
    }
    fn print_node(&mut self, _: &Node) -> Result<(), NvStatus> {
        self.call("node_info")
    }
    fn log_configured_timeout(&mut self, _: u64) -> Result<(), NvStatus> {
        self.call("config_log")
    }
    fn assert_timeout(&mut self) -> Result<(), NvStatus> {
        self.call("assert")
    }
    fn schedule_cpu(&mut self) -> Result<NvStatus, NvStatus> {
        self.call("schedule")?;
        Ok(self.schedule_status)
    }
    fn log_yield(&mut self) -> Result<(), NvStatus> {
        self.call("yield_log")
    }
}
fn database(flags: u32) -> Database {
    Database {
        setup_flags: ENABLED | TIMEOUT_ENABLED,
        timeout_flags: flags,
        compute_ms: 2,
        non_compute_ms: 1,
        compute_gpu_mask: 0,
    }
}
fn gpu() -> Gpu {
    Gpu {
        id: GpuId(1),
        instance: 0,
        attached_915: true,
        reset_918: 0,
    }
}
mod vectors {
    include!("thread_timeout_vectors.rs");
}
#[test]
fn unchanged_original_c_node_init_and_check() {
    assert_eq!(vectors::INIT.len() + vectors::CHECK.len(), 512);
    for &[mode, flags, over, entered, status, after_enter, non, compute, next] in vectors::INIT {
        let mut n = Node {
            flags: flags as u32,
            override_ms: over,
            enter_ns: entered,
            ..Node::default()
        };
        let mut os = Os::new(1000);
        assert_eq!(
            n.initialize(&mut os, &database(mode as u32)),
            Ok(NvStatus(status as u32))
        );
        assert_eq!(
            (n.enter_ns, n.non_compute, n.compute, n.next_yield_ns),
            (after_enter, non, compute, next)
        );
    }
    for &[mode, setup, remaining, mask, attached, present, status, elapsed, flags, entered, non, compute, next] in
        vectors::CHECK
    {
        let mut n = Node {
            flags: NODE_TIMEOUT_INITIALIZED,
            enter_ns: 1000,
            non_compute: remaining,
            compute: remaining,
            ..Node::default()
        };
        let mut db = database(mode as u32);
        db.setup_flags = setup as u32;
        db.compute_gpu_mask = mask as u32;
        let mut g = gpu();
        g.attached_915 = attached != 0;
        let mut os = Os::new(5_000_000);
        let mut actual_elapsed = 0;
        assert_eq!(
            n.check(
                &mut os,
                &db,
                if present != 0 { Some(g) } else { None },
                Some(&mut actual_elapsed)
            ),
            Ok(NvStatus(status as u32))
        );
        assert_eq!(
            (
                actual_elapsed,
                n.flags as u64,
                n.enter_ns,
                n.non_compute,
                n.compute,
                n.next_yield_ns
            ),
            (elapsed, flags, entered, non, compute, next)
        );
    }
}
#[test]
fn lookup_availability_and_executed_errors_remain_distinct() {
    let mut os = Os::new(1000);
    let db = database(OS_TIMER);
    let mut elapsed = 99;
    assert_eq!(
        check_current(&mut os, &db, Some(gpu()), Some(&mut elapsed), || Err(
            NvStatus::NOT_SUPPORTED
        )),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(elapsed, 0);
    assert_eq!(
        check_current(&mut os, &db, Some(gpu()), None, || Ok(Lookup::Finished(
            NvStatus(0x57)
        ))),
        Ok(NvStatus(0x57))
    );
    let mut disabled = database(0);
    disabled.setup_flags = 0;
    assert_eq!(
        check_current(&mut os, &disabled, Some(gpu()), None, || panic!(
            "disabled lookup executed"
        )),
        Ok(INVALID_STATE)
    );
    assert!(os.calls.is_empty());
}
#[test]
fn entry_time_and_compute_deadline_survive_non_compute_checks_and_reset() {
    let mut os = Os::new(1000);
    let db = database(OS_DELAY);
    let mut n = Node::default();
    assert_eq!(
        reset_current(&mut os, &db, || Ok(Lookup::Found(&mut n))),
        Ok(NvStatus::OK)
    );
    assert_eq!((n.non_compute, n.compute), (1000, 2000));
    assert_eq!(
        check_current(&mut os, &db, Some(gpu()), None, || Ok(Lookup::Found(
            &mut n
        ))),
        Ok(NvStatus::OK)
    );
    assert_eq!((n.non_compute, n.compute), (900, 2000));
    os.now = 10_000;
    assert_eq!(
        reset_current(&mut os, &db, || Ok(Lookup::Found(&mut n))),
        Ok(NvStatus::OK)
    );
    assert_eq!(n.enter_ns, 1000);
    assert_eq!((n.non_compute, n.compute), (1000, 2000));
}
#[test]
fn invalid_mode_retains_partial_init_without_publishing_initialized_flag() {
    let mut n = Node::default();
    let mut os = Os::new(1000);
    let db = database(0);
    assert_eq!(
        reset_current(&mut os, &db, || Ok(Lookup::Found(&mut n))),
        Ok(INVALID_STATE)
    );
    assert_eq!(n.flags & NODE_TIMEOUT_INITIALIZED, 0);
    assert_eq!((n.enter_ns, n.next_yield_ns), (1000, 2_000_001_000));
    assert_eq!((n.non_compute, n.compute), (0, 0));
}
#[test]
fn yield_lookup_and_schedule_policies_preserve_actual_failures() {
    let db = database(OS_TIMER);
    let mut os = Os::new(1000);
    let mut n = Node::default();
    assert_eq!(
        yield_current(&mut os, &db, false, || Ok(Lookup::Finished(NvStatus(0x57)))),
        Ok(())
    );
    assert!(os.calls.is_empty());
    os.schedule_status = NvStatus(0x40);
    assert_eq!(
        yield_current(&mut os, &db, false, || Ok(Lookup::Found(&mut n))),
        Ok(())
    );
    assert_eq!(os.calls, vec!["time", "schedule", "time"]);
    assert_eq!(n.next_yield_ns, 2_000_001_000);
    os.now = n.next_yield_ns;
    os.calls.clear();
    os.fail = Some("schedule");
    assert_eq!(
        yield_current(&mut os, &db, false, || Ok(Lookup::Found(&mut n))),
        Err(NvStatus::NOT_SUPPORTED)
    );
    assert_eq!(n.next_yield_ns, os.now);
}
#[test]
fn expired_reset_updates_deadlines_but_returns_original_timeout() {
    let mut db = database(OS_TIMER);
    db.setup_flags |= PRINT_INFO | RESET_ON_TIMEOUT | ASSERT_ON_TIMEOUT;
    let mut n = Node {
        flags: NODE_TIMEOUT_INITIALIZED,
        enter_ns: 10,
        non_compute: 100,
        compute: 200,
        ..Node::default()
    };
    let mut os = Os::new(1000);
    assert_eq!(n.check(&mut os, &db, Some(gpu()), None), Ok(EXPIRED));
    assert_eq!(n.enter_ns, 10);
    assert_eq!((n.non_compute, n.compute), (1_001_000, 2_001_000));
    assert_eq!(
        os.calls,
        vec![
            "time",
            "node_info",
            "config_log",
            "assert",
            "time",
            "time",
            "node_info"
        ]
    );
}
