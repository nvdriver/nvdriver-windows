//! PCI configuration-space decision for a GPU that reaches StartDevice with
//! MMIO decoding off (seen on USB4/Thunderbolt eGPU enclosures). Pure logic:
//! the kernel driver reads and writes config space through
//! `DxgkCbWriteDeviceSpace` and passes the values in.
//!
//! Register layout from the PCI Local Bus specification (type 0 header):
//! Command at `+0x04`, bit 1 Memory Space Enable; Status at `+0x06`.

/// PCI Command register bit 1: Memory Space Enable (MMIO BAR decoding).
pub const PCI_COMMAND_MEMORY_SPACE: u16 = 0x0002;
/// Value read from config space when the function does not answer.
pub const ALL_ONES: u32 = u32::MAX;

/// Returns the Command register value to write so that MMIO decoding is on,
/// or `None` when no write is needed: Memory Space Enable is already set, or
/// config space is unreadable (`command_status` all ones). Only the Command
/// half is returned, so the caller never writes the Status register (whose
/// error bits are write-one-to-clear).
///
/// `command_status` is the dword at config `+0x04`.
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

    /// Bus master on, memory decode off, Capabilities List present: what the
    /// RTX 5090 behind a USB4 bridge reported (`0x00100404`).
    const CMD_STATUS_EGPU: u32 = 0x0010_0404;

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
