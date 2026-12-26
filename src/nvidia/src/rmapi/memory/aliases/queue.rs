//! 140E49D70 through 140E4A2E2. Ordinary class-backed queues. The
//! application-visible channel and index have separate lifetimes.
use super::{
    buffer::{Buffer, Call, Directory, Provider, Retirement, Route, Source},
    free_packet, transition, Adapter, Failure, Handles, NvStatus,
};
use crate::scheduler::geometry::{Geometry, Ordinary, ROWS};

use crate::scheduler::indices::{Access, Bank, Operation};

pub mod channel;
const HANDLE: u32 = 0xff00_000d;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Geometry,
    Route,
    Acquisition(Failure),
    MissingCpu,
    Mapping(Failure),
}

/// The provider holds the allocation under the channel's own RM client
/// until the buffer is unmapped and its original handle is freed.
pub trait Storage: Provider {
    fn system(&mut self, q: &Queue, packet: &mut [u8; 48]) -> NvStatus;
    fn release(&mut self, q: &Queue, packet: &mut [u8; 16]) -> NvStatus;
}

#[derive(Debug)]
#[must_use]
pub struct Queue {
    pub buffer: Buffer,
    pub class: u32,
    pub slots: u32,
    pub rows: u32,
    pub logical: u32,
    /// Published only after partitioning. The queue is not enabled here.
    pub geometry: Option<Geometry>,
    source: Source,
    active: bool,
    role: u32,
    descriptor_flags: u32,
    index: Option<u32>,
}

pub struct Request {
    pub channel: Handles,
    pub dma: u32,
    pub class: u32,
    pub sizing: Ordinary,
}

impl Request {
    /// Always return the partial owner. A failed attempt may still
    /// retain the class 3E allocation or already published mappings.
    #[inline(never)]
    pub fn prepare(
        self,
        p: &mut impl Storage,
        adapter: &Adapter,
        route: Route<'_>,
    ) -> (Queue, Result<(), Error>) {
        let mut q = Queue {
            buffer: Buffer::default(),
            class: self.class,
            slots: self.sizing.slots,
            rows: 0,
            logical: 0,
            geometry: None,
            source: Source {
                channel: self.channel,
                dma: self.dma,
                handle: 0,
                flags: self.sizing.channel_flags,
            },
            active: self.sizing.active,
            role: self.sizing.role,
            descriptor_flags: self.sizing.descriptor_flags,
            index: None,
        };
        let result = q.prepare(p, adapter, route, self.sizing);
        (q, result)
    }
}

impl Queue {
    pub fn handle(&self) -> u32 {
        self.source.handle
    }

    fn prepare(
        &mut self,
        p: &mut impl Storage,
        adapter: &Adapter,
        route: Route<'_>,
        sizing: Ordinary,
    ) -> Result<(), Error> {
        if self.class == 0 || self.active != matches!(route, Route::Private(_)) {
            return Err(Error::Route);
        }
        let occupied = match &route {
            Route::Private(d) => d.occupied(),
            Route::Direct { .. } => 0,
        };
        let g = self.acquire(p, sizing, occupied)?;
        self.logical = g.logical;
        self.buffer
            .map(p, adapter, self.source, g.allocation, route)
            .map_err(Error::Mapping)?;
        // 140E4A133. The first push-buffer bytes belong to four rows.
        // The producer advances past those rows separately at 140E30480.
        let b = &mut self.buffer;
        b.ring_gpu = b.gpu;
        b.gpu = b.gpu.wrapping_add(u64::from(g.tracking));
        b.ring_cpu = b.cpu;
        b.cpu = b.cpu.wrapping_add(u64::from(g.tracking));
        self.geometry = Some(g);
        Ok(())
    }

    #[inline(never)]
    fn acquire(
        &mut self,
        p: &mut impl Storage,
        sizing: Ordinary,
        occupied: u32,
    ) -> Result<Geometry, Error> {
        let mut failures = 0;
        let mut g = sizing.geometry().ok_or(Error::Geometry)?;
        self.rows = ROWS;
        loop {
            let error = if transition(p.channel_state()) {
                Error::Acquisition(Failure::Blocked)
            } else {
                let mut b = super::super::system::packet(
                    self.source.channel,
                    HANDLE,
                    0x2010,
                    u64::from(g.allocation) - 1,
                );
                let status = p.system(self, &mut b);
                if status == NvStatus::OK {
                    self.source.handle = HANDLE;
                    self.buffer.cpu = u64::from_le_bytes(b[24..32].try_into().unwrap());
                    if self.buffer.cpu != 0 {
                        return Ok(g);
                    }
                    Error::MissingCpu
                } else {
                    p.buffer(&self.buffer, occupied, Call::Diagnostic);
                    Error::Acquisition(Failure::Provider(status))
                }
            };
            // A successful service with no CPU address can publish the
            // handle before the retry. The enclosing owner still owes it.
            failures += 1;
            g = sizing.attempt(failures).ok_or(error)?;
        }
    }

    pub fn index(&self) -> Option<u32> {
        self.index
    }

    /// 140E4A2C7. Reserve after both mappings and partition. Failure
    /// retains the previous work for the enclosing destructor. The
    /// following role gate and class request are separate operations.
    pub fn reserve(&mut self, indices: &mut impl Access) -> Option<u32> {
        if self.geometry.is_none() || self.handle() == 0 || self.index.is_some() {
            return None;
        }
        self.index = indices
            .change(Bank::Channel, Operation::Reserve)
            .filter(|&index| index != u32::MAX);
        self.index
    }

    pub fn requested_handle(&self) -> Option<u32> {
        self.index.map(|i| i.wrapping_sub(0xfc0000))
    }

    /// 140E4B8FD. After channel quiescence and child teardown, return
    /// the index even when the class request failed.
    /// Release the original even if the unmap reported an error.
    /// A private directory may already be unavailable at this stage.
    #[inline(never)]
    pub fn retire(
        &mut self,
        p: &mut impl Storage,
        mut directory: Option<&mut Directory>,
        indices: &mut impl Access,
    ) {
        if let Some(i) = self.index {
            indices.change(Bank::Channel, Operation::Release(i));
            self.index = None;
        }
        let route = if self.active {
            Retirement::Private(directory.as_deref_mut())
        } else {
            Retirement::Direct
        };
        self.buffer.retire(p, self.source, route);
        if self.source.handle != 0 {
            let h = self.source.channel;
            let mut b = free_packet(h.client, h.device, self.source.handle);
            if p.release(self, &mut b) != NvStatus::OK {
                let occupied = if self.active {
                    directory.as_ref().map_or(0, |d| d.occupied())
                } else {
                    0
                };
                p.buffer(&self.buffer, occupied, Call::Diagnostic);
            }
            self.source.handle = 0;
        }
    }
}
