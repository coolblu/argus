"""Exercise a disposable, low-priority detector during real paced archive capture."""
import argparse
from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import select
import signal
import sqlite3
import subprocess as sp
import sys
import tempfile
import time
import zlib

from media import FF, ROOT
from watch import capture


def observe(root, folder, model, count):
    os.nice(10)
    os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
    from detectors import cv2, detector, np
    cv2.setNumThreads(1)
    detect = detector(folder, model, 'ort')
    latest = [0] * count
    samples = skipped = cycles = 0
    while True:
        before = samples
        for i in range(count):
            archive = root / str(i) / 'archive'
            index = archive / 'index.sqlite'
            if not index.exists():
                continue
            with closing(sqlite3.connect(index.as_uri()+'?mode=ro', uri=True)) as db:
                if not db.execute("SELECT 1 FROM sqlite_master WHERE name='fragments'").fetchone():
                    continue
                row = db.execute('SELECT id,init,pos,len,crc,end90/90 FROM fragments '
                                 'ORDER BY start90 DESC LIMIT 1').fetchone()
            if not row or row[-1] <= latest[i]:
                continue
            ident, header, pos, size, crc, end = row
            with (archive / f'{ident}.mp4').open('rb') as video:
                data = video.read(header)
                video.seek(pos)
                data += video.read(size)
            if len(data) != header+size or zlib.crc32(data) != crc:
                raise ValueError('analysis read damaged media')
            raw = sp.check_output(FF + ['-threads', '1', '-i', '-', '-frames:v', '1',
                                  '-threads', '1', '-vf', 'scale=640:360', '-pix_fmt', 'bgr24',
                                  '-f', 'rawvideo', '-'], input=data, timeout=10)
            boxes, _ = detect(np.frombuffer(raw, np.uint8).reshape(360, 640, 3))
            if not np.isfinite(boxes).all():
                raise ValueError('detector returned nonfinite coordinates')
            skipped += (end-latest[i])//2000 - 1
            latest[i] = end
            samples += 1
            if end >= 12000:
                with open('/proc/self/smaps_rollup') as fields:
                    pss = next(int(s.split()[1]) for s in fields if s.startswith('Pss:'))
                print(json.dumps(dict(model=model, samples=samples, skipped=skipped,
                                      cycles=cycles, last_end_ms=latest, observer_pss_kib=pss)),
                      flush=True)
                os.kill(os.getpid(), signal.SIGKILL)
        cycles += 1
        if samples == before:
            time.sleep(0.05)


def trial(folder, model, counts, seconds):
    profiles = [key for key, n in zip(('sd', 'hd', 'hevc'), counts, strict=True) for _ in range(n)]
    with tempfile.TemporaryDirectory(dir=ROOT / 'target') as tmp:
        with sp.Popen([sys.executable, '-B', __file__, folder, model, '--observe', tmp,
                       '--counts', *map(str, counts)], stdout=sp.PIPE, text=True) as observer:
            try:
                with ThreadPoolExecutor(max_workers=1) as pool:
                    recording = pool.submit(capture, Path(tmp), profiles, seconds, True, 2, 6)
                    # Keep the observer unreaped until capture has accounted for its children.
                    with closing(os.fdopen(os.pidfd_open(observer.pid), 'rb')) as pidfd:
                        if not select.select([pidfd], [], [], seconds + 30)[0]:
                            raise TimeoutError('detector did not exit')
                    stats = json.load(observer.stdout)
                    index = Path(tmp) / '0/archive/index.sqlite'
                    with closing(sqlite3.connect(index.as_uri()+'?mode=ro', uri=True)) as db:
                        end, = db.execute('SELECT max(end90)/90 FROM fragments').fetchone()
                    report = recording.result()
                if observer.wait(timeout=5) != -signal.SIGKILL:
                    raise ValueError('observer did not crash as requested')
                if not stats['samples'] or not 0 < end < seconds*1000:
                    raise ValueError('no observed capture after detector failure')
                stats['camera_zero_committed_ms_after_kill'] = end
                print(json.dumps(dict(recording=report, observer=stats)))
            finally:
                if observer.poll() is None:
                    observer.kill()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('model')
    parser.add_argument('--counts', type=int, nargs=3, default=[16, 4, 2])
    parser.add_argument('--seconds', type=int, default=20)
    parser.add_argument('--observe', type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.seconds < 20 or args.seconds % 4 or min(args.counts) < 0 or not sum(args.counts):
        parser.error('need cameras and a multiple of 4 seconds >=20')
    if args.observe:
        observe(args.observe, args.folder, args.model, sum(args.counts))
    else:
        trial(args.folder, args.model, args.counts, args.seconds)
