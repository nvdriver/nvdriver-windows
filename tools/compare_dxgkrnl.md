# Compare a D3D12 workload in Windows

[compare_dxgkrnl.py](compare_dxgkrnl.py) runs one checked executable in an x64 Windows guest and subscribes to Microsoft-Windows-DxgKrnl in real time. The controlled workload clears a 64×64 RGBA8 target, applies a partial clear, signals the direct queue, waits on a copy queue and compares all 4096 pixels. The observer requires its exact readback result and the executable digest passed by the caller. Other workloads need their own readback check.

Run [the synthetic tests](test_compare_dxgkrnl.py) anywhere with Python 3.10 or newer. They are part of the offline gate.

```powershell
python tools\test_compare_dxgkrnl.py
```

For a live comparison, validate the guest checkout and record the plan, commit, driver hashes and workload in HANDOFF.md before starting. Use the same monitor, scheduler configuration, signed package and executable within each repeat. Allow 45 seconds for the observer. The child process has its own 15-second timeout.

```powershell
python tools\compare_dxgkrnl.py --measure C:\Temp\lab_pair.exe --sha256 431A57038A08A257AECAE085F5DA5CC04AEAA38BE933709B13A078D8FBEAD6F3
```

The default output contains event totals, processing errors, attribution diagnostics and outstanding objects at session stop. Use `--pipe` only when a controller holds the aggregate histogram in memory. For comparison feed that output through stdin with `--compare` and the same workload. Discard the reference after the second observation. Compare within-driver repeats before comparing driver installations. No ETL, raw payload, handle, PID, application output or event sequence needs to be saved.

- The observer uses the x64 SDK ABI and the event versions in the guest manifest. Incompatible target records, missing coverage or event loss invalidate the comparison. An incomplete capture or workload failure must be investigated. Exit code 1 from a successful comparison means different histogram counts. The presence of a valid result record distinguishes differences from launcher failures.
- The observer tracks the live device, context, global VidMm allocation and parent hardware queue independently. Event 422 may omit the queue handle. The parent queue pointer pairs it with 423 and links queue packets. Packet pointers pair starts and ends. Queue and progress value link 450 and 451. Unpaired events and live objects at stop are coverage gaps. A single unmatched end cannot establish a leak.
- Counts are multisets of selected fields. Context ordinals are raw, and comparing them requires a separate engine mapping. Histograms cannot establish event ordering, GPU packet contents or firmware traffic. System-thread attribution is local to each observation. Changes in dispatch thread alone need not change the aggregate.

Schema 2 counts a DMA end only with a matching context, type and sequence. A queue end must match the pending pointer and sequence, plus type for ordinary packets. A mismatch leaves the pending start available for its actual completion. Hardware progress must match an outstanding queue and progress value, including deferred progress after queue teardown. Missing starts and mismatches remain visible in `attribution` and do not enter the histogram. Inspect these counters and `open_at_stop` on **both** sides even if no histogram buckets differ. Repeat either capture if coverage is uncertain. Earlier reports counted unpaired ends and cannot be used as references. The comparison pipe also checks the workload hash.
