#!/usr/bin/env python3
"""Unit tests for capsweep.py process-tree cleanup and --gpu-lock safety."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import capsweep  # noqa: E402


class _FakeJob:
    def __init__(self, active_sequence, assign_ok=True, resume_ok=True):
        self._active = list(active_sequence)
        self._assign_ok = assign_ok
        self._resume_ok = resume_ok
        self.assigned = False
        self.resumed = False
        self.terminated = False
        self.closed = False

    def assign(self, _proc):
        self.assigned = self._assign_ok
        return self._assign_ok

    def resume(self, _proc):
        self.resumed = self._resume_ok
        return self._resume_ok

    def active_processes(self):
        if len(self._active) > 1:
            return self._active.pop(0)
        return self._active[0]

    def terminate(self, _exit_code=1):
        self.terminated = True
        return True

    def close(self):
        self.closed = True


class _FakeProc:
    def __init__(self, pid=4242, wait_side_effect=None, poll_after_kill=1):
        self.pid = pid
        self._wait_side_effect = list(wait_side_effect or [0])
        self._poll_after_kill = poll_after_kill
        self._rc = None
        self.killed = False

    def wait(self, timeout=None):
        if self._wait_side_effect:
            action = self._wait_side_effect.pop(0)
            if isinstance(action, Exception):
                raise action
            self._rc = action
            return action
        if self._rc is None:
            raise subprocess.TimeoutExpired(["python"], timeout)
        return self._rc

    def poll(self):
        return self._rc

    def kill(self):
        self.killed = True
        self._rc = self._poll_after_kill


class CapsweepCleanupTests(unittest.TestCase):
    def test_timeout_with_job_object_confirms_tree_stopped(self):
        with tempfile.TemporaryDirectory() as tmp:
            job = _FakeJob(active_sequence=[0])
            proc = _FakeProc(wait_side_effect=[subprocess.TimeoutExpired(["python"], 5), 1])
            with (
                mock.patch.object(capsweep, "WORK", tmp),
                mock.patch.object(capsweep, "_open_process_tree_job", return_value=job),
                mock.patch.object(capsweep.subprocess, "Popen", return_value=proc),
            ):
                items, _secs, tree_stopped = capsweep.run_group("nvenc", "g_nvenc.py", 5)

            self.assertTrue(tree_stopped)
            self.assertTrue(job.assigned)
            self.assertTrue(job.resumed)
            self.assertTrue(job.terminated)
            self.assertTrue(job.closed)
            rec = items[-1]
            self.assertEqual(rec["status"], "FAIL")
            self.assertTrue(rec["evidence"]["job_assigned"])
            self.assertTrue(rec["evidence"]["tree_stopped"])
            self.assertIn("process tree killed", rec["detail"])

    def test_assign_failure_kills_suspended_helper_without_resuming(self):
        with tempfile.TemporaryDirectory() as tmp:
            job = _FakeJob(active_sequence=[0], assign_ok=False)
            proc = _FakeProc(wait_side_effect=[1])
            with (
                mock.patch.object(capsweep, "WORK", tmp),
                mock.patch.object(capsweep, "_open_process_tree_job", return_value=job),
                mock.patch.object(capsweep.subprocess, "Popen", return_value=proc),
            ):
                items, _secs, tree_stopped = capsweep.run_group("nvenc", "g_nvenc.py", 5)

            self.assertTrue(tree_stopped)
            self.assertFalse(job.assigned)
            self.assertFalse(job.resumed)
            self.assertTrue(proc.killed)
            self.assertTrue(job.closed)
            rec = items[-1]
            self.assertEqual(rec["status"], "FAIL")
            self.assertFalse(rec["evidence"]["job_assigned"])
            self.assertIn("could not assign suspended helper", rec["detail"])

    def test_timeout_without_job_object_and_taskkill_timeout_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            proc = _FakeProc(wait_side_effect=[subprocess.TimeoutExpired(["python"], 5), 1])
            with (
                mock.patch.object(capsweep, "WORK", tmp),
                mock.patch.object(capsweep, "_open_process_tree_job", return_value=None),
                mock.patch.object(capsweep.subprocess, "Popen", return_value=proc),
                mock.patch.object(
                    capsweep.subprocess,
                    "run",
                    side_effect=subprocess.TimeoutExpired(["taskkill"], 30),
                ),
            ):
                items, _secs, tree_stopped = capsweep.run_group("nvenc", "g_nvenc.py", 5)

            self.assertFalse(tree_stopped)
            self.assertTrue(proc.killed)
            rec = items[-1]
            self.assertEqual(rec["status"], "FAIL")
            self.assertFalse(rec["evidence"]["tree_stopped"])
            self.assertIn("NOT confirmed", rec["detail"])
            self.assertNotIn("process tree killed", rec["detail"])

    def test_timeout_with_job_object_stuck_child_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            job = _FakeJob(active_sequence=[1])
            proc = _FakeProc(wait_side_effect=[subprocess.TimeoutExpired(["python"], 5), 1])
            with (
                mock.patch.object(capsweep, "WORK", tmp),
                mock.patch.object(capsweep, "_open_process_tree_job", return_value=job),
                mock.patch.object(capsweep.subprocess, "Popen", return_value=proc),
                mock.patch.object(
                    capsweep,
                    "_wait_process_tree_stopped",
                    return_value=False,
                ),
                mock.patch.object(
                    capsweep.subprocess,
                    "run",
                    return_value=subprocess.CompletedProcess(["taskkill"], 1, b"", b""),
                ),
            ):
                items, _secs, tree_stopped = capsweep.run_group("nvenc", "g_nvenc.py", 5)

            self.assertFalse(tree_stopped)
            self.assertTrue(job.terminated)
            self.assertTrue(job.closed)
            rec = items[-1]
            self.assertFalse(rec["evidence"]["tree_stopped"])
            self.assertIn("NOT confirmed", rec["detail"])

    def test_normal_exit_with_orphaned_child_terminates_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            job = _FakeJob(active_sequence=[0])
            proc = _FakeProc(wait_side_effect=[0])
            with (
                mock.patch.object(capsweep, "WORK", tmp),
                mock.patch.object(capsweep, "_open_process_tree_job", return_value=job),
                mock.patch.object(capsweep.subprocess, "Popen", return_value=proc),
                mock.patch.object(
                    capsweep,
                    "_wait_process_tree_stopped",
                    side_effect=[False, True],
                ),
            ):
                items, _secs, tree_stopped = capsweep.run_group("nvenc", "g_nvenc.py", 5)

            self.assertTrue(tree_stopped)
            self.assertTrue(job.resumed)
            self.assertTrue(job.terminated)
            self.assertTrue(job.closed)
            rec = items[-1]
            self.assertEqual(rec["status"], "FAIL")
            self.assertIn("orphaned child process(es)", rec["detail"])

    def test_main_aborts_and_retains_gpu_lock_on_unconfirmed_cleanup(self):
        with tempfile.TemporaryDirectory() as tmp:
            lock_dir = os.path.join(tmp, "gpu.lock")
            out_json = os.path.join(tmp, "out.json")
            work_dir = os.path.join(tmp, "work")

            def fake_take_lock(path):
                os.mkdir(path)
                with open(os.path.join(path, "owner.txt"), "w", encoding="utf-8") as f:
                    f.write("99999 1000\n")
                return True

            called_groups = []

            def fake_run_group(name, _script, _timeout):
                called_groups.append(name)
                return (
                    [
                        {
                            "id": "%s.__process__" % name,
                            "group": name,
                            "status": "FAIL",
                            "evidence": {"tree_stopped": False},
                            "detail": "TIMEOUT after 5s; process tree termination NOT confirmed",
                        }
                    ],
                    5.0,
                    False,
                )

            with (
                mock.patch.object(capsweep, "WORK", work_dir),
                mock.patch.object(capsweep, "try_take_lock", side_effect=fake_take_lock),
                mock.patch.object(capsweep, "video_controllers", return_value=[]),
                mock.patch.object(capsweep, "run_group", side_effect=fake_run_group),
                mock.patch.object(capsweep.sys, "getwindowsversion", return_value=(10, 0, 26100), create=True),
                mock.patch.object(
                    sys,
                    "argv",
                    ["capsweep.py", "--out", out_json, "--only", "display,nvenc", "--gpu-lock", lock_dir],
                ),
            ):
                rc = capsweep.main()

            self.assertEqual(rc, 4)
            self.assertEqual(called_groups, ["display"])
            self.assertTrue(os.path.isdir(lock_dir))
            self.assertFalse(os.path.exists(os.path.join(lock_dir, "owner.txt")))
            self.assertTrue(os.path.exists(os.path.join(lock_dir, "unclean.txt")))
            with open(out_json, "r", encoding="utf-8") as f:
                data = json.load(f)
            self.assertEqual(data["header"]["aborted_unclean_cleanup"], "display")

    @unittest.skipUnless(sys.platform == "win32", "real Windows Job Object test requires win32")
    def test_win32_job_object_kills_helper_and_child_process(self):
        with tempfile.TemporaryDirectory() as tmp:
            child_pid_file = os.path.join(tmp, "child.pid")
            helper_script = os.path.join(tmp, "g_hang_with_child.py")
            with open(helper_script, "w", encoding="utf-8") as f:
                f.write(
                    "import subprocess, sys, time\n"
                    "c = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
                    "with open(%r, 'w', encoding='utf-8') as pf:\n"
                    "    pf.write(str(c.pid))\n"
                    "time.sleep(60)\n" % child_pid_file
                )

            with (
                mock.patch.object(capsweep, "WORK", tmp),
                mock.patch.object(capsweep, "HELPERS", tmp),
                mock.patch.object(
                    capsweep.subprocess,
                    "run",
                    side_effect=AssertionError("taskkill fallback must not be used when Job Object succeeds"),
                ),
            ):
                items, _secs, tree_stopped = capsweep.run_group("nvenc", "g_hang_with_child.py", 4)

            self.assertTrue(tree_stopped)
            rec = items[-1]
            self.assertEqual(rec["status"], "FAIL")
            self.assertTrue(rec["evidence"]["job_assigned"])
            self.assertTrue(rec["evidence"]["tree_stopped"])
            self.assertIn("process tree killed", rec["detail"])
            self.assertTrue(os.path.exists(child_pid_file))
            with open(child_pid_file, "r", encoding="utf-8") as f:
                child_pid = int(f.read().strip())
            import ctypes

            k = capsweep._k32()
            h = k.OpenProcess(0x1000, False, child_pid)
            if h:
                code = ctypes.c_ulong(0)
                got = k.GetExitCodeProcess(h, ctypes.byref(code))
                k.CloseHandle(h)
                self.assertTrue(got and code.value != 259, "child process survived Job Object termination")
            else:
                self.assertEqual(ctypes.get_last_error(), 87)



    def test_shipped_helper_classifiers(self):
        import ast, pathlib, re, types
        base = pathlib.Path(__file__).resolve().parent
        def load_defs(rel, names):
            path = base / rel
            tree = ast.parse(path.read_text())
            ns = {"re": re, "ModuleNotFoundError": ModuleNotFoundError, "isinstance": isinstance, "set": set, "bool": bool, "any": any}
            for n in tree.body:
                if (isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id.startswith("OPTIONAL_") for t in n.targets)) or (isinstance(n, ast.FunctionDef) and n.name in names):
                    exec(compile(ast.Module(body=[n], type_ignores=[]), str(path), "exec"), ns)
            return ns

        adesc = lambda vid, desc, flags=0, vmem=0: (0, None, types.SimpleNamespace(VendorId=vid, Description=desc, Flags=flags, VMem=vmem))
        gl = load_defs("helpers/g_opengl.py", {"_norm_gpu_name", "is_igpu_name", "classify_opengl_vendor"})["classify_opengl_vendor"]
        hyb_amd = [adesc(0x10DE, "NVIDIA GeForce RTX 4050 Laptop GPU", 0, 6*1024**3), adesc(0x1002, "AMD Radeon(TM) Graphics", 0, 4*1024**3)]
        hyb_780m = [adesc(0x10DE, "NVIDIA GeForce RTX 4060 Laptop GPU"), adesc(0x1002, "AMD Radeon 780M Graphics")]
        hyb_arc = [adesc(0x10DE, "NVIDIA GeForce RTX 4070 Laptop GPU"), adesc(0x8086, "Intel(R) Arc(TM) Graphics")]
        self.assertEqual(gl("NVIDIA Corporation", "RTX 4050", hyb_amd), (True, False))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon(TM) Graphics", hyb_amd), (False, True))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon 780M Graphics", hyb_780m), (False, True))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon(TM) 780M Graphics", hyb_780m), (False, True))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon 610M Graphics", hyb_780m), (False, False))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon(TM) Vega 8 Graphics", [adesc(0x10DE, "GTX 1650"), adesc(0x1002, "AMD Radeon Vega 8 Graphics")]), (False, True))
        self.assertEqual(gl("ATI Technologies Inc.", "Radeon RX Vega 64", [adesc(0x10DE, "RTX 4090"), adesc(0x1002, "Radeon RX Vega 64")]), (False, False))
        self.assertEqual(gl("Intel", "Intel(R) Arc(TM) Graphics", hyb_arc), (False, True))
        self.assertEqual(gl("Intel", "Intel(R) Arc(TM) 140V GPU", [adesc(0x10DE, "RTX 4060"), adesc(0x8086, "Intel(R) Arc(TM) 140V GPU")]), (False, True))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon(TM) Vega 5 Graphics", [adesc(0x10DE, "GTX 1650"), adesc(0x1002, "AMD Radeon Vega 5 Graphics")]), (False, True))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon RX 7900 XTX", [adesc(0x10DE, "RTX 4090"), adesc(0x1002, "AMD Radeon RX 7900 XTX")]), (False, False))
        self.assertEqual(gl("Intel", "Intel(R) Arc(TM) A770 Graphics", [adesc(0x10DE, "RTX 4090"), adesc(0x8086, "Intel(R) Arc(TM) A770 Graphics")]), (False, False))
        self.assertEqual(gl("Intel", "Intel(R) Iris(R) Xe MAX Graphics", [adesc(0x10DE, "RTX 3060"), adesc(0x8086, "Intel(R) Iris(R) Xe MAX Graphics")]), (False, False))
        self.assertEqual(gl("ATI Technologies Inc.", "AMD Radeon(TM) Graphics", [adesc(0x10DE, "RTX 4050", flags=2), adesc(0x1002, "AMD Radeon(TM) Graphics")]), (False, False))
        self.assertEqual(gl("Intel", "Intel(R) UHD Graphics", hyb_amd), (False, False))
        self.assertEqual(gl("Microsoft Corporation", "GDI Generic", hyb_amd), (False, False))

        nvml = load_defs("helpers/g_nvml.py", {"is_mobile_gpu_name", "classify_nvml_results"})
        self.assertTrue(nvml["is_mobile_gpu_name"]("NVIDIA GeForce RTX 4050 Laptop GPU"))
        self.assertFalse(nvml["is_mobile_gpu_name"]("NVIDIA GeForce RTX 4090"))
        self.assertEqual(nvml["classify_nvml_results"]([("nvmlDeviceGetNumFans", 3), ("nvmlDeviceGetFanSpeed_v2[0]", 3)], is_mobile=True)[0], "NOT TESTABLE HERE")
        self.assertEqual(nvml["classify_nvml_results"]([("nvmlDeviceGetUUID", 0), ("nvmlDeviceGetSerial", 3)], is_mobile=False)[0], "FAIL")

        nvapi = load_defs("helpers/g_nvapi.py", {"is_mobile_nvapi_name", "classify_nvapi_results"})
        self.assertTrue(nvapi["is_mobile_nvapi_name"]("NVIDIA GeForce RTX 4050 Laptop GPU"))
        self.assertEqual(nvapi["classify_nvapi_results"]([("NvAPI_GPU_GetTachReading", -104)], is_mobile=True)[0], "NOT TESTABLE HERE")
        self.assertEqual(nvapi["classify_nvapi_results"]([("NvAPI_GPU_GetTachReading", -104)], is_mobile=False)[0], "FAIL")

        dml = load_defs("helpers/g_directml.py", {"is_missing_optional_dml_pkg"})["is_missing_optional_dml_pkg"]
        self.assertTrue(dml(ModuleNotFoundError(name="numpy")))
        self.assertTrue(dml(ModuleNotFoundError(name="onnxruntime")))
        self.assertFalse(dml(ImportError("DLL load failed")))

if __name__ == "__main__":
    unittest.main()
