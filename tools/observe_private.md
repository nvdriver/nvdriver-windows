# Compare the first D3D adapter request in a workload

The physical GPU runs the installed driver. A CPU process uses the same Rust serializer as the miniport. The device receives one application request. In the short mode the observer sends the six request words from the Windows API to the CPU process and compares the returned status and 15 named DWORDs. The remaining request buffer starts zeroed in the short mode. The [full observer](#compare-the-complete-first-request) passes every input byte to the serializer. The Rust observer writes only differences and a count.

This covers one 0xcdf8-byte UMDRIVERPRIVATE query on x64 GB202. It cannot compare an entire frame, arbitrary payloads, queue execution, or firmware traffic. Timing under the debugger is invalid for benchmarks. See the [evidence and outstanding differences](../analysis/closed-driver-621/wddm-submission-audit.md#observing-a-workload-query).

## Prepare

Run the repository validation gates in the isolated Windows guest. Record the test plan, image hash, workload and timeouts in HANDOFF.md. Use a single GB202 render adapter, the Windows SDK x64 debugger, and an offline application you control. Build the CPU executable in the repository root. Choose an unused output filename.

```powershell
python tools\compare_gb202.py
python tools\compare_gb202.py --build-shadow target\gb202_shadow.exe
```

The build command runs four Rust observer tests including ordered pairing, malformed input, and injected differences. Building requires no physical device. The full adapter probe and the RM probes issue queries of their own.

```powershell
python tools\compare_gb202.py --live --first-difference
cargo test --offline --manifest-path tools\live_wire_probe\Cargo.toml
cargo build --offline --manifest-path tools\live_wire_probe\Cargo.toml
tools\live_wire_probe\target\debug\live-wire-probe.exe --compare-gb202 --first-difference
tools\live_wire_probe\target\debug\live-wire-probe.exe --compare-gb202 --cpu
```

## Observe a real workload request

Start the workload under CDB with the supplied command file. Use a bounded test launcher with the correct working directory. In cmd.exe, set CDB to the full path of the x64 cdb.exe, WORKLOAD to the application path, and GPU_ID to the decimal PCI bus number shifted left by eight. For example, bus 6 gives 1536. Run from the checkout if the application supports it.

```bat
"%CDB%" -G -y C:\Symbols -cf tools\observe_private.cdb "%WORKLOAD%" 2>&1 | target\gb202_shadow.exe %GPU_ID% --workload
```

Keep the pipe in memory. The debugger uses one breakpoint in the new process. It stops at the first matching query, removes the breakpoint, verifies the return thread, stack and instruction pointer, and detaches. The application continues independently. The test launcher must close the child and check for new watchdog reports, driver alerts and crashes. The VM lab used a 55-second limit. Do not redirect the left side of the pipe to disk.

Exit 0 means the selected fields matched. Exit 1 reports at least one difference. Exit 2 indicates incomplete coverage, including missing or ambiguous returns, a different adapter, or failure on both sides. Require a comparison count as well as an exit code. A match with the installed port tests integration. Use the NVIDIA installation to assess stock parity.

## Compare engine discovery

Run the x64 wire probe with `--compare-gb202 --engines` to check if the order returned by the subdevice agrees with the availability bits in a separate compact KMT query. The CPU model takes membership from that adapter. This tests ordering, the relationship between the two APIs and the user-mode return status. It cannot detect a common error in membership. On 621.01 the property control returns insufficient permissions to a user-mode client. This counts as a status check with zero property payloads.

Use paired mode to catch a membership difference between two actual installations. A controller outside the guest holds a bounded packet in memory across the guest driver switch. The new process issues its own fixed-size requests. It pairs the properties only when both lists select the same engines. The wire probe refuses console or regular-file reference streams. Use binary pipes with no terminal or text conversion. Never save the packet to a file.

The following Python example runs on the host with native OpenSSH. The caller supplies `run_verified_transition()` to perform the lab's guarded bind, reboot and health checks. Verify the driver, machine, display, executable hashes and PCI identity on both boots. The packet includes the PCI bus and protocol version. The same bus alone cannot identify a card across machines.

```python
import subprocess

def compare_installed(guest, exe, run_verified_transition, mode="reference"):
    if mode not in ("reference", "partners", "apertures", "nvdx"):
        raise ValueError("invalid mode")
    cmd = ["ssh", "-T", "-o", "BatchMode=yes", guest, exe, "--compare-gb202"]
    packet = subprocess.run(cmd + ["--send-" + mode], timeout=20,
                            stdout=subprocess.PIPE, check=True).stdout
    run_verified_transition()
    result = subprocess.run(cmd + ["--read-" + mode], input=packet, timeout=20)
    if result.returncode not in (0, 1):
        raise RuntimeError("incomplete comparison")
    return result.returncode
```

With `mode="partners"`, run the unfiltered adapter first. The probe selects copy engines from its compact KMT mask and issues read-only NVOS54 control 0x20800147 with class 0xca6f and selector zero. The second adapter checks the same public IDs. A hypothesis check asks whether a graphics partner predicts each missing engine. Hardware-mask and partition policy can take precedence. A failed query is inconclusive. Count tested lists and status differences separately.

## Compare the complete first request

For full coverage of this one call, replace `observe_private.cdb` with `observe_full.cdb`. Use an ordinary binary pipe in cmd.exe. There are two modes.

```bat
"%CDB%" -G -y C:\Symbols -cf tools\observe_full.cdb "%WORKLOAD%" 2>&1 | target\gb202_shadow.exe %GPU_ID% --workload
"%CDB%" -G -y C:\Symbols -cf tools\observe_full.cdb "%WORKLOAD%" 2>&1 | tools\live_wire_probe\target\debug\live-wire-probe.exe --compare-gb202 --workload-context
```

The first command runs the Rust core with OS memory and CPU inputs. No KMT queries are issued by the responder. The engine mask and adapter LUID start empty. The second command gets the Windows LUID from adapter enumeration and the two engine membership words from a separate compact KMT call. This checks consistency between APIs. Use the paired engine probe to check membership independently across installations. No part of the 52,728-byte reply under test supplies a model input.

Both full modes use the caller PID at entry from the debugger. Keep the current CDB script and observer together. Missing, malformed or zero caller IDs stop the full comparison. The standalone Python controller uses its own PID. The IDs travel only in memory and are omitted from reports.

The full observer decodes each DWORD of the actual request and passes that request to the Rust serializer. It validates the return site, thread, stack, buffer address, adapter, row continuity and exact final row length. It checks status before payload. Only changed allowlisted fields, differing byte offsets and totals are emitted. Ranges such as `0x4c..0x4e` include the first offset and exclude the second. Single offsets indicate one byte. Dynamic values still count. The 15-field summary covers the original selected fields. Four memory-size fields and twelve clock words have separate diagnostics. The total includes every differing byte exactly once.

## Compare aperture limits

Use `mode="apertures"` in the paired example above to compare total segment count and all aperture commit limits returned by x64 D3DKMTQueryStatistics. Only limit values and counts cross the pipe, with a version and PCI bus tag. Each boot queries its own adapter. The reader validates bounds and order and reports only extra or missing limits, including duplicate occurrences. The comparison ignores segment order. A match cannot establish a correspondence between segment IDs, byte-for-byte descriptor identity or identical memory pressure.

To check class membership, use `--compare-gb202 --classes HEX_COPY_MASK` on the reference installation. Supply a mask of additional public copy IDs observed in a paired difference, using hexadecimal digits without a prefix. The probe tests those IDs and the visible copy engines using the count-only form of 0x20800124. It prints deviations from expected class presence. This test is separate from the internal, potentially stateful CE refresh during miniport startup.

## Compare three views of the class inventory

Run the wire probe with `--compare-gb202 --class-inventory`. It queries the full and compact KMT inventories and calls the inline 0x00800292 RM control on the same installation. It compares the two shorter forms with the full list in order. Only a count discrepancy, first differing slot per list and comparison totals are printed. Zero-valued class IDs are valid. An empty list, a count above 200, truncated data or a failed request prevents coverage. Repeat independently on both installations. A shared mistake across the three views requires a separate cross-driver test.

## Compare the same full NVDX query across boots

Use `mode="nvdx"` in the paired example. This mode needs neither a debugger nor an application. It builds the 621.01 Direct3D request with flag +0x14 clear and all trailing bytes zero. On each installation the wire probe identifies a single GB202 render adapter and issues its own local 0xcdf8-byte query. A prior response never supplies a request. This fixed call exercises one documented input variant. The [workload mode](#compare-the-complete-first-request) also checks real application inputs.

The first process uses `--send-nvdx`. It sends a five-byte header containing the format tag, version 2, the PCI bus and two identity checks, followed by one successful response. Hold this 52,733-byte packet in RAM over the guest restart. Keep both processes on trusted machines and use the binary SSH pipes above. The second process uses `--read-nvdx` and labels the first installation `reference` and the second `live`. Both ends require pipes. An incorrect size, bus, header, GPU or unsuccessful query is incomplete coverage. Store only the reader's report. Never redirect a sender, debugger or raw pipe to a file.

The paired probe also checks the 32-bit PID at +0x7c6f against the calling process and the 64-bit LUID at +0xccac against adapter enumeration. Each process runs those checks locally. The report shows only boolean disagreements. Two IDs can differ across processes or boots while both are locally correct. The raw count still includes their differing bytes. A relationship mismatch alone also returns exit code 1.

Both full modes print clock words only where they differ. The three columns are graphics, memory and logical domain 8 in kHz. The current row starts at +0xa8. The two 0x2080a028 selectors occupy +0xb4 and +0xc0. The 0x2080a026 result or fallback starts at +0xcc. These are driver-reported values. Zero and sentinel values count. Do not infer silicon clocks, power policy or throughput from these words. The byte totals include changes in clock samples and per-boot identifiers. Opaque values appear as offsets only.
