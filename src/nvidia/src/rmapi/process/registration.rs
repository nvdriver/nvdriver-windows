//! Independent channel setup after the optional selector in 197ECB0.
//! The class-70 handle and its alias have separate commit points and
//! different parents on rollback. Neither owns the adapter extent.
use super::{cleanup::Objects, transport, NvStatus};
use crate::scheduler::schedule::Dispatch;

const ADDRESS_SPACE: u32 = 0xff00_0010;

pub enum Call<'a> {
    Auxiliary(&'a mut [u8; 44]),
    Map(&'a mut [u8; 52]),
    Free(&'a mut [u8; 16]),
    /// Return the status reread after the diagnostic. None denotes an
    /// argument diagnostic without an active response packet.
    Diagnostic(Option<NvStatus>),
}

pub trait Provider {
    fn adapter_state(&self) -> (u8, u8);
    fn alias(&self) -> u32;
    /// Dispatch synchronously with option one. Free uses objects.backing
    /// and the parent from its packet. Return the resulting packet status.
    fn registration(&mut self, objects: &Objects, extent: u64, call: Call<'_>) -> NvStatus;
}

pub(super) trait Rows {
    fn transition_state(&self) -> (u8, u8);
    fn issue(&mut self, extent: u64, call: Call<'_>) -> NvStatus;
}

struct Channel<'a, P>(&'a mut P, &'a Objects);
impl<P: Provider> Rows for Channel<'_, P> {
    fn transition_state(&self) -> (u8, u8) {
        self.0.adapter_state()
    }
    fn issue(&mut self, extent: u64, call: Call<'_>) -> NvStatus {
        self.0.registration(self.1, extent, call)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Inherited,
    Allocate(Dispatch),
    Map(Dispatch),
}

fn accepted(result: Option<NvStatus>) -> Result<(), Dispatch> {
    match result {
        Some(NvStatus::OK) => Ok(()),
        Some(status) => Err(Dispatch::Returned(status)),
        None => Err(Dispatch::Blocked),
    }
}

impl Objects {
    /// 197F0A9. Requires the adapter extent at D558 and a pinned namespace.
    /// On failure keep previously published handles for release_channel.
    pub fn register_channel(
        &mut self,
        p: &mut impl Provider,
        extent: &mut u64,
    ) -> Result<(), Error> {
        if self.inherited {
            return Err(Error::Inherited);
        }
        let n = self.counts().0;
        // 195E461 always uses the first physical row. 195E136 tests the
        // active count before the first map, even on the same namespace.
        accepted(transport::auxiliary(
            &mut Channel(p, self),
            &self.rows[..n.max(1)],
            ADDRESS_SPACE,
            0x70,
            0x10000,
            extent,
        ))
        .map_err(Error::Allocate)?;
        self.device_child = ADDRESS_SPACE;
        let alias = p.alias();
        accepted(transport::map(
            &mut Channel(p, self),
            &self.rows[..n],
            alias,
            0x2000_0000,
            ADDRESS_SPACE,
            *extent,
        ))
        .map_err(Error::Map)?;
        self.client_child = p.alias();
        Ok(())
    }
}

use super::{provision, selection};
use crate::{
    rmapi::memory::aliases::queue::channel::{group, Auxiliary},
    scheduler::matrix::{Fields, Slot},
};

#[derive(Debug, PartialEq, Eq)]
pub enum PrepareError {
    Namespace(provision::Error),
    Selection(selection::Error),
    Registration(Error),
    Group(group::Error),
}

impl Fields {
    /// 197ECB0 independent branch. Requires initialized, pinned storage,
    /// a stable adapter identity and the channel's own group. Inherited
    /// channels use Objects::inherit instead. Virtual +10 is a separate
    /// activation step and must only run on success.
    pub fn prepare_independent(
        &self,
        slot: Slot,
        seed: u32,
        objects: &mut Objects,
        group: &mut Auxiliary,
        extent: &mut u64,
        p: &mut (impl selection::Provider + Provider + group::Provider),
    ) -> Result<(), PrepareError> {
        if objects.inherited || !group.fresh_group() {
            return Err(PrepareError::Group(group::Error::Ownership));
        }
        self.open_namespace(slot, seed, objects, p)
            .map_err(PrepareError::Namespace)?;
        objects.select(p).map_err(PrepareError::Selection)?;
        objects
            .register_channel(p, extent)
            .map_err(PrepareError::Registration)?;
        let setup = group::Setup {
            rows: &objects.rows[..objects.counts().0],
            member: slot.member as u16,
            ordinal: slot.node as u16,
            index: self.group_index as i32,
            object: objects.backing,
            kind: p.kind(),
            version: p.version(),
        };
        group.bind_group(p, setup).map_err(PrepareError::Group)
    }
}
