//! Replay normalized single-region occupancy in the CPU allocator.
//! No device access. Input and evidence limits in tools/compare_gpu_messages.md.
use nv_win_abi::NvStatus;
use nv_win_core::rmapi::{
    framebuffer::{Field, Heap},
    memory::{self, Info},
};
use std::io::{self, BufRead, Read};

const FIELDS: [Field; 6] = [
    Field::Available,
    Field::Capacity,
    Field::Extra,
    Field::Base,
    Field::Length,
    Field::Offset,
];
const IDS: [u8; 6] = [0x16, 9, 0x10, 0x11, 0x12, 0x13];

fn replay(data: &[u64]) -> Result<[u64; 29], &'static str> {
    let (&n, rest) = data.split_first().ok_or("missing capacity")?;
    if !(1..=524288).contains(&n) || rest.len() > 512 || !rest.len().is_multiple_of(2) {
        return Err("invalid extent list");
    }
    let mut heap = Heap::<Vec<u8>, 1>::EMPTY;
    heap.register(0, n as u32, false, |bytes| Some(vec![0; bytes]))
        .ok_or("registration")?;
    let mut end = 0;
    for &[a, b] in rest.as_chunks::<2>().0 {
        if a < end || a >= b || b > n {
            return Err("invalid occupied interval");
        }
        heap.update(0, a as u32..b as u32, 2, 0x7f)
            .ok_or("page state")?;
        end = b;
    }
    let mut out = [0; 29];
    out[..12].copy_from_slice(heap.counters());
    let sample = || FIELDS.map(|f| u64::from(heap.ordinary_kib(f).unwrap()));
    out[12..18].copy_from_slice(&sample());
    // A synthetic Subdevice. Run the actual operation-5 marshaler,
    // including its selection and byte conversions, against the heap.
    let mut packet = [0; 184];
    packet[0] = 1;
    packet[4] = 2;
    packet[8] = 5;
    let status = memory::info(&mut packet, &mut [0; 0x404], |action| {
        match action {
            Info::Control {
                client: 1,
                object: 1,
                command: 0xd02,
                parameters: p,
            } if p.len() == 16 && p[0] == 2 && p[4] == 2 => {
                p[8..16].copy_from_slice(&0x2080u64.to_le_bytes());
            }
            Info::Control {
                client: 1,
                object: 2,
                command: 0x20801303,
                parameters: p,
            } if p[..4] == 6u32.to_le_bytes() => {
                for (row, (&id, field)) in p[4..]
                    .as_chunks_mut::<8>()
                    .0
                    .iter_mut()
                    .zip(IDS.iter().zip(FIELDS))
                {
                    if row[..4] != u32::from(id).to_le_bytes() {
                        return NvStatus::INVALID_DATA;
                    }
                    row[4..].copy_from_slice(&heap.ordinary_kib(field).unwrap().to_le_bytes());
                }
            }
            _ => return NvStatus::INVALID_DATA,
        }
        NvStatus::OK
    });
    if status != NvStatus::OK {
        return Err("unexpected INFO request");
    }
    for (i, k) in [24, 32, 48, 56, 64].into_iter().enumerate() {
        out[18 + i] = u64::from_le_bytes(packet[k..k + 8].try_into().unwrap());
    }
    out[23..].copy_from_slice(&sample());
    for &[a, b] in rest.as_chunks::<2>().0.iter().rev() {
        heap.update(0, a as u32..b as u32, 0, 0xffff_ffbb)
            .ok_or("retire band")?;
    }
    if !heap.release_last() || *heap.counters() != [0; 12] {
        return Err("release accounting");
    }
    Ok(out)
}

fn compare(row: &str) -> Result<Vec<usize>, &'static str> {
    let fields: Vec<_> = row
        .split_whitespace()
        .map(|v| v.parse::<u64>())
        .collect::<Result<_, _>>()
        .map_err(|_| "unsigned numbers only")?;
    let at = fields.len().checked_sub(29).ok_or("incomplete sample")?;
    let (input, expected) = fields.split_at(at);
    let actual = replay(input)?;
    Ok(actual
        .iter()
        .zip(expected)
        .enumerate()
        .filter_map(|(k, (x, y))| (x != y).then_some(k))
        .collect())
}

fn main() -> Result<(), &'static str> {
    let mut rows = 0;
    let mut errors = 0;
    let mut input = io::stdin().lock();
    loop {
        let mut row = String::new();
        let size = input
            .by_ref()
            .take(16385)
            .read_line(&mut row)
            .map_err(|_| "read")?;
        if size == 0 {
            break;
        }
        if rows >= 256 || size > 16384 {
            return Err("input limits");
        }
        rows += 1;
        let differences = compare(&row)?;
        if !differences.is_empty() {
            println!("row={rows} fields={differences:?}");
        }
        errors += differences.len();
    }
    println!("rows={rows} fields={} differences={errors}", 29 * rows);
    if rows == 0 || errors != 0 {
        return Err("missing or different sample");
    }
    Ok(())
}

#[test]
fn disjoint_bands_and_all_comparison_fields() {
    let input = [130, 0, 10, 64, 65];
    let mut expected = replay(&input).unwrap();
    assert_eq!(
        &expected[12..18],
        &[119 * 64, 130 * 64, 0, 0, 65 * 64, 65 * 64]
    );
    let row = |v: &[u64]| {
        input
            .iter()
            .chain(v)
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert!(compare(&row(&expected)).unwrap().is_empty());
    for i in 0..29 {
        expected[i] ^= 1;
        assert_eq!(compare(&row(&expected)).unwrap(), [i]);
        expected[i] ^= 1;
    }
    for xs in [
        &[0][..],
        &[64, 63, 66],
        &[5, 0, 4, 3, 4],
        &[5, 1],
        &[524289],
    ] {
        assert!(replay(xs).is_err());
    }
}
