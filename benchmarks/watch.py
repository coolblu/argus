"""Pace synthetic camera feeds into independent Argus Unix socket workers."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import ctypes
import json
import os
from pathlib import Path
import re
import signal
import socket
import sqlite3
import sys
import subprocess as sp
import tempfile
import time

from media import FF, PROFILES, RECORDER, ROOT, cpu, fixture, memory, pictures


def boundaries(path, seconds, fps, *, alternate=False):
    # Byte pacing is biased toward quiet stretches in a variable-rate encode.
    args = ['ffprobe', '-v', 'error', '-select_streams', 'v:0', '-show_packets',
            '-show_entries', 'packet=pts,pos,duration,size', '-of', 'json', path]
    packets = json.loads(sp.check_output(args, timeout=max(20, seconds//10)))['packets']
    ends = [int(p['pos']) for p in packets[1:]] + [path.stat().st_size]
    duration = 90000//fps
    if (len(packets) != seconds*fps or any((p['pts'], p['duration']) != (duration*i, duration)
                                     for i, p in enumerate(packets))
            or any(b <= a or b % 188 for a, b in zip([0]+ends[:-1], ends))):
        raise ValueError('expected complete fixed-rate TS without reordering')
    if alternate:
        # A frozen source alone doesn't guarantee a cheap predicted tail.
        for tick in range(0, len(packets), 2*fps):
            sizes = [int(p['size']) for p in packets[tick:tick+2*fps]]
            quiet = tick % (4*fps) == 0
            if (sizes[0] > sum(sizes[1:])) != quiet:
                raise ValueError(f'expected alternating keyframe sizes at {tick//fps}s')
    return ends


def pace(stream, src, seconds, start, positions, arrivals, first=0, stop=None):
    # Pace at each frame boundary when known, otherwise by 100 ms byte slices.
    stream.settimeout(60)
    packets = os.fstat(src.fileno()).st_size // 188
    steps = len(positions) if positions is not None else seconds * 10
    worst = 0
    for tick in range(first+1, (steps if stop is None else stop)+1):
        deadline = start + tick * seconds / steps
        time.sleep(max(0, deadline - time.monotonic()))
        end = positions[tick-1] if positions is not None else (packets * tick // steps) * 188
        stream.sendall(src.read(end - src.tell()))
        sent = time.monotonic()
        if arrivals is not None:
            arrivals.append(sent)
        worst = max(worst, sent - deadline)
    return worst


def feed(server, path, seconds, start, positions=None, arrivals=None):
    with server.accept()[0] as stream, path.open('rb') as src:
        worst = pace(stream, src, seconds, start, positions, arrivals)
    # A new connection proves the muxer drained its close events before shutdown.
    server.settimeout(60)
    with server.accept()[0]:
        return worst


def kill_service(worker):
    # Linux otherwise reparents the muxer and decoder to PID 1. Reap them
    # here so their CPU is counted and a minimal container init needn't wait.
    set_subreaper, get_subreaper = 36, 37
    previous = ctypes.c_int()
    prctl = ctypes.CDLL(None, use_errno=True).prctl
    if (prctl(get_subreaper, ctypes.byref(previous), 0, 0, 0)
            or prctl(set_subreaper, 1, 0, 0, 0)):
        raise OSError(ctypes.get_errno(), 'cannot adopt recorder children')
    try:
        os.killpg(worker.pid, signal.SIGKILL)
        if worker.wait(timeout=10) != -signal.SIGKILL:
            raise ValueError('recorder exited before the interruption')
        while True:
            try:
                os.waitpid(-worker.pid, 0)
            except ChildProcessError:
                break
    finally:
        if prctl(set_subreaper, previous.value, 0, 0, 0):
            raise OSError(ctypes.get_errno(), 'cannot restore subreaper setting')


def interrupt(root, workers, server, path, seconds, start, positions, cut):
    # Stall the last admission in the first file. The service has one closed
    # group on disk and the next one still in flight when we kill it.
    camera = root / '0'
    fps = len(positions) // seconds
    end = (cut+1)*1000

    def coverage():
        return sp.check_output([RECORDER, 'coverage', camera, '0', str(end)],
                               text=True, timeout=15).splitlines()

    with server.accept()[0] as stream, path.open('rb') as src:
        lag = pace(stream, src, seconds, start, positions, None, stop=(cut-1)*fps)
        with closing(sqlite3.connect(camera/'archive/index.sqlite')) as lock:
            lock.execute('BEGIN IMMEDIATE')
            before = coverage()
            if len(before) != cut//2 or before[-1] != f'unknown {(cut-2)*1000}..{end} ms':
                raise ValueError(f'expected committed prefix before interruption: {before[-2:]}')
            lag = max(lag, pace(stream, src, seconds, start, positions, None,
                                (cut-1)*fps, (cut+1)*fps))
            began = time.monotonic()
            worker = workers[0]
            kill_service(worker)
    if coverage() != before:
        raise ValueError('uncommitted bytes visible or acknowledged footage lost after kill')
    with (root/'0.log').open('ab') as log:
        workers[0] = sp.Popen(worker.args, stdout=log, stderr=log, process_group=0)
    with server.accept()[0] as stream, path.open('rb') as src:
        after = coverage()
        restart_ms = round((time.monotonic() - began)*1000, 2)
        if (after[:-2] != before[:-1] or after[-1] != f'unknown {cut*1000}..{end} ms'
                or not after[-2].endswith(f' {(cut-2)*1000} {cut*1000}')):
            raise ValueError(f'restart failed to recover the pending group: {after[-3:]}')
        # This synthetic producer can replay from the previous IDR. Include
        # the PAT and PMT which FFmpeg writes immediately before each IDR.
        frame = cut*fps
        offset = positions[frame-1] - 2*188
        src.seek(offset)
        for pid in (0, 4096):
            packet = src.read(188)
            if packet[0] != 0x47 or int.from_bytes(packet[1:3], 'big') & 8191 != pid:
                raise ValueError('fixture is missing its transport tables')
        src.seek(offset)
        replay = pace(stream, src, seconds, start, positions, None, frame, frame+fps)
        lag = max(lag, pace(stream, src, seconds, start, positions, None, frame+fps))
    with server.accept()[0]:
        return lag, dict(killed_at_s=cut+1, recovered_ms=2000, replayed_frames=fps,
                         restart_and_query_ms=restart_ms, replay_lag_s=round(replay, 3))


def fragment_pictures(path, header, offset, size, scratch, cache):
    with path.open('rb') as f:
        init = f.read(header)
        f.seek(offset)
        body = f.read(size)
    if len(init) != header or len(body) != size:
        raise ValueError('incomplete indexed range')
    scratch.write_bytes(init + body)
    return pictures(scratch, cache)


def archive_playback(folder, query, fragments, seconds, cache):
    rows = query.splitlines()
    files, actual = [], []
    gaps = [row for row in rows if row.startswith('unknown ')]
    if gaps:
        raise ValueError(f'{folder.name} missing footage: {gaps}')
    if len(rows) != seconds // 2:
        raise ValueError(f'unexpected fragment count: {query[-500:]}')
    scratch = folder.parent / 'extracted.mp4'
    for i, row in enumerate(rows):
        label, name, header, pos, size, start, end = row.split()
        if label != 'fragment' or int(start) != 2000*i or int(end) != 2000*(i+1):
            raise ValueError(f'wrong interval {row}')
        path = folder / name
        if i % fragments == 0:
            files.append(path)
            offset = int(header)
        if path != files[-1] or int(pos) != offset:
            raise ValueError(f'noncontiguous range {row}')
        actual.extend(fragment_pictures(path, int(header), offset, int(size), scratch, cache))
        offset += int(size)
        if (i+1) % fragments == 0 or i+1 == len(rows):
            if offset != path.stat().st_size:
                raise ValueError(f'unindexed bytes in {name}')
    if set(files) != set((folder/'archive').glob('*.mp4')):
        raise ValueError('unexpected archive files')
    if actual != [frame for path in files for frame in pictures(path, cache)]:
        raise ValueError('stand-alone fragment playback disagrees with full file')
    return actual, len(files)


def scrub_prefix(root, profiles, seconds, start):
    checked = {}
    before = cpu()
    for key in sorted(set(profiles)):
        i = profiles.index(key)
        began = time.monotonic()
        report = sp.check_output([RECORDER, 'verify', root/str(i), '0', str(seconds*1000)],
                                 text=True, timeout=180)
        checked[i] = report.splitlines()
        print(f'{key} scrub finished at {time.monotonic()-start:.2f}s '
              f'in {time.monotonic()-began:.2f}s', file=sys.stderr)
    return checked, cpu() - before


def capture(root, profiles, seconds, stagger, segment, fragments, scrub_seconds=0, sample_dir=None,
            adaptive=False, fixtures=None, arrivals=None, service=False, restart=False,
            alternate=False, poll_seconds=0.5):
    options = ['--archive-fragments', str(fragments)] if fragments else ['--segment-seconds', str(segment)]
    inputs, positions = {}, {}
    for key in sorted(set(profiles)):
        if fixtures is not None:
            inputs[key], positions[key] = fixtures[key]
            continue
        short = root / f'{key}.ts'
        fixture(short, key, 4, quiet_first=alternate)
        long = root / f'{key}-loop.ts'
        sp.run(FF + ['-stream_loop', str(seconds // 4 - 1), '-i', short,
                     '-c', 'copy', '-mpegts_copyts', '1', long], check=True, timeout=60)
        inputs[key] = long
        if restart or alternate:
            positions[key] = boundaries(long, seconds, PROFILES[key][2], alternate=alternate)
    if service:
        if not fragments or sample_dir:
            raise ValueError('serve requires an archive without a sample socket')
        (root / '.argus-volume').write_text('benchmark')
        config = root / 'recorder.conf'
        config.write_text(f'volume_id=benchmark\nreserve_mib=256\nmax_used_mib=1099511627776\n'
                          f'archive_fragments={fragments}\nidle_ms=30000\n')
        (root / 'run').mkdir()
    servers, workers, futures = [], [], []
    peak = 0
    before = cpu()
    try:
        for i in range(len(profiles)):
            if service:
                (root / str(i)).mkdir(mode=0o700)
                run = root / 'run' / str(i)
                run.mkdir(mode=0o700)
                address = run / 'source.sock'
                command = [RECORDER, 'serve', str(i), config, root, root / 'run']
            else:
                address = root / f'{i}.sock'
                option = "--adaptive-socket" if adaptive else "--sample-socket"
                preview = [option, sample_dir / f"{i}.sock"] if sample_dir else []
                command = [RECORDER, 'watch', root / str(i), address,
                           '--idle-ms', '30000', *options, *preview]
            server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            server.bind(str(address))
            server.listen()
            server.settimeout(30)
            servers.append(server)
            with (root / f'{i}.log').open('wb') as log:
                workers.append(sp.Popen(command, stdout=log, stderr=log, process_group=0))
        start = time.monotonic() + 1
        scrub = None
        live = {}
        extra_cpu = 0
        with ThreadPoolExecutor(max_workers=len(workers)+1) as pool:
            for i, (server, key) in enumerate(zip(servers, profiles, strict=True)):
                if restart and i == 0:
                    crash = pool.submit(interrupt, root, workers, server, inputs[key], seconds,
                                        start, positions[key], fragments*2)
                    futures.append(crash)
                    continue
                offset = 2 * i / len(profiles) if stagger else 0
                futures.append(pool.submit(feed, server, inputs[key], seconds, start + offset,
                                           positions.get(key), arrivals[i] if arrivals is not None else None))
            while not all(f.done() for f in futures):
                peak = max(peak, memory({p.pid for p in workers}))
                if scrub_seconds and scrub is None and time.monotonic()-start >= scrub_seconds:
                    if all((root/f'{i}.log').read_text().count('verified archive/') >= scrub_seconds//2
                           for i in range(len(profiles))):
                        scrub = pool.submit(scrub_prefix, root, profiles, scrub_seconds, start)
                if restart:
                    time.sleep(0.04)
                else:
                    time.sleep(poll_seconds)
            if restart:
                lag, recovery = crash.result()
                lag = max([lag] + [f.result() for f in futures[1:]])
            else:
                lag = max(f.result() for f in futures)
            if scrub_seconds:
                if scrub is None or not scrub.done():
                    raise ValueError('live scrub did not finish during capture')
                live, extra_cpu = scrub.result()
        for worker in workers:
            worker.terminate()
        failures = []
        for i, worker in enumerate(workers):
            code = worker.wait(timeout=60)
            if code:
                log = (root / f'{i}.log').read_text()
                failures.append(f'camera {i} exited {code}: {log[-1200:]}')
        if failures:
            raise RuntimeError('\n'.join(failures))
        elapsed = time.monotonic() - start
        used = cpu() - before
    finally:
        for s in servers:
            s.close()
        for worker in workers:
            if worker.poll() is None:
                worker.kill()
                worker.wait()
    timings, cache = [], {}
    queue_full = 0
    references = {key: pictures(path, cache, timeout=max(90, seconds)) for key, path in inputs.items()}
    names = [f'hour-{t//3600:06}/{t*1000}-{min(t+segment, seconds)*1000}.mp4'
             for t in range(0, seconds, segment)]
    frames = files = total = 0
    for i, key in enumerate(profiles):
        log = (root / f'{i}.log').read_text()
        report = re.search(r'verification peak wait_ms=(\d+) total_ms=(\d+)', log)
        if report is None:
            raise ValueError(f'camera {i}: missing verification timings: {log[-800:]}')
        timings.append(tuple(map(int, report.groups())))
        queue_full += log.count('verification queue full')
        query = sp.check_output([RECORDER, 'coverage', root / str(i), '0',
                                 str(seconds * 1000)], text=True, timeout=15)
        if i in live and live[i] != query.splitlines()[:scrub_seconds//2]:
            raise ValueError(f'live scrub differed from final coverage on {key}')
        if fragments:
            if restart:
                scrubbed = sp.check_output([RECORDER, 'verify', root / str(i), '0',
                                            str(seconds*1000)], text=True, timeout=max(60, seconds))
                if scrubbed != query:
                    raise ValueError(f'camera {i} integrity check disagrees with coverage')
                total += sum(p.stat().st_size for p in (root/str(i)/'archive').glob('*.mp4'))
            actual, count = archive_playback(root/str(i), query, fragments, seconds, cache)
            files += count
        elif query.splitlines() != [f'clip {name}' for name in names]:
            raise ValueError(f'camera {i} {key}: {query[-500:]} {log[-800:]}')
        else:
            files += len(names)
            actual = [row for name in names for row in pictures(root / str(i) / name, cache)]
        expected = len(positions[key]) if fixtures is not None else PROFILES[key][2] * seconds
        if actual != references[key] or len(actual) != expected:
            raise ValueError(f'camera {i} {key}: playback differs from original')
        frames += len(actual)
    details = dict(restart=recovery, archive_bytes=total) if restart else {}
    if alternate:
        details['alternate'] = True
    return dict(**details, counts={key: profiles.count(key) for key in sorted(set(profiles))},
                seconds=seconds, stagger=stagger, service=service, segment_seconds=segment,
                archive_fragments=fragments, clips=len(profiles)*len(names), files=files, frames=frames,
                elapsed_with_drain_s=round(elapsed, 3), worker_cpu_s=round(used-extra_cpu, 3),
                live_scrub_s_per_profile=scrub_seconds, scrub_cpu_s=round(extra_cpu,3),
                peak_pss_mib=round(peak/1024, 1), worst_send_lag_s=round(lag, 3),
                queue_full=queue_full, max_queue_ms=max(t[0] for t in timings),
                max_close_to_verified_ms=max(t[1] for t in timings))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--seconds', type=int, default=12)
    parser.add_argument('--segment-seconds', type=int, default=2)
    parser.add_argument('--archive-fragments', type=int, default=0)
    parser.add_argument('--service', action='store_true', help='run serve with storage guards and health')
    parser.add_argument('--restart', action='store_true',
                        help='kill one service under index contention and replay the unfinished group')
    parser.add_argument('--alternate', action='store_true',
                        help='alternate two seconds of a still scene with two seconds of movement')
    parser.add_argument('--binary', type=Path, default=RECORDER)
    parser.add_argument('--directory', type=Path, default=ROOT / 'target')
    parser.add_argument('--scrub-seconds', type=int, default=0)
    parser.add_argument('--stagger', action='store_true', help='spread starts over a two-second GOP')
    parser.add_argument('--counts', type=int, nargs=3, default=[1, 1, 1], metavar=('SD','HD','HEVC'))
    args = parser.parse_args()
    RECORDER = args.binary.resolve(strict=True)
    if args.restart and (not args.service or args.archive_fragments < 2
                         or args.seconds < 2*args.archive_fragments+4):
        parser.error('restart needs --service, at least two fragments and four seconds after rotation')
    if args.scrub_seconds and (not args.archive_fragments or args.scrub_seconds % 2
                               or not 0 < args.scrub_seconds < args.seconds):
        parser.error('use an even positive archive prefix shorter than the capture')
    if args.archive_fragments < 0 or (args.archive_fragments and args.segment_seconds != 2):
        parser.error('archive mode uses the two-second source GOP')
    if args.segment_seconds < 2 or args.segment_seconds % 2:
        parser.error('this fixture needs a multiple of its two-second GOP')
    if min(args.counts) < 0 or not sum(args.counts) or args.seconds <= 0 or args.seconds % 4:
        parser.error('use nonnegative camera counts and a positive multiple of four seconds')
    cameras = [key for key,n in zip(PROFILES,args.counts,strict=True) for _ in range(n)]
    with tempfile.TemporaryDirectory(dir=args.directory) as tmp:
        print(json.dumps(capture(Path(tmp), cameras, args.seconds, args.stagger, args.segment_seconds,
                                 args.archive_fragments, args.scrub_seconds, service=args.service,
                                 restart=args.restart, alternate=args.alternate)))
