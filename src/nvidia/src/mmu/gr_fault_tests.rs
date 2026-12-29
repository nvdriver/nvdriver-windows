use super::*;
#[path = "gr_fault_vectors.rs"]
mod original;
fn parsed(fields: [u32; 6], flags: u8, address: u64) -> Parsed {
    Parsed {
        instance_address: 0,
        instance_aperture: 2,
        gfid: 0,
        address,
        timestamp: 0,
        fault_type: fields[0],
        access_type: fields[1],
        engine: fields[2],
        client: fields[3],
        client_type: fields[4],
        gpc: fields[5],
        flags,
    }
}
#[test]
fn original_packing_and_unicast_fault_history_bytes_match() {
    for &(initial, fields, flags, address, info, expected) in original::VECTORS {
        let p = parsed(fields, flags, address);
        assert_eq!(fault_info(&p), info);
        let mut history = History::from_bytes(&initial).unwrap();
        history.record(&p);
        assert_eq!(history.to_bytes(), expected);
    }
}
#[test]
fn wrapped_history_keeps_three_latest_faults_and_rejects_corrupt_indices() {
    let mut history = History::default();
    for address in 1..=8 {
        history.record(&parsed([2, 3, 4, 5, 0, 6], 1, address));
    }
    assert_eq!(history.len(), 3);
    assert_eq!(history.entry(0).unwrap().address, 6);
    assert_eq!(history.entry(2).unwrap().address, 8);
    assert_eq!(history.entry(3), None);
    assert_eq!(
        history.latest_info(),
        Some(fault_info(&parsed([2, 3, 4, 5, 0, 6], 1, 8)))
    );
    for at in [72, 76] {
        let mut bytes = history.to_bytes();
        bytes[at..at + 4].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(History::from_bytes(&bytes), Err(NvStatus::INVALID_ARGUMENT));
    }
}
