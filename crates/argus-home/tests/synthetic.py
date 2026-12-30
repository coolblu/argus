from fractions import Fraction
import json
import re
import subprocess as sp

from reference import require_hosted


def ff(*args):
    require_hosted()
    return sp.check_output(
        ["ffmpeg", "-nostdin", "-v", "error", "-xerror", *args], timeout=60
    )


def generate(path, codec, *, depth=8, bframes=3, rate=15, size="320x180", count=61,
             variable=False, closed=True, audio=False, headers=False):
    source = ["-f", "lavfi", "-i", f"testsrc2=size={size}:rate={rate}"]
    if audio:
        source += ["-f", "lavfi", "-i", "anullsrc=r=8000:cl=mono", "-shortest"]
    if codec == "h264":
        encoder = ["-c:v", "libx264", "-x264-params", "threads=1:scenecut=0"]
    else:
        encoder = ["-c:v", "libx265", "-x265-params",
                   "pools=none:frame-threads=1:log-level=error:scenecut=0"]
    encoder[-1] += f":open-gop={int(not closed)}"
    if headers:
        encoder[-1] += ":repeat-headers=1:aud=1"
    if variable:
        source += ["-filter:v", r"select=not(eq(mod(n\,4)\,1))", "-fps_mode", "vfr"]
    fmt = "yuv420p10le" if depth == 10 else "yuv420p"
    ff("-y", *source, *encoder, "-frames:v", str(count), "-pix_fmt", fmt,
       "-g", "20", "-bf", str(bframes), "-preset", "veryfast",
       "-metadata", "title=unpublished event", "-movflags", "+faststart",
       "-video_track_timescale", "90000", path)
    return path


def pixels(path):
    return ff("-err_detect", "explode", "-threads", "1", "-i", path,
              "-map", "0:v:0", "-fps_mode", "passthrough", "-threads", "1",
              "-f", "hash", "-hash", "sha256", "-")


def timing(path):
    require_hosted()
    fields = "stream=time_base:packet=pts,dts,duration"
    info = json.loads(sp.check_output([
        "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", fields,
        "-of", "json", path,
    ], timeout=15))
    unit = Fraction(info["streams"][0]["time_base"])
    packets = info["packets"]
    start = int(packets[0]["dts"])
    return [(unit * int(p["pts"]), unit * (int(p["dts"]) - start),
             unit * int(p.get("duration", 0))) for p in packets]


def packetize(nal, hevc):
    if len(nal) <= 1100:
        yield nal
        return
    if hevc:
        header = bytes([(nal[0] & 129) | 98, nal[1]])
        kind = (nal[0] >> 1) & 63
    else:
        header = bytes([(nal[0] & 224) | 28])
        kind = nal[0] & 31
    payload = nal[len(header):]
    for start in range(0, len(payload), 1080):
        end = start + 1080
        flags = (128 if start == 0 else 0) | (64 if end >= len(payload) else 0)
        yield header + bytes([kind | flags]) + payload[start:end]


def rtp(path, codec):
    hevc = codec == "hevc"
    annex = ff("-i", path, "-c", "copy", "-bsf:v", codec + "_mp4toannexb", "-f", codec, "-")
    groups = []
    for nal in re.split(b"\x00\x00\x00?\x01", annex)[1:]:
        delimiter = ((nal[0] >> 1) & 63 == 35) if hevc else (nal[0] & 31 == 9)
        if delimiter:
            groups.append([])
        if groups:
            groups[-1].extend(packetize(nal, hevc))
    ticks = [int(stamp * 90000) for stamp, _, _ in timing(path)]
    assert len(groups) == len(ticks) == 61
    assert any(len(group) > 3 for group in groups)
    return groups, ticks


def fixture_matrix():
    for codec in ["h264", "hevc"]:
        for rate in [12, 20, 24, 50, 60, "24000/1001"]:
            yield codec, {"rate": rate, "count": 40, "audio": True}
        for bframes in [0, 3]:
            yield codec, {"rate": 24, "variable": True, "bframes": bframes, "count": 54}
        for closed in [True, False]:
            yield codec, {"closed": closed, "count": 67}
        for size in ["1440x1440", "1080x1920", "1536x2048", "2560x1440", "1920x1080", "3840x2160"]:
            yield codec, {"size": size, "count": 10 if size == "3840x2160" else 25}
        yield codec, {"size": "640x480", "headers": True, "count": 43}
        yield codec, {"count": 1}
