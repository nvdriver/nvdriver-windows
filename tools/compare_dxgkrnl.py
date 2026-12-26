"""Compare process-scoped x64 DxgKrnl observations without recording an ETL.

Only aggregate metadata leaves the observer. A process or a handle is
used for attribution inside one live session, never as a cross-boot key.
This observes Windows scheduling and allocation, not hardware execution.
"""
import argparse
from collections import Counter
import ctypes as c
import hashlib
import json
import os
import platform
from pathlib import Path
import re
import struct
import subprocess
import sys
import threading
import uuid

REPORT_SCHEMA = 2  # Only matched completions enter the histogram.
PROVIDER = uuid.UUID("802ec45a-1e99-4b83-9920-87c98277ba9d").bytes_le
# Microsoft-Windows-DxgKrnl, guest manifest, x64 packed event fields.
# Event 33 v3 places the allocation size at decimal offset 28.
ALLOCATION = "flags bytes alignment read write preferred bank eviction priority".split()
CONTEXT = "node affinity dma segment private allocations patches flags".split()
SCHEMA = {
    27: (2, "device", "<QQIQ", ["client_type"]),
    28: (2, "device_end", "<QQIQ", ["client_type"]),
    30: (0, "context", "<Q8IQQQ", CONTEXT),
    31: (0, "context_end", "<Q8IQQQ", []),
    33: (3, "allocation", "<QQQIQ7IQ", ALLOCATION),
    34: (3, "allocation_end", "<QQQIQ7IQ", ALLOCATION),
    175: (1, "dma_start", "<QQIQIQ", ["type"]),
    176: (0, "dma_end", "<QIQII", ["type", "preempted"]),
    178: (1, "queue_start", "<QIIQIIIQQQ", ["type", "bytes", "allocations", "patches", "present"]),
    180: (1, "queue_end", "<QIIIIQ", ["type", "preempted", "timeout"]),
    244: (2, "single_sync", "<QIIQQQ", ["flags"]),
    245: (3, "multi_sync", "<QIII", ["flags", "objects"]),
    422: (0, "hw_queue", "<QQQ", ["has_queue_handle"]),
    423: (0, "hw_queue_end", "<QQQ", []),
    450: (0, "hw_submit", "<QQQI", ["status"]),
    451: (0, "hw_progress", "<QQ", []),
}
NAMES = {name: fields for _, name, _, fields in SCHEMA.values()}


# Kind and index of the lifetime key. In 422/423 the second pointer is
# absent on some starts and on every observed stop. ParentDxgHwQueue
# identifies both ends, and is also submitted as QueuePacket.hContext.
LIFETIMES = {
    27: ("device", 3), 28: ("device", 3),
    30: ("context", 9), 31: ("context", 9),
    33: ("allocation", 12), 34: ("allocation", 12),
    422: ("hw_queue", 2), 423: ("hw_queue", 2),
}


class Observation:
    def __init__(self):
        self.rows = Counter()
        self.active = {kind: set() for kind in ("allocation", "device", "context", "hw_queue")}
        self.attribution = Counter()
        self.packets = {}
        self.dma = set()
        self.progress = set()
        self.errors = Counter()

    def accept(self, event, version, own_pid, payload, pid):
        if event not in SCHEMA:
            return
        expected, name, layout, fields = SCHEMA[event]
        if version != expected or len(payload) < struct.calcsize(layout):
            if own_pid:
                self.errors[f"unknown_layout_{event}_{version}"] += 1
            return
        values = struct.unpack_from(layout, payload)
        # Dispatcher callbacks can arrive on system threads. Use only
        # typed, live kernel objects from this session for attribution.
        if event in (27, 28, 33, 34):
            owner = values[0] == pid
            if own_pid and not owner:
                self.attribution[name + "_pid_disagrees"] += 1
        elif event in (30, 31):
            owner = values[0] in self.active["device"]
        else:
            owner = (values[0] in self.active["context"] or
                     values[0] in self.active["hw_queue"])
        if event == 180 and values[5] and values[5] in self.packets:
            owner = True
        if event == 175 and values[1] in self.active["hw_queue"]:
            owner = True
        if event == 176 and (values[0], values[1], values[3]) in self.dma:
            owner = True
        if event == 451 and values[:2] in self.progress:
            owner = True
        if event in LIFETIMES:
            kind, slot = LIFETIMES[event]
            active = self.active[kind]
            key = values[slot]
            if name.endswith("_end"):
                if key not in active:
                    if own_pid or owner:
                        self.attribution[name + "_without_start"] += 1
                    return
                active.remove(key)
                owner = True
            elif own_pid or owner:
                if key == 0:
                    self.attribution[name + "_missing_id"] += 1
                elif key in active:
                    self.attribution[name + "_reused_id"] += 1
                elif len(active) >= 65536:
                    self.errors["object_limit"] += 1
                else:
                    active.add(key)
        if not (own_pid or owner):
            return
        if len(self.packets) + len(self.dma) + len(self.progress) >= 65536:
            self.errors["outstanding_limit"] += 1
            return
        if not own_pid:
            self.attribution[name + "_deferred"] += 1
        if event in (27, 28):
            values = values[2:3]
        elif event in (33, 34):
            values = values[3:-1]
        elif event == 30:
            values = values[1:9]
        elif event == 422:
            if values[0] not in self.active["context"]:
                self.attribution["queue_unknown_context"] += 1
            values = (int(bool(values[1])),)
        elif event in (450, 451):
            op = values[:2]
            if event == 450:
                if op in self.progress:
                    self.attribution["repeated_hw_submit"] += 1
                self.progress.add(op)
                values = values[-1:]
            else:
                if op not in self.progress:
                    self.attribution["progress_without_submission"] += 1
                    return
                self.progress.remove(op)
                values = ()
        elif event == 175:
            self.dma.add((values[0], values[2], values[4]))
            values = values[2:3]
        elif event == 176:
            key = values[0], values[1], values[3]
            if key not in self.dma:
                self.attribution["dma_end_without_start"] += 1
                return
            self.dma.remove(key)
            values = values[1], values[4]
        elif event in (178, 244, 245):
            if not owner:
                self.attribution["packet_unknown_context"] += 1
            if event == 178:
                packet, kind, seq = values[8], values[1], values[2]
                values = values[1:2] + values[3:7]
            elif event == 244:
                packet, kind, seq = values[5], None, values[1]
                values = values[2:3]
            else:
                # Two ObjectCount arrays, first handles then UINT64 fences.
                offset = 20 + 16 * values[3]
                if offset + 8 > len(payload):
                    self.errors["short_sync_array"] += 1
                    return
                packet = struct.unpack_from("<Q", payload, offset)[0]
                kind, seq = None, values[1]
                values = values[2:]
            if packet and packet not in self.packets:
                self.packets[packet] = kind, seq
            else:
                self.attribution["missing_or_reused_packet"] += 1
        elif event == 180:
            # Some ends correspond to other starts (e.g. sync objects).
            known = self.packets.get(values[5])
            if known is None:
                self.attribution["queue_end_without_start"] += 1
                return
            if known[1] != values[2] or known[0] not in (None, values[1]):
                self.attribution["queue_end_mismatch"] += 1
                return
            del self.packets[values[5]]
            values = values[1:2] + values[3:5]
        else:
            values = ()
        if len(values) != len(fields):
            self.errors["decoder"] += 1
        elif len(self.rows) >= 4096 and (name, *values) not in self.rows:
            self.errors["aggregate_limit"] += 1
        else:
            self.rows[(name, *values)] += 1

    def summary(self):
        counts = Counter()
        for (kind, *_), count in self.rows.items():
            counts[kind] += count
        return dict(counts)


def compare(reference, observed):
    """Multiset comparison. No false pairing by time, ordinal or raw handle."""
    if reference.errors or observed.errors:
        raise ValueError("incomplete observation")
    for row in sorted(reference.rows.keys() | observed.rows.keys()):
        a, b = reference.rows[row], observed.rows[row]
        if a != b:
            yield {"event": row[0], "fields": dict(zip(NAMES[row[0]], row[1:], strict=True)),
                   "reference_count": a, "observed_count": b}


def measure(exe, digest):
    if os.name != "nt" or platform.machine().lower() not in ("amd64", "x86_64") or c.sizeof(c.c_void_p) != 8:
        raise RuntimeError("requires native Windows x64")
    path = Path(exe).resolve(strict=True)
    if hashlib.sha256(path.read_bytes()).hexdigest() != digest.lower():
        raise ValueError("workload hash mismatch")
    # WDK x64 EVENT_TRACE_PROPERTIES, EVENT_TRACE_LOGFILEW, EVENT_RECORD.
    # Header offsets verified with the SDK before running the VM comparison.
    adv = c.WinDLL("advapi32", use_last_error=True)
    handle = c.c_uint64
    ptr = c.c_void_p
    u32 = c.c_uint32
    u16 = c.c_uint16
    adv.OpenTraceW.restype = handle
    name = c.create_unicode_buffer("NvDriverDxg-" + uuid.uuid4().hex)
    props = c.create_string_buffer(4096)
    struct.pack_into("<I", props, 0, len(props))
    # QPC, WNODE_FLAG_TRACED_GUID, buffer KiB, min, max, no log file,
    # EVENT_TRACE_REAL_TIME_MODE and a one second flush interval.
    struct.pack_into("<8I", props, 40, 1, 0x20000, 128, 16, 96, 0, 0x100, 1)
    struct.pack_into("<I", props, 116, 120)
    session = handle()
    logfile = c.create_string_buffer(1024)
    trace = None
    observer = Observation()
    worker = None
    rc = []

    def check(code):
        if code:
            raise c.WinError(code)

    @c.WINFUNCTYPE(None, ptr)
    def callback(record):
        try:
            if c.string_at(record + 24, 16) != PROVIDER:
                return
            eid = u16.from_address(record + 40).value
            if eid not in SCHEMA:
                return
            own = u32.from_address(record + 12).value == child.pid
            length = min(u16.from_address(record + 86).value,
                         65535 if eid == 245 else struct.calcsize(SCHEMA[eid][2]))
            if u16.from_address(record + 4).value & 0x20:
                if own:
                    observer.errors["32_bit_header"] += 1
                return
            data = ptr.from_address(record + 96).value
            if not data:
                if own:
                    observer.errors["empty_event"] += 1
                return
            observer.accept(eid, c.c_ubyte.from_address(record + 42).value, own, c.string_at(data, length), child.pid)
        except Exception:
            observer.errors["callback"] += 1

    check(adv.StartTraceW(c.byref(session), name, props))
    try:
        # Video memory and scheduling keywords. This session is transient.
        check(adv.EnableTraceEx2(session, PROVIDER, 1, 5, handle(0x841), handle(0), 5000, None))
        struct.pack_into("<Q", logfile, 8, c.addressof(name))
        struct.pack_into("<I", logfile, 28, 0x10000100)
        struct.pack_into("<Q", logfile, 424, c.cast(callback, ptr).value)
        consumer = adv.OpenTraceW(logfile)
        if consumer == 2**64 - 1:
            raise c.WinError(c.get_last_error())
        trace = handle(consumer)
        # Open the real-time consumer before launch. Drain buffered events
        # only after the child PID is known, including first-device events.
        with subprocess.Popen([str(path)], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                              stdin=subprocess.DEVNULL) as child:
            worker = threading.Thread(target=lambda: rc.append(
                adv.ProcessTrace(c.byref(trace), 1, None, None)), daemon=True)
            worker.start()
            try:
                output, _ = child.communicate(timeout=15)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                raise
        if child.returncode or not re.search(rb"(?m)^RGBA pixels=4096 mismatches=0 digest=e24025c5\r?$", output):
            raise RuntimeError("workload failed or unexpected readback")
    finally:
        stop = adv.ControlTraceW(session, None, props, 1)
        if worker:
            worker.join(timeout=6)
        if trace is not None:
            adv.CloseTrace(trace)
        check(stop)
    if rc != [0]:
        raise RuntimeError(f"ETW processing failed {rc}")
    for offset, label in ((88, "events_lost"), (96, "log_buffers_lost"), (100, "realtime_buffers_lost")):
        lost = u32.from_buffer(props, offset).value
        if lost:
            observer.errors[label] += lost
    counts = observer.summary()
    if any(not counts.get(key) for key in ("device", "allocation", "context", "queue_start")):
        observer.errors["missing_coverage"] += 1
    return observer


def decode_reference(report):
    """Accept only the known layout from this observer, never raw ETW events."""
    if report.get("schema") != REPORT_SCHEMA:
        raise ValueError("incompatible observation schema")
    if report.get("errors") != {} or not 0 < len(report.get("rows", [])) <= 4096:
        raise ValueError("incomplete reference")
    obs = Observation()
    for kind, *fields, count in report["rows"]:
        if (kind not in NAMES or len(fields) != len(NAMES[kind])
                or type(count) is not int or count <= 0
                or any(type(x) is not int or not 0 <= x < (1 << 64) for x in fields)):
            raise ValueError("malformed reference")
        key = (kind, *fields)
        if key in obs.rows:
            raise ValueError("duplicate histogram key")
        obs.rows[key] = count
    if obs.summary() != report.get("counts"):
        raise ValueError("reference count mismatch")
    return obs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--measure", type=Path, required=True)
    parser.add_argument("--sha256", required=True)
    destination = parser.add_mutually_exclusive_group()
    destination.add_argument("--pipe", action="store_true",
                             help="send a bounded reference histogram to an in-memory comparison pipe")
    destination.add_argument("--compare", action="store_true",
                             help="compare against the reference histogram from stdin")
    args = parser.parse_args()
    result = measure(args.measure, args.sha256)
    report = {"schema": REPORT_SCHEMA, "counts": result.summary(), "errors": dict(result.errors),
              "attribution": dict(result.attribution),
              "open_at_stop": {**{k: len(v) for k, v in result.active.items()},
                               "packets": len(result.packets), "dma": len(result.dma),
                               "progress": len(result.progress)}}
    if args.pipe and not result.errors:
        if sys.stdout.isatty():
            raise ValueError("provide a comparison pipe")
        report["workload_sha256"] = args.sha256.lower()
        report["rows"] = [[*row, n] for row, n in sorted(result.rows.items())]
    if args.compare and not result.errors:
        previous = json.loads(sys.stdin.buffer.read(2_000_000))
        if previous.get("workload_sha256") != args.sha256.lower():
            raise ValueError("different reference workload")
        reference = decode_reference(previous)
        report["differences"] = list(compare(reference, result))
    print(json.dumps(report, separators=(",", ":")))
    if result.errors:
        return 2
    return int(bool(report.get("differences")))


if __name__ == "__main__":
    sys.exit(main())
