//! Physical group at 14197F127 and 140E4B71A. Independent clients
//! acquire one group per row. Inheritance never transfers ownership.
use super::{
    allocation_object, class_packet, context, free_packet, put, transition, Auxiliary, NvStatus,
};
use crate::{mmu::activation::Handles, rmapi::memory::control, scheduler::schedule::Dispatch};

#[derive(Debug, Default)]
enum Origin {
    /// An already established unlinked group with an external index.
    #[default]
    External,
    Shared,
    Retired,
    Independent {
        index: i32,
        count: usize,
        rows: [(u32, u32); 8],
        object: u64,
    },
}

#[derive(Debug, Default)]
pub struct Binding {
    origin: Origin,
    output: u32,
    query: Option<Dispatch>,
}
impl Binding {
    pub fn with_output(output: u32) -> Self {
        Self {
            output,
            ..Default::default()
        }
    }
    pub fn output(&self) -> u32 {
        self.output
    }
    pub fn query(&self) -> Option<Dispatch> {
        self.query
    }
    pub fn shared(&self) -> bool {
        matches!(self.origin, Origin::Shared)
    }
    pub(super) fn matches_index(&self, supplied: i32) -> bool {
        match self.origin {
            Origin::Independent { index, .. } => index == supplied,
            Origin::Retired => false,
            _ => true,
        }
    }
    pub(super) fn compatible(&self, row: Handles) -> bool {
        match &self.origin {
            Origin::Independent { count, rows, .. } => {
                *count == 1 && rows[0] == (row.client, row.device)
            }
            Origin::Retired => false,
            _ => true,
        }
    }
}

pub struct Setup<'a> {
    pub rows: &'a [Handles],
    pub member: u16,
    pub ordinal: u16,
    pub index: i32,
    pub object: u64,
    pub kind: u32,
    pub version: u32,
}
pub enum Call<'a> {
    Create {
        packet: &'a mut [u8; 48],
        context: &'a [u8; 40],
        parameters: &'a mut [u8; 32],
    },
    Control(control::Event<'a>),
    Free {
        packet: &'a mut [u8; 16],
        object: u64,
    },
    Diagnostic,
    Report {
        category: u32,
        reason: u32,
    },
    QueryFailure {
        level: u32,
        category: u32,
        reason: u32,
    },
}
/// All requests consume the packet and parameter references synchronously.
/// The provider returns the final service status after dispatch.
pub trait Provider {
    fn state(&self) -> (u8, u8);
    fn engine(&mut self, a: &Auxiliary, ordinal: u16) -> u32;
    fn issue(&mut self, a: &Auxiliary, op: Call<'_>) -> NvStatus;
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Ownership,
    Create(usize, Dispatch),
}

fn free(p: &mut impl Provider, a: &Auxiliary, client: u32, parent: u32, h: u32, object: u64) {
    let mut b = free_packet(client, parent, h);
    if p.issue(
        a,
        Call::Free {
            packet: &mut b,
            object,
        },
    ) != NvStatus::OK
    {
        p.issue(a, Call::Diagnostic);
    }
}

impl Auxiliary {
    pub(in crate::rmapi) fn fresh_group(&self) -> bool {
        matches!(self.group.origin, Origin::External)
            && self.parent == 0
            && self.children.iter().all(|h| *h == 0)
    }
    /// 14197ECF6. The source namespace remains pinned by its owner.
    /// Copy the group fields only after the mode-zero namespace copy.
    pub fn inherit_group(&mut self, parent: u32, output: u32) -> Result<(), Error> {
        if !self.fresh_group() {
            return Err(Error::Ownership);
        }
        self.group.origin = Origin::Shared;
        self.parent = parent;
        self.group.output = output;
        Ok(())
    }

    /// After independent client and VA setup. A rejected group query
    /// still publishes its four-byte output, including a partial reply.
    #[inline(never)]
    pub fn bind_group(&mut self, p: &mut impl Provider, s: Setup<'_>) -> Result<(), Error> {
        let n = s.rows.len();
        let selected = if n == 1 { 0 } else { usize::from(s.member) };
        if !self.fresh_group() || n > 8 || selected >= n {
            return Err(Error::Ownership);
        }
        let mut rows = [(0, 0); 8];
        for (dst, h) in rows.iter_mut().zip(s.rows) {
            *dst = (h.client, h.device);
        }
        self.group.origin = Origin::Independent {
            index: s.index,
            count: n,
            rows,
            object: s.object,
        };
        if p.engine(self, s.ordinal) == 0 || p.engine(self, s.ordinal) >= 0x54 {
            self.group.output = u32::MAX;
            return Ok(());
        }
        if s.index < 0 {
            p.issue(self, Call::Diagnostic);
        }
        let mut params = [0; 32];
        put(&mut params, 12, p.engine(self, s.ordinal));
        let suffix = if s.index == -1 {
            0
        } else {
            (s.index as u32 >> 16) & 4095
        };
        self.parent = 0xff0e_0000 + suffix;
        for (i, h) in s.rows.iter().enumerate() {
            let result = if transition(p.state()) {
                Dispatch::Blocked
            } else {
                let obj = allocation_object(s.object, s.kind, s.version, || {
                    p.issue(self, Call::Diagnostic);
                    s.version
                });
                let mut b = class_packet(h.client, h.device, self.parent, 0xa06c, Some(&params));
                let status = p.issue(
                    self,
                    Call::Create {
                        packet: &mut b,
                        context: &context(obj),
                        parameters: &mut params,
                    },
                );
                if status != NvStatus::OK {
                    p.issue(self, Call::Diagnostic);
                }
                Dispatch::Returned(status)
            };
            if !result.accepted() {
                for prev in s.rows[..i].iter().rev() {
                    free(p, self, prev.client, prev.device, self.parent, s.object);
                }
                p.issue(self, Call::Diagnostic);
                for category in [0x40f54821, 0x38f54821] {
                    p.issue(
                        self,
                        Call::Report {
                            category,
                            reason: 0xd40000,
                        },
                    );
                }
                self.parent = 0;
                self.group.origin = Origin::Retired;
                return Err(Error::Create(i, result));
            }
        }
        let client = s.rows[selected].client;
        if client == 0 {
            p.issue(self, Call::Diagnostic);
        }
        let mut output = [0; 4];
        let reply = control::issue(
            p.state(),
            client,
            self.parent,
            0xa06c0106,
            &mut output,
            |event| p.issue(self, Call::Control(event)),
        );
        if !reply.accepted() {
            p.issue(self, Call::Diagnostic);
            p.issue(
                self,
                Call::QueryFailure {
                    level: 4,
                    category: 0x78f54821,
                    reason: 0xe30000,
                },
            );
        }
        self.group.output = u32::from_le_bytes(output);
        self.group.query = Some(reply);
        Ok(())
    }

    /// Independent setup can fail before transfer into a channel.
    pub fn withdraw_group(&mut self, p: &mut impl Provider) {
        let Origin::Independent { object, .. } = self.group.origin else {
            return;
        };
        retire(
            self,
            -1,
            Handles::default(),
            |a| a,
            |a, c, parent, h| free(p, a, c, parent, h, object),
        );
    }
}

pub(super) fn retire<T>(
    owner: &mut T,
    index: i32,
    source: Handles,
    view: fn(&mut T) -> &mut Auxiliary,
    mut release: impl FnMut(&T, u32, u32, u32),
) {
    let parent = view(owner).parent;
    if parent == 0 {
        return;
    }
    let (count, rows) = match &view(owner).group.origin {
        Origin::Shared => return,
        Origin::Independent {
            index, count, rows, ..
        } if *index >= 0 => (*count, *rows),
        Origin::External if index >= 0 => (1, [(source.client, source.device); 8]),
        _ => return,
    };
    for i in 0..17 {
        let h = view(owner).children[i];
        if h != 0 {
            for &(client, _) in &rows[..count] {
                release(owner, client, parent, h);
            }
            view(owner).children[i] = 0;
        }
    }
    for &(client, device) in &rows[..count] {
        release(owner, client, device, parent);
    }
    view(owner).parent = 0;
    view(owner).group.origin = Origin::Retired;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rmapi::memory::word;
    extern crate std;
    use std::vec::Vec;
    #[derive(Default)]
    struct Port {
        failed: u32,
        engine: u32,
        creates: Vec<(u32, u32)>,
        freed: Vec<(u32, u32, u32)>,
        diagnostics: usize,
        reports: Vec<u32>,
    }
    impl Provider for Port {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn engine(&mut self, _: &Auxiliary, ordinal: u16) -> u32 {
            assert_eq!(ordinal, 12);
            self.engine
        }
        fn issue(&mut self, a: &Auxiliary, op: Call<'_>) -> NvStatus {
            match op {
                Call::Create {
                    packet,
                    context,
                    parameters,
                } => {
                    let client = word(packet, 0);
                    assert_eq!(word(packet, 8), a.parent);
                    assert_eq!(
                        (word(packet, 12), word(context, 8), word(parameters, 12)),
                        (0xa06c, 51, 13)
                    );
                    self.creates.push((client, a.parent));
                    if client == self.failed {
                        return NvStatus::NOT_SUPPORTED;
                    }
                }
                Call::Free { packet, object } => {
                    assert_eq!(object, 51);
                    self.freed
                        .push((word(packet, 0), word(packet, 4), word(packet, 8)));
                }
                Call::Control(control::Event::Request {
                    packet, parameters, ..
                }) => {
                    assert_eq!(
                        (word(packet, 0), word(packet, 4), word(packet, 8)),
                        (12, a.parent, 0xa06c0106)
                    );
                    assert_eq!(parameters, &[0; 4]);
                    put(parameters, 0, 53);
                    return NvStatus::NOT_SUPPORTED;
                }
                Call::Control(control::Event::Diagnostic { level, .. }) => assert_eq!(level, 4),
                Call::Control(control::Event::Report { command, .. }) => self.reports.push(command),
                Call::Diagnostic => self.diagnostics += 1,
                Call::Report { category, .. } | Call::QueryFailure { category, .. } => {
                    self.reports.push(category)
                }
            }
            NvStatus::OK
        }
    }
    const ROWS: [Handles; 3] = [
        Handles {
            client: 11,
            device: 21,
            subdevice: 31,
        },
        Handles {
            client: 12,
            device: 22,
            subdevice: 32,
        },
        Handles {
            client: 13,
            device: 23,
            subdevice: 33,
        },
    ];
    fn setup(index: i32) -> Setup<'static> {
        Setup {
            rows: &ROWS,
            member: 1,
            ordinal: 12,
            index,
            object: 51,
            version: 0x2500,
            kind: 4,
        }
    }
    #[test]
    fn rollback_descends_and_preserves_previous_output() {
        let mut a = Auxiliary {
            group: Binding::with_output(70),
            ..Default::default()
        };
        let mut p = Port {
            engine: 13,
            failed: 13,
            ..Default::default()
        };
        assert_eq!(
            a.bind_group(&mut p, setup(0x12340000)),
            Err(Error::Create(
                2,
                Dispatch::Returned(NvStatus::NOT_SUPPORTED)
            ))
        );
        assert_eq!((a.parent, a.group.output(), a.group.query()), (0, 70, None));
        assert_eq!(p.reports, [0x40f54821, 0x38f54821]);
        a.withdraw_group(&mut p);
        assert_eq!(p.freed, [(12, 22, 0xff0e0234), (11, 21, 0xff0e0234)]);
    }
    #[test]
    fn rejected_query_preserves_output_and_release_uses_original_index() {
        for (index, g) in [(-1, 0xff0e0000), (-2, 0xff0e0fff), (0, 0xff0e0000)] {
            let mut a = Auxiliary::default();
            let mut p = Port {
                engine: 13,
                ..Default::default()
            };
            a.bind_group(&mut p, setup(index)).unwrap();
            assert_eq!(p.creates, [(11, g), (12, g), (13, g)]);
            assert_eq!(
                a.group.query(),
                Some(Dispatch::Returned(NvStatus::NOT_SUPPORTED))
            );
            assert_eq!(p.reports, [0xa06c0106, 0x78f54821]);
            assert_eq!(p.diagnostics, 1 + usize::from(index < 0));
            a.children[16] = 41;
            a.withdraw_group(&mut p);
            a.withdraw_group(&mut p);
            if index < 0 {
                assert!(p.freed.is_empty());
                assert_eq!((a.parent, a.children[16]), (g, 41));
            } else {
                assert_eq!(
                    p.freed,
                    [
                        (11, g, 41),
                        (12, g, 41),
                        (13, g, 41),
                        (11, 21, g),
                        (12, 22, g),
                        (13, 23, g)
                    ]
                );
                assert_eq!((a.parent, a.children[16]), (0, 0));
            }
            assert_eq!(a.group.output(), 53);
        }
    }
}
