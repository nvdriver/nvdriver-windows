//! Ordinary class 40h after resolving the ancestor. This profile requires
//! a stable default heap, no partition override, disabled accounting, a
//! single local GPU, enabled preallocation and no fallback to scatter.
//! Other profiles must remain with their own constructors.
use super::{
    adjustment::Config,
    attachment::{self, Attached, Provider},
    physical::{Boundary, Error},
    validation::{self, Context, Report},
    word, Owner, Placement,
};
use nv_win_abi::NvStatus;

/// The same provider owns placement, guard state and final release.
/// The allocator lock is internal to place/release and is distinct from
/// the adapter guard. Implementations resolve the current owner on demand.
pub trait Service: Provider + crate::rmapi::guard::Control {
    fn place(&self, plan: Placement, addresses: &mut [[u8; 8]]) -> Result<NvStatus, Boundary>;
    /// Default capability +1A0 from the 140124640 selection.
    fn capability(&self) -> Option<u32>;
    fn filter_enabled(&self) -> bool;
    /// 14013D200 writes a QWORD. The caller tests its low byte.
    fn sample(&self) -> Result<u64, NvStatus>;
    /// G+A50 set without the G+5482 exemption.
    fn require_special(&self) -> bool;
    /// G+21A0 at the point of use.
    fn unavailable(&self) -> bool;
}

/// Resolved ordinary call inputs. The caller must pass the matched
/// ancestor handle separately from any newly allocated handle.
pub struct Ordinary {
    pub config: Config,
    pub client_value: u32,
    pub ancestor_mode: u32,
}

impl Ordinary {
    /// 14054CE24. Earlier admission mutations survive every later error.
    #[inline(never)]
    pub fn construct<P: Service>(
        &self,
        provider: P,
        context: &mut impl Context,
        ancestor_handle: u32,
        p: &mut [u8; 128],
    ) -> Result<Attached<P>, Error> {
        let status = validation::admit(context, self.ancestor_mode, p);
        if status != NvStatus::OK {
            return Err(status.into());
        }
        let primary = word(p, 24);
        let secondary = word(p, 28);
        let flags = word(p, 8);
        if primary & 0x0600_0000 != 0 || flags & 0x80000 != 0 {
            provider.diagnostic(0x277, Report::Log);
            return Err(NvStatus::INVALID_ARGUMENT.into());
        }
        if !matches!(primary, 0x0080_0000 | 0x1080_0000) || secondary & 0x0800_0000 != 0 {
            return Err(Error::Boundary(Boundary::Unsupported));
        }
        if secondary & 0x0600_0000 == 0x0200_0000 {
            provider.diagnostic(0x2a2, Report::Log);
            return Err(NvStatus::INVALID_ARGUMENT.into());
        }
        // 14054D047. Exclude non-preallocated, explicit-address,
        // compressed and other unverified routes before claiming memory.
        if flags & !0x1c40c != 0 || secondary & !0x40343 != 8 || word(p, 4) > 17 || word(p, 32) != 0
        {
            return Err(Error::Boundary(Boundary::Unsupported));
        }
        let owner = Owner {
            layout: self.config.layout,
            client_value: self.client_value,
            alternate: false,
            allow_fallback: false,
        };
        let reservation = owner.reserve_with(
            p,
            |n| {
                let buffer = provider.pool(n).filter(|b| b.as_ref().len() == n);
                if buffer.is_none() {
                    provider.diagnostic(0x131, Report::Check);
                }
                buffer
            },
            |plan, entries| provider.place(plan, entries).map_err(Error::Boundary),
        )?;
        let result = guarded(&provider, || {
            attachment::prepare(
                &provider,
                &self.config,
                self.client_value,
                ancestor_handle,
                p,
                &reservation,
            )
        });
        attachment::finish(provider, p, reservation, result)
    }
}

fn guarded<T>(s: &impl Service, f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    // 14054D133. Ownership of either mask prevents recursive acquisition.
    let borrowed = s.owns_adapter() || s.owns_all();
    if borrowed {
        s.diagnostic(0x2ec, Report::Check);
    } else {
        let status = s.acquire(0x2000);
        if status != NvStatus::OK {
            s.diagnostic(0x2e6, Report::Check);
            return Err(status.into());
        }
    }
    let result = authorize(s).map_err(Error::Status).and_then(|()| f());
    // 14054D7CA. Work buffers have left scope. The caller still owns
    // the reservation. Even a failing unlock cannot overwrite result.
    if !borrowed {
        let _ = s.unlock();
    }
    result
}

fn authorize(s: &impl Service) -> Result<(), NvStatus> {
    if let Some(bits) = s.capability() {
        if s.filter_enabled() && bits & 0x100 != 0 && s.sample().is_ok_and(|v| v as u8 > 0x7f) {
            return Err(NvStatus(0x1a));
        }
    }
    if s.require_special() {
        s.diagnostic(0x306, Report::Check);
        return Err(NvStatus(0x56));
    }
    if s.unavailable() {
        return Err(NvStatus(3));
    }
    Ok(())
}
