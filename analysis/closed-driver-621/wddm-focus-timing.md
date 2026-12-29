# NotifyFocusPresent timing (#153)

The [WDK callback](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkddi_notifyfocuspresent)
reports a completed focus present for a logical adapter. See
[scheduler dispatch](wddm-hw-scheduler-callbacks.md) for the 621.47 image
digest and object selection. `140e09430` ignores both slot results.

## Static [A]

Both `+0x50` methods sample `KeQueryPerformanceCounter` separately.
`140e33d30` returns zero for a non-increasing signed counter. Otherwise
it multiplies the difference by 1,000,000 in 64 bits, divides the signed
product by the counter frequency, traces a nonzero high dword and returns
the low dword. The threshold comparison is unsigned and inclusive.

| Method | Minimum (µs) | Last interval | Saved counter | 64 dwords | Cursor |
| --- | --- | --- | --- | --- | --- |
| `140e3ecc0` | 8000 | `+84` | `+88` | `+90` | `+190` |
| `140e3f930` | `+adc` | `+9c8` | `+9d0` | `+9d8` | `+ad8` |

Offsets are hexadecimal. Below threshold the saved counter also stays
unchanged. Accepted samples use the prior cursor modulo 64 and increment
the full dword. Only the second method then copies `+97c` through a
non-null `+988` pointer. It always returns true; the first returns whether
it accepted the sample.

## Offline [E, V]

128 Unicorn cases ran the methods including `140e33d30`, intercepting
the performance counter, diagnostic and security cookie calls. Compared
AL, the full 4096-byte synthetic object and the destination dword.
The Rust test uses the same eight counter/frequency/threshold vectors,
four initial cursors, two methods and two destination states. It checks
the logical state and optional write value. It does not model concurrent
store order, diagnostics or dereference the external pointer.

Adapter dispatch, lifetime and synchronization of the destination remain
outside this model. No DDI registration, VM execution or GPU measurement.
