"""Score localized second looks from independently rechecked, native archived pictures."""
import argparse
import json
from pathlib import Path
import subprocess as sp
import tempfile

from detectors import cv2, detector, np
from home import SCENES, SHORT, downsample, metrics, predict, preview, review
from media import FF, ROOT
from scenes import EVENTS, SECONDS, fixture
from shadow import record


def local_changes(mask, max_side, limit, support=None):
    count, labels, stats, _ = cv2.connectedComponentsWithStats(mask)
    # Morphological closing can join a few specks into a large blob.
    cells = stats[:, 4] if support is None else np.bincount(labels[support], minlength=count)
    eligible = [row for i, row in enumerate(stats[1:].tolist(), 1)
                if cells[i] >= 5 and max(row[2], row[3]) <= max_side]
    return sorted(eligible, key=lambda row: -row[4])[:limit]


def changes(previews, paired, limit=1):
    # Compare only neighboring samples. A second picture can also localize
    # the first one in its own completed fragment without a stale reference.
    candidates = {}
    previous = None
    for tick in sorted(previews):
        gray = cv2.cvtColor(previews[tick], cv2.COLOR_BGR2GRAY)
        grid = cv2.resize(gray, (80, 45), interpolation=cv2.INTER_AREA)
        if previous is not None and tick-last <= 20:
            dim = grid.mean() < 85
            mask = (cv2.absdiff(previous, grid) > (10 if dim else 20)).astype(np.uint8)
            mask = cv2.morphologyEx(mask, cv2.MORPH_CLOSE, np.ones((3, 3), np.uint8))
            for x, y, w, h, n in local_changes(mask, 28, limit):
                area = (8*x, 8*y, 8*(x+w), 8*(y+h))
                for t in (tick, last) if paired and tick//20 == last//20 else (tick,):
                    candidates.setdefault(t, []).append((n, area))
        previous, last = grid, tick
    regions = {}
    for t, row in candidates.items():
        # Both neighbors can nominate the same location.
        chosen = []
        for _, area in sorted(row, key=lambda item: -item[0]):
            if not any(inside(area, other) or inside(other, area) for other in chosen):
                chosen.append(area)
            if len(chosen) == limit:
                break
        regions[t] = chosen
    return regions


def inside(box, region):
    x, y, r, b = region
    return x <= (box[0]+box[2])/2 < r and y <= (box[1]+box[3])/2 < b


def transient_regions(frames, sampled):
    """Look for short appearances missed by the two-picture limit in a closed fixture GOP."""
    if len(frames) != 20:
        raise ValueError('expected exactly two seconds at 10 fps')
    grids = np.stack([cv2.resize(np.frombuffer(frame, np.uint8, count=230400).reshape(360, 640),
                                 (80, 45), interpolation=cv2.INTER_AREA) for frame in frames])
    background = np.partition(grids, 10, axis=0)[10]
    dim = background.mean() < 89
    threshold = 4 if dim else 17
    residual = None
    if dim:
        means = grids.mean(axis=(1, 2))
        if np.ptp(means) > 5:
            # Fit gain and offset to each picture so an exposure step
            # doesn't mask a small arrival in the same picture.
            base = background.astype(np.float64) - background.mean()
            gain = (grids * base).sum(axis=(1, 2)) / max(1, (base * base).sum())
            predicted = means[:, None, None] + gain[:, None, None] * base
            residual = np.uint8(np.minimum(np.rint(np.abs(grids - predicted)), 255))
    tracks = []
    for t, grid in enumerate(grids):
        diff = cv2.absdiff(grid, background) if residual is None else residual[t]
        changed = diff > threshold
        if not changed.any():
            continue
        mask = cv2.morphologyEx(changed.view(np.uint8), cv2.MORPH_CLOSE, np.ones((3, 3), np.uint8))
        if np.count_nonzero(mask) > 1280:
            continue
        for x, y, w, h, _ in local_changes(mask, 32, 2, changed if dim else None):
            area = (8*x, 8*y, 8*(x+w), 8*(y+h))
            strength = int(diff[y:y+h, x:x+w].sum())
            # Suppress an already sampled run, but allow a later return
            # to exactly the same spot after an interruption.
            for run in reversed(tracks):
                last, other, _ = run[-1]
                if last == t-1 and (inside(area, other) or inside(other, area)):
                    run.append((t, area, strength))
                    break
            else:
                tracks.append([(t, area, strength)])
    peaks = [max(run, key=lambda v: v[2]) for run in tracks
             if not any(t in sampled for t, _, _ in run)]
    return sorted((t, area) for t, area, _ in sorted(peaks, key=lambda v: -v[2])[:2])


def detail(raw, area, detect, gray_gain, size):
    left, top, right, bottom = area
    x = min(640-size, max(0, (left+right-size)//2))
    y = min(360-size, max(0, (top+bottom-size)//2))
    # Motion cells and tile dimensions are even. Crop before conversion
    # so a second look never materializes a whole native BGR picture.
    luma, u, v = np.split(np.frombuffer(raw, np.uint8), [230400, 288000])
    planes = [a.reshape(-1, 640//k)[y//k:(y+size)//k, x//k:(x+size)//k].ravel()
              for a, k in ((luma, 1), (u, 2), (v, 2))]
    crop = cv2.cvtColor(np.concatenate(planes).reshape(-1, size), cv2.COLOR_YUV2BGR_I420)
    if gray_gain:
        gray = cv2.cvtColor(crop, cv2.COLOR_BGR2GRAY)
        crop = cv2.cvtColor(cv2.convertScaleAbs(gray, alpha=2.4), cv2.COLOR_GRAY2BGR)
    accepted = []
    for box in predict(detect, crop):
        box[:4] = [box[0]+x, box[1]+y, box[2]+x, box[3]+y]
        if inside(box, area):
            accepted.append(box)
    return accepted


def revisit(paths, selected, detect):
    # Only the sealed test files just verified by record(). A reusable
    # 20-frame buffer never enters the capture or live scheduling path.
    data = bytearray(20 * 345600)
    frames = [memoryview(data)[i:i+345600] for i in range(0, len(data), 345600)]
    extra, crops = {}, []
    seen = set()
    start = 0
    for path in paths:
        cmd = FF+['-err_detect', 'crccheck+explode', '-threads', '1', '-i', path,
                  '-fps_mode', 'passthrough', '-threads', '1', '-pix_fmt', 'yuv420p',
                  '-f', 'rawvideo', '-']
        with sp.Popen(cmd, stdout=sp.PIPE) as source:
            while count := source.stdout.readinto(data):
                sampled = [t for t in range(20) if start+t in selected]
                if (count != len(data) or not sampled
                        or any(selected[start+t] != frames[t] for t in sampled)):
                    raise ValueError('incomplete or inconsistent archived pictures')
                seen.update(start+t for t in sampled)
                for t, area in transient_regions(frames, sampled):
                    x, y, r, b = area
                    size = 224 if max(r-x, b-y) <= 224 else 256
                    dim = np.frombuffer(frames[t], np.uint8, count=230400).mean() < 89
                    boxes = detail(frames[t], area, detect, dim, size)
                    extra.setdefault(start+t, []).extend(boxes)
                    crops.append((start+t, size))
                start += 20
            if source.wait(timeout=15):
                raise ValueError('archive decode failed')
    if seen != selected.keys():
        raise ValueError('missing archive tail')
    return extra, crops


def refine(coarse, previews, raw, detect, policy):
    result = coarse.copy()
    crops = []
    multiscale = policy in ('multiscale', 'two-regions')
    regions = changes(previews, paired=multiscale or policy == 'paired',
                      limit=2 if policy == 'two-regions' else 1)
    for t, areas in regions.items():
        dim = policy != 'native' and cv2.cvtColor(previews[t], cv2.COLOR_BGR2GRAY).mean() < 85
        sizes = [224] + ([256 if dim else 112] if multiscale else [])
        remaining = 2
        # Give each location one look before retrying at a different scale.
        for size in sizes:
            for area in areas:
                x, y, r, b = area
                if not remaining or (size != 224 and max(r-x, b-y) > 96):
                    continue
                if any(box[5] == 0 and box[4] >= .25 and inside(box, area) for box in result[t]):
                    continue
                crops.append((t, size))
                result[t] = result[t] + detail(raw[t], area, detect, dim, size)
                remaining -= 1
    return result, sorted(crops)


def policies(previews, raw, primary, secondary):
    coarse = {t: preview(primary, downsample(frame)) for t, frame in raw.items()}
    yield 'preview', coarse, []
    for name in ('native', 'gain', 'paired', 'multiscale', 'two-regions'):
        boxes, crops = refine(coarse, previews, raw, secondary, name)
        yield name, boxes, crops


def pictures(camera, previews, seconds):
    raw = {}
    with review(camera) as read:
        for window in range(seconds//2):
            raw.update(read(window))
    if set(raw) != set(previews):
        raise ValueError('live and review times disagree')
    for tick, data in raw.items():
        reduced = np.frombuffer(downsample(data), np.uint8).reshape(270, 320)
        if not np.array_equal(previews[tick], cv2.cvtColor(reduced, cv2.COLOR_YUV2BGR_I420)):
            raise ValueError('live and native pixels disagree')
    return raw


def evaluate(folder):
    nano = detector(folder, 'nano', 'ort')
    models = {'nano': nano, 'v26n': detector(folder, 'v26n', 'ort')}
    for i, scene in enumerate(SCENES):
        with tempfile.TemporaryDirectory(dir=ROOT/'target') as temp:
            root = Path(temp)
            path = root/'feed.ts'
            events = EVENTS if i < 3 else SHORT
            truth = fixture(folder, path, scene, events)
            previews = {}
            paths = record(root, path, SECONDS, previews, adaptive=True)
            raw = pictures(root/'cam', previews, SECONDS)
            supplement, calls = revisit(paths, raw, nano)
            for model, primary in models.items():
                for policy, pred, extra in policies(previews, raw, primary, nano):
                    print(json.dumps(dict(camera=i, model=model, policy=policy, crops=extra,
                                          **metrics(pred, events, truth))), flush=True)
                    if policy == 'two-regions':
                        print(json.dumps(dict(camera=i, model=model, policy='revisit',
                                              crops=extra+calls,
                                              **metrics(pred | supplement, events, truth))), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    args = parser.parse_args()
    cv2.setNumThreads(1)
    evaluate(args.folder)
