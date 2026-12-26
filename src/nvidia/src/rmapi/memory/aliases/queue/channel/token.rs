//! Optional backing for the token pointer at H+9A0. BDC80 runs before
//! queue acquisition. Class 2 references the returned class 3E limit.
use super::{Auxiliary, NvStatus};
use crate::{
    mmu::activation::Handles,
    rmapi::{
        memory::{aliases::Adapter, system},
        process::transport::{duplicate_packet, free_packet, map_packet, transition},
    },
};

const MEMORY: u32 = 0xff00_000c;
const ALIAS: u32 = 0xff1f_e314;

pub enum Call<'a> {
    Allocate(&'a mut [u8; 48]),
    Duplicate(&'a mut [u8; 28]),
    Alias(&'a mut [u8; 52]),
    Free(&'a mut [u8; 16]),
    Diagnostic,
}

/// The service consumes each packet synchronously in internal mode 1.
/// Its return is the final status. Only Allocate has output fields.
pub trait Provider {
    fn state(&self) -> (u8, u8);
    fn issue(&mut self, aux: &Auxiliary, call: Call<'_>) -> NvStatus;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Ownership,
    Backing(usize, Option<NvStatus>),
    Alias(usize, Option<NvStatus>),
}

fn send(p: &mut impl Provider, a: &Auxiliary, c: Call<'_>) -> Option<NvStatus> {
    if transition(p.state()) {
        return None;
    }
    let status = p.issue(a, c);
    if status != NvStatus::OK {
        p.issue(a, Call::Diagnostic);
    }
    Some(status)
}

fn free(p: &mut impl Provider, a: &Auxiliary, row: Handles, parent: u32, handle: u32) {
    let mut b = free_packet(row.client, parent, handle);
    if p.issue(a, Call::Free(&mut b)) != NvStatus::OK {
        p.issue(a, Call::Diagnostic);
    }
}

impl Auxiliary {
    /// Supply the channel's client rows, not the adapter member count.
    /// The same rows must remain pinned until rollback or retirement.
    #[inline(never)]
    pub fn bind_token(
        &mut self,
        p: &mut impl Provider,
        adapter: &Adapter,
        rows: &[Handles],
    ) -> Result<(), Failure> {
        let required = (1u64 << 43) | (1u64 << 63);
        if adapter.flags_3b6c & 8 == 0 || adapter.policy.capabilities & required != required {
            return Ok(());
        }
        if self.notification != 0 || self.memory != 0 || rows.is_empty() || rows.len() > 8 {
            return Err(Failure::Ownership);
        }
        let first = rows[0];
        let mut b = system::packet(first, MEMORY, 0x1010, 0xfff);
        let status = send(p, self, Call::Allocate(&mut b));
        if status != Some(NvStatus::OK) {
            return Err(Failure::Backing(0, status));
        }
        let cpu = u64::from_le_bytes(b[24..32].try_into().unwrap());
        let limit = u64::from_le_bytes(b[32..40].try_into().unwrap());

        for (i, row) in rows.iter().enumerate().skip(1) {
            let mut b = duplicate_packet(row.client, row.device, MEMORY, first.client, MEMORY);
            let status = send(p, self, Call::Duplicate(&mut b));
            if status != Some(NvStatus::OK) {
                for &old in rows[..i].iter().rev() {
                    free(p, self, old, old.device, MEMORY);
                }
                return Err(Failure::Backing(i, status));
            }
        }
        for (i, row) in rows.iter().enumerate() {
            let mut b = map_packet(row.client, ALIAS, 0x2000_0000, MEMORY, limit);
            let status = send(p, self, Call::Alias(&mut b));
            if status != Some(NvStatus::OK) {
                for &old in rows[..i].iter().rev() {
                    free(p, self, old, old.client, ALIAS);
                }
                for &old in rows {
                    free(p, self, old, old.device, MEMORY);
                }
                return Err(Failure::Alias(i, status));
            }
        }
        self.cpu = cpu;
        self.mapped = cpu.wrapping_add(0x18);
        self.memory = MEMORY;
        self.notification = ALIAS;
        Ok(())
    }

    /// A failure before transfer to Channel still owns both resources.
    /// The ordinary single-client channel uses the same retirement in
    /// Channel::finish after queue storage is retired.
    pub fn withdraw_token(
        &mut self,
        p: &mut impl Provider,
        rows: &[Handles],
    ) -> Result<(), Failure> {
        if rows.is_empty() || rows.len() > 8 {
            return Err(Failure::Ownership);
        }
        retire(
            self,
            rows,
            |a| a,
            |a, row, parent, h| free(p, a, row, parent, h),
        );
        Ok(())
    }
}

// E4B946..98F leaves each handle visible until its last free returns.
// The caller provides either the incomplete acquisition or the channel.
pub(super) fn retire<T>(
    owner: &mut T,
    rows: &[Handles],
    state: fn(&mut T) -> &mut Auxiliary,
    mut release: impl FnMut(&T, Handles, u32, u32),
) {
    let alias = state(owner).notification;
    if alias != 0 {
        for &row in rows {
            release(owner, row, row.client, alias);
        }
        state(owner).notification = 0;
    }
    let memory = state(owner).memory;
    if memory != 0 {
        for &row in rows {
            release(owner, row, row.device, memory);
        }
        let a = state(owner);
        a.memory = 0;
        a.cpu = 0;
        a.mapped = 0;
    }
}
