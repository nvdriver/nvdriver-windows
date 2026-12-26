//! 621.01 device class queries and derived WDDM capability banks.
use nv_win_abi::NvStatus;

// Existing measured single-GB202 CPU class database, independently checked
// with 0x00800292, compact and full KMT on 621.01. Order matters for the
// list queries. Class zero is a valid inventory entry.
pub(super) const GB202: &[u32] = &[
    0x000f, 0x906f, 0x90cc, 0x0093, 0x83de, 0x0090, 0x0100, 0x0101, 0xb1cc, 0xb2cc, 0x900e, 0x0020,
    0x0092, 0x0002, 0x0080, 0x0005, 0x0078, 0x007e, 0x0079, 0x90ce, 0x0076, 0x00b1, 0x0082, 0x0083,
    0x0081, 0x00c2, 0x003f, 0x003e, 0x0071, 0x0000, 0x0041, 0x0001, 0x0004, 0x2081, 0x2082, 0x2080,
    0x208f, 0x30f1, 0x00db, 0x402c, 0x9010, 0xa0bc, 0xa0bd, 0x0050, 0x90cd, 0x00c1, 0x00e0, 0x00fe,
    0x90d0, 0x90e8, 0x00da, 0xb297, 0x0091, 0xb0ce, 0xb0cd, 0x83df, 0xc574, 0xc639, 0xc638, 0xc640,
    0xc637, 0xc863, 0xc763, 0xcbca, 0x00f1, 0x00f8, 0x00fb, 0x00f9, 0x00fd, 0x77cc, 0xcdcd, 0xd0cd,
    0xc365, 0xc56f, 0xc561, 0xce97, 0xc96f, 0xca6f, 0xcec0, 0xcab5, 0xcd40, 0xc761, 0xcbcc, 0x9067,
    0x902d, 0x90f1, 0x844c, 0x9072, 0x90ec, 0x90e7, 0x90e6, 0x9074, 0x9096, 0xc076, 0x85b6, 0xc86f,
    0xcba2, 0xc661, 0xa06c, 0xa080, 0x008f, 0xb6b9, 0xc369, 0x0060, 0x0072, 0x0040, 0x0070, 0x0073,
    0x007d, 0x5080, 0x50a0, 0x503b, 0x503c, 0x95a1, 0xa081, 0xa082, 0xa084, 0xc372, 0xc77f, 0xca70,
    0xca71, 0xca73, 0xca7a, 0xca7b, 0xca7d, 0xca7e, 0xcfb0, 0xcfb7, 0xcfd1, 0xcffa, 0xcb33, 0xcbcb,
    0xc572, 0x00de, 0xc46f, 0xc461, 0xc58b, 0xc36f, 0xc310, 0xc361,
];
pub(super) const V2_SIZE: usize = 4 + 200 * 4;

// 0x140428da0 and 0x140282480. V2 supplies capacity 200. Only write
// accepted entries. KMT clears its own complete destination first.
pub(super) fn write_list(ids: &[u32], out: &mut [u8]) -> NvStatus {
    if out.len() != V2_SIZE {
        return NvStatus::INVALID_ARGUMENT;
    }
    let n = ids.len().min(200);
    out[..4].copy_from_slice(&(n as u32).to_le_bytes());
    for (slot, id) in out[4..].as_chunks_mut::<4>().0.iter_mut().zip(ids) {
        slot.copy_from_slice(&id.to_le_bytes());
    }
    if ids.len() > 200 {
        NvStatus(0x3a)
    } else {
        NvStatus::OK
    }
}

// 0x14196ccf0. Each row is one priority group of (class ID, bit index).
// Class enumeration order never affects the choice within a group.
const PRIMARY: &[&[(u32, u8)]] = &[
    &[
        (0xce97, 118),
        (0xcd97, 117),
        (0xc997, 115),
        (0xcb97, 116),
        (0xc797, 114),
        (0xc697, 113),
        (0xc597, 111),
        (0xc397, 112),
        (0xc197, 110),
        (0xc097, 109),
        (0xb197, 108),
        (0xb097, 107),
    ],
    &[(0x0004, 93)],
    &[
        (0xca6f, 100),
        (0xc96f, 99),
        (0xc86f, 97),
        (0xc56f, 96),
        (0xc46f, 39),
        (0xc36f, 38),
        (0xc06f, 37),
        (0xb06f, 35),
        (0xa26f, 34),
        (0xa06f, 33),
    ],
    &[(0x95a1, 87)],
    &[(0x902d, 61)],
    &[(0xcd40, 23), (0xa140, 5), (0xa040, 4)],
    &[
        (0xcec0, 24),
        (0xcdc0, 22),
        (0xc9c0, 21),
        (0xcbc0, 54),
        (0xc7c0, 52),
        (0xc6c0, 51),
        (0xc5c0, 50),
        (0xc3c0, 49),
        (0xc1c0, 48),
        (0xc0c0, 47),
        (0xb1c0, 46),
        (0xb0c0, 45),
    ],
    &[
        (0xcbb5, 106),
        (0xcab5, 101),
        (0xc9b5, 98),
        (0xc8b5, 29),
        (0xc7b5, 28),
        (0xc6b5, 26),
        (0xc5b5, 9),
        (0xc3b5, 18),
        (0xc1b5, 17),
        (0xc0b5, 16),
        (0xb0b5, 15),
    ],
    &[
        (0xd1b7, 20),
        (0xcfb7, 58),
        (0xceb7, 25),
        (0xc9b7, 55),
        (0xc7b7, 72),
        (0xb4b7, 125),
        (0xc4b7, 27),
    ],
    &[
        (0xd2d1, 103),
        (0xcfd1, 57),
        (0xcdd1, 80),
        (0xc9d1, 78),
        (0xb8d1, 75),
        (0xc4d1, 30),
    ],
    &[
        (0xd2fa, 107),
        (0xd1fa, 6),
        (0xcffa, 83),
        (0xcdfa, 81),
        (0xcefa, 66),
        (0xc9fa, 77),
        (0xb8fa, 74),
        (0xc7fa, 73),
        (0xc6fa, 124),
    ],
    &[
        (0xd2b0, 102),
        (0xd1b0, 59),
        (0xcfb0, 84),
        (0xceb0, 82),
        (0xcdb0, 79),
        (0xc9b0, 56),
        (0xb8b0, 76),
        (0xc7b0, 8),
        (0xc6b0, 53),
        (0xc4b0, 86),
    ],
    &[(0xcbcb, 71)],
];
const SECONDARY: &[&[(u32, u8)]] = &[
    &[(0xc67e, 74), (0xc57e, 73)],
    &[(0x0073, 96)],
    &[(0xa083, 114)],
    &[(0xca70, 108), (0xc770, 110), (0xc670, 111), (0xc570, 112)],
];

#[inline(never)]
pub(super) fn apply_features(ids: &[u32], out: &mut [u8]) -> bool {
    let mut graphics = false;
    for (bank, groups) in [(0usize, PRIMARY), (16, SECONDARY)] {
        for group in groups {
            if let Some(&(id, bit)) = group.iter().find(|(id, _)| ids.contains(id)) {
                out[bank + usize::from(bit / 8)] |= 1u8 << (bit % 8);
                if bank == 16 {
                    out[bank + 3] |= 0x80;
                } else {
                    graphics |= id & 0xff == 0x97;
                }
            }
        }
    }
    graphics
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn priority_and_duplicate_handling() {
        let mut bits = [0; 32];
        assert!(!apply_features(&[], &mut bits));
        assert_eq!(bits, [0; 32]);
        bits[0] = 1;
        assert!(apply_features(
            &[0xc397, 0xcd97, 0xce97, 0xce97, 0xc9c0, 0xcec0, 0, 0xc570, 0xca70, 0xa083],
            &mut bits
        ));
        let expected = [
            1u128 | (1 << 118) | (1 << 24),
            (1u128 << 31) | (1 << 108) | (1 << 114),
        ];
        for (i, block) in bits.as_chunks::<16>().0.iter().enumerate() {
            assert_eq!(u128::from_le_bytes(*block), expected[i]);
        }
        let mut reversed = [0; 32];
        reversed[0] = 1;
        assert!(apply_features(
            &[0xca70, 0xc570, 0xa083, 0xcec0, 0xc9c0, 0xce97, 0xc397, 0xcd97],
            &mut reversed
        ));
        assert_eq!(bits, reversed);
    }
    #[test]
    fn every_group_selects_only_its_highest_available_class() {
        for (bank, groups) in [(0usize, PRIMARY), (16, SECONDARY)] {
            for group in groups {
                for &(id, bit) in *group {
                    let mut bits = [0; 32];
                    let mut expected = [0; 32];
                    expected[bank + usize::from(bit / 8)] = 1 << (bit % 8);
                    if bank == 16 {
                        expected[19] = 128;
                    }
                    assert_eq!(
                        apply_features(&[id], &mut bits),
                        bank == 0 && id & 255 == 0x97
                    );
                    assert_eq!(bits, expected);
                }
            }
        }
    }
    #[test]
    fn class_count_capacity_status_and_tail() {
        let mut out = [0xcc; V2_SIZE];
        assert_eq!(
            write_list(&[12], &mut out[..12]),
            NvStatus::INVALID_ARGUMENT
        );
        assert_eq!(out, [0xcc; V2_SIZE]);
        assert_eq!(write_list(&[0, 9], &mut out), NvStatus::OK);
        assert_eq!(&out[..12], &[2, 0, 0, 0, 0, 0, 0, 0, 9, 0, 0, 0]);
        assert!(out[12..].iter().all(|&v| v == 0xcc));
        assert_eq!(write_list(&[1; 200], &mut out), NvStatus::OK);
        assert_eq!(write_list(&[2; 201], &mut out), NvStatus(0x3a));
        assert_eq!(&out[..4], &200u32.to_le_bytes());
        assert_eq!(&out[V2_SIZE - 4..], &2u32.to_le_bytes());
    }
    #[test]
    fn gb202_controls_and_both_kmt_layouts_agree() {
        extern crate std;
        let mut full = std::vec![0u8;nv_win_abi::wddm::UMDRIVERPRIVATE_SIZE_621];
        let mut compact = [0; 0x40d];
        let mut rm = [0; V2_SIZE];
        super::super::fill_umdriver_private(None, 1, 0, &mut full).unwrap();
        super::super::fill_umdriver_private(None, 1, 0, &mut compact).unwrap();
        assert_eq!(
            super::super::controls::dispatch_rm_control(None, 0x00800292, &mut rm),
            NvStatus::OK
        );
        assert_eq!(&rm[..4], &140u32.to_le_bytes());
        assert_eq!(rm, compact[0xe9..]);
        assert_eq!(rm, full[0xb998..0xbcbc]);
        let mut bits = [0; 32];
        assert!(apply_features(GB202, &mut bits));
        assert_eq!(full[0x58..0x78], bits);
    }
}
