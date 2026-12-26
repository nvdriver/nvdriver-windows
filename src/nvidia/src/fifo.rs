//! Pure `#![no_std]`, `#![forbid(unsafe_code)]` FIFO RAMFC, CCSR, runlist, USERD,
//! and work-submit doorbell publication ported from `nvdriver/src/nvidia/src/fifo.rs`.

use crate::gpu::MmioAccess;
use crate::mmu::Aperture;
pub mod context;
pub mod deadline;
pub mod ids;
pub mod init;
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
    State,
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

/// Encodes a work-submit doorbell token `(runlist_id << 16) | chid` and rings BAR0 doorbell.
pub fn ring_channel_doorbell(mmio: &mut impl MmioAccess, runlist_id: u16, chid: u16) -> u32 {
    let token = (u32::from(runlist_id) << 16) | u32::from(chid & 0x0fff);
    mmio.write32(NV_USERMODE_NOTIFY_CHANNEL_PENDING, token);
    token
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
