"""Actual RTSP pull, MPEG-TS relay, archive commit and independent pixel checks."""

from contextlib import closing, suppress
import fcntl
from fractions import Fraction
import json
import os
from pathlib import Path
import resource
import select
import shutil
import signal
import socket
import sqlite3
import struct
import subprocess as sp
import tempfile
import time
import unittest
import zlib

from archive_faults import child_muxers
from media import FF, ROOT, fixture, pictures
from rtsp_fixture import generate, pull
from watch import fragment_pictures


RECORDER = Path(os.environ.get("ARGUS_RECORDER", ROOT / "target/debug/argus-recorder"))
UNIX = "source_clock=unix_ms\n"


def ts_pid(data, pos):
    return int.from_bytes(data[pos+1:pos+3], "big") & 8191


class IngestFixture(unittest.TestCase):
    expected_exit = 0
    recorder = RECORDER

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

    def launch(self, idle=10000, settings="", *, stdout=sp.DEVNULL, stderr=sp.PIPE):
        self.config.write_text("volume_id=fixture\nreserve_mib=1\nmax_used_mib=1099511627776\n"
                               f"archive_fragments=2\nidle_ms={idle}\n{settings}")
        self.worker = sp.Popen([self.recorder, "serve", "alpha", self.config, self.camera.parent,
                                self.runtime.parent], stdout=stdout, stderr=stderr)
        self.addCleanup(self.stop)

    def start(self, idle=10000, settings="", *, stdout=sp.DEVNULL, stderr=sp.PIPE):
        self.launch(idle, settings, stdout=stdout, stderr=stderr)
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
        self.errors = errors
        self.assertEqual(self.worker.returncode, self.expected_exit, errors)

    def reconnect(self):
        self.connection.close()
        self.connection = self.listener.accept()[0]
        self.addCleanup(self.connection.close)

    def assert_no_commit(self):
        status = sp.run([RECORDER, "health", self.runtime], capture_output=True, timeout=5)
        self.assertEqual(status.returncode, 3, status.stderr)
        self.assertIn(b" verified=0 ", status.stdout)

    def health(self, commits):
        deadline = time.monotonic() + 12
        while True:
            result = sp.run([RECORDER, "health", self.runtime], capture_output=True,
                            text=True, timeout=3)
            self.assertIn(result.returncode, (0, 3), result.stderr)
            status = dict(pair.split("=", 1) for pair in result.stdout.split())
            if int(status["verified"]) >= commits:
                self.assertEqual(result.returncode, 0, status)
                return status
            self.assertLess(time.monotonic(), deadline, status)
            self.assertIsNone(self.worker.poll())

    def assert_archive(self, end, expected, gaps, *, ticks=9000, exact=False):
        self.reconnect()
        self.stop()
        return self.assert_playback(end, expected, gaps, ticks=ticks, exact=exact)

    def assert_playback(self, end, expected, gaps, *, ticks=9000, exact=False):
        units = ["--ticks90k"] if exact else []
        scale = 1 if exact else 90
        rows = sp.check_output([RECORDER, "verify", self.camera, *units, "0", str(end)],
                               text=True, timeout=15).splitlines()
        self.assertEqual([r for r in rows if r.startswith("unknown ")], gaps)
        tag = "fragment90k " if exact else "fragment "
        fragments = [r.split() for r in rows if r.startswith(tag)]
        self.assertEqual([(int(r[-2]), int(r[-1])) for r in fragments],
                         [(start, finish) for start, finish, _ in expected])
        scratch = self.runtime / "one.mp4"
        for row, (start, finish, index) in zip(fragments, expected, strict=True):
            _, name, header, pos, length, _, _ = row
            decoded = fragment_pictures(self.camera / name, int(header), int(pos), int(length),
                                        scratch, {})
            self.assertEqual(len(decoded) * ticks, (finish - start) * scale)
            for i, (pts, duration, size, crc) in enumerate(decoded):
                self.assertEqual((int(pts), int(duration)), (start * scale + i * ticks, ticks))
                self.assertEqual((size, crc), self.reference[index+i][2:])
        return fragments


class Ingest(IngestFixture):

    def test_running_recorder_keeps_its_workers_when_the_binary_is_replaced(self):
        epoch = 1_750_000_000_000
        path = self.runtime / "source.ts"
        fixture(path, "sd", 2)
        self.reference = pictures(path, {})
        self.recorder = self.runtime.parent / "recorder"
        shutil.copy(RECORDER, self.recorder)
        self.start(settings=UNIX)
        # The recorder has connected but cannot spawn its muxer until it
        # receives the source clock. Replace only this test's private copy.
        replacement = self.runtime.parent / "next"
        replacement.write_bytes(b"pending build")
        replacement.replace(self.recorder)
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch) + path.read_bytes())
        self.assert_archive(epoch+2000, [(epoch, epoch+2000, 0)], [f"unknown 0..{epoch} ms"])

    def test_concealed_slice_is_not_verified_video(self):
        # Destroy the middle of one predicted picture without touching the
        # packet boundaries, cadence, slice header or the next keyframe.
        path = self.runtime / "source.ts"
        fixture(path, "sd", 4)
        self.reference = pictures(path, {})
        self.assertEqual(len(self.reference), 40)
        positions = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_packets",
            "-show_entries", "packet=pos", "-of", "json", path,
        ], timeout=10))["packets"]
        damaged = bytearray(path.read_bytes())
        pos = int(positions[3]["pos"]) + 188
        self.assertLess(pos + 188, int(positions[4]["pos"]))
        self.assertEqual(damaged[pos:pos+3], b"\x47\x01\x00")
        self.assertEqual(damaged[pos+3] >> 4, 1)  # payload only
        damaged[pos+4:pos+188] = b"\xff" * 184
        strict = sp.run(FF + ["-threads", "1", "-err_detect", "crccheck+explode",
                              "-i", "-", "-f", "null", "-"], input=damaged,
                        capture_output=True, timeout=10)
        self.assertNotEqual(strict.returncode, 0)
        self.start()
        self.connection.sendall(damaged)
        rows = self.assert_archive(4000, [(2000, 4000, 20)], ["unknown 0..2000 ms"])
        self.assertIn(b"rejected fragment", self.errors)

        # Reproduce an index made by an older verifier. Its stored checksum
        # agrees with the damaged bytes. Scrub and review still have to fail.
        _, name, header, pos, *_ = rows[0]
        first = (self.camera / name).read_bytes()[:int(pos)]
        with closing(sqlite3.connect(self.camera / "archive/index.sqlite")) as db:
            db.execute("INSERT INTO fragments VALUES(NULL,?,?,?,?,?,0,180000)",
                       (int(Path(name).stem), int(header), int(header),
                        int(pos)-int(header), zlib.crc32(first)))
            db.commit()
        for mode in ("coverage", "verify", "review"):
            query = sp.run([RECORDER, mode, self.camera, "0", "2000"],
                           capture_output=True, timeout=10)
            if mode == "coverage":
                self.assertEqual(query.returncode, 0, query.stderr)
                self.assertTrue(query.stdout.startswith(b"fragment "))
            else:
                self.assertEqual(query.returncode, 1, query.stderr)
                self.assertEqual(query.stdout, b"unknown 0..2000 ms\n" if mode == "verify" else b"")

    def assert_recorder_child(self, pid):
        proc = Path(f"/proc/{pid}")
        self.assertTrue((proc / "exe").samefile(RECORDER))
        self.assertIn(f"PPid:\t{self.worker.pid}\n", (proc / "status").read_text())

    def kill_muxer(self):
        self.start()
        self.connection.settimeout(3)
        # The muxer must still be waiting for input when we kill it.
        self.connection.sendall(b"\x47\x1f\xff\x10" + b"\xff"*184)
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            for child in child_muxers(self.worker.pid):
                with os.fdopen(os.pidfd_open(child), "rb") as handle:
                    self.assert_recorder_child(child)
                    signal.pidfd_send_signal(handle.fileno(), signal.SIGKILL)
                    self.assertTrue(select.select([handle], [], [], 3)[0])
                    return
        self.fail("muxer did not start")

    def test_muxer_exit_during_a_pause_reconnects_before_source_timeout(self):
        self.kill_muxer()
        self.assertEqual(self.connection.recv(1), b"")
        self.reconnect()
        self.assert_no_commit()

    def test_full_notification_pipe_cannot_stall_or_kill_recording(self):
        read, write = os.pipe()
        with os.fdopen(read, "rb") as sink, os.fdopen(write, "wb") as notifications:
            size = fcntl.fcntl(write, fcntl.F_GETPIPE_SZ)
            self.assertEqual(os.write(write, bytes(size)), size)
            self.start(stdout=notifications)
            pull(self.frames[:40], self.connection).check_returncode()
            self.assertEqual(self.health(2)["media_end_ms"], "3000")
            # The subsequent closed reader must be harmless too.
            sink.close()
            self.reconnect()
            pull(self.frames[:40], self.connection, start_ms=4000).check_returncode()
            self.assert_archive(8000, [(a+d, b+d, i) for d in (0, 4000)
                                      for a, b, i in ((0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30))], [])
            self.assertIn(b"notification", self.errors)
        self.assertNotIn(b"panicked", self.errors)

    def test_read_only_queries_report_a_broken_pipe_without_a_panic(self):
        self.start()
        pull(self.frames[:40], self.connection).check_returncode()
        self.health(2)
        read, write = os.pipe()
        os.close(read)
        with os.fdopen(write, "wb") as lost:
            for args in (["verify", self.camera, "0", "6000"],
                         ["coverage", self.camera, "5000", "6000"],
                         ["health", self.runtime], ["storage", self.config, self.camera.parent]):
                result = sp.run([RECORDER, *args], stdout=lost,
                                stderr=sp.PIPE, timeout=5)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn(b"BrokenPipe", result.stderr)
                self.assertNotIn(b"panicked", result.stderr)

    def test_stopped_journal_cannot_block_workers_or_reconnect(self):
        journal, sender = socket.socketpair()
        with journal, sender:
            sender.setblocking(False)
            with self.assertRaises(BlockingIOError):
                while True:
                    sender.send(bytes(4096))
            sender.setblocking(True)
            self.config.write_text("source_clock=unknown\n")
            invalid = sp.run([RECORDER, "serve", "alpha", self.config, self.camera.parent,
                              self.runtime.parent], stderr=sender, timeout=5)
            self.assertEqual(invalid.returncode, 78)
            self.start(stderr=sender)
            pull(self.frames[:40], self.connection).check_returncode()
            status = self.health(2)
            self.assertEqual(status["media_end_ms"], "3000")
            self.assertEqual(status["log_loss"], "1")
            # Close the journal during capture, including the next muxer start.
            journal.close()
            self.reconnect()
            pull(self.frames[:40], self.connection, start_ms=4000).check_returncode()
            self.assert_archive(8000, [(a+d, b+d, i) for d in (0, 4000)
                                      for a, b, i in ((0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30))], [])
            self.assertTrue(os.get_blocking(sender.fileno()))

    def test_shared_log_pipe_cannot_block_recording(self):
        read, write = os.pipe()
        with os.fdopen(read, "rb"), os.fdopen(write, "wb") as sink:
            size = fcntl.fcntl(write, fcntl.F_GETPIPE_SZ)
            self.assertEqual(os.write(write, bytes(size)), size)
            self.start(stdout=sink, stderr=sp.STDOUT)
            pull(self.frames[:40], self.connection).check_returncode()
            self.assertEqual(self.health(2)["log_loss"], "1")
            self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])
            self.assertTrue(os.get_blocking(write))

    def test_stalled_clock_must_release_the_source(self):
        self.start(idle=500, settings=UNIX)
        self.connection.sendall(b"ARGUS01\n")
        self.connection.settimeout(5)
        self.assertEqual(self.connection.recv(1), b"")
        self.assert_archive(1000, [], ["unknown 0..1000 ms"])
        self.assertIn(b"source clock timeout", self.errors)

    def test_dead_muxer_must_release_the_source_without_waiting_for_idle(self):
        # Keep sending past socket capacity after the child closes stdin.
        self.kill_muxer()
        with self.assertRaises((ConnectionResetError, BrokenPipeError)):
            self.connection.sendall((b"\x47" + bytes(187)) * 10000)
        self.reconnect()
        self.assert_no_commit()

    def test_local_pts_wrap_during_a_timed_session(self):
        self.start(settings=UNIX)
        epoch = 1_750_000_000_000
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch))
        # First PTS is about 1.7 seconds before the 33-bit wrap.
        pull(self.frames[:40], self.connection, start_ms=95_442_000).check_returncode()
        a = epoch + 95_442_000
        self.assert_archive(a+4000, [(a, a+1000, 0), (a+1000, a+3000, 10),
                                     (a+3000, a+4000, 30)], [f"unknown 0..{a} ms"])

    def test_wrap_during_stream_discovery_preserves_the_first_group(self):
        # Early rollover can clear the demuxer's DTS on the next three
        # pictures even though their presentation timestamps are intact.
        start = 95_443_318
        self.start()
        self.connection.sendall(self.rollover_stream(start))
        self.assert_archive(start+4000, [(start, start+1000, 0), (start+1000, start+3000, 10),
                                         (start+3000, start+4000, 30)],
                            [f"unknown 0..{start} ms"])

    def test_out_of_range_mov_jump_cannot_be_rewritten_as_one_tick(self):
        # The MP4 muxer can move a last, single-picture group to the
        # previous DTS plus one tick if the gap reaches INT_MAX.
        clip = sp.check_output(FF + [
            "-framerate", "10", "-i", self.video, "-frames:v", "11", "-c:v", "copy",
            "-bsf:v", "setts=ts='N*9000+eq(N,10)*(2147483647-9000)':time_base=1/90000:duration=9000",
            "-mpegts_copyts", "1", "-f", "mpegts", "-",
        ], timeout=10)
        pts = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-show_entries", "packet=pts", "-of", "json", "-",
        ], input=clip, timeout=10))["packets"]
        self.assertEqual([p["pts"] for p in pts], [i*9000 for i in range(10)] + [81000+2147483647])
        self.start()
        self.connection.sendall(clip)
        self.assert_archive(2147573647, [(0, 90000, 0)],
                            ["unknown 90000..2147573647 ticks90k"], exact=True)

    def rollover_stream(self, first_ms, absent=None):
        frames = self.frames[:40]
        if absent is not None:
            frames[absent] = []
        clip = pull(frames, sp.PIPE, start_ms=first_ms)
        clip.check_returncode()
        packets = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-correct_ts_overflow", "0", "-show_entries", "packet=pts",
            "-of", "json", "-f", "mpegts", "-",
        ], input=clip.stdout, timeout=10))["packets"]
        self.assertEqual([p["pts"] for p in packets],
                         [((first_ms + i*100)*90) % (1 << 33) for i in range(40) if i != absent])
        return clip.stdout

    def test_local_pts_wrap_keeps_a_missing_picture_unknown(self):
        # The last P picture is missing before an IDR at wire tick 28.
        # Guessing one interval across the wrap moves all later pictures early.
        first_ms = 95_440_718
        wire = self.rollover_stream(first_ms, 29)
        epoch = 1_750_000_000_000
        self.start(settings=UNIX)
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch) + wire)
        a = (epoch + first_ms)*90
        self.assert_archive(a+360000, [(a, a+90000, 0), (a+270000, a+360000, 30)],
                            [f"unknown 0..{a} ticks90k", f"unknown {a+90000}..{a+270000} ticks90k"],
                            exact=True)

    def watch_clips(self, wire, spans, gaps):
        root = self.camera / "watch"
        self.worker = sp.Popen([RECORDER, "watch", root, self.runtime / "source.sock"],
                               stdout=sp.PIPE, stderr=sp.PIPE)
        self.addCleanup(self.stop)
        with self.listener.accept()[0] as conn:
            conn.sendall(wire)
        with self.listener.accept()[0]:
            self.stop()
        files = [root / f"hour-{a//3_600_000:06}/{a}-{b}.mp4" for a, b in spans]
        self.assertEqual(sp.check_output(
            [RECORDER, "coverage", root, str(spans[0][0]), str(spans[-1][1])],
            text=True, timeout=10).splitlines(),
            [f"clip {f.relative_to(root)}" for f in files] + gaps)
        return [frame for path in files for frame in pictures(path, {})]

    def check_standalone(self, start, absent=None):
        wire = self.rollover_stream(start, absent)
        expected = [(i, (start+i*100)*90) for i in range(40) if i != absent]

        def check_frames(frames):
            self.assertEqual(len(frames), len(expected))
            for (pts, dt, size, crc), (i, tick) in zip(frames, expected, strict=True):
                self.assertEqual((int(pts), int(dt)), (tick, 9000))
                self.assertEqual((size, crc), self.reference[i][2:])

        with self.subTest(mode="record"):
            root = self.camera / "record"
            result = sp.run([RECORDER, "record", root], input=wire, capture_output=True, timeout=15)
            if absent is None:
                self.assertEqual(result.returncode, 0, result.stderr)
                check_frames(pictures(root / f"{start}-{start+4000}.mp4", {}))
            else:
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(b"expected contiguous fixed-rate video", result.stderr)
                self.assertEqual(list(root.iterdir()), [])

        with self.subTest(mode="watch"):
            # The two-second target lands at the next keyframe, at 3 s.
            end = start + (2900 if absent is not None else 3000)
            gaps = [] if absent is None else [f"unknown {end}..{start+3000} ms"]
            check_frames(self.watch_clips(wire, [(start, end), (start+3000, start+4000)], gaps))

    def test_standalone_rollover_keeps_a_gap_at_the_cut(self):
        self.check_standalone(95_440_718, 29)

    def test_standalone_early_rollover_preserves_every_picture(self):
        self.check_standalone(95_443_318)

    def check_schedule(self, gop, gap_ticks, spans, gaps, count=90):
        path = self.runtime / "outage.ts"
        sp.run(FF + [
            "-f", "lavfi", "-i", "testsrc2=size=160x96:rate=15:duration=6",
            "-frames:v", str(count), "-c:v", "libx264", "-threads", "1", "-g", str(gop),
            "-bf", "0", "-sc_threshold", "0", "-bsf:v",
            f"setts=ts='N*6000+gte(N,30)*{gap_ticks}':time_base=1/90000:duration=6000",
            "-mpegts_copyts", "1", "-omit_video_pes_length", "0", path,
        ], check=True, timeout=10)
        source = pictures(path, {})
        self.assertEqual([int(t) for t, *_ in source],
                         [i*6000 + (gap_ticks if i >= 30 else 0) for i in range(count)])
        return self.watch_clips(path.read_bytes(), spans, gaps), source

    def test_standalone_skips_elapsed_cuts_after_an_outage(self):
        self.assertEqual(*self.check_schedule(5, 900000, [(0, 2000), (12000, 14000),
                                                          (14000, 16000)], ["unknown 2000..12000 ms"]))

    def test_standalone_waits_for_whole_milliseconds_after_a_short_outage(self):
        # The first key past four seconds is at 4066 2/3 ms.
        self.assertEqual(*self.check_schedule(5, 36000, [(0, 2000), (2400, 4400),
                                                         (4400, 6400)], ["unknown 2000..2400 ms"]))

    def test_standalone_fractional_gops_can_form_whole_clips(self):
        # Only every third key has an integral millisecond timestamp.
        self.assertEqual(*self.check_schedule(16, 0, [(0, 3200), (3200, 6000)], []))

    def test_standalone_does_not_join_a_valid_prefix_to_a_fractional_restart(self):
        # The IDR immediately after the loss cannot begin a whole-ms clip.
        # The next key starts at 2400 ms and the last picture ends at 6 s.
        actual, source = self.check_schedule(5, 6000, [(0, 2000), (2400, 4400), (4400, 6000)],
                                             ["unknown 2000..2400 ms"], count=89)
        self.assertEqual(actual, source[:30] + source[35:])

    def test_timed_reconnect_preserves_the_residual_tick_and_one_missing_picture(self):
        source = self.runtime / "restart.h264"
        generate(source, fps=15, duration=1)
        self.reference = pictures(source, {})
        epoch = 1_750_000_000_000
        base = epoch * 90
        self.start(settings=UNIX)
        # FFmpeg rounds 11 and 344 us to 1 and 31 ticks. The first two
        # connections touch exactly. One picture is missing before the third.
        for i, (ms, us) in enumerate(((0, 11), (933, 344), (1933, 344))):
            if i:
                self.reconnect()
            self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch + ms))
            sp.run(FF + ["-framerate", "15", "-i", source, "-frames:v", "14", "-c:v", "copy",
                         "-mpegts_copyts", "1", "-output_ts_offset", f"{us}us", "-f", "mpegts", "-"],
                   stdout=self.connection, check=True, timeout=10)
        self.assert_archive(
            base+258001,
            [(base+1, base+84001, 0), (base+84001, base+168001, 0), (base+174001, base+258001, 0)],
            [f"unknown 0..{base+1} ticks90k", f"unknown {base+168001}..{base+174001} ticks90k"],
            ticks=6000, exact=True,
        )

    def test_new_clock_requires_a_new_connection_even_on_packet_boundary(self):
        epoch = 1_750_000_000_000
        parts = []
        for ms in (0, 4000):
            with (self.runtime / "clip.ts").open("w+b") as out:
                pull(self.frames[:40], out, start_ms=ms).check_returncode()
                out.seek(0)
                parts.append(out.read())
        self.start(settings=UNIX)
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch) + parts[0])
        with suppress(BrokenPipeError, ConnectionResetError):
            self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch+30000) + parts[1])
        self.assert_archive(epoch+8000, [(epoch, epoch+1000, 0), (epoch+1000, epoch+3000, 10),
                                         (epoch+3000, epoch+4000, 30)],
                            [f"unknown 0..{epoch} ms", f"unknown {epoch+4000}..{epoch+8000} ms"])
        self.assertIn(b"MPEG-TS sync", self.errors)

    def test_missing_clock_index_cannot_reclassify_pending_archive(self):
        self.start(settings=UNIX)
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", 1_750_000_000_000))
        pull(self.frames[:40], self.connection).check_returncode()
        self.reconnect()
        self.stop()
        archive = self.camera / "archive"
        first = next(archive.glob("*.mp4"))
        pending = self.camera / ".capture-watch" / (first.stem + ".pending")
        os.link(first, pending)
        index = archive / "index.sqlite"
        index.rename(self.camera / "lost.sqlite")
        for empty in (False, True):
            if empty:
                index.touch()
            result = sp.run([RECORDER, "recover", self.camera], capture_output=True, timeout=5)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b"missing archive index", result.stderr)
            self.assertTrue(pending.samefile(first))
            self.assertEqual(index.exists(), empty)

    def test_unknown_archive_version_prevents_a_service_restart_loop(self):
        self.start()
        self.stop()
        with closing(sqlite3.connect(self.camera / "archive/index.sqlite")) as db:
            db.execute("PRAGMA user_version=99")
        result = sp.run(self.worker.args, capture_output=True, timeout=5)
        self.assertEqual(result.returncode, 78, result.stderr)
        self.assertIn(b"unsupported archive schema", result.stderr)

    def test_timed_writer_cannot_relabel_a_relative_archive(self):
        self.start()
        pull(self.frames[:40], self.connection).check_returncode()
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])
        self.config.write_text(self.config.read_text() + UNIX)
        wrong = sp.run([RECORDER, "serve", "alpha", self.config, self.camera.parent,
                        self.runtime.parent], capture_output=True, timeout=5)
        self.assertEqual(wrong.returncode, 78, wrong.stderr)
        self.assertIn(b"clock", wrong.stderr)
        history = sp.check_output([RECORDER, "history", self.camera, "0", "4000"], timeout=5)
        self.assertEqual(history, b"indexed 0..4000 ms\n")

    def groups(self, rate, repeat):
        movie = sp.check_output(FF + [
            "-f", "lavfi", "-i", f"testsrc2=size=160x96:rate={rate}:duration=2",
            "-threads", "1", "-c:v", "libx264", "-g", str(rate), "-sc_threshold", "0",
            "-bf", "0", "-x264-params", f"repeat-headers={repeat}", "-movie_timescale",
            "90000", "-video_track_timescale", "90000", "-movflags",
            "+frag_keyframe+delay_moov+default_base_moof+skip_trailer", "-f", "mp4", "-",
        ], timeout=10)
        self.assertEqual(movie.count(b"moof"), 2)
        split = movie.rindex(b"moof") - 4
        return movie[:split], bytearray(movie[split:])

    def test_warm_decoder_rechecks_the_track_clock_and_entire_sample_extent(self):
        first, last = self.groups(10, 0)
        init = first[:first.index(b"moof")-4]
        changed = bytearray(init)
        clock = init.index(b"mdhd") + 16
        self.assertEqual(struct.unpack_from(">I", init, clock), (90000,))
        struct.pack_into(">I", changed, clock, 45000)
        extra_description = bytearray(init)
        count = init.index(b"stsd") + 8
        self.assertEqual(struct.unpack_from(">I", init, count), (1,))
        struct.pack_into(">I", extra_description, count, 2)
        # The last sample still decodes, but the table no longer describes
        # the entire payload. A complete-looking suffix must not be ignored.
        extra = last + b"\0"
        size = last.index(b"mdat") - 4
        struct.pack_into(">I", extra, size, len(extra)-size)
        endpoint, peer = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        endpoint.settimeout(10)
        with (tempfile.TemporaryFile() as src,
              sp.Popen([RECORDER, "decode-worker90k"], stdin=src, stdout=peer) as child,
              endpoint, peer):
            peer.close()

            def inspect(data):
                src.seek(0)
                src.write(data)
                src.truncate()
                src.flush()
                endpoint.sendall(b"\x02")
                return struct.unpack_from("<QQ", endpoint.recv(22))

            for damaged in (changed + last, extra_description + last, init + extra):
                self.assertEqual(inspect(first), (0, 90000))
                self.assertEqual(inspect(damaged), (0, 0))
                self.assertEqual(inspect(init + last), (90000, 180000))
        self.assertEqual(child.returncode, 0)

    def test_damaged_access_unit_delimiter_cannot_certify_the_group(self):
        for profile, delimiter in [("sd", b"\x09\xf0"), ("hevc", b"\x46\x01\x50")]:
            with self.subTest(profile=profile):
                path = self.runtime / f"{profile}.ts"
                fixture(path, profile, 2)
                clean = sp.check_output([RECORDER, "mux-worker90k", "0"],
                                        input=path.read_bytes(), timeout=10)
                prefix = len(delimiter).to_bytes(4, "big") + delimiter
                pos = clean.rindex(prefix) + 4
                self.assertGreater(pos, clean.index(b"mdat") + 8)
                damaged = bytearray(clean)
                # A receiver can signal a damaged NAL with forbidden_zero_bit.
                # The adjacent slice still decodes to the original picture.
                if profile == "hevc":
                    damaged[pos+1] = 0  # invalid nuh_temporal_id_plus1
                else:
                    damaged[pos] |= 0x80
                camera = self.runtime / profile
                (camera / "archive").mkdir(parents=True)
                sp.run([RECORDER, "recover", camera], check=True, timeout=10)
                for serial, data in enumerate((damaged, clean), 1):
                    (camera / f".capture-watch/{serial}.pending").write_bytes(data)
                    sp.run([RECORDER, "recover", camera], check=True, timeout=10)
                    result = sp.check_output([RECORDER, "verify", camera, "0", "2000"], timeout=10)
                    if serial == 1:
                        self.assertEqual(result, b"unknown 0..2000 ms\n")
                    else:
                        self.assertIn(b"archive/2.mp4", result)
                        self.assertEqual(pictures(camera / "archive/2.mp4", {}), pictures(path, {}))

    def test_in_band_rate_change_cannot_set_the_next_groups_duration(self):
        # The middle group supplies its own 15 fps sequence header. The final
        # one must use the 10 fps movie header again, even in a warm worker.
        first, last = self.groups(10, 0)
        _, middle = self.groups(15, 1)
        struct.pack_into(">I", last, last.index(b"mfhd")+8, 3)
        struct.pack_into(">Q", last, last.index(b"tfdt")+8, 180000)
        duration = last.index(b"tfhd")+12
        self.assertEqual(struct.unpack_from(">I", last, duration), (9000,))
        for declared, tail in [(9000, "fragment90k"), (6000, "unknown")]:
            camera = self.runtime / str(declared)
            (camera / "archive").mkdir(parents=True)
            sp.run([RECORDER, "recover", camera], check=True, timeout=5)
            struct.pack_into(">I", last, duration, declared)
            (camera / ".capture-watch/1.pending").write_bytes(first + middle + last)
            sp.run([RECORDER, "recover", camera], check=True, timeout=10)
            report = sp.check_output([RECORDER, "verify", camera, "--ticks90k", "0", "270000"],
                                     text=True, timeout=10).splitlines()
            self.assertEqual([row.split()[0] for row in report], ["fragment90k", "fragment90k", tail])
            self.assertTrue(report[0].endswith(" 0 90000") and report[1].endswith(" 90000 180000"))
            if declared == 9000:
                self.assertTrue(report[2].endswith(" 180000 270000"))
            else:
                self.assertEqual(report[2], "unknown 180000..270000 ticks90k")

    def test_unsupported_picture_hints_never_block_valid_video(self):
        path = self.runtime / "444.ts"
        sp.run(FF + ["-f", "lavfi", "-i", "testsrc=size=160x96:rate=10:duration=4",
                     "-threads", "1", "-c:v", "libx264", "-pix_fmt", "yuv444p",
                     "-g", "10", "-sc_threshold", "0", "-bf", "0",
                     "-mpegts_copyts", "1", path], check=True, timeout=10)
        self.reference = pictures(path, {})
        self.start()
        self.connection.sendall(path.read_bytes())
        status = self.health(2)
        self.assertEqual((status["picture"], status["repeat"]), ("unknown", "unknown"))
        self.assertEqual(status["unchanged_ms"], "0")
        self.assert_archive(4000, [(t*1000, t*1000+1000, t*10) for t in range(4)], [])

    def sized_transport(self, start_ms=0, *, frames=None, fps=10):
        video = self.frames[:40] if frames is None else frames
        clip = pull(video, sp.PIPE, start_ms=start_ms, fps=fps)
        clip.check_returncode()
        data = bytearray(clip.stdout)
        packets = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-show_entries", "packet=pos,pts",
            "-of", "json", "-",
        ], input=data, timeout=10))["packets"]
        return data, packets

    def video_length_field(self, data, pos):
        self.assertEqual(data[pos+1] & 0xc0, 0x40)
        pes = pos + 4 + (1+data[pos+4] if data[pos+3] & 0x20 else 0)
        self.assertEqual(data[pes:pes+4], b"\0\0\1\xe0")
        return slice(pes+4, pes+6)

    def test_transport_error_before_wrap_preserves_the_next_clean_group(self):
        start = 95_440_718
        data, packets = self.sized_transport(start)
        pos = int(packets[26]["pos"])
        self.assertTrue(data[pos+1] & 0x40)
        data[pos+1] |= 0x80
        # The error bit can disappear at a PES start during demux.
        result = sp.run([RECORDER, "record", self.runtime / "clip"], input=data,
                        capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(list((self.runtime / "clip").iterdir()), [])
        self.start()
        self.connection.sendall(data)
        self.assert_archive(start+4000, [(start, start+1000, 0), (start+1000, start+2600, 10),
                                         (start+3000, start+4000, 30)],
                            [f"unknown 0..{start} ms", f"unknown {start+2600}..{start+3000} ms"])
        self.assertIn(b"transport error", self.errors)

    def unsized_transport(self):
        data, packets = self.sized_transport()
        for entry in packets:
            data[self.video_length_field(data, int(entry["pos"]))] = b"\0\0"
        return data, packets

    def test_two_marks_on_an_unsized_keyframe_cannot_taint_the_next_one(self):
        data, packets = self.unsized_transport()
        key = int(packets[10]["pos"])
        self.assertLess(key+188, int(packets[11]["pos"]))
        self.assertEqual(ts_pid(data, key+188), ts_pid(data, key))
        self.assertTrue(data[key+188+3] & 0x10)
        data[key+1] |= 0x80
        data[key+189] |= 0x80
        self.start()
        self.connection.sendall(data)
        # The parser flags two preceding pictures on this unsized stream.
        self.assert_archive(4000, [(0, 800, 0), (3000, 4000, 30)], ["unknown 800..3000 ms"])

    def test_displaced_flags_inside_a_damaged_run_preserve_the_next_key(self):
        data, packets = self.unsized_transport()
        for i in (6, 7, 8):
            data[int(packets[i]["pos"])+1] |= 0x80
        self.start()
        self.connection.sendall(data)
        self.assert_archive(4000, [(0, 400, 0), (1000, 3000, 10), (3000, 4000, 30)],
                            ["unknown 400..1000 ms"])

    def send_marked_pictures(self, seconds, marks):
        path = self.runtime / "small.h264"
        frames = generate(path, size="32x32", fps=15, duration=seconds)
        self.reference = pictures(path, {})
        data, packets = self.sized_transport(frames=frames, fps=15)
        self.assertEqual(len(packets), 15 * seconds)
        for i in marks:
            pos = int(packets[i]["pos"])
            self.assertTrue(data[pos+1] & 0x40)
            data[pos+1] |= 0x80
        # Keep the initial tables but omit their repetitions so both
        # incidents can reach the worker in the same input buffer.
        first = int(packets[0]["pos"])
        video = b"".join(data[i:i+188] for i in range(first, len(data), 188)
                         if ts_pid(data, i) == ts_pid(data, first))
        self.start()
        self.connection.sendall(data[:first] + video)

    def test_a_burst_must_not_swallow_clean_video_before_a_second_error(self):
        self.send_marked_pictures(6, [*range(6, 38), 51])
        # IDR 45 begins a clean interval before the independent fault at 51.
        self.assert_archive(6000, [(0, 400, 0), (3000, 3400, 45), (5000, 6000, 75)],
                            ["unknown 400..3000 ms", "unknown 3400..5000 ms"], ticks=6000)

    def test_separate_faults_in_one_read_keep_the_clean_keyframe_between_them(self):
        self.send_marked_pictures(8, [*range(6, 70, 2), 81])
        # IDRs 15 and 45 each survive alone until the next even picture.
        self.assert_archive(720000, [
            (0, 36000, 0), (90000, 96000, 15), (270000, 276000, 45),
            (450000, 486000, 75), (630000, 720000, 105),
        ], ["unknown 36000..90000 ticks90k", "unknown 96000..270000 ticks90k",
            "unknown 276000..450000 ticks90k", "unknown 486000..630000 ticks90k"],
            ticks=6000, exact=True)

    def counter_jump(self, reset, *, extra=0, damaged=False):
        data, packets = self.sized_transport()
        if extra:
            pos = int(packets[9]["pos"])
            field = self.video_length_field(data, pos)
            length = int.from_bytes(data[field], "big")
            self.assertGreater(length, 0)
            data[field] = (length+extra).to_bytes(2, "big")
            if damaged:
                data[pos+1] |= 0x80
        key = int(packets[10]["pos"])
        self.assertTrue(data[key+3] & 0x20 and data[key+4])
        self.assertFalse(data[key+5] & 0x80)
        if reset:
            data[key+5] |= 0x80
        for i in range(key, len(data), 188):
            if ts_pid(data, i) == ts_pid(data, key):
                data[i+3] ^= 8
        self.start()
        self.connection.sendall(data)

    def test_counter_jump_at_a_keyframe_requires_a_new_clean_key(self):
        self.counter_jump(False)
        self.assert_archive(4000, [(0, 1000, 0), (3000, 4000, 30)], ["unknown 1000..3000 ms"])

    def test_signalled_counter_reset_keeps_the_whole_stream(self):
        self.counter_jump(True)
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])

    def test_errored_length_cannot_explain_a_counter_jump(self):
        self.counter_jump(False, extra=40, damaged=True)
        self.assert_archive(4000, [(0, 800, 0), (3000, 4000, 30)], ["unknown 800..3000 ms"])

    def test_one_missing_byte_cannot_explain_eight_payloads(self):
        self.counter_jump(False, extra=1)
        self.assert_archive(4000, [(0, 800, 0), (3000, 4000, 30)], ["unknown 800..3000 ms"])

    def misdeclared_key(self, delta):
        data, packets = self.sized_transport()
        # The demuxer reports the size error on the already marked predecessor.
        data[int(packets[9]["pos"])+1] |= 0x80
        field = self.video_length_field(data, int(packets[10]["pos"]))
        length = int.from_bytes(data[field], "big")
        self.assertGreater(length, 1)
        data[field] = (length + delta).to_bytes(2, "big")
        self.start()
        self.connection.sendall(data)
        self.assert_archive(4000, [(0, 900, 0), (3000, 4000, 30)], ["unknown 900..3000 ms"])

    def test_keyframe_short_of_its_declaration_cannot_restart_after_an_error(self):
        self.misdeclared_key(1)

    def test_keyframe_longer_than_its_declaration_cannot_restart_after_an_error(self):
        self.misdeclared_key(-1)

    def test_bad_auxiliary_pid_during_discovery_cannot_stop_video(self):
        data, packets = self.sized_transport()
        pos = int(packets[0]["pos"])
        self.assertNotEqual(ts_pid(data, pos), 257)
        self.start()
        self.connection.sendall(data[:pos] + b"\x47\x01\x01\x00" + bytes(184) + data[pos:])
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])

    def test_scrambled_flag_on_video_cannot_be_ignored(self):
        data, packets = self.sized_transport()
        # Keep the pixels decodable so the video decoder alone would accept them.
        data[int(packets[26]["pos"])+3] |= 0x80
        self.start()
        self.connection.sendall(data)
        self.assert_archive(4000, [(0, 1000, 0), (1000, 2600, 10), (3000, 4000, 30)],
                            ["unknown 2600..3000 ms"])

    def test_whole_pes_loss_does_not_discard_the_next_clean_key(self):
        data, packets = self.sized_transport()
        first, key = (int(packets[i]["pos"]) for i in (29, 30))
        # Lose the previous picture in transit, preserving the counter
        # step, timing, tables and every byte of the following keyframe.
        keep = bytearray()
        for pos in range(first, key, 188):
            if ts_pid(data, pos) != ts_pid(data, first):
                keep.extend(data[pos:pos+188])
        self.assertNotEqual((key-first-len(keep))//188 % 16, 0)
        self.start()
        self.connection.sendall(data[:first] + keep + data[key:])
        self.assert_archive(4000, [(0, 1000, 0), (1000, 2900, 10), (3000, 4000, 30)],
                            ["unknown 2900..3000 ms"])

    def test_last_lost_payload_belongs_to_the_short_declared_picture(self):
        data, packets = self.sized_transport()
        first, key = (int(packets[i]["pos"]) for i in (29, 30))
        final = max(i for i in range(first, key, 188) if ts_pid(data, i) == ts_pid(data, first))
        self.assertGreater(final, first)
        self.assertTrue(data[final+3] & 0x10)
        self.start()
        self.connection.sendall(data[:final] + data[final+188:])
        self.assert_archive(4000, [(0, 1000, 0), (1000, 2800, 10), (3000, 4000, 30)],
                            ["unknown 2800..3000 ms"])

    def test_a_second_header_on_disk_must_not_restart_pending_recovery(self):
        self.start()
        pull(self.frames[:40], self.connection).check_returncode()
        rows = self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])
        first, last = (self.camera / rows[i][1] for i in (0, 2))
        self.assertNotEqual(first, last)
        camera = self.runtime / "torn"
        (camera / "archive").mkdir(parents=True)
        sp.run([RECORDER, "recover", camera], check=True, timeout=10)
        pending = camera / ".capture-watch/1.pending"
        combined = first.read_bytes() + last.read_bytes()
        pending.write_bytes(combined)
        # The live worker can send a new movie. One pending file must
        # still contain a single initialization and an intact prefix.
        sp.run([RECORDER, "recover", camera], check=True, timeout=10)
        rejected = pending.with_suffix(".rejected")
        self.assertTrue(rejected.is_file(), "malformed file was sealed instead of quarantined")
        self.assertEqual(rejected.read_bytes(), combined)
        result = sp.check_output([RECORDER, "verify", camera, "0", "4000"], timeout=10,
                                 text=True).splitlines()
        self.assertEqual([r for r in result if r.startswith("unknown")], ["unknown 3000..4000 ms"])
        self.assertEqual([r.split()[-2:] for r in result if r.startswith("fragment ")],
                         [["0", "1000"], ["1000", "3000"]])

    def test_finite_clip_refuses_a_header_without_its_declared_picture(self):
        data, packets = self.sized_transport()
        pos = int(packets[30]["pos"])
        clean = self.runtime / "complete"
        sp.run([RECORDER, "record", clean], input=data[:pos], check=True, timeout=10)
        self.assertEqual([p.name for p in clean.iterdir()], ["0-3000.mp4"])

        field = self.video_length_field(data, pos)
        pes = field.start - 4
        header = data[pes:pes+9+data[pes+8]]
        self.assertGreater(int.from_bytes(data[field], "big"), len(header)-6)
        # Use adaptation stuffing to end a whole TS packet at the PES header.
        cut = data[:pos+4]
        cut[-1] |= 0x20
        size = 188 - 5 - len(header)
        cut += bytes([size, 0]) + b"\xff"*(size-1) + header
        self.assertEqual(len(cut), pos+188)
        target = self.runtime / "incomplete"
        result = sp.run([RECORDER, "record", target], input=cut, capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(list(target.iterdir()), [])

    def test_cut_in_sized_picture_preserves_the_previous_picture(self):
        data, packets = self.sized_transport()
        # EOF inside the third keyframe. The source need not signal an error.
        pos = int(packets[30]["pos"])
        self.assertGreater(int(packets[31]["pos"]) - pos, 188)
        self.start()
        self.connection.sendall(data[:pos + 188])
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10)], ["unknown 3000..4000 ms"])
        self.assertIn(b"incomplete video PES", self.errors)

    def test_tables_and_stuffing_inside_a_cut_picture_preserve_the_prior_gop(self):
        data, packets = self.sized_transport()
        # Move each keyframe's PAT and PMT one transport packet later.
        # Finish the first interleaved picture, then cut the next one short.
        stream = bytearray(data)
        for n in (10, 30):
            pos = int(packets[n]["pos"])
            tables = data[pos-376:pos]
            self.assertEqual((tables[:3], tables[188:191]), (b"\x47\x40\x00", b"\x47\x50\x00"))
            self.assertGreater(int(packets[n+1]["pos"]) - pos, 188)
            stream[pos-376:pos+188] = data[pos:pos+188] + tables
        self.start()
        cut = int(packets[30]["pos"])
        # An adaptation-only packet keeps the video's continuity counter.
        header = (0x47, data[cut+1] & 31, data[cut+2], 0x20 | (data[cut+3] & 15))
        padding = bytes((*header, 183, 0)) + b"\xff"*182
        # Enough null payload to falsely complete the picture if counted.
        count = (int(packets[31]["pos"]) - cut)//188
        stuffing = (b"\x47\x1f\xff\x10" + b"\xff"*184)*count
        wire = stream[:cut+188] + padding + stuffing
        self.connection.sendall(wire)
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10)], ["unknown 3000..4000 ms"])
        self.assertIn(b"incomplete video PES", self.errors)

    def test_partial_hevc_picture_preserves_the_exact_59_picture_prefix(self):
        path = self.runtime / "sized.ts"
        sp.run(FF + ["-f", "lavfi", "-i", "testsrc2=size=160x96:rate=15:duration=4",
                     "-c:v", "libx265", "-threads", "1", "-g", "30", "-bf", "0",
                     "-x265-params", "pools=none:frame-threads=1:scenecut=0:open-gop=0:log-level=error",
                     "-omit_video_pes_length", "0", "-mpegts_copyts", "1", path],
               check=True, timeout=15)
        self.reference = pictures(path, {})
        self.assertEqual(len(self.reference), 60)
        packets = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-show_entries", "packet=pos,pts",
            "-of", "json", path,
        ], timeout=10))["packets"]
        self.assertEqual(packets[-1]["pts"], 354000)
        cut = int(packets[-1]["pos"]) + 188
        self.assertLess(cut, path.stat().st_size)
        self.start()
        self.connection.sendall(path.read_bytes()[:cut])
        self.assert_archive(360000, [(0, 180000, 0), (180000, 354000, 30)],
                            ["unknown 354000..360000 ticks90k"], ticks=6000, exact=True)
        self.assertIn(b"incomplete video PES", self.errors)

    def test_first_commit_needs_only_two_following_small_pictures(self):
        data, packets = self.sized_transport()
        self.assertEqual(packets[12]["pts"], 108000)
        end = int(packets[12]["pos"])
        self.start(idle=20000)
        self.connection.sendall(data[:end])
        first = self.health(1)
        self.assertEqual(first["media_end_ms"], "1000")
        self.connection.sendall(data[end:])
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])
        line, = (s for s in self.errors.decode().splitlines() if s.startswith("verification peak "))
        peak = dict(field.split("=") for field in line.split()[2:])
        # A completed sync starts the clock. Stage times lose less than
        # one microsecond each when the recorder prints them.
        stages = ("queue_us", "read_us", "decode_us", "index_us")
        elapsed = sum(int(peak[key]) for key in stages)
        total = int(peak["total_us"])
        self.assertLessEqual(sum(int(first[key]) for key in stages), total)
        self.assertIn(total - elapsed, range(4))
        self.assertEqual(total // 1000, int(peak["total_ms"]))

    def wait_for_log(self, prefix):
        deadline = time.monotonic() + 5
        output = b""
        while True:
            left = deadline - time.monotonic()
            self.assertGreater(left, 0, output)
            self.assertTrue(select.select([self.worker.stderr], [], [], left)[0], (prefix, output))
            chunk = os.read(self.worker.stderr.fileno(), 4096)
            self.assertTrue(chunk, output)
            output += chunk
            for line in output.split(b"\n")[:-1]:
                if line.startswith(prefix):
                    return line

    def first_decoder(self, data, packets):
        split = int(packets[12]["pos"])
        self.connection.sendall(data[:split])
        self.assertEqual(self.health(1)["media_end_ms"], "1000")
        pid = int(self.wait_for_log(b"decoder pid ").split()[-1])
        return pid, data[split:]

    def test_decoder_loss_during_first_group_preserves_every_picture(self):
        data, packets = self.sized_transport()
        self.start(idle=20000)
        split = int(packets[5]["pos"])
        self.connection.sendall(data[:split])
        pid = int(self.wait_for_log(b"decoder pid ").split()[-1])
        self.assert_recorder_child(pid)
        self.assert_no_commit()
        with os.fdopen(os.pidfd_open(pid), "rb") as child:
            signal.pidfd_send_signal(child.fileno(), signal.SIGKILL)
            self.assertTrue(select.select([child], [], [], 5)[0])
        self.connection.sendall(data[split:])
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])
        self.assertIn(b"decoder unavailable", self.errors)

    def test_decoder_open_failure_cannot_retire_intact_pictures(self):
        data, packets = self.sized_transport()
        self.start(idle=20000)
        pid, rest = self.first_decoder(data, packets)
        self.assert_recorder_child(pid)
        # Prevent opening the next checked memory file in this child only.
        resource.prlimit(pid, resource.RLIMIT_NOFILE, (3, 3))
        self.connection.sendall(rest)
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])
        self.assertIn(b"decoder unavailable", self.errors)

    def test_shutdown_preserves_queued_video_during_a_decoder_timeout(self):
        # Keep the source open and the decoder stopped until its retry.
        repeats = 8
        data, packets = self.sized_transport(frames=self.frames[:40] * repeats)
        self.reference = self.reference[:40] * repeats
        self.start(idle=2500)
        self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, len(data))
        self.connection.settimeout(5)
        pid, rest = self.first_decoder(data, packets)
        with os.fdopen(os.pidfd_open(pid), "rb") as child:
            self.assert_recorder_child(pid)
            signal.pidfd_send_signal(child.fileno(), signal.SIGSTOP)
            try:
                self.connection.sendall(rest)
                self.wait_for_log(b"verification queue full")
                self.stop()
            finally:
                with suppress(ProcessLookupError):
                    signal.pidfd_send_signal(child.fileno(), signal.SIGCONT)
        self.assertIn(b"decoder unavailable", self.errors)
        self.assertNotIn(b"session stopped:", self.errors)
        expected = [(a+4_000*i, b+4_000*i, offset+40*i) for i in range(repeats)
                    for a, b, offset in ((0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30))]
        self.assert_playback(repeats*4000, expected, [])

    def test_repeated_pictures_are_reported_without_discarding_quiet_video(self):
        # Three independent still GOPs followed by a different still frame.
        # A single chroma change is invisible to a luma-only comparison.
        frame = bytes([64]) * (160*96) + bytes([128]) * (160*96//2)
        other = frame[:-1] + b"\x90"
        path = self.runtime / "quiet.ts"
        sp.run(FF + [
            "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", "160x96", "-r", "10",
            "-i", "-", "-threads", "1", "-c:v", "libx264", "-qp", "0", "-g", "10",
            "-bf", "0", "-sc_threshold", "0", "-mpegts_copyts", "1", path,
        ], input=frame*30 + other*50, check=True, timeout=15)
        self.reference = pictures(path, {})
        self.assertEqual(len(self.reference), 80)
        self.assertEqual(len({r[-1] for r in self.reference}), 2)
        self.start()
        self.connection.sendall(path.read_bytes())
        status = self.health(5)
        self.assertEqual(status["picture"], "unchanged")
        self.assertEqual(status["repeat"], "yes")
        self.assertEqual(int(status["unchanged_ms"]), int(status["media_end_ms"])-3000)
        self.assertEqual(status["freshness"], "unmapped")
        self.assertEqual(status["capture_age_ms"], "none")
        self.assert_archive(8000, [(i*1000, i*1000+1000, i*10) for i in range(8)], [])

    def test_replayed_motion_with_new_timestamps_and_a_late_reconnect(self):
        self.start()
        pull(self.frames[:40], self.connection).check_returncode()
        first = self.health(1)
        self.assertEqual((first["picture"], first["repeat"]), ("changing", "no"))
        self.reconnect()
        pull(self.frames[:40], self.connection, start_ms=4000).check_returncode()
        repeated = self.health(4)
        self.assertEqual((repeated["picture"], repeated["repeat"]), ("changing", "yes"))
        self.assertEqual(repeated["sequence"], "contiguous")
        self.assertEqual(repeated["unchanged_ms"], "0")
        self.reconnect()
        pull(self.frames[:40], self.connection).check_returncode()
        late = self.health(7)
        self.assertEqual((late["sequence"], late["repeat"]), ("nonadvancing", "yes"))
        self.assert_archive(8000, [(a+d, b+d, i) for d in (0, 4000)
                                  for a, b, i in ((0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30))], [])

    def test_epoch_survives_rollover_restart_and_a_late_clip(self):
        # The two connections use the very same RTP and TS origins. The
        # source clock crosses a 33-bit wrap between the two captures.
        now_ms = time.time_ns() // 1_000_000
        epoch = (((now_ms * 90 >> 33) - 1) << 33) // 90 - 2123
        self.start(settings=UNIX)
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch + 6000))
        pull(self.frames[:40], self.connection).check_returncode()
        live = self.health(1)
        self.assertEqual(live["freshness"], "late")
        self.assertGreater(int(live["capture_age_ms"]), 10_000)
        self.assertGreaterEqual(int(live["media_end_ms"]), epoch + 7000)
        self.reconnect()
        self.connection.close()
        self.stop()
        self.start(settings=UNIX)
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch))
        pull(self.frames[:40], self.connection).check_returncode()
        late = self.health(1)
        self.assertEqual(late["sequence"], "nonadvancing")
        self.assertEqual(late["repeat"], "no")  # comparisons never persist on disk
        self.assert_archive(epoch + 10_000, [
            (a+d, b+d, i) for d in (epoch, epoch+6000)
            for a, b, i in ((0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30))
        ], [f"unknown 0..{epoch} ms", f"unknown {epoch+4000}..{epoch+6000} ms"])
        # A raw producer must never silently mix clock domains on this disk.
        self.config.write_text(self.config.read_text().replace(UNIX, ""))
        wrong = sp.run([RECORDER, "serve", "alpha", self.config, self.camera.parent,
                        self.runtime.parent], capture_output=True, timeout=4)
        self.assertEqual(wrong.returncode, 78, wrong.stderr)
        self.assertIn(b"clock", wrong.stderr)

    def test_incomplete_or_invalid_epoch_cannot_publish_relative_footage(self):
        self.start(settings=UNIX)
        # One write contains a full header plus media, with a nonzero PTS.
        raw = sp.check_output(FF + [
            "-framerate", "10", "-i", self.video, "-c:v", "copy",
            "-output_ts_offset", "0.4", "-mpegts_copyts", "1", "-f", "mpegts", "-",
        ], timeout=10)
        epoch = time.time_ns() // 1_000_000 + 60_000
        for bad in (b"ARGUS01\n\x80", b"ARGUS00\n" + struct.pack("<Q", epoch) + raw,
                    b"ARGUS01\n" + bytes(8) + raw, b"ARGUS01\n" + b"\xff"*8 + raw):
            # The recorder can reject the header before the producer has
            # queued the trailing media. Check each diagnostic below.
            with suppress(BrokenPipeError, ConnectionResetError):
                self.connection.sendall(bad)
            self.reconnect()
        self.assert_no_commit()
        self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", epoch) + raw)
        status = self.health(1)
        self.assertEqual(status["freshness"], "future")
        self.assertLess(int(status["capture_age_ms"]), 0)
        self.assert_archive(epoch+4600, [
            (epoch+400, epoch+1400, 0), (epoch+1400, epoch+3400, 10),
            (epoch+3400, epoch+4600, 30),
        ], [f"unknown 0..{epoch+400} ms"])
        self.assertEqual(self.errors.count(b"invalid source clock"), 3)
        self.assertEqual(self.errors.count(b"incomplete source clock"), 1)

    def test_raw_transport_cannot_resynchronize_past_a_clock_header(self):
        self.start()
        media = sp.check_output(FF + [
            "-framerate", "10", "-i", self.video, "-c:v", "copy",
            "-mpegts_copyts", "1", "-f", "mpegts", "-",
        ], timeout=10)
        with suppress(BrokenPipeError, ConnectionResetError):
            self.connection.sendall(b"ARGUS01\n" + struct.pack("<Q", 1_750_000_000_000) + media)
        self.reconnect()
        self.assert_no_commit()
        pull(self.frames[:40], self.connection, start_ms=6000).check_returncode()
        self.assert_archive(10000, [(6000, 7000, 0), (7000, 9000, 10), (9000, 10000, 30)],
                            ["unknown 0..6000 ms"])
        self.assertIn(b"MPEG-TS sync", self.errors)

    def test_udp_clock_wrap_and_variable_keyframe_intervals(self):
        self.start()
        pull(self.frames, self.connection, transport="udp").check_returncode()
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])

    def test_ntsc_pictures_keep_every_tick_across_rtp_wrap(self):
        source = self.runtime / "fast.h264"
        rate = Fraction(30000, 1001)
        frames = generate(source, fps=rate)
        self.reference = pictures(source, {})
        self.start()
        pull(frames[:121], self.connection, fps=rate).check_returncode()
        self.assert_archive(363364, [(0, 90090, 0), (90090, 270270, 30), (270270, 363363, 90)],
                            ["unknown 363363..363364 ticks90k"], ticks=3003, exact=True)

    def test_standalone_still_requires_integer_fps_at_whole_ms_boundaries(self):
        # Thirty pictures end at exactly 1001 ms, so endpoint checks alone
        # cannot distinguish this from the supported standalone profile.
        rate = Fraction(30000, 1001)
        frames = generate(self.runtime / "source.h264", fps=rate, duration=1.001)
        self.assertEqual(len(frames), 30)
        clip = pull(frames, sp.PIPE, fps=rate)
        clip.check_returncode()
        result = sp.run([RECORDER, "record", self.camera], input=clip.stdout,
                        capture_output=True, timeout=10)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"expected contiguous fixed-rate video", result.stderr)
        self.assertEqual(list(self.camera.iterdir()), [])

    def test_one_missing_picture_does_not_turn_a_fast_idr_into_a_slow_one(self):
        # The first IDR codes 3003 ticks, but the next picture starts at
        # 6006. Only the second sequence actually signals the slower rate.
        fast = generate(self.runtime / "fast.h264", fps=Fraction(30000, 1001), duration=0.01)
        self.assertEqual(len(fast), 1)
        source = self.runtime / "slow.h264"
        rate = Fraction(15000, 1001)
        slow = generate(source, fps=rate)
        self.reference = pictures(source, {})
        self.start()
        pull(fast + slow[:31], self.connection, fps=rate).check_returncode()
        self.assert_archive(192192, [(6006, 96096, 0), (96096, 192192, 15)],
                            ["unknown 0..6006 ticks90k"], ticks=6006, exact=True)

    def test_video_only_pull_never_subscribes_to_advertised_audio(self):
        self.start()
        pull(self.frames[:40], self.connection, offer_audio=True).check_returncode()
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

    def test_paged_media_queries_keep_both_gaps_during_recovery(self):
        archive = self.camera / "archive"
        archive.mkdir()
        pending = self.camera / ".capture-watch/1.pending"

        def recover():
            sp.run([RECORDER, "recover", self.camera], check=True, timeout=15, capture_output=True)

        recover()
        sp.run(FF + ["-f", "lavfi", "-i", "color=size=160x96:rate=30", "-frames:v", "171",
                     "-c:v", "libx264", "-threads", "1", "-g", "1", "-bf", "0",
                     "-movie_timescale", "90000", "-video_track_timescale", "90000",
                     "-movflags", "+frag_keyframe+delay_moov+default_base_moof+skip_trailer",
                     "-f", "mp4", pending], check=True, timeout=10)
        recover()
        times = [(i*3000, (i+1)*3000) for i in range(171)]
        holes = [times[1], times[160]]
        with closing(sqlite3.connect(archive / "index.sqlite")) as db:
            for mode in ("coverage", "verify"):
                db.execute("DELETE FROM fragments WHERE start90 IN (?,?)", [a for a, _ in holes])
                db.commit()
                pending.hardlink_to(archive / "1.mp4")
                # A bounded output queue lets the reader start but cannot fit
                # the first two pages. Recovery fills the earlier gap first.
                cmd = [RECORDER, mode, self.camera, "--ticks90k", "0", "513000"]
                sink, writer = socket.socketpair()
                writer.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 1024)
                with sp.Popen(cmd, stdout=writer) as query, sink, writer:
                    writer.close()
                    sink.settimeout(15)
                    self.assertTrue(sink.recv(1, socket.MSG_PEEK))
                    recover()
                    self.assertEqual(db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone(), (0, 0, 0))
                    with sink.makefile("rb") as output:
                        first = output.read().splitlines()
                    self.assertEqual(query.wait(timeout=5), 0)
                second = sp.check_output(cmd, timeout=15).splitlines()
                with self.subTest(mode=mode):
                    self.assertEqual([tuple(map(int, line.split()[-2:])) for line in second], times)
                    self.assertEqual(first[-2:], [f"unknown {a}..{b} ticks90k".encode() for a, b in holes])
                    self.assertEqual([tuple(map(int, line.split()[-2:])) for line in first[:-2]],
                                     [span for span in times if span not in holes])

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


class Analysis(IngestFixture):
    def connect(self):
        peer = socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        self.addCleanup(peer.close)
        peer.settimeout(5)
        peer.connect(str(self.runtime / "analysis.sock"))
        return peer

    def receive(self, peer, sequence, start):
        data, rights, flags, _ = socket.recv_fds(peer, 80, 1)
        self.assertEqual(len(rights), 1)
        with os.fdopen(rights[0], "rb") as batch:
            self.assertFalse(flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC))
            magic, serial, file_id, pos, crc, a, b, commit, epoch = struct.unpack("<8s7Q16s", data)
            self.assertEqual((magic, serial, a, b), (b"ARGUSF1\n", sequence, start, start+180000))
            with closing(sqlite3.connect(self.camera / "archive/index.sqlite")) as db:
                self.assertEqual(db.execute(
                    "SELECT crc,start90,end90,commit_id,(SELECT epoch FROM archive_info) FROM fragments WHERE id=? AND pos=?",
                    (file_id, pos)).fetchone(), (crc, a, b, commit, epoch))
            seals = fcntl.F_SEAL_WRITE | fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK | fcntl.F_SEAL_SEAL
            self.assertEqual(fcntl.fcntl(batch, fcntl.F_GET_SEALS) & seals, seals)
            batch.seek(0)
            count, width, height = struct.unpack("<III", batch.read(12))
            self.assertEqual((width, height), (640, 360))
            self.assertIn(count, (1, 2))
            previous = a-1
            for _ in range(count):
                pts, = struct.unpack("<Q", batch.read(8))
                self.assertTrue(previous < pts < b)
                self.assertEqual(pts % 9000, 0)
                previous = pts
                raw = batch.read(width*height*3//2)
                size, checksum = self.reference[pts//9000][2:]
                self.assertEqual((len(raw), zlib.adler32(raw, 0)), (int(size), int(checksum, 16)))
            self.assertEqual(batch.read(1), b"")

    def test_analysis_cannot_pin_decoder_frames_or_exceed_the_workers_file_limit(self):
        pixels = 1920 * 1080
        black, white = (bytes([y])*pixels + b"\x80"*(pixels//2) for y in (16, 235))
        movie = self.runtime / "one.mp4"
        sp.run(FF + [
            "-f", "rawvideo", "-video_size", "1920x1080", "-framerate", "10",
            "-pix_fmt", "yuv420p", "-i", "-", "-threads", "1", "-c:v", "libx264",
            "-preset", "ultrafast", "-qp", "0", "-bf", "0", "-sc_threshold", "0",
            "-movie_timescale", "90000", "-video_track_timescale", "90000", "-movflags",
            "+frag_keyframe+delay_moov+default_base_moof+skip_trailer", movie,
        ], input=black + white*5 + black*4, check=True, timeout=15)

        endpoint, peer = socket.socketpair(socket.AF_UNIX, socket.SOCK_SEQPACKET)
        endpoint.settimeout(10)
        with (movie.open("rb") as src,
              sp.Popen([RECORDER, "decode-worker90k"], stdin=src, stdout=peer) as child,
              endpoint, peer):
            peer.close()

            def inspect():
                endpoint.sendall(b"\x02")
                reply = endpoint.recv(22)
                self.assertEqual(struct.unpack("<QQ", reply[:16]), (0, 90000))
                return reply

            # Allow half an extra picture above this worker's own peak on
            # identical bytes. Retaining even the opener needs a full frame.
            original = inspect()
            self.assertEqual(inspect(), original)
            status = Path(f"/proc/{child.pid}/status").read_text()
            peak = int(next(r for r in status.splitlines() if r.startswith("VmPeak:")).split()[1])
            cap = peak*1024 + len(black)//2
            resource.prlimit(child.pid, resource.RLIMIT_AS, (cap, cap))
            self.assertEqual(inspect(), original)

            # Damage only the final coded picture, after both changes.
            # No staged picture may escape. Restore it in the same worker.
            offsets = sp.check_output([
                "ffprobe", "-v", "error", "-show_entries", "packet=pos", "-of", "csv=p=0", movie,
            ], timeout=10).splitlines()
            self.assertEqual(len(offsets), 10)
            last = int(offsets[-1])
            with movie.open("r+b", buffering=0) as src:
                length = os.pread(src.fileno(), 4, last)
                self.assertEqual(os.pwrite(src.fileno(), b"\x7f\xff\xff\xff", last), 4)
                endpoint.sendall(b"\x03")
                rejected, rights, flags, _ = socket.recv_fds(endpoint, 22, 1)
                self.assertEqual((rights, flags), ([], 0))
                self.assertEqual(struct.unpack("<QQ", rejected[:16]), (0, 0))
                self.assertEqual(os.pwrite(src.fileno(), length, last), 4)

            # The second change displaces the opener without using a third slot.
            pair = 12 + 2*(8 + len(black))
            resource.prlimit(child.pid, resource.RLIMIT_FSIZE, (pair, pair))
            endpoint.sendall(b"\x03")
            reply, rights, flags, _ = socket.recv_fds(endpoint, 22, 1)
            self.assertEqual(reply, original)
            self.assertEqual((len(rights), flags), (1, 0))
            with os.fdopen(rights[0], "rb") as batch:
                self.assertEqual(struct.unpack("<III", batch.read(12)), (2, 1920, 1080))
                for tick, frame in [(9000, white), (54000, black)]:
                    self.assertEqual(struct.unpack("<Q", batch.read(8)), (tick,))
                    self.assertTrue(batch.read(len(frame)) == frame)
                self.assertEqual(batch.read(1), b"")

            # Neither a partial pair nor an empty attachment may be sent.
            for limit in (12 + 8 + len(black), 0):
                resource.prlimit(child.pid, resource.RLIMIT_FSIZE, (limit, limit))
                endpoint.sendall(b"\x03")
                self.assertEqual(socket.recv_fds(endpoint, 22, 1)[:3], (original, [], 0))
            self.assertEqual(inspect(), original)
        self.assertEqual(child.returncode, 0)

    def test_stalled_subscriber_and_bad_receipts_leave_recording_complete(self):
        path = self.runtime / "input.ts"
        fixture(path, "sd", 16)
        self.reference = pictures(path, {})
        packets = json.loads(sp.check_output([
            "ffprobe", "-v", "error", "-show_entries", "packet=pos", "-of", "json", path,
        ], timeout=10))["packets"]
        with socket.socket(socket.AF_UNIX, socket.SOCK_SEQPACKET) as stale:
            stale.bind(str(self.runtime / "analysis.sock"))
        self.start()
        peer = self.connect()
        with path.open("rb") as source:
            def advance(groups):
                end = int(packets[groups*20+5]["pos"])
                self.connection.sendall(source.read(end-source.tell()))
                self.assertEqual(self.health(groups)["verified"], str(groups))

            advance(4)
            status = self.health(4)
            self.assertEqual((status["offer"], status["offered"], status["offer_missed"]),
                             ("full", "3", "1"))
            for i in range(3):
                self.receive(peer, i+1, i*180000)
            self.assertEqual(select.select([peer], [], [], 0)[0], [])
            peer.sendall(struct.pack("<Q", 1))
            advance(5)
            status = self.health(5)
            self.assertEqual((status["offer"], status["offered"], status["offer_missed"]),
                             ("queued", "4", "1"))
            self.receive(peer, 4, 4*180000)
            peer.sendall(struct.pack("<Q", 3))  # next is 2
            replacement = self.connect()
            advance(6)
            self.assertEqual(peer.recv(1), b"")
            self.receive(replacement, 1, 5*180000)
            replacement.close()
            last = self.connect()
            advance(7)
            self.receive(last, 1, 6*180000)
            self.connection.sendall(source.read())
        self.assert_archive(16000, [(i*2000, i*2000+2000, i*20) for i in range(8)], [])
        self.receive(last, 2, 7*180000)
        self.assertEqual(last.recv(1), b"")
        self.assertFalse((self.runtime / "analysis.sock").exists())

    def test_ignored_insert_never_reaches_analysis(self):
        path = self.runtime / "ignored.ts"
        fixture(path, "sd", 2)
        self.start()
        peer = self.connect()
        with closing(sqlite3.connect(self.camera / "archive/index.sqlite")) as db:
            db.execute("CREATE TRIGGER skip BEFORE INSERT ON fragments BEGIN SELECT RAISE(IGNORE); END")
            self.expected_exit = 1
            self.connection.sendall(path.read_bytes())
            self.connection.close()
            self.assertEqual(self.worker.wait(timeout=15), 1)
            self.assertEqual(db.execute("SELECT count(*) FROM fragments").fetchone(), (0,))
            self.assertEqual(peer.recv(1), b"")
            db.execute("DROP TRIGGER skip")
        sp.run([RECORDER, "recover", self.camera], check=True, capture_output=True, timeout=10)
        self.assertEqual(sp.check_output([RECORDER, "history", self.camera, "0", "2000"],
                                         timeout=10), b"indexed 0..2000 ms\n")

    def test_pixel_file_larger_than_process_limit_does_not_kill_decoder(self):
        # A compact stream fits, but a single 640x360 I420 picture exceeds 256 KiB.
        path = self.runtime / "still.ts"
        sp.run(FF + ["-f", "lavfi", "-i", "color=size=640x360:rate=10:duration=4",
                     "-threads", "1", "-c:v", "libx264", "-g", "20", "-bf", "0",
                     "-mpegts_copyts", "1", path], check=True, timeout=10)
        self.reference = pictures(path, {})
        self.start()
        peer = self.connect()
        resource.prlimit(self.worker.pid, resource.RLIMIT_FSIZE, (256 << 10, 256 << 10))
        self.connection.sendall(path.read_bytes())
        status = self.health(1)
        self.assertEqual((status["verified"], status["offer"], status["offer_missed"]),
                         ("1", "failed", "1"))
        self.assert_archive(4000, [(0, 2000, 0), (2000, 4000, 20)], [])
        self.assertEqual(peer.recv(1), b"")

    def test_occupied_analysis_path_preserves_recording_and_existing_file(self):
        target = self.runtime / "analysis.sock"
        target.write_bytes(b"reserved")
        self.start()
        pull(self.frames[:40], self.connection).check_returncode()
        self.assert_archive(4000, [(0, 1000, 0), (1000, 3000, 10), (3000, 4000, 30)], [])
        self.assertEqual(target.read_bytes(), b"reserved")
        self.assertIn(b"event=analysis_disabled", self.errors)


if __name__ == "__main__":
    unittest.main()
