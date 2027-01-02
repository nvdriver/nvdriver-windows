//! GSP-RM CPU Sequencer (`GSP_RUN_CPU_SEQUENCER`, event `0x1002`) opcode stream
//! decoder and `MmioAccess` executor for Turing, Ampere, Ada, Hopper, and Blackwell.
//!
//! Ported from `nvdriver/src/nvidia/src/gpu/gsp_sequencer.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`).

use crate::gpu::bar0_poll::is_pri_fault_word;
use crate::gpu::MmioAccess;
use crate::rmapi::status::INVALID_STATE;
use nv_win_abi::NvStatus;

/// `rpc_run_cpu_sequencer_v17_00` fixed header size (`0x28` bytes, verified in `_nv041260rm` `[A]`).
pub const SEQUENCER_HEADER_BYTES: usize = 0x28;
/// Number of 32-bit slots in `rpc_run_cpu_sequencer_v17_00.regSaveArea` (`0..=7`).
pub const REG_SAVE_AREA_LEN: usize = 8;

/// `GSP_SEQ_BUF_OPCODE` discriminants (`_nv041260rm`).
pub mod opcode {
    pub const REG_WRITE: u32 = 0;
    pub const REG_MODIFY: u32 = 1;
    pub const REG_POLL: u32 = 2;
    pub const DELAY_US: u32 = 3;
    pub const REG_STORE: u32 = 4;
    pub const CORE_RESET: u32 = 5;
    pub const CORE_START: u32 = 6;
    pub const CORE_WAIT_FOR_HALT: u32 = 7;
    pub const CORE_RESUME: u32 = 8;
}

/// Decoded GSP CPU sequencer command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    RegWrite {
        addr: u32,
        val: u32,
    },
    RegModify {
        addr: u32,
        mask: u32,
        val: u32,
    },
    RegPoll {
        addr: u32,
        mask: u32,
        val: u32,
        timeout_us: u32,
        error: u32,
    },
    DelayUs {
        val: u32,
    },
    RegStore {
        addr: u32,
        index: u32,
    },
    CoreReset,
    CoreStart,
    CoreWaitForHalt,
    CoreResume,
}

impl Command {
    /// Returns the payload size in bytes (excluding the 4-byte opcode word).
    pub const fn payload_bytes(op: u32) -> Option<usize> {
        match op {
            opcode::REG_WRITE | opcode::REG_STORE => Some(8),
            opcode::REG_MODIFY => Some(12),
            opcode::REG_POLL => Some(20),
            opcode::DELAY_US => Some(4),
            opcode::CORE_RESET
            | opcode::CORE_START
            | opcode::CORE_WAIT_FOR_HALT
            | opcode::CORE_RESUME => Some(0),
            _ => None,
        }
    }

    /// Decodes one command from `bytes`, returning `(Command, bytes_consumed)`.
    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), NvStatus> {
        if bytes.len() < 4 {
            return Err(NvStatus::INVALID_DATA);
        }
        let rd =
            |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let op = rd(0);
        let payload = Self::payload_bytes(op).ok_or(NvStatus::INVALID_ARGUMENT)?;
        let total = 4 + payload;
        if bytes.len() < total {
            return Err(NvStatus::INVALID_DATA);
        }
        let cmd = match op {
            opcode::REG_WRITE => Self::RegWrite {
                addr: rd(4),
                val: rd(8),
            },
            opcode::REG_MODIFY => Self::RegModify {
                addr: rd(4),
                mask: rd(8),
                val: rd(12),
            },
            opcode::REG_POLL => Self::RegPoll {
                addr: rd(4),
                mask: rd(8),
                val: rd(12),
                timeout_us: rd(16),
                error: rd(20),
            },
            opcode::DELAY_US => Self::DelayUs { val: rd(4) },
            opcode::REG_STORE => Self::RegStore {
                addr: rd(4),
                index: rd(8),
            },
            opcode::CORE_RESET => Self::CoreReset,
            opcode::CORE_START => Self::CoreStart,
            opcode::CORE_WAIT_FOR_HALT => Self::CoreWaitForHalt,
            opcode::CORE_RESUME => Self::CoreResume,
            _ => return Err(NvStatus::INVALID_ARGUMENT),
        };
        Ok((cmd, total))
    }
}

/// Platform callbacks for sequencer execution beyond raw BAR0 `MmioAccess`.
pub trait SequencerHost: MmioAccess {
    fn delay_us(&mut self, us: u32);
    fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus>;
    fn core_op(&mut self, op: u32) -> Result<(), NvStatus>;
}

/// Executes one decoded sequencer command matching `_nv041260rm` (`kgspRunCpuSequencer`).
fn execute_command(host: &mut impl SequencerHost, cmd: Command) -> Result<(), NvStatus> {
    match cmd {
        Command::RegWrite { addr, val } => host.write32(addr, val),
        Command::RegModify { addr, mask, val } => {
            // Exact `_nv041260rm` semantics: `(~mask & cur) | val` (val is not masked).
            // Fail closed on PRI faults / bus loss so corrupted words are never written back.
            let cur = host.read32(addr);
            if is_pri_fault_word(cur) {
                return Err(INVALID_STATE);
            }
            host.write32(addr, (cur & !mask) | val);
        }
        Command::RegPoll {
            addr,
            mask,
            val,
            timeout_us,
            error: _,
        } => {
            // Exact `kgspExecuteSequencerBuffer_IMPL` + `timeoutSet`:
            // `(mask & cur) == val`; `timeout_us == 0` uses default GPU timeout (4s).
            let budget_us = if timeout_us == 0 {
                4_000_000u32
            } else {
                timeout_us.min(10_000_000)
            };
            let mut elapsed_us = 0u32;
            let mut matched = false;
            loop {
                let cur = host.read32(addr);
                if is_pri_fault_word(cur) {
                    return Err(INVALID_STATE);
                }
                if (cur & mask) == val {
                    matched = true;
                    break;
                }
                if elapsed_us >= budget_us {
                    break;
                }
                let step = if elapsed_us < 1_000 { 1 } else { 10 };
                let wait = step.min(budget_us - elapsed_us);
                host.delay_us(wait);
                elapsed_us = elapsed_us.saturating_add(wait);
            }
            if !matched {
                return Err(NvStatus::TIMEOUT);
            }
        }
        Command::DelayUs { val } => host.delay_us(val),
        Command::RegStore { addr, index } => {
            if index as usize >= REG_SAVE_AREA_LEN {
                return Err(NvStatus::INVALID_ARGUMENT);
            }
            // Keep raw read for `regSaveArea`: saved BAR0 words may legitimately equal any 32-bit pattern.
            let v = host.read32(addr);
            host.store_reg(index, v)?;
        }
        Command::CoreReset => host.core_op(opcode::CORE_RESET)?,
        Command::CoreStart => host.core_op(opcode::CORE_START)?,
        Command::CoreWaitForHalt => host.core_op(opcode::CORE_WAIT_FOR_HALT)?,
        Command::CoreResume => host.core_op(opcode::CORE_RESUME)?,
    }
    Ok(())
}

/// Executes `cmd_count` packed sequencer commands from `stream`.
pub fn execute_stream(
    host: &mut impl SequencerHost,
    stream: &[u8],
    cmd_count: u32,
) -> Result<u32, NvStatus> {
    let mut offset = 0usize;
    let mut executed = 0u32;
    while executed < cmd_count && offset < stream.len() {
        let (cmd, consumed) = Command::decode(&stream[offset..])?;
        offset += consumed;
        execute_command(host, cmd)?;
        executed += 1;
    }
    Ok(executed)
}

/// Executes a full `rpc_run_cpu_sequencer_v17_00` (`GSP_RUN_CPU_SEQUENCER`, event `0x1002`)
/// payload matching `_nv041260rm` (`kgspRunCpuSequencer` `[A]`).
pub fn execute_rpc_sequencer(
    host: &mut impl SequencerHost,
    payload: &[u8],
) -> Result<u32, NvStatus> {
    if payload.len() < SEQUENCER_HEADER_BYTES {
        return Err(NvStatus::INVALID_DATA);
    }
    let rd =
        |o: usize| u32::from_le_bytes([payload[o], payload[o + 1], payload[o + 2], payload[o + 3]]);
    let buffer_size_dword = rd(0);
    if buffer_size_dword == 0 {
        return Err(NvStatus(0x40)); // NV_ERR_INVALID_STATE
    }
    let cmd_index = rd(4);
    if cmd_index >= buffer_size_dword {
        return Err(NvStatus::INVALID_DATA);
    }
    let stream_bytes = (cmd_index as usize)
        .checked_mul(4)
        .ok_or(NvStatus::INVALID_DATA)?;
    let stream_end = SEQUENCER_HEADER_BYTES
        .checked_add(stream_bytes)
        .ok_or(NvStatus::INVALID_DATA)?;
    if payload.len() < stream_end {
        return Err(NvStatus::INVALID_DATA);
    }
    let stream = &payload[SEQUENCER_HEADER_BYTES..stream_end];
    let mut offset = 0usize;
    let mut executed = 0u32;
    while offset < stream.len() {
        let (cmd, consumed) = Command::decode(&stream[offset..])?;
        offset += consumed;
        execute_command(host, cmd)?;
        executed += 1;
    }
    Ok(executed)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::BTreeMap;
    use std::vec::Vec;

    struct FakeHost {
        regs: BTreeMap<u32, u32>,
        stored: [u32; REG_SAVE_AREA_LEN],
        core_ops: Vec<u32>,
        delays: u32,
    }

    impl FakeHost {
        fn new() -> Self {
            Self {
                regs: BTreeMap::new(),
                stored: [0; REG_SAVE_AREA_LEN],
                core_ops: Vec::new(),
                delays: 0,
            }
        }
    }

    impl MmioAccess for FakeHost {
        fn read32(&self, offset: u32) -> u32 {
            self.regs.get(&offset).copied().unwrap_or(0)
        }
        fn write32(&mut self, offset: u32, value: u32) {
            self.regs.insert(offset, value);
        }
    }

    impl SequencerHost for FakeHost {
        fn delay_us(&mut self, us: u32) {
            self.delays += us;
        }
        fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
            self.stored[index as usize] = value;
            Ok(())
        }
        fn core_op(&mut self, op: u32) -> Result<(), NvStatus> {
            self.core_ops.push(op);
            Ok(())
        }
    }

    #[test]
    fn executes_full_cpu_sequencer_rpc_stream() {
        let mut cmds = Vec::new();
        let push = |v: &mut Vec<u8>, w: u32| v.extend_from_slice(&w.to_le_bytes());
        push(&mut cmds, opcode::REG_WRITE);
        push(&mut cmds, 0x110040);
        push(&mut cmds, 0x1234_00ff);
        push(&mut cmds, opcode::REG_MODIFY);
        push(&mut cmds, 0x110040);
        push(&mut cmds, 0x0000_00ff);
        push(&mut cmds, 0x8000_005a);
        push(&mut cmds, opcode::REG_POLL);
        push(&mut cmds, 0x110040);
        push(&mut cmds, 0x0000_00ff);
        push(&mut cmds, 0x0000_005a);
        push(&mut cmds, 10);
        push(&mut cmds, 0x65);
        push(&mut cmds, opcode::DELAY_US);
        push(&mut cmds, 25);
        push(&mut cmds, opcode::REG_STORE);
        push(&mut cmds, 0x110040);
        push(&mut cmds, 2);
        push(&mut cmds, opcode::CORE_RESET);
        push(&mut cmds, opcode::CORE_START);

        let mut payload = Vec::new();
        let dwords = (cmds.len() / 4) as u32;
        push(&mut payload, dwords + 1);
        push(&mut payload, dwords);
        for _ in 0..REG_SAVE_AREA_LEN {
            push(&mut payload, 0);
        }
        payload.extend_from_slice(&cmds);

        let mut host = FakeHost::new();
        assert_eq!(execute_rpc_sequencer(&mut host, &payload), Ok(7));
        assert_eq!(host.regs[&0x110040], 0x9234_005a);
        assert_eq!(host.stored[2], 0x9234_005a);
        assert_eq!(host.delays, 25);
        assert_eq!(host.core_ops, &[opcode::CORE_RESET, opcode::CORE_START]);
    }

    #[test]
    fn poll_timeout_always_returns_nv_err_timeout() {
        let mut buf = Vec::new();
        // Even with non-zero error=0x40 in the command, `_nv041260rm` returns NV_ERR_TIMEOUT.
        for w in [opcode::REG_POLL, 0x110040, 1, 1, 3, 0x40] {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        let mut host = FakeHost::new();
        assert_eq!(execute_stream(&mut host, &buf, 1), Err(NvStatus::TIMEOUT));
        assert_eq!(host.delays, 3);
    }

    #[test]
    fn execute_rpc_sequencer_rejects_invalid_headers_and_bad_store_index() {
        let mut host = FakeHost::new();
        // bufferSizeDWord == 0 -> NV_ERR_INVALID_STATE (0x40)
        let mut hdr = [0u8; SEQUENCER_HEADER_BYTES];
        assert_eq!(execute_rpc_sequencer(&mut host, &hdr), Err(NvStatus(0x40)));
        // cmdIndex >= bufferSizeDWord -> NV_ERR_INVALID_DATA (0x25)
        hdr[0..4].copy_from_slice(&4u32.to_le_bytes());
        hdr[4..8].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(
            execute_rpc_sequencer(&mut host, &hdr),
            Err(NvStatus::INVALID_DATA)
        );
        // REG_STORE with index == 8 -> NV_ERR_INVALID_ARGUMENT (0x1f)
        let mut bad_store = Vec::new();
        for w in [opcode::REG_STORE, 0x110040, 8] {
            bad_store.extend_from_slice(&w.to_le_bytes());
        }
        assert_eq!(
            execute_stream(&mut host, &bad_store, 1),
            Err(NvStatus::INVALID_ARGUMENT)
        );
    }

    #[test]
    fn reg_modify_and_reg_poll_fail_closed_on_pri_fault_and_bus_loss() {
        use core::cell::Cell;

        struct CountingHost {
            read_val: u32,
            writes: Vec<(u32, u32)>,
            stored: [u32; REG_SAVE_AREA_LEN],
            reads: Cell<u32>,
            delays: u32,
        }

        impl MmioAccess for CountingHost {
            fn read32(&self, _offset: u32) -> u32 {
                self.reads.set(self.reads.get() + 1);
                self.read_val
            }
            fn write32(&mut self, offset: u32, value: u32) {
                self.writes.push((offset, value));
            }
        }

        impl SequencerHost for CountingHost {
            fn delay_us(&mut self, us: u32) {
                self.delays += us;
            }
            fn store_reg(&mut self, index: u32, value: u32) -> Result<(), NvStatus> {
                self.stored[index as usize] = value;
                Ok(())
            }
            fn core_op(&mut self, _op: u32) -> Result<(), NvStatus> {
                Ok(())
            }
        }

        let push = |v: &mut Vec<u8>, w: u32| v.extend_from_slice(&w.to_le_bytes());

        for bad in [u32::MAX, 0xbad0_0000, 0xbadf_5040] {
            // 1. REG_MODIFY must return INVALID_STATE and issue zero BAR0 writes.
            let mut modify_buf = Vec::new();
            for w in [opcode::REG_MODIFY, 0x110040, 0x0000_00ff, 0x0000_005a] {
                push(&mut modify_buf, w);
            }
            let mut host = CountingHost {
                read_val: bad,
                writes: Vec::new(),
                stored: [0; REG_SAVE_AREA_LEN],
                reads: Cell::new(0),
                delays: 0,
            };
            assert_eq!(
                execute_stream(&mut host, &modify_buf, 1),
                Err(INVALID_STATE)
            );
            assert_eq!(host.reads.get(), 1);
            assert!(host.writes.is_empty());

            // 2. REG_POLL must fail immediately with INVALID_STATE and zero delay even when
            // `(bad & mask) == val` (would falsely succeed) or when it differs (would spin until timeout).
            for (mask, val) in [(0x0000_00ff, bad & 0x0000_00ff), (0x0000_00ff, 0x0000_005a)] {
                let mut poll_buf = Vec::new();
                for w in [opcode::REG_POLL, 0x110040, mask, val, 10_000, 0x65] {
                    push(&mut poll_buf, w);
                }
                let mut host = CountingHost {
                    read_val: bad,
                    writes: Vec::new(),
                    stored: [0; REG_SAVE_AREA_LEN],
                    reads: Cell::new(0),
                    delays: 0,
                };
                assert_eq!(execute_stream(&mut host, &poll_buf, 1), Err(INVALID_STATE));
                assert_eq!(host.reads.get(), 1);
                assert_eq!(host.delays, 0);
            }

            // 3. REG_STORE preserves raw values verbatim into regSaveArea.
            let mut store_buf = Vec::new();
            for w in [opcode::REG_STORE, 0x110040, 3] {
                push(&mut store_buf, w);
            }
            let mut host = CountingHost {
                read_val: bad,
                writes: Vec::new(),
                stored: [0; REG_SAVE_AREA_LEN],
                reads: Cell::new(0),
                delays: 0,
            };
            assert_eq!(execute_stream(&mut host, &store_buf, 1), Ok(1));
            assert_eq!(host.stored[3], bad);
        }
    }
}
