# Hardware engine reset in 621.47 (#153)

Static REA of x64 `nvlddmkm.sys`, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`.
Addresses use image base `0x140000000`. No runtime capture.

## Dispatch [A]

The [callback inventory](wddm-callback-inventory.csv) places
`DxgkDdiResetHwEngine` at initialization offset `+0x3a0`. The resolved
wrapper `0x14189b440` gets an object through adapter slot `+0x378` and
calls its slot `+0x48` (`0x14189b498`, `0x14189b561`).
Constructor `0x1419b56d0` installs table `0x140ec5e10`. Its `+0x48`
entry at `0x140ec5e58` points to `0x140e7cbe0`; the adjacent `+0x40`
entry points to the ordinary engine reset `0x140e7c0d0`. Which object
the adapter returns on a particular GPU remains unverified.

## Channel reset before invalidation [A/D]

1. `0x140e7cbe0` calls `0x140e7d650` at `0x140e7d0b1`, `0x140e7d211`
   and `0x140e7d412`. Unless channel `+0x360` bit 15 is already set,
   the helper calls `0x140e7b900` at `0x140e7d72a`. A negative status
   branches out at `0x140e7d733` before invalidation.
2. `0x140e78030` starts with the selected channel. For a nonzero
   `+0x124` and a parent at `+0x20`, it searches under the parent lock
   for peers matching both `+0x124` and `+0xb4`. `0x140e80340` ignores
   duplicate pointers and rejects a 33rd distinct entry. Collection
   failure propagates `0xc0000001`; a missing `+0x8d8` on any collected
   member yields `0xc00000bb` on the reset path.
3. `0x140e7bdbe` calls `0x1418d2bc0`, which submits `0x906f0102`
   (`NV906F_CTRL_CMD_RESET_CHANNEL`) with a 16-byte payload via
   `0x140e59e00`. The wrapper rejects a zero engine ID and converts the
   returned RM status to a Boolean (`0x1418d2c7a`). The caller tests
   that Boolean at `0x140e7be37`. On failure it releases the node lock,
   delays 5 ms (`-0xc350` in 100 ns units), reacquires the lock and
   increments the attempt count. The comparison with four follows the
   delay (`0x140e7bfcd`), including on the last failure. There is no
   busy-only status test at this call site. Success clears bits 4 and 12
   and sets bit 15 at `+0x360` on each collected member.
4. `0x140e7d650` follows channel `+0x8c8` then `+0x38` to the context.
   With context `+0x2c0` bit 3 clear, it passes the adapter handle,
   context handle from `+0x98` and zero flags to interface slot `+0x148`
   (`0x140e7d80d`). It sets bit 3 **after** the call (`0x140e7d825`).
   A separate path in `0x140e7cbe0` sets the bit **before** its call
   (`0x140e7d4c4`, `0x140e7d59f`). Neither site branches on the returned
   callback status before updating or using that state.

WDK `10.0.28000.0`: `dispmprt.h:2180–2250` places
`DxgkCbInvalidateHwContext` at `DXGKRNL_INTERFACE+0x148` on x64.
`d3dkmddi.h:8428–8446` specifies the argument block, `PASSIVE_LEVEL`
and an `NTSTATUS` return value.

## Limits

The channel set above is selected by two fields. Equivalence to every
queue sharing a WDDM context has not been established. These reads do
not establish when late DMA stops, which progress values are lost, or
when a failed release permits reuse of a fence page. Keep those lifetime
questions separate from the ordering of the invalidation callback.
