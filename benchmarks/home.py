"""Six paced, staged feeds. Measure live coverage and recover missed samples from actual archives."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import select
import struct
import subprocess as sp
import tempfile
from threading import Event
import time

from detectors import COCO, cv2, detector, np, score
from media import FF, PROFILES, RECORDER, ROOT
from scenes import EVENTS, SECONDS, fixture, triggered
from watch import capture

SHORT = [(8+47*i, 8+47*i+d, h) for i, (d, h) in enumerate([
    (1, 80), (2, 50), (3, 112), (4, 64), (6, 92), (2, 36),
    (7, 54), (1, 96), (3, 72), (2, 120), (4, 46), (9, 88)])]
SCENES = ('day', 'rain', 'dim') * 2
VIDEO = {key: (*map(int, size.split('x')), fps) for key, (size, _, fps, _) in PROFILES.items()}


def boundaries(path, seconds=SECONDS, fps=10):
    # Byte pacing is biased toward quiet stretches in a variable-rate encode.
    args = ['ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_packets',
            '-show_entries', 'packet=pts,pos,duration', '-of', 'json', path]
    packets = json.loads(sp.check_output(args, timeout=max(20, seconds//10)))['packets']
    ends = [int(p['pos']) for p in packets[1:]] + [path.stat().st_size]
    duration = 90000//fps
    if (len(packets) != seconds*fps or any((p['pts'], p['duration']) != (duration*i, duration)
                                     for i, p in enumerate(packets))
            or any(b <= a or b % 188 for a, b in zip([0]+ends[:-1], ends))):
        raise ValueError('expected complete fixed-rate TS without reordering')
    return ends


def predict(detect, frame):
    boxes, _ = detect(frame)
    if not np.isfinite(boxes).all():
        raise ValueError('invalid predictions')
    return [box for box in boxes.tolist() if box[5] in COCO]


def preview(detect, raw):
    frame = cv2.cvtColor(np.frombuffer(raw, np.uint8).reshape(270, 320),
                         cv2.COLOR_YUV2BGR_I420)
    boxes = predict(detect, frame)
    for box in boxes:
        box[:4] = [x*2 for x in box[:4]]
    return boxes


def picture_tick(pts, fps):
    # The recorder rounds timestamps down to milliseconds. At 15 fps,
    # successive frames can therefore be either 66 or 67 ms apart.
    tick = (pts*fps+999)//1000
    if tick*1000//fps != pts:
        raise ValueError('timestamp outside the source grid')
    return tick


def observe(folder, sockets, ready, finished, pause, rate, rates, seconds):
    # One low-priority Linux thread and one outstanding sample, including
    # during a deliberately stalled consumer. No camera labels here.
    os.nice(10)
    os.sched_setaffinity(0, {max(os.sched_getaffinity(0))})
    detect = detector(folder, 'nano', 'ort')
    live = [{} for _ in rates]
    times = []
    with sp.Popen([RECORDER, 'schedule', sockets, str(len(rates))],
                  stdin=sp.PIPE, stdout=sp.PIPE) as scheduler:
        try:
            if scheduler.stdout.readline() != b'ready\n':
                raise ValueError('scheduler did not start')
            ready.set()
            while True:
                scheduler.stdin.write(b'\x01')
                scheduler.stdin.flush()
                while not select.select([scheduler.stdout], [], [], 0.5)[0]:
                    if finished.is_set():
                        scheduler.stdin.close()
                        if scheduler.wait(timeout=5):
                            raise RuntimeError('unclean scheduler exit')
                        return live, np.percentile(times, [50, 95, 99]).tolist() if times else None
                start = time.monotonic()
                camera, lost, pts = struct.unpack('<QQQ', scheduler.stdout.read(24))
                fps = rates[camera]
                tick = picture_tick(pts, fps)
                if tick >= seconds*fps or tick <= next(reversed(live[camera]), -1):
                    raise ValueError('bad live time')
                raw = scheduler.stdout.read(86400)
                boxes = preview(detect, raw)
                completed = time.monotonic()
                times.append((completed-start)*1e6)
                live[camera][tick] = (lost, hashlib.sha256(raw).digest(), boxes, completed)
                if pause and pts >= 20000:
                    time.sleep(pause)
                    pause = 0
                if rate:
                    time.sleep(max(0, start + 1/rate - time.monotonic()))
        finally:
            if scheduler.poll() is None:
                scheduler.kill()


@contextmanager
def review(camera, profile='sd'):
    w, h, fps = VIDEO[profile]
    headers = {f'frames {n} {w} {h}\n'.encode(): n for n in (1, 2)}
    with sp.Popen([RECORDER, 'review', camera, '--stdin'], stdin=sp.PIPE, stdout=sp.PIPE) as proc:
        try:
            def read(window):
                proc.stdin.write(f'{window*2000} {window*2000+2000}\n'.encode())
                proc.stdin.flush()
                header = proc.stdout.readline()
                if header not in headers:
                    raise ValueError(f'incomplete review {window}: {header!r}')
                frames = {}
                for _ in range(headers[header]):
                    pts, = struct.unpack('<Q', proc.stdout.read(8))
                    tick = picture_tick(pts, fps)
                    if tick//(2*fps) != window or tick <= next(reversed(frames), -1):
                        raise ValueError('bad review time')
                    frames[tick] = proc.stdout.read(w*h*3//2)
                if proc.stdout.readline() != b'done\n':
                    raise ValueError('unconfirmed review')
                return frames

            yield read
            proc.stdin.close()
            if proc.wait(timeout=5):
                raise RuntimeError('review failed')
        finally:
            if proc.poll() is None:
                proc.kill()


def downsample(raw, profile='sd'):
    w, h, _ = VIDEO[profile]
    y, u, v = np.split(np.frombuffer(raw, np.uint8), [w*h, w*h*5//4])
    return b''.join(a.reshape(-1, width)[::h//180, ::w//320].tobytes()
                    for a, width in ((y, w), (u, w//2), (v, w//2)))


def metrics(predictions, events, truth, *, fps=10):
    # "unseen" concerns timestamps only. Hits require a class and box match.
    counts = {t: score(boxes, truth.get(t, []), 0.25) for t, boxes in predictions.items()}
    found = {t for t, c in counts.items() if c['person_tp']}
    return dict(samples=len(predictions), windows=len({t//(2*fps) for t in predictions}),
                unseen=[i for i, (a, b, _) in enumerate(events) if not any(a <= t < b for t in predictions)],
                missed=[i for i, (a, b, _) in enumerate(events) if not any(a <= t < b for t in found)],
                empty=sum(triggered(boxes) for t, boxes in predictions.items() if t not in truth),
                unmatched=sum(c['person_unmatched'] for c in counts.values()))


def repair_plan(deliveries, windows, interrupted=(), *, fps=10, counts=None):
    # Valid only for the fixture's aligned two-second closed GOPs. A loss
    # counter can also mean the second sample of a partially consumed pair.
    missing = set(range(windows))
    previous = None
    partial = False
    for tick, lost in deliveries:
        window = tick//(2*fps)
        if lost and partial:
            # Only a continuous scheduler that received every datagram
            # can attribute its losses to the pictures in intervening gaps.
            if (interrupted or counts is None
                    or lost != sum(counts[i] for i in range(previous+1, window))):
                missing.add(previous)
        missing.discard(window)
        partial = window != previous
        # The final first picture before a scheduler exits may have
        # an unread partner. Its loss counter dies with that process.
        if partial and tick in interrupted:
            missing.add(window)
        previous = window
    return sorted(missing)


def repair(camera, live, detect, interrupted, profile, skipped):
    fps = VIDEO[profile][2]
    absent = set(range(SECONDS//2)).difference(t//(2*fps) for t in live)
    if not absent and not interrupted and not any(r[0] for r in live.values()):
        return [], {}
    recovered = {}
    with review(camera, profile) as read:
        def fill(window):
            frames = read(window)
            for tick, frame in frames.items():
                if tick not in live:
                    small = downsample(frame, profile)
                    recovered[tick] = hashlib.sha256(small).digest(), preview(detect, small)
            return len(frames)

        counts = {w: fill(w) for w in sorted(absent)}
        windows = repair_plan(((t, r[0]) for t, r in live.items()), SECONDS//2, interrupted,
                              fps=fps, counts=None if skipped else counts)
        for window in windows:
            if window not in counts:
                fill(window)
    return windows, recovered


def account(log, live, interrupted, *, fps=10):
    # Every decoder reports its own optional pair count, then its totals.
    sent = skipped = pairs = pending = 0
    for count, n, lost in re.findall(r'^analysis (?:pairs=(\d+)|sent=(\d+) skipped=(\d+))$', log, re.M):
        if count:
            pending += int(count)
            continue
        if pending > int(n):
            raise ValueError('unaccounted samples')
        sent += int(n)
        skipped += int(lost)
        pairs += pending
        pending = 0
    # Each known scheduler interruption names the last confirmed tick
    # for this camera. None means it died before its first delivery.
    delivered = len({tick//(2*fps) for tick in live})
    replaced = sum(row[0] for row in live.values())
    unreported = sent+pairs-len(live)-replaced
    if (pending or sent+skipped != SECONDS//2 or pairs < len(live)-delivered
            or delivered > sent or unreported < 0 or (unreported and not interrupted)
            or any(t is not None and t not in live for t in interrupted)):
        raise ValueError('unaccounted samples')
    return sent+pairs, skipped, replaced, unreported


def audit(root, i, path, live, detect, events, truth, interrupted=(), *, profile='sd'):
    w, h, fps = VIDEO[profile]
    expected, skipped, replaced, unreported = account((root/f'{i}.log').read_text(), live, interrupted, fps=fps)
    predictions = {t: row[2] for t, row in live.items()}
    online = metrics(predictions, events, truth, fps=fps)
    start = time.monotonic_ns()
    requests, recovered = repair(root/str(i), live, detect, interrupted, profile, skipped)
    repair_us = (time.monotonic_ns()-start)/1000
    predictions.update((t, boxes) for t, (_, boxes) in recovered.items())
    # Independently audit every decision. This pass cannot supply any
    # extra predictions or hide a missed repair.
    actual, costs = set(), []
    with review(root/str(i), profile) as read, sp.Popen(FF+['-threads', '1', '-i', path,
                    '-fps_mode', 'passthrough', '-threads', '1', '-pix_fmt', 'yuv420p',
                    '-f', 'rawvideo', '-'], stdout=sp.PIPE) as source:
        try:
            for window in range(SECONDS//2):
                start = time.monotonic_ns()
                frames = read(window)
                costs.append((time.monotonic_ns()-start)/1000)
                for tick in range(window*2*fps, (window+1)*2*fps):
                    original = source.stdout.read(w*h*3//2)
                    if len(original) != w*h*3//2 or (tick in live and tick not in frames):
                        raise ValueError('source or sample missing')
                    if tick not in frames:
                        continue
                    if tick not in predictions:
                        raise ValueError(f'unrepaired sample {i} {tick}')
                    if original != frames[tick]:
                        raise ValueError(f'wrong native pixels {i} {tick}')
                    actual.add(tick)
                    digest = live[tick][1] if tick in live else recovered[tick][0]
                    if hashlib.sha256(downsample(original, profile)).digest() != digest:
                        raise ValueError(f'wrong analysis pixels {i} {tick}')
            if actual != predictions.keys():
                raise ValueError(f'unrepaired samples {actual ^ predictions.keys()}')
            if not skipped <= len(actual)-expected <= 2*skipped:
                raise ValueError('sample counters disagree with archive')
            if source.stdout.read(1) or source.wait(timeout=10):
                raise ValueError('source duration or decode failed')
        finally:
            if source.poll() is None:
                source.kill()
    return dict(camera=i, profile=profile, live=online, recovered=metrics(predictions, events, truth, fps=fps),
                replaced=replaced, skipped=skipped, unreported=unreported, live_ticks=list(live),
                replay_ticks=sorted(recovered), repair_windows=requests, repair_us=repair_us, review_us=costs)


def run_live(folder, root, inputs, rates, seconds, pause, rate, stagger=False):
    ready, finished = Event(), Event()
    arrivals = [[] for _ in rates]
    sockets = root/'samples'
    sockets.mkdir(mode=0o700)
    with ThreadPoolExecutor(1) as pool:
        result = pool.submit(observe, folder, sockets, ready, finished, pause, rate, rates, seconds)
        try:
            if not ready.wait(timeout=20):
                result.result(timeout=0)
                raise TimeoutError('no observer')
            recording = capture(root, list(inputs), seconds, stagger, 2, 10, 8, sockets, True,
                                inputs, arrivals)
        finally:
            finished.set()
        live, times = result.result(timeout=15)
    # The last fragment can only close at EOF. Distinguish on-air decisions
    # from the live scheduler's final drain and from later archive repair.
    age_ms = []
    on_air = 0
    for frames, sent in zip(live, arrivals, strict=True):
        for tick, (_, _, _, completed) in frames.items():
            if completed < sent[tick]:
                raise ValueError('decision predates the end of its source picture')
            age_ms.append((completed-sent[tick])*1000)
            on_air += completed <= sent[-1]
    recording.update(before_eof=on_air, drained=len(age_ms)-on_air,
                     send_to_result_ms=np.percentile(age_ms, [50, 95, 99, 100]).tolist() if age_ms else None)
    return recording, live, times


def trial(folder, root, pause, rate, mixed):
    inputs, labels = {}, []
    profiles = ('sd', 'hd', 'hevc')*2 if mixed else ('sd',)*len(SCENES)
    rates = [VIDEO[name][2] for name in profiles]
    for i, (scene, profile, fps) in enumerate(zip(SCENES, profiles, rates, strict=True)):
        path = root/f'{i}.ts'
        events = EVENTS if i < 3 else SHORT
        truth = fixture(folder, path, scene, events, profile=profile)
        if fps != 10:
            # Labels stay in 640×360 coordinates, matching the preview scorer.
            # Each picture lasts until the next one begins on the 10 Hz source.
            events = [((a*fps+9)//10, (b*fps+9)//10, h) for a, b, h in events]
            truth = {t: truth[t*10//fps] for t in range(SECONDS*fps) if t*10//fps in truth}
        labels.append((events, truth))
        inputs[str(i)] = path, boundaries(path, fps=fps)
    recording, live, times = run_live(folder, root, inputs, rates, SECONDS, pause, rate)
    detect = detector(folder, 'nano', 'ort')
    rows = [audit(root, i, inputs[str(i)][0], frames, detect, *labels[i], profile=profiles[i])
            for i, frames in enumerate(live)]
    print(json.dumps(dict(recording=recording, pause_s=pause, credits_per_s=rate, infer_us=times,
                          cameras=rows)), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('--pause', type=float, default=0)
    parser.add_argument('--rate', type=float, default=0)
    parser.add_argument('--mixed', action='store_true', help='exercise SD, HD and HEVC replay')
    args = parser.parse_args()
    cv2.setNumThreads(1)
    with tempfile.TemporaryDirectory(dir=ROOT/'target') as temp:
        trial(args.folder, Path(temp), args.pause, args.rate, args.mixed)
