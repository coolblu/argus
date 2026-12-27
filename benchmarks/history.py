"""Time bounded history searches on synthetic SQLite rows, with no MP4s."""
import argparse
import json
from pathlib import Path
import sqlite3
import subprocess as sp
import tempfile
from time import perf_counter, perf_counter_ns

from media import RECORDER, ROOT


def repeated(root, lo, hi, expected):
    request = f'{lo} {hi}\n'.encode()
    reply = (expected + 'done\n').encode()
    samples = []
    with sp.Popen([RECORDER, 'history', root, '--stdin'], stdin=sp.PIPE, stdout=sp.PIPE) as proc:
        for _ in range(201):
            start = perf_counter_ns()
            proc.stdin.write(request)
            proc.stdin.flush()
            result = proc.stdout.read(len(reply))
            samples.append((perf_counter_ns()-start)/1000)
            if result != reply:
                raise ValueError(f'wrong history reply: {result[:250]}')
        proc.stdin.close()
        if proc.wait(timeout=10):
            raise RuntimeError('history session failed')
    warm = sorted(samples[1:])
    return dict(first_us=samples[0], p50_us=warm[99], p95_us=warm[189])


def measure(root, days):
    folder = root / 'archive'
    folder.mkdir()
    sp.run([RECORDER, 'recover', root], check=True, timeout=30)
    index = folder / 'index.sqlite'
    rows = days * 43200
    midpoint = rows // 2
    # Use the real recorder schema. Leave a deliberate two-second gap.
    db = sqlite3.connect(index)
    inserted = perf_counter()
    try:
        db.execute('''WITH RECURSIVE seq(n) AS (
          VALUES(0) UNION ALL SELECT n+1 FROM seq WHERE n+1 < ?
        ) INSERT INTO fragments(id,init,pos,len,crc,start90,end90)
          SELECT n/30,800,800+(n%30)*180000,180000,0,n*180000,(n+1)*180000
          FROM seq WHERE n<>?''', (rows, midpoint))
        db.commit()
        elapsed = perf_counter()-inserted
        if db.execute("SELECT count(*) FROM history_ranges").fetchone() != (2,):
            raise ValueError("expected two disjoint runs")
    finally:
        db.close()
    end = rows * 2000
    gap = midpoint * 2000
    for width in (60000, 3600000, 86400000, end):
        lo = gap - width // 2
        hi = lo + width
        expected = (f'indexed {lo}..{gap} ms\nunknown {gap}..{gap+2000} ms\n'
                    f'indexed {gap+2000}..{hi} ms\n')
        times = []
        for _ in range(3):
            start = perf_counter()
            result = sp.check_output([RECORDER, 'history', root, str(lo), str(hi)],
                                     text=True, timeout=120)
            times.append(round((perf_counter() - start) * 1000, 2))
            if result != expected:
                raise ValueError(f'wrong index boundaries: {result[:250]}')
        print(json.dumps(dict(index_rows=rows-1, insert_s=round(elapsed,3), db_bytes=index.stat().st_size,
                              window_ms=width, elapsed_ms=times,
                              session=repeated(root, lo, hi, expected))), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--days', type=int, default=7)
    args = parser.parse_args()
    if args.days < 1:
        parser.error('days must be positive')
    with tempfile.TemporaryDirectory(dir=ROOT / 'target') as tmp:
        measure(Path(tmp), args.days)
