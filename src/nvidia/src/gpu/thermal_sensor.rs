//! Stock TSENSOR die temperature reader for Maxwell through Hopper (`#255`).
//!
//! Ported from `nvdriver/nvdriver` `src/nvidia/src/gpu/thermal_power.rs` (`2c5396b1`, Linux PR #2185):
//! - Fixed-point [`NvTemp`] (`SFXP24_8` signed 24.8 °C, 1/256 °C per LSB)
//! - [`DieSensor`] HAL dispatch matching 580.178.04 `_nv006048rm` slot `+0x1b0`:
//!   - [`DieSensor::Single`] (`_nv059301rm`): `0x200f8` with bits `[30:29] != 0` (GM107–GM206)
//!   - [`DieSensor::Indexed`] (`_nv059302rm` / `_nv059303rm`): `0x20460` with bits `[30:29] != 0`
//!     (GP100–GP108, TU102–TU117, GA100)
//!   - [`DieSensor::Gsp`] (`_nv059300rm`): `0x20460` with bit `30 != 0`
//!     (GA102–GA107, AD102–AD107, GH100)
//!   - `None` (GV100, Blackwell, Rubin): keeps [`I2CS_SENSOR`] (`0x20400`)
//! - [`die_temperature_celsius`]: single non-spinning read with PRI-fault rejection (`0xbad0_xxxx`
//!   .. `0xbadf_xxxx` and `0xffff_ffff`) and `1..=125` °C bounds check.

use crate::gpu::chip_arch::BootId;

/// Base BAR0 register for `NV_THERM_TEMP1_SENSOR_TSENSE(i)` (`0x20460 + i * 4`,
/// verified in `_nv059300rm`, `_nv059302rm`, `_nv059303rm`).
pub const NV_THERM_TEMP1_SENSOR_TSENSE_BASE: u32 = 0x0002_0460;

/// Single-sensor BAR0 register `NV_THERM_TEMP1_SENSOR_TSENSE_0` (`0x200f8`,
/// verified in `_nv059301rm`).
pub const NV_THERM_TEMP1_SENSOR_TSENSE_0: u32 = 0x0002_00f8;

/// `0x20400`, read as whole degrees in bits `8:0` when a chip's TSENSOR reader is not modelled
/// (GV100, Blackwell, Rubin).
pub const I2CS_SENSOR: u32 = 0x0002_0400;

/// True when a BAR0 readback indicates a PRI bus fault (`0xbad0_0000..=0xbadf_ffff`) or
/// PCIe bus loss (`0xffff_ffff`).
pub const fn is_pri_fault_word(v: u32) -> bool {
    v == u32::MAX || (v & 0xfff0_0000) == 0xbad0_0000
}

/// Fixed-point 24.8 signed Celsius (`NvTemp`, 1/256 °C per LSB).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NvTemp(pub i32);

impl NvTemp {
    pub const fn from_celsius(c: i32) -> Self {
        Self(c << 8)
    }

    pub const fn whole_celsius(self) -> i32 {
        self.0 >> 8
    }

    /// Decodes a raw `NV_THERM_TEMP1_SENSOR_TSENSE` register word matching
    /// 580.178.04 `_nv059300rm` / `_nv059302rm` / `_nv059303rm`:
    /// bits `[16:3]` hold signed 14-bit fixed-point (9.5 °C), sign-extended and scaled to 24.8 (`<< 3`).
    pub const fn from_tsense_raw(raw: u32) -> Self {
        Self((((raw << 15) as i32) >> 18) << 3)
    }

    /// Decodes a `0x20460` TSENSE reading matching `_nv059300rm` (GA102–GA107, AD102–AD107, GH100):
    /// bit 30 (`0x4000_0000`) must be set or the sensor is in `NV_ERR_INVALID_STATE` (`0x40`).
    pub const fn decode_tsense_turing(raw: u32) -> Option<Self> {
        if (raw & 0x4000_0000) == 0 {
            None
        } else {
            Some(Self::from_tsense_raw(raw))
        }
    }

    /// Decodes a `0x20460` TSENSE reading matching `_nv059302rm` / `_nv059303rm`
    /// (Pascal GP100–GP108, Turing TU102–TU117, Ampere GA100):
    /// bits `[30:29]` (`(raw >> 29) & 3`) must be non-zero or the sensor is invalid (`0x40`).
    pub const fn decode_tsense_ada(raw: u32) -> Option<Self> {
        if ((raw >> 29) & 3) == 0 {
            None
        } else {
            Some(Self::from_tsense_raw(raw))
        }
    }

    /// Decodes a `0x200f8` single-sensor TSENSE reading matching `_nv059301rm` (GM107–GM206):
    /// `sensor_idx != 0` returns `Err(0x56)` (`NV_ERR_NOT_SUPPORTED`),
    /// `(raw >> 29) & 3 == 0` returns `Err(0x40)` (`NV_ERR_INVALID_STATE`),
    /// otherwise returns `Ok(Self::from_tsense_raw(raw))`.
    pub const fn decode_tsense_0x200f8(sensor_idx: u8, raw: u32) -> Result<Self, u32> {
        if sensor_idx != 0 {
            return Err(0x56);
        }
        if ((raw >> 29) & 3) == 0 {
            return Err(0x40);
        }
        Ok(Self::from_tsense_raw(raw))
    }

    /// Temperature for a thermal control tick from live `0x20460` and `0x20400` words.
    ///
    /// Rejects PRI fault / bus-loss words (for example `0xbadf_5040` on GM107, which has bit 29
    /// set) and falls back to the integer `0x20400` sensor; returns `None` when neither is usable.
    pub const fn from_control_sensors(tsense: u32, i2cs: u32) -> Option<Self> {
        if let Some(temp) = DieSensor::Indexed.decode(tsense) {
            return Some(temp);
        }
        match i2cs_celsius(i2cs) {
            Some(celsius) => Some(Self::from_celsius(celsius)),
            None => None,
        }
    }
}

/// Whole degrees from a `0x20400` word; `None` for a PRI fault, all ones, `0`, or above `125`.
const fn i2cs_celsius(raw: u32) -> Option<i32> {
    let celsius = raw & 0x1ff;
    if is_pri_fault_word(raw) || celsius == 0 || celsius > 125 {
        None
    } else {
        Some(celsius as i32)
    }
}

/// Internal temperature sensor selected by 580.178.04 `_nv006048rm` slot `+0x1b0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DieSensor {
    /// `_nv059301rm`: single sensor at `0x200f8` (chip indices `0x18..=0x1c`, GM107–GM206).
    Single,
    /// `_nv059302rm` / `_nv059303rm`: sensor 0 at `0x20460` with bits `[30:29] != 0`
    /// (chip indices `0x1d..=0x22` GP100–GP108, `0x23` GV100, `0x25..=0x29` TU102–TU117, `0x2a` GA100).
    Indexed,
    /// `_nv059300rm`: sensor 0 at `0x20460` with bit `30 != 0`
    /// (chip indices `0x2b..=0x2f` GA102–GA107, `0x33` GA10x, `0x34..=0x38` AD102–AD107,
    /// `0x3b` AD10x, `0x3c` GH100).
    Gsp,
}

impl DieSensor {
    /// `None` where stock stores `_nv059299rm` (no sensor, `NV_ERR_NOT_SUPPORTED`).
    pub const fn for_chip_index(index: u32) -> Option<Self> {
        let bit = 1u32 << (index & 0x1f);
        match index >> 5 {
            0 if 0x1f00_0000 & bit != 0 => Some(Self::Single),
            0 if 0xe000_0000 & bit != 0 => Some(Self::Indexed),
            1 if 0x0000_07ef & bit != 0 => Some(Self::Indexed),
            1 if 0x19f8_f800 & bit != 0 => Some(Self::Gsp),
            _ => None,
        }
    }

    /// Resolves the die sensor from `(arch, impl)` matching the stock 580.178.04 `CHIPS` table.
    ///
    /// Returns `None` for GV100 (keeps `I2CS_SENSOR` on the temperature path), Blackwell, Rubin,
    /// and unknown tuples.
    pub const fn for_arch_impl(arch: u32, impl_id: u32) -> Option<Self> {
        let index: u32 = match (arch, impl_id) {
            // Maxwell 1 (GM107, GM108) & Maxwell 2 (GM200, GM204, GM206)
            (0x11, 0x07) => 0x18,
            (0x11, 0x08) => 0x19,
            (0x12, 0x00) => 0x1a,
            (0x12, 0x04) => 0x1b,
            (0x12, 0x06) => 0x1c,
            // Pascal (GP100, GP102, GP104, GP106, GP107, GP108)
            (0x13, 0x00) => 0x1d,
            (0x13, 0x02) => 0x1e,
            (0x13, 0x04) => 0x1f,
            (0x13, 0x06) => 0x20,
            (0x13, 0x07) => 0x21,
            (0x13, 0x08) => 0x22,
            // Turing (TU102, TU104, TU106, TU116, TU117)
            (0x16, 0x02) => 0x25,
            (0x16, 0x04) => 0x26,
            (0x16, 0x06) => 0x27,
            (0x16, 0x08) => 0x28,
            (0x16, 0x07) => 0x29,
            // Ampere (GA100 uses Indexed; GA102..GA107 and GA10x use Gsp)
            (0x17, 0x00) => 0x2a,
            (0x17, 0x02) => 0x2b,
            (0x17, 0x03) => 0x2c,
            (0x17, 0x04) => 0x2d,
            (0x17, 0x06) => 0x2e,
            (0x17, 0x07) => 0x2f,
            (0x17, 0x0f) => 0x33,
            // Ada (AD102..AD107, AD10x)
            (0x19, 0x02) => 0x34,
            (0x19, 0x03) => 0x35,
            (0x19, 0x04) => 0x36,
            (0x19, 0x06) => 0x37,
            (0x19, 0x07) => 0x38,
            (0x19, 0x0f) => 0x3b,
            // Hopper (GH100)
            (0x18, 0x00) => 0x3c,
            // GV100 (0x14, 0x00), Blackwell (0x1a / 0x1b), Rubin (0x1c), and unknown chips
            _ => return None,
        };
        Self::for_chip_index(index)
    }

    /// Resolves the die sensor from `PMC_BOOT_0` (`bits 28:24` = arch, `bits 23:20` = impl).
    pub const fn for_pmc_boot0(boot0: u32) -> Option<Self> {
        let arch = (boot0 >> 24) & 0x1f;
        let impl_id = (boot0 >> 20) & 0x0f;
        Self::for_arch_impl(arch, impl_id)
    }

    /// Resolves the die sensor from a decoded [`BootId`] (`PMC_BOOT_42` arch + impl).
    pub const fn for_boot_id(boot_id: BootId) -> Option<Self> {
        Self::for_arch_impl(boot_id.boot42_arch(), boot_id.implementation)
    }

    /// The BAR0 register stock reads for sensor 0.
    pub const fn register(self) -> u32 {
        match self {
            Self::Single => NV_THERM_TEMP1_SENSOR_TSENSE_0,
            Self::Indexed | Self::Gsp => NV_THERM_TEMP1_SENSOR_TSENSE_BASE,
        }
    }

    /// Decodes a sensor 0 register word matching stock validity rules and rejecting PRI faults.
    pub const fn decode(self, raw: u32) -> Option<NvTemp> {
        if is_pri_fault_word(raw) {
            return None;
        }
        match self {
            Self::Single => match NvTemp::decode_tsense_0x200f8(0, raw) {
                Ok(temp) => Some(temp),
                Err(_) => None,
            },
            Self::Indexed => NvTemp::decode_tsense_ada(raw),
            Self::Gsp => NvTemp::decode_tsense_turing(raw),
        }
    }
}

/// The single BAR0 register [`die_temperature_celsius`] reads for `sensor`:
/// sensor 0 of the chip's die sensor, or [`I2CS_SENSOR`] (`0x20400`) when unmodelled.
pub const fn temperature_register(sensor: Option<DieSensor>) -> u32 {
    match sensor {
        Some(sensor) => sensor.register(),
        None => I2CS_SENSOR,
    }
}

/// Reads the GPU die temperature in whole degrees Celsius using a single BAR0 read (no spin).
///
/// Calls `read` exactly once with [`temperature_register(sensor)`]. Returns `None` on invalid
/// sensor state, PRI fault / bus loss, or readings outside `1..=125` °C.
pub fn die_temperature_celsius(
    sensor: Option<DieSensor>,
    read: impl FnOnce(u32) -> u32,
) -> Option<i32> {
    let raw = read(temperature_register(sensor));
    let Some(sensor) = sensor else {
        return i2cs_celsius(raw);
    };
    let celsius = sensor.decode(raw)?.whole_celsius();
    (1..=125).contains(&celsius).then_some(celsius)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_index_masks_match_stock_thermal_hal() {
        // GM107 (0x18)..=GM206 (0x1c): Single (0x200f8)
        for idx in 0x18..=0x1c {
            assert_eq!(DieSensor::for_chip_index(idx), Some(DieSensor::Single));
        }
        // GP100 (0x1d)..=GP108 (0x22), GV100 (0x23), TU102..TU117 (0x25..=0x29), GA100 (0x2a): Indexed
        for idx in [
            0x1d, 0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a,
        ] {
            assert_eq!(DieSensor::for_chip_index(idx), Some(DieSensor::Indexed));
        }
        // GA102..GA107 (0x2b..=0x2f), GA10x (0x33), AD102..AD107 (0x34..=0x38), AD10x (0x3b), GH100 (0x3c): Gsp
        for idx in [
            0x2b, 0x2c, 0x2d, 0x2e, 0x2f, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x3b, 0x3c,
        ] {
            assert_eq!(DieSensor::for_chip_index(idx), Some(DieSensor::Gsp));
        }
        // Unmodelled / Blackwell / pre-Maxwell return None
        for idx in [0x00, 0x17, 0x24, 0x30, 0x3d, 0x45, 0x70] {
            assert_eq!(DieSensor::for_chip_index(idx), None);
        }
    }

    #[test]
    fn die_temperature_reader_matches_stock_per_chip_rules() {
        const GM107: u32 = 0x1170_00a2;
        const GP104: u32 = 0x1340_00a1;
        const GV100: u32 = 0x1400_00a1;
        const TU102: u32 = 0x1620_00a1;
        const GA100: u32 = 0x1700_00a1;
        const GA102: u32 = 0x1720_00a1;
        const AD102: u32 = 0x1920_00a1;
        const GH100: u32 = 0x1800_00a1;
        const GB202: u32 = 0x1b20_00a1;

        let read = |boot0: u32, word: u32| {
            let mut seen = 0u32;
            let celsius = die_temperature_celsius(DieSensor::for_pmc_boot0(boot0), |reg| {
                seen = reg;
                word
            });
            (seen, celsius)
        };

        // Maxwell reads 0x200f8 with bits 30:29 validity.
        assert_eq!(read(GM107, 0x2000_1bf0), (0x2_00f8, Some(27)));
        assert_eq!(read(GM107, 0x2000_1f08), (0x2_00f8, Some(31)));
        // Pascal, Turing, and GA100 read 0x20460 with bits 30:29 validity.
        assert_eq!(read(GP104, 0x2000_1f08), (0x2_0460, Some(31)));
        assert_eq!(read(TU102, 0x2000_1f08), (0x2_0460, Some(31)));
        assert_eq!(read(GA100, 0x2000_1f08), (0x2_0460, Some(31)));
        // GA102+, Ada, and GH100 read 0x20460 and require bit 30 (bit 29 alone is invalid).
        for chip in [GA102, AD102, GH100] {
            assert_eq!(read(chip, 0x4000_1f08), (0x2_0460, Some(31)));
            assert_eq!(read(chip, 0x2000_1f08), (0x2_0460, None));
        }
        // GV100 and Blackwell2 (GB202) keep the integer 0x20400 sensor unchanged.
        assert_eq!(read(GV100, 0x1f), (I2CS_SENSOR, Some(31)));
        assert_eq!(read(GB202, 0x26), (I2CS_SENSOR, Some(38)));
        assert_eq!(
            DieSensor::for_boot_id(BootId::decode(0, (0x1b2 << 20) | (0xa << 16))),
            None
        );
        assert_eq!(
            DieSensor::for_boot_id(BootId::decode(0, (0x162 << 20) | (0xa << 16))),
            Some(DieSensor::Indexed)
        );
        assert_eq!(
            DieSensor::for_boot_id(BootId::decode(0, (0x192 << 20) | (0xa << 16))),
            Some(DieSensor::Gsp)
        );

        // Invalid validity bits, PRI fault words, bus loss, and out-of-range degrees -> None.
        assert_eq!(read(GM107, 0x0000_1f08).1, None);
        assert_eq!(read(GP104, 0xbadf_5040).1, None);
        assert_eq!(read(TU102, 0xbad0_0100).1, None);
        assert_eq!(read(GA102, u32::MAX).1, None);
        assert_eq!(read(GA102, 0x4000_0000).1, None); // 0 C
        assert_eq!(read(GA102, 0x4000_7e00).1, None); // 126 C > 125 C
        assert_eq!(read(GV100, 0xbadf_5040).1, None);
        assert_eq!(read(GV100, 0).1, None);
        assert_eq!(read(GV100, 126).1, None);
    }

    #[test]
    fn tsense_raw_and_control_sensor_fallback() {
        // Signed 9.5 fixed-point: -1.0 C = 0x3fe0 in bits [16:3] => raw = 0x1ff00
        assert_eq!(NvTemp::from_tsense_raw(0x0001_ff00).whole_celsius(), -1);
        // 0x2000_1bf0 => (0x1bf0 >> 3) = 0x37e = 894; 894 / 32 = 27.9375 C -> whole 27 C
        let t = NvTemp::from_tsense_raw(0x2000_1bf0);
        assert_eq!(t.whole_celsius(), 27);
        assert_eq!(t.0, 27 * 256 + 240);
        // sensor_idx != 0 on 0x200f8 returns NV_ERR_NOT_SUPPORTED (0x56)
        assert_eq!(NvTemp::decode_tsense_0x200f8(1, 0x2000_1f08), Err(0x56));
        assert_eq!(NvTemp::decode_tsense_0x200f8(0, 0x0000_1f08), Err(0x40));
        // Control sensor fallback: GM107 0xbadf_5040 on 0x20460 falls back to 0x20400 (42 C).
        assert_eq!(
            NvTemp::from_control_sensors(0xbadf_5040, 42),
            Some(NvTemp::from_celsius(42))
        );
        assert_eq!(NvTemp::from_control_sensors(0xbadf_5040, 0xbadf_5040), None);
    }
}
