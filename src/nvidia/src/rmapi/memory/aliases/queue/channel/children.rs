//! 14197FA50 and 141980550, ordinary role 1D on one RM client.
//! A successful allocation, linked record and published child slot
//! are three distinct stages. Only the failed child rolls back here.
use super::{
    class_packet, context, free_packet, put, transition, word, Call as ChannelCall, Channel,
    Config, NvStatus, Services,
};
use crate::{rmapi::channel::GET_CLASS_ENGINE_ID, scheduler::bind::Bindings};
use core::num::NonZeroU64;

#[cfg(test)]
mod tests;

const SOFTWARE: u32 = 0x5080;
const COPY: u32 = 0xcab5;
const GET_WORK_SUBMIT_TOKEN: u32 = 0xc36f_0108;

#[derive(Clone, Copy)]
pub struct Setup {
    pub group_index: i32,
    /// H.8C8 exists and its mode at E24 is two.
    pub indexed: bool,
    pub cap43: bool,
    /// The class selected by the adapter's descriptor lookup.
    pub copy_class: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    pub handle: u32,
    pub parent: u32,
    pub class: u32,
    pub binding: u32,
}

#[derive(Debug)]
struct Entry {
    reservation: NonZeroU64,
    record: Record,
}

#[derive(Debug, Default)]
pub struct Children {
    // The ordinary two-element list is ordered software, copy. The
    // slots are published only after releasing the list lock.
    linked: [Option<Entry>; 2],
    published: u32,
    attempted: bool,
    attached: bool,
    token: Option<u32>,
}
impl Children {
    pub fn published(&self) -> u32 {
        self.published
    }
    pub fn software(&self) -> Option<&Record> {
        self.linked[0].as_ref().map(|e| &e.record)
    }
    pub fn copy(&self) -> Option<&Record> {
        self.linked[1].as_ref().map(|e| &e.record)
    }
    pub fn token(&self) -> Option<u32> {
        self.token
    }
    pub(super) fn token_address(&self) -> Option<u64> {
        self.token.as_ref().map(|v| core::ptr::from_ref(v) as u64)
    }
    pub fn bindings(&self) -> Option<Bindings> {
        if !self.attached {
            return None;
        }
        Some(Bindings {
            software: self.software().map(|r| r.binding),
            copy: Some(self.copy()?.binding),
            ..Default::default()
        })
    }
}

pub enum Call<'a> {
    Create {
        packet: &'a mut [u8; 48],
        context: &'a [u8; 40],
        parameters: Option<&'a mut [u8; 8]>,
    },
    Free {
        packet: &'a mut [u8; 16],
        object: u64,
    },
    Report {
        category: u32,
        reason: u32,
        record: Record,
    },
}

/// A successful reservation owns a resident 32-byte record until the
/// matching discard. The provider supplies the H.318 queued spin lock
/// around list changes only. All service calls are synchronous.
pub trait Provider: Services {
    fn reserve_record(&mut self, c: &Channel) -> Option<NonZeroU64>;
    fn discard_record(&mut self, c: &Channel, key: NonZeroU64, value: Record);
    fn update<R>(&mut self, records: &mut Children, change: impl FnOnce(&mut Children) -> R) -> R;
    fn child(&mut self, c: &Channel, op: Call<'_>) -> NvStatus;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Ownership,
    Blocked,
    Allocation(NvStatus),
    Storage,
    Binding,
    Token,
    Cpu(super::Error),
    Notifications(super::notifications::Failure),
}

impl Setup {
    fn software_handle(self) -> Option<u32> {
        match self.group_index {
            i if i < -1 => None,
            _ if !self.indexed => Some(0xff1fe010),
            i => Some(0xff1fe410 + 32 * u32::from(i.max(0) as u16)),
        }
    }
}

impl Channel {
    pub fn children(&self) -> &Children {
        &self.children
    }

    /// 14197F9F9..14197FA16 for the ordinary primary descriptor
    /// with notifications disabled. The other constructors can attach
    /// the CPU view first and must use their own order.
    #[inline(never)]
    pub fn bind_primary_views(
        &mut self,
        p: &mut impl Provider,
        setup: Setup,
        member: Option<&super::userd::Member<'_>>,
        cap64: bool,
    ) -> Result<(), Error> {
        if self.queue.descriptor_flags & 0x200 == 0 || self.cpu != super::cpu::Phase::New {
            return Err(Error::Ownership);
        }
        self.attach_children(p, setup)?;
        self.bind_cpu(p, member, cap64, setup.group_index)
            .map_err(Error::Cpu)
    }

    /// After a successful channel lookup. This stage is attempted at
    /// most once. Keep earlier siblings alive on every later failure.
    #[inline(never)]
    pub fn attach_children(&mut self, p: &mut impl Provider, setup: Setup) -> Result<(), Error> {
        let Some(cfg) = self.config else {
            return Err(Error::Ownership);
        };
        if self.withdrawn
            || !self.auxiliary.group.matches_index(setup.group_index)
            || self.children.attempted
            || !self.identified()
            || self.queue.requested_handle() != Some(self.handle)
            || self.queue.role != 0x1d
            || self.queue.class != 0xca6f
            || self.queue.descriptor_flags & 0x0208_0000 != 0
            || setup.copy_class != COPY
        {
            return Err(Error::Ownership);
        }
        self.children.attempted = true;
        if self.flags() & 0x200 != 0 {
            return Ok(());
        }
        if let Some(h) = setup.software_handle() {
            if let Err(error) = self.attach_one(p, cfg, 0, h, SOFTWARE, None) {
                p.channel(self, ChannelCall::Diagnostic);
                return Err(error);
            }
        }
        let mut params = [0u8; 8];
        put(&mut params, 0, 1);
        put(&mut params, 4, cfg.engine);
        self.attach_one(p, cfg, 1, 0xff1fe034, setup.copy_class, Some(&mut params))?;
        if setup.cap43 {
            let mut out = [0u8; 4];
            if !self.control(p, self.handle, GET_WORK_SUBMIT_TOKEN, &mut out) {
                self.report(p, 0xc51000, Some(self.id));
                return Err(Error::Token);
            }
            self.children.token = Some(u32::from_le_bytes(out));
        }
        self.children.attached = true;
        Ok(())
    }

    #[inline(never)]
    fn attach_one(
        &mut self,
        p: &mut impl Provider,
        cfg: Config,
        slot: usize,
        handle: u32,
        class: u32,
        params: Option<&mut [u8; 8]>,
    ) -> Result<(), Error> {
        if transition(p.state()) {
            return Err(Error::Blocked);
        }
        let mut packet = class_packet(
            self.queue.source.channel.client,
            self.handle,
            handle,
            class,
            params.as_ref().map(|v| v.as_slice()),
        );
        let request_context = context(cfg.class_object(self, p));
        let status = p.child(
            self,
            Call::Create {
                packet: &mut packet,
                context: &request_context,
                parameters: params,
            },
        );
        if status != NvStatus::OK {
            p.channel(self, ChannelCall::Diagnostic);
            return Err(Error::Allocation(status));
        }
        let record = Record {
            parent: self.handle,
            handle,
            class,
            binding: 0,
        };
        let entry = match self.reserve_binding(p, record) {
            Ok(entry) => entry,
            Err(err) => {
                p.channel(self, ChannelCall::Diagnostic);
                for category in [0x40625da6, 0x38625da6] {
                    p.child(
                        self,
                        Call::Report {
                            category,
                            reason: 0x2881110,
                            record,
                        },
                    );
                }
                self.release_child(p, record, cfg.object);
                return Err(err);
            }
        };
        p.update(&mut self.children, |children| {
            children.linked[slot] = Some(entry)
        });
        self.children.published |= 1 << slot;
        Ok(())
    }

    fn reserve_binding(&self, p: &mut impl Provider, mut record: Record) -> Result<Entry, Error> {
        let reservation = p.reserve_record(self).ok_or(Error::Storage)?;
        let mut params = [0; 16];
        put(&mut params, 0, record.handle);
        if !self.control(p, self.handle, GET_CLASS_ENGINE_ID, &mut params) {
            p.channel(self, ChannelCall::Diagnostic);
            for category in [0x40625da6, 0x38625da6] {
                p.channel(
                    self,
                    ChannelCall::Report {
                        category,
                        reason: 0x2701000,
                        argument: Some(record.handle),
                    },
                );
            }
            p.discard_record(self, reservation, record);
            return Err(Error::Binding);
        }
        record.binding = word(&params, 4);
        Ok(Entry {
            reservation,
            record,
        })
    }

    fn release_child(&self, p: &mut impl Provider, r: Record, object: u64) {
        let mut packet = free_packet(self.queue.source.channel.client, r.parent, r.handle);
        if p.child(
            self,
            Call::Free {
                packet: &mut packet,
                object,
            },
        ) != NvStatus::OK
        {
            p.channel(self, ChannelCall::Diagnostic);
        }
    }

    /// After quiescence and notification cleanup, before withdrawing
    /// USERD and the parent channel. RM release sees the linked record.
    #[inline(never)]
    pub fn withdraw_children(&mut self, p: &mut impl Provider) {
        if self.notifications.occupied() {
            return;
        }
        let Some(cfg) = self.config else { return };
        self.children.attached = false;
        for i in [1, 0] {
            if let Some(entry) = &self.children.linked[i] {
                self.release_child(p, entry.record, cfg.object);
                let entry = p.update(&mut self.children, |r| r.linked[i].take());
                if let Some(entry) = entry {
                    p.discard_record(self, entry.reservation, entry.record);
                    self.children.published &= !(1 << i);
                }
            }
        }
    }
}
