//! Clean-room Windows WDDM and NVIDIA RM wire layouts (`nv-win-abi`).
//! Mirrors `nvdriver/src/common/abi` (`nv-rs-abi`): `#![no_std]`, `#![forbid(unsafe_code)]`.
//! Pointer-shaped fields are opaque integers; codecs never dereference caller addresses.
#![no_std]
#![forbid(unsafe_code)]

pub mod wddm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireError {
    Length { expected: usize, actual: usize },
}

pub trait Wire: Sized {
    const SIZE: usize;
    fn decode(bytes: &[u8]) -> Result<Self, WireError>;
    fn encode(&self, bytes: &mut [u8]) -> Result<(), WireError>;
}

pub(crate) fn check(bytes: &[u8], expected: usize) -> Result<(), WireError> {
    if bytes.len() == expected {
        Ok(())
    } else {
        Err(WireError::Length {
            expected,
            actual: bytes.len(),
        })
    }
}

/// Panic-free little-endian wire byte helpers whose bulk zero/copy avoid LLVM `memset`/`memcpy`
/// lowering in `#![no_std]` kernel builds (mirroring `nv_win_core::le::idx`).
pub(crate) mod wire {
    #[inline]
    pub fn u16(bytes: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([bytes[off], bytes[off + 1]])
    }

    #[inline]
    pub fn u32(bytes: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    }

    #[inline]
    pub fn u64(bytes: &[u8], off: usize) -> u64 {
        u64::from_le_bytes([
            bytes[off],
            bytes[off + 1],
            bytes[off + 2],
            bytes[off + 3],
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ])
    }

    #[inline]
    pub fn put_u16(bytes: &mut [u8], off: usize, v: u16) {
        let b = v.to_le_bytes();
        bytes[off] = b[0];
        bytes[off + 1] = b[1];
    }

    #[inline]
    pub fn put_u32(bytes: &mut [u8], off: usize, v: u32) {
        let b = v.to_le_bytes();
        bytes[off] = b[0];
        bytes[off + 1] = b[1];
        bytes[off + 2] = b[2];
        bytes[off + 3] = b[3];
    }

    #[inline]
    pub fn put_u64(bytes: &mut [u8], off: usize, v: u64) {
        let b = v.to_le_bytes();
        let mut i = 0;
        while i < 8 {
            bytes[off + i] = b[i];
            i += 1;
        }
    }

    /// Zero every byte of `dst` through `black_box` so kernel builds never lower to `memset`.
    #[inline(never)]
    pub fn zero(dst: &mut [u8]) {
        let word = core::hint::black_box(0u64).to_ne_bytes();
        let (words, tail) = dst.as_chunks_mut::<8>();
        for chunk in words {
            *chunk = word;
        }
        for byte in tail {
            *byte = core::hint::black_box(0);
        }
    }

    /// Copy `min(dst.len(), src.len())` bytes through `black_box` so kernel builds never lower to `memcpy`.
    #[inline(never)]
    pub fn copy(dst: &mut [u8], src: &[u8]) {
        let n = dst.len().min(src.len());
        let zero = core::hint::black_box(0u64);
        let (dst_words, dst_tail) = dst[..n].as_chunks_mut::<8>();
        let (src_words, src_tail) = src[..n].as_chunks::<8>();
        for (d, s) in dst_words.iter_mut().zip(src_words) {
            *d = (u64::from_ne_bytes(*s) ^ zero).to_ne_bytes();
        }
        for (d, s) in dst_tail.iter_mut().zip(src_tail) {
            *d = *s ^ zero as u8;
        }
    }
}

/// NVIDIA RM status codes (aligned 1:1 with `nv-rs-abi::NvStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct NvStatus(pub u32);

impl NvStatus {
    pub const OK: Self = Self(0);
    pub const BUFFER_TOO_SMALL: Self = Self(0x02);
    // 621.47 1401ba10e: a wait on a GPU that is gone ends with this.
    pub const GPU_IS_LOST: Self = Self(0x0f);
    pub const INSUFFICIENT_RESOURCES: Self = Self(0x1a);
    pub const INVALID_ARGUMENT: Self = Self(0x1f);
    pub const INVALID_CLASS: Self = Self(0x22);
    // 621.01 1401c4efc and 1401c4d6e translate a client lookup failure.
    pub const INVALID_CLIENT: Self = Self(0x23);
    pub const INVALID_DATA: Self = Self(0x25);
    pub const INVALID_LOCK_STATE: Self = Self(0x2f);
    pub const INVALID_OBJECT_HANDLE: Self = Self(0x33);
    // 14027bc87 returns this for a missing object, independently of class.
    pub const OBJECT_NOT_FOUND: Self = Self(0x57);
    pub const NOT_SUPPORTED: Self = Self(0x56);
    // 621.47 1401ba3cc / 1401ba91d: GSP-RM is marked fatal.
    pub const RESET_REQUIRED: Self = Self(0x62);
    pub const STATE_IN_USE: Self = Self(0x63);
    pub const TIMEOUT: Self = Self(0x65);
}

/// Windows NT kernel `NTSTATUS` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct NtStatus(pub i32);

impl NtStatus {
    pub const SUCCESS: Self = Self(0x0000_0000_u32 as i32);
    pub const PENDING: Self = Self(0x0000_0103_u32 as i32);
    pub const UNSUCCESSFUL: Self = Self(0xC000_0001_u32 as i32);
    pub const NOT_IMPLEMENTED: Self = Self(0xC000_0002_u32 as i32);
    pub const INVALID_HANDLE: Self = Self(0xC000_0008_u32 as i32);
    pub const INVALID_PARAMETER: Self = Self(0xC000_000D_u32 as i32);
    pub const NO_SUCH_DEVICE: Self = Self(0xC000_000E_u32 as i32);
    pub const INVALID_DEVICE_REQUEST: Self = Self(0xC000_0010_u32 as i32);
    pub const ACCESS_DENIED: Self = Self(0xC000_0022_u32 as i32);
    pub const NO_MEMORY: Self = Self(0xC000_0017_u32 as i32);
    pub const ILLEGAL_INSTRUCTION: Self = Self(0xC000_001D_u32 as i32);
    pub const PRIVILEGED_INSTRUCTION: Self = Self(0xC000_0096_u32 as i32);
    pub const GRAPHICS_DRIVER_MISMATCH: Self = Self(0xC01E_0009_u32 as i32);
    pub const BUFFER_TOO_SMALL: Self = Self(0xC000_0023_u32 as i32);
    pub const REVISION_MISMATCH: Self = Self(0xC000_0059_u32 as i32);
    pub const INSUFFICIENT_RESOURCES: Self = Self(0xC000_009A_u32 as i32);
    pub const NOT_SUPPORTED: Self = Self(0xC000_00BB_u32 as i32);
    pub const DEVICE_REMOVED: Self = Self(0xC000_02B6_u32 as i32);

    pub const fn is_success(self) -> bool {
        self.0 >= 0
    }

    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Restrict the outer DxgkDdiEscape return code after RM dispatch.
    /// 621.01 0x1418900c3..0x14189017e preserves nonnegative results
    /// and five specific failures. This does not alter the payload status.
    pub const fn for_escape(self) -> Self {
        match self {
            Self::INVALID_PARAMETER
            | Self::NO_MEMORY
            | Self::ILLEGAL_INSTRUCTION
            | Self::PRIVILEGED_INSTRUCTION
            | Self::GRAPHICS_DRIVER_MISMATCH => self,
            other if other.is_success() => other,
            _ => Self::ILLEGAL_INSTRUCTION,
        }
    }

    pub const fn from_nv_status(status: NvStatus) -> Self {
        match status {
            NvStatus::OK => Self::SUCCESS,
            NvStatus::INSUFFICIENT_RESOURCES => Self::INSUFFICIENT_RESOURCES,
            NvStatus::INVALID_ARGUMENT
            | NvStatus::INVALID_CLASS
            | NvStatus::INVALID_CLIENT
            | NvStatus::INVALID_OBJECT_HANDLE => Self::INVALID_PARAMETER,
            NvStatus::NOT_SUPPORTED => Self::NOT_SUPPORTED,
            _ => Self::UNSUCCESSFUL,
        }
    }
}

/// Windows target driver version string (aligned with 621.47 R620 primary baseline).
pub const DRIVER_VERSION: &[u8] = b"621.47";

/// `FILEVERSION` of the kernel driver: `20.0.16.2147` for `621.47`.
///
/// dxgkrnl returns it for `KMTQAITYPE_KMD_DRIVER_VERSION`, and NVML shows its last five digits as
/// the driver version.
///
/// The stock file starts with 32, but this one must stay below 21. From 21 on, in this version or
/// in the INF `DriverVer`, dxgkrnl refuses to start the adapter (code 31, `0xC0000182`) unless all
/// four numbers of both are equal, and the INF carries the build number of this project.
pub const KMD_FILE_VERSION: [u16; 4] = kmd_file_version(DRIVER_VERSION);

const fn kmd_file_version(version: &[u8]) -> [u16; 4] {
    assert!(version.len() == 6 && version[3] == b'.');
    let mut digits = [0; 6];
    let mut i = 0;
    while i < 6 {
        if i != 3 {
            assert!(version[i].is_ascii_digit());
            digits[i] = (version[i] - b'0') as u16;
        }
        i += 1;
    }
    let [_, tens, ones, _, tenths, hundredths] = digits;
    // 621.47 -> 6|2147: the first digit follows the 1 of the third field.
    [
        20,
        0,
        10 + digits[0],
        tens * 1000 + ones * 100 + tenths * 10 + hundredths,
    ]
}

/// PCI location and device identity (layout-compatible with `nv-rs-abi::PciInfo`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct PciInfo {
    pub domain: u32,
    pub bus: u8,
    pub slot: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
}

impl Wire for PciInfo {
    const SIZE: usize = 12;

    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        check(bytes, Self::SIZE)?;
        Ok(Self {
            domain: wire::u32(bytes, 0),
            bus: bytes[4],
            slot: bytes[5],
            function: bytes[6],
            vendor_id: wire::u16(bytes, 8),
            device_id: wire::u16(bytes, 10),
        })
    }

    fn encode(&self, bytes: &mut [u8]) -> Result<(), WireError> {
        check(bytes, Self::SIZE)?;
        wire::zero(bytes);
        wire::put_u32(bytes, 0, self.domain);
        bytes[4] = self.bus;
        bytes[5] = self.slot;
        bytes[6] = self.function;
        wire::put_u16(bytes, 8, self.vendor_id);
        wire::put_u16(bytes, 10, self.device_id);
        Ok(())
    }
}

/// RM control parameter block (32 bytes, layout-compatible with `nv-rs-abi::RmControl`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RmControl {
    pub h_client: u32,
    pub h_object: u32,
    pub cmd: u32,
    pub flags: u32,
    pub params: u64,
    pub params_size: u32,
    pub status: u32,
}

impl Wire for RmControl {
    const SIZE: usize = 32;

    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        check(bytes, Self::SIZE)?;
        Ok(Self {
            h_client: wire::u32(bytes, 0),
            h_object: wire::u32(bytes, 4),
            cmd: wire::u32(bytes, 8),
            flags: wire::u32(bytes, 12),
            params: wire::u64(bytes, 16),
            params_size: wire::u32(bytes, 24),
            status: wire::u32(bytes, 28),
        })
    }

    fn encode(&self, bytes: &mut [u8]) -> Result<(), WireError> {
        check(bytes, Self::SIZE)?;
        wire::zero(bytes);
        wire::put_u32(bytes, 0, self.h_client);
        wire::put_u32(bytes, 4, self.h_object);
        wire::put_u32(bytes, 8, self.cmd);
        wire::put_u32(bytes, 12, self.flags);
        wire::put_u64(bytes, 16, self.params);
        wire::put_u32(bytes, 24, self.params_size);
        wire::put_u32(bytes, 28, self.status);
        Ok(())
    }
}

/// RM allocation parameter block (48 bytes, layout-compatible with `nv-rs-abi::RmAlloc`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RmAlloc {
    pub h_root: u32,
    pub h_parent: u32,
    pub h_new: u32,
    pub class: u32,
    pub params: u64,
    pub rights: u64,
    pub params_size: u32,
    pub flags: u32,
    pub status: u32,
}

impl Wire for RmAlloc {
    const SIZE: usize = 48;

    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        check(bytes, Self::SIZE)?;
        Ok(Self {
            h_root: wire::u32(bytes, 0),
            h_parent: wire::u32(bytes, 4),
            h_new: wire::u32(bytes, 8),
            class: wire::u32(bytes, 12),
            params: wire::u64(bytes, 16),
            rights: wire::u64(bytes, 24),
            params_size: wire::u32(bytes, 32),
            flags: wire::u32(bytes, 36),
            status: wire::u32(bytes, 40),
        })
    }

    fn encode(&self, bytes: &mut [u8]) -> Result<(), WireError> {
        check(bytes, Self::SIZE)?;
        wire::zero(bytes);
        wire::put_u32(bytes, 0, self.h_root);
        wire::put_u32(bytes, 4, self.h_parent);
        wire::put_u32(bytes, 8, self.h_new);
        wire::put_u32(bytes, 12, self.class);
        wire::put_u64(bytes, 16, self.params);
        wire::put_u64(bytes, 24, self.rights);
        wire::put_u32(bytes, 32, self.params_size);
        wire::put_u32(bytes, 36, self.flags);
        wire::put_u32(bytes, 40, self.status);
        Ok(())
    }
}

/// RM free parameter block (16 bytes, layout-compatible with `nv-rs-abi::RmFree`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RmFree {
    pub h_root: u32,
    pub h_parent: u32,
    pub h_object: u32,
    pub status: u32,
}

impl Wire for RmFree {
    const SIZE: usize = 16;

    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        check(bytes, Self::SIZE)?;
        Ok(Self {
            h_root: wire::u32(bytes, 0),
            h_parent: wire::u32(bytes, 4),
            h_object: wire::u32(bytes, 8),
            status: wire::u32(bytes, 12),
        })
    }

    fn encode(&self, bytes: &mut [u8]) -> Result<(), WireError> {
        check(bytes, Self::SIZE)?;
        wire::zero(bytes);
        wire::put_u32(bytes, 0, self.h_root);
        wire::put_u32(bytes, 4, self.h_parent);
        wire::put_u32(bytes, 8, self.h_object);
        wire::put_u32(bytes, 12, self.status);
        Ok(())
    }
}

/// RM API version check payload (72 bytes, layout-compatible with `nv-rs-abi::RmApiVersion`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RmApiVersion {
    pub cmd: u32,
    pub reply: u32,
    pub version_string: [u8; 64],
}

impl Wire for RmApiVersion {
    const SIZE: usize = 72;

    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        check(bytes, Self::SIZE)?;
        let mut version_string = [0u8; 64];
        wire::copy(&mut version_string, &bytes[8..72]);
        Ok(Self {
            cmd: wire::u32(bytes, 0),
            reply: wire::u32(bytes, 4),
            version_string,
        })
    }

    fn encode(&self, bytes: &mut [u8]) -> Result<(), WireError> {
        check(bytes, Self::SIZE)?;
        wire::put_u32(bytes, 0, self.cmd);
        wire::put_u32(bytes, 4, self.reply);
        wire::copy(&mut bytes[8..72], &self.version_string);
        Ok(())
    }
}

/// Legacy RM ioctl request numbers matching `nv-rs-abi`.
pub const RM_CONTROL_IOCTL: u32 = 0xc020_462a;
pub const RM_ALLOC_IOCTL: u32 = 0xc030_462b;
pub const RM_FREE_IOCTL: u32 = 0xc010_4629;

/// Card inventory record (72 bytes, layout-compatible with `nv-rs-abi::CardInfo`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct CardInfo {
    pub valid: u8,
    pub pci_info: PciInfo,
    pub gpu_id: u32,
    pub interrupt_line: u16,
    pub reg_address: u64,
    pub reg_size: u64,
    pub fb_address: u64,
    pub fb_size: u64,
    pub minor_number: u32,
    pub dev_name: [u8; 10],
}

impl Wire for CardInfo {
    const SIZE: usize = 72;

    fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        check(bytes, Self::SIZE)?;
        let mut dev_name = [0u8; 10];
        wire::copy(&mut dev_name, &bytes[60..70]);
        Ok(Self {
            valid: bytes[0],
            pci_info: PciInfo::decode(&bytes[4..16])?,
            gpu_id: wire::u32(bytes, 16),
            interrupt_line: wire::u16(bytes, 20),
            reg_address: wire::u64(bytes, 24),
            reg_size: wire::u64(bytes, 32),
            fb_address: wire::u64(bytes, 40),
            fb_size: wire::u64(bytes, 48),
            minor_number: wire::u32(bytes, 56),
            dev_name,
        })
    }

    fn encode(&self, bytes: &mut [u8]) -> Result<(), WireError> {
        check(bytes, Self::SIZE)?;
        wire::zero(bytes);
        bytes[0] = self.valid;
        self.pci_info.encode(&mut bytes[4..16])?;
        wire::put_u32(bytes, 16, self.gpu_id);
        wire::put_u16(bytes, 20, self.interrupt_line);
        wire::put_u64(bytes, 24, self.reg_address);
        wire::put_u64(bytes, 32, self.reg_size);
        wire::put_u64(bytes, 40, self.fb_address);
        wire::put_u64(bytes, 48, self.fb_size);
        wire::put_u32(bytes, 56, self.minor_number);
        wire::copy(&mut bytes[60..70], &self.dev_name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, offset_of, size_of};

    #[test]
    fn kmd_file_version_shows_the_driver_version_and_starts() {
        assert_eq!(kmd_file_version(b"621.47"), [20, 0, 16, 2147]);
        assert_eq!(kmd_file_version(b"560.94"), [20, 0, 15, 6094]);
        // dxgkrnl compares it with the INF version from 21 on.
        const { assert!(KMD_FILE_VERSION[0] < 21) };
    }

    #[test]
    fn rm_wire_layouts_match_nvdriver() {
        assert_eq!(size_of::<PciInfo>(), 12);
        assert_eq!(align_of::<PciInfo>(), 4);
        assert_eq!(offset_of!(PciInfo, domain), 0);
        assert_eq!(offset_of!(PciInfo, bus), 4);
        assert_eq!(offset_of!(PciInfo, slot), 5);
        assert_eq!(offset_of!(PciInfo, function), 6);
        assert_eq!(offset_of!(PciInfo, vendor_id), 8);
        assert_eq!(offset_of!(PciInfo, device_id), 10);

        assert_eq!(size_of::<RmControl>(), 32);
        assert_eq!(align_of::<RmControl>(), 8);
        assert_eq!(offset_of!(RmControl, h_client), 0);
        assert_eq!(offset_of!(RmControl, h_object), 4);
        assert_eq!(offset_of!(RmControl, cmd), 8);
        assert_eq!(offset_of!(RmControl, flags), 12);
        assert_eq!(offset_of!(RmControl, params), 16);
        assert_eq!(offset_of!(RmControl, params_size), 24);
        assert_eq!(offset_of!(RmControl, status), 28);

        assert_eq!(size_of::<RmAlloc>(), 48);
        assert_eq!(align_of::<RmAlloc>(), 8);
        assert_eq!(offset_of!(RmAlloc, h_root), 0);
        assert_eq!(offset_of!(RmAlloc, h_parent), 4);
        assert_eq!(offset_of!(RmAlloc, h_new), 8);
        assert_eq!(offset_of!(RmAlloc, class), 12);
        assert_eq!(offset_of!(RmAlloc, params), 16);
        assert_eq!(offset_of!(RmAlloc, rights), 24);
        assert_eq!(offset_of!(RmAlloc, params_size), 32);
        assert_eq!(offset_of!(RmAlloc, flags), 36);
        assert_eq!(offset_of!(RmAlloc, status), 40);

        assert_eq!(size_of::<RmFree>(), 16);
        assert_eq!(align_of::<RmFree>(), 4);
        assert_eq!(offset_of!(RmFree, h_root), 0);
        assert_eq!(offset_of!(RmFree, h_parent), 4);
        assert_eq!(offset_of!(RmFree, h_object), 8);
        assert_eq!(offset_of!(RmFree, status), 12);

        assert_eq!(size_of::<RmApiVersion>(), 72);
        assert_eq!(align_of::<RmApiVersion>(), 4);
        assert_eq!(offset_of!(RmApiVersion, cmd), 0);
        assert_eq!(offset_of!(RmApiVersion, reply), 4);
        assert_eq!(offset_of!(RmApiVersion, version_string), 8);

        assert_eq!(size_of::<CardInfo>(), 72);
        assert_eq!(align_of::<CardInfo>(), 8);
        assert_eq!(offset_of!(CardInfo, valid), 0);
        assert_eq!(offset_of!(CardInfo, pci_info), 4);
        assert_eq!(offset_of!(CardInfo, gpu_id), 16);
        assert_eq!(offset_of!(CardInfo, interrupt_line), 20);
        assert_eq!(offset_of!(CardInfo, reg_address), 24);
        assert_eq!(offset_of!(CardInfo, reg_size), 32);
        assert_eq!(offset_of!(CardInfo, fb_address), 40);
        assert_eq!(offset_of!(CardInfo, fb_size), 48);
        assert_eq!(offset_of!(CardInfo, minor_number), 56);
        assert_eq!(offset_of!(CardInfo, dev_name), 60);
    }

    #[test]
    fn escape_boundary_preserves_only_supported_statuses() {
        for status in [
            NtStatus::SUCCESS,
            NtStatus::PENDING,
            NtStatus::INVALID_PARAMETER,
            NtStatus::NO_MEMORY,
            NtStatus::ILLEGAL_INSTRUCTION,
            NtStatus::PRIVILEGED_INSTRUCTION,
            NtStatus::GRAPHICS_DRIVER_MISMATCH,
        ] {
            assert_eq!(status.for_escape(), status);
        }
        for status in [
            NtStatus::NOT_SUPPORTED,
            NtStatus::UNSUCCESSFUL,
            NtStatus::BUFFER_TOO_SMALL,
            NtStatus(i32::MIN),
        ] {
            assert_eq!(status.for_escape().raw() as u32, 0xc000_001d);
        }
        assert_eq!(
            NtStatus::from_nv_status(NvStatus::NOT_SUPPORTED).raw() as u32,
            0xc000_00bb
        );
    }

    #[test]
    fn roundtrip_and_status_mapping() {
        assert!(NtStatus::SUCCESS.is_success());
        assert!(!NtStatus::INVALID_PARAMETER.is_success());
        assert_eq!(NtStatus::from_nv_status(NvStatus::OK), NtStatus::SUCCESS);
        assert_eq!(
            NtStatus::from_nv_status(NvStatus::NOT_SUPPORTED),
            NtStatus::NOT_SUPPORTED
        );

        assert!(PciInfo::decode(&[0; 11]).is_err());
        let pci = PciInfo {
            domain: 0,
            bus: 1,
            slot: 0,
            function: 0,
            vendor_id: 0x10de,
            device_id: 0x2b85,
        };
        let mut buf = [0u8; PciInfo::SIZE];
        pci.encode(&mut buf).unwrap();
        assert_eq!(PciInfo::decode(&buf).unwrap(), pci);

        let mut cbuf = [0u8; RmControl::SIZE];
        let ctrl = RmControl::decode(&[0x5a; RmControl::SIZE]).unwrap();
        ctrl.encode(&mut cbuf).unwrap();
        assert_eq!(RmControl::decode(&cbuf).unwrap(), ctrl);

        assert!(RmApiVersion::decode(&[0; RmApiVersion::SIZE - 1]).is_err());
        let ver = RmApiVersion::decode(&[0xa5; RmApiVersion::SIZE]).unwrap();
        let mut vbuf = [0u8; RmApiVersion::SIZE];
        ver.encode(&mut vbuf).unwrap();
        assert_eq!(RmApiVersion::decode(&vbuf).unwrap(), ver);

        assert!(CardInfo::decode(&[0; CardInfo::SIZE - 1]).is_err());
        let card = CardInfo::decode(&[0xa5; CardInfo::SIZE]).unwrap();
        let mut kbuf = [0u8; CardInfo::SIZE];
        card.encode(&mut kbuf).unwrap();
        assert_eq!(CardInfo::decode(&kbuf).unwrap(), card);
    }
}
