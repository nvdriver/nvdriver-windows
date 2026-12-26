//! E0E350. The context publishes its primary before dispatch. A callback
//! can change that slot, so subsequent writes use the new identity.
use super::{
    selector::{self, Choice, Selector},
    Matrix, Row,
};
use crate::mmu::activation::Handles;

pub struct Tables<'a, H> {
    pub first: &'a Row<H>,
    pub second: &'a Row<H>,
    pub version: u32,
    pub alternate: bool,
}

#[must_use]
pub enum Source<'a, H> {
    Selected(Choice<'a, H>),
    Member(&'a H),
}
impl<H> Source<'_, H> {
    pub fn handle(&self) -> &H {
        match self {
            Self::Selected(choice) => choice.handle(),
            Self::Member(h) => h,
        }
    }
}

pub struct Primary<'a, H> {
    pub current: Option<Source<'a, H>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Selection(selector::Error),
    MissingMember,
}

/// The caller retains responsibility for any displaced private channel.
/// The error describes initial selection even if a callback changes the slot.
#[must_use]
pub struct Update<'a, H> {
    pub displaced: Option<Source<'a, H>>,
    pub error: Option<Error>,
}

pub trait Provider: Selector {
    fn token(&mut self) -> u64;
    fn report_missing(
        &mut self,
        slot: &mut Primary<'_, Self::Handle>,
        code: u32,
        level: u32,
        status: u32,
        token: u64,
    );
    /// O.vA8(). Keep the owner pinned across both reads.
    fn owner_context(&mut self) -> Option<u64>;
    fn suppress(&mut self, owner_context: u64) -> bool;
    /// Evaluate the configured diagnostic policy. Only the returning
    /// paths continue to the slot reload.
    fn review(&mut self);
    /// A provider permitting reentrant replacement must transfer the old
    /// source to its retirement path before returning.
    fn dispatch_primary(&mut self, slot: &mut Primary<'_, Self::Handle>) {
        if let Some(source) = &slot.current {
            self.dispatch(source.handle(), 2);
        }
    }
    fn extra(&self) -> u32;
    fn apply(&mut self, handle: &Self::Handle, value: u32);
}

impl<'a, H> Tables<'a, H> {
    fn borrow(&self, p: &mut impl Provider<Handle = H>) -> Result<Source<'a, H>, Error> {
        let zero = p.context().kind == 0;
        if !zero && self.version == 0 {
            p.diagnostic();
        }
        let regular = zero || (self.version >= 0x2100 && p.context().kind == 9);
        if !regular && p.context().kind != 1 {
            p.diagnostic();
        }
        let index = p.member();
        if index >= p.members() {
            p.diagnostic();
        }
        let first = if regular {
            !self.alternate
        } else {
            p.filtered()
        };
        let row = if first { self.first } else { self.second };
        row.get(index)
            .and_then(Option::as_ref)
            .map(Source::Member)
            .ok_or(Error::MissingMember)
    }
}

impl<'a, H> Primary<'a, H> {
    /// Serialize publication with selection and pin both adapter tables
    /// while the primary or a displaced borrow is retained.
    #[inline(never)]
    pub fn publish(
        &mut self,
        matrix: &'a Matrix<'_, H>,
        p: &mut impl Provider<Handle = H>,
        clients: &[Handles],
        tables: Tables<'a, H>,
    ) -> Update<'a, H> {
        if self.current.is_some() {
            p.diagnostic();
        }
        let direct = p.context().flags_2d0 & 4 != 0;
        let selected = if direct {
            tables.borrow(p)
        } else {
            matrix
                .select(p, clients, false, false)
                .map(Source::Selected)
                .map_err(Error::Selection)
        };
        let displaced = self.current.take();
        let error = match selected {
            Ok(source) => {
                self.current = Some(source);
                None
            }
            Err(e) => {
                let token = p.token();
                p.report_missing(self, 0x2000_080f, 1, 0xc000_000d, token);
                p.diagnostic();
                if direct
                    || (p.owner_context().is_some()
                        && !p.owner_context().is_some_and(|o| p.suppress(o)))
                {
                    p.review();
                }
                Some(e)
            }
        };
        if !direct {
            self.activate(p);
        }
        Update { displaced, error }
    }

    fn activate(&mut self, p: &mut impl Provider<Handle = H>) {
        let Some(source) = &self.current else { return };
        let f = p.fields(source.handle());
        if f.flags & 1 != 0 {
            return;
        }
        if f.flags & 0x80 != 0 {
            f.flags |= 0x10;
        } else {
            p.dispatch_primary(self);
        }
        if let Some(source) = &self.current {
            let value = p.extra();
            if value != 0 {
                p.apply(source.handle(), value);
            }
        }
    }
}
