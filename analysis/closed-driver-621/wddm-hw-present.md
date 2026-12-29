# Hardware queue Present and fence packets in 621.47 (#153)

Target: x64 `nvlddmkm.sys`, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`,
image base `0x140000000`. See the [callback inventory](wddm-callback-inventory.csv)
and WDK 10.0.28000.0 `shared/d3dkmddi.h:242–285,5724–5745`.

## Present dispatch [A]

`DxgkDdiPresentToHwQueue` (slot `+0x488`, `0x14189ae30`) checks the queue
and its context at `queue+0x38` before dispatch. At `0x14189af22–0x14189af35`
it passes the context, `DXGKARG_PRESENT` and queue to context slot `+0xe8`.
Constructor `0x141915a80` installs table `0x140ec3160` at `0x141915ac9`.
For that table the slot points to `0x141918650`; ordinary Present (`+0xe0`)
points to `0x141917a00`. A derived table can change dispatch.

The queue method reads `PrivateDriverDataSize` (`+0x98`) and
`pPrivateDriverData` (`+0xa0`). Zero size or a null pointer skips the header
check. Otherwise the size must be `0x1c` or `0xc7`. Both require dword
`0x4e564441` at `+0`, word `1` at `+6`, the supplied size at `+8` and a
nonzero dword at `+0xc`. Rejection returns `0xc000001d`. The fourth argument
to `0x141917af0` is zero on the short and absent paths (`0x1419186a0`),
or the payload at header `+0x10` on the long path (`0x1419186dd`).

## DMA private record and continuation [A]

`0x141917d49–0x141917e55` checks `pDmaBufferPrivateData` (`+0x10`) and
the low 12 bits of `pDmaBuffer`. With a record and a page-aligned cursor,
it clears `0x590` bytes and writes these fields, among others:

| Record offset | Source |
| --- | --- |
| `+0`, `+0x2c` | Dwords `2` and `3` respectively |
| `+8`, `+0x30`, `+0x38` | Present arguments `+0`, `+0x20`, `+0x88` |
| `+0x228` | Dword at context `+0x6c` |
| `+0x350`, `+0x358` | Results of virtual calls through slots `+0x110`, `+0x118` on the object stored at record `+0x148` |

On that fresh-record path, `0x141917af0` also checks the dword at
payload `+0xaf` (long private input `+0xbf`). When nonzero it sets
bit `0x2000` at record `+0x388` and copies the next dword (private
input `+0xc3`) to record `+0x3a8`. Both input fields are unaligned.
`0x140e38be0` uses the latter record field as the put index. The
short and absent inputs supply no such pair.

At `0x141918538` the method calls `0x1419cc120` on the object at
context `+0x50`, passing `&MultipassOffset` (`+0x34`) in R9. Dispatch
inside that helper includes `0x1419d3230`, `0x1419c50b0` and `0x1419cad80`
at `0x1419ccd99`, `0x1419ccda3` and `0x1419ccdc9`. A zero result leads to
another call through object slot `+0x18` at `0x14191855c`. For the table
`0x140ec0c80` installed by `0x1419cc090`, that slot jumps via `0x1419d8150`
to `0x1419cd320`, which stores `0x04000000` through R9 and returns zero.
The branch below can reach that table's 2D copy method through two slots.

On the cursor update path (`0x1419185e0–0x141918611`), the method advances
`pDmaBuffer`, subtracts the byte delta from `DmaSize`, adds it to record
`+4` when present, and publishes `pPatchLocationListOut` (`+0x28`).

## Conditional 2D copy selection [A]

In `0x1419cc120`, R15 holds the encoder and R12 points to an internal
request built by `0x1419117d0` at `0x141918013`. The offsets below refer
to that request and the dispatcher's stack frame. Applying them directly
to `DXGKARG_PRESENT` would read different fields.

At `0x1419ccd57`, a clear DIL branches to `0x1419ccdd3`, bypassing the
three direct calls above. The subsequent checks include a possible
dispatch through `+0x58` (`0x1419ccf38`). **Only if execution reaches
`0x1419ccf45`**, the following tests apply in order:

1. A nonzero dword at either `rsp+0x58` or `rsp+0x64` selects `+0x40`
   at `0x1419cd08c`. The first includes a width or height difference
   between the rectangles at request `+0x44` and `+0x54`
   (`0x1419cc572–0x1419cc5b5`).
2. With both `rsp+0x38` and `rsp+0x68` nonzero, select `+0x38` at
   `0x1419ccf82` if any of these holds: request byte `+0x28` has mask
   `4` set, dword `rsp+0x6c` is nonzero, or dword `rbp+0x80` is 1 or 2.
3. Otherwise `0x1419ccf8e` continues testing. Later paths can still
   select `+0x40` (`0x1419cd04c`) or `+0x30` (`0x1419cd086`).

On `0x140ec0c80`, **both `+0x38` and `+0x40` resolve to `0x1419d5a10`**.
That wrapper forwards the four register arguments through `+0xa0` to
`0x1419d8570`. At `0x1419cd0a6` these are the encoder, internal request,
address of the record at `rbp-0x50` and the writer from `[rsp+0x50]+0x10`.
Slot `+0x30` instead points to `0x1419d8fe0`. Allocation properties, earlier
branches and the actual encoder table still determine which path runs.

## MultipassOffset [A]

The dispatcher stores the caller's pointer at `rsp+0x40` and record
`+0x10` (`0x1419cc17b`, `0x1419cc1c0`). The 2D method reads the low
17 bits as the rectangle index (`0x1419d8bec`). On a short rectangle
batch it replaces just those bits and returns `0xc01e0001`
(`0x1419d8e5c–0x1419d8e82`). The earlier capacity failure at
`0x1419d8689` leaves the index alone.

| Field | Dispatcher behavior |
| --- | --- |
| Bits 0–16 | Cleared after a successful inner pass at `0x1419cd0cf–0x1419cd0db`. |
| Bit 17 | With byte `rsp+0x31` set, an existing bit skips to `0x1419cd132`. Set before `0x1419cd640`, cleared on outer advance at `0x1419cd1e5`. |
| Bit 25 | Outer index loaded at `0x1419cc4d7–0x1419cc51a`; saved on insufficient space at `0x1419cd26c`, cleared on success at `0x1419cd25d`. |
| Bit 28 | Inner index consumed and cleared at `0x1419cc7aa–0x1419cc7b9`; saved on insufficient space at `0x1419cd0f3`. |

After both loops succeed, the caller's `+0x18` method replaces the
entire offset with `0x04000000`. A partial batch skips that call
(`0x141918540–0x141918542`). Finishing the rectangles alone therefore
does not authorize publishing the final offset or completing a GPU fence.

## Dispatch and retry probes [E]

Unicorn 2.1.4, same image and table as above. Start at `0x1419ccf45`
with RSI = R12 + `0x28`. Cross the five stack dwords above (0/1),
request byte `+0x28` (0/4) and `rbp+0x80` (0 through 4). Of 320 cases,
240 took `+0x40` directly, 17 took `+0x38`, and 63 reached the next
test at `0x1419ccf8e`. For both direct branches check the registers at
`0x1419cd0a6` and the resolved target at `0x1419d5a1e`.

Separately, start at `0x1419cd0b5` on the last iteration with the optional
bit-17 path disabled. Cross each index (0/1), low field (0, 1, 2, `0x1ffff`),
upper bits (zero, all set, `0x84280000`) and status (0/`0xc01e0001`).
All 96 cases matched the field updates through `0x1419cd290`; the 48
successes also matched the separate `+0x18` call. These are isolated
branch inputs. They establish neither runtime frequencies nor which
inputs a particular GPU or application supplies.

## SignalMonitoredFence [A]

Slot `+0x480` calls `0x14191ad50` at `0x14189cad1`. Type 0 takes the
paging path. Types 1 (RenderGdi) and 2 (PresentBlt) share the release
encoder. Other types return `0xc000000d`. A fresh page-aligned signal
with a private record initializes `0x590` bytes with type **5** before
checking space. A signal appended within the page preserves the preceding
header. The capacity check requires more than ten whole dwords; failure
returns `0xc01e0001` (`0x14191af6a`). The encoder reads the queue mode
at `+0xe24`; `0x140e44b7d` derives wide release support from bit 26 of
the second capability qword. A release ending on a 4 KiB boundary gets
two zero dwords before the used count and cursor updates.

## Offline packet comparison [E]

Unicorn 2.1.4 emulation of `0x140e44c50` through its return matched
[`monitored_fence::encode`](../../src/nvidia/src/scheduler/monitored_fence.rs)
on 56 vectors, including cursor advancement and untouched surrounding words.
To reproduce, use the Windows x64 calling convention: RCX points to a zeroed
writer with a writable output cursor at `+0x238` (page offset `0x100`) and
the width bit at `+0x240`. Cross EDX modes 1–4 with R8 addresses `0x10000`
and `0x123456789ab0` and R9 values `0`, `0x76543210`, `0xffffffff` for
both widths, adding `0x123456789abcdef0` for wide releases only.

This comparison covers the inner encoder. Page padding, header initialization,
and callback dispatch above are static findings. No GPU execution, completion
ordering, or safe reuse after reset was established.
