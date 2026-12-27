//! GV100 PF monolithic stall interrupt register operations.
use crate::gpu::registers::RegisterIo;
use nv_win_abi::NvStatus;

const PENDING: u32 = 0x100;
const ENABLE: u32 = 0x140;
const ENABLE_SET: u32 = 0x160;
const ENABLE_CLEAR: u32 = 0x180;
const HUB: u32 = 0x200;
const HUB_REPLAYABLE: u32 = 0x2000_0000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnableMode {
    Disabled,
    Hardware,
    Software,
    All,
}

impl EnableMode {
    fn encode(self) -> (u32, u32) {
        let set = match self {
            Self::Disabled => 0,
            Self::Hardware => 0x7fff_ffff,
            Self::Software => 0x8000_0000,
            Self::All => u32::MAX,
        };
        (set, !set)
    }
}

/// Selected OBJGMMU _nv029411rm for GV100.
fn hub_mask(sources: u32) -> u32 {
    (sources & 3) | ((sources & 0xf8) << 24)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StallPolicy {
    pub mode: EnableMode,
    pub reporting: EnableMode,
    pub allowed: u32,
    pub rm_owned: u32,
    pub hub_sources: u32,
    pub hub_base: u32,
    pub rail_gated: bool,
}

/// Selected _nv037550rm, _nv013845rm and _nv037747rm for a normal GV100 PF.
/// Requires D0, ordered MMIO, and serialization with the GPU's IRQ path.
/// Writes modify interrupt enables. Source acknowledgement is separate.
pub fn program(io: &mut impl RegisterIo, policy: StallPolicy) -> Result<(), NvStatus> {
    if policy.rail_gated {
        return Ok(());
    }
    let (mut encoded_set, mut encoded_clear) = policy.mode.encode();
    if policy.rm_owned != 0 {
        encoded_set &= policy.rm_owned;
        encoded_clear &= policy.rm_owned;
    }
    let mut set = encoded_set & policy.allowed;
    let mut clear = encoded_clear | !policy.allowed;
    if policy.reporting != EnableMode::Disabled
        && policy.hub_sources != 0
        && policy.mode != EnableMode::Software
    {
        let hub_base = policy.hub_base;
        let bits = hub_mask(policy.hub_sources);
        let enable = hub_base
            .checked_add(0x100a2c)
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        if set & HUB != 0 {
            if bits != 0 {
                io.write32(enable, bits)?;
            }
        } else {
            set |= HUB;
            clear &= !HUB;
            let nonreplayable = bits & !HUB_REPLAYABLE;
            let replayable = bits & HUB_REPLAYABLE;
            if nonreplayable != 0 {
                let disable = hub_base
                    .checked_add(0x100a34)
                    .ok_or(NvStatus::INVALID_ARGUMENT)?;
                io.write32(disable, nonreplayable)?;
            }
            if replayable != 0 {
                io.write32(enable, replayable)?;
            }
        }
    }
    io.write32(ENABLE_CLEAR, clear & policy.rm_owned)?;
    io.write32(ENABLE_SET, set & policy.rm_owned)
}

/// Selected GV100 hardware readback and decoder, including the lone-HUB case.
pub fn read_mode(
    io: &mut impl RegisterIo,
    rm_owned: u32,
    rail_gated: bool,
) -> Result<EnableMode, NvStatus> {
    if rail_gated {
        return Ok(EnableMode::Disabled);
    }
    let bits = io.read32(ENABLE)?;
    let bits = if rm_owned == 0 { bits } else { bits & rm_owned };
    Ok(match bits {
        _ if bits & !HUB == 0 => EnableMode::Disabled,
        0x7fff_ffff => EnableMode::Hardware,
        0x8000_0000 => EnableMode::Software,
        _ => EnableMode::All,
    })
}

/// Raw PMC0 sample from _nv037628rm. The interrupt layer must still decode
/// engines, qualify device liveness and service the source.
pub fn read_pending(io: &mut impl RegisterIo) -> Result<u32, NvStatus> {
    io.read32(PENDING)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColdMaskError {
    Access(NvStatus),
    StillEnabled { stall: u32, nonstall: u32 },
}

/// Quiesce both direct GV100 PMC routes before Linux has an IRQ consumer.
/// This is the initial physical PF owner with the full mask seeded by
/// _nv037772rm. Runtime routed or shared ownership must use its actual mask.
/// The caller provides D0, serialized access, and stops independent enables.
pub fn mask_before_registration(io: &mut impl RegisterIo) -> Result<(), ColdMaskError> {
    use super::nonstall::{disable_for_rundown, ENABLE as NONSTALL_ENABLE};
    use ColdMaskError::Access;

    let stall = io.read32(ENABLE).map_err(Access)?;
    let nonstall = io.read32(NONSTALL_ENABLE).map_err(Access)?;
    if stall == u32::MAX && nonstall == u32::MAX {
        return Err(Access(NvStatus(0xf)));
    }
    if stall | nonstall == 0 {
        return Ok(());
    }
    program(
        io,
        StallPolicy {
            mode: EnableMode::Disabled,
            reporting: EnableMode::Disabled,
            allowed: u32::MAX,
            rm_owned: u32::MAX,
            hub_sources: 0,
            hub_base: 0,
            rail_gated: false,
        },
    )
    .map_err(Access)?;
    disable_for_rundown(io, true).map_err(Access)?;

    // Readback drains posted writes before the OS vector allocation. A
    // remaining enable bit must not be treated as a masked controller.
    let stall = io.read32(ENABLE).map_err(Access)?;
    let nonstall = io.read32(NONSTALL_ENABLE).map_err(Access)?;
    if stall | nonstall != 0 {
        return Err(ColdMaskError::StillEnabled { stall, nonstall });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::VecDeque;

    #[derive(Debug, PartialEq, Eq)]
    enum Access {
        Read(u32),
        Write(u32, u32),
    }

    struct Fixture {
        accesses: std::vec::Vec<Access>,
        value: u32,
        reads: VecDeque<u32>,
        fail_at: Option<u32>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                accesses: std::vec::Vec::new(),
                value: 0,
                reads: VecDeque::new(),
                fail_at: None,
            }
        }
    }

    impl RegisterIo for Fixture {
        fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
            self.accesses.push(Access::Read(offset));
            Ok(self.reads.pop_front().unwrap_or(self.value))
        }

        fn write32(&mut self, offset: u32, bits: u32) -> Result<(), NvStatus> {
            self.accesses.push(Access::Write(offset, bits));
            if self.fail_at == Some(offset) {
                Err(NvStatus::NOT_SUPPORTED)
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn cold_registration_checks_both_routes_and_verifies_mask() {
        let mut io = Fixture::new();
        assert_eq!(mask_before_registration(&mut io), Ok(()));
        assert_eq!(io.accesses, [Access::Read(0x140), Access::Read(0x144)]);

        io.accesses.clear();
        io.reads.extend([0x200, 0x10, 0, 0]);
        assert_eq!(mask_before_registration(&mut io), Ok(()));
        assert_eq!(
            io.accesses,
            [
                Access::Read(0x140),
                Access::Read(0x144),
                Access::Write(0x180, u32::MAX),
                Access::Write(0x160, 0),
                Access::Write(0x164, 0),
                Access::Write(0x184, u32::MAX),
                Access::Read(0x140),
                Access::Read(0x144),
            ],
        );
        io.reads.extend([0x200, 0x10, 0, 0x10]);
        assert_eq!(
            mask_before_registration(&mut io),
            Err(ColdMaskError::StillEnabled {
                stall: 0,
                nonstall: 0x10
            })
        );
    }

    #[test]
    fn cold_registration_stops_on_mmio_loss_or_mask_failure() {
        let mut io = Fixture::new();
        io.reads.extend([u32::MAX; 2]);
        assert_eq!(
            mask_before_registration(&mut io),
            Err(ColdMaskError::Access(NvStatus(0xf)))
        );
        assert_eq!(io.accesses, [Access::Read(0x140), Access::Read(0x144)]);

        io.accesses.clear();
        io.reads.extend([0, 2]);
        io.fail_at = Some(0x184);
        assert_eq!(
            mask_before_registration(&mut io),
            Err(ColdMaskError::Access(NvStatus::NOT_SUPPORTED))
        );
        assert_eq!(io.accesses.last(), Some(&Access::Write(0x184, u32::MAX)));
    }

    #[test]
    #[ignore = "requires the hash-pinned original-ELF cold PMC oracle"]
    fn compare_original_cold_pmc_mask() {
        let path = std::env::var_os("NV_RS_GV100_COLD_PMC_ORACLE").unwrap();
        let trace = std::fs::read_to_string(path).unwrap();
        let mut commands = trace.split_whitespace();
        let mut io = Fixture::new();
        io.reads.extend([0x200, 2, 0, 0]);
        mask_before_registration(&mut io).unwrap();
        for access in io.accesses {
            if let Access::Write(addr, value) = access {
                assert_eq!(
                    commands.next(),
                    Some(std::format!("w:{addr:x}:{value:x}").as_str())
                );
            }
        }
        assert!(commands.next().is_none());
    }

    fn policy(mode: EnableMode) -> StallPolicy {
        StallPolicy {
            mode,
            reporting: EnableMode::Hardware,
            allowed: u32::MAX,
            rm_owned: u32::MAX,
            hub_sources: 0xff,
            hub_base: 0x1000,
            rail_gated: false,
        }
    }

    #[test]
    fn mask_preserves_pmc_hub_gate_and_separates_leaf_sources() {
        let mut io = Fixture::new();
        let mut policy = policy(EnableMode::Disabled);
        policy.rm_owned = 0x0000_1200;
        program(&mut io, policy).unwrap();
        assert_eq!(
            io.accesses,
            [
                Access::Write(0x101a34, 0xd800_0003),
                Access::Write(0x101a2c, 0x2000_0000),
                Access::Write(0x180, 0x1000),
                Access::Write(0x160, 0x200),
            ]
        );
    }

    #[test]
    fn hardware_restore_and_software_only_keep_distinct_routes() {
        let mut io = Fixture::new();
        program(&mut io, policy(EnableMode::Hardware)).unwrap();
        assert_eq!(
            io.accesses,
            [
                Access::Write(0x101a2c, 0xf800_0003),
                Access::Write(0x180, 0x8000_0000),
                Access::Write(0x160, 0x7fff_ffff),
            ]
        );
        let mut io = Fixture::new();
        let mut software = policy(EnableMode::Software);
        software.allowed = 0x8000_0001;
        program(&mut io, software).unwrap();
        assert_eq!(
            io.accesses,
            [
                Access::Write(0x180, 0x7fff_ffff),
                Access::Write(0x160, 0x8000_0000),
            ]
        );
    }

    #[test]
    fn readback_distinguishes_lone_hub_and_failed_mask_prevents_top_enable() {
        let mut io = Fixture::new();
        io.value = HUB;
        assert_eq!(read_mode(&mut io, 0, false), Ok(EnableMode::Disabled));
        assert_eq!(read_pending(&mut io), Ok(HUB));
        assert_eq!(io.accesses, [Access::Read(0x140), Access::Read(0x100)]);
        io.accesses.clear();
        let mut disabled = policy(EnableMode::Disabled);
        disabled.rail_gated = true;
        assert_eq!(read_mode(&mut io, u32::MAX, true), Ok(EnableMode::Disabled));
        program(&mut io, disabled).unwrap();
        assert!(io.accesses.is_empty());
        disabled.rail_gated = false;
        disabled.reporting = EnableMode::Disabled;
        io.fail_at = Some(0x180);
        assert_eq!(program(&mut io, disabled), Err(NvStatus::NOT_SUPPORTED));
        assert_eq!(io.accesses, [Access::Write(0x180, u32::MAX)]);
    }

    #[test]
    #[ignore = "requires the hash-pinned original-ELF interrupt oracle"]
    fn compare_original_elf_traces() {
        use std::{env, fs, string::String, vec::Vec};

        let path = env::var_os("NV_RS_GV100_STALL_ORACLE").expect("generate the oracle first");
        let fixture = fs::read_to_string(path).unwrap();
        let modes = [
            EnableMode::Disabled,
            EnableMode::Hardware,
            EnableMode::Software,
            EnableMode::All,
        ];
        let mut count = 0;
        for line in fixture.lines() {
            let (input, expected) = line.split_once(';').unwrap();
            let values: Vec<u32> = input
                .split_whitespace()
                .map(|word| u32::from_str_radix(word, 16).unwrap())
                .collect();
            let [mode, reporting, allowed, rm_owned, hub_sources, hub_base, rail] =
                values.as_slice()
            else {
                panic!("malformed oracle input");
            };
            let mut io = Fixture::new();
            program(
                &mut io,
                StallPolicy {
                    mode: modes[*mode as usize],
                    reporting: modes[*reporting as usize],
                    allowed: *allowed,
                    rm_owned: *rm_owned,
                    hub_sources: *hub_sources,
                    hub_base: *hub_base,
                    rail_gated: *rail != 0,
                },
            )
            .unwrap();
            let mut actual = String::new();
            for access in io.accesses {
                use core::fmt::Write;
                match access {
                    Access::Write(offset, bits) => {
                        write!(actual, "w:{offset:x}:{bits:x} ").unwrap()
                    }
                    Access::Read(_) => panic!("unexpected read"),
                }
            }
            assert_eq!(actual.trim(), expected.trim(), "{input}");
            count += 1;
        }
        assert_eq!(count, 1152, "incomplete original trace matrix");
    }
}
