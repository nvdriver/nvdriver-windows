//! Process virtual address reservation before RM activation (621.01,
//! 141924430, 140e1d570, 141923e50, 141923eb0 and 1400a9900).
use super::root::PrivateRange;
use nv_win_abi::{NtStatus, NvStatus};

const ALIGNMENT: u32 = 1 << 29;

/// x64 DXGKARGCB_RESERVEGPUVIRTUALADDRESSRANGE. Explicit padding preserves
/// all bytes when reusing the Windows callback's in/out buffer.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Reservation {
    pub process: u64,
    pub size: u64,
    pub alignment: u32,
    pub padding: u32,
    pub start: u64,
    pub base: u64,
    pub flags: u32,
    pub trailing: u32,
}

impl Reservation {
    /// The addresses of the driver's own mappings. The stock driver has those elsewhere and makes no such request.
    pub const fn driver_window(process: u64) -> Self {
        let window = super::DRIVER_WINDOW;
        Self {
            process,
            size: window.end - window.start,
            alignment: ALIGNMENT,
            padding: 0,
            start: 0,
            base: window.start,
            flags: 0,
            trailing: 0,
        }
    }
}

const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Reservation>() == 0x30);
    assert!(offset_of!(Reservation, process) == 0);
    assert!(offset_of!(Reservation, size) == 8);
    assert!(offset_of!(Reservation, alignment) == 0x10);
    assert!(offset_of!(Reservation, start) == 0x18);
    assert!(offset_of!(Reservation, base) == 0x20);
    assert!(offset_of!(Reservation, flags) == 0x28);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessRanges {
    pub private: PrivateRange,
    pub user: PrivateRange,
    pub reserve_space: bool,
}

impl ProcessRanges {
    pub const fn new(descriptor: u8) -> Self {
        Self {
            private: PrivateRange::new(descriptor),
            user: PrivateRange { start: 0, bytes: 0 },
            reserve_space: descriptor & 8 != 0,
        }
    }

    /// Call at PASSIVE_LEVEL with the previously published process handle.
    /// A failing second request leaves the successful first request intact.
    /// 141924430 requires exactly zero from this worker.
    pub fn reserve(
        &mut self,
        process: u64,
        system: bool,
        extra: u64,
        mut callback: impl FnMut(&mut Reservation) -> NtStatus,
    ) -> NtStatus {
        let mut request = Reservation {
            process,
            ..Reservation::default()
        };
        if !system {
            self.reserve_space = true;
            request.base = u64::from(ALIGNMENT);
            request.size = (1u64 << 32) - request.base;
            request.alignment = ALIGNMENT;
            request.flags |= 1;
            let result = callback(&mut request);
            if result.0 < 0 {
                return result;
            }
            self.user = PrivateRange {
                start: request.start,
                bytes: request.size,
            };
        }
        if extra > self.private.bytes {
            return NtStatus(0xc000_0099u32 as i32);
        }
        let base = if system {
            u64::from(ALIGNMENT)
        } else {
            1u64 << 32
        };
        request.alignment = ALIGNMENT;
        request.start = 0;
        request.base = base;
        request.size = base.wrapping_add(extra);
        request.flags &= !1;
        let result = callback(&mut request);
        if result.0 >= 0 {
            self.private = PrivateRange {
                start: request.start,
                bytes: request.size,
            };
        }
        result
    }
}

/// Per-GPU inputs read by the host RM provider at 140564ee0. The last
/// two fields are retained as separate predicates pending role resolution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReservationPolicy {
    pub gsp_managed: bool,
    pub flag_5475: bool,
    pub flag_547f: bool,
}
impl ReservationPolicy {
    pub const fn extra(self) -> u64 {
        if self.gsp_managed || (self.flag_5475 && !self.flag_547f) {
            ALIGNMENT as u64
        } else {
            0
        }
    }

    /// Host control 90f10107. Successful lookup writes just the second qword.
    pub fn query(self, resolved: bool, params: &mut [u8; 16]) -> NvStatus {
        if !resolved {
            return NvStatus::INVALID_CLASS;
        }
        params[8..].copy_from_slice(&self.extra().to_le_bytes());
        NvStatus::OK
    }
}
