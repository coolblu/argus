"""Compare paced Argus recording with FFmpeg stream copy and decoding."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
from functools import partial
import hashlib
import json
from pathlib import Path
import socket
from statistics import median
import tempfile
import time

from media import FF, POLL_SECONDS, PROFILES, ROOT, fixture, measure, pictures
from watch import boundaries, capture, pace


def send(listener, source, positions, seconds, start):
    with listener.accept()[0] as stream, source.open('rb') as src:
        return pace(stream, src, seconds, start, positions, None)


def ffmpeg(root, profiles, seconds, inputs, *, decode_input):
    decoder = ['-threads', '2', '-err_detect', 'crccheck+explode']
    copies, reads, senders = [], [], []
    with ExitStack() as sockets, ThreadPoolExecutor(max_workers=len(profiles)) as pool:
        for i, key in enumerate(profiles):
            listener = sockets.enter_context(socket.socket(socket.AF_UNIX))
            address = root / f'{i}.sock'
            listener.bind(str(address))
            listener.settimeout(30)
            listener.listen(1)
            clip = root / f'{i}.mp4'
            # wrapped_avframe reports timing without writing a raw pixel buffer.
            timing = [
                '-map', '0:v:0', '-fps_mode', 'passthrough', '-enc_time_base', '1:90000',
                '-c:v', 'wrapped_avframe', '-f', 'framecrc', root / f'{i}.timing',
            ]
            probe = decoder if decode_input else ['-threads', '1']
            command = FF + [
                '-copyts', *probe, '-analyzeduration', '500000', '-f', 'mpegts',
                '-i', f'unix:{address}', '-map', '0:v:0', '-c:v', 'copy', '-flush_packets', '1',
                '-movflags', '+frag_keyframe+delay_moov+default_base_moof+skip_trailer',
                '-movie_timescale', '90000', '-video_track_timescale', '90000', clip,
            ]
            if decode_input:
                command.extend(timing)
            else:
                reads.append((FF + ['-copyts', *decoder, '-i', clip, *timing], Path('/dev/null')))
            copies.append((command, Path('/dev/null')))
            senders.append((listener, *inputs[key]))
        start = time.monotonic() + 1
        pending = [pool.submit(send, *args, seconds, start + 2 * i / len(profiles))
                   for i, args in enumerate(senders)]
        copy = measure(copies)
        finish = time.monotonic() - start
        lag = max(f.result() for f in pending)
    read = measure(reads) if reads else None

    cache = {}
    for i, key in enumerate(profiles):
        expected = pictures(inputs[key][0], cache)
        actual = pictures(root / f'{i}.mp4', cache)
        if actual != expected:
            raise ValueError(f'FFmpeg camera {i}: playback differs from the source')
        timings = (root / f'{i}.timing').read_text().splitlines()
        stamps = [tuple(map(int, line.split(',')[2:4])) for line in timings
                  if line and not line.startswith('#')]
        step = 90000 // PROFILES[key][2]
        if stamps != [(tick, step) for tick in range(0, 90000 * seconds, step)]:
            raise ValueError(f'FFmpeg camera {i}: incomplete or mistimed decode')

    if read is None:
        return dict(cpu_s=copy['cpu_s'], pss_mib=copy['sampled_peak_pss_mib'],
                    finish_s=round(finish, 3), worst_send_lag_s=round(lag, 3))
    peaks = [mode['sampled_peak_pss_mib'] for mode in (copy, read)]
    return dict(copy_cpu_s=copy['cpu_s'], copy_pss_mib=peaks[0], copy_finish_s=round(finish, 3),
                checked_finish_s=round(finish + read['wall_s'], 3),
                checked_cpu_s=round(copy['cpu_s'] + read['cpu_s'], 4),
                checked_pss_mib=max(peaks) if None not in peaks else None,
                worst_send_lag_s=round(lag, 3))


def argus(root, profiles, seconds, inputs):
    result = capture(root, profiles, seconds, stagger=True, segment=2, fragments=seconds // 2,
                     fixtures=inputs, service=True, poll_seconds=POLL_SECONDS)
    return dict(cpu_s=result['worker_cpu_s'], pss_mib=result['peak_pss_mib'] or None,
                finish_s=result['elapsed_with_drain_s'],
                worst_send_lag_s=result['worst_send_lag_s'], queue_full=result['queue_full'],
                max_close_to_verified_ms=result['max_close_to_verified_ms'])


def compare(root, counts, seconds, repeat, decode_input):
    profiles = [p for p, n in zip(PROFILES, counts, strict=True) for _ in range(n)]
    inputs, hashes = {}, {}
    for key in dict.fromkeys(profiles):
        path = root / f'{key}.ts'
        fixture(path, key, seconds)
        inputs[key] = path, boundaries(path, seconds, PROFILES[key][2])
        with path.open('rb') as source:
            hashes[key] = hashlib.file_digest(source, 'sha256').hexdigest()
    frames = sum(len(inputs[key][1]) for key in profiles)
    rows = []
    name = 'ffmpeg_live' if decode_input else 'ffmpeg'
    arms = [(name, partial(ffmpeg, decode_input=decode_input)), ('argus', argus)]
    for trial in range(repeat):
        row = {}
        for name, run in (reversed(arms) if trial % 2 else arms):
            with tempfile.TemporaryDirectory(dir=root) as folder:
                row[name] = run(Path(folder), profiles, seconds, inputs)
        print(json.dumps(dict(trial=trial + 1, frames=frames, **row)), flush=True)
        rows.append(row)
    summary = {}
    for name, series in rows[0].items():
        summary[name] = {}
        for metric in series:
            values = [row[name][metric] for row in rows]
            if metric in ('worst_send_lag_s', 'queue_full', 'max_close_to_verified_ms'):
                summary[name][metric] = max(values)
            else:
                # A process can exit between polls. Never report a missing peak as zero.
                summary[name][metric] = round(median(values), 5) if None not in values else None
    print(json.dumps(dict(counts=counts, seconds=seconds, frames=frames, trials=repeat,
                          source_sha256=hashes, summary=summary)))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--counts', type=int, nargs=3, default=[2, 2, 2], metavar=('SD', 'HD', 'HEVC'))
    parser.add_argument('--seconds', type=int, default=20)
    parser.add_argument('--repeat', type=int, default=4)
    parser.add_argument('--decode-input', action='store_true',
                        help='decode the live FFmpeg input alongside copy instead of reopening the MP4')
    parser.add_argument('--directory', type=Path, default=ROOT / 'target',
                        help='existing scratch directory on the filesystem being measured')
    args = parser.parse_args()
    if min(args.counts) < 0 or not sum(args.counts) or args.repeat < 1:
        parser.error('need nonnegative camera counts, at least one stream and a positive repeat count')
    if args.seconds % 4 or not 4 <= args.seconds <= 120:
        parser.error('use a multiple of four seconds from 4 to 120 within the batch timeout')
    with tempfile.TemporaryDirectory(dir=args.directory) as tmp:
        compare(Path(tmp), args.counts, args.seconds, args.repeat, args.decode_input)
