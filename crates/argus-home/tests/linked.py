import asyncio
import json
import socket
from pathlib import Path
import sys
from types import SimpleNamespace

COMPONENT = Path(__file__).resolve().parents[3] / "deploy/home/homeassistant/custom_components/argus_home"
sys.path.insert(0, str(COMPONENT))
from bridge import Bridge, describe, passive


class Camera:
    def __init__(self):
        self.stopped = asyncio.Event()
        self.sessions = set()
        self.count = 0

    async def async_handle_async_webrtc_offer(self, offer, session, send):
        self.count += 1
        self.sessions.add(session)
        assert "a=recvonly" in offer
        if self.count == 2:
            send(SimpleNamespace(as_dict=lambda: {"type": "error", "message": "unpublished"}))
            return
        for packet in [{"type": "answer", "answer": "fixture", "extra": "unpublished"},
                       {"type": "candidate", "candidate": {"candidate": "test", "sdpMid": "0", "sdpMLineIndex": 0}},
                       {"type": "error", "message": "unpublished"}]:
            send(SimpleNamespace(as_dict=lambda: packet))

    def close_webrtc_session(self, session):
        self.sessions.remove(session)
        self.stopped.set()


def reading(name, platform, state, kind=None, unique_id="fixture-live_view"):
    entry = SimpleNamespace(id="local-" + name, platform=platform, entity_id=name, disabled_by=None, unique_id=unique_id)
    fields = {"friendly_name": "Living room", "device_class": kind, "private": "unpublished"}
    status = SimpleNamespace(state=state, attributes=fields)
    return describe(entry, status, lambda entity: (True, platform == "nest"))


async def exercise(app):
    listed = [reading("camera.lens", "eufy_sdk", "idle"), reading("camera.lounge", "nest", "idle"),
              reading("camera.front", "ring", "unavailable"), reading("alarm_control_panel.hall", "vivint", "armed_away"),
              reading("binary_sensor.door", "vivint", "off", "door"),
              reading("binary_sensor.side", "vivint", "on", "safety"),
              reading("binary_sensor.hall", "vivint", "on", "motion")]
    assert reading("camera.other", "ring", "idle", unique_id="door-last_recording") is None
    assert reading("camera.other", "ring", "idle", unique_id="ambiguous") is None
    assert reading("lock.front", "vivint", "locked") is None
    assert reading("camera.spare", "unapproved", "idle") is None
    assert reading("alarm_control_panel.entry", "ring", "armed_home") is None
    assert reading("binary_sensor.front", "vivint", "on", "tamper") is None
    assert listed[1]["data_channel"] is True and listed[0]["data_channel"] is False
    assert listed[3]["state"] == "available" and not listed[3]["live"]
    assert [d["kind"] for d in listed[4:]] == ["contact", "safety", "motion"]
    assert [d["state"] for d in listed[4:]] == ["off", "on", "on"]
    camera = Camera()
    bridge = Bridge(lambda: [(d, i) for i, d in enumerate(listed)], lambda _: camera)
    folder = app.root / "connections"
    folder.mkdir(mode=0o700)
    api = "/api/connections"
    async def call(*args, **kwargs):
        return await asyncio.to_thread(app.request, *args, **kwargs)
    with app.serve():
        assert not app.home()["linked"]
        await call(api, expected=422)
        endpoint = folder / "home.sock"
        with socket.socket(socket.AF_UNIX) as abandoned:
            abandoned.bind(str(endpoint))
            endpoint.chmod(0o600)
        await bridge.start(folder)
        try:
            identity = endpoint.stat()
            other = Bridge(lambda: [], lambda _: None)
            try:
                await other.start(folder)
            except OSError:
                pass
            else:
                raise AssertionError("a second connector replaced the active one")
            assert endpoint.stat().st_ino == identity.st_ino
            assert app.home()["linked"]
            await call(api, Host="other.invalid", expected=403)
            body = await call(api)
            assert json.loads(body)["devices"] == listed
            for hidden in [b"armed_away", b"unpublished", b"camera.lens", b"alarm_control_panel"]:
                assert hidden not in body
            assert camera.count == 0
            view = api + "/view"
            offer = {"id": listed[1]["id"], "offer": "m=video 9\r\na=recvonly\r\n"}
            await call(view, "POST", {**offer, "action": "control"}, 422)
            await call(view, "POST", {**offer, "offer": "m=video 9\r\na=sendrecv\r\n"}, 422)
            await call(view, "POST", {**offer, "id": listed[3]["id"]}, 422)
            await call(view, "POST", {**offer, "id": listed[2]["id"]}, 422)
            await call(view, "POST", {**offer, "id": "0" * 32}, 422)
            await call(view, "POST", offer, 403, Origin="http://other.invalid")
            assert camera.count == 0
            body = await call(view, "POST", offer)
            responses = [json.loads(line) for line in body.splitlines()]
            assert responses == [{"type": "answer", "answer": "fixture"},
                                 {"type": "candidate", "candidate": {"candidate": "test", "sdpMid": "0", "sdpMLineIndex": 0}},
                                 {"type": "error"}]
            await asyncio.wait_for(camera.stopped.wait(), 3)
            assert camera.count == 1 and not camera.sessions
            camera.stopped.clear()
            assert json.loads(await call(view, "POST", offer)) == {"type": "error"}
            await asyncio.wait_for(camera.stopped.wait(), 3)
            assert camera.count == 2 and not camera.sessions
            report = await call("/api/admin/diagnostics")
            assert b"fixture" not in report and b"unpublished" not in report and offer["id"].encode() not in report
            metrics = json.loads(report)
            assert metrics["stages"]["linked_view"]["failed"] >= 5
            assert metrics["stages"]["linked_answer"]["failed"] == metrics["stages"]["linked_answer"]["n"] == 1
            assert metrics["pipeline"]["linked_free"] == 4
            assert any(row["stage"] == "linked_signal" for row in metrics["incidents"])
            listed.clear()
            assert json.loads(await call(api))["devices"] == []
            await call(view, "POST", offer, 422)
        finally:
            await bridge.close()
        assert not app.home()["linked"]
        endpoint.write_text("preserve")
        try:
            await Bridge(lambda: [], lambda _: None).start(folder)
        except (ValueError, OSError):
            pass
        else:
            raise AssertionError("overwrote an unrelated path")
        assert not app.home()["linked"]
        await call(api, expected=422)
        assert endpoint.read_text() == "preserve"


def linked_devices(app):
    assert passive("m=audio 9\r\na=recvonly\r\nm=video 9\r\na=recvonly\r\n")
    assert not passive("m=audio 9\na=recvonly\na=recvonly\nm=video 9")
    assert not passive("m=video 9\na=recvonly\nm=application 9")
    assert passive("m=video 9\na=recvonly\nm=application 9", data_channel=True)
    assert not passive("m=video 9\na=recvonly\nm=unknown 9")
    asyncio.run(exercise(app))
