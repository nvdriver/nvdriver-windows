//! Ordinary E0DF10 and 1904860. A failed late callback can leave a
//! linked primary and either side object published for later teardown.
use super::{
    membership::{self, Registration, Registry},
    primary::Tables,
    retirement::Context,
    Allocation, Matrix,
};
use crate::{
    mmu::activation::Handles,
    scheduler::schedule::{Group, GroupOutcome, Observer},
};

#[derive(Clone, Copy, Default)]
pub struct Input {
    pub state_2d8: u32,
    pub flags_18: u8,
    pub identifier: u32,
}

#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub flags_3b6c: u8,
    pub cap19: bool,
    pub cap53: bool,
    pub mode: u32,
    pub enabled: bool,
    /// Selected index 1 of the two DF8000 arrays.
    pub entry: u32,
    pub mask: u32,
}

pub trait Admission: Registry {
    type Device: Copy;
    type Manager: Copy;
    type Object;
    fn adapter(&mut self) -> Self::Device;
    fn policy(&self, device: Self::Device) -> Policy;
    fn role(&mut self, device: Self::Device, node: u32) -> u32;
    fn manager(&mut self, device: Self::Device) -> Option<Self::Manager>;
    fn eligible(&mut self, manager: Self::Manager, index: u32, flags: u32) -> bool;
    fn register(&mut self, manager: Self::Manager) -> bool;
    /// X.v58 selects the channel again for each independent request.
    fn with_group<R>(&mut self, operation: impl FnOnce(Group, &mut dyn Observer) -> R)
        -> Option<R>;
    /// Construct a zero-initialized object with a backlink to this
    /// pinned context. Return its deleting-destructor owner.
    fn first_object(&mut self, allocation: Allocation) -> Option<Self::Object>;
    fn last_object(&mut self, first: &Self::Object) -> Option<Self::Object>;
    fn missing_primary(
        &mut self,
        device: Self::Device,
        token: u64,
        code: u32,
        level: u32,
        status: u32,
        id: u32,
    );
    /// 1926500 with a fresh O.vA8 result.
    fn initialize_process(&mut self) -> bool;
    /// 191EF70 with the original owner.
    fn initialize_owner(&mut self) -> bool;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    NoPrimary,
    Membership(membership::Error),
    Allocation,
    Target,
    Manager,
    Registration,
    Process,
    Owner,
}

#[derive(Default)]
pub struct Effects<T> {
    pub previous_first: Option<T>,
    pub previous_last: Option<T>,
    pub initial: Option<GroupOutcome>,
    pub policy: Option<GroupOutcome>,
}

#[must_use]
pub struct Outcome<'a, H, T> {
    pub registration: Registration<'a, H>,
    pub effects: Effects<T>,
    pub result: Result<(), Error>,
}

fn role(p: &mut impl Admission) -> u32 {
    let adapter = p.adapter();
    let node = p.context().node;
    p.role(adapter, node)
}

fn eligible(p: &mut impl Admission) -> Result<bool, Error> {
    let adapter = p.adapter();
    if p.manager(adapter).is_none() {
        return Ok(false);
    }
    let adapter = p.adapter();
    let manager = p.manager(adapter).ok_or(Error::Manager)?;
    Ok(p.eligible(manager, u32::MAX, 0))
}

fn policy(p: &mut impl Admission, value: u64) -> Result<GroupOutcome, Error> {
    p.with_group(|g, observer| g.issue(value, observer))
        .ok_or(Error::Target)
}

impl<T> Effects<T> {
    fn controls(&mut self, p: &mut impl Admission, flags: u8) -> Result<(), Error> {
        if p.context().kind == 1 {
            return Ok(());
        }
        if role(p) == 0x18 && flags & 1 != 0 && eligible(p)? {
            self.initial = Some(policy(p, 4000)?);
        }
        let immediate = if p.context().flags_2d0 & 1 != 0 {
            let a = p.adapter();
            p.policy(a).flags_3b6c & 8 == 0
        } else {
            false
        };
        if immediate || ((role(p) == 1 || role(p) == 0x17) && eligible(p)?) {
            self.policy = Some(policy(p, 125)?);
        } else if p.context().flags_234 & 0x200 != 0 {
            self.policy = Some(policy(p, 1000)?);
        }
        Ok(())
    }
}

impl<'a, H, T> Context<'a, H, T> {
    #[inline(never)]
    pub fn admit(
        &mut self,
        m: &'a Matrix<'_, H>,
        p: &mut impl Admission<Handle = H, Object = T>,
        clients: &[Handles],
        tables: Tables<'a, H>,
        input: Input,
    ) -> Outcome<'a, H, T> {
        if input.state_2d8 != 0 {
            p.diagnostic();
        }
        let registration = self.primary.publish_and_link(m, p, clients, tables);
        let mut effects = Effects {
            previous_first: None,
            previous_last: None,
            initial: None,
            policy: None,
        };
        let result = match &registration.membership {
            Err(e) => Err(Error::Membership(*e)),
            Ok(membership::Change::NoPrimary) => {
                let token = p.token();
                let a = p.adapter();
                p.missing_primary(a, token, 0x10000100, 4, 0xc0000001, input.identifier);
                Err(Error::NoPrimary)
            }
            Ok(_) => self.after_link(p, input.flags_18, &mut effects),
        };
        Outcome {
            registration,
            effects,
            result,
        }
    }

    fn after_link(
        &mut self,
        p: &mut impl Admission<Handle = H, Object = T>,
        flags: u8,
        effects: &mut Effects<T>,
    ) -> Result<(), Error> {
        let object = p.first_object(Allocation {
            flags: 0x200,
            bytes: 16,
            tag: u32::from_le_bytes(*b"NvBI"),
        });
        if object.is_none() {
            p.diagnostic();
            p.fault(0x40353e4b, 0xb60000);
            p.fault(0x38353e4b, 0xb60000);
        }
        effects.previous_first = core::mem::replace(&mut self.first, object);
        let first = self.first.as_ref().ok_or(Error::Allocation)?;
        if p.context().kind == 1 {
            effects.previous_last = core::mem::replace(&mut self.last, p.last_object(first));
        }
        effects.controls(p, flags)?;
        let adapter = p.adapter();
        let manager = p.manager(adapter).ok_or(Error::Manager)?;
        if !p.register(manager) {
            return Err(Error::Registration);
        }
        let adapter = p.adapter();
        let config = p.policy(adapter);
        if config.cap19
            && !matches!(p.context().kind, 0 | 1 | 9)
            && config.mode <= 1
            && !p.initialize_process()
        {
            return Err(Error::Process);
        }
        if p.context().kind == 0 {
            let adapter = p.adapter();
            let config = p.policy(adapter);
            let adapter = p.adapter();
            if !config.cap53 || !config.enabled {
                let page = p.policy(adapter);
                if (page.entry == 0 || page.mask & 0xfff == 0) && !p.initialize_owner() {
                    return Err(Error::Owner);
                }
            }
        }
        Ok(())
    }
}
