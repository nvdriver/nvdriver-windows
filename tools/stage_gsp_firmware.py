#!/usr/bin/env python3
"""Stages local NVIDIA DriverStore GSP/FMC/Bootloader firmware for live GB202 bring-up.

Reads the locally installed stock NVIDIA DriverStore package on the host machine
(`C:\\Windows\\System32\\DriverStore\\FileRepository\\nv*.inf_amd64_*\\`, the newest one that
holds `gsp_ga10x.bin` and `nvlddmkm.sys`, so OEM and DCH packages are found too) and writes
four runtime firmware artifacts into `C:\\Windows\\System32\\drivers\\`:

  1. `gsp_ga10x.bin`        - Direct copy of the DriverStore GSP-RM ELF64 image.
  2. `fmc_gb202.bin`        - Clean ELF32 container (`image`, `hash`, `publickey`, `signature`)
                              extracted from the local `nvlddmkm.sys` GB202 PROD GSP-FMC
                              `BINDATA_ARCHIVE` (SHA-384 verified against `image`).
  3. `bootloader_gb202.bin` - `nvfw_bin_hdr` + `RM_RISCV_UCODE_DESC` + RISC-V bootloader image
                              extracted from the local `nvlddmkm.sys` GB202 PROD bootloader
                              `BINDATA_ARCHIVE`.
  4. `ucodes_ga10x.bin`     - Direct copy of the DriverStore "NVUCODES" microcode archive (header
                              checked). GSP-RM 620 gets it through `GSP_ARGUMENTS_CACHED`
                              (`load_driver_store_ucodes_ga10x`); without it GSP_INIT never
                              completes and the driver logs `GspUcNo` followed by `GspInitTo`.

NEVER commits or writes proprietary firmware into the repository tree.
"""

from __future__ import annotations

import argparse
import glob
import hashlib
import os
import re
import struct
import sys
import zlib
from pathlib import Path
from typing import Dict, List, Optional, Tuple


class PeImage:
    def __init__(self, data: bytes) -> None:
        self.data = data
        pe_off = struct.unpack_from("<I", data, 0x3C)[0]
        if data[pe_off : pe_off + 4] != b"PE\0\0":
            raise ValueError("Invalid PE signature")
        nsec = struct.unpack_from("<H", data, pe_off + 6)[0]
        opt_sz = struct.unpack_from("<H", data, pe_off + 20)[0]
        self.image_base = struct.unpack_from("<Q", data, pe_off + 24 + 24)[0]
        sec_off = pe_off + 24 + opt_sz
        self.sections: List[Tuple[str, int, int, int, int]] = []
        for i in range(nsec):
            o = sec_off + i * 40
            name = data[o : o + 8].rstrip(b"\0").decode("ascii", "replace")
            vsz, rva, rsz, raw = struct.unpack_from("<IIII", data, o + 8)
            self.sections.append((name, rva, vsz, raw, rsz))

    def va_to_off(self, va: int) -> Optional[int]:
        rva = va - self.image_base
        if rva < 0:
            return None
        for _, srva, svsz, sraw, srsz in self.sections:
            if srva <= rva < srva + max(svsz, srsz):
                off = sraw + (rva - srva)
                if 0 <= off < len(self.data):
                    return off
        return None

    def read_bindata_storage(self, psto_va: int) -> Optional[bytes]:
        off = self.va_to_off(psto_va)
        if off is None or off + 20 > len(self.data):
            return None
        actual_sz, comp_sz, pdata_va, flags = struct.unpack_from("<IIQI", self.data, off)
        if actual_sz == 0 or actual_sz > 0x400000:
            return None
        doff = self.va_to_off(pdata_va)
        if doff is None:
            return None
        if flags & 1:
            if comp_sz == 0 or doff + comp_sz > len(self.data):
                return None
            try:
                out = zlib.decompressobj(-15).decompress(self.data[doff : doff + comp_sz])
            except zlib.error:
                return None
            return out if len(out) == actual_sz else None
        if doff + actual_sz > len(self.data):
            return None
        return self.data[doff : doff + actual_sz]

    def read_bindata_archive(self, archive_va: int) -> Optional[Dict[int, bytes]]:
        off = self.va_to_off(archive_va)
        if off is None or off + 8 > len(self.data):
            return None
        entry_num, pad = struct.unpack_from("<II", self.data, off)
        if pad != 0 or not (1 <= entry_num <= 16):
            return None
        if off + 8 + entry_num * 16 > len(self.data):
            return None
        out: Dict[int, bytes] = {}
        for i in range(entry_num):
            label, pad2, psto_va = struct.unpack_from("<IIQ", self.data, off + 8 + i * 16)
            if pad2 != 0:
                return None
            blob = self.read_bindata_storage(psto_va)
            if blob is None:
                return None
            out[label] = blob
        return out


def find_gb202_hal_archives(pe: PeImage) -> Tuple[Dict[int, bytes], Dict[int, bytes]]:
    """Locates GB202 PROD GSP-FMC and RISC-V bootloader archives via KernelGsp HAL init."""
    # Search primary `.text` section for `lea <reg>, [rip+disp32]` targeting tiny getter stubs
    # `48 8d 05 <disp32> c3` (`lea rax, [rip+disp32]; ret`) whose returned BINDATA_ARCHIVE
    # matches GB202 FMC (`0x23/0x17/0x34/0x39`) or GB202 RISC-V bootloader (`0x25/0x13/0x27/0x14`)
    # and is assigned immediately after a `cmp <reg>, 4; ja` (`GB202..GB207`) dispatch.
    _, t_rva, _, t_raw, t_rsz = pe.sections[0]
    text = pe.data[t_raw : t_raw + t_rsz]

    fmc_candidates: List[Tuple[int, int, Dict[int, bytes]]] = []
    bl_candidates: List[Tuple[int, int, Dict[int, bytes]]] = []

    pos = 0
    while True:
        pos = text.find(b"\x48\x8d\x05", pos)
        if pos == -1 or pos + 8 > len(text):
            break
        if text[pos + 7] == 0xC3:
            stub_va = pe.image_base + t_rva + pos
            disp = struct.unpack_from("<i", text, pos + 3)[0]
            arch_va = stub_va + 7 + disp
            arch = pe.read_bindata_archive(arch_va)
            if arch is not None:
                keys = set(arch.keys())
                if {0x23, 0x17, 0x34, 0x39}.issubset(keys):
                    if (
                        len(arch[0x17]) == 48
                        and len(arch[0x34]) == 97
                        and len(arch[0x39]) == 96
                        and hashlib.sha384(arch[0x23]).digest() == arch[0x17]
                    ):
                        fmc_candidates.append((stub_va, arch_va, arch))
                elif {0x27, 0x14}.issubset(keys) and len(arch[0x14]) >= 0x34:
                    desc_ver = struct.unpack_from("<I", arch[0x14], 0)[0]
                    if desc_ver >= 5 and len(arch[0x27]) >= 0x10000:
                        bl_candidates.append((stub_va, arch_va, arch))
        pos += 1

    # R620/R621 (621.01) vs R617 (617.14) KernelGsp HAL vtable slot offsets for (FMC, Bootloader).
    slot_pairs = ((0x7D0, 0x790), (0x7B0, 0x778))
    # MSVC GB202..GB207 HAL range check (`cmp eax, 4` preceded by `dec eax` or `lea eax, [rcx + disp8]`).
    cmp4_re = re.compile(rb"(?:\xff\xc8|\x8d\x41.)\x83\xf8\x04", re.DOTALL)

    def referenced_in_gb202_dispatch(stub_va: int, target_slots: Tuple[int, ...]) -> bool:
        """Checks whether `stub_va` is loaded by `lea reg, [rip+disp]` near a GB202 `cmp eax, 4`
        and stored into `KernelGsp` HAL slot `target_slot` (directly or via short `jmp`/`jbe`)."""
        slot_bytes_list = [struct.pack("<I", slot) for slot in target_slots]
        p = 0
        while True:
            p = text.find(b"\x48\x8d", p)
            if p == -1 or p + 7 > len(text):
                break
            modrm = text[p + 2]
            if (modrm & 0xC7) == 0x05:
                disp = struct.unpack_from("<i", text, p + 3)[0]
                ins_va = pe.image_base + t_rva + p
                if ins_va + 7 + disp == stub_va:
                    # If `jbe rel8` (`76 xx`) sits immediately before `lea`, this `lea` is
                    # the `> 4` fallthrough path that `jbe` (`<= 4`, GB202..GB207) skips.
                    if p >= 2 and text[p - 2] == 0x76:
                        p += 1
                        continue
                    window = text[max(0, p - 24) : p]
                    if cmp4_re.search(window) is not None:
                        after = text[p + 7 : p + 32]
                        if any(sb in after for sb in slot_bytes_list):
                            return True
                        # Follow single short `jmp rel8` (`eb xx`) or `jbe rel8` (`76 xx`).
                        if len(after) >= 2 and after[0] in (0xEB, 0x76):
                            rel8 = struct.unpack_from("<b", after, 1)[0]
                            jmp_dst = p + 7 + 2 + rel8
                            if 0 <= jmp_dst < len(text) - 24:
                                if any(sb in text[jmp_dst : jmp_dst + 24] for sb in slot_bytes_list):
                                    return True
            p += 1
        return False

    gb202_fmc = [c for c in fmc_candidates if referenced_in_gb202_dispatch(c[0], tuple(s[0] for s in slot_pairs))]
    gb202_bl = [c for c in bl_candidates if referenced_in_gb202_dispatch(c[0], tuple(s[1] for s in slot_pairs))]

    if len(gb202_fmc) != 1:
        raise RuntimeError(
            f"Expected exactly 1 GB202 PROD FMC archive, found {len(gb202_fmc)} "
            f"(total FMC candidates: {len(fmc_candidates)})"
        )
    if len(gb202_bl) != 1:
        raise RuntimeError(
            f"Expected exactly 1 GB202 PROD bootloader archive, found {len(gb202_bl)} "
            f"(total BL candidates: {len(bl_candidates)})"
        )

    print(f"Resolved GB202 PROD FMC archive @ {hex(gb202_fmc[0][1])} (stub {hex(gb202_fmc[0][0])})")
    print(f"Resolved GB202 PROD Bootloader archive @ {hex(gb202_bl[0][1])} (stub {hex(gb202_bl[0][0])})")
    return gb202_fmc[0][2], gb202_bl[0][2]


def build_elf32_fmc(image: bytes, digest: bytes, pkey: bytes, sig: bytes) -> bytes:
    """Packs `(image, hash, publickey, signature)` into the ELF32 layout parsed by `fsp::parse_fmc`."""
    sections = [
        (b"image", image),
        (b"hash", digest),
        (b"publickey", pkey),
        (b"signature", sig),
    ]
    shstrtab = bytearray(b"\0")
    name_offsets: List[int] = []
    for name, _ in sections:
        name_offsets.append(len(shstrtab))
        shstrtab.extend(name + b"\0")
    shstrtab_name_off = len(shstrtab)
    shstrtab.extend(b".shstrtab\0")

    ehdr_size = 52
    shnum = 1 + len(sections) + 1  # null + 4 payload + .shstrtab
    shstrndx = shnum - 1

    body = bytearray()
    sec_meta: List[Tuple[int, int, int]] = []  # (name_off, file_off, size)
    for (name_off, (_, payload)) in zip(name_offsets, sections, strict=True):
        while (ehdr_size + len(body)) % 16 != 0:
            body.append(0)
        file_off = ehdr_size + len(body)
        body.extend(payload)
        sec_meta.append((name_off, file_off, len(payload)))

    shstr_off = ehdr_size + len(body)
    body.extend(shstrtab)
    while (ehdr_size + len(body)) % 4 != 0:
        body.append(0)
    shoff = ehdr_size + len(body)

    # ELF32 little-endian header (`e_ident[0..4] = 0x7fELF`, class=1, data=1, version=1)
    ehdr = struct.pack(
        "<16sHHIIIIIHHHHHH",
        b"\x7fELF\x01\x01\x01" + b"\0" * 9,
        1,          # ET_REL
        0,          # EM_NONE
        1,          # EV_CURRENT
        0,          # e_entry
        0,          # e_phoff
        shoff,      # e_shoff
        0,          # e_flags
        ehdr_size,  # e_ehsize
        0,          # e_phentsize
        0,          # e_phnum
        40,         # e_shentsize
        shnum,      # e_shnum
        shstrndx,   # e_shstrndx
    )
    assert len(ehdr) == ehdr_size

    shdrs = bytearray(40)  # SHT_NULL
    for name_off, file_off, size in sec_meta:
        shdrs.extend(struct.pack("<IIIIIIIIII", name_off, 1, 0, 0, file_off, size, 0, 0, 16, 0))
    shdrs.extend(
        struct.pack("<IIIIIIIIII", shstrtab_name_off, 3, 0, 0, shstr_off, len(shstrtab), 0, 0, 1, 0)
    )
    return bytes(ehdr) + bytes(body) + bytes(shdrs)


def build_nvfw_bootloader(desc: bytes, image: bytes) -> bytes:
    """Packs `(RM_RISCV_UCODE_DESC, image)` into the `nvfw_bin_hdr` layout parsed by `parse_riscv_bootloader`."""
    hdr_off = 0x20
    data_off = (hdr_off + len(desc) + 0x1F) & ~0x1F
    total_size = data_off + len(image)
    hdr = struct.pack("<IIIIIIII", 0x10DE, 1, total_size, hdr_off, data_off, len(image), 0, 0)
    pad = b"\0" * (data_off - hdr_off - len(desc))
    return hdr + desc + pad + image


def locate_driver_store(
    override: Optional[str],
    repo_root: str = r"C:\Windows\System32\DriverStore\FileRepository",
) -> Path:
    if override:
        p = Path(override)
        if not p.is_dir():
            raise FileNotFoundError(f"DriverStore path not found: {p}")
        return p
    dirs = sorted(
        (
            Path(d)
            for d in glob.glob(os.path.join(repo_root, "nv*.inf_amd64_*"))
            if os.path.isdir(d)
            and os.path.isfile(os.path.join(d, "gsp_ga10x.bin"))
            and os.path.isfile(os.path.join(d, "nvlddmkm.sys"))
        ),
        key=lambda p: ((p / "nvlddmkm.sys").stat().st_mtime, p.name),
    )
    if not dirs:
        raise FileNotFoundError(
            "No NVIDIA DriverStore package containing gsp_ga10x.bin and nvlddmkm.sys found"
        )
    return dirs[-1]


NVUCODES_MAGIC = b"NVUCODES"


def check_nvucodes(data: bytes) -> Tuple[int, int]:
    """Validates an NVUCODES archive header and returns `(entry_count, build_hash)`.

    Header: `+0x00 "NVUCODES"`, `+0x08 u32 version (1)`, `+0x0c u32 entry count`,
    `+0x10 u64 build hash`, then 24-byte entries. GSP-RM rejects an archive whose build hash
    does not match its own, which is why the archive is always taken from the same package as
    `gsp_ga10x.bin`.
    """
    if len(data) < 0x18 or data[:8] != NVUCODES_MAGIC:
        raise ValueError("not an NVUCODES archive")
    version, count = struct.unpack_from("<II", data, 8)
    (build_hash,) = struct.unpack_from("<Q", data, 0x10)
    if version != 1 or count == 0 or 0x18 + count * 24 > len(data):
        raise ValueError(f"unexpected NVUCODES header (version {version}, {count} entries)")
    return count, build_hash


def replace_as_set(temps: list[tuple[Path, Path]]) -> None:
    """Move every `.staging` file onto its destination, or leave the old set in place.

    `os.replace` swaps one file at a time. If a later swap fails (for example because Windows
    holds the destination open without delete sharing), the files swapped so far would mix
    builds. Each existing destination is therefore first moved aside as `.bak`; on any failure
    the backups are restored, new files without a predecessor are removed, and the error is
    raised again. The backups are deleted only after the whole set is in place.
    """
    moved: list[tuple[Path, Path | None]] = []
    try:
        for tmp, dst in temps:
            bak = None
            if dst.exists():
                bak = dst.with_name(dst.name + ".bak")
                os.replace(dst, bak)
            moved.append((dst, bak))
            os.replace(tmp, dst)
    except OSError:
        problems = []
        for dst, bak in reversed(moved):
            try:
                if bak is not None:
                    os.replace(bak, dst)
                else:
                    dst.unlink(missing_ok=True)
            except OSError as undo:
                problems.append(f"{dst}: {undo}")
        for tmp, _ in temps:
            tmp.unlink(missing_ok=True)
        if problems:
            print(
                "ERROR: could not restore the previous files; check these by hand: "
                + "; ".join(problems),
                file=sys.stderr,
            )
        raise
    for _, bak in moved:
        if bak is not None:
            bak.unlink(missing_ok=True)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--driver-store", help="Path to local DriverStore nv_dispi.inf_amd64_* folder")
    ap.add_argument(
        "--out-dir",
        default=r"C:\Windows\System32\drivers",
        help="Runtime destination directory (default: C:\\Windows\\System32\\drivers)",
    )
    ap.add_argument(
        "--without-ucodes",
        action="store_true",
        help="Stage only the other three files when the package has no ucodes_ga10x.bin",
    )
    args = ap.parse_args()

    store_dir = locate_driver_store(args.driver_store)
    out_dir = Path(args.out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    gsp_src = store_dir / "gsp_ga10x.bin"
    sys_src = store_dir / "nvlddmkm.sys"
    if not gsp_src.is_file() or not sys_src.is_file():
        raise FileNotFoundError(f"Missing gsp_ga10x.bin or nvlddmkm.sys in {store_dir}")

    print(f"Source DriverStore: {store_dir}")
    pe = PeImage(sys_src.read_bytes())
    fmc_arch, bl_arch = find_gb202_hal_archives(pe)

    fmc_elf = build_elf32_fmc(fmc_arch[0x23], fmc_arch[0x17], fmc_arch[0x34], fmc_arch[0x39])
    bl_nvfw = build_nvfw_bootloader(bl_arch[0x14], bl_arch[0x27])

    desc_ver, = struct.unpack_from("<I", bl_arch[0x14], 0)
    man_off, = struct.unpack_from("<I", bl_arch[0x14], 0x20)
    dat_off, = struct.unpack_from("<I", bl_arch[0x14], 0x28)
    cod_off, = struct.unpack_from("<I", bl_arch[0x14], 0x30)
    print(
        f"Bootloader desc v{desc_ver}: manifest={hex(man_off)} data={hex(dat_off)} "
        f"code={hex(cod_off)} image={len(bl_arch[0x27])} B"
    )

    gsp_dst = out_dir / "gsp_ga10x.bin"
    fmc_dst = out_dir / "fmc_gb202.bin"
    bl_dst = out_dir / "bootloader_gb202.bin"
    uc_src = store_dir / "ucodes_ga10x.bin"
    uc_dst = out_dir / "ucodes_ga10x.bin"

    # Read and check everything before any destination file is touched: GSP-RM rejects a
    # ucodes archive from another build, so a half-finished staging must never leave a new
    # gsp_ga10x.bin beside an old ucodes_ga10x.bin.
    files = {
        gsp_dst: gsp_src.read_bytes(),
        fmc_dst: fmc_elf,
        bl_dst: bl_nvfw,
    }
    if uc_src.is_file():
        uc_raw = uc_src.read_bytes()
        count, build_hash = check_nvucodes(uc_raw)
        print(f"NVUCODES archive: {count} entries, build hash 0x{build_hash:016x}")
        files[uc_dst] = uc_raw
    elif not args.without_ucodes:
        raise FileNotFoundError(
            f"{uc_src} not found. GSP-RM 620 needs it (without it GSP_INIT never completes,"
            " driver klog: GspUcNo, then GspInitTo). Nothing was staged; use --without-ucodes"
            " to stage the other three files anyway."
        )
    else:
        print(f"WARNING: {uc_src} not found; staging without it.", file=sys.stderr)
        if uc_dst.exists():
            print(
                f"WARNING: {uc_dst} is left from an earlier staging and may not match the new"
                " gsp_ga10x.bin.",
                file=sys.stderr,
            )

    # Write every file next to its destination first, then move them into place.
    temps = []
    try:
        for dst, raw in files.items():
            tmp = dst.with_name(dst.name + ".staging")
            # Listed before writing, so a partly written file is removed too.
            temps.append((tmp, dst))
            tmp.write_bytes(raw)
    except OSError:
        for tmp, _ in temps:
            tmp.unlink(missing_ok=True)
        raise
    replace_as_set(temps)
    staged = list(files)

    for p in staged:
        raw = p.read_bytes()
        print(f"Staged {p} ({len(raw)} bytes, SHA-256: {hashlib.sha256(raw).hexdigest()})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
