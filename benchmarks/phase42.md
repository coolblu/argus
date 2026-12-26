# Phase 4.2 · Verification under load and short events

Keep recording independent of analytics. The recorder now waits for input
before starting a muxer and publishes each verified fragment separately.
Adaptive sampling is opt-in. Neither tested detector provided a safe basis
for deleting video. No model, accelerator or runtime has been selected.

All measurements used the Linux VM with AMD EPYC 9V74, a four-CPU quota,
16 GiB RAM, overlay storage, Rust 1.101.0 and FFmpeg 7.1.5. We used generated
video and public stills. The RTX 5060, physical storage, real cameras,
network outages and power cuts remain untested.

## Two failures reproduced

1. **Empty reconnect at shutdown.** Three short runs of 40 synthetic SD
   inputs on the previous build passed. To isolate the race, send four
   seconds of H.264 at 640×360, 10 fps, then close an empty second
   connection. Restrict the diagnostic pipe to delay the worker during
   SIGTERM. Previously FFmpeg tried to probe empty input, exited 187 and
   the supervisor returned 1. Now the supervisor returns 0. Both versions
   replayed all 40 frames. The [earlier failure](phase41.md) lacked a
   diagnostic log, so the exact cause of that incident remains unknown.
   The worker polls for input within the idle deadline and checks queued
   bytes even on stop. Tests still require corrupt input to produce an
   error and queued valid bytes to drain. The event API is enabled on the
   existing Unix rustix dependency. No new package is required.
2. **A late index failure rolled back an earlier decode.** Reject the
   insert beginning at 4 s with a SQLite trigger. The old batch preserved
   only 0–2 s. The new worker exposes 0–4 s, returns failure, and leaves
   4–10 s unknown until recovery after removing the trigger. Both
   regression tests failed on the old behavior and passed after repair.

For a controlled backlog, send 16 s of 1080p H.264 at 10 fps in a burst
while a second SQLite connection holds the writer lock. Release it after
the source reconnects. Time the eight acknowledgments from unlock. Each
of six pairs alternated build order. Independent playback of each fragment
and complete file matched the 160-frame source every time.

| Median after unlock | Previous batch | Individual commits |
| --- | ---: | ---: |
| First acknowledgment | 111 ms | 125 ms |
| Second | 1,285 ms | 301 ms |
| Last | 1,285 ms | 1,276 ms |
| All 48 observations per build | 1,270 ms | 707 ms |
| WAL size after burst | 32,992 B | 131,872 B |

This made verified footage searchable earlier in a backlog. Total drain
time barely changed. The new path uses a cached statement and preserves
SQLite FULL synchronization. The extra commits cost about four times the
WAL bytes in this burst. WAL size here does not estimate annual writes or
physical-disk latency. The paired comparison preceded adaptive sampling.

## Forty simultaneous feeds

Use 28 H.264 640×360 and six H.264 1920×1080 streams at 10 fps, plus six
HEVC 1280×720 streams at 15 fps. Repeat a four-second pattern at real-time
average byte rate, stagger starts over two seconds and use closed two-second
GOPs without B-frames, ten fragments per file. Scrub the opening interval
of one stream of each type during recording. Run YOLOX-Nano through ONNX
Runtime CPU at low priority on one CPU. Kill the scheduler at the first
sample at or beyond two-thirds of the source duration. Read committed
ends after waiting for its death and require subsequent progress on every
camera. Check every fragment and whole MP4 against source timing, sizes
and decoded pixel checksums. Only byte-identical inputs share a cached
decode by SHA-256.

| Recording run | Frames matched | Verified fragments | Peak queue wait | Peak close to verified | Recorder / observer PSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 120 s, concurrent VM jobs, 10 s scrub | 51,600 | 2,400 | 10,306 ms | 12,317 ms | 1,176.6 / 92.7 MiB |
| 32 s, quiet capture, 6 s scrub | 13,760 | 640 | 47 ms | 1,552 ms | 1,118.4 / 100.0 MiB |

Neither run filled a verification queue. Committed ends immediately after
scheduler death ranged from 80–82 s and 22–24 s respectively. All sources
finished. Peak send lateness reached 1.258 s and 0.881 s. The synthetic
sender tolerates stalls that a camera might not. Close to verified starts
after fragment synchronization and excludes waiting for a keyframe.
The differing workloads and durations prevent attributing the latency
difference to any one factor. Neither run establishes sustainable capacity.

PSS counts resident pages proportionally. The recorder number is a sampled
peak across worker groups including FFmpeg. The observer number is one
measurement including the scheduler before termination. The load generator
is separate. These data do not establish a reduction in memory use.

| Run | Sent pairs | Skipped fragments | Inferred pictures | Replaced | Unaccounted at stop | Inference p50 / p95, µs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 120 s | 1,623 | 777 | 1,624 | 1,538 | 84 | 24,349 / 127,802 |
| 32 s | 458 | 182 | 561 | 281 | 74 | 22,607 / 93,718 |

Every successful datagram held two pictures in these motion-heavy feeds.
The scheduler rotates ready cameras between credits. With a slow consumer
a newer pair can replace unserved pictures. Skips include intentional
downtime. Replacement counts arrive with the next delivered picture, so
the remainder includes queued pictures and unreported losses. Inference
includes color conversion and postprocessing. The final short run also
enforced a received interior timestamp and a sent pair per camera. For the
long run each last received timestamp was interior and all 40 sender logs
reported pairs. The longer run preceded that guard and a simplification
to the scheduler's fixed-size write.

A separate pinned decoder trial compared identical two-second fragments
with no previews, fixed sampling and adaptive sampling. Four workers per
mode ran in alternating order, one warm-up and four timed repeats each.
The probe checked reply lengths, timestamps and preview bytes against
FFmpeg independently. Median decoder main-thread CPU times from Linux
schedstat in µs were as follows.

| Format | Off | Fixed | Adaptive |
| --- | ---: | ---: | ---: |
| SD H.264 | 26,752 | 26,349 | 27,916 |
| HD H.264 | 212,720 | 211,407 | 187,914 |
| HEVC | 182,564 | 228,896 | 211,040 |

Other VM workloads overlapped. The variation masks small copy costs.
Full decoding and inference are still well above a few microseconds.
Retain the fidelity checks and budget for queue delay separately.

## Why adaptive previews cannot authorize deletion

The optional Rust path samples an 80×45 grid of luma values on decoded
pictures until it has two changes. At least eight locations must change
by more than 20 from the prior picture. Keep the opener and first change,
replacing the opener if another change occurs at least 500 ms after the
first. Reset at each fragment. A quiet fragment sends only the opener.
The thresholds are experimental. A departure can displace the only
picture showing an arrival. One or two 86,408-byte records travel in a
single nonblocking datagram after decode validation, before index commit.
The scheduler holds at most 172,816 payload bytes per camera plus a shared
receive buffer, allocator overhead and kernel queues. Insufficient socket
buffers can lose an entire pair. The recorder never waits for a prediction.

For each 60 s scene, generate H.264 640×360 at 10 fps from COCO128 images
30 and 431. Composite the same labeled person photo ten times for
0.2–4.0 s, varying size, placement and movement. Use unchanged color,
40% grayscale with seeded Gaussian noise, or 200 moving streaks per
picture. These are stress fixtures with conspicuous edges. They do not
represent natural motion, infrared imaging or genuine weather.

Record and replay all 600 frames per scene, checking adaptive preview
pixels against independent whole-file decodes. Evaluate the same 320×180
inputs with ONNX Runtime CPU and reuse predictions at identical timestamps.
Fixed takes each opener and uniform takes every tenth frame. A hit requires
one person match during the event with confidence ≥0.25 and IoU ≥0.50.
For hypothetical retention, trigger on a person, car, bus or truck at
the same confidence, pad 1 s each way, then round out to whole two-second
fragments. Count initialization bytes once per retained file. Also price
keeping entire six-second files. Check archive hashes before and after.
No footage is removed. This isolated trial consumed every preview and
does not model scheduler losses under load.

| Scene and detector | Event hits of 10, fixed / uniform / adaptive | Adaptive samples | Adaptive event frames lost of 98 | Adaptive bytes kept, fragments / files |
| --- | ---: | ---: | ---: | ---: |
| Day, YOLOX-Nano | 2 / 4 / 9 | 42 | 18 | 63.8% / 83.0% |
| Day, YOLO26n | 2 / 4 / 8 | 42 | 25 | 57.9% / 74.4% |
| Dim, YOLOX-Nano | 2 / 4 / 3 | 60 | 0 | 100% / 100% |
| Dim, YOLO26n | 2 / 4 / 2 | 60 | 52 | 16.6% / 40.0% |
| Rain, YOLOX-Nano | 2 / 4 / 2 | 60 | 52 | 18.3% / 40.6% |
| Rain, YOLO26n | 2 / 4 / 3 | 60 | 41 | 24.9% / 50.8% |

Both detectors missed the small daylight appearance lasting 1.8 s despite
samples inside it. In dim light and rain, noise filled the two slots at
0.1 and 0.6 s in every fragment. In dim light Nano triggered 22 times
outside the staged intervals, retaining all bytes despite only three
matched events. A storage result near 10–25% concealed major omissions.

An additional offline experiment used an 8×8 area average per grid cell.
First confirm that sparse selections on the decoded source reproduce the
actual recorder timestamps in all three scenes. Then change only the grid
reduction, keeping the same detector inputs and thresholds. This used
42 samples per scene. Nano matched 8/10 in daylight, 7/10 in dim light
and 8/10 in rain. YOLO26n matched 8/10 throughout. It missed two small
targets in all three scenes. This comparison reuses the same fixtures
that exposed the problem. It needs held-out clips and CPU measurements
before inclusion in the recorder.

## Validation and reproduction

The all-feature workspace passed 42 tests including the doctest in both
debug and release. The default recorder passed 12. Six Python tests
covered scoring, temporal rules and byte accounting including shared
headers and partial event loss. Four deliberate defects in disposable
copies failed the intended tests. They reset the scheduler cursor, excluded
the 500 ms boundary, duplicated a picture and undercounted displaced pairs.
The adaptive integration test checks two moving boxes at 400 and 900 ms,
their actual luma, a subsequent quiet fragment and playback coverage.

A 250,000-byte file limit preserved 20 matching frames and marked 2–8 s
unknown. A locked writer did not expose pending entries or stop the other
camera. Both eventually yielded 120 matching frames. A stalled muxer was
reaped. Restoring the full eight seconds required source replay.

Use the [Phase 4 setup](vision.md#reproduction) with the pinned Nano,
YOLO26n and COCO128 inputs. Run in a Linux VM with Unix sockets, on
disposable media. The benchmarks deliberately interrupt their own workers.

```sh
./scripts/check
cargo test --locked -p argus-recorder
cargo test --release --locked --workspace --all-features
cargo build --release --locked --all-features
python3 -B benchmarks/test_vision.py -v
python3 -B benchmarks/archive_faults.py
python3 -B benchmarks/scenes.py "$V"
export MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072
python3 -B benchmarks/sample_load.py "$V" --counts 28 6 6 --seconds 120 --scrub 10 --adaptive
python3 -B benchmarks/sample_load.py "$V" --counts 28 6 6 --seconds 32 --scrub 6 --adaptive
```

The accompanying bundle's `validation/` directory holds the raw results,
the baseline comparison probes and instructions. The next experiments
should isolate verification delay under repeatable CPU and storage
pressure and score unseen moving footage with explicit blind intervals.
Keep independent recording active and missing coverage marked unknown.
