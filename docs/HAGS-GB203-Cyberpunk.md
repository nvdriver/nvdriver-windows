# Hardware scheduling in Cyberpunk 2077 on an RTX 5070 Ti

Stock NVIDIA driver, physical hardware, 2026-12-25. This gives
[#153](https://github.com/nvdriver/nvdriver-windows/issues/153) a baseline
for one game. No run used the nvdriver miniport.

## Setup

- GeForce RTX 5070 Ti (GB203, 16 GB), Ryzen 7 5800X, 32 GB RAM.
- Windows 11 Pro build 26300, NVIDIA 610.88.
- Cyberpunk 2077 2.31, built-in `-benchmark`, custom preset, medium textures,
  2560 × 1440 borderless. VSync, frame cap, dynamic resolution, upscaling,
  frame generation and ray tracing off.

## Runs

Each block started with a reboot and a fresh sign-in to the same test
account. The game launched separately for each run. After each block,
`D3DKMTQueryAdapterInfo(KMTQAITYPE_WDDM_2_7_CAPS)` confirmed `HwSchEnabled`
on the adapter reporting `HwSchSupported`. The first run of each block
warmed up the game. The other three columns show `averageFps` from the
game's `summary.json` for each roughly 64-second pass.

| Block | HAGS | Warm-up | Run 1 | Run 2 | Run 3 | Mean FPS |
|---|---|---:|---:|---:|---:|---:|
| 1 | Off | 158.24 | 151.14 | 152.91 | 156.68 | 153.58 |
| 2 | On | 160.57 | 156.15 | 158.82 | 157.79 | 157.59 |
| 3 | Off | 159.87 | 155.14 | 156.96 | 157.40 | 156.50 |
| 4 | On | 160.06 | 157.42 | 158.18 | 154.80 | 156.80 |

With six measured passes per setting, HAGS on averaged **157.19 FPS**
and off averaged **155.04 FPS** (+2.15 FPS, +1.39%). The medians were
157.60 and 155.91 FPS. All calculations use unrounded values.

The two off/on pairs differed by +2.61% and +0.19%. Both pairs ran in
the same order and the ranges overlapped. With only two boots per
setting, these results cannot separate scheduling from run order and
boot-to-boot variation.

An earlier run with HAGS on had frequent remote status queries during
the benchmark (warm-up 123.26; runs 131.94, 135.98, 125.95 FPS). After
seeing these scores we changed the monitoring procedure and set this
block aside before the first off block finished. Including its three
measured passes would bring the HAGS-on mean to 148.56 FPS (−4.18%
relative to off). The cause of the lower scores is unknown. All five
blocks had matching graphics and video settings.
