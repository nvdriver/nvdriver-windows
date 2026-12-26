//! 621.01 1401B5760 firmware table construction and related mapped buffers.
//! Backing ownership includes any active CPU mapping. Drop must undo the
//! mapping before releasing storage, including on an early return.
use super::GspRadix3Layout;
use nv_win_abi::NvStatus;

pub const PAGE: u64 = 4096;
pub const DUMP_BYTES: u64 = 0x18_0000;
pub const DUMP_MAGIC: u32 = 0x4354_5347;
pub const ALLOCATION_FAILED: NvStatus = NvStatus(0x51);
const EXTRA_FLAG: u64 = 1 << 45;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Purpose {
    Radix,
    TimeoutDump,
    SharedPage,
}

impl Purpose {
    pub const fn tag(self) -> u32 {
        match self {
            Self::Radix => 0x32,
            Self::TimeoutDump => 0xbd,
            Self::SharedPage => 0x2f,
        }
    }

    pub const fn attribute(self) -> u32 {
        match self {
            Self::Radix => 0,
            Self::TimeoutDump | Self::SharedPage => 1,
        }
    }

    pub const fn contiguous(self) -> bool {
        matches!(self, Self::SharedPage)
    }
}

/// All three descriptors use type 1 and page alignment. The allocator
/// owns platform-specific translation of attributes and address domains.
pub trait Allocator {
    type Buffer: Backing;
    fn create(
        &mut self,
        purpose: Purpose,
        bytes: u64,
        flags: u64,
    ) -> Result<Self::Buffer, NvStatus>;
}

pub trait Backing {
    fn bytes(&self) -> u64;
    fn allocate(&mut self, preference: Option<u64>) -> Result<(), NvStatus>;
    /// Returns false for a successful call with no mapping.
    fn map(&mut self, mode: u32) -> Result<bool, NvStatus>;
    fn unmap(&mut self);
    fn clear(&mut self, offset: u64, len: u64) -> Result<(), NvStatus>;
    fn store(&mut self, offset: u64, data: &[u8]) -> Result<(), NvStatus>;
    /// Return the address of the specified 4 KiB page in the GPU's vector.
    fn address(&self, page: u64) -> Option<u64>;
}

/// The descriptor is selected independently for each level. Resolve
/// every page, including upper tables, through the same address interface.
fn entries(
    level: u32,
    layout: &GspRadix3Layout,
    external: bool,
    mut resolve: impl FnMut(u64, u64) -> Result<(), NvStatus>,
) -> Result<(), NvStatus> {
    let (at, base, count) = match level {
        0 => (0, layout.lvl1_offset() / PAGE, layout.lvl1_pages),
        1 => (
            layout.lvl1_offset(),
            layout.lvl2_offset() / PAGE,
            layout.lvl2_pages,
        ),
        2 => (
            layout.lvl2_offset(),
            if external {
                0
            } else {
                layout.data_offset() / PAGE
            },
            layout.num_pages,
        ),
        _ => return Err(NvStatus::INVALID_ARGUMENT),
    };
    for i in 0..count {
        resolve(at + i * 8, base + i)?;
    }
    Ok(())
}

fn populate<B: Backing>(
    out: &mut B,
    layout: &GspRadix3Layout,
    existing: Option<&B>,
    raw: Option<&[u8]>,
    bytes: u64,
) -> Result<(), NvStatus> {
    out.clear(0, layout.pt_bytes)?;
    for level in 0..3 {
        if level == 2 {
            if let Some(payload) = raw {
                let data = payload
                    .get(..bytes as usize)
                    .ok_or(NvStatus::INVALID_ARGUMENT)?;
                out.store(layout.data_offset(), data)?;
                let padding = layout.num_pages * PAGE - bytes;
                if padding != 0 {
                    out.clear(layout.data_offset() + bytes, padding)?;
                }
            }
        }
        let source = if level == 2 { existing } else { None };
        entries(level, layout, source.is_some(), |at, page| {
            let address = source
                .unwrap_or(out)
                .address(page)
                .ok_or(NvStatus::INVALID_DATA)?;
            out.store(at, &address.to_le_bytes())
        })?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct Request<'a, B> {
    pub existing: Option<&'a B>,
    pub raw: Option<&'a [u8]>,
    pub bytes: u64,
    pub extra_flag: bool,
}

impl<B: Backing> Request<'_, B> {
    /// Existing backing contributes only data pages. Raw input and a blank
    /// allocation place the rounded data after the tables in one descriptor.
    pub fn build(&self, allocator: &mut impl Allocator<Buffer = B>) -> Result<B, NvStatus> {
        if self.existing.is_some() && self.raw.is_some() {
            return Err(NvStatus(0x3b));
        }
        let bytes = if self.bytes == 0 {
            self.existing.map_or(0, Backing::bytes)
        } else {
            self.bytes
        };
        let layout = GspRadix3Layout::compute(bytes).ok_or(NvStatus(0x5b))?;
        let size = if self.existing.is_some() {
            layout.pt_bytes
        } else {
            layout.total_bytes()
        };
        let flags = 0x200 | if self.extra_flag { EXTRA_FLAG } else { 0 };
        let mut out = allocator.create(Purpose::Radix, size, flags)?;
        // 1401B59BB retries only an allocation failure, retaining the
        // descriptor and changing the preference, never the vector stride.
        match out.allocate(Some(0x20_0000)) {
            Err(ALLOCATION_FAILED) => out.allocate(Some(PAGE))?,
            other => other?,
        }
        if !out.map(2)? {
            return Err(ALLOCATION_FAILED);
        }
        let result = populate(&mut out, &layout, self.existing, self.raw, bytes);
        out.unmap();
        result?;
        Ok(out)
    }
}

/// The archive is optional at this boundary. A supplied image must be
/// staged successfully. The published byte count excludes page padding.
pub fn archive<A: Allocator>(
    allocator: &mut A,
    input: Option<&[u8]>,
    extra_flag: bool,
) -> Result<Option<(A::Buffer, u32)>, NvStatus> {
    let Some(raw) = input else { return Ok(None) };
    let bytes = u32::try_from(raw.len()).map_err(|_| NvStatus(0x5b))?;
    let root = Request {
        existing: None,
        raw: Some(raw),
        bytes: u64::from(bytes),
        extra_flag,
    }
    .build(allocator)?;
    Ok(Some((root, bytes)))
}

/// The root must be released before the backing mapping (1401B5D65).
pub struct TimeoutDump<B> {
    pub root: B,
    pub backing: B,
}

/// 1401B4FC0. The owner can proceed without a dump on an error. Keep
/// that decision separate from this helper's actual status.
pub fn timeout_dump<A: Allocator>(
    allocator: &mut A,
    protected: bool,
    setting: impl FnOnce() -> Option<u32>,
    extra_flag: bool,
) -> Result<Option<TimeoutDump<A::Buffer>>, NvStatus> {
    if protected || setting() == Some(0) {
        return Ok(None);
    }
    let mut backing = allocator.create(Purpose::TimeoutDump, DUMP_BYTES, 0)?;
    backing.allocate(None)?;
    if !backing.map(3)? {
        return Err(ALLOCATION_FAILED);
    }
    let root = Request {
        existing: Some(&backing),
        raw: None,
        bytes: DUMP_BYTES,
        extra_flag,
    }
    .build(allocator)?;
    backing.clear(0, 8)?;
    backing.store(0, &DUMP_MAGIC.to_le_bytes())?;
    Ok(Some(TimeoutDump { root, backing }))
}

/// 1401B7244. Advertise this optional page only while mapped.
pub fn shared_page<A: Allocator>(
    allocator: &mut A,
    protected: bool,
) -> Result<A::Buffer, NvStatus> {
    let flags = 1 << 32 | if protected { 0 } else { EXTRA_FLAG };
    let mut out = allocator.create(Purpose::SharedPage, PAGE, flags)?;
    out.allocate(None)?;
    if !out.map(3)? {
        return Err(ALLOCATION_FAILED);
    }
    out.clear(0, PAGE)?;
    Ok(out)
}
