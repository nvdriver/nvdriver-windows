# The other scheduler callbacks in 621.47 (#153)

Static REA of x64 `nvlddmkm.sys`, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`,
image base `0x140000000`. READ: seen in the decompilation. INFERRED: a
conclusion the code does not state. Nothing here was observed running.
Suspend and resume are in [wddm-hw-suspend.md](wddm-hw-suspend.md).

## Which scheduler gets them (READ)

`140e1e010(adapter, i)`, `i` 0 or 1, is true when the dword at
`adapter+0xcfb8+4*i` is nonzero and the dword at `adapter+0xcfd4+4*i` has a
bit in `0xfff`. `1418b9a20` and `1418b9bc0` fill the masks; `1418b9bc0` reads
the registry values `HwSchedNodeSupport` and `HwSchedNodeLogSupport`,
`1418b87b0` reads `HwContextSchedulerType`. Two objects, reached through the
adapter's vtable slot `+0x188` at `+0xe3c8` and `+0xe3d0`, receive the calls
below. Which of them belongs to which scheduling mode is not read.

## `DxgkDdiSetupPriorityBands` (`140e09bd0`, READ)

- Returns 0 without work when `140e1e010` is false for both `i`.
- With `i` = 0 true, `140e3ed60` copies three blocks of 0x20 bytes and one
  dword (0x64 bytes of arguments) into the object at `+0xe3c8` and calls its
  slot `+0x88`.
- A non-null object at `+0xe3d0` gets the arguments through slot `+0x30`.
- Returns 0.

## `DxgkDdiNotifyFocusPresent` (`140e09430`, READ)

- Always returns 0, also for an adapter pointer it rejects.
- It calls slot `+0x50` of the two objects only when the byte at
  `adapter+0xf0c` is zero, the byte at `+0x476c` is not, and the matching
  `140e1e010` is true. Otherwise it only logs.

## `DxgkDdiSetContextSchedulingProperties` (`14189bf00`, READ)

- A null context (first qword of the arguments) returns 0.
- Takes the context mutex at `+0x340`. Bit 6 of the dword at `+0x2c0` returns
  0 at once.
- Looks up the engine flags of the node at `context+0x80` (adapter slot
  `+0x278`). With (bit 19 of `+4`, or bit 25 of `+4`) and bit 28 of `+8`
  clear, it passes the argument fields `+8`, `+0xc`, `+0x10`, `+0x18`, `+0x20`
  and `+0x28` and the constant 0x10 to slot `+0x40` of the object at
  `context+0x560` and returns its status. Otherwise it returns 0.

## `DxgkDdiSetSchedulingLogBuffer` (`14189c790` → `1418c0780`, READ)

Arguments: node at `+0`, engine `+4`, entry count `+8`, two pointers at
`+0x10` and `+0x18`, one dword at `+0x20` (INFERRED from the WDK layout: CPU
and GPU address of the buffer and the interrupt threshold).

| Condition | Result |
| --- | --- |
| Rejected adapter or null arguments | `0xc000000d` |
| No object from adapter slot `+0x188` | `0xc00000bb` |
| Bit 54 of the caps qword clear, or the node has neither engine flag bit 19 nor 25 | `0xc000000d` |
| Count nonzero and threshold ≥ count, a null pointer, or the qword at buffer `+8` differs from the count | `0xc000000d` |
| Engine bit 25 set and bit 28 clear | object `+0xe3d0` slot `+0x90`; `0xc0000001` without the object |
| Otherwise, engine found (`140e78410`) | `14191de70` |
| Otherwise, engine not found | `0xc0000001` with bit 19 set and bit 28 clear, else 0 |

`14191de70` takes the engine mutex at `+0x388` and stores the threshold at
`+0x3d0` and the two pointers at `+0x3c0` and `+0x3c8`. A count of 0 stores
what it is given (stock only traces nonzero values there).

## For an implementation

None of these four is a plain success stub in stock. Priority bands, focus
and context properties reach a scheduler object when its mode is on, and the
log buffer expects the driver to write entries afterwards. The paths below
identify two CPU writers; GPU/firmware access and retirement remain unresolved.

## Scheduler objects: initial dispatch mapping [A]

`1419b5ae0` constructs the two objects on the object returned by adapter slot
`+0x188`. Its field `+0xe3c8` comes from `14191e7d0`: allocation size `0x998`,
constructor `14191e8c0`, vtable `0x140ec3508`. Its field `+0xe3d0` comes from
`14191e850`: allocation size `0xaf0`, constructor `141920990`, vtable
`0x140ec3838`. Creation is gated by capability and scheduler predicates; a
null allocation is possible. This is static mapping, not proof either object
is used in the measured mode-0 workload.

The vtable targets establish these additional effects:

| Object and slot | Target | Observed effect |
| --- | --- | --- |
| `+0xe3c8`, `+0x50` | `140e3ecc0` | Reads the performance counter; when elapsed time exceeds 7999 in the helper's units, updates a 64-entry timing ring and returns true. |
| `+0xe3c8`, `+0x88` | `140e3f240` | Iterates node/engine objects, takes each object's queued spinlock, sets bit `0x80` at `+0x1dc`, stores three band fields at `+0x418..+0x428`, and invokes its slot `+0x90`. |
| `+0xe3d0`, `+0x50` | `140e3f930` | Reads the performance counter and, when a per-object threshold is met, updates a timing ring and may write a dword through the pointer at `+0x988`. |
| `+0xe3d0`, `+0x30` | `140e402a0` | Iterates engine records and builds scheduler messages for engine flag bit 25; the full configuration and dispatch remain unread. |
| `+0xe3d0`, `+0x90` | `141922490` | Looks up the node/engine record, calls `141920970` with log buffer pointers, count and threshold, and may send a type-5 scheduler message. A missing record returns `0xc000009a`. |

`141920970` copies the three qwords of its argument into the selected
node/engine record at `+0x30`, `+0x38` and `+0x40`. No lock or wait appears
in that helper itself. The caller's type-5 message and the lifetime of those
pointers still require analysis.

`141922490` sends the type-5 message through `140e3fb40`. That helper passes
control `0xcbcb0101` to `140e59ff0`, which builds a request and calls
`140e5a820`. A failed transport returns `0xc00000bb`; for a type-5 response,
a zero response status produces `0xc0000001`. The eventual recipient and its
ordering with respect to buffer writes remain unread.

These are only entry points and effects. The message recipient, log-buffer
writer and synchronization needed before unmapping the old buffer remain
unresolved; these notes do not justify registering a callback or enabling
hardware queues.

## CPU log writer and lock [A]

`14191d940` writes to the CPU buffer at engine `+0x3c0`. Its first dword
is the next index, the second is a wrapping counter, and the qword at `+8`
is the entry count. Entry `index` starts at buffer `+0x20 + index*0x20`.
In this order the function writes zero at entry `+8` (dword), its fourth
argument at `+0x10` (qword), its second at `+0x18` (dword), and its third
at `+0` (qword); the other bytes are not written. It increments the index,
increments the wrapping counter and sets the index to zero when the new
index reaches the count, then stores the index. If the new index equals
engine `+0x3d0`, it calls `140e1b550` with `140e3ea10` and node/engine
values. Afterwards it stores the third argument at engine `+0x688` and the
sign-extended second argument at `+0x680`. A debug-enabled path can break
on a decreasing third argument or repeated second argument.

The decoded direct calls to `14191d940` are in `140e3baf0` and
`14191da80`. The former acquires engine mutex `+0x388` before examining
buffer `+0x3c0` and calling either writer; `14191da80` is itself called
inside that locked path. `14191de70` takes the same mutex when replacing
or clearing the CPU and GPU pointers. This establishes serialization for
these CPU paths, not quiescence of GPU or firmware accesses.

Three Unicorn probes of the original instructions, with the notification
call intercepted, cover ordinary advance, threshold match, and wrap with
counter overflow. The record's two reserved dwords remained unchanged.
`src/nvidia/src/scheduler/hw_log.rs` models the checked ring-write portion
only in tests, using exclusive borrows. It checks final ring state and
threshold equality. A live DDI still needs CPU-writer synchronization,
store ordering, OS notification, last-event updates, and buffer lifetime
across reset or invalidation, including GPU and firmware access.

## Notification and lifetime [A], [E]

On threshold, `140e1b550` invokes interface slot `+0x48` with callback
`140e3ea10`, context `{node: u32, engine: u32, adapter: pointer}`, and
message number zero. `140e3ea10` returns false for a null context.
Otherwise it zeroes 0x50 bytes, sets interrupt type 15, puts node and engine
at `+8` and `+0xc`, and calls `140e4c160`. The latter invokes interface
slot `+0x80` and atomically sets adapter `+0x4aa8`; `140e4bf50` clears
that field and calls slot `+0x88`. These match the WDK's
`DXGK_INTERRUPT_SCHEDULING_LOG_INTERRUPT`, `DxgkCbSynchronizeExecution`,
`DxgkCbNotifyInterrupt` and `DxgkCbNotifyDpc` layouts.

Four Unicorn probes of `140e3ea10`, intercepting the zero-fill and
notification calls, cover three node/engine pairs and a null context.
The miniport's test-only `DxgkArgCbNotifyInterruptData::scheduling_log`
builds the same packet for the non-null cases; it does not call any OS
callback or model the null-context path.

There is a second CPU writer, `140e3c0c0`, which takes a different
spinlock at engine `+0x380`, reads the CPU pointer at `+0x3c0`, and writes
the same ring. Three Unicorn probes of `140e3c210..260` with ordinary,
threshold and overflow-wrap inputs produce the same final bytes and
indices as the first writer. The second writer stores the timestamp first,
not last. The Rust test exercises only the mutex-path model; the three
direct-writer probes establish final bytes, not a Rust model or a
concurrency/store-order proof for the direct path.
The `14191de70` pointer replacement uses mutex `+0x388`, not that spinlock.
Their surrounding synchronization and GPU or firmware writes are not yet
established. In particular, the WDK requires the
previous GPU log to receive no further entries once
`DxgkDdiSetSchedulingLogBuffer` returns; pointer replacement alone is not
proof of that contract. No log-buffer DDI is registered here.

`140e3ef80` distinguishes the two paths by node type. After testing bit 0
of node `+8`, `140e3f037..07b` tests types 1, 22–24 and 36 (mask
`0x1001c00002`) and signals the worker event if the source pointers and
worker are present. `140e3f097..0c8` directly calls `140e3c0c0` only for
types 11–16 or 29 with engine `+0x410` and `+0x400` nonzero. These sets
are disjoint for a stable node type. This caller does not establish a
race between the writers. The unresolved case is replacement versus a
running writer: `1418c0929` chooses the alternate scheduler when node
`+4` bit 25 is set and `+8` bit 28 is clear. Otherwise it looks up the
engine for `14191de70`. That choice alone does not establish which types
can reach the mutex-only replacement path.

## What protects the old buffer? [A]

* The DDI wrapper `14189c790` validates the adapter and arguments and traces
  the call. Neither it nor `1418c0780` visibly takes a reference on the old
  buffer. `140e78410` checks node bounds and either reads a pointer at
  `+0xdc08 + 8*(8*node + engine)` or calls scheduler slot `+0x58`.
  For vtable `140ec3508`, that slot is `1400a8a10`, another bounds check
  and plain pointer load at scheduler `+0x198 + 8*(8*node + engine)`.
* Worker `14191ece0` clears event `+0x68`, resolves adapter slot `+0x290`
  with argument 1 and looks up the engine twice (`14191ef76`, `14191efc5`).
  The first result gates the second lookup. `14191efcd` passes the second
  result to `140e3baf0`. The buffer is read under the same mutex used by
  the setter. The event carries no saved log address.
* Scheduler slot `+0x78` (`140e3ef80`) also uses `+0x58`. Its direct
  writer tries `KeTryToAcquireSpinLockAtDpcLevel` at `140e3c0f6`; failure
  skips the write. Success snapshots `+0x3c0` into R14 at `140e3c109`.
  Threshold equality leads to the same synchronized notification
  (`140e3c29e`, callback `140e3ea10`, message 0) before spinlock release
  at `140e3c36a`. The notification context contains ordinals and adapter,
  no buffer pointer. Synchronizing that callback does not cover the
  earlier pointer load or ring stores.
* Engine teardown `140e3de90` calls `14191e4d0` before freeing `+0x438`.
  It attempts `cmpxchg(+0x440, -1, 0)` and delays 5 ms while the observed
  value is 1. This wait is absent from `14191de70`. Later `14191dd60`
  clears **source** fields `+0x3e0/+0x3e8` under the mutex for eligible
  worker nodes. `14191dc40` handles source mappings and handles, and
  `140e40980` operates on the list at `+0x3f8`. None of these operations
  proves retirement of the OS ring at `+0x3c0`.

The missing proof is exclusion between the direct writer's snapshot and
release and the return of a replacement DDI, or a topology guarantee
that excludes this combination. The alternate scheduler also still needs
proof that its type-5 response retires prior writes. No concurrent access
or use-after-free was observed.

## Setter probes [E]

224 Unicorn cases at `1418c0780` crossed the four combinations of bits
19/25, bit 28, engine presence and alternate object presence with seven
argument sets (including zero count, threshold equality, null addresses
and a high-dword count mismatch). Adapter and lookup calls were modeled;
execution stopped at dispatch or the return epilogue. All matched the
table above. Four separate `14191de70` runs (install, replace, clear,
zero count with nonzero fields) recorded exactly: wait on `+0x388`,
write threshold, CPU address, GPU address, release `+0x388`. The last
case hit three diagnostics and still stored all fields. Wait and release
were intercepted; these tests establish ordering within one call only.
The test-only `hw_log::valid_buffer` checks the seven buffer inputs.
It does not model the full setter status sequence, adapter selection,
or publication.

## Outer caller and forced interleaving [A, E]

`140e4bc40` increments its input's `+0x498c` on entry and decrements it
on exit. It handles pending `+0x4aa8` via `140e4bf50` before the engine
scan. The list spinlock at `+0x6eb8` is released at `140e4bdaf`, before
scheduler slots `+0x68` and `+0x78` at `140e4bded` and `140e4be01`.
Neither the setter nor its wrapper checks that activity counter.

Slot `+0x68` (`140e3eea0`) can call `140e3dae0` to queue work item
`+0x438` under engine lock `+0x128`. Its callback `14191e310` enters
`140e3d170`, which uninitializes the item and clears `+0x440` before
releasing that lock and calling engine slot `+0x50`. This explains the
teardown wait. It does not cover the separate `+0x78` log scan.

Eight Unicorn probes: three caller cases (absent owner, absent scheduler,
both present), the worker mutex address, failed try-lock, null ring, and
two forced overlaps. For the latter, pause after `140e3c109` with index 7
in the old ring. Run `14191de70` on the same engine with a separate stack,
either replacing the ring (new index 9) or clearing it. Restore only CPU
registers and resume at `140e3c110`: `140e3c13d` reads 7 in both cases.
The old mapping stayed valid. OS locks and indirect calls were intercepted.
This shows why the two local locks alone are insufficient; it does not
establish that Windows permits this interleaving.

### Replacement contract (WDK and static REA)

[SetSchedulingLogBuffer](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkddi_setschedulinglogbuffer)
requires synchronous replacement: on return the GPU must have stopped
writing the old log. The page gives no pre-call drain or exclusion guarantee.
[Level zero](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/threading-and-synchronization-zero-level)
is reentrant by default, including ISR and DPC. The published
[level two](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/threading-and-synchronization-second-level)
and [level three](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/threading-and-synchronization-third-level)
idle guarantees have no documented assignment to this setter in those lists.
The lists are examples, so omission alone cannot establish its actual level.

621.47 entry `141999260` loads `[1413e15e8]` and tail-dispatches via
`140e83aa8` without acquiring a lock. Neither this thunk nor the above
caller paths establish OS serialization. Keep registration blocked until
the direct writer has released its old pointer and firmware has completed
the switch before return, including on clear. A queued command alone
cannot establish completion.
