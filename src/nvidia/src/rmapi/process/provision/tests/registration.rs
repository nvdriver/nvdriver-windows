extern crate std;

use super::*;
use crate::rmapi::process::{
    cleanup::{Dispatch, Event},
    registration::{Call, Error as RegisterError, PrepareError, Provider as Register},
};
use std::vec::Vec;

const HANDLE: u32 = 0xff00_0010;

impl Register for Setup {
    fn adapter_state(&self) -> (u8, u8) {
        Provider::state(self)
    }
    fn alias(&self) -> u32 {
        0xabcd
    }
    fn registration(&mut self, o: &Objects, extent: u64, call: Call<'_>) -> NvStatus {
        assert_eq!((o.markers, o.client_child), ([19, 88], 0));
        match call {
            Call::Auxiliary(b) => {
                assert_eq!((self.calls, extent, o.device_child), (5, 0x9000, 0));
                assert_eq!(
                    (word(b, 0), word(b, 4), word(b, 8)),
                    (101, 0xff02_0000, HANDLE)
                );
                b[32..40].copy_from_slice(&0x900du64.to_le_bytes());
            }
            Call::Map(b) => {
                assert_eq!((self.calls, extent, o.device_child), (6, 0x900d, HANDLE));
                assert_eq!((word(b, 0), word(b, 4), word(b, 8)), (101, 0, 0xabcd));
                assert_eq!((word(b, 24), word(b, 40)), (HANDLE, 0x900d));
            }
            Call::Diagnostic(Some(s)) => return s,
            _ => panic!("unexpected call in single-row setup"),
        }
        self.calls += 1;
        if self.fail == self.calls {
            NvStatus::NOT_SUPPORTED
        } else {
            NvStatus::OK
        }
    }
}
impl group::Provider for Setup {
    fn state(&self) -> (u8, u8) {
        Provider::state(self)
    }
    fn engine(&mut self, _: &Auxiliary, ordinal: u16) -> u32 {
        assert_eq!((ordinal, self.calls), (12, 7));
        0x1d
    }
    fn issue(&mut self, a: &Auxiliary, call: group::Call<'_>) -> NvStatus {
        assert_eq!(a.parent, 0xff0e_0003);
        match call {
            group::Call::Create {
                packet,
                context: ctx,
                ..
            } => {
                assert_eq!(ctx, &context(91));
                assert_eq!(
                    (word(packet, 0), word(packet, 4), word(packet, 8)),
                    (101, 0xff02_0000, a.parent)
                );
                self.calls += 1;
                if self.fail == 8 {
                    return NvStatus::NOT_SUPPORTED;
                }
            }
            group::Call::Control(control::Event::Request { parameters, .. }) => {
                assert_eq!(self.calls, 8);
                self.calls += 1;
                put(parameters, 0, 1234);
                if self.fail == 9 {
                    return NvStatus::NOT_SUPPORTED;
                }
            }
            _ => {}
        }
        NvStatus::OK
    }
}

#[test]
fn independent_setup_keeps_each_publication_through_later_failures() {
    for fail in [0, 6, 7, 8, 9] {
        let mut p = Setup {
            fail,
            ..Default::default()
        };
        p.rows[0] = Handles {
            client: 11,
            device: 12,
            subdevice: 0,
        };
        let mut o = Objects::default();
        o.initialize(&mut p, 1).unwrap();
        o.markers[1] = 37;
        let mut group = Auxiliary::default();
        let mut extent = 0x9000;
        let f = Fields {
            flags: 0x400,
            client: 13,
            group_index: 0x30000,
            ..Default::default()
        };
        let result = f.prepare_independent(
            Slot {
                node: 12,
                member: 2,
            },
            0xff02_0000,
            &mut o,
            &mut group,
            &mut extent,
            &mut p,
        );
        match fail {
            6 => assert!(matches!(
                result,
                Err(PrepareError::Registration(RegisterError::Allocate(_)))
            )),
            7 => assert!(matches!(
                result,
                Err(PrepareError::Registration(RegisterError::Map(_)))
            )),
            8 => assert!(matches!(result, Err(PrepareError::Group(_)))),
            _ => result.unwrap(),
        }
        assert_eq!(o.markers, [19, 88]);
        assert_eq!(extent, if fail == 6 { 0 } else { 0x900d });
        assert_eq!(o.device_child, if fail == 6 { 0 } else { HANDLE });
        assert_eq!(
            o.client_child,
            if matches!(fail, 6 | 7) { 0 } else { 0xabcd }
        );
        assert_eq!(
            group.parent,
            if matches!(fail, 0 | 9) {
                0xff0e_0003
            } else {
                0
            }
        );
        assert_eq!(
            group.group.output(),
            if matches!(fail, 0 | 9) { 1234 } else { 0 }
        );
    }
}

#[derive(Default)]
struct Owner {
    maps: usize,
    allocations: usize,
    fail_at: usize,
    rollback: Vec<(u32, u32, u32)>,
    retired: Vec<(u32, u32, u32)>,
    recover: bool,
}
impl Register for Owner {
    fn adapter_state(&self) -> (u8, u8) {
        (0, 0)
    }
    fn alias(&self) -> u32 {
        80 + self.maps as u32
    }
    fn registration(&mut self, o: &Objects, extent: u64, call: Call<'_>) -> NvStatus {
        match call {
            Call::Auxiliary(b) => {
                self.allocations += 1;
                assert_eq!(word(b, 40), 0x56);
                if self.recover && self.allocations == 2 {
                    assert_eq!((extent, word(b, 24), word(b, 32)), (0, 0, 0));
                }
                put(b, 24, 33);
                put(b, 32, 44);
                if self.recover && self.allocations == 1 {
                    return NvStatus::NOT_SUPPORTED;
                }
            }
            Call::Map(b) => {
                assert_eq!(
                    (o.device_child, o.client_child, word(b, 8)),
                    (HANDLE, 0, 80)
                );
                self.maps += 1;
                if self.maps == self.fail_at {
                    return NvStatus::NOT_SUPPORTED;
                }
            }
            Call::Free(b) => {
                self.rollback.push((word(b, 0), word(b, 4), word(b, 8)));
                return NvStatus::NOT_SUPPORTED;
            }
            Call::Diagnostic(Some(s)) if !self.recover => return s,
            Call::Diagnostic(_) => {}
        }
        NvStatus::OK
    }
}
impl selection::Policy for Owner {
    fn configured(&self) -> bool {
        true
    }
    fn suppress_child(&self) -> bool {
        true
    }
}
impl Dispatch for Owner {
    fn adapter(&self) -> Option<(u32, u8)> {
        None
    }
    fn observe(&mut self, _: &Objects, e: Event<'_>) {
        if let Event::Trace {
            id: 0x105,
            packet: b,
        } = e
        {
            self.retired.push((word(b, 0), word(b, 4), word(b, 8)));
        }
    }
    fn release(&mut self, _: &mut Objects, _: u32, _: u32, _: [u8; 40]) -> NvStatus {
        NvStatus::OK
    }
}
fn rows(n: usize) -> Objects {
    let mut o = Objects::default();
    o.set_counts(n, 0).unwrap();
    for (i, h) in o.rows.iter_mut().enumerate() {
        h.client = 100 + i as u32;
        h.device = 200 + i as u32
    }
    o
}
#[test]
fn failed_map_rolls_back_client_aliases_then_teardown_frees_device_children() {
    let mut o = rows(3);
    let mut p = Owner {
        fail_at: 3,
        ..Default::default()
    };
    let mut extent = 1000;
    assert!(matches!(
        o.register_channel(&mut p, &mut extent),
        Err(RegisterError::Map(_))
    ));
    assert_eq!(p.rollback, [(101, 101, 80), (100, 100, 80)]);
    assert_eq!((o.device_child, o.client_child, extent), (HANDLE, 0, 44));
    o.release_channel(&mut p, 0);
    assert_eq!(
        p.retired[..3],
        [(100, 200, HANDLE), (101, 201, HANDLE), (102, 202, HANDLE)]
    );
    assert_eq!(p.retired.len(), 9);
    assert_eq!(o.device_child, 0);
    o.release_channel(&mut p, 0);
    assert_eq!(p.retired.len(), 9);
}
#[test]
fn recovered_allocation_resets_both_inputs_and_publication_resamples_alias() {
    let mut o = rows(2);
    let mut p = Owner {
        recover: true,
        ..Default::default()
    };
    let mut extent = 1000;
    o.register_channel(&mut p, &mut extent).unwrap();
    assert_eq!((o.device_child, o.client_child, extent), (HANDLE, 82, 44));
    o.release_channel(&mut p, 0);
    assert_eq!(p.retired[..2], [(100, 100, 82), (101, 101, 82)]);
}
#[test]
fn zero_active_rows_still_call_first_auxiliary_and_skip_mapping() {
    let mut o = rows(0);
    let mut p = Owner::default();
    let mut extent = 1000;
    o.register_channel(&mut p, &mut extent).unwrap();
    assert_eq!(
        (p.allocations, p.maps, o.client_child, extent),
        (1, 0, 80, 44)
    );
    o.inherited = true;
    assert_eq!(
        o.register_channel(&mut p, &mut extent),
        Err(RegisterError::Inherited)
    );
    assert_eq!(p.allocations, 1);
}
