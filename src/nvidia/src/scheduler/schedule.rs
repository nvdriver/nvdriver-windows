//! 621.01 V10 scheduling controls at 141982310. These are RM requests,
//! independent of whether a provider handles them locally or via RPC.

use nv_win_abi::NvStatus;

#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub role: u32,
    pub id: u32,
    pub real_time: bool,
}

/// An adapter transition can prevent the RM request altogether.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dispatch {
    Blocked,
    Returned(NvStatus),
}

impl Dispatch {
    pub fn accepted(self) -> bool {
        self == Self::Returned(NvStatus::OK)
    }
}

/// No command, a blocked request and an RM rejection have different
/// meanings. None of these fields establishes hardware completion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub policy: Option<Dispatch>,
    pub enable: Option<Dispatch>,
}

pub trait Observer {
    fn diagnostic(&mut self);
    fn report(&mut self, category: u32, reason: u32, id: Option<u32>);
    fn request(&mut self, target: u32, command: u32, params: &mut [u8]) -> Dispatch;
}

/// Group control at 14197F760. Keep a missing group distinct from a
/// request that reached RM, even when the caller ignores both results.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupOutcome {
    NegativeIndex,
    Missing,
    Requested(Dispatch),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Group {
    pub handle: u32,
    pub index: i32,
}

impl Group {
    pub fn issue(self, value: u64, p: &mut dyn Observer) -> GroupOutcome {
        if self.index < 0 {
            GroupOutcome::NegativeIndex
        } else if self.handle == 0 {
            p.diagnostic();
            GroupOutcome::Missing
        } else {
            GroupOutcome::Requested(p.request(self.handle, 0xa06c0103, &mut value.to_le_bytes()))
        }
    }
}

impl Schedule {
    /// At 141982310 preserve both results even though the outer
    /// constructor ignores diagnostic control failures. The provider
    /// handles E341C0-level diagnostics before these reports.
    pub fn observe(&self, ctx: Context, p: &mut impl Observer) -> Outcome {
        if self.flags & 8 != 0 {
            if !ctx.real_time {
                p.diagnostic();
            }
            if ctx.role != 0x16 {
                p.diagnostic();
            }
        }
        let mut policy = None;
        let enable = self.issue(|target, command, params| {
            let result = p.request(target, command, params);
            let grouped = self.group != 0;
            if matches!(command, 0xa06c_0107 | 0xa06f_0109) {
                policy = Some(result);
                if !result.accepted() {
                    p.report(
                        0x3897115a,
                        if grouped { 0x2080000 } else { 0x2110000 },
                        None,
                    );
                }
            } else if !result.accepted() {
                let categories: &[u32] = if grouped {
                    &[0x3897115a]
                } else {
                    p.diagnostic();
                    &[0x4097115a, 0x3897115a]
                };
                for &category in categories {
                    if self.flags & 2 != 0 && ctx.id == u32::MAX && ctx.role != 2 {
                        p.diagnostic();
                    }
                    p.report(
                        category,
                        if grouped { 0x2491000 } else { 0x22d1000 },
                        Some(ctx.id),
                    );
                }
            }
            result
        });
        Outcome { policy, enable }
    }
}

/// The caller supplies the channel flags and the descriptor's +04/+08
/// words. The ordinary software profile has a group and bit 12 set.
pub struct Schedule {
    pub channel: u32,
    pub group: u32,
    pub flags: u32,
    pub descriptor: u32,
    pub options: u32,
}

impl Schedule {
    /// 141982358 issues the optional four-byte control first. Failure
    /// there is diagnostic and does not suppress a later enable. The
    /// provider returns its own result so that absence of a request is
    /// distinct from a successful enable.
    pub fn issue<T>(&self, mut control: impl FnMut(u32, u32, &mut [u8]) -> T) -> Option<T> {
        let grouped = self.group != 0;
        let target = if grouped { self.group } else { self.channel };
        if self.flags & 8 != 0 {
            let cmd = if grouped { 0xa06c_0107 } else { 0xa06f_0109 };
            let _ = control(target, cmd, &mut 2u32.to_le_bytes());
        }
        let bit19 = self.descriptor & (1 << 19) != 0;
        let bit25 = self.descriptor & (1 << 25) != 0;
        // For grouped channels bit 25 by itself suppresses scheduling.
        // For ungrouped channels either bit selects the second byte.
        if grouped && (self.flags & (1 << 12) == 0 || (!bit19 && bit25)) {
            return None;
        }
        let second = (bit19 || (!grouped && bit25)) && self.options & (1 << 28) == 0;
        let cmd = if grouped { 0xa06c_0101 } else { 0xa06f_0103 };
        Some(control(target, cmd, &mut [1, u8::from(second), 0]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_and_ungrouped_commands_are_exclusive() {
        for (group, cmd, target) in [(0, 0xa06f_0103, 3), (7, 0xa06c_0101, 7)] {
            for descriptor in [0, 1 << 19, 1 << 25, 0x0208_0000] {
                for options in [0, 1 << 28] {
                    let schedule = Schedule {
                        channel: 3,
                        group,
                        flags: 0x1000,
                        descriptor,
                        options,
                    };
                    let mut seen = 0;
                    let result = schedule.issue(|object, method, arg| {
                        seen += 1;
                        assert_eq!((object, method), (target, cmd));
                        assert_eq!(arg, [1, u8::from(descriptor != 0 && options == 0), 0]);
                        0x56
                    });
                    if group != 0 && descriptor == 1 << 25 {
                        assert_eq!((seen, result), (0, None));
                    } else {
                        assert_eq!((seen, result), (1, Some(0x56)));
                    }
                }
            }
        }
    }
    #[test]
    fn preliminary_failure_does_not_hide_enable_or_issue_an_extra_one() {
        for (group, pre) in [(0, 0xa06f_0109), (7, 0xa06c_0107)] {
            for flags in [8, 0x1008] {
                let mut n = 0;
                let s = Schedule {
                    channel: 3,
                    group,
                    flags,
                    descriptor: 0,
                    options: 0,
                };
                let res = s.issue(|obj, cmd, p| {
                    n += 1;
                    assert_eq!(obj, if group == 0 { 3 } else { 7 });
                    if n == 1 {
                        assert_eq!(cmd, pre);
                        assert_eq!(p, 2u32.to_le_bytes());
                        false
                    } else {
                        assert_eq!(p, [1, 0, 0]);
                        true
                    }
                });
                if group == 7 && flags == 8 {
                    assert_eq!((n, res), (1, None));
                } else {
                    assert_eq!((n, res), (2, Some(true)));
                }
            }
        }
    }
}
