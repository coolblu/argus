"""Drive a long synthetic clock through one worker as fast as it can persist."""
import argparse
import json
from pathlib import Path
import socket
import subprocess as sp
import tempfile
from time import monotonic

from media import FF, ROOT, RECORDER, cpu, pictures


def exercise(root, minutes, binary):
    seconds = minutes * 60
    source = root/'input.ts'
    sp.run(FF + ['-f','lavfi','-i',f'testsrc2=size=160x90:rate=10:duration={seconds}',
                 '-c:v','libx264','-threads','1','-preset','veryfast','-g','20','-bf','0',
                 '-sc_threshold','0','-mpegts_copyts','1',source], check=True, timeout=300)
    camera = root/'cam'
    address = root/'feed.sock'
    log = root/'watch.log'
    with socket.socket(socket.AF_UNIX) as server, log.open('wb') as out:
        server.settimeout(180)
        server.bind(str(address))
        server.listen()
        began = monotonic()
        before = cpu()
        worker = sp.Popen([binary, 'watch', camera, address, '--archive-fragments', '30',
                           '--idle-ms','30000'], stdout=sp.DEVNULL, stderr=out)
        try:
            with server.accept()[0] as stream, source.open('rb') as f:
                stream.settimeout(180)
                if stream.sendfile(f) != source.stat().st_size:
                    raise ValueError('short source send')
            with server.accept()[0]:
                worker.terminate()
                if worker.wait(timeout=60):
                    raise ValueError('recorder failed')
        finally:
            if worker.poll() is None:
                worker.kill()
                worker.wait()
        used = cpu() - before
        elapsed = monotonic() - began

    report = sp.check_output([binary,'coverage',camera,'0',str(1000*seconds)],
                             timeout=60, text=True).splitlines()
    if len(report) != seconds//2:
        raise ValueError('missing indexed fragments')
    files = []
    for i, line in enumerate(report):
        label, path, header, offset, size, start, end = line.split()
        if label != 'fragment' or int(start) != i*2000 or int(end) != (i+1)*2000:
            raise ValueError(f'wrong coverage: {line}')
        if i % 30 == 0:
            files.append(camera/path)
            pos = int(header)
        if files[-1] != camera/path or int(offset) != pos:
            raise ValueError(f'noncontiguous bytes: {line}')
        pos += int(size)
        if i % 30 == 29 and files[-1].stat().st_size != pos:
            raise ValueError('unindexed tail')
    if len(set(files)) != minutes or set(files) != set((camera/'archive').glob('*.mp4')):
        raise ValueError('wrong file rotation')
    expected = pictures(source,{})
    if len(expected) != 10*seconds:
        raise ValueError('bad reference')
    for i, path in enumerate(files):
        if pictures(path,{}) != expected[i*600:(i+1)*600]:
            raise ValueError(f'playback mismatch at minute {i}')
    print(json.dumps(dict(source_seconds=seconds, frames=len(expected), files=len(files),
                          fragments=len(report), queue_full=log.read_text().count('queue full'),
                          cpu_seconds=round(used,3), elapsed_s=round(elapsed,3))))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--minutes', type=int, default=60)
    parser.add_argument('--binary', type=Path, default=RECORDER)
    args = parser.parse_args()
    if args.minutes <= 0:
        parser.error('minutes must be positive')
    with tempfile.TemporaryDirectory(dir=ROOT / 'target') as tmp:
        exercise(Path(tmp), args.minutes, args.binary)
