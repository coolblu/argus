"""Measure real adaptive previews against uniform sampling on three staged scenes."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess as sp
import tempfile
from zipfile import ZipFile

from detectors import COCO, cv2, detector, np, score
from media import FF, PROFILES, ROOT
from retention import cost, fragments, retained
from shadow import preview_boxes, record

SECONDS = 60
# Half-open intervals in 100 ms ticks. Include closely spaced and boundary cases.
EVENTS = [(4, 6, 268), (13, 18, 224), (67, 69, 144), (118, 124, 220),
          (200, 207, 84), (253, 271, 52), (313, 317, 236), (364, 375, 127),
          (416, 456, 218), (569, 572, 250)]


def fixture(folder, path, scene, events=None, *, profile='sd'):
    def photo(number):
        stem = f'coco128/images/train2017/{number:012}'
        return cv2.imdecode(np.frombuffer(archive.read(stem+'.jpg'), np.uint8), cv2.IMREAD_COLOR)

    with ZipFile(folder/'coco128.zip') as archive:
        background = cv2.resize(photo(30), (640, 360))
        person = photo(431)
        labels = archive.read('coco128/labels/train2017/000000000431.txt').decode().splitlines()
    (label,) = [s for s in labels if s.startswith('0 ')]
    _, cx, cy, w, h = map(float, label.split())
    noise = np.random.default_rng(420)
    truth = {}
    size, codec, fps, _ = PROFILES[profile]
    options = []
    if profile != 'sd':
        options += ['-filter_threads', '1', '-vf', f'fps={fps}:round=up,scale={size}']
    if codec == 'libx265':
        options += ['-x265-params', 'pools=none:frame-threads=1:open-gop=0:scenecut=0:hash=1:log-level=error']
    cmd = FF+['-f', 'rawvideo', '-pix_fmt', 'bgr24', '-s', '640x360', '-r', '10',
              '-i', '-', '-c:v', codec, *options, '-pix_fmt', 'yuv420p', '-threads', '1',
              '-bf', '0', '-g', str(2*fps), '-sc_threshold', '0', '-mpegts_copyts', '1', path]
    with sp.Popen(cmd, stdin=sp.PIPE) as encoder:
        for t in range(SECONDS*10):
            frame = background.copy()
            for i, (start, end, height) in enumerate(EVENTS if events is None else events):
                if start <= t < end:
                    width = round(height * person.shape[1]/person.shape[0])
                    x = 36 + (i*89) % (550-width) + (t-start if i != 8 else 0)
                    y = (360-height)//2
                    frame[y:y+height, x:x+width] = cv2.resize(person, (width, height))
                    truth[t] = [('person', (x+(cx-w/2)*width, y+(cy-h/2)*height,
                                            x+(cx+w/2)*width, y+(cy+h/2)*height))]
            if scene == 'dim':
                luma = cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY)
                gray = np.clip(0.40*luma + noise.normal(8, 8, luma.shape), 0, 255)
                frame = cv2.cvtColor(gray.astype(np.uint8), cv2.COLOR_GRAY2BGR)
            elif scene == 'rain':
                for x, y in noise.integers((0, 0), (640, 360), (200, 2)).tolist():
                    cv2.line(frame, (x, y), (x-3, y+9), (180, 185, 195))
            encoder.stdin.write(frame.tobytes())
        encoder.stdin.close()
        if encoder.wait(timeout=30):
            raise RuntimeError('scene encoding failed')
    return truth


def compare(paths, previews, seconds):
    # Independent reference from whole MP4 decodes. Uniform detectors see
    # exactly the same resize, compression and colors as adaptive detection.
    uniform = {}
    tick = 0
    for path in paths:
        raw = sp.check_output(FF+['-threads', '1', '-i', path, '-fps_mode', 'passthrough',
                                  '-threads', '1', '-pix_fmt', 'yuv420p', '-f', 'rawvideo', '-'],
                              timeout=40)
        for frame in np.frombuffer(raw, np.uint8).reshape(-1, 345600):
            if tick % 10 == 0 or tick in previews:
                y, u, v = np.split(frame, [230400, 288000])
                planes = [a.reshape(-1, b)[::2, ::2].reshape(-1)
                          for a, b in ((y, 640), (u, 320), (v, 320))]
                sample = cv2.cvtColor(np.concatenate(planes).reshape(270, 320),
                                      cv2.COLOR_YUV2BGR_I420)
                if tick in previews and not np.array_equal(sample, previews[tick]):
                    raise ValueError(f'wrong preview pixels at {tick}')
                if tick % 10 == 0:
                    uniform[tick] = sample
            tick += 1
    if tick != seconds*10:
        raise ValueError('wrong reference duration')
    return uniform


def detail_origin(previous, current):
    # 4x4 averages damp isolated sensor noise. Bound extra work to one local change.
    delta = cv2.absdiff(previous, current)
    _, _, stats, _ = cv2.connectedComponentsWithStats((delta > 20).astype(np.uint8))
    if len(stats) == 1:
        return None
    x, y, w, h, area = map(int, max(stats[1:], key=lambda row: row[cv2.CC_STAT_AREA]))
    if area < 6 or max(w, h) > 20:
        return None
    return (min(320-112, max(0, 4*x+2*w-56)), min(180-112, max(0, 4*y+2*h-56)))


def detail_predictions(previews, predictions, detect):
    extra = {}
    prior = None
    last = None
    for tick in sorted(previews):
        frame = previews[tick]
        luma = cv2.resize(cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY), (80, 45),
                          interpolation=cv2.INTER_AREA)
        origin = detail_origin(prior, luma) if prior is not None and tick-last <= 20 else None
        prior, last = luma, tick
        if origin is None:
            continue
        x, y = origin
        # Existing detections are in 640x360 coordinates. Only suppress a crop
        # when it intersects a hit, so a parked car elsewhere cannot veto it.
        if triggered(b for b in predictions[tick] if b[0] < 2*(x+112) and b[2] > 2*x
                     and b[1] < 2*(y+112) and b[3] > 2*y):
            continue
        boxes, _ = detect(frame[y:y+112, x:x+112])
        boxes[:, :4] += (x, y, x, y)
        boxes[:, :4] *= 2
        extra[tick] = predictions[tick] + boxes.tolist()
    return predictions | extra, sorted(extra)


def triggered(boxes):
    return any(b[5] in COCO and b[4] >= 0.25 for b in boxes)


def policies(folder, model, uniform, previews):
    detect = detector(folder, model, 'ort')
    predictions = dict(preview_boxes(uniform | previews, detect))
    yield 'fixed', [t for t in uniform if t % 20 == 0], predictions, []
    yield 'uniform', uniform, predictions, []
    yield 'adaptive', previews, predictions, []
    detailed, crops = detail_predictions(previews, predictions, detect)
    yield 'detail', previews, detailed, crops


def run(folder, root, scene):
    path = root/'feed.ts'
    truth = fixture(folder, path, scene)
    previews = {}
    paths = record(root, path, SECONDS, previews, adaptive=True)
    before = [hashlib.sha256(p.read_bytes()).digest() for p in paths]
    chunks = fragments(root, SECONDS)
    uniform = compare(paths, previews, SECONDS)
    for model in ('nano', 'v26n'):
        for policy, ticks, predictions, crops in policies(folder, model, uniform, previews):
            triggers = {t for t in ticks if triggered(predictions[t])}
            keep = retained(triggers, SECONDS*10, set())
            scores = {t: score(predictions[t], truth.get(t, []), 0.25) for t in ticks}
            matches = {t for t, counts in scores.items() if counts['person_tp']}
            sampled = [any(a <= t < b for t in ticks) for a, b, _ in EVENTS]
            hits = [any(t in matches for t in range(a, b)) for a, b, _ in EVENTS]
            print(json.dumps(dict(scene=scene, policy=policy, model=model, samples=list(ticks), crops=crops,
                                  hits=hits, sampled=sampled,
                                  unmatched_people=sum(c['person_unmatched'] for c in scores.values()),
                                  empty_scene_triggers=len(triggers-truth.keys()),
                                  **cost(chunks, keep, EVENTS))), flush=True)
    if before != [hashlib.sha256(p.read_bytes()).digest() for p in paths]:
        raise ValueError('archive changed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    args = parser.parse_args()
    cv2.setNumThreads(1)
    for scenario in ('day', 'dim', 'rain'):
        with tempfile.TemporaryDirectory(dir=ROOT/'target') as temp:
            run(args.folder, Path(temp), scenario)
