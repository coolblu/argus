"""Compare queued transport recovery under SIGKILL and SIGTERM."""
import argparse
import json
from pathlib import Path
import random
import select
import socket
import subprocess as sp
import tempfile

from media import RECORDER, ROOT, fixture, pictures
from watch import fragment_pictures


def interrupt(root, data, expected, frames, wait_for, rotation, gop, graceful):
    interval = gop*1000
    camera = root/'cam'
    address = root/'feed.sock'
    with socket.socket(socket.AF_UNIX) as server:
        server.settimeout(15)
        server.bind(str(address))
        server.listen()
        child = sp.Popen([RECORDER, 'watch', camera, address, '--archive-fragments',
                          str(rotation)], stdout=sp.PIPE, bufsize=0)
        try:
            with server.accept()[0] as stream:
                stream.settimeout(15)
                stream.sendall(data)
                for i in range(wait_for):
                    if not select.select([child.stdout], [], [], 15)[0]:
                        raise TimeoutError('no committed prefix')
                    line = child.stdout.readline().decode()
                    if not line.endswith(f' {i*interval} {(i+1)*interval}\n'):
                        raise ValueError(f'wrong acknowledged interval: {line}')
                if graceful:
                    child.terminate()
                    if child.wait(timeout=15):
                        raise ValueError('shutdown failed')
                else:
                    child.kill()
                    child.wait(timeout=10)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()

    def query(cmd):
        return sp.check_output([RECORDER, cmd, camera, '0', str(frames * 100)],
                               text=True, timeout=20)

    before = query('coverage')
    sp.run([RECORDER, 'recover', camera], check=True, stdout=sp.DEVNULL, timeout=20)
    verified = query('verify')
    rows = verified.splitlines()
    kept = [row for row in rows if row.startswith('fragment ')]
    committed = [row for row in before.splitlines() if row.startswith('fragment ')]
    if len(committed) < wait_for or kept[:len(committed)] != committed:
        raise ValueError('acknowledged footage lost')
    if graceful:
        # A graceful drain must close the short final GOP and index it
        # before exit, without relying on a subsequent recovery command.
        if before != verified or len(kept) != (frames+gop*10-1)//(gop*10):
            raise ValueError(f'incomplete graceful shutdown: {before} then {verified}')
        saved = frames
    else:
        saved = len(kept) * gop * 10
    gap = [] if saved == frames else [f'unknown {saved*100}..{frames*100} ms']
    if saved > frames or rows != kept + gap:
        raise ValueError(f'gap mismatch: {rows}')
    # A kill can legitimately leave unindexed bytes or a header-only file.
    # Validate every published range independently of that unfinished tail.
    actual = []
    for i, row in enumerate(kept):
        _, path, header, pos, size, start, end = row.split()
        stop = min((i+1)*interval, frames*100) if graceful else (i+1)*interval
        if int(start) != i*interval or int(end) != stop:
            raise ValueError(f'non-contiguous prefix: {row}')
        actual.extend(fragment_pictures(camera/path, int(header), int(pos), int(size),
                                        root/'extract.mp4', {}))
    if actual != expected[:saved]:
        raise ValueError('recovered playback differs from original')
    print(json.dumps(dict(graceful=graceful, gop_seconds=gop, source_frames=frames, rotation=rotation, waited_for=wait_for,
                          committed_frames=frames if graceful else len(committed)*gop*10, recovered_frames=saved,
                          unknown_tail_ms=(frames-saved)*100)), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--gop', type=int, choices=(1,2), default=2)
    parser.add_argument('--trials', type=int, default=12)
    parser.add_argument('--graceful', action='store_true', help='require SIGTERM to save all submitted frames')
    parser.add_argument('--seed', type=int, default=37)
    args = parser.parse_args()
    if args.trials < 1:
        parser.error('trials must be positive')
    rng = random.Random(args.seed)
    with tempfile.TemporaryDirectory(dir=ROOT/'target') as tmp:
        src = Path(tmp)/'input.ts'
        fixture(src, 'sd', 16, args.gop)
        data = src.read_bytes()
        packets = json.loads(sp.check_output(['ffprobe','-v','error','-select_streams','v:0',
            '-show_packets','-show_entries','packet=pos,pts','-of','json',src],timeout=15))['packets']
        expected = pictures(src, {})
        if len(expected) != 160 or [int(p['pts']) for p in packets] != list(range(0, 1440000, 9000)):
            raise ValueError('unexpected source clock')
        for trial in range(args.trials):
            frames = rng.randrange(47, 160)
            wait_for = rng.randint(1, (frames-6)//20)
            end = int(packets[frames]['pos'])
            if end % 188 or end <= 0:
                raise ValueError('expected a complete MPEG-TS packet boundary')
            folder = Path(tmp)/str(trial)
            folder.mkdir()
            # Hold acknowledged time and file duration constant across GOPs.
            scale = 2 // args.gop
            interrupt(folder, data[:end], expected, frames, wait_for*scale,
                      rng.choice([2,3,30])*scale, args.gop, args.graceful)
