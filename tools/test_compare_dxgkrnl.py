"""Synthetic x64 records. No Windows imports, GPU or ETW session required."""
import struct
import unittest
from compare_dxgkrnl import Observation, SCHEMA, compare, decode_reference


def record(obs, event, *fields, own=True, tail=b""):
    version, _, layout, _ = SCHEMA[event]
    obs.accept(event, version, own, struct.pack(layout, *fields) + tail, 100)


def create(obs, pid, device, handle, size=4096, own=True):
    record(obs, 33, pid, device, 88, 17, size, 4096, 2, 2, 2, 0, 3, 0x78000000, handle, own=own)


class DxgKrnl(unittest.TestCase):
    def test_aggregate_has_no_ids_and_links_system_teardown(self):
        a, b = Observation(), Observation()
        for obs, marker in [(a, 0xDEADC0DE), (b, 0xABCDEF01)]:
            create(obs, 100, marker + 2, marker)
            record(obs, 34, 0, 0, 0, 17, 4096, 4096, 2, 2, 2, 0, 3, 0x78000000, marker, own=False)
            self.assertFalse(obs.active["allocation"])
            self.assertEqual(obs.attribution["allocation_end_deferred"], 1)
            self.assertTrue(all(marker not in row for row in obs.rows))
        self.assertEqual(list(compare(a, b)), [])

    def test_parent_queue_joins_packets_and_handles_missing_child(self):
        obs = Observation()
        record(obs, 30, 1, 0, 1, 4096, 1, 0x590, 0, 0, 0, 7, 0, 0)
        record(obs, 422, 7, 0, 9, own=False)
        record(obs, 178, 9, 1, 4, 72, 0, 0, 0, 11, 12, 14, own=False)
        record(obs, 450, 9, 14, 11, 0, own=False)
        record(obs, 451, 9, 14, own=False)
        record(obs, 180, 88, 1, 4, 0, 0, 12, own=False)
        record(obs, 423, 7, 0, 9, own=False)
        self.assertFalse(obs.active["hw_queue"] or obs.packets or obs.progress)
        self.assertEqual(obs.rows[("hw_queue", 0)], 1)
        self.assertEqual(obs.rows[("queue_start", 1, 72, 0, 0, 0)], 1)
        self.assertEqual(obs.summary()["hw_progress"], 1)
        self.assertFalse(obs.errors)

    def test_unattributed_foreign_process_is_ignored(self):
        obs = Observation()
        create(obs, 200, 2, 3, own=False)
        record(obs, 451, 9, 40, own=False)
        self.assertFalse(obs.rows)
        self.assertFalse(obs.active["allocation"])

    def test_difference_is_multiplicity_sensitive_without_a_global_order(self):
        a, b = Observation(), Observation()
        create(a, 100, 11, 1)
        create(a, 100, 11, 2, 8192)
        create(b, 100, 44, 88, 8192)
        create(b, 100, 44, 89)
        self.assertFalse(list(compare(a, b)))
        create(b, 100, 44, 90, 8192)
        diff, = compare(a, b)
        self.assertEqual((diff["reference_count"], diff["observed_count"]), (1, 2))
        self.assertEqual(diff["fields"]["bytes"], 8192)

    def test_incomplete_records_cannot_be_compared(self):
        obs = Observation()
        obs.accept(33, 3, True, bytes(30), 100)
        obs.accept(33, 4, True, bytes(72), 100)
        record(obs, 245, 7, 1, 0, 3)
        self.assertEqual(sum(obs.errors.values()), 3)
        with self.assertRaises(ValueError):
            list(compare(Observation(), obs))
        with self.assertRaises(ValueError):
            decode_reference({"schema": 2, "errors": {}, "rows": [["queue_end", 3]], "counts": {}})

    def test_unpaired_stops_are_coverage_only(self):
        obs = Observation()
        record(obs, 176, 8, 1, 3, 4, 0)
        record(obs, 180, 8, 5, 4, 0, 0, 12)
        record(obs, 451, 8, 4)
        self.assertEqual(obs.attribution["dma_end_without_start"], 1)
        self.assertEqual(obs.attribution["queue_end_without_start"], 1)
        self.assertEqual(obs.attribution["progress_without_submission"], 1)
        self.assertFalse(list(compare(Observation(), obs)))

    def test_mismatched_stops_do_not_retire_a_pending_packet(self):
        obs = Observation()
        record(obs, 178, 9, 1, 4, 72, 0, 0, 0, 11, 12, 14)
        record(obs, 180, 88, 1, 5, 0, 0, 12, own=False)
        record(obs, 180, 88, 2, 4, 0, 0, 12, own=False)
        record(obs, 180, 88, 1, 4, 0, 0, 12, own=False)
        self.assertEqual(obs.attribution["queue_end_mismatch"], 2)
        self.assertEqual(obs.summary()["queue_end"], 1)
        self.assertEqual(obs.rows[("queue_end", 1, 0, 0)], 1)
        self.assertFalse(obs.packets)

    def test_system_completions_outlive_queue(self):
        obs = Observation()
        record(obs, 422, 7, 0, 9)
        record(obs, 450, 9, 14, 11, 0, own=False)
        record(obs, 175, 8, 9, 3, 10, 4, 0, own=False)
        record(obs, 423, 7, 0, 9, own=False)
        record(obs, 451, 9, 14, own=False)
        record(obs, 176, 8, 3, 10, 4, 0, own=False)
        self.assertFalse(obs.dma or obs.progress)
        self.assertEqual(obs.attribution["hw_progress_deferred"], 1)
        self.assertEqual(obs.rows[("dma_end", 3, 0)], 1)

    def test_reference_requires_matching_observer_schema(self):
        report = {"counts": {"hw_progress": 2}, "errors": {}, "rows": [["hw_progress", 2]]}
        with self.assertRaises(ValueError):
            decode_reference(report)
        report["schema"] = 2
        self.assertEqual(decode_reference(report).summary(), report["counts"])
        report["schema"] = 3
        with self.assertRaises(ValueError):
            decode_reference(report)

    def test_two_sync_forms_match_deferred_stops(self):
        obs = Observation()
        record(obs, 244, 1000, 3, 0, 10, 4, 44)
        record(obs, 245, 1000, 5, 0, 2, tail=struct.pack("<5Q", 10, 12, 9, 11, 45))
        record(obs, 180, 5000, 4, 5, 0, 0, 45, own=False)
        record(obs, 180, 5000, 7, 3, 0, 0, 44, own=False)
        self.assertFalse(obs.errors or obs.packets)
        self.assertEqual(obs.summary()["queue_end"], 2)
        self.assertEqual(obs.attribution["queue_end_mismatch"], 0)


if __name__ == "__main__":
    unittest.main()
