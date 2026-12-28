"""Local app exports. Only generated video and silence enter these tests."""

from pathlib import Path
import subprocess as sp
import tempfile
import unittest

from media import FF, pictures
from test_ingest import RECORDER


def sample_positions(path):
    rows = sp.check_output(["ffprobe", "-v", "error", "-select_streams", "v:0",
                            "-show_entries", "packet=pos", "-of", "csv=p=0", path],
                           timeout=10)
    return [int(line) for line in rows.splitlines()]


def video_hash(path):
    return sp.check_output(FF + ["-i", path, "-map", "0:v:0", "-c", "copy",
                                 "-f", "hash", "-"], timeout=10)


class ClipImport(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.file = self.root / "private-name.mp4"
        self.dest = self.root / "verified"

    def generate(self, codec="h264", *options):
        encoder = (["-c:v", "libx264"] if codec == "h264" else
                   ["-c:v", "libx265", "-x265-params", "pools=none:frame-threads=1:log-level=error"])
        sp.run(FF + ["-f", "lavfi", "-i", "testsrc2=size=160x96:rate=15:duration=2",
                     "-f", "lavfi", "-i", "anullsrc=duration=2", "-c:a", "aac",
                     *encoder, "-threads", "1", "-bf", "0", "-g", "15",
                     "-fps_mode", "passthrough", "-output_ts_offset", "12",
                     "-metadata", "title=private-title", "-movflags", "+faststart",
                     *options, self.file], check=True, timeout=15)

    def command(self, *args):
        with self.file.open("rb") as stream:
            result = sp.run([RECORDER, *args], stdin=stream, capture_output=True, timeout=15)
        self.assertNotIn(b"private-", result.stdout + result.stderr)
        return result

    def rejected(self, reason):
        result = self.command("import-clip", self.dest)
        self.assertNotEqual(result.returncode, 0, result)
        self.assertIn(reason, result.stderr)
        self.assertEqual(list(self.dest.iterdir()), [])

    def test_export_is_video_only_lossless_and_relative(self):
        for codec in ("h264", "hevc"):
            with self.subTest(codec=codec):
                self.file = self.root / f"private-{codec}.mp4"
                self.generate(codec)
                source = self.file.read_bytes()
                self.assertIn(b"private-title", source)
                check = self.command("check-clip")
                self.assertEqual(check.returncode, 0, check)
                self.assertEqual(check.stdout, f"codec={codec} samples=30 avg_fps=15/1\n"
                                 "packet_duration_ms=2000\n".encode())
                self.assertFalse(self.dest.exists())
                dest = self.root / codec
                result = self.command("import-clip", dest)
                self.assertEqual(result.returncode, 0, result)
                self.assertEqual(dest.stat().st_mode & 0o077, 0)
                clip = dest / "0-2000.mp4"
                self.assertNotIn(b"private-title", clip.read_bytes())
                tracks = sp.check_output(["ffprobe", "-v", "error", "-show_entries",
                                          "stream=codec_type", "-of", "csv=p=0", clip], timeout=10)
                self.assertEqual(tracks, b"video\n")
                self.assertEqual(video_hash(clip), video_hash(self.file))
                original = pictures(self.file, {})
                actual = pictures(clip, {})
                self.assertEqual(len(original), 30)
                self.assertEqual(int(original[0][0]), 12 * 90000)
                self.assertEqual([int(row[0]) for row in actual], list(range(0, 180000, 6000)))
                self.assertEqual([r[1:] for r in actual], [r[1:] for r in original])
                report = sp.check_output([RECORDER, "verify", dest, "0", "14000"], timeout=10)
                self.assertEqual(report, b"unknown 2000..14000 ms\nverified 1 clips\n")
                self.assertNotEqual(self.command("import-clip", dest).returncode, 0)
                self.assertEqual(video_hash(clip), video_hash(self.file))
                self.assertEqual(self.file.read_bytes(), source)

    def test_cut_between_complete_pictures_is_not_a_shorter_export(self):
        self.generate()
        # Leave 27 frames at 15 fps. The 1800 ms prefix passes both
        # playback and standalone boundary checks on its own.
        positions = sample_positions(self.file)
        self.assertEqual(len(positions), 30)
        with self.file.open("r+b") as stream:
            stream.truncate(positions[27])
        self.assertNotEqual(self.command("check-clip").returncode, 0)
        self.rejected(b"incomplete MP4")

    def test_intact_timing_does_not_prove_playback(self):
        self.generate()
        start = sample_positions(self.file)[5]
        with self.file.open("r+b") as stream:
            stream.seek(start)
            length = int.from_bytes(stream.read(4), "big")
            self.assertGreater(length, 10)
            stream.seek(start + 5)
            stream.write(bytes(length - 1))
        check = self.command("check-clip")
        self.assertEqual(check.returncode, 0, check)
        self.rejected(b"decode failed")

    def test_missing_picture_cannot_be_replaced_by_a_longer_previous_picture(self):
        self.generate("h264", "-vf", r"select=not(eq(n\,4))")
        self.rejected(b"contiguous fixed-rate")

    def test_never_silently_choose_the_first_of_two_video_tracks(self):
        self.generate("h264", "-map", "0:v", "-map", "0:v")
        self.rejected(b"ambiguous video tracks")


if __name__ == "__main__":
    unittest.main()
