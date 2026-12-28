"""Synthetic R620 queues, without a running driver, firmware or physical memory."""

from itertools import permutations
import struct
import unittest

import compare_gpu_messages as gpu


def packet(sequence, rx=0, fn=0x4C, op=0x20800101, extra=0, status=0):
    size = 96 + extra
    header = [gpu.SEEN if rx else gpu.MCTP, size, 1, 0x2510DE7E, 0, 0]
    rpc = [0x3000000, gpu.VRPC, size - 24, fn, 0 if rx else 0xFFFFFFFF, 0, sequence, 0]
    return struct.pack(
        "<24I", *header, *rpc, 0xDEADBEEF, 0x12345678, op, status, extra, 0, 0, 0, 0, 0
    ) + bytes(extra)


class FakePair:
    def __init__(self, rx=128):
        self.n = [63, rx - 1]
        pages = [0x1000 + i * 0x3000 for i in range(65 + rx)]
        self.headers = [pages[1], pages[65]]
        self.rings = [pages[2:65], pages[66:]]
        self.memory = {p: bytearray(4096) for p in pages}
        struct.pack_into(f"<{len(pages)}Q", self.memory[4096], 0, *pages)
        for p, n in zip(self.headers, self.n, strict=True):
            struct.pack_into("<5I", self.memory[p], 0, 2, (n + 1) * 4096, 4096, n, 4096)
        self.layout = gpu.discover(self.read, 4096)

    def read(self, addr, size):
        return bytes(self.memory[addr][:size])

    def put(self, direction, cursor, data):
        for i in range(0, len(data), 4096):
            page = self.rings[direction][
                ((cursor + i // 4096) & 0xFFFFFFFF) % self.n[direction]
            ]
            self.memory[page][:4096] = data[i : i + 4096].ljust(4096, b"\0")

    def visit(self, old, new, end=None):
        return list(self.layout.drain(self.read, old, new, lambda: end or new))


class Messages(unittest.TestCase):
    def test_independent_sizes_and_wrap(self):
        for rx in [64, 128]:
            a = FakePair(rx)
            self.assertEqual(a.layout.capacity, (63, rx - 1))
            for i, j in enumerate(a.n):
                a.put(i, j - 1, packet(23, i, extra=5000))
            x, y = [n - 1 for n in a.n]
            frames = a.visit((x, y), (x + 2, x + 2, y + 2, y + 2))
            self.assertEqual(
                frames, [(0, packet(23, extra=5000)), (1, packet(23, 1, extra=5000))]
            )

    def test_reused_slot_and_u32_rollover(self):
        a = FakePair()
        a.put(0, 0xFFFFFFFF, packet(0))
        for _ in range(2):
            self.assertEqual(a.visit((0xFFFFFFFF, 5), (0, 0, 5, 5)), [(0, packet(0))])
        self.assertEqual(a.visit((0, 5), (1, 0, 5, 5)), [])

    def test_overrun_unstable_tail_and_generation(self):
        a = FakePair()
        a.put(0, 0, packet(1))
        for sample, end in [
            ((64, 64, 0, 0), None),
            ((1, 2, 0, 0), None),
            ((1, 1, 0, 0), (64, 64, 0, 0)),
            ((1, 1, 0, 0), (0, 0, 0, 0)),
        ]:
            with self.assertRaises(gpu.Gap):
                a.visit((0, 0), sample, end)
        a.memory[4096][8] ^= 1
        with self.assertRaises(gpu.Gap):
            a.visit((0, 0), (1, 1, 0, 0))

    def test_bad_layout(self):
        a = FakePair()
        a.memory[a.headers[1]][12] ^= 1
        with self.assertRaises(gpu.Gap):
            gpu.discover(a.read, 4096)
        a = FakePair()
        a.memory[4096][24:32] = a.memory[4096][32:40]
        with self.assertRaises(gpu.Gap):
            gpu.discover(a.read, 4096)

    def test_incomplete_and_unseen(self):
        a = FakePair()
        for data in [packet(0, 1, extra=5000), packet(0, 0), b""]:
            a.put(1, 0, data)
            with self.assertRaises(gpu.Gap):
                a.visit((0, 0), (0, 0, 1, 1))

    def test_pairing_and_diff(self):
        left = gpu.Window()
        right = gpu.Window()
        for i in range(2):
            left.accept(1, packet(i, 1))
            left.accept(0, packet(i))
            right.accept(0, packet(9 + i))
            right.accept(1, packet(9 + i, 1, status=7))
        self.assertEqual(left.coverage["paired"], 2)
        self.assertEqual(left.coverage["sampled_reply_first"], 2)
        self.assertEqual(gpu.compare(left, left), [])
        diffs = gpu.compare(left, right)
        self.assertEqual(len(diffs), 2)
        self.assertEqual(sum(item["observed"] for item in diffs), 2)
        self.assertNotIn(str(0xDEADBEEF), repr(diffs))
        self.assertNotIn(str(0x12345678), repr(diffs))

    def test_unpaired_mismatch_and_duplicate(self):
        for side in [0, 1]:
            a = gpu.Window()
            a.accept(side, packet(8, side))
            with self.assertRaises(gpu.Gap):
                gpu.compare(a, a)
            with self.assertRaises(gpu.Gap):
                a.accept(side, packet(8, side))
        a = gpu.Window()
        a.accept(0, packet(8))
        with self.assertRaises(gpu.Gap):
            a.accept(1, packet(8, 1, op=1))

    def test_allocation_and_free_identity(self):
        a = gpu.Window()
        for fn in (0x67, 0xA):
            for direction in (0, 1):
                data = bytearray(packet(0, direction, fn=fn, op=72))
                if fn == 0x67:
                    struct.pack_into("<4I", data, 68, 0xCA6F, 0, 8, 2)
                a.accept(direction, data)
        a.validate()
        self.assertEqual(a.coverage["paired"], 2)
        self.assertEqual(a.coverage["nonzero_result"], 0)

    def test_event_and_limits(self):
        a = gpu.Window(limit=3)
        a.accept(0, packet(0))
        a.accept(1, packet(0, 1, fn=0x1004))
        a.accept(1, packet(0, 1))
        a.validate()
        self.assertEqual(a.coverage["event_range"], 1)
        with self.assertRaises(gpu.Gap):
            a.accept(0, packet(2))
        with self.assertRaises(gpu.Gap):
            a.validate()
        for fn in (0x1000, 0x102E, 0x47):
            with self.assertRaises(gpu.Gap):
                gpu.Window().accept(1, packet(0, 1, fn=fn))

    def test_private_result_is_not_control_status(self):
        a, b = gpu.Window(), gpu.Window()
        for change, window in enumerate([a, b]):
            window.accept(0, packet(0))
            data = bytearray(packet(0, 1))
            struct.pack_into("<I", data, 44, change)
            window.accept(1, data)
        self.assertEqual(gpu.compare(a, b), [])
        self.assertEqual(b.coverage["private_result_nonzero"], 1)

    def test_cursor_alias_on_rollover(self):
        a = FakePair()
        with self.assertRaises(gpu.Gap):
            a.visit((0xFFFFFFFC, 0), (1, 1, 0, 0))

    def test_reply_owner_change(self):
        a = gpu.Window()
        a.accept(0, packet(1))
        changed = bytearray(packet(1, 1))
        changed[56] ^= 1
        with self.assertRaises(gpu.Gap):
            a.accept(1, changed)

    def test_uncertain_data(self):
        for off, value in [(28, 1), (32, 5000), (4, 50), (8, 0)]:
            data = bytearray(packet(0))
            struct.pack_into("<I", data, off, value)
            with self.assertRaises(gpu.Gap):
                gpu.Window().accept(0, data)
        with self.assertRaises(gpu.Gap):
            gpu.compare(gpu.Window(), gpu.Window())


class Order(unittest.TestCase):
    @staticmethod
    def window(tx=(1, 2), rx=(1, 0, 2), offset=0, reply_first=False, identical=False):
        w = gpu.Window(ordered=True)
        for side in ([1, 0] if reply_first else [0, 1]):
            for i in (tx, rx)[side]:
                fn = 0x1003 if i == 0 else 0x4C
                op = 0x20800100 + (1 if identical else i)
                w.accept(side, packet(i + offset, side, fn=fn, op=op))
        return w

    def test_direction_and_event_order(self):
        for other, stream, first in [
            (self.window(tx=(2, 1)), "tx", 0),
            (self.window(rx=(2, 0, 1)), "rx", 0),
            (self.window(rx=(1, 2, 0)), "rx", 1),
        ]:
            baseline = self.window()
            self.assertEqual(gpu.compare(baseline, other), [])
            (row,) = gpu.compare_order(baseline, other)
            self.assertEqual((row["stream"], row["first"]), (stream, first))
            self.assertEqual(row["kind"], "reordered")
            self.assertEqual(row["positions"], 2)
            self.assertNotIn(str(0xDEADBEEF), repr(row))
            self.assertNotIn(str(0x12345678), repr(row))
            self.assertEqual(gpu.compare(baseline, other), [])
            with self.assertRaises(gpu.Gap):
                gpu.compare_order(baseline, other)

    def test_pairing_of_indistinguishable_replies(self):
        a = self.window(identical=True)
        b = self.window(rx=(2, 0, 1), offset=99, reply_first=True, identical=True)
        self.assertEqual(gpu.compare(a, b), [])
        (row,) = gpu.compare_order(a, b)
        self.assertEqual(row["stream"], "reply_to_request")
        self.assertEqual((row["expected"], row["observed"]), (0, 1))

    def test_sampling_and_local_numbers(self):
        a = self.window(offset=50)
        b = self.window(offset=1000, reply_first=True)
        self.assertEqual(gpu.compare_order(a, b), [])
        self.assertEqual(b.coverage["sampled_reply_first"], 2)
        c, d = gpu.Window(ordered=True), gpu.Window(ordered=True)
        for i in (7, 42):
            c.accept(0, packet(0, op=i))
            c.accept(1, packet(0, 1, op=i))
            d.accept(1, packet(i, 1, op=i))
            d.accept(0, packet(i, op=i))
        self.assertEqual(gpu.compare_order(c, d), [])

    def test_missing_event_is_not_a_permutation(self):
        a = self.window(rx=(1, 2, 0))
        b = self.window(rx=(1, 2))
        (row,) = gpu.compare_order(a, b)
        self.assertEqual((row["stream"], row["first"]), ("rx", 2))
        self.assertEqual(row["kind"], "changed")
        self.assertIsNone(row["observed"])
        self.assertEqual(len(gpu.compare(a, b)), 1)

    def test_order_rejects_incomplete_and_histogram_only(self):
        a = self.window()
        a.accept(0, packet(3))
        with self.assertRaises(gpu.Gap):
            gpu.compare_order(a, self.window())
        b = gpu.Window()
        b.accept(0, packet(0))
        b.accept(1, packet(0, 1))
        with self.assertRaises(gpu.Gap):
            gpu.compare_order(b, self.window())

    def test_all_samplings_of_three_pairs_and_one_event(self):
        matched = 0
        for sample in permutations((1, 2, 3, -1, -2, -3, 0)):
            a = self.window(tx=(1, 2, 3), rx=(1, 0, 2, 3))
            b = gpu.Window(ordered=True)
            for value in sample:
                rx = int(value <= 0)
                fn = 0x1003 if value == 0 else 0x4C
                b.accept(rx, packet(40 + abs(value), rx, fn, 0x20800100 + abs(value)))
            self.assertEqual(gpu.compare(a, b), [])
            expected = []
            if [v for v in sample if v > 0] != [1, 2, 3]:
                expected.append("tx")
            if [v for v in sample if v <= 0] != [-1, 0, -2, -3]:
                expected.append("rx")
            changes = gpu.compare_order(a, b)
            self.assertEqual([row["stream"] for row in changes], expected)
            matched += not changes
        # Each choice of three TX positions preserves one valid interleaving.
        self.assertEqual(matched, 35)

    def test_order_limit_and_poisoning(self):
        with self.assertRaises(gpu.Gap):
            gpu.Window(limit=65537, ordered=True)
        a = gpu.Window(limit=2, ordered=True)
        a.accept(0, packet(0))
        a.accept(1, packet(0, 1))
        with self.assertRaises(gpu.Gap):
            a.accept(1, packet(0, 1, fn=0x1003))
        with self.assertRaises(gpu.Gap):
            gpu.compare_order(a, self.window())


if __name__ == "__main__":
    unittest.main()
