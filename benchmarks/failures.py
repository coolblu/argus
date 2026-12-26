"""Exercise stream interruption, a blocked producer and file limits in disposable storage."""
import json
from pathlib import Path
import resource
import subprocess as sp
import tempfile
import time

from media import FF, RECORDER, ROOT, SEGMENT, fixture, pictures


def limited():
    # Applies to this one child and its descendants. Never fill the VM disk.
    resource.setrlimit(resource.RLIMIT_FSIZE, (128 * 1024, 128 * 1024))


def faults(root):
    source = root / 'feed.ts'
    fixture(source, 'hd', 8)
    data = source.read_bytes()
    cache = {}
    reference = pictures(source, cache)
    if len(reference) != 80:
        raise ValueError('reference is incomplete')
    mux = FF + ['-copyts', '-f', 'mpegts', '-i', 'pipe:0', '-c:v', 'copy', *SEGMENT]
    # Keep stdin open and wait for a segment close event before killing the muxer.
    # A kill at a file size or time threshold might miss the intended boundary.
    closed = root / 'closed.csv'
    with sp.Popen([*mux, '-segment_list', closed, '-segment_list_type', 'csv',
                   root / 'part-%02d.mp4'], stdin=sp.PIPE, stderr=sp.PIPE) as proc:
        try:
            proc.stdin.write(data[:len(data) * 3 // 4])
            proc.stdin.flush()
            deadline = time.monotonic() + 10
            while not closed.exists() or not closed.stat().st_size:
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError('no segment closed')
                time.sleep(0.01)
            proc.kill()
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
    complete = [root / row.split(',')[0] for row in closed.read_text().splitlines()]
    frames = [pic for file in complete for pic in pictures(file, cache)]
    if not frames or frames != reference[:len(frames)]:
        raise ValueError('wrong pictures after hard stop')
    pending = set(root.glob('part-*.mp4')) - set(complete)
    if not pending:
        raise ValueError('no unclosed clip at interruption')

    # Withhold EOF on one pipe while a second, healthy recorder completes.
    with sp.Popen([RECORDER, 'record', root / 'stalled'], stdin=sp.PIPE,
                  stdout=sp.PIPE, stderr=sp.PIPE) as blocked:
        try:
            blocked.stdin.write(data[:188 * 1000 + 1])
            blocked.stdin.flush()
            healthy = sp.run([RECORDER, 'record', root / 'healthy'], input=data,
                             capture_output=True, check=True, timeout=30)
            if blocked.poll() is not None or b'0-8000.mp4' not in healthy.stdout:
                raise RuntimeError('isolation failure')
            blocked.communicate(timeout=10)
            if blocked.returncode == 0 or list((root / 'stalled').glob('*.mp4')):
                raise RuntimeError('partial input was published')
        finally:
            if blocked.poll() is None:
                blocked.kill()
                blocked.wait()
    start = time.monotonic()
    sp.run([RECORDER, 'record', root / 'stalled'], input=data, capture_output=True,
           check=True, timeout=30)
    elapsed = time.monotonic() - start
    for directory in ['stalled', 'healthy']:
        if pictures(root / directory / '0-8000.mp4', cache) != reference:
            raise ValueError(f'playback failed for {directory}')

    # Compare the amount of untrusted output left visible after a write failure.
    results = {}
    for mode in ['record', 'segment']:
        folder = root / mode
        folder.mkdir()
        cmd = [RECORDER, 'record', folder] if mode == 'record' else [*mux, folder / '%02d.mp4']
        proc = sp.run(cmd, input=data, capture_output=True, timeout=30, preexec_fn=limited)
        visible = list(folder.glob('*.mp4'))
        results[mode] = dict(exit_code=proc.returncode, visible_bytes=[p.stat().st_size for p in visible])
        if mode == 'record' and (not proc.returncode or visible):
            raise RuntimeError('write failure exposed an unverified recording')
    return dict(closed_files=len(complete), closed_frames=len(frames),
                unclosed_files=len(pending), healthy_during_stall=True,
                retry_seconds=round(elapsed, 3), file_limit=results)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(dir=ROOT / 'target') as temp:
        print(json.dumps(faults(Path(temp))))
