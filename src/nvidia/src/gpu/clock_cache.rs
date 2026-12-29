//! Actual base-level020153 register-cache prefix. Preserve untouched records
//! and bytes; required actual memory-system/FUSE query inputs have no defaults.
use super::clock_pool::{Record, RECORDS};
use nv_win_abi::NvStatus;
include!("clock_cache_data.rs");
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PartitionQuery {
    Value(u32),
    ProviderFailure(NvStatus),
}
pub trait Io {
    /// Actual selected MemorySystem+8c0 output, not an invented first engine.
    fn engine_mask_8c0(&mut self) -> Result<u64, NvStatus>;
    /// Actual044886 output/status. Outer Err is missing/backend failure.
    fn partition_query_044886(&mut self) -> Result<PartitionQuery, NvStatus>;
    /// Original failure log/assert path; no successful diagnostic stub allowed.
    fn partition_query_failure_diagnostic(&mut self, status: NvStatus) -> Result<(), NvStatus>;
}
/// Caller has a real base level (parent=null) and preexisting type200 cache
/// records. Later levels do not execute this prefix. No pool/slot publication.
pub fn initialize_base<B: Io>(records: &mut [Record; RECORDS], io: &mut B) -> Result<(), NvStatus> {
    for &(row, address) in ADDRESS_STORES {
        records[row].valid = address;
        // Original byte+d=0 follows each of the first66address stores.
        // Neither byte+c nor the other flag bytes are cleared.
        if row < 66 {
            records[row].flags_c &= !0xff00;
        }
    }
    let engines = io.engine_mask_8c0()?;
    let engine = if engines == 0 {
        0
    } else {
        engines.trailing_zeros()
    };
    match io.partition_query_044886()? {
        PartitionQuery::Value(mask) => {
            let partition = if mask == 0 { 0 } else { mask.trailing_zeros() };
            records[2].valid = 0x130080 + partition * 0x100;
            records[0].valid = 0x903c90 + engine * 0x4000;
            records[1].valid = 0x903c98 + engine * 0x4000;
        }
        PartitionQuery::ProviderFailure(status) => io.partition_query_failure_diagnostic(status)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("clock_cache_oracle.rs");
    struct Backend {
        engines: Result<u64, NvStatus>,
        partitions: Result<PartitionQuery, NvStatus>,
        diagnostic: Result<(), NvStatus>,
        diagnostics: u32,
    }
    impl Io for Backend {
        fn engine_mask_8c0(&mut self) -> Result<u64, NvStatus> {
            self.engines
        }
        fn partition_query_044886(&mut self) -> Result<PartitionQuery, NvStatus> {
            self.partitions
        }
        fn partition_query_failure_diagnostic(&mut self, status: NvStatus) -> Result<(), NvStatus> {
            assert_eq!(status, NvStatus(0x51));
            self.diagnostics += 1;
            self.diagnostic
        }
    }
    fn seed(seed: u32) -> [Record; RECORDS] {
        core::array::from_fn(|i| Record {
            valid: 0x50000000 + i as u32,
            word_4: 0x23456789 ^ seed ^ i as u32,
            word_8: 0x87654321 ^ i as u32,
            flags_c: 0x89abcdef ^ (seed << 16) ^ i as u32,
        })
    }
    fn mix(hash: &mut u64, value: u32) {
        for b in value.to_le_bytes() {
            *hash = (*hash ^ u64::from(b)).wrapping_mul(1099511628211);
        }
    }
    #[test]
    fn original_c_4488_cache_prefix_cases() {
        let mut hash = 14695981039346656037_u64;
        let mut cases = 0;
        for ei in 0..66 {
            for pi in 0..34 {
                for failure in 0..2 {
                    let engines = if ei == 0 {
                        0
                    } else if ei == 65 {
                        u64::MAX
                    } else {
                        1_u64 << (ei - 1)
                    };
                    let partitions = if pi == 0 {
                        0
                    } else if pi == 33 {
                        u32::MAX
                    } else {
                        1_u32 << (pi - 1)
                    };
                    let mut records = seed(ei * 131 + pi * 7 + failure);
                    let mut io = Backend {
                        engines: Ok(engines),
                        partitions: Ok(if failure == 0 {
                            PartitionQuery::Value(partitions)
                        } else {
                            PartitionQuery::ProviderFailure(NvStatus(0x51))
                        }),
                        diagnostics: 0,
                        diagnostic: Ok(()),
                    };
                    initialize_base(&mut records, &mut io).unwrap();
                    mix(&mut hash, io.diagnostics);
                    for r in records {
                        for v in [r.valid, r.word_4, r.word_8, r.flags_c] {
                            mix(&mut hash, v);
                        }
                    }
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, ORIGINAL_CASES);
        assert_eq!(hash, ORIGINAL_HASH);
    }
    #[test]
    fn unavailable_provider_retains_prefix_without_guessed_patches() {
        let mut records = seed(9);
        let before = records;
        let mut io = Backend {
            engines: Ok(0),
            partitions: Err(NvStatus::NOT_SUPPORTED),
            diagnostics: 0,
            diagnostic: Ok(()),
        };
        assert_eq!(
            initialize_base(&mut records, &mut io),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(records[0].valid, 0x9a3c90);
        assert_eq!(records[1].valid, 0x9a3c98);
        assert_eq!(records[2].valid, 0x132180);
        assert_eq!(records[66], before[66]);
        assert_eq!(records[75..], before[75..]);
        assert_eq!(records[0].flags_c, before[0].flags_c & !0xff00);
        assert_eq!(io.diagnostics, 0);
        io.partitions = Ok(PartitionQuery::ProviderFailure(NvStatus(0x51)));
        io.diagnostic = Err(NvStatus::NOT_SUPPORTED);
        assert_eq!(
            initialize_base(&mut records, &mut io),
            Err(NvStatus::NOT_SUPPORTED)
        );
        assert_eq!(io.diagnostics, 1);
    }
}
