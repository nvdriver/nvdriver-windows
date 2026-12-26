//! 621.01 adapter channels. A+5E40 is indexed by logical node and
//! physical member, independently of per-context and paging channels.
//! The caller serializes startup, dispatch and shutdown. Storage holds
//! owning handles to pinned children and survives a retained shutdown.
use crate::rmapi::runlist::{Policy, Setup, SetupOutcome};

pub mod admission;
pub mod cleanup;
pub mod context;
pub mod membership;
pub mod primary;
pub mod retirement;
pub mod selector;

pub const MEMBERS: usize = 8;
pub const NODES: usize = 31;
pub type Row<H> = [Option<H>; MEMBERS];
pub struct Matrix<'a, H> {
    rows: &'a mut [Row<H>],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub node: usize,
    pub member: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub role: u32,
    pub flags: u32,
}

#[derive(Debug, Default)]
pub struct Fields {
    pub flags: u32,
    pub group_index: u32,
    pub flags_360: u32,
    /// H.11C is the process client override for class 80.
    pub client: u32,
    /// H.228 is the original request before geometry clamping.
    pub requested: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allocation {
    pub flags: u32,
    pub bytes: usize,
    pub tag: u32,
}
pub const CHANNEL: Allocation = Allocation {
    flags: 0x200,
    bytes: 0xa80,
    tag: u32::from_le_bytes(*b"NvLC"),
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Bounds,
    Missing(Slot),
    Initialization(Slot),
}

/// The nested provider owns channel internals. The adapter owns the
/// returned handle until destroy. Service calls receive a read-only
/// view of the live table for lookup during initialization and release.
pub trait Service: Setup {
    type Handle;
    fn nodes(&mut self) -> usize;
    fn members(&self) -> usize;
    fn filtered(&self) -> bool;
    fn descriptor(&mut self, node: usize) -> Descriptor;
    fn base(&self) -> u32;
    fn fault(&mut self, category: u32, reason: u32);
    /// Allocate zeroed storage and construct an ownerless channel.
    fn construct(&mut self, slot: Slot, allocation: Allocation) -> Option<Self::Handle>;
    fn fields(&mut self, h: &Self::Handle) -> &mut Fields;
    fn prepare(&mut self, m: &Matrix<'_, Self::Handle>, h: &Self::Handle, seed: u32) -> bool;
    fn activate(&mut self, m: &Matrix<'_, Self::Handle>, h: &Self::Handle) -> bool;
    fn dispatch(&mut self, h: &Self::Handle, mode: u32);
    /// Wait for the adapter mutex with no timeout at PASSIVE_LEVEL.
    fn wait(&mut self);
    fn current(&self, h: &Self::Handle) -> bool;
    fn clear_current(&mut self);
    fn release(&mut self);
    fn acquire_node(&mut self, node: usize) -> u8;
    fn decrement_active(&mut self);
    fn release_node(&mut self, node: usize, previous_irql: u8);
    fn stop(&mut self, m: &Matrix<'_, Self::Handle>, h: &Self::Handle);
    /// Return the stopped channel's private namespace and its pinned service.
    fn cleanup(
        &mut self,
        m: &Matrix<'_, Self::Handle>,
        h: &Self::Handle,
    ) -> (&mut cleanup::Objects, &mut dyn cleanup::Provider);
    fn destroy(&mut self, m: &Matrix<'_, Self::Handle>, h: Self::Handle);
}

fn fault(p: &mut impl Service, category: u32, reason: u32) {
    p.diagnostic();
    p.fault(0x4000_0000 | category, reason);
    p.fault(0x3800_0000 | category, reason);
}

impl<'a, H> Matrix<'a, H> {
    pub fn new(rows: &'a mut [Row<H>]) -> Self {
        Self { rows }
    }

    pub fn get(&self, slot: Slot) -> Option<&H> {
        self.rows.get(slot.node)?.get(slot.member)?.as_ref()
    }

    /// 1418A9D70. Preserve completed entries on failure for caller
    /// teardown. A nonfatal policy rejection is a separate outcome.
    pub fn initialize(
        &mut self,
        p: &mut impl Service<Handle = H>,
        policy: &Policy,
        clients: &[u32],
        subdevices: &[u32],
    ) -> Result<SetupOutcome, Failure> {
        let mut node = 0;
        while node < p.nodes() {
            if node >= NODES || node >= self.rows.len() || p.members() > MEMBERS {
                return Err(Failure::Bounds);
            }
            let mut member = 0;
            while member < p.members() {
                if member >= MEMBERS {
                    return Err(Failure::Bounds);
                }
                self.initialize_one(p, Slot { node, member })?;
                member += 1;
            }
            node += 1;
        }
        let members = p.members();
        if members > MEMBERS {
            return Err(Failure::Bounds);
        }
        Ok(policy.setup(p, members, clients, subdevices))
    }

    #[inline(never)]
    fn initialize_one(
        &mut self,
        p: &mut impl Service<Handle = H>,
        slot: Slot,
    ) -> Result<(), Failure> {
        let Slot { node, member } = slot;
        if p.filtered() && !matches!(p.descriptor(node).role, 0xb..=0x10 | 0x1d) {
            return Ok(());
        }
        if p.descriptor(node).flags & 0x0208_0000 != 0 {
            return Ok(());
        }
        let new = if p.state().0 != 0 {
            None
        } else {
            if self.get(slot).is_some() {
                return Ok(());
            }
            let allocated = p.construct(slot, CHANNEL);
            if allocated.is_none() {
                fault(p, 0x625da6, 0x5d0000);
            }
            allocated
        };
        let Some(h) = new.as_ref().or_else(|| self.get(slot)) else {
            fault(p, 0x972b52, 0x1b4e0000);
            return Err(Failure::Missing(slot));
        };
        p.fields(h).flags |= 1;
        if p.descriptor(node).flags & 8 != 0 {
            p.fields(h).flags_360 |= 1;
        }
        p.fields(h).flags |= 0x1000;
        p.fields(h).group_index = 0;
        if !self.start(p, h) {
            fault(p, 0x972b52, 0x1b630000);
            // Failure unpublishes even a reused child before detach.
            if let Some(child) = new.or_else(|| self.rows[node][member].take()) {
                self.detach(p, node, &child);
                p.destroy(self, child);
            }
            return Err(Failure::Initialization(slot));
        }
        if new.is_some() {
            self.rows[node][member] = new;
        }
        Ok(())
    }

    fn start(&self, p: &mut impl Service<Handle = H>, h: &H) -> bool {
        let seed = p.base().wrapping_sub(0xfe0000);
        // 1418D9E40 updates bit 1 using the post-callback flags.
        let ready = p.prepare(self, h, seed) && p.activate(self, h);
        let f = p.fields(h);
        f.flags = (f.flags & !2) | (u32::from(ready) << 1);
        ready
    }

    /// 1418AE500 iterates in member-major order. Virtual +20 takes
    /// mode 6. Its result does not short circuit later channels.
    pub fn dispatch(&self, p: &mut impl Service<Handle = H>) {
        let mut member = 0;
        while member < p.members() && member < MEMBERS {
            let mut node = 0;
            while node < p.nodes() && node < NODES {
                if member >= p.members() {
                    p.diagnostic();
                }
                if node < p.nodes()
                    && let Some(h) = self.get(Slot { node, member })
                {
                    if p.fields(h).flags & 1 == 0 {
                        p.diagnostic();
                    }
                    p.dispatch(h, 6);
                }
                node += 1;
            }
            member += 1;
        }
    }

    /// 1418B1532. Retain or delete according to the adapter state
    /// *after* cleanup. Later lists and paging channels have other owners.
    pub fn shutdown(&mut self, p: &mut impl Service<Handle = H>) {
        let mut node = 0;
        while node < p.nodes() && node < NODES {
            let mut member = 0;
            while member < p.members() && member < MEMBERS {
                if node < p.nodes()
                    && let Some(h) = self.get(Slot { node, member })
                {
                    self.detach(p, node, h);
                    if p.state().0 == 0
                        && let Some(owned) = self.rows[node][member].take()
                    {
                        p.destroy(self, owned);
                    }
                }
                member += 1;
            }
            node += 1;
        }
    }

    /// 1418DA290 and 140E00760. The mutex is released before raising
    /// IRQL. No virtual release or destructor runs under the node lock.
    #[inline(never)]
    fn detach(&self, p: &mut impl Service<Handle = H>, node: usize, h: &H) {
        p.wait();
        if p.current(h) {
            p.clear_current();
        }
        p.release();
        if node >= p.nodes() {
            p.diagnostic();
        }
        let irql = (node < p.nodes()).then(|| p.acquire_node(node));
        let f = p.fields(h);
        f.flags &= !2;
        if f.flags_360 & 16 != 0 {
            f.flags_360 &= !16;
            p.decrement_active();
        }
        if node >= p.nodes() {
            p.diagnostic();
        }
        let in_range = node < p.nodes();
        if let Some(old) = irql {
            // A shrinking provider cannot cancel a held lock.
            p.release_node(node, old);
        } else if in_range {
            p.diagnostic();
        }
        p.stop(self, h);
        let fields = p.fields(h);
        fields.clear_client();
        let index = fields.group_index;
        let (objects, provider) = p.cleanup(self, h);
        cleanup::finish(objects, provider, index);
    }
}

#[cfg(test)]
mod tests;
