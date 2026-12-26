//! Single-reference, preallocated class 40h on the ordinary local path.
//! The caller has already selected the device and heap, admitted the
//! packet and excluded remote, accounting and auxiliary mapping paths.
use super::{
    adjustment::{Adjustment, Config},
    descriptor::Storage,
    physical::{Boundary, Error},
    put,
    validation::Report,
    wide, word, Reservation, NO_MEMORY,
};
use nv_win_abi::NvStatus;

/// Stable owner of the selected heap and the nonpaged buffers. Hold it
/// through final destruction. Release takes the primary allocator lock
/// itself. Unlink and pool operations happen outside that lock.
pub trait Provider {
    type Buffer: AsRef<[u8]> + AsMut<[u8]>;
    fn pool(&self, bytes: usize) -> Option<Self::Buffer>;
    fn diagnostic(&self, site: u32, action: Report);
    /// 1403CD630. The singleton is already unlinked. The descriptor
    /// remains valid throughout the provider's removal callbacks.
    fn unlink(&self, descriptor: &[u8]);
    fn release(&self, addresses: &[[u8; 8]], bytes: u64, special: bool);
}

/// There is no duplicate or borrowed descriptor on this route. The
/// existence of the object represents the active self-linked view.
#[must_use]
pub struct Attached<P: Provider> {
    scalars: [u8; 128],
    descriptor: Storage<P::Buffer>,
    reservation: Option<Reservation<P::Buffer>>,
    provider: P,
}

impl<P: Provider> Attached<P> {
    /// O+100..17F. Rust ownership replaces the provider, descriptor and
    /// both self pointers. Those slots are zero in this scalar view.
    pub fn scalars(&self) -> &[u8; 128] {
        &self.scalars
    }
    pub fn descriptor(&self) -> &Storage<P::Buffer> {
        &self.descriptor
    }
    pub fn size(&self) -> u64 {
        wide(&self.scalars, 8)
    }
    pub fn page_address(&self, index: u32) -> Option<u64> {
        (u64::from(index) < wide(self.descriptor.scalars(), 0x18))
            .then(|| self.descriptor.address(index))
    }
}

impl<P: Provider> Drop for Attached<P> {
    fn drop(&mut self) {
        // 14054DA70 -> 1403CE710, then 140307B80. Release the physical
        // reference and its record before the last descriptor reference.
        self.descriptor.detach();
        self.provider.unlink(self.descriptor.scalars());
        if let Some(r) = self.reservation.take() {
            r.rollback(|a, n, f| self.provider.release(a, n, f));
        }
        self.descriptor.retire();
    }
}

/// 14054D247 through the end of construction. Consumes the sole physical
/// reference on all returns. An unhandled branch is a local boundary,
/// never an inferred RM status.
#[inline(never)]
pub fn attach<P: Provider>(
    provider: P,
    config: &Config,
    client: u32,
    ancestor_handle: u32,
    p: &mut [u8; 128],
    reservation: Reservation<P::Buffer>,
) -> Result<Attached<P>, Error> {
    let result = prepare(&provider, config, client, ancestor_handle, p, &reservation);
    finish(provider, p, reservation, result)
}

// The outer constructor relinquishes only its own guard before this step.
pub(super) fn finish<P: Provider>(
    provider: P,
    p: &[u8; 128],
    reservation: Reservation<P::Buffer>,
    result: Result<Storage<P::Buffer>, Error>,
) -> Result<Attached<P>, Error> {
    let descriptor = match result {
        Ok(b) => b,
        Err(e) => {
            // The work and any unattached descriptor have already unwound.
            reservation.rollback(|a, n, f| provider.release(a, n, f));
            return Err(e);
        }
    };
    let mut scalars = [0; 128];
    put(&mut scalars, 4, 0x40);
    scalars[8..16].copy_from_slice(&p[64..72]);
    put(&mut scalars, 0x14, 1);
    scalars[0x28] = 1;
    for (to, from) in [
        (0x10, 0),
        (0x58, 24),
        (0x5c, 28),
        (0x64, 4),
        (0x68, 8),
        (0x6c, 116),
    ] {
        put(&mut scalars, to, word(p, from));
    }
    Ok(Attached {
        scalars,
        descriptor,
        reservation: Some(reservation),
        provider,
    })
}

#[inline(never)]
pub(super) fn prepare<P: Provider>(
    provider: &P,
    config: &Config,
    client: u32,
    ancestor_handle: u32,
    p: &mut [u8; 128],
    reservation: &Reservation<P::Buffer>,
) -> Result<Storage<P::Buffer>, Error> {
    let flags = word(p, 8);
    let secondary = word(p, 28);
    if !reservation.contiguous()
        || word(p, 24) != 0x1080_0000
        || flags & !0x1c40c != 0
        || flags & 0x8000 == 0
        || secondary & !0x40343 != 8
        || matches!(word(p, 0), 0 | 0xdeaf_0000..=0xdeaf_0003 | u32::MAX)
        || word(p, 4) > 17
        || word(p, 32) != 0
        || wide(p, 64) == 0
    {
        return Err(Error::Boundary(Boundary::Unsupported));
    }
    let pool = |n| provider.pool(n);
    let check = |site| provider.diagnostic(site, Report::Check);
    let mut work = Adjustment::begin(p, client, ancestor_handle, |n| {
        let b = pool(n).filter(|b| b.as_ref().len() == n);
        if b.is_none() {
            provider.diagnostic(
                if n == 192 { 0x313 } else { 0x316 },
                Report::Detail(NO_MEMORY),
            );
        }
        b
    })?;
    let status = work
        .adjust(p, config, pool, check)
        .map_err(Error::Boundary)?;
    if status != NvStatus::OK {
        return Err(status.into());
    }

    // 14054C42B. These errors occur after the adjustment has written
    // back its attributes and before allocating any descriptor.
    let rejection = if flags & 0x400 != 0 {
        Some(0x4e9)
    } else if secondary & 0x40 != 0 {
        Some(0x4fe)
    } else if word(p, 0x6c) != 0 {
        Some(0x505)
    } else {
        None
    };
    if let Some(site) = rejection {
        provider.diagnostic(site, Report::Log);
        work.cancel(pool, check).map_err(Error::Boundary)?;
        return Err(NvStatus::INVALID_ARGUMENT.into());
    }

    let d = work.data();
    let size = wide(d, 0x80);
    if size == 0 || size > reservation.extent() {
        work.cancel(pool, check).map_err(Error::Boundary)?;
        return Err(Error::Boundary(Boundary::Geometry));
    }
    let mut b = match Storage::bind(reservation, size, word(d, 0x4c), word(d, 4), pool) {
        Ok(b) => b,
        Err(status) => {
            provider.diagnostic(0x56c, Report::Detail(status));
            work.cancel(pool, check).map_err(Error::Boundary)?;
            return Err(status.into());
        }
    };
    // 14054C8EE publishes the old inline address of the fresh descriptor.
    // The logical limit is visible even if the subsequent selector fails.
    p[80..88].fill(0);
    p[88..96].copy_from_slice(&(size - 1).to_le_bytes());
    b.prepare_attachment();
    if secondary & 0x300 == 0x200 {
        check(0x37f);
        b.retire();
        return Err(NvStatus(0x56).into());
    }
    let status = b.select_granularity(check);
    if status != NvStatus::OK {
        b.retire();
        return Err(status.into());
    }
    p[64..72].copy_from_slice(&size.to_le_bytes());
    let address = b
        .address(0)
        .wrapping_add(u64::from(word(b.scalars(), 0x60)));
    p[80..88].copy_from_slice(&address.to_le_bytes());
    Ok(b)
}
