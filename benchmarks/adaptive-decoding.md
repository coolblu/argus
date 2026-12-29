# Parallel Rust H.264 experiments

This is a continuation of the [reconstruction experiment](reconstruction.md).
The [predictor](prediction) builds outside the workspace and is excluded
from the Debian recorder. Its narrower format and the keyframe issue
below rule out using it to approve recordings.

## What changed

* A single P-picture reconstruction path now takes both CAVLC and CABAC
  syntax. It uses the existing pinned Rust primitives for arithmetic
  decoding, IDRs, interpolation and transforms. The new code tracks
  skip, partition, motion, coefficient and neighbor contexts and checks
  termination at the last macroblock. See [the CABAC reader](prediction/predict/cabac.rs).
  The dependency exposes some primitives through a test module, an API
  stability concern for future upgrades.
* The patch list reuses 384 bytes of Y, U and V prediction storage per
  changed macroblock at its high-water mark. Dense motion
  still needs reference reads and residual transforms. A one-pixel
  pan exercises 99,522 residual blocks in the unfiltered fixture.
* A 640×360 image can have 368 coded rows. Throwing away the bottom
  eight at the opener broke prediction. For a bottom crop the benchmark
  rebuilds the opener's parameter set for coded dimensions, keeps the
  reference at that size and crops only the visible output. This happens
  on the benchmark's copy. Recording bytes remain untouched.
* For a backlog, divide contiguous groups at independent IDRs, then
  validate every dependency in each shard. The splitter stops scanning
  at the first slice header. In 12 earlier paired runs this reduced
  median three-worker pan time from 17,564 to 16,030 µs. The pixel
  oracle takes ordered frames over rendezvous channels. Timing mode
  consumes decoded planes without staging output. There is no speedup
  to claim for a lone, arriving group.

Only test inputs are supported. Use progressive 8-bit 4:2:0, one slice,
one reference, picture order count type 2, unweighted prediction, no
B-pictures, repeated parameter sets at refresh and the partition choices
in [check.py](prediction/check.py). High profile and arbitrary camera
streams are outside this check.

## Wall time for six groups

Eight alternating release runs on identical pre-split access units,
pinned to three logical CPUs of a shared AMD EPYC 9V74 VM. Each cell is
median / maximum µs for 120 pictures at 640×352, deblocking disabled.
The timed interval excludes disk input, wire framing and display. It
includes shard setup. The original is 4309e23. It could not decode the
CABAC P-pictures.

| Input | Original | Serial | Two workers | Three workers |
| --- | ---: | ---: | ---: | ---: |
| CAVLC one-pixel pan | 128518 / 179406 | 125948 / 130995 | 68004 / 111599 | 71366 / 87300 |
| CAVLC moving patch | 42716 / 109332 | 45172 / 51269 | 22488 / 31386 | 16430 / 30729 |
| CAVLC reverse | 42013 / 50222 | 43167 / 48896 | 25290 / 27103 | 18307 / 18699 |
| CABAC one-pixel pan | — | 245076 / 301847 | 133551 / 202973 | 85516 / 194124 |
| CABAC moving patch | — | 149254 / 257834 | 78322 / 145585 | 52212 / 55058 |
| CABAC reverse | — | 156898 / 170592 | 79273 / 117853 | 52672 / 93487 |

Three workers reduced patch wall time by 61.5% versus the prior CAVLC
implementation. Two were faster on the dense pan at a 47.1% reduction.
CABAC wall time fell about 65% versus its new serial path. Total CPU
time can rise. The CAVLC reverse job consumed a median 45,031 µs of
process CPU before and 53,171 µs with three workers, including startup.
Each lane also needs a reference and reconstruction storage. Serial
patch and reverse both regressed. Keep worker count explicit and avoid
multiplying workers per camera in a busy recorder.

The Rust primitives already include SIMD. An earlier ten-run comparison
with `RUSTFLAGS='-C target-cpu=znver3'` moved three-worker patch time
from 17,660 to 17,088 µs and pan from 16,932 to 17,382 µs. Packed chroma
averaging also failed to yield a consistent benefit. No target-specific
build flag or new unsafe kernel is required. These CPU measurements apply to
the VM and the specified compiler targets.

## Same isolated verification workload

An exploratory integration in a disposable copy used the stricter IDR
experiment below. Compare the compact FFmpeg 9.1 two-thread worker
and a serial Rust worker, ten sessions of six two-second groups, 50
warm observations each. These measurements precede final code cleanup.
Times are median / p95 µs. Memory is median worker peak RSS in KiB.

| Scene | FFmpeg | Rust | RSS FFmpeg → Rust |
| --- | ---: | ---: | ---: |
| CAVLC moving patch | 8896.5 / 11986 | 6547.5 / 9004 | 8742 → 5996 |
| CAVLC one-pixel pan | 15072 / 20693 | 21076.5 / 27084 | 8000 → 5544 |
| CABAC moving patch | 35685 / 44524 | 24771.5 / 27034 | 8570 → 5714 |
| CABAC one-pixel pan | 39702 / 60593 | 35455.5 / 41806 | 7902 → 5602 |

The dense CAVLC case remains 40% slower in Rust. The prior Rust patch
worker measured 6029.5 µs median, also faster than the updated one.
These runs don't justify sacrificing the production decoder's broader
coverage. Prioritize the dense residual path and keyframe validation.
See [recorder measurements](recorder.md) for actual publication latency.

## Correctness and damage

The oracle checks 28 streams × 120 pictures against independent FFmpeg
output, both serial and two-worker, including filtered and unfiltered
inputs and the previously failing 360-line crop. Sixteen additional
20-picture checks used testsrc2 and the public OpenCV pedestrian clip at
640×352, 640×360, 1280×720 and 1920×1080 with both entropy modes.
All visible YUV bytes matched. Wrong crop, coefficient context, shard
order, translation and filtering each made a disposable build fail.
The suite also drops, retimes and cuts pictures in both shards.

An isolated worker rejected 912 middle and tail cuts to P-pictures
with repaired lengths, then accepted the intact group on each retry.
A separate IDR-only test exposed a serious difference. Shortening the
first keyframe by 1, 2, 32 or 184 bytes, with corrected wire lengths,
was rejected in 24/24 CAVLC cases. The stock 1.0.0 IDR decoder accepted
48/48 shortened CABAC cases. It can stop at the macroblock count without
a terminating bin. A disposable dependency build required termination
and rejected reads beyond the slice. It rejected all 72 cuts and accepted
all 18 intact controls. No dependency patch ships in the repository.
These samples cannot prove arbitrary corruption is detectable. Preserve
source loss signals and independent recording.

## Reproduce the pixel checks

Use Rust and an FFmpeg installation with libx264 and ffprobe.

```sh
manifest=benchmarks/prediction/Cargo.toml
cargo fmt --manifest-path "$manifest" -- --check
cargo clippy --release --locked --manifest-path "$manifest" -- -D warnings
cargo build --release --locked --manifest-path "$manifest" --target-dir target/prediction
python3 benchmarks/prediction/check.py target/prediction/release/predict
```

For timing, retain the generated input. Each unit starts with a
little-endian u32 length and i64 presentation timestamp in 90 kHz
ticks, then the Annex B bytes, starting at zero and stepping by 9,000.
Run `predict input.annex time 3`. Stderr gives picture count, elapsed
µs, moving block count and residual block count. The pixel mode also
writes planar video to stdout. Exclude its output I/O from timing.

[All benchmarks](README.md) · [Reconstruction and memory costs](reconstruction.md)
