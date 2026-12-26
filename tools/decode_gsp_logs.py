#!/usr/bin/env python3
"""Decodes raw GSP-RM LibOS log rings dumped by nvdriver_wddm on a GSP init timeout.

The driver writes the three LibOS rings to:
    C:\\Windows\\Temp\\nvwin_gsplog_init.bin   (LOGINIT)
    C:\\Windows\\Temp\\nvwin_gsplog_intr.bin   (LOGINTR)
    C:\\Windows\\Temp\\nvwin_gsplog_rm.bin     (LOGRM)

Ring layout (matches `LibosLogCursor`): u64 put counter at +0, followed by a ring of u64
words. Each record is one u64 pointer to a `libosLogMetadata` struct inside the GSP-RM
firmware image, followed by `argumentCount` u64 arguments:

    struct libosLogMetadata { u64 filename; u64 format; u32 line; u8 argc; u8 level; }

The metadata and format strings live in the firmware ELF (`gsp_ga10x.bin`), either in its
own sections or in an ELF nested inside one of its sections. This tool maps every
allocated section / PT_LOAD segment it finds and resolves pointers against all of them.

Usage (Windows):
    py tools\\decode_gsp_logs.py --fw C:\\Windows\\System32\\drivers\\gsp_ga10x.bin
    py tools\\decode_gsp_logs.py --fw <gsp_ga10x.bin> --logs-dir <folder> --raw

Read-only: it never writes anything except to stdout.
"""

from __future__ import annotations

import argparse
import re
import struct
import sys
from dataclasses import dataclass
from pathlib import Path

LOG_NAMES = ("init", "intr", "rm")


@dataclass
class Region:
    origin: str
    name: str
    addr: int
    data: bytes

    def contains(self, addr: int, n: int = 1) -> bool:
        return self.addr <= addr and addr + n <= self.addr + len(self.data)


def parse_elf(blob: bytes, origin: str, depth: int = 0) -> tuple[list[Region], list[str]]:
    """Returns (regions, section_table_lines) for an ELF32/ELF64 little-endian image."""
    regions: list[Region] = []
    table: list[str] = []
    if blob[:4] != b"\x7fELF" or len(blob) < 0x34:
        return regions, table
    is64 = blob[4] == 2
    if blob[5] != 1:
        table.append(f"{origin}: big-endian ELF not supported")
        return regions, table
    try:
        if is64:
            (e_phoff, e_shoff) = struct.unpack_from("<QQ", blob, 0x20)
            (e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx) = struct.unpack_from(
                "<HHHHH", blob, 0x36
            )
        else:
            (e_phoff, e_shoff) = struct.unpack_from("<II", blob, 0x1C)
            (e_phentsize, e_phnum, e_shentsize, e_shnum, e_shstrndx) = struct.unpack_from(
                "<HHHHH", blob, 0x2A
            )
    except struct.error:
        return regions, table

    sections = []
    for i in range(e_shnum):
        off = e_shoff + i * e_shentsize
        if off + e_shentsize > len(blob):
            break
        if is64:
            name, typ, flags, addr, offset, size = struct.unpack_from("<IIQQQQ", blob, off)
        else:
            name, typ, flags, addr, offset, size = struct.unpack_from("<IIIIII", blob, off)
        sections.append((name, typ, flags, addr, offset, size))

    strtab = b""
    if 0 <= e_shstrndx < len(sections):
        _, _, _, _, so, ss = sections[e_shstrndx]
        strtab = blob[so : so + ss]

    def sname(idx: int) -> str:
        end = strtab.find(b"\0", idx)
        return strtab[idx:end].decode("ascii", "replace") if idx < len(strtab) else "?"

    for name_idx, typ, _flags, addr, offset, size in sections:
        name = sname(name_idx)
        table.append(
            f"{'  ' * depth}{origin}: {name:<28} type={typ:<3} addr=0x{addr:012x} "
            f"off=0x{offset:08x} size=0x{size:x}"
        )
        if typ == 8 or size == 0 or offset + size > len(blob):  # SHT_NOBITS / bogus
            continue
        data = blob[offset : offset + size]
        if addr:
            regions.append(Region(origin, name, addr, data))
        # Sections without an address are still useful as "offset 0" spaces for log ELFs.
        if "log" in name.lower():
            regions.append(Region(origin, name + "@0", 0, data))
        if depth < 2 and data[:4] == b"\x7fELF":
            sub_regions, sub_table = parse_elf(data, f"{origin}/{name}", depth + 1)
            regions.extend(sub_regions)
            table.extend(sub_table)

    for i in range(e_phnum):
        off = e_phoff + i * e_phentsize
        if off + e_phentsize > len(blob):
            break
        if is64:
            p_type, _flags, p_offset, p_vaddr, _paddr, p_filesz = struct.unpack_from(
                "<IIQQQQ", blob, off
            )
        else:
            p_type, p_offset, p_vaddr, _paddr, p_filesz = struct.unpack_from(
                "<IIIII", blob, off
            )
        if p_type == 1 and p_filesz and p_offset + p_filesz <= len(blob):
            regions.append(
                Region(origin, f"PT_LOAD@0x{p_vaddr:x}", p_vaddr, blob[p_offset : p_offset + p_filesz])
            )
    return regions, table


class Resolver:
    def __init__(self, regions: list[Region]):
        # Prefer logging sections first, then everything else.
        self.regions = sorted(regions, key=lambda r: (0 if "log" in r.name.lower() else 1))

    def read(self, addr: int, n: int) -> bytes | None:
        for r in self.regions:
            if r.contains(addr, n):
                o = addr - r.addr
                return r.data[o : o + n]
        return None

    def cstr(self, addr: int, limit: int = 512) -> str | None:
        for r in self.regions:
            if r.contains(addr):
                o = addr - r.addr
                end = r.data.find(b"\0", o, o + limit)
                if end < 0:
                    return None
                raw = r.data[o:end]
                if not raw or any(c < 0x09 or (0x0D < c < 0x20) or c > 0x7E for c in raw):
                    return None
                return raw.decode("ascii")
        return None

    def metadata(self, ptr: int):
        raw = self.read(ptr, 24)
        if raw is None:
            return None
        filename, fmt, line, argc, level = struct.unpack_from("<QQIBB", raw)
        if argc > 32:
            return None
        fmt_s = self.cstr(fmt)
        if fmt_s is None:
            return None
        return (self.cstr(filename) or "?", fmt_s, line, argc, level)


_FMT = re.compile(r"%([-+ #0]*)(\d+|\*)?(?:\.(\d+|\*))?(hh|h|ll|l|z|j|t|L)?([diouxXcspn%])")


def render(fmt: str, args: list[int], res: Resolver) -> str:
    it = iter(args)

    def nxt() -> int:
        return next(it, 0)

    def sub(m: re.Match) -> str:
        flags, width, prec, length, conv = m.groups()
        if conv == "%":
            return "%"
        if width == "*":
            width = str(nxt())
        if prec == "*":
            prec = str(nxt())
        v = nxt()
        # %s and %p carry 64-bit firmware addresses without a length modifier.
        # Only integer conversions take the int width.
        if conv in "spn":
            pass
        elif length not in ("ll", "l", "z", "j", "t"):
            v &= 0xFFFFFFFF
            if conv in "di" and v & 0x80000000:
                v -= 1 << 32
        elif conv in "di" and v & (1 << 63):
            v -= 1 << 64
        spec = "%" + (flags or "") + (width or "") + (("." + prec) if prec else "")
        if conv == "s":
            s = res.cstr(v)
            return (spec + "s") % (s if s is not None else f"<str@0x{v:x}>")
        if conv == "c":
            return chr(v & 0xFF) if 0x20 <= (v & 0xFF) < 0x7F else "?"
        if conv == "p":
            return f"0x{v:x}"
        if conv == "n":
            return ""
        if conv == "u":
            return (spec + "d") % (v & ((1 << 64) - 1))
        return (spec + conv) % v

    try:
        return _FMT.sub(sub, fmt).rstrip("\n")
    except (TypeError, ValueError):
        return fmt.rstrip("\n") + "  args=" + " ".join(f"0x{a:x}" for a in args)


def ring_words(blob: bytes) -> tuple[int, list[int]]:
    if len(blob) < 16:
        return 0, []
    put = struct.unpack_from("<Q", blob, 0)[0]
    n = (len(blob) - 8) // 8
    words = list(struct.unpack_from(f"<{n}Q", blob, 8))
    if put <= n:
        return put, words[:put]
    start = put % n
    return put, words[start:] + words[:start]


def decode(name: str, blob: bytes, res: Resolver, raw: bool) -> None:
    put, words = ring_words(blob)
    print(f"\n===== LOG{name.upper()}  put={put}  words={len(words)} =====")
    if not words:
        print("(empty)")
        return
    i = 0
    decoded = unresolved = 0
    while i < len(words):
        md = res.metadata(words[i])
        if md is None:
            unresolved += 1
            if raw:
                print(f"  [{i:5d}] ?? 0x{words[i]:016x}")
            i += 1
            continue
        filename, fmt, line, argc, level = md
        args = words[i + 1 : i + 1 + argc]
        short = filename.replace("\\", "/").rsplit("/", 1)[-1]
        print(f"  [{i:5d}] L{level} {short}:{line}: {render(fmt, args, res)}")
        decoded += 1
        i += 1 + argc
    print(f"-- {decoded} records decoded, {unresolved} unresolved words")
    if decoded == 0:
        print("   First 32 raw words (send these if nothing decoded):")
        for j in range(0, min(32, len(words)), 4):
            print("   " + " ".join(f"{w:016x}" for w in words[j : j + 4]))


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--fw", required=True, help="GSP-RM firmware ELF (gsp_ga10x.bin) the driver loaded")
    ap.add_argument("--logs-dir", default=r"C:\Windows\Temp", help="Folder holding nvwin_gsplog_*.bin")
    ap.add_argument("--raw", action="store_true", help="Also print words that did not resolve")
    ap.add_argument("--sections", action="store_true", help="Print the firmware section table")
    args = ap.parse_args()

    fw = Path(args.fw).read_bytes()
    print(f"Firmware: {args.fw}  size={len(fw)}  head={fw[:8].hex()}")
    regions, table = parse_elf(fw, "fw")
    if args.sections or not regions:
        print("\n".join(table) if table else "(no ELF section table parsed)")
    if not regions:
        print(
            "No mappable sections found: please report this output so the decoder can be adapted.",
            file=sys.stderr,
        )
        return 2
    print(f"Mapped {len(regions)} regions from the firmware image.")
    res = Resolver(regions)

    found = False
    for name in LOG_NAMES:
        p = Path(args.logs_dir) / f"nvwin_gsplog_{name}.bin"
        if not p.exists():
            print(f"\n(missing {p})")
            continue
        found = True
        decode(name, p.read_bytes(), res, args.raw)
    if not found:
        print("No nvwin_gsplog_*.bin files found. Did the driver hit GspInitTo with the new build?")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
