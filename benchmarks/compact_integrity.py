"""Regression for strict slice termination in scripts/build-compact."""
from pathlib import Path
import subprocess as sp
import tempfile
import unittest

from media import FF, pictures
from test_clip import sample_positions
from test_ingest import RECORDER


class CompactIntegrity(unittest.TestCase):
    def test_missing_payload_needs_an_intact_replay(self):
        for codec, size, index, tail in [
            ("hevc", "320x180", 7, True),
            ("hevc", "640x360", 1, False),
            ("h264", "640x360", 9, False),
        ]:
            with self.subTest(codec=codec, size=size, picture=index):
                self.check_loss(codec, size, index, tail)

    def check_loss(self, codec, size, index, tail):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "archive").mkdir()
            raw = root / f"source.{codec}"
            encoder = ["-c:v", "libx264"] if codec == "h264" else [
                "-c:v", "libx265", "-x265-params",
                "pools=none:frame-threads=1:log-level=error:open-gop=0",
            ]
            sp.run(FF + [
                "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=15:duration=2",
                *encoder, "-preset", "veryfast", "-threads", "2", "-b:v", "1800k",
                "-g", "30", "-bf", "0", "-sc_threshold", "0", raw,
            ], check=True, timeout=15)
            source = raw.read_bytes()
            positions = sample_positions(raw)
            self.assertEqual(len(positions), 30)
            start, end = positions[index:index+2]
            self.assertGreater(end - start, 368)
            # Lose one payload before muxing. The new sample lengths and the
            # storage CRC describe the shortened bytes correctly.
            at = end - 184 if tail else (start + end) // 2
            cut = source[:at] + source[at+184:]

            def recover():
                sp.run([RECORDER, "recover", root], check=True, timeout=10)

            def admit(number, data):
                path = root / f".capture-watch/{number}.pending"
                sp.run(FF + [
                    "-r", "15", "-f", codec, "-i", "-", "-c:v", "copy",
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
