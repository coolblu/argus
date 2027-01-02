import argparse
from concurrent.futures import ThreadPoolExecutor
import contextlib
from email.parser import BytesParser
from email.policy import default
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import socket
import shutil
import sqlite3
import subprocess as sp
import sys
import tempfile
import time
from urllib.parse import quote

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parents[2] / "benchmarks")]
import rtsp_fixture
from reference import require_hosted
from connector import connector_sharing
from linked import linked_devices
from drives import (disk_service, drive_format, drive_household, drive_rules, drive_setup, drive_shutdown,
                    drive_startup, drive_wrong_device, wait_for_storage)
from synthetic import ff, fixture_matrix, generate, pixels, rtp, timing


@contextlib.contextmanager
def peer():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.settimeout(12)
        listener.listen()
        yield listener, f"rtsp://127.0.0.1:{listener.getsockname()[1]}/fixture"


def gray_frames():
    sps = bytes.fromhex("6742c00aa69e840000030004000003005210")
    pps = bytes.fromhex("68ce3c80")
    frames = []
    for count, first in [(10, "65b82513c0"), (20, "65b81144f0"), (10, "65b82513c0")]:
        frames.append([sps, pps, bytes.fromhex(first)])
        frames.extend([bytes((0x41, 0xe0 | n, 0x14, 0xa0))] for n in range(1, count))
    return frames


class App:
    def __init__(self, binary, root, *, reference=False):
        self.reference = reference
        self.root = root
        self.binary = binary
        with socket.socket() as reserved:
            reserved.bind(("127.0.0.1", 0))
            self.port = reserved.getsockname()[1]
        self.authority = f"127.0.0.1:{self.port}"
        (root / "service.json").write_text(json.dumps({"address": self.authority, "owner": 0}))

    def frames(self, path):
        return rtsp_fixture.generate(path) if self.reference else gray_frames()

    def request(self, path, method="GET", body=None, expected=200, **headers):
        if method != "GET":
            headers.setdefault("Origin", "http://" + self.authority)
            headers.setdefault("X-Argus", "1")
        if isinstance(body, dict):
            headers["Content-Type"] = "application/json"
            body = json.dumps(body).encode()
        with contextlib.closing(HTTPConnection("127.0.0.1", self.port, timeout=45)) as client:
            client.request(method, path, body, headers)
            response = client.getresponse()
            data = response.read()
            assert response.status == expected, (method, path, response.status, data[:100])
            return data

    def home(self):
        data = self.request("/api/home")
        assert b"rtsp:" not in data and b"127.0.0.1" not in data
        return json.loads(data)

    @contextlib.contextmanager
    def serve(self):
        with sp.Popen([self.binary, self.root], stdout=sp.PIPE, stderr=sp.PIPE) as service:
            try:
                deadline = time.monotonic() + 10
                while True:
                    if service.poll() is not None:
                        raise AssertionError("service exited before listening")
                    try:
                        self.home()
                        break
                    except ConnectionRefusedError:
                        if time.monotonic() >= deadline:
                            raise
                yield
            finally:
                service.terminate()
                out, err = service.communicate(timeout=20)
                assert b"rtsp:" not in out + err and b"fixture" not in out + err
                assert service.returncode == 0, (service.returncode, err[-200:])

    def until(self, camera, ready):
        deadline = time.monotonic() + 10
        while True:
            state = self.home()["jobs"][str(camera)]
            if ready(state):
                return state
            assert state["phase"] != "error" and time.monotonic() < deadline, state

    def start(self, camera, seconds, watch=False, expected=200):
        data = {"seconds": seconds, "watch": watch}
        return json.loads(self.request(f"/api/cameras/{camera}/start", "POST", data, expected))

    def stop(self, camera, session, expected=202):
        self.request(f"/api/cameras/{camera}/stop", "POST", {"session": session}, expected)

    def camera(self, name, brand, url="", method="files", mode="", expected=200):
        data = dict(name=name, brand=brand, method=method, source=url, mode=mode)
        result = json.loads(self.request("/api/cameras", "POST", data, expected))
        if expected == 200:
            return result["id"]
        assert "error" in result

    def first(self, brand, name, data, expected=200):
        path = f"/api/setup/import/{brand}"
        return json.loads(self.request(path, "POST", data, expected, **{"X-Argus-Label": quote(name)}))

    def check(self, clip, expected=204):
        self.request(f"/api/recheck/{clip}", "POST", expected=expected)

    def replay(self, clip, source, *, compare_decode_times=True):
        video = self.request(f"/api/media/{clip['id']}")
        assert len(video) == clip["bytes"] and b"unpublished event" not in video
        output = self.root / "checked.mp4"
        output.write_bytes(video)
        actual, reference = timing(output), timing(source)
        assert clip["frames"] == len(actual) == len(reference)
        assert [a[0] for a in actual] == [r[0] for r in reference]
        if compare_decode_times:
            assert actual == reference
        assert pixels(output) == pixels(source)
        self.check(clip["id"])
        return video


def private_socket(app):
    path = app.root / "argus.sock"
    config = app.root / "service.json"
    config.write_text(json.dumps({"hostname": "argus.example.ts.net", "owner": 77}))
    path.write_text("unrelated")
    result = sp.run([app.binary, app.root], capture_output=True, timeout=8)
    assert result.returncode and path.read_text() == "unrelated"
    path.unlink()
    for policy in [{}, {"allow_all_serve_users": True}]:
        config.write_text(json.dumps({"hostname": "argus.example.ts.net", "owner": 77, **policy}))
        with sp.Popen([app.binary, app.root], stdout=sp.PIPE, stderr=sp.PIPE, umask=0o022) as service:
            try:
                deadline = time.monotonic() + 8
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                    client.settimeout(5)
                    while True:
                        try:
                            client.connect(str(path))
                            break
                        except (FileNotFoundError, ConnectionRefusedError):
                            assert service.poll() is None and time.monotonic() < deadline
                    assert path.is_socket() and path.stat().st_mode & 0o777 == 0o600
                    client.sendall(b"GET /api/home HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                    response = client.recv(1024)
                    assert response.startswith(b"HTTP/1.1 403") and b"cameras" not in response
            finally:
                service.terminate()
                out, err = service.communicate(timeout=20)
                assert not out and not err and service.returncode == 0


def family_views(app):
    frames = app.frames(app.root / "family.h264")
    with app.serve(), peer() as (listener, url), ThreadPoolExecutor(1) as pool:
        camera = app.camera("Front", "vivint", url, "direct")
        path = f"/api/cameras/{camera}"
        send = pool.submit(rtsp_fixture.serve, listener, url, frames[:40], wait_teardown=True)
        def join(viewer):
            return json.loads(app.request(path + "/start", "POST",
                                          {"seconds": 30, "watch": True, "viewer": viewer}))["session"]
        def viewers():
            deadline = time.monotonic() + 3
            while True:
                rows = json.loads(app.request("/api/admin/diagnostics"))["pipeline"]["camera_sessions"]
                if rows is not None:
                    assert len(rows) == 1 and rows[0]["camera"] == camera
                    return rows[0]["viewers"]
                assert time.monotonic() < deadline
        first = join(101)
        app.until(camera, lambda job: job["groups"] == 2)
        assert join(102) == join(101) == first and viewers() == 2
        app.request(path + "/stop", "POST", {"session": first, "viewer": 101}, 202)
        assert app.home()["jobs"][str(camera)]["phase"] == "viewing" and viewers() == 1
        assert app.request(path + "/image").startswith(b"\xff\xd8")
        app.request(path + "/stop", "POST", {"session": first, "viewer": 101}, 409)
        app.request(path + "/stop", "POST", {"session": first + 1, "viewer": 102}, 409)
        app.stop(camera, first, 409)
        app.request(path + "/stop", "POST", {"session": first, "viewer": 102}, 202)
        send.result(timeout=6)
        app.until(camera, lambda job: job["phase"] == "finished")
        assert app.home()["storage"]["count"] == 0
        rec = pool.submit(rtsp_fixture.serve, listener, url, frames[:40], wait_teardown=True)
        second = app.start(camera, 30)["session"]
        app.until(camera, lambda job: job["groups"] == 2)
        assert second != first and join(102) == second
        app.request(path + "/stop", "POST", {"session": second, "viewer": 102}, 409)
        app.request(path + "/stop", "POST", {"session": first, "viewer": 102}, 409)
        assert app.home()["jobs"][str(camera)]["phase"] == "recording"
        app.stop(camera, second)
        rec.result(timeout=6)
        app.until(camera, lambda job: job["phase"] == "finished")
        assert app.home()["storage"]["count"] == 1


def inventory(app):
    path = "/api/devices"
    def register(profile, status=200, camera=None):
        return json.loads(app.request(path, "POST", {"device": profile, "camera": camera}, status))
    def devices():
        return json.loads(app.request(path))["devices"]
    def connect(profile, status=200, brand="eufy", name="Patio", suffix="one"):
        return json.loads(app.request("/api/cameras", "POST", {"device": profile, "name": name,
            "brand": brand, "method": "bridge", "source": f"rtsp://127.0.0.1:8554/{suffix}"}, status))
    with app.serve():
        sample = {"kind": "camera", "brand": "eufy", "name": "Sample", "signal_pct": 30,
                  "last_seen": "2024-02-29", "power": "solar", "model": "Unknown"}
        contact = {"kind": "contact", "brand": "vivint", "name": "Small window"}
        for value in [{"signal_pct": 101}, {"signal_pct": 12, "rssi_dbm": -56}, {"secret": "bad"},
                      {"kind": "alarm_control"}, {"model": "rtsp://127.0.0.1/fixture"}, {"last_seen": "2026-02-29"}]:
            register({**sample, **value}, 422)
            assert devices() == []
        assert register(sample) == {"id": 1}
        assert register(contact) == {"id": 2}
        assert not app.home()["cameras"]
        assert devices()[0]["device"]["confirmed"] is False
        register(sample, 409)
        assert len(devices()) == 2
        connect({"id": 2, "revision": 1}, 422, "vivint")
        connect({"id": 1, "revision": 1}, 422, "ring")
        connect({"id": 1, "revision": 2}, 409)
        assert app.home()["cameras"] == []
        assert connect({"id": 1, "revision": 1}) == {"id": 1}
        connect({"id": 1, "revision": 1}, 409, name="Another", suffix="two")
        assert len(app.home()["cameras"]) == 1
        assert devices()[0]["camera"] == 1 and devices()[0]["device"]["name"] == "Patio"
        current = {**sample, "name": "Patio", "signal_pct": 82}
        app.request(path + "/1", "PATCH", {"revision": 1, "device": current, "camera": 1}, 409)
        app.request(path + "/2", "PATCH", {"revision": 1, "device": contact, "camera": 1}, 422)
        app.request(path + "/1", "PATCH", {"revision": 2, "device": current, "camera": 1}, 204)
        app.request(path + "/2", "DELETE", {"revision": 5}, 409)
        assert devices()[0]["revision"] == 3
        app.request("/api/cameras/1", "PATCH", {"name": "New"}, 204)
        connect({**sample, "name": "Door", "kind": "doorbell"}, name="Door", suffix="two")
        assert devices()[2]["camera"] == 2 and devices()[2]["device"]["kind"] == "doorbell"
        register({**sample, "name": "Different"}, 422, camera=2)
    with app.serve():
        assert devices()[0]["device"]["name"] == "New" and devices()[0]["revision"] == 4
        assert devices()[0]["device"]["signal_pct"] == 82
        app.request("/api/cameras/1", "DELETE", expected=204)
        assert devices()[0]["camera"] is None and devices()[0]["revision"] == 5
        app.request(path + "/3", "DELETE", {"revision": 1}, 204)
        assert len(app.home()["cameras"]) == 1 and len(devices()) == 2
        assert register({**sample, "name": "Door"}, camera=2) == {"id": 4}


def diagnostics(app):
    path = "/api/admin/diagnostics"
    def report():
        body = app.request(path)
        for forbidden in [b"Sensitive", b"unpublished", b"127.0.0.1", b"rtsp:", b"ExampleLabel", b"service.json"]:
            assert forbidden not in body
        return json.loads(body)
    with app.serve():
        app.request(path, Host="other.invalid", expected=403)
        app.request("/api/setup/preview", "POST", {"source": "Sensitive", "method": "files",
                                                  "brand": "eufy"}, 422)
        for codec in ["h264", "hevc"]:
            movie = generate(app.root / "observe.mp4", codec, count=20, bframes=0)
            clip = app.first("nest", "ExampleLabel-" + codec, movie.read_bytes())
            app.check(clip["id"])
        data = report()
        assert data["schema"] == "argus.health.v1" and data["sample_cap"] == 256
        assert data["time_window_s"] == 900 and data["pipeline"]["storage"]["count"] == 2
        assert data["pipeline"]["decode_free"] == 2 and data["pipeline"]["camera_sessions"] == []
        stages = data["stages"]
        for stage in ["verify_h264", "verify_hevc", "commit", "file_sync", "read_clip", "thumbnail", "import", "recheck"]:
            row = stages[stage]
            assert row["ok"] == row["n"] == 2 and row["failed"] == row["active"] == 0, (stage, row)
            assert 0 <= row["median_us"] <= row["p95_us"] <= row["max_us"] <= row["sampled_us"]
        assert stages["file_sync"]["bytes"] == data["pipeline"]["storage"]["bytes"]
        assert stages["access"]["failed"] == stages["preview"]["failed"] == 1
        assert any(row["code"] == "forbidden" and row["stage"] == "access" for row in data["incidents"])
        assert 1 <= len(data["history"]) <= 360
        tick = data["history"][-1]["at_ms"]
        delta = json.loads(app.request(path + f"?after={tick}"))
        assert all(sample["at_ms"] > tick for sample in delta["history"])
        assert delta["resources"]["at_ms"] >= tick
        assert not json.loads(app.request(path + "?after=9000000000000"))["history"]
        app.request(path + "?after=broken", expected=422)
        assert data["resources"]["host"]["memory_total"] > 0 and data["resources"]["app"]["rss"] > 0
    command = [sys.executable, "-I", "-B", HERE.parents[2] / "scripts/argus-health", "--data", app.root]
    files = list((app.root / "diagnostics").glob("*.json"))
    assert files and all(p.stat().st_mode & 0o077 == 0 for p in files)
    raw = sp.check_output(command + ["--full"], timeout=10)
    assert b"ExampleLabel" not in raw and b"Sensitive" not in raw
    parsed = json.loads(raw)
    assert parsed["fresh"] and parsed["report"]["schema"] == "argus.health.v1"
    assert json.loads(sp.check_output(command + ["--history", "1"], timeout=10))["history"]
    assert sp.run(command + ["--stage", "no_such_stage"], capture_output=True, timeout=10).returncode == 2


def agent_reports(app):
    with app.serve():
        deadline = time.monotonic() + 5
        while not list((app.root / "diagnostics").glob("*.json")):
            assert time.monotonic() < deadline
    folder = app.root / "diagnostics"
    sample = max((json.loads(p.read_bytes()) for p in folder.glob("*.json")), key=lambda d: d["at_ms"])
    command = [sys.executable, "-I", "-B", HERE.parents[2] / "scripts/argus-health", "--data", app.root]
    def run(flag, status):
        result = sp.run(command + flag, capture_output=True, timeout=10)
        assert not result.stderr and b"unpublished" not in result.stdout
        assert result.returncode == status, result.returncode
        return json.loads(result.stdout)
    for item in folder.glob("*.json"):
        item.unlink()
    def write(row):
        file = folder / f"{row['at_ms'] // 900000 % 96:02}.json"
        file.touch(mode=0o600)
        file.write_text(json.dumps(row))
        return file
    bad = write({**sample, "extra": "unpublished"})
    assert run(["--full"], 2)["error"] == "no_readable_snapshot"
    bad.unlink()
    bad = write({**sample, "resources": {**sample["resources"], "app": {"rss": "unpublished"}}})
    assert run(["--history", "2"], 2)["error"] == "no_readable_snapshot"
    bad.unlink()
    now = time.time_ns() // 1_000_000
    for ts in [now - 210_000, now + 120_000]:
        old = write({**sample, "at_ms": ts})
        assert run([], 1)["investigate"] == ["check_recorder_and_snapshot_clock"]
        old.unlink()
    camera = dict(camera=1, state="viewing", session=1, started_ms=sample["at_ms"], last_group_ms=None,
                  frames=0, video_bytes=0, queue_peak=0, groups=0, interruptions=0, error=None,
                  verification_us=0, watch=True, viewers=1)
    live = dict(camera, audio_bytes=2400, live_audio_ms=300, live_fill_ms=100,
                audio_gap_ms=60, audio_late_ms=40, audio_skew_ms=600)
    peer = dict(rtx=True, max_frame_packets=262, max_assembly_ms=192, frames=24, breaks=1,
                packets=320, nacks=2, plis=1, jitter_ms=3, rtt_ms=60)
    ring = dict(live, video_gap_ms=1400, key_wait_ms=1100, blocked_frames=22, clock_reversals=1,
                retries=2, reconnections=1, reconnect_ms=1840, ring_video=peer)
    early = dict(peer, packets=None, nacks=None, plis=None, jitter_ms=None, rtt_ms=None)
    healthy = dict(ring, ring_video=early, video_gap_ms=0, key_wait_ms=0, blocked_frames=0)
    end = dict(category="close_ping_timeout", at_ms=now, input_ms=13000,
               stream_ms=85000, since_ping_ms=50, since_pong_ms=None, same_session=True, talk_negotiated=True)
    replacement = dict(ring, ring_video=dict(peer, ice_rtt_ms=52), last_ring_end=dict(end, same_session=False, talk_negotiated=False))
    for row in [camera, dict(camera, audio_bytes=2400), live, ring, healthy, replacement, dict(ring, last_ring_end=end)]:
        current = write({**sample, "pipeline": {**sample["pipeline"], "camera_sessions": [row]}})
        assert run(["--full"], 0)["report"]["pipeline"]["camera_sessions"] == [row]
        current.unlink()
    for invalid in [{"audio_bytes": "unpublished"}, {"audio_bytes": -1}, {"audio_samples": 1},
                    {"live_fill_ms": 5}, {**live, "audio_late_ms": -1}, {"video_gap_ms": 0},
                    dict(ring, retries=-1), dict(ring, ring_video=None), dict(ring, blocked_frames=-1),
                    dict(ring, ring_video=dict(peer, rtx=1)), dict(ring, ring_video=dict(peer, breaks=-1)),
                    dict(ring, ring_video=dict(peer, rtt_ms="unpublished")),
                    dict(ring, last_ring_end=dict(end, category="unpublished")),
                    dict(ring, last_ring_end=dict(end, same_session="unpublished")),
                    dict(ring, last_ring_end=dict(end, talk_negotiated=1)),
                    dict(ring, ring_video=dict(peer, ice_rtt_ms=-1)),
                    dict(ring, last_ring_end=dict(end, since_pong_ms=True)),
                    dict(ring, last_ring_end=dict(end, input_ms=-1)),
                    dict(ring, last_ring_end=dict(end, stream_ms=25)),
                    dict(ring, last_ring_end=dict(end, reason="unpublished")),
                    dict(ring, ring_video=dict(peer, extra="unpublished"))]:
        row = {**camera, **invalid}
        bad = write({**sample, "pipeline": {**sample["pipeline"], "camera_sessions": [row]}})
        assert run(["--full"], 2)["error"] == "no_readable_snapshot"
        bad.unlink()
    valid = write(sample)
    extra = folder / f"{(int(valid.stem) + 1) % 96:02}.json"
    extra.symlink_to(valid)
    assert run(["--full"], 0)["skipped_slots"] == 1
    extra.unlink()
    valid.chmod(0o644)
    assert run([], 2)["error"] == "no_readable_snapshot"


def discovery_policy(app):
    path = "/api/setup/discover"
    with app.serve():
        app.request(path, expected=405)
        app.request(path, "POST", {}, 403, Origin="http://other.invalid")
        app.request(path, "POST", {}, 403, **{"X-Argus": "0"})
        bad = app.request(path, "POST", {"address": "192.168.9.21"}, 422)
        assert json.loads(bad) == {"error": "input"}
        result = app.request(path, "POST", {}, 422)
        assert json.loads(result) == {"error": "discovery_unavailable"}
        assert not app.home()["cameras"] and not app.home()["jobs"]
        assert not list((app.root / "media").iterdir())
        data = app.request("/api/admin/diagnostics")
        assert b"192.168.9.21" not in data
        stage = json.loads(data)["stages"]["discovery"]
        assert stage["failed"] == 3 and stage["ok"] == stage["n"] == 0, stage


def preview_parts(parts):
    boundary = parts.split(b"\r\n")[0][2:]
    header = b"Content-Type: multipart/form-data; boundary=" + boundary + b"\r\n\r\n"
    message = BytesParser(policy=default).parsebytes(header + parts)
    return message.iter_parts()


def malformed_reader(app):
    if app.reference:
        video = generate(app.root / "invalid-report.mp4", "h264").read_bytes()
    else:
        with app.serve(), ThreadPoolExecutor(1) as pool, peer() as (server, url):
            sent = pool.submit(rtsp_fixture.serve, server, url, gray_frames()[:12], wait_teardown=True)
            request = dict(brand="other", method="direct", source=url, sample=True)
            parts = app.request("/api/setup/preview", "POST", request)
            sent.result(timeout=6)
            _, sample = preview_parts(parts)
            video = sample.get_payload(decode=True)
    folder = app.root / "fixture-reader"
    folder.mkdir()
    app.binary = Path(shutil.copy2(app.binary, folder))
    reader = folder / "argus-recorder"
    reader.write_text("#!/bin/sh\nexit 0\n")
    reader.chmod(0o700)
    with app.serve():
        result = app.first("vivint", "ExampleLabel", video, 422)
        assert result["error"] == "verification" and not app.home()["cameras"]
        stage = json.loads(app.request("/api/admin/diagnostics"))["stages"]["verify_h264"]
        assert stage["failed"] == 1 and stage["ok"] == stage["n"] == stage["bytes"] == 0, stage


def observer_failure(app):
    folder = app.root / "diagnostics"
    folder.write_text("private file")
    with app.serve():
        clip = app.first("ring", "ExampleLabel", generate(app.root / "ok.mp4", "h264").read_bytes())
        app.check(clip["id"])
        assert app.home()["storage"]["count"] == 1
        data = json.loads(app.request("/api/admin/diagnostics"))
        assert data["observer"]["write_failures"] >= 1
    assert folder.read_text() == "private file"


def install(app):
    with app.serve():
        page = app.request("/")
        assert b'rel="manifest" href="/manifest.webmanifest"' in page
        assert b'rel="apple-touch-icon" href="/touch.png"' in page
        manifest = json.loads(app.request("/manifest.webmanifest"))
        assert manifest["display"] == "standalone"
        assert manifest["start_url"] == manifest["scope"] == manifest["id"] == "/"
        assert manifest["name"] == manifest["short_name"] == "Argus"
        icons = {item["sizes"]: item["src"] for item in manifest["icons"]}
        for width, src in [(180, "/touch.png"), (192, icons["192x192"]), (512, icons["512x512"])]:
            data = app.request(src)
            assert data[:8] == b"\x89PNG\r\n\x1a\n"
            assert data[16:24] == width.to_bytes(4, "big") * 2
        for path in ["/", "/sw.js", "/appearance.js", "/manifest.webmanifest", "/api/home"]:
            with contextlib.closing(HTTPConnection("127.0.0.1", app.port, timeout=10)) as client:
                client.request("GET", path)
                response = client.getresponse()
                assert response.status == 200
                if path == "/appearance.js":
                    assert response.getheader("Content-Type").split(";")[0] == "text/javascript"
                assert "no-store" in response.getheader("Cache-Control")
                assert "worker-src 'self'" in response.getheader("Content-Security-Policy")
                assert response.read()


def library(app):
    with app.serve():
        req = app.request
        req("/api/home", Host="other.invalid", expected=403)
        req("/api/quota", "POST", {"gib": 2}, 403, Origin="http://other.invalid")
        req("/api/quota", "POST", {"gib": 2}, 403, **{"X-Argus": "0"})
        assert app.home()["storage"]["limit"] == 50 * 1024**3
        req("/api/quota", "POST", {"gib": 10}, 204)
        src = app.root / "original.mp4"
        for index, brand in enumerate(["eufy", "vivint", "nest", "ring"], 1):
            depth = 10 if index == 4 else 8
            codec = "h264" if index <= 2 else "hevc"
            name = f"Cửa {index}"
            data = generate(src, codec, depth=depth, bframes=3 * (index % 2),
                            count=40, rate=10, audio=True).read_bytes()
            app.first(brand, name, data[:-32], 422)
            assert len(app.home()["cameras"]) == index - 1
            clip = app.first(brand, name, data)
            assert clip["duration"] == 360000 and clip["depth"] == depth
            assert clip["camera"] == index and clip["codec"] == codec
            assert app.home()["cameras"][-1]["name"] == name
            assert b"<svg" in req(f"/api/phone/import.{index}")
            for method in ["homeWeb", "classic", "webRing"]:
                expected = "ring" if method == "webRing" else "nest"
                req(f"/api/phone/import.{index}.{method}", expected=200 if brand == expected else 422)
            app.first(brand, name, data, 409)
            req(f"/api/cameras/{index}/import", "POST", data, 409)
            video = app.replay(clip, src)
            tracks = sp.check_output([
                "ffprobe", "-v", "error", "-show_entries", "stream=codec_type",
                "-of", "csv=p=0", app.root / "checked.mp4",
            ], timeout=10)
            assert tracks.strip() == b"video"
            uri = f"/api/media/{index}"
            assert req(uri, Range="bytes=3-9", expected=206) == video[3:10]
            assert req(uri, Range="bytes=-20", expected=206) == video[-20:]
            req(uri, Range=f"bytes={len(video)}-", expected=416)
    with app.serve():
        home = app.home()
        assert home["storage"]["limit"] == 10 * 1024**3 and home["storage"]["count"] == 4
        page = json.loads(req("/api/clips/0/0/9000000000000/9000000000000"))
        assert [row["id"] for row in page["clips"]] == [4, 3, 2, 1]
        req("/api/cameras/4", "DELETE", expected=409)
        req("/api/cameras/3/clips/4", "DELETE", expected=409)
        req("/api/cameras/4/clips/4", "DELETE", expected=204)
        req("/api/cameras/4", "DELETE", expected=204)
        assert app.home()["storage"]["count"] == 3


def recording_locations(app):
    config = app.root / "storage.json"
    config.touch(mode=0o600)
    paths = [app.root / "first shelf", app.root / "second shelf"]
    choices = []
    for path, key, label in zip(paths, ("red", "blue"), ("Archive & 1", "Family room")):
        path.mkdir(mode=0o700)
        (path / ".argus-volume").write_text(key + "\n")
        choices.append(dict(id=key, label=label, path=str(path)))
    config.write_text(json.dumps({"locations": choices}))

    def options():
        raw = app.request("/api/storage")
        assert str(app.root).encode() not in raw
        return json.loads(raw)

    def choose(key, expected=204, revision=None):
        current = options()["revision"] if revision is None else revision
        result = app.request("/api/storage", "POST", {"id": key, "revision": current}, expected)
        if expected != 204:
            return json.loads(result)["error"]

    first, second = paths
    with app.serve(), peer() as (listener, url), ThreadPoolExecutor(1) as pool:
        status = app.home()
        assert status["storage"]["state"] == "paused" and status["storage"]["available"] == 0
        assert not (app.root / "media").exists()
        request = app.request
        initial = options()
        assert initial["selected"] is None
        assert [(c["label"], c["state"]) for c in initial["locations"]] == [
            ("Archive & 1", "ready"), ("Family room", "ready")]
        assert all(c["total"] >= c["free"] > 0 for c in initial["locations"])
        assert choose("", 422) == choose(str(first), 422) == "input"
        for data in ({"id": "red"}, {"revision": 0}, {"revision": 1, "id": "red", "path": "/"}):
            request("/api/storage", "POST", data, 422)
        request("/api/storage", "POST", {"id": "red", "revision": 1}, 403, Origin="http://other.invalid")
        request("/api/quota", "POST", {"gib": 4096}, 204)
        assert app.home()["storage"]["limit"] == 4 * 1024**4
        assert app.home()["storage"]["reserve"] == 8 * 1024**3
        request("/api/quota", "POST", {"gib": 4096, "reserve_gib": 12}, 204)
        request("/api/quota", "POST", {"gib": 10, "reserve_gib": 2, "revision": initial["revision"]}, 409)
        assert app.home()["storage"]["reserve"] == 12 * 1024**3
        request("/api/quota", "POST", {"gib": 4096, "reserve_gib": 8}, 204)
        for value in (0, 2**23):
            request("/api/quota", "POST", {"gib": 2, "reserve_gib": value}, 422)
            request("/api/quota", "POST", {"gib": value}, 422)
        cam = app.camera("Porch", "other", url, "direct")
        assert app.start(cam, 15, expected=507)["error"] == "drive_paused"
        sent = pool.submit(rtsp_fixture.serve, listener, url, gray_frames(), wait_teardown=True)
        view = app.start(cam, 30, True)
        app.until(cam, lambda row: row["groups"] == 2)
        choose("red")
        assert app.home()["jobs"][str(cam)]["watch"]
        choose(None)
        app.stop(cam, view["session"])
        sent.result(timeout=8)
        assert app.until(cam, lambda row: row["phase"] == "finished")["saved"] == 0
        assert not list(first.glob("*.mp4")) and not list(second.glob("*.mp4"))
        choose("red")
        assert choose("blue", 409, initial["revision"]) == "drive_changed"
        assert app.home()["destination"]["label"] == "Archive & 1"
        sent = pool.submit(rtsp_fixture.serve, listener, url, gray_frames(), wait_teardown=True)
        capture = app.start(cam, 15)
        app.until(cam, lambda row: row["groups"] == 2)
        assert choose("blue", 409) == "recording"
        app.stop(cam, capture["session"])
        sent.result(timeout=8)
        done = app.until(cam, lambda row: row["phase"] == "finished")
        assert done["saved"] == 1 and done["groups"] >= 2
        original = done["last"]
        src, = first.glob("*.mp4")
        pic, = first.glob("*.jpg")
        video = request(f"/api/media/{original}")
        assert video == src.read_bytes() and pic.read_bytes() == request(f"/api/poster/{original}")
        assert not list(second.glob("*.mp4"))
        choose("blue")
        newer = app.first("other", "Back", video)
        assert len(list(second.glob("*.mp4"))) == len(list(second.glob("*.jpg"))) == 1
        assert request(f"/api/media/{original}") == video
        assert app.home()["storage"]["count"] == 2
        app.check(newer["id"])
        app.check(original)
        private = request("/api/admin/diagnostics")
        assert all(secret not in private for secret in [b"Archive & 1", b"Family room", str(app.root).encode()])

    with app.serve():
        assert options()["selected"] == "blue"
        assert app.home()["storage"]["limit"] == 4 * 1024**4
        removed = second.rename(app.root / "detached")
        assert app.home()["storage"]["state"] == "offline"
        assert app.home()["destination"]["recommended"] is None and options()["locations"][1]["recommended"] is None
        assert app.home()["storage"]["available"] == 0
        assert app.first("other", "Lost", video, 507)["error"] == "drive_offline"
        assert not second.exists() and not (app.root / "media").exists()
        second.mkdir(mode=0o700)
        (second / ".argus-volume").write_text("wrong\n")
        assert choose("blue", 507) == "drive_offline"
        assert app.first("other", "Wrong", video, 507)["error"] == "drive_offline"
        assert not list(second.glob("*.mp4")) and not list(second.glob("*.jpg"))
        request(f"/api/media/{newer['id']}", expected=507)
        request(f"/api/media/{newer['id']}", "HEAD", expected=507)
        request(f"/api/media/{original}", "HEAD")
        request(f"/api/cameras/{newer['camera']}/clips/{newer['id']}", "DELETE", expected=507)
        assert app.home()["storage"]["count"] == 2
        assert request(f"/api/media/{original}") == video
        second.rename(app.root / "wrong")
        second.symlink_to(removed, target_is_directory=True)
        assert app.first("other", "Link", video, 507)["error"] == "drive_offline"
        second.unlink()
        removed.rename(second)
        second.chmod(0o500)
        try:
            assert app.home()["storage"]["state"] == "read_only"
            assert app.home()["destination"]["recommended"] is None and options()["locations"][1]["recommended"] is None
            assert app.first("other", "Read only", video, 507)["error"] == "drive_read_only"
            app.check(newer["id"])
        finally:
            second.chmod(0o700)
        assert app.home()["storage"]["state"] == "ready"
        request(f"/api/cameras/{cam}/clips/{original}", "DELETE", expected=204)
        assert not src.exists() and not pic.exists() and (first / ".argus-volume").is_file()
        app.check(newer["id"])
        choose(None)
        assert app.first("other", "Paused", video, 507)["error"] == "drive_paused"
        assert app.home()["storage"]["count"] == 1

    config.unlink()
    with app.serve():
        assert options()["locations"] == [] and app.home()["storage"]["available"] == 0
        assert choose("", 422) == "input"
        assert not (app.root / "media").exists()


def storage_recommendations(app):
    gib = 1024**3
    choices = []
    for key in ("north", "south"):
        folder = app.root / key
        folder.mkdir(mode=0o700)
        (folder / ".argus-volume").write_text(key + "\n")
        choices.append(dict(id=key, label=key.title(), path=str(folder)))

    with tempfile.TemporaryDirectory(dir="/dev/shm") as scratch:
        home = App(app.binary, Path(scratch))
        policy = home.root / "storage.json"
        policy.touch(mode=0o600)
        policy.write_text(json.dumps(dict(locations=choices, drive_setup="household")))
        with disk_service(home.root / "drive-setup.sock", app.root) as (disk, calls, _), home.serve():
            api = "/api/storage"
            home.request("/api/quota", "POST", dict(gib=60, reserve_gib=3), 204)
            with contextlib.closing(sqlite3.connect(home.root / "library.sqlite")) as db:
                db.execute("INSERT INTO pending(name,location,bytes) VALUES(?,?,?)", ("a" * 32, "away", 3 * gib))
                db.commit()
            initial = json.loads(home.request(api))
            assert initial["selected"] is None and home.home()["destination"]["recommended"] is None
            assert len(initial["locations"]) == 2
            for place in initial["locations"]:
                suggestion = place["recommended"]
                reserve = suggestion["reserve_gib"] * gib
                assert 20 * (reserve - gib) < place["total"] <= 20 * reserve
                remaining = (suggestion["gib"] - 3) * gib
                assert 0 < remaining <= place["free"] - reserve < remaining + gib
            assert not calls and home.home()["storage"]["limit"] == 60 * gib
            revision = initial["revision"]
            select = dict(id="north", recommended=True, revision=revision)
            home.request(api, "POST", {**select, "id": None}, 422)
            home.request(api, "POST", {**select, "recommended": "yes"}, 422)
            home.request(api, "POST", select, 204)
            picked = home.home()
            assert picked["destination"]["revision"] == revision + 1
            assert picked["destination"]["label"] == "North"
            assert picked["destination"]["recommended"]["reserve_gib"] * gib == reserve
            storage = picked["storage"]
            assert storage["reserve"] == reserve and storage["bytes"] == 3 * gib
            assert storage["limit"] == storage["bytes"] + storage["available"]
            assert storage["available"] > 0 and storage["free"] - storage["available"] < reserve + gib
            home.request("/api/quota", "POST", dict(gib=42, reserve_gib=2, revision=revision + 1), 204)
            home.request(api, "POST", {**select, "id": "south"}, 409)
            current = home.home()
            assert current["destination"]["label"] == "North"
            assert current["storage"]["limit"] == 42 * gib and current["storage"]["reserve"] == 2 * gib
            home.request(api, "POST", dict(id="south", revision=current["destination"]["revision"], recommended=False), 204)
            switched = home.home()
            assert switched["destination"]["label"] == "South"
            assert switched["storage"]["limit"] == 42 * gib and switched["storage"]["reserve"] == 2 * gib
            revision = switched["destination"]["revision"]
            attach = dict(disk=disk["disk"], stamp=disk["stamp"], label="New", revision=revision, recommended=True)
            with contextlib.closing(sqlite3.connect(home.root / "library.sqlite")) as db:
                db.execute("UPDATE pending SET bytes=? WHERE location='away'", ((2**23 - 1) * gib,))
                db.commit()
                assert home.home()["destination"]["recommended"] is None
                for endpoint, payload in [(api, dict(id="north", revision=revision, recommended=True)),
                                          (api + "/drives", attach)]:
                    failure = home.request(endpoint, "POST", payload, 507)
                    assert json.loads(failure)["error"] == "drive_space"
                    assert db.execute("SELECT location,revision,reserve FROM recording_choice").fetchone() == (
                        "south", revision, 2 * gib)
                    assert db.execute("SELECT quota FROM preferences").fetchone() == (42 * gib,)
                    assert len(json.loads(home.request(api))["locations"]) == 2
                assert db.execute("SELECT label FROM recording_drives").fetchone() == (None,)
                db.execute("UPDATE pending SET bytes=? WHERE location='away'", (3 * gib,))
                db.commit()
            home.request(api + "/drives", "POST", attach, 204)
            final = home.home()
            assert final["destination"]["revision"] == revision + 1 and final["destination"]["label"] == "New"
            assert final["storage"]["reserve"] == reserve
            assert 0 <= final["storage"]["free"] + 3 * gib - final["storage"]["limit"] - reserve < gib
            assert [call["action"] for call in calls] == ["list", "connect"] * 2
            assert calls[1]["id"] == calls[3]["id"]


def drive_recordings(app):
    with tempfile.TemporaryDirectory(dir="/dev/shm") as scratch:
        home = App(app.binary, Path(scratch))
        disk_root = app.root / "recording-volume"
        disk_root.mkdir(mode=0o700)
        assert disk_root.stat().st_dev != home.root.stat().st_dev
        policy = home.root / "storage.json"
        policy.touch(mode=0o600)
        policy.write_text('{"locations":[],"drive_setup":"owner"}')
        folder = disk_root / "Argus Recordings"
        with disk_service(home.root / "drive-setup.sock", disk_root) as (disk, calls, _):
            with home.serve(), peer() as (listener, url), ThreadPoolExecutor(1) as pool:
                home.request("/api/quota", "POST", {"gib": 8, "reserve_gib": 1}, 204)
                request = dict(disk=disk["disk"], stamp=disk["stamp"], label="Recording drive",
                               revision=home.home()["destination"]["revision"])
                home.request("/api/storage/drives", "POST", request, 204)
                location = json.loads(home.request("/api/storage"))
                camera = home.camera("Front", "other", url, "direct")
                sending = pool.submit(rtsp_fixture.serve, listener, url, gray_frames(), wait_teardown=True)
                session = home.start(camera, 15)["session"]
                home.until(camera, lambda row: row["groups"] == 2)
                attempts = len(calls)
                result = home.request("/api/storage/drives", "POST", request, 409)
                assert json.loads(result)["error"] == "recording" and attempts == len(calls)
                home.stop(camera, session)
                sending.result(timeout=8)
                clip = home.until(camera, lambda row: row["phase"] == "finished")["last"]
                video = home.request(f"/api/media/{clip}")
                poster = home.request(f"/api/poster/{clip}")
                mp4, = folder.glob("*.mp4")
                jpg, = folder.glob("*.jpg")
                assert mp4.read_bytes() == video and jpg.read_bytes() == poster
                assert not (home.root / "media").exists()
                report = home.request("/api/admin/diagnostics")
                assert all(s not in report for s in (disk["stamp"].encode(), disk["disk"].encode(),
                                                      str(disk_root).encode(), b"Recording drive"))
            previous = len(calls)
            offline = folder.rename(disk_root / "away")
            with home.serve():
                wait_for_storage(home, calls, previous, "offline")
                assert home.first("other", "Lost", video, 507)["error"] == "drive_offline"
                home.request(f"/api/media/{clip}", expected=507)
                failed = dict(id=location["selected"], revision=location["revision"])
                folder.mkdir(mode=0o700)
                (folder / ".argus-volume").write_text("unknown\n")
                home.request("/api/storage", "POST", failed, 507)
                assert sorted(item.name for item in folder.iterdir()) == [".argus-volume"]
                folder.rename(disk_root / "wrong")
                offline.rename(folder)
                home.request("/api/storage", "POST", failed, 204)
                assert home.request(f"/api/media/{clip}") == video
                assert home.request(f"/api/poster/{clip}") == poster
                home.check(clip)
                assert not (home.root / "media").exists()
                assert home.home()["storage"]["count"] == 1


def local_motion(app):
    frames = gray_frames()
    patch = bytes(218 if 5 <= x < 11 and 4 <= y < 9 else 128 for y in range(16) for x in range(16))
    frames[10][-1] = bytes.fromhex("65b81141a0") + patch + bytes([128]) * 129
    with app.serve(), peer() as (listener, url), ThreadPoolExecutor(1) as pool:
        camera = app.camera("Entrance", "other", url, "direct")
        send = pool.submit(rtsp_fixture.serve, listener, url, frames, wait_teardown=True)
        session = app.start(camera, 15)["session"]
        active = app.until(camera, lambda row: row["groups"] == 2)
        assert active["last_motion_ms"] >= active["began"]
        app.stop(camera, session)
        send.result(timeout=8)
        done = app.until(camera, lambda row: row["phase"] == "finished")
        clip = app.home()["cameras"][0]["latest"]
        assert done["last"] == clip["id"] and clip["frames"] == len(frames)
        assert clip["duration"] == 360000 and done["recorded"] == 360000
        assert "timing" in clip, "consolidation lost recording clock"
        assert active["began"] <= clip["timing"]["start_ms"] <= clip["saved"]
        assert active["began"] <= clip["timing"]["end_ms"] - 1000 <= clip["saved"]
        assert clip["timing"]["before_ms"] == 0
        assert not clip["timing"]["interrupted"]
        assert len(clip["motion"]) == 1, clip
        start, end = clip["motion"][0]
        assert start == 99000 and end == 360000, clip
        app.check(clip["id"])
    with app.serve():
        page = json.loads(app.request("/api/clips/0/0/9000000000000/9000000000000"))
        assert len(page["clips"]) == 1
        assert page["clips"][0]["motion"] == [[start, end]]
        assert app.request(f"/api/media/{clip['id']}").count(patch) == 1
        timeline = json.loads(app.request("/api/clips/0/0/9000000000000/9000000000000?timeline"))
        assert timeline["replay"] and timeline["clips"] == page["clips"]
        path = f"/api/media/{clip['id']}?replay="
        stream = app.request(path + "0")
        assert stream.count(b"moof") == 3 and stream.count(patch) == 1
        middle = app.request(path + "269999")
        assert middle.count(b"moof") == 2 and middle.count(patch) == 1
        tail = app.request(path + "359999")
        assert tail.count(b"moof") == 1 and patch not in tail
        app.request(path + "360000", expected=416)
        app.request(path + "-1", expected=416)
        app.request(path + "0", Range="bytes=0-10", expected=416)
        assert app.request(f"/api/media/{clip['id']}").count(patch) == 1


def storage_upgrade(app):
    with app.serve(), peer() as (listener, url), ThreadPoolExecutor(1) as pool:
        camera = app.camera("Existing", "other", url, "direct")
        send = pool.submit(rtsp_fixture.serve, listener, url, gray_frames(), wait_teardown=True)
        session = app.start(camera, 15)["session"]
        app.until(camera, lambda row: row["groups"] == 2)
        app.stop(camera, session)
        send.result(timeout=8)
        clip = app.until(camera, lambda row: row["phase"] == "finished")["last"]
        video = app.request(f"/api/media/{clip}")
        poster = app.request(f"/api/poster/{clip}")
        app.request("/api/quota", "POST", {"gib": 42}, 204)
    media = app.root / "media"
    earlier = {p: p.read_bytes() for p in media.iterdir()}
    assert len(earlier) == 2 and video in earlier.values() and poster in earlier.values()
    unfinished = media / ("d" * 32 + ".mp4")
    unfinished.write_bytes(b"unfinished")
    catalog = app.root / "library.sqlite"
    with contextlib.closing(sqlite3.connect(catalog)) as db:
        db.executescript("""
            DROP TRIGGER retire_clip;
            DROP TABLE recording_choice;
            ALTER TABLE clips DROP COLUMN location;
            ALTER TABLE clips DROP COLUMN motion;
            ALTER TABLE pending DROP COLUMN location;
            CREATE TRIGGER retire_clip AFTER DELETE ON clips BEGIN
                INSERT INTO pending(name,bytes) VALUES(OLD.name,OLD.bytes+OLD.preview);
            END;
        """)
        with db:
            db.execute("INSERT INTO pending(name,bytes) VALUES(?,?)", (unfinished.stem, 10))
    new = app.root / "new shelf"
    new.mkdir(mode=0o700)
    (new / ".argus-volume").write_text("shelf")
    policy = app.root / "storage.json"
    policy.touch(mode=0o600)
    policy.write_text(json.dumps({"locations": [dict(id="shelf", label="New", path=str(new))]}))
    with app.serve():
        state = app.home()
        assert state["storage"]["limit"] == 42 * 1024**3
        assert "motion" not in state["cameras"][0]["latest"]
        assert state["storage"]["pending"] == 0 and not unfinished.exists()
        assert state["storage"]["state"] == "paused" and state["storage"]["count"] == 1
        app.check(clip)
        app.request("/api/storage", "POST", {"id": "shelf", "revision": state["destination"]["revision"]}, 204)
        added = app.first("other", "Later", video)
        assert len(list(new.glob("*.mp4"))) == len(list(new.glob("*.jpg"))) == 1
        app.request(f"/api/cameras/{added['camera']}/clips/{added['id']}", "DELETE", expected=204)
        assert list(new.iterdir()) == [new / ".argus-volume"], "old trigger stranded new media"
        assert app.home()["storage"]["pending"] == 0
    with app.serve():
        assert app.request(f"/api/media/{clip}") == video
        assert app.request(f"/api/poster/{clip}") == poster
        assert {p: p.read_bytes() for p in media.iterdir()} == earlier
        app.check(clip)
    with contextlib.closing(sqlite3.connect(catalog)) as db:
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert not db.execute("PRAGMA foreign_key_check").fetchall()


def storage_guard(app):
    config = app.root / "storage.json"
    config.touch(mode=0o600)
    private = app.root / "volume"
    private.mkdir(mode=0o700)
    marker = private / ".argus-volume"
    marker.write_text("vault")
    spec = dict(id="vault", label="My archive", path=str(private))

    def configure(items):
        config.write_text(json.dumps({"locations": items}))

    for invalid in (None, [spec, spec], [{**spec, "id": "../x"}], [{**spec, "path": "a/b"}],
                    [{**spec, "path": str(app.root)}], [{**spec, "unknown": True}],
                    [{**spec, "path": str(app.root / "media" / "movies")}],
                    [{**spec, "path": str(app.root / "connections")}],
                    [{**spec, "path": str(app.root / "diagnostics")}]):
        configure(invalid)
        result = sp.run([app.binary, app.root], capture_output=True, timeout=8)
        assert result.returncode and not (app.root / "media").exists()
    configure([{**spec, "require_separate_device": True}])
    with app.serve():
        assert json.loads(app.request("/api/storage"))["locations"][0]["state"] == "offline"
        app.request("/api/storage", "POST", {"id": "vault", "revision": app.home()["destination"]["revision"]}, 507)
        assert app.home()["storage"]["available"] == 0
    configure([spec])
    orphan = "c" * 32
    pending = private / (orphan + ".mp4")
    pending.write_bytes(b"unfinished")
    with contextlib.closing(sqlite3.connect(app.root / "library.sqlite")) as db:
        db.execute("INSERT INTO pending(name,location,bytes) VALUES(?,?,?)", (orphan, "vault", 10))
        db.commit()
    marker.write_text("another")
    with app.serve():
        assert pending.read_bytes() == b"unfinished" and app.home()["storage"]["pending"] == 10
    marker.write_text("vault\n")
    with app.serve():
        assert not pending.exists() and app.home()["storage"]["pending"] == 0
        app.request("/api/storage", "POST", {"id": "vault", "revision": app.home()["destination"]["revision"]}, 204)
        selected = app.home()["destination"]["revision"]
    configure([])
    with app.serve():
        assert not (app.root / "media").exists()
        state = app.home()
        assert state["storage"]["state"] == "paused", ("empty policy should pause", state["storage"]["state"])
        assert state["destination"]["choices"] == 0 and state["destination"]["revision"] > selected
        assert json.loads(app.request("/api/storage"))["selected"] is None
    configure([spec])
    with app.serve():
        assert app.home()["storage"]["state"] == "paused" and app.home()["storage"]["available"] == 0
        app.request("/api/storage", "POST", {"id": "vault", "revision": selected}, 409)
        app.request("/api/storage", "POST", {"id": "vault", "revision": app.home()["destination"]["revision"]}, 204)
    config.unlink()
    with app.serve():
        assert app.home()["storage"]["state"] == "paused"
        assert json.loads(app.request("/api/storage"))["selected"] is None
        assert not (app.root / "media").exists()


def storage_registration(app):
    tool = HERE.parents[2] / "scripts/argus-storage"
    original = (app.root / "service.json").read_bytes()
    policy = app.root / "storage.json"
    folder = app.root / "Other volume"
    folder.mkdir(mode=0o700)
    marker = folder / ".argus-volume"

    def run(*args, status=0):
        result = sp.run([sys.executable, "-I", "-B", tool, "--data", app.root, *args],
                        capture_output=True, timeout=8)
        assert result.returncode == status, result.stderr
        assert str(app.root).encode() not in result.stdout + result.stderr
        assert (app.root / "service.json").read_bytes() == original

    add = ["--add", folder, "--label", "My own shelf"]
    run("--hold")
    for name in ("media", "connections", "diagnostics"):
        internal = app.root / name
        internal.mkdir(mode=0o700)
        run("--add", internal, "--label", "Private", "--allow-same-filesystem", "--apply", status=2)
        assert not list(internal.iterdir()) and not policy.exists()
        internal.rmdir()
    run(*add, "--apply", status=2)
    assert not marker.exists() and not policy.exists()
    run("--hold", "--apply")
    assert json.loads(policy.read_bytes()) == {"locations": []}
    with app.serve():
        assert app.home()["storage"]["state"] == "paused"
    staged = policy.read_bytes()
    add.append("--allow-same-filesystem")
    run(*add)
    assert not marker.exists() and policy.read_bytes() == staged
    unrelated = folder / "important"
    unrelated.write_bytes(b"keep this")
    run(*add, "--apply", status=2)
    assert unrelated.read_bytes() == b"keep this" and not marker.exists()
    unrelated.unlink()
    pending = app.root / ".storage.json.pending"
    pending.write_bytes(b"prior attempt")
    run(*add, status=2)
    run(*add, "--apply", status=2)
    assert pending.read_bytes() == b"prior attempt" and policy.read_bytes() == staged and not marker.exists()
    pending.unlink()
    link = app.root / "link"
    link.symlink_to(folder, target_is_directory=True)
    run("--add", link, "--label", "Test", "--allow-same-filesystem", "--apply", status=2)
    assert policy.read_bytes() == staged and not marker.exists()
    run(*add, "--apply")
    item, = json.loads(policy.read_bytes())["locations"]
    assert item["label"] == "My own shelf" and Path(item["path"]) == folder
    assert item["id"] == marker.read_text().strip() and not item["require_separate_device"]
    assert all(p.stat().st_mode & 0o777 == 0o600 for p in (policy, marker))
    registered = policy.read_bytes()
    run(*add, "--apply", status=2)
    run("--hold", "--apply", status=2)
    assert policy.read_bytes() == registered
    with app.serve():
        status = app.home()
        assert status["storage"]["state"] == "paused" and status["destination"]["choices"] == 1
        app.request("/api/storage", "POST", dict(id=item["id"], revision=status["destination"]["revision"]), 204)
        assert app.home()["destination"]["label"] == "My own shelf"
        assert app.home()["storage"]["state"] == "ready"
        assert str(folder).encode() not in app.request("/api/home")
    assert not (app.root / "media").exists() and not (app.root / ".storage.json.pending").exists()


def pending_elsewhere(app):
    with app.serve(), peer() as (listener, url), ThreadPoolExecutor(1) as pool:
        app.request("/api/quota", "POST", {"gib": 1}, 204)
        camera = app.camera("Loading bay", "other", url, "direct")
        app.start(camera, 15)
        with contextlib.closing(sqlite3.connect(app.root / "library.sqlite")) as db:
            db.execute("INSERT INTO pending(name,location,bytes) VALUES(?,?,?)", ("a" * 32, "absent", 1024**3))
            db.commit()
        send = pool.submit(rtsp_fixture.serve, listener, url, gray_frames()[:8])
        send.result(timeout=6)
        job = app.until(camera, lambda row: row["phase"] == "error")
        assert job["saved"] == 0 and job["error"] == "capacity", ("pending space was reused", job["saved"], job["error"])
        space = app.home()["storage"]
        assert space["pending"] == 1024**3 and space["count"] == 0
        assert not list((app.root / "media").iterdir())


def storage_fault(app):
    media = app.root / "media"
    data = generate(app.root / "door.mp4", "h264", count=26).read_bytes()
    with app.serve():
        item = app.first("vivint", "Porch", data)
        size = app.home()["storage"]["bytes"]
        unrelated = media / "owner.txt"
        unrelated.write_text("offline")
        before = sorted(media.iterdir())
        assert len(before) == 3
        media.chmod(0o500)
        try:
            app.request(f"/api/cameras/{item['camera']}/clips/{item['id']}", "DELETE", expected=507)
            storage = app.home()["storage"]
            assert storage["bytes"] == size and sorted(media.iterdir()) == before, storage
            assert storage["count"] == 1
            assert app.request(f"/api/media/{item['id']}")[:8].endswith(b"ftyp")
        finally:
            media.chmod(0o700)
        app.request(f"/api/cameras/{item['camera']}/clips/{item['id']}", "DELETE", expected=204)
        assert list(media.iterdir()) == [unrelated]
    file = "a" * 32
    orphan = media / f"{file}.mp4"
    orphan.write_bytes(b"incomplete")
    saved = media / ("b" * 32 + ".mp4")
    saved.write_bytes(b"untracked")
    with sqlite3.connect(app.root / "library.sqlite") as db:
        db.execute("INSERT INTO pending(name,bytes) VALUES(?,?)", (file, 24))
    media.chmod(0o500)
    try:
        with app.serve():
            s = app.home()["storage"]
            assert s["pending"] == s["bytes"] == 24 and s["count"] == 0
            assert orphan.read_bytes() == b"incomplete"
    finally:
        media.chmod(0o700)
    with app.serve():
        assert app.home()["storage"]["pending"] == 0
        assert not orphan.exists()
        assert saved.read_bytes() == b"untracked"
        assert unrelated.read_text() == "offline"
        assert app.home()["storage"]["bytes"] == 0


def integrity(app):
    with app.serve():
        src = generate(app.root / "file.mp4", "h264")
        clip = app.first("eufy", "Door", src.read_bytes())["id"]
        app.check(clip)
        for ext in ["jpg", "mp4"]:
            path, = (app.root / "media").glob("*." + ext)
            original = path.read_bytes()
            data = bytearray(original)
            data[len(data) // 2] ^= 32
            path.write_bytes(data)
            app.check(clip, 409)
            if ext == "jpg":
                app.request(f"/api/poster/{clip}", expected=409)
            path.write_bytes(original)
            app.check(clip)
        with contextlib.closing(sqlite3.connect(app.root / "library.sqlite")) as db:
            for column in ["width", "height", "duration", "frames", "depth", "preview", "bytes"]:
                with db:
                    db.execute(f"UPDATE clips SET {column}={column}+1")
                app.check(clip, 409)
                with db:
                    db.execute(f"UPDATE clips SET {column}={column}-1")
                app.check(clip)


def private_account_setup(app):
    with app.serve():
        for brand in ["ring", "vivint", "eufy"]:
            refused = {"error": brand + "_owner"}
            assert app.home()[brand] is None
            for command in ["connect", "cameras", "disconnect"]:
                result = app.request("/api/" + brand, "POST", {"action": command, "revision": "test"}, 403)
                assert json.loads(result) == refused
            config = {"brand": brand, "method": brand + "Live", "source": f"test/{brand}:unknown"}
            # A eufy account only lists cameras, so it offers no video to refuse.
            status, answer = (422, {"error": "link"}) if brand == "eufy" else (403, refused)
            result = app.request("/api/setup/preview", "POST", config, status)
            assert json.loads(result) == answer
            app.request("/api/cameras", "POST", {**config, "name": "Fixture"}, status)
            app.request("/api/cameras", "POST", {**config, "name": "Fixture", "brand": "other"}, 422)
            assert app.home()["cameras"] == []
            assert not (app.root / (brand + "-access.v1.json")).exists()


def onboarding(app):
    calls = []

    class Bridge(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            calls.append((self.path, self.headers["Host"]))
            self.send_response(200)
            self.end_headers()
            streams = {
                "Entry": {"producers": [{"url": "unpublished"}]},
                "Cửa trước": {"producers": []},
                "../skip": {"producers": []},
                "camera?source": {"producers": []},
                "other": 1,
            }
            self.wfile.write(json.dumps(streams).encode())

    with app.serve(), ThreadPoolExecutor(1) as pool:
        req = app.request
        for page in ["home", "eufy.station", "vivint.files", "nest.homeWeb", "ring.mqtt", "nest.scrypted", "ring.scrypted"]:
            assert b"<svg" in req("/api/phone/" + page)
        req("/api/phone/other.invalid", expected=422)
        req("/api/phone/nest.mqtt", expected=422)
        req("/api/phone/vivint.scrypted", expected=422)
        with HTTPServer(("127.0.0.1", 1984), Bridge) as server:
            ready = pool.submit(server.handle_request)
            names = req("/api/setup/streams", "POST", {"address": "127.0.0.1"})
            ready.result(timeout=5)
            assert calls == [("/api/streams", "127.0.0.1:1984")]
            assert json.loads(names) == {"streams": ["Cửa trước", "Entry"]}
        for address in ["host", "127.0.0.1:5000", "0.0.0.0", "100.100.100.100"]:
            req("/api/setup/streams", "POST", {"address": address}, 422)
        source = app.root / "preview.h264"
        frames = app.frames(source)
        if app.reference:
            reference = ff("-i", source, "-frames:v", "10", "-threads", "1", "-f", "rawvideo", "-")
        else:
            payload = b"".join(len(nal).to_bytes(4, "big") + nal for frame in frames[:10]
                               for nal in frame if nal[0] & 31 in (1, 5))
        for brand in ["eufy", "vivint", "ring", "nest"]:
            with peer() as (server, url):
                method = "direct" if brand in ["eufy", "vivint"] else "bridge"
                if method == "bridge":
                    app.camera("No direct feed", brand, url, "direct", expected=422)
                if brand == "ring":
                    app.camera("Past event", brand, url + "_event?view=main", method, expected=422)
                images = []
                for sample in [False, True]:
                    sent = pool.submit(rtsp_fixture.serve, server, url, frames[:12], wait_teardown=True)
                    body = dict(brand=brand, method=method, source=url, sample=sample)
                    images.append(req("/api/setup/preview", "POST", body))
                    sent.result(timeout=6)
                still, parts = images
                assert still[:2] == b"\xff\xd8" and still[-2:] == b"\xff\xd9"
                poster, sample = preview_parts(parts)
                assert poster.get_payload(decode=True) == still
                assert sample.get_content_type() == "video/mp4"
                video = sample.get_payload(decode=True)
                if app.reference:
                    path = app.root / "sample.mp4"
                    path.write_bytes(video)
                    assert reference == ff("-i", path, "-threads", "1", "-f", "rawvideo", "-")
                else:
                    assert payload in video
                assert not app.home()["cameras"] and not list((app.root / "media").iterdir())
        if not app.reference:
            clip = app.first("other", "Synthetic", video)
            assert (clip["width"], clip["height"], clip["frames"], clip["duration"]) == (16, 16, 10, 90000)
            assert (clip["codec"], clip["depth"]) == ("h264", 8)
            app.check(clip["id"])
            assert payload in app.request(f"/api/media/{clip['id']}")


def watch(app):
    frames = app.frames(app.root / "fixture.h264")
    with app.serve(), peer() as (listener, url), ThreadPoolExecutor(1) as pool:
        camera = app.camera("Live", "vivint", url, "direct")
        app.camera("Same stream", "eufy", url, "direct", expected=409)
        app.start(camera, 0, watch=True, expected=422)
        sent = pool.submit(rtsp_fixture.serve, listener, url, frames[:40], wait_teardown=True)
        session = app.start(camera, 30, watch=True)["session"]
        state = app.until(camera, lambda job: job["groups"] == 2)
        assert state["watch"] and state["phase"] == "viewing" and state["duration"] == 270000
        path = f"/api/cameras/{camera}"
        assert b"ftyp" in app.request(path + "/live/0")[:20]
        assert app.request(path + "/image").startswith(b"\xff\xd8")
        app.stop(camera, session + 1, 409)
        app.stop(camera, session)
        sent.result(timeout=6)
        done = app.until(camera, lambda job: job["phase"] == "finished")
        assert done["saved"] == 0 and app.home()["storage"]["count"] == 0
        assert not list((app.root / "media").iterdir())
        app.request(path + "/live/0", expected=204)
        app.request(path + "/image", expected=204)


def parallel(app):
    frames = app.frames(app.root / "joint.h264")
    with app.serve(), contextlib.ExitStack() as stack, ThreadPoolExecutor(4) as pool:
        sessions = []
        _, spare = stack.enter_context(peer())
        extra = app.camera("Other", "other", spare, "direct")
        app.camera("No", "ring", spare, "bridge", "continuous", 422)
        for brand in ["eufy", "vivint", "ring", "nest"]:
            mode = "events" if brand == "eufy" else ""
            method = "direct" if brand in ["vivint", "eufy"] else "bridge"
            listener, url = stack.enter_context(peer())
            camera = app.camera(brand, brand, url, method, mode)
            if brand != "vivint":
                app.start(camera, 0, expected=422)
            sent = pool.submit(rtsp_fixture.serve, listener, url, frames[:40],
                               wait_teardown=True, fps=12, shift=75)
            session = app.start(camera, 120)["session"]
            sessions.append((camera, sent, session, brand))
        app.start(extra, 30, expected=409)
        for camera, _, _, _ in sessions:
            state = app.until(camera, lambda job: job["groups"] == 2)
            assert state["duration"] == 225075 and state["phase"] == "recording"
            assert state["last_group_ms"] >= state["began"] > 0
        for camera, sent, session, brand in sessions:
            app.stop(camera, session)
            sent.result(timeout=5)
            state = app.until(camera, lambda job: job["phase"] == "finished")
            assert state["duration"] == 300075 and state["saved"] == 1
            assert bool(state["retry_after"]) == (brand in ["eufy", "ring"])
            clip = next(c["latest"] for c in app.home()["cameras"] if c["id"] == camera)
            assert clip["frames"] == 40 and clip["duration"] == 300075
            app.check(clip["id"])


def short_test(app):
    frames = app.frames(app.root / "brief.h264")
    assert [i for i, f in enumerate(frames[:8]) if any(n[0] & 31 == 5 for n in f)] == [0]
    with peer() as (listener, url), ThreadPoolExecutor(1) as pool, app.serve():
        sent = pool.submit(rtsp_fixture.serve, listener, url, frames[:8])
        config = dict(brand="eufy", method="direct", source=url)
        still = app.request("/api/setup/preview", "POST", config)
        sent.result(timeout=5)
        assert still[:2] == b"\xff\xd8" and still[-2:] == b"\xff\xd9"
        assert app.home()["cameras"] == [] and not list((app.root / "media").iterdir())
        lost = pool.submit(rtsp_fixture.serve, listener, url, frames[:8], loss=5)
        error = app.request("/api/setup/preview", "POST", config, 422)
        lost.result(timeout=5)
        assert json.loads(error) == {"error": "loss"}
        assert app.home()["cameras"] == []


def interruption(app):
    frames = app.frames(app.root / "retry.h264")
    with peer() as (listener, url), ThreadPoolExecutor(1) as pool:
        with app.serve():
            camera = app.camera("Battery", "eufy", url, "direct", "events")
            sent = pool.submit(rtsp_fixture.serve, listener, url, frames[:8])
            app.start(camera, 15)
            sent.result(timeout=5)
            state = app.until(camera, lambda job: job["phase"] == "error")
            assert state["saved"] == 1 and state["duration"] == 72000 and state["error"] == "stream"
            app.check(state["last"])
        with app.serve():
            data = dict(name="Wired", method="direct", source=url, mode="continuous")
            app.request(f"/api/cameras/{camera}", "PATCH", data, 204)
            sent = pool.submit(rtsp_fixture.serve, listener, url, frames[:12])
            session = app.start(camera, 0)["session"]
            sent.result(timeout=5)
            failed = app.until(camera, lambda job: job["phase"] == "retrying")
            assert failed["interruptions"] == 1 and failed["saved"] == 1
            retry = pool.submit(rtsp_fixture.serve, listener, url, frames[:40], wait_teardown=True)
            active = app.until(camera, lambda job: job["groups"] == failed["groups"] + 2)
            assert active["session"] == session and active["interruptions"] == 1
        retry.result(timeout=8)
        restart = pool.submit(rtsp_fixture.serve, listener, url, frames[:40], wait_teardown=True)
        with app.serve():
            active = app.until(camera, lambda job: job["groups"] == 2)
            assert active["session"] != session
            app.stop(camera, active["session"])
            restart.result(timeout=8)
            state = app.until(camera, lambda job: job["phase"] == "finished")
            assert state["saved"] == 1 and not state["retry_after"]
            assert app.home()["storage"]["count"] == 4
        with app.serve():
            assert app.home()["jobs"] == {}


def live_profiles(app):
    with app.serve(), ThreadPoolExecutor(1) as pool:
        for codec, depth in [("h264", 8), ("hevc", 8), ("hevc", 10)]:
            for bframes in [0, 3]:
                src = generate(app.root / "live.mp4", codec, depth=depth, bframes=bframes,
                               size="640x360", headers=True)
                packets, pts = rtp(src, codec)
                with peer() as (listener, url):
                    label = f"{codec}-{depth}-{bframes}"
                    camera = app.camera(label, "nest", url, "bridge")
                    sent = pool.submit(rtsp_fixture.serve, listener, url, packets, ticks=pts,
                                       codec="H264" if codec == "h264" else "H265",
                                       wait_teardown=True)
                    session = app.start(camera, 15)["session"]
                    state = app.until(camera, lambda job: job["groups"] == 3)
                    assert state["duration"] == 360000
                    app.stop(camera, session)
                    sent.result(timeout=8)
                    done = app.until(camera, lambda job: job["phase"] == "finished")
                    assert done["duration"] == 366000 and done["saved"] == 1
                    clip = app.home()["cameras"][-1]["latest"]
                    assert clip["codec"] == codec and clip["depth"] == depth
                    app.replay(clip, src, compare_decode_times=False)


def exports(app):
    with app.serve():
        for index, (codec, options) in enumerate(fixture_matrix()):
            source = generate(app.root / "fixture.mp4", codec, **options)
            clip = app.first("ring", f"Case {index}", source.read_bytes())
            app.replay(clip, source)
        for codec in ["h264", "hevc"]:
            source = generate(app.root / "camera.mp4", codec, count=25, size="640x360")
            for angle in [0, 90, 180, 270]:
                movie = app.root / "portrait.mov"
                ff("-y", "-display_rotation", str(angle), "-i", source, "-c", "copy", movie)
                clip = app.first("vivint", f"{codec} {angle}", movie.read_bytes())
                app.replay(clip, movie)
                image = app.root / "photo.jpg"
                image.write_bytes(app.request(f"/api/poster/{clip['id']}"))
                def luma(file):
                    return ff("-i", file, "-vf", "scale=24:16:flags=area,format=gray",
                              "-frames:v", "1", "-f", "rawvideo", "-")
                sample, thumb = luma(movie), luma(image)
                assert len(thumb) == len(sample) == 384
                assert sum(abs(x - y) for x, y in zip(sample, thumb)) < len(sample) * 7


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--extended", action="store_true", help="run the full GitHub-hosted comparison suite")
    args = parser.parse_args()
    cases = [private_socket, install, private_account_setup, onboarding, watch, parallel, short_test, interruption,
             family_views, local_motion, inventory, agent_reports, linked_devices, connector_sharing,
             discovery_policy, recording_locations, storage_recommendations, storage_upgrade, storage_guard, storage_registration, pending_elsewhere,
             drive_rules, drive_setup, drive_startup, drive_shutdown, drive_recordings, drive_wrong_device, drive_format, drive_household,
             malformed_reader]
    if args.extended:
        require_hosted()
        cases.extend([library, storage_fault, integrity, live_profiles, diagnostics,
                      observer_failure, exports])
    for test in cases:
        with tempfile.TemporaryDirectory() as folder:
            test(App(args.binary.resolve(strict=True), Path(folder), reference=args.extended))
            print(test.__name__, "passed", flush=True)
