//! 1400BDDA0. USERD slots are per owner and member. The owner
//! groups eight lanes on a page. A backing manager supplies the page
//! number, which is independent of the slot and the channel index.
use super::{duplicate_packet, free_packet, mapping, transition, Handles, NvStatus};
use crate::scheduler::indices::{update, Operation};
use core::sync::atomic::{AtomicU32, Ordering};

pub mod backing;

const FIRST: u32 = 0xff00_a000;

#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub id: u16,
    pub cpu: u64,
    pub fallback: bool,
}

pub struct Group {
    pub page: Page,
    pub references: [AtomicU32; 8],
}

/// Borrow one member of the pinned owner. The pointer matrix and
/// bitmap live outside the stack. Select the device's owner when it
/// has a device, otherwise the adapter's default owner.
pub struct Member<'a> {
    pub ordinal: u16,
    pub shared_handle: u32,
    pub occupied: &'a mut [u32; 16],
    pub groups: &'a mut [Option<Group>; 64],
}

/// The caller supplies the selected member of each RM client array.
/// A one-entry array uses element zero irrespective of member ordinal.
#[derive(Clone, Copy)]
pub struct Request {
    pub enabled: bool,
    pub flags: u32,
    pub channel: Handles,
    pub adapter_client: u32,
    pub dma: u32,
}

#[derive(Debug, Default)]
#[must_use]
pub struct Registration {
    pub slot: Option<u32>,
    pub handle: u32,
    pub gpu: u64,
}

pub enum Call<'a> {
    Create(&'a mut Option<Page>),
    Destroy(Page),
    Zero { cpu: u64 },
    Duplicate(&'a mut [u8; 28]),
    Map(&'a mut [u8; 64]),
    Free(&'a mut [u8; 16]),
    Diagnostic,
    Report { category: u32, reason: u32 },
}

pub trait Provider: Sized {
    fn state(&self) -> (u8, u8);
    /// Serialize reservation and release with the owner mutex. The
    /// backing manager mutex nests inside it. Return None on wait
    /// failure, without running the closure.
    fn locked<R>(
        &mut self,
        reg: &Registration,
        m: &mut Member<'_>,
        run: impl FnOnce(&mut Self, &mut Member<'_>) -> R,
    ) -> Option<R>;
    /// Create must return a live pinned page on success. Zero targets
    /// exactly 512 bytes in that page before unlocking the owner.
    fn call(&mut self, reg: &Registration, m: Option<&Member<'_>>, op: Call<'_>) -> NvStatus;
}

impl Member<'_> {
    fn group(&self, i: u32) -> Option<&Group> {
        self.groups.get((i / 8) as usize)?.as_ref()
    }
    /// 140E49710. The caller holds an existing reservation in this
    /// member. This read does not change either reference count.
    pub fn address(&self, i: u32) -> Option<u64> {
        self.group(i)?.page.cpu.checked_add(u64::from(i & 7) << 9)
    }
    fn clear(&mut self, i: u32) {
        update(self.occupied, Operation::Release(i));
    }
    fn reserve(&mut self, r: &Registration, p: &mut impl Provider) -> Option<(u32, bool)> {
        let i = update(self.occupied, Operation::Reserve)?;
        if self.group(i).is_none() {
            let mut page = None;
            let status = p.call(r, Some(self), Call::Create(&mut page));
            let Some(page) = page.filter(|_| status == NvStatus::OK) else {
                r.error(p, self, 0x17f0000);
                self.clear(i);
                return None;
            };
            self.groups[(i / 8) as usize] = Some(Group {
                page,
                references: [const { AtomicU32::new(0) }; 8],
            });
        }
        let group = self.group(i)?;
        group.references[(i & 7) as usize].fetch_add(1, Ordering::SeqCst);
        let cpu = self.address(i);
        if group.page.cpu == 0
            || cpu.is_none_or(|cpu| p.call(r, Some(self), Call::Zero { cpu }) != NvStatus::OK)
        {
            // A failed nested wait leaves the group installed. Publish
            // the reservation to the caller solely for a later release.
            return (!self.release(r, p, i)).then_some((i, false));
        }
        Some((i, true))
    }
    fn release(&mut self, r: &Registration, p: &mut impl Provider, i: u32) -> bool {
        let Some(g) = self.group(i) else {
            p.call(r, Some(self), Call::Diagnostic);
            return true;
        };
        let count = &g.references[(i & 7) as usize];
        if count.load(Ordering::SeqCst) > 3 {
            p.call(r, Some(self), Call::Diagnostic);
        }
        if count.load(Ordering::SeqCst) != 0 {
            count.fetch_sub(1, Ordering::SeqCst);
            if count.load(Ordering::SeqCst) != 0 {
                return true;
            }
        }
        if g.references.iter().all(|x| x.load(Ordering::SeqCst) == 0) {
            if p.call(r, Some(self), Call::Destroy(g.page)) != NvStatus::OK {
                return false;
            }
            self.groups[(i / 8) as usize] = None;
        }
        self.clear(i);
        true
    }
    fn offset(&self, page: Page) -> u32 {
        if self.shared_handle == 0 {
            0
        } else {
            u32::from(page.id) << 12
        }
    }
}

impl Registration {
    fn error(&self, p: &mut impl Provider, m: &Member<'_>, reason: u32) {
        p.call(self, Some(m), Call::Diagnostic);
        for category in [0x40308427, 0x38308427] {
            p.call(self, Some(m), Call::Report { category, reason });
        }
    }

    fn release_slot(&mut self, p: &mut impl Provider, m: &mut Member<'_>) -> bool {
        if let Some(i) = self.slot {
            if i >= 512 {
                p.call(self, Some(m), Call::Diagnostic);
            } else if p.locked(self, m, |p, m| m.release(self, p, i)) != Some(true) {
                return false;
            }
            self.slot = None;
        }
        true
    }
    /// 14197E800. Mapping is conditional, and a failed map has no
    /// duplicate-free request at this layer.
    #[inline(never)]
    fn register(
        &mut self,
        p: &mut impl Provider,
        m: &Member<'_>,
        r: Request,
        i: u32,
    ) -> Option<u32> {
        let Some(g) = m.group(i) else {
            self.error(p, m, 0x2370000);
            return None;
        };
        let target = FIRST + i;
        let source = if m.shared_handle != 0 {
            m.shared_handle
        } else {
            backing::handle(m.ordinal, g.page.id)
        };
        if source > 0xff08_ffff {
            self.error(p, m, 0x2420000);
            return None;
        }
        let mut packet = duplicate_packet(
            r.channel.client,
            r.channel.device,
            target,
            r.adapter_client,
            source,
        );
        if transition(p.state()) {
            self.error(p, m, 0x2490000);
            return None;
        }
        if p.call(self, Some(m), Call::Duplicate(&mut packet)) != NvStatus::OK {
            p.call(self, Some(m), Call::Diagnostic);
            self.error(p, m, 0x2490000);
            return None;
        }
        let offset = m.offset(g.page);
        let lane = (i & 7) << 9;
        if r.flags & 0x200 != 0 {
            let mut b = mapping::gpu_packet(r.channel, r.dma, target, 4096, 0x100, self.gpu);
            b[16..20].copy_from_slice(&offset.to_le_bytes());
            let st = if transition(p.state()) {
                NvStatus::NOT_SUPPORTED
            } else {
                let st = p.call(self, Some(m), Call::Map(&mut b));
                if st != NvStatus::OK {
                    p.call(self, Some(m), Call::Diagnostic);
                }
                st
            };
            self.gpu = mapping::address(&b, 48, st);
            if st != NvStatus::OK {
                self.error(p, m, 0x2580000);
                return None;
            }
            self.gpu = self.gpu.wrapping_add(u64::from(lane));
        }
        g.references[(i & 7) as usize].fetch_add(1, Ordering::SeqCst);
        self.handle = target;
        Some(offset + lane)
    }
    /// On the reuse route the caller transfers an existing reservation
    /// in slot. A returned zero offset can be valid.
    #[inline(never)]
    pub fn attach(
        &mut self,
        p: &mut impl Provider,
        owner: Option<&mut Member<'_>>,
        r: Request,
    ) -> Option<u32> {
        if !r.enabled || self.handle != 0 {
            return None;
        }
        let Some(m) = owner else {
            p.call(self, None, Call::Diagnostic);
            return None;
        };
        if r.flags & 0x4000 == 0 {
            if self.slot.is_some() {
                return None;
            }
            let (i, ready) = p.locked(self, m, |p, m| m.reserve(self, p))??;
            self.slot = Some(i);
            if !ready {
                return None;
            }
        }
        let i = self.slot?;
        let offset = self.register(p, m, r, i);
        if offset.is_none() {
            self.release_slot(p, m);
        }
        offset
    }
    /// 140E4B786 through 140E4B8FD. Drop the duplicate reference
    /// before the client free, then release the reservation. If the
    /// owner mutex cannot be taken, retain the slot for a retry.
    #[must_use]
    pub fn retire(
        &mut self,
        p: &mut impl Provider,
        owner: Option<&mut Member<'_>>,
        channel: Handles,
    ) -> bool {
        if self.handle != 0 {
            let i = self.handle.wrapping_sub(FIRST);
            if let Some(g) = owner.as_ref().and_then(|m| m.group(i)) {
                g.references[(i & 7) as usize].fetch_sub(1, Ordering::SeqCst);
            }
            let mut b = free_packet(channel.client, channel.device, self.handle);
            if p.call(self, owner.as_deref(), Call::Free(&mut b)) != NvStatus::OK {
                p.call(self, owner.as_deref(), Call::Diagnostic);
            }
            self.handle = 0;
        }
        if let Some(m) = owner {
            return self.release_slot(p, m);
        }
        self.slot = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rmapi::memory::word;
    #[derive(Default)]
    struct Lab {
        held: bool,
        creates: u32,
        destroys: u32,
        frees: u32,
        fail_map: bool,
        deny: bool,
        zero: u64,
    }
    impl Provider for Lab {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn locked<R>(
            &mut self,
            _: &Registration,
            m: &mut Member<'_>,
            run: impl FnOnce(&mut Self, &mut Member<'_>) -> R,
        ) -> Option<R> {
            assert!(!self.held);
            if self.deny {
                return None;
            }
            self.held = true;
            let result = run(self, m);
            self.held = false;
            Some(result)
        }
        fn call(&mut self, r: &Registration, m: Option<&Member<'_>>, op: Call<'_>) -> NvStatus {
            let m = m.unwrap();
            match op {
                Call::Create(out) => {
                    assert!(self.held);
                    self.creates += 1;
                    *out = Some(Page {
                        id: 17,
                        cpu: 0x9000,
                        fallback: false,
                    });
                }
                Call::Zero { cpu } => {
                    assert!(self.held);
                    self.zero = cpu;
                }
                Call::Destroy(page) => {
                    assert!(self.held);
                    assert_eq!(page.id, 17);
                    self.destroys += 1;
                }
                Call::Duplicate(b) => {
                    assert!(!self.held);
                    assert_eq!(
                        (word(b, 0), word(b, 4), word(b, 8), word(b, 12)),
                        (21, 22, FIRST + r.slot.unwrap(), 11)
                    );
                    assert_eq!(
                        word(b, 16),
                        if m.shared_handle == 0 {
                            0xff08_0021
                        } else {
                            m.shared_handle
                        }
                    );
                }
                Call::Free(b) => {
                    assert!(!self.held);
                    self.frees += 1;
                    let i = r.slot.unwrap();
                    assert_eq!(word(b, 8), FIRST + i);
                    assert_eq!(
                        m.group(i).unwrap().references[(i % 8) as usize].load(Ordering::SeqCst),
                        1
                    );
                }
                Call::Map(b) => {
                    assert!(!self.held);
                    assert_eq!(
                        (word(b, 8), word(b, 16), word(b, 24), word(b, 32)),
                        (
                            31,
                            if m.shared_handle == 0 { 0 } else { 0x11000 },
                            4096,
                            0x100
                        )
                    );
                    if self.fail_map {
                        return NvStatus(0x51);
                    }
                    b[48..56].copy_from_slice(&0x30000u64.to_le_bytes());
                }
                Call::Diagnostic | Call::Report { .. } => assert!(self.fail_map),
            }
            NvStatus::OK
        }
    }
    const REQUEST: Request = Request {
        enabled: true,
        flags: 0x200,
        channel: Handles {
            client: 21,
            device: 22,
            subdevice: 23,
        },
        adapter_client: 11,
        dma: 31,
    };

    #[test]
    fn two_lanes_share_a_page_until_the_final_owner_reference() {
        let mut lab = Lab::default();
        let mut groups = core::array::from_fn(|_| None);
        let mut m = Member {
            ordinal: 0,
            shared_handle: 55,
            occupied: &mut [0; 16],
            groups: &mut groups,
        };
        let mut a = Registration::default();
        let mut b = Registration::default();
        assert_eq!(a.attach(&mut lab, Some(&mut m), REQUEST), Some(0x11000));
        assert_eq!(b.attach(&mut lab, Some(&mut m), REQUEST), Some(0x11200));
        assert_eq!(
            (lab.creates, lab.zero, b.gpu, m.occupied[0]),
            (1, 0x9200, 0x30200, 3)
        );
        assert!(a.retire(&mut lab, Some(&mut m), REQUEST.channel));
        assert_eq!((lab.destroys, m.occupied[0]), (0, 2));
        lab.deny = true;
        assert!(!b.retire(&mut lab, Some(&mut m), REQUEST.channel));
        assert_eq!((lab.destroys, b.handle, b.slot), (0, 0, Some(1)));
        lab.deny = false;
        assert!(b.retire(&mut lab, Some(&mut m), REQUEST.channel));
        assert_eq!((lab.frees, lab.destroys, m.occupied[0]), (2, 1, 0));
        assert!(m.groups[0].is_none());
    }
    #[test]
    fn failed_page_mapping_drops_reservation_without_second_client_free() {
        let mut lab = Lab {
            fail_map: true,
            ..Lab::default()
        };
        let mut groups = core::array::from_fn(|_| None);
        let mut m = Member {
            ordinal: 0,
            shared_handle: 0,
            occupied: &mut [0; 16],
            groups: &mut groups,
        };
        let mut a = Registration {
            gpu: 0x1234,
            ..Registration::default()
        };
        assert_eq!(a.attach(&mut lab, Some(&mut m), REQUEST), None);
        assert_eq!(
            (lab.frees, lab.destroys, m.occupied[0], a.slot, a.gpu),
            (0, 1, 0, None, 0)
        );
        lab.fail_map = false;
        assert_eq!(a.attach(&mut lab, Some(&mut m), REQUEST), Some(0));
        assert!(a.retire(&mut lab, Some(&mut m), REQUEST.channel));
    }
}
