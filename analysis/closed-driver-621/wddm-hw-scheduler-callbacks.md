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
log buffer expects the driver to write entries afterwards. Not read: the two
scheduler objects, the writer of the log entries, and the engine flag bits.
