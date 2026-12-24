"""Synthetic soak runs for soak_judge.py. No game or GPU required."""
import io, json, unittest, zipfile
from datetime import datetime, timedelta
from pathlib import Path
from tempfile import TemporaryDirectory

from soak_judge import judge

T0 = datetime(2026, 12, 24, 22, 0, 0)          # crosses midnight on purpose


class SoakTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory(); self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name); self.d = self.root / "soak"; self.d.mkdir()

    def build(self, hours=5, per_hour=2, sn_ms=lambda h: 8.0, cp_ms=lambda h: 14.0, temp=lambda h: 65.0,
              vram=lambda h: 900, pool=lambda h: 300 << 20, handles=lambda h: 60000, events=None,
              done="COMPLETE", bad_iteration=None):
        import shutil
        shutil.rmtree(self.root, ignore_errors=True); self.d.mkdir(parents=True)     # each build starts clean
        runs = ["iteration,label,start,end,result"]; idle = ["time,iteration,vram_used_mib,pool_nonpaged_bytes,pool_paged_bytes,handles_total,handles_dwm,processes,temp_c"]
        temps = ["time,temp_c,power_w"]; n = 0; step = timedelta(minutes=60 // per_hour)
        for h in range(1, hours + 1):
            for k in range(per_hour):
                n += 1; start = T0 + timedelta(hours=h - 1) + k * step; label = f"soak-{n:03d}"
                it = self.root / label; it.mkdir()
                a, b, c, e = start + timedelta(seconds=30), start + timedelta(minutes=6), start + timedelta(minutes=12), start + timedelta(minutes=18)
                it.joinpath("log.txt").write_text("\n".join([
                    f"{start:%H:%M:%S} PREFLIGHT ok", f"{a:%H:%M:%S} sn r1 slots 36/256", f"{b:%H:%M:%S} sn r1 result.3dmark-result",
                    f"{b:%H:%M:%S} cp r1 slots 36/256", f"{c:%H:%M:%S} wk r1 slots 36/256", f"{e:%H:%M:%S} SUITE DONE"]))
                ms = sn_ms(h); t = [0.0]
                for i in range(3000): t.append(t[-1] + (ms * (3 if i % 200 == 0 else 1)) / 1000.0)
                buf = io.BytesIO()
                with zipfile.ZipFile(buf, "w") as z: z.writestr("RawMonitoringData.json", json.dumps({"BM/FPSTimes:E": t}))
                it.joinpath("sn_r1.3dmark-result").write_bytes(buf.getvalue())
                it.joinpath("cp_r1-frames.csv").write_text("frame,ms\n" + "\n".join(f"{i},{cp_ms(h)}" for i in range(2000)))
                it.joinpath("events.json").write_text(json.dumps({"system_display_events": [], "app_errors": []}))
                tt = a
                while tt <= e:
                    temps.append(f"{tt:%Y-%m-%dT%H:%M:%S},{temp(h)},570"); tt += timedelta(seconds=30)
                res = "FAIL sn r1" if bad_iteration == n else "OK"
                runs.append(f"{n},{label},{start:%Y-%m-%dT%H:%M:%S},{e:%Y-%m-%dT%H:%M:%S},{res}")
                ip = e + timedelta(seconds=90)
                idle.append(f"{ip:%Y-%m-%dT%H:%M:%S},{n},{vram(h)},{pool(h)},1,{handles(h)},900,180,40")
        self.d.joinpath("soak_runs.csv").write_text("\n".join(runs)); self.d.joinpath("soak_idle.csv").write_text("\n".join(idle))
        self.d.joinpath("soak_temp.csv").write_text("\n".join(temps))
        if events is not False: self.d.joinpath("soak_events.json").write_text(json.dumps(events or {"system": [], "application": []}))
        if done: self.d.joinpath("SOAK-DONE").write_text(done)
        return judge(self.d)

    def fails(self, res, text):
        self.assertEqual(res["verdict"], "FAIL", res)
        self.assertTrue(any(text in f for f in res["fails"]), res["fails"])

    def test_steady_run_passes(self):
        res = self.build()
        self.assertEqual((res["verdict"], res["fails"], res["hours"]), ("PASS", [], 5))
        self.assertIn(2, res["frame_ms"]["sn"]); self.assertIn("cp", res["frame_ms"])

    def test_first_hour_is_not_scored(self):
        self.assertEqual(self.build(sn_ms=lambda h: 12.0 if h == 1 else 8.0, temp=lambda h: 80 if h == 1 else 65)["verdict"], "PASS")

    def test_frame_time_needs_two_consecutive_hours(self):
        self.assertEqual(self.build(sn_ms=lambda h: 8.4 if h == 4 else 8.0)["verdict"], "PASS")       # one hour, +5%
        self.fails(self.build(sn_ms=lambda h: 8.4 if h >= 4 else 8.0), "sn: hours 4 and 5")
        self.assertEqual(self.build(sn_ms=lambda h: 8.2 if h >= 3 else 8.0)["verdict"], "PASS")      # +2.5%, inside the limit

    def test_cyberpunk_frames_are_judged_too(self):
        self.fails(self.build(cp_ms=lambda h: 15.0 if h >= 3 else 14.0), "cp: hours 3 and 4")

    def test_vram_growth(self):
        self.assertEqual(self.build(vram=lambda h: 960 if h == 5 else 900)["verdict"], "PASS")
        self.fails(self.build(vram=lambda h: 970 if h == 5 else 900), "VRAM at idle")

    def test_pool_must_be_higher_and_still_rising(self):
        mib = 1 << 20
        self.fails(self.build(pool=lambda h: (300 + h) * mib), "nonpaged pool")
        self.assertEqual(self.build(pool=lambda h: (300 if h < 3 else 305) * mib)["verdict"], "PASS")   # higher but flat
        self.assertEqual(self.build(pool=lambda h: 300 * mib + h * 1000)["verdict"], "PASS")           # rising, under 1 MiB

    def test_handles_must_be_higher_and_still_rising(self):
        self.fails(self.build(handles=lambda h: 60000 + 80 * h), "handles at idle")
        self.assertEqual(self.build(handles=lambda h: 60000 if h < 3 else 60500)["verdict"], "PASS")

    def test_temperature(self):
        self.assertEqual(self.build(temp=lambda h: 68 if h == 5 else 65)["verdict"], "PASS")
        self.fails(self.build(temp=lambda h: 69 if h == 5 else 65), "steady-state temperature")

    def test_any_event_fails(self):
        self.fails(self.build(events={"system": ["2026-12-25T00:10:00 4101 Display"], "application": []}), "event log (system)")
        self.fails(self.build(events=False), "event log was not checked")

    def test_incomplete_or_failed_soak_fails(self):
        self.fails(self.build(done="STOPPED-HOT"), "did not complete")
        self.fails(self.build(done=None), "did not complete")
        self.fails(self.build(bad_iteration=4), "iteration 4")

    def test_too_short_to_judge(self):
        res = self.build(hours=2)
        self.assertEqual(res["verdict"], "CANNOT JUDGE"); self.assertTrue(res["notes"])


if __name__ == "__main__":
    unittest.main()
