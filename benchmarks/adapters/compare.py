"""Paired in-memory A/B on synthetic camera updates and completed downloads."""
import hashlib
import json
import os
from pathlib import Path
import statistics
import struct
import subprocess as sp
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from reference import require_hosted

require_hosted()
HERE = Path(__file__).resolve().parent


def notices():
    cases = [
        (4, {"t": "camera"}),
        (1, {"vdt": True}),
        (1, {"act": "vivint_odc350_camera_device", "s": 1}),
        (1, {"t": "camera", "deter_on_duty": False}),
        (2, {"dng": True, "vdt": True}),
        (3, {"ctd": "2026-01-03T13:04:05Z", "dng": True}),
        (0, {"ctd": None, "vdt": False}),
        (0, {"t": "camera", "ol": True, "fwv": "2.0"}),
        (0, {"_id": 8, "vdt": True}),
        (0, {"ol": False}),
    ] * 100
    messages = b"".join(json.dumps({"_id": 7, **obj}, separators=(",", ":")).encode() + b"\n"
                        for _, obj in cases)
    return messages, bytes(code for code, _ in cases)


def packetize(path, fps):
    """Split encoded video at independently probed picture boundaries."""
    video = path.read_bytes()
    packets = json.loads(sp.check_output([
        "ffprobe", "-v", "error", "-show_packets", "-show_entries", "packet=pos,size,flags",
        "-of", "json", path], timeout=30))["packets"]
    wire = bytearray()
    splits = 0
    for index, packet in enumerate(packets):
        pos, size = int(packet["pos"]), int(packet["size"])
        for start in range(0, size, 400000):
            splits += int(start != 0)
            body = video[pos + start:pos + min(start + 400000, size)]
            wire.extend(struct.pack("<IIBxH6xQ", 22 + len(body), len(body),
                                    1 if "K" in packet["flags"] else 2, index,
                                    1700000000000 + round(index * 1000 / fps)))
            wire.extend(body)
    return wire, len(packets), splits


def film(path, codec, size, fps, count, noise):
    source = f"testsrc2=size={size}:rate={fps}"
    if noise:
        source += ",noise=alls=50:allf=t:all_seed=101"
    encoder = (["-c:v", "libx264", "-crf", "15" if noise else "23"] if codec == "h264" else
               ["-c:v", "libx265", "-x265-params", "pools=none:frame-threads=1:log-level=error:open-gop=0"])
    sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", source, "-frames:v", str(count),
            *encoder, "-threads", "1", "-preset", "ultrafast", "-bf", "0", "-g", str(fps * 2),
            "-f", "h264" if codec == "h264" else "hevc", path], check=True, timeout=240)
    wire, found, splits = packetize(path, fps)
    if found != count or (noise and not splits):
        raise ValueError("wrong frame count or missing split")
    return wire, path.read_bytes(), splits


def measure(command, fixture, expected, meta):
    with fixture.open("rb") as src:
        result = sp.run(command, stdin=src, capture_output=True, timeout=45)
    lines = result.stderr.decode().splitlines()
    if result.returncode or lines[2:] != meta:
        raise RuntimeError(command, lines)
    if result.stdout != expected:
        raise RuntimeError("output differs from independent fixture", command)
    return int(lines[0]), int(lines[1])


def compare(tmp, label, mode, data, expected, meta, count, warm, rounds):
    fixture = tmp / "input"
    fixture.write_bytes(data)
    args = [str(warm), str(rounds), str(count)]
    reference = ([sys.executable, HERE / "vivint.py"] if mode == "vivint"
                 else ["node", HERE / "homebase3.mjs"])
    commands = [reference + args, [os.environ["REPLAY"], mode, *args]]
    units = rounds * (count if mode == "vivint" else 1)
    samples = [[], []]
    peaks = [[], []]
    for pair in range(8):
        for which in ([0, 1] if pair % 2 == 0 else [1, 0]):
            elapsed, peak = measure(commands[which], fixture, expected, meta)
            samples[which].append(round(elapsed / units, 2))
            peaks[which].append(peak)
    medians = [statistics.median(s) for s in samples]
    print(json.dumps(dict(case=label, sha256=hashlib.sha256(expected).hexdigest(),
                          bytes=len(expected), warm=warm, rounds=rounds, count=count,
                          ns_per_item=samples, peak_kib=peaks, median_ns=medians,
                          ratio=round(medians[0]/medians[1], 2))), flush=True)


def main():
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        cases = []
        for codec, size, fps, count, noisy in [
                ("h264", "640x360", 10, 20, False),
                ("h265", "640x360", 15, 589, False),
                ("h265", "2880x1620", 15, 589, False),
                ("h264", "1920x1080", 10, 5, True)]:
            wire, video, splits = film(tmp / f"{codec}-{size}-{count}", codec, size, fps, count, noisy)
            meta = [f"{codec} {count} {round((count-1)*1000/fps)}"]
            label = f"{codec}-{size}-{fps}fps-{splits}splits"
            cases.append((label, wire, video, meta, count))
        os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
        data, expected = notices()
        compare(tmp, "vivint", "vivint", data, expected, [], len(expected), 5, 50)
        for label, wire, video, meta, count in cases:
            rounds = min(1000, max(20, (256 << 20) // len(video)))
            compare(tmp, label, "homebase3", wire, video, meta, count, 15, rounds)


if __name__ == "__main__":
    main()
