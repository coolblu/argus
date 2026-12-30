import asyncio
from contextlib import suppress
import fcntl
import hashlib
import json
import os
from pathlib import Path
import socket
import stat
import sys
import uuid

BRANDS = {"eufy_sdk": "eufy", "eufy_security": "eufy", "vivint": "vivint", "ring": "ring", "nest": "nest"}
SENSORS = {"motion": "motion", "door": "contact", "window": "contact", "opening": "contact",
           "garage_door": "contact", "safety": "safety"}


def describe(entry, state, features=None):
    brand = BRANDS.get(entry.platform)
    domain = entry.entity_id.split(".", 1)[0]
    if not brand or entry.disabled_by is not None:
        return None
    fields = state.attributes if state else {}
    reading = state.state if state else "unavailable"
    status = reading if reading in {"unknown", "unavailable"} else "available"
    live = data_channel = False
    if domain == "camera":
        if brand == "ring" and not entry.unique_id.endswith("-live_view"):
            return None
        kind = "camera"
        if features and status == "available":
            live, data_channel = features(entry.entity_id)
    elif domain == "alarm_control_panel" and brand == "vivint":
        kind = "hub"
    elif domain == "binary_sensor":
        category = fields.get("device_class") or getattr(entry, "original_device_class", None)
        if category not in SENSORS:
            return None
        kind = SENSORS[category]
        if reading in {"on", "off"}:
            status = reading
    else:
        return None
    name = " ".join(str(fields.get("friendly_name") or entry.name or entry.original_name or brand).split())
    if "@" in name or "://" in name or any(not char.isprintable() for char in name):
        name = brand
    key = hashlib.sha256(entry.id.encode()).hexdigest()[:32]
    return {"id": key, "brand": brand, "kind": kind, "name": name[:48].strip() or brand,
            "state": status, "live": live, "data_channel": data_channel}


def passive(offer, data_channel=False):
    if not isinstance(offer, str) or len(offer) > 32768:
        return False
    seen = set()
    needs_direction = False
    allowed = {"m=video", "m=audio"}
    if data_channel:
        allowed.add("m=application")
    for line in offer.splitlines():
        if line.startswith("m="):
            section = line.split(" ", 1)[0]
            if needs_direction or section not in allowed or section in seen:
                return False
            seen.add(section)
            needs_direction = section != "m=application"
        elif line == "a=recvonly":
            if not needs_direction:
                return False
            needs_direction = False
        elif line.strip() in {"a=sendrecv", "a=sendonly", "a=inactive"}:
            return False
    return "m=video" in seen and not needs_direction


async def send(writer, value):
    line = value if isinstance(value, str) else json.dumps(value, separators=(",", ":"))
    writer.write(line.encode() + b"\n")
    await writer.drain()


class Bridge:
    def __init__(self, inventory, camera):
        self.inventory = inventory
        self.camera = camera
        self.active = set()
        self.tasks = set()
        self.server = None

    async def view(self, reader, writer, reference, entity, offer):
        if len(self.active) >= 4 or reference in self.active:
            await send(writer, "busy")
            return
        peer = self.camera(entity)
        session = uuid.uuid4().hex
        self.active.add(reference)
        queue = asyncio.Queue(maxsize=64)

        def deliver(message):
            if reference not in self.active or writer.is_closing():
                return
            packet = message.as_dict()
            if packet.get("type") == "error":
                packet = {"type": "error"}
            if packet.get("type") in {"answer", "candidate", "error"}:
                if queue.full():
                    writer.close()
                else:
                    queue.put_nowait(packet)

        disconnect = asyncio.create_task(reader.read(1))
        task = None
        try:
            await send(writer, "ready")
            task = asyncio.create_task(peer.async_handle_async_webrtc_offer(offer, session, deliver))
            async with asyncio.timeout(42):
                while True:
                    output = asyncio.create_task(queue.get())
                    try:
                        pending = {disconnect, output}
                        if task:
                            pending.add(task)
                        done, _ = await asyncio.wait(pending, return_when=asyncio.FIRST_COMPLETED)
                        if disconnect in done:
                            return
                        if task in done:
                            await task
                            task = None
                        if output in done:
                            item = output.result()
                            await send(writer, item)
                            if item["type"] == "error":
                                return
                    finally:
                        output.cancel()
        except TimeoutError:
            return
        except Exception:
            if not writer.is_closing():
                await send(writer, {"type": "error"})
        finally:
            disconnect.cancel()
            if task:
                task.cancel()
                with suppress(asyncio.CancelledError, Exception):
                    await task
            self.active.discard(reference)
            peer.close_webrtc_session(session)

    async def client(self, reader, writer):
        task = asyncio.current_task()
        if len(self.tasks) >= 12:
            writer.close()
            return
        self.tasks.add(task)
        try:
            data = json.loads(await asyncio.wait_for(reader.readline(), 4))
            records = self.inventory()
            if data == {"op": "list"}:
                await send(writer, [item for item, _ in records])
                return
            if set(data) != {"op", "id", "offer"} or data["op"] != "view":
                return
            for item, entity in records:
                if (item["id"] == data["id"] and item["live"] and item["kind"] == "camera"
                        and passive(data["offer"], item["data_channel"])):
                    await self.view(reader, writer, item["id"], entity, data["offer"])
                    return
            await send(writer, "offline")
        except Exception:
            return
        finally:
            self.tasks.discard(task)
            writer.close()
            with suppress(OSError):
                await writer.wait_closed()

    def recover(self):
        try:
            old = self.path.lstat()
        except FileNotFoundError:
            return
        if (not stat.S_ISSOCK(old.st_mode) or stat.S_IMODE(old.st_mode) != 0o600
                or old.st_uid != os.getuid() or old.st_nlink != 1):
            raise ValueError("unexpected connector path")
        with socket.socket(socket.AF_UNIX) as check:
            check.setblocking(False)
            try:
                check.connect(str(self.path))
            except ConnectionRefusedError:
                if os.path.samestat(old, self.path.lstat()):
                    self.path.unlink()
                    return
        raise FileExistsError("connector in use")

    def bind(self, directory):
        folder = Path(directory)
        info = folder.lstat()
        if (folder.resolve() != folder or not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
                or stat.S_IMODE(info.st_mode) != 0o700):
            raise ValueError("private directory required")
        self.path = folder / "home.sock"
        lock = os.open(folder, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.recover()
            sock = socket.socket(socket.AF_UNIX)
            try:
                sock.bind(str(self.path))
                self.identity = self.path.lstat()
                self.path.chmod(0o600)
                sock.listen(12)
                return sock
            except BaseException:
                sock.close()
                if hasattr(self, "identity"):
                    self.remove_socket()
                raise
        finally:
            os.close(lock)

    async def start(self, directory):
        sock = await asyncio.to_thread(self.bind, directory)
        try:
            options = {"cleanup_socket": False} if sys.version_info >= (3, 13) else {}
            self.server = await asyncio.start_unix_server(self.client, sock=sock, limit=49152, **options)
        except BaseException:
            sock.close()
            await asyncio.to_thread(self.remove_socket)
            raise

    def remove_socket(self):
        with suppress(FileNotFoundError):
            info = self.path.lstat()
            if stat.S_ISSOCK(info.st_mode) and os.path.samestat(self.identity, info):
                self.path.unlink()

    async def close(self):
        self.server.close()
        clients = list(self.tasks)
        for task in clients:
            task.cancel()
        await asyncio.gather(*clients, return_exceptions=True)
        await self.server.wait_closed()
        await asyncio.to_thread(self.remove_socket)
