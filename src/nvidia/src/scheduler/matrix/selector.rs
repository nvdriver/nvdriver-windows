//! E0E6E0. The matrix owns cached channels. A context owns a newly
//! constructed channel until publication or explicit retirement.
use super::{
    context::{self, Factory, Owned, Request},
    fault, Matrix, Slot, MEMBERS, NODES,
};
use crate::mmu::activation::Handles;

/// Live context fields. The provider serializes the context, owner
/// namespace and descriptor table until the selection is published.
#[derive(Default, Debug)]
pub struct Context {
    pub node: u32,
    pub kind: u32,
    pub flags_234: u16,
    pub flags_2d0: u32,
    pub requested: u32,
}

pub trait Selector: Factory {
    /// Re-read after callbacks. In particular, the fallback permission
    /// after a failed attempt can differ from its value on entry.
    fn context(&mut self) -> &mut Context;
}

#[must_use]
pub enum Choice<'a, H> {
    Cached {
        handle: &'a H,
        fallback: Option<context::Error>,
    },
    Private(Owned<H>),
}
impl<H> Choice<'_, H> {
    pub fn handle(&self) -> &H {
        match self {
            Self::Cached { handle, .. } => handle,
            Self::Private(owned) => owned.handle(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Bounds,
    Unavailable(u32),
    Empty(Option<context::Error>),
    Creation(context::Error),
}

impl<H> Matrix<'_, H> {
    /// Inline lookup at E0E74D and its out-of-line equivalent A4DF0.
    /// A diagnostic for an inactive member does not fail an in-bounds
    /// read. The provider must pin the whole eight-entry row.
    fn cached(&self, p: &mut impl Selector<Handle = H>) -> Option<&H> {
        let node = p.context().node as usize;
        let member = p.member();
        if member >= p.members() {
            p.diagnostic();
        }
        if node >= p.nodes() || node >= NODES || member >= MEMBERS {
            return None;
        }
        self.get(Slot { node, member })
    }

    #[inline(never)]
    pub fn select(
        &self,
        p: &mut impl Selector<Handle = H>,
        clients: &[Handles],
        suppress_descriptor: bool,
        force_group: bool,
    ) -> Result<Choice<'_, H>, Error> {
        let node = p.context().node as usize;
        if node >= NODES {
            return Err(Error::Bounds);
        }
        let flags = p.descriptor(node).flags;
        if flags & 1 != 0 {
            if p.context().flags_2d0 & 2 == 0 {
                fault(p, 0x5f67b4, 0x6bf0000);
                return Err(Error::Unavailable(0x6bf0000));
            }
            let cached = self.cached(p);
            if p.context().flags_234 & 8 != 0 {
                p.context().flags_234 &= !8;
                p.factory_report(0x385f67b4, 0x6b90000);
            }
            return choice(cached, None);
        }
        let required = flags & 0x40 != 0;
        if p.context().flags_234 & 8 == 0 {
            if !required && p.context().flags_2d0 & 2 != 0 {
                return choice(self.cached(p), None);
            }
            let reason = if required { 0x6d20000 } else { 0x6e80000 };
            fault(p, 0x5f67b4, reason);
            return Err(Error::Unavailable(reason));
        }
        let ctx = p.context();
        let request = Request {
            node: ctx.node as usize,
            context_node: ctx.node,
            kind: ctx.kind,
            flags_234: ctx.flags_234,
            requested: ctx.requested,
            suppress_descriptor,
            force_group,
        };
        let error = match request.create(self, p, clients) {
            Ok(channel) => return Ok(Choice::Private(channel)),
            Err(e) => e,
        };
        if required || p.context().flags_2d0 & 2 == 0 {
            fault(p, 0x5f67b4, if required { 0x6cd0000 } else { 0x7000000 });
            return Err(Error::Creation(error));
        }
        let cached = self.cached(p);
        p.context().flags_234 &= !8;
        p.factory_report(0x385f67b4, 0x6fb0000);
        choice(cached, Some(error))
    }
}

fn choice<H>(cached: Option<&H>, fallback: Option<context::Error>) -> Result<Choice<'_, H>, Error> {
    match cached {
        Some(handle) => Ok(Choice::Cached { handle, fallback }),
        None => Err(Error::Empty(fallback)),
    }
}
