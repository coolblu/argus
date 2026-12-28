"""Run a real vivintpy Camera for one synthetically bound device."""
import json
import sys
from time import perf_counter_ns
from pathlib import Path

from vivintpy.devices.camera import (
    Camera, DOORBELL_DING, MOTION_DETECTED, THUMBNAIL_READY, VIDEO_READY,
)

camera = Camera({"_id": 7, "act": "vivint_odc350_camera_device"}, None)
for code, kind in enumerate((MOTION_DETECTED, DOORBELL_DING, THUMBNAIL_READY, VIDEO_READY), 1):
    camera.on(kind, lambda _event, value=code: result.append(value))

messages = sys.stdin.buffer.read().splitlines()


def dispatch():
    global result
    result = bytearray()
    for raw in messages:
        message = json.loads(raw)
        before = len(result)
        if message["_id"] == 7:
            camera.handle_pubnub_message(message)
        if len(result) == before:
            result.append(0)
    return result


warm, rounds, _ = map(int, sys.argv[1:])
for _ in range(warm):
    dispatch()
start = perf_counter_ns()
for _ in range(rounds):
    dispatch()
print(perf_counter_ns() - start, file=sys.stderr)
print(Path("/proc/self/status").read_text().split("VmHWM:")[1].split()[0], file=sys.stderr)
sys.stdout.buffer.write(result)
