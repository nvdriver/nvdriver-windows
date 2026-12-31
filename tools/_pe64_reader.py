"""Clean-room PE32+ binary reader for nvdriver-windows kernel hygiene checks.

Mirrors `nvdriver/tools/_elf64_reader.py` for Windows PE32+ `.sys` modules.
"""

from __future__ import annotations

import struct
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional


IMAGE_FILE_MACHINE_AMD64 = 0x8664
PE32_PLUS_MAGIC = 0x20B
IMAGE_SUBSYSTEM_NATIVE = 1

DLL_CHAR_HIGH_ENTROPY_VA = 0x0020
DLL_CHAR_DYNAMIC_BASE = 0x0040
DLL_CHAR_FORCE_INTEGRITY = 0x0080
DLL_CHAR_NX_COMPAT = 0x0100
DLL_CHAR_GUARD_CF = 0x4000


@dataclass(frozen=True)
class PeSection:
    name: str
    virtual_size: int
    virtual_address: int
    raw_size: int
    raw_offset: int
    characteristics: int


@dataclass(frozen=True)
class Pe64Image:
    path: Path
    size: int
    machine: int
    magic: int
    subsystem: int
    dll_characteristics: int
    entry_rva: int
    image_base: int
    sections: List[PeSection]
    imports: Dict[str, List[str]]


def _bytes_at(data: bytes, rva: int, sections: List[PeSection]) -> bytes:
    """What the file holds from `rva` to the end of its section, and nothing behind that."""
    for sec in sections:
        start, end = rva - sec.virtual_address, min(sec.virtual_size, sec.raw_size)
        if 0 <= start < end:
            return data[sec.raw_offset + start : sec.raw_offset + end]
    return b""


def _name_at(data: bytes, rva: int, sections: List[PeSection]) -> Optional[str]:
    name, end, _ = _bytes_at(data, rva, sections).partition(b"\x00")
    return name.decode("ascii", errors="replace") if end else None


def parse_pe64(path: Path) -> Pe64Image:
    data = path.read_bytes()
    if len(data) < 0x100 or data[:2] != b"MZ":
        raise ValueError(f"{path}: missing MZ header")

    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    if pe_off + 24 > len(data) or data[pe_off : pe_off + 4] != b"PE\x00\x00":
        raise ValueError(f"{path}: missing PE signature")

    machine, num_sections, _, _, _, opt_hdr_size, _ = struct.unpack_from(
        "<HHIIIHH", data, pe_off + 4
    )
    opt_off = pe_off + 24
    if opt_off + opt_hdr_size > len(data) or opt_hdr_size < 112:
        raise ValueError(f"{path}: truncated optional header")

    magic = struct.unpack_from("<H", data, opt_off)[0]
    if magic != PE32_PLUS_MAGIC:
        raise ValueError(f"{path}: expected PE32+ magic 0x20b, got 0x{magic:x}")

    entry_rva = struct.unpack_from("<I", data, opt_off + 16)[0]
    image_base = struct.unpack_from("<Q", data, opt_off + 24)[0]
    subsystem, dll_characteristics = struct.unpack_from("<HH", data, opt_off + 68)
    num_rva_and_sizes = struct.unpack_from("<I", data, opt_off + 108)[0]

    sec_off = opt_off + opt_hdr_size
    sections: List[PeSection] = []
    for i in range(num_sections):
        off = sec_off + i * 40
        raw_name, vsize, vaddr, rsize, roff, _, _, _, _, chars = struct.unpack_from(
            "<8sIIIIIIHHI", data, off
        )
        name = raw_name.split(b"\x00", 1)[0].decode("ascii", errors="replace")
        sections.append(PeSection(name, vsize, vaddr, rsize, roff, chars))

    imports: Dict[str, List[str]] = {}
    if num_rva_and_sizes > 1:
        imp_rva, imp_size = struct.unpack_from("<II", data, opt_off + 112 + 8)
        if imp_rva != 0 and imp_size != 0:
            rows = _bytes_at(data, imp_rva, sections)
            for cur in range(0, len(rows) - 19, 20):
                ilt_rva, _, _, name_rva, iat_rva = struct.unpack_from("<IIIII", rows, cur)
                if ilt_rva == 0 and name_rva == 0 and iat_rva == 0:
                    break
                dll_name = _name_at(data, name_rva, sections) or "<unknown>"
                funcs = imports.setdefault(dll_name, [])  # a DLL can have more than one import table
                thunks = _bytes_at(data, ilt_rva if ilt_rva != 0 else iat_rva, sections)
                for t in range(0, len(thunks) - 7, 8):
                    entry = struct.unpack_from("<Q", thunks, t)[0]
                    if entry == 0:
                        break
                    if (entry & (1 << 63)) != 0:
                        funcs.append(f"ordinal#{entry & 0xFFFF}")
                    else:
                        # Keep an entry without a readable name, so that no check mistakes it for no import.
                        funcs.append(_name_at(data, entry + 2, sections) or f"unmapped#{entry:#x}")
                else:
                    raise ValueError(f"{path}: cannot read an import table of {dll_name} to its end")
            else:
                raise ValueError(f"{path}: cannot read the import directory to its end")

    return Pe64Image(
        path=path,
        size=len(data),
        machine=machine,
        magic=magic,
        subsystem=subsystem,
        dll_characteristics=dll_characteristics,
        entry_rva=entry_rva,
        image_base=image_base,
        sections=sections,
        imports=imports,
    )
