from array import array
from contextlib import closing, contextmanager, ExitStack
import json
import os
from pathlib import Path
from runpy import run_path
from unittest import TestCase
import socket
import sqlite3
import subprocess as sp
import sys
import tempfile
from threading import Event, Thread
import time


def inventory_cases(helpers):
    part = {"type": "part", "name": "sdf1", "maj:min": "8:81", "ro": False,
            "mountpoints": [None], "partn": 1, "parttype": "0x83", "size": 500000000000,
            "fstype": "ext4", "uuid": "799ac006-ee9f-4473-a751-c86a8d4795bb"}
    disk = {"type": "disk", "name": "sdf", "maj:min": "8:80", "ro": False, "rota": True,
            "mountpoints": [None], "size": 500100000000, "model": "Home drive", "serial": "not-public",
            "children": [part]}

    def eligible(*blocks, system=(), seq=3):
        return list(helpers["candidates"](blocks, set(system), lambda parent, devices: seq))

    assert not eligible(disk, system=["8:81"])
    assert not eligible(disk, seq=None)
    assert not eligible({**disk, "mountpoints": ["/"]})
    assert not eligible({**disk, "children": [part, {**part, "mountpoints": ["/home"]}]})
    assert not eligible({**disk, "children": [part, {**part, "mountpoints": ["[SWAP]"]}]})
    for stack in ("lvm", "crypt", "mpath", "raid1", "loop", "dm"):
        assert not eligible({**disk, "children": [{**part, "children": [{"type": stack}]}]})
        assert not eligible({**disk, "type": stack})
    for role in ("0xef", "0x82", "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"):
        sibling = {**part, "name": "sdf2", "maj:min": "8:82", "parttype": role,
                   "fstype": "vfat", "uuid": "5ABC-1234"}
        blocked = eligible({**disk, "children": [part, sibling]})
        assert blocked and all("stamp" not in row for row, _ in blocked)
    assert not eligible({**disk, "children": [{**part, "size": 0}]})
    (conflict, _), = eligible({**disk, "fstype": "linux_raid_member"})
    assert conflict["state"] == "reserved" and "stamp" not in conflict
    for change, reason in [({"ro": True}, "read_only"), ({"fstype": ""}, "unprepared"),
                           ({"fstype": "ntfs"}, "unsupported"), ({"parttype": "0xef"}, "reserved"),
                           ({"uuid": None}, "unidentified"), ({"uuid": "00000000-0000-0000-0000-000000000000"}, "unidentified")]:
        (public, _), = eligible({**disk, "children": [{**part, **change}]})
        assert public["state"] == reason and "disk" not in public and "stamp" not in public
    for scheme, code, table_id in (("dos", "0x83", "9a94de58"),
                                   ("gpt", "0fc63daf-8483-4772-8e79-3d69d8477de4",
                                    "9189cafc-a924-493b-9079-c9558a9635dd")):
        layout = dict(pttype=scheme, ptuuid=table_id)
        child = {**part, **layout, "parttype": code}
        (same, _), = eligible({**disk, **layout, "children": [child]})
        assert same["state"] == "available"
        for change in ({"pttype": "nested"}, {"ptuuid": "another"}, {"ptuuid": None}):
            (other, _), = eligible({**disk, **layout, "children": [{**child, **change}]})
            assert other["state"] == "reserved" and "stamp" not in other
    duplicate = {**part, "uuid": part["uuid"].upper()}
    duplicates = eligible(disk, {**disk, "serial": "different", "children": [duplicate]})
    assert len(duplicates) == 2 and all(row["state"] == "duplicate" for row, _ in duplicates)
    (public, _), = eligible(disk)
    assert public["state"] == "available" and public["size"] == 500000000000
    assert all(value not in json.dumps(public) for value in ("sdf", "8:81", "not-public", part["uuid"]))
    (returned, _), = eligible(disk, seq=4)
    assert public["disk"] == returned["disk"] and public["stamp"] != returned["stamp"]
    identifier = "drive_" + "0" * 32
    req = dict(action="connect", id=identifier, disk=public["disk"], stamp=public["stamp"])
    assert helpers["find"](req, eligible(disk))[1]["name"] == "sdf1"
    probe = ("TYPE=ext4\nUSAGE=filesystem\nUUID=" + part["uuid"] + "\n").encode()
    table = b"PART_ENTRY_TYPE=0x83\nPART_ENTRY_NUMBER=1\n"
    helpers["confirm_filesystem"](part, probe + table)
    helpers["confirm_filesystem"]({**part, "type": "disk"}, probe)
    for stale in (probe, probe + table + b"PTTYPE=gpt\n", probe + table + b"TYPE=xfs\n",
                  probe + table.replace(b"0x83", b"0xef"), probe + table.replace(b"=1", b"=2"),
                  probe.replace(b"filesystem", b"raid") + table, probe.replace(b"799a", b"699a") + table):
        with TestCase().assertRaises(ValueError):
            helpers["confirm_filesystem"](part, stale)
    for bad in ({**req, "path": "/tmp"}, {**req, "id": "../"}, {**req, "action": "format"},
                {**req, "stamp": returned["stamp"]}):
        with TestCase().assertRaises(ValueError):
            helpers["find"](bad, eligible(disk))


def new_disk_cases(helpers):
    raw = dict(type="disk", name="sde", model="Empty archive", size=2_000_000_000_000,
               serial="test-hardware", mountpoints=[None], ro=False, rota=True, **{"maj:min": "8:64"})
    def rows(*devices, fs="ext4", seq=7, protected=()):
        return list(helpers["candidates"](devices, set(protected), lambda *_: seq, fs))

    def denied(*devices, **opts):
        assert not any(r.get("state") == "new" or "prepare_as" in r for r, _ in rows(*devices, **opts))

    denied(raw, fs=None)
    denied(raw, protected=["8:64"])
    denied(raw, seq=None)
    for change in ({"ro": True}, {"size": 0}, {"size": 1024}, {"type": "loop"},
                   {"type": "raid1"}, {"serial": None}, {"serial": "0000"}, {"mountpoints": ["/"]},
                   {"wwn": "0x0000000000000000", "serial": ""}, {"serial": "UNKNOWN"}, {"serial": "N/A"},
                   {"pttype": "gpt"}, {"ptuuid": "old"}, {"partuuid": "old"}, {"partn": 1},
                   {"parttype": "0x83"}, {"fstype": "ntfs"}, {"uuid": "old"}, {"label": "home"},
                   {"fstype": "linux_raid_member"}, {"fstype": "ext4"}, {"fstype": "swap"}):
        denied({**raw, **change})
    denied(raw, {**raw, "name": "sdf", "maj:min": "8:80"})
    denied(raw, {**raw, "name": "sdf", "maj:min": "8:80", "serial": raw["serial"].upper()})
    denied({**raw, "children": [dict(type="part", ro=False, size=raw["size"], parttype="0x83",
                                    mountpoints=[None], **{"maj:min": "8:65"})]})
    for fs in ("ext4", "xfs"):
        (item, _), = rows(raw, fs=fs)
        assert item["state"] == "new" and item["prepare_as"] == fs and item["ending"] == "ware"
        assert all(value not in json.dumps(item) for value in ("test-hardware", "8:64", "sde"))
        check = dict(action="check", disk=item["disk"], stamp=item["stamp"], filesystem=fs)
        consent = {**check, "action": "format", "confirmed": True}
        for bad in ({**consent, "confirmed": False}, {**consent, "confirmed": 1},
                    {**consent, "action": "erase"}, {**consent, "path": "/dev/sde"},
                    {**check, "confirmed": True}, {**consent, "filesystem": "unsupported"},
                    {**consent, "stamp": "c" * 64}, {**consent, "disk": "e" * 64}):
            with TestCase().assertRaises(ValueError):
                helpers["new_target"](bad, rows(raw, fs=fs))
        with TestCase().assertRaises(ValueError):
            helpers["new_target"](consent, rows(raw, fs=fs, seq=8))
        with TestCase().assertRaises(ValueError):
            helpers["new_target"](consent, rows({**raw, "model": "Changed label"}, fs=fs))
        format_boundary(helpers, raw, fs, check, consent, rows)


def format_boundary(helpers, block, fs, check, consent, rows):
    from types import SimpleNamespace
    from unittest.mock import patch

    size = block["size"]
    runs = []
    reads = []
    faults = set()
    observations = []

    def scan():
        observations.append(1)
        return rows(block, fs=fs, seq=9 if "replacement" in faults and len(observations) > 1 else 7)

    def read(fd, amount, offset):
        assert fd == 54
        reads.append((amount, offset))
        if "short" in faults:
            return bytes(amount - 1)
        if "data" in faults and len(reads) == 17:
            return bytes(amount - 1) + b"X"
        return bytes(amount)

    def probe(argv, **options):
        assert argv == ["/usr/sbin/blkid", "--probe", "--output", "export", "/proc/self/fd/54"]
        assert options["pass_fds"] == (54,)
        return SimpleNamespace(returncode=8 if "ambiguous" in faults else 0 if "known" in faults else 2,
                               stdout=b"", stderr=b"error" if "error" in faults else b"")

    def command(argv, fds, **opts):
        assert fds == (54,) and argv[-1] == "/proc/self/fd/54"
        if argv[0] == "/usr/sbin/wipefs":
            assert "--no-act" in argv and "--all" not in argv
            return b'{"signatures":[{"type":"crypto_LUKS"}]}' if "hidden" in faults else b'{"signatures":[]}'
        if argv[0] == "/usr/sbin/blkid":
            assert runs and "--probe" in argv
            actual = "ext3" if "wrongformat" in faults else fs
            return f"TYPE={actual}\nUUID=5ec6f873-18b0-402d-9900-b194ce98606f\nUSAGE=filesystem\n".encode()
        assert argv[0] == "/usr/sbin/mkfs." + fs
        assert "-f" not in argv and "-F" not in argv and "--force" not in argv
        assert "-K" in argv if fs == "xfs" else "nodiscard" in argv
        runs.append(argv)
        if "failed" in faults:
            raise OSError

    def exclusive(path, flags):
        assert path == "/proc/self/fd/54" and flags & os.O_EXCL
        if "held" in faults:
            raise OSError
        return 55

    fake_os = SimpleNamespace(open=exclusive, O_RDONLY=os.O_RDONLY, O_EXCL=os.O_EXCL, O_NONBLOCK=1,
                              SEEK_END=os.SEEK_END, lseek=lambda *_: size, pread=read, close=lambda fd: None)
    commands = SimpleNamespace(run=probe, DEVNULL=sp.DEVNULL, SubprocessError=sp.SubprocessError)
    operation = helpers["prepare_new"]
    with patch.dict(operation.__globals__, scan=scan, device_node=lambda *_: (54, 20), os=fake_os,
                    subprocess=commands, command=command):
        for failure in ("known", "hidden", "error", "ambiguous", "short", "data", "replacement", "held"):
            faults.clear()
            faults.add(failure)
            for request in (check, consent):
                reads.clear()
                observations.clear()
                if failure in ("replacement", "held"):
                    with TestCase().assertRaises((OSError, ValueError)):
                        operation(None, request)
                else:
                    assert operation(None, request) == b"!"
                assert not runs
        faults.clear()
        reads.clear()
        assert operation(None, check) == b"+" and not runs
        assert len(reads) == 34 and sum(n for n, _ in reads) == 2_228_224
        assert reads[0] == (1 << 20, 0) and sum(reads[-1]) == size
        assert operation(None, consent) == b"+" and len(runs) == 1 and len(reads) == 68
        for reason in ("failed", "wrongformat"):
            faults.add(reason)
            runs.clear()
            assert operation(None, consent) == b"?" and len(runs) == 1
            faults.clear()


def device_exclusion(helpers, dest):
    from types import SimpleNamespace
    from unittest.mock import patch

    disk = dest / "synthetic"
    disk.write_bytes(b"preserve")
    real_open = os.open
    def redirect(path, flags):
        assert path == "/dev/synthetic" and flags & os.O_NOFOLLOW
        return real_open(disk, flags)

    node = SimpleNamespace(st_mode=0o060000, st_rdev=os.makedev(8, 32))
    open_device = helpers["device_node"]
    item = {"name": "synthetic", "maj:min": "8:32"}
    with patch.object(os, "open", redirect), patch.object(os, "fstat", return_value=node):
        with ExitStack() as held:
            fd, device = open_device(held, item)
            assert device == node.st_rdev and os.read(fd, 8) == b"preserve"
            with ExitStack() as second, TestCase().assertRaises(BlockingIOError):
                open_device(second, item)
        with ExitStack() as again:
            fd, _ = open_device(again, item)
            assert os.read(fd, 8) == b"preserve"
    assert disk.read_bytes() == b"preserve"


def drive_rules(app):
    helpers = run_path(str(Path(__file__).resolve().parents[3] / "deploy/home/argus-drives"))
    inventory_cases(helpers)
    new_disk_cases(helpers)
    device_exclusion(helpers, app.root)
    identifier = "drive_" + "0" * 32
    dest = app.root / "volume"
    dest.mkdir(mode=0o700)
    witness = dest / "Existing.txt"
    witness.write_text("unchanged")
    target = dest / "Argus Recordings"

    def folder(create, key=identifier):
        with ExitStack() as stack:
            fd = helpers["directory"](stack, None, dest)
            directory = helpers["recording_folder"](stack, fd, os.getuid(), key, create)
            assert os.fstat(directory).st_ino == target.stat().st_ino

    with TestCase().assertRaises(FileNotFoundError):
        folder(False)
    target.mkdir(mode=0o700)
    (target / "other").write_bytes(b"private")
    with TestCase().assertRaises(FileNotFoundError):
        folder(True)
    assert (target / "other").read_bytes() == b"private"
    target.rename(dest / "previous")
    target.symlink_to(dest / "previous")
    with TestCase().assertRaises(OSError):
        folder(True)
    target.unlink()
    folder(True)
    folder(False)
    folder(True)
    marker = target / ".argus-volume"
    assert marker.read_text() == identifier + "\n"
    assert marker.stat().st_mode & 0o777 == 0o600 and target.stat().st_mode & 0o777 == 0o700
    with TestCase().assertRaises(ValueError):
        folder(True, "drive_" + "1" * 32)
    assert marker.read_text() == identifier + "\n"
    assert witness.read_text() == "unchanged"
    assert (dest / "previous" / "other").read_bytes() == b"private"


@contextmanager
def disk_service(path, volume, gates=None, replies=None):
    disk = dict(disk="a" * 64, stamp="b" * 64, kind="hdd", model="Archive & Home", size=2000398934016,
                filesystem="ext4", partition=1, state="available")
    observations = []
    others = []
    errors = []
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(path))
        os.chmod(path, 0o600)
        listener.listen()

        def respond():
            try:
                while True:
                    conn, _ = listener.accept()
                    with conn:
                        conn.settimeout(5)
                        data = conn.makefile("rb").read(2049)
                        if not data:
                            return
                        req = json.loads(data)
                        observations.append(req)
                        if req == {"action": "list"}:
                            conn.sendall(json.dumps([disk, *others]).encode())
                            continue
                        if replies and req["action"] in replies:
                            expected = dict(action=req["action"], disk=disk["disk"], stamp=disk["stamp"])
                            if req["action"] == "connect":
                                assert req["id"].startswith("drive_") and len(req["id"]) == 38
                                expected["id"] = req["id"]
                            else:
                                expected["filesystem"] = disk["prepare_as"]
                            if req["action"] == "format":
                                expected["confirmed"] = True
                            assert req == expected
                            if gates and req["action"] in gates:
                                entered, release = gates[req["action"]]
                                entered.set()
                                assert release.wait(13), "storage operation never released"
                            conn.sendall(replies[req["action"]])
                            continue
                        assert req["action"] in ("connect", "reopen")
                        if gates and req["action"] == "reopen":
                            entered, release = gates[req["disk"]]
                            entered.set()
                            assert release.wait(13), "app did not serve requests during drive restore"
                            if req["disk"] != disk["disk"]:
                                conn.sendall(b"-")
                                continue
                        assert req["disk"] == disk["disk"]
                        folder = volume / "Argus Recordings"
                        if req["action"] == "connect":
                            assert req["stamp"] == disk["stamp"]
                            if not folder.exists():
                                folder.mkdir(mode=0o700)
                                marker = folder / ".argus-volume"
                                marker.touch(mode=0o600)
                                marker.write_text(req["id"] + "\n")
                        if not folder.is_dir():
                            conn.sendall(b"-")
                            continue
                        fd = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
                        try:
                            conn.sendmsg([b"+"], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array("i", [fd]))])
                        finally:
                            os.close(fd)
            except Exception as error:
                errors.append(error)

        thread = Thread(target=respond, daemon=True)
        thread.start()
        try:
            yield disk, observations, others
        finally:
            if thread.is_alive():
                with socket.socket(socket.AF_UNIX) as stop:
                    stop.connect(str(path))
            thread.join(6)
            assert not thread.is_alive()
            if errors:
                raise errors[0]


def drive_startup(app):
    policy = app.root / "storage.json"
    tool = Path(__file__).resolve().parents[3] / "scripts/argus-storage"
    sp.run([sys.executable, "-I", "-B", tool, "--data", app.root, "--hold", "--drive-setup", "--apply"],
           check=True, timeout=8, capture_output=True)
    assert json.loads(policy.read_bytes()) == {"locations": [], "drive_setup": "owner"}
    with app.serve():
        assert app.home()["storage"]["state"] == "paused"
    first = "drive_" + "1" * 32
    second = "drive_" + "2" * 32
    with closing(sqlite3.connect(app.root / "library.sqlite")) as db, db:
        db.executemany("INSERT INTO recording_drives(id, disk, label) VALUES(?, ?, ?)",
                       [(second, "d" * 64, "Unavailable"), (first, "a" * 64, "Current")])
        db.execute("UPDATE recording_choice SET location=? WHERE id=1", (first,))
    gates = {key * 64: (Event(), Event()) for key in ("a", "d")}
    active, archive = gates.values()
    with tempfile.TemporaryDirectory(dir="/dev/shm") as dest:
        volume = Path(dest)
        folder = volume / "Argus Recordings"
        folder.mkdir(mode=0o700)
        marker = folder / ".argus-volume"
        marker.touch(mode=0o600)
        marker.write_text(first + "\n")
        with disk_service(app.root / "drive-setup.sock", volume, gates) as (_, calls, _):
            with app.serve():
                try:
                    assert active[0].wait(5) and not archive[0].is_set()
                    pending = app.home()
                    assert pending["destination"]["connecting"]
                    assert pending["storage"]["state"] == "offline" and pending["storage"]["available"] == 0
                    started = json.loads(app.request("/api/admin/diagnostics"))["started_ms"]

                    def saved_state(state):
                        deadline = time.monotonic() + 3
                        while time.monotonic() < deadline:
                            for path in (app.root / "diagnostics").glob("*.json"):
                                report = json.loads(path.read_bytes())
                                # Storage is null while another request holds the catalog.
                                storage = report["pipeline"]["storage"]
                                if report["started_ms"] == started and storage and storage["state"] == state:
                                    return
                            time.sleep(0.02)
                        raise AssertionError(f"agent report did not reach {state} during restore")

                    saved_state("offline")
                    assert not (app.root / "media").exists()
                    active[1].set()
                    assert archive[0].wait(5)
                    status = app.home()
                    assert status["destination"]["label"] == "Current" and not status["destination"]["connecting"]
                    assert status["storage"]["state"] == "ready"
                    saved_state("ready")
                    options = json.loads(app.request("/api/storage"))
                    assert [(d["label"], d["state"]) for d in options["locations"]] == [
                        ("Unavailable", "offline"), ("Current", "ready")]
                    archive[1].set()
                    deadline = time.monotonic() + 5
                    while True:
                        stage = json.loads(app.request("/api/admin/diagnostics"))["stages"]["drive_reopen"]
                        if not stage["active"]:
                            assert stage["ok"] == stage["failed"] == 1, stage
                            break
                        assert time.monotonic() < deadline, "background restore did not finish"
                finally:
                    active[1].set()
                    archive[1].set()
        assert [(c["action"], c["id"]) for c in calls] == [("reopen", first), ("reopen", second)]


def wait_for_storage(app, calls, start, expected):
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        state = app.home()
        if len(calls) > start and not state["destination"]["connecting"]:
            assert calls[start]["action"] == "reopen"
            assert state["storage"]["state"] == expected
            return
    raise AssertionError("the recorder did not finish checking the registered drive")


def drive_format(app):
    policy = app.root / "storage.json"
    policy.touch(mode=0o600)
    policy.write_text('{"locations":[],"drive_setup":"household"}')
    api = "/api/storage/drives"
    inspect = api + "/check"
    format_path = api + "/format"
    replies = {"check": b"+", "format": b"+"}
    with disk_service(app.root / "drive-setup.sock", app.root, replies=replies) as (disk, calls, _):
        disk.update(state="new", filesystem="", partition=0, prepare_as="ext4")
        with app.serve():
            state = app.home()
            before = state["destination"]
            assert state["drive_setup"] == "owner" and state["storage"]["state"] == "paused"
            assert json.loads(app.request(api))["drives"] == [disk]
            target = dict(disk=disk["disk"], stamp=disk["stamp"], filesystem="ext4", revision=before["revision"])

            def review():
                result = json.loads(app.request(inspect, "POST", target))
                assert list(result) == ["review"]
                return dict(target=target.copy(), review=result["review"], confirmed=True)

            def formats():
                return sum(c["action"] == "format" for c in calls)

            app.request(inspect, "POST", target, 403, Origin="http://other.invalid")
            app.request(inspect, "POST", {**target, "path": "/dev/sde"}, 422)
            app.request(format_path, "POST", dict(target=target, review="", confirmed=True), 409)
            assert [c["action"] for c in calls] == ["list"]
            app.request(api, "POST", dict(disk=disk["disk"], stamp=disk["stamp"],
                                         label="New", revision=target["revision"]), 409)
            replies["check"] = b"!"
            tested = app.request(inspect, "POST", target, 409)
            assert json.loads(tested)["error"] == "drive_not_empty"
            replies["check"] = b"+"
            initial = review()
            app.request(format_path, "POST", {**initial, "confirmed": False}, 422)
            app.request(format_path, "POST", {**initial, "target": {**target, "filesystem": "xfs"}}, 409)
            app.request(format_path, "POST", initial, 403, Origin="http://other.invalid")
            disk["stamp"] = "e" * 64
            app.request(format_path, "POST", initial, 409)
            disk["stamp"] = target["stamp"]
            app.request(format_path, "POST", initial, 409)
            assert not formats()
            stale = review()
            app.request("/api/quota", "POST", {"gib": 12}, 204)
            app.request(format_path, "POST", stale, 409)
            target["revision"] = app.home()["destination"]["revision"]
            assert not formats()
            replies["format"] = b"!"
            detected = app.request(format_path, "POST", review(), 409)
            assert json.loads(detected)["error"] == "drive_not_empty"
            replies["format"] = b"?"
            interrupted = review()
            status = app.request(format_path, "POST", interrupted, 503)
            assert json.loads(status)["error"] == "drive_format_unknown"
            app.request(format_path, "POST", interrupted, 409)
            assert formats() == 2
            replies["format"] = b"+"
            earlier, latest = review(), review()
            app.request(format_path, "POST", earlier, 409)
            app.request(format_path, "POST", latest, 204)
            app.request(format_path, "POST", latest, 409)
            assert formats() == 3 and not any(c["action"] == "connect" for c in calls)
            assert app.home()["storage"]["state"] == "paused"
            assert not json.loads(app.request("/api/storage"))["locations"]
            assert not (app.root / "media").exists()
            diagnostics = app.request("/api/admin/diagnostics")
            assert latest["review"].encode() not in diagnostics
            assert disk["disk"].encode() not in diagnostics and disk["stamp"].encode() not in diagnostics


def drive_household(app):
    from concurrent.futures import ThreadPoolExecutor
    from http.client import HTTPConnection

    policy = app.root / "storage.json"
    policy.touch(mode=0o600)
    policy.write_text('{"locations":[],"drive_setup":"household"}')
    api = "/api/storage/drives"
    path = api + "/format"
    entered, release = Event(), Event()
    replies = {"check": b"+", "format": b"+"}
    with disk_service(app.root / "drive-setup.sock", app.root, {"format": (entered, release)}, replies) as (disk, calls, _):
        disk.update(state="new", filesystem="", partition=0, prepare_as="ext4")
        with app.serve(), ThreadPoolExecutor(4) as pool:
            before = app.home()
            version = before["destination"]["revision"]
            target = dict(disk=disk["disk"], stamp=disk["stamp"], filesystem="ext4", revision=version)
            approval = json.loads(app.request(api + "/check", "POST", target))
            request = dict(target=target, confirmed=True, **approval)
            quota = dict(gib=160, reserve_gib=2, revision=version)
            location = dict(id=None, revision=version)
            connect = dict(disk=disk["disk"], stamp=disk["stamp"], label="Archive", revision=version)
            with closing(HTTPConnection("127.0.0.1", app.port, timeout=5)) as first:
                first.request("POST", path, json.dumps(request), {
                    "Origin": "http://" + app.authority, "Content-Type": "application/json", "X-Argus": "1"
                })
                assert entered.wait(5), "the approved request did not reach the helper"
            try:
                busy = app.home()
                assert busy["destination"] == before["destination"]
                assert busy["storage"]["state"] == "paused"
                peers = [(path, request), (api + "/check", target), (api, connect),
                         ("/api/storage", location), ("/api/quota", quota)]
                requests = [pool.submit(app.request, url, "POST", body, 409) for url, body in peers]
                for response in requests:
                    assert json.loads(response.result(timeout=5))["error"] == "busy"
                assert busy["storage_task"] == "formatting"
                assert app.home()["storage"]["limit"] == before["storage"]["limit"]
                assert json.loads(app.request(api, expected=409))["error"] == "busy"
                assert [c["action"] for c in calls] == ["list", "check", "list", "format"]
            finally:
                release.set()
            deadline = time.monotonic() + 5
            while app.home()["storage_task"] is not None:
                assert time.monotonic() < deadline, "storage stayed locked after the requester disconnected"
            assert json.loads(app.request(path, "POST", request, 409))["error"] == "drive_review"
            assert [c["action"] for c in calls].count("format") == 1
            def change(limit):
                with closing(HTTPConnection("127.0.0.1", app.port, timeout=5)) as client:
                    client.request("POST", "/api/quota", json.dumps({**quota, "gib": limit}), {
                        "Origin": "http://" + app.authority, "Content-Type": "application/json", "X-Argus": "1"
                    })
                    resp = client.getresponse()
                    data = resp.read()
                    if resp.status == 409:
                        assert json.loads(data)["error"] in ("busy", "drive_changed")
                        return None
                    assert resp.status == 204
                    return limit
            winners = [value for value in pool.map(change, (32, 48, 64, 80)) if value is not None]
            assert len(winners) == 1
            after = app.home()
            assert after["storage"]["limit"] == winners[0] * 2**30
            assert after["destination"]["revision"] == version + 1
            assert after["storage"]["state"] == "paused" and after["storage_task"] is None
            assert json.loads(app.request("/api/quota", "POST", quota, 409))["error"] == "drive_changed"


def drive_shutdown(app):
    policy = app.root / "storage.json"
    policy.touch(mode=0o600)
    policy.write_text('{"locations":[],"drive_setup":"owner"}')
    with app.serve():
        assert app.home()["storage"]["state"] == "paused"
    current = "drive_" + "3" * 32
    with closing(sqlite3.connect(app.root / "library.sqlite")) as db, db:
        db.execute("INSERT INTO recording_drives(id,disk,label) VALUES(?,?,?)", (current, "c" * 64, "Active"))
        db.execute("UPDATE recording_choice SET location=? WHERE id=1", (current,))
    path = app.root / "drive-setup.sock"
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(path))
        os.chmod(path, 0o600)
        listener.listen()
        listener.settimeout(10)
        with sp.Popen([app.binary, app.root], stdout=sp.PIPE, stderr=sp.PIPE) as service:
            try:
                conn, _ = listener.accept()
                with conn:
                    conn.settimeout(5)
                    with conn.makefile("rb") as stream:
                        assert json.loads(stream.read(2049)) == dict(action="reopen", id=current, disk="c" * 64)
                    assert app.home()["destination"]["connecting"]
                    service.terminate()
                    out, err = service.communicate(timeout=5)
                    assert service.returncode == 0 and b"rtsp:" not in out + err
            finally:
                if service.poll() is None:
                    service.kill()
                    service.wait(timeout=5)
    assert not (app.root / "media").exists()
    with closing(sqlite3.connect(app.root / "library.sqlite")) as db:
        assert db.execute("SELECT location FROM recording_choice WHERE id=1").fetchone() == (current,)
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]


def drive_wrong_device(app):
    with tempfile.TemporaryDirectory(dir="/dev/shm") as tmp:
        chosen = Path(tmp)
        marker = chosen / ".argus-volume"
        marker.touch(mode=0o600)
        marker.write_text("original\n")
        assert chosen.stat().st_dev != app.root.stat().st_dev
        previous = dict(id="original", label="Family archive", path=str(chosen), require_separate_device=True)
        policy = app.root / "storage.json"
        policy.touch(mode=0o600)
        policy.write_text(json.dumps(dict(drive_setup="owner", locations=[previous])))
        misplaced = app.root / "misplaced"
        misplaced.mkdir(mode=0o700)
        with disk_service(app.root / "drive-setup.sock", misplaced) as (disk, calls, _):
            with app.serve():
                select = dict(id="original", revision=app.home()["destination"]["revision"])
                app.request("/api/storage", "POST", select, 204)
                before = app.home()["destination"]
                assert before["label"] == "Family archive"
                attempt = dict(label="Different disk", revision=before["revision"],
                               disk=disk["disk"], stamp=disk["stamp"])
                result = app.request("/api/storage/drives", "POST", attempt, 507)
                assert json.loads(result)["error"] == "drive_connect"
                assert [item["action"] for item in calls] == ["list", "connect"]
                assert app.home()["destination"] == before and app.home()["storage"]["state"] == "ready"
                assert not (app.root / "media").exists()
                assert [entry.name for entry in chosen.iterdir()] == [".argus-volume"]
                folder = misplaced / "Argus Recordings"
                assert folder.stat().st_dev == app.root.stat().st_dev
                assert [entry.name for entry in folder.iterdir()] == [".argus-volume"]
                assert (folder / ".argus-volume").read_text() == calls[-1]["id"] + "\n"
            with app.serve():
                assert app.home()["destination"] == before
                entries = json.loads(app.request("/api/storage"))["locations"]
                assert [item["id"] for item in entries] == ["original"]
                assert not (app.root / "media").exists()
                assert len(calls) == 2


def drive_setup(app):
    policy = app.root / "storage.json"
    policy.touch(mode=0o600)
    policy.write_text('{"locations":[]}')
    api = "/api/storage/drives"
    with app.serve():
        assert json.loads(app.request(api))["enabled"] is False
        app.request(api, "POST", {}, 422)
    previous_policy = policy.read_bytes()
    tool = Path(__file__).resolve().parents[3] / "scripts/argus-storage"
    base = [sys.executable, "-I", "-B", str(tool), "--data", str(app.root)]
    args = [*base, "--drive-setup"]
    sp.run(args, check=True, timeout=8, capture_output=True)
    assert policy.read_bytes() == previous_policy
    sp.run([*args, "--apply"], check=True, timeout=8, capture_output=True)
    current = policy.stat()
    sp.run([*args, "--apply"], check=True, timeout=8, capture_output=True)
    assert current.st_ino == policy.stat().st_ino
    assert json.loads(policy.read_bytes()) == {"locations": [], "drive_setup": "owner"}
    sp.run([*args, "household", "--apply"], check=True, timeout=8, capture_output=True)
    assert json.loads(policy.read_bytes()) == {"locations": [], "drive_setup": "household"}
    with app.serve():
        assert app.home()["drive_setup"] == "owner"
        assert app.home()["storage"]["state"] == "paused"
        assert json.loads(app.request(api, expected=503))["error"] == "drive_helper"
    with tempfile.TemporaryDirectory(dir="/dev/shm") as dest:
        volume = Path(dest)
        assert volume.stat().st_dev != app.root.stat().st_dev
        witness = volume / "Family notes.txt"
        witness.write_bytes(b"existing data")
        folder = volume / "Argus Recordings"
        path = app.root / "drive-setup.sock"
        replies = {"connect": b"-"}
        with disk_service(path, volume, replies=replies) as (disk, calls, others):
            with app.serve():
                previous = app.home()
                request = dict(revision=previous["destination"]["revision"], disk=disk["disk"],
                               stamp=disk["stamp"], label="West archive", recommended=True)
                refused = app.request(api, "POST", request, 507)
                assert json.loads(refused)["error"] == "drive_connect", refused
                assert [c["action"] for c in calls] == ["list", "connect"]
                pending = calls[-1]["id"]
                assert not folder.exists() and not json.loads(app.request("/api/storage"))["locations"]
                after = app.home()
                assert after["destination"] == previous["destination"]
                assert after["storage"] == previous["storage"]
            replies.clear()
            calls.clear()
            with app.serve():
                before = app.home()
                assert before["storage"]["state"] == "paused"
                raw = app.request(api)
                assert b"/dev/" not in raw and str(app.root).encode() not in raw
                seen = json.loads(raw)
                assert seen["enabled"] is True and seen["drives"] == [disk]
                assert not folder.exists() and calls == [{"action": "list"}]
                choice = dict(revision=before["destination"]["revision"], disk=disk["disk"],
                              stamp=disk["stamp"], label="West archive")
                for change in (dict(path="/"), dict(disk="../other"), dict(label="  "), dict(label="x" * 49)):
                    app.request(api, "POST", {**choice, **change}, 422)
                app.request(api, "POST", choice, 403, Origin="http://other.invalid")
                app.request(api, "POST", {**choice, "revision": choice["revision"] + 1}, 409)
                others.append({**disk,"disk":"d" * 64,"stamp":"e" * 64})
                duplicate = json.loads(app.request(api))["drives"]
                assert len(duplicate) == 1 and duplicate[0]["state"] == "ambiguous"
                assert duplicate[0]["matches"] == 2 and "stamp" not in duplicate[0] and "disk" not in duplicate[0]
                others.append({**disk, "disk": "f" * 64, "stamp": "0" * 64, "size": disk["size"] + 1})
                triple, = json.loads(app.request(api))["drives"]
                assert triple["matches"] == 3 and "stamp" not in triple
                app.request(api, "POST", choice, 409)
                others.clear()
                disk["stamp"] = "c" * 64
                app.request(api, "POST", choice, 409)
                assert not folder.exists() and all(c["action"] == "list" for c in calls)
                choice["stamp"] = disk["stamp"]
                choice["recommended"] = False
                app.request(api, "POST", choice, 204)
                assert folder.is_dir() and witness.read_bytes() == b"existing data"
                assert sorted(p.name for p in folder.iterdir()) == [".argus-volume"]
                extra = app.root / "manual"
                extra.mkdir(mode=0o700)
                add = [*base, "--add", extra, "--allow-same-filesystem", "--apply", "--label"]
                result = sp.run([*add, "Spare"], capture_output=True, timeout=8)
                assert result.returncode == 2 and not list(extra.iterdir())
                assert sum(c["action"] == "connect" for c in calls) == 1
                assert json.loads(app.request(api))["drives"] == []
                state = app.home()
                assert state["storage"]["state"] == "ready"
                assert state["destination"]["label"] == "West archive"
                assert state["storage"]["limit"] == before["storage"]["limit"]
                assert state["storage"]["reserve"] == before["storage"]["reserve"]
                options = json.loads(app.request("/api/storage"))
                assert len(options["locations"]) == 1
                assert options["selected"] == pending == (folder / ".argus-volume").read_text().strip()
                assert options["locations"][0]["total"] == os.statvfs(volume).f_blocks * os.statvfs(volume).f_frsize
                app.request(api, "POST", choice, 409)
                assert sum(c["action"] == "connect" for c in calls) == 1
                assert not (app.root / "media").exists()
            previous = len(calls)
            with app.serve():
                wait_for_storage(app, calls, previous, "ready")
                marker = folder / ".argus-volume"
                original = marker.read_bytes()
                marker.write_bytes(b"wrong drive\n")
                assert app.home()["storage"]["state"] == "offline"
                assert app.home()["storage"]["available"] == 0
                marker.write_bytes(original)
                assert app.home()["storage"]["state"] == "ready"
            missing = folder.rename(volume / "disconnected")
            previous = len(calls)
            with app.serve():
                wait_for_storage(app, calls, previous, "offline")
                assert not folder.exists()
                missing.rename(folder)
                recovery = dict(revision=app.home()["destination"]["revision"], id=options["selected"])
                app.request("/api/storage", "POST", recovery, 204)
                assert app.home()["storage"]["state"] == "ready"
                assert calls[-1]["action"] == "reopen"
                assert witness.read_bytes() == b"existing data"
            assert not (app.root / "media").exists()
            conflict = sp.run([*add, "WEST ARCHIVE"], capture_output=True, timeout=8)
            assert conflict.returncode == 2 and not list(extra.iterdir())
            held = policy.read_bytes()
            filled = json.loads(held)
            filled["locations"] = [dict(id="manual_" + str(i), label="Folder " + str(i),
                                        path=str(app.root / ("folder-" + str(i)))) for i in range(31)]
            policy.write_text(json.dumps(filled))
            full = sp.run([*add, "Spare"], capture_output=True, timeout=8)
            assert full.returncode == 2 and b"list is full" in full.stderr and not list(extra.iterdir())
            assert json.loads(policy.read_bytes()) == filled
            policy.write_bytes(held)
            sp.run([*add, "Spare"], capture_output=True, timeout=8, check=True)
            merged = json.loads(policy.read_bytes())
            assert merged["drive_setup"] == "household" and merged["locations"][0]["label"] == "Spare"
            previous = len(calls)
            with app.serve():
                wait_for_storage(app, calls, previous, "ready")
                offered = json.loads(app.request("/api/storage"))
                assert [entry["label"] for entry in offered["locations"]] == ["Spare", "West archive"]
                assert offered["selected"] == options["selected"]
            with closing(sqlite3.connect(app.root / "library.sqlite")) as db:
                assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
