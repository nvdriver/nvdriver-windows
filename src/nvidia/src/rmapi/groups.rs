//! The manager has separate namespaces for PCI registrations, physical
//! GPU instances and device slots. 204h enumerates the last of these.
//! A WDDM owner has one physical GPU. Its slot need not be slot zero.
use nv_win_abi::NvStatus;

pub const NO_DEVICE: u32 = 32;

/// 14010D3E0 ordinary board properties. Keep untranslated owner offsets
/// where the producer name is unknown. The member count is obtained from
/// the device, never from an independently supplied flag.
#[derive(Clone, Copy, Default)]
pub struct GpuProperties {
    pub board: u32,
    pub subdevice: u32,
    pub activity: u32,
    pub object_lookup: bool,
    pub field_460c: u32,
    pub a8a: bool,
    pub a47: bool,
    pub mode_55d3: bool,
    pub mode_55d4: bool,
    pub mode_55d6: bool,
    pub de8: bool,
    pub bus_88: bool,
    pub a5e: bool,
    pub abb: bool,
    pub has_22b8: bool,
}

impl GpuProperties {
    // The existing single-board VFIO result, prior to a board-ID override
    // or any new measurements from the hardware property producers.
    pub const fn single_board(id: u32) -> Self {
        Self {
            board: id,
            subdevice: 0,
            activity: 1,
            object_lookup: true,
            field_460c: 0,
            a8a: false,
            a47: false,
            mode_55d3: false,
            mode_55d4: false,
            mode_55d6: false,
            de8: false,
            bus_88: false,
            a5e: false,
            abb: false,
            has_22b8: false,
        }
    }

    pub(super) fn flags(&self, members: u32) -> u32 {
        // 140122B30 returns 3 before considering either of the lower modes.
        let mode = !self.mode_55d6 && (self.mode_55d4 || self.mode_55d3);
        let high = if self.a5e {
            0x80
        } else if self.abb && self.has_22b8 {
            0x180
        } else if self.bus_88 {
            0x100
        } else {
            0
        };
        u32::from(self.object_lookup || self.field_460c != 0)
            | (u32::from(members.count_ones() > 1) << 1)
            | (u32::from(self.a8a) << 2)
            | (u32::from(self.a47) << 3)
            | (u32::from(mode) << 4)
            | (u32::from(self.de8 || self.bus_88) << 5)
            | high
    }
}

#[derive(Clone, Copy)]
pub struct DeviceGroups {
    // M+778 pointers and each live D+50. Keep existence separate because
    // a zero member word occupies a slot without appearing in 204h.
    occupied: u32,
    members: [u32; 32],
    // M+878 is indexed by physical instance, not by device.
    mirror: [u32; 32],
    gpu: u32,
    device: u32,
}

impl DeviceGroups {
    pub const EMPTY: Self = Self {
        occupied: 0,
        members: [0; 32],
        mirror: [0; 32],
        gpu: NO_DEVICE,
        device: NO_DEVICE,
    };
    pub(super) const SINGLE: Self = {
        let mut s = Self::EMPTY;
        s.occupied = 1;
        s.members[0] = 1;
        s.mirror[0] = 1;
        s.gpu = 0;
        s.device = 0;
        s
    };

    /// 14010A270 scans the occupied physical numbers independent of the
    /// group table. Exhaustion writes 20h before reporting status 1Ah.
    pub fn select_instance(occupied: u32, out: &mut u32) -> NvStatus {
        *out = occupied.trailing_ones();
        if *out == NO_DEVICE {
            NvStatus::INSUFFICIENT_RESOURCES
        } else {
            NvStatus::OK
        }
    }

    pub fn count(&self) -> u32 {
        self.occupied.count_ones()
    }

    /// 14010C6F0 and 1400C7870.
    pub fn active(&self) -> u32 {
        let mut found = 0;
        let mut remaining = self.occupied;
        while remaining != 0 {
            let i = remaining.trailing_zeros();
            if self.members[i as usize] != 0 {
                found |= 1 << i;
            }
            remaining &= remaining - 1;
        }
        found
    }

    pub fn mask(&self, slot: u32) -> Option<u32> {
        let mask = *self.members.get(slot as usize)?;
        (self.occupied & (1 << slot) != 0).then_some(mask)
    }

    pub fn membership(&self, instance: u32) -> Option<u32> {
        self.mirror.get(instance as usize).copied()
    }

    pub fn instance(&self) -> u32 {
        self.gpu
    }
    pub fn device(&self) -> u32 {
        self.device
    }

    /// Import a group supplied by the manager. One owner may observe
    /// other groups without having constructed their physical objects.
    pub fn observe(&mut self, slot: u32, members: u32) -> NvStatus {
        if slot >= NO_DEVICE {
            return NvStatus::INVALID_ARGUMENT;
        }
        self.occupied |= 1 << slot;
        self.members[slot as usize] = members;
        let mut bits = members;
        while bits != 0 {
            self.mirror[bits.trailing_zeros() as usize] = members;
            bits &= bits - 1;
        }
        if self.gpu < NO_DEVICE && members & (1 << self.gpu) != 0 {
            self.associate();
        }
        NvStatus::OK
    }

    /// 14010B6D0 single-bit path. Publish the selected number to the
    /// caller before construction. On a missing allocation we propagate
    /// its error without attempting to read absent storage.
    pub fn create_singleton(
        &mut self,
        instance: u32,
        out: &mut u32,
        construct: impl FnOnce(u32, u32) -> Result<(), NvStatus>,
    ) -> NvStatus {
        if instance >= NO_DEVICE {
            return NvStatus::INVALID_ARGUMENT;
        }
        let slot = self.occupied.trailing_ones();
        *out = slot;
        if slot == NO_DEVICE {
            return NvStatus(0xffff);
        }
        let mask = 1 << instance;
        if let Err(status) = construct(slot, mask) {
            return status;
        }
        self.observe(slot, mask)
    }

    // 14010A080. Repeated after group construction and at 140125BB9.
    fn associate(&mut self) {
        let mut bits = self.occupied;
        while bits != 0 {
            let slot = bits.trailing_zeros();
            if self.members[slot as usize] & (1 << self.gpu) != 0 {
                self.device = slot;
                return;
            }
            bits &= bits - 1;
        }
    }

    pub(super) fn publish(&mut self, instance: u32) {
        self.gpu = instance;
        self.device = NO_DEVICE;
        if self.gpu < NO_DEVICE {
            self.associate();
        }
    }

    /// 14010BA40 → 1401841B0. The physical object may already have
    /// disappeared. The device still owns its membership and slot.
    pub fn release_singleton(&mut self, slot: u32) -> NvStatus {
        let Some(mask) = self.mask(slot) else {
            return NvStatus::OBJECT_NOT_FOUND;
        };
        if !mask.is_power_of_two() {
            return NvStatus::NOT_SUPPORTED;
        }
        let index = mask.trailing_zeros();
        if self.gpu == index {
            self.device = NO_DEVICE;
        }
        self.members[slot as usize] = 0;
        self.occupied &= !(1 << slot);
        self.mirror[index as usize] = 0;
        NvStatus::OK
    }
}
