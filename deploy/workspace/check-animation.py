"""Offline rendering, telemetry and recording checks for stratum-animate."""
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

APP = Path(__file__).with_name("stratum-animate")
scene = runpy.run_path(str(APP))


class AnimationTest(unittest.TestCase):
    def test_frames(self):
        for name in scene["SCENES"]:
            for size in [(20, 4), (33, 14), (80, 24), (288, 77)]:
                previous = []
                for t in (0, 4, 8, 12):
                    lines = scene["draw"](*size, name, t, [], None)
                    self.assertLessEqual(len(lines), size[1])
                    self.assertTrue(scene["frame"](size, lines, previous))
                    previous = lines

    def test_feed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sample = json.dumps(dict(v=1, snapshot=dict(cpu_pct=6, mem_pct=42)))
            (root/"alpha.json").write_text(sample)
            (root/"bad.json").write_text("{")
            (root/"alias.json").symlink_to(root/"alpha.json")
            (root/"unsafe\033.json").write_text(sample)
            hosts = scene["telemetry"](root, ["alpha", "beta"])
            self.assertEqual([h[0] for h in hosts], ["alpha", "beta"])
            hosts[0] = ("alpha", 0, 6, 42)
            screen = "".join(scene["draw"](120, 36, "federation", 0, hosts, None))
            self.assertIn("STALE", screen)
            self.assertIn("awaiting frame", screen)

    def test_recording(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)/"demo.cast"
            subprocess.run([sys.executable, APP, "voice", "--seconds", "1",
                            "--fps", "4", "--cast", out], check=True)
            header, *events = map(json.loads, out.read_text().splitlines())
            self.assertEqual(header["version"], 2)
            self.assertEqual([e[0] for e in events], [0, .25, .5, .75])
            self.assertIn("VOICE", events[0][2])


if __name__ == "__main__":
    unittest.main()
