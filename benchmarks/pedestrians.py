"""Offline occupancy check on the first 76 seconds of OpenCV's public vtest sample."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess as sp
import tempfile

from detectors import cv2
from media import FF, ROOT
from scenes import compare, policies
from shadow import record

SECONDS = 76
DIGEST = '45cddc9490be69345cbdab64ca583be65987e864ca408038e648db99e10516cf'


def occupancy(predictions, ticks):
    # Bottom center of a person on the lower left lawn, excluding the pillarboxes.
    seen = {t // 20 for t in ticks for x, _, r, b, confidence, label in predictions[t]
            if label == 0 and confidence >= 0.25 and 80 <= (x+r)/2 < 356 and b >= 225}
    # Manual two-second window labels. Exclude the two transition windows.
    occupied = set(range(27, 35))
    clear = set(range(26)) | {36, 37}
    return dict(missed=sorted(occupied-seen), false_alarms=sorted(clear & seen))


def run(folder, root, video):
    with video.open('rb') as source:
        if hashlib.file_digest(source, 'sha256').hexdigest() != DIGEST:
            raise ValueError('unexpected video, annotations apply only to vtest.avi')
    path = root/'input.ts'
    sp.run(FF+['-threads', '1', '-i', video, '-t', str(SECONDS),
               '-vf', 'scale=480:360,pad=640:360:80:0', '-pix_fmt', 'yuv420p',
               '-c:v', 'libx264', '-threads', '1', '-g', '20', '-bf', '0',
               '-sc_threshold', '0', '-mpegts_copyts', '1', path], check=True, timeout=120)
    previews = {}
    paths = record(root, path, SECONDS, previews, adaptive=True)
    uniform = compare(paths, previews, SECONDS)
    for model in ('nano', 'v26n'):
        for policy, ticks, predictions, crops in policies(folder, model, uniform, previews):
            print(json.dumps(dict(model=model, policy=policy, samples=list(ticks), crops=crops,
                                  **occupancy(predictions, ticks))), flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('video', type=Path)
    args = parser.parse_args()
    cv2.setNumThreads(1)
    with tempfile.TemporaryDirectory(dir=ROOT/'target') as temp:
        run(args.folder, Path(temp), args.video)
