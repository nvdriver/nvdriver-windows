//! Optional C637 and C638 objects at 14195EDC0. The first marker
//! commits before the query. An identical retry tests only that marker.
use super::{
    cleanup::Objects,
    provision::{self, Parameters},
    NvStatus,
};
use crate::{
    rmapi::memory::{control, put, word},
    scheduler::schedule::Dispatch,
};

pub trait Policy {
    fn configured(&self) -> bool;
    /// Capability 53 and the corresponding global setting.
    fn suppress_child(&self) -> bool;
}

pub trait Provider: provision::Provider + Policy {
    fn selector(&self) -> u32;
    fn control(&mut self, objects: &Objects, event: control::Event<'_>) -> NvStatus;
    fn report(&mut self, objects: &Objects, category: u32, reason: u32);
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Primary(provision::Error),
    Query(Dispatch),
    Secondary(provision::Error),
}

const PRIMARY: u32 = 0xff1f0000;
const SECONDARY: u32 = 0xff1f0001;
const QUERY: u32 = 0xc6370104;

impl Objects {
    /// 14197F032. No local rollback. Normal channel cleanup consumes
    /// the markers and their corresponding row counts.
    pub fn select(&mut self, p: &mut impl Provider) -> Result<(), Error> {
        let selector = p.selector();
        let result = self.select_objects(p, selector);
        if result.is_err() {
            p.diagnostic(self, None);
            for category in [0x40f54821, 0x38f54821] {
                p.report(self, category, 0xb00000);
            }
        }
        result
    }

    #[inline(never)]
    fn select_objects(&mut self, p: &mut impl Provider, selector: u32) -> Result<(), Error> {
        if self.markers[0] != u32::MAX && self.markers[0] != selector {
            p.diagnostic(self, None);
        }
        if selector == u32::MAX || self.markers[0] == selector {
            return Ok(());
        }
        if !p.configured() {
            p.diagnostic(self, None);
        }
        self.create_column(p, false, selector)?;
        self.markers[0] = selector;
        if p.suppress_child() {
            return Ok(());
        }
        self.check_client(p);
        let mut data = [0; 364];
        let outcome = control::issue(
            p.state(),
            self.rows[0].client,
            PRIMARY,
            QUERY,
            &mut data,
            |event| p.control(self, event),
        );
        if !outcome.accepted() {
            return Err(Error::Query(outcome));
        }
        self.create_column(p, true, word(&data, 4))?;
        self.markers[1] = word(&data, 4);
        Ok(())
    }

    /// Parameters are in/out across the column. Rebuild the request
    /// and check the adapter's transition state for every row.
    fn create_column(
        &mut self,
        p: &mut impl Provider,
        secondary: bool,
        value: u32,
    ) -> Result<(), Error> {
        let mut params = [0; 16];
        put(&mut params, 8, value);
        let mut i = 0;
        while i < self.counts().0 {
            let row = self.rows[i];
            let words = if secondary {
                [row.client, PRIMARY, SECONDARY, 0xc638]
            } else {
                [row.client, row.subdevice, PRIMARY, 0xc637]
            };
            if let Err(e) = self.class(p, words, Parameters::Bytes(&mut params)) {
                self.markers[usize::from(secondary)] = u32::MAX;
                return Err(if secondary {
                    Error::Secondary(e)
                } else {
                    Error::Primary(e)
                });
            }
            i += 1;
        }
        Ok(())
    }
}
