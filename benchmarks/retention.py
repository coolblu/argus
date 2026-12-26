"""Compare hypothetical retention decisions on a disposable encoded scene. Never delete media."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess as sp
import tempfile

from detectors import COCO, cv2, detector, iou
from media import RECORDER, ROOT
from shadow import EVENTS, observations, preview_boxes, record, sample_ticks, source


def triggers(trace):
    # Compare to earlier observations only. Consume a track once per tick.
    previous = []
    singles, confirmed = set(), set()
    for tick in sample_ticks(trace, 10, True):
        _, boxes = trace[tick]
        previous = [(t, box) for t, box in previous if tick-t <= 10]
        current = []
        for box in sorted(boxes, key=lambda b: -b[4]):
            if box[4] < 0.25 or box[5] not in COCO:
                continue
            singles.add(tick)
            candidates = ((iou(box, old), i) for i, (_, old) in enumerate(previous)
                          if box[5] == old[5])
            similarity, match = max(candidates, default=(0, None))
            if similarity >= 0.30:
                confirmed.add(tick)
                previous.pop(match)
            current.append((tick, box))
        previous.extend(current)
    motion = {t for t, (moving, _) in enumerate(trace) if moving}
    return {'single': singles, 'confirmed': confirmed, 'motion_or_confirmed': motion | confirmed}


def retained(ticks, length, unknown):
    # Preserve blind intervals too. Pad each 100 ms trigger by 1 s on either side.
    return {t//20 for hit in ticks | unknown
            for t in range(max(0, hit-10), min(length, hit+11))}


def fragments(root, seconds):
    report = sp.check_output([RECORDER, 'verify', root/'cam', '0', str(seconds*1000)],
                             text=True, timeout=120)
    chunks = []
    for row in report.splitlines():
        tag, name, header, _, size, start, end = row.split()
        if tag != 'fragment' or int(start) != 2000*len(chunks) or int(end)-int(start) != 2000:
            raise ValueError(row)
        chunks.append((root/'cam'/name, int(header), int(size)))
    if len(chunks)*2 != seconds:
        raise ValueError('incomplete timeline')
    return chunks


def cost(chunks, keep, events):
    files = {chunks[i][0]: chunks[i][1] for i in keep}
    missed = [sum(t//20 not in keep for t in range(a, b)) for a, b, _ in events]
    return dict(kept_fragments=sorted(keep), missed_frames_by_event=missed,
                kept_bytes=sum(files.values())+sum(chunks[i][2] for i in keep),
                whole_file_bytes=sum(p.stat().st_size for p in files),
                original_bytes=sum(p.stat().st_size for p in {row[0] for row in chunks}))


def run(folder, root):
    seconds = 24
    path = root/'scene.ts'
    source(folder, path, seconds)
    previews = {}
    paths = record(root, path, seconds, previews)
    before = {p: hashlib.sha256(p.read_bytes()).digest() for p in paths}
    chunks = fragments(root, seconds)
    for model in ('nano', 'v26n'):
        detect = detector(folder, model, 'ort')
        trace = list(observations(paths, detect))
        if len(trace) != seconds*10:
            raise ValueError('missing observations')
        policies = triggers(trace)
        policies['preview_only'] = {tick for tick, boxes in preview_boxes(previews, detect)
                                    if any(b[4] >= 0.25 and b[5] in COCO for b in boxes)}
        for policy, ticks in policies.items():
            keep = retained(ticks, len(trace), set())
            print(json.dumps(dict(model=model, policy=policy, triggers=len(ticks),
                                  **cost(chunks, keep, EVENTS))))
    if before != {p: hashlib.sha256(p.read_bytes()).digest() for p in paths}:
        raise ValueError('media changed during shadow analysis')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    args = parser.parse_args()
    cv2.setNumThreads(1)
    with tempfile.TemporaryDirectory(dir=ROOT/'target') as tmp:
        run(args.folder, Path(tmp))
