# SetupPriorityBands (#153)

Static REA, x64 621.47, same image and adapter gates as the
[callback inventory](wddm-hw-scheduler-callbacks.md). Entry `141999270`
tail-dispatches via `[1413e15f0]`. The two vtables containing the focus
handlers `140e3ecc0` and `140e3f930` at +0x50 respectively contain
`140e3f240` at +0x88 and `140e402a0` at +0x30.

* Primary: `140e3ed60` stores the three four-qword arrays and target
  dword at +0x20, +0x40, +0x60 and +0x80. `140e3f240` visits node then
  engine, skipping null pointers at +0x198 + 8*(8*node + engine).
  Under queued spin lock +0x128 it ORs +0x1dc with 0x80, writes the
  zero-extended target and both process values for index 2 to +0x418,
  +0x420 and +0x428, then calls engine slot +0x90 before unlocking.
* Alternate: `140e402a0` first clears 56 bytes at +0x990. For each
  engine then node, skip absent descriptors and require bit 25 of
  descriptor +4. The command starts with 4, descriptor byte +0x20 and
  two zeros. At +4, +0x14 and +0x24 store four low dwords each, in
  [WDK order](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/ns-d3dkmddi-_dxgkarg_setupprioritybands).
  At +0x34 use the low byte of the nonzero dword override +0xae0 or
  otherwise the supplied target. Cache the payload without the header
  before calling `140e3fb40` with the command and engine index.

Unicorn: 54 cases (two paths, 0/1/2 engines, overrides 0/256/345,
targets 0/0x12345678/0xffffffff). Distinct high halves, sparse engine
table, absent and ineligible nodes. Checked primary fields and dirty bit,
alternate cache, command bytes and engine order. Intercepted copies,
clear, locks, virtual calls, cookie checks and command transport.

The Rust core models data and alternate dispatch only. The
[WDK](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmddi/nc-d3dkmddi-dxgkddi_setupprioritybands)
requires a mid-work update to affect the next yield calculation. Engine
publication and transport through that boundary remain unverified.
No DDI registration, VM or hardware evidence.
