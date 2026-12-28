"""Replay completed station downloads through the real recorder and verifier."""
import os
import struct
import subprocess as sp
import unittest

from adapters.compare import film
from media import pictures
from test_ingest import IngestFixture


class HomeBase(IngestFixture):
    def relay(self, data, count):
        return sp.run([os.environ["REPLAY"], "source", "0", "1", str(count)],
                      input=data, capture_output=True, timeout=10)

    def test_missing_transfer_tail_publishes_nothing_then_full_retry_plays(self):
        path = self.runtime / "camera.hevc"
        data, _, _ = film(path, "h265", "640x360", 10, 40, False)
        self.reference = pictures(path, {})
        interrupted = self.relay(data[:-100], 40)
        self.assertNotEqual(interrupted.returncode, 0)
        self.assertEqual(interrupted.stdout, b"")
        complete = self.relay(data, 40)
        self.assertEqual(complete.returncode, 0, complete.stderr)
        self.start(settings="source_format=hevc\n")
        self.connection.sendall(complete.stdout)
        self.assert_archive(4000, [(0, 2000, 0), (2000, 4000, 20)], [])

    def test_large_split_recording_over_32_mib_survives_the_round_trip(self):
        path = self.runtime / "camera.h264"
        data, _, splits = film(path, "h264", "1920x1080", 10, 20, True)
        self.assertGreater(len(data), 32 << 20)
        self.assertGreater(splits, 0)
        self.reference = pictures(path, {})
        complete = self.relay(data, 20)
        self.assertEqual(complete.returncode, 0, complete.stderr)
        self.start(settings="source_format=h264\n")
        self.connection.sendall(complete.stdout)
        self.assert_archive(2000, [(0, 2000, 0)], [])

    def test_losing_a_middle_chunk_in_one_picture_cannot_verify_the_clip(self):
        path = self.runtime / "camera.h264"
        data, _, _ = film(path, "h264", "1920x1080", 10, 5, True)
        # An interior continuation has the same sequence as its neighbors.
        length = 4 + 22 + 400000
        for offset in (0, length, 2 * length):
            self.assertEqual(struct.unpack_from("<H", data, offset + 10)[0], 0)
        damaged = self.relay(data[:length] + data[2 * length:], 5)
        self.assertEqual(damaged.returncode, 0, damaged.stderr)
        self.start(settings="source_format=h264\n")
        self.connection.sendall(damaged.stdout)
        self.assert_archive(500, [], ["unknown 0..500 ms"])
        self.assertIn(b"rejected fragment", self.errors)

    def test_rounded_station_time_keeps_video_but_cannot_claim_fixed_cadence(self):
        path = self.runtime / "camera.hevc"
        data, original, _ = film(path, "h265", "640x360", 15, 589, False)
        result = sp.run([os.environ["REPLAY"], "homebase3", "0", "1", "589"],
                        input=data, capture_output=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(result.stdout == original, "compressed video changed")
        recovered = self.runtime / "recovered.hevc"
        recovered.write_bytes(result.stdout)
        self.assertEqual(len(pictures(recovered, {})), 589)
        refused = self.relay(data, 589)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn(b"cadence", refused.stderr)
        self.assertEqual(refused.stdout, b"")


if __name__ == "__main__":
    unittest.main()
