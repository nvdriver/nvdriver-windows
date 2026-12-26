//! GB202 interrupt masks used by the ordinary RM adapter guard on 621.01.
//! Bind only the installed AC36A0/AC3870 and 333D70/333DC0 controller
//! profile. Register requests go through the platform's checked service.
#[derive(Clone, Copy, Default)]
pub struct Vectors {
    /// G+454C, byte offset relative to aperture zero.
    pub base: u32,
    /// MMU+478. Absent MMU contributes neither vector.
    pub mmu: u32,
    pub vector_308: u32,
    pub vector_30c: u32,
    pub vector_314: u32,
    pub group_2: u64,
    pub group_4: u64,
    pub group_6: u64,
    pub mask_2f8: u64,
    pub mask_300: u64,
    pub mask_520: u64,
}

/// Stable adapter properties, pinned for the duration of the guard.
#[derive(Clone, Copy, Default)]
pub struct Device {
    pub instance: u32,
    pub secondary: u32,
    pub blocked_b28: bool,
    pub a4f: bool,
    pub a53: bool,
    pub a43: bool,
    pub a45: bool,
    pub a79: bool,
    pub de8: bool,
    pub f80: bool,
    pub f81: bool,
    pub flag_5475: bool,
    pub flag_5479: bool,
    pub flag_2ec: bool,
    pub flag_2ee: bool,
    pub vectors: Vectors,
}

/// Resolved dispatch calls for differential observation. Some installed
/// methods have no effect, or ignore one of their two word indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Mask {
        nonzero_mode: bool,
        word: u32,
        bits: u32,
    },
    Mode(u32),
    Bitmap {
        stored: bool,
    },
    Fallback,
    QueryMask,
    Vector,
}

pub trait Platform {
    /// Dropping this guard releases the optional per-instance lock.
    type Guard<'a>
    where
        Self: 'a;
    fn lookup(&self, index: u32) -> Option<&Device>;
    fn enter(&self, index: u32) -> Self::Guard<'_>;
    fn group_state(&self) -> u8;
    fn select(&self, state: u8);
    fn control(&self) -> u32;
    fn set_control(&self, value: u32);
    /// Return P+2538 when P+2548 is set, zero otherwise.
    fn mode(&self) -> u32;
    fn auxiliary_enter(&self);
    /// 13D7F0 followed by the +1D0 output test and conditional 137D60.
    fn auxiliary_leave(&self);
    fn diagnostic(&self, site: u32);
    /// 14012EF00, aperture zero, instance zero, null final argument.
    fn write(&self, offset: u32, bits: u32);
    fn observe(&self, _call: Call) {}
}

fn halves(mask: u64) -> [u32; 2] {
    [mask as u32, (mask >> 32) as u32]
}

// 1401335B0 checks the full 64-bit value, independently for each group.
fn checked(io: &impl Platform, mask: u64) -> u64 {
    let site = match mask {
        0 => 0x784,
        0xffff => 0x785,
        0xffff_ffff => 0x786,
        u64::MAX => 0x787,
        _ => return mask,
    };
    io.diagnostic(site);
    0
}

impl Vectors {
    // 140333CB0 and 140333CF0 use wrapping 32-bit byte offsets.
    fn request(&self, io: &impl Platform, nonzero_mode: bool, word: u32, bits: u32) {
        let offset = if nonzero_mode { 0x1200 } else { 0x1400 };
        io.write(
            self.base
                .wrapping_add(offset)
                .wrapping_add(word.wrapping_mul(4)),
            bits,
        )
    }

    fn extra(&self, io: &impl Platform, nonzero_mode: bool, mask: u64) {
        for (word, bits) in halves(mask).into_iter().enumerate() {
            if bits == 0 {
                continue;
            }
            io.observe(Call::Mask {
                nonzero_mode,
                word: word as u32,
                bits,
            });
            // Both installed methods return without writing for word 1.
            if word == 0 {
                let offset = if nonzero_mode { 0x1608 } else { 0x1610 };
                io.write(self.base.wrapping_add(offset), bits);
            }
        }
    }

    fn mmu_request(&self, io: &impl Platform, nonzero_mode: bool) {
        let mut bits = 0;
        if self.mmu & 8 != 0 {
            bits |= 1 << (self.vector_308 & 31)
        }
        if self.mmu & 1 != 0 {
            bits |= 1 << (self.vector_30c & 31)
        }
        if bits != 0 {
            // Both vector bits use the word selected by +30C.
            self.request(io, nonzero_mode, self.vector_30c >> 5, bits)
        }
    }

    fn pair(&self, io: &impl Platform, nonzero_mode: bool) -> u32 {
        if !self.group_6.is_power_of_two() {
            io.diagnostic(if nonzero_mode { 0x21c } else { 0x28c });
        }
        if self.group_6 == 0 {
            0
        } else {
            self.group_6.trailing_zeros() * 2
        }
    }
}

impl Device {
    fn eligible(&self) -> bool {
        self.instance < 32
            && self.secondary & (1 << self.instance) == 0
            && !self.blocked_b28
            && self.a4f
            && !self.a53
            && !self.a43
            && self.a45
    }

    // 1400E8210 / 1400E8260 -> 140137250 -> 140135940 / 140135BD0.
    fn route(&self, io: &impl Platform, mode: u32) {
        io.observe(Call::Mode(mode));
        if self.f80 && !self.flag_5475 {
            return;
        }
        let nonzero_mode = mode != 0;
        let v = &self.vectors;
        v.mmu_request(io, nonzero_mode);
        let pair = v.pair(io, nonzero_mode);
        // These words take the high half first. The subsequent +1D8
        // and +1E0 callbacks instead take their low half first.
        let source = halves(v.mask_2f8);
        let other = halves(v.mask_300);
        for i in [1, 0] {
            let bits = if nonzero_mode {
                source[i]
            } else if !self.flag_5479 {
                u32::MAX
            } else if source[i] != 0 {
                other[i]
            } else {
                0
            };
            if bits != 0 {
                v.request(io, nonzero_mode, pair + (1 - i as u32), bits)
            }
        }
        let mask = if nonzero_mode {
            io.observe(Call::QueryMask);
            let mut active = checked(io, v.group_2);
            if self.a79 {
                active |= checked(io, v.group_4)
            }
            if active == 0 {
                io.diagnostic(0x89)
            }
            !active
        } else {
            v.mask_520
        };
        v.extra(io, nonzero_mode, mask)
    }

    fn begin(&self, io: &impl Platform) {
        if self.a79 {
            io.auxiliary_enter()
        }
        self.route(io, 0);
        if self.flag_2ee {
            let _guard = io.enter(self.instance);
            io.set_control(io.control() & !1);
            if self.flag_2ec {
                io.observe(Call::Vector);
                let n = self.vectors.vector_314;
                if n != u32::MAX {
                    self.vectors.request(io, true, n >> 5, 1 << (n & 31))
                }
            }
            // Installed +268 returns 56h without accessing the bitmap.
            io.observe(Call::Bitmap { stored: true });
            io.observe(Call::Mode(io.mode()));
        }
    }

    fn end(&self, io: &impl Platform) {
        if self.flag_2ee {
            let _guard = io.enter(self.instance);
            io.set_control(io.control() | 1);
            // +268 ignores the local 320-bit all-ones input as well.
            io.observe(Call::Bitmap { stored: false });
        } else if !self.de8 && !self.f80 && !self.f81 {
            // Installed +2B8 returns zero unconditionally.
            io.observe(Call::Fallback);
        }
        self.route(io, io.mode());
        if self.a79 {
            io.auxiliary_leave()
        }
    }
}

fn transition(io: &impl Platform, index: u32, acquiring: bool) {
    let Some(device) = io.lookup(index).filter(|d| d.eligible()) else {
        return;
    };
    let saved = io.group_state();
    io.select(0);
    if acquiring {
        device.begin(io)
    } else {
        device.end(io)
    }
    io.select(saved)
}

/// 140104710, flags zero, under the global registry lock.
pub fn acquired(io: &impl Platform, index: u32) {
    transition(io, index, true)
}
/// 1401048E0, flags zero, before clearing the slot owner.
pub fn releasing(io: &impl Platform, index: u32) {
    transition(io, index, false)
}
