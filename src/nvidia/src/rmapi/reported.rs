//! What a chip without its own capture says about itself. The attach capture in
//! `capabilities` is one GB202 board. NVIDIA switches off other units on every
//! board, so shader, memory and bus words of another one come from its firmware
//! at start, as the stock driver takes them. User-mode drivers read them from
//! the private reply (`KMTQAITYPE_UMDRIVERPRIVATE`) and size their shader state
//! by them: with zeros the first D3D12 device on a GB203 ended in a shader
//! program header exception and a timeout.
//!
//! The request list and the words 621.47 replaces were first worked out by
//! AcidSecs on an RTX PRO 4000 Blackwell. Offsets and values were checked
//! against the 621.47 reply of an RTX 5070 Ti.

use super::controls::cmd;
use super::framebuffer::Field;

const GR: usize = 63;
const FB: usize = 69;
const BUS: usize = 52;
const GR_CAPS: usize = 23;
/// GPCs of the largest Blackwell2 die.
const GPCS: usize = 12;

const GR_AT: usize = 0x01eb;
const FB_AT: usize = 0x11ab;
const BUS_AT: usize = 0x13d3;
const GR_CAPS_AT: usize = 0x012c;
const GPC_MASK_AT: usize = 0x18bb;
const TPC_COUNT_AT: usize = 0x18db;
const GPC_LIST_AT: usize = 0x1adb;
const ZCULL_BUFFER_AT: usize = 0x6fc3;

const RAM_SIZE: usize = 0x07;
const HEAP_SIZE: usize = 0x09;

/// The controls to send at start, with their exact 621.47 parameter sizes:
/// `INTERNAL_STATIC_KGR_GET_INFO`, `..._GET_CAPS`, `..._GET_FLOORSWEEPING_MASKS`
/// and `..._GET_CONTEXT_BUFFERS_INFO` (room for eight GR engines, the first one
/// is used), `FB_GET_INFO_V2` and `BUS_GET_INFO_V2`.
pub const REQUESTS: [(u32, usize); 6] = [
    (0x2080_0a2a, 0xfc0),
    (0x2080_0a1f, 0xb8),
    (0x2080_0a26, 0x2c80),
    (0x2080_0a32, 0x680),
    (cmd::NV2080_CTRL_CMD_FB_GET_INFO_V2, 0x404),
    (cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2, 0x1a4),
];

pub struct Reported {
    complete: bool,
    gr: [u32; GR],
    fb: [u32; FB],
    bus: [u32; BUS],
    gr_caps: [u8; GR_CAPS],
    gpc_mask: u32,
    tpcs: [u32; GPCS],
    /// Size and alignment of the ZCULL context buffer.
    zcull_buffer: [u32; 2],
}

fn word(bytes: &[u8], at: usize) -> u32 {
    bytes
        .get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn put(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn learn_list(list: &mut [u32], entries: &[u8]) {
    for entry in entries.as_chunks::<8>().0.iter().take(list.len()) {
        if let Some(slot) = list.get_mut(word(entry, 0) as usize) {
            *slot = word(entry, 4);
        }
    }
}

fn put_list(list: impl Iterator<Item = u32>, out: &mut [u8], at: usize) {
    for (i, value) in list.enumerate() {
        put(out, at + i * 8, i as u32);
        put(out, at + i * 8 + 4, value);
    }
}

impl Reported {
    pub const NONE: Self = Self {
        complete: false,
        gr: [0; GR],
        fb: [0; FB],
        bus: [0; BUS],
        gr_caps: [0; GR_CAPS],
        gpc_mask: 0,
        tpcs: [0; GPCS],
        zcull_buffer: [0; 2],
    };

    /// Before the requests of a start.
    pub fn forget(&mut self) {
        // A short or sparse reply after restart must not reuse the previous board's words.
        *self = Self::NONE;
    }

    /// Writes the request into a zeroed parameter buffer.
    pub fn prepare(command: u32, params: &mut [u8]) {
        let count = match command {
            cmd::NV2080_CTRL_CMD_FB_GET_INFO_V2 => FB,
            cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2 => BUS,
            _ => return,
        };
        put(params, 0, count as u32);
        for i in 0..count {
            put(params, 4 + i * 8, i as u32);
        }
    }

    /// Keeps a successful reply.
    pub fn learn(&mut self, command: u32, reply: &[u8]) {
        match command {
            0x2080_0a2a => learn_list(&mut self.gr, reply),
            0x2080_0a1f => {
                for (slot, value) in self.gr_caps.iter_mut().zip(reply) {
                    *slot = *value;
                }
            }
            0x2080_0a26 => {
                self.gpc_mask = word(reply, 0);
                for (i, slot) in self.tpcs.iter_mut().enumerate() {
                    *slot = word(reply, 4 + i * 4);
                }
            }
            // `..._ENGINE_ID_GRAPHICS_ZCULL` is entry 8.
            0x2080_0a32 => self.zcull_buffer = [word(reply, 0x40), word(reply, 0x44)],
            cmd::NV2080_CTRL_CMD_FB_GET_INFO_V2 => {
                learn_list(&mut self.fb, reply.get(4..).unwrap_or_default());
            }
            cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2 => {
                learn_list(&mut self.bus, reply.get(4..).unwrap_or_default());
            }
            _ => {}
        }
    }

    /// After the last request. Without GPC, SM and TPC counts, the GPC mask and
    /// the memory size none of the replies is used.
    pub fn finish(&mut self) -> bool {
        self.complete = [7, 8, 9].iter().all(|&i| self.gr[i] != 0)
            && self.gpc_mask != 0
            && self.fb[RAM_SIZE] != 0;
        self.complete
    }

    /// `NV2080_CTRL_FB_INFO` as 621.47 reports it: no heap in use, all of BAR1
    /// free, and 27.25 MiB of the memory not usable (`0x20`). The last three
    /// are the peer mailbox size, alignment and limit.
    fn fb(&self, index: usize) -> u32 {
        match index {
            0x0a | 0x12 | 0x16 => self.fb[HEAP_SIZE],
            0x13 => 0,
            0x15 => 0x400,
            0x1d | 0x1f => self.fb[0x05],
            0x20 => self.fb[RAM_SIZE].saturating_sub(0x6d00),
            0x30 => 0x0008_0000,
            0x31 => 0x0001_0000,
            0x32 => 0x0080_0000,
            _ => self.fb.get(index).copied().unwrap_or(0),
        }
    }

    /// `NV2080_CTRL_BUS_INFO` as 621.47 reports it. The kernel driver owns the
    /// bus type, the DMA flags and the 57-bit GART size; link error counters
    /// start at zero.
    fn bus(&self, index: usize) -> u32 {
        match (index, self.bus.get(index).copied().unwrap_or(0)) {
            (0x00, 0) => 3,
            (0x0b | 0x0c, 0) => 5,
            (0x32, 0) if self.bus[0x0d] == 0 => 1 << (57 - 20 - 32),
            (0x11 | 0x15 | 0x24..=0x27, _) => 0,
            (_, value) => value,
        }
    }

    fn answer_bus_info(&self, entries: &mut [u8]) {
        for entry in entries.as_chunks_mut::<8>().0 {
            let index = word(entry, 0) as usize;
            // Keep the registered guest bus number, as in finish_bus_info.
            if index < BUS && index != 0x0f {
                put(entry, 4, self.bus(index));
            }
        }
    }

    /// Replaces the `NV2080_CTRL_GR_INFO` values of an `(index, value)` list.
    pub fn answer_gr_info(&self, entries: &mut [u8]) {
        if !self.complete {
            return;
        }
        for entry in entries.as_chunks_mut::<8>().0 {
            if let Some(&value) = self.gr.get(word(entry, 0) as usize) {
                put(entry, 4, value);
            }
        }
    }

    /// Replaces the captured values in a successful local reply. `live_heap`
    /// keeps the heap words that the memory manager has just answered.
    pub(super) fn answer(&self, command: u32, params: &mut [u8], live_heap: bool) {
        if !self.complete {
            return;
        }
        if command == cmd::NV0080_CTRL_CMD_GR_GET_CAPS_V2 {
            if let Some(caps) = params.get_mut(..GR_CAPS) {
                caps.copy_from_slice(&self.gr_caps);
            }
            return;
        }
        let count = word(params, 0) as usize;
        let Some(entries) = params.get_mut(4..) else {
            return;
        };
        let used = count.saturating_mul(8).min(entries.len());
        let entries = &mut entries[..used];
        match command {
            cmd::NV2080_CTRL_CMD_GR_GET_INFO_V2
            | cmd::NV0080_CTRL_CMD_GR_GET_INFO_V2
            | cmd::NV2080_CTRL_CMD_GR_GET_INFO_V2_INLINE => self.answer_gr_info(entries),
            cmd::NV2080_CTRL_CMD_FB_GET_INFO_V2 => {
                for entry in entries.as_chunks_mut::<8>().0 {
                    let index = word(entry, 0);
                    if (index as usize) < FB && !(live_heap && Field::decode(index).is_some()) {
                        put(entry, 4, self.fb(index as usize));
                    }
                }
            }
            cmd::NV2080_CTRL_CMD_BUS_GET_INFO_V2 => self.answer_bus_info(entries),
            _ => {}
        }
    }

    /// The same words in the 621 private reply.
    pub(super) fn write_private(&self, out: &mut [u8]) {
        if !self.complete || out.len() != nv_win_abi::wddm::UMDRIVERPRIVATE_SIZE_621 {
            return;
        }
        put_list(self.gr.iter().copied(), out, GR_AT);
        put_list((0..FB).map(|i| self.fb(i)), out, FB_AT);
        self.answer_bus_info(&mut out[BUS_AT..BUS_AT + BUS * 8]);
        put(out, 0x24, self.fb(0x0b));
        put(out, 0xfc, self.fb(0x1b) >> 10);
        out[GR_CAPS_AT..GR_CAPS_AT + GR_CAPS].copy_from_slice(&self.gr_caps);
        put(out, GPC_MASK_AT, self.gpc_mask);
        put(out, ZCULL_BUFFER_AT, self.zcull_buffer[0]);
        put(out, ZCULL_BUFFER_AT + 4, self.zcull_buffer[1]);
        let mut next = GPC_LIST_AT;
        for (gpc, &tpcs) in self.tpcs.iter().enumerate() {
            put(out, TPC_COUNT_AT + gpc * 4, tpcs);
            if self.gpc_mask >> gpc & 1 != 0 {
                put(out, next, gpc as u32);
                next += 4;
            }
        }
    }
}
