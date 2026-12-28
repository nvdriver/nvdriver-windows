//! Request side of R620 GMCAPI 10001h. The preceding PCI, platform and
//! registry operations supply values. No host address is dereferenced by
//! this encoder. Sizes in the builder and in its return value are QWORDs.
//! 621.01 1401B74A7, 1401ADBA0, 140196A30 and 1401AD1D0.

use nv_win_abi::NvStatus;

pub const REQUEST_WORDS: u32 = 0x2000;
pub const REQUEST_BYTES: usize = REQUEST_WORDS as usize * 8;
pub const SHORT: NvStatus = NvStatus(2);
pub const BAD_TABLE: NvStatus = NvStatus(0x40);

/// Read results of the optional PCI object at GPU+21F0. A missing object
/// removes the whole group. Zero-valued fields still have records.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pci {
    pub mirror: [u32; 2],
    pub tag_31: u32,
    pub bridge: [u32; 3],
    pub tag_1030: u32,
    pub tag_20: u32,
    pub flags_370: [bool; 2],
    pub flag_2410: bool,
    pub flag_23a4: bool,
}

/// The optional host object. Each byte in 50h..78h is a predicate,
/// except 63h and 64h, and the wire order differs from memory order.
#[derive(Clone, Copy, Debug)]
pub struct Host {
    pub predicates: [u8; 40],
    pub values: [u64; 2],
    pub attributes: [u8; 2],
    pub tag_30: u32,
}

impl Host {
    fn mask(&self) -> u64 {
        let order = [0, 6, 1, 2, 3, 4, 5]
            .into_iter()
            .chain(7..19)
            .chain(21..36)
            .chain(37..40)
            .chain([36]);
        let mut mask = 0;
        for (bit, offset) in order.enumerate() {
            mask |= u64::from(self.predicates[offset] != 0) << bit;
        }
        mask
    }
}

/// Optional block at GPU+2D00. Each item has three independent triples
/// (tags 240h, 250h and 260h) with the same 12-bit scope.
#[derive(Clone, Copy, Debug, Default)]
pub struct Indexed<'a> {
    pub tag_200: u32,
    pub data: &'a [u8],
    pub tag_220: [u32; 2],
    pub attr: u16,
    pub mode: u8,
    pub items: &'a [[[u32; 3]; 3]],
    pub tag_270: [u32; 2],
}

/// Inputs to the four bitsets at 1401AE450. The offset names identify
/// source fields for which no portable device-independent name is known.
/// Optional object predicates are false in the absence of that object.
#[derive(Clone, Copy, Debug, Default)]
pub struct Features {
    pub gpu_a7e: bool,
    pub gpu_a81: [bool; 4],
    pub gpu_280f: bool,
    pub gpu_2fa4: bool,
    pub gpu_5473: bool,
    pub gpu_a47: bool,
    pub system_94: bool,
    pub system_1a8: bool,
    pub object_2230_2da: bool,
    pub gpu_a76: bool,
    pub object_2228_2c0: bool,
    pub gpu_aa3: bool,
    pub object_22b8_251: bool,
    pub object_2748_280: bool,
    pub selected_570: u8,
    pub object_22b8_256: bool,
    pub object_2758_159: u8,
    pub gpu_45d8: [bool; 3],
}

fn bits<const N: usize>(fields: [bool; N]) -> u64 {
    fields
        .into_iter()
        .rev()
        .fold(0, |x, b| (x << 1) | u64::from(b))
}

impl Features {
    pub fn words(&self, pci: Option<&Pci>) -> [u64; 4] {
        let [a, b, c, d] = self.gpu_a81;
        let [x, y] = pci.map(|p| p.flags_370).unwrap_or_default();
        [
            bits([
                self.gpu_a7e,
                x,
                y,
                pci.is_some_and(|p| p.flag_2410),
                a,
                b,
                c,
                d,
                pci.is_some_and(|p| p.flag_23a4),
                false,
                self.gpu_280f,
            ]),
            bits([
                self.gpu_2fa4,
                self.gpu_5473,
                self.gpu_a47,
                false,
                self.system_94,
                true,
                self.system_1a8,
                self.object_2230_2da,
            ]),
            bits([
                self.gpu_a76,
                self.object_2228_2c0,
                self.gpu_aa3,
                self.object_22b8_251,
                self.object_2748_280,
                self.selected_570 == 1,
                self.object_22b8_256,
                self.object_2758_159 & 1 != 0,
            ]),
            bits(self.gpu_45d8),
        ]
    }
}

/// R620 record 0040h (1401AE359). The upper DWORD comes from the
/// STB vendor capability, independently of the PCI segment in tag 1020h.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlatformRecord {
    pub selector: Option<u32>,
    pub stb: u16,
}
impl PlatformRecord {
    pub fn words(self) -> [u32; 2] {
        [self.selector.unwrap_or(4), u32::from(self.stb)]
    }

    /// 14019C180..21C. Called after pass-through admission and a fresh
    /// PCI token. Preserve the prior value if no signature matches. A
    /// repeated pointer is rejected defensively to bound malformed lists.
    pub fn scan_stb(&mut self, mut cursor: u8, mut read: impl FnMut(u32) -> Option<u32>) {
        let mut seen = [0u64; 4];
        while cursor != 0 {
            let bit = 1u64 << (cursor & 63);
            let slot = &mut seen[usize::from(cursor >> 6)];
            if *slot & bit != 0 {
                return;
            }
            *slot |= bit;
            let at = u32::from(cursor);
            let Some(header) = read(at) else { return };
            if header as u8 == 9 {
                let Some(data) = read(at + 4) else { return };
                if (header >> 24) | ((data & 0xffff) << 8) == 0x535442 {
                    self.stb = (data >> 16) as u16;
                    return;
                }
            }
            cursor = (header >> 8) as u8;
        }
    }
}

/// Machine state at request construction. The registry table is passed
/// separately because it has its own allocation and failure lifetime.
#[derive(Clone, Copy, Debug, Default)]
pub struct Request<'a> {
    pub identity: [u32; 3],
    pub addresses: [u64; 4],
    pub location: u64,
    pub bus_selector: u8,
    pub pci: Option<Pci>,
    pub tag_1021: Option<u64>,
    pub tag_1022: Option<u64>,
    pub max_user_va: u64,
    pub os_value: u64,
    pub host: Option<&'a Host>,
    pub indexed: Option<Indexed<'a>>,
    pub hypervisor: Option<u32>,
    /// G+E5A, the STB capability field, independent of location.
    pub domain: u16,
    pub tag_80: [u32; 2],
    pub tag_1050: [u64; 3],
    pub tag_1040: u64,
    pub tag_60: u32,
    pub features: Features,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub status: NvStatus,
    /// Required count even on a short write. Zero on registry failure.
    pub words: u32,
}

struct Writer<'a> {
    output: &'a mut [u8],
    cursor: usize,
}

impl Writer<'_> {
    /// Always advance the logical cursor. Commit a header only if the
    /// entire record fits. Bytes past the record are left untouched.
    fn record(&mut self, tag: u32, count: u32, payload: usize) -> Option<&mut [u8]> {
        let base = self.cursor;
        self.cursor = self.cursor.saturating_add(1 + payload.div_ceil(8));
        let dest = self
            .output
            .get_mut(base.checked_mul(8)?..self.cursor.checked_mul(8)?)?;
        let (header, body) = dest.split_at_mut(8);
        header[..4].copy_from_slice(&tag.to_le_bytes());
        header[4..].copy_from_slice(&count.to_le_bytes());
        crate::le::idx::zero(body);
        Some(&mut body[..payload])
    }

    fn scalar(&mut self, tag: u32, value: u32) {
        self.record(tag, value, 0);
    }

    fn dwords(&mut self, tag: u32, values: &[u32]) {
        if let Some(body) = self.record(0x1000_0000 | tag, values.len() as u32, values.len() * 4) {
            for (dst, x) in body.as_chunks_mut::<4>().0.iter_mut().zip(values) {
                dst.copy_from_slice(&x.to_le_bytes());
            }
        }
    }

    fn qwords(&mut self, tag: u32, values: &[u64]) {
        if let Some(body) = self.record(0x2000_0000 | tag, values.len() as u32, values.len() * 8) {
            for (dst, x) in body.as_chunks_mut::<8>().0.iter_mut().zip(values) {
                dst.copy_from_slice(&x.to_le_bytes());
            }
        }
    }

    fn bytes(&mut self, tag: u32, data: &[u8], terminated: bool) {
        let len = data.len() + usize::from(terminated);
        if let Some(body) = self.record(0x3000_0000 | tag, len as u32, len) {
            body[..data.len()].copy_from_slice(data);
        }
    }

    #[inline(never)]
    fn indexed(&mut self, group: &Indexed) {
        self.scalar(0x200, group.tag_200);
        let count = group.data.len() / 4;
        if let Some(body) = self.record(0x4000_0210, count as u32, count * 4) {
            body.copy_from_slice(&group.data[..count * 4]);
        }
        self.dwords(
            0x220,
            &[
                group.tag_220[0],
                group.tag_220[1],
                u32::from(group.attr),
                u32::from(group.mode),
            ],
        );
        self.scalar(0x230, group.items.len() as u32);
        for (i, triples) in group.items.iter().enumerate() {
            let scope = (i as u32 & 0xfff) << 16;
            for (tag, values) in [0x240, 0x250, 0x260].into_iter().zip(triples) {
                self.dwords(scope | tag, values);
            }
        }
        self.dwords(0x270, &group.tag_270);
    }
}

fn read32(data: &[u8], offset: usize) -> Result<u32, NvStatus> {
    let b = data
        .get(offset..)
        .and_then(|x| x.get(..4))
        .ok_or(BAD_TABLE)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl Writer<'_> {
    /// 1401AD1D0. The table has an eight-byte header and 16-byte entries.
    /// Names and non-inline data use offsets from the start of the table.
    /// Bound every lookup by the supplied slice, including the NUL scan.
    #[inline(never)]
    fn registry(&mut self, table: &[u8]) -> Result<(), NvStatus> {
        let n = read32(table, 4)? as usize;
        let list = table
            .get(8..)
            .and_then(|p| p.get(..n.checked_mul(16)?))
            .ok_or(BAD_TABLE)?;
        for entry in list.as_chunks::<16>().0 {
            let len = read32(entry, 12)? as usize;
            if len == 0 {
                continue;
            }
            let offset = read32(entry, 0)? as usize;
            let source = table.get(offset..).ok_or(BAD_TABLE)?;
            let end = source
                .iter()
                .take(256)
                .position(|&x| x == 0)
                .ok_or(NvStatus::INVALID_ARGUMENT)?;
            let name = &source[..end];
            let value = read32(entry, 8)?;
            let kind = entry[4];
            match kind {
                1 => {
                    self.bytes(0x3070, name, true);
                    self.scalar(0x3071, value);
                }
                2 if len > 4096 => continue,
                2 | 3 => {
                    let data = table
                        .get(value as usize..)
                        .and_then(|v| v.get(..len))
                        .ok_or(BAD_TABLE)?;
                    self.bytes(0x3070, name, true);
                    if kind == 2 {
                        self.bytes(0x3073, data, false);
                    } else {
                        let end = data.iter().position(|&x| x == 0).unwrap_or(len);
                        self.bytes(0x3072, &data[..end], true);
                    }
                }
                _ => return Err(BAD_TABLE),
            }
        }
        Ok(())
    }
}

impl Request<'_> {
    /// 1401ADBA0. The caller supplies the actual writable extent in
    /// QWORDs. A null pointer suppresses stores but keeps the caller's
    /// capacity for the final comparison. A Rust slice can further
    /// constrain the declared capacity. This routine never reallocates.
    #[inline(never)]
    pub fn encode(&self, registry: &[u8], output: Option<&mut [u8]>, capacity: u32) -> Outcome {
        let limit = capacity as usize;
        let (output, limit) = match output {
            Some(buf) => {
                let words = limit.min(buf.len() / 8);
                (&mut buf[..words * 8], words)
            }
            None => (&mut [][..], limit),
        };
        let mut w = Writer { output, cursor: 0 };
        self.fixed(&mut w);
        if let Err(status) = w.registry(registry) {
            return Outcome { status, words: 0 };
        }
        Outcome {
            status: if w.cursor > limit {
                SHORT
            } else {
                NvStatus::OK
            },
            words: w.cursor as u32,
        }
    }

    #[inline(never)]
    fn fixed(&self, w: &mut Writer) {
        w.dwords(1, &self.identity);
        w.qwords(0x1010, &self.addresses);
        w.qwords(0x1020, &[self.location]);
        let bus = match self.bus_selector {
            0..=4 => u32::from(self.bus_selector) + 1,
            _ => 0,
        };
        w.scalar(0x70, bus);
        w.scalar(0x71, 2);
        if let Some(p) = &self.pci {
            w.dwords(0x10, &p.mirror);
            w.scalar(0x31, p.tag_31);
            w.dwords(0x50, &p.bridge);
            w.qwords(0x1030, &[u64::from(p.tag_1030)]);
            w.scalar(0x20, p.tag_20);
        }
        if let Some(addr) = self.tag_1021 {
            w.qwords(0x1021, &[addr]);
        }
        if let Some(addr) = self.tag_1022 {
            w.qwords(0x1022, &[addr]);
        }
        w.qwords(0x1031, &[self.max_user_va, self.os_value]);
        if let Some(h) = self.host {
            w.qwords(0x1033, &[h.mask()]);
            w.qwords(0x1090, &h.values);
            w.dwords(0x90, &h.attributes.map(u32::from));
            w.scalar(0x30, h.tag_30);
        }
        w.scalar(0x78, 0x1000);
        w.dwords(0xa0, &[1_800_000, 1_800_000, 30_000_000]);
        if let Some(g) = &self.indexed {
            w.indexed(g);
        }
        w.dwords(
            0x40,
            &PlatformRecord {
                selector: self.hypervisor,
                stb: self.domain,
            }
            .words(),
        );
        w.dwords(0x80, &self.tag_80);
        w.qwords(0x1050, &self.tag_1050);
        w.qwords(0x1040, &[self.tag_1040]);
        w.scalar(0x60, self.tag_60);
        w.qwords(0x1000, &self.features.words(self.pci.as_ref()));
        w.bytes(0x1100, b"NVRM", true);
        w.bytes(0x1101, b"621.01", true);
        w.scalar(0x1102, 0);
        w.scalar(0x1110, 3);
    }
}
