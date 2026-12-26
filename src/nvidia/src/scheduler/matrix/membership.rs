//! Context membership in a physical channel. The provider pins one
//! index for the H.30 sentinel and one for each intrusive X.38 node.
//! H.40 counts linked contexts, independently of object references.
use super::{
    primary::{Primary, Provider, Tables, Update},
    Matrix,
};
use crate::mmu::activation::Handles;
use core::sync::atomic::{AtomicU32, Ordering};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Link {
    pub next: usize,
    pub previous: usize,
}

impl Link {
    pub(super) fn validate(links: &[Link], node: usize) -> core::result::Result<(), Error> {
        let Link { next, previous } = links[node];
        if links.get(next).map(|l| l.previous) != Some(node)
            || links.get(previous).map(|l| l.next) != Some(node)
        {
            return Err(Error::Inconsistent);
        }
        Ok(())
    }

    pub(super) fn unlink(links: &mut [Link], node: usize) {
        let Link { next, previous } = links[node];
        links[previous].next = next;
        links[next].previous = previous;
        links[node] = Link::detached(node);
    }

    pub const fn detached(index: usize) -> Self {
        Self {
            next: index,
            previous: index,
        }
    }
}

/// Storage shared by all contexts using this channel. The provider
/// selects the node of the calling context while holding H.318.
pub struct Members<'a> {
    pub links: &'a mut [Link],
    pub count: &'a AtomicU32,
    pub head: usize,
    pub node: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Index,
    Inconsistent,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    NoPrimary,
    Unchanged,
    Changed,
}

pub type Result = core::result::Result<Change, Error>;

pub trait Registry: Provider {
    fn channel_node(&self, h: &Self::Handle) -> u16;
    /// Acquire H.318 with KeAcquireInStackQueuedSpinLock and a fresh
    /// stack handle. Release it with the same handle on every exit.
    /// The diagnostic supplied inside this guard runs at DISPATCH_LEVEL.
    fn with_members<T>(
        &mut self,
        h: &Self::Handle,
        change: impl FnOnce(Members<'_>, &mut dyn FnMut()) -> T,
    ) -> T;
}

impl Members<'_> {
    fn check(&self) -> core::result::Result<(), Error> {
        if self.head == self.node || self.head >= self.links.len() || self.node >= self.links.len()
        {
            Err(Error::Index)
        } else {
            Ok(())
        }
    }
    /// DFFB10 appends to the tail. A duplicate diagnoses and retests
    /// the forward link before changing the list.
    pub fn insert(&mut self, diagnostic: &mut dyn FnMut()) -> Result {
        self.check()?;
        let node = self.node;
        if self.links[node].next != node {
            diagnostic();
            if self.links[node].next != node {
                return Ok(Change::Unchanged);
            }
        }
        let tail = self.links[self.head].previous;
        if tail == node || self.links.get(tail).map(|l| l.next) != Some(self.head) {
            return Err(Error::Inconsistent);
        }
        self.links[node] = Link {
            next: self.head,
            previous: tail,
        };
        self.links[tail].next = node;
        self.links[self.head].previous = node;
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(Change::Changed)
    }

    /// DFFD90 restores the detached node before decrementing H.40.
    /// Reject inconsistent neighbors before either write.
    pub fn remove(&mut self, diagnostic: &mut dyn FnMut()) -> Result {
        self.check()?;
        let node = self.node;
        if self.links[node].next == node {
            diagnostic();
            if self.links[node].next == node {
                return Ok(Change::Unchanged);
            }
        }
        Link::validate(self.links, node)?;
        Link::unlink(self.links, node);
        self.count.fetch_sub(1, Ordering::SeqCst);
        Ok(Change::Changed)
    }
}

#[must_use]
pub struct Registration<'a, H> {
    pub publication: Update<'a, H>,
    pub membership: Result,
}

impl<'a, H> Primary<'a, H> {
    /// E0DF31..51. Link the final primary, including borrowed and
    /// deferred channels, before invoking the context's next callback.
    #[inline(never)]
    pub fn publish_and_link(
        &mut self,
        matrix: &'a Matrix<'_, H>,
        p: &mut impl Registry<Handle = H>,
        clients: &[Handles],
        tables: Tables<'a, H>,
    ) -> Registration<'a, H> {
        let publication = self.publish(matrix, p, clients, tables);
        let membership = self.link(p);
        Registration {
            publication,
            membership,
        }
    }

    pub fn link(&self, p: &mut impl Registry<Handle = H>) -> Result {
        let Some(source) = &self.current else {
            return Ok(Change::NoPrimary);
        };
        let h = source.handle();
        if u32::from(p.channel_node(h)) != p.context().node {
            p.diagnostic();
        }
        p.with_members(h, |mut members, diagnostic| members.insert(diagnostic))
    }

    /// E10877. Unlinking neither retires the channel nor clears X.2C8.
    pub fn unlink(&self, p: &mut impl Registry<Handle = H>) -> Result {
        let Some(source) = &self.current else {
            return Ok(Change::NoPrimary);
        };
        p.with_members(source.handle(), |mut members, diagnostic| {
            members.remove(diagnostic)
        })
    }
}
