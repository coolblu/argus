# Benchmarks

[Run benchmarks](methodology.md) · [Recording](recording.md) · [Detection](vision.md)

Use [native checks](../docs/ci.md#local-checks) for Home. The measurements
below compare the original archive recorder with FFmpeg. The
[native codec experiments](codec-shadow.md) cover verification separately.

## FFmpeg vs Argus

On the [Linux VM](#test-environment), Argus recorded and verified
six streams using **about half a CPU core**. All 1,400 frames matched
the source in every trial. FFmpeg used much less CPU when it skipped
verification and only copied the video.

| Six streams | CPU (s) | PSS (MiB) | Finish (s) |
| --- | ---: | ---: | ---: |
| FFmpeg copy | 1.46 | 113.5 | 21.68 |
| FFmpeg + readback | 9.77 | 185.1 | 23.92 |
| Argus | 9.40 | 166.1 | 21.92 |

Each stream ran for 20 seconds. Starts were staggered over two seconds.
The mix was two 360p and two 1080p H.264 streams at 10 fps, plus two
720p HEVC streams at 15 fps. Values are medians of four alternating pairs.

- **FFmpeg copy** saves compressed video to fragmented MP4.
- **FFmpeg + readback** includes the copy. A second FFmpeg process per stream
  reopens the saved file after capture and decodes every frame.
- **Argus** uses FFmpeg libraries for muxing and decoding. Rust syncs
  each two-second fragment, reads it back, checks the timing and
  commits verified ranges to SQLite as the next fragment arrives.

Argus finished about two seconds sooner by overlapping verification
with recording. The CPU times for the two paths that read back the
file were close.

CPU time includes child processes. Peak proportional set size (PSS)
counts each process's share of memory. Both measurements exclude the
sender and the final playback check.

### Decoding during capture

Here FFmpeg copies video and decodes the **incoming** pictures in a
single process per stream. Only Argus checks the saved bytes during
capture. The six-stream test ran four pairs of 20 seconds. The 40-stream
test ran two pairs of 60 seconds with the mix below.

| Streams | CPU (s) | PSS (MiB) | Finish (s) |
| --- | ---: | ---: | ---: |
| 6 · FFmpeg | 8.56 | 183.3 | 21.71 |
| 6 · Argus | 9.00 | 166.2 | 21.91 |
| 40 · FFmpeg | 158.16 | 1101.3 | 61.97 |
| 40 · Argus | 169.02 | 1036.9 | 62.34 |

Argus used 5% more CPU and 17 MiB less peak memory at six streams.
At 40 streams it used 7% more CPU and 64 MiB less peak memory.

Both paths matched all 55,800 frames across the two 40-stream trials.
The sender fell behind by up to **906 ms with Argus** and **153 ms with
FFmpeg**. The sender could buffer video. A camera that cannot buffer or
replay it could lose footage under that pressure.

For decoding in isolation, see [Rust vs FFmpeg](recording.md#rust-h264-decoder).

### Scaling with readback

Each cell shows **CPU seconds / peak PSS in MiB** over 20 seconds per
stream. One stream uses 1080p H.264. Larger tests split streams evenly
across the [three profiles](methodology.md#comparing-machines), with one
extra 360p stream at 40. Medians cover four pairs up to 12 streams and
two pairs at 30 and 40.

| Streams | FFmpeg + readback | Argus |
| ---: | ---: | ---: |
| 1 | 2.01 / 60.2 | 2.25 / 57.4 |
| 6 | 9.77 / 185.1 | 9.40 / 166.1 |
| 12 | 19.10 / 298.8 | 17.29 / 303.5 |
| 30 | 50.12 / 752.3 | 39.74 / 723.2 |
| 40 | 66.34 / 989.6 | 63.84 / 1035.8 |

Argus used 12% more CPU for one HD stream and 9.5% less for 12 mixed streams.
All 50,200 frames per path matched the source timestamps, durations,
sizes and decoded checksums. No verification queue filled.

At 40 streams, Argus used less CPU in one trial and more in the other.
Its slowest fragment took **1.19 seconds** from sync to index commit.
See [load and failures](recording.md#load-and-failures) for longer tests
with other workloads.

<details>
<summary>Completion time, sender delay and verification under load</summary>

The FFmpeg and Argus columns show **finish (s) / worst sender delay (ms)**.
Finish is the median time from the first scheduled start through shutdown.
Sender delay measures how late the last byte of a picture reached the
socket relative to schedule.

| Streams / frames | FFmpeg | Argus | Index (ms) |
| ---: | ---: | ---: | ---: |
| 1 / 200 | 20.99 / 33 | 20.25 / 12 | 174 |
| 6 / 1,400 | 23.92 / 22 | 21.92 / 29 | 244 |
| 12 / 2,800 | 26.19 / 48 | 22.10 / 37 | 253 |
| 30 / 7,000 | 32.64 / 426 | 22.22 / 128 | 299 |
| 40 / 9,300 | 36.55 / 97 | 22.56 / 149 | 1189 |

The final column is the longest time from media sync to index commit
in Argus. It excludes the wait to collect a fragment and the sync itself.
A buffered sender can hide overload. These short runs on tmpfs cannot
establish a camera limit.

</details>

## RTSP ingestion

The [RTSP test](methodology.md#rtsp-reader) measures how much CPU one
client spends receiving a 1080p H.264 stream over TCP. The loopback
sender delivers 10 fps video as fast as the client accepts it.

| Metric | FFmpeg | Short probe | Argus |
| --- | ---: | ---: | ---: |
| CPU, 4 s (ms) | 140.9 | 99.8 | 5.2 |
| CPU, 60 s (ms) | 237.4 | 235.3 | 37.3 |
| Elapsed, 60 s (ms) | 367.3 | 355.8 | 148.7 |
| RSS, 60 s (MiB) | 51.4 | 38.6 | 2.9 |

Argus used **84% less client CPU** than FFmpeg with a short probe on the
longer input. This includes startup and framing. Argus sent complete
pictures over a local socket. FFmpeg wrote MPEG-TS to a pipe. Storage and
verification ran outside this test. All 40 or 600 decoded frames matched.

<details>
<summary>RTSP settings and memory measurement</summary>

Nine measured runs rotated the client order on one logical CPU after one
warmup. The first FFmpeg client used a 500 ms probe. The second used
`-threads 1 -probesize 32 -analyzeduration 1`.
RSS is the process high-water mark after the first MiB of output. It
excludes later peaks. The client check compares decoded sizes and
checksums for both paths and also checks Argus picture timestamps.

</details>

## Test environment

[Source revision](https://github.com/coolblu/argus/tree/cfde60a597acbfb49d46b02a8cc6609d75512905) ·
Linux 6.18.64 x86-64 VM · AMD EPYC 9V74 · five vCPUs, four-core quota ·
16 GiB memory limit · tmpfs · Rust 1.101.0 release · FFmpeg 7.1.5.

These are synthetic, CPU-only measurements. No matching physical recorder
results are available yet. To repeat the six-stream test, use the
[reference job prerequisites](methodology.md#setup) on a GitHub-hosted runner.

```sh
cargo build --release --locked \
  --manifest-path benchmarks/reference/Cargo.toml --features archive \
  --target-dir target/reference
python3 -B benchmarks/compare_recording.py
```

[Individual trials (CSV)](recording.csv) · [Compare machines](methodology.md#comparing-machines) · [Earlier results](https://github.com/coolblu/argus/tree/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks) · [Documentation](../docs/README.md)

## Motion detection

Run this comparison on a single idle Linux core. The reference executable
uses C++20, OpenCV 4 (core, imgproc and video) and libyuv. These are benchmark
dependencies only. Run from the repository root with an unused temporary
directory and an available core in `$core`.

```sh
out=$(mktemp -d)
rustc --edition 2024 -C opt-level=3 benchmarks/motion.rs -o "$out/argus"
g++ -O3 -std=c++20 -march=native -I/usr/include/opencv4 benchmarks/motion_reference.cpp \
  -lopencv_video -lopencv_imgproc -lopencv_core -lyuv -o "$out/reference"
OMP_NUM_THREADS=1 OPENBLAS_NUM_THREADS=1 taskset -c "$core" \
  python3 -IB benchmarks/motion.py --rust "$out/argus" --reference "$out/reference" \
  --rounds 8 --passes 20 --seed 3827
```

For a CPU-specific comparison, also build the Rust executable with
`-C target-cpu=native`. To include an earlier detector built with the same
harness, pass its executable with `--baseline`. Keep all versions, flags and
seeds with the results. The harness uses seeded 48 by 27 brightness grids.
It starts a fresh background per scene and checks that the frame decisions
match when timed one at a time and in groups of 40.

Each JSON line gives median and p95 wall time in ns per call (one frame
or one entire group) and process CPU microseconds per frame, including
the warm-up, I/O and startup. The first pass supplies the decisions and
is excluded from wall-time quantiles. Timings omit video decoding, grid
extraction, archiving and notifications. Compare hit and false-event
counts as well as frame precision, recall and detection delay. The energy
test is only a change threshold. It has no spatial or temporal filter.
Synthetic motion and nuisance cases cannot establish field accuracy.
