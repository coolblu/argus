"""Measure the current cost of checking the first second as history grows."""
import json
from pathlib import Path
import subprocess as sp
import tempfile
import time

from media import FF, RECORDER, ROOT, SEGMENT, fixture, measure


def run(root):
    source = root / 'camera.ts'
    fixture(source, 'hd', 18)
    sp.run(FF + ['-copyts', '-i', source, '-map', '0:v:0', '-c:v', 'copy',
                 *SEGMENT, root / '%02d.mp4'], check=True, timeout=60)
    camera = root / 'history'
    stage = camera / '.capture-watch'
    stage.mkdir(parents=True)
    for i in range(9):
        (root / f'{i:02}.mp4').rename(stage / f'{i:02}.ready')
        if i + 1 in (1, 3, 9):
            sp.run([RECORDER, 'recover', camera], check=True, stdout=sp.DEVNULL, timeout=60)
            cmd = [RECORDER, 'verify', camera, '0', '1000']
            result = measure([(cmd, source)])
            if sp.check_output(cmd, timeout=60) != f'verified {i+1} clips\n'.encode():
                raise ValueError('unexpected coverage')
            # The process sampler's polling interval is longer than a warm
            # index query. Time separate CLI invocations directly.
            start = time.monotonic()
            for _ in range(20):
                reply = sp.check_output([RECORDER, 'coverage', camera, '0', '1000'], timeout=5)
                if reply != b'clip hour-000000/0-2000.mp4\n':
                    raise ValueError(f'unexpected index result: {reply!r}')
            indexed_ms = (time.monotonic() - start) * 1000 / 20
            print(json.dumps(dict(files=i+1, query_ms=1000,
                                  mean_indexed_ms=round(indexed_ms, 3), **result)), flush=True)


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(dir=ROOT / 'target') as directory:
        run(Path(directory))
