//! 14197E460 / 14197E4E0 and 140E49380. One 2048-page manager per
//! adapter member, distinct from the client's 512-lane directory.
use super::{free_packet, mapping, transition, Handles, NvStatus, Page};
use crate::rmapi::memory::{heap_request, put, system, word, Policy};
use crate::scheduler::indices::{update, Operation};

const TAG: u32 = 0x4c44_444d;
const SHARED: u64 = 0x800000;

pub(super) fn handle(ordinal: u16, id: u16) -> u32 {
    0xff08_0010u32
        .wrapping_add(u32::from(ordinal) << 11)
        .wrapping_add(u32::from(id))
}

/// The caller pins the member record and all its pages through the
/// last release. Initialization and shutdown require exclusive access.
pub struct Manager<'a> {
    pub occupied: &'a mut [u32; 64],
    owner: Handles,
    ordinal: u16,
    shared: bool,
    handle: u32,
    cpu: u64,
    ready: bool,
}

pub enum Call<'a> {
    /// E2CAB0, type 200h, size 30h, tag 484C764Eh.
    Record(u16),
    Discard(u16),
    System(&'a mut [u8; 48]),
    Translate(&'a mut u64),
    Free(&'a mut [u8; 16]),
    Heap(&'a mut [u8; 184]),
    Map(&'a mut [u8; 48]),
    Unmap(&'a mut [u8; 32], bool),
    Diagnostic,
    Report {
        category: u32,
        reason: u32,
    },
}

pub trait Storage: Sized {
    fn state(&self) -> (u8, u8);
    /// Acquire the member mutex, nested under the owner mutex.
    /// Return None without entering on an unsuccessful wait.
    fn locked<R>(
        &mut self,
        m: &mut Manager<'_>,
        run: impl FnOnce(&mut Self, &mut Manager<'_>) -> R,
    ) -> Option<R>;
    /// The address of the live CPU pointer field, either M.50 or T.8.
    /// The record must remain pinned during all unmap callbacks.
    fn field(&mut self, group: Option<u16>) -> u64;
    fn call(&mut self, m: &Manager<'_>, page: Option<&Page>, op: Call<'_>) -> NvStatus;
}

impl<'a> Manager<'a> {
    pub fn new(owner: Handles, ordinal: u16, mode: u16, occupied: &'a mut [u32; 64]) -> Self {
        occupied.fill(0);
        Self {
            owner,
            ordinal,
            shared: mode == 1,
            occupied,
            handle: 0,
            cpu: 0,
            ready: false,
        }
    }
    pub fn handle(&self) -> u32 {
        self.handle
    }
    pub fn cpu(&self) -> u64 {
        self.cpu
    }

    fn error(&self, p: &mut impl Storage, page: Option<&Page>, reason: u32) {
        p.call(self, page, Call::Diagnostic);
        for category in [0x40308427, 0x38308427] {
            p.call(self, page, Call::Report { category, reason });
        }
    }
    /// E35400 and E33AA0. A blocked adapter still accepts op 3.
    fn heap(&self, p: &mut impl Storage, page: Option<&Page>, b: &mut [u8; 184]) -> bool {
        if word(b, 8) != 3 && transition(p.state()) {
            return false;
        }
        put(b, 0, self.owner.client);
        put(b, 4, self.owner.device);
        if p.call(self, page, Call::Heap(b)) != NvStatus::OK {
            if word(b, 0x38) & 0x3000 == 0 {
                p.call(self, page, Call::Diagnostic);
            }
            return false;
        }
        true
    }
    #[inline(never)]
    fn release(&self, p: &mut impl Storage, page: Option<&Page>, h: u32) {
        let mut b = [0; 184];
        put(&mut b, 8, 3);
        put(&mut b, 40, TAG);
        put(&mut b, 44, h);
        put(&mut b, 48, 1);
        self.heap(p, page, &mut b);
    }
    fn map(&self, p: &mut impl Storage, page: Option<&Page>, h: u32, length: u64) -> Option<u64> {
        if transition(p.state()) {
            return None;
        }
        let mut b = mapping::cpu_packet(self.owner, h, length);
        let st = p.call(self, page, Call::Map(&mut b));
        (st == NvStatus::OK).then(|| mapping::address(&b, 32, st))
    }
    fn unmap(&self, p: &mut impl Storage, page: Option<&Page>, h: u32) {
        let field = p.field(page.map(|g| g.id));
        let mut b = mapping::cpu_unmap_packet(self.owner, h, field);
        p.call(self, page, Call::Unmap(&mut b, p.state().0 != 0));
    }
    /// Publish the returned shared handle before requesting the CPU
    /// view. Shutdown owns it even if that map is rejected.
    #[inline(never)]
    pub fn initialize(&mut self, p: &mut impl Storage, policy: Policy) -> bool {
        if self.ready || self.handle != 0 {
            return false;
        }
        if self.shared {
            let mut attrs = 0x800000;
            if policy.capabilities & (1 << 53) != 0
                && policy.global_enabled
                && policy.adapter_enabled
            {
                attrs |= 0x4000;
            }
            let mut b = heap_request(TAG, 0, 0x1000c, attrs, SHARED as u32);
            if !self.heap(p, None, &mut b) {
                self.error(p, None, 0x830000);
                return false;
            }
            self.handle = word(&b, 44);
            let Some(cpu) = self.map(p, None, self.handle, SHARED) else {
                p.call(self, None, Call::Diagnostic);
                return false;
            };
            self.cpu = cpu;
            if self.occupied.iter().any(|v| *v != 0) {
                p.call(self, None, Call::Diagnostic);
            }
        }
        self.ready = true;
        true
    }
    /// 14197EC20. Called after every group is retired, including on
    /// partial initialization.
    pub fn shutdown(&mut self, p: &mut impl Storage) {
        self.ready = false;
        if self.handle == 0 {
            return;
        }
        if self.cpu != 0 {
            self.unmap(p, None, self.handle);
            self.cpu = 0;
        }
        self.release(p, None, self.handle);
        self.handle = 0;
    }

    pub fn create(&mut self, p: &mut impl Storage) -> Option<Page> {
        if !self.ready {
            return None;
        }
        p.locked(self, |p, m| m.reserve(p))?
    }
    #[inline(never)]
    fn reserve(&mut self, p: &mut impl Storage) -> Option<Page> {
        let Some(i) = update(self.occupied, Operation::Reserve) else {
            self.error(p, None, 0xb00000);
            return None;
        };
        let id = i as u16;
        if p.call(self, None, Call::Record(id)) != NvStatus::OK {
            self.error(p, None, 0xb80000);
            update(self.occupied, Operation::Release(i));
            return None;
        }
        let mut page = Page {
            id,
            cpu: 0,
            fallback: false,
        };
        if self.shared {
            page.cpu = self.cpu.wrapping_add(u64::from(i) << 12);
        } else if !self.individual(p, &mut page) {
            self.error(p, Some(&page), 0xc70000);
            p.call(self, Some(&page), Call::Discard(id));
            update(self.occupied, Operation::Release(i));
            return None;
        }
        Some(page)
    }
    fn free(&self, p: &mut impl Storage, page: &Page, h: u32) {
        let mut b = free_packet(self.owner.client, self.owner.device, h);
        if p.call(self, Some(page), Call::Free(&mut b)) != NvStatus::OK {
            p.call(self, Some(page), Call::Diagnostic);
        }
    }
    #[inline(never)]
    fn individual(&self, p: &mut impl Storage, page: &mut Page) -> bool {
        let h = handle(self.ordinal, page.id);
        if h > 0xff08_ffff {
            p.call(self, Some(page), Call::Diagnostic);
        }
        if !transition(p.state()) {
            let mut b = system::packet(self.owner, h, 0, 4095);
            let st = p.call(self, Some(page), Call::System(&mut b));
            if st == NvStatus::OK {
                page.cpu = mapping::address(&b, 24, st);
                let mut translated = 0;
                let status = p.call(self, Some(page), Call::Translate(&mut translated));
                if status == NvStatus::OK && ((translated >> 32) as i32) < 0xff {
                    return true;
                }
                self.free(p, page, h);
                page.cpu = 0;
            } else {
                p.call(self, Some(page), Call::Diagnostic);
            }
        }
        page.fallback = true;
        let mut b = heap_request(TAG, h, 0x14004, 0x800000, 4096);
        if !self.heap(p, Some(page), &mut b) {
            self.error(p, Some(page), 0x11e0000);
            return false;
        }
        // 140E49628 keeps the original computed handle.
        if let Some(cpu) = self.map(p, Some(page), h, 4096) {
            page.cpu = cpu;
            return true;
        }
        self.release(p, Some(page), h);
        false
    }
    /// 140E49A30. The backing index becomes free within the mutex
    /// before the RM release. A failed wait retains the group.
    #[must_use]
    pub fn destroy(&mut self, p: &mut impl Storage, page: Page) -> bool {
        if page.id >= 2048 {
            return false;
        }
        p.locked(self, |p, m| {
            let i = u32::from(page.id);
            if m.occupied[(i / 32) as usize] & (1 << (i % 32)) == 0 {
                return false;
            }
            update(m.occupied, Operation::Release(i));
            let mut page = page;
            if !m.shared && page.cpu != 0 {
                let h = handle(m.ordinal, page.id);
                if page.fallback {
                    m.unmap(p, Some(&page), h);
                    m.release(p, Some(&page), h);
                } else {
                    m.free(p, &page, h);
                }
                page.cpu = 0;
            }
            p.call(m, Some(&page), Call::Discard(page.id));
            true
        })
        .unwrap_or(false)
    }
}

/// The guard pins the containing owner and releases its mutex on drop.
/// Only the page operations below take the second, member-wide mutex.
pub trait Client: Storage {
    type Guard;
    fn owner_lock(&mut self) -> Option<Self::Guard>;
    fn request(
        &mut self,
        reg: &super::Registration,
        m: Option<&super::Member<'_>>,
        op: super::Call<'_>,
    ) -> NvStatus;
}

pub struct Joined<'a, 'b, P> {
    pub manager: &'a mut Manager<'b>,
    pub provider: &'a mut P,
}

impl<P: Client> super::Provider for Joined<'_, '_, P> {
    fn state(&self) -> (u8, u8) {
        self.provider.state()
    }
    fn locked<R>(
        &mut self,
        _: &super::Registration,
        m: &mut super::Member<'_>,
        run: impl FnOnce(&mut Self, &mut super::Member<'_>) -> R,
    ) -> Option<R> {
        let _guard = self.provider.owner_lock()?;
        Some(run(self, m))
    }
    fn call(
        &mut self,
        r: &super::Registration,
        m: Option<&super::Member<'_>>,
        op: super::Call<'_>,
    ) -> NvStatus {
        match op {
            super::Call::Create(out) => {
                *out = self.manager.create(self.provider);
                if out.is_some() {
                    NvStatus::OK
                } else {
                    NvStatus::INSUFFICIENT_RESOURCES
                }
            }
            super::Call::Destroy(page) => {
                if self.manager.destroy(self.provider, page) {
                    NvStatus::OK
                } else {
                    NvStatus::INSUFFICIENT_RESOURCES
                }
            }
            op => self.provider.request(r, m, op),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Call as Op, Member, Registration, Request};
    use super::*;
    use core::cell::Cell;
    extern crate std;
    use std::rc::Rc;

    const CLIENT: Handles = Handles {
        client: 11,
        device: 21,
        subdevice: 31,
    };
    const POLICY: Policy = Policy {
        capabilities: 1 << 53,
        global_enabled: true,
        adapter_enabled: true,
    };
    #[derive(Default)]
    struct Lab {
        owner: Rc<Cell<bool>>,
        held: bool,
        reject: bool,
        fail_map: bool,
        physical: u64,
        release: u32,
        unmap: u64,
        original: u32,
        client_free: u32,
        system: u32,
    }
    struct Guard(Rc<Cell<bool>>);
    impl Drop for Guard {
        fn drop(&mut self) {
            assert!(self.0.replace(false));
        }
    }
    impl Client for Lab {
        type Guard = Guard;
        fn owner_lock(&mut self) -> Option<Self::Guard> {
            assert!(!self.held && !self.owner.replace(true));
            Some(Guard(self.owner.clone()))
        }
        fn request(&mut self, _: &Registration, _: Option<&Member<'_>>, op: Op<'_>) -> NvStatus {
            match op {
                Op::Zero { cpu } => {
                    assert!(self.owner.get() && !self.held);
                    assert_eq!(cpu, 0x930000);
                }
                Op::Duplicate(b) => {
                    assert!(!self.owner.get());
                    assert_eq!(word(b, 16), 0xff08_0011);
                }
                Op::Free(_) => {
                    assert!(!self.owner.get());
                    self.client_free += 1;
                }
                _ => panic!(),
            }
            NvStatus::OK
        }
    }
    impl Storage for Lab {
        fn state(&self) -> (u8, u8) {
            (0, 0)
        }
        fn locked<R>(
            &mut self,
            m: &mut Manager<'_>,
            run: impl FnOnce(&mut Self, &mut Manager<'_>) -> R,
        ) -> Option<R> {
            assert!(self.owner.get() && !self.held);
            if self.reject {
                return None;
            }
            self.held = true;
            let result = run(self, m);
            self.held = false;
            Some(result)
        }
        fn field(&mut self, id: Option<u16>) -> u64 {
            if id.is_some() {
                0x50008
            } else {
                0x60050
            }
        }
        fn call(&mut self, m: &Manager<'_>, page: Option<&Page>, op: Call<'_>) -> NvStatus {
            match op {
                Call::Record(1) => assert_eq!(m.occupied[0], 3),
                Call::Discard(1) => assert_eq!(m.occupied[0], 1),
                Call::System(b) => {
                    self.system += 1;
                    assert_eq!(
                        (word(b, 8), word(b, 16), word(b, 32)),
                        (0xff08_0011, 0, 4095)
                    );
                    b[24..32].copy_from_slice(&0x930000u64.to_le_bytes());
                }
                Call::Translate(addr) => *addr = self.physical,
                Call::Free(b) => {
                    self.original = word(b, 8);
                }
                Call::Heap(b) if word(b, 8) == 2 => {
                    assert_eq!(
                        (word(b, 44), word(b, 52), word(b, 56)),
                        if page.is_some() {
                            (0xff08_0011, 0x14004, 0x800000)
                        } else {
                            (0, 0x1000c, 0x804000)
                        }
                    );
                    put(b, 44, 0xabc);
                }
                Call::Heap(b) => {
                    assert_eq!((word(b, 8), word(b, 48)), (3, 1));
                    self.release = word(b, 44);
                }
                Call::Map(b) => {
                    assert_eq!(word(b, 8), if page.is_some() { 0xff08_0011 } else { 0xabc });
                    if self.fail_map {
                        return NvStatus(0x51);
                    }
                    b[32..40].copy_from_slice(&0x930000u64.to_le_bytes());
                }
                Call::Unmap(b, false) => {
                    self.unmap = mapping::address(b, 16, NvStatus::OK);
                }
                Call::Diagnostic => assert!(self.fail_map),
                _ => panic!(),
            }
            NvStatus::OK
        }
    }
    #[test]
    fn shared_handle_survives_failed_map_and_unmap_names_the_address_field() {
        for fail_map in [false, true] {
            let mut lab = Lab {
                fail_map,
                ..Lab::default()
            };
            let mut occupied = [0; 64];
            let mut m = Manager::new(CLIENT, 0, 1, &mut occupied);
            assert_eq!(m.initialize(&mut lab, POLICY), !fail_map);
            assert_eq!((m.handle(), lab.release), (0xabc, 0));
            m.shutdown(&mut lab);
            assert_eq!((m.handle(), m.cpu(), lab.release), (0, 0, 0xabc));
            assert_eq!(lab.unmap, if fail_map { 0 } else { 0x60050 });
        }
    }
    #[test]
    fn individual_backing_retries_mutex_after_client_free_and_honors_signed_limit() {
        for hi in [0xfe, 0xff, 0x8000_0000u64] {
            let mut lab = Lab {
                physical: hi << 32,
                ..Lab::default()
            };
            let mut occupied = [0; 64];
            let mut manager = Manager::new(CLIENT, 0, 0, &mut occupied);
            assert!(manager.initialize(&mut lab, POLICY));
            manager.occupied[0] = 1;
            let mut joined = Joined {
                manager: &mut manager,
                provider: &mut lab,
            };
            let mut groups = core::array::from_fn(|_| None);
            let mut member = Member {
                ordinal: 0,
                shared_handle: 0,
                occupied: &mut [0; 16],
                groups: &mut groups,
            };
            let mut reg = Registration::default();
            let req = Request {
                enabled: true,
                channel: Handles {
                    client: 33,
                    device: 44,
                    subdevice: 55,
                },
                flags: 0,
                adapter_client: 11,
                dma: 12,
            };
            assert_eq!(reg.attach(&mut joined, Some(&mut member), req), Some(0));
            assert_eq!(joined.provider.system, 1);
            let fallback = hi == 0xff;
            assert_eq!(joined.provider.original != 0, fallback);
            joined.provider.reject = true;
            assert!(!reg.retire(&mut joined, Some(&mut member), req.channel));
            assert_eq!(
                (joined.manager.occupied[0], member.occupied[0], reg.slot),
                (3, 1, Some(0))
            );
            joined.provider.reject = false;
            assert!(reg.retire(&mut joined, Some(&mut member), req.channel));
            assert_eq!(
                (joined.manager.occupied[0], member.occupied[0], reg.slot),
                (1, 0, None)
            );
            assert_eq!((lab.original, lab.client_free), (0xff08_0011, 1));
            assert_eq!(
                (lab.release, lab.unmap),
                if fallback {
                    (0xff08_0011, 0x50008)
                } else {
                    (0, 0)
                }
            );
        }
    }
}
