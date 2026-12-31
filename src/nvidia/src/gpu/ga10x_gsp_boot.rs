//! Clean-room Turing/Ampere/Ada/Hopper/Blackwell GSP-RM boot codecs:
//! VBIOS FWSEC V2/V3 locator and parser, DMEM-mapper patcher, Booter heavy-secure image parser,
//! FB/WPR2 layout planner, Radix3 geometry, multi-generation PCI config mirror table,
//! `PACKED_REGISTRY_TABLE` boot encoders, and Booter Unload classifier.
//!
//! Pure `#![no_std]`, `#![forbid(unsafe_code)]`; every read of caller-supplied VBIOS or firmware
//! bytes is bounds-checked and returns [`Error`] on truncation, bad magic, or invalid layout.

use super::ga10x_gsp::{
    align_down, align_up, rd16, rd32, rd8, span, span_mut, uses_tu_falcons, wr32, wr64, Error,
    Result, GSP_PAGE, LOGON_RC, PCIE_RELAXED_ORDERING_REGISTRY, REGISTRY,
};
use crate::gpu::gr_golden::is_pri_error;
use crate::gpu::gsp_boot::{
    calculate_fw_heap_size, FwHeapSizeParams, GspFirmwareChipFamily, GspFwWprMeta,
};

// ---- VBIOS: locating FWSEC ----

/// FWSEC descriptor location in a VBIOS ROM read through the PROM window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VbiosFwsec {
    /// Size of PCI image 0; addresses at or past this offset live in the expansion image (type `0xe0`).
    pub image0_size: u32,
    /// Offset of the first type-`0xe0` image in the ROM, or `0` when absent.
    pub imaged_addr: u32,
    /// Raw ROM offset of FWSEC's `FALCON_UCODE_DESC_V2` or `FALCON_UCODE_DESC_V3`.
    pub desc: u32,
}

impl VbiosFwsec {
    /// Translates a BIT-table VBIOS address into a raw ROM offset.
    pub fn translate(&self, a: u32) -> u32 {
        if a >= self.image0_size && self.imaged_addr != 0 {
            (a - self.image0_size).saturating_add(self.imaged_addr)
        } else {
            a
        }
    }

    fn rd8(&self, rom: &[u8], a: u32) -> Result<u8> {
        rd8(rom, self.translate(a) as usize)
    }

    fn rd16(&self, rom: &[u8], a: u32) -> Result<u16> {
        Ok(u16::from(self.rd8(rom, a)?) | u16::from(self.rd8(rom, a.wrapping_add(1))?) << 8)
    }

    fn rd32(&self, rom: &[u8], a: u32) -> Result<u32> {
        Ok(u32::from(self.rd16(rom, a)?) | u32::from(self.rd16(rom, a.wrapping_add(2))?) << 16)
    }
}

const ROM_SIG: u16 = 0xaa55;
const NPDE: u32 = 0x4544_504e;
/// `FALCON_UCODE_ENTRY_APPID_FIRMWARE_SEC_LIC` (`0x05`) and `_FWSEC_PROD` (`0x85`).
const FALCON_APP_FWSEC: [u8; 2] = [0x05, 0x85];

/// Finds where the PCI ROM image starts in PROM.
///
/// Some boards (e.g. A100 PCIe) wrap the PROM in an `"NVGI"` header and place the first `0x55aa`
/// image at a subsequent 512-byte boundary; all other PROMs start at offset `0`.
pub fn pci_rom_offset(rd32_fn: impl Fn(usize) -> u32, len: usize) -> usize {
    if len < 4 || rd32_fn(0) != u32::from_le_bytes(*b"NVGI") {
        return 0;
    }
    (0x200..=len - 4)
        .step_by(0x200)
        .find(|&o| rd32_fn(o) & 0xffff == u32::from(ROM_SIG))
        .unwrap_or(0)
}

/// Walks PCI ROM images, locates the BIT table, its falcon-ucode table (`'p'` v2), and FWSEC.
pub fn find_fwsec(rom: &[u8]) -> Result<VbiosFwsec> {
    find_fwsec_inner(rom, None)
}

/// Like [`find_fwsec`], filtering BIT FWSEC entries to V2 (`want_v2 = true`, Turing/GA100) or
/// V3 (`want_v2 = false`, GA10x/AD10x+) so dual-descriptor VBIOS images pick the right format.
pub fn find_fwsec_for_arch(rom: &[u8], want_v2: bool) -> Result<VbiosFwsec> {
    find_fwsec_inner(rom, Some(want_v2))
}

/// Selects the FWSEC descriptor for `family`, returning `(vbios_fwsec, is_v2)`.
pub fn find_fwsec_for_family(
    rom: &[u8],
    family: GspFirmwareChipFamily,
) -> Result<(VbiosFwsec, bool)> {
    let v2 = uses_tu_falcons(family);
    find_fwsec_for_arch(rom, v2).map(|v| (v, v2))
}

fn find_fwsec_inner(rom: &[u8], want_v2: Option<bool>) -> Result<VbiosFwsec> {
    if rd16(rom, 0)? != ROM_SIG {
        return Err(Error::BadMagic);
    }
    let mut v = VbiosFwsec::default();
    let mut b = 0usize;
    for i in 0..16 {
        let Ok(sig) = rd16(rom, b) else { break };
        if sig != 0xaa55 && sig != 0xbb77 && sig != 0x4e56 {
            break;
        }
        let image = (|| -> Result<(u32, u8, bool)> {
            let p = b
                .checked_add(usize::from(rd16(
                    rom,
                    b.checked_add(0x18).ok_or(Error::Truncated)?,
                )?))
                .ok_or(Error::Truncated)?;
            let mut size =
                u32::from(rd16(rom, p.checked_add(0x10).ok_or(Error::Truncated)?)?) * 512;
            let kind = rd8(rom, p.checked_add(0x14).ok_or(Error::Truncated)?)?;
            let mut last = rd8(rom, p.checked_add(0x15).ok_or(Error::Truncated)?)? & 0x80 != 0;
            let n = p
                .checked_add(usize::from(rd16(
                    rom,
                    p.checked_add(0xa).ok_or(Error::Truncated)?,
                )?))
                .and_then(|val| val.checked_add(0xf))
                .ok_or(Error::Truncated)?
                & !0xf;
            if kind != 0x70 && rd32(rom, n).ok() == Some(NPDE) {
                size = u32::from(rd16(rom, n.checked_add(8).ok_or(Error::Truncated)?)?) * 512;
                last = rd8(rom, n.checked_add(0xa).ok_or(Error::Truncated)?)? & 0x80 != 0;
            }
            Ok((size, kind, last))
        })();
        let Ok((size, kind, last)) = image else { break };
        if i == 0 {
            v.image0_size = size;
        } else if kind == 0xe0 && v.imaged_addr == 0 {
            v.imaged_addr = b as u32;
        }
        if last || size == 0 {
            break;
        }
        b = match b.checked_add(size as usize) {
            Some(n) if n < rom.len() => n,
            _ => break,
        };
    }
    let bit = rom
        .windows(5)
        .position(|w| w[0] == 0xff && w[1] == 0xb8 && w[2] == b'B' && w[3] == b'I' && w[4] == b'T')
        .ok_or(Error::NotFound)?;
    let entry_len = usize::from(rd8(rom, bit.checked_add(9).ok_or(Error::Truncated)?)?);
    let entries = usize::from(rd8(rom, bit.checked_add(10).ok_or(Error::Truncated)?)?);
    if entry_len < 6 {
        return Err(Error::Unsupported);
    }
    let mut table = 0u32;
    for i in 0..entries {
        let e = i
            .checked_mul(entry_len)
            .and_then(|d| bit.checked_add(12)?.checked_add(d))
            .ok_or(Error::Truncated)?;
        let ent = span(rom, e, 6)?;
        if ent[0] == b'p' && ent[1] == 2 && rd16(ent, 2)? >= 4 {
            table = v.rd32(rom, u32::from(rd16(ent, 4)?))?;
        }
    }
    if table == 0 {
        return Err(Error::NotFound);
    }
    let header = u32::from(v.rd8(rom, table.checked_add(1).ok_or(Error::Truncated)?)?);
    let len = u32::from(v.rd8(rom, table.checked_add(2).ok_or(Error::Truncated)?)?);
    let count = u32::from(v.rd8(rom, table.checked_add(3).ok_or(Error::Truncated)?)?);
    if len < 6 {
        return Err(Error::Unsupported);
    }
    for i in 0..count {
        let e = i
            .checked_mul(len)
            .and_then(|d| table.checked_add(header)?.checked_add(d))
            .ok_or(Error::Truncated)?;
        if !FALCON_APP_FWSEC.contains(&v.rd8(rom, e)?) {
            continue;
        }
        let data = v.rd32(rom, e.checked_add(2).ok_or(Error::Truncated)?)?;
        let desc = v.translate(data);
        let Ok(hdr) = rd32(rom, desc as usize) else {
            continue;
        };
        let fixed = match ((hdr >> 8) & 0xff, hdr >> 16, want_v2) {
            (2, 60.., None | Some(true)) => 60,
            (3, 44.., None | Some(false)) => 44,
            _ => continue,
        };
        if hdr & 1 != 0 && span(rom, desc as usize, fixed).is_ok() {
            v.desc = desc;
            return Ok(v);
        }
    }
    Err(Error::NotFound)
}

// ---- heavy-secure ucode (FWSEC from VBIOS, Booter Load / Unload) ----

/// Heavy-secure falcon microcode image layout and BROM signature selection parameters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HsUcode {
    /// Total image buffer size in bytes (IMEM + 256-byte-padded DMEM).
    pub image_len: u32,
    pub imem_base_img: u32,
    pub imem_base: u32,
    pub imem_size: u32,
    pub dmem_base_img: u32,
    pub dmem_base: u32,
    pub dmem_size: u32,
    /// `NV_PFALCON2_FALCON_BROM_PARAADDR(0)`: DMEM offset of the signature.
    pub dmem_sign: u32,
    pub boot_addr: u32,
    pub fuse_ver: u32,
    pub engine_id: u32,
    pub ucode_id: u32,
    pub sig_count: u32,
    pub sig_size: u32,
    /// Offset in the image where the selected signature is patched.
    pub sig_base_img: u32,
}

impl HsUcode {
    fn check(&self) -> Result<()> {
        let img = u64::from(self.image_len);
        let imem_end = u64::from(self.imem_base_img) + u64::from(self.imem_size);
        let dmem_end = u64::from(self.dmem_base_img) + u64::from(self.dmem_size);
        let sig_end = u64::from(self.sig_base_img) + u64::from(self.sig_size);
        if self.imem_size == 0
            || self.dmem_size == 0
            || self.imem_size & 0xff != 0
            || self.dmem_size & 0xff != 0
            || imem_end > img
            || dmem_end > img
            || sig_end > img
            || self.sig_count == 0
            || self.sig_size == 0
        {
            return Err(Error::BadLayout);
        }
        Ok(())
    }

    /// `NV_FUSE_OPT_FPF_*_UCODE<ucode_id>_VERSION` BAR0 offset selecting the signature.
    pub fn fuse_register(&self) -> Result<u32> {
        let id = self.ucode_id.checked_sub(1).ok_or(Error::BadLayout)?;
        if id >= 16 {
            return Err(Error::BadLayout);
        }
        if self.engine_id & 0x400 != 0 {
            Ok(0x82_41c0 + id * 4) // GSP
        } else if self.engine_id & 0x1 != 0 {
            Ok(0x82_4140 + id * 4) // SEC2
        } else if self.engine_id & 0x4 != 0 {
            Ok(0x82_4100 + id * 4) // NVDEC
        } else {
            Err(Error::Unsupported)
        }
    }

    /// Selects the signature index to patch for the observed fuse register value.
    pub fn signature_index(&self, fuse: u32) -> Result<u32> {
        let fls = |x: u32| 32 - x.leading_zeros();
        if self.engine_id & 0x400 != 0 {
            let mut regv = 1u32.checked_shl(fls(fuse)).unwrap_or(0);
            let mut sigv = self.fuse_ver;
            if regv & sigv == 0 {
                return Err(Error::NotFound);
            }
            let mut idx = 0u32;
            while regv & sigv & 1 == 0 {
                idx += sigv & 1;
                regv >>= 1;
                sigv >>= 1;
            }
            return if idx < self.sig_count {
                Ok(idx)
            } else {
                Err(Error::NotFound)
            };
        }
        let idx = if fuse != 0 {
            self.fuse_ver
                .checked_sub(fls(fuse))
                .ok_or(Error::NotFound)?
        } else {
            self.sig_count - 1
        };
        if idx < self.sig_count {
            Ok(idx)
        } else {
            Err(Error::NotFound)
        }
    }
}

/// FWSEC V3 (`FALCON_UCODE_DESC_V3`) image, signatures, and DMEM interface offsets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fwsec {
    pub ucode: HsUcode,
    /// ROM offset and length of IMEM + DMEM as stored (DMEM unpadded).
    pub rom_image: u32,
    pub rom_image_len: u32,
    /// ROM offset of the signatures (`sig_count` x 384 bytes).
    pub rom_sigs: u32,
    /// DMEM offset of the application interface table.
    pub interface: u32,
}

pub const FWSEC_SIG_BYTES: u32 = 96 * 4;
pub const FWSEC_CMD_FRTS: u32 = 0x15;
pub const FWSEC_CMD_SB: u32 = 0x19;

pub fn parse_fwsec(rom: &[u8], v: &VbiosFwsec) -> Result<Fwsec> {
    let d = v.desc as usize;
    let hdr = rd32(rom, d)?;
    let size = hdr >> 16;
    if hdr & 1 == 0 || (hdr >> 8) & 0xff != 3 || size < 0x2c {
        return Err(Error::Unsupported);
    }
    let pkc = rd32(rom, d + 8)?;
    let interface = rd32(rom, d + 12)?;
    let imem_phys = rd32(rom, d + 16)?;
    let imem_load = rd32(rom, d + 20)?;
    let dmem_phys = rd32(rom, d + 28)?;
    let dmem_load = rd32(rom, d + 32)?;
    let engine_id = u32::from(rd16(rom, d + 36)?);
    let ucode_id = u32::from(rd8(rom, d + 38)?);
    let sig_count = u32::from(rd8(rom, d + 39)?);
    let fuse_ver = u32::from(rd16(rom, d + 40)?);
    let rom_sigs = v.desc.checked_add(0x2c).ok_or(Error::Truncated)?;
    let sig_bytes = (sig_count as usize)
        .checked_mul(FWSEC_SIG_BYTES as usize)
        .ok_or(Error::Truncated)?;
    span(rom, rom_sigs as usize, sig_bytes)?;
    let rom_image = v.desc.checked_add(size).ok_or(Error::Truncated)?;
    let rom_image_len = imem_load.checked_add(dmem_load).ok_or(Error::Truncated)?;
    span(rom, rom_image as usize, rom_image_len as usize)?;
    let dmem_size =
        u32::try_from(align_up(u64::from(dmem_load), 256)).map_err(|_| Error::BadLayout)?;
    let ucode = HsUcode {
        image_len: imem_load.checked_add(dmem_size).ok_or(Error::BadLayout)?,
        imem_base_img: 0,
        imem_base: imem_phys,
        imem_size: imem_load,
        dmem_base_img: imem_load,
        dmem_base: dmem_phys,
        dmem_size,
        dmem_sign: pkc,
        boot_addr: 0,
        fuse_ver,
        engine_id,
        ucode_id,
        sig_count,
        sig_size: FWSEC_SIG_BYTES,
        sig_base_img: imem_load.checked_add(pkc).ok_or(Error::BadLayout)?,
    };
    ucode.check()?;
    if u64::from(interface) >= u64::from(dmem_load) {
        return Err(Error::BadLayout);
    }
    Ok(Fwsec {
        ucode,
        rom_image,
        rom_image_len,
        rom_sigs,
        interface,
    })
}

/// FWSEC V2 (`FALCON_UCODE_DESC_V2`, Turing/GA100) loaded through the generic falcon bootloader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FwsecV2 {
    pub rom_code: u32,
    pub rom_data: u32,
    pub imem_size: u32,
    pub imem_ns_pa: u32,
    pub imem_ns_size: u32,
    pub imem_sec_pa: u32,
    pub imem_sec_size: u32,
    pub dmem_pa: u32,
    pub dmem_size: u32,
    pub interface: u32,
}

impl FwsecV2 {
    /// 256-byte-aligned code buffer length in bytes.
    pub const fn code_bytes(&self) -> u32 {
        align_up(self.imem_size as u64, 256) as u32
    }

    /// 256-byte-aligned data buffer length in bytes.
    pub const fn data_bytes(&self) -> u32 {
        align_up(self.dmem_size as u64, 256) as u32
    }
}

/// Parses a Turing/GA100 `FALCON_UCODE_DESC_V2` FWSEC descriptor with full bounds checking.
pub fn parse_fwsec_v2(rom: &[u8], v: &VbiosFwsec) -> Result<FwsecV2> {
    let d = v.desc as usize;
    let hdr = rd32(rom, d)?;
    let size = hdr >> 16;
    if hdr & 1 == 0 || (hdr >> 8) & 0xff != 2 || size < 60 {
        return Err(Error::Unsupported);
    }
    let f = |o: usize| rd32(rom, d + o);
    let (interface, imem_phys, imem_load, imem_virt) = (f(16)?, f(20)?, f(24)?, f(28)?);
    let (imem_sec_base, imem_sec_size, dmem_off, dmem_phys, dmem_load) =
        (f(32)?, f(36)?, f(40)?, f(44)?, f(48)?);
    let rom_code = v.desc.checked_add(size).ok_or(Error::Truncated)?;
    let rom_data = rom_code.checked_add(dmem_off).ok_or(Error::Truncated)?;
    span(rom, rom_code as usize, imem_load as usize)?;
    span(rom, rom_data as usize, dmem_load as usize)?;
    let aligned_sec_size =
        u32::try_from(align_up(u64::from(imem_sec_size), 256)).map_err(|_| Error::BadLayout)?;
    let fw = FwsecV2 {
        rom_code,
        rom_data,
        imem_size: imem_load,
        imem_ns_pa: imem_phys,
        imem_ns_size: imem_load
            .checked_sub(imem_sec_size)
            .ok_or(Error::BadLayout)?,
        imem_sec_pa: imem_sec_base
            .checked_sub(imem_virt)
            .and_then(|o| o.checked_add(imem_phys))
            .ok_or(Error::BadLayout)?,
        imem_sec_size: aligned_sec_size,
        dmem_pa: dmem_phys,
        dmem_size: dmem_load,
        interface,
    };
    let fits = |pa: u32, len: u32, room: u32| {
        u64::from(pa) + u64::from(len) <= u64::from(room) && pa < room
    };
    if !fits(fw.imem_ns_pa, fw.imem_size, fw.code_bytes())
        || !fits(fw.imem_sec_pa, fw.imem_sec_size, fw.code_bytes())
        || !fits(fw.dmem_pa, fw.dmem_size, fw.data_bytes())
        || interface >= dmem_load
    {
        return Err(Error::BadLayout);
    }
    Ok(fw)
}

/// `RM_FLCN_BL_DMEM_DESC` size in bytes (`0x54`).
pub const BL_DMEM_DESC_BYTES: usize = 0x54;
/// Coherent system memory FBIF aperture (`ctxDma = 4`).
pub const BL_CTX_DMA: u32 = 4;

/// Encodes `RM_FLCN_BL_DMEM_DESC` for booting a [`FwsecV2`] ucode through the generic loader.
pub fn write_bl_dmem_desc(
    out: &mut [u8],
    code_dma: u64,
    data_dma: u64,
    fw: &FwsecV2,
) -> Result<()> {
    span_mut(out, 0, BL_DMEM_DESC_BYTES)?.fill(0);
    wr32(out, 0x20, BL_CTX_DMA)?;
    wr64(out, 0x24, code_dma)?;
    wr32(out, 0x2c, fw.imem_ns_pa)?;
    wr32(out, 0x30, fw.imem_ns_size)?;
    wr32(out, 0x34, fw.imem_sec_pa)?;
    wr32(out, 0x38, fw.imem_sec_size)?;
    wr64(out, 0x40, data_dma)?;
    wr32(out, 0x48, fw.dmem_size)
}

const FALCON_APP_IFACE_HDR_BYTES: usize = 4;
const FALCON_APP_IFACE_ENTRY_BYTES: usize = 8;
const FALCON_DMEM_MAPPER_BYTES: usize = 64;
const FWSEC_FRTS_REGION_SIZE_4K: u32 = 0x100;

/// Patches FWSEC's DMEM image through the DMEM-mapper application interface for `cmd`
/// (`FWSEC_CMD_FRTS` or `FWSEC_CMD_SB`), returning the command buffer's DMEM offset.
pub fn patch_fwsec_dmem(dmem: &mut [u8], interface: u32, cmd: u32, frts_addr: u64) -> Result<u32> {
    let ih = interface as usize;
    let count = usize::from(rd8(dmem, ih + 3)?);
    if count < 2 {
        return Err(Error::BadLayout);
    }
    let args = if cmd == FWSEC_CMD_FRTS { 48 } else { 24 };

    let mut app = ih
        .checked_add(FALCON_APP_IFACE_HDR_BYTES)
        .ok_or(Error::Truncated)?;
    let mut map: Option<usize> = None;
    for _ in 0..count {
        span(dmem, app, FALCON_APP_IFACE_ENTRY_BYTES)?;
        if rd32(dmem, app)? == 4 {
            let m = rd32(dmem, app + 4)? as usize;
            span(dmem, m, FALCON_DMEM_MAPPER_BYTES)?;
            map = Some(m);
        }
        app = app
            .checked_add(FALCON_APP_IFACE_ENTRY_BYTES)
            .ok_or(Error::Truncated)?;
    }
    let map = map.ok_or(Error::NotFound)?;

    let c = rd32(dmem, map + 8)? as usize;
    span(dmem, c, args)?;
    wr32(dmem, map + 44, cmd)?;

    // FWSECLIC_READ_VBIOS_DESC: version 1, size 24, gfwImageOffset 0, gfwImageSize 0, flags 2
    wr32(dmem, c, 1)?;
    wr32(dmem, c + 4, 24)?;
    wr64(dmem, c + 8, 0)?;
    wr32(dmem, c + 16, 0)?;
    wr32(dmem, c + 20, 2)?;
    if cmd == FWSEC_CMD_FRTS {
        // FWSECLIC_FRTS_REGION_DESC: version 1, size 20, offset >> 12, size (1 MiB in 4K), media FB (2)
        wr32(dmem, c + 24, 1)?;
        wr32(dmem, c + 28, 20)?;
        wr32(dmem, c + 32, (frts_addr >> 12) as u32)?;
        wr32(dmem, c + 36, FWSEC_FRTS_REGION_SIZE_4K)?;
        wr32(dmem, c + 40, 2)?;
    }
    Ok(c as u32)
}

/// Parsed Booter image (`nvfw_bin_hdr` + `nvfw_hs_header_v2` + `nvfw_hs_load_header_v2`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Booter {
    pub ucode: HsUcode,
    pub data_off: u32,
    pub sigs_off: u32,
    /// Non-secure IMEM prefix (`osCodeOffset` / `osCodeSize`) loaded first on Turing.
    pub ns_off: u32,
    pub ns_size: u32,
}

impl Booter {
    /// Selects the Booter signature index (`0` for single-signature images, otherwise
    /// `numSigs - 1 - fls(fuse)`).
    pub fn signature_index(&self, fuse: impl FnOnce() -> Result<u32>) -> Result<u32> {
        let n = self.ucode.sig_count;
        if n <= 1 {
            return Ok(0);
        }
        (n - 1)
            .checked_sub(32 - fuse()?.leading_zeros())
            .ok_or(Error::NotFound)
    }
}

pub fn parse_booter(blob: &[u8]) -> Result<Booter> {
    if rd32(blob, 0)? != 0x10de {
        return Err(Error::BadMagic);
    }
    let hs = rd32(blob, 12)? as usize;
    let data_off = rd32(blob, 16)?;
    let data_size = rd32(blob, 20)?;
    span(blob, data_off as usize, data_size as usize)?;
    let sig_prod_off = rd32(blob, hs)?;
    let sig_prod_size = rd32(blob, hs + 4)?;
    let patch_loc = rd32(blob, rd32(blob, hs + 8)? as usize)?;
    let patch_sig = rd32(blob, rd32(blob, hs + 12)? as usize)?;
    let meta = rd32(blob, hs + 16)? as usize;
    let count = rd32(blob, rd32(blob, hs + 24)? as usize)?;
    let lh = rd32(blob, hs + 28)? as usize;
    if count == 0 || count > 16 || sig_prod_size % count != 0 {
        return Err(Error::BadLayout);
    }
    let sigs_off = sig_prod_off
        .checked_add(patch_sig)
        .ok_or(Error::Truncated)?;
    span(blob, sigs_off as usize, sig_prod_size as usize)?;
    let dmem_base_img = rd32(blob, lh + 8)?;
    let ucode = HsUcode {
        image_len: data_size,
        imem_base_img: rd32(blob, lh + 20)?,
        imem_base: 0,
        imem_size: rd32(blob, lh + 24)?,
        dmem_base_img,
        dmem_base: 0,
        dmem_size: rd32(blob, lh + 12)?,
        dmem_sign: patch_loc
            .checked_sub(dmem_base_img)
            .ok_or(Error::BadLayout)?,
        boot_addr: rd32(blob, lh + 20)?,
        fuse_ver: rd32(blob, meta)?,
        engine_id: rd32(blob, meta + 4)?,
        ucode_id: rd32(blob, meta + 8)?,
        sig_count: count,
        sig_size: sig_prod_size / count,
        sig_base_img: patch_loc,
    };
    ucode.check()?;
    let (ns_off, ns_size) = (rd32(blob, lh)?, rd32(blob, lh + 4)?);
    if u64::from(ns_off) + u64::from(ns_size) > u64::from(data_size) {
        return Err(Error::BadLayout);
    }
    Ok(Booter {
        ucode,
        data_off,
        sigs_off,
        ns_off,
        ns_size,
    })
}

// ---- FB / WPR2 layout ----

/// Framebuffer carveout regions for Turing/Ampere/Ada GSP-RM boot (VGA workspace, FRTS, WPR2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FbLayout {
    pub fb_size: u64,
    pub vga_addr: u64,
    pub vga_size: u64,
    pub frts_addr: u64,
    pub frts_size: u64,
    pub boot_addr: u64,
    pub boot_size: u64,
    pub elf_addr: u64,
    pub elf_size: u64,
    pub heap_addr: u64,
    pub heap_size: u64,
    pub wpr2_addr: u64,
    pub wpr2_size: u64,
    pub nonwpr_addr: u64,
    pub nonwpr_size: u64,
}

/// Decodes Turing's `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE` (`0x100ce0`) into usable FB MiB.
pub fn local_memory_range_mb(reg: u32) -> u32 {
    if super::bar0_poll::is_pri_fault_word(reg) {
        return 0;
    }
    let bytes = u64::from((reg >> 4) & 0x3f) << ((reg & 0xf) + 20);
    let bytes = if reg & (1 << 30) != 0 {
        bytes / 16 * 15
    } else {
        bytes
    };
    (bytes >> 20) as u32
}

/// Computes FB size, VGA workspace, and FRTS region (`has_frts = true`) for TU10x/GA10x/AD10x.
pub fn fb_layout(usable_fb_mb: u32, vga_workspace: u32) -> Result<FbLayout> {
    fb_layout_for_family(usable_fb_mb, vga_workspace, true)
}

/// Family-aware FB layout (`has_frts = false` for GA100, `true` for TU10x/GA10x/AD10x).
pub fn fb_layout_for_family(
    usable_fb_mb: u32,
    vga_workspace: u32,
    has_frts: bool,
) -> Result<FbLayout> {
    if usable_fb_mb == 0 || super::bar0_poll::is_pri_fault_word(usable_fb_mb) {
        return Err(Error::BadLayout);
    }
    let fb_size = u64::from(usable_fb_mb) << 20;
    if fb_size < (256 << 20) {
        return Err(Error::BadLayout);
    }
    let base = fb_size - 0x10_0000;
    let vga_addr = if vga_workspace & 8 == 0 {
        base
    } else {
        let a = u64::from(vga_workspace & 0xffff_ff00) << 8;
        if a < base {
            fb_size - 0x2_0000
        } else if a < fb_size {
            a
        } else {
            return Err(Error::BadLayout);
        }
    };
    let frts_size = if has_frts { 0x10_0000 } else { 0 };
    Ok(FbLayout {
        fb_size,
        vga_addr,
        vga_size: fb_size - vga_addr,
        frts_size,
        frts_addr: align_down(vga_addr, 0x2_0000) - frts_size,
        ..FbLayout::default()
    })
}

/// Decodes GA100 `NV_PFB_PRI_MMU_LOCK_ADDR_LO`/`_HI` under PLM `0x1fa7c8`.
pub fn mmu_lock_lo(plm: u32, lo: u32, hi: u32) -> Option<u64> {
    if is_pri_error(plm) || is_pri_error(lo) || is_pri_error(hi) || plm & 1 == 0 {
        return None;
    }
    let (lo, hi) = (u64::from(lo >> 4) << 12, u64::from(hi >> 4) << 12);
    (lo != 0 && hi >= lo).then_some(lo)
}

impl FbLayout {
    /// Top of WPR2 (`gsp_fw_wpr_end`), immediately above FRTS.
    pub const fn wpr2_end(&self) -> u64 {
        self.frts_addr + self.frts_size
    }

    /// Caps WPR2/FRTS below an active VBIOS MMU lock while leaving the VGA workspace in place.
    pub fn cap_wpr_end(&mut self, lock_lo: u64) {
        if lock_lo != 0 && lock_lo < self.vga_addr {
            if let Some(a) = align_down(lock_lo, 0x2_0000).checked_sub(self.frts_size) {
                self.frts_addr = a;
            }
        }
    }

    /// Places bootloader, GSP-RM ELF, firmware heap, WPR2 bounds, and non-WPR heap below FRTS.
    pub fn place_wpr2(
        &mut self,
        boot_size: u64,
        elf_size: u64,
        heap: &FwHeapSizeParams,
        prescrubbed_window: Option<u64>,
    ) -> Result<()> {
        let mut size = calculate_fw_heap_size(self.fb_size, heap);
        self.boot_size = boot_size;
        self.boot_addr = align_down(
            self.frts_addr
                .checked_sub(boot_size)
                .ok_or(Error::BadLayout)?,
            0x1000,
        );
        self.elf_size = elf_size;
        self.elf_addr = align_down(
            self.boot_addr
                .checked_sub(elf_size)
                .ok_or(Error::BadLayout)?,
            0x1_0000,
        );
        if let Some(window) = prescrubbed_window {
            let scrubbed = window
                .checked_sub((2 << 20) + align_up(self.fb_size - self.elf_addr, 1 << 20))
                .ok_or(Error::BadLayout)?;
            size = size.min(align_down(scrubbed, 1 << 20));
        }
        self.heap_addr = align_down(
            self.elf_addr.checked_sub(size).ok_or(Error::BadLayout)?,
            0x10_0000,
        );
        self.heap_size = align_down(self.elf_addr - self.heap_addr, 0x10_0000);
        self.wpr2_addr = align_down(
            self.heap_addr.checked_sub(0x100).ok_or(Error::BadLayout)?,
            0x10_0000,
        );
        self.wpr2_size = self.frts_addr + self.frts_size - self.wpr2_addr;
        self.nonwpr_size = 0x10_0000;
        self.nonwpr_addr = self
            .wpr2_addr
            .checked_sub(self.nonwpr_size)
            .ok_or(Error::BadLayout)?;
        Ok(())
    }

    /// Populates `GspFwWprMeta` in place for Booter Load.
    #[allow(clippy::too_many_arguments)]
    pub fn fill_wpr_meta(
        &self,
        m: &mut GspFwWprMeta,
        radix3: u64,
        image_len: u64,
        boot: u64,
        boot_len: u64,
        boot_code: u64,
        boot_data: u64,
        boot_manifest: u64,
        sig: u64,
        sig_len: u64,
        boost_clocks: bool,
    ) {
        if boost_clocks {
            m.flags |= crate::gpu::gsp_boot::GSP_FW_WPR_META_FLAG_BOOST_CLOCKS;
        } else {
            m.flags &= !crate::gpu::gsp_boot::GSP_FW_WPR_META_FLAG_BOOST_CLOCKS;
        }
        m.magic = crate::gpu::gsp_boot::GSP_FW_WPR_META_MAGIC;
        m.revision = crate::gpu::gsp_boot::GSP_FW_WPR_META_REVISION;
        m.sysmem_addr_of_radix3_elf = radix3;
        m.size_of_radix3_elf = image_len;
        m.sysmem_addr_of_bootloader = boot;
        m.size_of_bootloader = boot_len;
        m.bootloader_code_offset = boot_code;
        m.bootloader_data_offset = boot_data;
        m.bootloader_manifest_offset = boot_manifest;
        m.sysmem_addr_of_signature = sig;
        m.size_of_signature = sig_len;
        m.gsp_fw_rsvd_start = self.nonwpr_addr;
        m.non_wpr_heap_offset = self.nonwpr_addr;
        m.non_wpr_heap_size = self.nonwpr_size;
        m.gsp_fw_wpr_start = self.wpr2_addr;
        m.gsp_fw_heap_offset = self.heap_addr;
        m.gsp_fw_heap_size = self.heap_size;
        m.gsp_fw_offset = self.elf_addr;
        m.boot_bin_offset = self.boot_addr;
        m.frts_offset = self.frts_addr;
        m.frts_size = self.frts_size;
        m.gsp_fw_wpr_end = self.wpr2_end();
        m.fb_size = self.fb_size;
        m.vga_workspace_offset = self.vga_addr;
        m.vga_workspace_size = self.vga_size;
    }
}

// ---- Radix3 page table geometry ----

/// Contiguous Radix3 page table geometry (`[L0 page][L1 page][L2 pages]`) for a GSP-RM image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Radix3 {
    pub image_pages: u64,
    pub l2_pages: u64,
}

impl Radix3 {
    pub fn new(image_len: u64) -> Result<Self> {
        let image_pages = image_len.div_ceil(GSP_PAGE);
        let l2_bytes = image_pages.checked_mul(8).ok_or(Error::BadLayout)?;
        let l2_pages = l2_bytes.div_ceil(GSP_PAGE);
        if image_pages == 0 || l2_pages > GSP_PAGE / 8 {
            return Err(Error::BadLayout);
        }
        Ok(Self {
            image_pages,
            l2_pages,
        })
    }

    pub const fn table_bytes(&self) -> u64 {
        (2 + self.l2_pages) * GSP_PAGE
    }

    /// Writes L0 and L1 DMA pointers into `table` backed at `table_dma`.
    pub fn write_upper(&self, table: &mut [u8], table_dma: u64) -> Result<()> {
        wr64(
            table,
            0,
            table_dma.checked_add(GSP_PAGE).ok_or(Error::BadLayout)?,
        )?;
        for i in 0..self.l2_pages {
            let entry_off = usize::try_from(GSP_PAGE + i * 8).map_err(|_| Error::BadLayout)?;
            let page_pa = table_dma
                .checked_add((2 + i) * GSP_PAGE)
                .ok_or(Error::BadLayout)?;
            wr64(table, entry_off, page_pa)?;
        }
        Ok(())
    }

    /// Byte offset inside the table buffer of image page `page`'s L2 entry.
    pub const fn l2_entry(&self, page: u64) -> u64 {
        2 * GSP_PAGE + page * 8
    }
}

// ---- PCI config mirror, hypervisor IDs, registry table, and booter unload ----

/// Multi-generation PCI config-space PRI mirror `(base, size)` for `GspSystemInfo`.
pub const fn pci_config_mirror_for_family(family: GspFirmwareChipFamily) -> (u32, u32) {
    match family {
        GspFirmwareChipFamily::Tu10x
        | GspFirmwareChipFamily::Tu11x
        | GspFirmwareChipFamily::Ga100
        | GspFirmwareChipFamily::Ga10x
        | GspFirmwareChipFamily::Ad10x => (0x08_8000, 0x1000),
        GspFirmwareChipFamily::Gh100
        | GspFirmwareChipFamily::Gb20x
        | GspFirmwareChipFamily::Gb20y => (0x09_2000, 0x1000),
        GspFirmwareChipFamily::Gb10x
        | GspFirmwareChipFamily::Gb10y
        | GspFirmwareChipFamily::Null => (0, 0),
    }
}

/// [`pci_config_mirror_for_family`] mapped from [`crate::gpu::chip_arch::ArchFamily`].
pub const fn pci_config_mirror_for_arch_family(
    family: crate::gpu::chip_arch::ArchFamily,
) -> (u32, u32) {
    use crate::gpu::chip_arch::ArchFamily;
    let fw_family = match family {
        ArchFamily::Turing => GspFirmwareChipFamily::Tu10x,
        ArchFamily::Ampere => GspFirmwareChipFamily::Ga10x,
        ArchFamily::Ada => GspFirmwareChipFamily::Ad10x,
        ArchFamily::Hopper => GspFirmwareChipFamily::Gh100,
        ArchFamily::Blackwell1 => GspFirmwareChipFamily::Gb10x,
        ArchFamily::Blackwell2 => GspFirmwareChipFamily::Gb20x,
        _ => GspFirmwareChipFamily::Null,
    };
    pci_config_mirror_for_family(fw_family)
}

/// [`pci_config_mirror_for_family`] for a decoded [`crate::gpu::chip_arch::BootId`], keeping
/// `(0, 0)` for Rubin (arch `0x1c`).
pub const fn pci_config_mirror_for_boot(boot: &crate::gpu::chip_arch::BootId) -> (u32, u32) {
    if matches!(
        boot.arch_family(),
        Some(crate::gpu::chip_arch::ArchFamily::Rubin)
    ) {
        return (0, 0);
    }
    pci_config_mirror_for_family(GspFirmwareChipFamily::from_boot_id(boot))
}

/// `HYPERVISOR_TYPE` enum values (`nv-hypervisor.h`).
pub const HYPERVISOR_XEN: u32 = 0;
pub const HYPERVISOR_VMWARE: u32 = 1;
pub const HYPERVISOR_HYPERV: u32 = 2;
pub const HYPERVISOR_KVM: u32 = 3;

/// Feature-unlock options encoded into the `SET_REGISTRY` boot RPC alongside [`REGISTRY`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootRegistryOptions {
    pub enable_resizable_bar: bool,
    pub enable_dyn_bar1_p2p: bool,
    pub unpriv_profiling: bool,
    pub disable_ecc: bool,
    pub enable_pcie_relaxed_ordering: bool,
}

impl Default for BootRegistryOptions {
    fn default() -> Self {
        Self {
            enable_resizable_bar: true,
            enable_dyn_bar1_p2p: true,
            unpriv_profiling: true,
            disable_ecc: false,
            enable_pcie_relaxed_ordering: false,
        }
    }
}

/// Encodes only the 3 base [`REGISTRY`] keys into `out`.
pub fn write_registry(out: &mut [u8]) -> Result<usize> {
    write_registry_entries(out, &REGISTRY)
}

fn for_each_boot_registry_entry<F: FnMut(&'static [u8], u32)>(
    opts: &BootRegistryOptions,
    mut f: F,
) {
    for &(name, val) in REGISTRY.iter() {
        f(name, val);
    }
    f(LOGON_RC.0, LOGON_RC.1);
    if opts.enable_resizable_bar {
        f(b"EnableResizableBar\0", 1);
    }
    if opts.enable_dyn_bar1_p2p {
        f(b"RMDynBar1P2PEnable\0", 1);
        f(b"RMDisableFeatureDisablement\0", 1);
        f(b"RMForceP2PType\0", 2);
    }
    if opts.unpriv_profiling {
        f(b"RMRestrictProfilingToAdminUsers\0", 0);
    }
    if opts.disable_ecc {
        f(b"RMEnableEcc\0", 0);
    }
    if opts.enable_pcie_relaxed_ordering {
        for &(name, val) in PCIE_RELAXED_ORDERING_REGISTRY.iter() {
            f(name, val);
        }
    }
}

/// Populates `table` with [`REGISTRY`], [`LOGON_RC`], and enabled [`BootRegistryOptions`] keys.
pub fn populate_boot_registry(
    table: &mut crate::gpu::registry_options::MergedDwordTable,
    opts: &BootRegistryOptions,
) {
    for_each_boot_registry_entry(opts, |name, val| {
        let _ = table.push_builtin(name, val);
    });
}

/// Encodes [`REGISTRY`], [`LOGON_RC`], and enabled [`BootRegistryOptions`] into `PACKED_REGISTRY_TABLE`.
pub fn write_registry_with_options(out: &mut [u8], opts: &BootRegistryOptions) -> Result<usize> {
    let mut entries: [(&[u8], u32); 12] = [(b"\0", 0); 12];
    let mut n = 0usize;
    for_each_boot_registry_entry(opts, |name, val| {
        entries[n] = (name, val);
        n += 1;
    });
    write_registry_entries(out, &entries[..n])
}

/// Encodes a [`crate::gpu::registry_options::MergedDwordTable`] into `PACKED_REGISTRY_TABLE`.
pub fn write_registry_from_table(
    out: &mut [u8],
    table: &crate::gpu::registry_options::MergedDwordTable,
) -> Result<usize> {
    write_registry_raw(out, table.len(), table.packed_size(), |i| {
        (table.name_nul(i), table.value(i))
    })
}

fn write_registry_entries(out: &mut [u8], entries: &[(&[u8], u32)]) -> Result<usize> {
    let n = entries.len();
    let mut size = 8 + n * 16;
    for (name, _) in entries.iter() {
        size += name.len();
    }
    write_registry_raw(out, n, size, |i| entries[i])
}

fn write_registry_raw<'a, F: Fn(usize) -> (&'a [u8], u32)>(
    out: &mut [u8],
    count: usize,
    size: usize,
    entry_at: F,
) -> Result<usize> {
    span(out, 0, size)?;
    wr32(out, 0, size as u32)?;
    wr32(out, 4, count as u32)?;
    let mut str_off = 8 + count * 16;
    for i in 0..count {
        let (name, value) = entry_at(i);
        let e = 8 + i * 16;
        wr32(out, e, str_off as u32)?;
        wr32(out, e + 4, 1)?;
        wr32(out, e + 8, value)?;
        wr32(out, e + 12, 4)?;
        span_mut(out, str_off, name.len())?.copy_from_slice(name);
        str_off += name.len();
    }
    Ok(size)
}

/// Classification of a non-FMC Booter Unload run (`kgspExecuteBooterUnloadIfNeeded_TU102`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BooterUnloadOutcome {
    /// Booter Unload returned `mbox0 == 0` and WPR2 is cleared (`(wpr2_hi >> 4) == 0`).
    Clean,
    /// Booter Unload halted with a non-zero error code in `NV_PFALCON_FALCON_MAILBOX0`.
    MailboxError(u32),
    /// Booter Unload returned `mbox0 == 0`, but WPR2 remained active in `NV_PFB_PRI_MMU_WPR2_ADDR_HI`.
    Wpr2StillUp { lo: u32, hi: u32 },
}

/// Classifies Booter Unload's mailbox status and post-unload WPR2 register state.
pub const fn classify_booter_unload(mbox0: u32, wpr2_lo: u32, wpr2_hi: u32) -> BooterUnloadOutcome {
    if mbox0 != 0 {
        return BooterUnloadOutcome::MailboxError(mbox0);
    }
    if (wpr2_hi >> 4) != 0 {
        return BooterUnloadOutcome::Wpr2StillUp {
            lo: wpr2_lo,
            hi: wpr2_hi,
        };
    }
    BooterUnloadOutcome::Clean
}

#[cfg(test)]
mod tests {
    use super::super::ga10x_gsp::{wr16, wr8};
    use super::*;
    use crate::gpu::chip_arch::{ArchFamily, BootId};
    use crate::gpu::registry_options::MergedDwordTable;

    /// Builds a minimal synthetic PCI ROM carrying both a V2 (Turing) and V3 (Ampere) FWSEC entry.
    fn synthetic_dual_fwsec_rom() -> [u8; 0x2000] {
        let mut rom = [0u8; 0x2000];
        // PCI image 0 (size 0x800, not last)
        wr16(&mut rom, 0x00, ROM_SIG).unwrap();
        wr16(&mut rom, 0x18, 0x40).unwrap();
        wr16(&mut rom, 0x40 + 0x0a, 0x18).unwrap();
        wr16(&mut rom, 0x40 + 0x10, 4).unwrap(); // 4 * 512 = 0x800
        wr8(&mut rom, 0x40 + 0x14, 0x00).unwrap();
        wr8(&mut rom, 0x40 + 0x15, 0x00).unwrap();

        // PCI expansion image 1 at 0x800 (type 0xe0, last)
        wr16(&mut rom, 0x800, ROM_SIG).unwrap();
        wr16(&mut rom, 0x818, 0x40).unwrap();
        wr16(&mut rom, 0x840 + 0x0a, 0x18).unwrap();
        wr16(&mut rom, 0x840 + 0x10, 12).unwrap();
        wr8(&mut rom, 0x840 + 0x14, 0xe0).unwrap();
        wr8(&mut rom, 0x840 + 0x15, 0x80).unwrap();

        // BIT header at 0x100 with 1 entry ('p' v2) pointing at 0x180
        rom[0x100..0x105].copy_from_slice(&[0xff, 0xb8, b'B', b'I', b'T']);
        wr8(&mut rom, 0x109, 6).unwrap();
        wr8(&mut rom, 0x10a, 1).unwrap();
        rom[0x10c] = b'p';
        rom[0x10d] = 2;
        wr16(&mut rom, 0x10e, 4).unwrap();
        wr16(&mut rom, 0x110, 0x180).unwrap();
        wr32(&mut rom, 0x180, 0x200).unwrap(); // falcon ucode table at 0x200

        // Falcon ucode table at 0x200: header=4, entry_len=6, count=2
        wr8(&mut rom, 0x201, 4).unwrap();
        wr8(&mut rom, 0x202, 6).unwrap();
        wr8(&mut rom, 0x203, 2).unwrap();
        // Entry 0: app 0x85 -> V2 descriptor at 0x900 (image0_size=0x800, imaged_addr=0x800 -> bit addr 0x900)
        wr8(&mut rom, 0x204, 0x85).unwrap();
        wr32(&mut rom, 0x206, 0x900).unwrap();
        // Entry 1: app 0x85 -> V3 descriptor at 0x1000
        wr8(&mut rom, 0x20a, 0x85).unwrap();
        wr32(&mut rom, 0x20c, 0x1000).unwrap();

        // V2 descriptor at 0x900 (60 bytes: version=2, bit0=1, size=60)
        wr32(&mut rom, 0x900, (60u32 << 16) | (2u32 << 8) | 1).unwrap();
        wr32(&mut rom, 0x900 + 16, 0x40).unwrap(); // interface
        wr32(&mut rom, 0x900 + 20, 0x00).unwrap(); // imem_phys
        wr32(&mut rom, 0x900 + 24, 0x200).unwrap(); // imem_load
        wr32(&mut rom, 0x900 + 28, 0x00).unwrap(); // imem_virt
        wr32(&mut rom, 0x900 + 32, 0x100).unwrap(); // imem_sec_base
        wr32(&mut rom, 0x900 + 36, 0x100).unwrap(); // imem_sec_size
        wr32(&mut rom, 0x900 + 40, 0x200).unwrap(); // dmem_off
        wr32(&mut rom, 0x900 + 44, 0x00).unwrap(); // dmem_phys
        wr32(&mut rom, 0x900 + 48, 0x100).unwrap(); // dmem_load

        // V3 descriptor at 0x1000 (size=0x200 including 1x384B sig; version=3, bit0=1)
        let v3_size: u32 = 0x200;
        wr32(&mut rom, 0x1000, (v3_size << 16) | (3u32 << 8) | 1).unwrap();
        wr32(&mut rom, 0x1000 + 8, 0x00).unwrap(); // pkc
        wr32(&mut rom, 0x1000 + 12, 0x20).unwrap(); // interface
        wr32(&mut rom, 0x1000 + 16, 0x00).unwrap(); // imem_phys
        wr32(&mut rom, 0x1000 + 20, 0x200).unwrap(); // imem_load
        wr32(&mut rom, 0x1000 + 28, 0x00).unwrap(); // dmem_phys
        wr32(&mut rom, 0x1000 + 32, 0x200).unwrap(); // dmem_load
        wr16(&mut rom, 0x1000 + 36, 0x400).unwrap(); // engine_id = GSP
        wr8(&mut rom, 0x1000 + 38, 1).unwrap(); // ucode_id = 1
        wr8(&mut rom, 0x1000 + 39, 1).unwrap(); // sig_count = 1
        wr16(&mut rom, 0x1000 + 40, 0x02).unwrap(); // fuse_ver bit 1

        rom
    }

    #[test]
    fn find_and_parse_fwsec_v2_and_v3_plus_nvgi_offset() {
        let rom = synthetic_dual_fwsec_rom();
        let (v2_loc, is_v2) = find_fwsec_for_family(&rom, GspFirmwareChipFamily::Tu10x).unwrap();
        assert!(is_v2);
        assert_eq!(v2_loc.desc, 0x900);
        let fw2 = parse_fwsec_v2(&rom, &v2_loc).unwrap();
        assert_eq!(fw2.imem_ns_size, 0x100);
        assert_eq!(fw2.imem_sec_pa, 0x100);
        assert_eq!(fw2.code_bytes(), 0x200);
        assert_eq!(fw2.data_bytes(), 0x100);

        let mut bl = [0xffu8; BL_DMEM_DESC_BYTES];
        write_bl_dmem_desc(&mut bl, 0x1_0000, 0x2_0000, &fw2).unwrap();
        assert_eq!(rd32(&bl, 0x20).unwrap(), BL_CTX_DMA);
        assert_eq!(rd32(&bl, 0x48).unwrap(), fw2.dmem_size);

        let (v3_loc, is_v2_ga) = find_fwsec_for_family(&rom, GspFirmwareChipFamily::Ga10x).unwrap();
        assert!(!is_v2_ga);
        assert_eq!(v3_loc.desc, 0x1000);
        let fw3 = parse_fwsec(&rom, &v3_loc).unwrap();
        assert_eq!(fw3.ucode.fuse_register().unwrap(), 0x82_41c0);
        assert_eq!(fw3.ucode.signature_index(1).unwrap(), 0);
        assert_eq!(fw3.ucode.signature_index(0), Err(Error::NotFound));

        // NVGI wrapper scan finds first 0xaa55 at 0x400.
        let mut prom = [0u8; 0x800];
        prom[0..4].copy_from_slice(b"NVGI");
        wr16(&mut prom, 0x400, ROM_SIG).unwrap();
        assert_eq!(
            pci_rom_offset(|o| rd32(&prom, o).unwrap(), prom.len()),
            0x400
        );
    }

    #[test]
    fn patch_fwsec_dmem_writes_frts_and_sb_descriptors() {
        let mut dmem = [0u8; 0x200];
        let ih = 0x20usize;
        wr8(&mut dmem, ih + 3, 2).unwrap(); // count = 2
                                            // Entry 0: id=4 (DMEMMAPPER), dmemOffset = 0x60
        wr32(&mut dmem, ih + 4, 4).unwrap();
        wr32(&mut dmem, ih + 8, 0x60).unwrap();
        // Entry 1: unrelated trailing entry near DMEM end (0x1f0 + 48 > 0x200) must not fail patching
        wr32(&mut dmem, ih + 12, 9).unwrap();
        wr32(&mut dmem, ih + 16, 0x1f0).unwrap();
        // DMEMMAPPER.cmd_in_buffer_offset = 0x120
        wr32(&mut dmem, 0x60 + 8, 0x120).unwrap();

        let off = patch_fwsec_dmem(&mut dmem, ih as u32, FWSEC_CMD_FRTS, 0x5_fee0_0000).unwrap();
        assert_eq!(off, 0x120);
        assert_eq!(rd32(&dmem, 0x60 + 44).unwrap(), FWSEC_CMD_FRTS);
        assert_eq!(rd32(&dmem, 0x120 + 32).unwrap(), 0x5f_ee00);
        assert_eq!(rd32(&dmem, 0x120 + 36).unwrap(), 0x100);
        assert_eq!(rd32(&dmem, 0x120 + 40).unwrap(), 2);

        let sb_off = patch_fwsec_dmem(&mut dmem, ih as u32, FWSEC_CMD_SB, 0).unwrap();
        assert_eq!(sb_off, 0x120);
        assert_eq!(rd32(&dmem, 0x60 + 44).unwrap(), FWSEC_CMD_SB);
    }

    #[test]
    fn parse_booter_and_classify_booter_unload_work() {
        let mut blob = [0u8; 0x1000];
        wr32(&mut blob, 0, 0x10de).unwrap();
        wr32(&mut blob, 12, 0x40).unwrap(); // hs header
        wr32(&mut blob, 16, 0x400).unwrap(); // data_off
        wr32(&mut blob, 20, 0x400).unwrap(); // data_size
                                             // hs header at 0x40
        wr32(&mut blob, 0x40, 0x200).unwrap(); // sig_prod_off
        wr32(&mut blob, 0x44, 32).unwrap(); // sig_prod_size (2 * 16B)
        wr32(&mut blob, 0x48, 0x80).unwrap(); // patch_loc ptr -> 0x200
        wr32(&mut blob, 0x4c, 0x84).unwrap(); // patch_sig ptr -> 0
        wr32(&mut blob, 0x50, 0x90).unwrap(); // meta
        wr32(&mut blob, 0x58, 0x88).unwrap(); // count ptr -> 2
        wr32(&mut blob, 0x5c, 0xa0).unwrap(); // load header
        wr32(&mut blob, 0x80, 0x200).unwrap(); // patch_loc
        wr32(&mut blob, 0x84, 0).unwrap(); // patch_sig
        wr32(&mut blob, 0x88, 2).unwrap(); // count
                                           // meta at 0x90: fuse_ver=2, engine_id=1 (SEC2), ucode_id=3
        wr32(&mut blob, 0x90, 2).unwrap();
        wr32(&mut blob, 0x94, 1).unwrap();
        wr32(&mut blob, 0x98, 3).unwrap();
        // load header at 0xa0
        wr32(&mut blob, 0xa0, 0).unwrap(); // ns_off
        wr32(&mut blob, 0xa4, 0x100).unwrap(); // ns_size
        wr32(&mut blob, 0xa8, 0x200).unwrap(); // dmem_base_img
        wr32(&mut blob, 0xac, 0x200).unwrap(); // dmem_size
        wr32(&mut blob, 0xb4, 0x100).unwrap(); // imem_base_img / boot_addr
        wr32(&mut blob, 0xb8, 0x100).unwrap(); // imem_size

        let booter = parse_booter(&blob).unwrap();
        assert_eq!(booter.ucode.fuse_register().unwrap(), 0x82_4148);
        assert_eq!(booter.signature_index(|| Ok(0)).unwrap(), 1);
        assert_eq!(booter.signature_index(|| Ok(1)).unwrap(), 0);
        assert_eq!(booter.signature_index(|| Ok(2)), Err(Error::NotFound));

        assert_eq!(classify_booter_unload(0, 0, 0), BooterUnloadOutcome::Clean);
        assert_eq!(
            classify_booter_unload(0x56, 0, 0),
            BooterUnloadOutcome::MailboxError(0x56)
        );
        assert_eq!(
            classify_booter_unload(0, 0x100, 0x200),
            BooterUnloadOutcome::Wpr2StillUp {
                lo: 0x100,
                hi: 0x200
            }
        );
    }

    #[test]
    fn fb_layout_radix3_pci_mirror_and_registry_pack_cleanly() {
        // 8 GiB Turing LOCAL_MEMORY_RANGE: mag=8, scale=10 (8 << 30 = 8 GiB), ECC off
        assert_eq!(local_memory_range_mb((8 << 4) | 10), 8192);
        // ECC on -> 15/16 = 7680 MiB
        assert_eq!(local_memory_range_mb((1 << 30) | (8 << 4) | 10), 7680);
        assert_eq!(local_memory_range_mb(0xbadf_5620), 0);

        // GA100 has_frts = false + active MMU lock cap
        let mut ga100 = fb_layout_for_family(40_960, 0, false).unwrap();
        assert_eq!(ga100.frts_size, 0);
        assert_eq!(mmu_lock_lo(1, 0x1000 << 4, 0x2000 << 4), Some(0x100_0000));
        ga100.cap_wpr_end(ga100.vga_addr - 0x40_0000);
        assert_eq!(ga100.wpr2_end(), ga100.vga_addr - 0x40_0000);

        // RTX 3090 24 GiB layout with WPR2 placement + GspFwWprMeta
        assert!(fb_layout(0, 1).is_err());
        assert!(fb_layout(u32::MAX, 1).is_err());
        assert!(fb_layout(0xbad0_0000, 1).is_err());
        assert!(fb_layout(0xbadf_5040, 1).is_err());
        // Non-PRI words that merely have the 0xbad0_0000 bits set must not match as PRI errors.
        assert!(fb_layout(0xbfd0_0000, 1).is_ok());
        let mut l = fb_layout(24_576, 0).unwrap();
        let heap = FwHeapSizeParams::for_fw_family(GspFirmwareChipFamily::Ga10x);
        l.place_wpr2(0x1_0000, 0x200_0000, &heap, Some(256 << 20))
            .unwrap();
        assert!(l.nonwpr_addr < l.wpr2_addr && l.wpr2_addr < l.heap_addr);
        let mut meta = GspFwWprMeta::zeroed();
        let other_flag = 1u8 << 1;
        meta.flags = other_flag;
        l.fill_wpr_meta(
            &mut meta, 0x1000, 0x200_0000, 0x2000, 0x1_0000, 0, 0x100, 0x200, 0x3000, 384, true,
        );
        assert_eq!(meta.gsp_fw_rsvd_start, l.nonwpr_addr);
        assert_eq!(
            meta.flags,
            other_flag | crate::gpu::gsp_boot::GSP_FW_WPR_META_FLAG_BOOST_CLOCKS
        );
        l.fill_wpr_meta(
            &mut meta, 0x1000, 0x200_0000, 0x2000, 0x1_0000, 0, 0x100, 0x200, 0x3000, 384, false,
        );
        assert_eq!(meta.flags, other_flag);

        // Radix3 geometry + overflow guard
        let r3 = Radix3::new(32 << 20).unwrap();
        assert_eq!(r3.image_pages, 8192);
        assert_eq!(r3.l2_pages, 16);
        assert_eq!(r3.table_bytes(), 18 * GSP_PAGE);
        assert_eq!(r3.l2_entry(5), 2 * GSP_PAGE + 40);
        let mut tbl = [0u8; (2 * GSP_PAGE) as usize];
        r3.write_upper(&mut tbl, 0x4000_0000).unwrap();
        assert_eq!(rd32(&tbl, 0).unwrap(), 0x4000_1000);
        assert_eq!(Radix3::new(0), Err(Error::BadLayout));
        assert_eq!(Radix3::new(u64::MAX), Err(Error::BadLayout));

        // PCI config mirror across generations (Rubin stays (0, 0))
        assert_eq!(
            pci_config_mirror_for_arch_family(ArchFamily::Turing),
            (0x08_8000, 0x1000)
        );
        assert_eq!(
            pci_config_mirror_for_arch_family(ArchFamily::Blackwell2),
            (0x09_2000, 0x1000)
        );
        let rubin = BootId::decode(0x1c20_00a1, 0);
        assert_eq!(pci_config_mirror_for_boot(&rubin), (0, 0));

        // BootRegistryOptions + MergedDwordTable packing (including reused non-zero buffer)
        let mut reg_buf = [0xffu8; 1024];
        let opts = BootRegistryOptions {
            disable_ecc: true,
            enable_pcie_relaxed_ordering: true,
            ..BootRegistryOptions::default()
        };
        let n_opts = write_registry_with_options(&mut reg_buf, &opts).unwrap();
        assert_eq!(rd32(&reg_buf, 0).unwrap() as usize, n_opts);
        let count = rd32(&reg_buf, 4).unwrap();
        assert_eq!(count, 12);
        for i in 0..(count as usize) {
            let e = 8 + i * 16;
            assert_eq!(rd32(&reg_buf, e + 4).unwrap(), 1);
            assert_eq!(&reg_buf[e + 5..e + 8], &[0, 0, 0]);
        }

        let mut merged = MergedDwordTable::default();
        populate_boot_registry(&mut merged, &opts);
        let mut reg_buf2 = [0u8; 1024];
        let n_tbl = write_registry_from_table(&mut reg_buf2, &merged).unwrap();
        assert_eq!(n_tbl, n_opts);
        assert_eq!(&reg_buf[..n_opts], &reg_buf2[..n_tbl]);
    }
}
