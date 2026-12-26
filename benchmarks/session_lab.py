"""Finite-clip relay experiment. The peer and its clock are synthetic."""

from collections import OrderedDict
from contextlib import closing
from http.client import HTTPConnection
import socket
import struct
import subprocess as sp


class Session:
    """One camera, serialized requests, and a fresh recorder socket per clip."""

    def __init__(self, port, recorder, camera):
        self.port = port
        self.coverage = [recorder, "coverage", camera]
        self.generation = 0
        self.expires = 0
        self.retry_at = 0
        self.revoked = False
        self.sent = OrderedDict()

    def _request(self, method, path, now):
        with closing(HTTPConnection("127.0.0.1", self.port, timeout=5)) as peer:
            peer.request(method, path, headers={"X-Generation": str(self.generation)})
            with peer.getresponse() as reply:
                headers = reply.headers
                if reply.status == 429:
                    self.retry_at = now + int(headers["Retry-After"]) * 1000
                if reply.status == 403 and headers["X-Revoked"] == "1":
                    self.revoked = True
                # Only the lab's finite, length-delimited responses are valid.
                lengths = headers.get_all("Content-Length", [])
                if ("Transfer-Encoding" in headers or len(lengths) != 1
                        or not lengths[0].isascii() or not lengths[0].isdigit()
                        or int(lengths[0]) > 1 << 20):
                    raise ValueError("invalid fixture length")
                return reply.status, headers, reply.read()

    def relay(self, event_id, now, sink):
        if self.revoked:
            return "revoked"
        if event_id in self.sent:
            # A successful socket write can still leave a hole. This fixture
            # has one immutable clip per ID and no competing source of media.
            rows = sp.check_output([*self.coverage, *self.sent[event_id]], timeout=10).splitlines()
            if rows and all(row.startswith(b"fragment ") for row in rows):
                return "duplicate"
        if now < self.retry_at:
            return "paused"

        # Allow one renewal on an early refusal. A second refusal waits
        # for a subsequent delivery and must not start a tight retry loop.
        for _ in range(2):
            if now >= self.expires:
                code, headers, _body = self._request("POST", "/lease", now)
                if code != 200:
                    return code
                self.generation = int(headers["X-Generation"])
                self.expires = now + int(headers["X-Lifetime-Ms"])
                if now >= self.expires:
                    return "expired"
            code, headers, body = self._request("GET", f"/clip/{event_id}", now)
            if code != 401:
                break
            self.expires = 0
        if code != 200:
            return code
        if not body:
            return "empty"
        try:
            [origin] = headers.get_all("X-Pts-Zero-Ms", [])
            [length] = headers.get_all("X-Duration-Ms", [])
            start, duration = int(origin), int(length)
        except ValueError:
            return "unmapped"
        # The muxer represents output clock offsets in signed microseconds.
        if not 0 < start < start + duration <= ((1 << 63) - 1) // 1000:
            return "unmapped"
        sink.settimeout(5)
        sink.sendall(b"ARGUS01\n" + struct.pack("<Q", start) + body)
        sink.shutdown(socket.SHUT_WR)
        self.sent[event_id] = (str(start), str(start + duration))
        if len(self.sent) > 64:
            self.sent.popitem(last=False)
        return "sent"
