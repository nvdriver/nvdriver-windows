# Installation & Build Guide (`nvdriver-windows` / `nvdriver_wddm.sys`)

> **Project Status: Alpha Release ([`v0.3.0`](https://github.com/nvdriver/nvdriver-windows/releases/tag/v0.3.0)) — test-signed, verified on one RTX 5090 (`GB202`)**
> An installable `.msi` exists, but the driver binds **only** the PCI device IDs listed in [`packaging/inf/nvdriver_wddm.inf`](../packaging/inf/nvdriver_wddm.inf). On GPUs without an INF match the package does not offer a working driver — check the INF before installing, and do not uninstall your working stock NVIDIA Windows driver on a daily-driver PC.

This guide documents the developer prerequisites, build toolchain, test-VM installation workflow, and safe rollback to stock `nvlddmkm.sys`.

---

## 1. Developer Prerequisites (Windows `x86_64`)

- **Windows 11 (23H2 / 24H2+)** or **Windows 10 (22H2)** (`x86_64`)
- **Visual Studio 2022 Build Tools** (Desktop development with C++ linker/SDK tools required by the WDK)
- **Windows Driver Kit (WDK)** matching your target Windows SDK (e.g., `10.0.26100`)
- **LLVM / Clang** (required by `bindgen` inside `windows-drivers-rs`)
- **Rust toolchain** (`rustup`, MSVC target `x86_64-pc-windows-msvc`) + **`cargo-wdk`**

---

## 2. Offline Verification (Safe on Any Machine)

All host checks run completely offline without Administrator privileges or loading a kernel driver:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## 3. Test-VM Driver Installation

Never install early-bring-up kernel drivers on a primary machine. Use a disposable VFIO Windows VM (see [GPU_BRINGUP_GUIDE.md](GPU_BRINGUP_GUIDE.md)):

1. Inside the disposable test VM, enable test-signing and kernel debugging:
   ```powershell
   bcdedit /set testsigning on
   bcdedit /debug on
   ```
2. Build the test-signed WDDM driver package (`nvdriver_wddm.sys`, `nvdriver_wddm.inf`, `nvdriver_wddm.cat`) via `cargo-wdk`.
3. Install the test certificate into the VM's Local Machine `Trusted Root Certification Authorities` and `Trusted Publishers` stores.
4. Install via `pnputil`:
   ```powershell
   pnputil /add-driver nvdriver_wddm.inf /install
   ```

---

## 4. Safe Rollback to Stock NVIDIA Driver

If testing in a VM or dedicated test machine, roll back to stock `nvlddmkm.sys` cleanly via:

```powershell
# List and remove the test driver package
pnputil /enum-drivers
pnputil /delete-driver oem<N>.inf /uninstall
```

Or boot into Windows Safe Mode (if a primary display adapter fails to initialize), open **Device Manager -> Display adapters**, uninstall `nvdriver-windows` (checking "Delete the driver software"), and reinstall the stock NVIDIA Windows driver.
