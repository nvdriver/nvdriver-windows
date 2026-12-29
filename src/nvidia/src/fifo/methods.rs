//! Selected GV100 CE method-buffer sizing. Input is the actual EngineInfo+28
//! cached mask:018880 explicitly truncates it to16bits before counting PCEs.
pub const RUNQUEUES: usize = 2;
pub fn buffer_bytes(pce_mask: u16) -> u32 {
    ((pce_mask.count_ones() * 13 + 2) * 135 + 4095) & !4095
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Case {
        mask: u32,
        bytes: u32,
    }
    include!("method_vectors.rs");
    #[test]
    fn original_selected_ce_getter_popcount_size_and_runqueue_bindings_match() {
        assert_eq!(RUNQUEUES, ORIGINAL_RUNQUEUES);
        for case in CASES {
            assert_eq!(
                buffer_bytes(case.mask as u16),
                case.bytes,
                "mask{:08x}",
                case.mask
            );
        }
    }
}
