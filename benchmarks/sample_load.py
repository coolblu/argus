"""Run inference on verifier samples during paced recording, scrub and scheduler failure."""
import argparse
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
import json
import os
from pathlib import Path
import re
import select
import signal
import sqlite3
from contextlib import closing
import struct
import subprocess as sp
import sys
import tempfile
from time import perf_counter_ns

from media import PROFILES, RECORDER, ROOT, memory
from watch import capture


def observer(folder, sockets, profiles, seconds, adaptive, workers):
    cameras = len(profiles)
    os.nice(10)
    os.sched_setaffinity(0, sorted(os.sched_getaffinity(0))[:workers])
    from detectors import cv2, detector, np
    cv2.setNumThreads(1)
    # Each model has a mutable input canvas. Never share it across calls.
    idle = [detector(folder, 'nano', 'ort') for _ in range(workers)]
    pending = set()

    def infer(detect, raw):
        start = perf_counter_ns()
        bgr = cv2.cvtColor(np.frombuffer(raw, np.uint8).reshape(270, 320),
                           cv2.COLOR_YUV2BGR_I420)
        boxes, _ = detect(bgr)
        if not np.isfinite(boxes).all():
            raise ValueError('invalid predictions')
        return detect, (perf_counter_ns()-start)/1000

    def collect():
        for job in wait(pending, return_when=FIRST_COMPLETED).done:
            detect, us = job.result()
            times.append(us)
            idle.append(detect)
            pending.remove(job)

    done = [0] * cameras
    last = [-1] * cameras
    windows = [0] * cameras
    interior = [0] * cameras
    replaced = 0
    times = []
    with ThreadPoolExecutor(max_workers=workers) as pool, sp.Popen([RECORDER, 'schedule', sockets, str(cameras)],
                  stdin=sp.PIPE, stdout=sp.PIPE) as scheduler:
        try:
            if scheduler.stdout.readline() != b'ready\n':
                raise RuntimeError('sampler failed to start')
            print('ready', flush=True)
            while max(last) < seconds*1000*2//3:
                if not idle:
                    collect()
                scheduler.stdin.write(b'\x01')
                scheduler.stdin.flush()
                if not select.select([scheduler.stdout], [], [], 45)[0]:
                    raise TimeoutError('no samples')
                camera, lost, pts = struct.unpack('<QQQ', scheduler.stdout.read(24))
                fps = PROFILES[profiles[camera]][2]
                aligned = ((pts * fps + 999)//1000)*1000//fps == pts if adaptive else pts % 2000 == 0
                if pts <= last[camera] or not aligned or pts >= seconds*1000:
                    raise ValueError('wrong source time')
                raw = scheduler.stdout.read(86400)
                pending.add(pool.submit(infer, idle.pop(), raw))
                windows[camera] += int(pts//2000 != last[camera]//2000)
                last[camera] = pts
                done[camera] += 1
                interior[camera] += int(pts % 2000 != 0)
                replaced += lost
            while pending:
                collect()
            pss = memory({os.getpgrp()})
            scheduler.kill()
            if scheduler.wait(timeout=10) != -signal.SIGKILL:
                raise RuntimeError('sampler did not die as requested')
            committed = []
            for i in range(cameras):
                index = sockets.parent / str(i) / 'archive/index.sqlite'
                with closing(sqlite3.connect(index.as_uri()+'?mode=ro', uri=True)) as db:
                    committed.append(db.execute('SELECT max(end90)/90 FROM fragments').fetchone()[0])
            if not all(end and end < seconds*1000 for end in committed):
                raise ValueError('missing witness for recording after sampler death')
            print(json.dumps(dict(workers=workers, committed_after_kill_ms=committed,
                                  processed=done, distinct_windows=windows, interior=interior, replaced=replaced, last_ms=last,
                                  observer_pss_kib=pss,
                                  inference_us=np.percentile(times,[50,95]).tolist())))
        finally:
            if scheduler.poll() is None:
                scheduler.kill()


def trial(folder, profiles, seconds, scrub, adaptive, workers):
    with tempfile.TemporaryDirectory(dir=ROOT/'target') as tmp:
        root = Path(tmp)
        sockets = root/'samples'
        sockets.mkdir(mode=0o700)
        with sp.Popen([sys.executable, '-B', __file__, folder, '--observe', sockets,
                       '--counts', *[str(profiles.count(k)) for k in PROFILES],
                       '--workers', str(workers), '--seconds', str(seconds), *(['--adaptive'] if adaptive else [])], stdout=sp.PIPE, text=True,
                      process_group=0) as consumer:
            try:
                if consumer.stdout.readline() != 'ready\n':
                    raise RuntimeError('observer failed to start')
                result = capture(root, profiles, seconds, True, 2, 10, scrub, sockets, adaptive)
                if consumer.wait(timeout=15):
                    raise RuntimeError('observer failed')
                stats = json.load(consumer.stdout)
            finally:
                if consumer.poll() is None:
                    os.killpg(consumer.pid, signal.SIGKILL)
        deliveries = []
        pair_count = 0
        for i, processed in enumerate(stats['processed']):
            log = (root/f'{i}.log').read_text()
            [(sent, skipped)] = re.findall(r'analysis sent=(\d+) skipped=(\d+)', log)
            sent, skipped = int(sent), int(skipped)
            pairs = sum(map(int, re.findall(r'analysis pairs=(\d+)', log)))
            pair_count += pairs
            # Every moving testsrc2 profile has changes within each GOP.
            if adaptive and (not pairs or not stats['interior'][i]):
                raise ValueError(f'no adaptive sampling evidence for camera {i}')
            if (sent+skipped != seconds//2 or not 0 < processed <= sent+pairs or not skipped
                    or pairs > sent or (pairs and not adaptive)):
                raise ValueError(f'incomplete accounting camera {i}: {sent} {processed} {skipped}')
            deliveries.append(sent)
        stats['sent'] = sum(deliveries)
        stats['skipped'] = seconds//2*len(profiles)-sum(deliveries)
        stats['sent_pairs'] = pair_count
        stats['unconsumed'] = stats['sent']+pair_count-sum(stats['processed'])-stats['replaced']
        if stats['unconsumed'] < 0:
            raise ValueError('more samples consumed than sent')
        print(json.dumps(dict(adaptive=adaptive, recording=result, analysis=stats)))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('--observe', type=Path, help=argparse.SUPPRESS)
    parser.add_argument('--counts', type=int, nargs=3, required=True)
    parser.add_argument('--seconds', type=int, default=180)
    parser.add_argument('--scrub', type=int, default=0)
    parser.add_argument('--workers', type=int, choices=(1, 2), default=1)
    parser.add_argument('--adaptive', action='store_true')
    args = parser.parse_args()
    if min(args.counts)<0 or not sum(args.counts) or args.seconds<20 or args.seconds%4:
        parser.error('expected cameras and a multiple of 4 seconds >=20')
    profiles = [key for key, n in zip(PROFILES, args.counts, strict=True) for _ in range(n)]
    if args.observe:
        observer(args.folder, args.observe, profiles, args.seconds, args.adaptive, args.workers)
    else:
        trial(args.folder, profiles, args.seconds, args.scrub, args.adaptive, args.workers)
