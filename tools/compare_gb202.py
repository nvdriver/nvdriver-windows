"""Compare GB202 adapter queries with the checkout's Rust core.

By default run a CPU-only comparator test. --live requires the isolated
Windows test VM, a validated checkout, and a recorded test plan. Keep
driver settings constant. The software-scheduled 621.01 reference has
all five IDs advertised by this miniport. Coverage is limited to these queries. Firmware messages are outside its scope.

Output is newline-delimited JSON. Only differing offsets, public node
values, engine attributes, and totals leave the process. Exit 1 means
differences, 2 means incomplete, and 0 means all modeled queries matched.
"""

import argparse
import os
import ctypes as c
import json
from pathlib import Path
import shutil
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory

SIZE = 0xCDF8
HEADER = (0x4E564441, 0x10004, SIZE, 0x4E564B4D, 1)
COUNT = 0x77FF
TABLE = 0x7327
ROW = 40
ATTACH = 0x1D02
STEP = 0x110
CAPACITY = 31
ROOT = Path(__file__).resolve().parents[1]


def word(data, pos):
    return struct.unpack_from("<I", data, pos)[0]


def inventory(data):
    if len(data) != SIZE or struct.unpack_from("<5I", data) != HEADER:
        raise ValueError("Unexpected private response")
    count = word(data, COUNT)
    if not 1 <= count <= CAPACITY:
        raise ValueError("Invalid engine count")
    ids = {word(data, TABLE + ROW * i): i for i in range(count)}
    if len(ids) != count:
        raise ValueError("Duplicate engine ID")
    return ids


def fields(data, pos, public):
    if len(public) != 78 or word(public, 0) != pos:
        raise ValueError("Unexpected public node response")
    node = TABLE + pos * ROW
    start = ATTACH + pos * STEP
    return {
        "primary_mask": bytes([(word(data, 0x1CDB) >> pos) & 1]),
        "secondary_mask": bytes([(word(data, 0x1CDF) >> pos) & 1]),
        "attribute": data[0x1CE3 + pos : 0x1CE4 + pos],
        "attachment": data[start : start + STEP],
        "private_node": data[node : node + ROW],
        "public_node": public[4:],
    }


def compare(pair, emit, *, first_difference=False):
    """Return after the first mismatch if requested, retaining no matched rows."""
    if not first_difference:
        return _compare(pair, emit)

    class Mismatch(Exception):
        pass

    paired = 0

    def counted(*args):
        nonlocal paired
        replies = pair(*args)
        paired += 1
        return replies

    def check(event):
        emit(event)
        if "difference" in event:
            raise Mismatch

    try:
        return _compare(counted, check)
    except Mismatch:
        emit({"paired_queries": paired, "differences": 1, "stopped_at_first": True})
        return 1


def _compare(pair, emit):
    """pair(type, live ordinal, shadow ordinal) returns two volatile replies."""
    live, shadow = pair(0, 0, 0)
    real, port = inventory(live), inventory(shadow)
    differences = 0
    paired = 1

    def diff(tag, **changes):
        nonlocal differences
        differences += 1
        emit({"difference": tag, **changes})

    # Compare inventory-dependent areas separately, using engine ID.
    # Never print an opaque response or an address from an unknown field.
    end = ATTACH + STEP * CAPACITY
    ranges = ((0, 0x1CDB), (end, TABLE), (COUNT + 4, SIZE))
    offsets = [i for a, b in ranges for i in range(a, b) if live[i] != shadow[i]]
    if offsets:
        # Only named scalar fields may expose values. Keep all other
        # private bytes opaque, including UUIDs, pointers and padding.
        fields_changed = {
            name: [word(live, pos), word(shadow, pos)]
            for name, pos in (("bus_type", 0x20), ("fb_bus_width_bits", 0x24))
            if word(live, pos) != word(shadow, pos)
        }
        diff("other_private_bytes", offsets=offsets, live_shadow=fields_changed)
    for source, data, count in (("live", live, len(real)), ("shadow", shadow, len(port))):
        for start, stop in (
            (TABLE + ROW * count, COUNT),
            (0x1CE3 + count, ATTACH),
            (ATTACH + STEP * count, end),
        ):
            stale = [i for i in range(start, stop) if data[i] and live[i] != shadow[i]]
            if stale:
                diff("nonzero_unused_bytes", source=source, offsets=stale)
        for start in (0x1CDB, 0x1CDF):
            if (word(data, start) & (word(live, start) ^ word(shadow, start))) >> count:
                diff("unused_mask_bits", source=source, offset=start)

    for engine in sorted(real.keys() | port.keys()):
        a, b = real.get(engine), port.get(engine)
        if a is None or b is None:
            diff("absent_engine", engine=engine, absent="live" if a is None else "shadow")
            continue
        if a != b:
            diff("ordinal", engine=engine, live=a, shadow=b)
        first, second = pair(25, a, b)
        left, right = fields(live, a, first), fields(shadow, b, second)
        paired += 1
        for field, first in left.items():
            changed = [[i, x, y] for i, (x, y) in enumerate(zip(first, right[field], strict=True)) if x != y]
            if changed:
                diff(field, engine=engine, offset_live_shadow=changed)

    emit({"paired_queries": paired, "differences": differences, "other_private_bytes": len(offsets)})
    return int(bool(differences))


def self_test():
    def fixture(ids):
        block = bytearray(SIZE)
        struct.pack_into("<5I", block, 0, *HEADER)
        struct.pack_into("<I", block, COUNT, len(ids))
        for i, engine in enumerate(ids):
            struct.pack_into("<I", block, TABLE + ROW * i, engine)
            block[ATTACH + i * STEP] = engine
        return block

    def test(a, b):
        events = []

        def reply(kind, i, j):
            if kind == 0:
                return a, b
            return struct.pack("<I74x", i), struct.pack("<I74x", j)

        compare(reply, events.append)
        return [item["difference"] for item in events[:-1]]

    a = fixture([1, 11])
    b = fixture([11, 1])
    assert test(a, a) == []
    assert test(a, b) == ["ordinal", "ordinal"]
    events = []

    def stop_before_public_query(kind, *_):
        assert kind == 0
        return a, b

    assert compare(stop_before_public_query, events.append, first_difference=True) == 1
    assert [e.get("difference") for e in events] == ["ordinal", None]
    assert events[-1] == {"paired_queries": 1, "differences": 1, "stopped_at_first": True}
    events.clear()

    def equal(kind, i, j):
        assert i == j
        if not kind:
            return a, a
        row = struct.pack("<I74x", i)
        return row, row

    assert compare(equal, events.append, first_difference=True) == 0
    assert events == [{"paired_queries": 3, "differences": 0, "other_private_bytes": 0}]
    left = bytearray(a)
    struct.pack_into("<II", left, 0x20, 3, 512)
    left[0x280] = 0xBA
    events.clear()
    assert compare(lambda *_: (left, a), events.append, first_difference=True) == 1
    assert events[0] == {
        "difference": "other_private_bytes",
        "offsets": [0x20, 0x25, 0x280],
        "live_shadow": {"bus_type": [3, 0], "fb_bus_width_bits": [512, 0]},
    }
    b[ATTACH + 8] = 2
    assert test(a, b) == ["ordinal", "ordinal", "attachment"]
    b = fixture([1])
    b[ATTACH + STEP] = 1
    assert test(a, b) == ["nonzero_unused_bytes", "absent_engine"]
    b = fixture([1, 11])
    b[0x1CDF] = 4
    assert test(a, b) == ["unused_mask_bits"]
    b[ATTACH + 3 * STEP] = 3
    assert test(b, bytearray(b)) == []
    b = fixture([1, 11])
    b[0x127] = 8
    assert test(a, b) == ["other_private_bytes"]
    for invalid in (fixture([1, 1]), fixture([]), a[:-1], a + b"\0", bytes(SIZE)):
        try:
            test(a, invalid)
        except ValueError:
            continue
        raise AssertionError("Invalid inventory accepted")
    for invalid in (bytes(77), bytes(79), struct.pack("<I74x", 1)):
        try:
            fields(a, 0, invalid)
        except ValueError:
            continue
        raise AssertionError("Invalid public node response accepted")
    print("Comparator tests passed")


class Query(c.Structure):
    _fields_ = [
        ("adapter", c.c_uint32), ("kind", c.c_uint32),
        ("data", c.c_void_p), ("size", c.c_uint32),
    ]


def build_shadow(directory, *, test=False):
    if sys.platform != "win32" or c.sizeof(c.c_void_p) != 8:
        raise RuntimeError("Requires 64-bit Windows")
    manifest = directory / "Cargo.toml"
    manifest.write_text(
        '[package]\nname="gb202_shadow"\nversion="0.0.0"\nedition="2024"\n'
        '[[bin]]\nname="gb202_shadow"\npath='
        + json.dumps((ROOT / "tools/gb202_shadow.rs").as_posix())
        + '\n[dependencies]\nnv-win-core={path='
        + json.dumps((ROOT / "src/nvidia").as_posix()) + '}\nnv-win-abi={path='
        + json.dumps((ROOT / "src/common/abi").as_posix()) + '}\n', encoding="utf-8"
    )
    target = directory / "target"
    options = ["--quiet", "--offline", "--target-dir", target, "--manifest-path", manifest]
    if test:
        subprocess.run(["cargo", "test", *options], check=True, timeout=90, cwd=ROOT)
    subprocess.run(["cargo", "build", *options], check=True, timeout=90, cwd=ROOT)
    return target / "debug/gb202_shadow.exe"


def run_live(directory, first_difference=False):
    exe = build_shadow(directory)
    gdi = c.WinDLL("gdi32")

    def query(adapter, kind, size, index=0):
        data = c.create_string_buffer(size)
        struct.pack_into("<I", data, 0, index)
        req = Query(adapter, kind, c.addressof(data), size)
        status = gdi.D3DKMTQueryAdapterInfo(c.byref(req))
        if status:
            raise RuntimeError(f"Query {kind} failed with {status & 0xffffffff:#010x}")
        return data.raw

    # D3DKMT_ENUMADAPTERS, then KMTQAITYPE_ADAPTERTYPE and
    # KMTQAITYPE_PHYSICALADAPTERDEVICEIDS. Exclude display-only aliases.
    adapters = (c.c_uint32 * (1 + 16 * 5))()
    if gdi.D3DKMTEnumAdapters(c.byref(adapters)) or not 1 <= adapters[0] <= 16:
        raise RuntimeError("Could not enumerate adapters")
    indices = range(1, 1 + 5 * adapters[0], 5)
    try:
        matches = []
        for i in indices:
            handle = adapters[i]
            if query(handle, 15, 4)[0] & 0x45 != 1:
                continue
            if struct.unpack_from("<II", query(handle, 31, 28), 4) == (0x10DE, 0x2B85):
                matches.append(i)
        if len(matches) != 1:
            raise RuntimeError("Expected one GB202 render adapter")
        i = matches[0]
        luid = adapters[i + 1] | (adapters[i + 2] << 32)
        cmd = (
            "$d=@(Get-CimInstance Win32_VideoController | Where-Object "
            "{ $_.ConfigManagerErrorCode -eq 0 -and $_.PNPDeviceID -like 'PCI\\VEN_10DE&DEV_2B85*' }); "
            "if ($d.Count -ne 1) {exit 1}; "
            "(Get-PnpDeviceProperty -InstanceId $d[0].PNPDeviceID -KeyName DEVPKEY_Device_BusNumber).Data"
        )
        bus = int(subprocess.check_output(
            ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", cmd], timeout=12
        ))
        if not 1 <= bus <= 255:
            raise RuntimeError("Expected a nonzero PCI bus number")
        with subprocess.Popen([exe, str(bus << 8), str(luid)], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
            # Membership is an input for this cross-interface check only.
            # Never save the compact response or send it to the workload observer.
            compact = query(adapters[i], 0, 0x40D)
            child.stdin.write(struct.pack("<I", os.getpid()))
            child.stdin.write(compact[0x1C:0x2C])
            del compact

            def pair(kind, a, b):
                size = SIZE if kind == 0 else 78
                child.stdin.write(f"{kind} {size if kind == 0 else b}\n".encode("ascii"))
                child.stdin.flush()
                actual = query(adapters[i], kind, size, a)
                expected = child.stdout.read(size)
                if len(expected) != size:
                    raise RuntimeError("Incomplete shadow reply")
                return actual, expected

            try:
                rc = compare(
                    pair,
                    lambda event: print(json.dumps(event, separators=(",", ":")), flush=True),
                    first_difference=first_difference,
                )
                child.stdin.close()
                if child.wait(timeout=5):
                    raise RuntimeError("Shadow exited with an error")
                return rc
            finally:
                if child.poll() is None:
                    child.kill()
    finally:
        for i in indices:
            gdi.D3DKMTCloseAdapter(c.byref(c.c_uint32(adapters[i])))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--build-shadow", type=Path, metavar="EXE", help="Test and export the offline Rust responder")
    mode.add_argument("--live", action="store_true", help="Query one GB202 render adapter in the test VM")
    parser.add_argument("--first-difference", action="store_true", help="Stop at the first differing response field")
    args = parser.parse_args()
    if args.first_difference and not args.live:
        parser.error("--first-difference requires --live")
    if args.build_shadow:
        try:
            with TemporaryDirectory() as path:
                exe = build_shadow(Path(path), test=True)
                with args.build_shadow.open("xb") as dst, exe.open("rb") as src:
                    shutil.copyfileobj(src, dst)
        except Exception as error:
            print(f"Build failed. {error}", file=sys.stderr)
            sys.exit(2)
    elif not args.live:
        self_test()
    else:
        try:
            with TemporaryDirectory() as path:
                sys.exit(run_live(Path(path), args.first_difference))
        except Exception as error:
            print(f"Incomplete comparison. {error}", file=sys.stderr)
            sys.exit(2)
