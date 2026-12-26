//! Channel association at H.A58, distinct from the context list at H.30.
//! The owner pins the binding and list for the duration of the wait.
use super::membership::{Error, Link};
pub use crate::rmapi::process::cleanup::{Dispatch, Event, Objects};
pub use crate::rmapi::process::selection::Policy as Selection;

pub struct Association<'a> {
    links: &'a mut [Link],
    found: Option<usize>,
}

impl<'a> Association<'a> {
    /// Validate the locked list before exposing a removable node.
    pub fn new(links: &'a mut [Link], head: usize, node: usize) -> Result<Self, Error> {
        if node == head || node >= links.len() || head >= links.len() {
            return Err(Error::Index);
        }
        let mut i = links[head].next;
        for _ in 0..links.len() {
            if i == head {
                return Ok(Self { links, found: None });
            }
            if i == node {
                Link::validate(links, node)?;
                return Ok(Self {
                    links,
                    found: Some(node),
                });
            }
            i = links.get(i).ok_or(Error::Index)?.next;
        }
        Err(Error::Inconsistent)
    }
    fn remove(self) {
        if let Some(node) = self.found {
            Link::unlink(self.links, node);
        }
    }
}

pub trait Provider: Dispatch {
    /// v30. A nonzero binding stays pinned until v28 clears it.
    fn binding(&mut self) -> usize;
    fn role(&mut self) -> u32;
    /// 1418D50F0 waits indefinitely on the association's mutex.
    fn wait(&mut self, binding: usize) -> Association<'_>;
    fn unlock(&mut self);
    fn reference(&mut self, key: usize);
    fn dereference(&mut self, key: usize);
    fn store(&mut self, key: usize);
}

/// 14197F683. Called immediately after Fields::clear_client. Even a
/// list miss requires releasing the mutex and clearing the binding.
pub fn finish(objects: &mut Objects, p: &mut dyn Provider, group_index: u32) {
    if p.binding() != 0 {
        if p.role() != 1 && p.role() != 0x16 && p.role() != 0x17 {
            p.observe(objects, Event::Diagnostic);
        }
        let key = p.binding();
        p.wait(key).remove();
        p.unlock();
        replace(p, 0);
    }
    objects.release_channel(p, group_index);
}

/// At 141980660, acquire the new object before looking up the old one.
/// Keep H.910 visible throughout the old object's release, including
/// when both references identify the same object.
pub fn replace(p: &mut dyn Provider, key: usize) {
    if key != 0 {
        p.reference(key);
    }
    let old = p.binding();
    if old != 0 {
        p.dereference(old);
    }
    p.store(key);
}
