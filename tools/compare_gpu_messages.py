"""Passive R620 comparison primitives. No hardware access or transcript writer.

The caller supplies an authorized DMA reader, already resolved addresses, and
a read-only cursor sampler. See compare_gpu_messages.md for coverage limits.
"""

import struct
from collections import Counter
from dataclasses import InitVar, dataclass, field

PAGE = 4096
MASK = 0xFFFFFFFF
MCTP = 0x4D435450
SEEN = 0x5345454E
VRPC = 0x43505256


class Gap(ValueError):
    """An observation cannot be used for comparison."""


def require(test, reason):
    if not test:
        raise Gap(reason)


def word(data, offset):
    require(0 <= offset <= len(data) - 4, "truncated word")
    return struct.unpack_from("<I", data, offset)[0]


def exact(read, address, size):
    result = bytes(read(address, size))
    require(len(result) == size, "short DMA read")
    return result


def index(cursor, offset, count):
    return ((cursor + offset) & MASK) % count


def positions(old, sample, capacity):
    require(len(old) == 2 and len(sample) == 4, "expected two cursor pairs")
    require(all(0 <= v <= MASK for v in (*old, *sample)), "invalid cursor")
    result = []
    for i, n in enumerate(capacity):
        head, tail = sample[2 * i : 2 * i + 2]
        produced = (head - old[i]) & MASK
        consumed = (tail - old[i]) & MASK
        require(consumed <= produced <= n, "overrun or inconsistent cursors")
        # At u32 rollover the same physical slot can reappear before n steps.
        require(
            len({index(old[i], j, n) for j in range(produced)}) == produced,
            "aliased slots at counter wrap",
        )
        result.extend((produced, consumed))
    return result


def read_frame(read, direction, ring, cursor, remaining):
    def chunk(j, length):
        return exact(read, ring[index(cursor, j, len(ring))], length)

    prefix = chunk(0, 16)
    require(
        word(prefix, 0) == (SEEN if direction else MCTP),
        "invalid publication marker",
    )
    size = word(prefix, 4)
    require(24 <= size <= 65536, "invalid transport length")
    pages = (size + PAGE - 1) // PAGE
    require(pages <= remaining, "incomplete message")

    def copy():
        return b"".join(chunk(j, min(PAGE, size - j * PAGE)) for j in range(pages))

    data = copy()
    require(data[:16] == prefix and data == copy(), "unstable slot")
    return data, pages


@dataclass(frozen=True, repr=False)
class Layout:
    rings: tuple
    evidence: tuple

    @property
    def capacity(self):
        return tuple(map(len, self.rings))

    def verify(self, read):
        for addr, value in self.evidence:
            require(exact(read, addr, len(value)) == value, "queue generation changed")

    def drain(self, read, old, sample, resample):
        """Read through sampled *tails*. Validate the whole batch before delivery."""
        counts = positions(old, sample, self.capacity)
        self.verify(read)
        batch = []
        for direction, ring in enumerate(self.rings):
            cursor = old[direction]
            remaining = counts[2 * direction + 1]
            while remaining:
                data, pages = read_frame(read, direction, ring, cursor, remaining)
                batch.append((direction, data))
                remaining -= pages
                cursor = (cursor + pages) & MASK
        after = positions(old, resample(), self.capacity)
        require(all(x <= y for x, y in zip(counts, after, strict=True)), "cursor regression")
        self.verify(read)
        return batch


def discover(read, table):
    """Validate the one-table-page, 256 KiB TX, page-aligned RX subset.

    The table itself and both independent descriptors must corroborate the
    layout. An optional firmware boot descriptor is not evidence of liveness.
    """
    require(table > 0 and table % PAGE == 0, "unaligned table")
    prefix = exact(read, table, 66 * 8)
    require(
        struct.unpack_from("<Q", prefix)[0] == table, "table is not self-referencing"
    )
    tx, rx = (struct.unpack_from("<Q", prefix, 8 * i)[0] for i in (1, 65))
    require(all(v and v % PAGE == 0 for v in (tx, rx)), "bad header address")
    ht = exact(read, tx, 20)
    require(struct.unpack("<5I", ht) == (2, 64 * PAGE, PAGE, 63, PAGE), "TX geometry")
    hr = exact(read, rx, 20)
    version, size, stride, available, offset = struct.unpack("<5I", hr)
    require(version & 65535 == 2 and stride == PAGE and offset == PAGE, "RX layout")
    require(
        16 * PAGE <= size <= (512 - 65) * PAGE
        and size % PAGE == 0
        and available == size // PAGE - 1,
        "RX geometry",
    )
    n = 65 + size // PAGE
    raw = exact(read, table, n * 8)
    require(raw.startswith(prefix), "moving table")
    pages = struct.unpack(f"<{n}Q", raw)
    require(
        len(set(pages)) == n and all(p and p % PAGE == 0 for p in pages),
        "invalid DMA page",
    )
    return Layout((pages[2:65], pages[66:]), ((table, raw), (tx, ht), (rx, hr)))


@dataclass
class Window:
    """One complete observation interval. Optional order data survives until compare_order."""

    limit: int = 65536
    coverage: Counter = field(default_factory=Counter)
    buckets: Counter = field(default_factory=Counter, repr=False)
    pending: dict = field(default_factory=dict, repr=False)
    invalid: bool = False
    ordered: InitVar[bool] = False
    _order: dict = field(default_factory=dict, init=False, repr=False)

    def __post_init__(self, ordered):
        require(0 < self.limit <= 65536, "invalid window bound")
        if ordered:
            self._order = {"tx": [], "rx": [], "reply_to_request": []}

    def accept(self, direction, data):
        try:
            self._accept(direction, data)
        except Gap:
            self.invalid = True
            raise

    def _accept(self, direction, data):
        require(not self.invalid, "invalid window")
        require(direction in (0, 1), "bad direction")
        require(self.coverage["messages"] < self.limit, "window exhausted")
        require(
            24 <= len(data) <= 65536 and word(data, 4) == len(data), "transport bounds"
        )
        require(word(data, 0) == (SEEN if direction else MCTP), "invalid marker")
        require(
            word(data, 8) & 15 == 1 and word(data, 12) & 0xFFFFFF == 0x10DE7E,
            "vendor header",
        )
        self.coverage["messages"] += 1
        subtype = data[15]
        require(subtype == 0x25, "unsupported transport subtype")
        require(
            word(data, 24) == 0x03000000 and word(data, 28) == VRPC,
            "unsupported framing",
        )
        require(
            word(data, 32) == len(data) - 24 and len(data) >= 56,
            "fragment or invalid length",
        )
        fn, result, secondary, seq = struct.unpack_from("<4I", data, 36)
        require(fn != 0x47, "continued RPC is not independently comparable")
        if direction and 0x1003 <= fn <= 0x102D:
            self.coverage["event_range"] += 1
            event = ("event", fn, len(data))
            self.buckets[event] += 1
            if self._order:
                self._order["rx"].append(event)
                self._order["reply_to_request"].append(None)
            return
        require(fn < 0x1000, "unclassified high function")
        op, status, flags = 0, -1, 0
        if fn == 0x4C:
            require(len(data) >= 96, "control header")
            op, status, size, flags = struct.unpack_from("<4I", data, 64)
            require(0 <= size <= len(data) - 96, "control parameter length")
        elif fn == 0x67:
            require(len(data) >= 88, "allocation header")
            op, status, size = struct.unpack_from("<3I", data, 68)
            flags = word(data, 80)
            require(size <= len(data) - 88, "allocation parameter length")
        elif fn == 0xA:
            status = word(data, 68)
        else:
            self.coverage["other_rpc"] += 1
        identity = bytes(
            data[56:64] if fn == 0x4C else data[56:68] if fn in (0x67, 0xA) else b""
        )
        here = (op, len(data), result, secondary, status, flags, identity)
        key = (fn, seq)
        self.coverage["rx" if direction else "tx"] += 1
        # Positions belong to a single queue. Sampling across rings can
        # expose either side first, so fill in the RX link only after pairing.
        pos = None
        if self._order:
            stream = self._order["rx" if direction else "tx"]
            pos = len(stream)
            shape = ("rpc", fn, op, len(data), flags)
            if direction:
                shape += (result, status)
                self._order["reply_to_request"].append(None)
            stream.append(shape)
        if key not in self.pending:
            self.pending[key] = (direction, here, pos)
            return
        first, other, old_pos = self.pending.pop(key)
        require(first != direction, "duplicate unpaired identity")
        tx, rx = (other, here) if direction else (here, other)
        require(tx[0] == rx[0], "control or class changed")
        require(tx[6] == rx[6], "RPC owner changed")
        if self._order:
            tx_pos, rx_pos = (old_pos, pos) if direction else (pos, old_pos)
            self._order["reply_to_request"][rx_pos] = tx_pos
        self.coverage["paired"] += 1
        self.coverage["sampled_reply_first"] += first
        if rx[2] or rx[4] > 0:
            self.coverage["nonzero_result"] += 1
        if rx[3]:
            self.coverage["private_result_nonzero"] += 1
        # Keep the raw result and inner field separate. Neither implies the
        # caller saw that status. +14 is private and excluded from comparison.
        self.buckets[("rpc", fn, op, tx[1], tx[5], rx[1], rx[2], rx[4], rx[5])] += 1

    def validate(self):
        require(not self.invalid and not self.pending, "incomplete window")
        require(self.coverage["paired"] > 0, "no paired traffic")


def compare(reference, observed):
    """Compare aggregate message shapes only. No request IDs, addresses or payloads."""
    for w in (reference, observed):
        w.validate()
    return [
        {"shape": k, "expected": reference.buckets[k], "observed": observed.buckets[k]}
        for k in sorted(reference.buckets.keys() | observed.buckets.keys())
        if reference.buckets[k] != observed.buckets[k]
    ]


def compare_order(reference, observed):
    """Consume the two bounded order samples. Histograms remain available."""
    changes = []
    try:
        for w in (reference, observed):
            w.validate()
            require(w._order, "no order evidence")
            events = w.coverage["event_range"]
            require(
                len(w._order["tx"]) == w.coverage["paired"]
                and len(w._order["rx"]) == w.coverage["paired"] + events
                and w._order["reply_to_request"].count(None) == events,
                "incomplete order evidence",
            )
        for name in ("tx", "rx", "reply_to_request"):
            # Compare the positional links only when both sequences of
            # message shapes align. Insertions otherwise renumber the links.
            if name == "reply_to_request" and changes:
                break
            left, right = reference._order[name], observed._order[name]
            if left == right:
                continue
            common = min(len(left), len(right))
            first = next((i for i in range(common) if left[i] != right[i]), common)
            positions = abs(len(left) - len(right)) + sum(
                a != b for a, b in zip(left, right, strict=False)
            )
            changes.append(
                {
                    "stream": name,
                    "kind": "reordered" if Counter(left) == Counter(right) else "changed",
                    "positions": positions,
                    "first": first,
                    "expected": left[first] if first < len(left) else None,
                    "observed": right[first] if first < len(right) else None,
                }
            )
        return changes
    finally:
        for w in (reference, observed):
            w._order.clear()
