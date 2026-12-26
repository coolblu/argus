"""Replay sparse sampling on synthetic person appearances in real Argus H.264 archives."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import json
import os
import signal
import socket
import subprocess as sp
import tempfile
from zipfile import ZipFile

from detectors import cv2, detector, np, score
from media import FF, RECORDER, ROOT, pictures
from watch import archive_playback


# Source clock in tenths of a second. The last appearance is stationary.
EVENTS = ((4, 6, 300), (13, 18, 220), (24, 36, 80), (44, 61, 42), (73, 109, 265))


def source(folder, path, seconds=12):
    with ZipFile(folder / 'coco128.zip') as archive:
        name = 'train2017/000000000431'
        still = cv2.imdecode(np.frombuffer(archive.read('coco128/images/'+name+'.jpg'),
                                           np.uint8), cv2.IMREAD_COLOR)
        labels = archive.read('coco128/labels/'+name+'.txt').decode().splitlines()
    (person,) = [row for row in labels if row.startswith('0 ')]
    _, cx, cy, w, h = map(float, person.split())
    truth = {}
    cmd = FF + ['-f', 'rawvideo', '-pix_fmt', 'bgr24', '-s', '640x360', '-r', '10',
                '-i', '-', '-c:v', 'libx264', '-pix_fmt', 'yuv420p', '-threads', '1',
                '-bf', '0', '-g', '20', '-sc_threshold', '0', '-mpegts_copyts', '1', path]
    with sp.Popen(cmd, stdin=sp.PIPE) as encode:
        for tick in range(seconds * 10):
            frame = np.full((360, 640, 3), 70, np.uint8)
            for start, end, height in EVENTS:
                if start <= tick < end:
                    width = round(height*still.shape[1]/still.shape[0])
                    left = (640-width)//2 + (tick-start if start != 73 else 0)
                    top = (360-height)//2
                    frame[top:top+height, left:left+width] = cv2.resize(still, (width, height))
                    truth[tick] = ('person', (left+(cx-w/2)*width, top+(cy-h/2)*height,
                                              left+(cx+w/2)*width, top+(cy+h/2)*height))
            encode.stdin.write(frame.tobytes())
        encode.stdin.close()
        if encode.wait(timeout=20):
            raise ValueError('encoder failed')
    return truth


def record(root, path, seconds=12, previews=None, adaptive=False):
    address = root / 'source.sock'
    cam = root / 'cam'
    options = []
    with socket.socket(socket.AF_UNIX) as server, socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as rx:
        if previews is not None:
            rx.settimeout(15)
            rx.bind(str(root/'preview.sock'))
            options = ['--adaptive-socket' if adaptive else '--sample-socket', root/'preview.sock']
        server.settimeout(20)
        server.bind(str(address))
        server.listen()
        with sp.Popen([RECORDER, 'watch', cam, address, '--archive-fragments', '3', *options], stdout=sp.DEVNULL) as worker:
            try:
                def send():
                    with server.accept()[0] as conn:
                        conn.settimeout(30)
                        conn.sendall(path.read_bytes())

                with ThreadPoolExecutor(1) as pool:
                    sender = pool.submit(send)
                    if previews is not None:
                        for start in range(0, seconds * 1000, 2000):
                            packet = rx.recv(2*86408+1)
                            if len(packet) not in ((86408, 172816) if adaptive else (86408,)):
                                raise ValueError('invalid preview size')
                            for offset in range(0, len(packet), 86408):
                                stamp = int.from_bytes(packet[offset:offset+8], 'little')
                                if (not start <= stamp < start+2000 or stamp % 100 or
                                        (not adaptive and stamp != start) or stamp//100 in previews):
                                    raise ValueError('invalid preview time')
                                yuv = np.frombuffer(packet, np.uint8, count=86400, offset=offset+8)
                                previews[stamp//100] = cv2.cvtColor(yuv.reshape(270, 320),
                                                                   cv2.COLOR_YUV2BGR_I420)
                    sender.result()
                with server.accept()[0]:
                    worker.send_signal(signal.SIGTERM)
                    if worker.wait(timeout=30):
                        raise ValueError('recorder failed')
            finally:
                if worker.poll() is None:
                    worker.kill()
    query = sp.check_output([RECORDER, 'verify', cam, '0', str(seconds * 1000)], text=True, timeout=120)
    frames, _ = archive_playback(cam, query, 3, seconds, {})
    if len(frames) != seconds * 10 or frames != pictures(path, {}):
        raise ValueError('unfaithful replay')
    return list(dict.fromkeys(cam / row.split()[1] for row in query.splitlines()))


def preview_boxes(previews, detect):
    for tick, picture in previews.items():
        boxes, _ = detect(picture)
        boxes[:, :4] *= 2
        yield tick, boxes.tolist()


def observations(paths, detect):
    previous = None
    for path in paths:
        output = sp.check_output(FF + ['-threads', '1', '-i', path, '-fps_mode', 'passthrough',
                                 '-threads', '1', '-pix_fmt', 'bgr24', '-f', 'rawvideo', '-'],
                                 timeout=30)
        for frame in np.frombuffer(output, np.uint8).reshape(-1, 360, 640, 3):
            gray = cv2.resize(cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY), (160, 90))
            motion = previous is not None and np.count_nonzero(cv2.absdiff(gray, previous) > 20) >= 32
            previous = gray
            boxes, _ = detect(frame)
            yield motion, boxes.tolist()


def replay(paths, truth, detect):
    trace = []
    for tick, (motion, boxes) in enumerate(observations(paths, detect)):
        counts = score(boxes, [truth[tick]] if tick in truth else [], 0.25)
        trace.append((motion, counts['person_tp'], counts['person_unmatched']))
    if len(trace) != 120:
        raise ValueError('unexpected inference frame count')
    return trace


def sample_ticks(trace, period, adaptive, offset=0):
    burst_end = 0
    for tick, (motion, *_) in enumerate(trace):
        if adaptive and motion:
            burst_end = tick + 5
        if tick % period == offset or tick < burst_end:
            yield tick


def sampling(trace, period, adaptive, offset=0):
    hits = []
    calls = unmatched = 0
    for tick in sample_ticks(trace, period, adaptive, offset):
        _, matched, extra = trace[tick]
        calls += 1
        unmatched += extra
        if matched:
            hits.append(tick)
    lags = [next(((t-start)*100 for t in hits if start <= t < end), None)
            for start, end, _ in EVENTS]
    return dict(calls=calls, unmatched=unmatched, first_hit_ms=lags)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('model')
    args = parser.parse_args()
    cv2.setNumThreads(1)
    os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
    with tempfile.TemporaryDirectory(dir=ROOT / 'target') as tmp:
        root = Path(tmp)
        path = root / 'scene.ts'
        labels = source(args.folder, path)
        previews = {}
        paths = record(root, path, previews=previews)
        detect = detector(args.folder, args.model, 'ort')
        trace = replay(paths, labels, detect)
        hits = []
        for tick, boxes in preview_boxes(previews, detect):
            if score(boxes, [labels[tick]] if tick in labels else [], 0.25)['person_tp']:
                hits.append(tick)
        results = {str(hz): sampling(trace, 10//hz, False) for hz in (1, 2, 5, 10)}
        results['0.5'] = sampling(trace, 20, False)
        results['adaptive'] = sampling(trace, 10, True)
        for key, result in results.items():
            period = 10 if key == 'adaptive' else int(10/float(key))
            by_offset = [sampling(trace, period, key == 'adaptive', offset)['first_hit_ms']
                         for offset in range(period)]
            result['offsets_with_hit'] = [sum(v is not None for v in event)
                                          for event in zip(*by_offset, strict=True)]
        print(json.dumps(dict(model=args.model, frames=len(trace), hits=sum(t[1] for t in trace),
                              labeled=len(labels), preview_ticks=list(previews),
                              preview_matched_ticks=hits, rates=results)))
