"""Regression for the strict HEVC decoder in scripts/build-compact."""
from pathlib import Path
import subprocess as sp
import tempfile
import unittest

from media import FF, pictures
from test_clip import sample_positions
from test_ingest import RECORDER


class CompactIntegrity(unittest.TestCase):
    def test_missing_hevc_slice_tail_needs_an_intact_replay(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "archive").mkdir()
            raw = root / "source.hevc"
            sp.run(FF + [
                "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=15:duration=2",
                "-c:v", "libx265", "-preset", "veryfast", "-threads", "2", "-b:v", "1800k",
                "-g", "30", "-bf", "0", "-x265-params",
                "pools=none:frame-threads=1:log-level=error:open-gop=0", raw,
            ], check=True, timeout=15)
            source = raw.read_bytes()
            positions = sample_positions(raw)
            self.assertEqual(len(positions), 30)
            self.assertGreater(positions[8] - positions[7], 184)
            # Lose one payload before muxing. The new sample lengths and the
            # storage CRC describe the shortened bytes correctly.
            cut = source[:positions[8]-184] + source[positions[8]:]

            def recover():
                sp.run([RECORDER, "recover", root], check=True, timeout=10)

            def admit(number, data):
                path = root / f".capture-watch/{number}.pending"
                sp.run(FF + [
                    "-r", "15", "-f", "hevc", "-i", "-", "-c:v", "copy",
                    "-movie_timescale", "90000", "-video_track_timescale", "90000",
                    "-movflags", "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
                    "-f", "mp4", path,
                ], input=data, check=True, timeout=10)
                self.assertEqual(len(sample_positions(path)), 30)
                recover()
                return sp.check_output([RECORDER, "verify", root, "0", "2000"], timeout=10)

            recover()
            self.assertEqual(admit(1, cut), b"unknown 0..2000 ms\n")
            self.assertIn(b"archive/2.mp4", admit(2, source))
            self.assertEqual(pictures(root / "archive/2.mp4", {}), pictures(raw, {}))


if __name__ == "__main__":
    unittest.main()
