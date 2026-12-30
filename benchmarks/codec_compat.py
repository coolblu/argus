"""Compare synthetic fragmented MP4 layouts with the FFmpeg reference decoder."""

import argparse
from pathlib import Path
import sys
import subprocess
import tempfile


sys.path.insert(0, str(Path(__file__).resolve().parent))
from reference import require_hosted

require_hosted()


def make(codec, slices=1, repeat=0, tiny=False, rate="10"):
    if codec == "hevc" and slices != 1:
        raise ValueError("HEVC fixtures require one slice")
    source = "color=blue:size=64x64:rate=10" if tiny else "testsrc2=size=320x180:rate=10"
    source = source.replace("rate=10", f"rate={rate}")
    if codec == "avc":
        enc = ["-c:v", "libx264", "-x264-params", "threads=1:scenecut=0"]
    else:
        enc = ["-c:v", "libx265", "-x265-params",
               "pools=none:frame-threads=1:log-level=error:open-gop=0:scenecut=0"]
    enc[-1] += f":repeat-headers={repeat}:slices={slices}"
    return subprocess.check_output([
        "ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", source, "-frames:v", "20",
        *enc, "-preset", "veryfast", "-bf", "0", "-g", "20", "-video_track_timescale", "90000",
        "-movie_timescale", "90000", "-movflags", "+delay_moov+default_base_moof+frag_keyframe+skip_trailer",
        "-f", "mp4", "pipe:1",
    ], timeout=30)


def split_units(sample):
    while sample:
        size = int.from_bytes(sample[:4], "big")
        if not 0 < size <= len(sample) - 4:
            raise ValueError("bad fixture length")
        yield sample[4:4 + size]
        sample = sample[4 + size:]


def repack(data, codec, prefix=4, fault=None):
    header = bytearray(data[:data.index(b"mdat") - 4])
    trun = header.index(b"trun")
    assert header[trun + 4:trun + 12] == bytes.fromhex("00000205 00000014")
    sizes = trun + 20
    assert len(header) == sizes + 80
    config = header.index(b"avcC") + 8 if codec == "avc" else header.index(b"hvcC") + 25
    header[config] = (header[config] & 252) | (prefix - 1)
    offset = len(header) + 8
    payload = bytearray()
    for pos in range(sizes, sizes + 80, 4):
        size = int.from_bytes(header[pos:pos + 4], "big")
        units = list(split_units(data[offset:offset + size]))
        offset += size
        if prefix == 1:
            units = [u for u in units if u[0] & 31 != 6]
        if fault and pos == sizes + 4:
            assert len(units) >= 3
            if fault == "missing-first":
                del units[-3]
            elif fault == "missing-last":
                del units[-1]
            elif fault == "missing":
                del units[-2]
            elif fault == "duplicate":
                units.insert(-1, units[-2])
            elif fault == "reversed":
                units[-2:] = units[-2:][::-1]
        packet = b"".join(len(u).to_bytes(prefix, "big") + u for u in units)
        header[pos:pos + 4] = len(packet).to_bytes(4, "big")
        payload.extend(packet)
    assert offset == len(data)
    return header + (len(payload) + 8).to_bytes(4, "big") + b"mdat" + payload


def cases(codec):
    for slices in ((1, 3) if codec == "avc" else (1,)):
        for repeat in (0, 1):
            data = make(codec, slices, repeat)
            yield f"{slices}-slice-repeat-{repeat}", data, True
            if slices == 3 and repeat == 0:
                for fault in ("missing", "duplicate", "reversed", "missing-first", "missing-last"):
                    yield fault, repack(data, codec, fault=fault), False
    data = make(codec)
    yield "two-byte", repack(data, codec, 2), True
    if codec == "avc":
        yield "one-byte", repack(make(codec, tiny=True), codec, 1), True
    bad = bytearray(data)
    marker = bad.index(b"avcC") + 10 if codec == "avc" else bad.index(b"hvcC") + 30
    bad[marker:marker + 2] = b"\xff\xff"
    yield "broken-config", bad, False
    changed = bytearray(data)
    tfhd = changed.index(b"tfhd")
    assert changed[tfhd + 12:tfhd + 16] == (9000).to_bytes(4, "big")
    changed[tfhd + 12:tfhd + 16] = (6000).to_bytes(4, "big")
    yield "wrong-clock", changed, False


def multislice(slices):
    width, height, frames, rate = 1280, 720, 20, 10
    source = f"testsrc2=size={width}x{height}:rate={rate}"
    raw = subprocess.check_output(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", source,
                           "-frames:v", str(frames), "-pix_fmt", "yuv420p", "-f", "yuv4mpegpipe", "-"], timeout=60)
    encoded = subprocess.check_output([
        "x265", "--y4m", "--input", "-", "--output", "-", "--no-progress", "--log-level", "error",
        "--preset", "veryfast", "--pools", "2", "--frame-threads", "1", "--wpp",
        "--slices", str(slices), "--repeat-headers", "--aud", "--no-open-gop",
        "--no-scenecut", "--keyint", str(frames), "--bframes", "0",
    ], input=raw, timeout=90)
    return subprocess.check_output([
        "ffmpeg", "-v", "error", "-r", str(rate), "-f", "hevc", "-i", "-", "-c", "copy",
        "-video_track_timescale", "90000", "-movie_timescale", "90000",
        "-movflags", "+delay_moov+default_base_moof+frag_keyframe+skip_trailer", "-f", "mp4", "-",
    ], input=encoded, timeout=30)


def profile(codec, bframes, depth, signed=True):
    flags = "+negative_cts_offsets" if signed else ""
    pixel_format = "yuv420p" if depth == 8 else "yuv420p10le"
    if codec == "hevc":
        params = "pools=none:frame-threads=1:log-level=error:open-gop=0:scenecut=0:ref=3"
        enc = ["-c:v", "libx265", "-x265-params", params]
    else:
        enc = ["-c:v", "libx264", "-x264-params", "threads=1:scenecut=0:ref=3"]
    return subprocess.check_output([
        "ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=10",
        "-frames:v", "20", "-pix_fmt", pixel_format, *enc, "-preset", "veryfast", "-bf", str(bframes),
        "-g", "20", "-video_track_timescale", "90000", "-movie_timescale", "90000",
        "-movflags", flags + "+delay_moov+default_base_moof+frag_keyframe+skip_trailer",
        "-f", "mp4", "-",
    ], timeout=45)


def slice_cases(slices):
    data = multislice(slices)
    table = data.index(b"trun") + 20
    payload = data.index(b"mdat") + 4
    assert int.from_bytes(data[table - 16:table - 12], "big") == 0x205
    assert int.from_bytes(data[table - 12:table - 8], "big") == 20
    start = payload
    frames = []
    for i in range(table, table + 80, 4):
        end = start + int.from_bytes(data[i:i + 4], "big")
        units = list(split_units(data[start:end]))
        flags = [unit[2] >> 7 for unit in units if (unit[0] >> 1) & 63 < 32]
        assert flags == [1] + [0] * (slices - 1)
        frames.append((i, start, end, units))
        start = end
    assert start == len(data)
    yield f"hevc-{slices}-slices", data, True, 1280, 720, 8
    if slices != 3:
        return

    def damage(index, order):
        i, left, right, units = frames[index]
        parts = [unit for unit in units if (unit[0] >> 1) & 63 < 32]
        assert units[-3:] == parts
        packed = b"".join(len(u).to_bytes(4, "big") + u for u in units[:-3] + [parts[k] for k in order])
        out = bytearray(data[:left] + packed + data[right:])
        out[i:i + 4] = len(packed).to_bytes(4, "big")
        out[payload - 8:payload - 4] = (len(out) - payload + 8).to_bytes(4, "big")
        return out

    for name, index, order in [
        ("missing-first", 0, [1, 2]), ("gap", 3, [0, 2]), ("missing-end", 5, [0, 1]),
        ("duplicate", 4, [0, 1, 1, 2]), ("swap", 2, [0, 2, 1]), ("short-final", 19, [0, 1]),
    ]:
        yield f"hevc-{name}", damage(index, order), False, 1280, 720, 8


def profile_cases():
    for count in (2, 3, 4):
        yield from slice_cases(count)
    for codec, bframes, depth in [
        ("avc", 0, 8), ("avc", 3, 8), ("hevc", 3, 8), ("hevc", 0, 10), ("hevc", 3, 10),
    ]:
        data = profile(codec, bframes, depth)
        label = f"{codec}-b{bframes}-{depth}bit"
        if bframes:
            trun = data.index(b"trun")
            assert int.from_bytes(data[trun + 4:trun + 8], "big") == 0x01000a05
            fields = range(trun + 24, trun + 184, 8)
            offsets = [int.from_bytes(data[i:i + 4], "big", signed=True) for i in fields]
            assert min(offsets) < 0 < max(offsets)
            assert sorted(i + delta // 9000 for i, delta in enumerate(offsets)) == list(range(20))
        yield label, data, True, 640, 360, depth
        if bframes:
            delayed = profile(codec, bframes, depth, signed=False)
            edit = delayed.index(b"elst") + 16
            run = delayed.index(b"trun") + 4
            assert int.from_bytes(delayed[run:run + 4], "big") == 0x0a05
            assert int.from_bytes(delayed[edit:edit + 4], "big") > 0
            yield f"{label}-unsigned", delayed, True, 640, 360, depth
            damaged = delayed[:edit] + bytes(4) + delayed[edit + 4:]
            yield f"{label}-lost-delay", damaged, False, 640, 360, depth
            i = next(i for i, delta in zip(fields, offsets) if delta < 0)
            for delta in (0, 1, 17 * 9000):
                broken = data[:i] + delta.to_bytes(4, "big") + data[i + 4:]
                yield f"{label}-bad-time-{delta}", broken, False, 640, 360, depth


def check(recorder, path, valid, step=9000, width=320, height=180, depth=8):
    decoded = subprocess.run([recorder, "native-decode", path], capture_output=True, timeout=15)
    checked = subprocess.run([recorder, "native-check", path], capture_output=True, timeout=15)
    if not valid:
        return decoded.returncode == checked.returncode == 1 and not checked.stdout
    pixel_format = "yuv420p" if depth == 8 else "yuv420p10le"
    reference = subprocess.run([
        "ffmpeg", "-nostdin", "-v", "error", "-xerror", "-err_detect", "explode", "-i", path,
        "-map", "0:v:0", "-fps_mode", "passthrough", "-pix_fmt", pixel_format, "-f", "rawvideo", "pipe:1",
    ], capture_output=True, timeout=15, check=True)
    if len(reference.stdout) == 64 * 64 * 30 and (width, height) == (320, 180):
        width = height = 64
    assert len(reference.stdout) == width * height * 30 * (2 if depth == 10 else 1)
    prefix = "depth=10 " if depth == 10 else ""
    summary = f"{prefix}frames=20 width={width} height={height} start90=0 end90={20 * step}"
    return (not reference.stderr and decoded.returncode == checked.returncode == 0
            and decoded.stderr.decode().strip() == checked.stderr.decode().strip() == summary
            and not checked.stdout and reference.stdout and decoded.stdout == reference.stdout)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("recorder", type=Path)
    parser.add_argument("--profiles", action="store_true", help="include standalone x265 and reordered clips")
    args = parser.parse_args()
    errors = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "sample.mp4"
        for codec in ("avc", "hevc"):
            for name, data, valid in cases(codec):
                path.write_bytes(data)
                ok = check(args.recorder.resolve(), path, valid)
                print(codec, name, "accept" if valid else "reject", "ok" if ok else "FAILED", flush=True)
                if not ok:
                    errors.append((codec, name))
            for rate, step in [("15000/1001", 6006), ("15", 6000), ("25", 3600),
                               ("30000/1001", 3003), ("30", 3000)]:
                path.write_bytes(make(codec, rate=rate))
                ok = check(args.recorder.resolve(), path, True, step)
                print(codec, rate, "accept", "ok" if ok else "FAILED", flush=True)
                if not ok:
                    errors.append((codec, rate))
        if args.profiles:
            for name, data, valid, width, height, depth in profile_cases():
                path.write_bytes(data)
                ok = check(args.recorder.resolve(), path, valid, width=width, height=height, depth=depth)
                print(name, "accept" if valid else "reject", "ok" if ok else "FAILED", flush=True)
                if not ok:
                    errors.append(("profiles", name))
    if errors:
        raise SystemExit(f"unexpected results {errors}")


if __name__ == "__main__":
    main()
