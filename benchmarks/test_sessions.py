"""Offline HTTP lease failures through the real timed recorder boundary."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from http.client import IncompleteRead
from http.server import BaseHTTPRequestHandler, HTTPServer
import subprocess as sp
import unittest

from rtsp_fixture import pull
from session_lab import Session
from test_ingest import IngestFixture, RECORDER, UNIX


@contextmanager
def source(camera, *responses):
    requests = []
    replies = iter(responses)

    class Peer(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append((self.command, self.path, self.headers["X-Generation"]))
            code, headers, payload = next(replies, (500, {}, b""))
            self.send_response_only(code)
            if "Content-Length" not in headers:
                self.send_header("Content-Length", str(len(payload)))
            for key, value in headers.items():
                self.send_header(key, str(value))
            self.end_headers()
            self.wfile.write(payload)

        do_POST = do_GET

    with HTTPServer(("127.0.0.1", 0), Peer) as server, ThreadPoolExecutor(1) as pool:
        thread = pool.submit(server.serve_forever, 0.05)
        try:
            yield Session(server.server_port, RECORDER, camera), requests
        finally:
            server.shutdown()
            thread.result(timeout=5)


class Sessions(IngestFixture):
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        # All clips start at local PTS zero. Use different pictures so
        # swapping capture clocks fails the pixel oracle.
        def media(frames):
            result = pull(frames, sp.PIPE)
            result.check_returncode()
            return result.stdout

        cls.late = media(cls.frames[10:40])
        cls.prefix = media(cls.frames[10:24])
        cls.live = media(cls.frames[:14])

    def test_partial_transfer_must_not_suppress_repair(self):
        epoch = 1_701_000_050_009
        self.start(settings=UNIX)
        mapping = {"X-Pts-Zero-Ms": epoch, "X-Duration-Ms": 3000}
        with source(
            self.camera,
            (200, {"X-Generation": 2, "X-Lifetime-Ms": 5000}, b""),
            (200, mapping, self.prefix),
            (200, mapping, self.late),
        ) as (session, requests):
            self.assertEqual(session.relay(8, 0, self.connection), "sent")
            self.assert_archive(epoch+3000, [(epoch, epoch+1400, 10)],
                                [f"unknown 0..{epoch} ms", f"unknown {epoch+1400}..{epoch+3000} ms"])
            self.start(settings=UNIX)
            self.assertEqual(session.relay(8, 200, self.connection), "sent")
            self.assertEqual(requests, [
                ("POST", "/lease", "0"), ("GET", "/clip/8", "2"), ("GET", "/clip/8", "2"),
            ])
        self.assert_archive(epoch+3000, [
            (epoch, epoch+1400, 10), (epoch, epoch+2000, 10), (epoch+2000, epoch+3000, 30),
        ], [f"unknown 0..{epoch} ms"])

    def test_rotating_lease_cooldown_and_late_redelivery(self):
        epoch = 1_701_000_000_123
        self.start(settings=UNIX)
        with source(
            self.camera,
            (200, {"X-Generation": 7, "X-Lifetime-Ms": 1000}, b""),
            (200, {"X-Pts-Zero-Ms": epoch+6000, "X-Duration-Ms": 1400}, self.live),
            (429, {"Retry-After": 2}, b""),
            (200, {"X-Generation": 9, "X-Lifetime-Ms": 5000}, b""),
            (401, {}, b""),
            (200, {"X-Generation": 12, "X-Lifetime-Ms": 5000}, b""),
            (200, {"X-Pts-Zero-Ms": epoch, "X-Duration-Ms": 3000}, self.late),
            (429, {"Retry-After": 1}, b""),
            (403, {"X-Revoked": 1}, b""),
        ) as (session, requests):
            self.assertEqual(session.relay(90, 0, self.connection), "sent")
            self.reconnect()
            # Drain outstanding verification. A new consumer process must be
            # able to locate the accepted span before suppressing a repeat.
            self.stop()
            self.start(settings=UNIX)
            self.assertEqual(session.relay(23, 1000, self.connection), 429)
            self.assertEqual(session.relay(23, 2999, self.connection), "paused")
            self.assertEqual(session.relay(23, 3000, self.connection), "sent")
            self.reconnect()
            self.assertEqual(session.relay(90, 3001, self.connection), "duplicate")
            self.assertEqual(session.relay(91, 3002, self.connection), 429)
            self.assertEqual(session.relay(92, 4001, self.connection), "paused")
            self.assertEqual(session.relay(92, 4002, self.connection), 403)
            self.assertEqual(session.relay(93, 9000, self.connection), "revoked")
            self.assertEqual(requests, [
                ("POST", "/lease", "0"), ("GET", "/clip/90", "7"),
                ("POST", "/lease", "7"), ("POST", "/lease", "7"),
                ("GET", "/clip/23", "9"), ("POST", "/lease", "9"),
                ("GET", "/clip/23", "12"), ("GET", "/clip/91", "12"),
                ("GET", "/clip/92", "12"),
            ])
        self.assert_archive(epoch+8000, [
            (epoch, epoch+2000, 10), (epoch+2000, epoch+3000, 30),
            (epoch+6000, epoch+7000, 0), (epoch+7000, epoch+7400, 10),
        ], [f"unknown 0..{epoch} ms", f"unknown {epoch+3000}..{epoch+6000} ms",
            f"unknown {epoch+7400}..{epoch+8000} ms"])

    def test_incomplete_or_ambiguous_response_stays_retryable(self):
        epoch = 1_701_000_100_321
        mapping = {"X-Pts-Zero-Ms": epoch, "X-Duration-Ms": 3000}
        self.start(settings=UNIX)
        with source(
            self.camera,
            (200, {"X-Generation": 3, "X-Lifetime-Ms": 5000}, b""),
            (403, {}, b""),
            (200, {}, self.live),
            (200, {**mapping, "X-Pts-Zero-Ms": 0}, self.live),
            (200, {**mapping, "X-Pts-Zero-Ms": (1 << 63)//1000 + 1}, self.live),
            (200, {**mapping, "X-Duration-Ms": 1 << 63}, self.live),
            (200, {**mapping, "x-pts-zero-ms": epoch+5000}, self.live),
            (200, {**mapping, "content-length": 1}, self.live),
            (200, {**mapping, "Transfer-Encoding": "identity"}, self.live),
            (200, mapping, b""),
            (200, {**mapping, "Content-Length": len(self.late)}, self.prefix),
            (200, mapping, self.late),
        ) as (session, requests):
            self.assertEqual(session.relay(11, 0, self.connection), 403)
            self.assertEqual(session.relay(11, 100, self.connection), "unmapped")
            self.assertEqual(session.relay(11, 210, self.connection), "unmapped")
            self.assertEqual(session.relay(11, 211, self.connection), "unmapped")
            self.assertEqual(session.relay(11, 212, self.connection), "unmapped")
            self.assertEqual(session.relay(11, 220, self.connection), "unmapped")
            for moment in (221, 222):
                with self.assertRaisesRegex(ValueError, "fixture length"):
                    session.relay(11, moment, self.connection)
            self.assertEqual(session.relay(11, 230, self.connection), "empty")
            with self.assertRaises(IncompleteRead):
                session.relay(11, 260, self.connection)
            self.assert_no_commit()
            self.assertEqual(session.relay(11, 900, self.connection), "sent")
            self.assertEqual(requests, [("POST", "/lease", "0")] + [("GET", "/clip/11", "3")]*11)
        self.assert_archive(epoch+3000, [(epoch, epoch+2000, 10), (epoch+2000, epoch+3000, 30)],
                            [f"unknown 0..{epoch} ms"])

    def test_event_only_failed_renewal_then_mapped_clip(self):
        epoch = 1_701_000_100_321
        self.start(settings=UNIX)
        with source(
            self.camera,
            (200, {"X-Generation": 3, "X-Lifetime-Ms": 0}, b""),
            (200, {"X-Generation": 5, "X-Lifetime-Ms": 5000}, b""),
            (204, {}, b""),
            (401, {}, b""),
            (200, {"X-Generation": 6, "X-Lifetime-Ms": 5000}, b""),
            (401, {}, b""),
            (200, {"X-Generation": 8, "X-Lifetime-Ms": 5000}, b""),
            (200, {"X-Pts-Zero-Ms": epoch, "X-Duration-Ms": 3000}, self.late),
        ) as (session, requests):
            self.assertEqual(session.relay(17, 0, self.connection), "expired")
            self.assertEqual(session.relay(17, 100, self.connection), 204)
            self.assertEqual(session.relay(17, 300, self.connection), 401)
            self.assert_no_commit()
            self.assertEqual(session.relay(17, 900, self.connection), "sent")
            self.assertEqual(requests, [
                ("POST", "/lease", "0"), ("POST", "/lease", "3"),
                ("GET", "/clip/17", "5"), ("GET", "/clip/17", "5"),
                ("POST", "/lease", "5"),
                ("GET", "/clip/17", "6"), ("POST", "/lease", "6"),
                ("GET", "/clip/17", "8"),
            ])
        self.assert_archive(epoch+3000, [(epoch, epoch+2000, 10), (epoch+2000, epoch+3000, 30)],
                            [f"unknown 0..{epoch} ms"])


if __name__ == "__main__":
    unittest.main()
