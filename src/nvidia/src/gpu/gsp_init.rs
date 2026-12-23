//! R620 GMCAPI GSP_INIT reply (621.01, 1401b9cb0, 14064a0e0 and 1401b35a0).
//! The reply is a stream of descriptors. The destination belongs to one GPU
//! initialization attempt and has a different layout from the R580 wire codec.

use super::{copy_slice, rd_u32, rd_u64, wr_u32, wr_u64, zero_slice, Error, GspStaticConfigInfo};

/// Actions outside the cleared static configuration. Deliver at the point of
/// receipt, including duplicates and actions preceding a later decoder error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitEffect {
    /// 1401b3a67 calls the per-GPU provider through 140124b00 and 1402fe6a0.
    Provider210(u32),
    /// 1401b3d64 stores directly on the owner at +45f8.
    Owner1050(u64),
}

/// Resident storage at the offset returned by 140124580. It is cleared once per
/// reply. Keeping this apart from the projected values preserves prefix updates,
/// absent fields, presence flags and the last partially written field on error.
pub struct R620StaticConfig {
    data: [u8; 0x650],
}

impl Default for R620StaticConfig {
    fn default() -> Self {
        Self { data: [0; 0x650] }
    }
}

impl R620StaticConfig {
    pub fn clear(&mut self) {
        zero_slice(&mut self.data);
    }

    pub fn as_bytes(&self) -> &[u8; 0x650] {
        &self.data
    }

    /// The ordinary role-1 provider at 14067a750 reads only the first 16
    /// bytes of the 256-byte field. All-zero data has no usable identity.
    pub fn uuid(&self) -> Option<[u8; 16]> {
        let mut value = [0; 16];
        copy_slice(&mut value, &self.data[0xc..0x1c]);
        value.iter().any(|&b| b != 0).then_some(value)
    }

    /// Project the fields consumed by the existing common RPC path.
    pub fn info(&self) -> GspStaticConfigInfo {
        let mut info = GspStaticConfigInfo {
            internal_client: rd_u32(&self.data, 0x608),
            internal_device: rd_u32(&self.data, 0x60c),
            internal_subdevice: rd_u32(&self.data, 0x610),
            fb_length: rd_u64(&self.data, 0x540),
            bar1_pde_base: rd_u64(&self.data, 0x5e0),
            bar2_pde_base: rd_u64(&self.data, 0x5e8),
            vmmu_segment_size: rd_u64(&self.data, 0x630),
            ..GspStaticConfigInfo::default()
        };
        copy_slice(&mut info.gpu_name, &self.data[0x548..0x588]);
        info
    }

    /// Frame-buffer regions (instance tags `0x1011` base, `0x1012` inclusive limit, `0x1013`
    /// reserved bytes, one 0x38-byte slot per instance; `0x10` holds the count). Writes up to
    /// `out.len()` regions and returns how many were reported (at most 16).
    pub fn fb_regions(&self, out: &mut [crate::gpu::vram_layout::FbRegion]) -> usize {
        let count = (rd_u32(&self.data, 0x140) as usize).min(16);
        for (i, r) in out.iter_mut().enumerate().take(count) {
            let slot = i * 0x38;
            *r = crate::gpu::vram_layout::FbRegion {
                base: rd_u64(&self.data, slot + 0x148),
                limit: rd_u64(&self.data, slot + 0x150),
                reserved: rd_u64(&self.data, slot + 0x158),
            };
        }
        count
    }

    /// Walk the complete words reported by the transport. The payload extent
    /// of each record is checked before invoking its first callback. Only
    /// successful completion permits the caller to publish the projection.
    pub fn decode(
        &mut self,
        bytes: &[u8],
        mut effect: impl FnMut(InitEffect),
    ) -> Result<(), Error> {
        self.clear();
        let mut words = &bytes[..bytes.len() & !7];
        while !words.is_empty() {
            let (header, remaining) = words.split_at(8);
            let v = rd_u64(header, 0);
            let tag = v & 0xffff;
            let scope = ((v >> 16) & 0xfff) as usize;
            let kind = (v >> 28) & 15;
            let width = match kind {
                0 => {
                    self.field(tag, scope, 4, &header[4..], &mut effect)?;
                    words = remaining;
                    continue;
                }
                1 | 4 => 4,
                2 | 5 => 8,
                3 => 1,
                _ => return Err(Error::BadVersion),
            };
            let len = (v >> 32) * width;
            let padded = (len + 7) & !7;
            if padded > remaining.len() as u64 {
                return Err(Error::BadLength);
            }
            let data = &remaining[..len as usize];
            words = &remaining[padded as usize..];
            if kind <= 2 {
                // Contiguous scalars advance the tag without 16-bit wrapping.
                for (i, item) in data.chunks_exact(width as usize).enumerate() {
                    self.field(tag + i as u64, scope, width, item, &mut effect)?;
                }
            } else {
                // Even an empty array produces one callback.
                self.field(tag, scope, width, data, &mut effect)?;
            }
        }
        Ok(())
    }

    fn field(
        &mut self,
        tag: u64,
        scope: usize,
        width: u64,
        data: &[u8],
        effect: &mut impl FnMut(InitEffect),
    ) -> Result<(), Error> {
        use Error::InvalidArgument;
        let d = &mut self.data;
        let global = scope == 0;
        let indexed = matches!(tag, 0x11..=0x13 | 0x1011..=0x1013);
        if indexed && scope >= rd_u32(d, 0x140) as usize {
            return Err(InvalidArgument);
        }
        // A successful 0x10 bounds every instance access to one of 16 slots.
        let slot = scope * 0x38;
        match tag {
            1..=5 | 0x10..=0x13 | 0x30 | 0x31 | 0x50..=0x53 | 0x200 | 0x210 | 0xff0..=0xff2 => {
                if (!global && !indexed) || width != 4 || data.len() != 4 {
                    return Err(InvalidArgument);
                }
                let v = rd_u32(data, 0);
                match tag {
                    1 => wr_u32(d, 0x10c, v),
                    2 => wr_u32(d, 0x120, v),
                    3 => wr_u32(d, 0x138, v),
                    4 => d[0x641] = v as u8,
                    5 => wr_u32(d, 0x644, v),
                    0x10 if v > 16 => return Err(InvalidArgument),
                    0x10 => wr_u32(d, 0x140, v),
                    0x11 => wr_u32(d, slot + 0x160, v),
                    0x12 => flags(d, slot, &[0x164, 0x165, 0x166], u64::from(v)),
                    0x13 => wr_u32(d, slot + 0x17c, v),
                    0x30 | 0x31 => {
                        let base = if tag == 0x30 { 0x5d8 } else { 0x5da };
                        copy_slice(&mut d[base..base + 2], data);
                    }
                    0x50..=0x53 => {
                        d[0x5f0] = 1;
                        wr_u32(d, 0x5f4 + (tag as usize - 0x50) * 4, v);
                    }
                    0x200 => wr_u32(d, 0x528, v),
                    0x210 => effect(InitEffect::Provider210(v)),
                    _ => wr_u32(d, 0x608 + (tag as usize - 0xff0) * 4, v),
                }
            }
            0x20
            | 0x1000..=0x1002
            | 0x1010..=0x1013
            | 0x1020
            | 0x1021
            | 0x1050
            | 0x1080
            | 0x1081
            | 0x1200..=0x1202 => {
                if (!global && !indexed) || width != 8 || data.len() != 8 {
                    return Err(InvalidArgument);
                }
                let v = rd_u64(data, 0);
                match tag {
                    0x20 => {
                        d[0x4c8] = 1;
                        wr_u64(d, 0x4d0, v);
                    }
                    0x1000 => flags(
                        d,
                        0,
                        &[
                            0x5c9, 0x5ca, 0x5cb, 0x5cc, 0x5cf, 0x5ce, 0x5d0, 0x5cd, 0x5d1,
                        ],
                        v,
                    ),
                    0x1001 => flags(
                        d,
                        0,
                        &[
                            0x5d6, 0x614, 0x615, 0x617, 0x618, 0x640, 0x604, 0x605, 0x606, 0x538,
                            0x616,
                        ],
                        v,
                    ),
                    0x1002 => flags(d, 0, &[0x5d2, 0x5d3, 0x5d4, 0x5d5], v),
                    0x1010 => wr_u64(d, 0x540, v),
                    0x1011 => wr_u64(d, slot + 0x148, v),
                    0x1012 => wr_u64(d, slot + 0x150, v),
                    0x1013 => wr_u64(d, slot + 0x158, v),
                    0x1020 => wr_u64(d, 0x5e0, v),
                    0x1021 => wr_u64(d, 0x5e8, v),
                    0x1050 => effect(InitEffect::Owner1050(v)),
                    0x1080 => wr_u64(d, 0x630, v),
                    0x1081 => wr_u64(d, 0x638, v),
                    _ => wr_u64(d, 0x500 + (tag as usize - 0x1200) * 8, v),
                }
            }
            0x1040 => {
                if !global || width != 8 || data.len() > 16 {
                    return Err(InvalidArgument);
                }
                copy_slice(&mut d[0x620..0x630], data);
            }
            0x1100 => {
                if width != 8 {
                    return Err(InvalidArgument);
                }
                // 1402d1a30 advances the selector even for an empty bit mask.
                let mut mask = rd_u64(d, 0x52c);
                for (i, w) in data.as_chunks::<8>().0.iter().enumerate() {
                    let (start, len) = match (scope + i) as u16 {
                        1 => (1, 8),
                        2 => (9, 20),
                        3 => (29, 8),
                        4 => (37, 4),
                        s @ 5..=17 => (s + 36, 1),
                        18 => (54, 8),
                        19 => (62, 2),
                        _ => continue,
                    };
                    mask |= (rd_u64(w, 0) & ((1u64 << len) - 1)) << start;
                }
                wr_u64(d, 0x52c, mask);
            }
            0x2000 | 0x2001 => {
                if !global || width != 1 || data.is_empty() {
                    return Err(InvalidArgument);
                }
                // 1400ed480 reserves a terminator even for unterminated input.
                let base = if tag == 0x2000 { 0x548 } else { 0x588 };
                let limit = (data.len() - 1).min(63);
                let n = data[..limit].iter().position(|&b| b == 0).unwrap_or(limit);
                copy_slice(&mut d[base..base + n], data);
                d[base + n] = 0;
            }
            0x2002..=0x2008 => {
                let (base, cap) = [
                    (0xc, 256),
                    (0x110, 9),
                    (0x119, 5),
                    (0x124, 5),
                    (0x129, 5),
                    (0x134, 2),
                    (0x12e, 6),
                ][tag as usize - 0x2002];
                if !global || width != 1 || data.len() > cap {
                    return Err(InvalidArgument);
                }
                copy_slice(&mut d[base..base + cap], data);
            }
            // The walker still checked the record's framing above.
            _ => {}
        }
        Ok(())
    }
}

fn flags(d: &mut [u8], base: usize, offsets: &[usize], value: u64) {
    for (bit, &offset) in offsets.iter().enumerate() {
        d[base + offset] = ((value >> bit) & 1) as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::vram_layout::{FbRegion, MAX_FB_REGIONS};

    fn words<const N: usize, const B: usize>(w: [u64; N]) -> [u8; B] {
        let mut out = [0u8; B];
        for (i, v) in w.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[test]
    fn fb_regions_come_from_the_indexed_region_tags() {
        // Count 3 (tag 0x10), then per instance one array record of three u64 (tags
        // 0x1011..0x1013): base, inclusive limit, reserved bytes. Values from GSP-RM 620.67.01 on
        // an RTX 5090.
        let bytes: [u8; 13 * 8] = words([
            0x0000_0003_0000_0010,
            0x0000_0003_2000_1011,
            0x0,
            0x7_ecd4_ffff,
            0x0,
            0x0000_0003_2001_1011,
            0x7_ecd5_0000,
            0x7_efd6_ffff,
            0x302_0000,
            0x0000_0003_2002_1011,
            0x7_efdd_0000,
            0x7_f5ef_ffff,
            0x613_0000,
        ]);
        let mut cfg = R620StaticConfig::default();
        cfg.decode(&bytes, |_| {}).unwrap();
        let mut regions = [FbRegion::default(); MAX_FB_REGIONS];
        assert_eq!(cfg.fb_regions(&mut regions), 3);
        assert_eq!(
            regions[0],
            FbRegion {
                base: 0,
                limit: 0x7_ecd4_ffff,
                reserved: 0
            }
        );
        assert_eq!(regions[1].reserved, 0x302_0000);
        assert_eq!(regions[2].base, 0x7_efdd_0000);
    }

    #[test]
    fn no_regions_without_the_count() {
        let cfg = R620StaticConfig::default();
        let mut regions = [FbRegion::default(); MAX_FB_REGIONS];
        assert_eq!(cfg.fb_regions(&mut regions), 0);
    }
}
