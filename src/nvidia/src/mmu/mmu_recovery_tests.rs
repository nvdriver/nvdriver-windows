extern crate std;
use super::super::{
    engine_cache::EngineCache,
    engine_discovery::Topology,
    fault_channels::{Aperture, Channels, FaultMask, Instance},
    fault_decode::{AddressPolicy, OorArchitecture, Parsed},
    fault_ring::Packet,
    gr_fault::{Context, History, Runtime},
};
use super::*;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    vec::Vec,
};
mod original_engines {
    include!("engine_cache_vectors.rs");
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Enter,
    Select(u8),
    Gr(u32),
    RestoreGr,
    Engine(usize, u32),
    Forbidden(u64),
    Bit6,
    Reset,
    Unhandled(u64),
    Lookup(u32, NvStatus),
    Leave,
}
struct Lease(Rc<Cell<u32>>);
impl Lease {
    fn new(count: &Rc<Cell<u32>>) -> Self {
        count.set(count.get() + 1);
        Self(Rc::clone(count))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}
#[derive(Clone, Default)]
struct Log {
    events: Rc<RefCell<Vec<Event>>>,
    fail: Rc<Cell<Option<Phase>>>,
    access: Rc<Cell<u32>>,
    gr: Rc<Cell<u32>>,
    reset_clear: Rc<Cell<u64>>,
    bit6_status: Rc<Cell<u32>>,
    select_executed: Rc<Cell<u32>>,
    restore_executed: Rc<Cell<u32>>,
    unavailable_known: Rc<Cell<Option<u32>>>,
}
impl Log {
    fn event(&self, phase: Phase, event: Event) -> Result<(), NvStatus> {
        self.events.borrow_mut().push(event);
        if self.fail.get() == Some(phase) {
            Err(NvStatus(0x55))
        } else {
            Ok(())
        }
    }
}
impl<T> Backend<T, usize> for Log {
    type Access = Lease;
    type Gr = Lease;
    fn enter_access(&mut self, _: GpuId) -> Result<Lease, AttemptFailure<Lease>> {
        let lease = Lease::new(&self.access);
        match self.event(Phase::Access, Event::Enter) {
            Ok(()) => Ok(lease),
            Err(status) => Err(AttemptFailure {
                status,
                retained: Some(lease),
                executed: self.unavailable_known.get().map(NvStatus),
            }),
        }
    }
    fn leave_access(&mut self, _: &mut Lease) -> Result<(), NvStatus> {
        self.event(Phase::RestoreAccess, Event::Leave)
    }
    fn select_gr(
        &mut self,
        _: &mut Lease,
        index: u8,
    ) -> Result<Selected<Lease>, AttemptFailure<Lease>> {
        let lease = Lease::new(&self.gr);
        match self.event(Phase::SelectGr, Event::Select(index)) {
            Ok(()) => Ok(Selected {
                owner: lease,
                status: NvStatus(self.select_executed.get()),
            }),
            Err(status) => Err(AttemptFailure {
                status,
                retained: Some(lease),
                executed: self.unavailable_known.get().map(NvStatus),
            }),
        }
    }
    fn restore_gr(&mut self, _: &mut Lease, _: &mut Lease) -> Result<NvStatus, ControlFailure> {
        self.event(Phase::RestoreGr, Event::RestoreGr)
            .map_err(|unavailable| ControlFailure {
                unavailable,
                executed: self.unavailable_known.get().map(NvStatus),
            })?;
        Ok(NvStatus(self.restore_executed.get()))
    }
    fn gr_operation(
        &mut self,
        _: &mut Lease,
        _: &mut Lease,
        _: &mut T,
        operation: u32,
    ) -> Result<(), NvStatus> {
        self.event(Phase::GrOperation, Event::Gr(operation))
    }
    fn engine_operation(
        &mut self,
        _: &mut Lease,
        engine: &mut usize,
        _: &mut T,
        operation: u32,
    ) -> Result<(), NvStatus> {
        self.event(Phase::EngineOperation, Event::Engine(*engine, operation))
    }
    fn channel_bit6(&mut self, _: &mut Lease, _: &mut T) -> Result<NvStatus, NvStatus> {
        self.event(Phase::ChannelBit6, Event::Bit6)?;
        Ok(NvStatus(self.bit6_status.get()))
    }
    fn remaining_engine_reset(
        &mut self,
        _: &mut Lease,
        remaining: &mut u64,
    ) -> Result<(), NvStatus> {
        self.event(Phase::RemainingReset, Event::Reset)?;
        *remaining &= !self.reset_clear.get();
        Ok(())
    }
    fn report_engine_lookup(
        &mut self,
        _: &mut Lease,
        descriptor: u32,
        status: NvStatus,
    ) -> Result<(), NvStatus> {
        self.events
            .borrow_mut()
            .push(Event::Lookup(descriptor, status));
        Ok(())
    }
    fn report_forbidden(&mut self, _: &mut Lease, bits: u64) -> Result<(), NvStatus> {
        self.event(Phase::ForbiddenBits, Event::Forbidden(bits))
    }
    fn report_unhandled(&mut self, _: &mut Lease, bits: u64) -> Result<(), NvStatus> {
        self.event(Phase::Unhandled, Event::Unhandled(bits))
    }
}
fn cache() -> EngineCache<4> {
    let mut masks = [0; 16];
    masks[0] = (1 << 2) | (1 << 3) | (1 << 4);
    masks[1] = 1 << 3;
    let mut cache = EngineCache::new(GpuId(7)).unwrap();
    cache
        .construct(
            cache.owner(),
            &Topology {
                pbdma_count: 2,
                fault_id_base: 0x20,
                runlist_masks: masks,
                device_words: *original_engines::VECTORS[0].0,
                skip_unknown_devices: false,
            },
        )
        .unwrap();
    cache
}
type ChannelRuntime = Runtime<usize, usize>;
type TestExecution<'a, 'c> = Execution<'a, 'c, Log, ChannelRuntime, usize, 4>;
fn with_execution(
    fault_bits: u64,
    mode: Mode,
    engines: &[u32],
    run: impl FnOnce(&mut TestExecution<'_, '_>, &Log),
) {
    let gpu = GpuId(7);
    let cache = cache();
    let view = cache.published(cache.owner()).unwrap();
    let runlist = engine_discovery::translate(view.records(), Selector::Index(0), Column::RUNLIST)
        .unwrap()
        .value;
    let mut channels = Channels::<ChannelRuntime, 1>::new(gpu).unwrap();
    let runtime = Runtime {
        channel: 11,
        gr: Some(Context::new(gpu, 22, History::default())),
    };
    assert!(channels
        .insert(
            Instance {
                address: 0x12345000,
                aperture: Aperture::Coherent,
                gfid: 0
            },
            runlist,
            runtime
        )
        .is_ok());
    let fault = Parsed::decode(
        &Packet([0x12345200, 0, 0, 0, 1, 2, 7, 0x80000000]),
        AddressPolicy::new(OorArchitecture::X86_64, 48, 1 << 49).unwrap(),
        RuntimeVariant::PfMonolithic,
    )
    .unwrap();
    let mut recovery = channels
        .prepare(
            fault,
            &view,
            FaultMask::from_rc_hal(gpu, 7, fault_bits).unwrap(),
            RuntimeVariant::PfMonolithic,
        )
        .unwrap();
    recovery.record_gr_context().unwrap();
    let log = Log::default();
    let mut list = Engines::new(gpu);
    for (i, &descriptor) in engines.iter().enumerate() {
        list.push(descriptor, i).unwrap();
    }
    let mut execution = Execution::new(recovery, log.clone(), list, &view, mode);
    run(&mut execution, &log);
}
#[test]
fn selected_sequence_preserves_original_double_gr_and_list_operations() {
    with_execution(
        1 << 53,
        Mode::MmuFault,
        &[0xd334df00, 0xd334df00],
        |e, log| {
            let report = e.run(RuntimeVariant::PfMonolithic).unwrap();
            assert_eq!(report.operation, 0x81);
            assert_eq!(report.processed, (1 << 51) | (1 << 53) | (1 << 6));
            assert_eq!(
                *log.events.borrow(),
                [
                    Event::Enter,
                    Event::Select(0),
                    Event::Gr(0x81),
                    Event::RestoreGr,
                    Event::Select(2),
                    Event::Gr(0x81),
                    Event::RestoreGr,
                    Event::Engine(0, 0x81),
                    Event::Engine(1, 0x81),
                    Event::Bit6,
                    Event::Leave
                ]
            );
            assert_eq!((log.access.get(), log.gr.get()), (0, 0));
            assert_eq!(e.progress().phase, Phase::Issued);
            assert_eq!(e.run(RuntimeVariant::PfMonolithic), Err(Error::Busy));
        },
    );
}
#[test]
fn partial_failures_retain_control_and_channel_ownership_until_explicit_restore() {
    for phase in [
        Phase::Access,
        Phase::SelectGr,
        Phase::GrOperation,
        Phase::RestoreGr,
        Phase::EngineOperation,
        Phase::ChannelBit6,
        Phase::RemainingReset,
        Phase::RestoreAccess,
    ] {
        with_execution(0, Mode::Alternate, &[0xd334df00], |e, log| {
            log.fail.set(Some(phase));
            assert_eq!(
                e.run(RuntimeVariant::PfMonolithic),
                Err(Error::Backend(NvStatus(0x55)))
            );
            assert_eq!(e.progress().failed_at, Some(phase));
            assert!(e.has_access());
            assert_eq!(log.access.get(), 1);
            if matches!(
                phase,
                Phase::SelectGr | Phase::GrOperation | Phase::RestoreGr
            ) {
                assert!(e.has_selected_gr());
                assert_eq!(log.gr.get(), 1);
            }
            assert_eq!(e.run(RuntimeVariant::PfMonolithic), Err(Error::Busy));
            log.fail.set(None);
            e.restore_after_failure().unwrap();
            assert_eq!((log.access.get(), log.gr.get()), (0, 0));
            assert_eq!(e.progress().phase, Phase::Failed);
        });
    }
}
#[test]
fn unknown_engine_and_unhandled_bits_cannot_be_acknowledged_as_reset_success() {
    with_execution(0, Mode::MmuFault, &[0x12345678], |e, log| {
        let issued = e.run(RuntimeVariant::PfMonolithic).unwrap();
        assert_eq!(issued.unhandled, 0);
        assert_eq!(e.engine_lookup_status(0), Some(NvStatus(0x57)));
        assert!(log
            .events
            .borrow()
            .contains(&Event::Lookup(0x12345678, NvStatus(0x57))));
        assert!(!e.has_access());
    });
    with_execution(1 << 10, Mode::MmuFault, &[], |e, log| {
        let issued = e.run(RuntimeVariant::PfMonolithic).unwrap();
        assert_eq!(issued.unhandled, 1 << 10);
        assert!(!e.has_access());
        assert_eq!(e.progress().unhandled, 1 << 10);
        assert!(log.events.borrow().contains(&Event::Unhandled(1 << 10)));
    });
}
#[path = "mmu_rc_sequence_vectors.rs"]
mod original;
#[test]
fn original_full_mmu_issue_sequence_events_and_masks_match() {
    for &(
        control_error,
        requested,
        alternate,
        descriptors,
        len,
        clear,
        processed,
        remaining,
        unhandled,
        events,
    ) in original::VECTORS
    {
        with_execution(
            requested,
            if alternate {
                Mode::Alternate
            } else {
                Mode::MmuFault
            },
            &descriptors[..len],
            |e, log| {
                log.reset_clear.set(clear);
                if control_error {
                    log.select_executed.set(0x40);
                    log.restore_executed.set(0x55);
                }
                let result = e.run(RuntimeVariant::PfMonolithic);
                let report = result.unwrap();
                assert_eq!(report.processed, processed);
                assert_eq!(report.remaining, remaining);
                assert_eq!(report.unhandled, unhandled);
                assert_eq!(e.progress().processed, processed);
                assert_eq!(e.progress().remaining, remaining);
                assert_eq!(e.progress().unhandled, unhandled);
                let actual = log
                    .events
                    .borrow()
                    .iter()
                    .map(|event| match *event {
                        Event::Enter => (0, 0),
                        Event::Select(i) => (1, u64::from(i)),
                        Event::Gr(op) => (2, u64::from(op)),
                        Event::RestoreGr => (3, 0),
                        Event::Engine(i, op) => (4, ((i as u64) << 32) | u64::from(op)),
                        Event::Forbidden(bits) => (5, bits),
                        Event::Bit6 => (6, 0),
                        Event::Reset => (7, 0),
                        Event::Unhandled(bits) => (8, bits),
                        Event::Leave => (9, 0),
                        Event::Lookup(descriptor, status) => {
                            (10, (u64::from(descriptor) << 32) | u64::from(status.0))
                        }
                    })
                    .collect::<Vec<_>>();
                assert_eq!(actual, events);
            },
        );
    }
}
#[test]
fn failed_restoration_keeps_tokens_and_unsupported_context_issues_no_operations() {
    with_execution(0, Mode::MmuFault, &[], |e, log| {
        log.fail.set(Some(Phase::RestoreGr));
        assert_eq!(
            e.run(RuntimeVariant::PfMonolithic),
            Err(Error::Backend(NvStatus(0x55)))
        );
        assert_eq!(
            e.restore_after_failure(),
            Err(Error::Backend(NvStatus(0x55)))
        );
        assert_eq!((log.access.get(), log.gr.get()), (1, 1));
        log.fail.set(None);
        e.restore_after_failure().unwrap();
        assert_eq!((log.access.get(), log.gr.get()), (0, 0));
    });
    for route in 0..3 {
        with_execution(0, Mode::MmuFault, &[], |e, log| {
            let (variant, expected) = match route {
                0 => (RuntimeVariant::Vf, Error::Unsupported),
                1 => {
                    e.engines.gpu = GpuId(8);
                    (RuntimeVariant::PfMonolithic, Error::Gpu)
                }
                _ => {
                    e.channel.fail(NvStatus(0x40));
                    (RuntimeVariant::PfMonolithic, Error::Busy)
                }
            };
            assert_eq!(e.run(variant), Err(expected));
            assert!(log.events.borrow().is_empty());
        });
    }
}
#[test]
fn failed_forbidden_or_unhandled_diagnostic_retains_access_for_cleanup() {
    for (bits, phase) in [(0x38, Phase::ForbiddenBits), (1 << 10, Phase::Unhandled)] {
        with_execution(bits, Mode::MmuFault, &[], |e, log| {
            log.fail.set(Some(phase));
            assert_eq!(
                e.run(RuntimeVariant::PfMonolithic),
                Err(Error::Backend(NvStatus(0x55)))
            );
            assert!(e.has_access());
            assert_eq!(e.progress().failed_at, Some(phase));
            log.fail.set(None);
            e.restore_after_failure().unwrap();
            assert!(!e.has_access());
        });
    }
}
#[test]
fn actual_bit6_error_is_recorded_and_original_processing_continues() {
    with_execution(0, Mode::MmuFault, &[], |e, log| {
        log.bit6_status.set(0x40);
        let issued = e.run(RuntimeVariant::PfMonolithic).unwrap();
        assert_eq!(issued.unhandled, 0);
        assert_eq!(issued.remaining & (1 << 6), 0);
        assert_eq!(e.progress().bit6_status, Some(NvStatus(0x40)));
        assert_eq!(e.progress().phase, Phase::Issued);
        assert_eq!(log.access.get(), 0);
    });
}
#[test]
fn executed_select_restore_statuses_continue_only_with_owned_usable_context() {
    with_execution(0, Mode::MmuFault, &[], |e, log| {
        log.select_executed.set(0x40);
        log.restore_executed.set(0x55);
        let issued = e.run(RuntimeVariant::PfMonolithic).unwrap();
        assert_eq!(issued.unhandled, 0);
        assert_eq!(e.progress().select_status[0], Some(NvStatus(0x40)));
        assert_eq!(e.progress().restore_status[0], Some(NvStatus(0x55)));
        assert_eq!(e.progress().phase, Phase::Issued);
        assert_eq!((log.access.get(), log.gr.get()), (0, 0));
    });
}
#[test]
fn known_executed_error_without_usable_scope_remains_unavailable_and_retained() {
    with_execution(0, Mode::MmuFault, &[], |e, log| {
        log.fail.set(Some(Phase::SelectGr));
        log.unavailable_known.set(Some(0x40));
        assert_eq!(
            e.run(RuntimeVariant::PfMonolithic),
            Err(Error::Backend(NvStatus(0x55)))
        );
        assert_eq!(e.progress().select_status[0], Some(NvStatus(0x40)));
        assert!(e.has_selected_gr());
        assert_eq!((log.access.get(), log.gr.get()), (1, 1));
        assert!(!log.events.borrow().contains(&Event::Gr(0x81)));
        log.fail.set(None);
        e.restore_after_failure().unwrap();
        assert_eq!(e.progress().select_status[0], Some(NvStatus(0x40)));
        assert_eq!(e.progress().cleanup_restore_status, Some(NvStatus::OK));
        assert_eq!((log.access.get(), log.gr.get()), (0, 0));
    });
}
