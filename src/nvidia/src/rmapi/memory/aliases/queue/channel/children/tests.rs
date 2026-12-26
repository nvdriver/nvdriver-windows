use super::super::{submission, userd, Auxiliary, Queue, Scratch};
use super::*;
use crate::{
    mmu::activation::Handles,
    rmapi::channel::list,
    rmapi::memory::aliases::buffer::{Buffer, Source},
    scheduler::geometry::Ordinary,
};
extern crate std;
use std::vec::Vec;

const ROOT: u32 = 0xff040000;
const SW: u32 = 0xff1fe010;
const CE: u32 = 0xff1fe034;
const SETUP: Setup = Setup {
    group_index: 0,
    indexed: false,
    cap43: true,
    copy_class: COPY,
};

#[derive(Default)]
struct Fixture {
    credits: Vec<(u64, u32)>,
    records: [[u8; 24]; 6],
    reject_record: Option<notify::Slot>,
    clears: Vec<(usize, u64)>,
    discarded: Vec<notify::Slot>,
    notifications: Vec<(u32, u32, Option<u32>)>,
    calls: Vec<u32>,
    fail: u32,
    reports: Vec<(u32, u32, Option<u32>)>,
    released: Vec<(u32, u32, bool)>,
    locks: Vec<(bool, bool)>,
    returned: Vec<u32>,
}
impl userd::Provider for Fixture {
    fn state(&self) -> (u8, u8) {
        (0, 0)
    }
    fn locked<R>(
        &mut self,
        _: &userd::Registration,
        _: &mut userd::Member<'_>,
        _: impl FnOnce(&mut Self, &mut userd::Member<'_>) -> R,
    ) -> Option<R> {
        panic!()
    }
    fn call(
        &mut self,
        _: &userd::Registration,
        _: Option<&userd::Member<'_>>,
        _: userd::Call<'_>,
    ) -> NvStatus {
        panic!()
    }
}
impl list::Directory for Fixture {
    fn resolve(&mut self, h: u32) -> Option<list::Identity> {
        assert_eq!(h, ROOT);
        (self.fail != list::COMMAND).then_some(list::Identity {
            channel: 71,
            namespace: 13,
        })
    }
    fn include_namespace(&self) -> bool {
        false
    }
    fn list_diagnostic(&mut self, _: u32, _: u32) {
        panic!()
    }
}
impl Services for Fixture {
    fn directory(&mut self, client: u32, device: u32) -> Option<&mut dyn list::Directory> {
        assert_eq!((client, device), (211, 221));
        Some(self)
    }
    type Block = Vec<u8>;
    fn allocate(&mut self, _: &Channel, k: Scratch) -> Option<Vec<u8>> {
        Some(std::vec![0;k.size()])
    }
    fn discard(&mut self, _: &Channel, _: Scratch, _: Vec<u8>) {}
    fn channel(&mut self, _: &Channel, op: ChannelCall<'_>) -> NvStatus {
        match op {
            ChannelCall::Create {
                packet, parameters, ..
            } => {
                self.calls.push(word(packet, 12));
                put(parameters, 0x8c, 123);
            }
            ChannelCall::Lookup { .. } => panic!("duplicate channel query"),
            ChannelCall::Control {
                packet, parameters, ..
            } => {
                let command = word(packet, 8);
                self.calls.push(command);
                match command {
                    GET_CLASS_ENGINE_ID => {
                        let h = word(parameters, 0);
                        assert_eq!(word(packet, 4), ROOT);
                        put(parameters, 4, if h == SW { 0 } else { COPY });
                        if self.fail == h {
                            return NvStatus::NOT_SUPPORTED;
                        }
                    }
                    GET_WORK_SUBMIT_TOKEN => {
                        assert_eq!(parameters, &[0; 4]);
                        put(parameters, 0, 41);
                        if self.fail == command {
                            return NvStatus::NOT_SUPPORTED;
                        }
                    }
                    0xa06c0101 => {
                        assert_eq!(self.credits, [(0x120040, u32::MAX)]);
                        assert_eq!((word(packet, 4), &parameters[..]), (119, &[1, 0, 0][..]));
                        if self.fail == command {
                            return NvStatus::NOT_SUPPORTED;
                        }
                    }
                    0xa06c0103 => assert_eq!(parameters, &4000u64.to_le_bytes()),
                    _ => panic!(),
                }
            }
            ChannelCall::CpuMap(packet) => {
                self.calls.push(0);
                packet[32..40].copy_from_slice(&0x20000u64.to_le_bytes());
            }
            ChannelCall::Diagnostic
            | ChannelCall::ControlReport { .. }
            | ChannelCall::ControlDiagnostic { .. } => {}
            ChannelCall::Report {
                category,
                reason,
                argument,
            } => self.reports.push((category, reason, argument)),
            _ => panic!(),
        }
        NvStatus::OK
    }
}
impl Provider for Fixture {
    fn reserve_record(&mut self, _: &Channel) -> Option<NonZeroU64> {
        NonZeroU64::new(u64::from(*self.calls.last().unwrap()))
    }
    fn discard_record(&mut self, c: &Channel, key: NonZeroU64, v: Record) {
        assert_eq!(key.get(), u64::from(v.class));
        assert!(if v.class == COPY {
            c.children().copy()
        } else {
            c.children().software()
        }
        .is_none());
        self.returned.push(v.handle);
    }
    fn update<R>(&mut self, r: &mut Children, f: impl FnOnce(&mut Children) -> R) -> R {
        let value = f(r);
        self.locks
            .push((r.software().is_some(), r.copy().is_some()));
        value
    }
    fn child(&mut self, c: &Channel, op: Call<'_>) -> NvStatus {
        match op {
            Call::Create {
                packet,
                context,
                parameters,
            } => {
                assert_eq!(word(packet, 4), ROOT);
                assert_eq!(word(context, 8), 51);
                self.calls.push(word(packet, 12));
                match word(packet, 8) {
                    SW => assert!(parameters.is_none()),
                    CE => assert_eq!(parameters.unwrap(), &[1, 0, 0, 0, 13, 0, 0, 0]),
                    _ => panic!(),
                }
            }
            Call::Free { packet, object } => {
                assert_eq!((word(packet, 4), object), (ROOT, 51));
                let r = c.children();
                self.released
                    .push((word(packet, 8), r.published(), r.copy().is_some()));
            }
            Call::Report { .. } => {}
        }
        NvStatus::OK
    }
}
fn prepared() -> (Channel, Config) {
    let sizing = Ordinary {
        active: true,
        role: 0x1d,
        descriptor_flags: 0x1020e,
        preferred_flags: 0x1020e,
        channel_flags: 0x1826,
        slots: 96,
        requested: 0,
        buffer: 0x6000,
        held: 0x4000,
        cap45: true,
        extra_reserve: false,
    };
    let geometry = sizing.geometry().unwrap();
    let q = Queue {
        buffer: Buffer {
            ring_cpu: 0x100000,
            ring_gpu: 0x400000,
            cpu: 0x120000,
            gpu: 0x420000,
            ..Default::default()
        },
        class: 0xca6f,
        slots: sizing.slots,
        rows: 4,
        logical: geometry.logical,
        geometry: Some(geometry),
        source: Source {
            channel: Handles {
                client: 211,
                device: 221,
                subdevice: 231,
            },
            dma: 241,
            handle: 0xff00000d,
            flags: sizing.channel_flags,
        },
        active: true,
        role: sizing.role,
        descriptor_flags: sizing.descriptor_flags,
        index: None,
    };
    let c = Channel::new(
        q,
        Auxiliary {
            parent: 119,
            ..Default::default()
        },
    );
    (
        c,
        Config {
            va_space: 22,
            engine: 13,
            descriptor: 0,
            member_mask: false,
            userd: false,
            adapter_client: 11,
            dma: 151,
            object: 51,
            kind: 4,
            version: 0x2500,
        },
    )
}

use super::super::{
    activation::{OpenError, Primary},
    Error as ClassError,
};
use crate::scheduler::indices::{Access, Bank, Operation, Table};

fn attempt(p: &mut Fixture) -> (Channel, Result<(), ClassError>) {
    let (mut c, cfg) = prepared();
    let result = c.reserve_and_activate(&mut Table::empty(), p, None, cfg);
    (c, result)
}

fn start(p: &mut Fixture) -> Channel {
    let (channel, result) = attempt(p);
    result.unwrap();
    assert_eq!((channel.id, channel.class_output), (71, 123));
    channel
}

#[test]
fn missing_device_resource_keeps_the_allocated_class_for_withdrawal() {
    let mut p = Fixture {
        fail: list::COMMAND,
        ..Default::default()
    };
    let (mut c, result) = attempt(&mut p);
    assert_eq!(result, Err(super::super::Error::Identity));
    assert_eq!((c.handle, c.class_output, c.id), (ROOT, 123, u32::MAX));
    assert_eq!(c.queue().index(), Some(0));
    assert_eq!(c.attach_children(&mut p, SETUP), Err(Error::Ownership));
    assert_eq!(p.calls, [0xca6f]);
}

#[test]
fn primary_children_precede_cpu_view_and_unlink_in_reverse() {
    let mut p = Fixture::default();
    let mut c = start(&mut p);
    c.bind_primary_views(&mut p, SETUP, None, false).unwrap();
    assert_eq!(
        p.calls,
        [
            0xca6f,
            SOFTWARE,
            GET_CLASS_ENGINE_ID,
            COPY,
            GET_CLASS_ENGINE_ID,
            GET_WORK_SUBMIT_TOKEN,
            0,
            0xa06c0103
        ]
    );
    let bindings = c.children().bindings().unwrap();
    assert_eq!(
        (bindings.software, bindings.copy, c.children().token()),
        (Some(0), Some(COPY), Some(41))
    );
    assert!(c.cpu_bound());
    c.withdraw_children(&mut p);
    c.withdraw_children(&mut p);
    assert_eq!(p.released, [(CE, 3, true), (SW, 1, false)]);
    assert_eq!(
        p.locks,
        [(true, false), (true, true), (true, false), (false, false)]
    );
    assert_eq!(p.returned, [CE, SW]);
    assert!(c.children().bindings().is_none());
}

#[test]
fn rejected_binding_and_rejected_token_own_different_records() {
    for fail in [CE, GET_WORK_SUBMIT_TOKEN] {
        let mut p = Fixture {
            fail,
            ..Default::default()
        };
        let mut c = start(&mut p);
        let error = c
            .bind_primary_views(&mut p, SETUP, None, false)
            .unwrap_err();
        if fail == CE {
            assert_eq!(error, Error::Binding);
            assert_eq!(p.released, [(CE, 1, false)]);
            assert_eq!(p.returned, [CE]);
        } else {
            assert_eq!(error, Error::Token);
            assert!(p.released.is_empty() && p.returned.is_empty());
        }
        assert!(c.children().token().is_none() && c.children().bindings().is_none());
        assert!(!c.cpu_bound());
        c.withdraw(&mut p, 0, false);
        assert_eq!(c.handle, ROOT);
        c.withdraw_children(&mut p);
        assert_eq!(p.returned, [CE, SW]);
        assert_eq!(c.children().published(), 0);
    }
}

#[test]
fn failed_group_enable_preserves_ownership_and_reports_the_channel() {
    use crate::scheduler::schedule::{Dispatch, Outcome};
    let mut p = Fixture {
        fail: 0xa06c0101,
        ..Default::default()
    };
    let mut c = start(&mut p);
    assert_eq!(c.request_schedule(&mut p, 0, false), None);
    c.bind_primary_views(&mut p, SETUP, None, false).unwrap();
    assert_eq!(c.request_schedule(&mut p, 0, false), None);
    let windows = windows();
    assert!(matches!(
        c.start_controller(&mut p, &windows, 0, false),
        Err(submission::Error::Window)
    ));
    assert!(p.credits.is_empty());
    let mut windows = windows;
    windows.initialize(&mut Mapping(0x600000)).unwrap();
    let expected = c.children().token_address().unwrap();
    let ctrl = c.start_controller(&mut p, &windows, 0, false).unwrap();
    assert!(ctrl.doorbell_mapped());
    assert_eq!(ctrl.state().token, expected);
    assert_eq!(ctrl.state().doorbell, 0x600090);
    assert_eq!(ctrl.state().pb_cpu, 0x120080);
    assert_eq!(ctrl.state().pb_gpu, 0x420080);
    assert_eq!(ctrl.state().threshold, 0x129f80);
    assert_eq!(ctrl.state().userd, 0x20000);
    assert_eq!(p.credits, [(0x120040, u32::MAX)]);
    let result = ctrl.outcome();
    assert!(matches!(
        c.start_controller(&mut p, &windows, 0, false),
        Err(submission::Error::Ownership)
    ));
    assert_eq!(p.credits.len(), 1);
    assert_eq!(
        result,
        Outcome {
            policy: None,
            enable: Some(Dispatch::Returned(NvStatus::NOT_SUPPORTED))
        }
    );
    assert_eq!(p.reports, [(0x3897115a, 0x2491000, Some(71))]);
    assert_eq!(p.calls.last(), Some(&0xa06c0101));
    assert!(!p.calls.contains(&0xa06f0103));
    assert!(c.cpu_bound() && c.children().published() == 3 && p.released.is_empty());
    c.withdraw_children(&mut p);
}

use super::super::notifications as notify;
impl notify::Provider for Fixture {
    fn reserve(&mut self, _: &notify::Owner, s: notify::Slot) -> Option<notify::Key> {
        assert_eq!(self.calls.last(), Some(&GET_WORK_SUBMIT_TOKEN));
        if self.reject_record == Some(s) {
            return None;
        }
        self.records[s as usize].fill(0xcc);
        NonZeroU64::new(s as u64 + 1)
    }
    fn record(&mut self, k: notify::Key) -> &mut [u8; 24] {
        &mut self.records[k.get() as usize - 1]
    }
    fn release(&mut self, o: &notify::Owner, s: notify::Slot, k: notify::Key) {
        assert!(self.released.is_empty());
        assert_eq!(o.get(s), Some(k));
        self.discarded.push(s);
    }
    fn clear_word(&mut self, _: &notify::Owner, i: usize, address: u64) {
        self.clears.push((i, address));
    }
    fn diagnostic(&mut self, _: &notify::Owner) {}
    fn report(&mut self, _: &notify::Owner, c: u32, r: u32, role: Option<u32>) {
        self.notifications.push((c, r, role));
    }
}

#[test]
fn notification_failure_retains_records_until_channel_withdrawal() {
    use crate::rmapi::memory::{
        aliases::{Adapter, Allocation, Sources},
        Policy,
    };
    use notify::Slot::*;
    let a = Adapter {
        client: 11,
        control: 41,
        kind: 1,
        policy: Policy {
            capabilities: 0,
            global_enabled: false,
            adapter_enabled: false,
        },
        capabilities_high: 0,
        flags_19ec: 0,
        flags_3b6c: 32,
        flags_c2c: 0x80,
        member_mapping: false,
        storage_mode: 0,
        sources: Sources {
            scheduler: Allocation::default(),
            padding: Allocation::default(),
            common: 0,
            optional: Allocation::default(),
        },
    };
    let b = notify::Layout {
        members: 2,
        cpu: [0x10000, 0x30000, 0, 0, 0, 0, 0, 0],
        size: 4096,
        flags_1a38: 0x100,
        secondary: 16,
        clear: 32,
        ordinary: 64,
        realtime: 128,
        offsets: [0, 0x100, 0x300, 0x2300, 0x2400],
    };
    for fail in [true, false] {
        let mut p = Fixture {
            reject_record: fail.then_some(Last),
            ..Default::default()
        };
        let mut c = start(&mut p);
        c.queue.descriptor_flags = 0;
        c.queue.buffer.views.padding[2] = 0x90000;
        let result = c.bind_views(&mut p, &a, &b, SETUP, None);
        if fail {
            assert_eq!(
                result,
                Err(Error::Notifications(notify::Failure::Allocation(Last)))
            );
            assert_eq!(p.notifications.last(), Some(&(0x38e5db6a, 0x3da0000, None)));
        } else {
            result.unwrap();
        }
        assert_eq!(c.cpu_bound(), !fail);
        assert_eq!(p.clears, [(0, 0x10020), (1, 0x30020)]);
        assert_eq!(p.notifications[0], (0x40e5db6a, 0x3571000, Some(0x1d)));
        assert_eq!(p.notifications[2], p.notifications[0]);
        let first = &p.records[First as usize];
        assert_eq!(&first[..8], &[255, 255, 255, 255, 1, 204, 204, 204]);
        assert_eq!(&first[8..16], &0x90100u64.to_le_bytes());
        assert_eq!(&first[16..], &0x10100u64.to_le_bytes());
        assert!(c.notification_records().occupied());
        c.withdraw_children(&mut p);
        assert!(p.released.is_empty());
        c.withdraw_views(&mut p);
        c.withdraw_views(&mut p);
        assert_eq!(
            p.discarded,
            &[Base, First, Second, Secondary, Clear, Last][..if fail { 5 } else { 6 }]
        );
        assert_eq!(p.released.len(), 2);
        let records = c.notification_records();
        assert!(!records.occupied());
        assert_eq!(
            (
                records.size,
                records.gpu,
                records.role_gpu,
                records.role_cpu
            ),
            (0, 0, 0, 0x10000)
        );
        assert_eq!(&records.inline[1][8..], &0x92400u64.to_le_bytes());
    }
}

use crate::{rmapi::memory::windows, scheduler::controller::Profile};
impl submission::Tracking for Fixture {
    fn store_credit(&mut self, address: u64, value: u32) {
        assert_eq!(self.calls.last(), Some(&0xa06c0103));
        self.credits.push((address, value));
    }
}
struct Mapping(u64);
impl windows::Services for Mapping {
    fn state(&self) -> (u8, u8) {
        (0, 0)
    }
    fn call(&mut self, _: &windows::Owner<'_>, op: windows::Call<'_>) -> NvStatus {
        match op {
            windows::Call::Allocate { .. } => {}
            windows::Call::Map(packet) => {
                packet[32..40].copy_from_slice(&self.0.to_le_bytes());
                self.0 = 0x900000;
            }
            _ => panic!(),
        }
        NvStatus::OK
    }
}
fn windows() -> windows::Owner<'static> {
    windows::Owner::new(windows::Config {
        profile: Profile {
            bits: 1 << 43,
            architecture: 0x1b0,
            ..Default::default()
        },
        clients: &[211],
        subdevices: &[231],
        architectures: &[0x1b0],
        object: 51,
        version: 0x2500,
    })
    .unwrap()
}

#[test]
fn absent_submission_mapping_preserves_credit_and_control_without_a_doorbell() {
    let mut w = windows();
    w.initialize(&mut Mapping(0)).unwrap();
    let mut p = Fixture::default();
    let mut c = start(&mut p);
    c.bind_primary_views(&mut p, SETUP, None, false).unwrap();
    let ctrl = c.start_controller(&mut p, &w, 0, false).unwrap();
    assert!(!ctrl.doorbell_mapped());
    assert_eq!(ctrl.state().doorbell, 0);
    assert!(ctrl.outcome().enable.unwrap().accepted());
    assert_eq!(ctrl.channel().children().token(), Some(41));
    c.withdraw_children(&mut p);
    assert!(matches!(
        c.start_controller(&mut p, &w, 0, false),
        Err(submission::Error::Ownership)
    ));
}

#[test]
fn exhaustion_never_issues_a_class_or_retries_a_partial_activation() {
    struct Raw;
    impl Access for Raw {
        fn change(&mut self, bank: Bank, op: Operation) -> Option<u32> {
            assert!(matches!((bank, op), (Bank::Channel, Operation::Reserve)));
            Some(u32::MAX)
        }
    }
    let (mut c, cfg) = prepared();
    let mut p = Fixture::default();
    assert_eq!(
        c.reserve_and_activate(&mut Raw, &mut p, None, cfg),
        Err(ClassError::Index)
    );
    assert_eq!(c.queue().requested_handle(), None);
    let mut indices = Table::empty();
    assert_eq!(
        c.reserve_and_activate(&mut indices, &mut p, None, cfg),
        Err(ClassError::Ownership)
    );
    assert_eq!(indices.words(Bank::Channel)[0], 0);
    assert!(p.calls.is_empty());
}

#[test]
fn primary_owns_one_index_through_lookup_views_and_controller_start() {
    for fail in [list::COMMAND, GET_WORK_SUBMIT_TOKEN, 0xa06c0101, 0] {
        let (mut c, class) = prepared();
        let mut p = Fixture {
            fail,
            ..Default::default()
        };
        let mut indices = Table::empty();
        let mut w = windows();
        w.initialize(&mut Mapping(0x600000)).unwrap();
        let setup = || Primary {
            class,
            children: SETUP,
            options: 0,
            real_time: false,
        };
        let result = c.open_primary(&mut indices, &mut p, None, &w, setup());
        match fail {
            list::COMMAND => assert!(matches!(
                result,
                Err(OpenError::Class(ClassError::Identity))
            )),
            GET_WORK_SUBMIT_TOKEN => assert!(matches!(result, Err(OpenError::Views(Error::Token)))),
            _ => {
                let ctrl = result.unwrap();
                assert_eq!(ctrl.outcome().enable.unwrap().accepted(), fail == 0);
                assert_eq!(
                    ctrl.state().token,
                    ctrl.channel().children().token_address().unwrap()
                );
                assert!(ctrl.doorbell_mapped());
                assert!(!ctrl.pending());
            }
        }
        assert_eq!(c.handle, ROOT);
        assert_eq!(c.queue().index(), Some(0));
        assert_eq!(p.credits.len(), usize::from(matches!(fail, 0xa06c0101 | 0)));
        let calls = p.calls.len();
        assert!(matches!(
            c.open_primary(&mut indices, &mut p, None, &w, setup()),
            Err(OpenError::Class(ClassError::Ownership))
        ));
        assert_eq!(p.calls.len(), calls);
        assert_eq!(indices.words(Bank::Channel)[0], 1);
    }
}
