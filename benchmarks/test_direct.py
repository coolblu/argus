"""Synthetic direct RTSP through the actual Rust worker and persistent archive."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import os
import re
import socket
import sqlite3
import subprocess as sp
import time
import unittest

from media import FF, pictures
from rtsp_fixture import serve
from test_ingest import IngestFixture, UNIX


class Direct(IngestFixture):
    def setUp(self):
        super().setUp()
        self.listener.close()
        (self.runtime / "source.sock").unlink()
        self.server = socket.socket()
        self.addCleanup(self.server.close)
        self.server.settimeout(8)
        self.server.bind(("127.0.0.1", 0))
        self.server.listen()
        self.url = f"rtsp://127.0.0.1:{self.server.getsockname()[1]}/private-route"
        self.epoch = (int(time.time()) - 20) * 1000
        self.cmd = [os.environ["ARGUS_INGEST"], "live", self.runtime]
        self.device = dict(_id=7, act="vivint_odc350_camera_device", cda=True,
                           caip="127.0.0.1", cap=self.server.getsockname()[1],
                           cdp="private-route", cdps="other-route")
        self.cfg = dict(camera="alpha", model="ODC350", device=self.device, device_id=7,
                        sender_clock_verified=True, codec="h264", step90k=9000)
        self.eufy = dict(model="T8170", standalone=True, ip="127.0.0.1",
                         device=dict(rtspStream=True, rtspUrl=self.url))

    def connect(self, **options):
        self.cfg.update(options)
        self.producer = sp.Popen(self.cmd, stdin=sp.PIPE, stderr=sp.PIPE)
        self.addCleanup(self.finish)
        self.producer.stdin.write(json.dumps(self.cfg).encode())
        self.producer.stdin.close()
        self.launch(settings=UNIX + f"source_format={self.cfg['codec']}\n")

    def finish(self):
        if self.producer.poll() is None:
            self.producer.terminate()
        self.producer.wait(timeout=6)
        if not self.producer.stderr.closed:
            self.log = self.producer.stderr.read()
            self.producer.stderr.close()
            self.assertNotIn(b"private-route", self.log)

    def wait_commits(self, count):
        # An ended RTSP session correctly reports offline even after a durable flush.
        end = time.monotonic() + 6
        with closing(sqlite3.connect(self.camera / "archive/index.sqlite")) as db:
            while db.execute("SELECT count(*) FROM fragments").fetchone()[0] < count:
                self.assertLess(time.monotonic(), end)
                time.sleep(0.02)

    def test_vivint_loss_then_new_session(self):
        t = self.epoch
        self.connect()
        serve(self.server, self.url, self.frames[:40], epoch=t, loss=6)
        serve(self.server, self.url, self.frames[:10], epoch=t+6000)
        self.wait_commits(4)
        self.stop()
        self.finish()
        self.assertIn(b"event=picture_gap", self.log)
        self.assert_playback(t+7000, [(t, t+600, 0), (t+1000, t+3000, 10),
                                      (t+3000, t+4000, 30), (t+6000, t+7000, 0)],
                             [f"unknown 0..{t} ms", f"unknown {t+600}..{t+1000} ms",
                              f"unknown {t+4000}..{t+6000} ms"])

    def test_standalone_eufy_hevc(self):
        path = self.runtime / "camera.hevc"
        sp.run(FF + ["-f", "lavfi", "-i", "testsrc2=size=160x96:rate=10:duration=2",
                     "-c:v", "libx265", "-x265-params", "pools=none:frame-threads=1:"
                     "log-level=error:open-gop=0:repeat-headers=1:aud=1", "-bf", "0",
                     "-g", "10", path], check=True, timeout=15)
        self.reference = pictures(path, {})
        frames = []
        for nal in re.split(b"\x00\x00\x00?\x01", path.read_bytes())[1:]:
            if (nal[0] >> 1) & 63 == 35:
                frames.append([])
            frames[-1].append(nal)
        t = self.epoch
        self.connect(**self.eufy, seconds=10, codec="hevc")
        serve(self.server, self.url, frames, epoch=t, codec="H265")
        self.producer.wait(timeout=6)
        self.finish()
        self.assertEqual(self.producer.returncode, 0, self.log)
        self.wait_commits(2)
        self.stop()
        self.assert_playback(t+2000, [(t, t+1000, 0), (t+1000, t+2000, 10)],
                             [f"unknown 0..{t} ms"])

    def test_standalone_session_ends_on_budget_with_the_last_picture(self):
        t = self.epoch
        self.connect(**self.eufy, seconds=1)
        serve(self.server, self.url, self.frames[:10], epoch=t, wait_teardown=True)
        self.producer.wait(timeout=4)
        self.finish()
        self.assertEqual(self.producer.returncode, 0, self.log)
        self.wait_commits(1)
        self.stop()
        self.assert_playback(t+1000, [(t, t+1000, 0)], [f"unknown 0..{t} ms"])

    def test_stopping_recorder_releases_the_session_without_another_packet(self):
        self.connect(**self.eufy, seconds=60)
        with ThreadPoolExecutor(max_workers=1) as pool:
            done = pool.submit(serve, self.server, self.url, self.frames[:40],
                               epoch=self.epoch, wait_teardown=True)
            deadline = time.monotonic() + 4
            while not (self.runtime / "health.sock").exists():
                self.assertLess(time.monotonic(), deadline)
                time.sleep(0.01)
            self.health(2)
            self.stop()
            done.result(timeout=4)
        self.producer.wait(timeout=4)
        self.finish()
        self.assertIn(b"recorder disconnected", self.log)
        self.assert_playback(self.epoch+4000, [(self.epoch, self.epoch+1000, 0),
                             (self.epoch+1000, self.epoch+3000, 10),
                             (self.epoch+3000, self.epoch+4000, 30)],
                             [f"unknown 0..{self.epoch} ms"])

    def test_no_absolute_time_no_coverage(self):
        self.connect(seconds=5)
        serve(self.server, self.url, self.frames[:10])
        self.producer.wait(timeout=6)
        self.finish()
        self.assertNotEqual(self.producer.returncode, 0)
        self.assertIn(b"no timed video", self.log)
        self.assert_no_commit()

    def test_refusal_does_not_start_a_reconnect_loop(self):
        self.connect(username="fixture-name", password="fixture-only")
        serve(self.server, self.url, [], expired=True)
        self.producer.wait(timeout=5)
        self.finish()
        self.assertNotEqual(self.producer.returncode, 0)
        self.assertIn(b"camera refused", self.log)
        self.assertNotIn(b"fixture-", self.log)
        self.assert_no_commit()

    def test_launch_cannot_disconnect_a_different_existing_producer(self):
        address = str(self.runtime / "source.sock")
        with socket.socket(socket.AF_UNIX) as original, socket.socket(socket.AF_UNIX) as reader:
            original.bind(address)
            original.listen()
            proc = sp.run(self.cmd, input=json.dumps(self.cfg).encode(),
                          capture_output=True, timeout=3)
            self.assertNotEqual(proc.returncode, 0)
            reader.connect(address)
            original.settimeout(2)
            original.accept()[0].close()

    def test_replacement_after_worker_crash_preserves_the_next_session(self):
        self.connect()
        t = self.epoch
        serve(self.server, self.url, self.frames[:10], epoch=t)
        self.wait_commits(1)
        self.producer.kill()
        self.finish()
        self.assertTrue((self.runtime / "source.sock").exists())
        with sp.Popen(self.cmd, stdin=sp.PIPE, stderr=sp.PIPE) as replacement:
            replacement.stdin.write(json.dumps(self.cfg | dict(seconds=6)).encode())
            replacement.stdin.close()
            try:
                serve(self.server, self.url, self.frames[:10], epoch=t+3000)
                self.assertEqual(replacement.wait(timeout=8), 0, replacement.stderr.read())
            finally:
                if replacement.poll() is None:
                    replacement.kill()
        self.wait_commits(2)
        self.stop()
        self.assert_playback(t+4000, [(t, t+1000, 0), (t+3000, t+4000, 0)],
                             [f"unknown 0..{t} ms", f"unknown {t+1000}..{t+3000} ms"])

    def test_unqualified_sessions_never_open_the_source(self):
        for changes in [dict(camera="beta"), self.eufy, self.eufy | dict(seconds=10, standalone=False),
                        self.eufy | dict(seconds=10, ip="127.0.0.2"),
                        self.eufy | dict(seconds=10, device=dict(rtspStream=False, rtspUrl=self.url)),
                        dict(device_id=8), dict(device=self.device | dict(cda=False)),
                        dict(device=self.device | dict(caip="8.8.8.8")),
                        dict(sender_clock_verified=False)]:
            proc = sp.run(self.cmd, input=json.dumps(self.cfg | changes).encode(),
                          capture_output=True, timeout=3)
            self.assertNotEqual(proc.returncode, 0)
            self.assertNotIn(b"private-route", proc.stderr)
            self.assertFalse((self.runtime / "source.sock").exists())


if __name__ == "__main__":
    unittest.main()
