"""Decode generated H.264 and compare every visible byte to FFmpeg."""

import hashlib
import json
from pathlib import Path
import random
import struct
import subprocess as sp
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from reference import require_hosted

require_hosted()
WIDTH, HEIGHT, COUNT = 640, 352, 120
FF = ["ffmpeg", "-v", "error", "-xerror"]


def planes(scene):
    rng = random.Random(938)
    levels = bytes(30 + n * 175 // 255 for n in range(256))
    base = [rng.randbytes(WIDTH * HEIGHT // d).translate(levels) for d in (1, 4, 4)]
    if scene in ("lift", "smallpan"):
        # A softer chart forces many coded residuals on one-pixel pans.
        for i, stride in enumerate((WIDTH, WIDTH // 2, WIDTH // 2)):
            base[i] = bytes(
                50 + ((j // 17 + 3 * (j // stride // 23)) * 9) % 130 + rng.randint(0, 13)
                for j in range(len(base[i]))
            )
    for n in range(COUNT):
        for src, scale in zip(base, (1, 2, 2), strict=True):
            stride = WIDTH // scale
            step = (n % 20) * (1 if scene == "smallpan" else 2) // scale
            if scene == "lift":
                yield src[step * stride:] + src[-stride:] * step
            elif scene in ("pan", "reverse", "smallpan"):
                plane = bytearray()
                for start in range(0, len(src), stride):
                    row = src[start:start + stride]
                    if scene == "reverse":
                        plane.extend(row[:1] * step + row[:stride - step])
                    else:
                        plane.extend(row[step:] + row[-1:] * step)
                yield plane
            elif scene == "patch":
                plane = bytearray(src)
                left = (65 + 6 * (n % 20)) // scale
                for y in range(96 // scale, 160 // scale):
                    start = y * stride + left
                    for j in range(start, start + 64 // scale):
                        plane[j] += 30 if scale == 1 else -24
                yield plane
            else:
                yield src


def encode(path, scene, filtered, cabac):
    params = f"ref=1:weightp=0:partitions=none:subme=2:me=hex:8x8dct=0:cabac={int(cabac)}:"
    params += "deblock=1,1" if filtered else "no-deblock=1"
    source = [
        "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", f"{WIDTH}x{HEIGHT}", "-r", "10", "-i", "-",
    ]
    if scene == "cropped":
        source = [
            "-f", "lavfi", "-i", f"testsrc2=size={WIDTH}x360:rate=10", "-frames:v", str(COUNT),
        ]
    cmd = FF + [
        *source, "-threads", "1", "-c:v", "libx264", "-profile:v", "main" if cabac else "baseline",
        "-preset", "ultrafast", "-qp", "18", "-g", "20", "-bf", "0", "-sc_threshold", "0",
        "-x264-params", params, "-mpegts_copyts", "1", "-y", path,
    ]
    if not filtered:
        cmd[-2:-2] = ["-flags", "-loop"]
    if scene == "cropped":
        sp.run(cmd, check=True, timeout=20)
        return
    with sp.Popen(cmd, stdin=sp.PIPE) as proc:
        for plane in planes(scene):
            proc.stdin.write(plane)
        proc.stdin.close()
        if proc.wait(timeout=20):
            raise RuntimeError(f"failed to encode {scene}")


def packets(path):
    rows = json.loads(sp.check_output([
        "ffprobe", "-v", "error", "-show_packets", "-show_entries", "packet=pts,size",
        "-of", "json", path,
    ]))["packets"]
    data = sp.check_output(FF + ["-i", path, "-map", "0:v", "-c", "copy", "-f", "data", "-"])
    offset = 0
    units = []
    for i, row in enumerate(rows):
        size, pts = int(row["size"]), int(row["pts"])
        if pts != i * 9000 or size <= 0:
            raise ValueError(row)
        units.append((pts, data[offset:offset + size]))
        offset += size
    if offset != len(data) or len(units) != COUNT:
        raise ValueError("fixture packet count or byte count changed")
    return units


def write_units(wire, rows):
    with wire.open("wb") as out:
        for pts, body in rows:
            out.write(struct.pack("<Iq", len(body), pts))
            out.write(body)


def reference_pixels(path, height):
    reference = sp.check_output(FF + [
        "-threads", "1", "-i", path, "-pix_fmt", "yuv420p", "-threads", "1", "-f", "rawvideo", "-",
    ], timeout=60)
    if len(reference) != COUNT * WIDTH * height * 3 // 2:
        raise ValueError("short reference decode")
    return reference


def check(program, folder, scene, filtered, cabac):
    path = folder / "source.ts"
    wire = folder / "input.annex"
    encode(path, scene, filtered, cabac)
    units = packets(path)

    def run(rows, *, workers=1, error=None, mode="pixels"):
        write_units(wire, rows)
        result = sp.run([program, wire, mode, str(workers)], capture_output=True, timeout=20)
        if error:
            if result.returncode != 1 or error not in result.stderr:
                raise AssertionError((scene, error, result.returncode, result.stderr))
            return
        result.check_returncode()
        if result.stdout != reference:
            raise AssertionError(f"{scene} decoded pixels differ from FFmpeg")
        count, micros, moved, residuals = map(int, result.stderr.split())
        if count != COUNT or (scene in ("pan", "lift", "reverse", "smallpan") and not moved):
            raise AssertionError((scene, count, moved))
        if scene in ("patch", "smallpan") and not residuals:
            raise AssertionError(f"{scene} did not exercise residual decoding")
        print(scene, filtered, cabac, workers, count, micros, moved, residuals, hashlib.sha256(reference).hexdigest())
        return moved, residuals

    reference = reference_pixels(path, 360 if scene == "cropped" else HEIGHT)
    stats = run(units)
    if stats != run(units, workers=2):
        raise AssertionError("parallel decode changed the macroblock counts")
    if scene == "patch" and not filtered:
        # Damage the second shard too. A worker failure must reach the caller
        # and unblock the ordered output even when another thread can still write.
        for index in (7, 67):
            pts, body = units[index]
            before, after = units[:index], units[index + 1:]
            run(before + after, error=b"discontinuous", workers=2)
            retimed = [(time - 9000, packet) for time, packet in after]
            run(before + retimed, error=b"reference discontinuity", workers=2)
            cut = before + [(pts, body[:len(body) // 2])] + after
            expected = b"unsupported CABAC inter partition" if cabac else b"OutOfData"
            run(cut, error=expected, workers=2)
            run(cut, error=expected, workers=2, mode="time")
            tail = before + [(pts, body[:-1] + b"\x00")] + after
            run(tail, error=b"CABAC termination" if cabac else expected)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        for name in ("cropped", "pan", "patch", "repeat", "reverse", "lift", "smallpan"):
            for filtered in (False, True):
                for cabac in (False, True):
                    check(Path(sys.argv[1]).resolve(), Path(directory), name, filtered, cabac)
