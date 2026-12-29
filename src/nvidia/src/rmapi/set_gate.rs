//! Who may send a set control, and the host range check of the power limit (issue #204).
//!
//! Grounding (RTX 5090, stock 621.47):
//! - MEASURED: stock refuses `nvidia-smi -pl` from an unelevated caller with status `0x1B`.
//! - READ: stock's handler of `0x2080E61E` (`1404f5e30`) refuses a value outside the reported
//!   minimum and maximum with `0x1F`.
//! - MEASURED on this driver: the GSP firmware refuses 350 W (minimum 400 W) with `0x1F`. What it
//!   does above the maximum is not known.
//! - MEASURED on this driver: the reply of `0x2080A618` holds minimum, current and maximum of the
//!   policy `nvidia-smi` uses (index 1, input `0xFE`) at `+0x8F4`, `+0x8F8`, `+0x8FC`.
//!
//! DECISION (`docs/OVERCLOCK_DESIGN.md` section 5): every set control of the tuning families is
//! for administrators only. For the clock, voltage, fan and thermal sets this is stricter than
//! what stock's control table suggests (INFERRED from a table flag, not measured).

use nv_win_abi::NvStatus;

/// Status stock returns to a caller without the required rights.
pub const INSUFFICIENT_PERMISSIONS: NvStatus = NvStatus(0x1b);

/// `nvidia-smi -pl`: 12 bytes, `+0` policy index, `+1` input id, `+4` milliwatts, `+8` flags.
pub const POWER_LIMIT_SET: u32 = 0x2080_e61e;
pub const POWER_LIMIT_SET_SIZE: usize = 12;

/// Power policy table query and the size of its reply.
pub const POWER_POLICY_TABLE: u32 = 0x2080_a618;
pub const POWER_POLICY_TABLE_SIZE: usize = 0x5020;

/// The policy and input the range in the table belongs to.
const POLICY_INDEX: u8 = 1;
const POLICY_INPUT: u8 = 0xfe;
const TABLE_MIN: usize = 0x8f4;
/// The default limit, not the limit in force. Measured on the RTX 5090: 575,000 mW before a
/// set of 500 W, after it and after the restore.
const TABLE_DEFAULT: usize = 0x8f8;
const TABLE_MAX: usize = 0x8fc;

/// True for the set controls of the clock (`D0`), perf (`E0`), thermal and fan (`C5`),
/// voltage (`F2`) and power (`E6`) families of the subdevice class. Their queries
/// (`90`, `A0`, `85`, `B2`, `A6`) are not set controls.
pub fn is_set_control(cmd: u32) -> bool {
    cmd >> 16 == 0x2080 && matches!((cmd >> 8) & 0xff, 0xd0 | 0xe0 | 0xc5 | 0xf2 | 0xe6)
}

/// Whether a caller may send `cmd` at all.
pub fn caller_may_send(cmd: u32, administrator: bool) -> Result<(), NvStatus> {
    if is_set_control(cmd) && !administrator {
        Err(INSUFFICIENT_PERMISSIONS)
    } else {
        Ok(())
    }
}

/// Limits the firmware reports for the board power limit, in milliwatts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerRange {
    pub min_mw: u32,
    pub max_mw: u32,
}

impl PowerRange {
    /// Reads the range from a reply of [`POWER_POLICY_TABLE`]. `None` when the reply is short
    /// or the three values are not a plausible range.
    pub fn from_table(reply: &[u8]) -> Option<Self> {
        let word = |at: usize| {
            let bytes = reply.get(at..at + 4)?;
            Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        };
        let (min_mw, default, max_mw) = (word(TABLE_MIN)?, word(TABLE_DEFAULT)?, word(TABLE_MAX)?);
        (min_mw != 0 && min_mw <= default && default <= max_mw).then_some(Self { min_mw, max_mw })
    }
}

/// The default limit that a reply of [`POWER_POLICY_TABLE`] reports, when the reply holds a
/// plausible range. The value does not follow a set (measured), so it is the default whenever
/// it is read.
pub fn power_default_in_table(reply: &[u8]) -> Option<u32> {
    PowerRange::from_table(reply)?;
    let bytes = reply.get(TABLE_DEFAULT..TABLE_DEFAULT + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// The request `nvidia-smi -pl` sends for `mw` milliwatts.
pub fn power_limit_request(mw: u32) -> [u8; POWER_LIMIT_SET_SIZE] {
    let mut out = [0u8; POWER_LIMIT_SET_SIZE];
    out[0] = POLICY_INDEX;
    out[1] = POLICY_INPUT;
    out[4..8].copy_from_slice(&mw.to_le_bytes());
    out
}

/// Whether a power limit set asks for more than the default, so that a back off has
/// something to take back. A back off never raises a limit: a set at or below the default
/// leaves nothing to restore. With the default unknown every set counts as raising.
pub fn power_limit_raises(params: &[u8], default_mw: Option<u32>) -> bool {
    let Some(bytes) = params.get(4..8) else {
        return false;
    };
    let mw = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    default_mw.is_none_or(|default| mw > default)
}

/// Host check of a power limit set, before it is forwarded to the firmware.
///
/// - `0x1F` for a value outside `range`, as stock's handler answers. A value above the maximum
///   is always refused here: the request cannot carry the acknowledgements the design requires.
/// - `0x56` when the range is not known or the request names another policy or input, because
///   then nothing here can vouch for the value.
pub fn check_power_limit(params: &[u8], range: Option<PowerRange>) -> Result<(), NvStatus> {
    if params.len() < POWER_LIMIT_SET_SIZE {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    if params[0] != POLICY_INDEX || params[1] != POLICY_INPUT {
        return Err(NvStatus::NOT_SUPPORTED);
    }
    let range = range.ok_or(NvStatus::NOT_SUPPORTED)?;
    let mw = u32::from_le_bytes([params[4], params[5], params[6], params[7]]);
    if mw < range.min_mw || mw > range.max_mw {
        return Err(NvStatus::INVALID_ARGUMENT);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(policy: u8, input: u8, mw: u32) -> [u8; POWER_LIMIT_SET_SIZE] {
        let mut out = [0u8; POWER_LIMIT_SET_SIZE];
        out[0] = policy;
        out[1] = input;
        out[4..8].copy_from_slice(&mw.to_le_bytes());
        out
    }

    const RANGE: Option<PowerRange> = Some(PowerRange {
        min_mw: 400_000,
        max_mw: 600_000,
    });

    #[test]
    fn table_reports_the_limit_in_force_and_the_request_carries_it() {
        let mut table = [0u8; POWER_POLICY_TABLE_SIZE];
        assert_eq!(power_default_in_table(&table), None);
        table[TABLE_MIN..TABLE_MIN + 4].copy_from_slice(&400_000u32.to_le_bytes());
        table[TABLE_DEFAULT..TABLE_DEFAULT + 4].copy_from_slice(&575_000u32.to_le_bytes());
        table[TABLE_MAX..TABLE_MAX + 4].copy_from_slice(&600_000u32.to_le_bytes());
        assert_eq!(power_default_in_table(&table), Some(575_000));
        assert_eq!(power_default_in_table(&table[..TABLE_MAX + 3]), None);
        // The request for it is the one stock's tool sends, and it passes the range check.
        let request = power_limit_request(575_000);
        assert_eq!(request, [1, 0xfe, 0, 0, 0x18, 0xc6, 0x08, 0, 0, 0, 0, 0]);
        assert_eq!(check_power_limit(&request, RANGE), Ok(()));
        // A table whose current value is outside its own range reports nothing.
        table[TABLE_DEFAULT..TABLE_DEFAULT + 4].copy_from_slice(&700_000u32.to_le_bytes());
        assert_eq!(power_default_in_table(&table), None);
    }

    #[test]
    fn only_a_set_above_the_default_leaves_something_to_restore() {
        // Measured on the RTX 5090: restoring 575 W over a user's 500 W heated the card and
        // the workload was then stopped.
        let default = Some(575_000);
        assert!(!power_limit_raises(&power_limit_request(500_000), default));
        assert!(!power_limit_raises(&power_limit_request(575_000), default));
        assert!(power_limit_raises(&power_limit_request(575_001), default));
        assert!(power_limit_raises(&power_limit_request(600_000), default));
        // Default not known: nothing vouches that the value is not a raise.
        assert!(power_limit_raises(&power_limit_request(500_000), None));
        assert!(!power_limit_raises(&[1, 0xfe, 0, 0], default));
    }

    #[test]
    fn set_families_are_gated_and_queries_are_not() {
        for cmd in [
            0x2080_e61e, // power limit
            0x2080_e61b, // power target
            0x2080_e06b, // P-states 2.0
            0x2080_e06c,
            0x2080_d02d, // curve points
            0x2080_f208, // core voltage
            0x2080_c531, // fan
            0x2080_c52d, // temperature target
        ] {
            assert!(is_set_control(cmd), "{cmd:#x}");
            assert_eq!(caller_may_send(cmd, false), Err(NvStatus(0x1b)));
            assert_eq!(caller_may_send(cmd, true), Ok(()));
        }
        for cmd in [
            0x2080_a61d, // power limit query
            0x2080_a618, // power policy table
            0x2080_a06a,
            0x2080_902a,
            0x2080_b205,
            0x2080_8530,
            0x2080_852c,
            0x2080_0110,
            0x0080_e61e, // same low word on the device class
        ] {
            assert!(!is_set_control(cmd), "{cmd:#x}");
            assert_eq!(caller_may_send(cmd, false), Ok(()));
        }
    }

    #[test]
    fn power_limit_inside_the_range_passes() {
        for mw in [400_000, 575_000, 600_000] {
            assert_eq!(check_power_limit(&request(1, 0xfe, mw), RANGE), Ok(()));
        }
    }

    #[test]
    fn power_limit_outside_the_range_is_refused() {
        for mw in [0, 350_000, 399_999, 600_001, 800_000, u32::MAX] {
            assert_eq!(
                check_power_limit(&request(1, 0xfe, mw), RANGE),
                Err(NvStatus::INVALID_ARGUMENT)
            );
        }
    }

    #[test]
    fn power_limit_is_refused_when_nothing_vouches_for_it() {
        let ok = request(1, 0xfe, 575_000);
        assert_eq!(check_power_limit(&ok, None), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(
            check_power_limit(&request(0, 0xfe, 575_000), RANGE),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(
            check_power_limit(&request(1, 0, 575_000), RANGE),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(
            check_power_limit(&ok[..11], RANGE),
            Err(NvStatus::INVALID_ARGUMENT)
        );
    }

    #[test]
    fn range_is_read_from_the_table_reply() {
        let mut reply = [0u8; 0x900];
        reply[0x8f4..0x8f8].copy_from_slice(&400_000u32.to_le_bytes());
        reply[0x8f8..0x8fc].copy_from_slice(&575_000u32.to_le_bytes());
        reply[0x8fc..0x900].copy_from_slice(&600_000u32.to_le_bytes());
        assert_eq!(
            PowerRange::from_table(&reply),
            Some(PowerRange {
                min_mw: 400_000,
                max_mw: 600_000
            })
        );
        // Short, empty and implausible replies give no range.
        assert_eq!(PowerRange::from_table(&reply[..0x8ff]), None);
        assert_eq!(PowerRange::from_table(&[0u8; 0x900]), None);
        reply[0x8f8..0x8fc].copy_from_slice(&700_000u32.to_le_bytes());
        assert_eq!(PowerRange::from_table(&reply), None);
    }
}
