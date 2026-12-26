use super::*;
extern crate std;
use std::{collections::VecDeque, format, string::String, vec::Vec};

struct Registers {
    reads: VecDeque<Result<u32, NvStatus>>,
    trace: Vec<String>,
    fail_write: Option<u32>,
}

impl RegisterIo for Registers {
    fn read32(&mut self, offset: u32) -> Result<u32, NvStatus> {
        self.trace.push(format!("r:{offset:x}"));
        self.reads.pop_front().unwrap()
    }
    fn write32(&mut self, offset: u32, value: u32) -> Result<(), NvStatus> {
        self.trace.push(format!("w:{offset:x}:{value:x}"));
        if self.fail_write == Some(offset) {
            return Err(NvStatus(0xffff));
        }
        Ok(())
    }
}

#[test]
fn nested_reference_retries_token_return_without_clearing_owner_again() {
    let mut mutex = Mutex::default();
    let mut io = Registers {
        reads: [
            Ok(0),
            Ok(7),
            Ok(7),
            Ok(7),
            Ok(7),
            Ok(7),
            Err(NvStatus(0xffff)),
            Ok(0xaa00),
        ]
        .into(),
        trace: Vec::new(),
        fail_write: None,
    };
    let token = mutex.try_acquire(&mut io, 0).unwrap().token;
    assert_eq!(token, 7);
    assert_eq!(
        mutex.try_acquire(&mut io, token).unwrap().status.status(),
        NvStatus::OK
    );
    assert_eq!(mutex.release(&mut io, token), Ok(()));
    assert_eq!(
        mutex.phase(),
        Phase::Held {
            token: 7,
            references: 1
        }
    );
    assert_eq!(mutex.release(&mut io, token), Err(NvStatus(0xffff)));
    assert_eq!(mutex.phase(), Phase::ReturnPending(7));
    assert_eq!(mutex.release(&mut io, token), Ok(()));
    assert_eq!(mutex.phase(), Phase::Idle);
    assert_eq!(io.trace.join(" "), "r:10a5a0 r:10a488 w:10a5a0:7 r:10a5a0 r:10a5a0 r:10a5a0 r:10a5a0 w:10a5a0:0 r:10a48c r:10a48c w:10a48c:aa07");
}

#[test]
fn uncertain_return_cannot_recycle_a_token_again() {
    let mut mutex = Mutex::default();
    let mut io = Registers {
        reads: [Ok(0), Ok(7), Ok(7), Ok(7), Ok(0xaa00)].into(),
        trace: Vec::new(),
        fail_write: Some(RETURN_ID),
    };
    assert_eq!(mutex.try_acquire(&mut io, 0).unwrap().token, 7);
    assert_eq!(mutex.release(&mut io, 7), Err(NvStatus(0xffff)));
    assert_eq!(mutex.phase(), Phase::ReturnUncertain(7));
    assert_eq!(mutex.release(&mut io, 7), Err(STATE));
    assert_eq!(mutex.try_acquire(&mut io, 0).err(), Some(STATE));
    assert_eq!(
        io.trace
            .iter()
            .filter(|s| s.starts_with("w:10a48c"))
            .count(),
        1
    );
}

#[test]
#[ignore = "requires original PMU mutex instruction oracle"]
fn compare_original_pmu_lpwr_mutex() {
    let path = std::env::var_os("NV_RS_GV100_PMU_MUTEX_ORACLE").unwrap();
    let oracle = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for row in oracle.lines() {
        let (input, trace) = row.split_once(';').unwrap();
        let parsed: Vec<_> = input
            .split_whitespace()
            .map(|n| u32::from_str_radix(n, 16).unwrap())
            .collect();
        let [start, token_word, contended, free, status, expected_token] = parsed.as_slice() else {
            panic!("malformed mutex case");
        };
        let token = *token_word as u8;
        let mut reads = VecDeque::from([Ok(*start), Ok(*token_word)]);
        if !matches!(token, 0 | 0xff) {
            let live = 0x88880000
                | if *contended != 0 {
                    0x11
                } else {
                    u32::from(token)
                };
            reads.push_back(Ok(live));
            if *status == 0 {
                reads.push_back(Ok(live));
            }
            reads.push_back(Ok(*free));
        }
        let mut io = Registers {
            reads,
            trace: Vec::new(),
            fail_write: None,
        };
        let mut mutex = Mutex::default();
        let result = mutex.try_acquire(&mut io, 0).unwrap();
        // The no-timeout wrapper maps an executed physical acquire error
        // to NV_ERR_STATE_IN_USE. The oracle records the raw leaf status.
        let normalized = if *status == 0 {
            NvStatus::OK
        } else {
            NvStatus::STATE_IN_USE
        };
        assert_eq!(result.status.status(), normalized, "{row}");
        assert_eq!(result.token, *expected_token, "{row}");
        if *status == 0 {
            assert_eq!(mutex.release(&mut io, result.token), Ok(()));
        }
        assert_eq!(mutex.phase(), Phase::Idle);
        assert_eq!(io.trace.join(" "), trace, "{row}");
        count += 1;
    }
    assert_eq!(count, 24);
}
