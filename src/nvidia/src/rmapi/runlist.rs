//! RealTimeRunlist on the R620 software scheduler. The failure latch
//! belongs to the driver, even when a single physical member fails.
pub mod continuation;

use super::memory::control;
use crate::{scheduler::schedule::Dispatch, settings::Runlist};
use core::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use nv_win_abi::{wddm::UMDRIVERPRIVATE_SIZE_621, NvStatus};

const EXCLUDED: u32 = 0x0208_0000;

pub struct Policy {
    enabled: AtomicU8,
    limit: AtomicU32,
}

impl Policy {
    pub const fn new(settings: Runlist) -> Self {
        Self {
            enabled: AtomicU8::new(settings.enabled),
            limit: AtomicU32::new(settings.limit_ms),
        }
    }

    /// DriverEntry, before adapter initialization.
    pub fn initialize(&self, settings: Runlist) {
        self.limit.store(settings.limit_ms, Ordering::Release);
        self.enabled.store(settings.enabled, Ordering::Release);
    }

    pub fn enabled(&self) -> u8 {
        self.enabled.load(Ordering::Acquire)
    }
    pub fn limit_ms(&self) -> u32 {
        self.limit.load(Ordering::Acquire)
    }

    pub(super) fn publish(&self, out: &mut [u8]) {
        if out.len() == UMDRIVERPRIVATE_SIZE_621 {
            out[0xcdcc..0xcdd0].copy_from_slice(&u32::from(self.enabled()).to_le_bytes());
        }
    }
}

pub trait Setup {
    fn graphics_flags(&mut self) -> u32;
    fn adapter_flags(&self) -> u32;
    fn state(&self) -> (u8, u8);
    fn diagnostic(&mut self);
    fn control(&mut self, event: control::Event<'_>) -> NvStatus;
    fn report(&mut self, category: u32, reason: u32);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetupOutcome {
    pub accepted: usize,
    pub failure: Option<(usize, Dispatch)>,
}

fn handle(p: &mut impl Setup, rows: &[u32], i: usize) -> Option<u32> {
    let index = if rows.len() == 1 { 0 } else { i };
    let Some(&value) = rows.get(index) else {
        p.diagnostic();
        return None;
    };
    if value == 0 {
        p.diagnostic();
    }
    Some(value)
}

impl Policy {
    /// 1418A9F07, after the channel matrix is ready. Singleton arrays
    /// share a handle independently, without collapsing member count.
    /// Failure is diagnostic to the outer constructor.
    pub fn setup(
        &self,
        p: &mut impl Setup,
        members: usize,
        clients: &[u32],
        subdevices: &[u32],
    ) -> SetupOutcome {
        let mut result = SetupOutcome::default();
        for i in 0..members {
            if self.enabled() == 0
                || p.graphics_flags() & EXCLUDED != 0
                || p.adapter_flags() & 8 != 0
            {
                continue;
            }
            let target = handle(p, subdevices, i);
            let client = handle(p, clients, i);
            let response = if let (Some(client), Some(target)) = (client, target) {
                let mut payload = [0, 0, 0, 0, 2, 0, 0, 0];
                control::issue(p.state(), client, target, 0x2080_1115, &mut payload, |e| {
                    p.control(e)
                })
            } else {
                Dispatch::Blocked
            };
            if response.accepted() {
                result.accepted += 1;
            } else {
                p.report(0x38972b52, 0x1b780000);
                self.enabled.store(0, Ordering::Release);
                result.failure = Some((i, response));
            }
        }
        result
    }
}

pub trait Roles {
    fn ordinal(&mut self, role: u32) -> Option<u32>;
    fn graphics_flags(&mut self) -> u32;
    fn downgrade(&mut self, level: u32, category: u32, reason: u32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    RealTime,
    Role24,
}

impl Policy {
    /// 141903954..39F9. +235 holds grants, independent of the
    /// requested bits at private +18 and the channel's +48 flags.
    pub fn admit(
        &self,
        p: &mut impl Roles,
        ordinal: u32,
        class: u32,
        request: u32,
        grants: &mut u8,
    ) -> Result<(), Rejected> {
        if request & 8 != 0 {
            if p.ordinal(0x16) != Some(ordinal) || p.graphics_flags() & EXCLUDED != 0 {
                return Err(Rejected::RealTime);
            }
            if self.enabled() != 0 {
                *grants |= 1;
            } else {
                p.downgrade(3, 0x385f67b4, 0x11c0000);
            }
        }
        if request & 16 != 0 {
            if p.ordinal(0x24) != Some(ordinal) || class != 5 {
                return Err(Rejected::Role24);
            }
            *grants |= 2;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rmapi::RmServer;
    use control::Event;

    #[derive(Default)]
    struct Mock {
        blocked: bool,
        graphics: u32,
        requests: usize,
        lookups: usize,
        downgraded: bool,
        reports: usize,
    }
    impl Setup for Mock {
        fn state(&self) -> (u8, u8) {
            if self.blocked {
                (2, 1)
            } else {
                (0, 0)
            }
        }
        fn graphics_flags(&mut self) -> u32 {
            self.lookups += 1;
            self.graphics
        }
        fn adapter_flags(&self) -> u32 {
            0
        }
        fn diagnostic(&mut self) {
            panic!()
        }
        fn report(&mut self, c: u32, r: u32) {
            assert_eq!((c, r), (0x38972b52, 0x1b780000));
            self.reports += 1;
        }
        fn control(&mut self, e: Event<'_>) -> NvStatus {
            match e {
                Event::Request {
                    packet,
                    context,
                    parameters,
                } => {
                    assert_eq!(&packet[0..4], &11u32.to_le_bytes());
                    assert_eq!(&packet[4..8], &(51 + self.requests as u32).to_le_bytes());
                    assert_eq!(&packet[8..12], &0x2080_1115u32.to_le_bytes());
                    assert_eq!(&packet[28..], &0x56u32.to_le_bytes());
                    assert_eq!(&context[..8], &[2, 0, 0, 0, 1, 0, 0, 0]);
                    assert_eq!(parameters, [0, 0, 0, 0, 2, 0, 0, 0]);
                    self.requests += 1;
                    if self.requests == 2 {
                        return NvStatus::NOT_SUPPORTED;
                    }
                }
                Event::Diagnostic { status, level } => {
                    assert_eq!((status, level), (NvStatus::NOT_SUPPORTED, 4))
                }
                Event::Report { status, command } => {
                    assert_eq!((status, command), (NvStatus::NOT_SUPPORTED, 0x2080_1115))
                }
            }
            NvStatus::OK
        }
    }
    impl Roles for Mock {
        fn ordinal(&mut self, role: u32) -> Option<u32> {
            match role {
                0x16 => Some(2),
                0x24 => Some(4),
                _ => None,
            }
        }
        fn graphics_flags(&mut self) -> u32 {
            Setup::graphics_flags(self)
        }
        fn downgrade(&mut self, level: u32, c: u32, r: u32) {
            assert_eq!((level, c, r), (3, 0x385f67b4, 0x11c0000));
            self.downgraded = true;
        }
    }
    #[test]
    fn singleton_client_and_per_member_subdevice_share_the_effective_byte() {
        let p = Policy::new(Runlist {
            enabled: 0x80,
            limit_ms: 0,
        });
        let mut m = Mock::default();
        let rm = RmServer::new();
        let mut out = [0; UMDRIVERPRIVATE_SIZE_621];
        rm.write_private_with_runlist(None, 1, &p, &mut out)
            .unwrap();
        assert_eq!(&out[0xcdcc..0xcdd0], &[128, 0, 0, 0]);
        let observed = p.setup(&mut m, 3, &[11], &[51, 52, 53]);
        assert_eq!(observed.accepted, 1);
        assert_eq!(
            observed.failure,
            Some((1, Dispatch::Returned(NvStatus::NOT_SUPPORTED)))
        );
        assert_eq!(
            (p.enabled(), p.limit_ms(), m.requests, m.lookups, m.reports),
            (0, 0, 2, 2, 1)
        );
        rm.write_private_with_runlist(None, 1, &p, &mut out)
            .unwrap();
        assert_eq!(&out[0xcdcc..0xcdd0], &[0; 4]);
        let mut grant = 0x80;
        assert_eq!(p.admit(&mut m, 2, 5, 8, &mut grant), Ok(()));
        assert!(m.downgraded);
        assert_eq!(grant, 0x80);
    }
    #[test]
    fn excluded_descriptors_skip_commands_and_a_transition_has_no_rm_reply() {
        let p = Policy::new(Runlist {
            enabled: 1,
            limit_ms: 5,
        });
        let mut m = Mock {
            blocked: true,
            ..Mock::default()
        };
        let mut grant = 4;
        for flags in [1 << 19, 1 << 25] {
            m.graphics = flags;
            assert_eq!(p.setup(&mut m, 1, &[11], &[51]), SetupOutcome::default());
            assert_eq!(
                p.admit(&mut m, 2, 5, 8, &mut grant),
                Err(Rejected::RealTime)
            );
        }
        m.graphics = 0;
        assert_eq!(p.admit(&mut m, 2, 5, 24, &mut grant), Err(Rejected::Role24));
        assert_eq!(grant, 5);
        assert_eq!(p.admit(&mut m, 4, 5, 16, &mut grant), Ok(()));
        assert_eq!(grant, 7);
        assert_eq!(
            p.setup(&mut m, 1, &[11], &[51]).failure,
            Some((0, Dispatch::Blocked))
        );
        assert_eq!((p.enabled(), m.requests, m.reports), (0, 0, 1));
    }
}
