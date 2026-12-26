"""Actual RTSP pull, MPEG-TS relay, archive commit and independent pixel checks."""

import json
import os
from pathlib import Path
import socket
import subprocess as sp
import tempfile
import unittest

from media import FF, ROOT, pictures
from rtsp_fixture import generate, pull
from watch import fragment_pictures


RECORDER = Path(os.environ.get("ARGUS_RECORDER", ROOT / "target/debug/argus-recorder"))


class Ingest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory()
        cls.addClassCleanup(folder.cleanup)
        cls.video = Path(folder.name) / "original.h264"
        cls.frames = generate(cls.video)
        cls.reference = pictures(cls.video, {})

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name)
        self.camera = root / "media/alpha"
        self.camera.mkdir(parents=True)
        self.runtime = root / "run/alpha"
        self.runtime.mkdir(parents=True, mode=0o700)
        (root / "media/.argus-volume").write_text("fixture")
        self.config = root / "recorder.conf"
        self.listener = socket.socket(socket.AF_UNIX)
        self.addCleanup(self.listener.close)
        self.listener.settimeout(15)
        self.listener.bind(str(self.runtime / "source.sock"))
        self.listener.listen()

    def start(self, idle=10000):
        self.config.write_text("volume_id=fixture\nreserve_mib=1\nmax_used_mib=1099511627776\n"
                               f"archive_fragments=2\nidle_ms={idle}\n")
        self.worker = sp.Popen([RECORDER, "serve", "alpha", self.config, self.camera.parent,
                                self.runtime.parent], stdout=sp.DEVNULL, stderr=sp.PIPE)
        self.addCleanup(self.stop)
        self.connection = self.listener.accept()[0]
        self.addCleanup(self.connection.close)

    def stop(self):
        if self.worker.poll() is None:
            self.worker.terminate()
        try:
            _, errors = self.worker.communicate(timeout=20)
        except sp.TimeoutExpired:
            self.worker.kill()
            self.worker.wait()
            raise
        self.assertEqual(self.worker.returncode, 0, errors)

    def reconnect(self):
        self.connection.close()
        self.connection = self.listener.accept()[0]
        self.addCleanup(self.connection.close)

    def assert_archive(self, end, expected, gaps, *, ticks=9000):
        self.reconnect()
        self.stop()
        rows = sp.check_output([RECORDER, "verify", self.camera, "0", str(end)],
                               text=True, timeout=15).splitlines()
        self.assertEqual([r for r in rows if r.startswith("unknown ")], gaps)
        fragments = [r.split() for r in rows if r.startswith("fragment ")]
        self.assertEqual([(int(r[-2]), int(r[-1])) for r in fragments],
                         [(start, finish) for start, finish, _ in expected])
        scratch = self.runtime / "one.mp4"
        for row, (start, finish, index) in zip(fragments, expected, strict=True):
            _, name, header, pos, length, _, _ = row
            decoded = fragment_pictures(self.camera / name, int(header), int(pos), int(length),
                                        scratch, {})
            self.assertEqual(len(decoded) * ticks, (finish - start) * 90)
            for i, (pts, duration, size, crc) in enumerate(decoded):
                self.assertEqual((int(pts), int(duration)), (start * 90 + i * ticks, ticks))
                self.assertEqual((size, crc), self.reference[index+i][2:])
        return fragments

    def test_udp_clock_wrap_and_variable_keyframe_intervals(self):
        self.start()
        pull(self.frames, self.connection, transport="udp").check_returncode()
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])

    def test_tcp_resolution_changes_within_and_across_archive_files(self):
        low, high = self.runtime / "low.h264", self.runtime / "high.h264"
        small = generate(low, size="640x360", fps=15, duration=1)
        large = generate(high, size="1920x1080", fps=15, duration=1)
        # Decode each original separately so the reference cannot silently
        # rescale every frame to the initial stream dimensions.
        first, second = pictures(low, {}), pictures(high, {})
        self.assertEqual([int(r[2]) for r in first], [640 * 360 * 3 // 2] * 15)
        self.assertEqual([int(r[2]) for r in second], [1920 * 1080 * 3 // 2] * 15)
        self.reference = first + second + first
        self.start()
        pull(small + large + small, self.connection, fps=15).check_returncode()
        rows = self.assert_archive(3000, [(0, 1000, 0), (1000, 2000, 15), (2000, 3000, 30)],
                                   [], ticks=6000)
        self.assertEqual(rows[0][1], rows[1][1])
        self.assertNotEqual(rows[1][1], rows[2][1])

    def test_tcp_mid_gop_eof_denial_and_new_clock_origin(self):
        self.start()
        pull(self.frames[:14], self.connection).check_returncode()
        self.reconnect()
        denied = pull([], self.connection, expired=True)
        self.assertNotEqual(denied.returncode, 0)
        self.assertIn(b"401", denied.stderr)
        self.reconnect()
        # The producer has an independent fixture clock. Both RTP sessions
        # start at the same timestamp, six seconds apart on that clock.
        pull(self.frames[:40], self.connection, start_ms=6000).check_returncode()
        self.assert_archive(10000, [(0, 1000, 0), (1000, 1400, 10), (6000, 7000, 0),
                                    (7000, 9000, 10), (9000, 10000, 30)],
                            ["unknown 1400..6000 ms"])

    def test_udp_lost_picture_cannot_extend_verified_coverage(self):
        self.start()
        pull(self.frames, self.connection, transport="udp", loss=5).check_returncode()
        self.assert_archive(4000, [(1000, 3000, 10), (3000, 4000, 30)], ["unknown 0..1000 ms"])

    def test_late_clip_is_placed_at_capture_time_and_only_fills_its_own_span(self):
        self.start()
        pull(self.frames[:14], self.connection, start_ms=6000).check_returncode()
        self.reconnect()
        pull(self.frames[:40], self.connection).check_returncode()
        self.assert_archive(8000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30),
                                   (6000, 7000, 0), (7000, 7400, 10)],
                            ["unknown 4000..6000 ms", "unknown 7400..8000 ms"])

    def test_variable_cadence_is_unknown_until_next_independent_picture(self):
        self.start()
        pull(self.frames[:40], self.connection, shift=4500).check_returncode()
        self.assert_archive(4050, [(1050, 3050, 10), (3050, 4050, 30)], ["unknown 0..1050 ms"])

    def test_sleeping_source_is_not_ready_and_cannot_fill_a_gap(self):
        self.start(idle=300)
        status = sp.run([RECORDER, "health", self.runtime], capture_output=True, timeout=5)
        self.assertEqual(status.returncode, 3)
        self.assertIn(b"ready=0", status.stdout)
        self.connection.settimeout(5)
        self.assertEqual(self.connection.recv(1), b"")
        self.assert_archive(3000, [], ["unknown 0..3000 ms"])

    def test_audio_alignment_on_input_and_video_only_on_disk(self):
        source = sp.check_output(FF + [
            "-f", "h264", "-framerate", "10", "-i", self.video,
            "-f", "lavfi", "-i", "sine=frequency=670:sample_rate=48000:duration=4.2",
            "-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy", "-c:a", "aac",
            "-output_ts_offset", "1", "-mpegts_copyts", "1", "-f", "mpegts", "-",
        ], timeout=15)
        packets = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-show_entries", "packet=stream_index,pts,duration",
            "-of", "json", "-",
        ], input=source, timeout=10))["packets"]
        video, audio = [[p for p in packets if p["stream_index"] == n] for n in (0, 1)]
        self.assertEqual(len(video), 42)
        self.assertEqual(video[0]["pts"] - audio[0]["pts"], 1920)  # one AAC frame
        self.assertLessEqual(abs(audio[-1]["pts"] + audio[-1]["duration"] - 5200 * 90), 1920)
        self.start()
        self.connection.sendall(source)
        self.assert_archive(5200, [(1000, 2000, 0), (2000, 4000, 10), (4000, 5200, 30)],
                            ["unknown 0..1000 ms"])
        for path in (self.camera / "archive").glob("*.mp4"):
            streams = sp.check_output(["ffprobe", "-v", "error", "-show_entries",
                                       "stream=codec_name", "-of", "csv=p=0", path], timeout=10)
            self.assertEqual(streams.splitlines(), [b"h264"])


if __name__ == "__main__":
    unittest.main()
