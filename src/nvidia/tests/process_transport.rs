//! Synthetic 621.01 per-owner byte and lifetime checks. The documented
//! RM callbacks below are injected boundaries, not hardware responses.
use nv_win_abi::NvStatus;
use nv_win_core::{
    mmu::activation::{Handles, Request},
    rmapi::process::transport::{dispatch, Message, Transport},
};

const ROWS: [Handles; 3] = [
    Handles {
        client: 11,
        device: 21,
        subdevice: 31,
    },
    Handles {
        client: 12,
        device: 22,
        subdevice: 32,
    },
    Handles {
        client: 13,
        device: 23,
        subdevice: 33,
    },
];
const OWNER: u32 = 0x4c44_444d;
const AUX: u32 = 0xff00_0010;
#[derive(Default)]
struct Recorder {
    locked: bool,
    locks: usize,
    fail_at: usize,
    duplicate: bool,
    packets: Vec<Vec<u32>>,
}

fn read(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn write(b: &mut [u8], i: usize, x: u32) {
    b[i..i + 4].copy_from_slice(&x.to_le_bytes());
}

impl Transport for Recorder {
    fn adapter_state(&self) -> (u8, u8) {
        (0, 0)
    }
    fn synchronized<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        assert!(!self.locked);
        self.locked = true;
        self.locks += 1;
        let value = f(self);
        self.locked = false;
        value
    }
    fn send(&mut self, message: Message<'_>) -> NvStatus {
        let bytes: &mut [u8] = match message {
            Message::Auxiliary(b) => b,
            Message::Map(b) => b,
            Message::Duplicate(b) => {
                assert!(self.locked);
                b
            }
            Message::Memory(b) => {
                assert!(self.locked);
                b
            }
            Message::Free(b) => b,
        };
        self.packets.push(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(u32::from_le_bytes)
                .collect(),
        );
        let n = self.packets.len();
        if bytes.len() == 44 {
            write(bytes, 24, 100 + n as u32);
            write(bytes, 32, 200 + n as u32);
        } else if bytes.len() == 184 && read(bytes, 8) == 14 {
            write(bytes, 44, 300 + n as u32);
            write(bytes, 96, 400 + n as u32);
            if self.duplicate {
                write(bytes, 56, 0x200_0000);
            }
        }
        if n == self.fail_at {
            NvStatus(0x51)
        } else {
            NvStatus::OK
        }
    }
}
fn submit(r: &mut Recorder, req: Request<'_>) -> Option<NvStatus> {
    dispatch(r, req, |_, _| panic!("unexpected local request"))
}
#[test]
fn auxiliary_and_alias_unwind_with_distinct_parents() {
    for map in [false, true] {
        let mut r = Recorder {
            fail_at: 3,
            ..Recorder::default()
        };
        let mut extent = 0x1000;
        let mut alias = 7;
        let op = if map {
            Request::Map {
                owners: &ROWS,
                alias: &mut alias,
                flags: 0x2000_0000,
                source: AUX,
                extent,
            }
        } else {
            Request::Auxiliary {
                owners: &ROWS,
                handle: AUX,
                class: 0x70,
                flags: 0x10000,
                extent: &mut extent,
            }
        };
        assert_eq!(submit(&mut r, op), Some(NvStatus(0x51)));
        assert_eq!(r.packets.len(), 5);
        if map {
            assert_eq!(
                r.packets[0],
                [11, 0, 7, 2, 0x2000_0000, 0, AUX, 0, 0, 0, 0x1000, 0, 0x56]
            );
            assert_eq!(r.packets[3], [12, 12, 7, 0x56]);
            assert_eq!(r.packets[4], [11, 11, 7, 0x56]);
            assert_eq!(extent, 0x1000);
        } else {
            assert_eq!(
                r.packets[0],
                [11, 21, AUX, 0x70, 0x10000, 0, 0, 0, 0x1000, 0, 0x56]
            );
            assert_eq!(
                r.packets[1],
                [12, 22, AUX, 0x70, 0x10000, 0, 101, 0, 201, 0, 0x56]
            );
            assert_eq!(r.packets[3], [12, 22, AUX, 0x56]);
            assert_eq!(r.packets[4], [11, 21, AUX, 0x56]);
            assert_eq!(extent, 0);
        }
    }
}
#[test]
fn memory_primary_and_scratch_are_independent_even_on_rollback() {
    for duplicate in [false, true] {
        for fail_at in 0..=3 {
            let mut r = Recorder {
                duplicate,
                fail_at,
                ..Recorder::default()
            };
            let mut b = [0; 184];
            for (i, x) in [(8, 14), (40, OWNER), (52, 0xa0102), (56, 0x800004)] {
                write(&mut b, i, x);
            }
            let result = submit(
                &mut r,
                Request::Memory {
                    owners: &ROWS,
                    packet: &mut b,
                },
            );
            assert_eq!(
                result,
                Some(if fail_at == 0 {
                    NvStatus::OK
                } else {
                    NvStatus(0x51)
                })
            );
            assert_eq!((r.locked, r.locks), (false, 1));
            assert_eq!(
                (read(&b, 44), read(&b, 52), read(&b, 96)),
                (301, 0xa0102, 401)
            );
            assert_eq!(r.packets[0][13], 0xa0104);
            assert_eq!(
                r.packets.len(),
                if fail_at == 0 { 3 } else { 2 * fail_at - 1 }
            );
            if fail_at == 1 {
                continue;
            }
            if duplicate {
                assert_eq!(r.packets[1], [12, 22, 301, 11, 301, 0, 0x56]);
                if fail_at == 3 {
                    assert_eq!(r.packets[3], [12, 22, 301, 0x56]);
                }
            } else {
                assert_eq!(r.packets[1][13], 0xa4114);
                assert_eq!(r.packets[1][11], 301);
                if fail_at != 2 {
                    assert_eq!(r.packets[2][11], 302);
                }
                if fail_at == 3 {
                    assert_eq!(&r.packets[3][..3], &[12, 22, 3]);
                }
            }
            if fail_at != 0 {
                let release = r.packets.last().unwrap();
                assert_eq!(&release[..3], &[11, 21, 3]);
                assert_eq!(
                    &release[10..13],
                    &[OWNER, if duplicate { 301 } else { 300 + fail_at as u32 }, 1]
                );
            }
        }
    }
}
#[test]
fn normal_release_continues_forward_and_preserves_first_failure() {
    let mut r = Recorder {
        fail_at: 2,
        ..Recorder::default()
    };
    let result = submit(
        &mut r,
        Request::ReleaseMemory {
            owners: &ROWS,
            owner: OWNER,
            handle: 72,
        },
    );
    assert_eq!(result, Some(NvStatus(0x51)));
    assert_eq!((r.locked, r.locks, r.packets.len()), (false, 1, 3));
    for (i, row) in ROWS.iter().enumerate() {
        let b = &r.packets[i];
        assert_eq!(&b[..3], &[row.client, row.device, 3]);
        assert_eq!(&b[10..13], &[OWNER, 72, 1]);
    }
    assert_eq!(r.packets[2][5], 0x51);
}
