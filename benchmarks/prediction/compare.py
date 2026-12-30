"""Compare one-thread H.264 decoding after both programs match every visible pixel."""

import argparse
import hashlib
import json
import os
from pathlib import Path
from statistics import median
import subprocess as sp
import tempfile

from check import COUNT, HEIGHT, encode, packets, reference_pixels, write_units


def compare(folder, programs, core, scene, filtered, cabac):
    source, wire = folder / "input.ts", folder / "input.annex"
    encode(source, scene, filtered, cabac)
    write_units(wire, packets(source))
    reference = reference_pixels(source, HEIGHT)

    def run(name, mode):
        proc = sp.run([programs[name], wire, mode], capture_output=True, timeout=30, check=True)
        if proc.stdout != (reference if mode == "pixels" else b""):
            raise ValueError(f"{scene} {name}: unexpected {mode} output")
        count, micros, *_ = map(int, proc.stderr.split())
        if count != COUNT or micros <= 0:
            raise ValueError(f"{scene} {name}: invalid count or timing")
        return micros

    timings = {name: [] for name in programs}
    for name in programs:
        run(name, "pixels")
        run(name, "time")
    for pair in range(20):
        for name in (reversed(programs) if pair % 2 else programs):
            timings[name].append(run(name, "time"))

    result = dict(input=scene, filter=filtered, entropy="CABAC" if cabac else "CAVLC", cpu=core,
                  sha256_yuv=hashlib.sha256(reference).hexdigest(), timings_us=timings)
    for name, values in timings.items():
        result[name] = [median(values), sorted(values)[18]]  # Nearest-rank p95 of 20 samples.
    print(json.dumps(result), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ffmpeg", type=Path, help="compiled ffmpeg.c probe")
    parser.add_argument("rust", type=Path, help="release build of predict")
    args = parser.parse_args()
    binaries = {"ffmpeg": args.ffmpeg.resolve(strict=True), "rust": args.rust.resolve(strict=True)}
    cpu = min(os.sched_getaffinity(0))
    os.sched_setaffinity(0, {cpu})
    with tempfile.TemporaryDirectory() as tmp:
        for deblock in (False, True):
            for entropy in (False, True):
                for sample in ("patch", "smallpan"):
                    compare(Path(tmp), binaries, cpu, sample, deblock, entropy)
