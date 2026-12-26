# Host-side trace tools (Linux, KVM/VFIO)

For a guest that has the GPU passed through with VFIO. They show which registers a Windows display driver
touches, stock or nvdriver, without any change inside the guest.

| Tool | What it does |
|---|---|
| `bar0trap on\|off\|status` | Traps BAR0 only (registers) in the **running** VM, so a driver that is already up keeps working; BAR1 and BAR3 stay direct-mapped. One Steel Nomad run costs about 3%. Attaches gdb to QEMU for a moment; needs sudo and QEMU's debug symbols |
| `vmtrace on FILE\|off` | Switches QEMU's `vfio_region_read` / `vfio_region_write` trace events to a log file. QEMU must be able to write FILE (under libvirt: `/var/lib/libvirt/qemu/…`) |
| `vmtrace arm\|disarm` | VM off: trap **every** BAR from the first instruction (`x-no-mmap`), for traces of driver start. Much slower; in our runs neither driver brought a display up this way |
| `tracehist.py LOG [N]` | Per-register read and write counts of a trace, with the most frequent values |

Typical run: `bar0trap on`, `vmtrace on FILE`, run the workload in the guest, `vmtrace off`, `bar0trap off`.
Never publish a benchmark number taken while a trap is on.

Set `VM` for a domain not called `win10`. Results of the first use: `perf/traces/2026-12-24-steel-nomad-bar0/`.
