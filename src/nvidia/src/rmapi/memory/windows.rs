//! 1419A8C20 and 1419A9390. The first CPU mapping supplies the
//! controller's submission register. The member's +80 view may have
//! a different handle, lifetime and aperture.
use super::{class_packet, context, mapping, Handles, NvStatus};
use crate::rmapi::process::transport::{free_packet, transition};
use crate::scheduler::controller::Profile;

const PRIMARY: u32 = 0xff1c0000;
const SECONDARY: u32 = 0xff1c1000;
pub const BYTES: u64 = 0x10000;
const COUNT: usize = 8;

/// The caller selects the active type 1 or 4 adapter. Each handle
/// array independently selects one row or one row per member. Keep
/// the profile and version stable through retirement.
pub struct Config<'a> {
    pub profile: Profile,
    pub object: u64,
    pub version: u32,
    pub clients: &'a [u32],
    pub subdevices: &'a [u32],
    pub architectures: &'a [u32],
}

#[derive(Debug, Default)]
pub struct Member {
    /// B.DBC0. Base of the original 64 KiB mapping.
    pub primary: u64,
    /// A.CB60. Already includes the +80 displacement.
    pub secondary: u64,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Error {
    Ownership,
    Blocked,
    Allocate(NvStatus),
    Map(NvStatus),
}

pub enum Call<'a> {
    Capability87,
    Diagnostic,
    Report {
        category: u32,
        reason: u32,
        class: Option<u32>,
    },
    Allocate {
        packet: &'a mut [u8; 48],
        context: &'a [u8; 40],
        parameters: Option<&'a [u8; 2]>,
    },
    Map(&'a mut [u8; 48]),
    Unmap(&'a mut [u8; 32], bool),
    Free(&'a mut [u8; 16], u64),
}

pub trait Services {
    fn state(&self) -> (u8, u8);
    /// Keep the selected member mappings pinned. A Capability87 event
    /// sets the adapter's capability bit even if a later stage fails.
    fn call(&mut self, owner: &Owner<'_>, op: Call<'_>) -> NvStatus;
}

#[must_use]
pub struct Owner<'a> {
    cfg: Config<'a>,
    members: [Member; COUNT],
    started: bool,
    ready: bool,
}

fn separate(arch: u32) -> bool {
    arch >= 0x180 && arch != 0x190
}
impl<'a> Owner<'a> {
    pub fn new(cfg: Config<'a>) -> Option<Self> {
        let n = cfg.architectures.len();
        if !(1..=COUNT).contains(&n)
            || [cfg.clients, cfg.subdevices]
                .iter()
                .any(|v| (v.len() != 1 && v.len() != n) || v.contains(&0))
        {
            return None;
        }
        Some(Self {
            cfg,
            members: Default::default(),
            started: false,
            ready: false,
        })
    }
    pub fn member(&self, i: usize) -> Option<&Member> {
        self.members[..self.cfg.architectures.len()].get(i)
    }
    pub fn profile(&self) -> Profile {
        self.cfg.profile
    }

    /// E30480 permits a null primary and still initializes the PB.
    /// Do not substitute the timer window or expose a partial setup.
    pub(super) fn controller_base(&self, i: usize) -> Option<u64> {
        let base = self.member(i)?.primary;
        if !self.ready || base & 3 != 0 {
            return None;
        }
        base.checked_add(BYTES)?;
        Some(base)
    }

    /// A successful service status alone does not establish a usable
    /// address. Never expose a partial, retired or overflowing window.
    pub fn submission_window(&self, i: usize) -> Option<u64> {
        let m = self.member(i)?;
        if !self.ready
            || m.primary == 0
            || m.primary & 3 != 0
            || m.secondary <= 0x80
            || m.secondary & 3 != 0
        {
            return None;
        }
        m.primary.checked_add(BYTES)?;
        (m.secondary - 0x80).checked_add(BYTES)?;
        Some(m.primary)
    }

    fn handles(&self, i: usize) -> Handles {
        let at = |v: &[u32]| v[if v.len() == 1 { 0 } else { i }];
        Handles {
            client: at(self.cfg.clients),
            subdevice: at(self.cfg.subdevices),
            device: 0,
        }
    }

    fn report(&self, p: &mut impl Services, reason: u32, class: Option<u32>) {
        p.call(self, Call::Diagnostic);
        for category in [0x407df502, 0x387df502] {
            p.call(
                self,
                Call::Report {
                    category,
                    reason,
                    class,
                },
            );
        }
    }

    fn free(&self, p: &mut impl Services, h: Handles, id: u32) {
        let mut b = free_packet(h.client, h.subdevice, id);
        if p.call(self, Call::Free(&mut b, self.cfg.object)) != NvStatus::OK {
            p.call(self, Call::Diagnostic);
        }
    }

    #[inline(never)]
    fn allocate(
        &self,
        p: &mut impl Services,
        h: Handles,
        id: u32,
        class: u32,
        params: Option<&[u8; 2]>,
    ) -> Result<(), Error> {
        if transition(p.state()) {
            return Err(Error::Blocked);
        }
        if self.cfg.object != 0 && self.cfg.version == 0 {
            p.call(self, Call::Diagnostic);
        }
        let object = if self.cfg.version >= 0x2500 {
            self.cfg.object
        } else {
            0
        };
        let mut packet = class_packet(
            h.client,
            h.subdevice,
            id,
            class,
            params.map(|b| b.as_slice()),
        );
        let status = p.call(
            self,
            Call::Allocate {
                packet: &mut packet,
                context: &context(object),
                parameters: params,
            },
        );
        if status != NvStatus::OK {
            p.call(self, Call::Diagnostic);
            return Err(Error::Allocate(status));
        }
        Ok(())
    }

    #[inline(never)]
    fn acquire(&mut self, p: &mut impl Services, i: usize, first: bool) -> Result<(), Error> {
        let h = self.handles(i);
        let id = if first { PRIMARY } else { SECONDARY } + i as u32;
        let bytes = [u8::from(first), 0];
        let (class, params) = if separate(self.cfg.profile.architecture) {
            (0xc661, Some(&bytes))
        } else {
            p.call(self, Call::Capability87);
            self.cfg.profile.high |= 1 << 23;
            (0xc361, None)
        };
        if let Err(err) = self.allocate(p, h, id, class, params) {
            self.report(
                p,
                if first { 0x1df1000 } else { 0x2030000 },
                first.then_some(class),
            );
            return Err(err);
        }
        let error = if transition(p.state()) {
            Error::Blocked
        } else {
            let mut packet = mapping::cpu_packet(h, id, BYTES);
            let status = p.call(self, Call::Map(&mut packet));
            if status == NvStatus::OK {
                let base = mapping::address(&packet, 32, status);
                if first {
                    self.members[i].primary = base;
                } else {
                    self.members[i].secondary = base.wrapping_add(0x80);
                }
                return Ok(());
            }
            Error::Map(status)
        };
        self.report(
            p,
            if first { 0x1e91000 } else { 0x20d0000 },
            first.then_some(class),
        );
        self.free(p, h, id);
        if first {
            self.members[i].primary = 0;
        }
        Err(error)
    }

    /// Cold adapter setup. Errors retain earlier mappings until retire.
    pub fn initialize(&mut self, p: &mut impl Services) -> Result<(), Error> {
        if self.started {
            return Err(Error::Ownership);
        }
        self.started = true;
        for i in 0..self.cfg.architectures.len() {
            self.acquire(p, i, true)?;
        }
        for i in 0..self.cfg.architectures.len() {
            if separate(self.cfg.profile.architecture) {
                self.acquire(p, i, false)?;
            } else {
                self.members[i].secondary = self.members[i].primary.wrapping_add(0x80);
            }
        }
        self.ready = true;
        Ok(())
    }
    fn release(&self, p: &mut impl Services, i: usize, id: u32, base: u64) {
        let h = self.handles(i);
        if base == 0 {
            p.call(self, Call::Diagnostic);
        }
        let mut packet = mapping::cpu_unmap_packet(h, id, base);
        let active = p.state().0 != 0;
        p.call(self, Call::Unmap(&mut packet, active));
        self.free(p, h, id);
    }

    /// Once controller and member users have been quiesced. Teardown
    /// consults each member's architecture, unlike the two setup passes.
    pub fn retire(&mut self, p: &mut impl Services) {
        self.ready = false;
        self.started = true;
        for i in 0..self.cfg.architectures.len() {
            let base = self.members[i].primary;
            if base != 0 {
                self.release(p, i, PRIMARY + i as u32, base);
                self.members[i].primary = 0;
            }
            let second = self.members[i].secondary;
            if second != 0 && separate(self.cfg.architectures[i]) {
                self.release(p, i, SECONDARY + i as u32, second.wrapping_sub(0x80));
            }
            self.members[i].secondary = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::rmapi::memory::word;

    #[derive(Default)]
    struct Lab {
        calls: std::vec::Vec<(u32, u32)>,
        reject: u32,
        modern: bool,
    }

    impl Services for Lab {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn call(&mut self, w: &Owner<'_>, op: Call<'_>) -> NvStatus {
            assert_eq!(w.submission_window(0), None);
            match op {
                Call::Allocate {
                    packet: b,
                    parameters,
                    context,
                } => {
                    let id = word(b, 8);
                    let class = if self.modern { 0xc661 } else { 0xc361 };
                    assert_eq!(
                        (word(b, 0), word(b, 4), word(b, 12)),
                        (11, 21 + (id & 1), class)
                    );
                    assert_eq!(
                        parameters.copied(),
                        self.modern.then_some([u8::from(id < SECONDARY), 0])
                    );
                    assert_eq!(word(context, 8), 123);
                    self.calls.push((1, id));
                }
                Call::Map(b) => {
                    let id = word(b, 8);
                    assert_eq!(word(b, 24), BYTES as u32);
                    self.calls.push((2, id));
                    if id == self.reject {
                        return NvStatus(0x51);
                    }
                    let base = 0x100000 + u64::from(id - PRIMARY) * BYTES;
                    b[32..40].copy_from_slice(&base.to_le_bytes());
                }
                Call::Unmap(b, active) => {
                    let id = word(b, 8);
                    assert!(!active);
                    assert_eq!(word(b, 16), 0x100000 + (id - PRIMARY) * 65536);
                    self.calls.push((3, id));
                }
                Call::Free(b, object) => {
                    assert_eq!(object, 123);
                    self.calls.push((4, word(b, 8)));
                }
                Call::Capability87 => assert!(!self.modern),
                Call::Diagnostic => assert_ne!(self.reject, 0),
                Call::Report { class, reason, .. } => {
                    assert_eq!((class, reason), (None, 0x20d0000))
                }
            }
            NvStatus::OK
        }
    }
    fn setup(arch: &[u32]) -> Owner<'_> {
        Owner::new(Config {
            profile: Profile {
                architecture: arch[0],
                ..Default::default()
            },
            clients: &[11],
            subdevices: &[21, 22],
            architectures: arch,
            version: 0x2500,
            object: 123,
        })
        .unwrap()
    }

    #[test]
    fn one_client_two_members_keep_independent_subdevices_and_registers() {
        for modern in [true, false] {
            let arch = [if modern { 0x1b0 } else { 0x190 }; 2];
            let mut w = setup(&arch);
            let mut p = Lab {
                modern,
                ..Lab::default()
            };
            w.initialize(&mut p).unwrap();
            let first = 0x110000;
            assert_eq!(w.submission_window(1), Some(first));
            assert_eq!(w.submission_window(2), None);
            assert_eq!(
                w.member(1).unwrap().secondary,
                first + 0x80 + if modern { 4096 * BYTES } else { 0 }
            );
            assert_eq!(w.profile().flags() & 0x100 != 0, !modern);
            assert_eq!(w.initialize(&mut p), Err(Error::Ownership));
            w.retire(&mut p);
            w.retire(&mut p);
            assert_eq!(w.submission_window(1), None);
            let ids = if modern {
                &[PRIMARY, PRIMARY + 1, SECONDARY, SECONDARY + 1][..]
            } else {
                &[PRIMARY, PRIMARY + 1][..]
            };
            let mut expected = std::vec::Vec::new();
            for &h in ids {
                expected.extend([(1, h), (2, h)]);
            }
            for i in 0..2 {
                for &h in ids.iter().filter(|&&h| h & 1 == i) {
                    expected.extend([(3, h), (4, h)]);
                }
            }
            assert_eq!(p.calls, expected);
        }
    }

    #[test]
    fn failed_secondary_map_retains_prior_members_but_blocks_submission() {
        let mut w = setup(&[0x1b0; 2]);
        let mut p = Lab {
            modern: true,
            reject: SECONDARY + 1,
            ..Lab::default()
        };
        assert_eq!(w.initialize(&mut p), Err(Error::Map(NvStatus(0x51))));
        assert_eq!(w.submission_window(0), None);
        assert_ne!(w.member(0).unwrap().secondary, 0);
        assert_eq!(w.member(1).unwrap().secondary, 0);
        assert_eq!(p.calls.last(), Some(&(4, SECONDARY + 1)));
        w.retire(&mut p);
        assert_eq!(p.calls.iter().filter(|&&(k, _)| k == 3).count(), 3);
        assert_eq!(p.calls.iter().filter(|&&(k, _)| k == 4).count(), 4);
    }
}
