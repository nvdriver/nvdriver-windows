//! Private RM namespace owned by a physical channel. Device and
//! subdevice counts are independent, including during partial startup.
use super::{transport::free_packet, Handles, NvStatus};
use crate::rmapi::memory::context;

const MEMBERS: usize = 8;

#[derive(Debug)]
pub struct Objects {
    pub rows: [Handles; MEMBERS],
    devices: usize,
    subdevices: usize,
    pub flags: u32,
    /// C.10 remains pinned until the last root release.
    pub backing: u64,
    pub markers: [u32; 2],
    pub extra: u32,
    /// H.1F8 and H.1F4 respectively. The first parent is the client.
    pub client_child: u32,
    pub device_child: u32,
    pub inherited: bool,
}

impl Default for Objects {
    fn default() -> Self {
        Self {
            rows: [Handles::default(); MEMBERS],
            devices: 0,
            subdevices: 0,
            flags: 0,
            backing: 0,
            markers: [u32::MAX; 2],
            extra: 0,
            client_child: 0,
            device_child: 0,
            inherited: false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Bounds;

pub enum Event<'a> {
    Trace { id: u32, packet: &'a [u8; 16] },
    Failure { object: u32, status: NvStatus },
    Diagnostic,
}

pub trait Dispatch: super::selection::Policy {
    fn adapter(&self) -> Option<(u32, u8)>;
    fn observe(&mut self, objects: &Objects, event: Event<'_>);
    /// 1400E8F60 selects interface zero and method +20, with flags
    /// zero. The parent is present only in the surrounding traces.
    fn release(
        &mut self,
        objects: &mut Objects,
        client: u32,
        object: u32,
        execution: [u8; 40],
    ) -> NvStatus;
}

impl Objects {
    pub(super) fn copy_counts(&mut self, src: &Self) {
        self.devices = src.devices;
        self.subdevices = src.subdevices;
    }
    pub fn counts(&self) -> (usize, usize) {
        (self.devices, self.subdevices)
    }
    pub fn set_counts(&mut self, devices: usize, subdevices: usize) -> Result<(), Bounds> {
        if devices > MEMBERS || subdevices > MEMBERS {
            return Err(Bounds);
        }
        self.devices = devices;
        self.subdevices = subdevices;
        Ok(())
    }

    /// 1419616F0. A failed free emits three reports and the caller's
    /// diagnostic. It never suppresses the next resource or row.
    #[inline(never)]
    fn free(&mut self, p: &mut (impl Dispatch + ?Sized), client: u32, parent: u32, object: u32) {
        let mut packet = free_packet(client, parent, object);
        p.observe(
            self,
            Event::Trace {
                id: 0x105,
                packet: &packet,
            },
        );
        let result = p.release(self, client, object, context(self.backing));
        packet[12..].copy_from_slice(&result.0.to_le_bytes());
        p.observe(
            self,
            Event::Trace {
                id: 0x8000_0105,
                packet: &packet,
            },
        );
        if result != NvStatus::OK {
            p.observe(
                self,
                Event::Trace {
                    id: 0x40005,
                    packet: &packet,
                },
            );
            p.observe(
                self,
                Event::Failure {
                    object,
                    status: result,
                },
            );
            p.observe(self, Event::Diagnostic);
        }
    }

    fn available(&self, p: &mut (impl Dispatch + ?Sized)) -> bool {
        if self.flags & 1 == 0 {
            return true;
        }
        p.observe(self, Event::Diagnostic);
        false
    }

    /// 14197F6EE. Each handle is captured once for the whole pass,
    /// then cleared, even for an empty namespace.
    pub fn release_channel(&mut self, p: &mut (impl Dispatch + ?Sized), group_index: u32) {
        if (group_index as i32) < -1 || self.inherited {
            return;
        }
        for client_parent in [true, false] {
            let child = if client_parent {
                self.client_child
            } else {
                self.device_child
            };
            if child == 0 {
                continue;
            }
            let mut i = 0;
            while i < self.devices {
                let h = self.rows[i];
                self.free(
                    p,
                    h.client,
                    if client_parent { h.client } else { h.device },
                    child,
                );
                i += 1;
            }
            if client_parent {
                self.client_child = 0;
            } else {
                self.device_child = 0;
            }
        }
        self.release_namespace(p, false);
    }

    /// 14195F680. Recheck the shared bit between stages, and reread
    /// the active count after every row. Each lower handle is cleared
    /// before moving to the next member.
    pub fn release_namespace(&mut self, p: &mut (impl Dispatch + ?Sized), retain: bool) {
        if !self.available(p) {
            return;
        }
        if self.markers[0] != u32::MAX {
            if !p.configured() {
                p.observe(self, Event::Diagnostic);
            }
            let mut i = 0;
            while i < self.devices {
                if !p.suppress_child() {
                    self.free(p, self.rows[i].client, 0xff1f_0000, 0xff1f_0001);
                }
                let h = self.rows[i];
                self.free(p, h.client, h.subdevice, 0xff1f_0000);
                i += 1;
            }
            self.markers = [u32::MAX; 2];
        }
        if self.available(p) && self.extra != 0 {
            let h = self.rows[0];
            self.free(p, h.client, h.subdevice, self.extra);
            self.extra = 0;
        }
        if self.available(p) {
            let mut i = 0;
            while i < self.subdevices {
                let h = self.rows[i];
                if h.subdevice != 0 {
                    self.free(p, h.client, h.device, h.subdevice);
                    self.rows[i].subdevice = 0;
                }
                i += 1;
            }
        }
        if self.available(p) {
            let mut i = 0;
            while i < self.devices {
                let h = self.rows[i];
                if h.device != 0 {
                    self.free(p, h.client, h.client, h.device);
                    self.rows[i].device = 0;
                }
                i += 1;
            }
        }
        if !self.available(p) || (retain && matches!(p.adapter(), Some((1 | 4, 2)))) {
            return;
        }
        let mut i = 0;
        while i < self.devices {
            let client = self.rows[i].client;
            if client != 0 {
                self.free(p, client, client, client);
                self.rows[i].client = 0;
            }
            i += 1;
        }
        self.backing = 0;
    }
}
