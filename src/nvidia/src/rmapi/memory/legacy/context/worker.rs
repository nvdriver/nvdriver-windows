//! 1405B42A0. Single-member context DMA construction after the memory
//! class conversion. Resource values are provider-owned opaque tokens.
use super::{NvStatus, State};
pub mod mapping;

#[derive(Clone, Copy, Debug)]
pub struct Backing {
    pub bytes: u64,
    pub inherited: Option<(u32, u32)>,
    pub handle: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Policy {
    pub a41: bool,
    pub a42: bool,
    pub a44: bool,
    pub f80: bool,
    pub f81: bool,
    pub flag_5475: bool,
    pub flag_547f: bool,
    pub a57: bool,
    pub aperture: u64,
    pub allow_zero_aperture: bool,
}

impl Policy {
    pub fn eligible(&self) -> bool {
        !(self.a41 || self.a42) || self.a44
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub state: State,
    pub explicit: bool,
    pub device: Option<u32>,
    pub gpu: Option<u32>,
}

impl Progress {
    pub fn new(state: State) -> Self {
        Self {
            state,
            explicit: state.selector != 0,
            device: None,
            gpu: None,
        }
    }
}

pub enum Request<'a> {
    Select(&'a mut u32),
    Device {
        gpu: u32,
        handle: &'a mut u32,
    },
    Policy {
        gpu: u32,
        policy: &'a mut Policy,
    },
    Diagnostic(u32),
    Ready(u32),
    Kind(&'a mut u32),
    Subrange {
        bytes: u64,
        descriptor: &'a mut u64,
    },
    System {
        bytes: u64,
        base: &'a mut u64,
        secondary: &'a mut u64,
    },
    Map(mapping::Action<'a>),
    UnmapSystem,
    Interface(&'a mut bool),
    Direct {
        memory: u32,
    },
    Packed(&'a [u8; 32]),
    Release,
    Unwind,
}

/// The internal calls report status through the outer worker. Failures
/// before child allocation bypass the child teardown sequence altogether.
#[inline(never)]
pub fn run(
    p: &mut Progress,
    memory: Backing,
    mut call: impl FnMut(&Progress, Request<'_>) -> NvStatus,
) -> NvStatus {
    let (gpu, device) = if p.explicit {
        let mut gpu = 0;
        let st = call(p, Request::Select(&mut gpu));
        if st != NvStatus::OK {
            return st;
        }
        let mut handle = 0;
        if call(
            p,
            Request::Device {
                gpu,
                handle: &mut handle,
            },
        ) != NvStatus::OK
        {
            return NvStatus(0x36);
        }
        (gpu, handle)
    } else {
        let Some(pair) = memory.inherited else {
            return NvStatus(0x36);
        };
        pair
    };
    p.device = Some(device);
    let mut policy = Policy::default();
    let status = call(
        p,
        Request::Policy {
            gpu,
            policy: &mut policy,
        },
    );
    if status != NvStatus::OK {
        return status;
    }
    if !policy.eligible() {
        call(p, Request::Diagnostic(0x209));
        return NvStatus(0x11);
    }
    if call(p, Request::Ready(gpu)) != NvStatus::OK {
        return NvStatus(0x11);
    }
    if p.state
        .offset
        .checked_add(p.state.limit)
        .is_none_or(|end| end >= memory.bytes)
    {
        return NvStatus(0x2e);
    }
    p.gpu = Some(gpu);
    let mut kind = 0;
    let status = call(p, Request::Kind(&mut kind));
    if status != NvStatus::OK {
        return status;
    }
    p.state.kind = kind;
    if kind == 4 {
        return NvStatus(0x58);
    }
    let status = child(p, memory.handle, &policy, &mut call);
    if status != NvStatus::OK {
        // A partial or null output still participates in release.
        call(p, Request::Release);
        p.state.descriptor = 0;
        if kind == 2 {
            mapping::release(p, &policy, &mut call);
        }
        call(p, Request::Unwind);
    }
    status
}

#[inline(never)]
fn child(
    p: &mut Progress,
    memory: u32,
    policy: &Policy,
    call: &mut impl FnMut(&Progress, Request<'_>) -> NvStatus,
) -> NvStatus {
    // The inclusive end already fit strictly below the backing size.
    let bytes = p.state.limit + 1;
    let mut descriptor = 0;
    let status = call(
        p,
        Request::Subrange {
            bytes,
            descriptor: &mut descriptor,
        },
    );
    p.state.descriptor = descriptor;
    if status != NvStatus::OK {
        return status;
    }
    let mut base = p.state.base;
    let mut secondary = p.state.secondary;
    if p.state.kind == 1 && p.state.attribute == 1 {
        let st = call(
            p,
            Request::System {
                bytes,
                base: &mut base,
                secondary: &mut secondary,
            },
        );
        p.state.base = base;
        p.state.secondary = secondary;
        if st != NvStatus::OK {
            return st;
        }
    }
    if p.state.kind == 2 && (p.state.flags & 0xf00000) == 0x100000 {
        let st = mapping::acquire(p, policy, bytes, call);
        if st != NvStatus::OK {
            return st;
        }
    }
    if !policy.f80 {
        return NvStatus::OK;
    }
    let mut present = false;
    let status = call(p, Request::Interface(&mut present));
    if status != NvStatus::OK {
        return status;
    }
    if !present || (policy.flag_5475 && !policy.flag_547f) {
        return NvStatus::OK;
    }
    if !policy.f81 {
        return call(p, Request::Direct { memory });
    }
    let mut b = [0u8; 32];
    b[4..8].copy_from_slice(&p.state.flags.to_le_bytes());
    b[8..12].copy_from_slice(&memory.to_le_bytes());
    b[16..24].copy_from_slice(&p.state.offset.to_le_bytes());
    b[24..32].copy_from_slice(&p.state.limit.to_le_bytes());
    call(p, Request::Packed(&b))
}

/// 1405B4D9B. Common final phase after the owner handles association,
/// adapter and remote teardown. Cleanup statuses do not replace the
/// remote result. Construction rollback has already released its child.
pub fn finish(
    p: &mut Progress,
    policy: &Policy,
    mut call: impl FnMut(&Progress, Request<'_>) -> NvStatus,
) {
    if p.state.kind == 1 && p.state.base != 0 {
        call(p, Request::UnmapSystem);
        p.state.base = 0;
        p.state.secondary = 0;
    }
    mapping::release(p, policy, &mut call);
    call(p, Request::Release);
    p.state.descriptor = 0;
}

#[cfg(test)]
mod tests {
    use super::*;
    const MEMORY: Backing = Backing {
        bytes: 8192,
        inherited: Some((0x100, 21)),
        handle: 31,
    };
    fn initial() -> Progress {
        Progress::new(State {
            offset: 4096,
            limit: 4095,
            flags: 1 << 29,
            mask: u64::MAX,
            ..State::default()
        })
    }
    #[test]
    fn reject_before_child_allocation() {
        for (offset, limit, status) in [(4096, 4096, 0x2e), (1, u64::MAX, 0x2e), (4096, 4095, 0x58)]
        {
            let mut p = initial();
            p.state.offset = offset;
            p.state.limit = limit;
            let actual = run(&mut p, MEMORY, |_, op| {
                match op {
                    Request::Policy { .. } | Request::Ready(0x100) => (),
                    Request::Kind(k) => *k = 4,
                    _ => panic!(),
                }
                NvStatus::OK
            });
            assert_eq!(actual, NvStatus(status));
            assert_eq!(p.device, Some(21));
            assert_eq!(p.gpu.is_some(), status == 0x58);
            assert_eq!(p.state.descriptor, 0);
        }
    }

    #[test]
    fn partial_child_and_forwarding_failures_preserve_cause_and_order() {
        for partial in [false, true] {
            let mut p = initial();
            let mut order = 0;
            let actual = run(&mut p, MEMORY, |s, op| {
                let stage = match op {
                    Request::Policy { policy, .. } => {
                        policy.f80 = true;
                        policy.f81 = true;
                        1
                    }
                    Request::Ready(0x100) => 2,
                    Request::Kind(k) => {
                        *k = 2;
                        3
                    }
                    Request::Subrange {
                        bytes: 4096,
                        descriptor,
                    } => {
                        *descriptor = 42;
                        4
                    }
                    Request::Interface(present) => {
                        *present = true;
                        5
                    }
                    Request::Packed(b) => {
                        assert_eq!(b[8..12], 31u32.to_le_bytes());
                        assert_eq!(b[24..], 4095u64.to_le_bytes());
                        6
                    }
                    Request::Release => {
                        assert_eq!(s.state.descriptor, 42);
                        7
                    }
                    Request::Unwind => {
                        assert_eq!(s.state.descriptor, 0);
                        9
                    }
                    _ => panic!(),
                };
                order = order * 10 + stage;
                match stage {
                    4 if partial => NvStatus(0x51),
                    6 => NvStatus(0x36),
                    7.. => NvStatus(0x56),
                    _ => NvStatus::OK,
                }
            });
            assert_eq!(actual, NvStatus(if partial { 0x51 } else { 0x36 }));
            assert_eq!(order, if partial { 123479 } else { 12345679 });
            assert_eq!(p.state.descriptor, 0);
        }
    }
}
