# BAR0 register traces during Steel Nomad: stock 621.47 against nvdriver 20.0.16.2542 (2026-12-24)

Method (Linux host, KVM/VFIO guest): `tools/host/bar0trap on` makes QEMU trap BAR0 only (registers) in the running VM, after the driver has
started; BAR1 and BAR3 stay direct-mapped. `tools/host/vmtrace on FILE` logs every trapped access. One Steel Nomad run each
(`runsuite … "sn" 1 nowarm`), same VM, same day. Everything below is MEASURED unless marked INFERRED.
Trace sizes: stock 3,529,682 accesses in 203 s, nvdriver 887,127 in 188 s, stock idle 30 s. The raw logs (315 MB)
are not in the repository; the extracts beside this file are: `*.hist.txt` (per-register counts, from
`tools/host/tracehist.py`), `stock_sn.writes.txt` (every register stock wrote), `*.slice.txt` (consecutive accesses
from the middle of each run). The traces hold register offsets and values only.

Both drivers kept working under the trap. Scores under the trap: stock 13,874 (untrapped suite median 14,235),
nvdriver 12,393 (untrapped quick run 12,840). The ratio under the trap is 0.893, the same as untrapped (0.891), so
the gap is not created or hidden by the trap.

## What each driver touches in BAR0 during the run

| Register(s) | stock | nvdriver | Meaning |
|---|---|---|---|
| `0xb81000..0xb8102c` leaf reads, `0xb81600` top read, `0xb812xx` / `0xb814xx` / `0xb81608` / `0xb81610` enable set and clear | 2,663,739 accesses; 80,849 top reads; 107,533 enable cycles | **0** | interrupt tree. Stock is interrupt-driven; nvdriver takes no interrupt at all during the run |
| `0xbb0090` writes | **0** | 347,022 (values `0x40000016..1c`) | user-mode doorbell. nvdriver rings four times per submission (three channel ids, one twice). Stock never writes it in BAR0; it rings through BAR1 (see the follow-up below) |
| `0xb830b0` write `0x800000c3` | **0** | 9,025 (6,938 of them less than 0.5 ms after the previous one) | global translation invalidate (all address spaces, all VA) |
| `0x070000` write 1 | **0** | 9,025 | framebuffer flush before each invalidate |
| `0xb80f10`, `0xb80f14` reads | 0 | 107,043 and 108,906 | counters nvdriver samples around every submission |
| `0x110c80` reads | 0 | 214,699 (about 1,140 a second) | nvdriver's poll of the GSP message queue |
| `0x110c00`, `0x110c84` writes | 0 | 1,656 each | nvdriver's GSP command queue: 1,656 RPCs in the run. Stock does not use these registers |
| `0xb83008` write 0 | 80,849 | 0 | written once per stock interrupt cycle, right after `0xb81010 ← 0x10`. Identified later as the fault buffer GET pointer (see the follow-up below) |
| `0xbb0080`, `0xbb0084` reads | 30,525 and 60,578 | 0 | time registers |
| `0x8f4xxx`, `0x8f6xxx`, `0x8f7xxx`, `0xd4xxxx`, `0xd0xxxx`, `0x88a3xx`, `0x08ab14`, `0x122144` | about 550,000 accesses | 0 | not identified (several per-engine blocks at `0xd01840`, `0xd01c40`, … with `0xd0x1fc ← 1`, about 1,700 each) |

Stock at idle (30 s): 50,716 accesses, about 58 interrupt cycles a second plus the time registers.
nvdriver at idle (15 s, same method): **0** accesses.

## What follows

1. **Completion.** Stock: 80,849 interrupts in 203 s (about 400 a second). nvdriver: none, it polls. This is
   issue #153 and the trace gives the exact register sequence of stock's interrupt service (see
   `stock_sn.slice.txt`).
2. **Global translation invalidates.** nvdriver flushed the GPU's translation cache 9,025 times during the run
   (in bursts; about 1,000 to 2,000 separate events); stock did not write that register once. INFERRED: each flush
   costs the GPU translation refills right afterwards, so this is a candidate for part of the Steel Nomad gap.
   Not shown: how stock invalidates at all (another register, a firmware call, or only when a mapping is removed).
3. **Doorbells.** Four doorbell writes per submission against none in BAR0. How stock tells the GPU about new work is
   not visible in BAR0 and has to be read from the binary.
4. **Idle power (#154).** nvdriver is silent at idle, so its 11 to 12 W against stock's 3 W is not caused by
   register polling. Correction (2026-12-24): an earlier version of this file concluded from `nvidia-smi` that
   nvdriver's clocks never drop (2,407 MHz against stock's 195 MHz at idle). That reading is a constant on
   nvdriver, not a live value (under load the live graphics clock was measured at 2,722 to 2,782 MHz while
   `nvidia-smi` still showed 2,407). The idle clock on nvdriver has not been measured.
5. **Not answered by these traces:** the 545 to 560 W against 574 W draw under load, and what the unidentified
   stock blocks do.

## Follow-up: what was measured after these traces (2026-12-24, builds 2543 to 2551, PR #178)

Each lead above was followed up in the VM with same-boot A/B runs of Steel Nomad (trial switches, default path
unchanged). Two boots of one build differ by up to 1.3 % on Steel Nomad, so only same-boot pairs count.

| Lead | Result | Grounding |
|---|---|---|
| 1. Completion by interrupt instead of polling | **Not the cause.** 1.4 % slower on Steel Nomad and 4.5 % slower on Wukong than polling, although the completion thread's kernel time falls from 113 to 115 s to 3.3 to 3.7 s per run. Stays behind `Trial\IntrCompletion` | MEASURED |
| 2. Global translation invalidates | **Not the cause.** About 9,300 per run come from one site, the flush in the submission path. Without the token wait and the invalidate: 12,849 / 12,863 / 12,800 against 12,944 / 12,828 / 12,870 | MEASURED |
| 2b. Why stock needs no flush | Stock maps a system-memory page as cached only when the allocation asks for it; nvdriver maps every one cached. With stock's attribute (1,831 of 3,853 allocations then not cached): 12,759 against 12,756 in the same boot. **Not the cause** | READ (621.47), MEASURED |
| 3. Doorbells | **Not measured.** "Stock never rings" is wrong as a statement about stock: it rings one doorbell per kicked channel through a BAR1 mapping, which a BAR0 trace cannot see. nvdriver rings the main channel twice per submission and each armed sibling once. The switch that was meant to test this removes only 0.05 % of the doorbells (173 of about 334,700 per run), so the doorbell count was never reduced | READ, MEASURED |
| `0xb83008 <- 0` and `0xb81010 <- 0x10` | Identified: fault buffer 0 GET pointer and clearing the MMU fault vector, written unconditionally in every stock interrupt. Neither is a kick | READ |
| `0x110c80`, `0xb80f10` / `0xb80f14` | nvdriver's poll of the GSP message queue tail, and the token and completed counter of its own cache-invalidate handshake. Stock has neither during the run | READ (this tree) |
| Graphics clock | **Refuted as a cause.** Live clock under Steel Nomad: nvdriver median 2,760 MHz (2,722 to 2,782), stock 2,662 MHz | MEASURED |
| Power draw under load (item 5) | On builds 2548 to 2551 nvdriver draws 574 to 575 W under Steel Nomad, the same as stock (575 W). The 545 to 560 W reading of earlier builds was not reproduced and the change was not traced to a commit | MEASURED |
| Timeslices as stock sets them (compute 4,000 us, graphics 125 us) | **Not the cause.** 12,830 / 12,790 and 12,756 / 12,740 against 12,850 / 12,810 | MEASURED |
| Single GPU functions | 249 probe metrics against stock: every sustained-load probe (fill, blend, depth, MSAA, geometry, texture, memory, compute, copies, tile walk, chains on 1 to 3 queues) is at 0.98 to 1.06 of stock. Below 0.9 only compute beside graphics (0.06 to 0.37, the known serialisation) and probes that run at 0 to 2 % utilisation | MEASURED |
| "The slow titles are the ones that use the compute queue" | **Refuted.** Cyberpunk (1.03 of stock) submits 14,613 times on the compute node per run; Wukong (0.89) not once | MEASURED |

**The cause of the Steel Nomad gap is not named.** What remains is structural and has not been measured:
hardware queues (stock keeps several submissions in flight per node; nvdriver is software-scheduled), one channel
group per context holding all its queues (nvdriver: one group per queue), control `2080_1211h` (never issued by
nvdriver), and the number of doorbells per submission.

## Other stock measurements of this visit
- Devices and contexts at idle (Dxgkrnl rundown): stock 26 devices / 62 contexts in 18 processes, nvdriver 2542
  24 / 56 in 17. explorer 2 / 4 on both. After starting and closing Notepad once: explorer 4 / 8 on **both**.
  So explorer's growth after the first application start is Windows behaviour, not a leak in nvdriver.
- Stock exposes engine nodes 0 to 16 to Dxgkrnl (system contexts on 1 to 16); nvdriver exposes 0 to 8.
- Not done: a timeout reset on stock (`dxcap` is not installed in the guest), stock's channel count.
