"""Read-only retention experiment for complete, synthetic 10 Hz archives. See vision.md#retention."""
import argparse
import hashlib
from itertools import groupby
import json
from pathlib import Path
import tempfile

from detectors import cv2, detector, np
from home import SCENES, SHORT, downsample, review
from media import pictures
from refine import refine, revisit
from retention import cost, fragments, retained
from scenes import EVENTS, SECONDS, fixture, triggered
from shadow import preview_boxes, record


def plans(count, reports):
    """A missing analysis report holds the entire two-second fragment."""
    objects, motion = set(), set()
    for i, (hits, movement) in reports.items():
        if not 0 <= i < count or any(t//20 != i for t in hits | movement):
            raise ValueError('report time outside its fragment')
        objects.update(hits)
        motion.update(movement)
    unknown = set(range(count)) - reports.keys()
    hold = {t for i in unknown for t in range(i*20, i*20+20)}
    by_object = unknown | {t//20 for t in objects}
    by_motion = unknown | {t//20 for t in motion}
    either = by_object | by_motion
    # An opening sample can be the only trigger in two seconds of occupancy.
    context = {j for i in either for j in range(max(i-1, 0), min(i+2, count))}
    return dict(object=by_object, motion=by_motion, either=either,
                padded=retained(objects | motion, count*20, hold), context=context)


def replay(chunks, keep, cache):
    """Copy selected native ranges into disposable MP4s and decode before returning."""
    total, frames = 0, []
    with tempfile.TemporaryDirectory() as tmp:
        sample = Path(tmp) / 'sparse.mp4'
        for path, rows in groupby(enumerate(chunks), key=lambda row: row[1][0]):
            parts = list(rows)
            header = parts[0][1][1]
            if not any(i in keep for i, _ in parts):
                continue
            with path.open('rb') as source, sample.open('wb') as out:
                out.write(source.read(header))
                for i, (_, init, size) in parts:
                    if init != header:
                        raise ValueError('inconsistent initialization length')
                    if i in keep:
                        out.write(source.read(size))
                    else:
                        source.seek(size, 1)
                if source.tell() != path.stat().st_size:
                    raise ValueError('expected a complete, contiguous archive file')
            total += sample.stat().st_size
            frames.extend(pictures(sample, cache))
    return total, frames


def observe(camera, paths, count, detect):
    raw, movement = {}, {}
    with review(camera) as read:
        for i in range(count):
            frames = read(i)
            raw.update(frames)
            movement[i] = set(frames) if len(frames) == 2 else set()
    previews = {t: cv2.cvtColor(np.frombuffer(downsample(f), np.uint8).reshape(270, 320),
                                cv2.COLOR_YUV2BGR_I420) for t, f in raw.items()}
    primary = dict(preview_boxes(previews, detect))
    boxes, _ = refine(primary, previews, raw, detect, 'two-regions')
    extra, _ = revisit(paths, raw, detect)
    for t in extra:
        movement[t//20].add(t)
    reports = {i: (set(), motion) for i, motion in movement.items()}
    for t, results in (boxes | extra).items():
        if triggered(results):
            reports[t//20][0].add(t)
    return reports


def evaluate(root, path, seconds, events, detect):
    chunks = fragments(root, seconds)
    paths = list(dict.fromkeys(p for p, _, _ in chunks))
    before = {p: hashlib.sha256(p.read_bytes()).digest() for p in paths}
    source = pictures(path, {})
    if len(source) != seconds*10 or any(int(r[0]) != i*9000 for i, r in enumerate(source)):
        raise ValueError('expected a complete zero-based 10 Hz source')
    count = len(chunks)
    reports = observe(root/'cam', paths, count, detect)
    choices = plans(count, reports)
    choices['full'] = set(range(count))
    # Withhold two completed reports from the decision stage only.
    delayed = {i: row for i, row in reports.items() if i not in (3, 4)}
    choices['outage'] = plans(count, delayed)['context']
    truth = {t for a, b, _ in events for t in range(a, b)}
    choices['oracle'] = {t//20 for t in truth}
    choices['oracle_padded'] = retained(truth, len(source), set())

    cache, results = {}, {}
    for policy, keep in choices.items():
        byte_count, frames = replay(chunks, keep, cache)
        stats = cost(chunks, keep, events)
        if byte_count != stats['kept_bytes']:
            raise ValueError('physical copy disagrees with estimated storage')
        if frames != [row for t, row in enumerate(source) if t//20 in keep]:
            raise ValueError('sparse replay differs from source timestamps or pixels')
        lost = stats['missed_frames_by_event']
        results[policy] = dict(
            frames=len(frames), whole_lost=sum(n == b-a for n, (a, b, _) in zip(lost, events, strict=True)),
            without_context=sum(any(t//20 not in keep for t in range(max(a-10, 0), min(b+10, len(source))))
                                for a, b, _ in events),
            empty_kept=len(keep - choices['oracle']), **stats)
    if before != {p: hashlib.sha256(p.read_bytes()).digest() for p in paths}:
        raise ValueError('sealed archive changed')
    return dict(seconds=seconds, events=len(events), event_frames=len(truth), policies=results)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    args = parser.parse_args()
    cv2.setNumThreads(1)
    nano = detector(args.folder, 'nano', 'ort')
    for schedule, events in [('visits', EVENTS), ('short', SHORT), ('sparse', [(137, 162, 164)]),
                             ('quiet', [])]:
        for scene in SCENES[:3]:
            with tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                path = root/'input.ts'
                fixture(args.folder, path, scene, events)
                record(root, path, SECONDS)
                row = evaluate(root, path, SECONDS, events, nano)
                print(json.dumps(dict(scene=scene, schedule=schedule, **row)), flush=True)
