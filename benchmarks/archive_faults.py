"""Linux archive failures with real disk writes and local synthetic footage."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from pathlib import Path
import json
import os
import resource
import signal
import sqlite3
import socket
import subprocess as sp
import tempfile

from media import RECORDER, ROOT, fixture, pictures
from watch import archive_playback


def limited_file(root):
    source = root/'source.ts'
    fixture(source, 'sd', 8)
    address = root/'source.sock'
    camera = root/'cam'
    limit = 250_000
    with socket.socket(socket.AF_UNIX) as server, (root/'log').open('wb') as log:
        server.settimeout(15)
        server.bind(str(address))
        server.listen()
        # Force write(2) to report EFBIG instead of terminating by signal.
        old = signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
        try:
            worker = sp.Popen([RECORDER,'watch',camera,address,'--archive-fragments','30'],
                              restore_signals=False, stdout=log, stderr=log)
        finally:
            signal.signal(signal.SIGXFSZ, old)
        try:
            with server.accept()[0] as conn:
                resource.prlimit(worker.pid, resource.RLIMIT_FSIZE, (limit, limit))
                conn.settimeout(15)
                conn.sendall(source.read_bytes())
            code = worker.wait(timeout=20)
        finally:
            if worker.poll() is None:
                worker.kill()
                worker.wait()
    report = (root/'log').read_text()
    if code == 0 or 'File too large' not in report:
        raise ValueError(f'write failure went unreported: {code} {report}')
    path, = (camera/'archive').glob('*.mp4')
    if path.stat().st_size != limit:
        raise ValueError('did not exercise a partial write')
    sp.run([RECORDER,'recover',camera],check=True,timeout=20,stdout=sp.DEVNULL)
    lines = sp.check_output([RECORDER,'coverage',camera,'0','8000'],text=True,timeout=20).splitlines()
    row, gap = lines
    _, name, header, pos, size, start, end = row.split()
    if gap != 'unknown 2000..8000 ms' or (start,end)!=('0','2000'):
        raise ValueError(f'unexpected coverage: {lines}')
    data=(camera/name).read_bytes()
    clip = root/'prefix.mp4'
    clip.write_bytes(data[:int(header)]+data[int(pos):int(pos)+int(size)])
    if pictures(clip,{}) != pictures(source,{})[:20]:
        raise ValueError('previously committed fragment changed')
    print(json.dumps(dict(limit=limit, exit_code=code, matching_prefix_frames=20, gap=gap)))


def send(stream, data):
    with stream:
        stream.settimeout(15)
        stream.sendall(data)


def slow_index(root):
    # Hold the first index lock through the second camera's entire capture.
    # Synchronize on backpressure and reconnect rather than a guessed delay.
    source = root/'burst.ts'
    fixture(source, 'sd', 12)
    data = source.read_bytes()
    original = pictures(source,{})
    slow, healthy = root/'slow', root/'healthy'
    with ExitStack() as stack, ThreadPoolExecutor(2) as pool:
        servers, workers, streams = {}, {}, {}
        try:
            for camera in (slow, healthy):
                server = stack.enter_context(socket.socket(socket.AF_UNIX))
                servers[camera] = server
                server.settimeout(15)
                address = str(camera.with_suffix('.sock'))
                server.bind(address)
                server.listen()
                workers[camera] = sp.Popen([RECORDER,'watch',camera,address,
                    '--archive-fragments','30','--queue','1'],
                    stdout=sp.DEVNULL,stderr=sp.PIPE,text=True)
                streams[camera] = server.accept()[0]
            db = sqlite3.connect(slow/'archive/index.sqlite')
            stack.callback(db.close)
            db.execute('BEGIN IMMEDIATE')
            waiting = pool.submit(send,streams[slow],data)
            for line in workers[slow].stderr:
                if 'verification queue full' in line:
                    break
            else:
                raise RuntimeError('no backpressure')
            send(streams[healthy],data)
            with servers[healthy].accept()[0]:
                workers[healthy].terminate()
                if workers[healthy].wait(timeout=15):
                    raise RuntimeError('healthy recorder failed')
            def coverage(camera):
                return sp.check_output([RECORDER,'coverage',camera,'0','12000'],
                                       timeout=10,text=True)
            live = coverage(healthy)
            if len(live.splitlines()) != 6 or coverage(slow) != 'unknown 0..12000 ms\n':
                raise ValueError('isolation or visibility error')
            db.rollback()
            waiting.result(timeout=15)
            with servers[slow].accept()[0]:
                workers[slow].terminate()
                if workers[slow].wait(timeout=15):
                    raise RuntimeError('blocked recorder failed to resume')
            for camera in (slow, healthy):
                actual, count = archive_playback(camera,coverage(camera),30,12,{})
                if len(actual)!=120 or actual!=original or count!=1:
                    raise ValueError(f'lost footage on {camera.name}')
            print(json.dumps(dict(healthy_frames=120, recovered_frames=120,
                                  uncommitted_visible=False)))
        finally:
            for p in workers.values():
                if p.poll() is None:
                    p.kill()
                    p.wait()


def child_muxers(parent):
    for status in Path('/proc').glob('[0-9]*/status'):
        try:
            if f'PPid:\t{parent}\n' not in status.read_text():
                continue
            command = (status.parent/'cmdline').read_bytes().split(b'\0')
            if command[1:2] == [b'mux-worker90k']:
                yield int(status.parent.name)
        except (FileNotFoundError, PermissionError, ProcessLookupError):
            continue


def stalled_mux(root):
    source = root/'freeze.ts'
    fixture(source, 'sd', 8)
    address = root/'freeze.sock'
    camera = root/'freeze'
    with socket.socket(socket.AF_UNIX) as server:
        server.settimeout(12)
        server.bind(str(address))
        server.listen()
        # Give verification time to publish the prefix under CPU contention.
        # The supervisor already allows at least five seconds to drain the muxer.
        with (root/'mux.log').open('wb') as log:
            worker = sp.Popen([RECORDER,'watch',camera,address,'--archive-fragments','30',
                               '--idle-ms','5000'], stdout=sp.PIPE, stderr=log, text=True)
        mux = None
        try:
            with server.accept()[0] as stream:
                stream.settimeout(10)
                stream.sendall(source.read_bytes())
                for start in (0,2000,4000):
                    if not worker.stdout.readline().endswith(f' {start} {start+2000}\n'):
                        raise ValueError('expected committed prefix')
                mux, = child_muxers(worker.pid)
                os.kill(mux,signal.SIGSTOP)
            with server.accept()[0] as retry:
                if 'session stopped: muxer close timeout' not in (root/'mux.log').read_text():
                    raise ValueError('missing evidence of forced muxer timeout')
                if Path(f'/proc/{mux}').exists():
                    raise ValueError('stalled mux was not reaped')
                mux = None
                retry.settimeout(10)
                retry.sendall(source.read_bytes())
            with server.accept()[0]:
                worker.terminate()
                if worker.wait(timeout=10):
                    raise ValueError('supervisor failed')
            lines = sp.check_output([RECORDER,'verify',camera,'0','8000'],text=True,timeout=10)
            if len(lines.splitlines()) != 4 or 'unknown' in lines:
                raise ValueError('source replay failed to restore coverage')
            print(json.dumps(dict(stalled_mux_reaped=True, restored_by_replay_ms=8000)))
        finally:
            if mux and mux in child_muxers(worker.pid):
                os.kill(mux,signal.SIGKILL)
            if worker.poll() is None:
                worker.kill()
                worker.wait()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(dir=ROOT/'target') as directory:
        limited_file(Path(directory))
        slow_index(Path(directory))
        stalled_mux(Path(directory))
