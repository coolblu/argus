# Decoder memory, latency and picture integrity

This report describes the earlier Baseline measurements at `4309e23`.
See the [follow-up measurements](adaptive-decoding.md) for the Main
profile subset, cropped output and parallel playback checks.

Keep the recorder on its existing full decoder. The [Rust experiment](prediction/predict.rs)
now reconstructs moving pictures, including intra blocks inside predicted pictures.
The VM results justify further work on that decoder. Its tested H.264 subset
is too narrow to certify an arbitrary camera feed.

All measurements used synthetic video in a Debian 13 VM with an AMD EPYC
9V74, five visible vCPUs and a four-CPU quota. Rust 1.101 release builds,
Debian FFmpeg 7.1.5 and the [compact 9.1 build](compact.md) ran on the CPU.
The measurements exclude hardware decoding, physical disk performance
and camera-specific bitstreams.

## Recorder changes

- [Decoder workers](../crates/argus-recorder/src/archive/decoder.rs) on glibc
  set a 32 KiB mmap threshold for their own allocations when the operator
  hasn't set it. By default, glibc can raise that threshold after freeing
  a large allocation. Freed picture buffers then stay in the worker heap
  across bursts. After the sixth 1080p H.264 group, anonymous RSS in a
  compact worker was 6,032 KiB by default and 1,604, 2,144 and 2,248 KiB
  at 32, 64 and 128 KiB thresholds. High-water RSS was still around
  21 MiB. Extra mappings can cost CPU. Keep the setting local to the child.
- [Index publication](../crates/argus-recorder/src/archive/mod.rs) requests
  a passive checkpoint after announcing every 128th commit. The insert,
  range check and FULL sync still precede publication. A pinned reader
  can prevent progress. SQLite's automatic checkpoint remains enabled.
  This moves some work off the current notification path. It still runs
  on the verifier and may delay the next job.

The latency probe ran two 480-admission passes per policy in forward and
reverse order against real SQLite files using the recorder's index code.
It checked FULL sync and verified the complete range after reopening each
database. The unmodified first automatic checkpoint occurred on admission
156 at 1,005 pages. The first passive checkpoint at 128 saw 815 pages.

| Policy | Median admission µs | p95 µs | p99 µs | Max µs | Mean including checkpoint µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Automatic only | 337.5 | 736 | 2,306 | 4,445 | 410.6 |
| Every 128 | 325 | 644 | 1,357 | 4,322 | 380.9 |
| Every 64 | 329 | 651 | 1,362 | 3,030 | 390.1 |

The two manual schedules had similar p99. The 128 setting spent less time
on average and did half as many extra checks. The [live regression](../crates/argus-recorder/tests/watch/archive.rs)
recorded 260 seconds, saw all 130 announcements, sampled the WAL without
checkpointing, killed the writer and recovered every exact interval.
The previous build failed with 853 pages still in the log. A short storage
probe cannot rule out the [earlier 355 ms commit stall](native-decoding.md).

## Rust prediction experiment

Run these checks from the checkout in a disposable Linux VM with FFmpeg,
libx264, ffprobe, Python 3.13 and the pinned Rust toolchain. Use only the
generated fixtures. The standalone benchmark has its own lockfile and
mirrors the Rust workspace lints. Production builds and the offline CI
job do not download or compile these experimental codecs.

```sh
manifest=benchmarks/prediction/Cargo.toml
cargo fmt --manifest-path "$manifest" -- --check
cargo clippy --locked --release --manifest-path "$manifest" \
  --target-dir target/prediction -- -D warnings
cargo build --locked --release --manifest-path "$manifest" \
  --target-dir target/prediction
python3 benchmarks/prediction/check.py target/prediction/release/predict
```

The [fixture generator](prediction/check.py) encodes six 12-second charts
at 640×352, 10 fps, x264 Baseline QP 18, one reference, one slice and
a closed group every 20 pictures. It compares all 120 decoded YUV420
pictures per chart byte for byte with FFmpeg. It also checks replays,
missing pictures, damaged payloads and reference gaps hidden by rewritten
timestamps. All 1,440 pictures matched with deblocking off and on.
A one-pixel shift error and disabling P-picture filtering in separate
disposable builds each failed the pan comparison. The CLI prints scene,
filter flag, picture count, elapsed µs including output, moving and residual
block counts, and reference SHA-256. Use the worker measurements below
for performance comparisons.

Argus implements the P-slice state machine, skip runs, motion prediction
context, P16×16 and intra 16×16 reconstruction, neighbor coefficient
counts, reference lifetime and deferred updates. A predicted picture can
read the old reference anywhere. Intra prediction reads already computed
edges from the new picture. Applying a block early would corrupt later
predictions. The decoder verifies the end of the slice before mutating
the reference. Whole-pixel translations on **all three planes** use bulk
moves plus explicitly reconstructed exceptions. An odd luma displacement
can need chroma interpolation. It cannot use that shortcut.

[rust_h264 0.6.1](https://crates.io/crates/rust_h264/0.6.1) supplies SPS
and PPS parsing via its experimental internals feature (MIT or Apache-2.0).
[rusty_h264-common](https://crates.io/crates/rusty_h264-common/1.0.0)
and [rusty_h264-decoder](https://crates.io/crates/rusty_h264-decoder/1.0.0)
1.0.0 supply coding primitives, SIMD kernels and IDR decoding (BSD-2-Clause).
The lockfile adds ten packages to this experiment only. The CLI holds the
encoded input in memory. Its RSS would not represent a streaming worker.

Supported inputs require progressive, one-reference Baseline CAVLC,
POC type 2 and contiguous frame numbers. Coded P pictures need uncropped
planes. Argus derives boundary strengths from coded coefficients,
intra blocks and motion discontinuities. The Rust filter kernel processes
the reconstructed image before it becomes the next reference. Entire
skip pictures have a separate syntax check. Weighted prediction, B
pictures, CABAC, multiple slices, other partition types and HEVC are
outside this decoder. No automatic backend switch occurs on rejection.

### Isolated recorder worker

In disposable copies of `617aa6c`, keep the fragment reader, timing,
selection, checksums and process protocol fixed. Compare compact FFmpeg
with two frame threads, the [modified Rust library](native-decoding.md)
with copied output, and the new single-threaded Rust path lending its
picture planes during inspection. Each trial starts a worker, feeds
six independent two-second fragments and checks every reply against the
same interval and picture hint. These measurements precede the filter
extension and use unfiltered inputs. Alternate order over ten trials per
scene. Each median and nearest-rank p95 below uses the 50 noninitial
requests. Peak RSS is the median of the ten worker high-water marks.

| Scene | FFmpeg median ms | Library ms | Argus ms | p95 FFmpeg → Argus ms | Peak FFmpeg → Argus KiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Repeated chart | 7.44 | 5.59 | 5.44 | 9.81 → 6.14 | 8,770 → 6,014 |
| Moving patch | 7.30 | 6.13 | 5.81 | 11.15 → 9.82 | 8,984 → 6,104 |
| Horizontal pan | 6.91 | 7.43 | 6.43 | 11.79 → 12.33 | 8,976 → 6,116 |
| Reverse pan | 7.06 | 7.76 | 7.31 | 13.97 → 14.53 | 8,962 → 6,176 |
| Vertical pan | 5.58 | 6.21 | 4.70 | 7.74 → 12.94 | 8,214 → 5,650 |
| One-pixel pan | 10.46 | 18.00 | 15.71 | 14.82 → 21.64 | 8,216 → 5,702 |

The reverse pan initially failed at a previously unsupported intra block.
Adding intra edge reconstruction recovered all 120 pictures. In ten
alternating single-core runs, extending bulk shifts to the vertical axis
reduced median full-clip decode time from 39.87 to 28.43 ms. The one-pixel
pan needed residual processing in 99,522 of 100,320 predicted-picture
blocks. Skipping uncoded planes and computing scales once per plane
reduced that clip from 103.43 to 89.32 ms. An additional packed-byte
averaging experiment reached 88.32 ms and slowed other scenes. The
benchmark retains the general chroma kernel.

A second run with eight trials per configuration isolated frame threading.
On the dense pan the two-thread FFmpeg median was 10.04 ms, one-thread
FFmpeg 12.62 ms and custom Rust 14.88 ms. Threading explains part of
the gap. The single-thread comparison still leaves 18% to close. On
the vertical pan one-thread FFmpeg and Rust were within 0.03 ms.
Profile chroma interpolation, coefficient decoding and the cost of
buffering dense blocks before building a second frame scheduler.

The original decoder rejected a coded slice with deblocking enabled.
After adding the filter path, repeat the same comparison on filtered
clips with six trials per scene. Median repeat times in ms were

| Filtered scene | Compact FFmpeg | Argus | p95 FFmpeg → Argus |
| --- | ---: | ---: | ---: |
| Repeated chart | 6.80 | 5.65 | 7.98 → 8.00 |
| Moving patch | 7.84 | 6.22 | 10.09 → 6.54 |
| Horizontal pan | 6.60 | 6.24 | 8.84 → 7.08 |
| Reverse pan | 6.69 | 6.93 | 12.21 → 13.16 |
| Vertical pan | 5.88 | 5.02 | 8.20 → 5.87 |
| One-pixel pan | 9.60 | 15.50 | 12.95 → 17.01 |

For each scene, shorten the middle and tail of every predicted slice
in the first group in separate trials, removing up to 184 bytes and
fixing the NAL, sample and media lengths. Both workers rejected 228/228
damaged groups without filtering and 228/228 with filtering enabled. Each intact replay immediately afterward matched the
original in the same worker. Other bit errors and missing upstream
events can go undetected.

### General H.264 and HEVC workers

A separate Rust worker using the modified general libraries could give
the selector ownership of H.264 planes and return them for reuse. On
1080p H.264, median peak RSS fell from 21,420 to 18,180 KiB across four
six-group workers. Median repeat latency rose from 105.24 to 106.51 ms.
On six mixed feeds the transfer plus allocator change lowered peak PSS
from 83.75 to 66.45 MiB while median verification rose from 118.48 to
128.86 ms. The transfer remains experimental.

On 1280×720 HEVC at 15 fps, six trials with five warm two-second groups
each put median Rust decode at 227.05 ms with SIMD disabled and 124.26 ms
with SIMD enabled. One code generation unit gave 123.73 ms. The SIMD path
already exists in the library. A separate instrumented 180-picture run
spent 341 ms parsing, 142 ms on motion compensation, 61 ms deblocking
and 30 ms on sample adaptive offset filtering, including 27 ms copying.
Instrumentation itself cost about 125 of 781 ms. Measure parser and
reference traffic next, preserving every filter and reference check.

The optimized compact and general Rust workers each passed 98 clock and
structure cases, kept the two unclocked HEVC inputs unknown, rejected
202 payload cuts and accepted 34 clean or restored groups with matching
hints. The payload suite included H.264 CABAC, HEVC with and without
encoder picture hashes, and 14 HEVC configurations. These broader results
do not extend the custom Baseline decoder's coverage.

## Six simultaneous recorder services

Run two staggered copies each of H.264 640×360 at 10 fps and 800 kbit/s,
H.264 1920×1080 at 10 fps and 4 Mbit/s, and HEVC 1280×720 at 15 fps and
1.8 Mbit/s. Use [the media fixtures](media.py), independent recorder
processes, 12 seconds per source and six two-second groups per source.
Run baseline then candidate for compact and system builds, then repeat
in reverse order. Both builds include the same measurement probes.

Each row pools 72 observations from two runs. Verification time starts
after syncing the media and includes the queue, read, full decode and
durable index admission. CPU seconds and peak proportional memory are
averages per run. Sampling the six process groups every 40 ms can miss
short peaks. Compare only within the same run series. These short runs
do not reach a checkpoint. They isolate the allocator change.

| Build | Median ms | p95 ms | Max ms | Worker CPU s | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Compact baseline | 65.05 | 84.52 | 96.54 | 3.777 | 89.65 |
| Compact candidate | 62.19 | 87.73 | 96.09 | 3.794 | 67.85 |
| System baseline | 73.90 | 117.42 | 135.56 | 5.040 | 192.25 |
| System candidate | 76.79 | 110.35 | 171.10 | 4.979 | 165.20 |

Memory fell 24% and 14% respectively. The compact p95 rose 3.8% and
the system maximum rose 26%. An earlier eight-run series under variable
VM load also reduced memory, with compact p95 103.09 → 108.46 ms and
system p95 155.03 → 120.43 ms. Memory use improved more consistently than latency.
Decoding dominates the tail in this series and is
sensitive to scheduling. The sustained test should separate CPU demand,
queue delay and storage stalls on the intended host.

Every run recovered all 840 source pictures in 36 fragments across
12 files. Individual fragments and whole files matched the source on
timestamps, durations, sizes and frame checksums. All 72 selected
pictures per run matched their source and the subscriber saw each commit
in SQLite at delivery. No verification queue filled. A separate file
limit left only the first 20 pictures verified and 2–8 seconds unknown.
A blocked index exposed no uncommitted rows and both cameras recovered
120 pictures. After a muxer stall, replay restored all eight seconds.
These last checks also ran with the general Rust worker and, using the
vertical pan fixture, the custom worker.

### Custom Rust recorder comparison

Six simultaneous unfiltered Baseline feeds, one per chart, ran in the
same services in FFmpeg, Rust, Rust, FFmpeg order with the baseline
allocator. In each run the full archive preserved 720/720 pictures and
the subscriber received the same 48 selected pictures, including exact
timestamps and source checksums. The moving patch and vertical pan each
yielded two selections per group. The other four scenes yielded only the
opening picture. This is evidence about the existing motion selector.
It cannot establish object detection recall.

The custom path lowered mean sampled peak PSS from 71.6 to 53.2 MiB.
Median verification was 10.17 → 10.35 ms, p95 27.12 → 27.89 ms, maximum
41.38 → 38.32 ms and CPU 0.976 → 1.017 seconds. The isolated worker
wins did not produce a general end-to-end latency improvement.

A final functional pass with filtering enabled preserved all 720
pictures and the same 48 selections in both implementations. The
filtered Rust worker also passed the three file, lock and stall cases.
There was one run per build with overlapping VM work, so the filtered
service timings are unsuitable for a speed comparison.

[All benchmarks](README.md) · [Parallel decoding](adaptive-decoding.md)
