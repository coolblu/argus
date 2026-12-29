# Recording endurance and storage planning

The [six-stream test](sample-recovery.md#how-to-read-the-results) compares
recorded frames with live analysis coverage. Use the [storage calculation](#storage-budget)
to estimate capacity and the [motion experiment](#why-motion-cannot-be-the-deletion-rule)
to see which events a selective policy would discard.

## Mixed-feed endurance

The first two runs loop four seconds of generated video with no labels.
Use two 640×360 H.264 feeds at 10 fps, two 1920×1080 H.264 at 10 fps
and two 1280×720 HEVC at 15 fps. Ten fragments share an MP4. The last
run repeats each of the labeled mixed sequences 30 times. Repetition
tests sustained operation. It adds no new people.

| Run | Decoded frames matched | Intervals with live pictures | Delivered / selected | Peak worker PSS MiB | Worst queue / close to verified ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| 60 min, earlier selector | 252,000/252,000 | 10,773/10,800 | 21,286/21,600 | 78.7 | 1,206 / 2,978 |
| 30 min, before distributed grid | 126,000/126,000 | 5,314/5,400 | 9,942/10,800 | 77.2 | 1,750 / 3,420 |
| 30 min, distributed grid with labels | 126,000/126,000 | 5,253/5,400 | 7,300/7,740 | 103.5 | 3,255 / 5,428 |

No recorder verification queue filled. Camera workers and their
descendants account for the PSS column. These three trials used
different inputs or VM workloads. They cannot isolate the effect
of a change in the selector.

**The final run failed the target of less than 1% of live intervals
missed.** It missed 2.72%. Of those 147 intervals, 99 occurred in the
first six minutes. During the other 24 minutes it missed 48/4,320,
still above 1%. Of 7,300 previews, 7,294 completed before each
source's final write and six during drain. Time from picture write
to completion was 2,640 ms at the median, 4,138 ms at p95 and 8,583 ms
at worst. The largest delay from scheduled send to actual write was
1,147 ms. The latter delay is outside the preview timing.

All five queue waits of at least two seconds occurred on the last HEVC
feed, four consecutive fragments covering 316–324 s and one at
1,098–1,100 s. The peaks are consistent with CPU contention, but a
faster isolated rerun cannot identify the precise cause of each delay.
Check per-camera lag over time in addition to counts of full queues.

Every one of the 540 MP4 files and 5,400 individual fragments passed
the independent playback comparison. The conservative review plan
reopened 455 intervals and recovered all 440 replaced pictures. The
merged timestamp set exactly matched the reference on each feed.
No send was skipped. The later reduction in review reads in section B
was tested separately. The counts here are the actual long-run reads.

| Preview detector | Visible in at least one sample | Recognized | Missed |
| --- | ---: | ---: | ---: |
| Live only | 1,813/1,980 | 1,034 | 946 |
| Live plus replay | 1,980/1,980 | 1,140 | 840 |

Repetition makes the distinction clear. After replay, the same 38
of 66 visits were recognized in each copy. More buffering alone
cannot close the other 28 misses per minute. Native review in the
shorter trials uses a separate detector and additional computation.

Breaking this down by input separates a time-coverage problem from
a detector problem. The last column counts pictures where the model
fired without a labeled person. A view may cause the same error on
many pictures. Do not treat them as independent false alerts.

| Staged visits | Codec | Missing live intervals / 900 | Pictures restored | Preview visits recognized after replay | Empty triggers after replay |
| --- | --- | ---: | ---: | ---: | ---: |
| Day, mixed | 360p H.264 | 23 | 67 | 240/300 | 0 |
| Rain, mixed | 1080p H.264 | 22 | 71 | 240/300 | 0 |
| Dim, mixed | 720p HEVC | 28 | 76 | 240/300 | 600 |
| Day, short | 360p H.264 | 22 | 71 | 210/360 | 0 |
| Rain, short | 1080p H.264 | 25 | 78 | 180/360 | 0 |
| Dim, short | 720p HEVC | 27 | 77 | 30/360 | 690 |

The dim, short-visit source alone accounts for 330 of the 840
misses after replay. Both dim sequences are also HEVC, so this
comparison cannot separate lighting from codec or rate. All 1,290
empty triggers came from those two views.

Repair was timed separately on each camera after capture. Those
six times summed to **144.5 seconds**, including decoding, preview
reconstruction and prediction on missing samples. The slowest feed
took 49.7 seconds. The independent, exhaustive review pass is additional
test work. It is excluded from both the live metrics and the repair
times. Reanalysis needs an explicit latency and CPU budget.

## Storage budget

One sustained megabit per second uses **10.8 decimal GB per day**.
Multiply by the sum of the average bitrates of all streams. Divide the
available recording space in GB by that daily total to estimate how
many days will fit. Count only time the source actually delivers.
Mark unavailable intervals as unknown.

The example assumes six continuous feeds and adds 5% for overhead.
The last column scales linearly with usable space. Budget separately
for audio, exports, images and database growth.

| Average per feed | Total payload | Planned GB/day | Days per 1,000 GB available |
| --- | ---: | ---: | ---: |
| 2 Mb/s | 12 Mb/s | 136.08 | 7.35 |
| 4 Mb/s | 24 Mb/s | 272.16 | 3.67 |
| 6 Mb/s | 36 Mb/s | 408.24 | 2.45 |

Measured allocations including indexes projected to **156.45 GB/day**
for the repeated test pattern and **118.47 GB/day** for the labeled
mixed feeds. These rates imply 57.1 and 43.2 decimal TB/year respectively
if sustained. The VM overlay excludes filesystem journal traffic, SSD
write amplification and OS writes. No physical drive was tested.

Check free space and inodes and subtract the [filesystem reserve](../docs/service.md#space-limits)
and a margin for concurrent writes before calculating usable space.
The reserve is shared by every writer on the volume. Measure allocated
bytes over representative day and night periods before extending a run.
Keep separate copies of irreplaceable footage.

## When the volume reaches its reserve

Each FFmpeg build also ran six simultaneous writers against one shared
free-space threshold in a disposable VM directory. A temporary file
crossed an artificially high threshold while leaving real free space.
All 18 prior files remained byte-identical. All 2,240 frames available
before and after the interruption were playable, including 1,120 after
resumption. All six cameras reported the four seconds from 16 to 20 as
unknown. A reserve protects the OS and previous evidence. A camera that
cannot replay the outage leaves a permanent gap.

## What goes to the filesystem?

The six SD feeds from the paired keyframe trial give a separate
measurement of video payload, file allocation and Linux I/O accounting.
The table uses decimal MB for all six feeds over one minute. The two
costs include different things. The archive column covers the allocated
video and index blocks remaining after capture. The output column
uses the capture children's Linux block-output counters, including
transient writes attributed to those processes and their logs. We
read the counters after reaping the recorder processes, before the
stand-alone playback check and separately from the concurrent scrub.
Workers run on a VM overlay filesystem.

| GOP | MP4 MB | Allocated MB, first / second | Accounted output MB, first / second | Output over MP4 |
| --- | ---: | ---: | ---: | ---: |
| 2 s | 66.61 | 67.24 / 66.73 | 69.94 / 70.00 | 5.0% |
| 1 s | 71.44 | 72.52 / 71.60 | 77.03 / 76.91 | 7.7% |
| 0.5 s | 80.14 | 80.46 / 84.12 | 90.68 / 90.40 | 13.0% |

The final column uses the mean of both output counts. The counter unit
checked out at 512 bytes using 0, 1, 4 and 16 MiB writes to separate
test files. These measurements exclude the SSD controller, erase blocks
and thermal effects. Startup costs and short-lived files are prominent
over one minute. Use actual archive growth to size retention and
drive-reported host writes to assess endurance later.

## Why motion cannot be the deletion rule

A read-only simulation marked fragments with two samples or a proposal
from either motion grid. Costs use actual indexed fragment sizes and
unique MP4 initialization bytes. Padding keeps one neighboring two-second
fragment on either side. Every archive file was hashed before and after.

| Dataset | Bytes kept | Whole events lost | Event frames lost | Bytes with padding | Whole events lost with padding | Event frames lost with padding |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Earlier 402 appearances | 46.28% | 0 | 60/1,610 | 96.07% | 0 | 0 |
| 120 mixed cutouts | 42.43% | 0 | 8/1,020 | 95.04% | 0 | 0 |
| 120 difficult dim people | 51.26% | 6 | 32/450 | 96.66% | 3 | 14/450 |

These are minimum fragment-copy costs under this policy. Keeping whole
files would cost 94–100% without padding. The difficult set spends
54.16% even if given the true event times and keeping exactly those
fragments. Staging lots of arrivals increases the duty cycle. A quieter scene
may cost less. These data cannot guarantee any fixed retention fraction.
One opening sample can contain the entire activity in its interval.
Use motion to prioritize review. Keep the continuous source during
commissioning and preserve any independent vendor recordings and alarms.

## Regression checks

The workspace check passed formatting, Clippy, documentation with
warnings denied, 59 Rust tests including the doctest in each of debug
and release, and 12 default-feature integration tests. The same 59
Rust tests passed with Zen 3 code generation on the VM. The offline
vision suite passed 31 tests, including in a clean environment with
the CI wheel hashes. A negative download check rejected an altered
hash. In disposable copies, 18 Rust and 38 Python mutations each
failed a relevant behavioral check and passed again after restoration.
The checks cover software in a VM. They cannot establish the performance
of a physical CPU, accelerator or drive.

## Validating a retention policy

1. Replay the synthetic workload on the intended recorder. Track source and
   verification lag, missed samples, CPU, memory, disk writes and allocated
   space. Restart the analyzer under load and check every original frame.
2. For each authorized camera, measure keyframe spacing, wake-up delay,
   session expiry and access to earlier video. A source that starts late
   can leave a permanent gap before an event.
3. With consent, stage visits of different durations, including occlusions
   and quiet periods. Score missed visits and lost frames against independent
   labels, including footage outside suggested events. Preserve original
   recordings throughout the comparison.

[All benchmarks](README.md) · [Fragment retention policies](evidence.md)
