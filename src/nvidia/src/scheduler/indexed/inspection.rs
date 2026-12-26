//! E523D0 and its consumers in E576B0 and E58BD0. Cache the manager
//! decision for one submission. Resolve the endpoint afresh for each use.
pub mod alternate;
pub mod emission;
pub mod processing;
pub mod resources;
use super::{
    dispatch::{Coordinates, Private},
    RingError,
};
use crate::rmapi::{process::selection::Policy, runlist::continuation::Selectors};

pub trait Inspection {
    fn inspect(&mut self, private: Option<&Private>) -> bool;
    fn notify(&mut self, private: &mut Private, member: u32, channel: u64)
        -> Result<(), RingError>;
    /// Continue a Pending notification on the same pinned controller.
    fn resume_notification(&mut self, private: &mut Private) -> Result<(), RingError>;
}

/// The manager pins an initialized type 1 or type 4 adapter. Each
/// controller reference must remain valid through its virtual call.
pub trait Provider: Policy + Selectors {
    type Controller;
    fn adapter_type(&self) -> u32;
    fn flags_19ec(&self) -> u32;
    fn version(&self) -> u32;
    fn controller(&mut self) -> Option<Self::Controller>;
    fn observe(
        &mut self,
        controller: Self::Controller,
        private: &mut Private,
        member: u32,
        channel: u64,
    ) -> Result<(), RingError>;
    fn resume(&mut self, private: &mut Private) -> Result<(), RingError>;
}

pub trait Eligibility: Provider {
    fn eligible(&mut self, controller: Self::Controller, private: &Private) -> bool;
}

impl<T: Eligibility> Inspection for T {
    fn inspect(&mut self, private: Option<&Private>) -> bool {
        let Some(private) = private else { return false };
        if (self.configured() && self.suppress_child())
            || self.adapter_type() != 1
            || self.flags_19ec() & 128 != 0
            || private.kind != 1
        {
            return false;
        }
        if self.version() == 0 {
            self.diagnostic();
        }
        self.version() < 0x2200 || self.controller().is_some_and(|c| self.eligible(c, private))
    }
    fn notify(
        &mut self,
        private: &mut Private,
        member: u32,
        channel: u64,
    ) -> Result<(), RingError> {
        // The caller requires a valid endpoint here, even for versions
        // that bypassed the eligibility call.
        let controller = self.controller().ok_or(RingError::InvalidCursor)?;
        self.observe(controller, private, member, channel)
    }
    fn resume_notification(&mut self, private: &mut Private) -> Result<(), RingError> {
        self.resume(private)
    }
}

/// E57E8D. The ordinary channel has no member mask or count gate.
/// On Pending call Inspection::resume_notification with the same private
/// object. Never restart admission or reselect the controller.
pub fn ordinary(
    p: &mut impl Inspection,
    private: Option<&mut Private>,
    member: u32,
    channel: u64,
) -> Result<(), RingError> {
    if p.inspect(private.as_deref()) {
        p.notify(private.ok_or(RingError::InvalidCursor)?, member, channel)?;
    }
    Ok(())
}

impl Coordinates {
    /// E5926B. Only after resolving a nonempty entry. The bit position
    /// comes from the entry index, independently of the adapter member.
    pub fn inspect_member(
        self,
        p: &mut impl Inspection,
        private: &mut Private,
        index: u32,
        channel: u64,
    ) -> Result<(), RingError> {
        if self.inspect && private.inspection_mask & 1u32.wrapping_shl(index) != 0 {
            p.notify(private, self.member, channel)?;
        }
        Ok(())
    }
    /// E5962D and E5973E. The fresh primary has its own count gate.
    pub fn inspect_primary(
        self,
        p: &mut impl Inspection,
        private: &mut Private,
        channel: u64,
    ) -> Result<(), RingError> {
        if private.count != 0 && self.inspect {
            p.notify(private, self.member, channel)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    #[derive(Default)]
    struct Bus {
        version: u32,
        blocked: bool,
        suppressed: bool,
        available: bool,
        accepted: bool,
        gets: u32,
        events: Vec<u64>,
    }
    impl Policy for Bus {
        fn configured(&self) -> bool {
            true
        }
        fn suppress_child(&self) -> bool {
            self.suppressed
        }
    }
    impl Selectors for Bus {
        fn node(&self) -> u32 {
            12
        }
        fn member(&mut self) -> u32 {
            1
        }
        fn diagnostic(&mut self) {
            self.events.push(0);
            self.version = 0x2200;
        }
        fn load_fence(&mut self) {
            panic!()
        }
    }
    impl Provider for Bus {
        type Controller = u32;
        fn adapter_type(&self) -> u32 {
            1
        }
        fn flags_19ec(&self) -> u32 {
            u32::from(self.blocked) << 7
        }
        fn version(&self) -> u32 {
            self.version
        }
        fn controller(&mut self) -> Option<u32> {
            self.gets += 1;
            self.available.then_some(self.gets)
        }
        fn observe(&mut self, c: u32, f: &mut Private, m: u32, h: u64) -> Result<(), RingError> {
            assert_eq!(m, 1);
            self.events.push(h * 10 + c as u64);
            f.inspection_mask ^= 6;
            Ok(())
        }
        fn resume(&mut self, _: &mut Private) -> Result<(), RingError> {
            panic!()
        }
    }

    impl Eligibility for Bus {
        fn eligible(&mut self, c: u32, _: &Private) -> bool {
            self.events.push(c as u64);
            self.accepted
        }
    }
    #[test]
    fn indexed_mask_changes_between_members_and_primary_ignores_mask() {
        let mut p = Bus {
            available: true,
            accepted: true,
            ..Default::default()
        };
        let mut f = Private {
            kind: 1,
            count: 1,
            inspection_mask: 2,
            ..Default::default()
        };
        let c = Coordinates {
            node: 12,
            member: 1,
            selected: 9,
            sequence: 1,
            inspect: p.inspect(Some(&f)),
        };
        p.accepted = false;
        for i in 0..3 {
            c.inspect_member(&mut p, &mut f, i, 10 + i as u64).unwrap();
        }
        c.inspect_primary(&mut p, &mut f, 16).unwrap();
        assert_eq!(p.events, [0, 1, 112, 123, 164]);
    }
    #[test]
    fn diagnostic_rereads_version_and_ordinary_requires_a_fresh_endpoint() {
        let mut p = Bus {
            available: true,
            ..Default::default()
        };
        let mut f = Private {
            kind: 1,
            ..Default::default()
        };
        ordinary(&mut p, None, 1, 12).unwrap();
        p.suppressed = true;
        ordinary(&mut p, Some(&mut f), 1, 12).unwrap();
        p.suppressed = false;
        p.blocked = true;
        ordinary(&mut p, Some(&mut f), 1, 12).unwrap();
        assert_eq!(p.gets, 0);
        p.blocked = false;
        ordinary(&mut p, Some(&mut f), 1, 12).unwrap();
        p.version = 0x21ff;
        ordinary(&mut p, Some(&mut f), 1, 12).unwrap();
        assert_eq!(p.events, [0, 1, 122]);
        p.available = false;
        assert_eq!(
            ordinary(&mut p, Some(&mut f), 1, 12),
            Err(RingError::InvalidCursor)
        );
        p.version = 0x2200;
        assert!(!p.inspect(Some(&f)));
    }
}
