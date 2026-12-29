# Reusing verified pictures for analysis

The [archive timing experiments](archive-timing.md) measured how much
work a recorder can share with an analysis client. In two six-camera
runs, each client received every selected group live. Verification still
ran for every new fragment.

## What work can be reused?

A trusted [analysis feed](../docs/analysis.md) can consume the native
selection from an already required verification decode. Each camera
writes and verifies its own archive independently. A full socket skips
the live offer. Its missing analysis remains discoverable through the
commit index, even if there is no subsequent notification. The worker
persists results before acknowledging the exact selection. A crash in
between can repeat work. Use idempotent result writes.

- Every newly admitted fragment must pass the complete verification
  decode. A live selection is published only after the index transaction
  commits. The inference process can be absent.
- On a missed offer or a lost acknowledgment the feed rechecks and
  decodes the specific stored fragment. A durable receipt lets a later
  process skip it. Newer live work and older missing work can alternate.
  Different recordings with the same timestamps stay independently
  addressable.
- A fresh storage scrub still reads every selected copy. For each codec
  the VM traced 66 admissions for 66 byte-identical groups at one time.
  A single `verify` query took one worker decode instead of 66. A
  distinct group with the same interval required a second decode.
  Deliberate byte damage still failed the scrub. A time-only `review`
  refused conflicting groups. With six alternating copies of two
  different recordings, the scrub decoded each recording once.
  The comparison retains the last 64 distinct representatives of one
  interval. Evicted copies can cost another decode.

A fast consumer could see a commit just before its offer. In a
counterbalanced prototype test with a single 160×96 H.264 or HEVC source,
15 fps and nine pictures per group, rapid polling caused 16 replays
in 512 offers. A reader-only readiness poll of up to 1 ms on the
newest pending group reduced this to one. With a 20 ms delay after
an idle response, both versions used all 512 offers. At each setting
24 genuinely missed tails completed without any further source input.
The warm request-to-header p50 rose from 2,979 to 3,987 µs using
nearest rank over 20 observations per variant. Only the reader
waited. These are scheduling observations
in a shared VM. A delayed live offer can still race a replay.

At a lower level, FFmpeg can also decode a first picture when it discovers
stream properties. On 180 independent groups it produced 120 extra H.264
keyframes and no extra HEVC pictures during discovery. In a diagnostic
comparison, bypassing discovery lost durations on 180 out of 180 HEVC
pictures. Keep discovery and check the timestamps. Another experiment
omitted scene checksums during replay. In eight trials on the same six
one-minute feeds, the mean CPU cost was 40.16 s with and 40.17 s without.
There was no reason to add a separate decoder mode.

We also changed a private copy of the binding to skip discovery on
single-track H.264 alone. All 4,200 native pictures and 28 cadence
sequences matched. H.264 CPU time fell from 10.23 to 9.05 seconds,
but the unchanged HEVC control rose from 25.11 to 26.50 seconds.
Combined CPU time was 35.34 and 35.55 seconds. The binding in the
repository exposes no equivalent safe option. These results do not
justify maintaining a fork.

Reusing the demuxer across groups cut H.264 discovery keyframe traces
from 120 to four in a separate prototype. All 4,200 steady pictures
matched. A 10 to 15 to 10 fps transition exposed stale timing even
with fresh codec instances. The prototype refused a valid final group
and admitted a contradictory one. The recorder reopens each group.

## Recording six cameras without analysis

We compared `9777a8d` and `95351bc` without readers or
models. Each run used the same six one-minute sources as the inference
trial below. All 180 groups were searchable. All 82,186,822 MP4 bytes,
4,200 decoded pictures and their timestamps matched in every run.

| Version in run order | Recorder CPU s | Peak sampled PSS MiB | Commit p95 ms |
| --- | ---: | ---: | ---: |
| `9777a8d` | 52.49 | 220.9 | 887 |
| `95351bc` | 45.90 | 178.9 | 729 |
| `95351bc` | 49.54 | 192.6 | 871 |
| `9777a8d` | 50.42 | 217.5 | 897 |

CPU through shutdown averaged 51.46 and 47.72 seconds respectively.
The adjacent pairs saved 12.6% and 1.7%. Mean peak proportional set size
(PSS) fell 15.3% during the common streaming interval, seconds 2–59.
Sampling every 100 ms can miss brief peaks. Commit delay starts at
the last picture sent and ends when the index observer sees the group.
It excludes each camera's first and last group.

In `95351bc`, decoding a two-second group took 45–55 ms at p95 for 360p H.264,
347–468 ms for 1080p H.264 and 651–774 ms for 720p HEVC. These are the
two runs' p95s. The HEVC scenes have 30 pictures per group, the H.264
scenes 20. Content, resolution and codec also vary. The size of the CPU
savings and the cost per camera need measurement on the intended host.

## Six cameras with real inference

Each minute used two copies of three profiles, each with a different
staged scene. The profiles were 640×360 and 1920×1080 H.264 at 10 fps,
and 1280×720 HEVC at 15 fps. The synthetic producers sent pictures at
their source rates with staggered starts and two-second closed groups.

The [same package](https://github.com/coolblu/argus/commit/95351bcb3d6bd2845e2872b0ff8820030e457dd2)
ran both paths. Each camera had its own client, with
two shared inference slots and a 20 ms pause after an idle reply.
Each slot used single-threaded ONNX Runtime 1.32.0 on CPU, YOLO26n at
512×288 and YOLOX-Nano on up to two detail crops per selected picture.
Both clients synced each result before proceeding. The feed additionally
required the recorder's saved receipt. Model initialization and the
independent post-run audit are outside the CPU totals.

| Run in order | Recorder CPU s | Reader and model CPU s | Peak combined PSS MiB | Commit p95 ms | Hits by 2 s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Review | 61.313 | 79.254 | 507.1 | 1,146 | 29 |
| Live feed | 51.771 | 31.101 | 443.2 | 881 | 45 |
| Live feed | 51.301 | 30.611 | 441.4 | 841 | 42 |
| Review | 49.735 | 68.602 | 495.1 | 850 | 39 |

Combined CPU time averaged 129.45 s for review and 82.39 s for the feed,
a **36.4% reduction**. Comparing adjacent trials gave 41.0% and 30.8%
savings. Reader and model CPU fell 58.3%. Commit delay runs from sending
the last picture of a group to observing the index row, excluding each
camera's first and last group. PSS samples can miss brief peaks and
memory queued on sockets.

Combined CPU savings held across runs on three builds. The earlier
`2b9a721` and `fc2b47e` comparisons saved 33.5% and 25.7%. The cost
inside the recorder alone varied. Recorder CPU rose 1.4% and 12.4%
in those trials and fell 7.2% here. The shared VM had appreciable
scheduling noise. Budget headroom for staging pictures and measure
recorder latency independently before increasing model load.

In each run the audit matched 82,186,822 MP4 bytes, 4,200 source pictures,
180 committed groups, 258 native selections and the same predictions.
Both feed runs reused all 180 groups with zero extra archive reads for
motion context. The recorder still verified every group.

All 66 staged appearances had at least one selected picture. The first
model found 43. With 203 detail crops the pipeline found 62, with 13
unmatched person boxes. Matching required confidence of 0.25 and IoU of
at least 0.50. At 0.20 the same stored boxes matched 63 appearances and
left 24 unmatched boxes. Two misses had no saved person box with enough
overlap even at 0.10. Unmatched boxes do not predict notification counts.

All 62 matches finished within five seconds of the first picture sent
showing the person. Across both live runs, the mean time to a match
was 1,599 ms. Waiting for the source to finish the relevant group took
928 ms of that. Receiving the verified pictures took another 498 ms,
including muxing, verification and transfer. Inference took 172 ms.
These timings exclude missed people and phone delivery. Repeating the
same staged scenes adds no evidence of field accuracy.

### Does a shorter camera keyframe interval help?

With the same six scenes, both one-second trials matched 62 staged
appearances within two seconds of arrival. With two-second groups
that count was 45 and 46. The comparison used the same two models and
live feed as above. Each input picture went to both encoders before
compression. Trials ran for one minute each in 2, 1, 1, 2 second order.

| Per six-camera minute | 2 s groups | 1 s groups |
| --- | ---: | ---: |
| Full pictures verified per trial | 4,200 | 4,200 |
| Live groups and saved receipts | 180 | 360 |
| Selected pictures | 258 | 454 |
| MP4 size in decimal MB | 82.19 | 92.64 |
| Mean recorder CPU seconds | 46.70 | 51.10 |
| Mean combined CPU seconds | 73.42 | 88.70 |
| Matched appearances by five seconds | 62/66 | 62/66 |
| Unmatched person boxes | 13 | 17 |

For 61 appearances matched at both settings, the shorter interval
saved 542 and 575 ms on average in the two pairs. Some matches came
later. One appearance was gained and one lost. Three were missed
at both settings, even though all 66 were sampled. Compression
changed the decoded pixels at 4,018 of the 4,200 frame times.

If a camera can change its keyframe interval, test one second on views
where an earlier alert matters. The measured costs were 12.7% more
archive bytes and 20.8% more combined CPU. The tradeoff depends on the
scene and encoder. Changing how many groups share an archive file cannot
make the source produce earlier keyframes.

[All benchmarks](README.md) · [Per-camera recovery](camera-isolation.md)
