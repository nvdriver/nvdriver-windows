//! PCI configuration-space decision for a GPU that reaches StartDevice with
//! MMIO decoding off (seen on USB4/Thunderbolt eGPU enclosures). Pure logic:
//! the kernel driver reads config space and the assigned resources and
//! passes the values in.
//!
//! Windows owns the PCI configuration header, so the driver normally never
//! writes it. The one exception decided here is narrow: Memory Space Enable
//! is set only when the bus driver has already programmed every memory BAR
//! with exactly the ranges Windows assigned to the device, and the only part
//! of the device's request left unassigned is its I/O BAR. An RTX 5090
//! behind a USB4 bridge (which forwards no I/O space) reaches StartDevice in
//! that state: BARs programmed, Command `0x0404`, every BAR0 read all ones.
//!
//! Register layout from the PCI Local Bus specification (type 0 header):
//! Command at `+0x04` (bit 1 Memory Space Enable), Header Type at `+0x0e`,
//! Base Address Registers at `+0x10..+0x28`.

/// PCI function address (`domain:bus:slot.function`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PciAddress {
    pub domain: u32,
    pub bus: u8,
    pub slot: u8,
    pub function: u8,
}

/// PCI Command register bit 1: Memory Space Enable (MMIO BAR decoding).
pub const PCI_COMMAND_MEMORY_SPACE: u16 = 0x0002;
/// Value read from config space when the function does not answer.
pub const ALL_ONES: u32 = u32::MAX;

const HEADER_TYPE: usize = 0x0e;
const BAR_FIRST: usize = 0x10;
const BAR_COUNT: usize = 6;

/// Why the driver leaves Memory Space Enable alone. The value is logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Refusal {
    /// Config space reads all ones.
    Unreadable = 1,
    /// Not a type 0 (endpoint) header.
    NotEndpoint = 2,
    /// A memory BAR has a reserved type, or a 64-bit BAR has no upper half.
    BadBar = 3,
    /// A memory BAR is not programmed (address zero).
    MemoryUnprogrammed = 4,
    /// A memory BAR address is not one of the assigned memory ranges.
    MemoryMismatch = 5,
    /// An assigned memory range is in no BAR.
    MemoryUnused = 6,
    /// Windows assigned I/O space, so a missing I/O window does not explain
    /// why decoding is off.
    IoAssigned = 7,
    /// An I/O BAR is programmed although no I/O space was assigned.
    IoProgrammed = 8,
    /// The device has no I/O BAR, so the case is not the one understood.
    NoIoBar = 9,
}

/// Outcome of [`memory_decode_fix`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Memory Space Enable is already set; nothing to do.
    AlreadyOn,
    /// Write this value to the 16-bit Command register (Status untouched).
    Enable(u16),
    /// Leave config space alone, with the reason and the BAR index (or 0).
    Refuse(Refusal, u8),
}

fn dword(config: &[u8; 64], offset: usize) -> u32 {
    u32::from_le_bytes([
        config[offset],
        config[offset + 1],
        config[offset + 2],
        config[offset + 3],
    ])
}

/// Decides whether Memory Space Enable may be set.
///
/// `config` is the first 64 bytes of config space. `assigned_memory` holds
/// the start address of every memory range Windows assigned to the device
/// (from the translated resource list; on x64 these equal the bus addresses
/// programmed into the BARs). `io_assigned` is true when the list holds any
/// I/O port range.
///
/// Enables only when: config is readable; the header is type 0; every memory
/// BAR is programmed with one of the assigned addresses and every assigned
/// address is in a BAR; no I/O space was assigned; and the device has at
/// least one I/O BAR, all of them unprogrammed.
pub fn memory_decode_fix(
    config: &[u8; 64],
    assigned_memory: &[u64],
    io_assigned: bool,
) -> Decision {
    let command_status = dword(config, 0x04);
    if command_status == ALL_ONES {
        return Decision::Refuse(Refusal::Unreadable, 0);
    }
    let command = (command_status & 0xffff) as u16;
    if command & PCI_COMMAND_MEMORY_SPACE != 0 {
        return Decision::AlreadyOn;
    }
    if config[HEADER_TYPE] & 0x7f != 0 {
        return Decision::Refuse(Refusal::NotEndpoint, 0);
    }
    if io_assigned {
        return Decision::Refuse(Refusal::IoAssigned, 0);
    }
    let mut matched = 0usize;
    let mut io_bars = 0usize;
    let mut i = 0usize;
    while i < BAR_COUNT {
        let index = i as u8;
        let raw = dword(config, BAR_FIRST + 4 * i);
        i += 1;
        if raw & 1 != 0 {
            if raw & !0x3 != 0 {
                return Decision::Refuse(Refusal::IoProgrammed, index);
            }
            io_bars += 1;
            continue;
        }
        if raw == 0 {
            // Unimplemented BAR, or the upper half of an earlier one.
            continue;
        }
        let address = match (raw >> 1) & 0x3 {
            0 => u64::from(raw & !0xf),
            2 if i < BAR_COUNT => {
                let high = dword(config, BAR_FIRST + 4 * i);
                i += 1;
                u64::from(high) << 32 | u64::from(raw & !0xf)
            }
            _ => return Decision::Refuse(Refusal::BadBar, index),
        };
        if address == 0 {
            return Decision::Refuse(Refusal::MemoryUnprogrammed, index);
        }
        if !assigned_memory.contains(&address) {
            return Decision::Refuse(Refusal::MemoryMismatch, index);
        }
        matched += 1;
    }
    if matched == 0 || matched != assigned_memory.len() {
        return Decision::Refuse(Refusal::MemoryUnused, 0);
    }
    if io_bars == 0 {
        return Decision::Refuse(Refusal::NoIoBar, 0);
    }
    Decision::Enable(command | PCI_COMMAND_MEMORY_SPACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The RTX 5090 behind a USB4 bridge, as read at StartDevice: Command
    /// 0x0404 (bus master, INTx disable), BAR0 32-bit at 0xd0000000, BAR1
    /// 64-bit prefetchable at 0xf0_0000_0000, BAR3 64-bit prefetchable at
    /// 0xef_fe00_0000, BAR5 an I/O BAR left at zero.
    fn egpu() -> [u8; 64] {
        let mut c = [0u8; 64];
        let mut set = |off: usize, v: u32| c[off..off + 4].copy_from_slice(&v.to_le_bytes());
        set(0x00, 0x2b85_10de);
        set(0x04, 0x0010_0404);
        set(0x10, 0xd000_0000);
        set(0x14, 0x0000_000c);
        set(0x18, 0x0000_00f0);
        set(0x1c, 0xfe00_000c);
        set(0x20, 0x0000_00ef);
        set(0x24, 0x0000_0001);
        c
    }
    const ASSIGNED: [u64; 3] = [0xd000_0000, 0xf0_0000_0000, 0xef_fe00_0000];

    fn set(c: &mut [u8; 64], off: usize, v: u32) {
        c[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    #[test]
    fn enables_when_only_the_io_bar_is_unassigned() {
        // 0x0404 -> 0x0406; the Status half is never returned.
        assert_eq!(
            memory_decode_fix(&egpu(), &ASSIGNED, false),
            Decision::Enable(0x0406)
        );
        // Assignment order does not matter.
        let shuffled = [ASSIGNED[2], ASSIGNED[0], ASSIGNED[1]];
        assert_eq!(
            memory_decode_fix(&egpu(), &shuffled, false),
            Decision::Enable(0x0406)
        );
    }

    #[test]
    fn leaves_config_alone_when_decode_is_on_or_unreadable() {
        let mut c = egpu();
        set(&mut c, 0x04, 0x0010_0406);
        assert_eq!(memory_decode_fix(&c, &ASSIGNED, false), Decision::AlreadyOn);
        set(&mut c, 0x04, ALL_ONES);
        assert_eq!(
            memory_decode_fix(&c, &ASSIGNED, false),
            Decision::Refuse(Refusal::Unreadable, 0)
        );
    }

    #[test]
    fn refuses_when_a_bar_does_not_match_the_assignment() {
        let moved = [0xd000_0000, 0xe8_0000_0000, 0xef_fe00_0000];
        assert_eq!(
            memory_decode_fix(&egpu(), &moved, false),
            Decision::Refuse(Refusal::MemoryMismatch, 1)
        );
        let extra = [ASSIGNED[0], ASSIGNED[1], ASSIGNED[2], 0xc000_0000];
        assert_eq!(
            memory_decode_fix(&egpu(), &extra, false),
            Decision::Refuse(Refusal::MemoryUnused, 0)
        );
        let mut c = egpu();
        set(&mut c, 0x18, 0x0000_0000); // 64-bit BAR1 with no address
        assert_eq!(
            memory_decode_fix(&c, &ASSIGNED, false),
            Decision::Refuse(Refusal::MemoryUnprogrammed, 1)
        );
    }

    #[test]
    fn refuses_unless_the_io_bar_is_the_only_missing_resource() {
        assert_eq!(
            memory_decode_fix(&egpu(), &ASSIGNED, true),
            Decision::Refuse(Refusal::IoAssigned, 0)
        );
        let mut c = egpu();
        set(&mut c, 0x24, 0x0000_3001);
        assert_eq!(
            memory_decode_fix(&c, &ASSIGNED, false),
            Decision::Refuse(Refusal::IoProgrammed, 5)
        );
        set(&mut c, 0x24, 0x0000_0000);
        assert_eq!(
            memory_decode_fix(&c, &ASSIGNED, false),
            Decision::Refuse(Refusal::NoIoBar, 0)
        );
    }

    #[test]
    fn refuses_odd_headers_and_bar_types() {
        let mut c = egpu();
        c[HEADER_TYPE] = 0x01;
        assert_eq!(
            memory_decode_fix(&c, &ASSIGNED, false),
            Decision::Refuse(Refusal::NotEndpoint, 0)
        );
        let mut c = egpu();
        set(&mut c, 0x10, 0xd000_0002); // reserved "below 1 MB" type
        assert_eq!(
            memory_decode_fix(&c, &ASSIGNED, false),
            Decision::Refuse(Refusal::BadBar, 0)
        );
        let mut c = egpu();
        set(&mut c, 0x24, 0x0000_000c); // 64-bit BAR in the last slot
        assert_eq!(
            memory_decode_fix(&c, &ASSIGNED, false),
            Decision::Refuse(Refusal::BadBar, 5)
        );
    }
}
