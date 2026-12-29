# Phase 4.4 · Verification sessions and missed detections

Keep recording independent of inference. Reuse a read-only session for
repeated archive queries. Preserve a fresh decoder context per fragment
and keep one low-priority CPU inference worker as the benchmark default.
A localized second pass is promising on staged small targets. It remains
an offline experiment. No model, runtime, retention policy or GPU path
has been selected for production.

## Scope

Linux VM, AMD EPYC 9V74, four CPU quota, 16 GiB, overlay storage, Rust
1.101.0 and FFmpeg 7.1.5. The planned Ryzen 5 5600X3D has six cores,
twelve threads and no integrated graphics. Budget zero Quick Sync or
integrated AMD decode capacity. This VM measures software decode. The
8 GiB RTX 5060 would have to share device memory between any NVDEC
surfaces, inference engines, activations and display. It was unavailable.
No speed projection from the VM, no real camera or patient data and no
power-loss or physical disk tests.

## Repeated verification

`coverage DIR --stdin` reopens and checks the selected bytes on every
request. `verify DIR --stdin` also independently decodes and checks the
time bounds of every selected fragment. Both reuse the SQLite connection
and prepared statements. Only verification starts a decoder worker,
lazily. Reusing the process saves initialization across requests.
The single-request commands share the same logic. The live recorder
already reused its worker, so this saving applies to repeated scrubs.
See the [reply contract](../docs/archive.md#repeated-queries) before using a partial response.

Use one CPU for timed requests. For each profile, record four seconds,
check all 140 frames across the three profiles and reconstruct the
individual fragments. Request the same first two seconds seven times in
fresh processes, then once to initialize a session and twenty more times
over pipes. Check every returned fragment and completion marker. Files
are hot in cache. Process times include launch and exit, warm times end
on the reply. These are Linux round trips, excluding remote networking
and disk seeks. The reduced build uses a shell launcher only on startup.

Medians in µs with the warm p95 in parentheses. Report the 19th
ordered observation out of 20 for p95. The small sample and CPU
contention make tail estimates especially noisy.

| FFmpeg | Format | Coverage, fresh | Coverage, warm | Verify, fresh | Verify, warm |
| --- | --- | ---: | ---: | ---: | ---: |
| stock | SD | 52,786 | 40 (70) | 113,655 | 24,324 (110,325) |
| stock | HD | 47,628 | 140 (212) | 312,700 | 187,782 (499,277) |
| stock | HEVC | 51,768 | 96 (244) | 272,533 | 177,074 (375,993) |
| reduced | SD | 5,585 | 43 (66) | 34,590 | 24,908 (53,569) |
| reduced | HD | 10,371 | 86 (215) | 177,006 | 158,439 (383,335) |
| reduced | HEVC | 4,289 | 49 (72) | 165,367 | 179,437 (361,916) |

The warm stock HD scrub median fell about 40%. Full decoding still
takes milliseconds. Reusing the worker did not reliably improve HEVC
on reduced libraries. In that comparison the median actually increased.
The first set of trials overlapped additional VM jobs. Both sets of
raw timings are included. The table uses the repeat after paced capture
while independent playback and scene scoring continued.

A disposable reduced-build worker timed stream discovery, codec setup
and the full decode loop on the same fragments. Alternate standard and
`max_ts_probe=0` settings in four blocks ordered A/B/B/A. Skip each
block's first request. Each cell is a median of 12 observations in µs.
Stage medians need not add to the median total.

| Profile | Stream discovery | Codec setup | Decode | Total | Total with shorter probe |
| --- | ---: | ---: | ---: | ---: | ---: |
| SD | 2,472 | 292 | 20,298 | 23,986 | 25,054 |
| HD | 12,051 | 119 | 146,851 | 158,137 | 161,115 |
| HEVC | 393 | 45 | 190,271 | 190,690 | 165,082 |

Keep the current FFmpeg discovery behavior. The apparent HEVC win was
in the packet loop and reversed under higher contention. Skipping timing
discovery has no consistent measured benefit. Reusing reference frames
would also undermine the independent playback guarantee.

## Live verification and inference

The adaptive selector still averages the same centered patches, including
the smaller patches required for low-resolution frames. For the common
8×8 case the compiler now sees constant loop bounds. The sample budget,
timestamps, keyframe checks and independent decode of every frame stay
unchanged. No new dependencies or production compiler flags.

In a separate microbenchmark, compile only the selector from each source
snapshot at release optimization. Alternate old, new, new, old on one VM
CPU. Each process scans 13,500 unchanged pictures, equally divided over
the three input sizes. This forces the whole grid scan on each call.
Mean process CPU per scan, including amortized startup, fell from
131 to 90 µs for generic x86-64 and from 152 to 47 µs when compiling
the selector for Zen 3 (`znver3`). This second build exercises a target
instruction set on EPYC. It cannot emulate the 5600X3D's clocks,
cache or memory system. Both runs competed with other VM tasks.
Savings in this part of adaptive analysis are small compared with full
decode. With adaptive sampling off, the selector never runs.

Use the [4.3 fleet mix and playback oracle](phase43.md) with reduced
FFmpeg for recorder processes. Pace 28 H.264 640×360 and six H.264
1920×1080 feeds at 10 fps and six HEVC 1280×720 feeds at 15 fps over
local sockets. Each repeats a four-second source with closed two-second
GOPs and no B-frames. Stagger the starts over two seconds. Scrub eight
seconds on one source per profile during capture. Compare every decoded
frame's timestamp, duration, size and pixel checksum with its source,
from both isolated fragments and whole files. Cache independent playback
only for identical input bytes.

Run actual YOLOX-Nano through ONNX Runtime CPU in a lower-priority
analysis process. Each worker has its own model and mutable input.
Only request a picture when a worker is free. Check all results, drain
outstanding jobs and deliberately kill the scheduler once one camera's
sample time reaches two-thirds of the run. Require later committed
coverage on **every** camera. Startup, competing work and VM throttling
varied. The two-worker run competed with other video checks and the
longer run also overlapped test and fault jobs. These are stress results,
not a controlled estimate of the effect of thread count.

| Build, workers, duration | Matched frames | Queue peak, ms | Sync to verified peak, ms | Recorder PSS peak, MiB | Pictures processed / replaced / residual | Windows reached / sent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 4.3, one, 60 s | 25,800 | 70 | 1,789 | 383.5 | 1,027 / 535 / 66 | 765 / 814 |
| 4.4, one, 60 s | 25,800 | 31 | 1,306 | 387.9 | 1,243 / 306 / 47 | 788 / 798 |
| 4.4, two, 60 s | 25,800 | 498 | 2,378 | 402.4 | 1,440 / 137 / 25 | 766 / 801 |
| 4.4, two, 124 s | 53,320 | 1,599 | 3,950 | 407.6 | 1,293 / 1,969 / 142 | 1,083 / 1,702 |

All 104,920 frames in the three 4.4 runs matched independently, with
no full recorder verification queue during paced capture. The separate
4.3 control matched another 25,800. Peak sync-to-verified time excludes
waiting for a keyframe, muxing, source delay and file synchronization.
Recorder PSS samples every half second exclude the observer, page cache
and external scrub. The two-worker experiments allowed an extra CPU for
inference. The 60-second pair processed 197 more pictures yet
reached 22 fewer windows than the single worker. Under heavier
contention the long run reached only 63.6% of sent windows, and peak
verification time exceeded a two-second cut. Multiple scenes were
also replayed faster than real time in separate jobs, which did trigger
backpressure. A 124-second stress run says little about 24/7 uptime.

A window is a unique camera and two-second interval with at least one
completed inference. The denominator counts successfully sent datagrams.
Each contained two samples in these moving patterns. Replacements count
pictures. The residual includes undelivered pictures and outstanding
replacement counts at scheduler termination. Skipped datagrams include
the intentional outage. These patterns measure scheduling and frame
integrity. They have no labeled people. Never equate this metric with
event recall. The crop experiment below ran separately.

## Small and brief appearances

Use the [staged scenes](phase42.md), one minute each at 640×360 H.264
and 10 fps. Compare identical real 320×180 previews with and without an
extra crop. Start with every adaptive prediction. Compare consecutive
previews at most two seconds apart on an 80×45 luma grid. Find the
largest component of absolute differences above 20. Require six cells
and at most 20 cells on either axis. Center one 112×112 crop on it and
clamp it to the image. Skip the extra inference if a qualifying person or
vehicle overlaps the crop. Map boxes back to source pixels. This zoom
cannot recreate missing detail. It can miss simultaneous motion or
stationary objects. The bounds are experimental.

Use confidence ≥0.25 and IoU ≥0.50 against the public person label.
An appearance counts once if any sampled frame matches. An empty trigger
means a person or vehicle prediction on a tick without the staged subject.
Unmatched person boxes include duplicates and localization errors.
The timing challenge shifts the 12 appearances to new times, lengths of
0.1–0.9 seconds and image heights of 36–120 pixels. Both suites reuse
the same public stills under daylight, artificial dim noise and drawn
rain. They cannot estimate population recall or real night accuracy.

| Suite | Model | Policy | Hits day / dim / rain | Total hits | Calls | Empty triggers | Unmatched people |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| scenes | YOLOX-Nano | adaptive | 8 / 7 / 8 | 23/30 | 126 | 16 | 32 |
| scenes | YOLOX-Nano | detail | 10 / 7 / 10 | 27/30 | 139 | 17 | 34 |
| scenes | YOLO26n | adaptive | 8 / 8 / 8 | 24/30 | 126 | 0 | 0 |
| scenes | YOLO26n | detail | 9 / 8 / 9 | 26/30 | 140 | 0 | 0 |
| challenge | YOLOX-Nano | adaptive | 7 / 1 / 6 | 14/36 | 129 | 17 | 23 |
| challenge | YOLOX-Nano | detail | 11 / 1 / 9 | 21/36 | 166 | 17 | 25 |
| challenge | YOLO26n | adaptive | 6 / 0 / 6 | 12/36 | 129 | 0 | 3 |
| challenge | YOLO26n | detail | 6 / 0 / 6 | 12/36 | 169 | 0 | 4 |

All 30 original events had previews. The challenge had previews for
33 of 36. The three never sampled were dim appearances lasting 0.2,
0.2 and 0.7 seconds. A second inference on existing samples cannot
recover them. YOLOX-Nano recovered 11 appearances across both suites
with 50 additional calls and one additional empty trigger. It still
missed 18 of 66, including 11 of 12 dim challenge events. YOLO26n
gained only two. No previously hit appearance was lost. These
controlled comparisons give the detector every preview, without the
scheduler losses in the fleet experiment.

On the separate 76-second public OpenCV pedestrian video, both models
again recognized all eight occupied windows with no false alerts in 28
clear windows. Two transitions are excluded. Neither model requested a
crop there. This is a regression check and supplies no evidence that
the new pass improves natural footage. A larger labeled low-light set
and an end-to-end labeled fleet replay are higher priorities than
increasing the inference worker count. Keep this policy out of the
recording and deletion paths.

## Failure and regression evidence

- The old executable failed the new archive integration test because it
  lacked the session protocol. The fixture now obtains its actual rotating file ID
  from the index. It checks distinct windows, a same-length byte change,
  a changed end timestamp with intact media, exit status, the completion
  boundary and exactly one worker across repeated scrubs. The existing
  history test exercises a live insert and malformed input.
- The motion test checks exactly 20 levels versus greater changes and
  seven versus eight cells at three resolutions. Python checks border
  placement, coordinate restoration, unrelated and intersecting boxes,
  time gaps, noise and global illumination. The end-to-end runs use real
  ONNX models.
- Four Rust mutations and three Python mutations failed at the expected
  assertions in disposable copies. They bypassed CRC, accepted a decoded
  time mismatch, acknowledged damage, included threshold equality, lost
  the coordinate scale, accepted specks and bridged a stale reference.
  Formatting, Clippy, debug and release workspace checks including
  doctests, default recorder tests, documentation and nine vision tests
  passed. A second reviewer checked the recorder and scoring changes.
- The first stressed fault run let a one-second idle timer expire before
  injecting the stall. That run provides no muxer-failure evidence.
  The test now allows five seconds to observe the committed prefix and
  requires the explicit muxer close timeout in the log. The actual
  five-second drain deadline stayed unchanged. Both FFmpeg profiles
  reaped the frozen process and recovered eight seconds **with replay**.
  They also preserved 20 frames and marked 2–8 s unknown after a forced
  partial file write. A blocked camera index exposed no uncommitted
  data, its healthy peer kept all 120 frames and all 120 blocked frames
  were playable after releasing the lock.
- A real camera may lack replay. Keep the independent office recorder
  and alarm service operational. Treat gaps as unknown activity. Do not
  use detection silence to delete the only recording.

## Reproduce

Follow [Phase 4.3 setup](phase43.md) for stock and reduced libraries,
the public video and pinned input hashes. See [vision inputs](vision.md)
for model provenance and licenses. Run the following on a disposable VM
with the offline vision environment and no camera access.

```sh
./scripts/check
cargo test --locked -p argus-recorder
cargo test --release --locked --workspace --all-features
cargo build --release --locked --all-features
python3 -B benchmarks/test_vision.py -v
timeout 120 python3 -B benchmarks/scrub_session.py
timeout 140 python3 -B benchmarks/archive_faults.py
python3 -B benchmarks/scenes.py "$V"
python3 -B benchmarks/pedestrians.py "$V" "$T/vtest.avi"
export MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072
python3 -B benchmarks/sample_load.py "$V" --counts 28 6 6 --seconds 60 --scrub 8 --adaptive --workers 1
python3 -B benchmarks/sample_load.py "$V" --counts 28 6 6 --seconds 60 --scrub 8 --adaptive --workers 2
python3 -B benchmarks/sample_load.py "$V" --counts 28 6 6 --seconds 124 --scrub 8 --adaptive --workers 2
```

These commands use stock libraries. The accompanying validation directory
includes the isolated reduced-build launcher, timing probes, timing
challenge, negative tests and raw results. Keep the reduced profile
experimental. It omits networking, GPU support and general codecs and
requires separate security updates. It is unsuitable as a system-wide
replacement or proof of camera compatibility.
