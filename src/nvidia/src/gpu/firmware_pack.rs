//! `NVRSFW01` container of packed pre-GSP firmware records.
//!
//! Mirrors `nvdriver`'s `nv_rs_core::gpu::firmware_pack` (same layout, same API names).
//! On Linux the container is written by `nvdriver/tools/extract_gv100_firmware.py` from
//! the user's 580.178.04 `nv-kernel.o_binary`; on Windows `tools/stage_pascal_firmware.py`
//! writes it from the user's own installed R580 `nvlddmkm.sys` into
//! `\SystemRoot\System32\drivers\pascal_gp10x.bin`. Both carry the same records with the
//! same descriptor/bundle/tag/flags values, so lookups are identical on both platforms.
//! The staged file holds the 22 [`Gp10xRole`] records followed by the 21 [`Gp102Role`]
//! records (the Linux `gp102-gr.fw` and `gp102-r580-l2.fw` packs); descriptors are unique
//! across all five Linux packs, so one container answers every Linux lookup.
//!
//! Layout, little endian:
//!
//! ```text
//!   0   magic "NVRSFW01"
//!   8   u32 version (1), u32 record count
//!   16  SHA-256 of the source driver file
//!   48  records, 64 bytes each:
//!         u32 descriptor, u32 bundle, u32 tag, u32 decoded_size,
//!         u32 stored_bytes, u32 flags, u32 offset, u32 reserved,
//!         SHA-256 of the stored bytes
//!   ..  stored payload bytes, each 8-byte aligned
//! ```
//!
//! Parsing validates structure only. This crate has no SHA-256 implementation, so the
//! per-record digests are *not* re-checked here; `tools/stage_pascal_firmware.py` checks
//! every decoded and stored payload digest against its allow-list before writing the file.
//! The payloads stay packed and untrusted: only the GPU's own falcon signature checks
//! establish that an image is genuine.

pub const MAGIC: [u8; 8] = *b"NVRSFW01";
pub const VERSION: u32 = 1;
const PREFIX: usize = 48;
const RECORD: usize = 64;
/// Upper bound on records; the largest Linux container (GV100) has 81.
pub const MAX_RECORDS: u32 = 4096;
/// File name of the staged GP10x container below `\SystemRoot\System32\drivers\`.
pub const DRIVER_STORE_PASCAL_FILENAME: &str = "pascal_gp10x.bin";

/// Decoded size and storage flags of one record (`crate::gpu::firmware_unpack::Header`).
pub use super::firmware_unpack::Header;

/// GP104 (`chip HAL 0x1f`, `OBJBSP+0x260` / `_nv018229rm`) NVDEC HS bundle address.
///
/// `OBJBSP+0x268` (`_nv018227rm`) and `OBJBSP+0x270` (`_nv018225rm`) return `NULL`
/// on GP104, and `MemorySystem+0xdc8` is `_nv044494rm` (no-op; `0x1180fc` is not read),
/// so GP104 uses this single bundle unconditionally.
pub const GP104_NVDEC_HS_BUNDLE: u32 = 0x114_6f18;

/// Expected 9-dword layout header (`tag 0x18`, descriptor `0x114_b330`) of [`GP104_NVDEC_HS_BUNDLE`].
///
/// Words `[0..9]` encode `[code, code_bytes, data, data_bytes, _, secure, secure_bytes, _, _]`.
pub const GP104_NVDEC_HS_LAYOUT: [u32; 9] =
    [0x0, 0x100, 0xd00, 0x100, 0x1, 0x100, 0xc00, 0x100, 0x0];

/// Expected patch location (`tag 0x31`, descriptor `0x114_b348`) and patch index (`tag 0x32`,
/// descriptor `0x114_b360`) values in [`GP104_NVDEC_HS_BUNDLE`].
pub const GP104_NVDEC_HS_PATCH_LOCATION: u32 = 0xd00;
pub const GP104_NVDEC_HS_PATCH_INDEX: u32 = 0x0;

/// Expected descriptor metadata for one tagged entry in [`GP104_NVDEC_HS_BUNDLE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gp104NvdecHsEntrySpec {
    pub tag: u32,
    pub descriptor: u32,
    pub decoded_size: u32,
    pub flags: u32,
}

/// Exact 6-descriptor specification of the GP104 NVDEC HS bundle (`0x114_6f18`).
pub const GP104_NVDEC_HS_ENTRIES: [Gp104NvdecHsEntrySpec; 6] = [
    Gp104NvdecHsEntrySpec {
        tag: 0x23,
        descriptor: 0x114_b318,
        decoded_size: 3584,
        flags: 0xb,
    },
    Gp104NvdecHsEntrySpec {
        tag: 0x18,
        descriptor: 0x114_b330,
        decoded_size: 36,
        flags: 0xb,
    },
    Gp104NvdecHsEntrySpec {
        tag: 0x31,
        descriptor: 0x114_b348,
        decoded_size: 4,
        flags: 0xa,
    },
    Gp104NvdecHsEntrySpec {
        tag: 0x32,
        descriptor: 0x114_b360,
        decoded_size: 4,
        flags: 0xa,
    },
    Gp104NvdecHsEntrySpec {
        tag: 0x0d,
        descriptor: 0x114_b378,
        decoded_size: 16,
        flags: 0xa,
    },
    Gp104NvdecHsEntrySpec {
        tag: 0x0e,
        descriptor: 0x114_b390,
        decoded_size: 16,
        flags: 0xa,
    },
];

/// Validation failure when resolving an NVDEC HS bundle from [`Pack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NvdecHsBundleError {
    MissingTag(u32),
    DescriptorMismatch {
        tag: u32,
        expected: u32,
        actual: u32,
    },
    DecodedSizeMismatch {
        tag: u32,
        expected: u32,
        actual: u32,
    },
    FlagsMismatch {
        tag: u32,
        expected: u32,
        actual: u32,
    },
}

/// Validated 6-descriptor GP104 NVDEC HS bundle (`0x114_6f18`).
#[derive(Clone, Copy)]
pub struct Gp104NvdecHsBundle<'a> {
    pub image: Record<'a>,
    pub layout: Record<'a>,
    pub patch_location: Record<'a>,
    pub patch_index: Record<'a>,
    pub debug_signature: Record<'a>,
    pub production_signature: Record<'a>,
}

impl<'a> Gp104NvdecHsBundle<'a> {
    /// Validate and select the 6-record GP104 NVDEC HS bundle from `pack`.
    pub fn select(pack: &Pack<'a>) -> Result<Self, NvdecHsBundleError> {
        pack.gp104_nvdec_hs_bundle()
    }

    /// Check whether a decoded 9-dword layout header matches GP104's contiguous
    /// `[code | secure | data]` image layout and patch location.
    pub fn is_valid_layout_header(words: [u32; 9]) -> bool {
        let [code, code_bytes, data, data_bytes, count, secure, secure_bytes, app_bytes, tail] =
            words;
        let expected_image_bytes = GP104_NVDEC_HS_ENTRIES[0].decoded_size;
        code == GP104_NVDEC_HS_LAYOUT[0]
            && code_bytes == GP104_NVDEC_HS_LAYOUT[1]
            && data == GP104_NVDEC_HS_PATCH_LOCATION
            && data_bytes == GP104_NVDEC_HS_LAYOUT[3]
            && count == GP104_NVDEC_HS_LAYOUT[4]
            && secure == code + code_bytes
            && secure_bytes == GP104_NVDEC_HS_LAYOUT[6]
            && data == secure + secure_bytes
            && data + data_bytes == expected_image_bytes
            && app_bytes == GP104_NVDEC_HS_LAYOUT[7]
            && tail == GP104_NVDEC_HS_LAYOUT[8]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    Magic,
    Version,
    RecordCount,
    /// A record's payload leaves the file or overlaps the record table.
    Bounds(u32),
    /// Two records carry the same descriptor.
    Duplicate(u32),
    /// A stored-only record whose declared and stored sizes differ.
    Size(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct Record<'a> {
    /// Original descriptor address in nvdriver's 580.178.04 analysis database.
    pub descriptor: u32,
    /// Tagged bundle address and entry tag; both zero when selected directly.
    pub bundle: u32,
    pub tag: u32,
    pub header: Header,
    /// Stored bytes exactly as the original driver carries them.
    pub stored: &'a [u8],
    /// SHA-256 of `stored` recorded by the staging tool. Not verified here.
    pub stored_sha256: &'a [u8; 32],
}

#[derive(Clone, Copy, Debug)]
pub struct Pack<'a> {
    bytes: &'a [u8],
    count: u32,
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    let b = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> Pack<'a> {
    /// Validate the whole table once so later lookups cannot leave the file.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() < PREFIX {
            return Err(Error::Truncated);
        }
        if bytes[..8] != MAGIC {
            return Err(Error::Magic);
        }
        if word(bytes, 8) != Some(VERSION) {
            return Err(Error::Version);
        }
        let count = word(bytes, 12).ok_or(Error::Truncated)?;
        if count == 0 || count > MAX_RECORDS {
            return Err(Error::RecordCount);
        }
        let table_end = PREFIX + RECORD * count as usize;
        if bytes.len() < table_end {
            return Err(Error::Truncated);
        }
        for index in 0..count as usize {
            let base = PREFIX + RECORD * index;
            let field = |at: usize| word(bytes, base + at).ok_or(Error::Truncated);
            let descriptor = field(0)?;
            let decoded = field(12)? as usize;
            let stored = field(16)? as usize;
            let flags = field(20)?;
            let offset = field(24)? as usize;
            let end = offset
                .checked_add(stored)
                .ok_or(Error::Bounds(descriptor))?;
            if offset < table_end || end > bytes.len() {
                return Err(Error::Bounds(descriptor));
            }
            if flags & 1 == 0 && decoded != stored {
                return Err(Error::Size(descriptor));
            }
            for earlier in 0..index {
                if word(bytes, PREFIX + RECORD * earlier) == Some(descriptor) {
                    return Err(Error::Duplicate(descriptor));
                }
            }
        }
        Ok(Self { bytes, count })
    }

    /// SHA-256 of the driver file the payloads were copied from.
    pub fn source_sha256(&self) -> &'a [u8; 32] {
        // parse() checked the prefix length; the fallback is unreachable and panic-free.
        self.bytes
            .get(16..PREFIX)
            .and_then(|digest| digest.try_into().ok())
            .unwrap_or(&[0; 32])
    }

    pub fn len(&self) -> u32 {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    pub fn record(&self, index: u32) -> Option<Record<'a>> {
        if index >= self.count {
            return None;
        }
        let base = PREFIX + RECORD * index as usize;
        let offset = word(self.bytes, base + 24)? as usize;
        let stored = word(self.bytes, base + 16)? as usize;
        Some(Record {
            descriptor: word(self.bytes, base)?,
            bundle: word(self.bytes, base + 4)?,
            tag: word(self.bytes, base + 8)?,
            header: Header {
                decoded_size: word(self.bytes, base + 12)?,
                flags: word(self.bytes, base + 20)?,
            },
            stored: self.bytes.get(offset..offset.checked_add(stored)?)?,
            stored_sha256: self.bytes.get(base + 32..base + 64)?.try_into().ok()?,
        })
    }

    pub fn records(&self) -> impl Iterator<Item = Record<'a>> + '_ {
        (0..self.count).filter_map(|index| self.record(index))
    }

    /// The descriptor the original selects directly by address.
    pub fn descriptor(&self, descriptor: u32) -> Option<Record<'a>> {
        self.records()
            .find(|record| record.descriptor == descriptor)
    }

    /// The entry with `tag` in the tagged bundle at `bundle`.
    pub fn tagged(&self, bundle: u32, tag: u32) -> Option<Record<'a>> {
        self.records()
            .find(|record| record.bundle == bundle && record.tag == tag)
    }

    /// Resolve and validate all 6 records of the GP104 NVDEC HS bundle (`0x114_6f18`).
    pub fn gp104_nvdec_hs_bundle(&self) -> Result<Gp104NvdecHsBundle<'a>, NvdecHsBundleError> {
        let [image, layout, patch_location, patch_index, debug_signature, production_signature] =
            GP104_NVDEC_HS_ENTRIES;
        Ok(Gp104NvdecHsBundle {
            image: validate_entry(self, image)?,
            layout: validate_entry(self, layout)?,
            patch_location: validate_entry(self, patch_location)?,
            patch_index: validate_entry(self, patch_index)?,
            debug_signature: validate_entry(self, debug_signature)?,
            production_signature: validate_entry(self, production_signature)?,
        })
    }

    /// Return whether `self` carries a complete, matching GP104 NVDEC HS bundle.
    pub fn has_gp104_nvdec_hs_bundle(&self) -> bool {
        self.gp104_nvdec_hs_bundle().is_ok()
    }

    /// The record that fills a GP10x role, if present with the expected identity and size.
    pub fn gp10x(&self, role: Gp10xRole) -> Option<Record<'a>> {
        self.role(role.spec())
    }

    /// The record that fills a GP102 role, if present with the expected identity and size.
    pub fn gp102(&self, role: Gp102Role) -> Option<Record<'a>> {
        self.role(role.spec())
    }

    /// Check that every GP102-specific role is present; returns the first missing role.
    /// A complete GP102 container also needs [`Pack::validate_gp10x`].
    pub fn validate_gp102(&self) -> Result<(), Gp102Role> {
        match Gp102Role::ALL
            .iter()
            .find(|role| self.gp102(**role).is_none())
        {
            Some(role) => Err(*role),
            None => Ok(()),
        }
    }

    /// Look a role up the way nvdriver does (by descriptor, or by bundle and tag) and
    /// accept it only with the expected identity, header and stored size.
    fn role(&self, spec: RoleSpec) -> Option<Record<'a>> {
        let record = if spec.bundle == 0 {
            self.descriptor(spec.descriptor)?
        } else {
            self.tagged(spec.bundle, spec.tag)?
        };
        (record.descriptor == spec.descriptor
            && record.bundle == spec.bundle
            && record.tag == spec.tag
            && record.header == spec.header()
            && record.stored.len() == spec.stored_size as usize)
            .then_some(record)
    }

    /// Check that every GP10x role is present; returns the first missing role.
    pub fn validate_gp10x(&self) -> Result<(), Gp10xRole> {
        match Gp10xRole::ALL
            .iter()
            .find(|role| self.gp10x(**role).is_none())
        {
            Some(role) => Err(*role),
            None => Ok(()),
        }
    }
}

/// Identity of one GP10x or GP102 record in the Linux 580.178.04 packs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleSpec {
    pub name: &'static str,
    pub descriptor: u32,
    pub bundle: u32,
    pub tag: u32,
    pub flags: u32,
    pub decoded_size: u32,
    pub stored_size: u32,
}

impl RoleSpec {
    pub fn header(&self) -> Header {
        Header {
            decoded_size: self.decoded_size,
            flags: self.flags,
        }
    }
}

/// The NVIDIA-sourced records the nvdriver Linux GP102 path loads: `gp107-acr.fw`
/// (HS ACR load), `gp107-pmu.fw` (LS PMU/SEC2/DPU/NVDEC for the WPR image) and the
/// `gp10x.fw` legacy-pack records not already in those (PMU HS boot loaders).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gp10xRole {
    AcrLoadImage,
    AcrLoadLayout,
    AcrLoadSigProd,
    AcrLoadSigDebug,
    AcrLoadPatchLocation,
    AcrLoadPatchIndex,
    PmuLsLayout,
    PmuLsImage,
    PmuLsSig,
    Sec2LsImage,
    Sec2LsDesc,
    Sec2LsSig,
    DpuLsImage,
    DpuLsDesc,
    DpuLsSig,
    NvdecLsImage,
    NvdecLsDesc,
    NvdecLsSig,
    PmuHsBlHeader,
    PmuHsBlCode,
    AcrUnloadBlHeader,
    AcrUnloadBlCode,
}

const fn spec(
    name: &'static str,
    descriptor: u32,
    bundle: u32,
    tag: u32,
    flags: u32,
    decoded_size: u32,
    stored_size: u32,
) -> RoleSpec {
    RoleSpec {
        name,
        descriptor,
        bundle,
        tag,
        flags,
        decoded_size,
        stored_size,
    }
}

impl Gp10xRole {
    /// All roles, in the order `tools/stage_pascal_firmware.py` writes them.
    pub const ALL: [Self; 22] = [
        Self::AcrLoadImage,
        Self::AcrLoadLayout,
        Self::AcrLoadSigProd,
        Self::AcrLoadSigDebug,
        Self::AcrLoadPatchLocation,
        Self::AcrLoadPatchIndex,
        Self::PmuLsLayout,
        Self::PmuLsImage,
        Self::PmuLsSig,
        Self::Sec2LsImage,
        Self::Sec2LsDesc,
        Self::Sec2LsSig,
        Self::DpuLsImage,
        Self::DpuLsDesc,
        Self::DpuLsSig,
        Self::NvdecLsImage,
        Self::NvdecLsDesc,
        Self::NvdecLsSig,
        Self::PmuHsBlHeader,
        Self::PmuHsBlCode,
        Self::AcrUnloadBlHeader,
        Self::AcrUnloadBlCode,
    ];

    pub const fn spec(self) -> RoleSpec {
        match self {
            Self::AcrLoadImage => spec(
                "acr_load_image",
                0x114fcb0,
                0x1143150,
                0x23,
                0xb,
                17152,
                7572,
            ),
            Self::AcrLoadLayout => spec("acr_load_layout", 0x114fcc8, 0x1143150, 0x18, 0xb, 36, 27),
            Self::AcrLoadSigProd => {
                spec("acr_load_sig_prod", 0x114fce0, 0x1143150, 0x3d, 0xa, 16, 16)
            }
            Self::AcrLoadSigDebug => spec(
                "acr_load_sig_debug",
                0x114fcf8,
                0x1143150,
                0x39,
                0xa,
                16,
                16,
            ),
            Self::AcrLoadPatchLocation => spec(
                "acr_load_patch_location",
                0x114fd10,
                0x1143150,
                0x3b,
                0xa,
                4,
                4,
            ),
            Self::AcrLoadPatchIndex => spec(
                "acr_load_patch_index",
                0x114fd28,
                0x1143150,
                0x3a,
                0xa,
                4,
                4,
            ),
            Self::PmuLsLayout => spec("pmu_ls_layout", 0x114f680, 0x1143768, 0x12, 0xb, 940, 679),
            Self::PmuLsImage => spec(
                "pmu_ls_image",
                0x114f698,
                0x1143768,
                0x23,
                0xb,
                300288,
                126032,
            ),
            Self::PmuLsSig => spec("pmu_ls_sig", 0x114b120, 0, 0, 0x2, 192, 192),
            Self::Sec2LsImage => spec(
                "sec2_ls_image",
                0x1153af0,
                0x11404c8,
                0x23,
                0xb,
                221440,
                88529,
            ),
            Self::Sec2LsDesc => spec("sec2_ls_desc", 0x1153b08, 0x11404c8, 0x12, 0xb, 656, 322),
            Self::Sec2LsSig => spec("sec2_ls_sig", 0x1153b20, 0x11404c8, 0x27, 0x2, 192, 192),
            Self::DpuLsImage => spec(
                "dpu_ls_image",
                0x114c278,
                0x1146300,
                0x23,
                0xb,
                72960,
                36474,
            ),
            Self::DpuLsDesc => spec("dpu_ls_desc", 0x114c290, 0x1146300, 0x12, 0xb, 660, 345),
            Self::DpuLsSig => spec("dpu_ls_sig", 0x1147a60, 0, 0, 0x2, 192, 192),
            Self::NvdecLsImage => spec("nvdec_ls_image", 0x11471c0, 0, 0, 0xb, 230144, 105082),
            Self::NvdecLsDesc => spec("nvdec_ls_desc", 0x1147190, 0, 0, 0xb, 364, 172),
            Self::NvdecLsSig => spec("nvdec_ls_sig", 0x11475f8, 0, 0, 0x2, 192, 192),
            Self::PmuHsBlHeader => {
                spec("pmu_hs_bl_header", 0x114fad0, 0x1143308, 0x12, 0x2, 24, 24)
            }
            Self::PmuHsBlCode => spec("pmu_hs_bl_code", 0x114fae8, 0x1143308, 0x23, 0xb, 768, 292),
            Self::AcrUnloadBlHeader => spec(
                "acr_unload_bl_header",
                0x114fb00,
                0x11432e0,
                0x12,
                0x2,
                24,
                24,
            ),
            Self::AcrUnloadBlCode => spec(
                "acr_unload_bl_code",
                0x114fb18,
                0x11432e0,
                0x23,
                0xb,
                768,
                303,
            ),
        }
    }
}

/// The GP102 (chip HAL 0x1e) records that replace linux-firmware `nvidia/gp102/*`,
/// from nvdriver's Linux 580.178.04 packs `gp102-gr.fw` (GR netlist, FECS/GPCCS boot
/// loaders, metadata and LSF signatures) and `gp102-r580-l2.fw` (acr/bl, acr/ucode_unload
/// and nvdec/scrubber bundles). The `gp102-r580-l2.fw` pack also carries the acr/unload_bl
/// bundle 0x11432e0; those two records are [`GP102_SHARED_GP10X_ROLES`] and are not
/// repeated here. Only identity and lookup are covered: netlist regions are not parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gp102Role {
    /// GR netlist 0x11482d0: FECS/GPCCS code and data (regions 1/0/3/2) and the
    /// sw_bundle_init/sw_ctx/sw_nonctx/sw_method_init tables (regions 4-7).
    GrNetlist,
    FecsBl,
    /// 24-byte FECS boot-loader metadata (six-word loader descriptor).
    FecsBlDesc,
    FecsSig,
    GpccsBl,
    GpccsBlDesc,
    GpccsSig,
    AcrBlCode,
    AcrBlHeader,
    AcrUnloadImage,
    AcrUnloadLayout,
    AcrUnloadSigProd,
    AcrUnloadSigDebug,
    AcrUnloadPatchLocation,
    AcrUnloadPatchIndex,
    ScrubberImage,
    ScrubberLayout,
    ScrubberPatchLocation,
    ScrubberPatchIndex,
    /// NVDEC HS signature tag 0xd (debug).
    ScrubberSigDebug,
    /// NVDEC HS signature tag 0xe (production).
    ScrubberSigProd,
}

/// Records of `gp102-r580-l2.fw` that are already GP10x roles (acr/unload_bl, bundle 0x11432e0).
pub const GP102_SHARED_GP10X_ROLES: [Gp10xRole; 2] =
    [Gp10xRole::AcrUnloadBlHeader, Gp10xRole::AcrUnloadBlCode];

impl Gp102Role {
    /// All roles, in the order `tools/stage_pascal_firmware.py` writes them after the GP10x roles.
    pub const ALL: [Self; 21] = [
        Self::GrNetlist,
        Self::FecsBl,
        Self::FecsBlDesc,
        Self::FecsSig,
        Self::GpccsBl,
        Self::GpccsBlDesc,
        Self::GpccsSig,
        Self::AcrBlCode,
        Self::AcrBlHeader,
        Self::AcrUnloadImage,
        Self::AcrUnloadLayout,
        Self::AcrUnloadSigProd,
        Self::AcrUnloadSigDebug,
        Self::AcrUnloadPatchLocation,
        Self::AcrUnloadPatchIndex,
        Self::ScrubberImage,
        Self::ScrubberLayout,
        Self::ScrubberPatchLocation,
        Self::ScrubberPatchIndex,
        Self::ScrubberSigDebug,
        Self::ScrubberSigProd,
    ];

    /// The Linux 580.178.04 pack the record comes from.
    pub const fn linux_pack(self) -> &'static str {
        match self {
            Self::GrNetlist
            | Self::FecsBl
            | Self::FecsBlDesc
            | Self::FecsSig
            | Self::GpccsBl
            | Self::GpccsBlDesc
            | Self::GpccsSig => "gp102-gr",
            _ => "gp102-r580-l2",
        }
    }

    pub const fn spec(self) -> RoleSpec {
        match self {
            Self::GrNetlist => spec("gr_netlist", 0x11482d0, 0, 0, 0xb, 90504, 34212),
            Self::FecsBl => spec("fecs_bl", 0x11492f0, 0, 0, 0xb, 512, 200),
            Self::FecsBlDesc => spec("fecs_bl_desc", 0x11493f8, 0, 0, 0x2, 24, 24),
            Self::FecsSig => spec("fecs_sig", 0x1148ae0, 0, 0, 0x2, 192, 192),
            Self::GpccsBl => spec("gpccs_bl", 0x114a478, 0, 0, 0xb, 512, 199),
            Self::GpccsBlDesc => spec("gpccs_bl_desc", 0x114a568, 0, 0, 0x2, 24, 24),
            Self::GpccsSig => spec("gpccs_sig", 0x1149c98, 0, 0, 0x2, 192, 192),
            Self::AcrBlCode => spec("acr_bl_code", 0x1153d60, 0x11401d8, 0x23, 0xb, 768, 303),
            Self::AcrBlHeader => spec("acr_bl_header", 0x1153d78, 0x11401d8, 0x12, 0x2, 24, 24),
            Self::AcrUnloadImage => spec(
                "acr_unload_image",
                0x1152e48,
                0x1140dd8,
                0x23,
                0xb,
                2816,
                1775,
            ),
            Self::AcrUnloadLayout => {
                spec("acr_unload_layout", 0x1152e60, 0x1140dd8, 0x18, 0xb, 36, 25)
            }
            Self::AcrUnloadSigProd => spec(
                "acr_unload_sig_prod",
                0x1152e78,
                0x1140dd8,
                0x3d,
                0xa,
                16,
                16,
            ),
            Self::AcrUnloadSigDebug => spec(
                "acr_unload_sig_debug",
                0x1152e90,
                0x1140dd8,
                0x39,
                0xa,
                16,
                16,
            ),
            Self::AcrUnloadPatchLocation => spec(
                "acr_unload_patch_location",
                0x1152ea8,
                0x1140dd8,
                0x3b,
                0xa,
                4,
                4,
            ),
            Self::AcrUnloadPatchIndex => spec(
                "acr_unload_patch_index",
                0x1152ec0,
                0x1140dd8,
                0x3a,
                0xa,
                4,
                4,
            ),
            Self::ScrubberImage => spec(
                "scrubber_image",
                0x114b318,
                0x1146f18,
                0x23,
                0xb,
                3584,
                2038,
            ),
            Self::ScrubberLayout => {
                spec("scrubber_layout", 0x114b330, 0x1146f18, 0x18, 0xb, 36, 25)
            }
            Self::ScrubberPatchLocation => spec(
                "scrubber_patch_location",
                0x114b348,
                0x1146f18,
                0x31,
                0xa,
                4,
                4,
            ),
            Self::ScrubberPatchIndex => spec(
                "scrubber_patch_index",
                0x114b360,
                0x1146f18,
                0x32,
                0xa,
                4,
                4,
            ),
            Self::ScrubberSigDebug => {
                spec("scrubber_sig_debug", 0x114b378, 0x1146f18, 0xd, 0xa, 16, 16)
            }
            Self::ScrubberSigProd => {
                spec("scrubber_sig_prod", 0x114b390, 0x1146f18, 0xe, 0xa, 16, 16)
            }
        }
    }
}

fn validate_entry<'a>(
    pack: &Pack<'a>,
    spec: Gp104NvdecHsEntrySpec,
) -> Result<Record<'a>, NvdecHsBundleError> {
    let record = pack
        .tagged(GP104_NVDEC_HS_BUNDLE, spec.tag)
        .ok_or(NvdecHsBundleError::MissingTag(spec.tag))?;
    if record.descriptor != spec.descriptor {
        return Err(NvdecHsBundleError::DescriptorMismatch {
            tag: spec.tag,
            expected: spec.descriptor,
            actual: record.descriptor,
        });
    }
    if record.header.decoded_size != spec.decoded_size {
        return Err(NvdecHsBundleError::DecodedSizeMismatch {
            tag: spec.tag,
            expected: spec.decoded_size,
            actual: record.header.decoded_size,
        });
    }
    if record.header.flags != spec.flags {
        return Err(NvdecHsBundleError::FlagsMismatch {
            tag: spec.tag,
            expected: spec.flags,
            actual: record.header.flags,
        });
    }
    Ok(record)
}

/// Firmware selected by the GP104 OBJMSENC HAL for a non-light-secure
/// encoder. The two physical instances share these immutable records.
#[derive(Clone, Copy)]
pub struct Gp104Nvenc<'a> {
    pub image: Record<'a>,
    pub segments: Record<'a>,
}

impl<'a> Gp104Nvenc<'a> {
    /// _nv046393rm dispatches to OBJMSENC+0x218 and +0x230. On GP104 those
    /// getters (_nv046336rm and _nv046326rm) return the direct descriptors;
    /// OBJMSENC+0x248 returns a null auxiliary descriptor.
    pub fn non_light_secure(pack: Pack<'a>, instance: u32) -> Option<Self> {
        if instance > 1 {
            return None;
        }
        let image = pack.descriptor(0x114_aca0)?;
        let segments = pack.descriptor(0x114_add8)?;
        if (image.bundle, image.tag, image.header.decoded_size) != (0, 0, 110_336)
            || (segments.bundle, segments.tag, segments.header.decoded_size) != (0, 0, 236)
        {
            return None;
        }
        Some(Self { image, segments })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    /// Descriptor, bundle, tag, decoded size, flags and stored bytes.
    pub(crate) type Row<'a> = (u32, u32, u32, u32, u32, &'a [u8]);

    pub(crate) fn build(records: &[Row<'_>]) -> Vec<u8> {
        let table_end = PREFIX + RECORD * records.len();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC);
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        bytes.extend_from_slice(&(records.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&[0x5a; 32]);
        let mut payload = Vec::new();
        for (descriptor, bundle, tag, decoded, flags, stored) in records {
            while !(table_end + payload.len()).is_multiple_of(8) {
                payload.push(0);
            }
            let offset = (table_end + payload.len()) as u32;
            for value in [
                *descriptor,
                *bundle,
                *tag,
                *decoded,
                stored.len() as u32,
                *flags,
                offset,
                0,
            ] {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
            bytes.extend_from_slice(&[0xa5; 32]);
            payload.extend_from_slice(stored);
        }
        bytes.extend_from_slice(&payload);
        bytes
    }

    #[test]
    fn lookups_return_the_stored_bytes_and_header() {
        let bytes = build(&[
            (0x114fd58, 0x11430c8, 0x26, 18176, 0xb, &[1, 2, 3]),
            (0x1149410, 0, 0, 4, 0x2, &[9, 8, 7, 6]),
        ]);
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.len(), 2);
        assert!(!pack.is_empty());
        assert_eq!(pack.source_sha256(), &[0x5a; 32]);
        let acr = pack.tagged(0x11430c8, 0x26).unwrap();
        assert_eq!(acr.descriptor, 0x114fd58);
        assert_eq!(acr.stored, &[1, 2, 3]);
        assert_eq!(acr.stored_sha256, &[0xa5; 32]);
        assert_eq!((acr.header.decoded_size, acr.header.flags), (18176, 0xb));
        assert!(acr.header.is_deflated());
        let direct = pack.descriptor(0x1149410).unwrap();
        assert_eq!(direct.stored, &[9, 8, 7, 6]);
        assert!(!direct.header.is_deflated());
        assert!(pack.descriptor(0x1234).is_none());
        assert!(pack.tagged(0x11430c8, 0x24).is_none());
        assert!(pack.record(2).is_none());
        assert_eq!(pack.records().count(), 2);
    }

    #[test]
    fn gp104_nvenc_non_light_secure_validates_instance_and_descriptors() {
        let good = build(&[
            (0x114_aca0, 0, 0, 110_336, 0xb, &[1, 2, 3]),
            (0x114_add8, 0, 0, 236, 0xb, &[4, 5, 6]),
        ]);
        let pack = Pack::parse(&good).unwrap();
        for inst in [0, 1] {
            let fw = Gp104Nvenc::non_light_secure(pack, inst).unwrap();
            assert_eq!(
                (fw.image.descriptor, fw.segments.descriptor),
                (0x114_aca0, 0x114_add8)
            );
        }
        assert!(Gp104Nvenc::non_light_secure(pack, 2).is_none());
        // Missing either descriptor or wrong size/bundle/tag on either descriptor -> None.
        let cases: &[&[Row<'_>]] = &[
            &[(0x114_aca0, 0, 0, 110_336, 0xb, &[1])],
            &[(0x114_add8, 0, 0, 236, 0xb, &[4])],
            &[
                (0x114_aca0, 0, 0, 110_332, 0xb, &[1]),
                (0x114_add8, 0, 0, 236, 0xb, &[4]),
            ],
            &[
                (0x114_aca0, 1, 0, 110_336, 0xb, &[1]),
                (0x114_add8, 0, 0, 236, 0xb, &[4]),
            ],
            &[
                (0x114_aca0, 0, 1, 110_336, 0xb, &[1]),
                (0x114_add8, 0, 0, 236, 0xb, &[4]),
            ],
            &[
                (0x114_aca0, 0, 0, 110_336, 0xb, &[1]),
                (0x114_add8, 0, 0, 232, 0xb, &[4]),
            ],
            &[
                (0x114_aca0, 0, 0, 110_336, 0xb, &[1]),
                (0x114_add8, 1, 0, 236, 0xb, &[4]),
            ],
            &[
                (0x114_aca0, 0, 0, 110_336, 0xb, &[1]),
                (0x114_add8, 0, 1, 236, 0xb, &[4]),
            ],
        ];
        for rows in cases {
            assert!(Gp104Nvenc::non_light_secure(Pack::parse(&build(rows)).unwrap(), 0).is_none());
        }
    }

    #[test]
    fn malformed_containers_are_rejected() {
        let good = build(&[(1, 0, 0, 3, 0xb, &[1, 2, 3])]);
        assert!(Pack::parse(&good).is_ok());
        assert_eq!(Pack::parse(&[]).unwrap_err(), Error::Truncated);
        assert_eq!(Pack::parse(&good[..40]).unwrap_err(), Error::Truncated);
        assert_eq!(Pack::parse(&good[..80]).unwrap_err(), Error::Truncated);
        // Every truncation inside the payload is a bounds failure, never a panic.
        for len in PREFIX + RECORD..good.len() {
            assert_eq!(Pack::parse(&good[..len]).unwrap_err(), Error::Bounds(1));
        }
        let mut bytes = good.clone();
        bytes[0] ^= 1;
        assert_eq!(Pack::parse(&bytes).unwrap_err(), Error::Magic);
        let mut bytes = good.clone();
        bytes[8] = 2;
        assert_eq!(Pack::parse(&bytes).unwrap_err(), Error::Version);
        for count in [0u32, MAX_RECORDS + 1] {
            let mut bytes = good.clone();
            bytes[12..16].copy_from_slice(&count.to_le_bytes());
            assert_eq!(Pack::parse(&bytes).unwrap_err(), Error::RecordCount);
        }
        // A count larger than the table the file holds.
        let mut bytes = good.clone();
        bytes[12..16].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(Pack::parse(&bytes).unwrap_err(), Error::Truncated);
        // Payload past the end, inside the table, and an overflowing range.
        for (offset, stored) in [(good.len() as u32 - 2, 3u32), (48, 3), (u32::MAX, 3)] {
            let mut bytes = good.clone();
            bytes[PREFIX + 16..PREFIX + 20].copy_from_slice(&stored.to_le_bytes());
            bytes[PREFIX + 24..PREFIX + 28].copy_from_slice(&offset.to_le_bytes());
            assert_eq!(Pack::parse(&bytes).unwrap_err(), Error::Bounds(1));
        }
        let duplicate = build(&[(7, 0, 0, 1, 0xb, &[1]), (7, 0, 0, 1, 0xb, &[2])]);
        assert_eq!(Pack::parse(&duplicate).unwrap_err(), Error::Duplicate(7));
        let unequal = build(&[(7, 0, 0, 5, 0x2, &[1])]);
        assert_eq!(Pack::parse(&unequal).unwrap_err(), Error::Size(7));
    }

    fn synthetic(specs: &[RoleSpec]) -> Vec<u8> {
        let payloads: Vec<Vec<u8>> = specs
            .iter()
            .map(|s| std::vec![0x3c; s.stored_size as usize])
            .collect();
        let rows: Vec<Row<'_>> = specs
            .iter()
            .zip(&payloads)
            .map(|(s, payload)| {
                (
                    s.descriptor,
                    s.bundle,
                    s.tag,
                    s.decoded_size,
                    s.flags,
                    payload.as_slice(),
                )
            })
            .collect();
        build(&rows)
    }

    fn gp10x_specs() -> Vec<RoleSpec> {
        Gp10xRole::ALL.iter().map(|role| role.spec()).collect()
    }

    /// Every role in staging order: the 22 GP10x roles, then the 21 GP102 roles.
    fn pascal_specs() -> Vec<RoleSpec> {
        let mut specs = gp10x_specs();
        specs.extend(Gp102Role::ALL.iter().map(|role| role.spec()));
        specs
    }

    fn synthetic_gp10x() -> Vec<u8> {
        synthetic(&gp10x_specs())
    }

    #[test]
    fn gp10x_role_table_is_consistent() {
        for (index, role) in Gp10xRole::ALL.iter().enumerate() {
            let s = role.spec();
            assert!(s.stored_size <= s.decoded_size, "{}", s.name);
            assert_eq!(
                s.flags & 1 == 0,
                s.stored_size == s.decoded_size,
                "{}",
                s.name
            );
            assert_eq!(s.bundle == 0, s.tag == 0, "{}", s.name);
            for other in &Gp10xRole::ALL[..index] {
                let o = other.spec();
                assert_ne!(o.descriptor, s.descriptor);
                assert_ne!(o.name, s.name);
                if s.bundle != 0 {
                    assert!(o.bundle != s.bundle || o.tag != s.tag);
                }
            }
        }
    }

    #[test]
    fn gp10x_roles_resolve_in_a_complete_container() {
        let bytes = synthetic_gp10x();
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.validate_gp10x(), Ok(()));
        for role in Gp10xRole::ALL {
            let record = pack.gp10x(role).unwrap();
            assert_eq!(record.descriptor, role.spec().descriptor);
        }
        // The two identical 24-byte loader headers resolve by bundle, not by content.
        assert_eq!(
            pack.gp10x(Gp10xRole::PmuHsBlHeader).unwrap().descriptor,
            0x114fad0
        );
        assert_eq!(
            pack.gp10x(Gp10xRole::AcrUnloadBlHeader).unwrap().descriptor,
            0x114fb00
        );
    }

    #[test]
    fn gp10x_validation_reports_missing_or_altered_roles() {
        // Drop the last role: the container still parses but is incomplete.
        let rows: Vec<Vec<u8>> = Gp10xRole::ALL[..21]
            .iter()
            .map(|role| std::vec![0; role.spec().stored_size as usize])
            .collect();
        let table: Vec<Row<'_>> = Gp10xRole::ALL[..21]
            .iter()
            .zip(&rows)
            .map(|(role, payload)| {
                let s = role.spec();
                (
                    s.descriptor,
                    s.bundle,
                    s.tag,
                    s.decoded_size,
                    s.flags,
                    payload.as_slice(),
                )
            })
            .collect();
        let bytes = build(&table);
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.validate_gp10x(), Err(Gp10xRole::AcrUnloadBlCode));

        // Wrong decoded size on the PMU LS image.
        let mut bytes = synthetic_gp10x();
        let index = Gp10xRole::ALL
            .iter()
            .position(|role| *role == Gp10xRole::PmuLsImage)
            .unwrap();
        let at = PREFIX + RECORD * index + 12;
        bytes[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
        let pack = Pack::parse(&bytes).unwrap();
        assert!(pack.gp10x(Gp10xRole::PmuLsImage).is_none());
        assert_eq!(pack.validate_gp10x(), Err(Gp10xRole::PmuLsImage));
    }

    #[test]
    fn pascal_role_tables_are_consistent_across_gp10x_and_gp102() {
        let specs = pascal_specs();
        assert_eq!(specs.len(), 43);
        for (index, s) in specs.iter().enumerate() {
            assert!(s.stored_size <= s.decoded_size, "{}", s.name);
            assert_eq!(
                s.flags & 1 == 0,
                s.stored_size == s.decoded_size,
                "{}",
                s.name
            );
            assert_eq!(s.bundle == 0, s.tag == 0, "{}", s.name);
            // One container holds both sets: descriptors, names and (bundle, tag)
            // pairs must stay unique so every lookup matches its Linux pack.
            for o in &specs[..index] {
                assert_ne!(o.descriptor, s.descriptor, "{}", s.name);
                assert_ne!(o.name, s.name);
                if s.bundle != 0 {
                    assert!(o.bundle != s.bundle || o.tag != s.tag, "{}", s.name);
                }
            }
        }
        // Linux pack membership: gp102-gr.fw has 7 records, gp102-r580-l2.fw has 16
        // (14 GP102 roles plus the two shared acr/unload_bl records).
        let count = |pack: &str| {
            Gp102Role::ALL
                .iter()
                .filter(|role| role.linux_pack() == pack)
                .count()
        };
        assert_eq!(count("gp102-gr"), 7);
        assert_eq!(count("gp102-r580-l2") + GP102_SHARED_GP10X_ROLES.len(), 16);
        for role in GP102_SHARED_GP10X_ROLES {
            assert_eq!(role.spec().bundle, 0x11432e0);
        }
        // Bundle tag sets equal the archive groups the Linux extractor reads
        // (GP102_L2_BUNDLES: 0x11401d8 x2, 0x1140dd8 x6, 0x1146f18 x6).
        for (bundle, entries) in [(0x11401d8, 2), (0x1140dd8, 6), (0x1146f18, 6)] {
            let members = Gp102Role::ALL
                .iter()
                .filter(|role| role.spec().bundle == bundle)
                .count();
            assert_eq!(members, entries, "bundle {bundle:#x}");
        }
    }

    #[test]
    fn gp102_roles_resolve_in_a_complete_container() {
        let bytes = synthetic(&pascal_specs());
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.len(), 43);
        assert_eq!(pack.validate_gp10x(), Ok(()));
        assert_eq!(pack.validate_gp102(), Ok(()));
        for role in Gp102Role::ALL {
            let s = role.spec();
            let record = pack.gp102(role).unwrap();
            assert_eq!(record.descriptor, s.descriptor);
            // Same record through either Linux lookup path.
            if s.bundle == 0 {
                assert_eq!(
                    pack.descriptor(s.descriptor).unwrap().descriptor,
                    s.descriptor
                );
            } else {
                assert_eq!(
                    pack.tagged(s.bundle, s.tag).unwrap().descriptor,
                    s.descriptor
                );
            }
        }
        // The three zero patch-index words share content; each resolves by its own bundle.
        assert_eq!(
            pack.gp10x(Gp10xRole::AcrLoadPatchIndex).unwrap().descriptor,
            0x114fd28
        );
        assert_eq!(
            pack.gp102(Gp102Role::AcrUnloadPatchIndex)
                .unwrap()
                .descriptor,
            0x1152ec0
        );
        assert_eq!(
            pack.gp102(Gp102Role::ScrubberPatchIndex)
                .unwrap()
                .descriptor,
            0x114b360
        );
        // NVDEC HS signatures: 0xe production, 0xd debug.
        assert_eq!(
            pack.tagged(0x1146f18, 0xe).unwrap().descriptor,
            Gp102Role::ScrubberSigProd.spec().descriptor
        );
    }

    #[test]
    fn gp102_validation_reports_missing_or_altered_roles() {
        // A step-2 container (GP10x roles only) is complete for GP10x but not for GP102.
        let bytes = synthetic_gp10x();
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.validate_gp10x(), Ok(()));
        assert_eq!(pack.validate_gp102(), Err(Gp102Role::GrNetlist));

        // Drop the last GP102 role.
        let specs = pascal_specs();
        let bytes = synthetic(&specs[..specs.len() - 1]);
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.validate_gp10x(), Ok(()));
        assert_eq!(pack.validate_gp102(), Err(Gp102Role::ScrubberSigProd));

        // Wrong stored size on the netlist, wrong flags on the unload layout,
        // and a scrubber signature filed under the other tag.
        let netlist = specs
            .iter()
            .position(|s| s.descriptor == Gp102Role::GrNetlist.spec().descriptor)
            .unwrap();
        let mut bad = specs.clone();
        bad[netlist].stored_size -= 1;
        let bytes = synthetic(&bad);
        let pack = Pack::parse(&bytes).unwrap();
        assert!(pack.gp102(Gp102Role::GrNetlist).is_none());
        assert_eq!(pack.validate_gp102(), Err(Gp102Role::GrNetlist));

        let layout = specs
            .iter()
            .position(|s| s.descriptor == Gp102Role::AcrUnloadLayout.spec().descriptor)
            .unwrap();
        let mut bytes = synthetic(&specs);
        let at = PREFIX + RECORD * layout + 20;
        bytes[at..at + 4].copy_from_slice(&0x9u32.to_le_bytes());
        let pack = Pack::parse(&bytes).unwrap();
        assert_eq!(pack.validate_gp102(), Err(Gp102Role::AcrUnloadLayout));

        let prod = specs
            .iter()
            .position(|s| s.descriptor == Gp102Role::ScrubberSigProd.spec().descriptor)
            .unwrap();
        let mut bytes = synthetic(&specs);
        let at = PREFIX + RECORD * prod + 8;
        bytes[at..at + 4].copy_from_slice(&0xfu32.to_le_bytes());
        let pack = Pack::parse(&bytes).unwrap();
        assert!(pack.gp102(Gp102Role::ScrubberSigProd).is_none());
        assert!(pack.gp102(Gp102Role::ScrubberSigDebug).is_some());
        assert_eq!(pack.validate_gp102(), Err(Gp102Role::ScrubberSigProd));
    }

    /// Parses a container staged by `tools/stage_pascal_firmware.py` from a real
    /// `nvlddmkm.sys`. Skipped unless `NV_WIN_PASCAL_FIRMWARE` names the file.
    #[test]
    fn staged_container_from_env_parses_and_holds_every_pascal_role() {
        let Some(path) = std::env::var_os("NV_WIN_PASCAL_FIRMWARE") else {
            std::eprintln!("NV_WIN_PASCAL_FIRMWARE unset; skipping");
            return;
        };
        let bytes = std::fs::read(path).unwrap();
        let pack = Pack::parse(&bytes).unwrap();
        let specs = pascal_specs();
        assert_eq!(pack.len() as usize, specs.len());
        assert_eq!(pack.validate_gp10x(), Ok(()));
        assert_eq!(pack.validate_gp102(), Ok(()));
        for (index, s) in specs.iter().enumerate() {
            let record = pack.record(index as u32).unwrap();
            assert_eq!(record.descriptor, s.descriptor, "{}", s.name);
            assert_eq!(record.header, s.header(), "{}", s.name);
            assert_eq!(record.stored.len(), s.stored_size as usize, "{}", s.name);
            let offset = record.stored.as_ptr() as usize - bytes.as_ptr() as usize;
            assert_eq!(offset % 8, 0, "{}", s.name);
        }
        // The netlist stays packed (raw DEFLATE); it is not parsed in this crate yet.
        let netlist = pack.gp102(Gp102Role::GrNetlist).unwrap();
        assert!(netlist.header.is_deflated());
        std::eprintln!(
            "staged container: {} records, source sha256 prefix {:02x}{:02x}{:02x}{:02x}",
            pack.len(),
            pack.source_sha256()[0],
            pack.source_sha256()[1],
            pack.source_sha256()[2],
            pack.source_sha256()[3]
        );
    }

    fn gp104_nvdec_hs_test_rows() -> [Row<'static>; 6] {
        [
            (
                0x114_b318,
                GP104_NVDEC_HS_BUNDLE,
                0x23,
                3584,
                0xb,
                &[0x11; 16],
            ),
            (0x114_b330, GP104_NVDEC_HS_BUNDLE, 0x18, 36, 0xb, &[0x22; 8]),
            (
                0x114_b348,
                GP104_NVDEC_HS_BUNDLE,
                0x31,
                4,
                0xa,
                &[0x00, 0x0d, 0x00, 0x00],
            ),
            (0x114_b360, GP104_NVDEC_HS_BUNDLE, 0x32, 4, 0xa, &[0x00; 4]),
            (
                0x114_b378,
                GP104_NVDEC_HS_BUNDLE,
                0x0d,
                16,
                0xa,
                &[0xdd; 16],
            ),
            (
                0x114_b390,
                GP104_NVDEC_HS_BUNDLE,
                0x0e,
                16,
                0xa,
                &[0xee; 16],
            ),
        ]
    }

    #[test]
    fn gp104_nvdec_hs_bundle_resolves_all_six_descriptors() {
        let rows = gp104_nvdec_hs_test_rows();
        let bytes = build(&rows);
        let pack = Pack::parse(&bytes).unwrap();
        assert!(pack.has_gp104_nvdec_hs_bundle());

        let bundle = pack.gp104_nvdec_hs_bundle().unwrap();
        let via_select = Gp104NvdecHsBundle::select(&pack).unwrap();
        let selected = [
            (bundle.image, via_select.image),
            (bundle.layout, via_select.layout),
            (bundle.patch_location, via_select.patch_location),
            (bundle.patch_index, via_select.patch_index),
            (bundle.debug_signature, via_select.debug_signature),
            (bundle.production_signature, via_select.production_signature),
        ];
        for ((rec, sel), spec) in selected.into_iter().zip(GP104_NVDEC_HS_ENTRIES) {
            assert_eq!(rec.bundle, GP104_NVDEC_HS_BUNDLE);
            assert_eq!(rec.tag, spec.tag);
            assert_eq!(rec.descriptor, spec.descriptor);
            assert_eq!(rec.header.decoded_size, spec.decoded_size);
            assert_eq!(rec.header.flags, spec.flags);
            assert_eq!(sel.descriptor, rec.descriptor);
        }
        assert_eq!(
            crate::le::idx::u32(bundle.patch_location.stored, 0),
            GP104_NVDEC_HS_PATCH_LOCATION
        );
        assert_eq!(
            crate::le::idx::u32(bundle.patch_index.stored, 0),
            GP104_NVDEC_HS_PATCH_INDEX
        );
        assert!(Gp104NvdecHsBundle::is_valid_layout_header(
            GP104_NVDEC_HS_LAYOUT
        ));
        for idx in 0..GP104_NVDEC_HS_LAYOUT.len() {
            let mut bad = GP104_NVDEC_HS_LAYOUT;
            bad[idx] ^= 0x10;
            assert!(!Gp104NvdecHsBundle::is_valid_layout_header(bad));
        }
    }

    #[test]
    fn gp104_nvdec_hs_bundle_rejects_missing_or_mismatched_records() {
        let base = gp104_nvdec_hs_test_rows();
        for missing_idx in 0..base.len() {
            let mut rows = Vec::new();
            for (idx, row) in base.iter().enumerate() {
                if idx != missing_idx {
                    rows.push(*row);
                }
            }
            let bytes = build(&rows);
            let pack = Pack::parse(&bytes).unwrap();
            assert!(!pack.has_gp104_nvdec_hs_bundle());
            assert_eq!(
                pack.gp104_nvdec_hs_bundle().err(),
                Some(NvdecHsBundleError::MissingTag(base[missing_idx].2))
            );
        }

        for (idx, spec) in GP104_NVDEC_HS_ENTRIES.into_iter().enumerate() {
            let mut rows = base;
            rows[idx].0 ^= 0x4;
            let bytes = build(&rows);
            let pack = Pack::parse(&bytes).unwrap();
            assert!(!pack.has_gp104_nvdec_hs_bundle());
            assert_eq!(
                pack.gp104_nvdec_hs_bundle().err(),
                Some(NvdecHsBundleError::DescriptorMismatch {
                    tag: spec.tag,
                    expected: spec.descriptor,
                    actual: rows[idx].0,
                })
            );

            let mut rows = base;
            let bad_size = spec.decoded_size + 4;
            let bad_stored = [0x77; 20];
            rows[idx].3 = bad_size;
            if spec.flags & 1 == 0 {
                rows[idx].5 = &bad_stored[..bad_size as usize];
            }
            let bytes = build(&rows);
            let pack = Pack::parse(&bytes).unwrap();
            assert_eq!(
                pack.gp104_nvdec_hs_bundle().err(),
                Some(NvdecHsBundleError::DecodedSizeMismatch {
                    tag: spec.tag,
                    expected: spec.decoded_size,
                    actual: bad_size,
                })
            );

            let mut rows = base;
            let bad_flags = spec.flags | 0x4;
            rows[idx].4 = bad_flags;
            let bytes = build(&rows);
            let pack = Pack::parse(&bytes).unwrap();
            assert_eq!(
                pack.gp104_nvdec_hs_bundle().err(),
                Some(NvdecHsBundleError::FlagsMismatch {
                    tag: spec.tag,
                    expected: spec.flags,
                    actual: bad_flags,
                })
            );
        }
    }

    #[test]
    fn gp104_nvdec_hs_bundle_ignores_other_bundles_in_pack() {
        let gv100_only = build(&[
            (0x114_b3a8, 0x114_6eb0, 0x23, 3840, 0xb, &[1; 8]),
            (0x114_b3c0, 0x114_6eb0, 0x18, 36, 0xb, &[2; 8]),
            (0x114_b3d8, 0x114_6eb0, 0x31, 4, 0xa, &[0, 0xe, 0, 0]),
            (0x114_b3f0, 0x114_6eb0, 0x32, 4, 0xa, &[0; 4]),
            (0x114_b408, 0x114_6eb0, 0x0d, 16, 0xa, &[3; 16]),
            (0x114_b420, 0x114_6eb0, 0x0e, 16, 0xa, &[4; 16]),
            (0x114_b798, 0x114_6be8, 0x23, 3584, 0xb, &[5; 8]),
            (0x114_b7b0, 0x114_6be8, 0x18, 36, 0xb, &[6; 8]),
            (0x114_b7c8, 0x114_6be8, 0x31, 4, 0xa, &[0, 0xd, 0, 0]),
            (0x114_b7e0, 0x114_6be8, 0x32, 4, 0xa, &[0; 4]),
            (0x114_b7f8, 0x114_6be8, 0x0d, 16, 0xa, &[7; 16]),
            (0x114_b810, 0x114_6be8, 0x0e, 16, 0xa, &[8; 16]),
        ]);
        let pack = Pack::parse(&gv100_only).unwrap();
        assert!(!pack.has_gp104_nvdec_hs_bundle());
        assert_eq!(
            pack.gp104_nvdec_hs_bundle().err(),
            Some(NvdecHsBundleError::MissingTag(0x23))
        );

        let mut mixed_rows = Vec::from([
            (0x114_b3a8, 0x114_6eb0, 0x23, 3840, 0xb, &[1u8; 8][..]),
            (0x114_b798, 0x114_6be8, 0x23, 3584, 0xb, &[5u8; 8][..]),
            (0x114_7220, 0, 0, 4, 0xa, &[9u8; 4][..]),
        ]);
        mixed_rows.extend_from_slice(&gp104_nvdec_hs_test_rows());
        let mixed = build(&mixed_rows);
        let pack = Pack::parse(&mixed).unwrap();
        let bundle = pack.gp104_nvdec_hs_bundle().unwrap();
        assert_eq!(bundle.image.descriptor, 0x114_b318);
        assert_eq!(bundle.layout.descriptor, 0x114_b330);
        assert_eq!(bundle.patch_location.descriptor, 0x114_b348);
        assert_eq!(bundle.patch_index.descriptor, 0x114_b360);
        assert_eq!(bundle.debug_signature.descriptor, 0x114_b378);
        assert_eq!(bundle.production_signature.descriptor, 0x114_b390);
    }
}
