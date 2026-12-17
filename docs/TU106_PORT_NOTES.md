# TU106 port notes: same silicon, different operating system

The GPU doesn't suddenly become a Blackwell because we put it in Windows. Receipts first.

## Reference sources (static review, not Windows hardware evidence)

- `nvdriver/nvdriver` at [297b1eeaac9d](https://github.com/nvdriver/nvdriver/commit/297b1eeaac9d2ad39a59b4c6315a3a4c2221cfd9): [generated device inventory](https://github.com/nvdriver/nvdriver/blob/297b1eeaac9d2ad39a59b4c6315a3a4c2221cfd9/src/nvidia/src/hardware/generated.rs), [chip identity and interrupt policy](https://github.com/nvdriver/nvdriver/blob/297b1eeaac9d2ad39a59b4c6315a3a4c2221cfd9/src/nvidia/src/gpu/chip_arch.rs), [Turing engine exposure](https://github.com/nvdriver/nvdriver/blob/297b1eeaac9d2ad39a59b4c6315a3a4c2221cfd9/src/nvidia/src/gpu/gsp_split_turing.rs).
- [pciutils v3.8.0 PCI IDs](https://kernel.googlesource.com/pub/scm/utils/pciutils/pciutils/+/refs/tags/v3.8.0/pci.ids): independent silicon-family cross-check.
- [Upstream RTX 2070 Linux field report](https://github.com/nvdriver/nvdriver/blob/297b1eeaac9d2ad39a59b4c6315a3a4c2221cfd9/docs/FIELD-REPORT-rtx-2070-tu106-580-r13-2.md): reported physical TU106 results on a stacked Linux integration tree, **not** Windows, and not a bare-master reproduction. Use it as a comparative reference, never claim its measurements as ours.

## Exact admission and packaging scope

The existing Windows core uses `hardware::admit_pci_device` in `GpuAdapter::start_with_bars_mmio`. The package INF has its own matching list. Both must agree for a specific GPU to reach the experimental code.

| Product | Explicit PCI device IDs (vendor 10DE) | Scope |
| --- | --- | --- |
| RTX 2070 | 1F02, 1F07, 1F10, 1F14, 1F50, 1F54 | Core + experimental INF |
| RTX 2060 | 1F03, 1F08, 1F11, 1F12, 1F15, 1F51, 1F55 | Core + experimental INF |
| RTX 2060 SUPER | 1F06, 1F42, 1F47 | Core + experimental INF |
| GTX 1650 (TU106 variant) | 1F0A | Core only |
| Quadro RTX 3000 (TU106 mobile) | 1F36, 1F76 | Core only |
| CMP 40HX | 1F0B | Existing separate CMP admission, no added INF |

Do not wildcard the `1Fxx` range: other silicon families occupy it. Unlisted/ambiguous IDs (e.g. 1F04 or 1F2E) stay outside this port. Subsystem-specific naming is not implemented by this generic Windows table. The new synthetic probe test takes the upstream TU106 boot identity vector `0x1660_00a1`, verifies Turing, GMMU V2, and `gsp_tu10x.bin`, plus failure to admit an unlisted device. Existing split-GSP engine filtering remains unchanged. The Linux source derives these rules from a class database; don't invent copy-engine counts from a product name.

## Quirks to close before a Turing driver-load claim

- [ ] Stock Windows PCI/subsystem/firmware baseline.
- [ ] Audit Windows `kernel-wddm/src/gsp_session.rs::queue_boot_sysinfo_and_registry`: it currently hard-codes an RTX 5090 vendor/device, subsystem, revision, and platform capability fields in GSP system info. Replace **only** when validated against the Windows stock contract and actual PCI inputs.
- [ ] Inspect R580/R620 firmware selection and Turing GSP boot requirements. Do not use GB202 FSP handshake sequences for TU106 without proof.
- [ ] Compare Linux TU106 single-MSI rearm policy: upstream tests require rearm even for an empty interrupt and prohibit GA100+ GSP retrigger writes on TU106. WDDM interrupt ownership/IRQL and stock behavior must be checked before porting any writes.
- [ ] Verify actual BAR sizes, CE runlists/class database, small BAR1 and VRAM scrub/reuse behavior; upstream documents failures on 256 MiB BAR1 cards. Do not import Linux memory-management or display code into the Windows miniport.
- [ ] Pass full Windows validation and isolated VM compute/correctness gates. No bare-metal experimental loading.

What is done is device identification and static test coverage. What is not done is a working Turing Windows driver. No fake flexing.
