//! KernelFsp failure collection on GB202. This protocol uses the raw
//! channel and its own framing. It must never invoke response dispatch.
use super::{
    available, idle, receive, transmit, Clock, Deadline, MmioAccess, NvStatus, Storage, Transport,
    POSITION_FAILED,
};
use crate::gpu::{
    fsp::FSP_SCRATCH_GROUP_2,
    gsp_boot::{
        launch::{wait, FMC_ERROR},
        NV_PGSP_FALCON_MAILBOX0, NV_PGSP_FALCON_MAILBOX1,
    },
};

const REGISTERS: [u32; 12] = [
    FSP_SCRATCH_GROUP_2 + 0x14,
    FSP_SCRATCH_GROUP_2,
    FSP_SCRATCH_GROUP_2 + 4,
    FSP_SCRATCH_GROUP_2 + 8,
    FSP_SCRATCH_GROUP_2 + 12,
    NV_PGSP_FALCON_MAILBOX0,
    NV_PGSP_FALCON_MAILBOX1,
    FMC_ERROR,
    0x110804,
    0x110808,
    0x11080c,
    0x110810,
];
const CAPACITY: usize = 4096;
const SELECTOR: u32 = 0x8aa374;
const VALUE: u32 = 0x8aa378;
const MAX_CHUNK: usize = 52;
const HEADER: usize = 16;

/// Borrowed samples expire before the next phase reuses the allocation.
pub trait Sink {
    fn register(&mut self, offset: u32, value: u32);
    fn selectors(&mut self, words: &[u8]);
    fn firmware(&mut self, bytes: &[u8]);
}

impl<I: MmioAccess, C: Clock, S: Storage<I>> Transport<'_, I, C, S> {
    /// 140BB5930 returns the published length only on success. Keep any
    /// earlier writes on failure. The first nonempty response supplies
    /// the token for all subsequent retrievals.
    pub fn diagnostic_chunks(
        &mut self,
        out: &mut [u8],
        extended_boot: bool,
    ) -> Result<usize, NvStatus> {
        let mut request = [0, 0, 0, 0xc1, 0x7f, 0x47, 0x16, 0, 0, 0x80, 1, 6, 1, 0xff];
        // The HAL transfers whole words and reports the original byte
        // count. Initialize the entire scratch area before first use.
        let mut reply = [0u8; HEADER + MAX_CHUNK];
        let mut used = 0usize;
        let interval = if extended_boot { 50_000_000 } else { 5_000_000 };
        while out.len() - used > MAX_CHUNK {
            wait(self.clock, self.interval_ns, || idle(self.io))
                .map_err(|_| NvStatus::INSUFFICIENT_RESOURCES)?;
            transmit(self.io, self.storage, &request);
            Deadline::start(self.clock, interval)
                .poll_explicit(self.clock, || available(self.io))
                .map_err(|_| NvStatus::NOT_SUPPORTED)?;
            let n = receive(self.io, &mut reply)?;
            let len = reply[15] as usize;
            if n < HEADER || len > MAX_CHUNK {
                return Err(POSITION_FAILED);
            }
            if len == 0 {
                break;
            }
            if used == 0 {
                request[13] = reply[14]
            }
            out[used..used + len].copy_from_slice(&reply[HEADER..HEADER + len]);
            used += len;
        }
        Ok(used)
    }

    /// At 140BB5C60 the original fault keeps its status. Diagnostic
    /// allocation or transfer failures only truncate the report.
    pub fn capture(&mut self, sink: &mut impl Sink, extended_boot: bool) {
        for offset in REGISTERS {
            sink.register(offset, self.io.read32(offset));
        }
        let Some(mut allocation) = self.storage.allocate(CAPACITY) else {
            return;
        };
        let Some(buf) = allocation.as_mut().get_mut(..CAPACITY) else {
            return;
        };
        for selector in 0x50..=0x7fu32 {
            let at = (selector - 0x50) as usize * 4;
            self.io.write32(SELECTOR, selector);
            buf[at..at + 4].copy_from_slice(&self.io.read32(VALUE).to_le_bytes());
        }
        sink.selectors(&buf[..0xc0]);
        if let Ok(used) = self.diagnostic_chunks(buf, extended_boot) {
            sink.firmware(&buf[..used]);
        }
    }
}
