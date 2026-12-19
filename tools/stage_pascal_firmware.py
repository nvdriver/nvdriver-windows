#!/usr/bin/env python3
"""Stage Pascal (GP10x) pre-GSP firmware from the user's installed R580 nvlddmkm.sys.

Reads the stock NVIDIA R580 Windows kernel driver already installed on this
machine (DriverStore `nv_dispi.inf_amd64_*\\nvlddmkm.sys`, or `--sys PATH`),
finds the GP10x falcon firmware records that the nvdriver Linux GP102 path
loads, and writes them, still in their stored (packed) form, into one
`NVRSFW01` container at `%SystemRoot%\\System32\\drivers\\pascal_gp10x.bin`
(`--out` to change).

Both defaults (the DriverStore that is searched and the output path) are
derived from the `SystemRoot` environment variable, so they follow the active
Windows installation; the kernel loader reads the same
`\\SystemRoot\\System32\\drivers\\pascal_gp10x.bin`. `--sys`,
`--driver-store` and `--out` override them independently. When the DriverStore
holds several `nv_dispi.inf_amd64_*` packages, automatic discovery uses the
newest-sorted one that carries every required role.

Nothing proprietary lives in this repository or in this script: the role table
below holds only sizes, descriptor/bundle/tag identifiers and SHA-256 digests.
The firmware bytes come from the user's own driver at staging time.

Selection
---------
Every role is identified by the SHA-256 of its decoded payload (and of its
stored bytes). The digests were taken from the records that
`nvdriver/tools/extract_gv100_firmware.py` writes for the Linux 580.178.04
packs `gp107-acr.fw`, `gp107-pmu.fw` and `gp10x.fw`, which are exactly the
NVIDIA-sourced packs the Linux GP102 bring-up requests. Windows 582.78 carries
byte-identical stored bytes for all 22 records.

Records that belong to a tagged bundle are only accepted from a BINDATA
archive group that holds exactly the same tags with the same payloads, so the
4-byte ACR patch words and the two identical 24-byte boot-loader headers are
resolved by their bundle, not by content alone. If any role is missing the
script fails and lists the missing roles; nothing is written.

R580 BINDATA format (582.78; Eric's stage_gsp_firmware.py assumes flags&1)
-------------------------------------------------------------------------
  storage record (8-byte aligned, 20 bytes used):
    u32 decoded_size, u32 stored_size, u64 data VA, u32 flags
    stored_size == decoded_size  -> payload stored as-is
    otherwise                     -> payload is raw DEFLATE (wbits -15)
    Observed flags are 0..6; on the decodable records 2 = stored and
    3 = deflate, but the compression test here is the size comparison.
  archive group: u32 entry_count, u32 0, then entry_count x
    { u32 tag, u32 0, u64 VA of a storage record }

NVRSFW01 container (shared with nvdriver's Linux packs; little endian)
--------------------------------------------------------------------
  0   magic "NVRSFW01"
  8   u32 version (1), u32 record count
  16  SHA-256 of the source driver file (here: nvlddmkm.sys)
  48  records, 64 bytes each:
        u32 descriptor, u32 bundle, u32 tag, u32 decoded_size,
        u32 stored_bytes, u32 flags, u32 offset, u32 reserved (0),
        SHA-256 of the stored bytes
  ..  stored payload bytes, each 8-byte aligned

`descriptor`, `bundle`, `tag` and `flags` are the values of the Linux
580.178.04 packs (descriptor addresses in nvdriver's analysis database), so
consumers look records up exactly as nvdriver does. Stored bytes are copied
unchanged; only the GPU's own signature checks establish authenticity.
"""

from __future__ import annotations

import argparse
import glob
import hashlib
import os
import struct
import sys
import tempfile
import zlib
from pathlib import Path
from typing import Dict, List, NamedTuple, Optional, Tuple

MAGIC = b"NVRSFW01"
VERSION = 1
PREFIX = 48
RECORD = 64
OUT_NAME = "pascal_gp10x.bin"
DRIVER_STORE_PACKAGES = "nv_dispi.inf_amd64_*"
# nvlddmkm.sys of 582.78 (R580 WDDM), the build the role table was verified against.
KNOWN_SOURCES = {
    "ae93846067fbb17327d0fc970ce23c533922e811199830d5ac469523c9ca78a3": "582.78",
}
MAX_DECODED = 64 << 20


class Role(NamedTuple):
    name: str
    pack: str  # Linux 580.178.04 pack the record comes from
    descriptor: int
    bundle: int
    tag: int
    flags: int  # Linux pack flags; bit 0 = raw DEFLATE
    decoded_size: int
    stored_size: int
    decoded_sha256: str
    stored_sha256: str


# fmt: off
ROLES: Tuple[Role, ...] = (
    # gp107-acr.fw: HS ACR load bundle (OBJACR+0x1f0 -> _nv016888rm), production records
    Role("acr_load_image", "gp107-acr", 0x114fcb0, 0x1143150, 0x23, 0xb, 17152, 7572,
         "8e5a8fcce81f04947b20d86a7a0071e99c7687ca04f734a110e31a98c8c99fae",
         "4ad78b9089dfe97d2c65a34cb92ed0af5d5cb18e54d91f5cf66f0197324a8210"),
    Role("acr_load_layout", "gp107-acr", 0x114fcc8, 0x1143150, 0x18, 0xb, 36, 27,
         "910c2d7e54eb756119b14bba4d8df08a7e961540a92988824ad8669264da3865",
         "5e75398493b121c699dd1e5040b9fabaa89727ce13700e165c19db8f939ef9d6"),
    Role("acr_load_sig_prod", "gp107-acr", 0x114fce0, 0x1143150, 0x3d, 0xa, 16, 16,
         "600638cf0bb29349d07ec773c06f0ee23e46a13c534f4375d0241944b9464870",
         "600638cf0bb29349d07ec773c06f0ee23e46a13c534f4375d0241944b9464870"),
    Role("acr_load_sig_debug", "gp107-acr", 0x114fcf8, 0x1143150, 0x39, 0xa, 16, 16,
         "ca58ad2a46730c4c1bb37b3dcb435608258c2f29ee78bf5fd70c44c0dcdd8030",
         "ca58ad2a46730c4c1bb37b3dcb435608258c2f29ee78bf5fd70c44c0dcdd8030"),
    Role("acr_load_patch_location", "gp107-acr", 0x114fd10, 0x1143150, 0x3b, 0xa, 4, 4,
         "da9d1ddace61f318ab9d1f034cfedbb61f700f7f693a8370f06c8efe969db576",
         "da9d1ddace61f318ab9d1f034cfedbb61f700f7f693a8370f06c8efe969db576"),
    Role("acr_load_patch_index", "gp107-acr", 0x114fd28, 0x1143150, 0x3a, 0xa, 4, 4,
         "df3f619804a92fdb4057192dc43dd748ea778adc52bc498ce80524c014b81119",
         "df3f619804a92fdb4057192dc43dd748ea778adc52bc498ce80524c014b81119"),
    # gp107-pmu.fw: LS falcon images for the WPR image (PMU, SEC2, DPU, NVDEC)
    Role("pmu_ls_layout", "gp107-pmu", 0x114f680, 0x1143768, 0x12, 0xb, 940, 679,
         "02f2af6553e42fa4cdb07613799cff5a3abd62056bf59685806f910e68b6733a",
         "449f2f06fb2be12f385929d28568bf0d2a43d9d3deb360bdcf78ca32d0ed783c"),
    Role("pmu_ls_image", "gp107-pmu", 0x114f698, 0x1143768, 0x23, 0xb, 300288, 126032,
         "2980c0eea45a0bfcb93a5138b8ab222826e8248672672caef2a88b6eb0a45b5f",
         "415acfa73655773a6149d6ac56d57b1d450afce9278d3ce79ff64819c4010d52"),
    Role("pmu_ls_sig", "gp107-pmu", 0x114b120, 0, 0, 0x2, 192, 192,
         "5f61eef8f1749300e248e7d5aa196d7abfc106d38ee00f3a4a924c9cb32211b5",
         "5f61eef8f1749300e248e7d5aa196d7abfc106d38ee00f3a4a924c9cb32211b5"),
    Role("sec2_ls_image", "gp107-pmu", 0x1153af0, 0x11404c8, 0x23, 0xb, 221440, 88529,
         "7b30debec1182643fd91aa003e8aa3b026a00058e22e3c6f9ada86ed8990868b",
         "0e4acfa12e6c7c0663ad3f5aa794f7f9498576323959a2bc37e0e5835c84dd0b"),
    Role("sec2_ls_desc", "gp107-pmu", 0x1153b08, 0x11404c8, 0x12, 0xb, 656, 322,
         "671429aebb50b2e4b01e8677528b4db1a86edaa3d8a5af0a74b7ab1af5d75d30",
         "1207080e328dc079380be8e56e417f93aab9522fd4712f6449c3cd6cb7a65acc"),
    Role("sec2_ls_sig", "gp107-pmu", 0x1153b20, 0x11404c8, 0x27, 0x2, 192, 192,
         "8403cfdb08fdc589fa671a12483709803a74fac25470decdd9667c42f6de35a8",
         "8403cfdb08fdc589fa671a12483709803a74fac25470decdd9667c42f6de35a8"),
    Role("dpu_ls_image", "gp107-pmu", 0x114c278, 0x1146300, 0x23, 0xb, 72960, 36474,
         "8583d25676bd139e41b1577aa2c47eec4b60e82433b84bece1527dc09fe975b2",
         "5cede973ba331c83a0b1a84b313374682f6069b674c0e3ea83f012dd5b356fdd"),
    Role("dpu_ls_desc", "gp107-pmu", 0x114c290, 0x1146300, 0x12, 0xb, 660, 345,
         "d7ae0867df759ae7f075c144170f3e827e3d7109e6f8fdce0faca255803bffa8",
         "e2a92eed7e12b13713673e45021762770cc4e3d360d6ba8dc51ac614225fe4c7"),
    Role("dpu_ls_sig", "gp107-pmu", 0x1147a60, 0, 0, 0x2, 192, 192,
         "4fb3739cb2d346f9759e4f8d8ce6535e84ed3b1db1899ebfe7bf255c850e5d0e",
         "4fb3739cb2d346f9759e4f8d8ce6535e84ed3b1db1899ebfe7bf255c850e5d0e"),
    Role("nvdec_ls_image", "gp107-pmu", 0x11471c0, 0, 0, 0xb, 230144, 105082,
         "1a162e65094f5e8cdf70166d8ee6468e132ccf47b703c29ea2a37d453f791fab",
         "729915443c2d1767cd888341ead3e7d1c35fc29d4b90a8f3bda8a41bc67780af"),
    Role("nvdec_ls_desc", "gp107-pmu", 0x1147190, 0, 0, 0xb, 364, 172,
         "74033e44dc5a6eb8f9dae15aae4a408fbbec26b220100bdadcc16f0ec5a4090d",
         "3a4c09eb2efd885753ce310094fd8dcf404c87c5789f8f1402152d8479b35238"),
    Role("nvdec_ls_sig", "gp107-pmu", 0x11475f8, 0, 0, 0x2, 192, 192,
         "684f8d4047b911015f9e4277494856ecda03aea4bdc22dc07f4a3bca5f1e4c16",
         "684f8d4047b911015f9e4277494856ecda03aea4bdc22dc07f4a3bca5f1e4c16"),
    # gp10x.fw (legacy pre-GSP pack) records not already above: PMU HS boot loaders
    Role("pmu_hs_bl_header", "gp10x", 0x114fad0, 0x1143308, 0x12, 0x2, 24, 24,
         "dbae064d7b4d30f8575eb51a00ad577776306c3cfb0170a6634febf6a547b7bc",
         "dbae064d7b4d30f8575eb51a00ad577776306c3cfb0170a6634febf6a547b7bc"),
    Role("pmu_hs_bl_code", "gp10x", 0x114fae8, 0x1143308, 0x23, 0xb, 768, 292,
         "81e2456df54fe36c36c92b41a054793facc852436ed4b96012b845080b1a9260",
         "329d01fd15bd95be637b374429e981ebf4b811bb498e8ae9b44bf0999c4e6533"),
    Role("acr_unload_bl_header", "gp10x", 0x114fb00, 0x11432e0, 0x12, 0x2, 24, 24,
         "dbae064d7b4d30f8575eb51a00ad577776306c3cfb0170a6634febf6a547b7bc",
         "dbae064d7b4d30f8575eb51a00ad577776306c3cfb0170a6634febf6a547b7bc"),
    Role("acr_unload_bl_code", "gp10x", 0x114fb18, 0x11432e0, 0x23, 0xb, 768, 303,
         "18328b687f89e21857dddffc7ed8d41b6554367b95660af0b158e9dd3bba8293",
         "ea3086fd925c20a9c91cc554fa93ce61c9287b9ece2ee09a2959c0edbc992a7b"),
)
# fmt: on


class Storage(NamedTuple):
    offset: int  # file offset of the storage record
    va: int
    decoded_size: int
    stored_size: int
    data_offset: int
    flags: int


class PeImage:
    def __init__(self, data: bytes) -> None:
        try:
            self._parse(data)
        except struct.error:
            # A header that passes the first checks but ends early.
            raise ValueError("not a PE image (truncated headers)") from None

    def _parse(self, data: bytes) -> None:
        if len(data) < 0x40 or data[:2] != b"MZ":
            raise ValueError("not a PE image (no MZ header)")
        pe = struct.unpack_from("<I", data, 0x3C)[0]
        if pe + 24 > len(data) or data[pe : pe + 4] != b"PE\0\0":
            raise ValueError("not a PE image (no PE signature)")
        nsec = struct.unpack_from("<H", data, pe + 6)[0]
        opt_size = struct.unpack_from("<H", data, pe + 20)[0]
        if struct.unpack_from("<H", data, pe + 24)[0] != 0x20B:
            raise ValueError("not a PE32+ image")
        self.image_base = struct.unpack_from("<Q", data, pe + 24 + 24)[0]
        self.image_size = struct.unpack_from("<I", data, pe + 24 + 56)[0]
        self.data = data
        self.sections: List[Tuple[str, int, int, int, int, int]] = []
        table = pe + 24 + opt_size
        for i in range(nsec):
            o = table + 40 * i
            name = data[o : o + 8].rstrip(b"\0").decode("ascii", "replace")
            vsize, rva, rsize, raw = struct.unpack_from("<IIII", data, o + 8)
            chars = struct.unpack_from("<I", data, o + 36)[0]
            self.sections.append((name, rva, vsize, raw, rsize, chars))

    def va_to_off(self, va: int) -> Optional[int]:
        rva = va - self.image_base
        for _, srva, vsize, raw, rsize, _ in self.sections:
            # Only bytes backed by the file can hold stored firmware.
            if srva <= rva < srva + min(max(vsize, 1), rsize):
                return raw + (rva - srva)
        return None

    def off_to_va(self, off: int) -> Optional[int]:
        for _, srva, _, raw, rsize, _ in self.sections:
            if raw <= off < raw + rsize:
                return self.image_base + srva + (off - raw)
        return None


def scan_pointers(pe: PeImage) -> List[Tuple[int, int]]:
    """(file offset, value) of every 8-byte aligned in-image pointer in data sections."""
    lo, hi = pe.image_base, pe.image_base + pe.image_size
    found: List[Tuple[int, int]] = []
    for _, _, _, raw, rsize, chars in pe.sections:
        if chars & 0x20 or rsize == 0:  # skip code
            continue
        end = min(raw + rsize, len(pe.data)) & ~7
        view = memoryview(pe.data)[raw & ~7 : end]
        for index, (value,) in enumerate(struct.iter_unpack("<Q", view)):
            if lo <= value < hi:
                found.append(((raw & ~7) + 8 * index, value))
    return found


def find_storage(pe: PeImage, pointers: List[Tuple[int, int]]) -> Dict[int, Storage]:
    """Storage records keyed by their VA: the data pointer sits at record + 8."""
    records: Dict[int, Storage] = {}
    data = pe.data
    for off, value in pointers:
        rec = off - 8
        if rec < 0 or off + 12 > len(data):
            continue
        decoded, stored = struct.unpack_from("<II", data, rec)
        flags = struct.unpack_from("<I", data, off + 8)[0]
        if not (0 < decoded <= MAX_DECODED and 0 < stored <= decoded + 64 and flags < 8):
            continue
        doff = pe.va_to_off(value)
        va = pe.off_to_va(rec)
        if doff is None or va is None or doff + stored > len(data):
            continue
        records[va] = Storage(rec, va, decoded, stored, doff, flags)
    return records


def decode(pe: PeImage, record: Storage) -> Optional[bytes]:
    stored = pe.data[record.data_offset : record.data_offset + record.stored_size]
    if record.stored_size == record.decoded_size:
        return stored
    try:
        inflater = zlib.decompressobj(-15)
        out = inflater.decompress(stored, record.decoded_size + 1)
    except zlib.error:
        return None
    return out if len(out) == record.decoded_size else None


def find_groups(
    pe: PeImage, pointers: List[Tuple[int, int]], records: Dict[int, Storage]
) -> List[Dict[int, Storage]]:
    """Archive groups: u32 count, u32 0, count x {u32 tag, u32 0, u64 storage VA}."""
    entry_at = {off - 8: records[value] for off, value in pointers if value in records}
    groups: List[Dict[int, Storage]] = []
    data = pe.data
    for first in sorted(entry_at):
        head = first - 8
        if head < 0:
            continue
        count, pad = struct.unpack_from("<II", data, head)
        if pad or not 1 <= count <= 64:
            continue
        group: Dict[int, Storage] = {}
        for k in range(count):
            entry = first + 16 * k
            if entry not in entry_at:
                break
            tag, zero = struct.unpack_from("<II", data, entry)
            if zero or tag in group:
                break
            group[tag] = entry_at[entry]
        if len(group) == count:
            groups.append(group)
    return groups


class Selected(NamedTuple):
    role: Role
    stored: bytes
    record: Storage


def select(pe: PeImage) -> Tuple[List[Selected], List[str]]:
    pointers = scan_pointers(pe)
    records = find_storage(pe, pointers)
    sizes = {role.decoded_size for role in ROLES}
    by_sha: Dict[str, List[Storage]] = {}
    decoded_sha: Dict[int, str] = {}
    for record in records.values():
        if record.decoded_size not in sizes:
            continue
        out = decode(pe, record)
        if out is None:
            continue
        digest = hashlib.sha256(out).hexdigest()
        decoded_sha[record.va] = digest
        by_sha.setdefault(digest, []).append(record)

    def stored_of(record: Storage) -> bytes:
        return pe.data[record.data_offset : record.data_offset + record.stored_size]

    def acceptable(role: Role, record: Storage) -> bool:
        if decoded_sha.get(record.va) != role.decoded_sha256:
            return False
        if (record.stored_size != record.decoded_size) != bool(role.flags & 1):
            return False
        return hashlib.sha256(stored_of(record)).hexdigest() == role.stored_sha256

    bundles: Dict[int, List[Role]] = {}
    for role in ROLES:
        if role.bundle:
            bundles.setdefault(role.bundle, []).append(role)
    chosen: Dict[str, Storage] = {}
    groups = find_groups(pe, pointers, records)
    for members in bundles.values():
        want = {role.tag: role for role in members}
        for group in groups:
            if set(group) == set(want) and all(acceptable(want[t], group[t]) for t in want):
                for tag, role in want.items():
                    chosen[role.name] = group[tag]
                break
    for role in ROLES:
        if role.bundle == 0:
            match = next((r for r in by_sha.get(role.decoded_sha256, []) if acceptable(role, r)), None)
            if match is not None:
                chosen[role.name] = match
    missing = [role.name for role in ROLES if role.name not in chosen]
    selected = [Selected(role, stored_of(chosen[role.name]), chosen[role.name]) for role in ROLES if role.name in chosen]
    return selected, missing


def pack_container(source_sha256: bytes, selected: List[Selected]) -> bytes:
    """Identical layout to nvdriver tools/extract_gv100_firmware.py pack_container()."""
    header = PREFIX + RECORD * len(selected)
    payload = bytearray()
    table = bytearray()
    for item in selected:
        while (header + len(payload)) % 8:
            payload.append(0)
        offset = header + len(payload)
        payload += item.stored
        role = item.role
        table += struct.pack(
            "<8I", role.descriptor, role.bundle, role.tag, role.decoded_size,
            len(item.stored), role.flags, offset, 0,
        )
        table += hashlib.sha256(item.stored).digest()
    return MAGIC + struct.pack("<II", VERSION, len(selected)) + source_sha256 + bytes(table) + bytes(payload)


def system_root() -> str:
    """The active Windows directory (%SystemRoot%), for the default paths."""
    for name in ("SystemRoot", "SYSTEMROOT", "windir"):
        value = os.environ.get(name)
        if value:
            return value
    raise SystemExit(
        "SystemRoot is not set, so there is no default Windows directory.\n"
        "Pass --sys PATH (or --driver-store DIR) and --out PATH."
    )


def default_out() -> Path:
    return Path(os.path.join(system_root(), "System32", "drivers", OUT_NAME))


def driver_store_glob() -> str:
    return os.path.join(system_root(), "System32", "DriverStore", "FileRepository", DRIVER_STORE_PACKAGES)


class Source(NamedTuple):
    path: Path
    data: bytes
    selected: List[Selected]
    missing: List[str]


def load_source(path: Path) -> Source:
    """Read and select one driver. Read and PE-format failures become SystemExit, which
    discovery treats as "skip this package" and an explicit --sys/--driver-store reports."""
    try:
        data = path.read_bytes()
    except OSError as error:
        raise SystemExit(f"{path}: cannot read ({error.strerror or error})")
    try:
        pe = PeImage(data)
    except ValueError as error:
        raise SystemExit(f"{path}: {error}")
    selected, missing = select(pe)
    return Source(path, data, selected, missing)


def locate_sys(sys_path: Optional[str], driver_store: Optional[str]) -> Source:
    """Explicit --sys / --driver-store are used as given; otherwise search the DriverStore."""
    if sys_path:
        path = Path(sys_path)
        if not path.is_file():
            raise SystemExit(f"nvlddmkm.sys not found: {path}")
        return load_source(path)
    if driver_store:
        path = Path(driver_store) / "nvlddmkm.sys"
        if not path.is_file():
            raise SystemExit(f"nvlddmkm.sys not found: {path}")
        return load_source(path)
    pattern = driver_store_glob()
    dirs = sorted(d for d in glob.glob(pattern) if os.path.isdir(d))
    candidates = [Path(d) / "nvlddmkm.sys" for d in dirs if (Path(d) / "nvlddmkm.sys").is_file()]
    if not candidates:
        raise SystemExit(
            f"No nvlddmkm.sys found in the Windows DriverStore ({pattern}).\n"
            "Install the stock NVIDIA R580 driver or pass --sys PATH."
        )
    return discover(candidates)


def discover(candidates: List[Path]) -> Source:
    """Newest-sorted DriverStore candidate that carries every role.

    If none does, the newest-sorted readable candidate is returned so the caller
    reports its missing roles.
    """
    if len(candidates) > 1:
        print("Several DriverStore packages found; checking each for the required roles:", file=sys.stderr)
    fallback: Optional[Source] = None
    for path in reversed(candidates):
        try:
            source = load_source(path)
        except SystemExit as error:
            print(f"  {path}: skipped ({error})", file=sys.stderr)
            continue
        if len(candidates) > 1:
            status = "all roles" if not source.missing else f"{len(source.missing)} roles missing"
            print(f"  {path}: {status}", file=sys.stderr)
        if not source.missing:
            return source
        if fallback is None:
            fallback = source
    if fallback is None:
        raise SystemExit("No DriverStore nvlddmkm.sys could be read as a PE32+ image; pass --sys PATH.")
    return fallback


def write_atomic(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as fh:
            fh.write(data)
            fh.flush()
            os.fsync(fh.fileno())
        os.chmod(tmp, 0o644)
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise


def main(argv: Optional[List[str]] = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    src = ap.add_mutually_exclusive_group()
    src.add_argument("--sys", help="path to an R580 nvlddmkm.sys (default: search the DriverStore)")
    src.add_argument("--driver-store", help="DriverStore nv_dispi.inf_amd64_* folder to read nvlddmkm.sys from")
    ap.add_argument("--out", help=f"container path (default: %%SystemRoot%%\\System32\\drivers\\{OUT_NAME})")
    ap.add_argument("--dry-run", action="store_true", help="select and report, but write nothing")
    args = ap.parse_args(argv)

    # --dry-run writes nothing, so it needs no output path (and no SystemRoot off Windows).
    out: Optional[Path] = Path(args.out) if args.out else (None if args.dry_run else default_out())
    sys_path, data, selected, missing = locate_sys(args.sys, args.driver_store)
    if out is not None and out.exists() and out.resolve() == sys_path.resolve():
        raise SystemExit("--out must not replace the source driver")
    digest = hashlib.sha256(data).digest()
    print(f"Source: {sys_path} ({len(data)} bytes, SHA-256 {digest.hex()})")
    known = KNOWN_SOURCES.get(digest.hex())
    print(f"Source build: {known}" if known else "Source build: not in the verified list; selecting by digest")
    if missing:
        print(f"error: {len(missing)} of {len(ROLES)} GP10x firmware roles are not in this driver:", file=sys.stderr)
        for name in missing:
            role = next(r for r in ROLES if r.name == name)
            print(f"  {name:<24} {role.decoded_size:>7} B  sha256 {role.decoded_sha256[:16]}", file=sys.stderr)
        print("This driver build does not carry the R580 images the GP10x path was verified with.", file=sys.stderr)
        return 1
    for item in selected:
        role = item.role
        print(f"  {role.name:<24} desc {role.descriptor:#x} tag {role.tag:#04x} "
              f"{role.decoded_size:>7} B (stored {len(item.stored):>6}) @ file {item.record.offset:#x}")
    blob = pack_container(digest, selected)
    print(f"Container: {len(selected)} records, {len(blob)} bytes, SHA-256 {hashlib.sha256(blob).hexdigest()}")
    if args.dry_run or out is None:
        return 0
    write_atomic(out, blob)
    print(f"Staged {out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
