"""Offline batch-one CPU comparison. See vision.sources and vision.sha256 for the inputs."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import resource
from time import perf_counter_ns as clock
from zipfile import ZipFile

import cv2
import numpy as np

MODELS = ('nano', 'tiny', 'yoloxs', 'v5n', 'v5s', 'v10n', 'v11n', 'v26n')
ENGINES = ('ort', 'ov', 'opencv')
# Collapse COCO car/bus/truck and VisDrone car/van/truck/bus to one vehicle class.
COCO = {0: 'person', 2: 'vehicle', 5: 'vehicle', 7: 'vehicle'}
DRONE = {1: 'person', 2: 'person', 4: 'vehicle', 5: 'vehicle', 6: 'vehicle', 9: 'vehicle'}


def engine(path, backend):
    if backend == 'ort':
        import onnxruntime as ort
        ort.disable_telemetry_events()
        options = ort.SessionOptions()
        options.intra_op_num_threads = options.inter_op_num_threads = 1
        session = ort.InferenceSession(str(path), options, providers=['CPUExecutionProvider'])
        name = session.get_inputs()[0].name
        return lambda x: session.run(None, {name: x})[0][0]
    if backend == 'ov':
        import openvino as ov
        compiled = ov.Core().compile_model(str(path), 'CPU', {
            'INFERENCE_NUM_THREADS': 1, 'NUM_STREAMS': 1,
            'INFERENCE_PRECISION_HINT': 'f32', 'ENABLE_CPU_PINNING': False})
        request = compiled.create_infer_request()
        return lambda x: request.infer([x], share_inputs=True, share_outputs=True)[0][0]
    if backend != 'opencv':
        raise ValueError(backend)
    net = cv2.dnn.readNetFromONNX(str(path))

    def run(x):
        net.setInput(x)
        return net.forward()[0]
    return run


def detector(folder, model, backend):
    infer = engine(folder / (model + '.onnx'), backend)
    size = 416 if model in ('nano', 'tiny') else 640
    yolox = model in ('nano', 'tiny', 'yoloxs')
    if yolox:
        grids, strides = [], []
        for step in (8, 16, 32):
            n = size // step
            grids.append(np.indices((n, n))[::-1].reshape(2, -1).T)
            strides.append(np.full((n*n, 1), step))
        grid, stride = np.vstack(grids), np.vstack(strides)
    canvas = np.empty((size, size, 3), np.uint8)

    def predict(image):
        h, w = image.shape[:2]
        ratio = size / max(h, w)
        scale = int if yolox else round
        rw, rh = scale(w*ratio), scale(h*ratio)
        x, y = (0, 0) if yolox else ((size-rw)//2, (size-rh)//2)
        canvas.fill(114)
        cv2.resize(image, (rw, rh), dst=canvas[y:y+rh, x:x+rw])
        pixels = canvas if yolox else canvas[:, :, ::-1]
        inp = np.ascontiguousarray(pixels.transpose(2, 0, 1)[None], np.float32)
        if not yolox:
            inp /= 255
        if model.startswith('v5'):
            inp = inp.astype(np.float16)
        start = clock()
        out = infer(inp)
        us = (clock() - start) / 1000
        if model in ('v10n', 'v26n'):
            boxes = out[out[:, 4] >= 0.10].copy()
        else:
            if model == 'v11n':
                out = out.T
                scores = out[:, 4:]
            else:
                # A class probability cannot raise the objectness score.
                # Keep original locations for YOLOX grid decoding.
                candidates = np.flatnonzero(out[:, 4] >= 0.10)
                out = out[candidates]
                scores = out[:, 5:] * out[:, 4:5]
            conf = scores.max(axis=1)
            keep = conf >= 0.10
            labels = scores[keep].argmax(axis=1)
            xywh = out[keep, :4].astype(np.float32)
            if yolox:
                cells = candidates[keep]
                xywh[:, :2] = (xywh[:, :2] + grid[cells]) * stride[cells]
                xywh[:, 2:] = np.exp(xywh[:, 2:]) * stride[cells]
            xywh[:, :2] -= xywh[:, 2:] / 2
            conf = conf[keep].astype(np.float32)
            indices = cv2.dnn.NMSBoxesBatched(xywh.tolist(), conf.tolist(), labels.tolist(),
                                              0.0, 0.65)[:300]
            xywh[:, 2:] += xywh[:, :2]
            boxes = np.column_stack((xywh, conf, labels))[list(indices)]
        boxes[:, :4] -= (x, y, x, y)
        boxes[:, :4] /= ratio
        boxes[:, :4] = np.clip(boxes[:, :4], 0, (w, h, w, h))
        return boxes, us
    return predict


def samples(folder, dataset):
    with ZipFile(folder / (dataset + '.zip')) as archive:
        files = sorted(p for p in archive.namelist() if p.endswith('.jpg'))
        drone = dataset == 'drone'
        assert len(files) == (548 if drone else 128)
        if drone:
            files = [files[i] for i in np.linspace(0, len(files)-1, 96, dtype=int)]
        for path in files:
            frame = cv2.imdecode(np.frombuffer(archive.read(path), np.uint8), cv2.IMREAD_COLOR)
            label = path.replace('/images/', '/annotations/' if drone else '/labels/')[:-4]+'.txt'
            empty = not drone and Path(path).stem in ('000000000250', '000000000508')
            rows = [] if empty else archive.read(label).decode().splitlines()
            truth = []
            for row in rows:
                if drone:
                    x, y, w, h, valid, cls = map(int, row.split(',')[:6])
                    if not valid or cls not in DRONE:
                        continue
                    truth.append((DRONE[cls], (x, y, x+w, y+h)))
                else:
                    cls, cx, cy, w, h = map(float, row.split())
                    if cls in COCO:
                        height, width = frame.shape[:2]
                        truth.append((COCO[cls], ((cx-w/2)*width, (cy-h/2)*height,
                                                   (cx+w/2)*width, (cy+h/2)*height)))
            yield frame, truth


def iou(a, b):
    x, y, r, bottom = a[:4]
    x1, y1, x2, y2 = b[:4]
    overlap = max(0, min(r, x2)-max(x, x1))*max(0, min(bottom, y2)-max(y, y1))
    union = (r-x)*(bottom-y)+(x2-x1)*(y2-y1)-overlap
    return overlap/union if union > 0 else 0


def score(boxes, truth, threshold):
    counts = Counter()
    remaining = list(truth)
    for x, y, r, b, conf, cls in sorted(boxes, key=lambda row: -row[4]):
        if cls not in COCO or conf < threshold:
            continue
        name = COCO[cls]
        best, match = 0, None
        for i, (label, (x1, y1, x2, y2)) in enumerate(remaining):
            if label != name:
                continue
            similarity = iou((x, y, r, b), (x1, y1, x2, y2))
            if similarity > best:
                best, match = similarity, i
        if best >= 0.5:
            remaining.pop(match)
            counts[name+'_tp'] += 1
        else:
            counts[name+'_unmatched'] += 1
    for label, _ in remaining:
        counts[label+'_fn'] += 1
    return counts


def tiled(detect, image):
    h, w = image.shape[:2]
    th, tw = 3*h//5, 3*w//5
    boxes, total_us = [], 0
    for y in (0, h-th):
        for x in (0, w-tw):
            results, elapsed = detect(image[y:y+th, x:x+tw])
            total_us += elapsed
            results[:, :4] += (x, y, x, y)
            boxes.append(results)
    merged = np.vstack(boxes)
    xywh = merged[:, :4].copy()
    xywh[:, 2:] -= xywh[:, :2]
    keep = cv2.dnn.NMSBoxesBatched(xywh.tolist(), merged[:, 4].tolist(),
                                   merged[:, 5].astype(int).tolist(), 0.0, 0.50)
    return merged[list(keep)], total_us


def measure(folder, model, backend, tiles):
    os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
    cv2.setNumThreads(1)
    started = clock()
    detect = detector(folder, model, backend)
    loaded = clock()
    for _ in range(5):
        detect(np.zeros((360, 640, 3), np.uint8))
    warm = clock()
    for dataset in (('drone',) if tiles else ('coco128', 'drone')):
        totals = {t: Counter() for t in (0.10, 0.25, 0.50)}
        times = []
        for image, truth in samples(folder, dataset):
            start = clock()
            boxes, infer_us = tiled(detect, image) if tiles else detect(image)
            times.append((infer_us, (clock() - start)/1000))
            if not np.isfinite(boxes).all():
                raise ValueError('nonfinite output')
            for threshold, counts in totals.items():
                counts.update(score(boxes.tolist(), truth, threshold))
        with open('/proc/self/smaps_rollup') as fields:
            pss = next(int(line.split()[1]) for line in fields if line.startswith('Pss:'))
        print(json.dumps(dict(model=model, engine=backend, dataset=dataset, frames=len(times), tiles=tiles,
                              load_us=(loaded-started)//1000, warmup_us=(warm-loaded)//1000,
                              p50_us=np.percentile(times, 50, axis=0).round().tolist(),
                              p95_us=np.percentile(times, 95, axis=0).round().tolist(),
                              pss_kib=pss, peak_rss_kib=resource.getrusage(0).ru_maxrss,
                              counts=totals)), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('model', choices=MODELS)
    parser.add_argument('engine', choices=ENGINES)
    parser.add_argument('--tiles', action='store_true', help='four overlapping crops on VisDrone')
    args = parser.parse_args()
    measure(args.folder, args.model, args.engine, args.tiles)
