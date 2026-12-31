//! Pure `#![no_std]`, `#![forbid(unsafe_code)]` FIFO RAMFC, CCSR, runlist, USERD,
//! and work-submit doorbell publication ported from `nvdriver/src/nvidia/src/fifo.rs`.

use crate::gpu::MmioAccess;
use crate::mmu::Aperture;
use nv_win_abi::NvStatus;
pub mod context;
pub mod deadline;
pub mod ids;
pub mod init;
pub mod kepler_bus_irq_1100;
pub mod kepler_channel;
pub mod kepler_channel_group;
pub mod kepler_pfifo_2a04;
pub mod kepler_pfifo_2a08;
pub mod kepler_ramfc;
pub mod load;
pub mod lpwr;
pub mod methods;
pub mod preempt;
pub mod reset;
pub mod runlist;
pub mod switch;
pub mod timeslice;

/// Volta/legacy BAR0 user-mode work-submit doorbell (`NV_USERMODE_NOTIFY_CHANNEL_PENDING`).
pub const NV_USERMODE_NOTIFY_CHANNEL_PENDING: u32 = 0x0081_0090;
/// Turing–Blackwell (`GB202`) bare-metal PF BAR0 work-submit doorbell
/// (`NV_VIRTUAL_FUNCTION_FULL_PHYS_OFFSET (0x00B8_0000) + NV_VIRTUAL_FUNCTION_DOORBELL (0x30090)`).
pub const NV_VIRTUAL_FUNCTION_DOORBELL_BAR0: u32 = 0x00BB_0090;
/// `NV_PFIFO_RUNLIST_SUBMIT` / `BASE` registers (Volta/Pre-GSP).
pub const USERD_BYTES: usize = 512;
pub const USERD_GP_GET: u64 = 0x88;
pub const USERD_GP_PUT: u64 = 0x8c;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FifoError {
    Argument,
    Unavailable(NvStatus),
    Executed(NvStatus),
    State,
}

#[derive(Clone, Copy)]
pub struct RamfcParameters {
    pub gpfifo_va: u64,
    pub gpfifo_entries: u32,
    pub channel_id: u16,
    pub veid: u8,
    pub device_mask: u32,
    pub default_device: u8,
    pub acquire_timeout_ms: u32,
    pub acquire_timeout_enabled: bool,
    pub privileged: bool,
    pub flag_3f9: bool,
    pub engine_mode_84c: Option<u32>,
    /// Already encoded GPU fault-method-buffer pointer from the actual group's
    /// descriptor table. None preserves existing 0x220/0x224 words.
    pub method_buffer: Option<u64>,
}

/// Narrow software-timeslice registration, engine metadata lookup, and
/// system-memory publication flush used by GV100 RAMFC initialization.
pub trait RamfcServices {
    fn register_timeslice(&mut self) -> Result<NvStatus, NvStatus>;
    fn resolve_copy_engine_runlist(&mut self) -> Result<NvStatus, NvStatus>;
    fn flush_system_memory(&mut self, ramfc: &[u8]) -> Result<NvStatus, NvStatus>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamfcCompletion {
    pub timeslice_status: NvStatus,
    pub flush_status: NvStatus,
}

fn put(memory: &mut [u8], offset: usize, value: u32) {
    crate::le::idx::put_u32(memory, offset, value);
}

fn get(memory: &[u8], offset: usize) -> u32 {
    crate::le::idx::u32(memory, offset)
}

fn service(result: Result<NvStatus, NvStatus>) -> Result<NvStatus, FifoError> {
    result.map_err(FifoError::Unavailable)
}

pub(crate) fn acquire_word(p: RamfcParameters) -> u32 {
    if p.acquire_timeout_ms == 0 && !p.acquire_timeout_enabled {
        return 0x7fff_f902;
    }
    let ticks = if p.acquire_timeout_ms == 0 {
        0x001d_cd65
    } else {
        (u64::from(p.acquire_timeout_ms) * 1_000_000) >> 10
    };
    let exponent = if ticks < 65536 {
        0
    } else {
        (64 - ticks.leading_zeros() - 16).min(15)
    };
    let mantissa = (ticks >> exponent).min(65535) as u32;
    0x8000_0102 | (exponent << 11) | (mantissa << 15)
}

/// Encoded RAMFC words of `_nv028300rm` derived from [`RamfcParameters`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RamfcWords {
    pub gp_base: u32,
    pub gp_base_hi: u32,
    pub signature: u32,
    pub pb_header: u32,
    pub subdevice: u32,
    pub acquire: u32,
    pub timeslice: u32,
    pub channel_id: u32,
    pub hce_ctrl: u32,
    pub veid_word: u32,
    pub config_init: u32,
    pub config_final: u32,
    pub target_ce: u32,
    pub method_buffer: Option<(u32, u32)>,
}

impl RamfcWords {
    /// Look up the 32-bit word at a RAMFC byte offset for a freshly zeroed `[0..0x200)` image.
    pub fn word(&self, offset: u32) -> u32 {
        match offset {
            0x00 | 0x14 => 0,
            0x10 => self.signature,
            0x30 => self.acquire,
            0x48 => self.gp_base,
            0x4c => self.gp_base_hi,
            0x84 => self.pb_header,
            0x94 => self.subdevice,
            0xac => self.target_ce,
            0xe4 => self.hce_ctrl,
            0xe8 => self.channel_id,
            0xf4 => self.config_final,
            0xf8 => self.timeslice,
            0xfc => self.veid_word,
            0x220 => self.method_buffer.map_or(0, |(lo, _)| lo),
            0x224 => self.method_buffer.map_or(0, |(_, hi)| hi),
            _ => 0,
        }
    }
}

/// Validate `p` and compute its `_nv028300rm` RAMFC words without requiring a 552-byte image buffer.
pub fn ramfc_words(p: RamfcParameters) -> Result<RamfcWords, FifoError> {
    if p.channel_id >= 4096
        || p.veid >= 64
        || p.default_device >= 32
        || !p.gpfifo_entries.is_power_of_two()
    {
        return Err(FifoError::Argument);
    }
    let mask = if p.device_mask == 0 {
        1u32 << p.default_device
    } else {
        p.device_mask
    };
    let config_init = if p.flag_3f9 { 0x100 } else { 0 };
    let config_final = config_init
        | 0x1000
        | if p.engine_mode_84c == Some(2) {
            0x20
        } else {
            0
        };
    Ok(RamfcWords {
        gp_base: p.gpfifo_va as u32,
        gp_base_hi: ((p.gpfifo_va >> 32) as u32 & 0xff) | (p.gpfifo_entries.trailing_zeros() << 16),
        signature: 0xface,
        pb_header: 0x2040_0000,
        subdevice: 0x3000_0000 | (mask & 0xfff),
        acquire: acquire_word(p),
        timeslice: 0x1000_3080,
        channel_id: u32::from(p.channel_id),
        hce_ctrl: if p.privileged { 0x20 } else { 0 },
        veid_word: u32::from(p.veid) << 8,
        config_init,
        config_final,
        target_ce: 0x2_0000,
        method_buffer: p
            .method_buffer
            .map(|pointer| (pointer as u32, (pointer >> 32) as u32)),
    })
}

/// GV100 RAMFC ordinary creation path. Preserves MMU-owned PDB and VA-limit/ATS/subcontext words.
/// Failure preserves already-written bytes; caller retains the unpublished instance for recovery.
pub fn initialize_ramfc(
    memory: &mut [u8],
    p: RamfcParameters,
    services: &mut impl RamfcServices,
) -> Result<RamfcCompletion, FifoError> {
    if memory.len() < 0x228 {
        return Err(FifoError::Argument);
    }
    let words = ramfc_words(p)?;
    crate::le::idx::zero(&mut memory[..0x200]);
    put(memory, 0x48, words.gp_base);
    put(memory, 0x4c, words.gp_base_hi);
    put(memory, 0x10, words.signature);
    put(memory, 0x84, words.pb_header);
    put(memory, 0x94, words.subdevice);
    put(memory, 0x30, words.acquire);
    let timeslice_status = service(services.register_timeslice())?;
    put(memory, 0xf8, words.timeslice);
    put(memory, 0xe8, words.channel_id);
    put(memory, 0xe4, words.hce_ctrl);
    put(memory, 0xfc, words.veid_word);
    put(
        memory,
        0x218,
        (get(memory, 0x218) & !0x3f) | u32::from(p.veid),
    );
    put(memory, 0xf4, words.config_init);
    if let Some((lo, hi)) = words.method_buffer {
        put(memory, 0x220, lo);
        put(memory, 0x224, hi);
    }
    put(memory, 0xf4, words.config_final);
    let status = service(services.resolve_copy_engine_runlist())?;
    if status != NvStatus::OK {
        return Err(FifoError::Executed(status));
    }
    put(memory, 0xac, get(memory, 0xac) | words.target_ce);
    let flush_status = service(services.flush_system_memory(memory))?;
    Ok(RamfcCompletion {
        timeslice_status,
        flush_status,
    })
}

const fn target(aperture: Aperture) -> u32 {
    match aperture {
        Aperture::Video => 0,
        Aperture::Peer(_) => 1,
        Aperture::SystemCoherent => 2,
        Aperture::SystemNonCoherent => 3,
    }
}

/// CCSR bind word (`0x8000_0000 | (aperture << 28) | (instance >> 12)`).
pub fn ccsr_binding(instance: u64, aperture: Aperture) -> Result<u32, FifoError> {
    if instance & 4095 != 0 || instance >= 1u64 << 40 {
        return Err(FifoError::Argument);
    }
    Ok(0x8000_0000 | (target(aperture) << 28) | ((instance >> 12) as u32))
}

/// Legacy two-register FIFO format. The GB202 physical path uses runlist::Submission.
/// Runlist submission register words `(base_word, submit_word)`.
pub fn runlist_command(
    address: u64,
    aperture: Aperture,
    runlist: u8,
    entries: u16,
) -> Result<[u32; 2], FifoError> {
    if address & 4095 != 0 || address >= 1u64 << 40 || runlist >= 16 {
        return Err(FifoError::Argument);
    }
    Ok([
        ((address >> 12) as u32) | (target(aperture) << 28),
        (u32::from(runlist) << 20) | u32::from(entries),
    ])
}

/// USERD pointer words `(low, high)` for RAMFC/FIFO binding.
pub fn userd_words(address: u64, aperture: Aperture) -> Result<[u32; 2], FifoError> {
    if address & 511 != 0 || address >= 1u64 << 40 {
        return Err(FifoError::Argument);
    }
    Ok([
        (address as u32) | target(aperture),
        ((address >> 32) as u32) & 0xff,
    ])
}

#[derive(Clone, Copy, Debug)]
pub struct RunlistChannel {
    pub tsg: u16,
    pub channel: u16,
    pub runqueue: u8,
    pub instance_address: u64,
    pub instance_aperture: Aperture,
    pub userd_address: u64,
    pub userd_aperture: Aperture,
    pub timeslice_scale: u8,
    pub timeslice_timeout: u8,
}

/// Builds a single-channel TSG + channel RAMRL packet (`8` dwords).
pub fn single_channel_runlist(p: RunlistChannel) -> Result<[u32; 8], FifoError> {
    ccsr_binding(p.instance_address, p.instance_aperture)?;
    userd_words(p.userd_address, p.userd_aperture)?;
    if p.channel >= 4096 || p.tsg >= 4096 || p.runqueue > 1 || p.timeslice_scale >= 16 {
        return Err(FifoError::Argument);
    }
    Ok([
        1 | (u32::from(p.timeslice_scale) << 16) | (u32::from(p.timeslice_timeout) << 24),
        1,
        u32::from(p.tsg),
        0,
        (p.userd_address as u32)
            | (target(p.instance_aperture) << 4)
            | (target(p.userd_aperture) << 6)
            | (u32::from(p.runqueue) << 1),
        (p.userd_address >> 32) as u32,
        (p.instance_address as u32) | u32::from(p.channel),
        (p.instance_address >> 32) as u32,
    ])
}

/// CCSR enable-set (`0x400`) and enable-clear (`0x800`) trigger words.
pub fn ccsr_enable_command(raw: u32, enable: bool) -> u32 {
    raw | if enable { 0x400 } else { 0x800 }
}

/// GV100 work-submit token encoding (`0..4096`). Must not be generalized to Turing+.
pub fn gv100_submit_token(channel: u32) -> Result<u32, FifoError> {
    if channel < 4096 {
        Ok(channel)
    } else {
        Err(FifoError::Argument)
    }
}

/// Encodes a work-submit doorbell token `(runlist_id << 16) | chid` and rings BAR0 doorbell.
pub fn ring_channel_doorbell(mmio: &mut impl MmioAccess, runlist_id: u16, chid: u16) -> u32 {
    let token = (u32::from(runlist_id) << 16) | u32::from(chid & 0x0fff);
    mmio.write32(NV_USERMODE_NOTIFY_CHANNEL_PENDING, token);
    token
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    struct Case {
        spec: [u32; 3],
        status: u32,
        digest: u64,
        events: &'static [u8],
    }
    include!("fifo_vectors.rs");

    struct PacketCase {
        spec: [u64; 9],
        words: [u32; 8],
    }
    include!("fifo_packet_vectors.rs");

    struct MockDoorbell {
        last_reg: u32,
        last_val: u32,
    }
    impl MmioAccess for MockDoorbell {
        fn read32(&self, _offset: u32) -> u32 {
            self.last_val
        }
        fn write32(&mut self, offset: u32, value: u32) {
            self.last_reg = offset;
            self.last_val = value;
        }
    }

    #[test]
    fn runlist_packet_and_doorbell_kick_encode_correctly() {
        let rl = single_channel_runlist(RunlistChannel {
            tsg: 1,
            channel: 7,
            runqueue: 0,
            instance_address: 0x0010_0000,
            instance_aperture: Aperture::Video,
            userd_address: 0x0020_0000,
            userd_aperture: Aperture::SystemCoherent,
            timeslice_scale: 3,
            timeslice_timeout: 128,
        })
        .unwrap();
        assert_eq!(rl[2], 1);
        assert_eq!(rl[6], 0x0010_0007);

        let mut db = MockDoorbell {
            last_reg: 0,
            last_val: 0,
        };
        let tok = ring_channel_doorbell(&mut db, 2, 7);
        assert_eq!(tok, 0x0002_0007);
        assert_eq!(db.last_reg, NV_USERMODE_NOTIFY_CHANNEL_PENDING);
        assert_eq!(db.last_val, tok);
    }

    #[test]
    fn independent_nvidia_hardware_header_tsg_channel_packet_fields_match() {
        let aperture = |value| match value {
            0 => Aperture::Video,
            2 => Aperture::SystemCoherent,
            3 => Aperture::SystemNonCoherent,
            _ => panic!("target"),
        };
        for c in PACKETS {
            let [tsg, channel, runqueue, instance, userd, it, ut, scale, timeout] = c.spec;
            let actual = single_channel_runlist(RunlistChannel {
                tsg: tsg as u16,
                channel: channel as u16,
                runqueue: runqueue as u8,
                instance_address: instance,
                instance_aperture: aperture(it),
                userd_address: userd,
                userd_aperture: aperture(ut),
                timeslice_scale: scale as u8,
                timeslice_timeout: timeout as u8,
            });
            assert_eq!(actual, Ok(c.words));
        }
    }

    struct Services {
        failure: u32,
        events: Vec<u8>,
    }
    impl RamfcServices for Services {
        fn register_timeslice(&mut self) -> Result<NvStatus, NvStatus> {
            self.events.push(0);
            Ok(NvStatus(if self.failure == 1 { 0x65 } else { 0 }))
        }
        fn resolve_copy_engine_runlist(&mut self) -> Result<NvStatus, NvStatus> {
            self.events.push(1);
            Ok(NvStatus(if self.failure == 2 { 0x31 } else { 0 }))
        }
        fn flush_system_memory(&mut self, _: &[u8]) -> Result<NvStatus, NvStatus> {
            self.events.push(2);
            Ok(NvStatus(if self.failure == 3 { 0x51 } else { 0 }))
        }
    }

    fn digest(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |v, b| {
            (v ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    #[test]
    fn original_whole_ramfc_bytes_partial_failure_and_required_service_order_match() {
        for c in CASES {
            let [variant, timeout, failure] = c.spec;
            let mut memory = [0xa5; 4096];
            let p = RamfcParameters {
                gpfifo_va: 0x0012_3450_0000 + u64::from(variant) * 0x10000,
                gpfifo_entries: 1 << (1 + variant % 20),
                channel_id: ((variant * 127) & 0xfff) as u16,
                veid: (variant * 2) as u8,
                device_mask: if variant % 2 == 1 { 0 } else { variant },
                default_device: (variant % 12) as u8,
                acquire_timeout_ms: timeout,
                acquire_timeout_enabled: variant & 1 != 0,
                privileged: variant & 2 != 0,
                flag_3f9: variant & 4 != 0,
                engine_mode_84c: if variant & 8 != 0 {
                    Some(if variant & 16 != 0 { 2 } else { 1 })
                } else {
                    None
                },
                method_buffer: if variant % 3 != 0 {
                    Some(0x1234_5678_0000 + u64::from(variant) * 0x1000)
                } else {
                    None
                },
            };
            let mut services = Services {
                failure,
                events: Vec::new(),
            };
            let result = initialize_ramfc(&mut memory, p, &mut services);
            let status = match result {
                Ok(c) => c.flush_status.0,
                Err(FifoError::Executed(s)) => s.0,
                Err(e) => panic!("unexpected {e:?}"),
            };
            assert_eq!(status, c.status, "{variant} {timeout} {failure}");
            assert_eq!(digest(&memory), c.digest, "{variant} {timeout} {failure}");
            assert_eq!(services.events, c.events);
            assert_eq!(&memory[0x200..0x218], &[0xa5; 24]);
            assert_eq!(&memory[0x228..], &[0xa5; 4096 - 0x228]);
        }
    }

    #[test]
    fn original_sys_aperture_ccsr_and_runlist_command_words_match() {
        let aperture = |value| match value {
            0 => Aperture::Video,
            2 => Aperture::SystemCoherent,
            3 => Aperture::SystemNonCoherent,
            _ => panic!("target"),
        };
        assert_eq!(ORIGINAL_CHANNEL_CAPACITY as usize, ids::CHANNELS);
        for &(channel, raw, enabled, register, value) in OPERATIONS {
            assert_eq!(ccsr_enable_command(raw, enabled), value);
            assert_eq!(register, 0x0080_0004 + channel * 8);
        }
        for &(channel, token) in TOKENS {
            assert_eq!(gv100_submit_token(channel), Ok(token));
        }
        for &(address, target, low, high) in USERDS {
            assert_eq!(userd_words(address, aperture(target)), Ok([low, high]));
        }
        for &(address, target, chid, register, value) in BINDINGS {
            assert_eq!(ccsr_binding(address, aperture(target)), Ok(value));
            assert_eq!(register, 0x0080_0000 + chid * 8);
        }
        for &(address, target, runlist, count, low, high) in COMMANDS {
            assert_eq!(
                runlist_command(address, aperture(target), runlist as u8, count as u16),
                Ok([low, high])
            );
        }
        assert_eq!(
            ccsr_binding(1, Aperture::SystemCoherent),
            Err(FifoError::Argument)
        );
        assert_eq!(
            ccsr_binding(1 << 40, Aperture::SystemCoherent),
            Err(FifoError::Argument)
        );
        assert_eq!(
            runlist_command(0, Aperture::SystemCoherent, 16, 2),
            Err(FifoError::Argument)
        );
    }
}
