# REA Analysis: `621.47` Windows RM (`0x0500_xxxx`) & KMD (`0x01000001`) Escape Surface

> **Version scope** — The historical 621.47 labels below are unverified for the 621.01 target. For the 621.01 KMD, see [parity observations 642–643](../../parity.md). The ordinary 050000xx carrier uses the following payloads. Sizes and offsets are hexadecimal bytes, excluding the 30-byte header.
>
> | Suffix | Operation | Size | Status offset |
> |---|---|---|---|
> | 0A, 22 | Allocate memory | 30 | 28 |
> | 0B | Allocate object without parameters | 14 | 10 |
> | 18 | Idle channels | 38 | 30 |
> | 1B, 1C | Map and unmap CPU memory | 30, 20 | 28, 18 |
> | 1D, 1E | Allocate and bind context DMA | 38, 10 | 30, 0C |
> | 20, 21 | Map and unmap GPU memory | 40, 30 | 38, 28 |
>
> Sizes describe the packet layouts. Individual branches differ in how they check length. Live stock comparisons cover selected admission failures. Successful mapping and hardware effects remain open.

Evidence tag: `[A]` Static REA inspection of `621.47` `nvcuda64.dll` and `nvlddmkm.sys` (located externally at `C:\Users\Eric\nvdriver-ref\621.47\Display.Driver\`). No proprietary source or disassembly copied into git.

---

## 1. Shared Envelope & Completion Status Contract (`[A]`)

Both WDDM `D3DKMTEscape` and `\\.\NvAdminDevice` `DeviceIoControl(0x08DE0008)` share the 48-byte (`0x30`) `NvlEscapeHeader`:

| Offset | Type | Value / Meaning |
|---|---|---|
| `+0x00` | `u32` | `0x4E564441` (`"NVDA"`) |
| `+0x04` | `u32` | `0x00010002` (v1.2) |
| `+0x08` | `u32` | Total escape packet size (`>= 0x30`) |
| `+0x0c` | `u32` | `0x4E562A2A` (`"NV**"`) |
| `+0x10` | `u32` | `escape_id` (`0x0100_xxxx` KMD, `0x0200_xxxx` Common, `0x0500_xxxx` RM) |
| `+0x20` | `u32` | `context_id` / GPU selector (preserved across zero-fill at `nvcuda64.dll` `0x180283f74`) |
| `+0x2c` | `i32` | **`escape_result`**: checked by `nvcuda64.dll` (`0x1802857af`, `0x1802858e9`, `0x180285a0f`, `0x180285bb7`, `0x1802862ce`) as `>= 1` (`1` = success) after `D3DKMTEscape` returns `STATUS_SUCCESS`. |

When routed through `\\.\NvAdminDevice` (`DeviceIoControl(0x08DE0008)`), a 12-byte `NvAdminIoctlHeader` (`adapter_id: u32`, `flags: u32`, `escape_size: u32`) precedes `NvlEscapeHeader`.

---

## 2. Verified Escape Opcode Catalog (`[A]`)

| Opcode | Name | Transport | Total Size | Payload Size (`+0x30`) | `nvcuda64.dll` Call Site |
|---|---|---|---|---|---|
| `0x01000001` | `KMD_ADAPTER_INFO` | `D3DKMTEscape` | `0xc0` | `0x90` (144 B) | `0x18041263c` |
| `0x05000003` | `RM_ALLOC_NVOS21` (`NVOS21`) | `NvAdminDevice` | `0x50` | `0x20` (32 B) | `0x1804136e1` |
| `0x0500000b` | `RM_CONFIG_GET` (`NVOS13`) | `NvAdminDevice` | `0x44` | `0x14` (20 B) | `0x1804132f9` |
| `0x0500000c` | `RM_FREE` (`NVOS00`) | `NvAdminDevice` | `0x40` | `0x10` (16 B) | `0x18041348f` |
| `0x05000010` | `RM_VID_HEAP_CONTROL` (`NVOS32`) | `NvAdminDevice` | `0xe8` | `0xb8` (184 B) | `0x180413876` |
| `0x05000016` | `RM_I2C_ACCESS` | `NvAdminDevice` | `0x50` | `0x20` (32 B) | `0x180413c2b` |
| `0x05000018` | `RM_MAP_MEMORY` (`NVOS33`) | `NvAdminDevice` | `0x68` | `0x38` (56 B) | `0x180413dc8` |
| `0x0500001b` | `RM_MAP_MEMORY_DMA` (`NVOS46`) | `NvAdminDevice` | `0x60` | `0x30` (48 B) | `0x180413f56` |
| `0x0500001c` | `RM_UNMAP_MEMORY_DMA` (`NVOS47`) | `NvAdminDevice` | `0x50` | `0x20` (32 B) | `0x1804140ae` |
| `0x0500001d` | `RM_ALLOC_CONTEXT_DMA2` (`NVOS39`) | `NvAdminDevice` | `0x68` | `0x38` (56 B) | `0x180414223` |
| `0x0500001e` | `RM_BIND_CONTEXT_DMA` (`NVOS49`) | `NvAdminDevice` | `0x40` | `0x10` (16 B) | `0x180414355` |
| `0x05000020` | `RM_ALLOC_MEMORY64` (`NVOS02`) | `NvAdminDevice` | `0x70` | `0x40` (64 B) | `0x18041448d` |
| `0x05000021` | `RM_ALLOC_WITH_RIGHTS` (`NVOS64`) | `NvAdminDevice` | `0x60` | `0x30` (48 B) | `0x1804146d9` |
| `0x05000024` | `RM_CONTROL` (`NVOS54`) | `NvAdminDevice` | `0x50` | `0x20` (32 B) | `0x180413abe` |
| `0x05000026` | `RM_DUP_OBJECT` (`NVOS55`) | `NvAdminDevice` | `0x4c` | `0x1c` (28 B) | `0x180414979` |
| `0x0500002a` | `RM_ALLOC_INLINE` (inline params) | `D3DKMTEscape` | `0x48 + N` | `0x18 + N` | `0x18028576d`, `0x18028589d`, `0x1802859cc`, `0x180285b5c`, `0x180285c54` |
| `0x0500002b` | `RM_CONTROL_INLINE` (inline params) | `D3DKMTEscape` | `0x44 + N` | `0x14 + N` | `0x18028623c` |
| `0x0500002c` | `RM_SHARE` (`NVOS57`) | `NvAdminDevice` | `0x48` | `0x18` (24 B) | `0x180414b80` |

---

## 3. Exact Verified Payload Layouts (Relative to `+0x30`)

### `0x0500000b` — `RmConfigGet` (`20` B)
- `+0x00`: `h_client: u32`, `+0x04`: `h_device: u32`, `+0x08`: `index: u32`, `+0x0c`: `value: u32` (out), `+0x10`: `status: u32`.

### `0x05000010` — `RmVidHeapControl` (`184` B = `0xb8` B)
- `+0x00`: `h_root: u32`, `+0x04`: `h_object_parent: u32`, `+0x08`: `function: u32`, `+0x0c`: `h_vaspace: u32`, `+0x10`: `ivc_heap_number: u16` + `_pad0: u16`, `+0x14`: `status: u32`, `+0x18`: `total: u64`, `+0x20`: `free: u64`, `+0x28..+0xb8`: `data: [u8; 144]`.

### `0x05000016` — `RmI2cAccess` (`32` B)
- `+0x00`: `h_client: u32`, `+0x04`: `h_device: u32`, `+0x08`: `param_size: u32` (`0x28`), `+0x0c`: `_pad0: u32`, `+0x10`: `param_struct_ptr: u64`, `+0x18`: `status: u32`, `+0x1c`: `_pad1: u32`.

### `0x05000018` — `RmMapMemory` (`56` B)
- `+0x00`: `h_client: u32`, `+0x04`: `h_device: u32`, `+0x08`: `h_memory: u32`, `+0x0c`: `h_memory_ctx: u32`, `+0x10`: `offset: u64`, `+0x18`: `length: u64`, `+0x20`: `linear_address: u64`, `+0x28`: `flags: u32`, `+0x2c`: `reserved: u32`, `+0x30`: `status: u32`, `+0x34`: `_pad: u32`.

### `0x0500001b` — `RmMapMemoryDma` (`48` B)
- `+0x00`: `h_client: u32`, `+0x04`: `h_device: u32`, `+0x08`: `h_dma: u32`, `+0x0c`: `h_memory: u32`, `+0x10`: `offset: u64`, `+0x18`: `length: u64`, `+0x20`: `dma_offset: u64` (in/out), `+0x28`: `status: u32`, `+0x2c`: `flags: u32`.

### `0x0500001c` — `RmUnmapMemoryDma` (`32` B)
- `+0x00`: `h_client: u32`, `+0x04`: `h_device: u32`, `+0x08`: `h_dma: u32`, `+0x0c`: `h_memory: u32`, `+0x10`: `dma_offset: u64`, `+0x18`: `status: u32`, `+0x1c`: `flags: u32`.

### `0x0500001d` — `RmAllocContextDma2` (`56` B)
- `+0x00`: `h_object_parent: u32`, `+0x04`: `h_sub_device: u32`, `+0x08`: `h_object_new: u32`, `+0x0c`: `h_class: u32`, `+0x10`: `flags: u32`, `+0x14`: `selector: u32`, `+0x18`: `h_memory: u32`, `+0x1c`: `_pad0: u32`, `+0x20`: `offset: u64`, `+0x28`: `limit: u64`, `+0x30`: `status: u32`, `+0x34`: `_pad1: u32`.

### `0x0500001e` — `RmBindContextDma` (`16` B)
- `+0x00`: `h_client: u32`, `+0x04`: `h_channel: u32`, `+0x08`: `h_ctx_dma: u32`, `+0x0c`: `status: u32`.

### `0x05000020` — `RmAllocMemory64` (`64` B)
- `+0x00`: `h_root: u32`, `+0x04`: `h_object_parent: u32`, `+0x08`: `h_object_new: u32`, `+0x0c`: `h_class: u32`, `+0x10`: `flags: u32`, `+0x14`: `_pad0: u32`, `+0x18`: `p_memory: u64`, `+0x20`: `limit: u64`, `+0x28`: `reserved0: u64`, `+0x30`: `reserved1: u64`, `+0x38`: `status: u32`, `+0x3c`: `_pad1: u32`.

### `0x0500002a` — `RmAllocInlineHeader` (`24` B header + inline `params[params_size]`)
- `+0x00`: `h_root: u32`, `+0x04`: `h_parent: u32`, `+0x08`: `h_new: u32`, `+0x0c`: `class: u32`, `+0x10`: `params_size: u32`, `+0x14`: `status: u32`, `+0x18..+0x18+params_size`: inline params (`NV01_ROOT_CLIENT=0x41` writes 4-byte allocated `h_client` into inline params `[0..4]`).

### `0x0500002b` — `RmControlInlineHeader` (`20` B header + inline `params[params_size]`)
- `+0x00`: `h_client: u32`, `+0x04`: `h_object: u32`, `+0x08`: `cmd: u32`, `+0x0c`: `params_size: u32`, `+0x10`: `status: u32`, `+0x14..+0x14+params_size`: inline params (copied in before dispatch and back out on `status == 0`).

### `0x01000001` — `KmdAdapterInfo` (`144` B = `0x90` B)
- Sent via `D3DKMTEscape` immediately after `D3DKMTOpenAdapterFromHdc` (`0x1804125c8..0x18041266a`); `nvcuda64.dll` accepts the adapter when `NTSTATUS >= 0` and populates adapter metadata from the 144-byte payload.
