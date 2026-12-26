//! 141986EC0 notification records. H+190 is the optional GPU alias.
//! The adapter's member CPU views remain pinned through setup.
use super::super::Adapter;
use core::num::NonZeroU64;

pub type Key = NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Slot {
    Base,
    Secondary,
    Clear,
    First,
    Second,
    Last,
}
use Slot::{Base, Clear, First, Last, Second, Secondary};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub role: u32,
    pub flags: u32,
}

/// Values rooted at A+6840. Each offset is a byte displacement.
#[derive(Debug, Default)]
pub struct Layout {
    pub members: usize,
    pub cpu: [u64; 8],
    pub size: u32,
    pub flags_1a38: u32,
    pub secondary: u32,
    pub clear: u32,
    pub ordinary: u32,
    pub realtime: u32,
    /// B+94, +98, +9C, +A0 and +A4, in address order.
    pub offsets: [u32; 5],
}

pub trait Provider {
    /// Acquire a resident 24-byte record. Pin it until release.
    fn reserve(&mut self, owner: &Owner, slot: Slot) -> Option<Key>;
    fn record(&mut self, key: Key) -> &mut [u8; 24];
    fn release(&mut self, owner: &Owner, slot: Slot, key: Key);
    /// Zero one DWORD only through the selected member's validated
    /// mapping. An invalid view must never be dereferenced.
    fn clear_word(&mut self, owner: &Owner, member: usize, address: u64);
    fn diagnostic(&mut self, owner: &Owner);
    fn report(&mut self, owner: &Owner, category: u32, reason: u32, role: Option<u32>);
}

#[derive(Debug, Default)]
pub struct Owner {
    slots: [Option<Key>; 6],
    pub gpu: u64,
    pub role_gpu: u64,
    pub role_cpu: u64,
    pub size: u32,
    /// H+830 and +840 have one address each and no heap ownership.
    pub inline: [[u8; 16]; 2],
}

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Ownership,
    Allocation(Slot),
}

fn header(b: &mut [u8], valid: u8) {
    b[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    b[4] = valid;
}

impl Owner {
    pub fn get(&self, slot: Slot) -> Option<Key> {
        self.slots[slot as usize]
    }
    pub fn occupied(&self) -> bool {
        self.slots.iter().any(Option::is_some)
    }

    fn fault(&self, p: &mut impl Provider, reason: u32, role: Option<u32>) {
        p.diagnostic(self);
        for category in [0x40e5db6a, 0x38e5db6a] {
            p.report(self, category, reason, role);
        }
    }

    fn displacement(&self, p: &mut impl Provider, b: &Layout, role: u32) -> u64 {
        match role {
            1 | 0x17 => u64::from(b.ordinary),
            0x16 => u64::from(b.realtime),
            _ => {
                self.fault(p, 0x3571000, Some(role));
                0
            }
        }
    }

    fn acquire(&mut self, p: &mut impl Provider, slot: Slot) -> Result<Key, Failure> {
        const REASONS: [u32; 6] = [
            0x38c0000, 0x3990000, 0x3a60000, 0x3be0000, 0x3c90000, 0x3da0000,
        ];
        let Some(key) = p.reserve(self, slot) else {
            self.fault(p, REASONS[slot as usize], None);
            return Err(Failure::Allocation(slot));
        };
        let b = p.record(key);
        header(b, 0);
        b[8..].fill(0);
        self.slots[slot as usize] = Some(key);
        Ok(key)
    }

    fn fill(p: &mut impl Provider, key: Key, gpu: u64, cpu: u64, delta: u32) {
        let b = p.record(key);
        header(b, 1);
        let d = u64::from(delta);
        b[8..16].copy_from_slice(&gpu.wrapping_add(d).to_le_bytes());
        b[16..].copy_from_slice(&cpu.wrapping_add(d).to_le_bytes());
    }

    /// Called after 197FA50. Keep all earlier records published on
    /// failure. The caller withdraws them before releasing children.
    #[inline(never)]
    pub fn bind(
        &mut self,
        p: &mut impl Provider,
        a: &Adapter,
        b: &Layout,
        descriptor: Option<Descriptor>,
        gpu: u64,
    ) -> Result<(), Failure> {
        let Some(d) = descriptor else {
            return Ok(());
        };
        if d.flags & 0x200 != 0
            || matches!(d.role, 0x18 | 0x24)
            || a.flags_3b6c & 32 == 0
            || a.policy.special()
        {
            return Ok(());
        }
        let count = if a.flags_c2c & 0x80 != 0 {
            b.members
        } else {
            1
        };
        if count > b.cpu.len() || self.occupied() {
            return Err(Failure::Ownership);
        }
        if b.size == 0 {
            p.diagnostic(self);
        }
        self.gpu = gpu;
        let key = self.acquire(p, Base)?;
        Self::fill(p, key, gpu, b.cpu[0], 0);
        self.size = b.size;
        let key = self.acquire(p, Secondary)?;
        if b.flags_1a38 & 0xffff00 == 0 {
            p.diagnostic(self);
        }
        if b.secondary == 0 {
            p.diagnostic(self);
        }
        Self::fill(p, key, gpu, b.cpu[0], b.secondary);
        let key = self.acquire(p, Clear)?;
        Self::fill(p, key, gpu, b.cpu[0], b.clear);
        for (member, &cpu) in b.cpu[..count].iter().enumerate() {
            if cpu == 0 {
                p.diagnostic(self);
            }
            p.clear_word(self, member, cpu.wrapping_add(u64::from(b.clear)));
        }
        self.role_gpu = gpu.wrapping_add(self.displacement(p, b, d.role));
        self.role_cpu = b.cpu[0].wrapping_add(self.displacement(p, b, d.role));
        for (slot, delta) in [(First, b.offsets[1]), (Second, b.offsets[2])] {
            let key = self.acquire(p, slot)?;
            Self::fill(p, key, self.role_gpu, self.role_cpu, delta);
        }
        for i in [1, 0] {
            let v = &mut self.inline[i];
            header(v, 1);
            v[8..].copy_from_slice(
                &self
                    .role_gpu
                    .wrapping_add(u64::from(b.offsets[3 + i]))
                    .to_le_bytes(),
            );
        }
        let key = self.acquire(p, Last)?;
        Self::fill(p, key, self.role_gpu, self.role_cpu, b.offsets[0]);
        Ok(())
    }

    /// 1419883A0. Keep +7E0 and both inline records unchanged.
    pub fn withdraw(&mut self, p: &mut impl Provider) {
        for slot in [Base, First, Second, Secondary, Clear, Last] {
            if let Some(key) = self.get(slot) {
                p.release(self, slot, key);
                self.slots[slot as usize] = None;
                if slot == Base {
                    self.size = 0;
                }
            }
        }
        self.role_gpu = 0;
        self.gpu = 0;
    }
}

use super::{children, cpu, userd, Channel};

impl Channel {
    pub fn notification_records(&self) -> &Owner {
        &self.notifications
    }

    /// 14197F9F9..FA16, including the optional notification stage.
    #[inline(never)]
    pub fn bind_views(
        &mut self,
        p: &mut (impl Provider + children::Provider),
        a: &Adapter,
        b: &Layout,
        setup: children::Setup,
        member: Option<&userd::Member<'_>>,
    ) -> Result<(), children::Error> {
        if self.cpu != cpu::Phase::New {
            return Err(children::Error::Ownership);
        }
        self.attach_children(p, setup)?;
        let descriptor = Descriptor {
            role: self.queue.role,
            flags: self.queue.descriptor_flags,
        };
        self.notifications
            .bind(
                p,
                a,
                b,
                Some(descriptor),
                self.queue.buffer.views.padding[2],
            )
            .map_err(children::Error::Notifications)?;
        self.bind_cpu(p, member, a.capabilities_high & 1 != 0, setup.group_index)
            .map_err(children::Error::Cpu)
    }

    /// 141980559, including an unsuccessful attach or CPU binding.
    pub fn withdraw_views(&mut self, p: &mut (impl Provider + children::Provider)) {
        self.notifications.withdraw(p);
        self.withdraw_children(p);
    }
}
