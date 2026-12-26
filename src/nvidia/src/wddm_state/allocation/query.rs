//! Ordinary WDDM RM layout queries and page selection. 621.01,
//! 1418d20e0 through the commit at 1418d0a2f. Values here precede
//! action 13h. A successful primary query may still fail construction.

use super::{layout::Descriptor, placement::Packet, AllocationInput, Metadata};
use core::num::NonZeroU32;
use nv_win_abi::NtStatus;

const SMALL: u32 = 4096;
const LARGE: u32 = 0x20_0000;
const F18: u32 = 1 << 18;
const F21: u32 = 1 << 21;

fn round(n: u64, step: u32) -> u64 {
    let step = u64::from(step);
    let last = n.wrapping_sub(1).wrapping_add(step);
    last - last % step
}

#[derive(Clone, Copy, Debug)]
pub struct Component {
    pub bytes: u32,
    pub alignment: u32,
}

impl Component {
    fn append(self, size: u64) -> u64 {
        round(size, self.alignment.max(1)).wrapping_add(u64::from(self.bytes))
    }
}

/// Device-supplied sizes. The first alignment is used as a divisor
/// without a zero fallback. The others have a minimum step of one.
#[derive(Debug)]
pub struct Device {
    pub first_bytes: u32,
    pub first_alignment: NonZeroU32,
    pub components: [Component; 5],
    pub last: Component,
    /// Already resolved G.V1F8, C53, global and type-five eligibility.
    pub alignment_override: Option<u32>,
    /// Global 13f4334 and C19. The allocation's own bit is tested later.
    pub segment_rounding: bool,
}

impl Device {
    fn prepare(&self, desc: &mut Descriptor, usage: u32, mode: u32) {
        if usage & F18 != 0 {
            desc.size = u64::from(self.first_bytes);
            if mode & 0x6000_0000 == 0x2000_0000 {
                for component in self.components {
                    desc.size = component.append(desc.size);
                }
            }
            if usage & F21 != 0 {
                desc.size = self.last.append(desc.size);
            }
        } else if usage & F21 != 0 {
            desc.size = u64::from(self.last.bytes);
        }
    }

    fn align(&self, mut alignment: u32, usage: u32) -> u32 {
        if usage & F18 != 0 {
            alignment = round(u64::from(alignment), self.first_alignment.get()) as u32;
        }
        if usage & F21 != 0 {
            alignment = round(u64::from(alignment), self.last.alignment.max(1)) as u32;
        }
        alignment
    }
}

#[derive(Debug)]
pub struct Policy<'a> {
    /// Absent when 140dfc830 returns null.
    pub device: Option<&'a Device>,
    /// A+14 supplies the initial alignment independently of device presence.
    pub adapter_mode: u32,
    /// O+1c, O+0d, O+05.
    pub granularity: u32,
    pub prefer_large: bool,
    pub allow_promotion: bool,
    /// B+e8 bit 31.
    pub aligned_pair: bool,
    /// Whether V278 supplies a target for the R58 update.
    pub side_record: bool,
    pub round_promoted_size: bool,
    /// 13bc2f8 value used for D30.
    pub fixed_extent: u32,
}

/// The first provider test selects a shared threshold. A later test for
/// promoted size rounding is always fresh. Caller serializes the cache.
#[derive(Default, Debug)]
pub struct Threshold(pub Option<u32>);

/// V128-dependent inputs after the topology provider has run.
#[derive(Debug)]
pub struct Counts {
    pub value: u32,
    pub flags: u32,
    pub option18: u32,
    /// H.V170 and the device BD0.bit1 / C54 test.
    pub enable_bit11: bool,
}

/// Present only when 1418d36d0 returned true and B+1f8 exists.
#[derive(Debug)]
pub struct Instances {
    pub count: u32,
    pub records: Option<Counts>,
}

impl Instances {
    /// 1418cc030. Read the old divisor before the count is replaced.
    pub fn scale(&mut self, m: &mut Metadata, input: &mut AllocationInput, desc: &mut Descriptor) {
        let mut extent = input.extent / u64::from(self.count.max(1));
        if let Some(records) = &self.records {
            if m.surface.words[10] < 4 && m.surface.words[11] != records.option18 {
                m.surface.words[11] = records.option18 & 15;
            }
            self.count = records.value;
            if input.flags & (1 << 63) != 0 {
                if records.enable_bit11 {
                    m.attributes2 |= 1 << 11;
                }
                if records.flags & (1 << 29) != 0 {
                    m.attributes2 |= 1 << 39;
                }
            }
            if self.count > 1 {
                extent = desc.size;
            }
        } else {
            self.count = 2;
        }

        input.extent = extent.wrapping_mul(u64::from(self.count));
        desc.rows = input.rows.wrapping_mul(self.count);
        desc.size = desc.size.wrapping_mul(u64::from(self.count));
        if input.flags & (1 << 30) == 0 {
            m.set_record_word(0xc, desc.rows);
            m.set_record_word(0x10, input.pitch);
            m.record[0x14..0x1c].copy_from_slice(&desc.size.to_le_bytes());
        }
    }
}

/// Control and provider calls in the order reached by 1418d20e0.
pub trait Provider {
    fn query(&mut self, packet: &mut Packet) -> bool;
    /// 140dee5b0, H+318 >= 2100h.
    fn supports_promotion(&mut self) -> bool;
    fn instances(&mut self) -> Option<&mut Instances>;
    fn segment(&mut self) -> u32;
    fn segment_granularity(&mut self, segment: u32) -> u32;
}

#[derive(Debug, Default)]
pub struct Output {
    pub alignment: u32,
    pub page: u32,
    pub kinds: [u8; 3],
    pub padding: Option<u32>,
}

/// Keep the alternate scratch separate from the caller-owned primary.
#[inline(never)]
fn alternate(primary: &Packet, flags: u32, provider: &mut impl Provider) -> u8 {
    let mut other = *primary;
    other[0x2c / 4] = flags;
    // 1418d24ba, 1418d255e. R54 is consumed even on failure.
    let _ = provider.query(&mut other);
    other[0x54 / 4] as u8
}

struct PageInput {
    physical_pitch: bool,
    compressed: bool,
    local: bool,
    usage: u32,
    flags: u64,
    flags2: u64,
}

impl PageInput {
    fn select(
        &self,
        policy: &Policy<'_>,
        threshold: &mut Threshold,
        provider: &mut impl Provider,
        desc: &mut Descriptor,
        out: &mut Output,
    ) -> Result<(), NtStatus> {
        let g = if policy.granularity == 0 {
            65536
        } else {
            policy.granularity
        };
        let special = self.usage & (F18 | F21) != 0;
        if special && (self.physical_pitch || self.compressed) {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        let prefer = desc.size >= u64::from(g.wrapping_mul(4))
            && (policy.prefer_large || self.flags & (1 << 11) != 0);
        out.page = if !special
            && self.local
            && (self.physical_pitch || self.usage & (1 << 25) != 0 || self.compressed || prefer)
        {
            1
        } else {
            SMALL
        };

        let mut align_step = g;
        let mut size_step = g;
        let limit = *threshold.0.get_or_insert_with(|| {
            if provider.supports_promotion() {
                LARGE
            } else {
                4 * LARGE
            }
        });
        if out.page == 1
            && policy.allow_promotion
            && (desc.size.is_multiple_of(u64::from(LARGE)) || desc.size >= u64::from(limit))
            && (self.flags & (1 << 41) == 0 || policy.aligned_pair)
        {
            out.page = 3;
            align_step = LARGE;
            if provider.supports_promotion() && policy.round_promoted_size {
                size_step = LARGE;
            }
        }
        if self.flags2 & (1 << 15) != 0 {
            if !policy.allow_promotion {
                return Err(NtStatus::INVALID_PARAMETER);
            }
            out.page = 3;
            size_step = LARGE;
        }
        if out.page & 1 == 0 {
            size_step = out.page;
            align_step = out.page;
        }
        desc.size = round(desc.size, size_step);
        out.alignment = round(u64::from(out.alignment), align_step) as u32;
        Ok(())
    }
}

/// The caller keeps the packet and output separate to inspect partial
/// changes on failure without copying B8h bytes onto another stack frame.
pub struct Query<'a> {
    pub descriptor: &'a mut Descriptor,
    pub primary: &'a mut Packet,
    pub output: &'a mut Output,
}

impl Query<'_> {
    /// 1418d09ab..0a2f. Only commit size and page on complete success.
    pub fn resolve(
        &mut self,
        m: &mut Metadata,
        input: &mut AllocationInput,
        policy: &Policy<'_>,
        threshold: &mut Threshold,
        provider: &mut impl Provider,
    ) -> Result<(), NtStatus> {
        let q = &mut *self.primary;
        let out = &mut *self.output;
        let desc = &mut *self.descriptor;
        let flags = PageInput {
            physical_pitch: m.packing[0] & (1 << 17) != 0,
            compressed: m.record_word(0x24) & 0x3000 != 0,
            local: input.policy.selectors.read & 1 != 0,
            usage: m.surface.words[0],
            flags: input.flags,
            flags2: m.attributes2,
        };
        *out = Output::default();
        if let Some(device) = policy.device {
            device.prepare(desc, flags.usage, m.surface.words[1]);
        }
        if policy.adapter_mode != 1 {
            out.alignment = SMALL;
        }
        q.fill(0);
        q[8 / 4] = 0x12;
        q[0x28 / 4] = desc.surface_type;
        q[0x2c / 4] = desc.primary;
        q[0x5c / 4] = desc.secondary;
        q[0x30 / 4] = desc.flags;
        let extent = if flags.physical_pitch {
            input.extent
        } else {
            desc.size
        };
        q[0x38 / 4] = extent as u32;
        q[0x3c / 4] = (extent >> 32) as u32;
        q[0x40 / 4] = desc.rows;
        q[0x44 / 4] = desc.width;
        q[0x48 / 4] = input.pitch;
        q[0x50 / 4] = out.alignment;
        if desc.surface_type >= 0x12 {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        if policy.device.is_some() && !provider.query(q) {
            return Err(NtStatus::NO_MEMORY);
        }

        input.extent = u64::from(q[0x38 / 4]) | (u64::from(q[0x3c / 4]) << 32);
        input.pitch = q[0x48 / 4];
        out.kinds[0] = q[0x54 / 4] as u8;
        if policy.side_record {
            out.padding = Some(q[0x58 / 4]);
        }
        if policy.device.is_some() && (flags.physical_pitch || flags.compressed) {
            let post = q[0x2c / 4];
            let first = post & 0xf9ff_ffff;
            out.kinds[1] = if post != first {
                alternate(q, first, provider)
            } else {
                out.kinds[0]
            };
            out.kinds[2] = alternate(q, (post & 0xfa7f_c3ff) | 0x0200_0000, provider);
        } else {
            if !matches!(out.kinds[0], 0 | 6) {
                return Err(NtStatus::INVALID_PARAMETER);
            }
            out.kinds = [out.kinds[0]; 3];
        }
        out.alignment = q[0x50 / 4];
        if !out.alignment.is_power_of_two() {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        desc.size = input.extent;
        if !flags.physical_pitch {
            desc.size = desc.size.wrapping_add(u64::from(q[0x4c / 4]));
        }
        if let Some(device) = policy.device {
            out.alignment = device.align(out.alignment, flags.usage);
        }
        flags.select(policy, threshold, provider, desc, out)?;

        if let Some(instances) = provider.instances() {
            instances.scale(m, input, desc);
        }
        if input.flags & (1 << 30) != 0 {
            input.extent = u64::from(policy.fixed_extent);
            desc.size = u64::from(SMALL);
            out.alignment = SMALL;
            out.page = SMALL;
        }
        if let Some(device) = policy.device {
            if let Some(n) = device.alignment_override {
                out.alignment = n;
            }
            if device.segment_rounding && input.flags & (1 << 10) != 0 {
                let segment = provider.segment();
                if segment != 15 {
                    let step = provider.segment_granularity(segment);
                    if step != 0 {
                        desc.size = round(desc.size, step);
                    }
                }
            }
        }
        if desc.size == 0 {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        input.size = desc.size;
        m.providers.page = out.page;
        m.providers.planes = [out.kinds[0], out.kinds[2]];
        m.set_record_word(0x10, input.pitch);
        m.record[0x14..0x1c].copy_from_slice(&input.size.to_le_bytes());
        m.record[0x1c..0x24].copy_from_slice(&(input.size - 1).to_le_bytes());
        Ok(())
    }
}
