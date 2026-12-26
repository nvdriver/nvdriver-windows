//! CPU access to video memory through the BAR0 window.
//!
//! 621.47 `nvlddmkm.sys`, chip index 41h (GB202):
//! - 140a38a40 creates the register block at BAR0 `10F000h`, 140a39b00
//!   returns it for index 0.
//! - 140a3c300 reads word `D40h` of that block and keeps bits 22:0;
//!   140a3c470 replaces bits 22:0 and keeps the others; 140a3c460 accepts
//!   a value up to `7FFFFFh`. The value is the video-memory offset
//!   divided by 64 KiB (140a3a7a0 shifts by 16 and requires the low 16
//!   bits of the offset to be zero).
//! - 14065eee0 reaches the memory at BAR0 `700000h` plus the distance from
//!   the window base. It moves the window only when the access does not
//!   fit in the 1 MiB behind the current base, and then puts the previous
//!   base back after the access.

use crate::gpu::MmioAccess;

/// BAR0 offset of the window base register (block `10F000h`, word `D40h`).
pub const WINDOW_REGISTER: u32 = 0x0010_fd40;
/// Bits 22:0: video-memory offset in 64 KiB units.
pub const WINDOW_BASE_MASK: u32 = 0x007f_ffff;
/// BAR0 offset of the window.
pub const WINDOW_DATA: u32 = 0x0070_0000;
/// Bytes reachable behind one window base.
pub const WINDOW_BYTES: u64 = 0x10_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The address is not a multiple of four bytes.
    Alignment,
    /// The range does not fit behind a 64 KiB aligned base.
    Length,
    /// The address is beyond what bits 22:0 can select (140a3c460).
    Range,
}

/// Video-memory offset the register value selects.
pub const fn base_of(register: u32) -> u64 {
    ((register & WINDOW_BASE_MASK) as u64) << 16
}

/// Register value that selects the 64 KiB block holding `address`,
/// keeping the bits outside the field (140a3c470).
pub const fn select(register: u32, address: u64) -> Result<u32, Error> {
    let unit = address >> 16;
    if unit > WINDOW_BASE_MASK as u64 {
        return Err(Error::Range);
    }
    Ok(((register ^ unit as u32) & WINDOW_BASE_MASK) ^ register)
}

/// Where an access of `bytes` bytes at `address` lands, moving the window
/// when it does not fit behind the current base (14065ef65..14065efdb).
/// Returns the distance from the window base and the register value to
/// put back, if the window moved.
fn position(
    bar0: &mut impl MmioAccess,
    address: u64,
    bytes: u64,
) -> Result<(u32, Option<u32>), Error> {
    if address & 3 != 0 {
        return Err(Error::Alignment);
    }
    if bytes > WINDOW_BYTES - 0x1_0000 {
        return Err(Error::Length);
    }
    let found = bar0.read32(WINDOW_REGISTER);
    let distance = address.wrapping_sub(base_of(found));
    if distance.wrapping_add(bytes) <= WINDOW_BYTES && distance < WINDOW_BYTES {
        return Ok((distance as u32, None));
    }
    let wanted = select(found, address)?;
    bar0.write32(WINDOW_REGISTER, wanted);
    let distance = address.wrapping_sub(base_of(bar0.read32(WINDOW_REGISTER)));
    if distance >= WINDOW_BYTES || distance.wrapping_add(bytes) > WINDOW_BYTES {
        bar0.write32(WINDOW_REGISTER, found);
        return Err(Error::Range);
    }
    Ok((distance as u32, Some(found)))
}

/// Reads 32-bit words of video memory at `address` (14065eee0, read
/// direction). The window base is left as it was found.
pub fn read32s(bar0: &mut impl MmioAccess, address: u64, out: &mut [u32]) -> Result<(), Error> {
    let (distance, restore) = position(bar0, address, (out.len() as u64) * 4)?;
    for (i, word) in out.iter_mut().enumerate() {
        *word = bar0.read32(WINDOW_DATA + distance + (i as u32) * 4);
    }
    if let Some(found) = restore {
        bar0.write32(WINDOW_REGISTER, found);
    }
    Ok(())
}

/// Writes 32-bit words of video memory at `address` (14065eee0, write
/// direction 14065f0df..: the low word of a 64-bit value goes to the
/// lower address first). The window base is left as it was found.
pub fn write32s(bar0: &mut impl MmioAccess, address: u64, words: &[u32]) -> Result<(), Error> {
    let (distance, restore) = position(bar0, address, (words.len() as u64) * 4)?;
    for (i, word) in words.iter().enumerate() {
        bar0.write32(WINDOW_DATA + distance + (i as u32) * 4, *word);
    }
    if let Some(found) = restore {
        bar0.write32(WINDOW_REGISTER, found);
    }
    Ok(())
}

/// Stores `count` copies of the 64-bit `value` at `address`.
pub fn fill64(
    bar0: &mut impl MmioAccess,
    address: u64,
    count: usize,
    value: u64,
) -> Result<(), Error> {
    // Half a megabyte per window position.
    const STEP: usize = 0x1_0000;
    let mut done = 0usize;
    while done < count {
        let n = (count - done).min(STEP);
        let at = address + (done as u64) * 8;
        let (distance, restore) = position(bar0, at, (n as u64) * 8)?;
        let mut i = 0u32;
        while (i as usize) < n {
            bar0.write32(WINDOW_DATA + distance + i * 8, value as u32);
            bar0.write32(WINDOW_DATA + distance + i * 8 + 4, (value >> 32) as u32);
            i += 1;
        }
        if let Some(found) = restore {
            bar0.write32(WINDOW_REGISTER, found);
        }
        done += n;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    /// Video memory whose word at offset `x` reads as `x / 4`, behind a
    /// window register with bits outside the field set.
    struct Card {
        register: u32,
        writes: u32,
    }

    impl MmioAccess for Card {
        fn read32(&self, offset: u32) -> u32 {
            if offset == WINDOW_REGISTER {
                return self.register;
            }
            assert!(
                (WINDOW_DATA..WINDOW_DATA + WINDOW_BYTES as u32).contains(&offset),
                "read outside the window: {offset:#x}"
            );
            ((base_of(self.register) + u64::from(offset - WINDOW_DATA)) / 4) as u32
        }

        fn write32(&mut self, offset: u32, value: u32) {
            assert_eq!(offset, WINDOW_REGISTER);
            self.register = value;
            self.writes += 1;
        }
    }

    #[test]
    fn select_replaces_only_the_base_field() {
        assert_eq!(select(0xff80_0000, 0x7_efd7_0000), Ok(0xff87_efd7));
        assert_eq!(select(0x0012_3456, 0), Ok(0));
        assert_eq!(select(0, 0x7f_ffff_0000), Ok(0x007f_ffff));
        assert_eq!(select(0, 0x80_0000_0000), Err(Error::Range));
        assert_eq!(base_of(0xff87_efd7), 0x7_efd7_0000);
    }

    #[test]
    fn a_far_read_moves_the_window_and_puts_it_back() {
        let mut card = Card {
            register: 0x0100_0000,
            writes: 0,
        };
        let mut out = [0u32; 4];
        assert_eq!(read32s(&mut card, 0x7_efd7_0200, &mut out), Ok(()));
        let first = (0x7_efd7_0200u64 / 4) as u32;
        assert_eq!(out, [first, first + 1, first + 2, first + 3]);
        assert_eq!(card.register, 0x0100_0000);
        assert_eq!(card.writes, 2);
    }

    #[test]
    fn a_read_inside_the_current_megabyte_leaves_the_register_alone() {
        let mut card = Card {
            register: 0x0000_0010,
            writes: 0,
        };
        let mut out = [0u32; 2];
        assert_eq!(read32s(&mut card, 0x10_0000 + 0xf_fff8, &mut out), Ok(()));
        assert_eq!(out[0], ((0x10_0000u64 + 0xf_fff8) / 4) as u32);
        assert_eq!(card.writes, 0);
        // One word further crosses the megabyte: the window moves.
        let mut out = [0u32; 3];
        assert_eq!(read32s(&mut card, 0x10_0000 + 0xf_fff8, &mut out), Ok(()));
        assert_eq!(out[2], ((0x10_0000u64 + 0x10_0000) / 4) as u32);
        assert_eq!(card.writes, 2);
        assert_eq!(card.register, 0x0000_0010);
    }

    /// Sixteen megabytes of video memory behind the window.
    struct Memory {
        register: u32,
        words: std::vec::Vec<u32>,
    }

    impl MmioAccess for Memory {
        fn read32(&self, offset: u32) -> u32 {
            if offset == WINDOW_REGISTER {
                return self.register;
            }
            let at = base_of(self.register) + u64::from(offset - WINDOW_DATA);
            self.words[(at / 4) as usize]
        }

        fn write32(&mut self, offset: u32, value: u32) {
            if offset == WINDOW_REGISTER {
                self.register = value;
                return;
            }
            assert!((WINDOW_DATA..WINDOW_DATA + WINDOW_BYTES as u32).contains(&offset));
            let at = base_of(self.register) + u64::from(offset - WINDOW_DATA);
            self.words[(at / 4) as usize] = value;
        }
    }

    #[test]
    fn writes_land_at_the_address_and_read_back() {
        let mut card = Memory {
            register: 0xab00_0000,
            words: std::vec![0u32; 0x40_0000],
        };
        assert_eq!(
            write32s(&mut card, 0x23_4568, &[0x1111_2222, 0x3333_4444]),
            Ok(())
        );
        assert_eq!(card.register, 0xab00_0000);
        assert_eq!(card.words[0x23_4568 / 4], 0x1111_2222);
        assert_eq!(card.words[0x23_4568 / 4 + 1], 0x3333_4444);
        let mut out = [0u32; 2];
        assert_eq!(read32s(&mut card, 0x23_4568, &mut out), Ok(()));
        assert_eq!(out, [0x1111_2222, 0x3333_4444]);
        assert_eq!(write32s(&mut card, 0x23_4569, &[0]), Err(Error::Alignment));
    }

    #[test]
    fn fill_crosses_window_positions() {
        let mut card = Memory {
            register: 0,
            words: std::vec![0u32; 0x40_0000],
        };
        // 0x30000 qwords = 1.5 MiB starting at 3 MiB.
        assert_eq!(
            fill64(&mut card, 0x30_0000, 0x3_0000, 0x1234_5678_9abc_def0),
            Ok(())
        );
        assert_eq!(card.register, 0);
        assert_eq!(card.words[0x30_0000 / 4 - 1], 0);
        assert_eq!(card.words[0x30_0000 / 4], 0x9abc_def0);
        assert_eq!(card.words[0x30_0000 / 4 + 1], 0x1234_5678);
        assert_eq!(card.words[(0x30_0000 + 0x18_0000) / 4 - 1], 0x1234_5678);
        assert_eq!(card.words[(0x30_0000 + 0x18_0000) / 4], 0);
    }

    #[test]
    fn bad_requests_do_not_touch_the_register() {
        let mut card = Card {
            register: 5,
            writes: 0,
        };
        let mut out = [0u32; 1];
        assert_eq!(read32s(&mut card, 0x1002, &mut out), Err(Error::Alignment));
        assert_eq!(
            read32s(&mut card, 0x80_0000_0000, &mut out),
            Err(Error::Range)
        );
        assert_eq!(card.writes, 0);
    }
}
