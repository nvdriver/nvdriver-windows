//! R620 41h launch records. The caller owns the descriptors and mappings.
//! Resolve addresses in the order observed at 1409584C0 and 1401B8A20.

use crate::gpu::fsp::{FMC_ARGS_R620_BYTES, FMC_ARGS_R620_MAGIC};
use crate::gpu::ga10x_gsp::{LayoutError, Queues};
use nv_win_abi::NvStatus;

pub const RM_BYTES: usize = 0xc8;

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// Values at descriptor +68 and +74, before FMC target encoding.
#[derive(Clone, Copy, Debug)]
pub struct Descriptor<D> {
    pub source: D,
    pub kind: u32,
    pub attribute: u32,
}

impl<D> Descriptor<D> {
    pub fn target(&self) -> u32 {
        match self.kind {
            1 => 1 + u32::from(self.attribute != 0),
            2 => 0,
            _ => 3,
        }
    }
}

/// A00 is the ordinary metadata descriptor. Only selector one uses A60.
#[derive(Clone, Copy, Debug)]
pub struct FmcDescriptors<D> {
    pub metadata: Descriptor<D>,
    pub libos: Descriptor<D>,
}

impl<D> FmcDescriptors<D> {
    pub fn select(
        selector: u32,
        a00: Descriptor<D>,
        a60: Descriptor<D>,
        libos: Descriptor<D>,
    ) -> Self {
        Self {
            metadata: if selector == 1 { a60 } else { a00 },
            libos,
        }
    }

    /// 140956D30 and 1401B4A70 allocate A00 and A88 with different attributes.
    pub fn ordinary(wpr: D, libos: D) -> Self {
        Self {
            metadata: Descriptor {
                source: wpr,
                kind: 1,
                attribute: 0,
            },
            libos: Descriptor {
                source: libos,
                kind: 1,
                attribute: 1,
            },
        }
    }
}

/// Values from the three optional GPU objects and the adapter instance.
/// Absent objects contribute zero. G+3C8 returns zero for this role.
#[derive(Clone, Copy, Debug, Default)]
pub struct FmcPolicy {
    pub flags_2760: u32,
    pub flags_26b8: u32,
    pub flags_2758: u32,
    pub byte_159: u8,
    pub byte_a4c: u8,
    pub bit_a4d: bool,
    pub reject_138: bool,
}

impl FmcPolicy {
    /// A missing mapping is checked only after the F81 gate. A late
    /// rejection leaves a fully populated record, including both addresses.
    pub fn write<D: Copy>(
        &self,
        active: bool,
        mapped: Option<&mut [u8]>,
        descriptors: FmcDescriptors<D>,
        mut translate: impl FnMut(D) -> u64,
        read_488: Option<impl FnMut() -> u64>,
    ) -> Result<(), NvStatus> {
        if !active {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        let out = mapped
            .ok_or(NvStatus(0x40))?
            .first_chunk_mut::<FMC_ARGS_R620_BYTES>()
            .ok_or(NvStatus::INVALID_ARGUMENT)?;
        crate::le::idx::zero(out);
        put32(out, 0, FMC_ARGS_R620_MAGIC);
        out[4..6].copy_from_slice(&(FMC_ARGS_R620_BYTES as u16).to_le_bytes());
        put32(out, 0x20, self.flags_2760);
        if let Some(mut read_488) = read_488 {
            put32(out, 0xc0, read_488() as u32);
            put32(out, 0xc4, (read_488() >> 32) as u32);
        }
        put32(
            out,
            0x20,
            self.flags_2760 | self.flags_26b8 | self.flags_2758,
        );
        out[0xf8] = self.byte_159;
        put64(out, 0x48, translate(descriptors.metadata.source));
        put32(out, 0x44, 0x100);
        put32(out, 0x40, descriptors.metadata.target());
        out[0x5c] = 1;
        out[0x5e] = self.byte_a4c;
        put32(out, 0x60, u32::from(self.bit_a4d));
        put64(out, 0x88, translate(descriptors.libos.source));
        put32(out, 0x80, descriptors.libos.target());
        if self.reject_138 {
            return Err(NvStatus::NOT_SUPPORTED);
        }
        Ok(())
    }
}

/// Queue-owner fields consumed by 1401B8A20. Count includes the table itself.
#[derive(Clone, Copy, Debug)]
pub struct RmQueues {
    pub first_pte: u64,
    pub command_offset: u64,
    pub command_bytes: u64,
    pub parameters: [u32; 6],
    pub encrypted: bool,
}

impl RmQueues {
    pub fn new(layout: &Queues, first_pte: u64) -> Self {
        Self {
            first_pte,
            command_offset: layout.cmdq,
            command_bytes: layout.cmdq_bytes,
            parameters: layout.r620_parameters(),
            encrypted: layout.encrypted,
        }
    }
}

/// Descriptor for the translated address and the original data length.
/// For radix-backed pairs the descriptor is the root, never the data.
#[derive(Clone, Copy, Debug)]
pub struct Region<D> {
    pub source: D,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RmBuffers<D> {
    /// S+69F10, only while mapped at S+69F20.
    pub mapped_69f10: Option<Region<D>>,
    /// S+AC0 for G[B20]+88.
    pub buffer_ac0: Option<Region<D>>,
    /// S+69F28, only while mapped at S+69F38.
    pub shared_page: Option<Region<D>>,
    pub ucodes: Option<Region<D>>,
    /// G[2300]+170, while mapped at +180, with a DWORD length at +188.
    pub mapped_170: Option<(D, u32)>,
    pub context_dump: Option<Region<D>>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RmBoot {
    pub gpu_index: u32,
    pub flags_a54: u32,
    pub reset: Option<[u32; 2]>,
}

impl RmBoot {
    /// Resolve mapped pairs in producer order. A zero physical address is
    /// distinct from an absent descriptor. Reset bypasses the stack query.
    pub fn write<D: Copy>(
        &self,
        page: &mut [u8],
        queues: &RmQueues,
        buffers: &RmBuffers<D>,
        stack_placement: impl FnOnce() -> Option<u32>,
        mut translate: impl FnMut(D) -> u64,
    ) -> Result<(), LayoutError> {
        let out = page
            .first_chunk_mut::<RM_BYTES>()
            .ok_or(LayoutError::Truncated)?;
        crate::le::idx::zero(out);
        put32(out, 0, 0x2050_5347);
        out[4..6].copy_from_slice(&(RM_BYTES as u16).to_le_bytes());
        put64(out, 0x18, queues.first_pte);
        put32(out, 0x44, queues.parameters[5]);
        put64(out, 0x20, queues.command_offset);
        put64(
            out,
            0x28,
            queues.command_offset.wrapping_add(queues.command_bytes),
        );
        for (i, word) in queues.parameters[..5].iter().enumerate() {
            put32(out, 0x30 + 4 * i, *word);
        }
        out[0x10] = u8::from(queues.encrypted);
        if let Some([lo, hi]) = self.reset {
            out[8] = 1;
            put32(out, 0x50, lo);
            put32(out, 0x54, hi);
        } else if matches!(stack_placement(), None | Some(0 | 2)) && self.flags_a54 & 0x20 == 0 {
            out[8] = 2;
        }
        put32(out, 0x64, self.gpu_index);
        let mut pair = |at, region: Option<Region<D>>| {
            if let Some(r) = region {
                put64(out, at, translate(r.source));
                put64(out, at + 8, r.bytes);
            }
        };
        pair(0x68, buffers.mapped_69f10);
        pair(0xb8, buffers.context_dump);
        pair(0x78, buffers.buffer_ac0);
        pair(0x88, buffers.shared_page);
        pair(0x98, buffers.ucodes);
        if let Some((source, len)) = buffers.mapped_170 {
            if len != 0 {
                pair(
                    0xa8,
                    Some(Region {
                        source,
                        bytes: u64::from(len),
                    }),
                );
            }
        }
        Ok(())
    }
}
