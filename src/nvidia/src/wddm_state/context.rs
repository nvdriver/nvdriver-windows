//! CreateContext classification and sizing. The creation payload,
//! per-DMA allocation and UMD submission length are separate quantities.
use crate::paging;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Factory {
    Ordinary,
    Virtual,
}

impl Factory {
    /// 140e0ecde..ee3c. The WDK flag at bit 2 alone is insufficient.
    pub fn select(flags: u32, support: bool, descriptor: u32) -> Option<Self> {
        match (flags & 0x10 != 0, support && descriptor & 0x0208_0000 != 0) {
            (false, false) => Some(Self::Ordinary),
            (true, true) => Some(Self::Virtual),
            _ => None,
        }
    }

    pub const fn input_size(self) -> usize {
        match self {
            Self::Ordinary => 0xdf5,
            Self::Virtual => 0xc84,
        }
    }

    /// Common classification only. Device, channel, role and peer
    /// checks remain separate admission steps. 1419034fe, 141909b6a.
    pub fn classify(self, flags: u32, private: Option<&[u8]>) -> Option<u32> {
        if flags & 1 != 0 {
            return Some(0);
        }
        let Some(p) = private else {
            return Some(1);
        };
        if p.len() != self.input_size() {
            return None;
        }
        let word = |i: usize| crate::le::idx::u32(p, i);
        if word(0) != 0x4e56_4441 || p[6..8] != [1, 0] || word(8) != p.len() as u32 || word(12) == 0
        {
            return None;
        }
        let class = word(0x10);
        // 140e10a10 jump table and 141908260 validator.
        let nibbles = word(match self {
            Self::Ordinary => 0xdf1,
            Self::Virtual => 0xc7c,
        });
        (matches!(class, 2..=8 | 10)
            && nibbles >> 12 == 0
            && (0..3).all(|i| (nibbles >> (i * 4)) & 15 <= 2))
        .then_some(class)
    }
}

pub const fn private_capacity(build: u32) -> u32 {
    if build >= 0x4502 {
        paging::PRIVATE_SIZE as u32
    } else {
        0x1198
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Limits {
    pub dma: u32,
    pub allocations: u32,
    pub patches: u32,
}

impl Limits {
    pub const fn new(dma: u32, allocations: u32, patches: u32) -> Self {
        Self {
            dma,
            allocations,
            patches,
        }
    }

    /// 140e10450. The caller resolves the channel and node descriptor
    /// before applying their limits. The live count includes this context.
    pub fn resolve(
        self,
        mode: u32,
        channel: Option<u8>,
        enabled: bool,
        contexts: u32,
    ) -> Option<Self> {
        if mode == 3 || (matches!(mode, 2 | 4) && channel.is_none()) {
            return Some(Self::new(0x3000, 0x100, 0x1c8));
        }
        let flags = channel?;
        let dma = if flags & 4 != 0 {
            0x3000
        } else if flags & 1 != 0 {
            0xc000
        } else {
            0x20000
        };
        let (allocations, patches) = match (enabled, contexts as i32) {
            (true, 61..) => (0x80, 0xa5),
            (true, 31..=60) => (0x100, 0x1c8),
            _ => (0x400, 0x800),
        };
        let cap = |request: u32, limit| {
            if request == 0 || request > limit {
                limit
            } else {
                request
            }
        };
        Some(Self::new(
            cap(self.dma, dma),
            cap(self.allocations, allocations),
            cap(self.patches, patches),
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Creation {
    Ordinary {
        limits: Limits,
        class: u32,
        physical: u32,
    },
    Recovery,
    Virtual,
}

impl Creation {
    /// 140e0f2e5..3ba and 140e0f533..584. The list override
    /// is applied after the special class-8 recovery case too.
    pub fn finish(self, descriptor: u32, virtual_capable: bool) -> Limits {
        let mut result = match self {
            Self::Virtual => return Limits::new(0x3000, 0, 0),
            Self::Recovery => Limits::new(0x3000, 0x80, 0xa5),
            Self::Ordinary {
                limits,
                class,
                physical,
            } => {
                if physical == 0 || matches!(class, 0 | 1 | 5..=7) {
                    limits
                } else {
                    Limits::new(0x3000, 0x20, 0x20)
                }
            }
        };
        if descriptor & 0x10000 != 0 && virtual_capable {
            result.allocations = 0;
            result.patches = 0;
        }
        result
    }
}

/// 140e0ead7..b23. When the private capability provider fails the
/// requested bit is inverted before the caller sees failure.
pub fn context_caps(
    existing: u32,
    factory: Factory,
    private_bit: Option<bool>,
    provider_ok: bool,
) -> u32 {
    match (factory, private_bit) {
        (Factory::Virtual, _) => existing | 3,
        (_, None) => existing | 1,
        (_, Some(bit)) => (existing & !2) | 1 | (u32::from(bit == provider_ok) << 1),
    }
}

/// 140e49ca0..ce9 (`ctxresolve.out`): GPFIFO submission entry cap for
/// private output `+0xDAC`. When descriptor bit 16 is set and bit 7 is
/// clear, caps `gpfifo_entries` at `0x180`; otherwise returns `gpfifo_entries`.
pub const fn channel_gpfifo_limit(descriptor: u32, gpfifo_entries: u32) -> u32 {
    if (descriptor & 0x1_0000) != 0 && (descriptor & 0x80) == 0 && gpfifo_entries > 0x180 {
        0x180
    } else {
        gpfifo_entries
    }
}

/// Inputs to the 621.01 ordinary channel return block. The three
/// identifiers are distinct channel properties (+130, +8, +10),
/// never a WDDM context pointer. Provider results are snapshots.
#[derive(Clone, Copy)]
pub struct ChannelInfo {
    pub id_130: u32,
    pub id_08: u32,
    pub id_10: u32,
    pub channel_flags: u8,
    pub engine_flags: u32,
    pub role: u32,
    pub provider_value: u64,
    pub role_value: u64,
    pub channel_value: u32,
}

/// 140e0f42f..463 and 1418d9f30. Without a published channel the
/// complete 81-byte range clears. With a channel the middle 20 bytes
/// remain owned by the caller.
pub fn write_private_channel(private: &mut [u8], channel: Option<ChannelInfo>) -> bool {
    let Some(out) = private.get_mut(0xd70..0xdc1) else {
        return false;
    };
    let Some(c) = channel else {
        crate::le::idx::zero(out);
        return true;
    };
    let flags = u32::from(c.channel_flags);
    for (i, n) in [
        c.id_130,
        c.id_08,
        flags & 1,
        flags >> 2 & 1,
        c.engine_flags >> 7 & 1,
    ]
    .into_iter()
    .enumerate()
    {
        out[i * 4..i * 4 + 4].copy_from_slice(&n.to_le_bytes());
    }
    crate::le::idx::zero(&mut out[0x14..0x20]);
    out[0x20..0x28].copy_from_slice(&c.provider_value.to_le_bytes());
    out[0x3c..0x40].copy_from_slice(&c.channel_value.to_le_bytes());
    crate::le::idx::fill(&mut out[0x40..0x44], 0xff);
    let extra = if matches!(c.role,0x0a|0x13..=0x15|0x36..=0x3b) {
        c.role_value
    } else {
        0
    };
    out[0x44..0x4c].copy_from_slice(&extra.to_le_bytes());
    out[0x4c] = 0;
    out[0x4d..0x51].copy_from_slice(&c.id_10.to_le_bytes());
    true
}

/// Stable fields needed by the software-scheduled context path. P is
/// UMD input to the constructor. It is never the DMA private buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ordinary {
    pub class: u32,
    pub requested: Limits,
    pub preference: Option<bool>,
    pub peer: Option<u32>,
    role_request: u32,
    timeout_flags: u32,
    pub mode: u32,
}

impl Ordinary {
    /// 141903440, 140e0e960, 140e0f0c4. Class zero bypasses the
    /// application validator but a supplied buffer is still accessed
    /// during finalization. Only consume complete caller-owned fields.
    pub fn decode(flags: u32, descriptor: u32, private: Option<&[u8]>) -> Option<Self> {
        let class = Factory::Ordinary.classify(flags, private)?;
        let mut request = Self {
            class,
            requested: Limits::default(),
            preference: None,
            mode: 0,
            peer: None,
            role_request: 0,
            timeout_flags: 0,
        };
        let mut class_eight = false;
        if let Some(p) = private {
            let word = |i: usize| Some(u32::from_le_bytes(p.get(i..i + 4)?.try_into().ok()?));
            let b = word(0x14)?;
            class_eight = word(0x10)? == 8;
            if class != 0 {
                // 141903d02..3d99, 141903e21. The lower bit is the
                // alternative only on roles without flag 10000h.
                if (b & 8 != 0) != (descriptor & 0x10000 != 0) || b & 0xa == 0 || word(0xd64)? == 2
                {
                    return None;
                }
                request.mode = (b >> 5) & 7;
                request.role_request = word(0x18)? & 0x18;
                request.timeout_flags = b & ((1 << 21) | (1 << 26));
            }
            if b & 0x8000 != 0 {
                request.peer = Some(word(0xd54)?);
            }
            request.preference = Some(b & 0x4000 != 0);
            request.requested = Limits::new(word(0x24)?, word(0x28)?, word(0x2c)?);
        }
        if descriptor & 0x40 != 0 && !(class_eight || descriptor & 0x10000 != 0 && flags & 4 != 0) {
            return None;
        }
        Some(request)
    }

    /// 141903b19..3b7a and 141903df0..3e08. Native capability
    /// 38h controls admission independently of the extended limit.
    pub fn timing(self, cap38: bool) -> Option<u32> {
        let compute = self.timeout_flags & (1 << 21) != 0;
        if compute && (self.class != 5 || !cap38) {
            return None;
        }
        Some(crate::scheduler::query::timeout_ms(
            self.timeout_flags & (1 << 26) != 0,
            cap38,
            compute,
        ))
    }

    pub fn role_request(self) -> u32 {
        self.role_request
    }

    /// 140e0e9c4, 1418a7478..75ac. Only bits 0, 2 and 10 of
    /// C+48, for the fresh primary route. No hardware channel ID
    /// follows from these bits.
    pub fn primary_flags(self) -> u16 {
        if matches!(self.class, 0 | 1 | 9) {
            4
        } else {
            0x404
        }
    }
}

/// Copy only stable policy fields. Queued work cannot rely on a
/// CreateContext wrapper or a caller private pointer staying valid.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Policy {
    pub class: u32,
    pub primary_flags: u16,
    pub grants: u8,
    pub limit_ms: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flag_and_descriptor_must_agree_before_creation() {
        for f in [0, 1, 2, 4, 8, 0xf] {
            assert_eq!(Factory::select(f, true, 0x4000), Some(Factory::Ordinary));
            assert_eq!(Factory::select(f, true, 0x80000), None);
            assert_eq!(Factory::select(f | 0x10, false, 0x80000), None);
            assert_eq!(
                Factory::select(f | 0x10, true, 0x2000000),
                Some(Factory::Virtual)
            );
        }
        assert_eq!(private_capacity(0x4501), 0x1198);
        assert_eq!(private_capacity(0x4502), 0x1190);
        assert_eq!(private_capacity(u32::MAX), 0x1190);
    }
    #[test]
    fn limits_are_independent_and_signed_context_count_matters() {
        let requests = Limits::new(1, 0x123, 0);
        for (n, a, p) in [
            (30, 0x123, 0x800),
            (31, 0x100, 0x1c8),
            (60, 0x100, 0x1c8),
            (61, 0x80, 0xa5),
            (u32::MAX, 0x123, 0x800),
        ] {
            assert_eq!(
                requests.resolve(0, Some(4), true, n),
                Some(Limits::new(1, a, p))
            );
        }
        for (f, b) in [(0, 0x20000), (1, 0xc000), (4, 0x3000), (5, 0x3000)] {
            assert_eq!(
                Limits::default()
                    .resolve(0, Some(f), false, 61)
                    .unwrap()
                    .dma,
                b
            );
        }
        assert_eq!(requests.resolve(0, None, true, 1), None);
        assert_eq!(
            requests.resolve(2, None, true, 1),
            Some(Limits::new(0x3000, 0x100, 0x1c8))
        );
        assert_eq!(
            Creation::Recovery.finish(0x10000, true),
            Limits::new(0x3000, 0, 0)
        );
    }
    #[test]
    fn private_output_preserves_the_callers_middle_bytes_and_neighbours() {
        let mut p = [0xa5; 0xdc2];
        assert!(!write_private_channel(&mut p[..0xdc0], None));
        assert!(p.iter().all(|&v| v == 0xa5));
        let channel = ChannelInfo {
            id_130: 0x1234,
            id_08: 0x3344,
            id_10: 0x12345678,
            channel_flags: 4,
            engine_flags: 0x80,
            role: 0x13,
            provider_value: 12345,
            role_value: 6789,
            channel_value: 0x3456,
        };
        assert!(write_private_channel(&mut p, Some(channel)));
        assert_eq!(&p[0xd70..0xd74], &0x1234u32.to_le_bytes());
        assert_eq!(&p[0xd74..0xd78], &0x3344u32.to_le_bytes());
        assert_eq!(&p[0xd78..0xd84], &[0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(&p[0xd90..0xd98], &12345u64.to_le_bytes());
        assert_eq!(&p[0xd98..0xdac], &[0xa5; 20]);
        assert_eq!(&p[0xdac..0xdb0], &0x3456u32.to_le_bytes());
        assert_eq!(&p[0xdb0..0xdb4], &[255; 4]);
        assert_eq!(&p[0xdb4..0xdbc], &6789u64.to_le_bytes());
        assert_eq!(&p[0xdbd..0xdc1], &0x12345678u32.to_le_bytes());
        assert!(write_private_channel(&mut p, None));
        assert!(p[0xd70..0xdc1].iter().all(|&v| v == 0));
        assert_eq!([p[0xd6f], p[0xdc1]], [0xa5; 2]);
        assert_eq!(channel_gpfifo_limit(0x1_0040, 0x8000), 0x180);
        assert_eq!(channel_gpfifo_limit(0x1_0040, 0x100), 0x100);
        assert_eq!(channel_gpfifo_limit(0x1_00c0, 0x8000), 0x8000);
        assert_eq!(channel_gpfifo_limit(0x0040, 0x8000), 0x8000);
    }

    #[test]
    fn descriptor_and_private_class_are_separate_gates() {
        let mut p = [0; 0xdf5];
        for (i, v) in [(0, 0x4e56_4441u32), (8, 0xdf5), (12, 1), (16, 2)] {
            p[i..i + 4].copy_from_slice(&v.to_le_bytes());
        }
        p[6] = 1;
        for b in 0..=15 {
            p[0x14] = b;
            assert_eq!(Ordinary::decode(4, 0x10040, Some(&p)).is_some(), b & 8 != 0);
            assert_eq!(Ordinary::decode(0, 1, Some(&p)).is_some(), b & 10 == 2);
        }
        p[0x14] = 8;
        assert!(Ordinary::decode(0, 0x10040, Some(&p)).is_none());
        p[0x10] = 8;
        assert_eq!(
            Ordinary::decode(0, 0x10040, Some(&p))
                .unwrap()
                .primary_flags(),
            0x404
        );
        p[0xd64] = 2;
        assert!(Ordinary::decode(0, 0x10040, Some(&p)).is_none());
        assert_eq!(
            Ordinary::decode(5, 0x10040, None).unwrap().primary_flags(),
            4
        );
    }
}
