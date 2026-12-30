"""Check the phone export against two independently decoded smoke clips."""

import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess as sp
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from reference import require_hosted

require_hosted()
SMOKE = Path(sys.argv[1])
RECORDER = os.environ["ARGUS_RECORDER"]
VIEWER = Path(__file__).resolve().parents[1] / "scripts/viewer"


def frames(path):
    data = sp.check_output([
        "ffmpeg", "-v", "error", "-xerror", "-threads", "1", "-i", path, "-threads", "1",
        "-fps_mode", "passthrough", "-enc_time_base", "1:90000", "-f", "framehash", "-",
    ], timeout=30)
    rows = []
    for line in data.splitlines():
        if not line.startswith(b"#"):
            _, _, pts, duration, _, digest = line.split(b",")
            rows.append((int(pts), int(duration), digest))
    return rows


class Review(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.camera = SMOKE / "fixture"
        self.site = self.root / "view"

    def export(self, start, end, *options, error=None):
        result = sp.run([VIEWER, RECORDER, self.camera, str(start), str(end), self.site, *options],
                        capture_output=True, text=True, timeout=45)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            self.assertFalse(self.site.exists())
            return None
        self.assertEqual(result.returncode, 0, result.stderr)
        html = (self.site / "index.html").read_text()
        self.assertNotIn(str(self.camera), html)
        self.assertNotIn("</script><script>", html)
        self.assertFalse(list(self.site.glob("*.sqlite*")))
        return json.loads(re.search(r'<script id="archive" type="application/json">(.+?)</script>',
                                    html).group(1))

    def test_two_sources_original_pictures_gap_and_safe_name(self):
        name = "Cửa trước </script><script>"
        site = self.export(0, 9000, "--name", name, "--add", "Garage", self.camera)
        self.assertEqual((site["start"], site["duration"]), ("0", 810000))
        self.assertEqual([cam["name"] for cam in site["cameras"]], [name, "Garage"])
        for i, row in enumerate(site["cameras"]):
            self.assertEqual([tuple(clip[:2]) for clip in row["clips"]],
                             [(0, 360000), (450000, 810000)])
            for j, source in enumerate(("0-4000", "5000-9000")):
                stem = f"{i}-{j}"
                self.assertEqual(row["clips"][j][2:], [320, 192])
                self.assertTrue((self.site / f"{stem}.jpg").read_bytes().startswith(b"\xff\xd8"))
                self.assertEqual(frames(self.site / f"{stem}.mp4"), frames(SMOKE / f"{source}.mp4"))

    def test_equal_sessions_share_one_entry_but_keep_distinct_media(self):
        smoke = runpy.run_path(str(VIEWER.with_name("smoke")))
        root = self.root / "recordings"
        self.camera = root / "fixture"
        self.camera.mkdir(parents=True)
        with tempfile.TemporaryDirectory() as runtime:
            streams = {t: smoke["generate"](t) for t in (0, 4, 9)}
            smoke["record"](RECORDER, root, Path(runtime) / "fixture", streams)
        site = self.export(0, 11000)
        self.assertEqual(site["cameras"][0]["clips"],
                         [[0, 720000, 320, 192, 2], [810000, 990000, 320, 192]])
        self.assertEqual(frames(self.site / "0-0.mp4"), frames(SMOKE / "0-4000.mp4"))
        self.assertEqual(frames(self.site / "0-1.mp4"), frames(SMOKE / "5000-9000.mp4"))
        self.assertEqual(frames(self.site / "0-2.mp4"), frames(SMOKE / "5000-9000.mp4")[:20])

    def test_only_requested_fragments_are_exposed(self):
        site = self.export(180000, 630000, "--ticks90k")
        self.assertEqual((site["start"], site["duration"]), ("180000", 450000))
        clips = site["cameras"][0]["clips"]
        self.assertEqual([tuple(c[:2]) for c in clips], [(0, 180000), (270000, 450000)])
        self.assertEqual(frames(self.site / "0-0.mp4"),
                         [(pts - 180000, dur, h) for pts, dur, h in frames(SMOKE / "0-4000.mp4")[20:]])
        self.assertEqual(frames(self.site / "0-1.mp4"), frames(SMOKE / "5000-9000.mp4")[:20])

    def test_unknown_only_window_has_no_pictures(self):
        site = self.export(4000, 5000)
        self.assertEqual(site["cameras"][0]["clips"], [])
        self.assertFalse(list(self.site.glob("*.mp4")))
        self.assertFalse(list(self.site.glob("*.jpg")))

    def test_reject_partial_exports(self):
        self.export(500, 4000, error="select whole fragments")
        self.export(0, 3100, error="select whole fragments")

    def test_damage_aborts_publication(self):
        self.camera = shutil.copytree(self.camera, self.root / "damaged")
        video = next((self.camera / "archive").glob("*.mp4"))
        video.write_bytes(video.read_bytes()[:-127])
        self.export(0, 9000, error="verify")


if __name__ == "__main__":
    unittest.main(argv=sys.argv[:1], verbosity=2)
