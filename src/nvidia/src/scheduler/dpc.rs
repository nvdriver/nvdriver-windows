//! WDDM notification handoff, independent of the private adapter KDPC.
//! 621.01 140e260e0, 140df52c0, 140e25280, 140e25ed0.
use crate::wddm_state::publication::Access;
use core::sync::atomic::{AtomicU32, Ordering};

/// Resident from adapter construction. The active count belongs to the
/// incoming adapter. Pending belongs to the linked notification target.
#[derive(Default)]
pub struct Delivery {
    active: AtomicU32,
    pending: AtomicU32,
}

impl Delivery {
    /// Only after NotifyInterrupt returns, before attempting QueueDpc.
    /// Its Boolean result does not acknowledge the notification.
    pub fn published(&self) {
        self.pending.swap(1, Ordering::SeqCst);
    }

    pub fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire) != 0
    }

    pub fn active(&self) -> u32 {
        self.active.load(Ordering::Acquire)
    }

    /// The registered callback first services the linked tracking object
    /// if present. It can create a notification on this very pass. A new
    /// update inside NotifyDpc remains pending for a subsequent pass.
    pub fn service(
        &self,
        linked: Option<(&Access, &Self)>,
        service_tracking: impl FnOnce(),
        notify: impl FnOnce(),
    ) {
        self.active.fetch_add(1, Ordering::SeqCst);
        if let Some((access, target)) = linked {
            if access.dpc() {
                service_tracking();
                // 140e252ff tests pending. 140e25f4c ignores the old
                // value from the exchange. This is not a consumer lock.
                if target.pending() {
                    target.pending.swap(0, Ordering::SeqCst);
                    notify();
                }
            }
        }
        self.active.fetch_sub(1, Ordering::SeqCst);
    }
}
