//! E10710. The context is serialized throughout retirement. The primary's
//! list lock covers unlink, not the subsequent decision to destroy it.
use super::{
    membership::{self, Registry},
    primary::{Primary, Source},
    selector::Choice,
    Matrix,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Primary,
    Secondary,
    First,
    Last,
}

pub trait Retirement: Registry {
    type Endpoint: Copy;
    type Object;
    fn embedded(&mut self);
    fn descriptors(&mut self);
    fn device(&mut self) -> Self::Endpoint;
    fn service(&mut self, device: Self::Endpoint) -> Self::Endpoint;
    fn unregister(&mut self, service: Self::Endpoint);
    fn attached(&mut self) -> bool;
    fn owner_service(&mut self) -> Self::Endpoint;
    fn observer(&mut self, service: Self::Endpoint) -> Option<Self::Endpoint>;
    fn notify(&mut self, observer: Self::Endpoint);
    fn listener(&mut self, device: Self::Endpoint) -> Option<Self::Endpoint>;
    fn disconnect(&mut self, listener: Self::Endpoint);
    /// Acquire the current H.40 after the queued lock has been released.
    fn members_now(&self, h: &Self::Handle) -> u32;
    fn report_secondary(&mut self, category: u32, reason: u32, h: &Self::Handle);
    fn delete(&mut self, object: Self::Object);
    /// Clear the externally visible slot after its final callback.
    /// Keep the context serialized throughout ownership transfer.
    fn clear(&mut self, slot: Slot);
}

/// The two ancillary objects are independent of both channel slots.
#[must_use]
pub struct Context<'a, H, T> {
    pub primary: Primary<'a, H>,
    pub secondary: Option<Choice<'a, H>>,
    pub first: Option<T>,
    pub last: Option<T>,
}

/// Cleared handles for which no deletion occurred. A private handle
/// with remaining contexts must stay live in its owning namespace.
/// A secondary left in the context is still in its original slot.
#[must_use]
pub struct Retained<'a, H> {
    pub primary: Option<Source<'a, H>>,
    pub secondary: Option<Choice<'a, H>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Membership(membership::Error),
    LostEndpoint,
    Borrowed,
}

fn disconnect(p: &mut impl Retirement) -> Result<(), Error> {
    p.embedded();
    p.descriptors();
    let device = p.device();
    let service = p.service(device);
    p.unregister(service);
    if p.attached() {
        p.diagnostic();
    }
    let owner = p.owner_service();
    if p.observer(owner).is_some() {
        let owner = p.owner_service();
        let target = p.observer(owner).ok_or(Error::LostEndpoint)?;
        p.notify(target);
    }
    let device = p.device();
    if p.listener(device).is_some() {
        let device = p.device();
        let target = p.listener(device).ok_or(Error::LostEndpoint)?;
        p.disconnect(target);
    }
    Ok(())
}

impl<'a, H, T> Context<'a, H, T> {
    /// Retire a quiesced context. Pin all endpoints through their last
    /// use. A borrowed channel cannot transfer ownership to this caller.
    #[inline(never)]
    pub fn retire(
        &mut self,
        matrix: &Matrix<'_, H>,
        p: &mut impl Retirement<Handle = H, Object = T>,
    ) -> Result<Retained<'a, H>, Error> {
        disconnect(p)?;
        let had_primary = self.primary.current.is_some();
        self.primary.unlink(p).map_err(Error::Membership)?;
        let ordinary = p.context().flags_2d0 & 4 == 0;
        let release = ordinary
            && self.primary.current.as_ref().is_none_or(|source| {
                let h = source.handle();
                p.fields(h).flags & 1 == 0 && p.members_now(h) == 0
            });
        let mut retained = Retained {
            primary: None,
            secondary: None,
        };
        if release {
            if self
                .primary
                .current
                .as_ref()
                .is_some_and(|s| !matches!(s, Source::Selected(Choice::Private(_))))
            {
                return Err(Error::Borrowed);
            }
            if self.secondary.is_some() {
                retained.secondary = self.release_secondary(matrix, p)?;
                p.clear(Slot::Secondary);
            }
            if let Some(Source::Selected(Choice::Private(owned))) = self.primary.current.take() {
                owned.retire(matrix, p);
            }
        } else {
            retained.primary = self.primary.current.take();
        }
        if had_primary {
            p.clear(Slot::Primary);
        }
        if let Some(object) = self.first.take() {
            p.delete(object);
            p.clear(Slot::First);
        }
        if let Some(object) = self.last.take() {
            p.delete(object);
            p.clear(Slot::Last);
        }
        Ok(retained)
    }

    fn release_secondary(
        &mut self,
        matrix: &Matrix<'_, H>,
        p: &mut impl Retirement<Handle = H>,
    ) -> Result<Option<Choice<'a, H>>, Error> {
        let Some(secondary) = &self.secondary else {
            return Ok(None);
        };
        let h = secondary.handle();
        if p.members_now(h) != 0 {
            p.diagnostic();
        }
        if p.fields(h).flags & 1 != 0 {
            p.diagnostic();
        }
        if p.context().flags_2d0 & 4 != 0 {
            p.diagnostic();
        }
        // 18B0A00 rechecks bit zero even after the caller's diagnostics.
        if p.fields(h).flags & 1 != 0 {
            p.diagnostic();
            p.report_secondary(0x4097_2b52, 0x1c18_1000, h);
            p.report_secondary(0x3897_2b52, 0x1c18_1000, h);
            return Ok(self.secondary.take());
        }
        if !matches!(secondary, Choice::Private(_)) {
            return Err(Error::Borrowed);
        }
        if let Some(Choice::Private(owned)) = self.secondary.take() {
            owned.retire(matrix, p);
        }
        Ok(None)
    }
}
