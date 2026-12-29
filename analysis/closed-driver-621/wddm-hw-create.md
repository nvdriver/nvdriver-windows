# Hardware queue creation in 621.47 (#153)

Static REA of x64 `nvlddmkm.sys`, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`.
Addresses use image base `0x140000000`. The register and offset names below
refer to the stock objects. No GB203 hardware queue has run in this driver.

## Input and error propagation [A/D]

The [callback inventory](wddm-callback-inventory.csv) places
`DxgkDdiCreateHwQueue` at `+0x380`. `0x14189a5c0` rejects a null context
or argument pointer with `0xc000000d`. Otherwise `0x141916490` assigns
the result of `0x141916500` to the output handle. A null result returns
`0xc000009a`. That includes a failure of `0x14191a220` to construct the
queue because the private record failed validation. The validation event
itself reports `0xc000000d`.

The constructor skips validation only for a null private pointer. Otherwise
it checks the size at argument `+0xc` and the header at argument `+0x10`
before calling `0x14191b020`. The magic is `0x4e564441`, the word at `+6`
is 1, the size at `+8` must equal the supplied length and `0xb4`, and the
dword at `+0xc` must be nonzero.

- `0x14191b054–0x14191b0f7`: the low byte of flags at `+0x10` is at most
  `0x40`. A nonzero value requires bit 9. Bits 8 and 9 exclude each other.
  `0x14191b190–0x14191b19e`: bit 10 requires bit 9 and a nonzero low byte.
- With bit 11 set, `0x140e33d80` checks the ring VA (`+0x18`) against
  the reserved interval at `+0x1a0/+0x1a8` of the address-space object
  and the upper bound `0xffffffffff`. `0x14191b2a8–0x14191b2b5` checks
  a nonzero **qword** at `+0x24` and at least `0x80` bytes at `+0x20`.
  `0x14191a3b0` also copies all eight bytes at `+0x24` to queue `+0xe18`.
- The parser checks the record alone. Bit 8 also requires adapter
  `+0x3b6c` mask `0x20` and a queue list check in `0x140e36f60`.
  Bit 11 requires bit 4 of the second capability qword and engine flags
  `& 0x02080000` from adapter slot `+0x278` for context node `+0x80`.
  The adapter and engine checks still need the hardware schedule.

The stock VA check tests the first byte against the reserved base and
length. The miniport has its own layout: PD1 slots 510 and 511 span
`[0xffc0000000, 0x10000000000)`. A later graphics preemption bind can
populate slot 510. Keep the entire user ring below this range, even
when the first byte fits. This additional bound is local to the miniport.
The parser already limits the base to 40 bits and the length to 32.

## Queue mode and ownership [A/D]

`0x14191a3b0` writes the mode at queue `+0xe24`. Without a record it
sets mode 1 only for context class 1. With a record, bit 8 selects 1
and bit 9 selects 2. With neither bit, roles `0xb..0x10` and `0x1d`
select 4. In all other cases the initially zero mode stays zero.
`0x140e44c50` has no release packet for mode zero; the caller can still
pad at a page boundary. An explicit compute queue therefore needs the
compute release even when created on the graphics node.

`0x140e36f60` takes the context spin lock at `+0x338`. For a nonempty
list and a role in `0x1001c00002` (1, `0x16..0x18`, `0x24`), it rejects
an explicit bit-8 request if a member already has mode 1. The list
starts at context `+0x300`. `0x140e36b30` links the queue at `+0x18`,
so link `+0xe0c` reads queue `+0xe24`. The miniport checks the existing
members and inserts under the adapter state lock. A destroyed queue
retained for channel cleanup is no longer a list member.

## RTX 5070 Ti scheduling modes [VM, stock]

WDDMLAB, Windows 26300, 2026-12-28. Joined `KMTQAITYPE_NODEMETADATA`
(25) to `KMTQAITYPE_UMDRIVERPRIVATE` (0) at `0x7327 + 0x28 * ordinal`
using the count at `0x77ff`. The two DXGI LUIDs for PCI `10de:2c05`
returned identical rows within each boot. All nodes report GPU MMU
and no I/O MMU. The default table was identical after restoring the
unset `HwSchMode` value and restarting the guest.

| `WDDM_2_7_CAPS` | Engine IDs in ordinal order (hex) |
|---|---|
| `0xb`, default | `1 1a b c a 14 15 21 25 1c 1d e f 10 3b` |
| `0x9`, `HwSchMode=1` | `1 16 1a b c a 14 15 21 25 17 24 18 1c 1d e f 10 3b` |

With scheduling enabled, only role 1 (ordinal 0) reports `0x000c0001`
and role `0xc` (ordinal 3) reports `0x00200001`. Those two rows have
private `+8` and `+0x1c` set to 1, and `+0x14` equal to 12 and 32
respectively. Every other row, including the first copy engine, has
zero flags and `0, 0, 4` in those fields. This also holds for all 19
software rows. The GB202 copy ordinal 4 cannot be used on GB203.

## Node descriptors and ring limits [A/D]

`0x14188dc40` calls `0x1418b05c0` and `0x1419511f0` with the adapter's
node table at `+0xed8`. Descriptor `+4` bits 19 or 25 select public
flag 0. `0x140e4e280` reads the limit at table `+0x3060` for role 1 or
`+0x3064` for roles `0xb..0xd`. An ordinal cannot select a limit on its
own. `0x1419513b0` writes the same enable predicate at private `+8`,
bit 25 alone at `+0x1c`, and the selected limit at `+0x14`. On the
software branch `+0x14` is 4 with adapter bit 45 set and 2 otherwise.
Private `+4` reports any of bits 16, 23 or 24; `+0x0c` reports bit 7.
The port's compact descriptors still have neither scheduling bit set.

`0x140e71e10` stores the value from the ring object's slot `+0xd8`
divided by 8 at channel `+0x230`, then divides by the `0x140e6fe20`
limit for `+0x22c` (zero if there is no divisor). Channel flag `0x800`
uses the preferred descriptor for the scheduling predicate. With a
hardware descriptor, `0x140e1db30` resolves the channel ordinal to
adapter `+0xcfdc` or `+0xcfe4` by role. `0x140e6fdd0` applies the
`0x180` cap **after** division. The port models the admitted user-ring
case only. Matching the supplied size to a live allocation and proving
the selected descriptor are still prerequisites for binding.

## Queue reply [A/D]

`0x1419166ac–0x14191676a` writes the following fields:

| Offset | Source |
|---|---|
| `+0x40` | zero-extended queue dword `+0x70`, from the nonzero ID obtained by `0x14191a3b0` |
| `+0x48`, `+0x4c` | channel dwords `+0x130`, `+8` |
| `+0x50` | `0x140e6fdd0`: channel `+0x22c`, capped at `0x180` when engine dword `+4` bit 16 is set and bit 7 is clear |
| `+0x54` | eight bytes of `ff` |
| `+0x5c` | `0x141933060(address_space, 0)` |
| `+0x78` | channel dword `+0x10` |
| `+0x7c`, `+0x84` | with capability bit 61: address-space `+0x40a40`, then `+0x40a48` plus the low 32 bits of engine `+0x20` times stride `+0x40a50` |
| `+0xa0` | zero qword |

`0x141933060` uses the address already assigned at `+0x1d0`. With bit 3
at `+0x198` clear and a nonzero address it prepares a `0x68`-byte
`0x00801802` request. The record includes the address at `+0x28`, the
pointer to `0x10000` at `+0x30`, `0x1000` at `+0x44`, and `0xf` in each
of `+0x14` and `+0x18`. The flags at `+0x50` are `0x40010003` plus
`0x300` for architecture `>= 0x1b0`. On those architectures with bit 3
clear at adapter `+0x3b6c`, the second request uses address `+0x1000`,
value `0x30090` and flags `0x40010203`. A failed request returns zero.
The success path sets bit 3 at `+0x198`; argument zero selects the base,
whereas a nonzero argument selects base `+0x1090`.

The driver's own address allocation and mapping lifetime remain open.
Copying a captured virtual address would give no guarantee of a valid
mapping in a new process. Keep advertisement disabled.

## Context group ID at `+0x48` [A/D]

`0x141915c90` creates the virtual context's group (handle `0xff0e0000`
at `+0x440`) and queries `0xa06c0106` into four bytes. It needs a
successful query to publish the result at `+0x444`. The inherited path
in `0x14198bec0` follows channel `+0x8c8` → queue `+0x38` to that
context and takes the handle and ID into channel `+0x124` and `+0x130`.
`0x14198e5b0` instead takes that pair from its second argument at
`+0xc0` and `+0xc4`.

The method entry at `0x140ee8820` (command field) selects `0x14054f4c0`.
An absent group at object `+0x140` returns `0x31` without writing output.
Otherwise the handler returns the dword at group `+0xf0`. The constructor
`0x14054de40` calls `0x1406ddd60`, which stores the bitmap allocation
from `0x1402adc90` there. This is the hardware group ID. The Rust RM
table already tracks it independently of the object handle and creation
serial. Its control handler covers resident groups, including copies.
The miniport's GSP-owned groups still need their own verified source.
