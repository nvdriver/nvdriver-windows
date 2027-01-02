"""Unit tests for tools/classify_build_changes.py."""
from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import classify_build_changes as mod


class ClassifyBuildChangesTests(unittest.TestCase):
    def test_fast_path_docs_allowed(self):
        self.assertTrue(mod.classify_paths(["README.md", "docs/INSTALL.md"]))
        self.assertTrue(mod.classify_paths(["docs/nested/notes.md"]))

    def test_non_docs_or_excluded_fail_closed(self):
        self.assertFalse(mod.classify_paths([]))
        self.assertFalse(mod.classify_paths(["docs/REPLAY_TESTING.md"]))
        self.assertFalse(mod.classify_paths(["README.md", "src/lib.rs"]))
        self.assertFalse(mod.classify_paths(["tools/README.md"]))
        self.assertFalse(mod.classify_paths([".github/workflows/ci.yml"]))

    def test_non_pr_event_forces_full_gate(self):
        with tempfile.TemporaryDirectory() as td:
            out = Path(td) / "github_output"
            rc = mod.main(event_name="merge_group", output_path=str(out))
            self.assertEqual(rc, 0)
            self.assertEqual(out.read_text(encoding="utf-8").strip(), "docs_only=false")

    def test_missing_second_parent_fails_closed(self):
        def fake_run(cmd, **_kwargs):
            return subprocess.CompletedProcess(cmd, 1, b"", b"")

        with tempfile.TemporaryDirectory() as td:
            out = Path(td) / "github_output"
            rc = mod.main(event_name="pull_request", output_path=str(out), run_fn=fake_run)
            self.assertEqual(rc, 0)
            self.assertEqual(out.read_text(encoding="utf-8").strip(), "docs_only=false")

    def test_pr_docs_only_outputs_true(self):
        def fake_run(cmd, **_kwargs):
            if "rev-parse" in cmd:
                return subprocess.CompletedProcess(cmd, 0, b"abc\n", b"")
            return subprocess.CompletedProcess(cmd, 0, b"README.md\x00docs/INSTALL.md\x00", b"")

        with tempfile.TemporaryDirectory() as td:
            out = Path(td) / "github_output"
            rc = mod.main(event_name="pull_request", output_path=str(out), run_fn=fake_run)
            self.assertEqual(rc, 0)
            self.assertEqual(out.read_text(encoding="utf-8").strip(), "docs_only=true")


if __name__ == "__main__":
    unittest.main()
