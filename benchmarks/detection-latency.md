# Detection latency under live load

How long after a subject enters the frame does a detector find it?
These tests vary the keyframe interval, the sampling strategy and the
way pictures reach the detector. They use the [six-stream workload and
scoring rules](sample-recovery.md#how-to-read-the-results).

## What the timer measures

A live sample is available after fragment decoding. A committed review
waits for verification and publication, then reads and decodes the
fragment again. Neither timing includes sensor exposure, camera buffering,
cloud signaling, WAN transit or phone delivery. The test source is a paced
local Unix socket. Delays below use the **actual end of the write of the
first picture of a visit** through completion of the first matching
analysis. The denominator for a deadline is **all 66** visits. Quantiles
only describe matches. A clock based on the selected picture alone
would omit waiting for that picture to appear.

In a separate lighter-load three-minute SD run all 10,800 frames and
540 intervals survived. The live path delivered 773/774 selected
pictures over all 540 intervals. All 198 visits were represented. Nano
recognized 111 before and after recovering one lost picture. Picture
write to prediction took 2,297 / 3,053 ms at p50 / p95. Recording workers
peaked at 57.9 MiB PSS. The slowest verification waited 23 ms to start
and the worst close-to-publication time was 1,464 ms. These maxima can
come from different fragments.

## How much does the source GOP matter?

Generate independent H.264 encodes from the same original frames and
keep them unchanged through recording. A shorter group of pictures
(GOP) permits earlier fragment closure here. It costs more keyframes,
index commits, selections and detector calls. This experiment changes
the source encoder. Some cameras and cloud services fix the keyframe
interval. The test still checks the original
stream against individual fragments and full-file playback.

| GOP | MP4 MB | Pictures selected | Live intervals missed under load / lighter load | Nano hits under load / lighter load | Hits by 2 s under load / lighter load | Lighter p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 s | 66.61 | 258 | 0 / 0 of 180 | 37 / 37 | 26 / 35 | 1,430 / 1,970 |
| 1 s | 71.44 | 455 | 35 / 0 of 360 | 31 / 37 | 27 / 37 | 875 / 1,390 |
| 0.5 s | 80.14 | 821 | 256 / 0 of 720 | 21 / 39 | 19 / 39 | 641 / 1,179 |

Each run verified 3,600/3,600 frames without filling a recorder queue.
All 66 visits had a selected time at every GOP. Under load the shortest
GOP lost 343 of the selected pictures on the live analytics path.
With lighter load it triggered on 130 empty times versus 32 at two
seconds. This preview-only comparison mixes opportunities, compression
and CPU load, and uses a weak model. A faster negative answer still
cannot certify a quiet room.

## Processing every committed interval

Start a separate low-priority observer on one or two logical CPUs.
Each worker owns one session per assigned camera. Poll verified records
at 20 ms intervals and schedule intervals in turn. The notification
only wakes the reader. Each read must pass the actual archive checks,
including verification before pixel output. Compare its decoded bytes
with the original input separately. A detector failure cannot veto a
recording. The temporary observer retains a full log of results and
timestamps for grading. It is a benchmark, unsuitable as a persistent
queue.

Use the native SD picture with each primary, then YOLOX-Nano on up to
two nearby changed regions per picture. There is no full temporal pass
in these live times. A second worker splits the cameras three apiece,
with separate model instances. CPU seconds sum observer and reaped child
usage during analysis. Peak observer PSS sums sampled process group
peaks for the two-worker configuration. These may occur at different
times. Neither quantity includes the separate playback oracle.

| 2 s GOP, primary and observer | Visits found | By 2 s | Visit p50 / p95 ms | Empty times | Analysis CPU s | Analysis PSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 512×288 YOLO26n, one worker | 64/66 | 47 | 1,570 / 2,534 | 1 | 33.4 | 161.5 |
| Same with CPU contention | 64/66 | 18 | 2,457 / 5,083 | 1 | 30.9 | 137.3 |
| Same with 12 s observer pause | 64/66 | 30 | 2,210 / 12,248 | 1 | 32.4 | 161.9 |
| 512×288 YOLO26n, two workers | 64/66 | 46 | 1,628 / 2,645 | 1 | 38.1 | 278.5 |
| 640×640 YOLO26n, one worker | 64/66 | 41 | 1,771 / 2,834 | 1 | 47.8 | 185.3 |
| Nano on native images, one worker | 64/66 | 44 | 1,603 / 2,466 | 40 | 33.6 | 93.2 |

All six trials verified 3,600 frames each with zero full queues. Recorder
workers peaked at 48.9–50.2 MiB. The rectangular and Nano combinations
made 458 detector calls and the square model combination 451. Native
Nano saved memory but generated many more empty triggers. In these
runs the rectangular model used about 30% less analysis CPU than the
square model. The latter had ten unmatched person boxes versus 14.

The pause began around 20 s. At most 37 verified intervals waited for
analysis, and it took another 10.86 s after resuming to clear the visible
backlog. Replay restores evidence for later searches. Late alerts stay late.
The 2 s results also show that keeping a second model instance resident
has a memory cost even when extra worker capacity does not improve the
deadline count. A production background queue would need explicit oldest
pending time, storage bounds and catch-up rate.

In the lighter-load single-worker rectangular case, median time spent
inside one analysis interval was 41,197 µs reading and rechecking the
archive, 65,594 µs preparing pictures and running the primary model, and
23,106 µs in refinement and bookkeeping. The median components need not
sum to the median total. Post-publication lag at p50 / p95 was 205 / 459
ms, rising to 1,100 / 3,949 ms under contention. This includes waiting
for other committed work from the time the observer saw publication.
Spending more CPU on inference when a camera is behind can worsen alert
latency even if every available picture is eventually analyzed.

Both misses on the one-worker rectangular run came from the dim
short-visit stream. We inspected the **actual proposals** on that
stream after grading. This post-hoc check explains failures. It is
ineligible for tuning or estimating recall.

- At 24.3 s a person measuring about 14.5×23.4 pixels appeared for two
  frames. Tick 243 was selected. The motion region covered the target
  center. The native primary and both crop sizes produced no accepted
  person box at or above the detector output floor of 0.10.
- At 47.8 s an 18.7×29.9-pixel person appeared for four frames. Ticks
  478 and 480 were selected. At 478 the two crops scored 0.185 and 0.128
  with IoUs of 0.532 and 0.583. Both are geometrically correct and
  below the alert threshold. Neither sample yielded an alert. Trying
  a narrower 112-pixel crop on the same proposals helped neither visit.

Opening the right clip and classifying it are different requirements.
Make weak evidence and unresolved motion searchable with the timestamp,
camera and original video. Keep the numeric score and its provenance.
Keep weak matches available for search and separate from automatic alerts.

## Does a faster source improve the committed result?

Repeat the two-worker rectangular observer on the three different
source encodes. Run 2, 1, 0.5 seconds, then reverse the order. Each cell
with two values shows the first and second run on that encode. The
analysis time is CPU time summed across both workers. A deadline match
requires completion within two seconds of the start of the appearance.

| Source GOP | Detector calls per run | By 2 s, out of 66 | p50 ms | p95 ms | Analysis CPU s | Max close to verified ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 s | 458 | 46 / 43 | 1,496 / 1,536 | 2,506 / 2,430 | 38.0 / 36.1 | 443 / 367 |
| 1 s | 728 | 64 / 63 | 1,006 / 1,033 | 1,612 / 1,622 | 48.4 / 53.4 | 315 / 268 |
| 0.5 s | 1,155 | 64 / 64 | 738 / 823 | 938 / 1,411 | 68.9 / 77.7 | 371 / 1,154 |

Every run verified all 3,600 source pictures. No recorder queue filled.
All six runs recognized the same 64 of 66 visits. The respective
numbers of unmatched person boxes were 14, 20 and 23 per run as the
GOP shortened. No additional subject was recognized. In the second
half-second run each worker accumulated up to 17 observed pending
intervals. The slower observer finished about 3.5 s after seeing the
last commit. The last staged arrival ended well before the end of the
minute. An event-only timing summary can hide a growing backlog.

**For a configurable wired source, try one second first.** In this
six-SD-feed test it captured nearly all the deadline benefit, with
about 7% more video bytes and 10% more accounted block output than
two seconds. It used about 37% more observer CPU across the two trials.
The half-second option nearly doubled observer CPU compared with two
seconds. It produced 20% more video bytes and 29% more output. Keep
the original encoded stream when the source cadence is fixed. Measure
native keyframe gaps, arrival jitter and camera wake time before setting
a live service target. A user-visible alert also needs delivery time.

## Can native analysis keep up on the mixed feeds?

Use the same one-minute inputs as the labeled endurance trial.
Stagger six feeds, keep the live preview consumer, record and scrub
in parallel. Start with no extra observer, then two, then one.
Each additional worker gets its own virtual CPU affinity and a lower
scheduling priority than recording. The initial trials cover each setting once.
CPU contention changes over time. Compare outcomes and visible backlogs
without treating small timing differences as stable speedups.

Each native observer reopens every assigned two-second interval as
it becomes available. It runs the 512×288 YOLO26n primary and up to
two YOLOX-Nano crops per selected picture. Only the previous preview
and the pictures in the current interval may guide the crops. This
costs another decode. No labels or source timestamps from the expected
results guide inference. Afterward, compare the selected times,
full-resolution SHA-256 digests, crop counts and recognition outcomes
with the source and the offline trial.

The preview-only control matched 4,200/4,200 frames on playback.
It received all 258 selected previews across 180 intervals and
recognized 38/66 visits. Recorder workers peaked at 64.1 MiB PSS.
No queue filled. The maximum time from close to verification was
625 ms. For the added observers, publication to result starts when
the worker noticed the completed interval, with a polling period of
20 ms. It ends after the worker processes all its pictures.

**One worker spent a median 166,798 µs per interval reading and
rechecking video** and 76,512 µs on the remaining work including
hashing, conversion and inference. The two workers separately spent
171,610 and 174,651 µs reading, then 80,190 and 84,669 µs on the
remaining work. These measurements include the effects of other
runnable processes. They motivate testing a different path for
fresh observations.

## Can a live observer reuse the verified pictures?

**Disposable Linux build only.** Keep the actual source bytes, archive
verification, CRC, SQLite publication, independent replay and live
preview checks. When the sampler chooses a picture, move its decoded
frame reference into a pair of temporary slots. Pack the selected pixels
into an anonymous Linux memory file, seal against changes and resizing,
and pass a descriptor in one nonblocking Unix datagram. Only then return
the verification result to the recorder. This charges handoff time to
verification. The worker never waits for the reader to take delivery.
A delayed consumer can leave at most two **unacknowledged intervals** per camera.
When both are pending, skip the extra work and explicitly report the
lost opportunity. Each observer waits for the corresponding published
interval and checks its start, end, dimensions, byte count, seals and
picture times. Close the descriptor before acknowledging receipt.
The normal archive reader is disabled for this timed analysis arm.
A failed transfer cannot be silently filled by another path.

The sealed pictures are still provisional until publication. The
test uses unique, synchronized source clocks and private sockets.
An actual service would also need a trusted consumer, immutable
record identity and generation, cleanup on reconnect, explicit
memory accounting, drop telemetry and protection against stale or
conflicting copies. An untrusted consumer could retain descriptors
after acknowledgment. Sealing prevents writes. The reader can still copy the contents.

**An early version failed.** It replied before handing off the
pictures. One run completed, then a two-observer trial failed its
notification-order assertion after capture and playback checks. The
original camera logs were temporary, so that assertion alone cannot
identify the precise cause. Keep both early trials out of the paired
timings.

Two controlled tests show why the ordering matters. Use the first
two seconds of a Full HD input and the actual experimental decoder.

- With a short delay after each child write, a single diagnostic
  line took nine separate writes. A publication line from the harness
  could appear between them. The observer rejected the sequence.
  Emit the diagnostic in one write, before returning the result.
  With the same deliberate delays the observer read all 30 test notices.
  These were simulated notices with one actual handoff.
- Kill the private child immediately after its parent receives the
  successful result, as the parent is allowed to do at shutdown.
  The first version delivered **0/5** final packets. The revised version
  delivered **5/5**. The shipping preview already sends before replying.
  This bug affected the disposable native experiment.

A separate 16-second four-feed fault run stopped one observer, closed
another, paused and resumed a third, and omitted the fourth. The stalled
reader received two intervals before its six subsequent opportunities
were marked busy. The closed one received one and caused seven send
errors. The delayed one skipped one interval and received the last
five. The archive preserved all **720/720 frames** and returned all 64
selected pictures. All 20 handed-off pictures matched a fresh archive
read byte for byte. None of the unsent pictures earned a live result.

**Paired trials with the revised ordering.** Compare the two original
archive-read runs with four handoff runs and then two more read runs.
Use the same feeds, pacing, stock playback oracle and detector policy.
For each worker count the order is read, handoff, handoff, read.
Every cell with two results lists them in time order for that setting.
The early notification failure and the preview-only control are excluded.

Each of the eight runs matched 4,200/4,200 frames on playback across
180 individual fragments and 18 MP4 files. No recorder queue filled.
All eight analyzed the same 258 selected native pictures, made 241
extra crop calls, found **63 of 66** visits, triggered on three empty
times and produced 16 unmatched person boxes. The same three dim
visits were missed each time.

| Source | Workers | By 2 s, out of 66 | Visit p50 ms | Visit p95 ms | After publication p95 ms | Observer CPU s | Recorder CPU s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Read | 1 | 25 / 3 | 2,182 / 7,245 | 3,177 / 9,395 | 1,259 / 7,623 | 53.9 / 62.7 | 42.8 / 53.8 |
| Handoff | 1 | 42 / 39 | 1,715 / 1,598 | 2,644 / 2,492 | 330 / 330 | 24.0 / 22.6 | 49.0 / 47.7 |
| Read | 2 | 32 / 32 | 1,897 / 1,998 | 2,973 / 3,010 | 721 / 876 | 62.2 / 64.6 | 46.0 / 47.4 |
| Handoff | 2 | 41 / 40 | 1,742 / 1,626 | 2,944 / 2,599 | 346 / 276 | 29.6 / 29.0 | 52.3 / 52.9 |

| Source | Workers | Recorder PSS MiB | Observer PSS MiB | Worst queue ms | Worst close to verified ms | Live previews out of 258 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Read | 1 | 68.8 / 75.8 | 152.5 / 152.3 | 12 / 40 | 885 / 1,029 | 258 / 258 |
| Handoff | 1 | 74.9 / 79.5 | 137.3 / 137.5 | 3 / 3 | 851 / 995 | 258 / 258 |
| Read | 2 | 64.6 / 67.9 | 280.5 / 280.9 | 3 / 17 | 805 / 856 | 258 / 258 |
| Handoff | 2 | 75.0 / 79.6 | 263.6 / 263.8 | 3 / 9 | 866 / 827 | 258 / 258 |

The observer's per-worker median time to obtain the native pictures
was **166,798–181,208 µs** with an archive read
and **2,320–3,365 µs** with a handoff.
The latter includes checking and reading the file descriptor. It
excludes the sender's work, which is counted in recorder CPU. Across
both repetitions, total measured recorder and native observer CPU
changed as follows.

- 1 observer over two minutes, 213.1 → 143.4 CPU seconds (-32.7%).
- 2 observers over two minutes, 220.2 → 163.8 CPU seconds (-25.6%).

These totals exclude the separate preview consumer, test source and
independent playback checks. Across 720 handoffs, packing, sealing
and sending the pictures took a median of 1,184 µs,
p95 of 5,522 µs and maximum of 34,634 µs. These measurements
include OS scheduling. Peak PSS excludes anonymous file pages held
only by descriptors. One minute transferred 416.10 decimal MB of
uncompressed pixels. At that rate a persistent copy would add about
599 GB/day. Keep transient pictures out of persistent storage.

With a cooperating receiver, two outstanding pairs per source at
these six resolutions can account for up to 36.9 MiB of file payload.
Allow additional memory for decoder references, allocated pages,
buffers and the observer's own working set. Anonymous memory is
neither durable nor proof against swapping.

**For the handoff, start the next comparison with one observer.** The two handoff trials with one worker reached 42 and 39
of 66 within two seconds. Two workers reached 41 and 40. Both totals
are 81/132 on repeats of the same visits. The second worker added
about 126 MiB of observer PSS without a repeatable improvement in that
deadline. All four handoff runs peaked between 74.9 and 79.6 MiB of
recorder PSS. The reader's smaller working set does not make the
memory-file transfer free.

The same advice would be unsafe for synchronous archive rechecks.
The second single-reader trial had **23** intervals waiting. It
took 6.64 s after observing the last publication to finish the work.
The worker spent 62.7 CPU seconds on one minute of input. It still
matched 63 visits, but only three within two seconds. Every preview
interval was delivered in this run. CPU availability and scheduling
vary on the VM. This pair does not predict the frequency of backlogs.
Measure pending age and deadline misses under competing loads.

The handoff is a candidate for further isolation work. It is absent
from the repository recorder. Keep the indexed reader for historical
review. Establish identity and publication semantics before a service
could use a transient copy. Exercise memory pressure, worker exit,
slow storage and hardware surface ownership on the target system. A stalled
consumer must remain unable to block recording. Even a perfect handoff
cannot make the camera send an earlier keyframe.

[All benchmarks](README.md) · [Sharing verified pictures](decoder-reuse.md)
