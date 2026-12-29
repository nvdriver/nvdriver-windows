//! Offline model of the 621.47 `14191d973..9d2` ring writes on an exclusively
//! borrowed buffer. Stock reaches this writer under engine mutex `+0x388`.
//! The `140e3c0c0` path uses spinlock `+0x380` and a different store order;
//! matching final bytes does not model its synchronization or pin the ring.

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    index: u32,
    wraps: u32,
    count: u64,
    reserved: [u64; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    timestamp: u64,
    zero: u32,
    reserved0: u32,
    context: u64,
    kind: u32,
    reserved1: u32,
}

const _: () = {
    assert!(core::mem::size_of::<Header>() == 32);
    assert!(core::mem::size_of::<Record>() == 32);
    assert!(core::mem::offset_of!(Header, count) == 8);
    assert!(core::mem::offset_of!(Record, zero) == 8);
    assert!(core::mem::offset_of!(Record, context) == 16);
    assert!(core::mem::offset_of!(Record, kind) == 24);
};

/// 1418c0868..0929, after adapter and node checks. Read the CPU header
/// only for a nonzero count with a valid threshold and both addresses.
/// The caller supplies an already readable header; this is only an input
/// predicate, independent of status selection, publication and retirement.
fn valid_buffer(count: u32, threshold: u32, gpu_address: u64, cpu_header: Option<&Header>) -> bool {
    count == 0
        || (threshold < count
            && gpu_address != 0
            && cpu_header.is_some_and(|h| h.count == u64::from(count)))
}

/// Write one record and report threshold equality, without publishing an
/// interrupt. Model bounds checks refuse invalid rings without writing;
/// they are not a stock status contract.
fn append(
    header: &mut Header,
    records: &mut [Record],
    threshold: u32,
    kind: u32,
    timestamp: u64,
    context: u64,
) -> Option<bool> {
    if header.count == 0
        || header.count > records.len() as u64
        || u64::from(header.index) >= header.count
        || u64::from(threshold) >= header.count
    {
        return None;
    }
    let record = &mut records[header.index as usize];
    record.zero = 0;
    record.context = context;
    record.kind = kind;
    record.timestamp = timestamp;
    let next = header.index.wrapping_add(1);
    header.index = if u64::from(next) >= header.count {
        header.wraps = header.wraps.wrapping_add(1);
        0
    } else {
        next
    };
    Some(header.index == threshold)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setter_inputs_621() {
        for (count, threshold, gpu, cpu_count, expected) in [
            (0, 0, 0, None, true),
            (0, 7, 1, Some(9), true),
            (3, 2, 1, Some(3), true),
            (3, 3, 1, Some(3), false),
            (3, 0, 1, None, false),
            (3, 0, 0, Some(3), false),
            (3, 0, 1, Some((1 << 32) + 3), false),
        ] {
            let header = cpu_count.map(|count| Header {
                index: 0,
                wraps: 0,
                count,
                reserved: [0; 2],
            });
            assert_eq!(
                valid_buffer(count, threshold, gpu, header.as_ref()),
                expected
            );
        }
    }

    #[test]
    fn writes_wraps_and_notifies_like_621() {
        const EMPTY: Record = Record {
            timestamp: 0xcccc_cccc_cccc_cccc,
            zero: 0xcccc_cccc,
            reserved0: 0xcccc_cccc,
            context: 0xcccc_cccc_cccc_cccc,
            kind: 0xcccc_cccc,
            reserved1: 0xcccc_cccc,
        };
        let expected = Record {
            timestamp: 0x1122_3344_5566_7788,
            zero: 0,
            context: 0xaabb_ccdd_eeff_0011,
            kind: u32::MAX,
            ..EMPTY
        };
        for (index, wraps, threshold, next, next_wraps, notify) in [
            (0, 3, 2, 1, 3, false),
            (1, 3, 2, 2, 3, true),
            (2, u32::MAX, 0, 0, 0, true),
        ] {
            let mut h = Header {
                index,
                wraps,
                count: 3,
                reserved: [7, 8],
            };
            let mut r = [EMPTY; 3];
            assert_eq!(
                append(
                    &mut h,
                    &mut r,
                    threshold,
                    u32::MAX,
                    expected.timestamp,
                    expected.context
                ),
                Some(notify)
            );
            assert_eq!(
                (h.index, h.wraps, h.count, h.reserved),
                (next, next_wraps, 3, [7, 8])
            );
            for (i, record) in r.iter().enumerate() {
                assert_eq!(*record, if i == index as usize { expected } else { EMPTY });
            }
        }
    }

    #[test]
    fn rejects_invalid_ring_without_writes() {
        let entry = Record {
            timestamp: 1,
            zero: 2,
            reserved0: 3,
            context: 4,
            kind: 5,
            reserved1: 6,
        };
        for (index, count, threshold) in [(0, 0, 0), (0, 2, 0), (1, 1, 0), (0, 1, 1)] {
            let mut h = Header {
                index,
                wraps: 7,
                count,
                reserved: [8, 9],
            };
            let before = h;
            let mut r = [entry];
            assert_eq!(append(&mut h, &mut r, threshold, 0, 0, 0), None);
            assert_eq!(h, before);
            assert_eq!(r, [entry]);
        }
    }
}
