use super::*;
extern crate std;
use std::{collections::VecDeque, format, string::String, vec::Vec};

struct Fixture {
    enabled: Option<bool>,
    mask: u32,
    feature: u32,
    statuses: VecDeque<u32>,
    trace: Vec<String>,
    release_error: bool,
}

impl Services for Fixture {
    fn pmu_policy(&mut self) -> Result<Option<Policy>, NvStatus> {
        Ok(self.enabled.map(|enabled_271| Policy {
            enabled_271,
            engine_mask_e0: self.mask,
            engine0_policy_130: self.feature,
        }))
    }
    fn try_acquire(&mut self, slot: u32, token: u32) -> Result<Attempt, NvStatus> {
        assert_eq!(slot, 6);
        self.trace.push(format!("get:{token:x}"));
        Ok(Attempt {
            status: ExecutedStatus::completed(NvStatus(self.statuses.pop_front().unwrap())),
            token: token + 7,
        })
    }
    fn release(&mut self, slot: u32, token: u32) -> Result<(), NvStatus> {
        assert_eq!(slot, 6);
        self.trace.push(format!("put:{token:x}"));
        if self.release_error {
            return Err(NvStatus(0x55));
        }
        Ok(())
    }
    fn engine_enabled(&mut self, engine: u8) -> Result<bool, NvStatus> {
        Ok(self.mask & (1 << engine) != 0)
    }
    fn disable_engine(&mut self, engine: u8) -> Result<(), NvStatus> {
        self.trace.push(format!("disable:{engine:x}"));
        self.mask &= !(1 << engine);
        Ok(())
    }
}

#[test]
fn failed_release_reuses_the_original_token_without_nested_acquisition() {
    let mut backend = Fixture {
        enabled: Some(true),
        mask: 4,
        feature: 0,
        statuses: [0].into(),
        trace: Vec::new(),
        release_error: true,
    };
    let mut reference = Reference::default();
    assert_eq!(reference.acquire(&mut backend), Ok(true));
    assert_eq!(reference.release(&mut backend), Err(NvStatus(0x55)));
    assert_eq!(reference.acquire(&mut backend), Ok(false));
    assert_eq!(reference.token, Some(7));
    backend.release_error = false;
    assert_eq!(reference.release(&mut backend), Ok(()));
    assert_eq!(reference.release(&mut backend), Ok(()));
    assert_eq!(backend.trace.join(" "), "get:0 put:7 put:7");
}

#[test]
#[ignore = "requires original FIFO LPWR instructions"]
fn compare_original_fifo_lpwr() {
    let path = std::env::var_os("NV_RS_GV100_LPWR_ORACLE").unwrap();
    let oracle = std::fs::read_to_string(path).unwrap();
    let mut count = 0;
    for row in oracle.lines() {
        let (inputs, events) = row.split_once(';').unwrap();
        let input: Vec<_> = inputs
            .split_whitespace()
            .map(|n| u32::from_str_radix(n, 16).unwrap())
            .collect();
        let [pmu, lpwr, enabled, mask, feature, already, scenario, acquired, held, final_mask] =
            input.as_slice()
        else {
            panic!("invalid LPWR case");
        };
        let statuses = match scenario {
            0 => [0].into(),
            1 => (0..20).map(|i| if i < 19 { 0x63 } else { 0 }).collect(),
            2 => [0x63; 20].into(),
            3 => [0x42].into(),
            _ => panic!("invalid fixture scenario"),
        };
        let mut backend = Fixture {
            enabled: (*pmu != 0 && *lpwr != 0).then_some(*enabled != 0),
            mask: *mask,
            feature: *feature,
            statuses,
            trace: Vec::new(),
            release_error: false,
        };
        let mut reference = Reference {
            token: (*already != 0).then_some(1),
        };
        assert_eq!(reference.acquire(&mut backend), Ok(*acquired != 0), "{row}");
        if *acquired != 0 {
            assert_eq!(reference.release(&mut backend), Ok(()));
        }
        assert_eq!(u32::from(reference.token.is_some()), *held, "{row}");
        assert_eq!(backend.mask, *final_mask, "{row}");
        assert_eq!(backend.trace.join(" "), events, "{row}");
        count += 1;
    }
    assert_eq!(count, 36);
}
