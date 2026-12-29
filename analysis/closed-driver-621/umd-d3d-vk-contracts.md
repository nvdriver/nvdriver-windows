# Direct3D 11/12, Vulkan/OpenGL & NVENC/NVDEC UMD-to-KMD Contracts (`621.47` vs `582.78`)

**Reference Binaries (`C:\Users\Eric\nvdriver-ref\621.47\Display.Driver\`):** `nvwgf2umx.dll` (D3D11/12), `nvoglv64.dll` (Vulkan/OpenGL), `nvd3dumx.dll` (D3D9), `nvcuda64.dll` (CUDA), `nvencodeapi64.dll` (NVENC), `nvcuvid64.dll` (NVDEC), `nvlddmkm.sys` (KMD).  
**Evidence Tag:** `[A]` Static binary & disassembly verification (`0x4E564441` `"NVDA"`, `0x4E562A2A` `"NV**"`, `0xCDF8`/`0xC115` `UMDRIVERPRIVATE`, `DxgkDdiQueryAdapterInfo` `0x14195f100..0x14195f900`).

---

## 1. Shared Dual-Branch `KMTQAITYPE_UMDRIVERPRIVATE` (`Type = 0`) Contract (`[A]`)

The outer query type and output size select the serializer. The incoming client tag varies. On 621.01 D3D12, the writers at `0x18051ebd3` and `0x180a2c3a1` use `NVDX`. Another at `0x180a5fdf0` uses `NV**`. [O] The first request from a live game and an offscreen D3D12 workload used `NVDX`. Counting occurrences of the size in a binary cannot establish a client tag. Some are offsets within unrelated objects. See the [workload comparison](wddm-submission-audit.md#observing-a-workload-query).

Dual-branch buffer sizes supported simultaneously by `nvdriver_wddm.sys`:
- **R620 (`621.47` / `621.14`):** `0xCDF8` bytes (52,728 B), version `0x00010004` (`1.4`)
- **R580 (`582.78` / `582.99`):** `0xC115` bytes (49,429 B), version `0x00010004` (`1.4`)
- **Compact probe:** `0x040D` bytes (1,037 B)

Key verified fields:
- `+0x0000`: `NVL_ESC_SIGNATURE` (`0x4E564441`, `"NVDA"`)
- `+0x0004`: `UMDRIVERPRIVATE_VERSION_1_4` (`0x00010004`)
- `+0x0008`: buffer size (`0xCDF8` or `0xC115` or `0x040D`)
- At `+0x000c` the request can use `0x4e564458` or `0x4e562a2a`. The full reply writes `0x4e564b4d` (`NVKM`).
- At `+0x001c` the 621.01 writer selects adapter `+0xefc` or `+0x461c` at `0x141956240`. The port uses the zero-based adapter index.
- `+0x3df8` is conditional. On 621.01 the writer at `0x1419566fb` publishes a separate physical count at `+0x3dfc`. The GB202 single-device D3D12 client received zero and one respectively.
- `+0x3e04` is an independent 32-byte array. Its first DWORD was zero in that same query. The PCI-based board IDs were at `+0x3e24` and `+0x3e44`. See the [submission audit](wddm-submission-audit.md) for the 621.01 conditions. Do not infer fixed values for other releases from the offsets.

---

## 2. Extended `DxgkDdiQueryAdapterInfo` Types Supported (`[A]`)

| `DXGK_QUERYADAPTERINFOTYPE` | Value | Purpose |
|---|---|---|
| `UMDRIVERPRIVATE` | `0` | Dual-branch `0xCDF8` (R620) / `0xC115` (R580) / `0x040D` UMD private info |
| `DRIVERCAPS` | `1` | 64-bit DMA ceiling + `VirtualAddressingSupported \| GpuMmuSupported` (`+0x44` bits 10..11) |
| `QUERYSEGMENT2` / `3` / `4` | `4`, `5`, `24` | Aperture segment 1 + Local VRAM segment 2 (with full ReBAR aperture) |
| `GPUMMUCAPS` | `13` | GMMU V1/V2/V3 `VirtualAddressBitCount` (`40`/`49`/`57`), `PageTableLevelCount` (`2`/`4`/`5`) |
| `PAGETABLELEVELDESC` | `14` | 4 KiB / 64 KiB / 2 MiB / 512 MiB page-table level descriptors |
| `PHYSICALADAPTERCAPS` | `15` | Node count (3D, Compute, Copy, Video Encode, Video Decode), paging node |
| `DRIVERCAPS_EXT` | `25` | WDDM 2.4+ hardware scheduling / monitored fence / virtual addressing flags |
| `WDDM_2_7_CAPS` / `3_0` / `3_2` | `26`, `27`, `34` | Hardware-accelerated GPU scheduling, WSL/CUDA paravirt, Work Graphs / Mesh Shaders |
| `WDDMDEVICECAPS` | `29` | Capabilities query; the recorded `0x3300` does not establish a [driver-model version](wddm-kmd-umd-boundary.md) |
| `NODEMETADATA` | `46` | Engine type (`3D`, `Compute`, `Copy`, `VideoEncode`, `VideoDecode`) + friendly name |

---

## 3. Verified D3D / Present DDI Slots in `621.47` `nvlddmkm.sys` (`[A]`)

From our alphabetical `PAGE_K` dump (`0x1461f2e10` / `0x1461f3f70`):
- `+0x1a8` (slot 53): `DxgkDdiRender` (`0x141893500`, `PAGE_K`)
- `+0x1b0` (slot 54): `DxgkDdiPresent` (`0x141890530`, `PAGE_K`)
- `+0x3a0` (slot 116): [`DxgkDdiResetHwEngine`](wddm-hw-reset.md) (`0x14189b440`, `PAGE_K`)
- `+0x488` (slot 145): `DxgkDdiPresentToHwQueue` (`0x14189ae30`, `PAGE_K`)
