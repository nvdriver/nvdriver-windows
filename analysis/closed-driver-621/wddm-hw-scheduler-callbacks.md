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
log buffer expects the driver to write entries afterwards. The writer of the
log entries and the engine flag bits remain unread.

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
