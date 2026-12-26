#!/usr/bin/env python3
"""Offline tests for tools/decode_gsp_logs.py format rendering."""

from __future__ import annotations

import unittest

import decode_gsp_logs as dec


class FakeResolver:
    def __init__(self, strings: dict[int, str]) -> None:
        self.strings = strings

    def cstr(self, ptr: int):
        return self.strings.get(ptr)


class RenderTests(unittest.TestCase):
    def test_pointers_and_strings_keep_all_64_bits(self) -> None:
        high = 0x0000_0001_2345_6780
        res = FakeResolver({high: "gr"})
        self.assertEqual(dec.render("%s at %p", [high, high], res), "gr at 0x123456780")

    def test_unmodified_integers_still_use_the_int_width(self) -> None:
        res = FakeResolver({})
        self.assertEqual(dec.render("%d %u %x", [0xFFFF_FFFF_FFFF_FFFF, 0x1_0000_0002, 0x1_0000_00AB], res), "-1 2 ab")
        self.assertEqual(dec.render("%llx %lld", [0x1_0000_00AB, 0xFFFF_FFFF_FFFF_FFFE], res), "1000000ab -2")


if __name__ == "__main__":
    unittest.main()
