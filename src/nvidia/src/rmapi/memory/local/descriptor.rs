//! Single-address type-2 framebuffer and type-4 virtual descriptors. Only scalar state lives in the pool record. The reservation
//! is owned separately. The empty per-GPU override list uses the inline
//! address slot. No process or kernel pointers are serialized.
use super::{put, wide, word, Reservation, NO_MEMORY};
use nv_win_abi::NvStatus;

const BYTES: usize = 0x190;
const ADDRESS: usize = 0x188;
const PAGE: u64 = 4096;

fn set(data: &mut [u8], offset: usize, v: u64) {
    data[offset..offset + 8].copy_from_slice(&v.to_le_bytes());
}

/// 1401BF090, type 2, inline storage, one address and flags 20000h.
pub struct Storage<B>(B);

impl<B: AsRef<[u8]> + AsMut<[u8]>> Storage<B> {
    pub fn new(size: u64, pool: impl FnOnce(usize) -> Option<B>) -> Result<Self, NvStatus> {
        Self::record(size, 0x20600, 2, pool)
    }

    fn record(
        size: u64,
        flags: u64,
        kind: u32,
        pool: impl FnOnce(usize) -> Option<B>,
    ) -> Result<Self, NvStatus> {
        if size == 0 {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut storage = pool(BYTES).ok_or(NO_MEMORY)?;
        let data = storage.as_mut();
        if data.len() != BYTES {
            return Err(NO_MEMORY);
        }
        data.fill(0);
        set(data, 8, flags);
        set(data, 0x20, 1);
        set(data, 0x30, size);
        set(data, 0x38, size);
        put(data, 0x68, kind);
        for index in [0x6c, 0x70, 0x74, 0x8c, 0x90] {
            put(data, index, 1);
        }
        put(data, 0x11c, 24);
        put(data, 0x178, PAGE as u32);
        put(data, 0x17c, u32::MAX);
        Ok(Self(storage))
    }

    pub(super) fn bind<R: AsRef<[u8]> + AsMut<[u8]>>(
        reservation: &Reservation<R>,
        size: u64,
        kind: u32,
        properties: u32,
        pool: impl FnOnce(usize) -> Option<B>,
    ) -> Result<Self, NvStatus> {
        if !reservation.contiguous() || size > reservation.extent() {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        let mut descriptor = Self::new(size, pool)?;
        descriptor.populate(
            u64::from_le_bytes(reservation.addresses()[0]),
            kind,
            properties,
        );
        Ok(descriptor)
    }

    // The ordinary attachment and descriptor have separate final releases.
    pub(super) fn prepare_attachment(&mut self) {
        put(self.0.as_mut(), 0x6c, 0);
    }
    pub(super) fn detach(&mut self) {
        put(self.0.as_mut(), 0x90, 0);
    }
    pub(super) fn retire(&mut self) {
        put(self.0.as_mut(), 0x8c, 0);
    }

    /// Read-only comparison of the scalar representation. The owner,
    /// heap and embedded list methods have no address fields in Rust.
    pub fn scalars(&self) -> &[u8] {
        self.0.as_ref()
    }

    /// 1401C2610, 14064E6AE and 1401BFFB0. The first physical page
    /// includes any byte displacement at the beginning of the extent.
    pub fn populate(&mut self, address: u64, kind: u32, properties: u32) {
        let b = self.0.as_mut();
        set(b, 8, 0x20602);
        put(b, 0x84, if kind == 6 { 0x100 } else { kind });
        put(b, 0x94, properties);
        self.range(address);
    }

    fn range(&mut self, address: u64) {
        let b = self.0.as_mut();
        let size = wide(b, 0x30);
        let offset = address & (PAGE - 1);
        let span = size.wrapping_add(offset).wrapping_add(PAGE - 1) & !(PAGE - 1);
        set(b, 0x18, span >> 12);
        set(b, 0x38, span);
        put(b, 0x60, offset as u32);
        set(b, ADDRESS, address - offset);
    }

    /// 1401C0D30, selector one, no per-GPU overrides. The shift is
    /// explicitly 32 bits. The owner must validate the requested extent.
    pub fn address(&self, index: u32) -> u64 {
        wide(self.scalars(), ADDRESS).wrapping_add(u64::from(index << 12))
    }

    pub fn set_granularity(&mut self, bytes: u64) {
        set(self.0.as_mut(), 0x10, bytes);
    }

    /// 1406E5120, type 2 with both selectors one.
    pub fn select_granularity(&mut self, diagnostic: impl FnOnce(u32)) -> NvStatus {
        match wide(self.scalars(), 0x10) {
            0 => self.set_granularity(PAGE),
            PAGE => {}
            _ => {
                diagnostic(0x5f2);
                return NvStatus::INVALID_ARGUMENT;
            }
        }
        NvStatus::OK
    }
}

/// 1403CE5B0 for class 70h. A virtual range has no physical
/// reservation or framebuffer granularity selection.
pub struct Virtual<B>(Storage<B>);

impl<B: AsRef<[u8]> + AsMut<[u8]>> Virtual<B> {
    pub fn new(
        base: u64,
        bytes: u64,
        pool: impl FnOnce(usize) -> Option<B>,
    ) -> Result<Self, NvStatus> {
        let mut record = Storage::record(bytes, 0x600, 4, pool)?;
        record.range(base);
        Ok(Self(record))
    }

    pub fn scalars(&self) -> &[u8] {
        self.0.scalars()
    }

    /// Transfer a staged record into private provider storage.
    pub fn retain<T: AsRef<[u8]> + AsMut<[u8]>>(
        &self,
        pool: impl FnOnce(usize) -> Option<T>,
    ) -> Result<Virtual<T>, NvStatus> {
        let mut b = pool(BYTES).ok_or(NO_MEMORY)?;
        if b.as_mut().len() != BYTES {
            return Err(NO_MEMORY);
        }
        b.as_mut().copy_from_slice(self.scalars());
        Ok(Virtual(Storage(b)))
    }

    /// 1403CDA50 after successful type-4 manager admission, for a
    /// single reference without additional mappings. The self links
    /// are implicit. Only a device-associated view needs 1403CD630.
    pub fn attach<F: FnOnce(&[u8])>(self, unlink: Option<F>) -> VirtualView<B, F> {
        let mut scalars = [0; 128];
        put(&mut scalars, 4, 0x70);
        scalars[8..16].copy_from_slice(&self.scalars()[0x30..0x38]);
        put(&mut scalars, 0x14, 1);
        scalars[0x28] = 1;
        VirtualView {
            descriptor: self.0,
            scalars,
            unlink,
        }
    }
}

#[must_use]
pub struct VirtualView<B: AsRef<[u8]> + AsMut<[u8]>, F: FnOnce(&[u8])> {
    descriptor: Storage<B>,
    scalars: [u8; 128],
    unlink: Option<F>,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>, F: FnOnce(&[u8])> VirtualView<B, F> {
    pub fn scalars(&self) -> &[u8; 128] {
        &self.scalars
    }
    pub fn descriptor(&self) -> &[u8] {
        self.descriptor.scalars()
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>, F: FnOnce(&[u8])> Drop for VirtualView<B, F> {
    fn drop(&mut self) {
        // 14054FCD1 -> 1403CE710, then 14054FD7E. The association
        // callback observes no links and one remaining reference.
        self.descriptor.detach();
        if let Some(unlink) = self.unlink.take() {
            unlink(self.descriptor.scalars());
        }
        self.descriptor.retire();
    }
}

/// Keep the physical reference until the descriptor is no longer in use.
/// The caller must quiesce mappings before returning the reservation.
#[must_use]
pub struct Contiguous<D, B> {
    descriptor: Storage<D>,
    reservation: Reservation<B>,
}

impl<D: AsRef<[u8]> + AsMut<[u8]>, B: AsRef<[u8]> + AsMut<[u8]>> Contiguous<D, B> {
    /// Caller supplies the adjusted D+80, D+4C and D+04. Failure returns
    /// the intact reservation so the caller can unwind under its heap lock.
    pub fn bind(
        reservation: Reservation<B>,
        size: u64,
        kind: u32,
        properties: u32,
        pool: impl FnOnce(usize) -> Option<D>,
    ) -> Result<Self, (NvStatus, Reservation<B>)> {
        let descriptor = match Storage::bind(&reservation, size, kind, properties, pool) {
            Ok(d) => d,
            Err(e) => return Err((e, reservation)),
        };
        Ok(Self {
            descriptor,
            reservation,
        })
    }
    pub fn select_granularity(&mut self, diagnostic: impl FnOnce(u32)) -> NvStatus {
        self.descriptor.select_granularity(diagnostic)
    }
    pub fn size(&self) -> u64 {
        wide(self.descriptor.scalars(), 0x30)
    }
    pub fn pages(&self) -> u64 {
        wide(self.descriptor.scalars(), 0x18)
    }
    pub fn kind(&self) -> u32 {
        word(self.descriptor.scalars(), 0x84)
    }
    pub fn page_address(&self, page: u32) -> Option<u64> {
        (u64::from(page) < self.pages()).then(|| self.descriptor.address(page))
    }
    /// Unattached or already detached single-reference case only.
    pub fn into_reservation(mut self) -> Reservation<B> {
        self.descriptor.retire();
        drop(self.descriptor);
        self.reservation
    }
}
