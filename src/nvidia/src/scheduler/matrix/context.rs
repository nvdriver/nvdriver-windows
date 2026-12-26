//! Context-owned physical channel factory at 1418A73F0. Unlike
//! startup, an existing adapter slot does not suppress this allocation.
use super::{fault, Allocation, Fields, Matrix, Service, Slot, CHANNEL, MEMBERS, NODES};
use crate::{mmu::activation::Handles, scheduler::geometry::Ordinary};

pub trait Factory: Service {
    /// X.v38(). The factory repeats this lookup when selecting a client.
    fn member(&mut self) -> usize;
    /// Zeroed storage constructed with X.78 as the channel owner.
    fn construct_owned(&mut self, slot: Slot, allocation: Allocation) -> Option<Self::Handle>;
    fn factory_report(&mut self, category: u32, reason: u32);
}

#[derive(Clone, Copy)]
pub struct Request {
    pub node: usize,
    /// X.80 can differ from the requested node.
    pub context_node: u32,
    pub kind: u32,
    pub flags_234: u16,
    pub requested: u32,
    pub suppress_descriptor: bool,
    pub force_group: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Bounds,
    Allocation,
    Initialization,
}

#[must_use]
pub struct Owned<H> {
    node: usize,
    handle: H,
}

impl<H> Owned<H> {
    pub fn handle(&self) -> &H {
        &self.handle
    }

    /// After quiescence. Leave the adapter's matrix slot untouched.
    pub fn retire(self, m: &Matrix<'_, H>, p: &mut impl Service<Handle = H>) {
        m.detach(p, self.node, &self.handle);
        p.destroy(m, self.handle);
    }
}

impl Fields {
    /// Apply the acquired identity before E49D70 chooses sizing and
    /// retries. A diagnosed zero client cannot select private backing.
    pub fn queue_sizing(&self, mut input: Ordinary) -> Ordinary {
        input.active = self.client != 0;
        input.channel_flags = self.flags;
        input.requested = self.requested;
        input
    }

    /// 14197F66F. A zero override leaves the original request intact.
    pub fn clear_client(&mut self) {
        if self.client != 0 {
            self.client = 0;
            self.requested = 0;
        }
    }
}

impl Request {
    fn configure(self, f: &mut Fields) {
        let mut flags = f.flags & !(1 | 0x2000 | 0x10000);
        if !matches!(self.kind, 0 | 1 | 9) {
            flags |= 0x400;
        }
        if self.kind == 0 {
            flags |= 0x800;
            if self.node as u32 != self.context_node {
                flags |= 0x8000;
            }
        }
        if (5..=7).contains(&self.kind) {
            flags |= 0x2000;
        }
        flags |= u32::from(self.flags_234 & 0x2000) << 3;
        f.flags = flags;
    }

    /// The caller pins the process namespace, descriptor table and
    /// owner throughout both member lookups and all nested callbacks.
    #[inline(never)]
    pub fn create<H>(
        self,
        m: &Matrix<'_, H>,
        p: &mut impl Factory<Handle = H>,
        clients: &[Handles],
    ) -> Result<Owned<H>, Error> {
        let member = p.member();
        if self.node >= NODES
            || member >= MEMBERS
            || (self.flags_234 & 8 != 0 && !(1..=MEMBERS).contains(&clients.len()))
        {
            return Err(Error::Bounds);
        }
        let slot = Slot {
            node: self.node,
            member,
        };
        let Some(handle) = p.construct_owned(slot, CHANNEL) else {
            fault(p, 0x625da6, 0x5d0000);
            p.factory_report(0x38972b52, 0x1bb20000);
            return Err(Error::Allocation);
        };
        let owned = Owned {
            node: self.node,
            handle,
        };
        let h = owned.handle();
        self.configure(p.fields(h));
        let desc = p.descriptor(self.node);
        if desc.flags & 8 != 0 {
            p.fields(h).flags_360 |= 1;
        }
        if self.flags_234 & 8 != 0 {
            let i = p.member();
            let Some(row) = clients.get(if clients.len() == 1 { 0 } else { i }) else {
                p.diagnostic();
                owned.retire(m, p);
                return Err(Error::Bounds);
            };
            if row.client == 0 {
                p.diagnostic();
            }
            if p.fields(h).client != 0 {
                p.diagnostic();
            }
            let f = p.fields(h);
            f.client = row.client;
            f.flags |= 4;
            if !matches!(self.kind, 0 | 9) {
                if self.suppress_descriptor {
                    p.fields(h).flags &= !0x180;
                } else {
                    let low = (p.descriptor(self.node).flags & 0x100) >> 1;
                    let f = p.fields(h);
                    f.flags = (f.flags & !0x80) | low;
                    let high = (p.descriptor(self.node).flags & 0x800) >> 3;
                    let f = p.fields(h);
                    f.flags = (f.flags & !0x100) | high;
                }
            }
            let f = p.fields(h);
            if self.force_group || self.kind == 1 || !matches!(desc.role, 1 | 0x16..=0x18 | 0x24) {
                f.flags |= 0x1000;
            }
            f.group_index = 0;
            f.requested = self.requested;
            if self.flags_234 & 0x100 != 0 {
                f.flags |= 8;
            }
        }
        if !m.start(p, h) {
            owned.retire(m, p);
            p.factory_report(0x38972b52, 0x1bfe0000);
            return Err(Error::Initialization);
        }
        Ok(owned)
    }
}

impl Fields {
    /// Begin independent 197ECB0 provisioning using the same captured
    /// process override and role flags as the channel factory.
    pub fn open_namespace(
        &self,
        slot: Slot,
        seed: u32,
        objects: &mut crate::rmapi::process::cleanup::Objects,
        p: &mut impl crate::rmapi::process::provision::Provider,
    ) -> Result<(), crate::rmapi::process::provision::Error> {
        objects.open(p, slot, self.flags, self.client, seed)
    }
}
