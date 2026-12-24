//! PTE kinds of an ordinary WDDM allocation, 621.47.
//!
//! 1418db5f0 builds the descriptor, 1418df110 asks RM for the layout
//! three times (operation 12h, control 20801342h at 14015da40) and stores
//! the answers at B+7c, B+7d and B+7e. 1400a64d0 returns B+7d for a
//! compression-eligible mapping and B+7e otherwise. 1400a6710 is the
//! "compression requested and placed" predicate read by 1419b22a0.
//!
//! Only the kinds, the two attribute words and the descriptor flags are
//! committed. The geometry computed by the layout query is discarded:
//! the caller's size and alignment are produced elsewhere.

use super::{
    layout::{Descriptor, Options},
    AllocationInput, Metadata, Providers, Surface,
};
use crate::surface::layout::{Kinds, Payload, Policy, Work, BYTES};
use nv_win_abi::{NtStatus, NvStatus};

/// RM-side inputs of control 20801342h.
#[derive(Clone, Copy, Debug)]
pub struct Rm {
    pub layout: Policy,
    pub kinds: Kinds,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PteKinds {
    /// B+7c, B+7d, B+7e.
    pub kinds: [u8; 3],
    /// B+1c0 & 3000h once the placement is active (1400a6710).
    pub compressed: bool,
}

impl PteKinds {
    /// The state of an allocation whose layout was never queried.
    pub const PLAIN: Self = Self {
        kinds: [6; 3],
        compressed: false,
    };
}

fn put(p: &mut Payload, offset: usize, value: u32) {
    p[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn word(p: &Payload, offset: usize) -> u32 {
    u32::from_le_bytes(p[offset..offset + 4].try_into().unwrap())
}

impl Rm {
    /// 14015da40 -> 20801342h. The kind word is consumed even when the
    /// control fails, as 1418df4ef and 1418df593 do.
    fn query(&self, p: &mut Payload) -> NvStatus {
        self.layout.query(0, 0, p, Some::<Work>, |w| {
            self.layout.finish_query(w, self.kinds)
        })
    }

    fn alternate(&self, primary: &Payload, attributes: u32) -> u8 {
        let mut other = *primary;
        put(&mut other, 4, attributes);
        let _ = self.query(&mut other);
        word(&other, 0x2c) as u8
    }
}

impl Metadata {
    fn scratch(&self) -> Self {
        Self {
            surface: Surface {
                words: self.surface.words,
            },
            attributes2: self.attributes2,
            providers: Providers::default(),
            record: self.record,
            layout: self.layout,
            packing: self.packing,
            selectors: self.selectors,
        }
    }

    /// Run the descriptor normalisation and the three layout queries
    /// for one allocation. `input` is left as it was found. Nothing is
    /// committed on failure.
    pub fn pte_kinds(
        &mut self,
        input: &mut AllocationInput,
        options: Options,
        rm: &Rm,
    ) -> Result<PteKinds, NtStatus> {
        let saved = (input.extent, input.pitch, input.width, input.height);
        let mut scratch = self.scratch();
        let mut desc = Descriptor::default();
        let normalized = scratch.normalize_layout(input, options, &mut desc);
        let pitch = input.pitch;
        let extent = input.extent;
        (input.extent, input.pitch, input.width, input.height) = saved;
        normalized?;
        if desc.surface_type >= 0x12 {
            return Err(NtStatus::INVALID_PARAMETER);
        }
        let physical_pitch = scratch.packing[0] & (1 << 17) != 0;
        let compressed = scratch.record_word(0x24) & 0x3000 != 0;

        let mut q: Payload = [0; BYTES];
        put(&mut q, 0, desc.surface_type);
        put(&mut q, 4, desc.primary);
        put(&mut q, 8, desc.flags);
        let size = if physical_pitch { extent } else { desc.size };
        q[0x10..0x18].copy_from_slice(&size.to_le_bytes());
        put(&mut q, 0x18, desc.rows);
        put(&mut q, 0x1c, desc.width);
        put(&mut q, 0x20, pitch);
        put(&mut q, 0x28, 4096);
        put(&mut q, 0x34, desc.secondary);
        if rm.query(&mut q) != NvStatus::OK {
            return Err(NtStatus::NO_MEMORY);
        }
        let first = word(&q, 0x2c) as u8;
        let kinds = if physical_pitch || compressed {
            let post = word(&q, 4);
            let local = post & 0xf9ff_ffff;
            [
                first,
                if post != local {
                    rm.alternate(&q, local)
                } else {
                    first
                },
                rm.alternate(&q, (post & 0xfa7f_c3ff) | 0x0200_0000),
            ]
        } else {
            if !matches!(first, 0 | 6) {
                return Err(NtStatus::INVALID_PARAMETER);
            }
            [first; 3]
        };

        // 1418d81ff: without placement metadata (capability 37h) the
        // request is published as normalised.
        let mut secondary = scratch.record_word(0x50);
        if compressed && secondary & 3 == 0 {
            secondary |= 2;
        }
        self.packing[0] = scratch.packing[0];
        self.set_record_word(4, scratch.record_word(4));
        self.set_record_word(0x24, scratch.record_word(0x24));
        self.set_record_word(0x50, secondary);
        self.providers.planes = [kinds[0], kinds[2]];
        Ok(PteKinds { kinds, compressed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::layout::Mmu;

    fn rm() -> Rm {
        Rm {
            layout: Policy {
                mmu: Some(Mmu {
                    big_page: 65536,
                    large: [true, true, false],
                }),
                force_small: false,
                prefer_2m: false,
                compression_quantum: 65536,
                compression_floor: false,
                round_small_compressed: false,
            },
            kinds: Kinds::default(),
        }
    }

    fn options() -> Options {
        Options {
            cap0: true,
            cap88: false,
            extended_mask: false,
            preserve_cache: false,
            align_pitch: false,
            granularity: 0,
        }
    }

    fn private(attributes: u64, usage: u32, primary: u32) -> [u8; AllocationInput::PRIVATE_BYTES] {
        let mut p = [0u8; AllocationInput::PRIVATE_BYTES];
        p[0..4].copy_from_slice(&nv_win_abi::wddm::NVL_ESC_SIGNATURE.to_le_bytes());
        p[4..8].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        p[8..12].copy_from_slice(&0x24au32.to_le_bytes());
        p[12..16].copy_from_slice(&1u32.to_le_bytes());
        p[0x10..0x18].copy_from_slice(&attributes.to_le_bytes());
        p[0x20..0x24].copy_from_slice(&usage.to_le_bytes());
        // One local read and write segment, 4 bytes per element,
        // 1024 rows of 4096 bytes.
        p[0x72] = 1;
        p[0x76] = 1;
        p[0x7a] = 1;
        p[0x6e] = 4;
        p[0x6a..0x6e].copy_from_slice(&1024u32.to_le_bytes());
        p[0x10e..0x112].copy_from_slice(&4096u32.to_le_bytes());
        p[0x112..0x116].copy_from_slice(&(4096u32 * 1024).to_le_bytes());
        p[0x11e..0x122].copy_from_slice(&primary.to_le_bytes());
        p
    }

    fn run(
        attributes: u64,
        usage: u32,
        primary: u32,
        rm: &Rm,
    ) -> (Result<PteKinds, NtStatus>, Metadata) {
        let mut p = private(attributes, usage, primary);
        let mut input = AllocationInput::decode(&mut p).unwrap();
        let mut m = Metadata::capture(&p);
        let before = (input.extent, input.pitch, input.width, input.height);
        let r = m.pte_kinds(&mut input, options(), rm);
        assert_eq!(
            before,
            (input.extent, input.pitch, input.width, input.height)
        );
        (r, m)
    }

    #[test]
    fn an_uncompressed_request_keeps_kind_six_for_every_mapping() {
        let (r, m) = run(1 << 5, 0, 0, &rm());
        assert_eq!(r, Ok(PteKinds::PLAIN));
        assert_eq!(m.providers.planes, [6, 6]);
        assert_eq!(m.record_word(0x24) & 0x3000, 0);
    }

    #[test]
    fn a_compressed_texture_maps_local_pages_with_kind_eight() {
        // COMPR = ANY on a texture. The third query asks for system
        // memory without compression.
        let (r, m) = run(1 << 5, 0, 0x2000, &rm());
        assert_eq!(
            r,
            Ok(PteKinds {
                kinds: [8, 8, 6],
                compressed: true
            })
        );
        assert_eq!(m.providers.planes, [8, 6]);
        assert_eq!(m.record_word(0x24) & 0x3000, 0x2000);
        assert_eq!(m.record_word(0x50) & 3, 2);
    }

    #[test]
    fn a_compressed_depth_buffer_is_kind_eight_even_without_post_l2_compression() {
        let mut rm = rm();
        rm.kinds.prefer_kind_9 = true;
        let (depth, _) = run(1 << 4, 0, 0x2000, &rm);
        assert_eq!(depth.unwrap().kinds, [8, 8, 6]);
        let (colour, _) = run(1 << 3, 0, 0x2000, &rm);
        assert_eq!(colour.unwrap().kinds, [9, 9, 6]);
    }

    #[test]
    fn the_request_bits_that_forbid_compression_clear_it_before_the_query() {
        // Attribute bit 10, and with capability 0 the shared and
        // primary forms (40002h) unless attribute2 bit 9 is set.
        for attributes in [(1u64 << 5) | (1 << 10), (1 << 5) | (1 << 18), 1 << 1] {
            let (r, m) = run(attributes, 0, 0x2000, &rm());
            assert_eq!(r, Ok(PteKinds::PLAIN), "{attributes:#x}");
            assert_eq!(m.record_word(0x24) & 0x3000, 0);
            assert_eq!(m.packing[0] & 0x3000, 0);
        }
    }

    #[test]
    fn a_memory_system_without_compression_answers_kind_six() {
        let mut rm = rm();
        rm.kinds.disable_compression = true;
        let (r, _) = run(1 << 5, 0, 0x2000, &rm);
        assert_eq!(r.unwrap().kinds, [6, 6, 6]);
    }

    #[test]
    fn a_failed_query_commits_nothing() {
        // COMPR = REQUIRED on a system-memory request is refused by RM.
        let mut p = private(1 << 5, 0, 0x1000 | 0x0200_0000);
        let mut input = AllocationInput::decode(&mut p).unwrap();
        let mut m = Metadata::capture(&p);
        let record = m.record;
        assert_eq!(
            m.pte_kinds(&mut input, options(), &rm()),
            Err(NtStatus::NO_MEMORY)
        );
        assert_eq!(m.record, record);
        assert_eq!(m.providers.planes, [0, 0]);
    }
    #[test]
    fn the_cache_request_is_the_word_the_kept_mode_comes_from() {
        // 1418db5f0: without a record (word 34h zero) the request is the
        // plain attribute word at +122h; +FAh of the whole buffer is
        // another field (record word 40h) and never the request.
        for (request, preserve, kept) in [
            (1, true, 1),  // an explicit YES is kept
            (0, true, 2),  // DEFAULT becomes NO
            (2, true, 2),  // NO stays
            (1, false, 2), // without the capability every request is NO
        ] {
            let mut p = private(1 << 5, 0, 0);
            p[0x122] = request << 2;
            p[0xfa] = (request ^ 3) << 2;
            p[0x10a] = (request ^ 3) << 2;
            assert_eq!(Metadata::cache_request(&p) >> 2 & 3, u32::from(request));
            let mut input = AllocationInput::decode(&mut p).unwrap();
            let mut m = Metadata::capture(&p);
            let options = Options {
                preserve_cache: preserve,
                ..options()
            };
            m.pte_kinds(&mut input, options, &rm()).unwrap();
            assert_eq!(m.cache_attr() >> 2 & 3, kept, "{request} {preserve}");
        }
        // With a record, its word 50h at +10Ah (header included).
        let mut p = private(1 << 5, 0, 0);
        p[0xba + 0x34] = 1;
        p[0x10a] = 1 << 2;
        p[0x122] = 2 << 2;
        p[0xfa] = 2 << 2;
        assert_eq!(Metadata::cache_request(&p) >> 2 & 3, 1);
    }
}
