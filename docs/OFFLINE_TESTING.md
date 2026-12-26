# Offline Testing (`nvdriver-windows`)

Host-only tests that require no physical GPU, no Administrator privileges, and no loaded kernel driver. Per [AGENTS.md](../AGENTS.md), every algorithm and WDDM state machine must be verified offline before loading `nvdriver_wddm.sys` in a Windows VM or on physical hardware.

---

## #285: isolate firmware polling and idle wake

Eric Hartford's [#285](https://github.com/nvdriver/nvdriver-windows/pull/285)
(`f38b875`, `9ed54aa`, `e6bcaa0`, head `19da6e1`) is
[on hold](https://github.com/nvdriver/nvdriver-windows/pull/285#issuecomment-8083091330).
The paired Cyberpunk runs on the same RTX 5090 boot regressed from 69.8 to
67.6 FPS overall, with p99.9 up to 47 ms versus about 19 ms. Neither change
is enabled by default. The matrix isolates the two changes; it does not
establish which caused the regression.

| `Trial\Exp` bits | Firmware wait | Idle completion poller |
|---|---|---|
| `0x00000000` | 5 µs stalls for 2 ms, then 1 ms sleeps | 1 ms sleep |
| `0x20000000` | bounded PAUSE polling, then sleep | 1 ms sleep |
| `0x40000000` | default | submission can end the wait |
| `0x60000000` | bounded PAUSE polling, then sleep | submission can end the wait |

Use the existing `HKLM\SYSTEM\CurrentControlSet\Services\nvdriver_wddm\Trial`
DWORD `Exp`. Absent means baseline and no live writes. A value of zero at
device start admits live changes while starting at baseline. Read the raw
mask with an empty `IOCTL_NV_ADMIN_TRIAL` request. Writes require an
administrator. With no other writer active, replace only bits
`0x68000000` in that mask, preserving all other experiments, and send the
full mask as one little-endian DWORD. The optional second word changes
interrupt mode; omit it and keep `IntrCompletion` at zero for this matrix.
The original `0x08000000` control bit still forces both paths off, even
with opt-ins set. Mask zero selects baseline; `0x60000000` enables both
experiments with the send and timeout fixes in this build.

`Trial\ReplySpinUs` is read at device start (default 6000, capped at 20000).
It does not enable polling. Zero skips the polling phase of an opted-in
wait. Each successful request samples the switch once; failed sends and
#291 one-way ECC acknowledgements leave it alone. The poller samples before
each scan and submissions check on return. Switch between workloads: an
already armed idle wait can run to its timeout during a change. Windows may
round a 1 ms delay up to a timer tick.

The host tests `trial_reply_clock_is_opt_in_and_follows_the_published_request`
and `trial_idle_wake_is_opt_in_even_with_the_reply_clock_enabled` exercise
all four masks and the old veto. They check clock reads, submission counts
and event state. Host mocks cannot measure scheduling latency or frame times.

## Planned Offline Test Layers (Phase 1–2)

1. **Shared `#![no_std]` Rust GPU Core Unit Tests (`cargo test --workspace`)**
   - Architecture detection (`PMC_BOOT_42` -> family/MMU format), MMU V1/V2/V3 page-table builders, FIFO/runlist/channel encoding, RM control table dispatch, and Fake GSP page-ring transport models (shared with [`nvdriver/nvdriver`](https://github.com/nvdriver/nvdriver)).
2. **WDDM Miniport Adapter Mocks (Host-Side)**
   - Mock implementations of WDK / `dxgkrnl.sys` callback surfaces (`DxgkCb*` MMIO, DMA, interrupt queuing, VidPn topology negotiation, VidMm allocation lifecycle) so `nvdriver_wddm` state machines, error unwinding, and TDR reset logic can be unit-tested on any Linux or Windows host.
3. **PE/COFF `.sys` Binary Hygiene Gate**
   - Automated post-build static check on `nvdriver_wddm.sys` enforcing:
     - Zero unwind tables / `panic = "abort"`
     - Per-function stack frames `<= 1,024` bytes
     - Zero unintended SIMD/x87 instructions in kernel paths
     - No unexpected CRT or pageable-only imports in non-pageable sections
4. **Oracle Vectors (`*_vectors.rs`)**
   - Recorded outputs from stock driver disassembly/emulation oracles. Any disagreement between Rust output and an oracle vector fails the test and indicates a parity bug to investigate via REA.

---

## Running Offline Checks

Once the Cargo workspace lands in Phase 1:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
