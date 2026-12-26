# Compare R620 queue traffic

The [Python module](compare_gpu_messages.py) accepts an existing read-only DMA reader and a cursor sampler. It does not open a device, change a mapping or submit work. It compares a bounded subset of traffic on one adapter. Run the portable synthetic fixtures with `python tools/test_compare_gpu_messages.py`.

## Evidence required from the caller

Confirm the driver image, adapter, queue incarnation, CPU-to-DMA address translation and ownership independently for each observation. Use the same workload and verify its result. Repeat within each installation first. An interval covers all activity on that adapter. Pair this result with [the process-scoped DxgKrnl comparison](compare_dxgkrnl.md). A matching histogram does not establish matching order, payload contents, physical completion, game coverage or the absence of background clients.

`discover(read, table)` expects a proven DMA address of a candidate page table. The reader receives an address and a byte count and must reject any untranslated or out-of-scope range. The self-reference, unique page addresses, two independent queue headers and consistent capacity are mandatory. The supported subset has a single table page, 256 KiB command queue and 4 KiB page-aligned RX entries. It includes both 63/63 and 63/127 entries. A boot parameter block may disappear. Descriptors alone cannot prove activity.

For each run, require a stable empty start and finish. Use counters in the order TX head, TX tail, RX head, RX tail. Pass the two previous consumed positions as `old`, the current four counters as `sample` and an independent reread as `resample`. Keep intermediate bytes in memory only.

```python
from compare_gpu_messages import Window, compare, compare_order, discover

layout = discover(read, table)
old = start[1::2]
window = Window(ordered=True)
for sample in samples:
    for direction, data in layout.drain(read, old, sample, resample):
        window.accept(direction, data)
    old = sample[1::2]
window.validate()
# After the second, independently validated run
differences = compare(reference, window)
order_differences = compare_order(reference, window)
```

Discard the **whole** interval on any exception, generation change, reset, inaccessible page, ambiguous wrap, observation loss or unpaired reply. Also reject any interval whose endpoints or health cannot be verified. Polling cannot exclude an unpublished overwrite, an entire missed counter cycle or a replacement at the same addresses. Never interpret a missing queue, opaque framing, unstable sample or empty window as zero differences.

## What survives comparison

The caller may keep the two coverage summaries and changed buckets. Matched bytes, IDs, addresses, private words and traces do not belong in reports. A paired RPC bucket contains the kind, function, control number or allocation class, request length and flags, response length, RPC result, inner status field and response flags. An inner field of −1 means unclassified. Pairing uses function and sequence within a single queue generation and checks the same local owner for CONTROL, ALLOC and FREE. The private result contributes only to a coverage count. A nonzero field is evidence to investigate. Caller status also depends on RM postprocessing and copyback.

The module compares ordinary unfragmented 25h RPCs only. Events in the 1003h–102Dh range are counted by code and length separately. The event code does not prove the handler ran. Unsupported framing, continuations, truncated data, altered ownership and unmatched identities invalidate comparisons. Respect the 65,536-message bound. Each pending entry retains a small comparison key, never a full reply.

### Compare order within each queue

Use `Window(ordered=True)` on both sides. The default window keeps counts only and cannot recover order from an archived histogram. Deliver each direction in its consumed slot order. The two directions may be sampled at different times. A reply sampled before its request is valid if the pair passes all checks. A repeated sequence after a completed pair occupies a fresh position.

`compare_order` compares TX and RX separately. RX includes events at their observed positions. When both shape sequences agree, it also checks which zero-based TX position each reply belongs to, even if several requests have the same shape. An event has no TX position. Only the pairing within each window uses the local function and sequence. No order is inferred between independent queues.

For each changed stream, keep the first differing position and values, and the count of unequal positions including any trailing positions. A missing side at the first difference is `None`. The label `reordered` requires equal counts of every shape within that stream. `changed` includes additions, omissions and field changes. One insertion can shift many positions. Use the aggregate differences to investigate quantities. Traffic of identical shape with identical pairing can still differ in content or owner across runs.

Comparison consumes the bounded order evidence on both sides, including on failure. Keep the aggregate results and differences only. Discard the entire comparison on a gap. Re-run the observation for a new comparison.

## 621.01 anchors

- 1406482A0, 1401C0A20, 14095BF90 and 14095BD50 establish table order and directional header geometry.
- 140647F90 and 140647C60 publish and consume transport pages. Each consumed position counts, including repeated bytes. The receive marker changes before release.
- 1401B3550 and 1401B2670 assign and correlate RPCs. 1401B1480 separates the event table and restricted filter.
- 1402FD4C0, 1402FA050, 1402FE1D0 and 1402FD810 establish the typed layouts. 1402E3ED0 also handles fragmentation, outside this comparison.

## Compare a paging submission in memory

The [Rust example](../src/nvidia/examples/compare_paging.rs) runs the core scheduler against a mock ring. It accepts a pipe from a verified observer on the ordinary type-zero 621.01 copy path. Run the independent 364-byte fixture and its corruption tests with `cargo test -p nv-win-core --example compare_paging --locked`. Build the reader with `cargo build -p nv-win-core --release --example compare_paging --locked`. Connect the observer directly to the reader's standard input. Disable transcript logging and core dumps. It needs no device access.

Each line is a sequence of space-separated unsigned decimal integers. Supply the following blocks in order. Counts of words are in DWORDs. GP entries are QWORDs.

| Block | Fields in wire order |
|---|---|
| Format | Version 1 |
| Layout | Node count, engine count, member count, mapped semaphore capacity in DWORDs |
| Engine | Role, class, descriptor flags, preferred (0/1), capability bits 0 through 63, capability 66 (0/1) |
| Channel | Node, member, controller flags, registered semaphore GPU base, reserved target, reserved count, tracking GPU base |
| Ring | GP capacity, first slot, PB GPU base, pre-reservation cursor in DWORDs from PB start, usable PB DWORDs |
| Request | Scheduler ticket, low 40 bits of submitted VA, byte length, private descriptor count at submission, then that many ordered entries |
| Observed PB | Word count, then the scheduling prefix and suffix words in execution order |
| Observed GP | Entry count, then the entire published group in logical order, including any wrap |

Derive the request from the scheduler record and the private table under the same submission identity. Require the absolute-address mode, a positive type-zero descriptor count, the tracking sentinel, no preamble, no secondary counter signal and a stable mapping. Exclude a recycled table unless a stable copy was taken while the record owned it. Check the table against its mapping, record endpoints, GP boundary continuity and final ticket independently. Never reconstruct the input table from the published GP list. Do not send CPU pointers, staged data, application command bytes or register dumps.

The example selects executable entries by address, builds the semaphore layout and scheduling methods, and compares every GP entry and scheduling word. Output is aggregate coverage, difference counts and the first relative indices only. An empty run, rejected row or difference returns nonzero. Count rejected observations separately upstream. Sampling may miss intermediate PUTs. This comparison does not validate the work command contents, real register writes, GPU execution, interrupts or fence retirement. See [the investigation log](../parity.md) for the measured scope.

### Optional method checks

For each stable work command from the **same** submission, the observer may also pipe a type 2 line. Do not forward application commands, a staged page table, arbitrary buffers or the output of an anonymous ring scan. Check the owning channel, allocation lifetime, private descriptor and DMA extent independently before reading. Recheck both the mapping and the table after reading. Skip recycled observations and count those exclusions separately.

| Position | Field |
|---|---|
| 0 | 2 |
| 1 | Low 40 bits of the command address in the private descriptor |
| 2 | Staged bytes before this command, excluding any verified 8-byte page pad on the preceding operation |
| 3 | Tracking header GPU base from the channel owner |
| 4 | Expected channel counter **before** this command |
| 5 | Independently declared allocation element width in bytes, or zero if unknown. Use zero for table and flush commands |
| 6 onward | Exact command DWORDs from the owned DMA window |

Supported commands are the 16-DWORD ordinary table copy or clear, 22-DWORD extended local-root invalidation with four tracking rows, and 21-DWORD single-pass zero-pattern virtual fill. The packet and position arrays are ordered copy, clear, invalidate, fill. Position masks use bit zero for the first word. Width arrays are ordered 1, 2, 4, 8 bytes per element. The reader returns failure for unsupported rows, unresolved fills, a declared-width mismatch or any compared difference. Type 1 rows are still required. Upstream must account for excluded commands, missed groups, and incomplete intervals.

The method check is conditional. It reconstructs table destinations, clear counts, flush ranges and roots, and fill destinations and lengths from the supplied command. The report counts words used as inputs. It tests the other fields and relationships against the driver encoders. Unknown fill widths require a unique exact match among the four supported alternatives. These matches are counted in `unique_widths`. Inferring a width from the command cannot verify allocation selection. A nonzero declared width always selects the comparison, even if another width fits better. The reader never sees page-table contents and cannot validate the memory translation or show that commands completed on the GPU.

### Compare with separately observed BuildPagingBuffer inputs

Use one type 3 row in place of a type 2 row when input provenance is available. Join the entry and exit by operation, context, allocation and thread. Require the same adapter, ordered request and submission timestamps, a unique buffer generation, original CPU cursor, mapped base, consumed interval and a stable private prefix. Keep channels with only post-completion sampling in a separate aggregate. Never choose between possible owners by matching the command output.

All fields are whitespace-separated unsigned decimal integers. The six leading values are 3, operation, DMA GPU base, write offset in bytes, initial available bytes and initial multipass progress. Then supply these operands in order.

| Operation | Input fields |
|---|---|
| 11 | Level, start index, entry count, resolved table base before indexing, observed flag bits 3/2/0 in their original positions, valid-first-entry indicator (0 or 1) |
| 12 | Tracking GPU base, prior counter, translated process root, aperture, first VA, end VA |
| 9 | Destination VA, requested bytes, allocation byte offset, zero pattern, element width, selector, primary extent, progress extent |

Finish with the observed method GPU address, number of staged bytes, consumed bytes including any page-end pad, unsigned status, final progress and exact method DWORDs. A failed operation without an emitted command cannot be checked here. Track it separately at the observer.

The ordinary, single-member copy profile uses levels 0–2 and no auxiliary pass. Exclude repeated leaves with a valid first entry, ambiguous addressing modes, unverified segment bases and unknown adapter displacement. The staging model only predicts the method, length and progress. It never imports source PTEs. For flushes, the channel and target process have distinct owners. Read the tracking header and initial counter independently, account for all producers, and obtain the root from the process descriptor through the observed translation. A root recovered from a method is ineligible. For fills the generation must remain valid through metadata sampling. Report conditional samples in a separate stream when this lifetime cannot be proved.

The nested inputs report counts separately supplied operations, predicted partial returns, method-word masks and response differences. Each response row counts mismatches in method address, staged length, consumed length, status and final progress. The order of operations follows the method report. An operand substitution can therefore fail even when the entire instruction is structurally valid.

### Primary queue projection and paired synchronization

A type 1 table can contain consumed service entries interspersed with GP descriptors. Verify their full operation 8 encoding, state 8 and consecutive allocation indices 0 through at most 6 before selecting GP addresses. Count these entries in `consumed_markers`. A private prefix may recur in multiple submissions, so this count measures observations, including repeats. Reject pending markers, unresolved service operations and malformed indices. The consumed state alone cannot identify the original action or establish completion on another queue.

For a primary paired method use a type 4 row. Supply the following fields as whitespace-separated unsigned decimal integers.

| Source | Fields in order |
|---|---|
| Format | 4 |
| Channel | Tracking GPU base, tracking rows, counter before the command |
| Adapter | Generation, capability 66 as 0 or 1 |
| Scheduler | Channel-visible semaphore base, mapped capacity in DWORDs, extended descriptor base in DWORDs, row count, stride in bytes, engine count, engine index |
| Private record | Bank (0 for registration, 1 for release), sequence |
| Observed DMA | All method DWORDs in order |

Use an independent operation or retained resource record for the bank and a stable private record for the sequence. Reject ambiguous ownership. Never infer either from a target address or value inside the method under test. Include every producer of the tracking counter in order, including methods in prior submitted slices. Bound the interval with two independent counter samples. A mapping or generation change invalidates the affected sample.

The fifth packet, differing-word and position-mask columns cover these methods. The four input replay columns are unchanged. This checks encoding against supplied metadata and cannot prove allocation selection, service token creation, publication on the other queue or GPU completion.

### Compare the service queue

Use type 5 for one paired response on a separately owned service queue. Independently associate it with the request by queue order, bank counters, stable private record, and submission identity. Keep the object binding, tokens and queue aliases in the pipe only. Require a bracketed, enabled, initially idle channel with sufficient ring credits and no pending payload. Observe the complete response, including every split around the end of the buffer.

| Source | Fields in wire order |
|---|---|
| Format | 5 |
| Semaphore mapping | Service GPU alias, mapped DWORD capacity, descriptor base in DWORDs, row count, byte stride, engine count, engine index |
| Request | Bank (0 or 1), sequence, capability 66 (0 or 1), adapter +3B6C bit 5 (0 or 1), selected object handle, first token, second token |
| Service controller | Flags, tracking GPU base, row count, initial tracking counter, payload GPU base, usable DWORDs, initial cursor and cached reservation in DWORDs, GP capacity, next GP slot |
| Receipt | GP count, all GP entries in order, payload word count, exact DWORDs in execution order |

Use zero for absent tokens. Require stable linkage, addresses, payload, final PUT and token advance before admitting a receipt. The submitter and service channel may use different aliases for the same allocation. A match covers the supplied command words and GP boundaries. The report cannot establish RM token creation, binding validity, actual doorbell activity, or device execution. Check those separately and report coverage gaps. As for the other method rows, include the corresponding type 1 scheduling observations. Bound observations to the available producer history and reject ambiguous wraps.

## Compare the miniport worker

The [miniport test](../tests/miniport/primary.rs) sends the request from a version 1 observation to the deferred WDDM worker. It uses the production volatile queue writer on isolated test storage. The standalone example above checks the core model separately. The worker test uses the same row format **with the Windows fence appended as one last decimal field**. Obtain it independently from the retained record at +30h. The request ticket comes from +2Ch.

Run the offline fixtures with the following command.

```text
cargo test --manifest-path tests/miniport/Cargo.toml --locked --release -- contracts::primary
```

For a live comparison build the same test with `--no-run`. Set `NVWIN_PRIMARY_STREAM=1` for the test process only and pipe verified rows to its callbacks executable with `--exact dxgk::contracts::primary::primary_stream --nocapture`. Require a successful exit and one nonempty WORKER report. Malformed, truncated, unsupported or empty input fails the test. Keep excluded counts upstream. Output contains aggregate counts and first relative mismatching indices. Never persist raw rows.

Admit independently verified pre-completion snapshots of the 621.01 single-member preferred paging engine. Require EDh controller flags, four tracking rows, sentinel GET, 16,384 queue entries, 10,176 usable PB DWORDs, 96 reserved entries, 64 KiB semaphore table, valid aliases and token availability. Use a verified starting slot and the saved pre-reservation PB cursor. The replay begins after adapter admission with no older work, an empty credit cache and no GPU. The observed words and slots are used only for comparison. It checks the staged commands, final PUT, kick destination value and absence of early retirement. It cannot prove startup, elapsed time, intermediate MMIO timing, cross-group dependencies, GPU completion or the cause of a TDR.

## Physical heap occupancy and INFO

Run `cargo run --locked --release -p nv-win-core --example compare_heap` from the repository root. The comparator reads normalized rows from standard input. It never opens a device. Run `cargo test --locked -p nv-win-core --example compare_heap` to exercise malformed rows, fragmented occupancy and a mutation in every compared field.

Use this only for a single ordinary GB202 region starting at zero, with 64 KiB pages, no mirrored or alternate accounting, no reservation adjustment and a zero extra getter. Verify the adapter, provider identities and heap geometry separately. Sample the occupancy independently of the expected lookup results. Do not infer occupancy from free bytes or the INFO offset. Reject changing captures, mixed owners and unsupported modes upstream.

Each line contains unsigned decimal fields separated by spaces. The row begins with the region page count (1–524,288), then up to 256 sorted, disjoint occupied intervals, each given by its first page and exclusive end page. In a private test environment reduce the union of the first two planes to these intervals in memory. Omit locations that cannot be shared and skip their entire sample. Never include physical addresses, object handles, bitmaps or allocation contents. The **last 29 numbers** are independent observations, ordered as follows.

| Difference index | Expected value |
|---|---|
| 0–11 | Twelve shared counters in order at allocator offsets 260h through 2B8h |
| 12–17 | Framebuffer selectors 16h, 09h, 10h, 11h, 12h and 13h in KiB before INFO |
| 18–22 | Operation 5 outputs at 18h, 20h, 30h, 38h and 40h in bytes |
| 23–28 | Same six selectors after INFO |

The replay applies the intervals to a fresh CPU allocator, reads its counters, executes the operation 5 marshaler with a synthetic Subdevice, samples again, retires its reservations and checks the final balance. It reports rows, field counts and relative mismatches. Empty input, malformed input and differences fail the run. Each invocation accepts up to 256 lines of at most 16 KiB each.

A match establishes consistency of those counters and replies for that occupancy. It cannot prove allocation order, state bits outside the union, locking, hardware completion, allocator selection at boot or ownership of live VRAM.
