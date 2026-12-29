# Contributing to `nvdriver-windows`

Thank you for contributing to `nvdriver-windows` (`nvdriver_wddm.sys`)! This guide outlines our engineering standards so pull requests stay clean, verifiable, and safe to merge.

## Core Principles

1. **Clean-Room MIT Implementation:** Never copy proprietary NVIDIA or Microsoft source code, binaries, firmware blobs, SDK headers, or machine code into the repository. Derive exact algorithms, WDDM DDI behavior, register sequences, struct layouts, and error-status ordering through public WDK documentation and static reverse engineering (REA), then implement them cleanly in `#![no_std]` Rust.
2. **100% Pure Rust End-to-End (No C/C++ Driver Code):** Both the shared OS-independent GPU hardware core (aligned with [`nvdriver/nvdriver`](https://github.com/nvdriver/nvdriver)) and the Windows WDDM kernel-mode miniport (`nvdriver_wddm.sys`) are written entirely in Rust using [`windows-drivers-rs`](https://github.com/microsoft/windows-drivers-rs). Keep `unsafe` confined to thin WDK FFI, MMIO, DMA, and IRQ adapters.
3. **Exact-Logic Parity (No Guessing or Stubs):** Before modifying WDDM DDI handlers (`DxgkDdi*`), `DxgkDdiEscape` / RM controls, VidMm/VidSch paths, VidPn display logic, MMU page-table formats, FIFO/runlists, or Pre-GSP/GSP-RM boot sequences, verify exact field offsets, bitmasks, IRQL requirements, `NTSTATUS`/`NV_STATUS` codes, and hardware register sequences first.
4. **No Artificial Restrictions:** Match hardware behavior faithfully, but do not reproduce NVIDIA's software-only product-tier, brand, virtualization, or chipset lockouts (see [docs/PARITY_AND_UNLOCKS.md](docs/PARITY_AND_UNLOCKS.md)).
5. **Keep Evidence Categories Separate:** In commit messages, PR descriptions, and comments, distinguish static analysis/emulation (`[A]`/`[D]`/`[E]`), observed stock Windows driver behavior (`[T]`/`[O]`), offline unit/mock/oracle tests, disposable VFIO Windows VM runs, and bare-metal physical silicon runs. Never claim verification that was not actually run.

## Strict Windows Kernel-Driver Hygiene Rules

`nvdriver_wddm.sys` is a `#![no_std]` Rust Windows WDDM kernel-mode miniport linked against `dxgkrnl.sys` / `ntoskrnl.exe`:

- **Zero** C/C++ driver source files
- **Zero** unwind tables (`panic = "abort"`) across WDK / `dxgkrnl.sys` FFI boundaries
- **Every function stack frame `<= 1,024` bytes** (Windows x64 kernel stacks are ~24 KiB; allocate large state in non-paged pool and initialize in place)
- **Strict IRQL discipline:** Never allocate paged pool, acquire pageable locks (`FAST_MUTEX`/`ERESOURCE`), wait, or touch pageable memory at `>= DISPATCH_LEVEL` or `DIRQL`
- **Zero** unintended floating-point / SIMD instructions in kernel paths (guard any required extended state with `KeSaveExtendedProcessorState` / `KeRestoreExtendedProcessorState`)
- **Clean resource teardown & TDR recovery:** Every allocation, MDL, BAR mapping, interrupt, and handle must unwind cleanly on error, `DxgkDdiResetFromTimeout`, `DxgkDdiStopDevice`, and `DxgkDdiRemoveDevice`

## Local Validation Gate

Before opening a pull request, run the one-command offline validation gate (does not require Administrator privileges or loading a kernel driver):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\validate_all.ps1
```

This runs all 6 mandatory gates: `cargo fmt --check` (workspace + `kernel-wddm`), `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, pure-Rust `nvdriver_wddm.sys` build (`tools/build_sys.ps1`), PE32+ kernel hygiene audit (`tools/check_kernel_module.py`), and PE gate self-tests (see [docs/OFFLINE_TESTING.md](docs/OFFLINE_TESTING.md)).

### Building a test-signed package without Administrator

To build, validate, package and test-sign in one step from a normal (non-elevated) PowerShell:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\build_driver.ps1
```

This runs `tools\validate_all.ps1` and then `tools\package_driver.ps1 -StageHostUmdData -Sign -CertStore CurrentUser`. The test certificate (`CN=nvdriver-windows Local Test Signing`, shared with `tools\test_sign.ps1`) is created in `Cert:\CurrentUser\My` on first use (no Administrator needed) and exported as `nvdriver_wddm_test.cer` into the package folder. A package with local host files must stay outside the repository, so that folder is `nvdriver-package` next to the repository folder unless you pass `-PackageDir`. Options: `-SkipChecks` (only the `.sys` build and the kernel hygiene gate, for quick local rebuilds), `-SkipValidate`, `-SkipSign`, and `-UseMachineStore` (sign with an existing certificate in `Cert:\LocalMachine\My`). Installing the package still needs Administrator. From an elevated PowerShell in the repository folder, point the installer at the same folder; it imports the exported certificate:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File tools\install_driver.ps1 -PackageDir ..\nvdriver-package
```

## Hardware Testing Safety & Common VM Setup Gotchas

- **Always prefer a disposable VFIO Windows VM** (QEMU/KVM on Linux host or Hyper-V DDA) with a fallback virtual display (e.g., VirtIO GPU DOD), test-signing, and KDNET WinDbg enabled rather than bare metal (see [docs/GPU_BRINGUP_GUIDE.md](docs/GPU_BRINGUP_GUIDE.md)).
- **Disable UEFI Secure Boot *before* running `bcdedit /set testsigning on`:** Default Windows 11 OVMF/UEFI VMs boot with Secure Boot enabled (`Confirm-SecureBootUEFI == True`), which causes `bcdedit /set testsigning on` to fail with `"The value is protected by Secure Boot policy and cannot be modified or deleted."` If Secure Boot was enabled, you must (1) disable Secure Boot in OVMF/UEFI and reboot, (2) run `bcdedit /set testsigning on`, and (3) **reboot a second time** because Windows Code Integrity (`ci.dll`) only reads `testsigning` at boot. See the full checklist (including WDK `Inf2Cat.exe` install and `NTE_PERM` certificate fixes) in [docs/GPU_BRINGUP_GUIDE.md#21-common-vm-setup-gotchas-secure-boot-double-reboot-wdk--signing](docs/GPU_BRINGUP_GUIDE.md#21-common-vm-setup-gotchas-secure-boot-double-reboot-wdk--signing).
- Never force a PCI bus reset on a GPU bound to stock `nvlddmkm.sys` (or Linux `nvidia.ko` on a VFIO host).
- Never modify host Secure Boot / `bcdedit` settings unless you are working on a dedicated test machine or disposable VM.
- After VM or hardware runs, verify clean driver unload/disable in Device Manager and attach exact Windows build, WDK version, commit SHA, GPU PCI ID, and WinDbg / Event Viewer logs to your issue or PR.

## Pull Request Guidelines

- **Keep PRs focused and atomic:** One issue or tightly related change per PR so reviews and rebases against `main` stay fast.
- **Stay in sync with `main`:** Fetch and rebase on `origin/main` before pushing.
- **Add unit tests:** Every bug fix or new subsystem behavior should include host unit tests (`cargo test`) that fail without the fix and pass with it.
- **WDK & Windows compatibility:** Read [docs/WDK_COMPAT.md](docs/WDK_COMPAT.md) before adding OS-version checks or WDDM DDI bindings.
- **Automated review gate:** All PRs with code changes require a completed CodeRabbit review (or Greptile review if CodeRabbit is rate-limited) on the latest commit with all actionable findings resolved before merge (see [AGENTS.md](AGENTS.md)).

## Commit attribution

Use a human commit author. Human `Co-authored-by:` trailers are welcome, but do not attribute authorship to AI tools or vendors in commits or PR titles and descriptions. Human sign-offs remain separate from co-author trailers. The `attribution-policy` check inspects every PR commit and the PR title and body; maintainers must also review any manually edited merge message.

The workflow reads the attribution rules from the event base commit (or merge-group base); when the base has no policy yet, it uses the introducing workflow’s rules. For PRs it checks the union of commits from two immutable comparisons against the event head, using the event base and the synthetic merge commit’s base parent. A normal `pull_request` workflow is itself PR-controlled: this check is not tamper-proof until an administrator requires a trusted workflow from a protected source with suitable rules that contributors cannot bypass. A required check name alone or an existing PR-controlled gate is not sufficient.

After rollout, each already-open PR needs a new supported `pull_request` event (for example,
`synchronize` or `reopened`). Re-running an old workflow run does not count. The merge-queue
`merge_group` check only inspects commits. Before queueing or merging, require a successful
`pull_request` run for the current PR head, title and description. Review manually edited
merge messages separately.
