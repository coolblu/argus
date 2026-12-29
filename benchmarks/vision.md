# Phase 4 · Detection and recording in the VM

**Decision.** Keep detection experimental. Use YOLOX-Nano as a low-cost
reference, retain YOLOX-S as a larger permissive-code comparator, and
use YOLO26n as a quality challenger pending licensing review. Retain the
original compressed video independently of these predictions. A detector
miss, skipped sample, disconnected worker or missing source interval says
nothing conclusive about whether a scene was empty.

The Linux VM used an AMD EPYC 9V74, a four-CPU quota, 16 GiB of memory,
overlay storage, Rust 1.101.0 and FFmpeg 7.1.5. No camera, patient data,
private network, GPU or physical production disk participated. All detector
dependencies are confined to optional Python benchmarks. The recorder
keeps its Rust and FFmpeg path, with no new Cargo dependency, model,
inference backend, telemetry endpoint or runtime selection logic.

## Detection experiment

The [input manifest](vision.sources) and [digests](vision.sha256) identify
eight published ONNX graphs and two public archives. The detector runs
at batch one, pinned to one logical CPU, one thread requested per library.
Each engine/model pair runs in a fresh process. The raw records give load
time, five warmups, p50/p95 in microseconds as
`[engine call, BGR image to filtered boxes]`, proportional memory at the
end of each dataset and process peak RSS. The second time includes resize,
color and layout conversion, normalization, output decoding and suppression
where required. It excludes reading and decoding JPEGs, scoring, tracking,
queueing and ingest. Some runs overlapped other VM experiments. The broad
sweep describes shared-load behavior. Small speed differences cannot rank
engines. Shared pages also affect PSS while peers run.

- [YOLOX](https://github.com/Megvii-BaseDetection/YOLOX/blob/main/demo/ONNXRuntime/onnx_inference.py)
  uses top-left BGR padding, unnormalized float input and stride-grid
  decoding. Nano and Tiny use 416 pixels. S uses 640.
- Other exports use 640, centered RGB padding and normalization by 255.
  The v5 exports take FP16 input. The rest use FP32. OpenVINO requests
  FP32 internal execution. Input precision does not establish kernel precision.
  YOLO11 has class scores without a separate objectness term. YOLO10 and
  YOLO26 return final boxes. For dense outputs use the highest scoring
  class with class-aware NMS at 0.65 IoU and cap results at 300.
- [COCO128](https://docs.ultralytics.com/datasets/detect/coco128/) uses
  training images. Treat the 128 images as a preprocessing sanity check.
  Two images lack label files. The labels contain 254 people and 65
  car/bus/truck boxes. They cannot establish generalization.
- [VisDrone DET validation](https://github.com/VisDrone/VisDrone-Dataset)
  supplies a domain shift and small-target stress test. Select 96 evenly
  spaced entries from 548 sorted image paths. Combine pedestrians and
  people, and separately combine cars, vans, trucks and buses. Exclude
  invalid labels and all other classes. The denominators are 2,644 people
  and 2,869 vehicles. Adjacent views may be correlated. The sample does
  not represent fixed security cameras, night vision, packages or plates.
- Rank detections by score. Match each to at most one unused same-group
  label at IoU ≥ 0.5. Evaluate confidence thresholds 0.10, 0.25 and 0.50.
  Scores across vendors have different calibrations. Predictions on ignored
  regions can count as unmatched, so these counts are diagnostic. This
  is neither official AP nor a false alarm rate per hour.

### What the models found

Counts at 0.25 confidence from ONNX Runtime. Each cell lists matched
labels followed by unmatched predictions. On this criterion, one
unmatched VisDrone vehicle prediction for v5s differed between engines
(416 with ORT, 415 elsewhere). All 24 combinations agreed on aggregate
match counts at this threshold. Agreement in counts does not guarantee
identical boxes or scores.

| Export | COCO people | COCO vehicles | VisDrone people | VisDrone vehicles |
| --- | ---: | ---: | ---: | ---: |
| YOLOX-Nano | 151 / 70 | 17 / 9 | 74 / 70 | 656 / 397 |
| YOLOX-Tiny | 176 / 57 | 19 / 11 | 102 / 58 | 863 / 450 |
| YOLOX-S | 194 / 66 | 25 / 11 | 251 / 104 | 1,253 / 506 |
| YOLOv5n | 173 / 53 | 18 / 8 | 171 / 95 | 921 / 336 |
| YOLOv5s | 186 / 58 | 30 / 10 | 277 / 110 | 1,197 / 416 |
| YOLOv10n | 152 / 24 | 18 / 3 | 111 / 28 | 809 / 181 |
| YOLO11n | 168 / 39 | 17 / 5 | 170 / 38 | 975 / 251 |
| YOLO26n | 160 / 25 | 17 / 8 | 142 / 30 | 804 / 128 |

YOLOv5s matched the most VisDrone people at 0.25, only 10.5% of labels.
YOLOX-S matched the most vehicles at 43.7%. At 0.50 YOLOX-S led both
counts (131 and 872). Moving YOLO26n from 0.25 to 0.10 roughly doubled
person matches, 142 to 291, but unmatched person predictions grew from
30 to 192. YOLO11n also warrants comparison at a matched alert budget.
The newest export did not dominate. Tune operating points by scene on a
separate calibration split before scoring held-out events.

### Sequential CPU timing

A separate run executed all 24 pairs sequentially on the same logical
CPU with the final adapters. Each fresh process loaded the same first
20 sorted COCO images. Exclude the first four calls and time the next 16.
Each cell gives **median / p95 milliseconds** from decoded BGR to boxes.
Peak RSS is in MiB for the three engines in column order, including
libraries, Python and loading. The small sample makes p95 sensitive to
single stalls. This is a feasibility screen on a shared VM.

| Export | ONNX Runtime | OpenVINO | OpenCV DNN | Peak RSS |
| --- | ---: | ---: | ---: | ---: |
| YOLOX-Nano | 19.8 / 23.4 | 31.0 / 218.4 | 31.2 / 49.9 | 117 / 189 / 88 |
| YOLOX-Tiny | 103.2 / 135.7 | 111.0 / 144.4 | 117.1 / 186.0 | 154 / 217 / 111 |
| YOLOX-S | 338.5 / 399.4 | 390.4 / 508.0 | 465.5 / 597.0 | 222 / 282 / 168 |
| YOLOv5n | 87.7 / 128.3 | 107.4 / 162.8 | 134.0 / 189.8 | 162 / 207 / 144 |
| YOLOv5s | 252.1 / 288.8 | 289.2 / 330.1 | 382.0 / 572.2 | 222 / 250 / 189 |
| YOLOv10n | 115.0 / 197.6 | 127.9 / 218.4 | 124.5 / 171.5 | 159 / 210 / 126 |
| YOLO11n | 117.2 / 167.6 | 131.2 / 227.0 | 142.9 / 203.3 | 177 / 237 / 141 |
| YOLO26n | 104.2 / 211.4 | 86.8 / 155.3 | 117.1 / 246.0 | 193 / 219 / 131 |

YOLOX-Nano with ORT took 17.95 ms in the engine and 19.77 ms
end to end at the median. That implies about 51 serial calls per second
under ideal conditions. At two calls per second on 30 feeds the median
alone implies roughly 1.19 single-core seconds per second, before decoding,
tracking or queueing. The 30-source recorder used 64.7 CPU seconds in
24 seconds of source time including startup and drain. Combining those
rough estimates would consume almost the entire four-core quota, above
the [earlier proposed 2.8-core budget](continuity.md). A short trial is
insufficient to admit that workload. OpenVINO was faster than ORT on
YOLO26n in the sequential run. OpenCV used less peak RSS for Nano.
No single number here predicts performance on a Ryzen or RTX system.

## Small and short appearances

At 0.25 confidence, four overlapping crops increased YOLOX-Nano's VisDrone
person matches from 74 to 278, with unmatched person predictions rising
from 70 to 173. YOLO26n went from 142 to 373 matches and from 30 to 68
unmatched. Its vehicle matches rose from 804 to 1,292. Each crop spans
60% of both image dimensions, one at each corner. Merge with class-aware
NMS at 0.5 IoU. This costs four forward passes. Even the tiled YOLO26n
missed 2,271 person labels. Prefer evaluating narrow high-resolution
zones where the scene geometry makes them valuable.

[Shadow replay](shadow.py) staged five appearances of one labeled public
image (COCO 431) on a neutral canvas. Durations were 200, 500, 1,200,
1,700 and 3,600 ms. The tile heights were 300, 220, 80, 42 and 265 pixels.
The first four tiles moved slowly. The last stayed still. This is a
controlled timing test with abrupt changes and a repeated person, far
easier than a real entrance. It does not test identities or tracking.

Each model ran on a 12-second 640×360 H.264 recording at 10 fps, without
B-frames, split into two files and six closed GOPs. The test compared
timestamps and decoded frame checksums across source, extracted fragments
and files before analyzing the actual playback. At 0.25 confidence
YOLOX-Nano matched 55 of 72 labeled frames. YOLO26n matched all 72 with
three additional unmatched person predictions. A hit requires a matching
box on a labeled frame.

| Schedule starting at zero | Calls out of 120 | Nano appearances found | YOLO26n appearances found |
| --- | ---: | ---: | ---: |
| 1 fps | 12 | 2/5 | 3/5 |
| 2 fps | 24 | 4/5 | 5/5 |
| 5 fps | 60 | 4/5 | 5/5 |
| 10 fps | 120 | 4/5 | 5/5 |
| 1 fps plus motion bursts | 61 | 4/5 | 5/5 |

The adaptive schedule uses changes of more than 20 gray levels in at
least 32 pixels on a 160×90 thumbnail. It samples the changed frame and
four more, extending on each new trigger. It still needs a cheap frame
path. Replaying full-rate predictions offline estimates call counts
and source-clock delays only. It does not demonstrate wall-clock savings.
The 200 ms event aligned with only two of ten possible 1 fps sampling
offsets and two of five at 2 fps. Both models saw it at all ten offsets
with bursts. Nano missed the 42-pixel tile even at full rate. Measure
low-contrast entries, stationary subjects, weather, occlusion, headlights
and scene cuts before trusting such a policy. Never expire footage based
on this experiment.

## Options and obligations

| Candidate | Evidence and deployment tradeoff |
| --- | --- |
| [YOLOX](https://github.com/Megvii-BaseDetection/YOLOX) | Apache-2.0 code. The project reports 25.8 and 32.8 COCO AP for Nano and Tiny. Small graphs, explicit decode and NMS, older exports. Review each checkpoint separately. |
| [YOLOv5 v7.0](https://github.com/ultralytics/yolov5/blob/v7.0/LICENSE) | GPL-3.0 at this tag. Dense FP16 exports increase CPU conversion and output cost. |
| [YOLOv10](https://github.com/THU-MIG/yolov10/blob/main/LICENSE) and [Ultralytics YOLO11/26](https://www.ultralytics.com/license) | AGPL-3.0 code. Ultralytics also offers commercial terms. Review weights, distribution, modifications and network use before adoption. NMS-free graphs reduce adapter work. |
| [RT-DETR](https://github.com/lyuwenyu/RT-DETR) | Apache-2.0 project. R18 reports 46.5 AP on COCO at 640. A larger transformer comparator for later GPU testing. Its vendor throughput is hardware-specific. No local result. |
| [ONNX Runtime](https://onnxruntime.ai/docs/execution-providers/) | MIT core. A common graph supports CPU, CUDA and TensorRT providers. Inspect actual operator placement and reject unapproved CPU partitions in GPU trials. [ort](https://github.com/pykeio/ort) is a Rust binding with a native library and version-matching obligation. |
| [OpenVINO](https://github.com/openvinotoolkit/openvino) | Apache-2.0 toolkit. CPU engine measured on AMD. Intel device support adds value only if those targets matter. Compilation and plugin packaging carry startup and maintenance costs. |
| [OpenCV DNN](https://github.com/opencv/opencv) | Apache-2.0 core. Useful independent import and output cross-check. Shipping another large native computer vision stack solely for inference needs a measured benefit. |
| [tract](https://github.com/sonos/tract) | MIT or Apache-2.0 original code. Attractive for Rust CPU deployment if export compatibility, performance and memory hold. No measured GPU path here. |
| [TensorRT](https://docs.nvidia.com/deeplearning/tensorrt/latest/performance/best-practices.html) | Test on the actual 5060 later. NVIDIA runtime terms, platform-specific engines, build time, cache invalidation and driver compatibility matter. No CUDA or TensorRT result in this VM. |

These are upstream signals. No license was selected. Check artifacts,
training data, binaries and transitive notices independently. Keep dataset
and weight downloads outside the repository. No model file is bundled.

## Repeated timeline lookups

Use `argus-recorder history DIR --stdin` for interactive index browsing.
One read-only SQLite connection reuses a prepared statement. Each bounded,
newline-terminated time window gets a new view of committed rows. Replies
end in `done`. A failed or unfinished reply is unusable. This does not cache
answers or relax CRC, decoding, sync or commit rules.

[The history benchmark](history.py) built a single-camera 365-day SQLite
index with 15,767,999 two-second entries and one deliberate two-second gap.
It verified the exact three output ranges on every request. The index used
1,338,716,160 bytes. These measurements include pipe round trips and
formatting, with a warm OS page cache and 200 repetitions of the same
window after the first request. They exclude media I/O. A new process
and a first lookup still cost tens to hundreds of milliseconds under load.

| Window | Warm median | Warm p95 | New process, three trials |
| --- | ---: | ---: | ---: |
| 1 minute | 15.5 µs | 40.3 µs | 55–159 ms |
| 1 hour | 360 µs | 473 µs | 54–147 ms |
| 1 day | — | — | 138–249 ms |
| 365 days | — | — | 9.20–10.54 s |

A full scan still reads each selected row. A seven-day index returned
30.9 µs and 327 µs medians on the short windows with an hour-window p95
of 2.27 ms under contention. There is no microsecond deadline guarantee.
A later design could maintain merged time summaries transactionally if
wide browsing needs it. It would require backfill, repair and invalidation
tests. A summary cannot establish byte availability.

## Recording isolation and memory

The [load harness](vision_load.py) uses one disposable low-priority
process pinned to one CPU. It polls the newest committed fragment of
each synthetic camera in round-robin order, releases the read-only
database connection, checks the exact indexed bytes against CRC32,
then decodes the first picture in a separate FFmpeg invocation and runs
YOLOX-Nano with ONNX Runtime. The only backlog is the last timestamp
per source. Overtaken two-second analysis opportunities count as skipped.
There is no write access needed by the observer and the recorder never
waits for it. The experiment shares the VM user and filesystem. Process
separation alone provides no access control or CPU reservation.

The observer sends itself SIGKILL after processing a fragment with end
time at least 12 seconds. The parent observes death through a Linux pidfd,
checks the committed end on camera zero, then requires later playback
through the expected end of every source. Feed generation uses advancing
timestamps on a repeated four-second test pattern, staggered starts over
two seconds, six fragments per file, closed two-second GOPs, no B-frames.
The harness compares timestamps, durations, frame sizes and decoded
checksums of the originals, extracted fragments and whole archives.
Byte-identical media share a playback cache. Synthetic senders can wait
for the receiver, so real-time camera drop resistance remains unproven.

The recorder releases each fragment body once written, before sync and
the next blocking read. Recovery releases the scanned body before it
re-reads stored bytes for independent verification. The parent truncates
the shared decoder input only after receiving a full reply. An idle
decoder now holds zero bytes of compressed input. Across samples with
at least one decoder active, the 22-feed aggregate median temporary
file length was 8,192 KiB before and 170 KiB after. This is a measure of
live buffered bytes, separate from resident memory. Releasing memory can
cost page faults on reuse. We retained the independent decode, CRC,
timestamp and keyframe checks and the retry of the same operation on
worker death. No alternate verification path was added.

| Cameras · seconds | Matched frames | Detector samples · skipped | Camera zero at death check | Peak queue wait | Max sync to commit | Recorder peak PSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 22 · 20 | 4,600 | 24 · 46 | 12 s | 34 ms | 1,590 ms | 643.5 MiB |
| 30 · 24 | 7,680 | 28 · 68 | 14 s | 1,674 ms | 3,359 ms | 864.9 MiB |

The 22-feed mix was 16 H.264 640×360 at 10 fps, four H.264 1920×1080
at 10 fps, and two HEVC 1280×720 at 15 fps. The 30-feed mix used
22, four and four respectively. Each source played through the end.
No verification queue filled. Worst sender delays were 230 and 153 ms.
The observer processed at least one picture on 22/22 and 28/30 sources
respectively. Skips count jumps between observed fragment positions,
excluding unsampled tails, cameras never reached and frames within GOPs.
The observer alone used 73.5 and 92.0 MiB PSS just before death, excluding
its transient FFmpeg child. Both trials used glibc with one arena and a
128 KiB trim threshold. Other benchmark processes ran concurrently.
These runs exercise contention and loss of the observer. They cannot
isolate its exact incremental cost.

An archive observer that launches FFmpeg for each sample is too slow for
alerts. Keep it as an isolation test. A future live worker should own a
bounded input independent of the verifier. Prefer substreams from a
supported source. Compare a second low-resolution decoder with copying
selected thumbnails out of a healthy decoder into a fixed-size buffer.
No shared reference can pin verification frames. If analytics stalls,
overwrite only pending analysis samples, maintain per-camera counters and
show analysis gaps. Keep recording and verification independent, including
during restart. Live analysis can run ahead of evidence publication. Link
an alert to playback only after its archive range is available.

### Allocator experiment

All single-run 22-source comparisons used the same 20-second profile and
matched 4,600 frames. Phase 3.8 showed 655.0 and 656.6 MiB peak PSS in
two trials. Phase 4 showed 661.0 MiB with the default allocator, 633.0
with a 128 KiB trim threshold and 618.1 with the experimental settings
below. The last value is 6.5% below the Phase 4 default trial. Worker CPU
seconds were 44.34, 46.79 and 40.85 respectively. Peak sync-to-commit
delays were 3.33, 2.30 and 2.38 seconds. Load varied during these tests.
An older build also reached 602.6 MiB with one arena and a 128 KiB trim
threshold. There is no demonstrated total PSS win from the code change
alone. The VM measured PSS at intervals, which can miss transients and
unmapped shared memory. The allocator experiment stays opt-in pending
longer paired runs with allocation, latency and recovery measurements.

```sh
MALLOC_ARENA_MAX=1 MALLOC_MMAP_THRESHOLD_=65536 MALLOC_TRIM_THRESHOLD_=65536 \
python3 -B benchmarks/watch.py --counts 16 4 2 --seconds 20 --stagger --archive-fragments 6
```

### Reliability checks

The debug and release all-feature suites ran 26 recorder integration
tests, six timeline tests and one doctest each. The default recorder
suite ran 12 tests. The new session test failed against the previous
CLI. A disposable mutant retaining one read transaction across requests
missed a new interval of 1,500–2,400 ms. A second mutant omitting the
truncate retained 22,183 bytes on a drained test feed. Both assertions
passed with the original changes. Dedicated fault probes forced a file
write limit (only 20 frames published, 2–8 seconds unknown), a blocked
writer (120 healthy and 120 recovered frames, no uncommitted visibility)
and a stalled muxer (reaped, eight seconds restored by source replay).

Three separate scoring and sampling tests caught repeated use of one
label, rejection of an exact IoU boundary and an extra motion-burst frame
in disposable copies. This validates those oracles, without certifying
every export's preprocessing against its training implementation.

## What would justify selecting a backend

1. Use a consented, locally labeled set with separate cameras or days for
   calibration and evaluation. Include quiet hours, darkness, pets, fast
   approaches, small distant people, partially visible vehicles and a
   package left behind. Report event recall by duration and target size,
   unmatched alerts per camera-hour, onset latency, skipped time and
   confidence intervals. Review missed events against the independent
   recording. A public-image ranking cannot answer those questions.
2. On the eventual Linux host compare ORT CPU, ORT CUDA and TensorRT FP16
   at batch sizes 1, 4 and 8. Measure transfer, resize, inference, NMS,
   memory, cold start and end-to-end p95 and p99 under decode contention.
   Verify provider assignment per operation. Validate INT8 only with
   separate calibration data and a new recall comparison. Test the
   installation, warm restart and model upgrade path without automatic
   switching of inference engines.
3. At 22, 30 and 40 continuously available sources, even 2 fps demands
   44, 60 and 80 inferences per second before crops, bursts or other AI.
   Test an admission budget for analytics based on measured queue age and
   headroom. Include simultaneous motion, blocked storage, detector stalls
   and repeated restarts. Reject configurations that introduce recording
   gaps, corrupt output, unbounded queues or unacceptable verification
   delay. No production GPU capacity or retention claim follows here.
4. Keep the independent office recorder and alarm operational. Where a
   device exposes only event clips, mark unobserved time explicitly. No
   local detector can recover video that the camera never supplied.

## Reproduction

Use a disposable Linux VM with Python 3.12, procfs and pidfds. Install the
[archive prerequisites](../docs/archive.md#record-an-archive) first. Review the public inputs and
their terms before placing them in a scratch directory. Set `V` to that
absolute directory. The optional environment used NumPy 2.3.5, OpenCV
headless 5.1.0.95, ONNX Runtime 1.32.0 and OpenVINO 2026.5.1. Obtain the
files named in `vision.sources` from those exact URLs. The scripts do
not download files. Run offline after setup. Only run trusted exports.
The shadow benchmark opens a local Unix socket. The load test deliberately
kills its own observer. Use temporary synthetic data exclusively.

```sh
cargo build --release --locked -p argus-recorder --features archive
manifest="$PWD/benchmarks/vision.sha256"
(cd "$V" && sha256sum -c "$manifest") || exit 1
export PYTHONDONTWRITEBYTECODE=1 OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1
export ORT_DISABLE_TELEMETRY=1 OPENVINO_TELEMETRY_DISABLED=1
python3 benchmarks/test_vision.py -v
for m in nano tiny yoloxs v5n v5s v10n v11n v26n; do
  for e in ort ov opencv; do
    python3 benchmarks/detectors.py "$V" "$m" "$e" || exit 1
  done
done
for m in nano v26n; do
  python3 benchmarks/detectors.py "$V" "$m" ort --tiles
  python3 benchmarks/shadow.py "$V" "$m"
done
timeout 350 python3 benchmarks/history.py --days 365
MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072 \
  python3 benchmarks/vision_load.py "$V" nano
MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072 \
  python3 benchmarks/vision_load.py "$V" nano --counts 22 4 4 --seconds 24
```

The optional VM evidence bundle includes the separate sequential latency
runner. From the bundled `argus/` directory, with the exports above, use
`PYTHONPATH=benchmarks python3 -B ../validation/latency.py "$V"`.
