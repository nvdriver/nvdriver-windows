# Context scheduling properties and priority changes (#153)

Static REA of 621.47 x64 `nvlddmkm.sys`, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`.
Addresses below include the image base. The
[scheduler callback notes](wddm-hw-scheduler-callbacks.md#dxgkddisetcontextschedulingproperties-14189bf00-read)
describe the parent dispatch. The test-only Rust model covers its flag
predicate, the primary time transformation and the alternate message bytes.

## Context dispatch

`14189bf00` skips null contexts. Under the context mutex at +0x340 it
skips context flag 0x40 at +0x2c0 before looking up the node. A missing
descriptor, neither bit 19 nor 25 at descriptor +4, or bit 28 at +8
suppresses dispatch. The zeroed 48-byte record contains the input dwords
at +8/+c/+10 and qwords at +18/+20/+28 at record offsets 0/4/8 and
+10/+18/+20 respectively. Record +28 is the dword 0x10. The DDI returns
the status of slot +40 on the object at context +560.

`141916c11` stores the constructed object. The three constructors and
their vtables resolve different paths:

| Constructor | Vtable | +40 | +70 |
|---|---|---|---|
| `14191b340` | `140ec32d0` | `140e3a290` | `14191c210` |
| `14191fa70` | `140ec3798` | `140e3a290` | `141920620` |
| `141923180` | `140ec38d8` | `140e405b0` | unused in this case |

Primary case 0x10 calls +70, disregarding its return. Both variants can
call engine +20 (`140e3eae0`); the second also waits on object +c0.
The engine acquires mutex +130 then spin lock +128. Object +80 bit 2
suppresses the change. Otherwise context +2c0 masked by 0x30 converts
band 1 to 2. A nonzero context +310 and a changed band cause removal,
old-band notification, reinsertion, new-band notification, engine +f0
and setting object +80 bit 0 before engine +18.

Engine +18 (`140e3c4a0`) applies a nonzero adapter dword at +cff4,
+cff0, +cfec or +cfe8 for bands 0 through 3, multiplied by 10 in 64 bits.
With zero override, bands 0 and 1 use 2000 and 8000, and 2 and 3 retain
the supplied first qword. For band 2, flag 2 at +198 on the object
returned by slot +a8 takes precedence and sets 160000. The first 40
bytes are then stored at scheduling object +30.

On the active, unblocked path `140e3a290` subsequently calls engine +50.
If that fails, it diagnoses an unexpected band other than 2, rewrites
the record to band 1, repeats +70 and +50 and returns the **first**
failure even if the second call succeeds. The engine can promote the
requested fallback again; the final effective band is not guaranteed.

Alternate case 0x10 requires the scheduler at +e3d0 (`0xc0000001` if
absent). `140e405b0` stores 40 bytes at +30 and +58 and sets +80 bit 7
before transport. The zero-initialized 56-byte command has type 9, node
byte at 1, low dwords of the three times at 4/8/12, context +620 low word
at 16 and low bytes of the three priority fields at 18/19/20 (decimal).
It returns `140e3fb40`'s status.

## Evidence boundary

Prior Unicorn probe: 576 DDI cases checked suppression, lock/lookup order, record
bytes, slot selection and status. Separate probes covered 48 primary
fallback combinations, 24 successive primary time updates and six
alternate cases including missing scheduler and failed transport. Calls
to kernel services, lookups, logging, transport and untested virtual
methods were intercepted. The primary fallback probe injected +70/+50
results; it did not run queue migration. The time probe executed the
actual +18 routine on the same scheduling object across updates.

The Rust tests check the modeled inputs and bytes against these recorded
expectations. They do not rerun the stock probe or test the DDI, fallback
or transport. These are intermediate states. The next yield calculation, firmware
receipt, timing under contention and hardware behavior are unverified.
No DDI registration or capability change.
