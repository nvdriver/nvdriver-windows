# Hardware queues in 621.47 `nvlddmkm.sys` (issue #153)

Static analysis only. Binary: `nvlddmkm.sys` of 621.47 (DriverVer
32.0.16.2147), SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`.
Addresses are image addresses with base `0x140000000`.

READ: seen in the disassembly or decompilation. INFERRED: a conclusion that
the code does not state. Nothing here was observed running.

## Create and destroy (READ)

| Step | Address |
|---|---|
| `DxgkDdiCreateHwQueue` | `14189a5c0` → `141916490` → `141916500` |
| Queue constructor: one channel per queue, stored at queue+0x40 | `140e37670` → `141919ce0` → `1418e7200(device, devobj, node@ctx+0x80, engine)` |
| `DxgkDdiDestroyHwQueue` | `14189ab60` → `140e36db0` → `141917650` |

- `141916490` requires bit 54 of the caps word at +0x1c0.
- The queue takes a mutex at hwContext+0x340, a bit in the bitmap at
  hwContext+0x318 (queue+0xdc0 = index + 1) and is linked into the list at
  hwContext+0x300.
- `141919ce0` copies hwContext+0x2c8 to channel+0x234 and, unless the alternate
  graphics path at ctx+0x378 applies, goes through `1418e6e70`. queue+0xe28
  bit 2 marks a user-owned GP ring (`140e710b0`).
- `140e37670` pushes `SET_OBJECT` (`0x20018000`, class) on the new channel when
  ctx+0x8c is zero, then `140e371c0`.
- Destroy stops the channel (`140e37950`, else `1418e7840(channel, 0)`),
  releases it (`141918810`, `140e38a60`) and clears the bitmap bit.

`2080_1211h` is issued by `140e74250` for node roles 1, 16h, 17h, 18h, 24h
with a 0x70-byte parameter block: +0 = 1, +4 = channel+0xb4, +8 = channel+0x124
(else +0x120), +0x5c = mode + 1. Callers include `1419238e0` (context
construction) and `1419900c0`.

## Submit (READ)

`DxgkDdiSubmitCommandToHwQueue`: `140e09d00` → `140e61790` → `140e38be0`.

- `140e61790` rejects null private data, queue, DMA address or size. Errors are
  returned as `c000000d`. A per-lane spinlock at adapter+0x58+8·index is held.
- Private data (`140e63580`): u32 `0x4e564441`, u16 at +6 = 1, +8 = 0, u32 at
  +0xc ≥ 0x10 (offset of an inline GP array; 0x10 means no extended fields),
  +0x14 GP count, +0x178 flags. Bit 2 of the byte at +0x178 selects a GP ring
  filled by the user-mode driver (record flag 0x2000); bit 3 sets record flag 8.
  An inline GP array must satisfy `count * 8 <= private_size - 0x180`.
- `140e38be0`, without a user-filled ring: the DMA buffer range is pushed as GP
  entries (`140e55ee0`, split at `0xfffffc` bytes; `140e55fb0` writes the
  entry), then `SFENCE`, `GP_PUT` at USERD+0x8c and, if the channel's state flag
  0x20 is set, the doorbell token.
- Record flag 8 adds `140e39cb0` → `140e308d0` (not read).
- `140e37b30` writes start/end records with semaphore methods into a per-queue
  buffer at queue+0xdd0, only when that buffer exists. INFERRED: a progress log,
  not the OS progress fence.

## Progress fence

- READ (`141999000`/`141998e50` → `14188dc40` → `1418b05c0` → `1419511f0`,
  `DxgkDdiGetNodeMetadata`): of the flags word at +0x44 only bit 0,
  `ContextSchedulingSupported`, is written; `MaxInFlightHwQueueBuffers` (+0x46)
  comes from adapter+0x3060/+0x3064 (`140e4e280`).
- [WDK submit contract](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgkarg_submitcommandtohwqueue):
  with `RingBufferFenceRelease` clear, the user-mode driver includes the
  progress-fence write as the last instruction for a user submission. For
  kernel submissions the KMD encodes the release through
  `DxgkDdiSignalMonitoredFence`. With the cap set, the KMD/GPU determines how
  to release the fence after the DMA buffer is no longer in use.
- READ: the inspected `0x140e38be0` path does not show a direct CPU store of
  `HwQueueProgressFenceId` through the progress-fence CPU VA. The node
  metadata read and this path do not establish fence ownership across all
  submit branches. The separate [kernel release encoder (#409)](https://github.com/nvdriver/nvdriver-windows/blob/457439be3eb35ebf3b63828f25f7fbab86b97cea/analysis/closed-driver-621/wddm-hw-present.md#signalmonitoredfence-a)
  documents paging, GDI rendering and Present blits.

## Present and kernel submissions

- READ: `DxgkDdiPresentToHwQueue` is `0x14189ae30` (slot `+0x488`).
  It dispatches through the queue's context slot `+0xe8`; that slot resolves
  to `0x141918650` for the table traced in
  [#409], with the conditional 2D copy path traced in [#428].
  `0x14189b440` is `DxgkDdiResetHwEngine` (slot `+0x3a0`); the
  adapter `+0x378` / engine `+0x48` dispatch belongs to reset ([#384]).
- READ `140e61790`: with `Flags & 3` (Paging, Present) clear, the private data
  is parsed as user-mode data (`140e63580`); otherwise it is used directly as
  the driver's record, whose type at +0 must be below 6.

## Open

- Queue preemption and recovery: when late DMA stops, which progress values
  are lost, and when a fence page can be reused after a failed release ([#384]).
- Minimum interface and adapter-start prerequisites for hardware queues and
  HAGS (#152); scheduling requirements for node roles 16h/18h (#175).

[#384]: https://github.com/nvdriver/nvdriver-windows/blob/9453aa616739a45ca302329b60822b6d89722639/analysis/closed-driver-621/wddm-hw-reset.md
[#409]: https://github.com/nvdriver/nvdriver-windows/blob/457439be3eb35ebf3b63828f25f7fbab86b97cea/analysis/closed-driver-621/wddm-hw-present.md#present-dispatch-a
[#428]: https://github.com/nvdriver/nvdriver-windows/blob/cdc0fdf8857a95d865b92edf27981b07488f22f4/analysis/closed-driver-621/wddm-hw-present.md#conditional-2d-copy-selection-a
