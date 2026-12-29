# Detection and retention

[Run these tests](methodology.md#vision-tests) · [Recording performance](recording.md) · [Analysis feed](../docs/analysis.md)

**Every frame can be playable and a person can still go undetected.**
The longest labeled run preserved all 126,000 frames. Replaying missed
samples made all 1,980 staged visits visible to the model. It detected
1,140. A negative result is insufficient evidence for deleting video.

These are CPU experiments on a shared AMD EPYC 9V74 Linux VM with a
four-core quota, 16 GiB memory limit and software decoding. The inputs
are public images, public video and staged scenes. Repeated scenes
exercise load without adding independent examples. The recorder runs
without any of these models.

## Cost of analysis during recording

Six 60-second streams used two of each [profile](methodology.md#comparing-machines).
Each trial verified 4,200 frames, 180 two-second fragments and the same
258 selected pictures. Two single-threaded ONNX Runtime workers ran
YOLO26n at 512×288 and YOLOX-Nano on up to two detail crops per picture.
[Both paths](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/decoder-reuse.md#six-cameras-with-real-inference)
saved results before continuing. The order was review, live, live, review.

| Per minute of video | Reopen archive | Reuse verified pictures |
| --- | ---: | ---: |
| Mean recorder + analysis CPU seconds | 129.45 | 82.39 |
| Peak combined PSS, MiB | 495–507 | 441–443 |
| Visits matched within two seconds, out of 66 | 29–39 | 42–45 |
| Visits matched within five seconds | 62 | 62 |

Reusing pictures saved 36.4% of combined CPU time. All fragments still
underwent verification. On the live path a match took 1.60 s on average.
Waiting for the group to finish took 928 ms, receiving verified pictures
498 ms and inference 172 ms. The timer excludes missed visits and notification
delivery. Model startup and independent playback checks are outside CPU time.

Shortening the **source keyframe interval** from two seconds to one
raised matches within two seconds from 45–46 to 62 in a separate paired
test. Both settings found 62 by five seconds, with one visit gained and
one lost. CPU rose from 73.42 to 88.70 s per six-stream minute, MP4 size
from 82.19 to 92.64 MB and unmatched person boxes from 13 to 17.
Rotating archive files more often leaves the camera's cadence unchanged.

On [six 360p streams](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/detection-latency.md#processing-every-committed-interval),
CPU contention reduced on-time matches from 47 to 18 within two seconds,
despite the same 64/66 eventual matches. A second observer on the quiet
VM found 46 within two seconds and increased summed peak analysis PSS
from 162 to 279 MiB. Extra workers can compete with the recorder.

### Missed previews and recovery

In [30 minutes of paced video](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/retention-costs.md#mixed-feed-endurance)
the six streams repeated 66 visits thirty times. A single worker ran
YOLOX-Nano on previews. All 540 MP4s and 5,400 fragments matched playback.
Peak recorder PSS was 103.5 MiB. No verification queue filled, yet one
fragment took 5.43 s to verify. Live analysis missed **147/5,400 intervals**
and delivered 7,300/7,740 pictures. Median / p95 completion was 2.64 / 4.14 s.

| Preview analysis | Visible visits | Matched visits | Misses |
| --- | ---: | ---: | ---: |
| Live including final drain | 1,813 | 1,034 | 946 |
| After reopening 455 intervals | 1,980 | 1,140 | 840 |

Replay recovered all 440 displaced pictures. Six per-camera repair times
totaled 144.5 s. The slowest took 49.7 s. A single dim scene with short
visits accounted for 330 of the 840 misses.

<details>
<summary>Where analysis fell behind</summary>

- A separate hour-long run with an earlier selector preserved all 252,000
  frames and supplied live pictures for 10,773/10,800 intervals.
- In a [40-stream load test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/verification-sessions.md#live-verification-and-inference)
  with 28 SD, six HD and six HEVC streams, two observers reached only
  1,083/1,702 delivered windows over 124 s. All 53,320 recorded frames
  matched. The slowest sync-to-commit time was 3.95 s.
- A separate [reader outage](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/sample-recovery.md#exact-replay-and-failure-recovery)
  lasted 60 s. All 600 frames remained playable. Replay supplied all
  42 missed samples. The detector recognized seven of ten visits.

</details>

## Models and inference engines

The engines are ONNX Runtime (ORT), OpenVINO and OpenCV DNN. Each cell
shows **median / p95 in ms**, followed by **peak RSS in MiB** in
parentheses. Timing starts with a decoded image and ends with filtered
boxes, including resize, conversion and postprocessing. Memory includes
Python and model load.

Each model and engine pair used one logical CPU, batch one, a separate
process, four warmups and 16 timed COCO images. With so few samples a
single stall can determine the p95.

| Model | ORT | OpenVINO | DNN |
| --- | ---: | ---: | ---: |
| YOLOX-Nano | 19.8 / 23.4 (117) | 31.0 / 218.4 (189) | 31.2 / 49.9 (88) |
| YOLOX-Tiny | 103.2 / 135.7 (154) | 111.0 / 144.4 (217) | 117.1 / 186.0 (111) |
| YOLOX-S | 338.5 / 399.4 (222) | 390.4 / 508.0 (282) | 465.5 / 597.0 (168) |
| YOLOv5n | 87.7 / 128.3 (162) | 107.4 / 162.8 (207) | 134.0 / 189.8 (144) |
| YOLOv5s | 252.1 / 288.8 (222) | 289.2 / 330.1 (250) | 382.0 / 572.2 (189) |
| YOLOv10n | 115.0 / 197.6 (159) | 127.9 / 218.4 (210) | 124.5 / 171.5 (126) |
| YOLO11n | 117.2 / 167.6 (177) | 131.2 / 227.0 (237) | 142.9 / 203.3 (141) |
| YOLO26n | 104.2 / 211.4 (193) | 86.8 / 155.3 (219) | 117.1 / 246.0 (131) |

At 19.8 ms per call the fastest median already takes about 1.19 cores
for 30 feeds sampled twice per second, before video decode or tracking.
This estimate assumes the median holds under load. The VM had no GPU.

### What the models detected

Matched labels / unmatched predictions at 0.25 confidence with ONNX Runtime.
A match requires the right class group and intersection over union of at
least 0.50. Each label can match once. COCO128 includes training images
with 254 people and 65 vehicle labels. The 96 VisDrone validation images
have 2,644 people and 2,869 vehicle labels, many very small. Ignored regions
can contribute unmatched boxes. These counts cannot predict alerts per hour.

| People | COCO | VisDrone |
| --- | ---: | ---: |
| YOLOX-Nano | 151 / 70 | 74 / 70 |
| YOLOX-Tiny | 176 / 57 | 102 / 58 |
| YOLOX-S | 194 / 66 | 251 / 104 |
| YOLOv5n | 173 / 53 | 171 / 95 |
| YOLOv5s | 186 / 58 | 277 / 110 |
| YOLOv10n | 152 / 24 | 111 / 28 |
| YOLO11n | 168 / 39 | 170 / 38 |
| YOLO26n | 160 / 25 | 142 / 30 |

| Vehicles | COCO | VisDrone |
| --- | ---: | ---: |
| YOLOX-Nano | 17 / 9 | 656 / 397 |
| YOLOX-Tiny | 19 / 11 | 863 / 450 |
| YOLOX-S | 25 / 11 | 1,253 / 506 |
| YOLOv5n | 18 / 8 | 921 / 336 |
| YOLOv5s | 30 / 10 | 1,197 / 416 |
| YOLOv10n | 18 / 3 | 809 / 181 |
| YOLO11n | 17 / 5 | 975 / 251 |
| YOLO26n | 17 / 8 | 804 / 128 |

All three engines agreed on aggregate matches at this threshold. The
YOLOv5s vehicle run on VisDrone had 416 unmatched predictions with ORT
and 415 with the other engines. Even the strongest person result on
VisDrone was 10.5%. Lowering
YOLO26n to 0.10 raised matches from 142 to 291 and unmatched predictions
from 30 to 192. Compare thresholds at a shared false-alert budget.

<details>
<summary>Input shape, precision and preprocessing</summary>

- On six staged 640×360 H.264 streams, reshaping YOLO26n from 640×640 to
  512×288 cut mean primary CPU time from 129.3 to 47.3 ms. Primary matches
  fell from 49 to 45 of 66. Adding local crops brought both to 64.
  With preview pixels the rectangular model found only 31 before crops.
- On 80 COCO images and their dimmed copies, FP32 Nano matched 103 / 62
  people in 20.95 ms median on the originals. FP16 matched 103 / 63
  in 20.61 ms. Full static INT8 matched 25 / 3 in 26.55 ms. Six-image
  batches exceeded 130 ms. These results apply to the tested CPU exports.
- Skipping low-objectness cells reduced Nano adapter time on 224 images
  from 2.96 to 2.02 ms. YOLOv5n regressed on 24 images. In a separate
  [offline region search](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/analysis-costs.md#cutting-the-cost-of-a-temporal-revisit),
  processing 180 two-second luma grids took 4.20 CPU seconds instead of
  8.23 with identical heat maps. At 1080p the additional peak RSS fell from
  44.11 to 19.83 MiB with grouped conversion. Both exclude model inference.

See [input hashes](vision.sha256), [source files](vision.sources) and
[export and license notes](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/vision.md#options-and-obligations).
Review each checkpoint and its distribution terms separately.

</details>

## Short visits and long gaps

- **Visibility.** A 200 ms visit overlapped only two of ten sampling
  offsets at 1 fps. A motion burst caught it at all ten. Even at 10 fps
  Nano missed a 42-pixel subject in the same 12-second SD test.
- **Detection.** Across [14 staged sequences](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/detection-recall.md),
  345/402 visits appeared in the initial selection. Adding native crops
  and a second search through the interval exposed all 402. YOLO26n and
  Nano detected 290. In a harder six-feed test, 222 adaptive times
  exposed 31/60 people versus 18–26 at evenly spaced times. Additional
  regions raised matches from 8 to 46 at the cost of 75 more calls.
- **False triggers.** On 72 empty 20-second scenes including rain, grain
  and shake, 12 trigger times and 18 unmatched boxes came from a single
  background. In a separate sensitivity test 95 extra calls lost one
  previously detected person and gained none.

On the [public pedestrian clip](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/detector-tradeoffs.md#do-full-frame-labels-change-the-conclusion)
all 22 policies detected all 21 appearances. Across 795 frames at 10 fps,
each of the 19 labeled tracks could score one hit per two-second window
in which it appeared. This gave 240 possible hits. The longest gap for one person
includes unsampled frames and occlusions.

The table uses a minimum overlap (IoU) of 0.50. The selected schedule
made 80 calls, extra sampling made 140 and processing every frame made
795. YOLO26n used 512×288 inputs. Other boxes had no matching label.
CPU time covers the model calls.

| Model × calls | Hits | Gap (s) | Other boxes | CPU (s) |
| --- | ---: | ---: | ---: | ---: |
| YOLO26n × 80 | 218 | 11.4 | 66 | 5.0 |
| YOLO26n × 140 | 231 | 11.4 | 114 | 8.9 |
| Nano × 140 | 235 | 3.4 | 368 | 4.8 |
| YOLO26s × 140 | 236 | 7.0 | 104 | 66.5 |
| YOLO26n × 795 | 236 | 6.4 | 627 | 46.5 |
| YOLO26s × 795 | 238 | 6.0 | 664 | 396.8 |

On a dimmed copy, the first two policies each missed one person for
14 seconds straight. Even YOLO26s on every frame had a 6.1-second gap.

## Retention

The [retention test](evidence.py) copied two-second fragments of original
640×360 H.264 at 10 fps without re-encoding. It verified the selected
frames against the source and checked the original files for changes.
Each sparse test had one 2.5-second visit in a minute. Percentages are
the share of MP4 bytes kept, excluding indexes and filesystem overhead.

| Policy | Day | Rain | Dim |
| --- | ---: | ---: | ---: |
| Motion | 13.05% | 11.05% | 10.01% |
| Either | 13.05% | 11.05% | 53.31% |
| Context | 19.61% | 17.68% | 90.03% |
| Outage | 29.34% | 27.58% | 96.70% |

**Either** keeps motion or a model hit. **Context** also keeps adjacent
fragments. **Outage** applies Context with four seconds of analysis missing.
Every [policy](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/evidence.md#what-counts-as-evidence)
preserves unassessed fragments. Removing the subject entirely
still left 90.03% of the dim scene under Context.

Over 66 dense visits, motion kept 43.80% of bytes and lost 60/426 event
frames. Either kept all event frames at 69.48%. Context preserved all
required windows at 98.56%. Even perfect labels needed 80.15% to retain
one second on each side of those visits. Across 120 harder dim visits,
Either lost 17 entire visits. Adding one second around triggers still
lost 12 at 80.76% of the original size. Motion missed all 480 labeled
frames in two static clips. These tests give no safe fixed savings target.

### Storage budget

Multiply the **sum of measured Mb/s by 10.8** for decimal GB/day.
Six continuous 2 Mb/s feeds use 129.6 GB/day, or 47.3 TB/year before
overhead. Measured allocation including indexes projected to 156.45 GB/day
for six repeating test patterns and 118.47 GB/day for the labeled mix.
These are VM file allocations. Measure actual day and night traffic and
subtract the [space reserve](../docs/service.md#space-limits) before
estimating days of retention. Source outages remain unknown.

[All benchmarks](README.md) · [Run the model comparisons](methodology.md#model-benchmarks)
