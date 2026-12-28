//! Synchronous firmware acquisition at PASSIVE_LEVEL. The driver path,
//! per-open path, temporary filename and images have different owners.
//! No firmware data is shipped by the driver.
use crate::nt::{
    AnsiString, DriverObject, ExAllocatePool2, ExFreePoolWithTag, FileStandardInformation, Handle,
    IoQueryFullDriverPath, IoStatusBlock, ObjectAttributes, RtlAnsiStringToUnicodeString,
    RtlAppendUnicodeStringToString, RtlCopyUnicodeString, RtlFreeUnicodeString, RtlInitAnsiString,
    RtlInitUnicodeString, UnicodeString, ZwClose, ZwCreateFile, ZwQueryInformationFile, ZwReadFile,
    FILE_ATTRIBUTE_NORMAL, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_STANDARD_INFORMATION_CLASS,
    FILE_SYNCHRONOUS_IO_ALERT, GENERIC_READ, OBJ_KERNEL_HANDLE, OBJ_OPENIF, POOL_FLAG_NON_PAGED,
};
use core::{
    ffi::CStr,
    ptr::{null, null_mut},
};
use nv_win_abi::{NtStatus, NvStatus};
use nv_win_core::gpu::{
    chip_arch::ArchFamily, firmware_pack::DRIVER_STORE_PASCAL_FILENAME,
    gsp_boot::driver_store_gsp_filename, startup::FirmwarePolicy,
};

const TAG: u32 = u32::from_le_bytes(*b"NVRM");
const MISSING: NvStatus = NvStatus(0x42);

pub struct FirmwareBuffer {
    ptr: *mut u8,
    len: usize,
}
impl FirmwareBuffer {
    pub fn as_slice(&self) -> &[u8] {
        // Successful construction owns a zero-initialized nonempty
        // allocation of exactly EOF bytes, including any unread tail.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }
}
impl Drop for FirmwareBuffer {
    fn drop(&mut self) {
        unsafe { ExFreePoolWithTag(self.ptr.cast(), TAG) }
    }
}

/// A buffer returned by an RTL or I/O manager string routine.
struct OwnedName(UnicodeString);
impl Drop for OwnedName {
    fn drop(&mut self) {
        if !self.0.buffer.is_null() {
            unsafe { RtlFreeUnicodeString(&mut self.0) }
        }
    }
}
impl OwnedName {
    fn truncate_to_directory(&mut self) -> bool {
        // 1400F5BED starts two UTF-16 units from the end. Neither the
        // first nor last character is a candidate.
        let path = &mut self.0;
        let count = usize::from(path.length / 2);
        if path.buffer.is_null() || count < 3 || path.length > path.maximum_length {
            return false;
        }
        let units = unsafe { core::slice::from_raw_parts_mut(path.buffer, count) };
        if let Some(last) = (1..count - 1).rev().find(|&i| units[i] == u16::from(b'\\')) {
            units[last + 1] = 0;
            path.length = ((last + 1) * 2) as u16;
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Copy)]
enum Resource {
    Primary,
    Log,
    Ucode,
}

// 1400F5B38 and the dispatch tables at 1400F69C0 and 1400F69E0.
fn variant(version: u32) -> u8 {
    let implementation = (version >> 20) & 15;
    match (version >> 24) & 63 {
        0x16 => 1 + u8::from(implementation > 6),
        0x17 => 3 + u8::from(implementation != 0),
        0x18 => 6,
        0x19 => 5,
        0x1a => {
            if matches!(implementation, 11 | 12) {
                11
            } else {
                8
            }
        }
        0x1b => {
            if implementation >= 11 {
                12
            } else {
                9
            }
        }
        0x1c => 10,
        _ => 0,
    }
}

impl Resource {
    fn filename(self, index: u8) -> Option<&'static CStr> {
        // 1400F7A50. Empty selections fail before any path allocation.
        Some(match (index, self) {
            (1..=3, Self::Primary) => c"gsp_tu10x.bin",
            (1..=3, Self::Log) => c"gsp_log_tu10x.bin",
            (1..=3, Self::Ucode) => c"ucodes_tu10x.bin",
            (4..=6 | 8..=12, Self::Primary) => c"gsp_ga10x.bin",
            (4..=6 | 8..=12, Self::Log) => c"gsp_log_ga10x.bin",
            (4..=6 | 8..=12, Self::Ucode) => c"ucodes_ga10x.bin",
            _ => return None,
        })
    }
}

/// The full file path is a pool allocation even though its inputs are
/// RTL strings. 1400F7A06 frees it before closing the handle.
struct OpenFile {
    path: UnicodeString,
    handle: Handle,
}
impl Drop for OpenFile {
    fn drop(&mut self) {
        unsafe {
            if !self.path.buffer.is_null() {
                ExFreePoolWithTag(self.path.buffer.cast(), TAG)
            }
            if !self.handle.is_null() {
                ZwClose(self.handle);
            }
        }
    }
}
impl OpenFile {
    fn empty() -> Self {
        Self {
            path: UnicodeString::empty(),
            handle: null_mut(),
        }
    }
    #[inline(never)]
    fn read(directory: &UnicodeString, index: u8, kind: Resource) -> Option<FirmwareBuffer> {
        let name = kind.filename(index)?;
        let mut file = Self::empty();
        let mut ansi = AnsiString {
            length: 0,
            maximum_length: 0,
            buffer: null_mut(),
        };
        let mut wide = OwnedName(UnicodeString::empty());
        unsafe {
            RtlInitAnsiString(&mut ansi, name.as_ptr());
            if RtlAnsiStringToUnicodeString(&mut wide.0, &ansi, 1) < 0 {
                return None;
            }
        }
        // Do not let a wrapped capacity address a truncated path.
        let capacity = directory
            .length
            .checked_add(wide.0.length)?
            .checked_add(2)?;
        unsafe {
            let buffer = ExAllocatePool2(POOL_FLAG_NON_PAGED, usize::from(capacity), TAG);
            if buffer.is_null() {
                return None;
            }
            file.path.buffer = buffer.cast();
            file.path.maximum_length = capacity;
            RtlCopyUnicodeString(&mut file.path, directory);
            if RtlAppendUnicodeStringToString(&mut file.path, &wide.0) < 0 {
                return None;
            }
        }
        drop(wide);
        unsafe { read_file(&mut file.path, &mut file.handle) }.ok()
    }
}

/// 1400F77B0. The caller owns the path and handle. Failed reads release
/// their destination before the caller releases either of those.
#[inline(never)]
unsafe fn read_file(
    path: &mut UnicodeString,
    handle: &mut Handle,
) -> Result<FirmwareBuffer, NtStatus> {
    let mut iosb = IoStatusBlock::default();
    let mut attributes = ObjectAttributes {
        length: core::mem::size_of::<ObjectAttributes>() as u32,
        root_directory: null_mut(),
        object_name: path,
        attributes: OBJ_OPENIF | OBJ_KERNEL_HANDLE,
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    };
    let status = unsafe {
        ZwCreateFile(
            handle,
            GENERIC_READ,
            &mut attributes,
            &mut iosb,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            0,
            FILE_OPEN,
            FILE_SYNCHRONOUS_IO_ALERT | FILE_NON_DIRECTORY_FILE,
            null_mut(),
            0,
        )
    };
    if status < 0 {
        return Err(NtStatus(status));
    }
    let mut info = FileStandardInformation {
        allocation_size: 0,
        end_of_file: 0,
        number_of_links: 0,
        delete_pending: 0,
        directory: 0,
        _pad: [0; 2],
    };
    let status = unsafe {
        ZwQueryInformationFile(
            *handle,
            &mut iosb,
            core::ptr::from_mut(&mut info).cast(),
            core::mem::size_of::<FileStandardInformation>() as u32,
            FILE_STANDARD_INFORMATION_CLASS,
        )
    };
    if status < 0 {
        return Err(NtStatus(status));
    }
    let len = u32::try_from(info.end_of_file).map_err(|_| NtStatus::INVALID_PARAMETER)?;
    if len == 0 {
        return Err(NtStatus::INVALID_PARAMETER);
    }
    let ptr = unsafe { ExAllocatePool2(POOL_FLAG_NON_PAGED, len as usize, TAG) };
    if ptr.is_null() {
        return Err(NtStatus::INSUFFICIENT_RESOURCES);
    }
    let image = FirmwareBuffer {
        ptr: ptr.cast(),
        len: len as usize,
    };
    // Synchronous open, current file position. 1400F79CB tests the
    // returned status and retains the original EOF on a short read.
    let status = unsafe {
        ZwReadFile(
            *handle,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut iosb,
            ptr,
            len,
            null(),
            null(),
        )
    };
    if status < 0 {
        return Err(NtStatus(status));
    }
    Ok(image)
}

/// # Safety
/// The path is a valid borrowed NT name. Read at PASSIVE_LEVEL with
/// special kernel APCs enabled.
pub unsafe fn load_firmware_file(nt_path: &mut UnicodeString) -> Result<FirmwareBuffer, NtStatus> {
    let mut file = OpenFile::empty();
    unsafe { read_file(nt_path, &mut file.handle) }
}

/// Keep the three inputs and the directory alive through RM setup.
/// Field order matches the cleanup at 1400F693E on every exit.
pub struct FirmwareResources {
    pub primary: Option<FirmwareBuffer>,
    pub log: Option<FirmwareBuffer>,
    pub ucode: Option<FirmwareBuffer>,
    directory: OwnedName,
}
impl FirmwareResources {
    /// # Safety
    /// During synchronous StartDevice the driver object must be live.
    /// Call and release at PASSIVE_LEVEL with special kernel APCs enabled.
    #[inline(never)]
    pub unsafe fn acquire(
        driver: *mut DriverObject,
        policy: FirmwarePolicy,
    ) -> Result<Self, NvStatus> {
        let mut files = Self {
            primary: None,
            log: None,
            ucode: None,
            directory: OwnedName(UnicodeString::empty()),
        };
        if !policy.prepare {
            return Ok(files);
        }
        let index = variant(policy.boot42);
        if !driver.is_null()
            && unsafe { IoQueryFullDriverPath(driver, &mut files.directory.0) } >= 0
            && files.directory.truncate_to_directory()
        {
            let directory = &files.directory.0;
            files.primary = OpenFile::read(directory, index, Resource::Primary);
            files.ucode = OpenFile::read(directory, index, Resource::Ucode);
        }
        if !policy.tolerate_missing && (files.primary.is_none() || files.ucode.is_none()) {
            return Err(MISSING);
        }
        if policy.load_logs && files.primary.is_some() {
            files.log = OpenFile::read(&files.directory.0, index, Resource::Log);
        }
        Ok(files)
    }
    pub fn prepared(&self) -> bool {
        self.primary.is_some()
    }
}
/// Loads the DriverStore GSP firmware image (`gsp_ga10x.bin` or `gsp_tu10x.bin`) for `family`
/// from `\SystemRoot\System32\drivers\<filename>`. Returns `Err(STATUS_NOT_SUPPORTED)` for
/// Pre-GSP GPUs (`Maxwell..Volta`).
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` with special kernel APCs enabled (not inside
/// a guarded/critical region) and kernel filesystem I/O available
/// (`ZwCreateFile` / `ZwReadFile`).
#[inline(never)]
pub unsafe fn load_driver_store_gsp(family: ArchFamily) -> Result<FirmwareBuffer, NtStatus> {
    const GA10X_PATH: [u16; 44] = [
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'R' as u16,
        b'o' as u16,
        b'o' as u16,
        b't' as u16,
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'3' as u16,
        b'2' as u16,
        b'\\' as u16,
        b'd' as u16,
        b'r' as u16,
        b'i' as u16,
        b'v' as u16,
        b'e' as u16,
        b'r' as u16,
        b's' as u16,
        b'\\' as u16,
        b'g' as u16,
        b's' as u16,
        b'p' as u16,
        b'_' as u16,
        b'g' as u16,
        b'a' as u16,
        b'1' as u16,
        b'0' as u16,
        b'x' as u16,
        b'.' as u16,
        b'b' as u16,
        b'i' as u16,
        b'n' as u16,
        0,
        0,
    ];
    const TU10X_PATH: [u16; 44] = [
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'R' as u16,
        b'o' as u16,
        b'o' as u16,
        b't' as u16,
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'3' as u16,
        b'2' as u16,
        b'\\' as u16,
        b'd' as u16,
        b'r' as u16,
        b'i' as u16,
        b'v' as u16,
        b'e' as u16,
        b'r' as u16,
        b's' as u16,
        b'\\' as u16,
        b'g' as u16,
        b's' as u16,
        b'p' as u16,
        b'_' as u16,
        b't' as u16,
        b'u' as u16,
        b'1' as u16,
        b'0' as u16,
        b'x' as u16,
        b'.' as u16,
        b'b' as u16,
        b'i' as u16,
        b'n' as u16,
        0,
        0,
    ];

    let ptr = match driver_store_gsp_filename(family) {
        Some("gsp_ga10x.bin") => GA10X_PATH.as_ptr(),
        Some("gsp_tu10x.bin") => TU10X_PATH.as_ptr(),
        _ => return Err(NtStatus::NOT_SUPPORTED),
    };
    let mut name = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut name, ptr) };
    unsafe { load_firmware_file(&mut name) }
}

/// Loads the staged GB20x ELF32 GSP-FMC container (`\SystemRoot\System32\drivers\fmc_gb202.bin`).
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` with special kernel APCs enabled (not inside
/// a guarded/critical region) and kernel filesystem I/O available.
#[inline(never)]
pub unsafe fn load_driver_store_fmc_gb202() -> Result<FirmwareBuffer, NtStatus> {
    const FMC_PATH: [u16; 44] = [
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'R' as u16,
        b'o' as u16,
        b'o' as u16,
        b't' as u16,
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'3' as u16,
        b'2' as u16,
        b'\\' as u16,
        b'd' as u16,
        b'r' as u16,
        b'i' as u16,
        b'v' as u16,
        b'e' as u16,
        b'r' as u16,
        b's' as u16,
        b'\\' as u16,
        b'f' as u16,
        b'm' as u16,
        b'c' as u16,
        b'_' as u16,
        b'g' as u16,
        b'b' as u16,
        b'2' as u16,
        b'0' as u16,
        b'2' as u16,
        b'.' as u16,
        b'b' as u16,
        b'i' as u16,
        b'n' as u16,
        0,
        0,
    ];
    let mut name = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut name, FMC_PATH.as_ptr()) };
    unsafe { load_firmware_file(&mut name) }
}

/// Loads the staged GB20x RISC-V bootloader (`\SystemRoot\System32\drivers\bootloader_gb202.bin`).
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` with special kernel APCs enabled (not inside
/// a guarded/critical region) and kernel filesystem I/O available.
#[inline(never)]
pub unsafe fn load_driver_store_bootloader_gb202() -> Result<FirmwareBuffer, NtStatus> {
    const BL_PATH: [u16; 52] = [
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'R' as u16,
        b'o' as u16,
        b'o' as u16,
        b't' as u16,
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'3' as u16,
        b'2' as u16,
        b'\\' as u16,
        b'd' as u16,
        b'r' as u16,
        b'i' as u16,
        b'v' as u16,
        b'e' as u16,
        b'r' as u16,
        b's' as u16,
        b'\\' as u16,
        b'b' as u16,
        b'o' as u16,
        b'o' as u16,
        b't' as u16,
        b'l' as u16,
        b'o' as u16,
        b'a' as u16,
        b'd' as u16,
        b'e' as u16,
        b'r' as u16,
        b'_' as u16,
        b'g' as u16,
        b'b' as u16,
        b'2' as u16,
        b'0' as u16,
        b'2' as u16,
        b'.' as u16,
        b'b' as u16,
        b'i' as u16,
        b'n' as u16,
        0,
        0,
        0,
    ];
    let mut name = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut name, BL_PATH.as_ptr()) };
    unsafe { load_firmware_file(&mut name) }
}

/// Loads the staged R620 secondary falcon microcode archive (`\SystemRoot\System32\drivers\ucodes_ga10x.bin`).
///
/// # Safety
///
/// Must be called at `PASSIVE_LEVEL` with special kernel APCs enabled (not inside
/// a guarded/critical region) and kernel filesystem I/O available.
#[inline(never)]
pub unsafe fn load_driver_store_ucodes_ga10x() -> Result<FirmwareBuffer, NtStatus> {
    const UCODES_PATH: [u16; 48] = [
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'R' as u16,
        b'o' as u16,
        b'o' as u16,
        b't' as u16,
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'3' as u16,
        b'2' as u16,
        b'\\' as u16,
        b'd' as u16,
        b'r' as u16,
        b'i' as u16,
        b'v' as u16,
        b'e' as u16,
        b'r' as u16,
        b's' as u16,
        b'\\' as u16,
        b'u' as u16,
        b'c' as u16,
        b'o' as u16,
        b'd' as u16,
        b'e' as u16,
        b's' as u16,
        b'_' as u16,
        b'g' as u16,
        b'a' as u16,
        b'1' as u16,
        b'0' as u16,
        b'x' as u16,
        b'.' as u16,
        b'b' as u16,
        b'i' as u16,
        b'n' as u16,
        0,
        0,
        0,
    ];
    let mut name = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut name, UCODES_PATH.as_ptr()) };
    unsafe { load_firmware_file(&mut name) }
}

/// `\SystemRoot\System32\drivers\` prefix length in UTF-16 code units.
const DRIVERS_PREFIX_UNITS: usize = 29;

/// Loads the staged Pascal GP10x pre-GSP firmware container
/// (`\SystemRoot\System32\drivers\pascal_gp10x.bin`, `NVRSFW01` layout) written by
/// `tools/stage_pascal_firmware.py` from the user's own installed R580 `nvlddmkm.sys`.
///
/// Returns the raw file; callers validate it with
/// `nv_win_core::gpu::firmware_pack::Pack::parse` and `Pack::validate_gp10x`.
///
/// # Safety
/// Must be called at `PASSIVE_LEVEL` (`ZwCreateFile` / `ZwReadFile`), like the other
/// `load_driver_store_*` readers. Not wired into `StartDevice` yet.
#[inline(never)]
pub unsafe fn load_driver_store_pascal_fw() -> Result<FirmwareBuffer, NtStatus> {
    const PASCAL_PATH: [u16; 48] = [
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'R' as u16,
        b'o' as u16,
        b'o' as u16,
        b't' as u16,
        b'\\' as u16,
        b'S' as u16,
        b'y' as u16,
        b's' as u16,
        b't' as u16,
        b'e' as u16,
        b'm' as u16,
        b'3' as u16,
        b'2' as u16,
        b'\\' as u16,
        b'd' as u16,
        b'r' as u16,
        b'i' as u16,
        b'v' as u16,
        b'e' as u16,
        b'r' as u16,
        b's' as u16,
        b'\\' as u16,
        b'p' as u16,
        b'a' as u16,
        b's' as u16,
        b'c' as u16,
        b'a' as u16,
        b'l' as u16,
        b'_' as u16,
        b'g' as u16,
        b'p' as u16,
        b'1' as u16,
        b'0' as u16,
        b'x' as u16,
        b'.' as u16,
        b'b' as u16,
        b'i' as u16,
        b'n' as u16,
        0,
        0,
        0,
    ];
    const _: () = assert!(path_names_file(
        &PASCAL_PATH,
        DRIVERS_PREFIX_UNITS,
        DRIVER_STORE_PASCAL_FILENAME.as_bytes()
    ));
    let mut name = UnicodeString::empty();
    unsafe { RtlInitUnicodeString(&mut name, PASCAL_PATH.as_ptr()) };
    unsafe { load_firmware_file(&mut name) }
}

/// Compile-time check that `path[prefix..]` spells `file` followed by a NUL.
const fn path_names_file(path: &[u16], prefix: usize, file: &[u8]) -> bool {
    if prefix + file.len() >= path.len() {
        return false;
    }
    let mut i = 0;
    while i < file.len() {
        if path[prefix + i] != file[i] as u16 {
            return false;
        }
        i += 1;
    }
    path[prefix + file.len()] == 0
}

#[cfg(test)]
#[path = "../../tests/miniport/firmware.rs"]
pub(crate) mod tests;
