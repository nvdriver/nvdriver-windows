# Stock 621.47 during `ctxorder.py nowait`: the graphics exception is handled in the host (2026-12-26, issue #277)

Method (Linux host, KVM/VFIO guest, one RTX 5090 / GB202): `tools/host/bar0trap on` and `tools/host/vmtrace on FILE`
around ONE round of the test on stock (a D3D12 device is released while compute work that uses a released buffer is
pending). The round under the trap: 12,471 ms, 18 of 24 lists pending at release, 102 driver event-13 records, no
event 4101, test passes. The trace holds register offsets and values only. Raw log: 360,302 accesses in 64 s (32 MB,
not in the repository). `stock_nowait.window.txt` is the 6,000 accesses that start 400 accesses before the first
read of `400100h` = `00200000h`, without the firmware message-queue registers (`110000h..112000h`); format
`time r|w offset value`. Everything below is MEASURED unless marked INFERRED.

Register dumps taken the same day through the VM monitor, same compute load on both drivers (19,392 words each):

| Register | stock | nvdriver 20.0.16.2632 |
|---|---|---|
| `400154h` | `800000C0h` | `400000C0h` |
| `400138h`, `40013Ch` (exception and interrupt enables) | `010003FFh`, `007901D3h` | the same |
| `B81200h..B81228h` (CPU tree leaf enables) | `0000FFFFh`, `00000101h` (leaf 2), `CFF8A1FBh` (leaf 4), `00F20008h`, `0001FFFFh` (leaf 6), `0000FFFFh`, `0000FFFFh` | all 0 |
| `B81000h`, `B81010h` (leaves 0 and 4, pending) | 0 | `00000C01h`, `08408000h`, from boot on, unchanged by a fault |
| `B83008h` / `B8300Ch` (fault buffer GET / PUT) after one fault | 1 / 1 | 1 / 1 |

INFERRED from the two `400154h` values and the trace: the low bits are a CPU-tree vector (`C0h` = leaf 6 bit 0),
bit 31 delivers it to the host, bit 30 does not. Where stock writes the route is not in either trace: both start
after the driver has started.

## Timeline of the round (seconds within 16:34)

| Time | What |
|---|---|
| 54.700 | first register write of the episode (`88A3B8h`); from here to 56.27 stock writes 4,882 registers outside the interrupt tree: `88Axxxh` 1,268, `D42xxxh` 1,015, `8F7xxxh` 734, `409xxxh` 528, per-TPC blocks `5xxxxxh` 510 |
| 55.017 | leaf 6 bit 0 pending with `400100h` = `00000010h`: a short service (37 accesses), not the exception |
| 55.666 | first read of `400100h` = `00200000h` (exception pending), `400108h` = `01000000h`, `400118h` = `000007FFh`; 48 such reads in second 55, 39 in second 56 |
| 56.2718 | leaf 6 bit 0 acknowledged (`B81018h` <- 1): the exception service. 96,982 accesses until the next leaf scan, 3,274 of them writes |
| 56.893 | `400100h` <- `00200000h` |
| 57.497 to 57.546 | 2,302 writes: `420xxxh` 232, `405xxxh` 231, `423xxxh` 205, `424xxxh` 110, `17Exxxh` 67 and others; in it `400138h` <- 0 then `FFFFFFFFh`, `40013Ch` <- `FFFFFFFFh` then `007901D3h`, `400100h` <- `FFFFFFFFh` (57.527) |
| 57.545 | `400500h` <- `00010001h` (twice), `400158h` <- 1: end, 1.273 s after the acknowledge |

So the exception interrupt is taken ONCE in the round; the 87 reads of `400100h` = `00200000h` are reads inside one
long episode, not 87 services.

## The start of the exception service (identical for the three `00000010h` services up to the read of `400100h`)

`B81018h` <- 1; read `400500h` (0); `400500h` <- 0; read `400100h` (`00200000h`), `400704h` (`80000000h`),
`400714h` (0), `400208h` (`40h`), `404200h` (`CE97h`), `400708h` (0), `40070Ch` (0), `400110h` (0), `409B00h`
(`807EFBADh`), `409B78h` (0), `409B5Ch` (0), `400108h` (`01000000h`), `400118h` (`7FFh`), `502C90h`
(`007F0000h`), then per unit `5x5508h` (2) and `5x5730h`.

The `00000010h` services end after 37 accesses: per-GPC reads of `5x2638h` (5), `423D0Ch` <- `00040000h`,
`400100h` <- `10h`, `400500h` <- `00010000h` then `00010001h`, `400158h` <- 1.

## What the exception service writes (3,274 writes)

- 85 blocks of `1000h` in 22 GPC ranges of `8000h` from `500000h` (block index 5..12 within a range). Each block:
  `+2C4h` <- 1, 2, 0 five times and 0 twice more; `+50Ch` <- `11h` twice; `+704h` <- `80001C01h`; `+784h` <-
  `80001C01h`; `+398h` <- `072D0F00h`, `0C8F3030h`, 0. In 17 blocks `+704h` and in 17 others `+784h` is also
  written with `00001C01h`: 34 in all, the number of faulting units the driver's event texts name.
- 170 times: `409804h` <- 0; `8F7560h` <- 0, `8F7564h` <- 3; `8F7560h` <- 4, `8F7564h` <- 3; `409500h` <-
  `FFFFFFFFh`; `409504h` <- `38h` (85 times) or `39h` (85 times).
- Once each: `400500h` <- 0, `400100h` <- `00200000h`; at the end `D42AC0h` <- `010003D0h`, five writes of
  `D42AC4h`, `D42C00h` <- `010003E4h`.

Not identified here: what the blocks at `88Axxxh`, `8F7xxxh`, `D4xxxxh` are, and which of the values depend on the
fault. One round shows one path through the routine.

## The fault vector in every interrupt cycle

Each of the 1,868 interrupt cycles of the trace (`B81600h` read) acknowledges leaf 4 bit 4 (`B81010h` <- `10h`) and
writes the fault buffer's GET pointer `B83008h` (2 before the fault, 714 times; 3 after it, 1,154 times): stock
writes GET itself, whether or not a fault is queued. Not visible in a BAR0 trace: any RM control or firmware
message, and what the host tells Dxgkrnl.

## The method service (`400100h` = `00000010h`), complete

Three instances in the trace (16:34:55.017, 16:35:32.100, 16:35:32.138), identical in every access and value
except `409B00h` (`807EFBB1h`, `807EFBDAh`, `807EFBB4h`). 36 accesses after `B81018h` <- 1, 0.5 ms:

| # | access | value |
|---|---|---|
| 1 | read `400500h` | 0 |
| 2 | `400500h` <- | 0 |
| 3 | read `400100h` | `10h` |
| 4..13 | read `400704h`, `400714h`, `400208h`, `404200h`, `400708h`, `40070Ch`, `400110h`, `409B00h`, `409B78h`, `409B5Ch` | `10B0h`, 0, `40h`, `CE97h`, 1, 0, 0, (context), 0, 0 |
| 14 | read `400500h` | 0 |
| 15 | `400500h` <- | `00010000h` |
| 16, 17 | read `400700h`, `409638h` | 0, 5 |
| 18..28 | read `502638h`, `512638h` ... `5A2638h` (11 GPCs) | 5 each |
| 29 | read `423D0Ch` | 0 |
| 30 | `423D0Ch` <- | `00040000h` |
| 31 | `400100h` <- | `10h` |
| 32 | read `400100h` | 0 |
| 33 | read `400500h` | `00010000h` |
| 34 | `400500h` <- | `00010001h` |
| 35 | `400158h` <- | 1 |
| 36 | read `400100h` | 0 |

INFERRED from the words: bit 4 of `400100h` is the engine stopped at a method it leaves to the driver;
`400704h` = `10B0h` is that method and `400708h` = 1 its data; `423D0Ch` <- `00040000h` is what stock does for
it. Only this method and this data occur in the trace.

MEASURED on this driver, 2026-12-26 (build 20.0.16.2635, `Trial\GrException` = 1, vector routed to the host
and masked after the first of these): within about 3 minutes of desktop use GSP-RM stopped answering, the
session went fatal and every new context failed; without the value, same build, no failure. The driver
therefore gives these stock's service (`nv_win_core::gpu::gr_exception::service_method`).

## The exception service in four traces (derived 2026-12-26)

Inputs: the trace above and three more single `ctxorder.py nowait` rounds on stock (other boots and rounds), one
exception service each, from `B81018h` <- 1 with `400100h` = `00200000h` to the last `400158h` <- 1. The full
traces are not in the repository; `units.1.txt` to `units.4.txt` hold the first part of each (to `400100h` <-
`00200000h`): the reads of the status words, stock's writes of that part, and the poll as `P count`.

### MEASURED

- Length 100,776 / 101,024 / 100,574 / 101,148 accesses, 1.273 / 1.288 / 1.268 / 1.285 s under the trace. With
  the one long poll taken out, the four are the same sequence of accesses: 61,948 / 61,926 / 61,926 / 61,915, and
  the only places where one has accesses another has not are the firmware message queue (`110xxxh`), interrupt
  cycles (`B81xxxh`, read of `0h`), `8F64CCh`/`BB008xh` and `D42xxxh`. No access of `400000h..5FFFFFh` is
  missing or added in any of them.
- Every write to `400000h..5FFFFFh` has the same value in all four. Values that differ are reads only: the SM
  error word `+30h` (`08000017h`, `08010017h`, `08020017h`, `08030017h`, once `08050017h`), `+20h`, `+24h`,
  `+38h` of the SMs, the 512 words per TPC read through `+39Ch`, and counters and pointers of other units.
- Units: `400118h` = `7FFh` (11 GPCs); `5x2C90h` = `007F0000h` for GPC 0 to 2 and `00FF0000h` for GPC 3 to 10
  (7 and 8 TPCs: 85 TPCs, 170 SMs); every TPC has `+508h` = 2. GPC g at `500000h + g * 10000h`, TPC t at
  `+5000h + t * 1000h`, SM s at `+700h + s * 80h` of the TPC. All 170 SMs are handled in every trace.

### The sequence

1. **Start**: `B81018h` <- 1; read `400500h`, `400500h` <- 0; the 12 reads of the prologue above; read `400108h`
   (`01000000h`), `400118h`.
2. **Look ahead over GPC 0**: read `502C90h`; per TPC `+508h`, `+730h` (and `+704h` for the first). Then
   `400118h` twice.
3. **Per GPC** (bit of `400118h`, ascending): read `5x2C90h`. **Per TPC** (bit 16 + t, ascending): read `+508h`;
   four times (`+2C4h` <- 1, read a word, `+2C4h` <- 2, read it again, `+2C4h` <- 0) for the words `+358h`,
   `+36Ch`, `+624h`, `+638h`; `+2C4h` <- 0, read `+64Ch`, `+2C4h` <- 0; read `+388h`, `+60Ch`. **Per SM**:
   - read `+04h` (`1C01h`), `+30h`, TPC `+608h`, `+30h`, `+34h` (4), `+28h`, `+2Ch`, `+6Ch`, `+38h`, `+3Ch`,
     `+24h`, `+20h`, `+54h`, `+50h`; `409B00h`, `409B78h`, `409B5Ch`;
   - read TPC `+50Ch` (`13h` before SM 0, `11h` before SM 1), TPC `+50Ch` <- `11h`;
   - read `+08h`, `+0Ch`, `+04h`; `+04h` <- `80001C01h`; read `4208B0h`, `409B00h`, `409B78h`, `409B5Ch`;
   - poll: read `+00h` (1), `+30h`, `+34h`, repeated. For the first SM of the service about 12,900 to 13,100 times, until
     489 to 499 ms after the acknowledge; for every other SM once. Then two reads of `0h` and the three words
     once more.
   - for every fifth SM in this order (ordinals 4, 9, ... 169: 34 of 170, the same in all four traces whatever
     the SM's words are): `+04h` <- `00001C01h`, and for the first eight of those four or five more reads
     (`+30h`, `+28h`, `+34h`, `+2Ch`).
4. **Clear**: read `400118h` twice (0); `400100h` <- `00200000h`.
5. **Reads only, 200 accesses**: engine, context and channel state (`400xxxh`, `404xxxh`, `405xxxh`, `40xxxh`,
   `D00xxxh`, `502xxxh`, `503xxxh`, the first TPC).
6. **Per TPC, 85 times**: `409804h` <- 0; `8F7560h` <- 0, read `8F7564h` (1), `8F7564h` <- 3, read it, read
   `8F7380h`; the same with `8F7560h` <- 4 and `8F7390h`; `409500h` <- `FFFFFFFFh`, `409504h` <- `38h`, read
   `409804h` (1); `+398h` <- `072D0F00h`, `0C8F3030h`; `+2C4h` <- 1, 256 reads of `+39Ch`; `+2C4h` <- 2, 256
   reads; `+2C4h` <- 0, `+398h` <- 0; the `409804h` / `8F756xh` group again with `409504h` <- `39h`. The count
   follows the TPCs (85), two pushes each (170).
7. **End**: the group once more with `409800h` <- 0, `409500h` <- 0, `409504h` <- `1Ah`, three reads of
   `409800h`; `400100h` <- `FFFFFFFFh`, `40013Ch` <- `FFFFFFFFh`, `400124h` <- 2; `409C24h` <- `00EE000Fh`; `C0000000h` to
   `40A790h`, `404000h`, `404600h`, `404490h`, `408030h`, `406018h`, `405840h` (`407020h` <- `40000000h`,
   `405844h` <- `00FFFFFFh`) and to four words per GPC (`5x3038h`, `5x3238h`, `5x3438h`, `5x3638h`); per GPC three more and per TPC `+50Ch` <- `FFFFFFFFh`, `+084h`, `+430h`,
   `+610h`, `+72Ch` <- 4, `+610h`, `+7ACh` <- 4, then `5x2C94h` <- `FFFFFFFFh`; `400138h`, `400130h` <-
   `FFFFFFFFh`; four tables written through index and data words in `17E3xxh`, `1008xxh`, `100E4xh`,
   `423Dxxh`, `4201xxh` (entries 1 to 15 with 0, then entries with `3F800000h`, `FF000000h`), each followed by
   reads of `14x33Ch..348h`; `2AAxxxh`, `2B4xxxh`, `2B0xxxh`, `2A0xxxh`, `2A4xxxh`, `2B6xxxh` <- 0 then
   `80000000h`; messages through `D42AC0h`/`D42AC4h`/`D42C00h`; `400500h` <- `00010001h` twice, `400158h` <- 1.

### INFERRED

- Steps 2 to 4 are the handling of an SM exception in every TPC: bit 1 of the TPC's enable is taken out
  (`13h` -> `11h`), each SM is asked to stop (bit 31 of its control word) and polled. The stop is not seen in
  any trace: the first poll runs to a time limit of about half a second, and the later ones are made once
  because the same limit has passed.
- Step 5 and step 6 are a capture of state: step 6 stops the engine's context switching (`409504h` <- `38h`),
  reads 512 words of the TPC, and starts it again (`39h`).
- Step 7 sets the engine up again as after a reset: interrupt and exception enables everywhere (which also
  restores the TPC enables of step 3), the constant tables, and the engine's access. Whether the engine itself
  is reset between step 6 and step 7, and by what (the register trace shows no such write; requests to the
  firmware are not visible in it), is not known.

### Open (what the traces do not explain)

1. Why every fifth SM gets `+04h` <- `00001C01h` and the others keep bit 31 until step 7, and why only the
   first eight of those are read again. It does not follow the SM's words; it is the same in all four traces,
   so one more trace of this workload will not tell. A trace of a fault that involves fewer units, or the
   function in stock that writes the SM control word, would.
2. What ends the poll of step 3 other than its time limit (which value of `+00h` / `+30h` / `+34h`): no poll
   ends by a value in these traces.
3. What `8F7560h` / `8F7564h` are and whether step 6 is needed for anything but the capture.
4. Whether step 7 follows an engine reset, and what the messages through `D42ACxh` carry.

This driver makes none of the writes of steps 3 to 7. With `Trial\GrException` bit 1 it makes the reads of
steps 3 (the status words of every TPC and SM, `nv_win_core::gpu::gr_exception::scan`), which the tests replay
against `units.1.txt` to `units.4.txt`.
