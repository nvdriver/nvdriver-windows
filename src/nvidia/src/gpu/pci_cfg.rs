//! PCI configuration-space decisions used when a GPU answers an MMIO probe with all ones (seen on
//! USB4/Thunderbolt eGPU enclosures). Pure logic: the kernel driver performs the config reads and
//! writes (through `DxgkCbReadDeviceSpace` / `DxgkCbWriteDeviceSpace`) and passes the values in.
//!
//! Register layout from the PCI Local Bus specification (type 0 header): Command at `+0x04` (bit 1
//! Memory Space Enable), Status at `+0x06` (bit 4 Capabilities List), Capabilities Pointer at
//! `+0x34`, and each capability starting with an ID byte followed by a next-pointer byte.

/// PCI Command register bit 1: Memory Space Enable (MMIO BAR decoding).
pub const PCI_COMMAND_MEMORY_SPACE: u16 = 0x0002;
/// Status register bit 4 (Capabilities List), as seen in the combined Command/Status dword at
/// config `+0x04`.
pub const PCI_STATUS_CAP_LIST: u32 = 1 << 20;
/// Config offset of the Capabilities Pointer.
pub const PCI_CAP_POINTER: u32 = 0x34;
/// Capability ID of PCI Power Management.
pub const PCI_CAP_ID_PM: u8 = 0x01;
/// Value read from config space or MMIO when the function does not answer.
pub const ALL_ONES: u32 = u32::MAX;

/// Capabilities live after the 64-byte header; pointers are dword aligned.
const CAP_MIN_OFFSET: u32 = 0x40;
const CAP_POINTER_MASK: u32 = 0xfc;
/// At most 48 capabilities fit in the 192 bytes after the header, so a longer walk means a broken
/// or circular list.
const CAP_MAX_ENTRIES: u32 = 48;

/// Walks the standard capability list and returns the config offset of the first capability with
/// ID `cap_id`, or `None` when the function has no capability list, config space is unreadable, a
/// read fails, or the list is broken or circular.
///
/// `command_status` is the dword at config `+0x04`; `read_cfg_u32(offset)` reads one config dword
/// (`None` on failure).
pub fn find_capability(
    command_status: u32,
    cap_id: u8,
    mut read_cfg_u32: impl FnMut(u32) -> Option<u32>,
) -> Option<u32> {
    if command_status == ALL_ONES || command_status & PCI_STATUS_CAP_LIST == 0 {
        return None;
    }
    let mut ptr = read_cfg_u32(PCI_CAP_POINTER)? & CAP_POINTER_MASK;
    let mut walked = 0;
    while ptr >= CAP_MIN_OFFSET && walked < CAP_MAX_ENTRIES {
        let header = read_cfg_u32(ptr)?;
        if (header & 0xff) as u8 == cap_id {
            return Some(ptr);
        }
        ptr = (header >> 8) & CAP_POINTER_MASK;
        walked += 1;
    }
    None
}

/// Returns the Command register value to write so that MMIO decoding is on, or `None` when no
/// write is needed: Memory Space Enable is already set, or config space is unreadable
/// (`command_status` all ones). Only the Command half is returned, so the caller never writes the
/// Status register (whose error bits are write-one-to-clear).
pub fn memory_decode_fix(command_status: u32) -> Option<u16> {
    if command_status == ALL_ONES {
        return None;
    }
    let command = (command_status & 0xffff) as u16;
    if command & PCI_COMMAND_MEMORY_SPACE != 0 {
        return None;
    }
    Some(command | PCI_COMMAND_MEMORY_SPACE)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 256-byte config space; reads outside it fail.
    struct Cfg([u32; 64]);

    impl Cfg {
        fn new() -> Self {
            Self([0; 64])
        }
        fn set(&mut self, off: u32, v: u32) {
            self.0[(off / 4) as usize] = v;
        }
        fn read(&self, off: u32) -> Option<u32> {
            self.0.get((off / 4) as usize).copied()
        }
        fn cap(&mut self, off: u32, id: u8, next: u32) {
            self.set(off, u32::from(id) | (next << 8));
        }
    }

    /// Bus master on, memory decode off, Capabilities List present: what the RTX 5090 behind a
    /// USB4 bridge reported (`0x00100404`).
    const CMD_STATUS_EGPU: u32 = 0x0010_0404;

    #[test]
    fn finds_the_power_management_capability() {
        let mut c = Cfg::new();
        c.set(PCI_CAP_POINTER, 0x60);
        c.cap(0x60, 0x10, 0x78); // PCI Express
        c.cap(0x78, 0x05, 0x68); // MSI
        c.cap(0x68, PCI_CAP_ID_PM, 0x00);
        assert_eq!(
            find_capability(CMD_STATUS_EGPU, PCI_CAP_ID_PM, |o| c.read(o)),
            Some(0x68)
        );
        assert_eq!(find_capability(CMD_STATUS_EGPU, 0x11, |o| c.read(o)), None);
    }

    #[test]
    fn needs_the_capabilities_list_bit_and_readable_config() {
        let mut c = Cfg::new();
        c.set(PCI_CAP_POINTER, 0x40);
        c.cap(0x40, PCI_CAP_ID_PM, 0x00);
        let no_list = CMD_STATUS_EGPU & !PCI_STATUS_CAP_LIST;
        assert_eq!(find_capability(no_list, PCI_CAP_ID_PM, |o| c.read(o)), None);
        assert_eq!(
            find_capability(ALL_ONES, PCI_CAP_ID_PM, |o| c.read(o)),
            None
        );
    }

    #[test]
    fn masks_pointer_low_bits_and_rejects_pointers_into_the_header() {
        let mut c = Cfg::new();
        c.set(PCI_CAP_POINTER, 0x43); // reserved low bits set
        c.cap(0x40, 0x10, 0x3c); // next pointer inside the header: end of list
        c.cap(0x3c, PCI_CAP_ID_PM, 0x00);
        assert_eq!(
            find_capability(CMD_STATUS_EGPU, 0x10, |o| c.read(o)),
            Some(0x40)
        );
        assert_eq!(
            find_capability(CMD_STATUS_EGPU, PCI_CAP_ID_PM, |o| c.read(o)),
            None
        );
    }

    #[test]
    fn stops_on_a_circular_list_and_on_a_failed_read() {
        let mut c = Cfg::new();
        c.set(PCI_CAP_POINTER, 0x40);
        c.cap(0x40, 0x10, 0x50);
        c.cap(0x50, 0x05, 0x40); // loops back
        let mut reads = 0;
        let found = find_capability(CMD_STATUS_EGPU, PCI_CAP_ID_PM, |o| {
            reads += 1;
            c.read(o)
        });
        assert_eq!(found, None);
        assert!(reads <= 1 + CAP_MAX_ENTRIES);

        c.cap(0x50, 0x05, 0xfc); // last dword of the 256-byte space
        let failing = |o: u32| if o == 0xfc { None } else { c.read(o) };
        assert_eq!(
            find_capability(CMD_STATUS_EGPU, PCI_CAP_ID_PM, failing),
            None
        );
    }

    #[test]
    fn enables_memory_decode_and_keeps_the_other_command_bits() {
        // 0x0404 (bus master + INTx disable) -> 0x0406; the Status half is never returned.
        assert_eq!(memory_decode_fix(CMD_STATUS_EGPU), Some(0x0406));
        assert_eq!(memory_decode_fix(0x0000_0000), Some(0x0002));
    }

    #[test]
    fn writes_nothing_when_decode_is_on_or_config_is_unreadable() {
        assert_eq!(memory_decode_fix(0x0010_0406), None);
        assert_eq!(memory_decode_fix(ALL_ONES), None);
    }
}
