"""Run from Argus root with PYTHONPATH=benchmarks and INGEST pointing at the release binary."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import socket
import statistics
import struct
import subprocess as sp
import tempfile
import time

from media import FF, pictures
from rtsp_fixture import generate, serve


if not __debug__:
    raise RuntimeError("run with assertions enabled")
cache = {}


def trial(client, frames, d, reference):
    rust = client in ("baseline", "native")
    with (socket.socket() as listener, socket.socket(socket.AF_UNIX) as sink,
          ThreadPoolExecutor(max_workers=1) as pool):
        listener.settimeout(10)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        port = listener.getsockname()[1]
        url = f"rtsp://127.0.0.1:{port}/fixture"
        epoch = (int(time.time()) - min(58, max(8, len(frames) // 10))) * 1000
        conf = dict(camera=d.name, model="ODC350", device_id=7, sender_clock_verified=True,
                    codec="h264", step90k=9000, seconds=10,
                    device=dict(_id=7, act="vivint_odc350_camera_device", cda=True,
                                caip="127.0.0.1", cap=port, cdp="fixture"))
        binary = "BASELINE_INGEST" if client == "baseline" else "INGEST"
        cmd = ([os.environ[binary], "live", d] if rust else FF + [
               "-copyts", "-rtsp_transport", "tcp", "-timeout", "3000000",
               "-allowed_media_types", "video", "-buffer_size", "1048576",
               *(["-analyzeduration", "1", "-probesize", "32", "-threads", "1"] if client == "short"
                 else ["-analyzeduration", "500000"]), "-i", url, "-map", "0:v:0", "-c:v", "copy",
               "-mpegts_copyts", "1", "-omit_video_pes_length", "0", "-f", "mpegts", "pipe:1"])
        start = time.monotonic()
        with sp.Popen(cmd, stdin=sp.PIPE, stdout=sp.PIPE) as p:
            if rust:
                p.stdin.write(json.dumps(conf).encode())
                p.stdin.close()
                path = d / "source.sock"
                while True:
                    try:
                        sink.connect(str(path))
                        break
                    except (FileNotFoundError, ConnectionRefusedError):
                        assert p.poll() is None and time.monotonic() - start < 5
                        time.sleep(0.0002)
                sink.settimeout(12)
            sent = pool.submit(serve, listener, url, frames, client=None if rust else p, epoch=epoch)
            # Per-exec HWM after 1 MiB, while the client still has pending writes.
            with (sink.makefile("rb") if rust else p.stdout) as stream:
                head = stream.read(1048576)
                status = Path(f"/proc/{p.pid}/status").read_text()
                high = int(status.split("VmHWM:")[1].split()[0])
                data = head + stream.read()
            sent.result(timeout=10)
            _, code, usage = os.wait4(p.pid, 0)
            p.returncode = os.waitstatus_to_exitcode(code)
            assert p.returncode == 0
            elapsed = time.monotonic() - start
        if rust:
            assert struct.unpack_from("<8sQI", data) == (b"ARGUS01\n", epoch, 9000)
            pos = 20
            out = bytearray()
            for i in range(len(frames)):
                stamp, length = struct.unpack_from("<QI", data, pos)
                assert stamp == 9000 * i
                out += data[pos + 12:pos + 12 + length]
                pos += 12 + length
            assert pos == len(data)
            video = d / "pull.h264"
            video.write_bytes(out)
        else:
            video = d / "pull.ts"
            video.write_bytes(data)
        actual = pictures(video, cache)
        assert [f[2:] for f in actual] == reference, (rust, len(actual), len(reference))
        return dict(client=client, pictures=len(actual), bytes=len(data),
                    cpu_ms=1000 * (usage.ru_utime + usage.ru_stime), hwm_kib=high,
                    wall_ms=1000 * elapsed)


with tempfile.TemporaryDirectory() as folder:
    d = Path(folder)
    video = d / "sample.h264"
    frames = generate(video, size="1920x1080", duration=4.0)
    reference = [f[2:] for f in pictures(video, {})]
    assert len(reference) == len(frames) == 40
    repetitions = int(os.environ.get("REPEAT", "1"))
    frames *= repetitions
    reference *= repetitions
    print(json.dumps(dict(input_bytes=video.stat().st_size * repetitions, frames=len(frames))), flush=True)
    results = []
    sequence = ["baseline", "native"] if "BASELINE_INGEST" in os.environ else ["native", "short", "ffmpeg"]
    for i in range(1 + (16 if "baseline" in sequence else 9)):
        start = i % len(sequence)
        for client in sequence[start:] + sequence[:start]:
            row = trial(client, frames, d, reference)
            print(json.dumps(dict(run=i, **row)), flush=True)
            if i:
                results.append(row)
    for key in sequence:
        print(json.dumps(dict(client=key, medians={k: statistics.median(
            x[k] for x in results if x["client"] == key) for k in ("cpu_ms", "hwm_kib", "wall_ms")})))
