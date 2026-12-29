# Hardware context suspension and engine resume in 621.47 (#152, #153)

Static REA of x64 `nvlddmkm.sys`, SHA-256
`65d6a3f5d8af3955a3e7026fe650343c9c3101b94c14224164a9d27af6e03774`,
image base `0x140000000`. The [callback inventory](wddm-callback-inventory.csv)
gives the registration offsets. No live trace or claim of GPU quiescence.

## Context transitions [A]

`DxgkDdiSuspendContext` (`+0x440`, `0x14189cd40`) returns success for
a null context. At `0x14189ce62` it calls `0x141919010` with the context,
mode zero and the 64-bit fence from argument offset `+8`. Modes above
one return `0xc000000d`. A non-null owner at context `+0x560` takes a
separate path through its slot `+0x38`.

On the ordinary path, state is a dword at context `+0x558`:

| Condition | Effect |
| --- | --- |
| State 2, 1 or −1 | Return zero without queuing a second request (`0x141919065`–`0x1419190be`). |
| Empty list at `+0x300` or null result from context slot `+0x58` | Set state 3 at `0x141919372` and return zero. |
| Before dispatch at `0x141919312` | Increment `+0x5e0`, set state 1, and for mode zero store the fence at `+0x5d8` and `+0x5f8`. Pass `context+0x5e8` as the last argument for mode zero. |
| Dispatch returns true | Return `STATUS_PENDING` (`0x103`). |
| Dispatch returns false | Decrement `+0x5e0`, zero state and `+0x5d8`, call `0x140e370a0`, return `0xc0000001`. The rollback stores do not clear `+0x5f8`. |

Before incrementing the counter, the routine tests bit 28 of the dword
at `+8` of the result from slot `+0x278` (`0x141919132`). If clear, it
waits on context `+0x608` with a relative timeout of 2 seconds and
continues without testing the wait status (`0x1419191bc`–`0x1419191e2`).
If set, it looks up the engine and calls `0x14191e450` when found. That
helper waits on engine `+0x448` with a timeout in seconds from the dword
at `[engine+0x118]+0xcfe0`. It stores the context at engine `+0x6a8`
without branching on the wait result (`0x14191e4a2`–`0x14191e4a8`).

`DxgkDdiResumeContext` (`+0x448`, `0x14189b750`) rejects a null context
or a mismatch between context `+0x10` and adapter `+0x1980` with
`0xc0000008`. It calls `0x141918cc0(context, 0)` at `0x14189b87a`.
The separate owner path checks owner `+0x28` under the mutex at context
`+0x340` and can delegate through owner slot `+0x30` after releasing it.

On the ordinary path state −1 returns `0xc000000d`. An empty list, state
3 or missing object takes the local clear path at `0x141918f20`. It
includes a locked compare-exchange of −1 to 0 at `+0x378`. On the
dispatch path a state other than 2 calls `0x140e40fc0` and falls through.
Both suspend and resume obtain the dispatch object via the `+0x48` slot
of the object at context `+0x78`. Its result supplies the vtable with
slot `+0x338`. The fifth argument is 1 for suspend and 0 for resume
(`0x14191930d`, `0x141918efb`). Resume success clears state; failure
returns `0xc0000001` before that store.

## Completion ordering [A]

Constructor `0x141915a80` installs table `0x140ec3160` and initializes
the embedded record at context `+0x5e8` with kind 1 and a back-pointer
to the context (`0x141915c08`, `0x141915c12`). Its `+0x10` field is
the same storage as context `+0x5f8`, written by mode-zero suspend.

`0x140e46ba0` dereferences its third argument to get a record. In the
kind-1 path it looks up the engine (`0x140e46c64`). A missing engine
or an old value of 1 in the compare-exchange at engine `+0x114` branches
away from the notification path.

1. `KeGetCurrentIrql` at `0x140e46ca8` selects a direct call to
   `0x140e47d30` above IRQL 2. At or below 2 the routine passes the same
   function to `0x140e1b550` (`DxgkCbSynchronizeExecution`, interface
   `+0x48`). The paths converge on `0x140e4b1b0` (`DxgkCbQueueDpc`,
   `+0x30`). On the synchronized path the status and callback result
   are checked and `0x140e370a0` runs before that DPC request.
2. `0x140e47d30` loads the context from record `+8` and calls
   `0x140e36c50` **before** building the interrupt. With no separate
   owner, this decrements `+0x5e0`, copies record `+0x10` to context
   `+0x5d0`, writes state 2 and clears `+0x5d8`. An owner at `+0x560`
   instead receives the record through its slot `+0x50`.
3. `0x140e47d6f`–`0x140e47d94` build type `0x11`, handle from context
   `+0x98` and fence from **record `+0x10`**. `0x140e4c160` forwards
   the packet to `DxgkCbNotifyInterrupt` at `0x140e4c2f0` (interface
   `+0x80`, device handle `+8`).

Kind 3 also calls `0x140e36c50` (`0x140e46d74`), then `0x140e370a0`
and optionally `KeSetEvent` on record `+0x18`. This path bypasses the
type-17 packet builder. The state transition alone cannot establish
that Windows received a fence acknowledgement.

## Engine resume [A]

`DxgkDdiResumeHwEngine` (`+0x478`, `0x14189ba40`) uses adapter slot
`+0x378`, then object slot `+0x50`. A missing argument or object returns
`0xc000000d`. The normal wrapper returns zero at `0x14189bbe3` without
propagating the inner call's return register.

The [reset table](wddm-hw-reset.md) at `0x140ec5e10` points from
`0x140ec5e60` to `0x1419b7700`. On the enabled path the node and engine
ordinals feed `0x140e78410`. For a found engine the routine exchanges
`+0x114` with zero, calls `0x140e3de10` (engine slot `+0x50`, flag 1),
clears `+0x6a8` and signals the event at `+0x448`. It consumes a set
byte at engine `+0x6b0`. That flag or a separate set byte at a lookup
result's `+0x28` leads to a synchronized call of `0x140e802c0` at
`0x1419b7958`. This callback emits type `0x0b` with the node and engine
ordinals, distinct from the context suspend acknowledgement.

## WDK cross-check and remaining questions

WDK `10.0.28000.0`: `km/dispmprt.h:2180–2200,3078–3085` for the
interface and registrations; `shared/d3dkmddi.h:719,728,1160–1164,
5648–5685,9861–9877` for interrupt types, `SuspendContextCompleted`
and the three DDI arguments. Type 11 is `DXGK_INTERRUPT_MONITORED_FENCE_SIGNALED`;
type 17 is `DXGK_INTERRUPT_SUSPEND_CONTEXT_COMPLETED`.

The concrete `+0x338` target, record delivery and lifetime, ordering of
a resume against an outstanding suspend, and the point at which the GPU
stops referencing the context remain unverified. These paths do not
establish which callbacks Windows will select for any given WDDM version.
