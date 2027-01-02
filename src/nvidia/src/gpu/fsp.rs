//! Chain-of-Trust (`COTv2`) boot of GSP-FMC on Blackwell 2 (`GB202..GB207` via FSP,
//! `GB20B`/`GB20C` via SEC2).
//!
//! Ported cleanly from `nvdriver/src/nvidia/src/gpu/fsp.rs` (`94c9f3f4`, `#![no_std]`,
//! `#![forbid(unsafe_code)]`) over `crate::gpu::MmioAccess`.

pub mod transport;

use super::bar0_poll::is_pri_fault_word;
use crate::gpu::chip_arch::{ArchFamily, BootId};
use crate::gpu::gsp_rpc::mctp_create_nvdm_header;
use crate::gpu::MmioAccess;
use crate::rmapi::status::INVALID_STATE;
use nv_win_abi::NvStatus;

/// `NV_THERM_I2CS_SCRATCH_FSP_BOOT_COMPLETE` (GB202).
pub const THERM_FSP_BOOT_COMPLETE: u32 = 0x00ad_00bc;
pub const FSP_BOOT_SUCCESS: u32 = 0xff;
/// `NV_PMC_SCRATCH_RESET_PLUS_2` (`GB20B`/`GB20C` FWSEC/SEC2 boot-complete scratch).
pub const PMC_SCRATCH_RESET_PLUS_2: u32 = 0x0000_05e0;
/// `NV_PGSP_FALCON_HWCFG2`.
pub const NV_PGSP_FALCON_HWCFG2: u32 = 0x0011_00f4;

/// RM channel 0 FSP EMEM & queue doorbell registers (`GB202..GB207`).
pub const FSP_EMEMC: u32 = 0x008f_2ac0;
pub const FSP_EMEMD: u32 = 0x008f_2ac4;
pub const FSP_QUEUE_HEAD: u32 = 0x008f_2c00;
pub const FSP_QUEUE_TAIL: u32 = 0x008f_2c04;
pub const FSP_MSGQ_HEAD: u32 = 0x008f_2c80;
pub const FSP_MSGQ_TAIL: u32 = 0x008f_2c84;
pub const FSP_SCRATCH_GROUP_2: u32 = 0x008f_0320;

/// RM channel 0 SEC2 EMEM & queue doorbell registers (`GB20B`/`GB20C`, `dev_sec_pri.h`).
pub const SEC2_EMEMC: u32 = 0x0084_0ac0;
pub const SEC2_EMEMD: u32 = 0x0084_0ac4;
pub const SEC2_QUEUE_HEAD: u32 = 0x0084_0c00;
pub const SEC2_QUEUE_TAIL: u32 = 0x0084_0c04;
pub const SEC2_MSGQ_HEAD: u32 = 0x0084_0c80;
pub const SEC2_MSGQ_TAIL: u32 = 0x0084_0c84;

const EMEMC_AINCW: u32 = 1 << 24;
const EMEMC_AINCR: u32 = 1 << 25;

/// `NV_PFB_FBHUB0_PCIE_FLUSH_SYSMEM_ADDR_LO/HI` (GB20x / GB20B).
pub const FBHUB0_FLUSH_SYSMEM_LO: u32 = 0x008a_1d58;
pub const FBHUB0_FLUSH_SYSMEM_HI: u32 = 0x008a_1d5c;

/// `NV_PBUS_SW_SCRATCH(61..63)` FRTS sysmem handoff registers (`621.01` `0x140bb6040`).
pub const NV_PBUS_SW_SCRATCH_FRTS_SYSMEM_LO: u32 = 0x0000_14f4;
pub const NV_PBUS_SW_SCRATCH_FRTS_SYSMEM_HI: u32 = 0x0000_14f8;
pub const NV_PBUS_SW_SCRATCH_FRTS_SYSMEM_SIZE: u32 = 0x0000_14fc;

/// Register set for one RM chain-of-trust EMEM channel (FSP on `GB20x`, SEC2 on `GB20B`/`GB20C`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CotChannel {
    pub boot_complete_reg: u32,
    pub boot_complete_val: u32,
    pub ememc: u32,
    pub ememd: u32,
    pub queue_head: u32,
    pub queue_tail: u32,
    pub msgq_head: u32,
    pub msgq_tail: u32,
    pub scratch_group_2: Option<u32>,
}

/// FSP RM channel 0 (`GB202..GB207`).
pub const FSP_CHANNEL: CotChannel = CotChannel {
    boot_complete_reg: THERM_FSP_BOOT_COMPLETE,
    boot_complete_val: FSP_BOOT_SUCCESS,
    ememc: FSP_EMEMC,
    ememd: FSP_EMEMD,
    queue_head: FSP_QUEUE_HEAD,
    queue_tail: FSP_QUEUE_TAIL,
    msgq_head: FSP_MSGQ_HEAD,
    msgq_tail: FSP_MSGQ_TAIL,
    scratch_group_2: Some(FSP_SCRATCH_GROUP_2),
};

/// SEC2 RM channel 0 (`GB20B`/`GB20C`, `kernel_sec2_gb20b.c`).
pub const SEC2_GB20B_CHANNEL: CotChannel = CotChannel {
    boot_complete_reg: PMC_SCRATCH_RESET_PLUS_2,
    boot_complete_val: FSP_BOOT_SUCCESS,
    ememc: SEC2_EMEMC,
    ememd: SEC2_EMEMD,
    queue_head: SEC2_QUEUE_HEAD,
    queue_tail: SEC2_QUEUE_TAIL,
    msgq_head: SEC2_MSGQ_HEAD,
    msgq_tail: SEC2_MSGQ_TAIL,
    scratch_group_2: None,
};

pub const FSP_CHANNEL_BYTES: usize = 1024;
/// MCTP single-packet SOM | EOM flags (bits 31:30).
const MCTP_SOM_EOM: u32 = 0xc000_0000;
/// GB20x R620 FSP single-packet MCTP header (SOM | EOM | SEID=1).
const MCTP_SINGLE_PACKET: u32 = 0xc000_0001;
const NVDM_TYPE_COT: u8 = 0x14;
const NVDM_TYPE_FSP_RESPONSE: u8 = 0x15;
pub const NVDM_TYPE_FSP_QUERY_CAPS: u8 = 0x16;
pub const NVDM_TYPE_FSP_R620_INIT: u8 = 0x20;

const COT_BYTES: usize = 860;
pub const COT_PACKET_BYTES: usize = 8 + COT_BYTES;
const COT_VERSION: u32 = 2;
const HASH_BYTES: usize = 48;
const PUBLIC_KEY_BYTES: usize = 97;
const SIGNATURE_BYTES: usize = 96;
/// RSA-3K key and signature lengths used by `GB20B`/`GB20C` SEC2 COT (`g_kernel_sec2_nvoc.c`).
pub const RSA3K_PUBLIC_KEY_BYTES: usize = 384;
pub const RSA3K_SIGNATURE_BYTES: usize = 384;

pub const FMC_ARGS_BYTES: usize = 88;
/// R620 (`621.01`) `GSP_FMC_BOOT_PARAMS` size (`0x100` bytes with `"FMC "` header).
pub const FMC_ARGS_R620_BYTES: usize = 256;
/// R620 `GSP_FMC_BOOT_PARAMS` magic (`"FMC "` little-endian, verified in `621.01` `0x14095855b`).
pub const FMC_ARGS_R620_MAGIC: u32 = 0x2043_4d46;
const DMA_TARGET_COHERENT_SYSTEM: u32 = 1;
pub const FRTS_BYTES: u32 = 0x10_0000;
const FB_END_RESERVE: u64 = 0x22_0000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FspError {
    Truncated,
    Unsupported,
    BadLayout,
}

/// Chain-of-trust transport and FMC signature profile for a Blackwell 2 chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CotProfile {
    /// Discrete `GB202..GB207`: FSP channel 0 with ECDSA-P384 key (97 B) and signature (96 B).
    FspEcdsaP384,
    /// Integrated/SoC `GB20B`/`GB20C`: SEC2 channel 0 with RSA-3K key (384 B) and signature (384 B).
    Sec2Rsa3k,
}

impl CotProfile {
    /// Resolves the `COTv2` boot profile from a decoded `(PMC_BOOT_0, PMC_BOOT_42)` identity.
    pub const fn for_boot_id(boot: &BootId) -> Option<Self> {
        match boot.arch_family() {
            Some(ArchFamily::Blackwell2) if matches!(boot.implementation, 0xb | 0xc) => {
                Some(Self::Sec2Rsa3k)
            }
            Some(ArchFamily::Blackwell2) => Some(Self::FspEcdsaP384),
            _ => None,
        }
    }

    /// Returns the EMEM register set for this profile.
    pub const fn channel(self) -> CotChannel {
        match self {
            Self::FspEcdsaP384 => FSP_CHANNEL,
            Self::Sec2Rsa3k => SEC2_GB20B_CHANNEL,
        }
    }

    /// Returns `(public_key_bytes, signature_bytes)` expected in the ELF32 FMC container.
    pub const fn key_sig_sizes(self) -> (usize, usize) {
        match self {
            Self::FspEcdsaP384 => (PUBLIC_KEY_BYTES, SIGNATURE_BYTES),
            Self::Sec2Rsa3k => (RSA3K_PUBLIC_KEY_BYTES, RSA3K_SIGNATURE_BYTES),
        }
    }
}

pub const fn boots_through_fsp(arch: ArchFamily) -> bool {
    matches!(arch, ArchFamily::Blackwell2)
}

/// Returns `true` for chips whose GSP-FMC boots through SEC2 `COTv2` (`GB20B`/`GB20C`).
pub const fn boots_through_sec2_cot(boot: &BootId) -> bool {
    matches!(CotProfile::for_boot_id(boot), Some(CotProfile::Sec2Rsa3k))
}

/// Returns `true` for chips that boot GSP-FMC via `NVDM_TYPE_COT` (FSP on `GB20x`, SEC2 on `GB20B`/`GB20C`).
pub const fn boots_through_cot(boot: &BootId) -> bool {
    CotProfile::for_boot_id(boot).is_some()
}

/// Returns the `COTv2` EMEM channel for `boot`, or `None` when the chip does not use this transport.
pub const fn cot_channel_for_boot_id(boot: &BootId) -> Option<CotChannel> {
    match CotProfile::for_boot_id(boot) {
        Some(profile) => Some(profile.channel()),
        None => None,
    }
}

pub const fn frts_offset_from_fb_end(pmu_reserved: u64) -> u64 {
    let off = FB_END_RESERVE + pmu_reserved;
    if pmu_reserved == 0 {
        off
    } else {
        (off + 0x1f_ffff) & !0x1f_ffff
    }
}

/// Parsed ELF32 GSP-FMC container (`image`, `hash`, `publickey`, `signature`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fmc<'a> {
    pub image: &'a [u8],
    pub hash: &'a [u8],
    pub public_key: &'a [u8],
    pub signature: &'a [u8],
}

fn rd32(b: &[u8], off: usize) -> Result<u32, FspError> {
    let end = off.checked_add(4).ok_or(FspError::Truncated)?;
    let s = b.get(off..end).ok_or(FspError::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn name_is(strings: &[u8], off: usize, want: &[u8]) -> bool {
    let Some(end) = off.checked_add(want.len() + 1) else {
        return false;
    };
    let Some(got) = strings.get(off..end) else {
        return false;
    };
    got[want.len()] == 0 && want.iter().zip(got).all(|(a, b)| a == b)
}

/// Parses an ELF32 FMC image for `profile` into `(image, hash, public_key, signature)`.
pub fn parse_fmc_for_profile(elf: &[u8], profile: CotProfile) -> Result<Fmc<'_>, FspError> {
    let (key_bytes, sig_bytes) = profile.key_sig_sizes();
    if rd32(elf, 0)? != 0x464c_457f || (rd32(elf, 4)? & 0xffff) != 0x0101 {
        return Err(FspError::Unsupported);
    }
    let shoff = rd32(elf, 32)? as usize;
    let shentsize = (rd32(elf, 44)? >> 16) as usize;
    let shnum = (rd32(elf, 48)? & 0xffff) as usize;
    let shstrndx = (rd32(elf, 48)? >> 16) as usize;
    if shentsize < 40 || shstrndx >= shnum {
        return Err(FspError::BadLayout);
    }
    let header = |i: usize| -> Result<&[u8], FspError> {
        let start = shoff
            .checked_add(i * shentsize)
            .ok_or(FspError::Truncated)?;
        let end = start.checked_add(40).ok_or(FspError::Truncated)?;
        elf.get(start..end).ok_or(FspError::Truncated)
    };
    let body = |h: &[u8]| -> Result<&[u8], FspError> {
        let off = rd32(h, 16)? as usize;
        let len = rd32(h, 20)? as usize;
        let end = off.checked_add(len).ok_or(FspError::Truncated)?;
        elf.get(off..end).ok_or(FspError::Truncated)
    };
    let strings = body(header(shstrndx)?)?;
    let find = |want: &[u8]| -> Result<&[u8], FspError> {
        for i in 1..shnum {
            let h = header(i)?;
            if name_is(strings, rd32(h, 0)? as usize, want) {
                return body(h);
            }
        }
        Err(FspError::BadLayout)
    };
    let fmc = Fmc {
        image: find(b"image")?,
        hash: find(b"hash")?,
        public_key: find(b"publickey")?,
        signature: find(b"signature")?,
    };
    if fmc.image.is_empty()
        || fmc.hash.len() != HASH_BYTES
        || fmc.public_key.len() != key_bytes
        || fmc.signature.len() != sig_bytes
    {
        return Err(FspError::BadLayout);
    }
    Ok(fmc)
}

/// Parses a `GB20x` (`ECDSA-P384`) ELF32 FMC image into `(image, hash, public_key, signature)`.
pub fn parse_fmc(elf: &[u8]) -> Result<Fmc<'_>, FspError> {
    parse_fmc_for_profile(elf, CotProfile::FspEcdsaP384)
}

/// Writes a 12-byte single-packet FSP NVDM command with a 1-byte payload (`621.01` `0x140bb5bc0` / `0x140bb6130`).
pub fn write_nvdm_byte_packet(
    out: &mut [u8],
    nvdm_type: u8,
    payload: u8,
) -> Result<usize, FspError> {
    if out.len() < 12 {
        return Err(FspError::Truncated);
    }
    let pkt = &mut out[..12];
    crate::le::idx::zero(pkt);
    pkt[0..4].copy_from_slice(&MCTP_SINGLE_PACKET.to_le_bytes());
    pkt[4..8].copy_from_slice(&mctp_create_nvdm_header(nvdm_type).to_le_bytes());
    pkt[8] = payload;
    Ok(12)
}

/// Programs `NV_PBUS_SW_SCRATCH(61..63)` with the 1 MiB FRTS sysmem buffer (`621.01` `0x140bb6040`).
pub fn program_frts_sysmem_scratch(io: &mut impl MmioAccess, frts_sysmem_pa: u64, size_bytes: u32) {
    let size_pages_valid = ((size_bytes >> 12) & 0xffff) | (1 << 16);
    io.write32(NV_PBUS_SW_SCRATCH_FRTS_SYSMEM_LO, frts_sysmem_pa as u32);
    io.write32(
        NV_PBUS_SW_SCRATCH_FRTS_SYSMEM_HI,
        (frts_sysmem_pa >> 32) as u32,
    );
    io.write32(NV_PBUS_SW_SCRATCH_FRTS_SYSMEM_SIZE, size_pages_valid);
}

/// Writes the 868-byte single-packet `NVDM_TYPE_COT` Chain-of-Trust message for `profile`.
///
/// - On [`CotProfile::FspEcdsaP384`] (`GB202..GB207`), populates optional FRTS sysmem/vidmem
///   descriptors and copies the 97-byte ECDSA-P384 key and 96-byte signature.
/// - On [`CotProfile::Sec2Rsa3k`] (`GB20B`/`GB20C`, `ksec2PrepareBootCommands_GB20B`), leaves
///   both `frtsSysmem` and `frtsVidmem` zeroed and copies the 384-byte RSA-3K key and signature.
pub fn write_cot_packet_for_profile(
    out: &mut [u8],
    profile: CotProfile,
    fmc: &Fmc<'_>,
    fmc_dma: u64,
    args_dma: u64,
    frts_from_fb_end: u64,
    frts_sysmem_pa: u64,
) -> Result<(), FspError> {
    let (key_bytes, sig_bytes) = profile.key_sig_sizes();
    if fmc.hash.len() != HASH_BYTES
        || fmc.public_key.len() != key_bytes
        || fmc.signature.len() != sig_bytes
    {
        return Err(FspError::BadLayout);
    }
    if out.len() < COT_PACKET_BYTES {
        return Err(FspError::Truncated);
    }
    let mctp_hdr = match profile {
        CotProfile::FspEcdsaP384 => MCTP_SINGLE_PACKET,
        CotProfile::Sec2Rsa3k => MCTP_SOM_EOM,
    };
    let pkt = &mut out[..COT_PACKET_BYTES];
    crate::le::idx::zero(pkt);
    pkt[0..4].copy_from_slice(&mctp_hdr.to_le_bytes());
    pkt[4..8].copy_from_slice(&mctp_create_nvdm_header(NVDM_TYPE_COT).to_le_bytes());

    let p = &mut pkt[8..COT_PACKET_BYTES];
    p[0..4].copy_from_slice(&(COT_VERSION | ((COT_BYTES as u32) << 16)).to_le_bytes());
    p[4..12].copy_from_slice(&fmc_dma.to_le_bytes());
    // GB202 (`621.01` `0x140bb452b..0x140bb4619` `kfspCreateAndPopulateCotPayload_GB202`):
    // - `+0x0c` (`u64`): `frtsSysmemOffset`
    // - `+0x14` (`u32`): `frtsSysmemSize` (`0x10_0000` when `frtsSysmemOffset != 0`)
    // - `+0x18` (`u64`): `frtsVidmemOffset` (distance from FB end, 128 KiB aligned)
    // - `+0x20` (`u32`): `frtsVidmemSize` (`0x10_0000` = 1 MiB)
    // GB20B/GB20C (`ksec2PrepareBootCommands_GB20B`): both FRTS descriptors remain zero.
    if profile == CotProfile::FspEcdsaP384 {
        if frts_sysmem_pa != 0 {
            p[12..20].copy_from_slice(&frts_sysmem_pa.to_le_bytes());
            p[20..24].copy_from_slice(&FRTS_BYTES.to_le_bytes());
        }
        if frts_from_fb_end != 0 {
            p[24..32].copy_from_slice(&frts_from_fb_end.to_le_bytes());
            p[32..36].copy_from_slice(&FRTS_BYTES.to_le_bytes());
        }
    }
    p[36..36 + HASH_BYTES].copy_from_slice(fmc.hash);
    p[84..84 + key_bytes].copy_from_slice(fmc.public_key);
    p[468..468 + sig_bytes].copy_from_slice(fmc.signature);
    p[852..860].copy_from_slice(&args_dma.to_le_bytes());
    Ok(())
}

/// Writes the 868-byte single-packet `NVDM_TYPE_COT` Chain-of-Trust message for GB20x FSP.
pub fn write_cot_packet(
    out: &mut [u8],
    fmc: &Fmc<'_>,
    fmc_dma: u64,
    args_dma: u64,
    frts_from_fb_end: u64,
) -> Result<(), FspError> {
    write_cot_packet_for_profile(
        out,
        CotProfile::FspEcdsaP384,
        fmc,
        fmc_dma,
        args_dma,
        frts_from_fb_end,
        0,
    )
}

/// Writes the 868-byte `NVDM_TYPE_COT` message with optional FRTS sysmem buffer (`621.01` `0x140bb452b`).
pub fn write_cot_packet_with_frts_sysmem(
    out: &mut [u8],
    fmc: &Fmc<'_>,
    fmc_dma: u64,
    args_dma: u64,
    frts_from_fb_end: u64,
    frts_sysmem_pa: u64,
) -> Result<(), FspError> {
    write_cot_packet_for_profile(
        out,
        CotProfile::FspEcdsaP384,
        fmc,
        fmc_dma,
        args_dma,
        frts_from_fb_end,
        frts_sysmem_pa,
    )
}

/// Converts a normal-boot FSP Chain-of-Trust packet into a suspend/resume packet by zeroing
/// both `frtsSysmemOffset/Size` (`+0x0c..+0x18`) and `frtsVidmemOffset/Size` (`+0x18..+0x24`):
/// FRTS is preserved in the GSP-RM save area, so FSP must not recreate it (`kgspBootstrap_GH100`).
pub fn cot_packet_for_resume(packet: &mut [u8]) -> Result<(), FspError> {
    let payload = packet
        .get_mut(8..COT_PACKET_BYTES)
        .ok_or(FspError::Truncated)?;
    crate::le::idx::zero(&mut payload[12..36]);
    Ok(())
}

/// Writes the 88-byte R580 `GSP_FMC_BOOT_PARAMS` structure.
pub fn write_fmc_args(out: &mut [u8], wpr_meta_dma: u64, libos_dma: u64) -> Result<(), FspError> {
    if out.len() < FMC_ARGS_BYTES {
        return Err(FspError::Truncated);
    }
    let dst = &mut out[..FMC_ARGS_BYTES];
    crate::le::idx::zero(dst);
    dst[8..12].copy_from_slice(&DMA_TARGET_COHERENT_SYSTEM.to_le_bytes());
    dst[12..16].copy_from_slice(&256u32.to_le_bytes());
    dst[16..24].copy_from_slice(&wpr_meta_dma.to_le_bytes());
    dst[36..40].copy_from_slice(&1u32.to_le_bytes());
    dst[40..44].copy_from_slice(&DMA_TARGET_COHERENT_SYSTEM.to_le_bytes());
    dst[48..56].copy_from_slice(&libos_dma.to_le_bytes());
    Ok(())
}

/// Ordinary A00/A88 boot with no optional FMC providers. Use the
/// policy writer directly to preserve its distinct early and late errors.
pub fn write_fmc_args_r620(
    out: &mut [u8],
    wpr_meta_dma: u64,
    libos_dma: u64,
) -> Result<(), FspError> {
    use crate::gpu::gsp_boot::arguments::{FmcDescriptors, FmcPolicy};
    FmcPolicy::default()
        .write(
            true,
            Some(out),
            FmcDescriptors::ordinary(wpr_meta_dma, libos_dma),
            core::convert::identity,
            None::<fn() -> u64>,
        )
        .map_err(|status| match status {
            NvStatus::INVALID_ARGUMENT => FspError::Truncated,
            NvStatus::NOT_SUPPORTED => FspError::Unsupported,
            _ => FspError::BadLayout,
        })
}

pub fn program_sysmem_flush(io: &mut impl MmioAccess, dma: u64) {
    io.write32(FBHUB0_FLUSH_SYSMEM_HI, ((dma >> 32) as u32) & 0x000f_ffff);
    io.write32(FBHUB0_FLUSH_SYSMEM_LO, dma as u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FspReply {
    pub task_id: u32,
    pub command: u32,
    pub error: u32,
}

impl CotChannel {
    fn read32_checked(io: &impl MmioAccess, offset: u32) -> Result<u32, NvStatus> {
        let v = io.read32(offset);
        if is_pri_fault_word(v) {
            return Err(INVALID_STATE);
        }
        Ok(v)
    }

    /// Checks whether the COT peer (FSP on `GB20x`, FWSEC/SEC2 on `GB20B`/`GB20C`) finished secure boot.
    pub fn boot_complete(&self, io: &impl MmioAccess) -> Result<bool, NvStatus> {
        Ok(Self::read32_checked(io, self.boot_complete_reg)? == self.boot_complete_val)
    }

    /// Checks whether both EMEM queues are empty and the GPU still responds.
    pub fn can_send(&self, io: &impl MmioAccess) -> Result<bool, NvStatus> {
        let head = Self::read32_checked(io, self.queue_head)?;
        let tail = Self::read32_checked(io, self.queue_tail)?;
        let msg_head = Self::read32_checked(io, self.msgq_head)?;
        let msg_tail = Self::read32_checked(io, self.msgq_tail)?;
        Ok(head == tail && msg_head == msg_tail)
    }

    /// Writes one packet into channel 0 EMEM and rings `QUEUE_TAIL` strictly before `QUEUE_HEAD`.
    pub fn send(&self, io: &mut impl MmioAccess, packet: &[u8]) -> Result<(), NvStatus> {
        if packet.is_empty() || packet.len() > FSP_CHANNEL_BYTES || !packet.len().is_multiple_of(4)
        {
            return Err(NvStatus::INVALID_ARGUMENT);
        }
        io.write32(self.ememc, EMEMC_AINCW);
        for w in packet.as_chunks::<4>().0 {
            io.write32(self.ememd, u32::from_le_bytes(*w));
        }
        // TAIL is the last word written; HEAD goes last because it interrupts the peer.
        io.write32(self.queue_tail, packet.len() as u32 - 4);
        io.write32(self.queue_head, 0);
        Ok(())
    }

    /// Takes the reply out of channel 0's message queue. Returns `None` while empty.
    /// The caller must serialize receives. A refill with identical cursors and
    /// identical response words cannot be distinguished from the original reply.
    pub fn take_reply(&self, io: &mut impl MmioAccess) -> Result<Option<FspReply>, NvStatus> {
        let head = Self::read32_checked(io, self.msgq_head)?;
        let tail = Self::read32_checked(io, self.msgq_tail)?;
        if head == tail {
            return Ok(None);
        }
        let bytes = tail.wrapping_sub(head).wrapping_add(4) as usize;
        let mut w = [0u32; 5];
        if (20..=FSP_CHANNEL_BYTES).contains(&bytes) {
            io.write32(self.ememc, EMEMC_AINCR);
            // Keep raw reads: EMEM carries binary NVDM/MCTP reply words that may equal any u32.
            for v in &mut w {
                *v = io.read32(self.ememd);
            }
        }
        // Recheck the snapshot before acknowledging. A reset or a refill can
        // change the reply while we read EMEM, even with the same queue offsets.
        // NV_ERR_INVALID_STATE leaves the replacement available to the caller.
        if Self::read32_checked(io, self.msgq_head)? != head
            || Self::read32_checked(io, self.msgq_tail)? != tail
        {
            return Err(INVALID_STATE);
        }
        if (20..=FSP_CHANNEL_BYTES).contains(&bytes) {
            io.write32(self.ememc, EMEMC_AINCR);
            for expected in w {
                if io.read32(self.ememd) != expected {
                    return Err(INVALID_STATE);
                }
            }
            // A refill can move either cursor during the second EMEM
            // pass even when all five response words are unchanged.
            if Self::read32_checked(io, self.msgq_head)? != head
                || Self::read32_checked(io, self.msgq_tail)? != tail
            {
                return Err(INVALID_STATE);
            }
        }
        // TAIL = HEAD: the packet was received (TAIL strictly before HEAD).
        io.write32(self.msgq_tail, head);
        io.write32(self.msgq_head, head);
        if (w[0] & MCTP_SOM_EOM) != MCTP_SOM_EOM
            || w[1] != mctp_create_nvdm_header(NVDM_TYPE_FSP_RESPONSE)
        {
            return Err(NvStatus::INVALID_DATA);
        }
        Ok(Some(FspReply {
            task_id: w[2],
            command: w[3],
            error: w[4],
        }))
    }
}

pub fn boot_complete(io: &impl MmioAccess) -> Result<bool, NvStatus> {
    FSP_CHANNEL.boot_complete(io)
}

pub fn can_send(io: &impl MmioAccess) -> Result<bool, NvStatus> {
    FSP_CHANNEL.can_send(io)
}

pub fn send(io: &mut impl MmioAccess, packet: &[u8]) -> Result<(), NvStatus> {
    FSP_CHANNEL.send(io, packet)
}

pub fn take_reply(io: &mut impl MmioAccess) -> Result<Option<FspReply>, NvStatus> {
    FSP_CHANNEL.take_reply(io)
}

/// `_kfspIsGspTargetMaskReleased`: the GSP's registers answer the CPU again (`0xbadf41xx` or 0
/// while they are the FSP's alone). Other PRI errors and PCIe bus loss (`0xffff_ffff`) fail
/// closed with `INVALID_STATE`.
pub fn gsp_released(io: &impl MmioAccess) -> Result<bool, NvStatus> {
    let v = io.read32(NV_PGSP_FALCON_HWCFG2);
    if v == 0 || (v & 0xffff_ff00) == 0xbadf_4100 {
        return Ok(false);
    }
    if is_pri_fault_word(v) {
        return Err(INVALID_STATE);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::cell::Cell;
    use std::collections::BTreeMap;
    use std::vec;
    use std::vec::Vec;

    fn fmc_elf(sections: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut shstrtab = vec![0u8];
        let mut name_offs = Vec::new();
        for (name, _) in sections {
            name_offs.push(shstrtab.len() as u32);
            shstrtab.extend_from_slice(name.as_bytes());
            shstrtab.push(0);
        }
        let shstr_name_off = shstrtab.len() as u32;
        shstrtab.extend_from_slice(b".shstrtab\0");

        let mut blob = vec![0u8; 52];
        blob[0..4].copy_from_slice(&0x464c_457fu32.to_le_bytes());
        blob[4..8].copy_from_slice(&0x0001_0101u32.to_le_bytes());

        let mut data_ranges = Vec::new();
        for (_, data) in sections {
            let off = blob.len() as u32;
            blob.extend_from_slice(data);
            data_ranges.push((off, data.len() as u32));
        }
        let shstr_off = blob.len() as u32;
        blob.extend_from_slice(&shstrtab);

        let shoff = blob.len() as u32;
        let shnum = (sections.len() + 2) as u16;
        let shstrndx = (sections.len() + 1) as u16;
        blob[32..36].copy_from_slice(&shoff.to_le_bytes());
        blob[46..48].copy_from_slice(&40u16.to_le_bytes());
        blob[48..50].copy_from_slice(&shnum.to_le_bytes());
        blob[50..52].copy_from_slice(&shstrndx.to_le_bytes());

        let mut push_sh = |name: u32, off: u32, len: u32| {
            let mut h = [0u8; 40];
            h[0..4].copy_from_slice(&name.to_le_bytes());
            h[16..20].copy_from_slice(&off.to_le_bytes());
            h[20..24].copy_from_slice(&len.to_le_bytes());
            blob.extend_from_slice(&h);
        };
        push_sh(0, 0, 0);
        for (i, (off, len)) in data_ranges.iter().enumerate() {
            push_sh(name_offs[i], *off, *len);
        }
        push_sh(shstr_name_off, shstr_off, shstrtab.len() as u32);
        blob
    }

    struct MockChannel {
        ch: CotChannel,
        regs: BTreeMap<u32, u32>,
        emem: Vec<u32>,
        emem_idx: Cell<usize>,
        order: Vec<u32>,
    }

    impl MockChannel {
        fn new(ch: CotChannel) -> Self {
            let mut regs = BTreeMap::new();
            regs.insert(ch.boot_complete_reg, 0);
            regs.insert(ch.queue_head, 0);
            regs.insert(ch.queue_tail, 0);
            regs.insert(ch.msgq_head, 0);
            regs.insert(ch.msgq_tail, 0);
            Self {
                ch,
                regs,
                emem: Vec::new(),
                emem_idx: Cell::new(0),
                order: Vec::new(),
            }
        }
    }

    impl MmioAccess for MockChannel {
        fn read32(&self, offset: u32) -> u32 {
            if offset == self.ch.ememd {
                let idx = self.emem_idx.get();
                self.emem_idx.set(idx + 1);
                return self.emem.get(idx).copied().unwrap_or(0);
            }
            self.regs.get(&offset).copied().unwrap_or(0)
        }

        fn write32(&mut self, offset: u32, value: u32) {
            self.order.push(offset);
            if offset == self.ch.ememc {
                self.emem_idx.set(0);
                if (value & EMEMC_AINCW) != 0 {
                    self.emem.clear();
                }
            } else if offset == self.ch.ememd {
                self.emem.push(value);
            } else {
                self.regs.insert(offset, value);
            }
        }
    }

    #[test]
    fn builds_gb202_cot_packet_and_fmc_args() {
        assert!(boots_through_fsp(ArchFamily::Blackwell2));
        assert!(!boots_through_fsp(ArchFamily::Volta));
        assert_eq!(frts_offset_from_fb_end(0), 0x22_0000);
        assert_eq!(frts_offset_from_fb_end(0x40_0000), 0x80_0000);

        let fmc = Fmc {
            image: &[0x90; 16],
            hash: &[0x11; HASH_BYTES],
            public_key: &[0x22; PUBLIC_KEY_BYTES],
            signature: &[0x33; SIGNATURE_BYTES],
        };
        let mut pkt = [0u8; COT_PACKET_BYTES];
        write_cot_packet(&mut pkt, &fmc, 0x1_0000_0000, 0x2_0000_0000, 0x22_0000).unwrap();
        assert_eq!(
            u32::from_le_bytes(pkt[0..4].try_into().unwrap()),
            MCTP_SINGLE_PACKET
        );
        assert_eq!(
            u32::from_le_bytes(pkt[4..8].try_into().unwrap()),
            mctp_create_nvdm_header(NVDM_TYPE_COT)
        );
        assert_eq!(
            u64::from_le_bytes(pkt[8 + 852..8 + 860].try_into().unwrap()),
            0x2_0000_0000
        );

        let mut resume_pkt = [0u8; COT_PACKET_BYTES];
        write_cot_packet_with_frts_sysmem(
            &mut resume_pkt,
            &fmc,
            0x1_0000_0000,
            0x2_0000_0000,
            0x22_0000,
            0x5_0000_0000,
        )
        .unwrap();
        let normal_pkt = resume_pkt;
        cot_packet_for_resume(&mut resume_pkt).unwrap();
        assert!(resume_pkt[8 + 12..8 + 36].iter().all(|&b| b == 0));
        assert_eq!(resume_pkt[..8 + 12], normal_pkt[..8 + 12]);
        assert_eq!(resume_pkt[8 + 36..], normal_pkt[8 + 36..]);
        assert_eq!(
            cot_packet_for_resume(&mut resume_pkt[..COT_PACKET_BYTES - 1]),
            Err(FspError::Truncated)
        );

        let mut args = [0u8; FMC_ARGS_BYTES];
        write_fmc_args(&mut args, 0x3_0000_0000, 0x4_0000_0000).unwrap();
        assert_eq!(u32::from_le_bytes(args[12..16].try_into().unwrap()), 256);
        assert_eq!(
            u64::from_le_bytes(args[16..24].try_into().unwrap()),
            0x3_0000_0000
        );
        assert_eq!(
            u64::from_le_bytes(args[48..56].try_into().unwrap()),
            0x4_0000_0000
        );

        let mut args620 = [0u8; FMC_ARGS_R620_BYTES];
        write_fmc_args_r620(&mut args620, 0x3_0000_0000, 0x4_0000_0000).unwrap();
        assert_eq!(
            u32::from_le_bytes(args620[0x00..0x04].try_into().unwrap()),
            FMC_ARGS_R620_MAGIC
        );
        assert_eq!(
            u16::from_le_bytes(args620[0x04..0x06].try_into().unwrap()),
            256
        );
        assert_eq!(
            u64::from_le_bytes(args620[0x48..0x50].try_into().unwrap()),
            0x3_0000_0000
        );
        assert_eq!(args620[0x5c], 1);
        assert_eq!(
            u64::from_le_bytes(args620[0x88..0x90].try_into().unwrap()),
            0x4_0000_0000
        );
    }

    #[test]
    fn gb20b_sec2_cotv2_rsa3k_fmc_parse_and_packet_layout() {
        let gb202_elf = fmc_elf(&[
            ("hash", vec![0xaa; HASH_BYTES]),
            ("signature", vec![0xbb; SIGNATURE_BYTES]),
            ("publickey", vec![0xcc; PUBLIC_KEY_BYTES]),
            ("image", vec![0xdd; 4096]),
        ]);
        let gb20b_elf = fmc_elf(&[
            ("hash", vec![0x11; HASH_BYTES]),
            ("signature", vec![0x22; RSA3K_SIGNATURE_BYTES]),
            ("publickey", vec![0x33; RSA3K_PUBLIC_KEY_BYTES]),
            ("image", vec![0x44; 4096]),
        ]);

        let fmc = parse_fmc_for_profile(&gb20b_elf, CotProfile::Sec2Rsa3k).unwrap();
        assert_eq!(
            (fmc.public_key.len(), fmc.signature.len()),
            (RSA3K_PUBLIC_KEY_BYTES, RSA3K_SIGNATURE_BYTES)
        );
        // Cross-profile key/signature sizes must be rejected.
        assert_eq!(
            parse_fmc_for_profile(&gb202_elf, CotProfile::Sec2Rsa3k),
            Err(FspError::BadLayout)
        );
        assert_eq!(
            parse_fmc_for_profile(&gb20b_elf, CotProfile::FspEcdsaP384),
            Err(FspError::BadLayout)
        );

        let mut pkt = [0xffu8; COT_PACKET_BYTES];
        write_cot_packet_for_profile(
            &mut pkt,
            CotProfile::Sec2Rsa3k,
            &fmc,
            0x2_0000_1000,
            0x2_0000_2000,
            0x1c0_0000,
            0x3_0000_0000,
        )
        .unwrap();
        assert_eq!(
            u32::from_le_bytes(pkt[0..4].try_into().unwrap()),
            MCTP_SOM_EOM
        );
        assert_eq!(
            u32::from_le_bytes(pkt[4..8].try_into().unwrap()),
            mctp_create_nvdm_header(NVDM_TYPE_COT)
        );
        assert_eq!(
            u32::from_le_bytes(pkt[8..12].try_into().unwrap()),
            COT_VERSION | ((COT_BYTES as u32) << 16)
        );
        assert_eq!(
            u64::from_le_bytes(pkt[8 + 4..8 + 12].try_into().unwrap()),
            0x2_0000_1000
        );
        // GB20B/GB20C zeros both frtsSysmem and frtsVidmem fields (`ksec2PrepareBootCommands_GB20B`).
        assert_eq!(
            u64::from_le_bytes(pkt[8 + 12..8 + 20].try_into().unwrap()),
            0
        );
        assert_eq!(
            u32::from_le_bytes(pkt[8 + 20..8 + 24].try_into().unwrap()),
            0
        );
        assert_eq!(
            u64::from_le_bytes(pkt[8 + 24..8 + 32].try_into().unwrap()),
            0
        );
        assert_eq!(
            u32::from_le_bytes(pkt[8 + 32..8 + 36].try_into().unwrap()),
            0
        );
        assert!(pkt[8 + 36..8 + 84].iter().all(|&b| b == 0x11));
        assert!(pkt[8 + 84..8 + 468].iter().all(|&b| b == 0x33));
        assert!(pkt[8 + 468..8 + 852].iter().all(|&b| b == 0x22));
        assert_eq!(
            u64::from_le_bytes(pkt[8 + 852..8 + 860].try_into().unwrap()),
            0x2_0000_2000
        );
    }

    #[test]
    fn cot_does_not_acknowledge_a_replaced_reply() {
        struct Refill {
            io: MockChannel,
            changed: u32,
            reads: Cell<usize>,
        }
        impl MmioAccess for Refill {
            fn read32(&self, offset: u32) -> u32 {
                let value = self.io.read32(offset);
                if offset == self.changed {
                    let n = self.reads.get();
                    self.reads.set(n + 1);
                    // Change only the last response word on the second EMEM pass.
                    if n == if offset == self.io.ch.ememd { 9 } else { 1 } {
                        return value ^ 4;
                    }
                }
                value
            }

            fn write32(&mut self, offset: u32, value: u32) {
                self.io.write32(offset, value);
            }
        }

        for ch in [FSP_CHANNEL, SEC2_GB20B_CHANNEL] {
            for changed in [ch.msgq_head, ch.msgq_tail, ch.ememd] {
                let mut io = MockChannel::new(ch);
                io.regs.insert(ch.msgq_tail, 16);
                io.emem = vec![
                    MCTP_SOM_EOM,
                    mctp_create_nvdm_header(NVDM_TYPE_FSP_RESPONSE),
                    1,
                    0x14,
                    0,
                ];
                let mut refill = Refill {
                    io,
                    changed,
                    reads: Cell::new(0),
                };
                assert_eq!(ch.take_reply(&mut refill), Err(NvStatus(0x40)));
                assert!(!refill.io.order.contains(&ch.msgq_tail));
                assert!(!refill.io.order.contains(&ch.msgq_head));
                assert_eq!(
                    ch.take_reply(&mut refill.io),
                    Ok(Some(FspReply {
                        task_id: 1,
                        command: 0x14,
                        error: 0
                    }))
                );
                assert_eq!(ch.take_reply(&mut refill.io), Ok(None));
            }
        }
    }

    #[test]
    fn cot_keeps_a_reply_replaced_during_the_second_emem_pass() {
        use core::cell::RefCell;

        struct Refill {
            io: RefCell<MockChannel>,
            cursor: u32,
            words: Cell<usize>,
        }

        impl MmioAccess for Refill {
            fn read32(&self, offset: u32) -> u32 {
                let mut io = self.io.borrow_mut();
                let value = io.read32(offset);
                if offset == io.ch.ememd {
                    self.words.set(self.words.get() + 1);
                    // Replace the reply as the last word of the second pass
                    // is returned. All five response words stay identical.
                    if self.words.get() == 10 {
                        *io.regs.get_mut(&self.cursor).unwrap() += 4;
                    }
                }
                value
            }

            fn write32(&mut self, offset: u32, value: u32) {
                self.io.get_mut().write32(offset, value);
            }
        }

        for ch in [FSP_CHANNEL, SEC2_GB20B_CHANNEL] {
            for cursor in [ch.msgq_head, ch.msgq_tail] {
                let mut io = MockChannel::new(ch);
                // Leave room for either cursor to advance by one word.
                io.regs.insert(ch.msgq_tail, 20);
                io.emem = vec![
                    MCTP_SOM_EOM,
                    mctp_create_nvdm_header(NVDM_TYPE_FSP_RESPONSE),
                    1,
                    0x14,
                    0,
                ];
                let mut refill = Refill {
                    io: RefCell::new(io),
                    cursor,
                    words: Cell::new(0),
                };
                assert_eq!(ch.take_reply(&mut refill), Err(NvStatus(0x40)));
                assert_eq!(refill.words.get(), 10);
                let mut io = refill.io.into_inner();
                assert!(!io.order.contains(&ch.msgq_tail));
                assert!(!io.order.contains(&ch.msgq_head));
                assert_eq!(
                    ch.take_reply(&mut io),
                    Ok(Some(FspReply {
                        task_id: 1,
                        command: 0x14,
                        error: 0
                    }))
                );
                assert_eq!(ch.take_reply(&mut io), Ok(None));
            }
        }
    }

    #[test]
    fn gb20b_sec2_channel_handshake_boundaries_and_wraparound() {
        let ch = SEC2_GB20B_CHANNEL;
        let mut io = MockChannel::new(ch);

        assert_eq!(ch.boot_complete(&io), Ok(false));
        io.regs.insert(PMC_SCRATCH_RESET_PLUS_2, 0xfe);
        assert_eq!(ch.boot_complete(&io), Ok(false));
        io.regs.insert(PMC_SCRATCH_RESET_PLUS_2, FSP_BOOT_SUCCESS);
        assert_eq!(ch.boot_complete(&io), Ok(true));

        assert_eq!(ch.can_send(&io), Ok(true));
        let packet: Vec<u8> = (0..COT_PACKET_BYTES as u32).map(|b| b as u8).collect();
        ch.send(&mut io, &packet).unwrap();
        assert_eq!(io.regs[&SEC2_QUEUE_TAIL], COT_PACKET_BYTES as u32 - 4);
        assert_eq!(io.regs[&SEC2_QUEUE_HEAD], 0);
        assert_eq!(
            io.order[io.order.len() - 2..],
            [SEC2_QUEUE_TAIL, SEC2_QUEUE_HEAD]
        );
        assert_eq!(ch.can_send(&io), Ok(false));

        // Nonzero msgq_head with u32 wraparound: head=0xffff_fff8, tail=0x8 => 20 bytes.
        io.emem = vec![
            MCTP_SOM_EOM,
            mctp_create_nvdm_header(NVDM_TYPE_FSP_RESPONSE),
            1,
            0x14,
            0,
        ];
        io.regs.insert(SEC2_MSGQ_HEAD, 0xffff_fff8);
        io.regs.insert(SEC2_MSGQ_TAIL, 0x0000_0008);
        io.order.clear();
        assert_eq!(
            ch.take_reply(&mut io),
            Ok(Some(FspReply {
                task_id: 1,
                command: 0x14,
                error: 0,
            }))
        );
        assert_eq!(
            io.order[io.order.len() - 2..],
            [SEC2_MSGQ_TAIL, SEC2_MSGQ_HEAD]
        );
        assert_eq!(io.regs[&SEC2_MSGQ_TAIL], 0xffff_fff8);
        assert_eq!(io.regs[&SEC2_MSGQ_HEAD], 0xffff_fff8);

        // Boundary lengths: 16 bytes rejected, 20 and 1024 accepted, 1028 rejected.
        for (len_bytes, expect_ok) in [(16u32, false), (20, true), (1024, true), (1028, false)] {
            io.emem = vec![
                MCTP_SOM_EOM,
                mctp_create_nvdm_header(NVDM_TYPE_FSP_RESPONSE),
                2,
                0x14,
                0x77,
            ];
            io.regs.insert(SEC2_MSGQ_HEAD, 0x100);
            io.regs.insert(SEC2_MSGQ_TAIL, 0x100 + len_bytes - 4);
            let r = ch.take_reply(&mut io);
            if expect_ok {
                assert_eq!(
                    r,
                    Ok(Some(FspReply {
                        task_id: 2,
                        command: 0x14,
                        error: 0x77,
                    }))
                );
            } else {
                assert_eq!(r, Err(NvStatus::INVALID_DATA));
            }
            assert_eq!(ch.take_reply(&mut io), Ok(None));
        }

        // Bad MCTP single-packet header (w[0] missing SOM|EOM) is rejected and drained.
        io.emem = vec![
            0x4000_0000,
            mctp_create_nvdm_header(NVDM_TYPE_FSP_RESPONSE),
            1,
            0x14,
            0,
        ];
        io.regs.insert(SEC2_MSGQ_HEAD, 0);
        io.regs.insert(SEC2_MSGQ_TAIL, 16);
        assert_eq!(ch.take_reply(&mut io), Err(NvStatus::INVALID_DATA));
        assert_eq!(ch.take_reply(&mut io), Ok(None));
    }

    #[test]
    fn gb20b_and_gb20c_boot_ids_route_to_sec2_while_gb202_stays_fsp() {
        for (boot0, boot42) in [(0x1bb0_00a1u32, 0x1bba_1000u32), (0x1bc0_00a1, 0x1bc0_00a1)] {
            let boot = BootId::decode(boot0, boot42);
            assert!(boots_through_cot(&boot));
            assert!(boots_through_sec2_cot(&boot));
            assert_eq!(cot_channel_for_boot_id(&boot), Some(SEC2_GB20B_CHANNEL));
            assert_eq!(CotProfile::for_boot_id(&boot), Some(CotProfile::Sec2Rsa3k));
        }

        let gb202 = BootId::decode(0x1b20_00a1, 0x1b20_00a1);
        assert!(boots_through_cot(&gb202));
        assert!(!boots_through_sec2_cot(&gb202));
        assert_eq!(cot_channel_for_boot_id(&gb202), Some(FSP_CHANNEL));
        assert_eq!(
            CotProfile::for_boot_id(&gb202),
            Some(CotProfile::FspEcdsaP384)
        );

        let ad102 = BootId::decode(0x1920_00a1, 0x1920_00a1);
        assert!(!boots_through_cot(&ad102));
        assert_eq!(cot_channel_for_boot_id(&ad102), None);
    }

    #[test]
    fn cot_channel_and_gsp_released_fail_closed_on_pri_fault_and_bus_loss() {
        for bad in [u32::MAX, 0xbad0_0000, 0xbadf_5040] {
            let mut io = MockChannel::new(FSP_CHANNEL);
            io.regs.insert(THERM_FSP_BOOT_COMPLETE, bad);
            assert_eq!(boot_complete(&io), Err(INVALID_STATE));

            // Even when all 4 cursors match the same PRI error word, can_send must fail closed.
            for reg in [FSP_QUEUE_HEAD, FSP_QUEUE_TAIL, FSP_MSGQ_HEAD, FSP_MSGQ_TAIL] {
                io.regs.insert(reg, bad);
            }
            assert_eq!(can_send(&io), Err(INVALID_STATE));

            // take_reply must fail closed on PRI fault cursors without acknowledging.
            io.order.clear();
            assert_eq!(take_reply(&mut io), Err(INVALID_STATE));
            assert!(io.order.is_empty());

            // gsp_released fails closed on non-target-mask PRI faults and bus loss.
            io.regs.insert(NV_PGSP_FALCON_HWCFG2, bad);
            assert_eq!(gsp_released(&io), Err(INVALID_STATE));
        }

        // Target-mask hold (0xbadf_41xx) and zero remain Ok(false); valid HWCFG2 returns Ok(true).
        let mut io = MockChannel::new(FSP_CHANNEL);
        io.regs.insert(NV_PGSP_FALCON_HWCFG2, 0);
        assert_eq!(gsp_released(&io), Ok(false));
        io.regs.insert(NV_PGSP_FALCON_HWCFG2, 0xbadf_4100);
        assert_eq!(gsp_released(&io), Ok(false));
        io.regs.insert(NV_PGSP_FALCON_HWCFG2, 0xbadf_41fe);
        assert_eq!(gsp_released(&io), Ok(false));
        io.regs.insert(NV_PGSP_FALCON_HWCFG2, 0x2000_0001);
        assert_eq!(gsp_released(&io), Ok(true));
    }
}
