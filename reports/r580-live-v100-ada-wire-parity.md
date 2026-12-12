# Live R580 (`581.80`) Wire Verification: Volta (`GV100` MCDM) + Ada (`AD106` WDDM) `[O]`

## Summary

Read-only user-mode wire verification (`tools/live_wire_probe`) against live stock NVIDIA Windows R580 driver **`581.80`** (`32.0.15.8180`, Windows 11 x64 Build `26300`) on a mixed-generation dual-GPU host:

- **Adapter 0 (WDDM, `sources=4`):** `NVIDIA GeForce RTX 4060 Ti` (`PCI\VEN_10DE&DEV_2803`, `SUBSYS_51521462`, rev `0xA1`, PCI bus `0x2D` / `45`, `AD106-A`, `UMDRIVERNAME = nvmdi.inf.../nvldumdx.dll`)
- **Adapter 1 (MCDM, `sources=0`):** `NVIDIA Tesla PG500-216` (`PCI\VEN_10DE&DEV_1DF0`, `SUBSYS_13F510DE`, rev `0xA1`, PCI bus `0x24` / `36`, `GV100GL-B`, 72-SM 32 GiB HBM2 bin, `UMDRIVERNAME = nv_dispwi.inf.../nvldumdx.dll`)

Because both GPUs are attached simultaneously under the same `581.80` KMD, diffing their live `KMTQAITYPE_UMDRIVERPRIVATE` (`0xC115` B) buffers pinpoints exact R580 field offsets without ambiguity.

---

## 1. Multi-GPU & MCDM Enumeration `[O]`

- `\\.\NvAdminDevice` `IOCTL 0x08DE0004` (`mode=1`) returned `count=1` with only the WDDM adapter (`0x00002d00`); `mode=2` returned `count=0`.
- Inside `\\.\NvAdminDevice` RM, `NV0000_CTRL_CMD_GPU_GET_ATTACHED_IDS` (`0x0000_0201`) and `GPU_GET_PROBED_IDS` (`0x0000_0214`) returned **both** GPUs: `[0x00002d00, 0x00002400]`.
  - Querying `GPU_GET_ID_INFO_V2` (`0x0000_0205`) for each `gpu_id` yields `deviceInstance` (`0` for `0x2d00`, `1` for `0x2400`), allowing `AllocDeviceInline(0x80)` + `AllocSubdeviceInline(0x2080)` to succeed (`rm_status = 0x0`) on both GPUs.
- Over `gdi32.dll`, `D3DKMTEnumAdapters2` only returns the WDDM RTX 4060 Ti (`DEV_2803`). Enumerating the MCDM Tesla V100 (`DEV_1DF0`, `sources=0`) requires **`D3DKMTEnumAdapters3`** with `Filter.IncludeComputeOnly = 1` (dynamically resolved via `GetProcAddress` from `gdi32.dll`).

---

## 2. Live RM Controls on `581.80` (`AD106-A` vs `GV100GL-B`) `[O]`

| Control | Size | `AD106-A` (`0x2803`, WDDM) | `GV100GL-B` (`0x1DF0`, MCDM) |
|---|---|---|---|
| `0x2080_0110` (`GPU_GET_NAME_STRING`) | `68 B` | `0x1f` (`NV_ERR_INVALID_PARAM_STRUCT`) | `0x1f` (`NV_ERR_INVALID_PARAM_STRUCT`) |
| `0x2080_0110` (`GPU_GET_NAME_STRING`) | **`132 B`** | `0x0` `"NVIDIA GeForce RTX 4060 Ti"` at `+0x04` | `0x0` `"Tesla PG500-216"` at `+0x04` |
| `0x2080_0111` (`GPU_GET_SHORT_NAME_STRING`) | `64 B` | `0x0` `"AD106-A"` at `+0x00` | `0x0` `"GV100GL-B"` at `+0x00` |
| `0x2080_1701` (`MC_GET_ARCH_INFO`) | `16 B` | `arch=0x190`, `impl=0x6`, `rev=0xa1` | `arch=0x140`, `impl=0x0`, `rev=0xa1` |
| `0x2080_1801` (`BUS_GET_PCI_INFO`) | `16 B` | `0x280310de`, `0x51521462`, `0xa1`, `0x2803` | `0x1df010de`, `0x13f510de`, `0xa1`, `0x1df0` |
| `0x2080_2068` (`PERF_GET_CURRENT_PSTATE`) | `4 B` | `0x0` (`P0` = `1`) | `0x0` (`P0` = `1`) |
| `0x2080_3601` (`GSP_GET_FEATURES`) | `72 B` | `0x0` (all zero) | `0x0` (all zero) |

Over `D3DKMTEscape` (both WDDM and MCDM adapters):
- `KMD_ADAPTER_INFO (0x0100_0001)`, `KMD_GET_VRAM_MEMORY_INFO (0x0100_0012)`, and `RM_ALLOC_INLINE` / `RM_CONTROL_INLINE` (`hDevice=0`) all return `nt=0x0, hdr+0x2c=1`.
- R620-era escapes (`0x0100_013e`..`0x0100_017b`, `0x0200_0026`) return `STATUS_INVALID_PARAMETER` (`0xc000000d`) on `581.80`.

---

## 3. Exact R580 (`0xC115`) `UMDRIVERPRIVATE` Offset Map vs R620 (`0xCDF8`) `[O]`

On both live `581.80` adapters, `KMTQAITYPE_UMDRIVERPRIVATE` (`Type = 0`) succeeds with **`0xC115`** bytes (`nt=0x0`) and rejects `0xCDF8` (`0xc000000d`). Comparing against the Wave 14/16 R620 (`0xCDF8`) offsets reveals three clean shift regions (`-0x01`, `-0x16F`, `-0xCC5`, and `-0xCE3 = -(0xCDF8 - 0xC115)`):

| Field | R620 (`0xCDF8`) | **Live R580 (`0xC115`)** | `AD106-A` (`0x2803`) | `GV100GL-B` (`0x1DF0`) |
|---|---|---|---|---|
| Header (`NVDA` / `1.4` / size / `NVKM` / `status=1`) | `0x0000..0x0014` | **`0x0000..0x0014`** | `0xc115`, `NVKM`, `1` | `0xc115`, `NVKM`, `1` |
| Adapter index | `0x001C` | **`0x001C`** | `0` | `1` |
| PCI Dev / Subsys / Rev / VenDev | `0x0030..0x003C` | **`0x0030..0x003C`** | `0x2803` / `0x51521462` / `0xa1` / `0x280310de` | `0x1df0` / `0x13f510de` / `0xa1` / `0x1df010de` |
| Arch / Impl | `0x00EC` / `0x00F0` | **`0x00EC` / `0x00F0`** | `0x190` / `0x6` | `0x140` / `0x0` |
| `SM_COUNT` (`u32`) | `0x022F` | **`0x022E`** (`-0x01`) | `34` | `72` |
| `SM_ARCH_ID` (`u32`) | `0x024F` | **`0x024E`** (`-0x01`) | `0x0809` | `0x0700` |
| `WARPS_PER_SM` (`u32`) | `0x0257` | **`0x0256`** (`-0x01`) | `48` | `64` |
| `TOTAL_LANES` (`u32`) | `0x02D7` | **`0x02D6`** (`-0x01`) | `4352` (`34 * 128`) | `4608` (`72 * 64`) |
| `GPU_IDS` / `BOARD_ID_A` / `BOARD_ID_B` | `0x3E04` / `0x3E24` / `0x3E44` | **`0x3C95` / `0x3CB5` / `0x3CF4`** | `0x2d00` | `0x2400` |
| `VRAM_BYTES` (`u64`) | `0xB968` | **`0xACA3`** (`-0xCC5`) | `0x1ffc00000` (`8188 MiB`) | `0x800000000` (`32768 MiB`) |
| `RM_CLASS_COUNT` / `RM_CLASS_LIST` | `0xB998` / `0xB99C` | **`0xACD3` / `0xACD7`** (`-0xCC5`) | `144` (`0xc9c0` @ `0xadbf`) | `144` (`0xc3c0` @ `0xae33`) |
| `DRV_VER` (`u32`) | `0xBCC0` | **`0xAFE3`** | `58180` | `58180` |
| D3D12 Tiled / EnableA / EnableB / HeapTier2 | `0xCC9C` / `0xCCA4` / `0xCCB4` / `0xCCF4` | **`0xBFB9` / `0xBFC1` / `0xBFD1` / `0xC011`** (`-0xCE3`) | `1 / 1 / 1 / 1` | `1 / 1 / 1 / 0` (MCDM) |
| UTF-16LE Adapter Name | `0xCCF8` | **`0xC015`** (`-0xCE3`) | `"NVIDIA GeForce RTX 4060 Ti"` | `"Tesla PG500-216"` |
| ASCII Chip Short Name | `0xCD78` | **`0xC095`** (`-0xCE3`) | `"AD106-A"` | `"GV100GL-B"` |
