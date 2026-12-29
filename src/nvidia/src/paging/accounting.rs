//! 621.01 14199d310. Residency membership is a separate byte. The
//! caller serializes the transaction and retains live adapter and
//! process owners for the duration of the operation.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counters {
    pub current: u64,
    pub outgoing_bytes: u64,
    pub outgoing_count: u64,
    pub incoming_bytes: u64,
    pub incoming_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Incoming,
    Outgoing,
    Fill,
    Discard,
    Local,
}

/// Effective enabled owner. The process lookup may be overridden by
/// an explicit type-one association, even if that resolves to None.
pub struct Owner<'a> {
    pub identity: u64,
    pub counters: &'a mut Counters,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Charge {
    pub active: bool,
    pub association: u64,
}

impl Counters {
    fn adjust(&mut self, mode: Mode, bytes: u64) {
        match mode {
            Mode::Incoming | Mode::Fill => self.current = self.current.wrapping_add(bytes),
            Mode::Outgoing | Mode::Discard => self.current = self.current.wrapping_sub(bytes),
            Mode::Local => {}
        }
    }

    fn statistics(&mut self, mode: Mode, bytes: u64) {
        match mode {
            Mode::Incoming => {
                self.incoming_bytes = self.incoming_bytes.wrapping_add(bytes);
                self.incoming_count = self.incoming_count.wrapping_add(1);
            }
            Mode::Outgoing => {
                self.outgoing_bytes = self.outgoing_bytes.wrapping_add(bytes);
                self.outgoing_count = self.outgoing_count.wrapping_add(1);
            }
            _ => {}
        }
    }
}

impl Charge {
    /// Return the transition for the optional RM update. Only an
    /// enabled owner may supply the retained association. Never use
    /// the retained value to choose the current accounting owner.
    pub fn update(
        &mut self,
        mode: Mode,
        bytes: u64,
        adapter: &mut Counters,
        owner: Option<Owner<'_>>,
    ) -> bool {
        if self.association == 0 {
            if let Some(owner) = &owner {
                self.association = owner.identity;
            }
        }
        let active = match mode {
            Mode::Incoming | Mode::Fill => true,
            Mode::Outgoing | Mode::Discard => false,
            Mode::Local => return false,
        };
        if active == self.active {
            return false;
        }
        adapter.adjust(mode, bytes);
        if let Some(owner) = owner {
            owner.counters.adjust(mode, bytes);
            owner.counters.statistics(mode, bytes);
        }
        adapter.statistics(mode, bytes);
        self.active = active;
        true
    }

    /// 140dfecec..dfed15. The final release only adjusts the adapter.
    pub fn finalize(&mut self, bytes: u64, adapter: &mut Counters) {
        if self.active {
            adapter.current = adapter.current.wrapping_sub(bytes);
            self.active = false;
        }
    }
}
