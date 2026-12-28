"""A private history peer supplies generated, finalized MP4s for real gaps."""
from contextlib import closing
import socket
import sqlite3
import struct
import subprocess as sp
import time
import unittest

from media import FF, pictures
from test_ingest import IngestFixture, UNIX
from test_source import annex_b, records
from test_clip import sample_positions


class Recovery(IngestFixture):
    def setUp(self):
        super().setUp()
        self.since = (int(time.time()) - 120) * 1000
        self.history = socket.socket(socket.AF_UNIX)
        self.addCleanup(self.history.close)
        self.history.bind(str(self.runtime / "history.sock"))
        self.history.listen()
        self.history.settimeout(8)
        self.settings = UNIX + f"source_format=h264\nrecover_since_ms={self.since}\n"
        path = self.runtime / "event.mp4"
        sp.run(FF + ["-i", self.video, "-frames:v", "40", "-c:v", "copy",
                     "-video_track_timescale", "90000", path], check=True, timeout=10)
        self.clip = path.read_bytes()
        self.positions = sample_positions(path)

    def scan(self):
        peer = self.history.accept()[0]
        peer.settimeout(6)
        stream = peer.makefile("rwb", buffering=0)
        peer.close()
        self.addCleanup(stream.close)
        action, camera, start, finish = stream.readline().split()
        self.assertEqual((action, camera, int(start)), (b"list", b"alpha", self.since * 90))
        self.assertGreater(int(finish), (self.since + 20000)*90)
        return stream

    def offer(self, stream, t, *, duration=4000, camera="alpha", size=None):
        length = len(self.clip) if size is None else size
        stream.write(f"clip {camera} {t*90} {(t+duration)*90} {length}\n".encode())
        return stream.readline()

    def count(self):
        with closing(sqlite3.connect(self.camera / "archive/index.sqlite")) as db:
            return db.execute("SELECT count(*) FROM fragments").fetchone()[0]

    def hevc(self, timing):
        second = self.runtime / "changed.mp4"
        sp.run(FF + ["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=10:duration=2",
                     "-c:v", "libx265", "-threads", "1", "-bf", "0", "-g", "20",
                     "-x265-params", f"pools=none:frame-threads=1:log-level=error:vui-timing-info={int(timing)}",
                     "-video_track_timescale", "90000", second], check=True, timeout=15)
        return second

    def test_container_timing_alone_cannot_certify_a_recovered_clip(self):
        clip = self.hevc(timing=False).read_bytes()
        self.start(settings=self.settings)
        session = self.scan()
        self.assertEqual(self.offer(session, self.since, duration=2000, size=len(clip)), b"get\n")
        session.write(clip)
        self.assertEqual(session.readline(), b"retry\n")
        self.assertEqual(self.count(), 0)

    def test_one_history_decoder_verifies_separate_recordings_in_a_listing(self):
        # A camera setting change between recordings must start a fresh codec.
        second = self.hevc(timing=True)
        self.reference = self.reference[:40] + pictures(second, {})
        t = self.since
        self.start(settings=self.settings)
        session = self.scan()
        for start, duration, data in ((t, 4000, self.clip), (t+6000, 2000, second.read_bytes())):
            self.assertEqual(self.offer(session, start, duration=duration, size=len(data)), b"get\n")
            session.write(data)
            self.assertEqual(session.readline(), b"stored\n")
        session.write(b"end\n")
        self.assert_no_commit()
        self.stop()
        self.assert_playback(t+8000, [(t, t+1000, 0), (t+1000, t+3000, 10),
                                     (t+3000, t+4000, 30), (t+6000, t+8000, 40)],
                             [f"unknown 0..{t} ms", f"unknown {t+4000}..{t+6000} ms"])
        self.assertEqual(self.errors.count(b"decoder pid "), 1, self.errors)

    def test_live_fills_the_gap_before_the_download_finishes(self):
        t = self.since
        self.start(settings=self.settings)
        session = self.scan()
        self.assertEqual(self.offer(session, t), b"get\n")
        session.write(self.clip[:100])
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", t)
                                + records(annex_b(self.frames[:40]), 0))
        self.reconnect()
        self.assertEqual(self.count(), 3)
        session.write(self.clip[100:])
        self.assertEqual(session.readline(), b"covered\n")
        self.assertEqual(self.count(), 3)
        self.stop()
        self.assert_playback(t+4000, [(t, t+1000, 0), (t+1000, t+3000, 10),
                                      (t+3000, t+4000, 30)], [f"unknown 0..{t} ms"])

    def test_outage_missed_notice_late_retry_while_live_then_restart(self):
        t = self.since
        self.start(settings=self.settings)
        session = self.scan()
        self.assertEqual(self.offer(session, t-1), b"skip\n")
        self.assertEqual(self.offer(session, t, camera="beta"), b"skip\n")
        self.assertEqual(self.offer(session, t, size=65 << 20), b"skip\n")
        self.assertEqual(self.offer(session, t+500000), b"skip\n")
        self.assertEqual(self.offer(session, t), b"get\n")
        # Hold the transfer open. Live video must commit independently.
        session.write(self.clip[:100])
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", t+6000)
                                + records(annex_b(self.frames[:40]), 0))
        self.health(2)
        session.close()
        self.connection.shutdown(socket.SHUT_WR)
        self.reconnect()
        session = self.scan()
        self.assertEqual(self.offer(session, t+6000), b"covered\n")
        self.assertEqual(self.count(), 3)
        self.assertEqual(self.offer(session, t), b"get\n")
        session.write(self.clip)
        self.assertEqual(session.readline(), b"stored\n")
        self.assertEqual(self.count(), 6)
        self.stop()
        self.start(settings=self.settings)
        # An upstream restart can repeat a page after losing the receipt.
        session = self.scan()
        self.assertEqual(self.offer(session, t), b"covered\n")
        self.assertEqual(self.count(), 6)
        self.assert_no_commit()  # Old recordings cannot signal live health.
        self.stop()
        self.assert_playback(t+10000, [(t, t+1000, 0), (t+1000, t+3000, 10),
                                      (t+3000, t+4000, 30), (t+6000, t+7000, 0),
                                      (t+7000, t+9000, 10), (t+9000, t+10000, 30)],
                             [f"unknown 0..{t} ms", f"unknown {t+4000}..{t+6000} ms"])

    def test_partial_overlap_and_damaged_prior_do_not_suppress_a_repair(self):
        t = self.since
        self.start(settings=self.settings)
        session = self.scan()
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", t)
                                + records(annex_b(self.frames[:10]), 0))
        self.reconnect()
        self.assertEqual(self.count(), 1)
        self.assertEqual(self.offer(session, t), b"get\n")
        session.write(self.clip)
        self.assertEqual(session.readline(), b"stored\n")
        self.assertEqual(self.offer(session, t), b"covered\n")
        with closing(sqlite3.connect(self.camera / "archive/index.sqlite")) as db:
            last = db.execute("SELECT id FROM fragments ORDER BY end90 DESC LIMIT 1").fetchone()[0]
        path = self.camera / "archive" / f"{last}.mp4"
        with path.open("r+b") as file:
            file.truncate(path.stat().st_size - 12)
        self.assertEqual(self.offer(session, t), b"get\n")
        session.write(self.clip)
        self.assertEqual(session.readline(), b"stored\n")
        self.assertEqual(self.offer(session, t), b"covered\n")

    def test_changed_cutoff_disables_recovery_without_stopping_live_video(self):
        self.start(settings=self.settings)
        self.scan().write(b"end\n")
        self.stop()
        self.start(settings=self.settings.replace(str(self.since), str(self.since-1000)))
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", self.since)
                                + records(annex_b(self.frames[:40]), 0))
        self.health(2)
        self.stop()
        self.assertIn(b"event=recovery_disabled", self.errors)
        self.assertEqual(self.count(), 3)
        self.history.setblocking(False)
        with self.assertRaises(BlockingIOError):
            self.history.accept()

    def test_corrupt_or_wrong_length_media_cannot_earn_a_receipt(self):
        t = self.since
        self.start(settings=self.settings)
        session = self.scan()
        damaged = bytearray(self.clip)
        left, right = self.positions[35:37]
        damaged[left+5:right] = bytes(right-left-5)
        for duration, data in [(4100, self.clip), (4000, self.clip[:-1024]), (4000, damaged)]:
            self.assertEqual(self.offer(session, t, duration=duration, size=len(data)), b"get\n")
            session.write(data)
            self.assertEqual(session.readline(), b"retry\n")
            self.assertEqual(self.count(), 0)
            self.assertEqual(list((self.camera / "archive").glob("*.mp4")), [])
            self.assertFalse((self.camera / ".capture-watch/recovery.part").exists())
        self.assertEqual(self.offer(session, t), b"get\n")
        session.write(self.clip)
        self.assertEqual(session.readline(), b"stored\n")
        self.assertEqual(self.count(), 3)


if __name__ == "__main__":
    unittest.main()
