//! 621.01 140E2FE10 and 140E30480. The controller is distinct from
//! the channel allocation. Both initialization paths reset the GP
//! producer, so neither is appropriate for observing a live queue.

pub mod producer;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub bits: u64,
    pub high: u64,
    pub architecture: u32,
    pub flags_1a10: u32,
    pub flags_2d5c: u32,
    pub mode: u32,
    pub flags_3b6c: u8,
}

impl Profile {
    pub fn flags(self) -> u32 {
        let mut flags = 1;
        if self.high & 4 != 0 {
            flags |= 4;
        }
        if self.flags_1a10 & 0x1000 != 0 && self.flags_2d5c & 1 == 0 {
            flags |= 8;
        }
        if self.high & 1 != 0 && self.mode == 1 {
            flags |= 0x10;
        }
        if self.bits & (1 << 43) != 0 {
            flags |= 0x20;
        }
        if self.high & (1 << 23) != 0 {
            flags |= 0x100;
        }
        if self.architecture >= 0x190 {
            flags |= 0x80;
        }
        if self.architecture >= 0x1a0 {
            flags |= 0x40;
        }
        flags
    }
    /// 141980140 returns the address of a live token, never its value.
    pub fn token(self, inline: u64, alternate: u64) -> u64 {
        if self.flags_3b6c & 8 != 0 && self.bits & (1 << 63) != 0 && alternate != 0 {
            alternate
        } else {
            inline
        }
    }
}

#[derive(Clone, Copy)]
pub struct Source {
    pub userd: u64,
    pub entries: u32,
    pub gp_cpu: u64,
    pub gp_gpu: u64,
}

#[derive(Clone, Copy)]
pub struct Config {
    pub profile: Profile,
    pub member: u16,
    pub inline: u64,
    pub alternate: u64,
    /// External GP storage is excluded from the logical byte count.
    pub external: bool,
    pub rows: u32,
    pub bytes: u32,
    pub tracking_cpu: u64,
    pub tracking_gpu: u64,
}

/// Semantic controller fields. The owner keeps all addresses pinned
/// and synchronizes CPU and device access to the referenced mappings.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct State {
    pub flags: u32,
    pub rows: u32,
    pub userd: u64,
    pub doorbell: u64,
    pub token: u64,
    pub words: u32,
    pub pb_gpu: u64,
    pub pb_cpu: u64,
    pub threshold: u64,
    pub cursor: u64,
    pub start: u64,
    pub remaining: u32,
    pub capacity: u32,
    pub free: u32,
    pub put: u32,
    pub published: u32,
    pub get: u32,
    pub gp_cpu: u64,
    pub gp_gpu: u64,
    pub tracking: u64,
    pub sequence: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Extent,
    Tracking,
    Window,
}

impl State {
    /// With no configuration the original PB mappings, sequence,
    /// credits and register addresses survive. A full initialization
    /// resolves the selected member's window only on the doorbell path.
    /// The resolver observes the original PB views and the new flags,
    /// GP and USERD. The store targets one aligned tracking DWORD.
    #[inline(never)]
    pub fn initialize(
        &mut self,
        s: Source,
        config: Option<Config>,
        resolve: impl FnOnce(&Self, u16) -> u64,
        store: impl FnOnce(u64, u32),
    ) -> Result<(), Error> {
        self.userd = s.userd;
        self.published = 0;
        self.get = 0;
        self.put = 0;
        self.capacity = s.entries;
        self.gp_cpu = s.gp_cpu;
        self.gp_gpu = s.gp_gpu;
        if let Some(c) = config {
            self.rows = c.rows;
            self.words = c.bytes >> 2;
            self.flags = c.profile.flags();
            if self.flags & 0x20 != 0 {
                let window = resolve(self, c.member);
                self.doorbell = if window == 0 {
                    0
                } else {
                    window.checked_add(0x90).ok_or(Error::Window)?
                };
                self.token = c.profile.token(c.inline, c.alternate);
            }
            self.pb_gpu = c.tracking_gpu;
            self.pb_cpu = c.tracking_cpu;
            if !c.external {
                self.words = self
                    .words
                    .checked_sub(s.entries.checked_mul(2).ok_or(Error::Extent)?)
                    .ok_or(Error::Extent)?;
            }
            if c.rows != 0 {
                let header = u64::from(c.rows) * 32;
                self.tracking = c.tracking_gpu;
                self.pb_cpu = self.pb_cpu.checked_add(header).ok_or(Error::Extent)?;
                self.pb_gpu = self.pb_gpu.checked_add(header).ok_or(Error::Extent)?;
                self.words = self
                    .words
                    .checked_sub(c.rows.checked_mul(8).ok_or(Error::Extent)?)
                    .ok_or(Error::Extent)?;
            }
            self.threshold = self
                .pb_cpu
                .checked_add(4 * u64::from(self.words.checked_sub(64).ok_or(Error::Extent)?))
                .ok_or(Error::Extent)?;
            if c.rows != 0 && self.flags & 0x40 != 0 {
                // Exclude the invalid diagnostic/null-store path.
                if c.rows <= 2
                    || self.tracking == 0
                    || c.tracking_cpu == 0
                    || c.tracking_cpu & 3 != 0
                {
                    return Err(Error::Tracking);
                }
                store(c.tracking_cpu + 0x40, u32::MAX);
            }
        }
        self.cursor = self.pb_cpu;
        self.start = self.pb_cpu;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: Source = Source {
        userd: 0x76200,
        entries: 0x4000,
        gp_cpu: 0x100000,
        gp_gpu: 0x800000,
    };
    fn config() -> Config {
        Config {
            profile: Profile {
                bits: 1 << 43,
                high: 5,
                architecture: 0x1b0,
                flags_1a10: 0x1000,
                ..Profile::default()
            },
            member: 0,
            inline: 0x4998,
            alternate: 0x40000,
            external: false,
            rows: 4,
            bytes: 0x2a080,
            tracking_cpu: 0x120000,
            tracking_gpu: 0x820000,
        }
    }

    #[test]
    fn full_and_abbreviated_preserve_different_state() {
        let mut s = State {
            free: 23,
            remaining: 13,
            sequence: 99,
            put: 88,
            ..State::default()
        };
        let mut stored = None;
        s.initialize(
            SOURCE,
            Some(config()),
            |partial, j| {
                assert_eq!(j, 0);
                assert_eq!(
                    (
                        partial.userd,
                        partial.flags,
                        partial.words,
                        partial.put,
                        partial.pb_cpu
                    ),
                    (0x76200, 0xed, 0xa820, 0, 0)
                );
                0x1000000
            },
            |a, v| stored = Some((a, v)),
        )
        .unwrap();
        assert_eq!(stored, Some((0x120040, u32::MAX)));
        assert_eq!(
            (s.doorbell, s.token, s.tracking),
            (0x1000090, 0x4998, 0x820000)
        );
        assert_eq!(
            (s.words, s.pb_gpu, s.pb_cpu, s.threshold),
            (10240, 0x820080, 0x120080, 0x129f80)
        );
        s.cursor += 32;
        s.start += 16;
        s.published = 7;
        s.get = 6;
        s.put = 8;
        let next = Source {
            userd: 0x76400,
            gp_cpu: 0x90000,
            ..SOURCE
        };
        s.initialize(next, None, |_, _| unreachable!(), |_, _| unreachable!())
            .unwrap();
        assert_eq!(
            (s.cursor, s.start, s.userd, s.gp_cpu),
            (0x120080, 0x120080, 0x76400, 0x90000)
        );
        assert_eq!(
            (s.put, s.published, s.get, s.sequence, s.free, s.remaining),
            (0, 0, 0, 99, 23, 13)
        );
        assert_eq!(
            (s.doorbell, s.token, s.tracking),
            (0x1000090, 0x4998, 0x820000)
        );
    }

    #[test]
    fn token_uses_active_pointer_and_missing_window_stays_unbound() {
        let mut c = config();
        let mut s = State::default();
        c.profile.bits |= 1 << 63;
        assert_eq!(c.profile.token(c.inline, c.alternate), c.inline);
        c.profile.flags_3b6c = 8;
        assert_eq!(c.profile.token(c.inline, 0), c.inline);
        c.profile.high |= 1 << 23;
        c.profile.mode = 1;
        c.profile.flags_2d5c = 1;
        c.profile.architecture = 0x190;
        s.initialize(SOURCE, Some(c), |_, _| 0, |_, _| unreachable!())
            .unwrap();
        assert_eq!((s.flags, s.doorbell, s.token), (0x1b5, 0, c.alternate));
        c.profile.bits = 0;
        c.rows = 0;
        c.external = true;
        c.bytes = 1024;
        s.initialize(
            SOURCE,
            Some(c),
            |_, _| unreachable!(),
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!((s.words, s.token, s.tracking), (256, c.alternate, 0x820000));
    }

    #[test]
    fn invalid_tracking_cannot_issue_a_credit_store() {
        for c in [
            Config {
                rows: 2,
                ..config()
            },
            Config {
                tracking_gpu: 0,
                ..config()
            },
            Config {
                tracking_cpu: u64::MAX - 3,
                ..config()
            },
            Config {
                bytes: 0x20000,
                ..config()
            },
        ] {
            assert!(State::default()
                .initialize(SOURCE, Some(c), |_, _| 0, |_, _| panic!())
                .is_err());
        }
    }
}
