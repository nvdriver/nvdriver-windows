#!/usr/bin/env python3
"""The WDK-less import libraries must export every kernel FFI the miniport calls.

`kernel-wddm/build.rs` links `ntoskrnl.lib` / `hal.lib` from the WDK when that
directory exists, and otherwise builds import libraries from `kernel-wddm/defs/*.def`.
A missing EXPORTS line or unbacked link library only shows up on the second path,
as LNK2019 or LNK1181.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MINIPORT_SRC = ROOT / "kernel-wddm" / "src"
NT_RS = MINIPORT_SRC / "nt.rs"
DEFS_DIR = ROOT / "kernel-wddm" / "defs"
DEF = DEFS_DIR / "ntoskrnl.def"
HAL_DEF = DEFS_DIR / "hal.def"
BUILD_RS = ROOT / "kernel-wddm" / "build.rs"

_LINK_OPEN_RE = re.compile(r"\blink\s*\(")
_LINK_NAME_ATTR_RE = re.compile(r'\bname\s*=\s*"([^"]+)"', re.DOTALL)
_LINK_SYMBOL_RE = re.compile(r'\blink_name\s*=\s*"([^"]+)"', re.DOTALL)
_EXTERN_HEAD_RE = re.compile(r'(?:unsafe\s+)?extern(?:\s+"[^"]*")?\s*\{', re.DOTALL)
_FN_DECL_RE = re.compile(
    r"^(?:pub(?:\([^)]*\))?\s+)?(?:(?:un)?safe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\b"
)
_STATIC_DECL_RE = re.compile(
    r"^(?:pub(?:\([^)]*\))?\s+)?(?:(?:un)?safe\s+)?static\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\b"
)


def _match_raw_string(text: str, idx: int) -> int | None:
    """If a Rust raw string (`r"..."`, `br#"..."#`, `cr#"..."#`) starts at `idx`, return end index."""
    n = len(text)
    pos = idx
    if pos < n and text[pos] in ("b", "c") and pos + 1 < n and text[pos + 1] == "r":
        pos += 2
    elif pos < n and text[pos] == "r":
        pos += 1
    else:
        return None
    if idx > 0 and (text[idx - 1].isalnum() or text[idx - 1] == "_"):
        return None
    hashes = 0
    while pos < n and text[pos] == "#":
        hashes += 1
        pos += 1
    if pos >= n or text[pos] != '"':
        return None
    pos += 1
    closing = '"' + "#" * hashes
    end = text.find(closing, pos)
    return n if end == -1 else end + len(closing)


def _match_quoted_string(text: str, idx: int) -> int | None:
    """If a regular Rust string literal (`"..."`, `b"..."`, `c"..."`) starts at `idx`, return end."""
    n = len(text)
    pos = idx
    if pos < n and text[pos] in ("b", "c") and pos + 1 < n and text[pos + 1] == '"':
        if idx > 0 and (text[idx - 1].isalnum() or text[idx - 1] == "_"):
            return None
        pos += 2
    elif pos < n and text[pos] == '"':
        pos += 1
    else:
        return None
    while pos < n:
        ch = text[pos]
        if ch == "\\":
            pos += 2
            continue
        if ch == '"':
            return pos + 1
        pos += 1
    return n


def _match_char_literal(text: str, idx: int) -> int | None:
    """If a Rust char/byte literal (`'x'`, `'\\''`, `b'"'`) starts at `idx`, return end index."""
    n = len(text)
    pos = idx
    if pos < n and text[pos] == "b" and pos + 1 < n and text[pos + 1] == "'":
        if idx > 0 and (text[idx - 1].isalnum() or text[idx - 1] == "_"):
            return None
        pos += 2
    elif pos < n and text[pos] == "'":
        pos += 1
    else:
        return None
    if pos >= n:
        return None
    if text[pos] == "\\":
        pos += 1
        while pos < n and text[pos] not in ("'", "\n"):
            if text[pos] == "\\":
                pos += 2
            else:
                pos += 1
        return pos + 1 if pos < n and text[pos] == "'" else None
    if pos + 1 < n and text[pos] != "\n" and text[pos + 1] == "'":
        return pos + 2
    return None


def _skip_literal(text: str, idx: int) -> int | None:
    return (
        _match_raw_string(text, idx)
        or _match_quoted_string(text, idx)
        or _match_char_literal(text, idx)
    )


def _strip_rust_comments(source: str) -> str:
    """Strip `//` and nested `/* ... */` comments while preserving Rust string/char literals."""
    out: list[str] = []
    i = 0
    n = len(source)
    while i < n:
        lit_end = _skip_literal(source, i)
        if lit_end is not None:
            out.append(source[i:lit_end])
            i = lit_end
            continue
        if source.startswith("//", i):
            nl = source.find("\n", i + 2)
            if nl == -1:
                break
            out.append("\n")
            i = nl + 1
            continue
        if source.startswith("/*", i):
            depth = 1
            i += 2
            while i < n and depth > 0:
                if source.startswith("/*", i):
                    depth += 1
                    i += 2
                elif source.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            out.append(" ")
            continue
        out.append(source[i])
        i += 1
    return "".join(out)


def _find_matching(text: str, open_idx: int, open_ch: str, close_ch: str) -> int:
    """Return index of matching `close_ch` for `open_ch` at `open_idx`, or -1 if unbalanced."""
    depth = 0
    i = open_idx
    n = len(text)
    while i < n:
        lit_end = _skip_literal(text, i)
        if lit_end is not None:
            i = lit_end
            continue
        ch = text[i]
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return -1


def _extract_link_lib(attr_inner: str) -> str | None:
    """Extract `name = "..."` from a `link(...)` clause inside an outer attribute body."""
    for match in _LINK_OPEN_RE.finditer(attr_inner):
        open_paren = match.end() - 1
        close_paren = _find_matching(attr_inner, open_paren, "(", ")")
        if close_paren == -1:
            continue
        name_match = _LINK_NAME_ATTR_RE.search(attr_inner[open_paren + 1 : close_paren])
        if name_match:
            return name_match.group(1)
    return None


def _skip_ws(text: str, idx: int) -> int:
    n = len(text)
    while idx < n and text[idx].isspace():
        idx += 1
    return idx


def _parse_extern_body(body: str) -> set[str]:
    """Parse all `fn` / `static` declarations inside an `extern { ... }` block body."""
    names: set[str] = set()
    n = len(body)
    i = _skip_ws(body, 0)
    while body.startswith("#![", i):
        close_br = _find_matching(body, i + 2, "[", "]")
        if close_br == -1:
            return names
        i = _skip_ws(body, close_br + 1)

    while i < n:
        i = _skip_ws(body, i)
        if i >= n:
            break
        link_name: str | None = None
        while body.startswith("#[", i):
            close_br = _find_matching(body, i + 1, "[", "]")
            if close_br == -1:
                return names
            attr_inner = body[i + 2 : close_br]
            sym_match = _LINK_SYMBOL_RE.search(attr_inner)
            if sym_match:
                link_name = sym_match.group(1)
            i = _skip_ws(body, close_br + 1)

        stmt_start = i
        paren = bracket = brace = 0
        while i < n:
            lit_end = _skip_literal(body, i)
            if lit_end is not None:
                i = lit_end
                continue
            ch = body[i]
            if ch == "(":
                paren += 1
            elif ch == ")":
                paren = max(0, paren - 1)
            elif ch == "[":
                bracket += 1
            elif ch == "]":
                bracket = max(0, bracket - 1)
            elif ch == "{":
                brace += 1
            elif ch == "}":
                brace = max(0, brace - 1)
            elif ch == ";" and paren == 0 and bracket == 0 and brace == 0:
                stmt = body[stmt_start:i].strip()
                decl_match = _FN_DECL_RE.match(stmt) or _STATIC_DECL_RE.match(stmt)
                if decl_match:
                    names.add(link_name or decl_match.group(1))
                i += 1
                break
            i += 1
    return names


def ffi_names_by_lib(source: str) -> dict[str, set[str]]:
    """Extract imported symbol names grouped by `link(name = "<lib>")` from Rust source."""
    cleaned = _strip_rust_comments(source)
    by_lib: dict[str, set[str]] = {}
    i = 0
    n = len(cleaned)
    while i < n:
        lit_end = _skip_literal(cleaned, i)
        if lit_end is not None:
            i = lit_end
            continue
        if cleaned.startswith("#[", i):
            attrs: list[str] = []
            j = i
            while cleaned.startswith("#[", j):
                close_br = _find_matching(cleaned, j + 1, "[", "]")
                if close_br == -1:
                    return by_lib
                attrs.append(cleaned[j + 2 : close_br])
                j = _skip_ws(cleaned, close_br + 1)
            lib: str | None = None
            for attr_inner in attrs:
                found = _extract_link_lib(attr_inner)
                if found is not None:
                    lib = found
            if lib is not None:
                ext_match = _EXTERN_HEAD_RE.match(cleaned, j)
                if ext_match is not None:
                    open_brace = ext_match.end() - 1
                    close_brace = _find_matching(cleaned, open_brace, "{", "}")
                    if close_brace == -1:
                        return by_lib
                    body = cleaned[open_brace + 1 : close_brace]
                    by_lib.setdefault(lib, set()).update(_parse_extern_body(body))
                    i = close_brace + 1
                    continue
            i = j
            continue
        i += 1
    return by_lib


def ntoskrnl_ffi_names(source: str) -> set[str]:
    return ffi_names_by_lib(source).get("ntoskrnl", set())


def collect_miniport_ffi_by_lib(src_dir: Path = MINIPORT_SRC) -> dict[str, set[str]]:
    combined: dict[str, set[str]] = {}
    for rs_path in sorted(src_dir.rglob("*.rs")):
        for lib, names in ffi_names_by_lib(rs_path.read_text(encoding="utf-8")).items():
            combined.setdefault(lib, set()).update(names)
    return combined


def def_exports_list(text: str) -> list[str]:
    names: list[str] = []
    in_exports = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped == "EXPORTS":
            in_exports = True
            continue
        if not in_exports or not stripped or stripped.startswith(";"):
            continue
        token = stripped.split()[0].split("=", 1)[0]
        if token:
            names.append(token)
    return names


def def_exports(text: str) -> set[str]:
    return set(def_exports_list(text))


class NtoskrnlDefTests(unittest.TestCase):
    def test_def_covers_every_ntoskrnl_ffi(self) -> None:
        ffi = collect_miniport_ffi_by_lib().get("ntoskrnl", set())
        exports = def_exports(DEF.read_text(encoding="utf-8"))
        self.assertTrue(ffi, "parsed no ntoskrnl FFI names from kernel-wddm/src")
        missing = sorted(ffi - exports)
        self.assertEqual(missing, [])

    def test_def_covers_every_hal_ffi(self) -> None:
        ffi = collect_miniport_ffi_by_lib().get("hal", set())
        exports = def_exports(HAL_DEF.read_text(encoding="utf-8"))
        self.assertTrue(ffi, "parsed no hal FFI names from kernel-wddm/src")
        missing = sorted(ffi - exports)
        self.assertEqual(missing, [])

    def test_every_linked_library_has_def_and_build_rs_wiring(self) -> None:
        by_lib = collect_miniport_ffi_by_lib()
        self.assertTrue(by_lib, "parsed no linked kernel libraries from kernel-wddm/src")
        build_rs = BUILD_RS.read_text(encoding="utf-8")
        for lib, symbols in sorted(by_lib.items()):
            def_path = DEFS_DIR / f"{lib}.def"
            self.assertTrue(
                def_path.is_file(),
                f"missing WDK-less import definition file for link(name = {lib!r}): {def_path}",
            )
            self.assertIn(
                f'"{lib}.def"',
                build_rs,
                f"kernel-wddm/build.rs does not generate an import library from {lib}.def",
            )
            exports = def_exports(def_path.read_text(encoding="utf-8"))
            self.assertEqual(
                sorted(symbols - exports),
                [],
                f"{def_path.name} is missing FFI symbols declared for {lib!r}",
            )

    def test_no_duplicate_exports_in_defs(self) -> None:
        for def_path in sorted(DEFS_DIR.glob("*.def")):
            exports = def_exports_list(def_path.read_text(encoding="utf-8"))
            seen: set[str] = set()
            duplicates: list[str] = []
            for sym in exports:
                if sym in seen:
                    duplicates.append(sym)
                seen.add(sym)
            self.assertEqual(
                duplicates,
                [],
                f"duplicate EXPORTS entries in {def_path.name}: {duplicates}",
            )

    def test_parser_handles_multiline_attrs_inline_link_name_and_single_line_blocks(self) -> None:
        sample = r'''
        // #[link(name = "fake")] extern "C" { fn CommentedOut(); }
        /* #[link(name = "fake_block")] /* nested */ extern "C" { fn BlockCommented(); } */
        const NOT_AN_IMPORT: &str = r#"#[link(name = "fake_str")] extern "C" { fn InString(); }"#;
        #[cfg_attr(
            not(test),
            link(
                name = "hal"
            )
        )]
        #[allow(dead_code)]
        unsafe extern "system"
        {
            #![allow(non_snake_case)]
            pub(crate) fn KeStallExecutionProcessor(us: u32);
            #[link_name = "KeQueryPerformanceCounter"] fn query_perf(freq: *mut i64) -> i64;
            pub static KdDebuggerEnabled: *const u8;
        }
        #[link(
            name = "ntoskrnl"
        )]
        extern "C" { #![allow(dead_code)] fn DbgPrintEx(comp: u32, level: u32, fmt: *const u8) -> u32; #[link_name = "KeBugCheckEx"] fn bugcheck(code: u32); pub static InitSafeBootMode: u32; }
        '''
        parsed = ffi_names_by_lib(sample)
        self.assertEqual(
            parsed,
            {
                "hal": {
                    "KeStallExecutionProcessor",
                    "KeQueryPerformanceCounter",
                    "KdDebuggerEnabled",
                },
                "ntoskrnl": {"DbgPrintEx", "KeBugCheckEx", "InitSafeBootMode"},
            },
        )
        self.assertEqual(
            ntoskrnl_ffi_names(sample),
            {"DbgPrintEx", "KeBugCheckEx", "InitSafeBootMode"},
        )

    def test_def_exports_ignores_comments_and_handles_aliases(self) -> None:
        sample = """
        LIBRARY HAL.dll
        EXPORTS
            ; comment line
            KeQueryPerformanceCounter
            KeStallExecutionProcessor = HalStall
            ExAllocatePool2 @42
        """
        self.assertEqual(
            def_exports_list(sample),
            [
                "KeQueryPerformanceCounter",
                "KeStallExecutionProcessor",
                "ExAllocatePool2",
            ],
        )


if __name__ == "__main__":
    unittest.main()
