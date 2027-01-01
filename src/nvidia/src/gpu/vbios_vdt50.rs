//! Voltage Descriptor Table 5.0 (BIT `'P'` + 0x0c, version `0x50`) of the Kepler and Maxwell VBIOS:
//! the regulator of the core rail and its levels. Stock 580.178.04 reads the table and builds the
//! levels of modes 0 to 3 in `_nv000251rm` (header `6b5d1b1w`).

use crate::gpu::gv100_pmu_tables::sign_extend_volt_22;
use crate::gpu::vbios_image::{Shape, Table, Token, VbiosError, VbiosImage};
use crate::gpu::vbios_voltage_map_eval::round_up_to_level;
use crate::rmapi::nvml_ctrl::VbiosVoltPwmV50;

const BIT_P_SLOT: u32 = 0x0c;
/// Clock of the PWM unit.
const PWM_CLOCK_HZ: u32 = 108_000_000;
/// The period register of the PWM has 12 bits (`_nv059252rm`).
const PWM_MAX_PERIOD: u32 = 0x0fff;

/// The table. Its rows are the VID entries of mode 0.
pub fn vdt50(
    image: &mut VbiosImage<impl FnMut(u32) -> Option<u32>>,
    perf: &Token,
) -> Result<Table, VbiosError> {
    let at = image.pointer(perf, BIT_P_SLOT)?;
    image.header(at, Shape::Plain, |v| (v == 0x50).then_some((26, 0)))
}

/// Byte 4, bits 3:0: the kind of regulator.
pub fn vdt50_mode(
    image: &mut VbiosImage<impl FnMut(u32) -> Option<u32>>,
    table: Table,
) -> Result<u8, VbiosError> {
    Ok(image.u8(table.at + 4)? & 0x0f)
}

/// The voltage fields of a PWM regulator (mode 3).
pub fn vdt50_pwm(
    image: &mut VbiosImage<impl FnMut(u32) -> Option<u32>>,
    table: Table,
) -> Result<VbiosVoltPwmV50, VbiosError> {
    let min_uv = image.u32(table.at + 10)? & 0x001f_ffff;
    let max_uv = image.u32(table.at + 14)? & 0x001f_ffff;
    let base_uv = sign_extend_volt_22(image.u32(table.at + 18)?);
    let offset_scale_uv = sign_extend_volt_22(image.u32(table.at + 22)?);
    if min_uv < 400_000 || max_uv > 1_600_000 || min_uv > max_uv || offset_scale_uv == 0 {
        return Err(VbiosError::Bounds);
    }
    Ok(VbiosVoltPwmV50 {
        min_uv,
        max_uv,
        base_uv,
        offset_scale_uv,
    })
}

/// Levels `base + vid * step / period` in microvolts, those inside `limits`. The VIDs are
/// `first`, each `stride`th one after it, and `last`.
struct Levels {
    first: u32,
    last: u32,
    stride: u32,
    /// Bits that each VID has set, and bits that none has.
    set: u32,
    clear: u32,
    base: i64,
    step: i64,
    period: i64,
    limits: [i64; 2],
}

impl Levels {
    fn microvolts(&self) -> impl Iterator<Item = u32> + '_ {
        (self.first..=self.last)
            .step_by(self.stride as usize)
            .chain([self.last])
            .filter(|vid| vid & self.set == self.set && vid & self.clear == 0)
            .map(|vid| self.base + i64::from(vid) * self.step / self.period)
            .filter(|level| (self.limits[0]..=self.limits[1]).contains(level))
            .filter_map(|level| u32::try_from(level).ok())
    }
}

/// Mode 2: GPIOs set the VID bits of the mask in byte 6, and byte 7 has the bits that are always
/// set. The VIDs are those of the voltage limits and all between them.
#[inline(never)]
fn gpio_levels(
    image: &mut VbiosImage<impl FnMut(u32) -> Option<u32>>,
    table: Table,
) -> Result<Levels, VbiosError> {
    let at = table.at;
    let [mask, set] = image.bytes(at + 6)?;
    let min = i64::from(image.u32(at + 10)? & 0x001f_ffff);
    let max = i64::from(image.u32(at + 14)? & 0x001f_ffff);
    let base = i64::from(sign_extend_volt_22(image.u32(at + 18)?));
    let step = i64::from(sign_extend_volt_22(image.u32(at + 22)?));
    // The mask is one run of bits, and no bit of it is always set.
    let run = u32::from(mask)
        .checked_shr(mask.trailing_zeros())
        .unwrap_or(0);
    if step == 0 || mask == 0 || run & (run + 1) != 0 || mask & set != 0 {
        return Err(VbiosError::Bounds);
    }
    // Stock keeps the low byte of each quotient.
    let [low, high] = [min, max].map(|uv| ((uv - base) / step) as u8);
    let (first, last) = (low.min(high), low.max(high));
    let clear = !(mask | set);
    let possible = |vid: u8| vid & set == set && vid & clear == 0;
    let negative = |vid: u8| base + i64::from(vid) * step < 0;
    if ![first, last].into_iter().all(possible) || negative(first) || negative(last) {
        return Err(VbiosError::Bounds);
    }
    Ok(Levels {
        first: first.into(),
        last: last.into(),
        stride: 1,
        set: set.into(),
        clear: clear.into(),
        base,
        step,
        period: 1,
        limits: [0, i64::MAX],
    })
}

/// Mode 3: a PWM. Byte 21 is the stride of the duties, 0 for 1. The full duty is always a level.
#[inline(never)]
fn pwm_levels(
    image: &mut VbiosImage<impl FnMut(u32) -> Option<u32>>,
    table: Table,
) -> Result<Levels, VbiosError> {
    let pwm = vdt50_pwm(image, table)?;
    let hz = image.u32(table.at + 6)? & 0x00ff_ffff;
    let period = PWM_CLOCK_HZ
        .checked_div(hz)
        .filter(|period| (1..=PWM_MAX_PERIOD).contains(period))
        .ok_or(VbiosError::Bounds)?;
    Ok(Levels {
        first: 0,
        last: period,
        stride: u32::from(image.u8(table.at + 21)?).max(1),
        set: 0,
        clear: 0,
        base: i64::from(pwm.base_uv),
        step: i64::from(pwm.offset_scale_uv),
        period: i64::from(period),
        limits: [pwm.min_uv, pwm.max_uv].map(i64::from),
    })
}

/// [`round_up_to_level`], but a regulator without a level is an error.
fn to_level(uv: u32, levels: impl Iterator<Item = u32>) -> Result<u32, VbiosError> {
    let mut any = false;
    let level = round_up_to_level(uv, levels.inspect(|_| any = true), true);
    any.then_some(level).ok_or(VbiosError::Absent)
}

/// `uv` rounded up to a level of the regulator (`_nv060793rm`). [`VbiosError::Version`] for
/// mode 1, whose levels stock takes from the voltage map (stock divergence SD-5199).
#[inline(never)]
pub fn vdt50_round_up(
    image: &mut VbiosImage<impl FnMut(u32) -> Option<u32>>,
    table: Table,
    uv: u32,
) -> Result<u32, VbiosError> {
    match vdt50_mode(image, table)? {
        0 => {}
        2 => return to_level(uv, gpio_levels(image, table)?.microvolts()),
        3 => return to_level(uv, pwm_levels(image, table)?.microvolts()),
        _ => return Err(VbiosError::Version),
    }
    // Mode 0: one entry for each VID. Bit 31 marks a used one, bits 20:0 are its voltage.
    if table.entry_size < 4 {
        return Err(VbiosError::Version);
    }
    let table = table.whole()?;
    let mut read = Ok(());
    let used = table.entries().filter_map(|at| match image.u32(at) {
        Ok(word) => Some(word).filter(|word| word >> 31 != 0 && word & 0x001f_ffff != 0),
        Err(error) => {
            read = Err(error);
            None
        }
    });
    let level = to_level(uv, used.map(|word| word & 0x001f_ffff));
    read?;
    level
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::gpu::rom_bit::BitTokenId;

    const PERF_AT: u16 = 0x0100;
    const VDT_AT: u16 = 0x0200;

    fn image_with_vdt(vdt: &[u8]) -> Vec<u8> {
        let mut rom = vec![0u8; 0x0400];
        // Minimal PCI ROM header (1 block = 0x200 bytes; bump size to cover 0x0400).
        rom[0] = 0x55;
        rom[1] = 0xaa;
        rom[2] = (rom.len() / 512) as u8;
        rom[0x18..0x1a].copy_from_slice(&0x0040u16.to_le_bytes());
        // PCIR header at 0x0040.
        let blocks = (rom.len() / 512) as u16;
        rom[0x40..0x44].copy_from_slice(b"PCIR");
        rom[0x50..0x52].copy_from_slice(&blocks.to_le_bytes());
        rom[0x55] = 0x80; // last image
                          // BIT header at 0x0080: 1 token ('P', v2).
        rom[0x80..0x86].copy_from_slice(&[0xff, 0xb8, b'B', b'I', b'T', 0x00]);
        rom[0x86..0x88].copy_from_slice(&0x0100u16.to_le_bytes());
        rom[0x88] = 12; // header size
        rom[0x89] = 6; // token size
        rom[0x8a] = 1; // token count
        let sum: u8 = rom[0x80..0x8b].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        rom[0x8b] = 0u8.wrapping_sub(sum);
        // BIT 'P' token at 0x8c.
        rom[0x8c] = BitTokenId::Perf as u8;
        rom[0x8d] = 2;
        rom[0x8e..0x90].copy_from_slice(&0x0020u16.to_le_bytes());
        rom[0x90..0x92].copy_from_slice(&PERF_AT.to_le_bytes());
        // BIT 'P' + 0x0c -> VDT50 pointer.
        let ptr_at = usize::from(PERF_AT) + BIT_P_SLOT as usize;
        rom[ptr_at..ptr_at + 2].copy_from_slice(&VDT_AT.to_le_bytes());
        let start = usize::from(VDT_AT);
        rom[start..start + vdt.len()].copy_from_slice(vdt);
        // Fix image checksum so VbiosImage::open succeeds.
        let body: u8 = rom[..rom.len() - 1]
            .iter()
            .fold(0u8, |a, &b| a.wrapping_add(b));
        let last = rom.len() - 1;
        rom[last] = 0u8.wrapping_sub(body);
        rom
    }

    fn rd32_from(rom: &[u8]) -> impl FnMut(u32) -> Option<u32> + '_ {
        move |at| {
            let off = at as usize;
            let bytes = rom.get(off..off + 4)?;
            Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        }
    }

    fn open_table<'a>(rom: &'a [u8]) -> (VbiosImage<impl FnMut(u32) -> Option<u32> + 'a>, Table) {
        let mut img = VbiosImage::open(rd32_from(rom), false).expect("open image");
        let perf = img
            .token(BitTokenId::Perf, 2..=2, 0x0e)
            .expect("BIT 'P' token");
        let table = vdt50(&mut img, &perf).expect("vdt50 header");
        (img, table)
    }

    fn encode_volt_22(v: i32) -> u32 {
        (v as u32) & 0x003f_ffff
    }

    #[test]
    fn vdt50_header_rejects_wrong_version_and_short_header() {
        let mut hdr = [0u8; 26];
        hdr[0] = 0x40; // wrong version
        hdr[1] = 26;
        let rom = image_with_vdt(&hdr);
        let mut img = VbiosImage::open(rd32_from(&rom), false).unwrap();
        let perf = img.token(BitTokenId::Perf, 2..=2, 0x0e).unwrap();
        assert_eq!(vdt50(&mut img, &perf), Err(VbiosError::Version));

        hdr[0] = 0x50;
        hdr[1] = 25; // shorter than 26-byte minimum header
        let rom = image_with_vdt(&hdr);
        let mut img = VbiosImage::open(rd32_from(&rom), false).unwrap();
        let perf = img.token(BitTokenId::Perf, 2..=2, 0x0e).unwrap();
        assert_eq!(vdt50(&mut img, &perf), Err(VbiosError::Version));
    }

    #[test]
    fn mode0_vid_entries_round_up_and_skip_unused_or_zero_rows() {
        let mut vdt = vec![0u8; 26 + 4 * 4];
        vdt[0] = 0x50;
        vdt[1] = 26;
        vdt[2] = 4; // entry_size
        vdt[3] = 4; // entry_count
        vdt[4] = 0xf0; // mode 0 in low nibble, high bits ignored
        let rows: [u32; 4] = [
            0x000d_bb00, // bit 31 clear -> ignored
            0x8000_0000, // voltage 0 -> ignored
            0x8000_0000 | 950_000,
            0x8000_0000 | 850_000,
        ];
        for (i, word) in rows.into_iter().enumerate() {
            vdt[26 + i * 4..26 + (i + 1) * 4].copy_from_slice(&word.to_le_bytes());
        }
        let rom = image_with_vdt(&vdt);
        let (mut img, table) = open_table(&rom);
        assert_eq!(vdt50_mode(&mut img, table), Ok(0));
        assert_eq!(vdt50_round_up(&mut img, table, 700_000), Ok(850_000));
        assert_eq!(vdt50_round_up(&mut img, table, 850_000), Ok(850_000));
        assert_eq!(vdt50_round_up(&mut img, table, 850_001), Ok(950_000));
        assert_eq!(vdt50_round_up(&mut img, table, 1_100_000), Ok(950_000));

        // All unused -> Absent.
        let mut empty_vdt = [0u8; 26 + 4];
        empty_vdt[0] = 0x50;
        empty_vdt[1] = 26;
        empty_vdt[2] = 4;
        empty_vdt[3] = 1;
        let rom = image_with_vdt(&empty_vdt);
        let (mut img, table) = open_table(&rom);
        assert_eq!(
            vdt50_round_up(&mut img, table, 900_000),
            Err(VbiosError::Absent)
        );

        // Entry size < 4 -> Version.
        let mut narrow_vdt = [0u8; 26 + 2];
        narrow_vdt[0] = 0x50;
        narrow_vdt[1] = 26;
        narrow_vdt[2] = 2;
        narrow_vdt[3] = 1;
        let rom = image_with_vdt(&narrow_vdt);
        let (mut img, table) = open_table(&rom);
        assert_eq!(
            vdt50_round_up(&mut img, table, 900_000),
            Err(VbiosError::Version)
        );
    }

    #[test]
    fn mode1_and_unknown_modes_return_version_error() {
        for mode in [1u8, 4, 15] {
            let mut vdt = [0u8; 26];
            vdt[0] = 0x50;
            vdt[1] = 26;
            vdt[4] = mode;
            let rom = image_with_vdt(&vdt);
            let (mut img, table) = open_table(&rom);
            assert_eq!(vdt50_mode(&mut img, table), Ok(mode));
            assert_eq!(
                vdt50_round_up(&mut img, table, 900_000),
                Err(VbiosError::Version)
            );
        }
    }

    #[test]
    fn mode2_gpio_levels_and_bounds_checks() {
        // mask = 0x0e (bits 3:1), always-set = 0x01 (bit 0) -> valid odd VIDs 1,3,5,7,9,11,13,15.
        // base = 800_000 uV, step = 12_500 uV -> min = 812_500 (vid=1), max = 987_500 (vid=15).
        let mut vdt = [0u8; 26];
        vdt[0] = 0x50;
        vdt[1] = 26;
        vdt[4] = 2;
        vdt[6] = 0x0e;
        vdt[7] = 0x01;
        vdt[10..14].copy_from_slice(&812_500u32.to_le_bytes());
        vdt[14..18].copy_from_slice(&987_500u32.to_le_bytes());
        vdt[18..22].copy_from_slice(&encode_volt_22(800_000).to_le_bytes());
        vdt[22..26].copy_from_slice(&encode_volt_22(12_500).to_le_bytes());
        let rom = image_with_vdt(&vdt);
        let (mut img, table) = open_table(&rom);
        // Valid odd VIDs: 812_500 (1), 837_500 (3), 862_500 (5), ..., 987_500 (15).
        assert_eq!(vdt50_round_up(&mut img, table, 800_000), Ok(812_500));
        assert_eq!(vdt50_round_up(&mut img, table, 825_000), Ok(837_500));
        assert_eq!(vdt50_round_up(&mut img, table, 837_500), Ok(837_500));
        assert_eq!(vdt50_round_up(&mut img, table, 1_100_000), Ok(987_500));

        // Non-contiguous mask 0x05 -> Bounds.
        let mut bad = vdt;
        bad[6] = 0x05;
        bad[7] = 0x00;
        let rom = image_with_vdt(&bad);
        let (mut img, table) = open_table(&rom);
        assert_eq!(
            vdt50_round_up(&mut img, table, 850_000),
            Err(VbiosError::Bounds)
        );

        // Overlapping mask & set -> Bounds.
        let mut bad = vdt;
        bad[7] = 0x02;
        let rom = image_with_vdt(&bad);
        let (mut img, table) = open_table(&rom);
        assert_eq!(
            vdt50_round_up(&mut img, table, 850_000),
            Err(VbiosError::Bounds)
        );
    }

    #[test]
    fn mode3_pwm_decodes_negative_slope_stride_and_validates_bounds() {
        // Maxwell-style PWM: 108 MHz / 1_080_000 Hz = period 100, stride 7 (always includes duty 100).
        // base_uv = 1_200_000, offset_scale_uv = -400_000 (negative slope), limits [800_000, 1_200_000].
        // Duties 0, 7, 14, ..., 98, 100 -> voltages 1_200_000, 1_172_000, ..., 808_000, 800_000.
        let mut vdt = [0u8; 26];
        vdt[0] = 0x50;
        vdt[1] = 26;
        vdt[4] = 3;
        vdt[6..10].copy_from_slice(&1_080_000u32.to_le_bytes());
        vdt[10..14].copy_from_slice(&800_000u32.to_le_bytes());
        vdt[14..18].copy_from_slice(&1_200_000u32.to_le_bytes());
        // Byte 21 (top byte of dword at +18, outside bits 21:0) holds PWM duty stride = 7.
        let base_word = encode_volt_22(1_200_000) | (7u32 << 24);
        vdt[18..22].copy_from_slice(&base_word.to_le_bytes());
        vdt[22..26].copy_from_slice(&encode_volt_22(-400_000).to_le_bytes());

        let rom = image_with_vdt(&vdt);
        let (mut img, table) = open_table(&rom);
        let pwm = vdt50_pwm(&mut img, table).expect("pwm fields");
        assert_eq!(
            pwm,
            VbiosVoltPwmV50 {
                min_uv: 800_000,
                max_uv: 1_200_000,
                base_uv: 1_200_000,
                offset_scale_uv: -400_000,
            }
        );
        // Full duty (100) yields 800_000 uV even though 100 % 7 != 0.
        assert_eq!(vdt50_round_up(&mut img, table, 750_000), Ok(800_000));
        assert_eq!(vdt50_round_up(&mut img, table, 800_001), Ok(808_000));
        assert_eq!(vdt50_round_up(&mut img, table, 1_172_000), Ok(1_172_000));
        assert_eq!(vdt50_round_up(&mut img, table, 1_172_001), Ok(1_200_000));

        // Zero frequency -> Bounds.
        let mut bad = vdt;
        bad[6..10].copy_from_slice(&0u32.to_le_bytes());
        let rom = image_with_vdt(&bad);
        let (mut img, table) = open_table(&rom);
        assert_eq!(
            vdt50_round_up(&mut img, table, 900_000),
            Err(VbiosError::Bounds)
        );

        // min_uv < 400_000 -> Bounds.
        let mut bad = vdt;
        bad[10..14].copy_from_slice(&399_999u32.to_le_bytes());
        let rom = image_with_vdt(&bad);
        let (mut img, table) = open_table(&rom);
        assert_eq!(vdt50_pwm(&mut img, table), Err(VbiosError::Bounds));
    }
}
