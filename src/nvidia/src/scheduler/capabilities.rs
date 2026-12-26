//! 621.01 preemption dependencies on the WDDM adapter. 1418b35c0
//! selects the scheduler path. 141951702 also checks the descriptor for
//! engine type 1 before reporting finer preemption to VidSch.
use super::reset::Worker;
use crate::settings::PreemptionSettings;

const MID_BUFFER: u64 = 1 << 0x2d;
const ASYNC: u64 = 1 << 0x30;
const SCG: u64 = 1 << 0x31;
const COPY: u64 = 1 << 0x32;
const CONTEXT_TIMEOUT: u64 = 1 << 0x38;
const CUDA: u64 = 1 << 0x34;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub bits: u64,
    /// Bit 52h of the 96-bit bitmap. Set for architectures from 1b0h.
    pub architecture_1b0: bool,
    /// C90, 64-bit value in 140e1ec40 semaphore releases.
    pub wide_signal: bool,
    /// Bits 53h and 54h of the 96-bit bitmap.
    pub virtual_mid: bool,
    pub virtual_async: bool,
}

impl Capabilities {
    /// 1418a8fa9. Apply only a successful A0800301h result (+34h).
    pub fn virtual_response(&mut self, flags: u32) {
        self.virtual_mid = flags & 0x4000 != 0;
        if self.virtual_mid {
            self.virtual_async = flags & 0x8000 != 0;
        }
    }

    /// Set-only update. Previously established bits can participate
    /// in later checks even if this call does not set them again.
    pub fn update(
        &mut self,
        settings: PreemptionSettings,
        version: u32,
        bus: u32,
        virtualized: bool,
        adapter_flags: u8,
    ) {
        if settings.mid_buffer()
            && version >= 0x2100
            && (matches!(bus, 3 | 4) || (virtualized && self.virtual_mid))
        {
            self.bits |= MID_BUFFER;
            if settings.asynchronous() && (!virtualized || self.virtual_async) {
                self.bits |= ASYNC;
            }
            if settings.scg() && adapter_flags & 0x80 == 0 {
                self.bits |= SCG;
            }
            if settings.copy_engine() {
                self.bits |= COPY;
            }
        }
        if settings.cuda() && version >= 0x2300 && self.bits & MID_BUFFER != 0 {
            self.bits |= CUDA;
        }
        // 1418b3712, independent of the mid-buffer and CUDA gates.
        self.bits |= CONTEXT_TIMEOUT;
    }

    /// 1418b2b2c..b51 and 1418b3724..3742. Both updates are set-only.
    pub fn update_architecture(&mut self, architecture: u32, implementation: u32) {
        self.wide_signal |= architecture > 0x170 || (architecture == 0x170 && implementation >= 2);
        self.architecture_1b0 |= architecture >= 0x1b0;
    }

    pub fn context_timeout(self) -> bool {
        self.bits & CONTEXT_TIMEOUT != 0
    }

    /// Flags used by the context constructor on the current software
    /// scheduler subset. 141942e71..2f4f normalizes bit 16 before
    /// considering preemption. Cloning roles 17h and 18h clears bit 14
    /// afterwards, without putting bit 6 back. This is a projection,
    /// not the full descriptor or a preemption advertisement.
    pub fn context_flags(self, role: u32) -> Option<u32> {
        let mid = self.bits & MID_BUFFER != 0;
        let bit6 = match role {
            1 | 0x16..=0x18 => !mid,
            0x0b..=0x0d | 0x1d => !mid || self.bits & COPY == 0,
            2 => return Some(1),
            _ => return None,
        };
        Some(0x10000 | (u32::from(bit6) << 6))
    }

    pub fn worker(self) -> Worker {
        if self.bits & MID_BUFFER == 0 {
            Worker::Sequence
        } else {
            Worker::Fence
        }
    }

    pub fn granularity(self, type_one_flags: Option<u32>) -> (u32, u32) {
        if self.bits & MID_BUFFER != 0 && type_one_flags.is_some_and(|f| f & 0x4000 != 0) {
            (400, 200)
        } else {
            (100, 100)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn different_tests_for_reset_and_caps() {
        let cfg = PreemptionSettings::from_bytes(10, 26300, [1, 1, 0, 1, 0, 0]);
        let mut c = Capabilities::default();
        assert_eq!(c.worker(), Worker::Sequence);
        c.update(cfg, 0x2600, 3, false, 0);
        assert_eq!(c.bits, CONTEXT_TIMEOUT | MID_BUFFER | ASYNC | COPY | CUDA);
        assert_eq!(c.worker(), Worker::Fence);
        assert_eq!(c.granularity(None), (100, 100));
        assert_eq!(c.granularity(Some(0x8000)), (100, 100));
        assert_eq!(c.granularity(Some(0x4000)), (400, 200));
    }

    #[test]
    fn capability_updates_are_not_assignments() {
        let cfg = PreemptionSettings::from_bytes(10, 26300, [2, 3, 4, 0, 0, 0]);
        let mut c = Capabilities::default();
        c.virtual_response(0xc000);
        c.virtual_response(0);
        assert!(!c.virtual_mid && c.virtual_async);
        c.update(cfg, 0x2600, 8, true, 0);
        assert_eq!(c.bits, CONTEXT_TIMEOUT);
        c.update_architecture(0x1af, 0);
        assert!(!c.architecture_1b0);
        c.update_architecture(0x1b0, 0);
        c.update_architecture(0, 0);
        assert!(c.architecture_1b0);
        c.virtual_response(0x4000);
        c.update(cfg, 0x2100, 8, true, 0x80);
        assert_eq!(c.bits, CONTEXT_TIMEOUT | MID_BUFFER);
        c.update(cfg, 0x2300, 8, false, 0);
        assert_eq!(c.bits, CONTEXT_TIMEOUT | MID_BUFFER | CUDA);
        c.update(cfg, 0x2100, 4, false, 0);
        assert_eq!(c.bits, CONTEXT_TIMEOUT | MID_BUFFER | CUDA | ASYNC | SCG);
    }
}
