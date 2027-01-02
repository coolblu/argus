import argparse
import json
import math
import random
import resource
import struct
import subprocess
from pathlib import Path

W, H, N = 48, 27, 160
NEGATIVE = ('idle', 'night', 'exposure', 'flicker', 'pulse', 'rain', 'shake', 'dusk', 'gain')
POSITIVE = ('walk', 'dim', 'far', 'fast', 'approach', 'edge', 'crouch', 'bright', 'blink', 'diagonal', 'backlit', 'reverse', 'thin')
SCENES = NEGATIVE + POSITIVE


def clip(v):
    return min(255, max(0, v))


def sequence(case, rng):
    sky = 34 if case in ('night', 'dim', 'bright') else 134
    noise = 5 if case == 'night' else 2
    base = [clip(sky + x // 2 + 8 * (y // 6) + 22 * ((x // 7 + y // 11) % 2) + rng.randint(-4, 4))
            for y in range(H) for x in range(W)]
    hot = rng.sample(range(W * H), 9)
    lane = rng.randint(3, 14)
    start = rng.randint(48, 55)
    duration = dict(fast=12, blink=3, edge=34, approach=76).get(case, 64)
    for i in range(N):
        shift = 0
        if case in ('exposure', 'bright'):
            shift = (0, 0, 42, 0, -64, 0, 70, 0)[i // 20]
        if case == 'dusk':
            shift = -i // 3
        if case == 'flicker':
            shift = (0, 19, 35, 0, -25, -44)[i % 6]
        delta = int(case == 'shake' and i in (71, 93, 111))
        frame = bytearray(clip(base[y * W + max(x - delta, 0)] + shift + rng.randint(-noise, noise))
                          for y in range(H) for x in range(W))
        if case in ('gain', 'backlit'):
            gain = (1, .74, .9, 1.2)[i // 40]
            frame = bytearray(clip(round(v * gain)) for v in frame)
        if case == 'night':
            for idx in hot:
                frame[idx] = rng.randrange(256)
        if case == 'rain':
            for _ in range(12):
                loc = rng.randrange(W * (H - 1))
                frame[loc] = frame[loc + W] = 220
        if case == 'pulse' and i in (53, 82, 113):
            for y in range(4, 17):
                frame[y * W + 9:y * W + 19] = bytes([240]) * 10
        k = i - start
        moving = case in POSITIVE and 0 <= k < duration
        if moving:
            frac = k / duration
            w, h = dict(far=(2, 3), crouch=(6, 3), fast=(5, 8), approach=(2 + k // 16, 4 + k // 8)).get(case, (4, 9))
            if case == 'reverse':
                frac = 1 - frac
            if case == 'thin':
                w, h = 2, 4
            left = int(1 + frac * (W - w - 2))
            if case == 'approach':
                left = 23 + k // 15
            if case == 'edge':
                left = int(3 * frac) - 2
            if case == 'blink':
                left = 22 + k
            contrast = (17 if case == 'dim' else 65) * (-1 if case in ('crouch', 'approach') else 1)
            top = int((H - h) * frac) if case == 'diagonal' else lane
            for y in range(top, min(top + h, H)):
                for x in range(max(left, 0), min(left + w, W)):
                    pos = y * W + x
                    frame[pos] = clip(frame[pos] + contrast)
        yield frame, moving


def fixtures(seed, rounds):
    scenes, frames = [], bytearray()
    for r in range(rounds):
        for n, case in enumerate(SCENES):
            rng = random.Random((seed * 100 + r) * 100 + n)
            labels = []
            for frame, label in sequence(case, rng):
                frames.extend(frame)
                labels.append(label)
            scenes.append((case, labels))
    return frames, scenes


def quality(scenes, decisions):
    score = dict(hits=0, missed=0, false=0, quiet=0, tp=0, fp=0, tn=0, fn=0)
    delays, details = [], {}
    for i, (case, labels) in enumerate(scenes):
        active = decisions[i * N:(i + 1) * N]
        for j in range(30, N):
            score[('tn', 'fp', 'fn', 'tp')[2 * int(labels[j]) + active[j]]] += 1
        if any(labels):
            detected = [j for j, v in enumerate(active) if v and labels[j]]
            outcome = 'hits' if detected else 'missed'
            if detected:
                delays.append(detected[0] - labels.index(True))
        else:
            outcome = 'false' if any(active[30:]) else 'quiet'
        score[outcome] += 1
        counts = details.setdefault(case, [0, 0])
        counts[0] += outcome in ('hits', 'quiet')
        counts[1] += 1
    score['delay_ms'] = quantile(delays, .5) * 50 if delays else None
    score['delay_p95_ms'] = quantile(delays, .95) * 50 if delays else None
    score['precision'] = round(score['tp'] / max(1, score['tp'] + score['fp']), 5)
    score['recall'] = round(score['tp'] / max(1, score['tp'] + score['fn']), 5)
    score['scenes'] = details
    return score


def quantile(values, q):
    return sorted(values)[math.ceil(q * len(values)) - 1]


def run(cmd, data, period, passes, batch):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    proc = subprocess.run([cmd[0], str(period), str(passes), str(batch), *cmd[1:]],
                          input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu = after.ru_utime + after.ru_stime - before.ru_utime - before.ru_stime
    size = len(data) // (W * H)
    bits = proc.stdout[:size]
    assert set(bits) <= {0, 1}
    times = struct.unpack('<' + str(size // batch * passes) + 'I', proc.stdout[size:])
    return bits, dict(p50_ns=quantile(times, .50), p95_ns=quantile(times, .95),
                      cpu_us_frame=round(cpu * 1e6 / size / (passes + 1), 4),
                      sum_ns=sum(times), calls=len(times))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--seed', type=int, default=3827)
    parser.add_argument('--rounds', type=int, default=3)
    parser.add_argument('--passes', type=int, default=5)
    parser.add_argument('--rust', type=Path, required=True)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--baseline', type=Path)
    args = parser.parse_args()
    if not (1 <= args.rounds <= 24 and 1 <= args.passes <= 200):
        parser.error("use 1–24 rounds and 1–200 passes")
    frames, scenes = fixtures(args.seed, args.rounds)
    commands = {'argus': [args.rust.resolve()]}
    if args.baseline:
        commands['baseline'] = [args.baseline.resolve()]
    for name in ('opencv', 'libyuv', 'cpp', 'energy', 'mog2', 'knn'):
        commands[name] = [args.reference.resolve(), name]
    for name, cmd in commands.items():
        single, per_frame = run(cmd, frames, N, args.passes, 1)
        grouped, per_group = run(cmd, frames, N, args.passes, 40)
        assert single == grouped
        result = dict(name=name, seed=args.seed, rounds=args.rounds, passes=args.passes,
                      frame=per_frame, group=per_group, quality=quality(scenes, single))
        print(json.dumps(result), flush=True)


if __name__ == '__main__':
    main()
