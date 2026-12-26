//! 621.01 RM surface layout, before WDDM placement. Page codes in
//! the RM attributes and the WDDM page selector are distinct.
//! See 140415780, 1403f2c50, 140307010, 1409faaf0 and 1406e2f40.

use nv_win_abi::NvStatus;

pub const COMMAND: u32 = 0x2080_1342;
pub const BYTES: usize = 0x38;
const SMALL: u64 = 4096;
const LARGE: [u64; 3] = [1 << 21, 1 << 29, 1 << 38];
const REQUEST_ALIGNMENT: u32 = 0x180;
const STRICT: u32 = 1 << 8;
pub const QUERY: u32 = 1 << 28;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attributes {
    pub primary: u32,
    pub secondary: u32,
}

impl Attributes {
    // 1403cd9c0. Secondary zero and one both decode to 2 MiB.
    fn mode(self) -> u32 {
        match (self.primary >> 23) & 3 {
            3 => 2 + ((self.secondary >> 20) & 3).max(1),
            mode => mode,
        }
    }

    fn set_page(&mut self, page: u64) -> bool {
        let mode = match page {
            SMALL => 1,
            65536 | 131072 => 2,
            _ => {
                let Some(i) = LARGE.iter().position(|&n| n == page) else {
                    return false;
                };
                self.secondary = (self.secondary & !(3 << 20)) | (((i + 1) as u32) << 20);
                3
            }
        };
        self.primary = (self.primary & !(3 << 23)) | (mode << 23);
        true
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Mmu {
    /// 1406e6130 uses 128 KiB for V+4d0 and V+470 otherwise.
    pub big_page: u64,
    /// V+6710..6712, individually gated even for explicit requests.
    pub large: [bool; 3],
}

#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub mmu: Option<Mmu>,
    pub force_small: bool,
    pub prefer_2m: bool,
    pub compression_quantum: u32,
    pub compression_floor: bool,
    pub round_small_compressed: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Request {
    pub size: u64,
    pub flags: u32,
    pub attributes: Attributes,
}

/// The placement callback receives a byte alignment and returns a mask.
/// Keep these representations separate even on failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub size: u64,
    pub alignment: u64,
}

impl Policy {
    /// RM 140307010. The public control supplies a client value from its
    /// object and zero for the second preference input. Preserve all
    /// unrelated attributes and leave both words intact on rejection.
    pub fn normalize(&self, r: &mut Request, client: u32, preference: u32) -> Option<u64> {
        let mode = r.attributes.mode();
        let restricted = restricted(r.flags, r.attributes);
        let page = match self.mmu {
            None => SMALL,
            Some(_) if self.force_small => SMALL,
            // 14001ae90 returns 1000h in this image.
            Some(_) if restricted => {
                if mode >= 2 {
                    return None;
                }
                SMALL
            }
            Some(mmu) => match mode {
                0 if mmu.large[0] && r.size >= LARGE[0] && self.prefer_2m => LARGE[0],
                0 if preference != 0
                    || r.size >= 0x8000
                    || client != 0
                    || r.attributes.secondary & 0x300 == 0x200 =>
                {
                    mmu.big_page
                }
                0 | 1 => SMALL,
                2 => mmu.big_page,
                _ => {
                    let i = (mode - 3) as usize;
                    if !mmu.large[i] {
                        return None;
                    }
                    LARGE[i]
                }
            },
        };
        r.attributes.set_page(page).then_some(page)
    }

    /// 1409faaf0 → 1406e2f40. A larger compatible alignment changes
    /// the result mask independently of the quantum used for size.
    pub fn align(
        &self,
        r: &Request,
        geometry: &mut Geometry,
        offset: u64,
        minimum_mask: u64,
    ) -> NvStatus {
        let compressed = r.attributes.primary & 0x3000 != 0;
        let h = u64::from(self.compression_quantum);
        let mut mask = if compressed && self.compression_floor {
            u64::from(self.compression_quantum.wrapping_sub(1))
        } else {
            minimum_mask
        };
        let mode = r.attributes.mode();
        let page = match mode {
            0 => return NvStatus::INVALID_ARGUMENT,
            1 => SMALL,
            2..=5 => {
                let Some(mmu) = self.mmu else {
                    return NvStatus::INVALID_ARGUMENT;
                };
                if mode == 2 {
                    mmu.big_page
                } else {
                    let i = (mode - 3) as usize;
                    if !mmu.large[i] {
                        return NvStatus::INVALID_ARGUMENT;
                    }
                    LARGE[i]
                }
            }
            _ => return NvStatus::INVALID_ARGUMENT,
        };
        if page == 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        mask = mask.max(page - 1);
        if compressed {
            if mode == 1 && r.flags & (1 << 19) == 0 && self.round_small_compressed {
                if h == 0 {
                    return NvStatus::INVALID_ARGUMENT;
                }
                geometry.size = round(geometry.size.wrapping_add(offset), h);
            } else {
                mask = mask.max(u64::from(self.compression_quantum.wrapping_sub(1)));
            }
        }
        let Some(quantum) = mask.checked_add(1) else {
            return NvStatus::INVALID_ARGUMENT;
        };
        let desired = geometry.alignment;
        let compatible =
            desired != 0 && (desired.is_multiple_of(quantum) || quantum.is_multiple_of(desired));
        if desired != 0 && !compatible && r.flags & STRICT != 0 {
            geometry.alignment = 0;
            return NvStatus::INVALID_ARGUMENT;
        }
        geometry.alignment = if compatible {
            desired.max(quantum) - 1
        } else {
            mask
        };
        geometry.size = round(geometry.size.wrapping_add(offset), quantum);
        NvStatus::OK
    }
}

// These instructions perform the addition at 64 bits before the DIV.
// The hardware provider supplies a positive, possibly non-power-of-two unit.
fn round(size: u64, unit: u64) -> u64 {
    let sum = size.wrapping_add(unit - 1);
    sum - sum % unit
}

/// The transient state consumed by the second memory-manager pass.
/// The first three geometry words originate at 18h, 1Ch and 20h.
#[derive(Clone, Copy, Debug)]
pub struct Work {
    pub client: u32,
    pub object: u32,
    pub resource_type: u32,
    pub flags: u32,
    pub attributes: Attributes,
    pub dimensions: [u32; 2],
    pub pitch: u32,
    pub size: u64,
    pub alignment_mask: u64,
    pub extra: u64,
    pub kind: u32,
}

pub type Payload = [u8; BYTES];
fn word(p: &Payload, offset: usize) -> u32 {
    u32::from_le_bytes(p[offset..offset + 4].try_into().unwrap())
}
fn put(p: &mut Payload, offset: usize, value: u32) {
    p[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

impl Policy {
    /// 140415780 and 1403f2c50. The caller supplies workspace ownership
    /// and the second pass. No output is valid before that pass starts.
    /// Preserve its partial writes to the two attributes and kind on error.
    pub fn query<S: core::borrow::BorrowMut<Work>>(
        &self,
        client: u32,
        object: u32,
        p: &mut Payload,
        acquire: impl FnOnce(Work) -> Option<S>,
        finish: impl FnOnce(&mut Work) -> NvStatus,
    ) -> NvStatus {
        let resource_type = word(p, 0);
        if resource_type >= 0x12 {
            return NvStatus::INVALID_ARGUMENT;
        }
        let mut request = Request {
            size: u64::from_le_bytes(p[0x10..0x18].try_into().unwrap()),
            flags: word(p, 8),
            attributes: Attributes {
                primary: word(p, 4),
                secondary: word(p, 0x34),
            },
        };
        let mut geometry = Geometry {
            size: request.size,
            alignment: if request.flags & REQUEST_ALIGNMENT == 0 {
                SMALL
            } else {
                u64::from(word(p, 0x28))
            },
        };
        let Some(mut storage) = acquire(Work {
            client,
            object,
            resource_type,
            flags: request.flags,
            attributes: request.attributes,
            dimensions: [word(p, 0x18), word(p, 0x1c)],
            pitch: word(p, 0x20),
            size: request.size,
            alignment_mask: 0,
            extra: 0,
            kind: 0,
        }) else {
            return NvStatus(0x51);
        };
        if self.normalize(&mut request, client, 0).is_none() {
            return NvStatus(0x40);
        }
        let status = self.align(&request, &mut geometry, 0, 0);
        if status != NvStatus::OK {
            return status;
        }
        let w = storage.borrow_mut();
        w.size = geometry.size;
        w.alignment_mask = geometry.alignment;
        w.attributes = request.attributes;
        w.flags |= QUERY;
        let status = finish(w);
        w.flags = request.flags;
        put(p, 4, w.attributes.primary);
        put(p, 0x34, w.attributes.secondary);
        put(p, 0x2c, w.kind);
        if status != NvStatus::OK {
            return status;
        }
        if w.attributes.primary & 0x30000 != 0x20000 {
            put(p, 0x20, w.pitch);
        }
        // 1403f2fc3 stores the first dimension on both paths. The LCM
        // helper called with flags & 8 has no consumed result.
        put(p, 0x18, w.dimensions[0]);
        put(p, 0x28, w.alignment_mask.wrapping_add(1) as u32);
        p[0x10..0x18].copy_from_slice(&w.size.to_le_bytes());
        put(p, 0x24, w.extra as u32);
        put(p, 0x30, 0);
        NvStatus::OK
    }
}

/// Memory-manager and frame-buffer inputs to the GB202 query service.
/// Keep initialized hardware and registry values distinct from P+04/+34.
#[derive(Clone, Copy, Debug, Default)]
pub struct Kinds {
    /// [GPU+2228]+2d0 points to the configuration containing +3 and +4.
    pub disable_compression: bool,
    pub prefer_kind_9: bool,
    /// 140305659 and 140305a06.
    pub force_pte_kind: u32,
    pub disable_compressible_pte_kinds: bool,
    /// 1403068b5..c7. GPU+547d and X+2e7 must both be present.
    pub allow_restricted: bool,
}

fn restricted(flags: u32, attrs: Attributes) -> bool {
    flags & ((1 << 19) | (1 << 24)) == 0 && attrs.primary & 0x0600_0000 != 0
}

impl Kinds {
    /// 1403d8d40, with the 18-entry type table at 1403d8ebc and
    /// X+1b0/+1b8 selected by 1417b2800 for architecture index 41h.
    pub(crate) fn select(self, ty: u32, compression: u32) -> u32 {
        if self.force_pte_kind == 5 {
            return 6;
        }
        match ty {
            1 | 0x10 => {
                if compression == 0 || self.disable_compressible_pte_kinds {
                    6
                } else {
                    8
                }
            }
            4 | 7 | 9 | 0x12.. => 7,
            _ if compression == 0 || self.disable_compression => 6,
            _ if compression == 3 || self.prefer_kind_9 => 9,
            _ => 8,
        }
    }
}

impl Policy {
    /// 140305bf0 → 1406e31f0 for a single GPU, query bit set.
    /// The descriptor is a shallow copy. Kind lives in the shared
    /// auxiliary record, but A and B are committed only at 1406e3545.
    pub fn finish_query(&self, w: &mut Work, caps: Kinds) -> NvStatus {
        let mut attrs = w.attributes;
        if w.flags & QUERY == 0 || attrs.primary & 0x400 != 0 {
            return NvStatus::INVALID_ARGUMENT;
        }
        let local = restricted(w.flags, attrs);
        if attrs.secondary & 12 == 0 {
            attrs.secondary |= if local { 8 } else { 4 };
        }
        let mut compression = (attrs.primary >> 12) & 3;
        if compression != 0 {
            // The constant returned by 14001ae90 is 4 KiB. For
            // class 1 both the small-page and restricted tests apply.
            let eligible = self.mmu.is_some()
                && (!local || (self.round_small_compressed && caps.allow_restricted));
            if caps.disable_compression || !eligible {
                if !caps.disable_compression && compression == 1 {
                    return NvStatus::NOT_SUPPORTED;
                }
                attrs.primary &= !0x3000;
                compression = 0;
            }
        }
        w.kind = caps.select(w.resource_type, compression);
        // 1409fbf10. Properties 5 and 1 point at the same predicate.
        let compressible = (8..=14).contains(&w.kind);
        if !compressible {
            attrs.primary &= !0x3000;
        } else if attrs.mode() == 1 && compression == 1 && !self.round_small_compressed {
            return NvStatus::NOT_SUPPORTED;
        }
        if attrs.secondary & (1 << 17) == 0 {
            let low = if compressible && w.flags & (1 << 19) == 0 {
                2
            } else {
                1
            };
            attrs.secondary = (attrs.secondary & !3) | low;
        }
        w.attributes = attrs;
        NvStatus::OK
    }
}

/// The memory system's 28h-byte record at C+2D0. Keep the complete
/// response for the lifetime of its owner, including unconsumed fields.
#[repr(transparent)]
pub struct Compression(pub [u8; 0x28]);

impl Compression {
    /// 1403dbd00 → 1403dada0 (architecture 41h, role 1). The caller
    /// supplies the internal client/object, allocation and RM interface.
    /// Dropping a failed allocation owner discards any partial response.
    pub fn load<S: core::borrow::BorrowMut<Self>>(
        client: u32,
        object: u32,
        allocate: impl FnOnce() -> Option<S>,
        control: impl FnOnce(u32, u32, u32, &mut [u8; 0x28]) -> NvStatus,
    ) -> Result<S, NvStatus> {
        let mut owner = allocate().ok_or(NvStatus::INSUFFICIENT_RESOURCES)?;
        let data = &mut owner.borrow_mut().0;
        data.fill(0);
        match control(client, object, 0x2080_0a1c, data) {
            NvStatus::OK => Ok(owner),
            status => Err(status),
        }
    }

    /// 1409fab24, 1406e3119, 1406e31f0 and 1403d8d40.
    /// Leave the MMU, memory manager and override inputs intact.
    pub fn apply(&self, policy: &mut Policy, kinds: &mut Kinds) {
        policy.compression_floor = self.0[1] != 0;
        policy.compression_quantum = u32::from_le_bytes(self.0[0x14..0x18].try_into().unwrap());
        kinds.disable_compression = self.0[3] != 0;
        kinds.prefer_kind_9 = self.0[4] != 0;
    }
}
