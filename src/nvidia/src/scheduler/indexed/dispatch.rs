//! E576B0 and the indexed worker E58BD0. Keep the selected channel
//! and original submission object pinned through the final flush.
//! Builder status is distinct from a controller credit stall.
use super::inspection::Inspection;
use super::{Binding, Buffer, Cache, Prefix, Preparation, Request, Ring, RingError};
use crate::{
    rmapi::runlist::continuation::{self, Continuation},
    scheduler::{dependency, SubmissionRecord},
};

pub const INVALID_HANDLE: u32 = nv_win_abi::NtStatus::INVALID_HANDLE.raw() as u32;
pub const UNSUPPORTED: u32 = 0xc000_00bb;
pub const INSUFFICIENT_RESOURCES: u32 = 0xc000_009a;

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Cursors {
    pub before: u64,
    pub after: u64,
    pub first: u32,
    pub first_copy: u32,
    pub last: u32,
    pub last_copy: u32,
}
impl Cursors {
    fn capture(&mut self, put: u32) {
        self.first = put;
        self.first_copy = put;
    }
}

#[derive(Default)]
pub struct Private {
    pub kind: u32,
    pub flags: u32,
    /// Original private record +1A8, independent of the queue length.
    pub dependencies: [u32; 8],
    pub processed: [u8; 8],
    pub skip: [u8; 8],
    pub count: u32,
    pub member_count: u32,
    pub inspection_mask: u32,
    pub resource_keys: [u32; 4],
    pub key_source: Option<u64>,
}

/// Handles are opaque identities in the same pinned object graph.
pub struct Context {
    pub mode: u32,
    pub direct: u64,
    pub indexed: u64,
    pub pool: bool,
}

pub struct Input<'a> {
    pub context: Option<Context>,
    pub selected: u64,
    pub submit_flags: u32,
    pub cap49: bool,
    pub cap66: bool,
    pub flags_3b6c: u8,
    pub entries: &'a [u64],
    pub rows: u32,
    pub pb_cpu: u64,
}

#[derive(Clone, Copy)]
pub struct Coordinates {
    pub node: u32,
    pub member: u32,
    pub selected: u64,
    pub sequence: u32,
    pub inspect: bool,
}

/// Members and the primary can each use Prefix::consumer on a different
/// controller. Providers retain their progress when returning Pending.
pub trait Service: Preparation + Continuation + Inspection {
    fn primary(&mut self) -> u64;
    fn descriptor_flags(&mut self, node: u32) -> u32;
    fn report(&mut self, id: u32, reason: u32, sequence: u32);
    /// The current Q.F8 can differ from the original after inspection.
    fn skip(&self, private: &Private, member: usize) -> bool;
    /// Invoke Coordinates::inspect_member after each successful lookup.
    fn members(
        &mut self,
        private: &mut Private,
        coords: Coordinates,
        prefix: &Prefix<'_>,
        record: &mut SubmissionRecord,
    ) -> Result<Result<(), u32>, RingError>;
    /// E595DD through E59626. Flush flagged primary work and
    /// capture its cursor before testing the primary count.
    fn start_auxiliary(
        &mut self,
        coords: Coordinates,
        primary: u64,
        record: &mut SubmissionRecord,
    ) -> Result<(), RingError>;
    fn auxiliary(
        &mut self,
        private: &mut Private,
        coords: Coordinates,
        primary: u64,
        prefix: &Prefix<'_>,
        record: &mut SubmissionRecord,
    ) -> Result<u32, RingError>;
    /// E59937. Return None only when the selected channel state is
    /// different from 2. A missing required binding is an error.
    fn dependency(
        &mut self,
        coords: Coordinates,
        record: &SubmissionRecord,
    ) -> Result<Option<&mut dyn dependency::Access>, RingError>;
    fn finish(
        &mut self,
        coords: Coordinates,
        private: &Private,
        cursors: &Cursors,
        buffer: &mut Buffer,
        ring: &mut Ring,
    ) -> Result<(), RingError>;
}

#[must_use]
pub enum Route<'a> {
    Contextless,
    Ordinary,
    Rejected(u32),
    Indexed(Dispatch<'a>),
}

enum Phase {
    Prefix,
    Members,
    Select,
    StartAuxiliary(u64),
    ResumeNotification(u64),
    Auxiliary(u64),
    BeforeFinish,
    Finish,
    Publish,
    Done,
}

#[must_use]
pub struct Dispatch<'a> {
    prefix: Prefix<'a>,
    record: &'a mut SubmissionRecord,
    private: &'a mut Private,
    cursors: &'a mut Cursors,
    coords: Coordinates,
    cpu: u64,
    phase: Phase,
    status: u32,
}

pub struct Initial<'a> {
    pub binding: Binding<'a>,
    pub cache: &'a Cache,
    pub buffer: &'a Buffer,
    pub ring: &'a Ring,
}

fn pointer(base: u64, buffer: &Buffer) -> Result<u64, RingError> {
    base.checked_add(4 * u64::from(buffer.cursor()))
        .ok_or(RingError::InvalidInterval)
}

impl<'a> Input<'a> {
    /// The binding and cache must correspond to the effective selectors.
    /// An unavailable or unrelated local mapping is a host error, never
    /// a synthesized return from the stock builder.
    pub fn route(
        self,
        p: &mut impl Service,
        initial: Initial<'_>,
        record: &'a mut SubmissionRecord,
        private: Option<&'a mut Private>,
        cursors: &'a mut Cursors,
    ) -> Result<Route<'a>, RingError> {
        let Initial {
            binding,
            cache,
            buffer,
            ring,
        } = initial;
        let Some(ctx) = self.context else {
            return Ok(Route::Contextless);
        };
        if ctx.mode == 3 {
            p.diagnostic();
        }
        if ctx.mode == 0 || self.selected == p.primary() || self.selected == ctx.direct {
            return Ok(Route::Ordinary);
        }
        let Some(private) = private.filter(|f| f.flags & 0x40 != 0) else {
            return Ok(Route::Ordinary);
        };
        let node = p.node();
        let member = p.member();
        if private.kind != 1 {
            p.diagnostic();
        }
        if !matches!(ctx.mode, 1 | 2) {
            return Ok(Route::Rejected(INVALID_HANDLE));
        }
        if !ctx.pool {
            p.diagnostic();
        }
        if ctx.indexed == 0 || ctx.indexed != self.selected || binding.source.channel == 0 {
            p.diagnostic();
            return Ok(Route::Rejected(INVALID_HANDLE));
        }
        if member >= 8 || binding.node != node || binding.member != member {
            return Err(RingError::InvalidCursor);
        }
        let descriptor_flags = p.descriptor_flags(node);
        let processed = private.processed[member as usize];
        if processed != ((self.submit_flags >> 7) & 1) as u8 {
            p.diagnostic();
        }
        if processed != 0 && !self.cap49 {
            p.diagnostic();
            return Ok(Route::Rejected(UNSUPPORTED));
        }
        let inspect = p.inspect(Some(private));
        if binding.tracking_base == 0
            || self.rows <= 1
            || binding.tracking_base.wrapping_add(0x20) == 0
        {
            p.diagnostic();
            return Ok(Route::Rejected(INVALID_HANDLE));
        }
        let coords = Coordinates {
            node,
            member,
            selected: self.selected,
            sequence: record.sequence,
            inspect,
        };
        cursors.capture(ring.staged());
        cursors.before = pointer(self.pb_cpu, buffer)?;
        record.flags = (record.flags & !128) | ((u32::from(processed) & 1) << 7);
        let prefix = Request {
            sequence: coords.sequence,
            cap66: self.cap66,
            descriptor_flags,
            flags_3b6c: self.flags_3b6c,
            processed: processed != 0,
            skip_prefix: p.skip(private, member as usize),
            entries: self.entries,
        }
        .begin(binding, cache, |_| p.diagnostic())?;
        Ok(Route::Indexed(Dispatch {
            prefix,
            record,
            private,
            cursors,
            coords,
            cpu: self.pb_cpu,
            phase: Phase::Prefix,
            status: 0,
        }))
    }
}

impl Dispatch<'_> {
    /// E5916B refreshes the starting slots before the first inline
    /// append. E59C3F samples the end before publishing the final PB.
    /// A late primary error still reaches the producer finish path.
    pub fn advance(
        &mut self,
        buffer: &mut Buffer,
        ring: &mut Ring,
        p: &mut impl Service,
    ) -> Result<u32, RingError> {
        use Phase::*;
        let c = self.coords;
        loop {
            self.phase = match self.phase {
                Prefix => {
                    self.prefix
                        .advance_with(buffer, ring, p, |put| self.cursors.capture(put))?;
                    self.cursors.after = pointer(self.cpu, buffer)?;
                    if !self.prefix.request.processed && self.private.member_count != 0 {
                        Members
                    } else {
                        Select
                    }
                }
                Members => {
                    if let Err(status) = p.members(self.private, c, &self.prefix, self.record)? {
                        self.phase = Done;
                        self.status = status;
                        return Ok(status);
                    }
                    Select
                }
                Select => {
                    let primary = p.primary();
                    if primary == 0 {
                        if self.private.count != 0 {
                            p.diagnostic();
                            for id in [0x407df502, 0x387df502] {
                                p.report(id, 0x65e1000, c.sequence);
                            }
                            self.status = INSUFFICIENT_RESOURCES;
                        }
                        BeforeFinish
                    } else if self.prefix.request.processed {
                        BeforeFinish
                    } else {
                        StartAuxiliary(primary)
                    }
                }
                StartAuxiliary(primary) => {
                    p.start_auxiliary(c, primary, self.record)?;
                    if let Err(e) = c.inspect_primary(p, self.private, primary) {
                        if e == RingError::Pending {
                            self.phase = ResumeNotification(primary);
                        }
                        return Err(e);
                    }
                    Auxiliary(primary)
                }
                ResumeNotification(primary) => {
                    p.resume_notification(self.private)?;
                    Auxiliary(primary)
                }
                Auxiliary(primary) => {
                    self.status =
                        p.auxiliary(self.private, c, primary, &self.prefix, self.record)?;
                    BeforeFinish
                }
                BeforeFinish => {
                    if let Some(io) = p.dependency(c, self.record)? {
                        dependency::indexed(
                            c,
                            self.prefix.request.tracked(),
                            self.prefix.request.processed,
                            self.record,
                            self.private,
                            io,
                        )?;
                    }
                    self.private.processed[c.member as usize] = 1;
                    Finish
                }
                Finish => {
                    p.finish(c, self.private, self.cursors, buffer, ring)?;
                    self.cursors.last = ring.staged();
                    self.cursors.last_copy = self.cursors.last;
                    Publish
                }
                Publish => {
                    buffer.publish(ring, p)?;
                    continuation::indexed(p, self.private.flags, c.selected, self.status);
                    Done
                }
                Done => return Ok(self.status),
            }
        }
    }
}
