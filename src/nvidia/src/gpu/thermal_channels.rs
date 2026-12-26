//! Thermal channels: GPU temperature, hotspot and memory junction in one request.
//!
//! Two controls of the subdevice: `0x2080_853a` lists the channels the board has and names the
//! primary ones, `0x2080_853b` returns their temperatures. The codec follows
//! `nvdriver/src/nvidia/src/gpu/hwmon_telemetry.rs` (Linux commits 9fb414ef and 64f6b262).
//!
//! Evidence for the two layouts:
//!
//! - [`ChannelLayout::R580`]: READ from the Linux driver, where it is verified on other cards.
//! - [`ChannelLayout::R620`], channel list: MEASURED on one RTX 5090 (GB202, firmware 620) from a
//!   capture of the reply (`0x43f0` bytes, header `0x34`, 255 records of `0x44` bytes; channel 0
//!   is the GPU maximum, 1 the GPU average, 2 the memory, and the primary indices name them).
//! - [`ChannelLayout::R620`], temperatures: INFERRED. Stock's table gives the size `0x12afc`,
//!   which is the 580 header of `0x28` bytes and 255 records of `0x12c` bytes. No reply of this
//!   control was captured on that firmware. The record offset of the temperature is assumed to
//!   be the 580 one. Nothing may act on a decoded value before a caller has compared it with
//!   another sensor (see [`agrees`]).
//!
//! Every decoder refuses what it cannot vouch for: a short reply, an index outside the channel
//! mask, a record of another type, a temperature outside the range the channel itself reports.

/// `NV2080_CTRL_CMD_THERMAL_CHANNEL_GET_INFO`.
pub const CMD_THERMAL_CHANNEL_GET_INFO: u32 = 0x2080_853a;
/// `NV2080_CTRL_CMD_THERMAL_CHANNEL_GET_STATUS`.
pub const CMD_THERMAL_CHANNEL_GET_STATUS: u32 = 0x2080_853b;

/// Channel mask word of both controls.
const MASK: usize = 0x04;
/// Primary channel index of the GPU average, of the GPU maximum and of the memory.
const PRI_GPU_AVG: usize = 0x24;
const PRI_GPU_MAX: usize = 0x25;
const PRI_MEMORY: usize = 0x27;
/// An index that names no channel.
const NO_CHANNEL: u8 = 0xff;
/// Channel record of the list: class (0 for an absent channel), type, range in 24.8 fixed point.
const REC_CLASS: usize = 0x00;
const REC_TYPE: usize = 0x01;
const REC_MIN: usize = 0x08;
const REC_MAX: usize = 0x0c;
/// Temperature of a status record, signed 24.8 fixed point degrees Celsius.
const STATUS_TEMP: usize = 0x04;
/// Channel types.
const TYPE_GPU_AVG: u8 = 0;
const TYPE_GPU_MAX: u8 = 1;
const TYPE_MEMORY: u8 = 3;
/// Only the first mask word is used: 32 channels.
const CHANNELS: usize = 32;

/// No sensor of a graphics card reads outside this range while the card works.
pub const PLAUSIBLE_MIN_MC: i32 = -40_000;
pub const PLAUSIBLE_MAX_MC: i32 = 150_000;

/// Sizes and record positions of the two controls for one firmware generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelLayout {
    pub info_size: usize,
    info_records: usize,
    info_stride: usize,
    pub status_size: usize,
    status_records: usize,
    status_stride: usize,
}

impl ChannelLayout {
    pub const R580: Self = Self {
        info_size: 1456,
        info_records: 0x30,
        info_stride: 0x2c,
        status_size: 1832,
        status_records: 0x28,
        status_stride: 0x38,
    };
    pub const R620: Self = Self {
        info_size: 0x43f0,
        info_records: 0x34,
        info_stride: 0x44,
        status_size: 0x12afc,
        status_records: 0x28,
        status_stride: 0x12c,
    };

    /// The larger of the two requests: one buffer serves both.
    pub const fn buffer_size(&self) -> usize {
        if self.info_size > self.status_size {
            self.info_size
        } else {
            self.status_size
        }
    }
}

/// One channel the map reads, with the range the firmware reports for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Channel {
    pub index: u8,
    pub min_mc: i32,
    pub max_mc: i32,
}

/// Which channels carry the three temperatures of interest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThermalChannelMap {
    /// First word of the list reply; the status request repeats it.
    group: u32,
    /// GPU temperature (the average channel; the maximum channel on a board without one).
    pub gpu: Channel,
    /// Hottest point of the GPU, when the board has a channel for it beside [`Self::gpu`].
    pub hotspot: Option<Channel>,
    /// Memory junction.
    pub memory: Option<Channel>,
}

/// Temperatures of one status reply, in millidegrees Celsius. `None` for a channel the board
/// lacks, the firmware did not answer, or whose value is not plausible.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThermalReading {
    pub gpu_mc: Option<i32>,
    pub hotspot_mc: Option<i32>,
    pub memory_mc: Option<i32>,
}

fn word(buf: &[u8], at: usize) -> Option<u32> {
    let b = buf.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Signed 24.8 fixed point to millidegrees.
fn millidegrees(raw: u32) -> i32 {
    ((i64::from(raw as i32) * 1000) >> 8) as i32
}

impl ThermalChannelMap {
    /// Builds the map from a reply of [`CMD_THERMAL_CHANNEL_GET_INFO`].
    ///
    /// `None` when the reply is short, has no channel, or contradicts itself: a primary index
    /// that is outside the mask, names an absent record or a record of another type, or a
    /// channel whose range is empty. A reply that fails here is not searched for a second
    /// opinion: the layout is then not the one this code knows.
    pub fn from_info(layout: &ChannelLayout, reply: &[u8]) -> Option<Self> {
        if reply.len() < layout.info_size {
            return None;
        }
        let mask = word(reply, MASK)?;
        if mask == 0 {
            return None;
        }
        let record = |index: u8, kind: u8| -> Option<Channel> {
            let i = usize::from(index);
            if i >= CHANNELS || mask & (1 << i) == 0 {
                return None;
            }
            let base = layout.info_records + i * layout.info_stride;
            if *reply.get(base + REC_CLASS)? == 0 || *reply.get(base + REC_TYPE)? != kind {
                return None;
            }
            let min_mc = millidegrees(word(reply, base + REC_MIN)?);
            let max_mc = millidegrees(word(reply, base + REC_MAX)?);
            (min_mc < max_mc).then_some(Channel {
                index,
                min_mc,
                max_mc,
            })
        };
        // A primary index is either absent or right. Without one, the first record of the type.
        let primary = |at: usize, kind: u8| -> Option<Option<Channel>> {
            match *reply.get(at)? {
                NO_CHANNEL => Some((0..CHANNELS as u8).find_map(|i| record(i, kind))),
                index => record(index, kind).map(Some),
            }
        };
        let average = primary(PRI_GPU_AVG, TYPE_GPU_AVG)?;
        let maximum = primary(PRI_GPU_MAX, TYPE_GPU_MAX)?;
        let memory = primary(PRI_MEMORY, TYPE_MEMORY)?;
        let (gpu, hotspot) = match (average, maximum) {
            (Some(gpu), hotspot) => (gpu, hotspot),
            (None, Some(gpu)) => (gpu, None),
            (None, None) => return None,
        };
        Some(Self {
            group: word(reply, 0)?,
            gpu,
            hotspot,
            memory,
        })
    }

    fn mask(&self) -> u32 {
        [Some(self.gpu), self.hotspot, self.memory]
            .into_iter()
            .flatten()
            .fold(0, |mask, ch| mask | 1 << ch.index)
    }

    /// Writes the request of [`CMD_THERMAL_CHANNEL_GET_STATUS`] for the mapped channels.
    /// `false` when `buf` is shorter than the request.
    pub fn encode_status_request(&self, layout: &ChannelLayout, buf: &mut [u8]) -> bool {
        let Some(request) = buf.get_mut(..layout.status_size) else {
            return false;
        };
        request.fill(0);
        request[0..4].copy_from_slice(&self.group.to_le_bytes());
        request[MASK..MASK + 4].copy_from_slice(&self.mask().to_le_bytes());
        true
    }

    /// The first four words of the GPU channel's status record, for the log: the evidence a
    /// reader needs to confirm the record layout on a firmware where it is inferred.
    pub fn gpu_record(&self, layout: &ChannelLayout, reply: &[u8]) -> Option<[u32; 4]> {
        let base = layout.status_records + usize::from(self.gpu.index) * layout.status_stride;
        Some([
            word(reply, base)?,
            word(reply, base + 4)?,
            word(reply, base + 8)?,
            word(reply, base + 12)?,
        ])
    }

    /// Reads the temperatures from a reply of [`CMD_THERMAL_CHANNEL_GET_STATUS`].
    pub fn decode_status(&self, layout: &ChannelLayout, reply: &[u8]) -> ThermalReading {
        if reply.len() < layout.status_size {
            return ThermalReading::default();
        }
        let answered = word(reply, MASK).unwrap_or(0);
        let read = |ch: Channel| -> Option<i32> {
            if answered & (1 << ch.index) == 0 {
                return None;
            }
            let base = layout.status_records + usize::from(ch.index) * layout.status_stride;
            let raw = word(reply, base + STATUS_TEMP)?;
            // Zero is what an unwritten record holds.
            if raw == 0 {
                return None;
            }
            let mc = millidegrees(raw);
            let low = ch.min_mc.max(PLAUSIBLE_MIN_MC);
            let high = ch.max_mc.min(PLAUSIBLE_MAX_MC);
            (low..=high).contains(&mc).then_some(mc)
        };
        ThermalReading {
            gpu_mc: read(self.gpu),
            hotspot_mc: self.hotspot.and_then(read),
            memory_mc: self.memory.and_then(read),
        }
    }
}

/// How far the GPU channel may be from the reading of the other sensor and still be taken for
/// the same die. The other sensor is the single read (`0x2080_852b`), which reports the distance
/// to the limit rather than a temperature, so the two differ by a few degrees under load.
pub const AGREEMENT_MC: i32 = 20_000;

/// Whether a decoded GPU temperature agrees with an independent reading of the same die.
pub fn agrees(gpu_mc: i32, other_mc: i32) -> bool {
    (i64::from(gpu_mc) - i64::from(other_mc)).abs() <= i64::from(AGREEMENT_MC)
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;
    use std::vec::Vec;

    fn put(buf: &mut [u8], at: usize, value: u32) {
        buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn channel(buf: &mut [u8], layout: &ChannelLayout, index: usize, class: u8, kind: u8) {
        let base = layout.info_records + index * layout.info_stride;
        buf[base] = class;
        buf[base + 1] = kind;
        put(buf, base + REC_MIN, 0xffff_d800); // -40 C
        put(buf, base + REC_MAX, 0x0000_9600); // 150 C
    }

    /// The header and the first records of the reply captured on the RTX 5090: 24 channels,
    /// channel 0 the GPU maximum, 1 the GPU average, 2 the memory, then other sensors.
    fn gb202_info() -> Vec<u8> {
        let l = &ChannelLayout::R620;
        let mut buf = vec![0u8; l.info_size];
        put(&mut buf, 0, 2);
        put(&mut buf, MASK, 0x00ff_ffff);
        buf[0x24..0x2a].copy_from_slice(&[0x01, 0x00, 0xff, 0x02, 0xff, 0x01]);
        channel(&mut buf, l, 0, 2, 1);
        channel(&mut buf, l, 1, 2, 0);
        channel(&mut buf, l, 2, 4, 3);
        for (i, kind) in [0x10u8, 0x13, 0x14, 0x3d, 0x3e].into_iter().enumerate() {
            channel(&mut buf, l, 3 + i, 2, kind);
        }
        buf
    }

    fn status(layout: &ChannelLayout, mask: u32, temps: &[(usize, u32)]) -> Vec<u8> {
        let mut buf = vec![0u8; layout.status_size];
        put(&mut buf, MASK, mask);
        for &(index, raw) in temps {
            put(
                &mut buf,
                layout.status_records + index * layout.status_stride + STATUS_TEMP,
                raw,
            );
        }
        buf
    }

    const RANGE: (i32, i32) = (-40_000, 150_000);

    fn ch(index: u8) -> Channel {
        Channel {
            index,
            min_mc: RANGE.0,
            max_mc: RANGE.1,
        }
    }

    #[test]
    fn sizes_close_over_the_record_counts() {
        let l = ChannelLayout::R580;
        assert_eq!(l.info_records + 32 * l.info_stride, l.info_size);
        assert_eq!(l.status_records + 32 * l.status_stride, l.status_size);
        let l = ChannelLayout::R620;
        assert_eq!(l.info_records + 255 * l.info_stride, l.info_size);
        assert_eq!(l.status_records + 255 * l.status_stride, l.status_size);
        assert_eq!(l.buffer_size(), 0x12afc);
        assert_eq!(ChannelLayout::R580.buffer_size(), 1832);
    }

    #[test]
    fn captured_gb202_list_maps_the_three_channels() {
        let map = ThermalChannelMap::from_info(&ChannelLayout::R620, &gb202_info()).unwrap();
        assert_eq!(map.gpu, ch(1));
        assert_eq!(map.hotspot, Some(ch(0)));
        assert_eq!(map.memory, Some(ch(2)));
        assert_eq!(map.mask(), 0b111);
    }

    #[test]
    fn request_repeats_the_group_word_and_names_only_mapped_channels() {
        let l = &ChannelLayout::R620;
        let map = ThermalChannelMap::from_info(l, &gb202_info()).unwrap();
        let mut buf = vec![0xa5u8; l.status_size];
        assert!(map.encode_status_request(l, &mut buf));
        assert_eq!(word(&buf, 0), Some(2));
        assert_eq!(word(&buf, MASK), Some(0b111));
        assert!(buf[8..].iter().all(|&b| b == 0));
        assert!(!map.encode_status_request(l, &mut buf[..l.status_size - 1]));
    }

    #[test]
    fn status_decodes_fixed_point_per_channel() {
        let l = &ChannelLayout::R620;
        let map = ThermalChannelMap::from_info(l, &gb202_info()).unwrap();
        // 61.5 C, 74.25 C, 80 C.
        let reply = status(l, 0b111, &[(1, 0x3d80), (0, 0x4a40), (2, 0x5000)]);
        assert_eq!(
            map.decode_status(l, &reply),
            ThermalReading {
                gpu_mc: Some(61_500),
                hotspot_mc: Some(74_250),
                memory_mc: Some(80_000),
            }
        );
    }

    #[test]
    fn gpu_record_is_the_record_the_temperature_is_read_from() {
        let l = &ChannelLayout::R620;
        let map = ThermalChannelMap::from_info(l, &gb202_info()).unwrap();
        let reply = status(l, 0b111, &[(1, 0x3d80), (0, 0x4a40)]);
        assert_eq!(map.gpu_record(l, &reply), Some([0, 0x3d80, 0, 0]));
        assert_eq!(map.gpu_record(l, &reply[..0x28 + 0x12c + 15]), None);
    }

    #[test]
    fn status_refuses_what_it_cannot_vouch_for() {
        let l = &ChannelLayout::R620;
        let map = ThermalChannelMap::from_info(l, &gb202_info()).unwrap();
        let none = ThermalReading::default();
        // Short reply.
        let reply = status(l, 0b111, &[(1, 0x3d80)]);
        assert_eq!(map.decode_status(l, &reply[..l.status_size - 1]), none);
        // The firmware did not answer the channel.
        let reply = status(l, 0b101, &[(1, 0x3d80), (0, 0x4a40), (2, 0x5000)]);
        assert_eq!(map.decode_status(l, &reply).gpu_mc, None);
        assert_eq!(map.decode_status(l, &reply).hotspot_mc, Some(74_250));
        // Zero, above 150 C, below -40 C.
        for raw in [
            0u32,
            151 << 8,
            (-41i32 << 8) as u32,
            0x7fff_ffff,
            0x8000_0000,
        ] {
            let reply = status(l, 0b111, &[(1, raw)]);
            assert_eq!(map.decode_status(l, &reply), none, "{raw:#x}");
        }
        // The bounds themselves are readings.
        let reply = status(l, 0b111, &[(1, 150 << 8), (0, (-40i32 << 8) as u32)]);
        assert_eq!(map.decode_status(l, &reply).gpu_mc, Some(150_000));
        assert_eq!(map.decode_status(l, &reply).hotspot_mc, Some(-40_000));
    }

    #[test]
    fn status_honours_the_range_of_the_channel() {
        let l = &ChannelLayout::R620;
        let mut info = gb202_info();
        // The GPU channel reports 0..100 C.
        let base = l.info_records + l.info_stride;
        put(&mut info, base + REC_MIN, 0);
        put(&mut info, base + REC_MAX, 100 << 8);
        let map = ThermalChannelMap::from_info(l, &info).unwrap();
        let reply = status(l, 0b111, &[(1, 101 << 8)]);
        assert_eq!(map.decode_status(l, &reply).gpu_mc, None);
        let reply = status(l, 0b111, &[(1, 100 << 8)]);
        assert_eq!(map.decode_status(l, &reply).gpu_mc, Some(100_000));
    }

    #[test]
    fn list_is_refused_when_it_contradicts_itself() {
        let l = &ChannelLayout::R620;
        let good = gb202_info();
        assert!(ThermalChannelMap::from_info(l, &good[..l.info_size - 1]).is_none());
        // No channel at all.
        let mut bad = good.clone();
        put(&mut bad, MASK, 0);
        assert!(ThermalChannelMap::from_info(l, &bad).is_none());
        // Primary index outside the mask.
        let mut bad = good.clone();
        bad[PRI_GPU_AVG] = 24;
        assert!(ThermalChannelMap::from_info(l, &bad).is_none());
        // Primary index beyond the first mask word.
        let mut bad = good.clone();
        bad[PRI_MEMORY] = 40;
        assert!(ThermalChannelMap::from_info(l, &bad).is_none());
        // Primary index names a record of another type.
        let mut bad = good.clone();
        bad[PRI_GPU_MAX] = 2;
        assert!(ThermalChannelMap::from_info(l, &bad).is_none());
        // Primary index names an absent record.
        let mut bad = good.clone();
        bad[l.info_records + l.info_stride] = 0;
        assert!(ThermalChannelMap::from_info(l, &bad).is_none());
        // Empty range.
        let mut bad = good.clone();
        put(
            &mut bad,
            l.info_records + l.info_stride + REC_MAX,
            0xffff_d800,
        );
        assert!(ThermalChannelMap::from_info(l, &bad).is_none());
        // The 580 layout read over a 620 reply finds no consistent list.
        assert!(ThermalChannelMap::from_info(&ChannelLayout::R580, &good).is_none());
    }

    #[test]
    fn absent_primary_indices_fall_back_to_the_record_type() {
        let l = &ChannelLayout::R580;
        let mut info = vec![0u8; l.info_size];
        put(&mut info, 0, 1);
        put(&mut info, MASK, 0b1110);
        info[PRI_GPU_AVG] = NO_CHANNEL;
        info[PRI_GPU_MAX] = NO_CHANNEL;
        info[PRI_MEMORY] = NO_CHANNEL;
        channel(&mut info, l, 1, 1, TYPE_MEMORY);
        channel(&mut info, l, 2, 1, TYPE_GPU_MAX);
        channel(&mut info, l, 3, 1, TYPE_GPU_AVG);
        let map = ThermalChannelMap::from_info(l, &info).unwrap();
        assert_eq!(
            (map.gpu, map.hotspot, map.memory),
            (ch(3), Some(ch(2)), Some(ch(1)))
        );
        let reply = status(l, 0b1110, &[(3, 50 << 8), (2, 60 << 8), (1, 70 << 8)]);
        assert_eq!(
            map.decode_status(l, &reply),
            ThermalReading {
                gpu_mc: Some(50_000),
                hotspot_mc: Some(60_000),
                memory_mc: Some(70_000),
            }
        );
        // Without an average channel the maximum is the GPU temperature.
        info[l.info_records + 3 * l.info_stride] = 0;
        let map = ThermalChannelMap::from_info(l, &info).unwrap();
        assert_eq!((map.gpu, map.hotspot), (ch(2), None));
        // Without either there is no map. A memory channel alone is not a GPU temperature.
        info[l.info_records + 2 * l.info_stride] = 0;
        assert!(ThermalChannelMap::from_info(l, &info).is_none());
    }

    #[test]
    fn agreement_is_symmetric_and_bounded() {
        assert!(agrees(60_000, 60_000));
        assert!(agrees(60_000, 80_000));
        assert!(agrees(80_000, 60_000));
        assert!(!agrees(60_000, 80_001));
        assert!(!agrees(i32::MIN, i32::MAX));
    }
}
