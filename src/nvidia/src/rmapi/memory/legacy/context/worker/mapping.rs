//! 1405B4506 and 1405B4980. The child descriptor, processor view,
//! range reservation and secondary record have distinct lifetimes.
use super::{NvStatus, Policy, Progress, Request};
use core::num::NonZeroUsize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub address: u64,
    pub bytes: u64,
}

/// Completion fields of a secondary record owned by the backing memory.
/// The provider retains the GPU reference separately from its public ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    pub bytes: u64,
    pub base: u64,
    pub pid: u32,
    pub gpu: u32,
    pub range: Option<Range>,
}

/// The owner supplies descriptor, GPU and device references from the
/// current construction. Tokens identify its records, never Rust pointers.
pub enum Action<'a> {
    Peer(&'a mut bool),
    Remote {
        address: &'a mut u64,
    },
    Alternate {
        base: &'a mut u64,
        secondary: &'a mut u64,
    },
    Reserve {
        range: &'a mut Range,
        flags: u32,
    },
    ParentValue(&'a mut u64),
    SetChildValue(u64),
    Irql(&'a mut u8),
    View {
        address: u64,
        bytes: u32,
        flags: u32,
        base: &'a mut u64,
    },
    /// Create the owner's empty record with its auxiliary storage,
    /// initialize the size and mark it active before obtaining the PID.
    Create {
        bytes: u64,
        token: &'a mut Option<NonZeroUsize>,
    },
    ProcessId(&'a mut u64),
    Publish(NonZeroUsize, Record),
    /// First record in owner traversal order with key equal to state.base.
    Find(&'a mut Option<NonZeroUsize>),
    UnmapAlternate,
    UnmapView,
    Retire(NonZeroUsize),
    Free {
        range: Range,
        flags: u32,
    },
}

const RANGE_FLAGS: u32 = 0x220;

#[inline(never)]
pub(super) fn acquire(
    p: &mut Progress,
    policy: &Policy,
    bytes: u64,
    call: &mut impl FnMut(&Progress, Request<'_>) -> NvStatus,
) -> NvStatus {
    p.state.allocation = bytes;
    let mut peer = false;
    let st = call(p, Request::Map(Action::Peer(&mut peer)));
    if st != NvStatus::OK {
        return st;
    }
    let remote = if peer && policy.f80 && (!policy.flag_5475 || policy.flag_547f) {
        let mut address = p.state.mask;
        let st = call(
            p,
            Request::Map(Action::Remote {
                address: &mut address,
            }),
        );
        p.state.mask = address;
        st
    } else {
        NvStatus::OK
    };
    // The remote status governs only the aperture subtraction. Local
    // processing or record creation supplies the subsequent status.
    if policy.f80 && !policy.flag_5475 {
        if remote == NvStatus::OK {
            p.state.mask = p.state.mask.wrapping_sub(policy.aperture);
        }
    } else {
        let status = if policy.a57 {
            let mut base = p.state.base;
            let mut secondary = p.state.secondary;
            let st = call(
                p,
                Request::Map(Action::Alternate {
                    base: &mut base,
                    secondary: &mut secondary,
                }),
            );
            p.state.base = base;
            p.state.secondary = secondary;
            st
        } else {
            local(p, policy, bytes, call)
        };
        if status != NvStatus::OK {
            return status;
        }
    }
    register(p, bytes, call)
}

#[inline(never)]
fn local(
    p: &mut Progress,
    policy: &Policy,
    bytes: u64,
    call: &mut impl FnMut(&Progress, Request<'_>) -> NvStatus,
) -> NvStatus {
    let mut range = Range {
        address: p.state.mask,
        bytes,
    };
    let st = call(
        p,
        Request::Map(Action::Reserve {
            range: &mut range,
            flags: RANGE_FLAGS,
        }),
    );
    if st != NvStatus::OK {
        call(p, Request::Diagnostic(0x44a));
        p.state.allocation = 0;
        return st;
    }
    p.state.allocation = range.bytes;
    p.state.mask = range.address;
    let mut value = 0;
    let st = call(p, Request::Map(Action::ParentValue(&mut value)));
    if st != NvStatus::OK {
        return st;
    }
    let st = call(p, Request::Map(Action::SetChildValue(value)));
    if st != NvStatus::OK {
        return st;
    }
    if policy.aperture == 0 && !policy.allow_zero_aperture {
        call(p, Request::Diagnostic(0xe39));
    }
    let mut irql = 0;
    let st = call(p, Request::Map(Action::Irql(&mut irql)));
    if st != NvStatus::OK {
        return st;
    }
    if irql != 0 {
        call(p, Request::Diagnostic(0x110));
        return NvStatus(0xffff);
    }
    p.state.base = 0;
    let mut base = 0;
    let status = call(
        p,
        Request::Map(Action::View {
            address: range.address.wrapping_add(policy.aperture),
            bytes: bytes as u32,
            flags: 8,
            base: &mut base,
        }),
    );
    p.state.base = base;
    if status == NvStatus::OK {
        status
    } else {
        NvStatus(0xffff)
    }
}

#[inline(never)]
fn register(
    p: &Progress,
    bytes: u64,
    call: &mut impl FnMut(&Progress, Request<'_>) -> NvStatus,
) -> NvStatus {
    let Some(gpu) = p.gpu else {
        return NvStatus(0x36);
    };
    let mut record = None;
    let st = call(
        p,
        Request::Map(Action::Create {
            bytes,
            token: &mut record,
        }),
    );
    // 140402070 never publishes on failure. Do not follow a null
    // record even though the outer stock caller dereferences it.
    let Some(token) = record else {
        return if st == NvStatus::OK {
            NvStatus(0x1f)
        } else {
            st
        };
    };
    let mut pid = 0;
    let st = call(p, Request::Map(Action::ProcessId(&mut pid)));
    if st != NvStatus::OK {
        call(p, Request::Map(Action::Retire(token)));
        return st;
    }
    let range = (p.state.mask != 0 && p.state.allocation != 0).then_some(Range {
        address: p.state.mask,
        bytes: p.state.allocation,
    });
    let record = Record {
        bytes,
        base: p.state.base,
        pid: pid as u32,
        gpu,
        range,
    };
    let status = call(p, Request::Map(Action::Publish(token, record)));
    if status != NvStatus::OK {
        call(p, Request::Map(Action::Retire(token)));
    }
    status
}

#[inline(never)]
pub(super) fn release(
    p: &mut Progress,
    policy: &Policy,
    call: &mut impl FnMut(&Progress, Request<'_>) -> NvStatus,
) {
    if p.state.base == 0 {
        return;
    }
    let mut record = None;
    call(p, Request::Map(Action::Find(&mut record)));
    if let Some(token) = record {
        let method = if policy.a57 {
            Action::UnmapAlternate
        } else {
            Action::UnmapView
        };
        call(p, Request::Map(method));
        call(p, Request::Map(Action::Retire(token)));
        if !policy.f80 && !policy.f81 && p.state.allocation != 0 {
            let range = Range {
                address: p.state.mask,
                bytes: p.state.allocation,
            };
            call(
                p,
                Request::Map(Action::Free {
                    range,
                    flags: RANGE_FLAGS,
                }),
            );
            p.state.mask = u64::MAX;
            p.state.allocation = 0;
        }
    }
    p.state.base = 0;
}

#[cfg(test)]
mod tests {
    use super::super::super::State;
    use super::*;

    fn object() -> Progress {
        let mut p = Progress::new(State {
            mask: u64::MAX,
            kind: 2,
            descriptor: 11,
            limit: 4095,
            ..State::default()
        });
        p.gpu = Some(0x100);
        p
    }

    #[test]
    fn remote_failure_can_still_register_the_returned_range() {
        let mut p = object();
        let policy = Policy {
            f80: true,
            aperture: 0x10,
            ..Policy::default()
        };
        for status in [NvStatus(0x51), NvStatus::OK] {
            let mut completed = None;
            let st = acquire(&mut p, &policy, 4096, &mut |_, op| {
                match op {
                    Request::Map(Action::Peer(peer)) => *peer = true,
                    Request::Map(Action::Remote { address }) => {
                        *address = 0x3000;
                        return status;
                    }
                    Request::Map(Action::Create { token, .. }) => *token = NonZeroUsize::new(77),
                    Request::Map(Action::ProcessId(pid)) => *pid = 0x1_0000_002a,
                    Request::Map(Action::Publish(t, r)) => {
                        assert_eq!(t.get(), 77);
                        completed = Some(r);
                    }
                    _ => panic!(),
                }
                NvStatus::OK
            });
            assert_eq!(st, NvStatus::OK);
            let address = if status == NvStatus::OK {
                0x2ff0
            } else {
                0x3000
            };
            assert_eq!(
                completed,
                Some(Record {
                    gpu: 0x100,
                    bytes: 4096,
                    pid: 42,
                    base: 0,
                    range: Some(Range {
                        address,
                        bytes: 4096
                    })
                })
            );
        }
    }

    #[test]
    fn only_a_found_record_permits_range_retirement() {
        for found in [true, false] {
            let mut p = object();
            p.state.base = 7;
            p.state.secondary = 9;
            p.state.mask = 1234;
            p.state.allocation = 4096;
            let mut order = 0;
            super::super::finish(&mut p, &Policy::default(), |s, op| {
                assert_eq!(s.state.descriptor, 11);
                order = order * 10
                    + match op {
                        Request::Map(Action::Find(token)) => {
                            if found {
                                *token = NonZeroUsize::new(3);
                            }
                            1
                        }
                        Request::Map(Action::UnmapView) => 2,
                        Request::Map(Action::Retire(t)) => {
                            assert_eq!(t.get(), 3);
                            3
                        }
                        Request::Map(Action::Free {
                            range,
                            flags: 0x220,
                        }) => {
                            assert_eq!(
                                range,
                                Range {
                                    address: 1234,
                                    bytes: 4096
                                }
                            );
                            4
                        }
                        Request::Release => {
                            assert_eq!(s.state.base, 0);
                            5
                        }
                        _ => panic!(),
                    };
                NvStatus(0x51)
            });
            assert_eq!(order, if found { 12345 } else { 15 });
            assert_eq!(
                (p.state.base, p.state.secondary, p.state.descriptor),
                (0, 9, 0)
            );
            assert_eq!(
                (p.state.mask, p.state.allocation),
                if found { (u64::MAX, 0) } else { (1234, 4096) }
            );
        }
    }

    #[test]
    fn failed_reservation_clears_length_and_keeps_previous_address() {
        let mut p = object();
        let mut seen = false;
        let status = acquire(&mut p, &Policy::default(), 4096, &mut |s, op| {
            assert_eq!(s.state.allocation, 4096);
            match op {
                Request::Map(Action::Peer(_)) => NvStatus::OK,
                Request::Map(Action::Reserve {
                    range,
                    flags: 0x220,
                }) => {
                    range.bytes = 8192;
                    range.address = 42;
                    NvStatus(0x51)
                }
                Request::Diagnostic(0x44a) => {
                    seen = true;
                    NvStatus(0x11)
                }
                _ => panic!(),
            }
        });
        assert!(seen);
        assert_eq!(status, NvStatus(0x51));
        assert_eq!((p.state.mask, p.state.allocation), (u64::MAX, 0));
    }
}
