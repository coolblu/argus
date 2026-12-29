# CPU costs of sampling and verification

These measurements isolate motion checks, preview packing, detector
preprocessing, verification and playback on the [benchmark VM](sample-recovery.md#how-to-read-the-results).
The Zen 3 columns describe compiler settings. All trials used the same
EPYC host.

## Motion and preview packing

The comparison alternated the [earlier selector](verification-sessions.md)
and the [distributed grid](sample-recovery.md#capture-and-scheduling-under-pressure)
in an A–B–B–A sequence on one virtual CPU. The motion input repeats an
unchanged image so the grid cannot stop early after two strong changes.
Each run exercises 4,500 pictures per resolution. Values are median batch
means in wall µs. Packing uses two runs of 1,500 calls per width and
checks the packed data against the earlier implementation. These
numbers include neither a decoder nor the rest of an inference pipeline.

| Input width | Motion, generic x86-64 | Motion, Zen 3 build | Preview packing, Zen 3 build |
| --- | ---: | ---: | ---: |
| 640 | 56.4 → 35.3 | 26.9 → 54.6 | 54.9 → 23.0 |
| 1,280 | 71.4 → 68.0 | 24.6 → 65.4 | 55.8 → 38.0 |
| 1,920 | 63.8 → 88.7 | 25.1 → 66.2 | 134.8 → 27.0 |

Packing also preserved checksums at widths 160, 320 and 848. The
coverage change has a real cost. Across all widths the motion kernel's
mean CPU time rose from 32.8 to 81.7 µs per input picture with Zen 3
code generation. At 70 pictures/s even that latter figure corresponds
to about 5.7 ms of CPU per second, below 1% of one core on this
microbenchmark. Keep the extra spatial coverage. An attempted shortcut
to omit the generic column table at three common widths had no
consistent benefit. Mean CPU was 77.9 vs 77.5 µs with Zen 3 code
generation and 80.0 vs 97.4 µs on generic x86-64. The trials do not
justify another special case.

For detectors with an objectness term, prune cells below 0.10 before
multiplying all class scores. Probabilities cannot increase objectness.
Carry the original grid indices through the remaining work. Feed the
same real network output to the earlier and revised adapters and check
input and output arrays exactly. Median wall µs including preprocessing
and postprocessing, excluding inference, changed as follows.

| Detector | Images | Before | After |
| --- | ---: | ---: | ---: |
| YOLOX-Nano | 224 | 2,961 | 2,023 |
| YOLOX-Tiny | 24 | 2,816 | 1,933 |
| YOLOX-S | 24 | 5,045 | 3,030 |
| YOLOv5n | 24 | 10,426 | 11,626 |
| YOLO26n control | 24 | 3,203 | 2,489 |

On Nano, the median number of candidate cells fell from 3,549 to
about 110 before the class-score work. The unchanged YOLO26n path also
moved in this timing comparison. Treat timing differences on 24 images
with caution. Separate comparisons under load also showed lower median
cost for the three YOLOX adapters and no clear improvement on YOLOv5n.
These experiments validate the scored fixtures. Recheck the probability
assumption for each new export.

## Cutting the cost of a temporal revisit

The four-pixel-cell **offline experiment** works on cached luma grids
from 180 two-second windows of the additional six mixed sequences.
A single thread estimates the temporal background, fits brightness and
small spatial changes from the background and its gradients, estimates
a noise floor and sums residual energy over a 5×5 neighborhood. Keep
only the comparator pairs of a Batcher sorting network that affect the
requested rank. Combine absolute value, rounding and clipping, and
subtract the noise floor with unsigned saturation.

| Source | Grid | Frames per window | Median CPU µs before / after rank and residual changes | Extra high-water RSS MiB before / after grouped conversion |
| --- | --- | ---: | ---: | ---: |
| SD H.264 | 160×90 | 20 | 6,824 / 3,129 | 6.14 / 4.03 |
| HD HEVC | 320×180 | 30 | 40,893 / 18,006 | 29.32 / 12.64 |
| Full HD H.264 | 480×270 | 20 | 65,781 / 26,815 | 44.11 / 19.83 |

The first timing comparison alternated order and cut thread CPU from
8.233 to 4.201 seconds across the 180 windows. In a second comparison,
computing residuals in groups of four frames with OpenCV's saturated
conversion cut the median from 16,526 to 13,234 µs. All evaluated
heat maps matched byte for byte, including the selected regions. This
is a finite corpus check for floating-point calculations. It cannot
prove equivalence across all kernels, architectures or borderline cases.

Memory results compare the original to grouped conversion in isolated
processes. Each table entry is the median of four trials, measuring
process high-water RSS above the starting RSS after loading the grid.
Both comparisons exclude frame decode, resizing, input video buffers,
I/O, model weights and inference. These kernels remain experiments
outside the recorder. Do not add their memory savings to live recorder PSS.

## Where does verification spend time?

Instrument a disposable release build and keep the same verification
and error checks. Compare the existing single-threaded decoder with
FFmpeg frame threading. The isolated sessions below used up to three
logical CPUs and the reduced FFmpeg build. No other Argus trial was
started alongside this comparison. Values include the time to open
the format, open a decoder and check the complete two-second interval.
They exclude the initial index lookup, checksum and private copy. The
CPU column includes those steps and session startup.

| Isolated two-second review | Serial median µs | Two threads median µs | Serial / two threads mean CPU µs per request |
| --- | ---: | ---: | ---: |
| Generated SD H.264 | 22,118 | 23,038 | 25,918 / 35,663 |
| Generated Full HD H.264 | 155,456 | 113,147 | 175,779 / 201,960 |
| Generated HD HEVC | 153,396 | 134,249 | 172,285 / 209,599 |
| Labeled camera 1, Full HD H.264 | 142,435 | 123,138 | 154,604 / 204,968 |
| Labeled camera 5, HD HEVC | 388,152 | 269,134 | 408,593 / 470,844 |
| Five long-queue fragments from camera 5 | 418,423 | 235,084 | 424,761 / 416,051 |

For generated streams, repeat the first fragment 11 times in each
of two sessions per mode, reversing order on the second pass.
Discard the first wall time from each session. Neither two slice
threads nor three frame threads beat the best median in any of the
three formats. For the mixed feeds, replay the first 30 fragments of
each input plus the five long waits separately. Run serial, two,
two, serial. Compare every returned interval and file offset against a
separate coverage request. The last row uses only ten times per mode
and five distinct fragments.

The expensive step on the delayed fragments was decoding. Median
serial time was 417,145 µs there, compared with 1,153 µs opening
the container and 274 µs opening the decoder. Removing an index
query could never save most of that time. Those five inputs were
chosen for their long waits. A faster isolated replay does not
establish how often capture would miss deadlines.

**Six simultaneous sources change the decision.** Run the three
generated profiles twice each, stagger starts, verify during capture
and recheck all stored footage. Repeat the 48-second trial in the
same serial, two, two, serial order. Each run verified 3,360 frames
and 144 two-second fragments, without a full recorder queue. There
was no model in this comparison. Each row pools 96 observations.
The p95 uses the 92nd ordered measurement. Timings are in µs.

| Threads and input | Median queue | Median copy and CRC | Median decoder | Median commit | Median close to verified | p95 close to verified |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| One, SD H.264 | 60 | 214 | 31,055 | 1,352 | 33,065 | 67,675 |
| Two, SD H.264 | 59 | 281 | 38,461 | 1,425 | 39,878 | 133,123 |
| One, Full HD H.264 | 61 | 946 | 179,316 | 1,487 | 184,084 | 275,572 |
| Two, Full HD H.264 | 60 | 1,105 | 143,389 | 1,760 | 149,722 | 247,533 |
| One, HD HEVC | 61 | 441 | 166,871 | 1,339 | 170,309 | 294,125 |
| Two, HD HEVC | 68 | 691 | 150,932 | 1,431 | 156,338 | 328,775 |

The decoder column includes format and codec setup. Measured worker
CPU rose **46%** across the pair, from 45.90 to 67.12 CPU seconds.
Peak recorder process-group PSS rose from 59.5–61.6 to 70.3–73.7 MiB.
Worst close-to-verified latency was 422 and 401 ms in serial trials
and 370 and 548 ms with two threads. Two trials per mode cannot
characterize a rare tail. Keep one decoder thread per camera. Parallel
HD verification merits a separate test under the actual CPU budget,
especially for expensive HEVC, before spending CPU that analytics
also needs. No extra threads or verification shortcuts were shipped.

## Index lookup and full playback are different operations

Capture four seconds per generated profile, check the archive, pin
the client and its subprocesses to one virtual CPU and request the
first two seconds. Use seven separate process launches and the next
20 requests after opening a session. Check the reply, interval and
session framing. The medians below include the round trip in µs.
Separate launches still benefit from the operating system's page cache.

| FFmpeg and input | Coverage, new process | Coverage, warm | Verify, new process | Verify, warm |
| --- | ---: | ---: | ---: | ---: |
| Stock, SD | 39,219 | 25 | 117,332 | 24,081 |
| Stock, Full HD | 45,910 | 89 | 264,824 | 190,622 |
| Stock, HEVC | 52,115 | 51 | 329,114 | 178,584 |
| Reduced, SD | 7,024 | 24 | 40,584 | 26,608 |
| Reduced, Full HD | 5,230 | 88 | 210,109 | 173,434 |
| Reduced, HEVC | 5,957 | 51 | 212,562 | 157,915 |

Reuse a session for repeated requests. The reduced build mainly
helps process startup. Cheap coverage queries can locate footage,
but only verification rechecks its stored contents and decoding.
Do not replace playback checks with index lookups. In particular,
neither the 24 µs lookup nor the 27 µs preview packing time measures
how long it takes to confirm a two-second video fragment.

[All benchmarks](README.md) · [End-to-end detection latency](detection-latency.md)
