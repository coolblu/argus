# Phase 4.1 · What we can safely accelerate

Keep full recording and independent verification. The new Rust scheduler
can feed an experimental detector from an existing decode. One picture
per two-second GOP missed short appearances. Do not use this signal to
discard footage or report an empty scene. No production detector or
inference runtime was selected.

These experiments used a Linux VM on AMD EPYC 9V74, four CPU quota,
16 GiB RAM, overlay storage, Rust 1.101.0 and FFmpeg 7.1.5. CPU contention
varied substantially. No GPU, physical disks, cameras or private footage
were tested. The optional archive feature enables event and process APIs
in the existing rustix dependency for polling and directory ownership
checks. The recorder has no Python or inference runtime dependency.

## Recording under load

The camera workers copy compressed video into fragmented MP4, synchronize
each fragment and verify it independently. The optional decoder preview
copies the first 8-bit planar YUV420 picture and attempts one nonblocking
Unix datagram after the entire fragment decodes. The preview can precede
the SQLite commit. Consult coverage before linking a result to evidence.
Unsupported formats, unavailable sockets and full buffers skip previews.
The decoder reports sends and skips on normal shutdown. These counters
are not crash durable. A successful send only proves kernel acceptance.

The separate Rust scheduler retains one latest sample per source, cycles
among ready sources and responds to one consumer credit at a time. After
a stall it drains at most 32 queued datagrams per ready source per poll.
Kernel queues and the output pipe add bounded buffering. A deeper queue
can still contain newer data. Replacement counts exclude sender drops and
items abandoned at shutdown. There is no deadline guarantee. Capture has
no reader of inference responses. Local path lookup, copying and shared
CPU still cost resources. Use a private local directory with trusted
ancestors and a fresh socket namespace for each run. Restart coordination
and per-source admission based on verification lag remain open.

For each three-minute trial, stagger starts over two seconds, repeat
four seconds of encoded test patterns at real-time average byte rate
and run one worker per source. Use H.264 at 640×360 or 1920×1080 at
10 fps and HEVC at 1280×720 at 15 fps. Disable B-frames, use closed
two-second GOPs and ten fragments per file. Verify the first 12 seconds
of one source per format during recording. A low-priority single-CPU
observer runs real YOLOX-Nano via ONNX Runtime CPU. Kill its scheduler
at the first sampled source time ≥120 s. Read the committed end for
every camera after death, then require the full 180 s on every source.
Compare source and playback timestamps, durations, frame sizes and
checksums in sequence for each extracted fragment and complete file.
Reuse decode results only for byte-identical inputs by SHA-256.

| Sources / s | Matching frames | Fragments | Inferred / sent / skipped | Max queue / close to verified, ms | Recorder / observer PSS, MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| 30 / 180 | 57,600 | 2,700 | 1,764 / 1,804 / 896 | 2,473 / 4,051 | 897.7 / 78.0 |
| 40 / 180 | 77,400 | 3,600 | 1,948 / 2,400 / 1,200 | 1,296 / 3,249 | 1153.4 / 95.9 |
| 3 / 32 | 1,120 | 48 | 34 / 34 / 14 | 3 / 426 | 108.6 / 94.8 |
| 40 / 32 | 13,760 | 640 | 434 / 436 / 204 | 3,276 / 5,617 | 1143.7 / 97.7 |

The 30-camera mix was 22 SD, four HD and four HEVC. The 40-camera
mix was 28, six and six. The three-camera check used one of each.
The two 32-second checks used the final preview copy routine and a
six-second live scrub per profile. The longer trials used the original
copy loop. The 30-source run preceded the scheduler burst drain and
used a separate pidfd witness. The other trials measured committed
ends directly after waiting for the scheduler to die. The recording
comparison checks the whole interval, including after analysis stopped.

The recorder measurement is peak sampled proportional set size for
all worker groups including FFmpeg. The observer figure is one sample
including the scheduler before its death. Device I/O caches and the
load generator are outside that measurement. The allocator used one
arena and a 131,072-byte trim threshold. Other tests overlapped. Sent
previews can be replaced or pending at death. Skips include deliberate
downtime. The measured verification interval starts after fragment
sync and excludes the time waiting for a keyframe.

**Unresolved failure.** An earlier 40-camera attempt returned a
nonzero worker exit during shutdown. Its harness discarded the
individual worker logs. We cannot determine the cause or verify that
attempt's footage. The harness now includes failing camera numbers,
exit codes and log tails in its exception. A separate eight-second
40-SD diagnostic matched 3,200 frames. Subsequent successful runs
cannot establish round-the-clock reliability. Retain this as a
release blocker and repeat shutdown under load, preserving the failure
artifacts, before relying on the result.

Neither long passing trial filled the verification queue. The worst
synthetic sender delay was 407 ms at 30 sources and **2.161 seconds**
at 40. The harness can catch up over a reliable socket. A camera with
a limited upstream buffer could lose video in that situation. At 40,
the post-kill committed ends were 118–122 seconds. Every camera later
reached 180 seconds. The consumer processed 46–51 pictures per camera.
Of 2,400 accepted datagrams, 1,948 were inferred, 446 were reported
replaced, and six were unaccounted for at shutdown. The detector
including color conversion took 24.4 ms median and 188.5 ms p95.
This is sparse analysis, with no guarantee about activity between frames.

## Preview cost and limitations

An isolated release probe repeatedly copied a prepared FFmpeg YUV420P
frame 500 times after one warmup. Precomputing the horizontal pixel
indices once per plane and writing directly into a reused fixed-size
buffer changed the measured copy costs as follows.

| Input | Original p50 | Revised p50 | Revised p95 |
| --- | ---: | ---: | ---: |
| 640×360 | 217 µs | 58 µs | 83 µs |
| 1280×720 | 221 µs | 61 µs | 86 µs |
| 1920×1080 | 155 µs | 61 µs | 85 µs |

Capacity decreased from 131,072 to 86,408 bytes per sampled decoder.
That saves 1.70 MiB of reserved vector capacity across 40 decoders.
The column map uses up to 2,560 bytes of stack on this platform.
Capacity does not directly measure resident memory. The scheduler also
retains up to 3.30 MiB of picture payload across 40 slots. Timing
excludes decode, IPC, storage and inference. Compare the output checks
in the two timing records and use the reverse of `preview.diff` to
reconstruct the original copy routine for this probe.

The separate `reuse.py` probe feeds one real two-second fragment of
each profile through the persistent worker, checks each reply and
compares all preview bytes with independently subsampled FFmpeg output.
It alternates preview-enabled and disabled runs. Each worker decodes
two warmups and six timed repetitions measured via Linux schedstat.
Fresh FFmpeg first-frame extraction includes CLI startup. VM variance
exceeded the isolated copy cost. The measured samples establish
correctness and avoid a separate decode in this path. They cannot
establish a precise end-to-end speedup or a reduction in fleet RSS.

## Timeline cost

Version 1 maintains disjoint ranges in the same transaction as each
fragment insert. Only the predecessor can extend the left edge. A backfill
can absorb multiple right-hand ranges. Migration uses a running maximum
over all preceding ends so nested intervals cannot invent a gap. Offline
key/time updates and deletes rebuild the projection and can be expensive
per row. A future bulk retention operation needs its own design.
`coverage` and `verify` still consult the original rows and media.

On 15,767,999 synthetic two-second entries spanning 365 days with one
deliberate gap, the database occupied 1,338,720,256 bytes, 4,096 bytes
more than the prior trial. Populating the new index took 91.8 s under
load. Across 200 warm replies the full-year median was **11.1 µs**
and p95 was 33.4 µs. That is a three-line reply. Fresh processes took
53.6, 72.3 and 606 ms, versus 9.20–10.54 seconds in Phase 4. A one-minute
query under contention had a 4.13 ms warm p95. These are observed
round trips including pipes. The scenario does not include video I/O.

A second test used alternating two-second recordings and gaps. Each
request copies the matching ranges into a temporary table, releases the
live SQLite read transaction and only then writes the reply. Pausing the
client during a large reply previously blocked WAL truncation.
The regression test now verifies both a successful concurrent checkpoint
and the original snapshot's final gap.

| Indexed runs | Reply bytes | Warm p50 | Warm p95 |
| ---: | ---: | ---: | ---: |
| 1 | 41 | 29 µs | 202 µs |
| 100 | 5,089 | 93 µs | 1.19 ms |
| 1,000 | 54,890 | 798 µs | 2.09 ms |
| 10,000 | 588,891 | 7.05 ms | 25.84 ms |

## Detection and engine experiments

The same [Phase 4 scoring rules](vision.md) apply. At confidence 0.25
and IoU 0.5, cells below show matches / unmatched predictions.
COCO128 contains training images. VisDrone is a small-target stress
test with ignored regions. Unmatched predictions are not a measured
alarm rate. These are diagnostic counts, without official AP scoring.

| Model | COCO people | COCO vehicles | VisDrone people | VisDrone vehicles |
| --- | ---: | ---: | ---: | ---: |
| YOLOX-Nano | 151 / 70 | 17 / 9 | 74 / 70 | 656 / 397 |
| YOLO26n | 160 / 25 | 17 / 8 | 142 / 30 | 804 / 128 |
| RT-DETRv2-S | 228 / 384 | 47 / 110 | 1,046 / 2,000 | 1,828 / 3,128 |

[RT-DETRv2](https://github.com/lyuwenyu/RT-DETR/tree/0e359ab8821311d31108c3956111bf261a556056/rtdetrv2_pytorch)
uses the upstream R18vd 120-epoch rerun checkpoint and deploy exporter.
Use fixed 640×640 RGB floats divided by 255 and original width and height
as the size input. Raising confidence to 0.50 still matched 496 of 2,644
VisDrone people and 1,299 of 2,869 vehicles, with 145 and 298 unmatched.
Batch-one CPU preprocessing through filtered boxes took 996 ms median on
128 COCO images and 1,073 ms on 96 VisDrone images, overlapping other
work. Peak process RSS was about 315 MiB. Investigate this model on
selected high-resolution crops or as a second pass. Recheck calibration
on held-out fixed-camera events. The source is Apache-2.0. Review weight
and training-data rights separately before distribution.

[tract 0.23.12](https://github.com/sonos/tract/releases/tag/v0.23.12)
is a Rust engine with MIT or Apache-2.0 original code. Compare the
optimized Linux musl CLI against ONNX Runtime CPU on the same first
COCO image with identical tensors, one logical CPU, three warmups and
16 timed iterations per run. The two runs overlapped other experiments.
Cells give both mean inference times in ms, excluding graph loading.

| Export | ORT | tract |
| --- | ---: | ---: |
| YOLOX-Nano | 21.8 / 32.8 | 108.6 / 105.0 |
| YOLOX-Tiny | 131.9 / 86.5 | 277.4 / 189.5 |
| YOLO26n | 141.3 / 122.8 | 958.2 / 254.0 |

The YOLOX tensors agreed at absolute and relative tolerances of 0.001.
YOLO26n uses opset 20, beyond the CLI's stated tested range of 9–18.
Its raw results differed. The five boxes above 0.10 and four above
0.25 agreed within tolerance on this one input. No broader parity
claim follows. Load varied between sequential runs. Neither run
supports adopting tract for speed. Keep ORT (MIT) as the comparator.
YOLOX code is Apache-2.0. Treat Ultralytics artifacts as subject to
their [AGPL or commercial terms](https://www.ultralytics.com/license).
No models, datasets or external runtimes are bundled.

## What retention would have lost

[Shadow replay](shadow.py) encodes five staged person appearances lasting
0.2, 0.5, 1.2, 1.7 and 3.6 s in a 12 s H.264 clip at 10 fps. Receive
actual decoder previews at ticks 0, 20, 40, 60, 80 and 100. Match at
confidence 0.25 and IoU 0.5. Nano matched only ticks 80 and 100. YOLO26n
also matched tick 60. The first three appearances fell between samples.
At full resolution and 10 fps the respective totals were 55 and 72 of
72 labeled frames. Offset sweeps use full frames. Their first-hit times
measure source timestamps, excluding GOP close, decode and scheduling.

[Retention simulation](retention.py) adds 12 s of static background.
Evaluate one full-resolution sample per second plus five 100 ms ticks
after motion. Score every picture offline to allow reproducible replay.
Only scheduled predictions enter the decision. Compare single sightings,
two sightings of the same class within one second with greedy one-to-one
IoU ≥0.30, and motion or confirmed tracks. This tests short-term box
association only, without identity or re-identification. Pad each trigger
by one second on both sides and round out to complete GOPs. Use labels
only for scoring. Preserve explicitly unknown intervals. Hash archives
before and after. No deletion API or destructive experiment is involved.

| Policy | Labeled frames lost by appearance | Kept fragment bytes incl. headers | Kept whole-file bytes |
| --- | --- | ---: | ---: |
| All footage | 0, 0, 0, 0, 0 | 188,648 | 188,648 |
| Each full-frame policy, either model | 0, 0, 0, 0, 0 | 181,443 | 181,443 |
| Nano previews alone | 2, 5, 12, 16, 0 | 126,863 | 126,863 |
| YOLO26n previews alone | 2, 5, 12, 0, 0 | 130,658 | 181,443 |

Adjacent events can rescue a missed detection through padding. Half the
duration was nearly free to encode. The full-frame policies saved only
3.8% of bytes in this artificial scene. Keep the independent recorder,
measure bytes per camera under motion, night noise and weather, and
compare missed events by duration before setting any storage budget.

## Reproduce

Follow [Phase 4 setup and input verification](vision.md#reproduction).
Use the same offline Python environment. Run from the repository root.
Allow several GiB of local scratch space and extra time for the independent
playback checks after capture. Reserve these scripts for synthetic fixtures.

```sh
cargo build --release --locked -p argus-recorder --features archive
python3 -B benchmarks/test_vision.py -v
python3 -B benchmarks/history.py --days 365
python3 -B benchmarks/shadow.py "$V" nano
python3 -B benchmarks/shadow.py "$V" v26n
python3 -B benchmarks/retention.py "$V"
export MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072
python3 -B benchmarks/sample_load.py "$V" --counts 22 4 4 --seconds 180 --scrub 12
python3 -B benchmarks/sample_load.py "$V" --counts 28 6 6 --seconds 180 --scrub 12
python3 -B benchmarks/archive_faults.py
```

The evidence bundle contains raw measurements and separate VM probes.
It includes source and export digests in `validation/inputs.txt`. The
RT-DETRv2 export used the upstream script with CPU PyTorch 2.8.0,
torchvision 0.23.0, ONNX 1.19.1, pretrained backbone downloads disabled
and weights-only loading forced. Tracing selected a fixed shape. Check
the export again before changing batch size or input dimensions. Point
`T` to a directory containing the verified tract binary and exported graph.

```sh
export PYTHONPATH=benchmarks
python3 -B ../validation/tract.py "$T/tract" "$V"
python3 -B ../validation/detr.py "$T/detr.onnx" "$V"
python3 -B ../validation/fragmented.py
python3 -B ../validation/intervals.py
python3 -B ../validation/reuse.py
bash ../validation/timing.sh
```

The interval probe compares a discrete bitmap with 50 migrations, 5,000
additional inserts and 600 deletes. Rust tests cover transactional rollback,
backfills and a key replacement that previously left a phantom range.
Deliberate defects in disposable copies reset the scheduler cursor, flip
preview pixels, return the oldest packet and leave a touching interval
behind. Each failed the intended assertion. Additional failure probes
limited file size to 250,000 bytes, held a writer lock on one source and
stopped a muxer. The truncated recording retained 20 matching frames
and marked 2–8 seconds unknown. The independent source and recovered
backlog each yielded 120 frames. The stalled case recovered eight seconds
only when the source replayed them. Real devices may lack replay.
