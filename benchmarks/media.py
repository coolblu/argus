"""Linux-only, offline media benchmark. See benchmarks/README.md."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import resource
import signal
import subprocess as sp
import tempfile
import time

from reference import require_hosted

require_hosted()
ROOT = Path(__file__).resolve().parents[1]
RECORDER = Path(os.environ.get("ARGUS_RECORDER", ROOT / "target/reference/release/argus-recorder"))
POLL_SECONDS = 0.025
FF = ['ffmpeg', '-nostdin', '-v', 'error', '-xerror']
PROFILES = {
    'sd': ('640x360', 'libx264', 10, '800k'),
    'hd': ('1920x1080', 'libx264', 10, '4M'),
    'hevc': ('1280x720', 'libx265', 15, '1800k'),
}
SEGMENT = ['-f', 'segment', '-segment_time', '2', '-segment_format', 'mp4',
           '-segment_format_options', 'movie_timescale=90000:video_track_timescale=90000']


def fixture(path, profile, seconds, gop_seconds=2, *, quiet_first=False):
    size, encoder, fps, rate = PROFILES[profile]
    flags = (['-x265-params', 'pools=none:frame-threads=1:log-level=error:open-gop=0']
             if encoder == 'libx265' else [])
    source = f'testsrc2=size={size}:rate={fps}:duration={seconds}'
    if quiet_first:
        source += f',tpad=start_mode=clone:start={fps*gop_seconds},trim=end_frame={fps*seconds}'
    # Bitrate control can spend a quiet group refining the same still.
    quality = ['-qp', '22'] if quiet_first else ['-b:v', rate]
    sp.run(FF + ['-f', 'lavfi', '-i', source,
                 '-c:v', encoder, '-preset', 'veryfast', '-threads', '2', *quality,
                 '-g', str(fps * gop_seconds), '-bf', '0', '-sc_threshold', '0', *flags,
                 '-mpegts_copyts', '1', path], check=True, timeout=120)


def pictures(path, cache, timeout=90):
    # Identical artifacts need one decode, even when 50 workers share a fixture.
    with path.open('rb') as video:
        digest = hashlib.file_digest(video, 'sha256').digest()
    if digest not in cache:
        cmd = FF + [
            '-err_detect', 'explode', '-threads', '1', '-copyts', '-i', path,
            '-map', '0:v:0', '-fps_mode', 'passthrough', '-threads', '1',
            '-enc_time_base', '1:90000', '-f', 'framecrc', '-',
        ]
        data = sp.check_output(cmd, timeout=timeout, text=True)
        cache[digest] = [tuple(line.split(',')[2:]) for line in data.splitlines()
                         if line and not line.startswith('#')]
    return cache[digest]


def memory(groups):
    """Sum proportional set size for the worker process groups, including FFmpeg."""
    total = 0
    for name in os.listdir('/proc'):
        if not name.isdigit():
            continue
        try:
            if os.getpgid(int(name)) in groups:
                with open(f'/proc/{name}/smaps_rollup') as fields:
                    total += next((int(s.split()[1]) for s in fields if s.startswith('Pss:')), 0)
        except (FileNotFoundError, ProcessLookupError):
            continue  # The worker may finish mid-sample.
    return total


def cpu():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def measure(jobs):
    before = cpu()
    start = time.monotonic()
    processes = []
    peak = 0
    try:
        for cmd, src in jobs:
            with src.open('rb') as stream:
                processes.append(sp.Popen(cmd, stdin=stream, stdout=sp.DEVNULL, process_group=0))
        while True:
            if time.monotonic() - start > 180:
                raise TimeoutError('batch exceeded 180s')
            alive = [p for p in processes if p.poll() is None]
            if not alive:
                break
            peak = max(peak, memory({p.pid for p in alive}))
            time.sleep(POLL_SECONDS)
        elapsed = time.monotonic() - start
        used = cpu() - before
        for p in processes:
            if p.returncode:
                raise sp.CalledProcessError(p.returncode, p.args)
        return dict(cpu_s=round(used, 4), wall_s=round(elapsed, 3),
                    sampled_peak_pss_mib=round(peak / 1024, 1) if peak else None)
    finally:
        for p in processes:
            if p.poll() is None:
                try:
                    os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                p.wait()


def batch(folder, mode, sources, expected, cache, probe):
    jobs, outputs = [], []
    for i, source in enumerate(sources):
        dest = folder / str(i)
        dest.mkdir()
        outputs.append(dest)
        if mode == 'record':
            command = [RECORDER, 'record', dest]
        elif mode in ('library', 'rust'):
            command = [probe / mode, source, dest / 'clip.mp4']
        elif mode == 'cli-mp4':
            command = FF + ['-copyts', '-i', source, '-map', '0:v:0', '-c', 'copy', dest / 'clip.mp4']
        else:
            pace = ['-readrate', '1', '-readrate_initial_burst', '0.001'] if mode == 'paced' else []
            command = FF + ['-copyts', *pace, '-f', 'mpegts', '-i', 'pipe:0',
                            '-map', '0:v:0', '-c:v', 'copy']
            if mode == 'copy':
                command += ['-movflags', '+faststart', dest / 'clip.mp4']
            else:
                command += [*SEGMENT, dest / '%05d.mp4']
        jobs.append((command, source))
    stats = measure(jobs)
    total = files = 0
    for source, dest in zip(sources, outputs, strict=True):
        clips = sorted(dest.glob('*.mp4'))
        per_segment = 2 * PROFILES[source.stem][2]
        count = (len(expected[source]) + per_segment - 1) // per_segment
        if len(clips) != (count if mode in ('segment', 'paced') else 1):
            raise ValueError(f'{mode} {source}: unexpected segment count {len(clips)}')
        rows = []
        for clip in clips:
            frames = pictures(clip, cache)
            if not frames:
                raise ValueError(f'empty recording {clip}')
            rows.extend(frames)
            total += clip.stat().st_size
            files += 1
        if rows != expected[source]:
            raise ValueError(f'{mode} {source}: frame or timestamp mismatch, {len(rows)} pictures')
    return dict(**stats, files=files, output_bytes=total,
                frames=sum(len(expected[s]) for s in sources))


def run(args, root):
    cache, expected, fixtures = {}, {}, {}
    profiles = list(PROFILES) if args.profile == 'mix' else [args.profile]
    for key in profiles:
        ts = root / f'{key}.ts'
        fixture(ts, key, args.seconds)
        source = ts
        if args.probe:
            source = ts.with_suffix('.mp4')
            sp.run(FF + ['-copyts', '-i', ts, '-c', 'copy', source], check=True)
        frames = pictures(ts, cache)
        count = args.seconds * PROFILES[key][2]
        if len(frames) != count or any(int(f[0]) != i * 90000 // PROFILES[key][2]
                                       for i, f in enumerate(frames)):
            raise ValueError('bad synthetic source')
        fixtures[key] = source
        expected[source] = frames
    if args.probe:
        modes = ['cli-mp4', 'library', 'rust']
    elif args.paced:
        modes = ['paced']
    else:
        modes = ['copy', 'segment']
        if args.profile in ('sd', 'hd'):
            modes.append('record')
    for n in args.counts:
        sources = [fixtures[profiles[i % len(profiles)]] for i in range(n)]
        for trial in range(args.repeat):
            rotate = trial % len(modes)
            for mode in modes[rotate:] + modes[:rotate]:
                with tempfile.TemporaryDirectory(dir=root) as tmp:
                    row = batch(Path(tmp), mode, sources, expected, cache, args.probe)
                print(json.dumps(dict(mode=mode, profile=args.profile, seconds=args.seconds,
                      streams=n, trial=trial+1, input_bytes=sum(s.stat().st_size for s in sources),
                      **row)), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--counts', nargs='+', type=int, default=[1, 16, 22, 30, 40, 50])
    parser.add_argument('--seconds', type=int, default=6)
    parser.add_argument('--profile', choices=[*PROFILES, 'mix'], default='hd')
    parser.add_argument('--repeat', type=int, default=1)
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--paced', action='store_true')
    group.add_argument('--probe', type=Path)
    options = parser.parse_args()
    if options.seconds < 2 or min(options.counts) < 1 or options.repeat < 1:
        parser.error('need at least two seconds, one stream and one repetition')
    if options.probe and options.profile not in ('hd', 'sd'):
        parser.error('the MP4 probe accepts only H.264')
    with tempfile.TemporaryDirectory(dir=ROOT / 'target') as directory:
        run(options, Path(directory))
