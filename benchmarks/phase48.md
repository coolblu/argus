# Exact archive timing and per-camera analysis

These experiments use a Debian 13 Linux VM with a four-CPU quota on
shared AMD EPYC 9V74 hardware, a 16 GiB memory limit, FFmpeg 7.1.5 and
software decode. All input was synthetic, including composites made
from public images for the detector. The nested Debian guest runs
two emulated CPUs, 1.5 GiB of memory, local ext4 disks and no network
interface except loopback. No home cameras, GPU, SSD, hard drive or UPS
were tested. Keep the existing independent security systems in service.

We rechecked timing, interrupted playback, per-camera recovery and
decoder reuse on the [packaged recorder](https://github.com/coolblu/argus/commit/95351bcb3d6bd2845e2872b0ff8820030e457dd2).
The [first package](https://github.com/coolblu/argus/commit/2b9a7214523e52bb83c1cddac5594969e6323251)
and intermediate builds help isolate which changes affected each result.

| Decision | VM evidence | Remaining limit |
| --- | --- | --- |
| [Keep source time](#which-footage-survived) | All 1,884 eligible picture occurrences across 30 transport cuts were searchable, up from 1,310. | A producer can still drop pictures or report the wrong clock. |
| [Resume on a clean keyframe](#keeping-a-clean-suffix-after-a-transport-error) | All 2,584 intact pictures after the recovery boundary survived the 116 error-marker cases. | An ambiguous counter jump can withhold another complete group. |
| [Reuse a verified selection](#what-work-can-be-reused) | Two six-camera runs delivered 180 of 180 groups live per run. An explicit scrub of 66 identical admissions decoded once per codec. | Every admission still needs verification. A reader can miss a live offer. |
| [Recover per camera](#failure-isolation) | Six interrupted readers left 34 peers live through all nine groups. | A shared resource failure can still affect multiple cameras. |
| [Drain before stopping](#restart-with-a-full-verification-queue) | After a decoder timeout, disconnect and shutdown each preserved 160 pictures, up from 112. | Power loss or a forced kill can still interrupt the drain. |
| [Allow verification headroom](#can-the-vm-keep-pace-at-30-or-40-cameras) | The 30- and 40-camera runs eventually verified every buffered picture. | Even without inference, CPU demand exceeded the VM's four-core quota for real-time capture. |

## Which footage survived?

A 15 fps source with a 29-picture group spans 174,000 ticks, or
1,933⅓ ms. The [previous recorder](phase47.md) required both boundaries
to lie on whole milliseconds. Even a clean close could leave several
complete groups unsearchable. New archives preserve the 90 kHz clock from
the media through verification, indexing, review and result delivery.

For each of H.264 and HEVC, the acceptance lab generated 160×96 native
pictures and cut the transport at deliberate group and picture boundaries.
It checked timestamps against the wire PTS and pixels against the original
I420 input. It compared the physical MP4 ranges with the independently
indexed and verified ranges.

| Across 30 cuts at 10, 15, 25 and 30 fps | 4.7 (`9777a8d`) | 4.8 |
| --- | ---: | ---: |
| Complete fragments admitted | 32/56 | 56/56 |
| Source pictures in those fragments | 1,310/1,884 | 1,884/1,884 |
| Cases missing at least one fragment | 20 | 0 |

Cuts overlap. This is a regression suite designed to expose a defect.
It gives no estimate of a field loss rate. A valid decode alone cannot
validate the declared final sample duration or the origin of an edited
track. The recorder checks both against its narrow fragmented MP4
profile. The verifier refuses gaps within a group, inconsistent declarations
and decoder-reported corruption. It cannot detect every upstream loss.
Use [exact queries](../docs/archive.md#exact-timestamps)
for partial milliseconds. The old history view counts only whole cells
covered by the union of the indexed fragments.

The package rejected 340 altered timing declarations and accepted all
80 valid controls. A separate 38-case check varied track origins, edits
and clock domains. These cases supplement the cut matrix. The input
profile still requires a fixed supported cadence and no B-frames.

### Broadcast rates

The [additional clock support](https://github.com/coolblu/argus/commit/8eae7fde7f3d396fb68fa7b3b9c0e70a1bf0d5f4)
preserves 3,003 ticks for 30000/1001 fps and 6,006 for 15000/1001 fps.
Using 3,000 and 6,000 instead would shorten an hour by about 3.6 seconds.
The original package accepted none of 32 complete groups in 16 cuts at
these rates. The revised package admitted all 32, including 1,060 source
picture occurrences. Both codecs also crossed a 33-bit timestamp wrap
with a Unix origin. The standalone whole-millisecond recorder retained
its previous limits.

Across 15, 30 and both fractional rates the revised package accepted
128 intact timing controls, rejected 544 altered declarations and refused
80 groups relabeled with other fixed durations. Removing one picture
immediately before a keyframe left the affected group unknown in all
eight trials. The following group verified. This protects coverage at
the cost of omitting playable pictures from the damaged group.

An upstream adapter that discards alternate keyframes and also halves
the rate in the codec timing information can conceal the loss. Both
codecs verified the slower program. The recorder cannot establish what
the camera saw before that transformation. Preserve the original source
clock and check continuity before assigning a new time base.

### Continuous source through rollover

The 33-bit 90 kHz transport clock wraps about every 26½ hours.
Two accelerated runs on `95351bc` started at local tick 1 and crossed
this boundary. Each carried a unique frame number in every 64×48
lossless H.264 picture. A client stopped after receiving the selected
pictures for the crossing group, before saving its result. A new process
recovered the same selection from disk. A third reader started idle.

| Per run | 15 fps | 15000/1001 fps |
| --- | ---: | ---: |
| Local timestamp before wrap | 8,589,930,001 | 8,589,931,351 |
| Local timestamp after wrap | 1,409 | 2,765 |
| Replayed crossing group | 49,368 | 49,319 |
| Complete groups and saved receipts | 50,000 | 50,000 |
| Matched source pictures | 1,450,000 | 1,450,000 |
| Groups received live | 20,532 | 20,503 |
| Groups replayed | 29,468 | 29,497 |

The remaining groups used replay because the source deliberately
outran the reader. Both runs preserved all 100,000 selected pictures
and a single continuous interval across 56 files. A separate FFmpeg
process checked every decoded SHA-256, timestamp and duration against
the source. A full Argus storage scrub agreed. In the fractional run,
295,526 pictures had other packet IDs between their first and last
payload. Each test represents more than 26 hours of **media time**.
The small accelerated streams do not measure uptime or HD throughput.

### Losing a picture exactly at rollover

An independent review found a case the long streams missed. With a
single missing picture just before the clock wrapped, the FFmpeg 7.1.5
command-line copy path could assign the next picture to the missing
interval, even with `-copyts`. All later pictures moved early. The MP4
decoded cleanly and could pass verification. Scrubbing an old file
cannot reconstruct the original transport timestamps.

We compared the command line and a Rust prototype on 48 H.264 and
HEVC inputs covering six cadences, two time origins, and intact and
interrupted versions of each source. We checked source pixel hashes
and the original wire timestamps. All 24 intact outputs matched
byte for byte. The CLI shifted 1,000 picture occurrences on the
interrupted inputs. The Rust prototype shifted zero.

The [archive worker](https://github.com/coolblu/argus/commit/9c2f405)
and [standalone modes](https://github.com/coolblu/argus/commit/2285d33)
now count wraps from original packet timestamps, including the preroll
before the first keyframe. FFmpeg libraries still parse the transport
and write the MP4. Argus carries the source clock through cuts. It
refuses a step of 2,147,483,647 ticks or more because the MP4 writer
could silently replace it with one tick. A reset can resemble a wrap.
Require a fresh, trusted mapping for resets or long interruptions.
These tests qualify square pixels only.

The packaged workers at `fc2b47e` and `95351bc` each passed 346 clock
and playback cases, with 9,128 picture occurrences checked per build.
In 288 of those, we omitted zero, one or two pictures before
packetization. The cases spanned six cadences, ordinary starts and
rollovers, and both source clock modes. No verified interval covered
any of the 336 omissions. Of 8,880 pictures sent, all 7,296 in the
912 intact groups kept their original times and pixels. The other
1,584 were part of damaged groups and remained unknown.

Four of the watch cases failed an older file layout expectation.
The earlier check expected just 20 pictures after an early loss.
Checking the original pixels on both sides of the gap found all
39 available pictures in each case, with the missing 100 ms unknown.
The 346 count uses that content and timing check. Both a deliberate
one-tick shift and a substituted picture failed it.

### Mapping a reconnecting source

Two local WebRTC peers carried a 15 fps H.264 stream across RTP sequence
and timestamp wraps. Six connections each delivered 29 pictures from the
received video. We used the same synthetic RTCP sender reports to place
the first picture on a 90 kHz Unix timeline. The producer put whole
milliseconds in the [session header](../docs/inputs.md#source-clocks)
and retained the remaining ticks in the local PTS. All five joins were
exact. A repeat with a 33-bit transport wrap in each connection also
matched all 174 pictures. Omitting a picture left exactly 6,000 unknown
ticks in both variants.

Rounding each new origin to milliseconds introduced four overlaps
of 30 ticks and a gap of 60. Chaining rounded durations accumulated
150 ticks of drift over the five joins. In a missing-picture trial
chaining left just 30 ticks unknown. Across seven runs the feed delivered
all 84 original selections and replayed only the deliberately interrupted
third group of each run. A reconnect could precede the index commit.
Three direct probes saw an idle reader during that window.

In four separate placement trials, 270 pictures had a usable sender
mapping. Another 90 remained on a media-only clock. These synthetic
peers shared a clock. Real cameras can withhold reports or timestamp
transmission instead of exposure. Check the source before relying on UTC.

### Recovery during a read

The first package stopped each scrub at the greatest media key present
at request start. Recovery can also append earlier footage. A test
deliberately blocked a reader with 169 entries and two gaps until
recovery filled the earlier gap and then the later one. Both `coverage`
and `verify` returned 170 entries, including only the later repair.
There was never a moment with that set of recordings.

The [query fix](https://github.com/coolblu/argus/commit/80d098a5fed46eac76c460f9f4f816fa4da6ea4c)
captures the greatest commit ID in the same statement as the upper media
key. Each reply kept 169 original entries and two gaps. The next saw all
171 entries. The writer could truncate the WAL while the output was
blocked. A late conflicting copy after the first 64 entries of a
`review` likewise left that response unchanged. The next review rejected
the conflict. This freezes membership for append-only recording. Reading
each recording still depends on the underlying media being available.

## Transport boundaries

The source can help the recorder keep one more picture on disconnect.
With one video picture per packetized elementary stream (PES) packet
and a declared payload length, Argus can hold the incomplete tail.
Across 41 clean and interrupted H.264 and HEVC cuts, the number of
retained source pictures increased from 2,859 to 2,876 out of 2,876.
These cases include repeated prefixes. The input buffer grew by
19,176 bytes per active source. A completed packet passed through
without waiting for the next one.

For example, after 59 intact 15 fps pictures the producer sent only the
first 188 bytes of the next video packet and stopped. The earlier mux
lost the 59th picture too. Both codecs now retain [0,354000) ticks.
Reconnecting at 354000 leaves no gap. Reconnecting at 360000 leaves
exactly [354000,360000) unknown.

### When unrelated packets interrupt a picture

The first guard gave up on a program table between two video packets.
This occurred with ordinary FFmpeg constant-rate output at 256 kb/s.
After 56 intact H.264 pictures, a cut just after the tables preserved
only 55 pictures. HEVC kept 57 of 58. Two more cuts moved a stuffing
packet into the last incomplete picture. Each lost one good picture.

The [transport change](https://github.com/coolblu/argus/commit/32079f65c3fa9e75935d2083bf6f5ec34bfb5d54)
keeps the original buffer bound. Only payload on the held video PID
contributes to its declared size. At a cutoff the pump releases the
other packet IDs in order. The revised package retained all 232 picture
occurrences across these four 160×96, 15 fps cases. Each MP4 matched the
clean cutoff byte for byte. All 20 additional packet boundary cases and
14 stream ID checks passed. They include idle timeout, lost sync and
second streams. SIGINT and SIGTERM preserved the same pictures with
short and long input queues.

An error flag on a continuing stream exposed another loss. In that
build, marking the middle or end of picture 56 (numbered from zero)
left just 55 of 121 pictures
on both codecs. Strict FFmpeg alone did the same. Marking a secondary
video instead left all 121 primary pictures intact. Disconnecting on
that flag would have retained only 57.

### Keeping a clean suffix after a transport error

The [next worker](https://github.com/coolblu/argus/commit/f25e579)
associates transport error flags and unexplained payload counter jumps
with the affected video packet before copying it. The parser can flag
one or two earlier pictures or miss a flag at a packet start. Each
PID has separate state during discovery. Once the video PID is known,
the scanner follows that stream alone.

After an error the worker can start a new file at a clean keyframe
on the existing clock. If there is no earlier reliable timestamp,
the connection may start on the wrong side of a wrap. The worker
refuses it. A second movie header inside one pending file on disk
still requires quarantine. A separate regression replaced that
rejection with success and caught the resulting incorrect seal.

We kept the acceptance criterion for a lost last payload before a
keyframe. A valid declared length can account for the missing bytes.
An errored length cannot. With a zero length, a lost payload and an
unexplained jump at the subsequent keyframe can produce identical
received bytes. Argus leaves that ambiguous group unknown.

On `fc2b47e` and `95351bc`, 116 transport marker cases kept all 2,584 eligible
pictures after the clean restart points. The recorder still excluded
74 of 12,728 eligible picture occurrences overall, all one or two
pictures before a marker. No picture identified as unsafe by the
independent fixture entered the verified intervals.

In a separate study on `fc2b47e` we removed actual transport packets
from 121-picture sources at 15 fps. Picture numbers start at zero.
Picture 60 is a keyframe.
Each cell lists the inclusive range missing from verified coverage.
H.264 and HEVC gave the same ranges.

| Removed before the keyframe | Declared length | No declared length |
| --- | --- | --- |
| Nothing | None | None |
| All of picture 56 | 56–59 | 54–59 |
| All of picture 59 | 59 | 57–59 |
| Last packet of picture 59 | 58–59 | 58–89 |

The next keyframe survived in 14 of 16 distinct inputs. The last row
cost **two additional seconds of clean video** on both unsized streams.
Each failure occurred twice. The two removal methods produced the
same input for each codec and length in that row. We kept both results
and counted each unique stream once.

### Bursts and adjacent errors

An initial 32-entry queue joined separate incidents. In one test
it hid six clean pictures. The [revised worker](https://github.com/coolblu/argus/commit/fc2b47e)
groups contiguous damage and associates a parser flag with the
current exclusion before considering a later one. Otherwise a flag
on an already damaged picture could cost the next 61 clean pictures.

The 32 KiB input buffer fits 174 whole transport packets. The queue
grows on demand to cover one read plus an earlier exclusion. Discovery
shares this allowance across PIDs while always keeping at least the
first fault on each affected PID. A longer lookahead can still merge
exclusions across an intact interval. The scanner inspects transport
headers without another picture decode.

A separate control supplied a marked picture and a keyframe with its
declared length off by one byte. The demuxer could attach both errors
to the first picture. Argus now checks both excess and missing bytes
on the keyframe independently. The finite recorder also refuses a
stream ending at a PES header with declared video still outstanding.
The paired clean ending still published exactly 30 pictures.

### Where a producer is still necessary

The guard requires an explicit nonzero length, a six-byte PES header
prefix in the first packet and a span within 357 transport packets.
It follows only one video start at a time. Ask
the local producer to set `-omit_video_pes_length 0` where possible.
An oversize picture may still omit the length. A cut inside an unsized
HEVC picture produced a different final pixel hash while all 60
timestamps passed, including with FFmpeg's aggressive error checks.
The same problem was present before this change. A stored CRC can only
detect later changes. Preserve independent recording and establish
complete picture boundaries upstream when adapting a new camera.

A second experiment paired intact and interrupted HEVC inputs with the
same packet headers, padding, continuity counters and total length. One
pair ended with 184 payload bytes and the other with 131. The interrupted
streams each lost 100 coded bytes from the final picture. All six inputs,
including four intact controls, passed the timing and decoder checks.
Only the two interrupted streams differed at tick 354000. Neither padding
nor decode success establishes completeness for a lengthless packet.

A separate producer experiment buffered one compressed picture at a time.
It received the exact byte count from the intact source before each
simulated cut. All 598 eligible picture occurrences across 12 trials
matched. With a 471,316-byte HEVC keyframe at 720p, stopping one byte
short kept 30 pictures. The last byte made the 31st picture available.
Two controls in which damage preceded the size declaration still produced
the wrong final pixels. This requires an upstream boundary the producer
can trust. The experiment added no recorder protocol or extra decode.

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

We compared 4.7 (`9777a8d`) and 4.8 (`95351bc`) without readers or
models. Each run used the same six one-minute sources as the inference
trial below. All 180 groups were searchable. All 82,186,822 MP4 bytes,
4,200 decoded pictures and their timestamps matched in every run.

| Version in run order | Recorder CPU s | Peak sampled PSS MiB | Commit p95 ms |
| --- | ---: | ---: | ---: |
| 4.7 | 52.49 | 220.9 | 887 |
| 4.8 | 45.90 | 178.9 | 729 |
| 4.8 | 49.54 | 192.6 | 871 |
| 4.7 | 50.42 | 217.5 | 897 |

CPU through shutdown averaged 51.46 and 47.72 seconds respectively.
The adjacent pairs saved 12.6% and 1.7%. Mean peak proportional set size
(PSS) fell 15.3% during the common streaming interval, seconds 2–59.
Sampling every 100 ms can miss brief peaks. Commit delay starts at
the last picture sent and ends when the index observer sees the group.
It excludes each camera's first and last group.

In 4.8, decoding a two-second group took 45–55 ms at p95 for 360p H.264,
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

## Failure isolation

The six-camera inference test ran for ten minutes with the same staged
minute repeated. One feed process died after receiving group 8 and
before acknowledging it. The restarted worker received the batch again
in 145 ms and acknowledged it in 184 ms. During a separate 12-second
pause on that camera the other five workers each completed six groups.
At resume three live batches remained queued and three needed replay.
All six acknowledgments finished within 988 ms of resuming.

All 30 MP4 files matched the control digests. The audit checked 42,000
source pictures, 1,800 admitted groups, 2,580 selected pictures and
1,800 saved receipts. Only the interrupted camera used replay. Of its
five replays, four corresponded to the planned interruptions. Group 152
also came from storage, several minutes later. It took 44 ms to receive
against a median of 1.6 ms for live deliveries on that camera. Its
source interval, selected picture and prediction matched the earlier
live run. Its two neighbors arrived live. The trace does not establish
why it needed replay. Retain the ability to retrieve a missing batch
even if the consumer is running normally.

The workers matched 620 of 660 repeated appearances, 618 within
five seconds. One match took 12.35 seconds. Recovery preserves the
opportunity to analyze footage, even when an alert would be late.

Forty concurrent 160×96 sources sent nine groups each. Half were H.264
at 15 fps with 17-picture groups. Half were HEVC at 30 fps with
23-picture groups. All notification pipes were full. Six clients stopped
reading, died, paused before acknowledgment, disconnected, lost write
access to a receipt WAL through a process file limit, or blocked partway
through a response. The 34 other clients completed each round live.
All 360 commits, 7,200 original picture hashes and 720 selections matched.
The clients completed 320 batches live and replayed 40 on the six
affected cameras. This tests independent progress, with no inference or
claim about 40 HD cameras in real time.

The order of writes in an analysis worker matters. A separate consumer
ran both models on two selected pictures from each camera's first
archived group. It saved the results to its own SQLite database, including
empty detections. Across 18 forced exits the restarted process reproduced
the reference results with one receipt per batch. It reran inference if
the transaction had rolled back, reused already committed predictions
after a lost acknowledgment, and resumed idle if only the final reply
was unread. Six deliberately faulty runs acknowledged before committing.
All six restarted idle with missing results.

On restart, the feed checks the last contiguous acknowledgment. For a
hole it walks the two sets of commit IDs in order. A blocked lookup
in the receipt database could hold an archive read transaction open
and prevent the recorder from truncating its SQLite write-ahead log.
The [feed](https://github.com/coolblu/argus/commit/b94e5f9)
now releases the archive transaction before checking receipts. It
reads one identity first, then pages of at most 256. With a receipt
read deliberately stalled, a concurrent recorder commit and truncating
checkpoint both succeeded. The previous checkpoint reported busy.

We placed 100,000 completed metadata rows between two real two-second
160×96 H.264 groups and made the first file unavailable. An earlier
prototype cut median time to check the completed suffix from 453 ms
to 104 ms. In a separate comparison of the two packages before and
after the checkpoint fix, the same scan took 101 and 93 ms respectively.
Each package ran four times on one CPU with temporary databases on
tmpfs. Median warm idle latency held near 21 µs. The median of four
p95s over 500 polls each rose from 59 to 77 µs.

One run used 1,576,800 rows, equivalent to a year at 10% occupancy
with two-second groups. The index and receipts occupied 297 MiB.
A healthy idle poll took 22 µs at p50 and 186 µs at p95 over 1,000
requests. With the first file missing, a restarted reader took 1.60 s
to confirm the completed suffix and report incomplete. Repair replayed
just the first group. This scan remains linear in the suffix size.
The test used a single continuous history range and only two actual
media groups. It measures metadata work alone.

Limiting a decoder's open files previously caused a permanent rejection
of intact media. The worker now exits without a verdict on a read or
resource failure. A single retry used the same checked bytes and restored
all four seconds of a live example. Losing two consecutive workers
preserved the pending file and returned failure. A new recovery process
verified all three groups. No media was accepted solely because a
decoder failed.

An H.264 picture allocation failure can surface as invalid data.
Retesting in a new worker fixed the transient failure. With a sustained
process address-space limit, two workers could still report invalid
data on playable input. Five of 18 limits in the 176–193 MiB range
reproduced the omission on one half-second 1080p group. Keeping the
affected file pending let ordinary recovery restore every group when the
limit was removed. A separate live test retained the next two groups,
one in the same file and one in the next. Only the missed group needed
replay. These artificial limits test error handling. They do not size
production memory.

### Can the other recorders continue?

On the transport package, six lossless 160×96 sources used the same
15 and 30 fps profiles as the forty-camera test. We blocked one
camera's SQLite writer after its first group and killed its recorder
with two complete groups on disk. The index and receipt database each
held one entry. While that process was down the other five each
confirmed four more groups live. Reopening the camera admitted the
second group and its existing reader replayed just that selection.

We also stopped the verifier's decoder process during the second group.
The other five cameras each saved a new live result before the 15 s
deadline. The first timeout triggered a fresh decoder. If allowed to
run, it verified the same bytes and published the pictures live. When
we stopped that decoder too, each peer saved another result before
the second timeout. The affected recorder exited with an error and
kept the file pending. Restart recovered the missing group.

Both H.264 and HEVC interruptions matched their corresponding graceful
controls across 30 MP4 files, 54 groups, 1,080 original pictures and
108 selected pictures per run. The affected source sent no video during
downtime. A camera that keeps transmitting may lose that interval.

### Restart with a full verification queue

When a decoder stopped answering, the verifier could wait 15 seconds
before retrying. Closing the source or stopping the service gave the
muxer only 10 seconds by default. Tracing the socket writes showed
that **all 160 pictures reached the muxer** in both cases. Only 112
were recoverable. Restarting could not restore the lost 3.2 seconds.
Larger pictures also filled the mux input socket during the stall.

The [recorder](https://github.com/coolblu/argus/commit/95351bc)
now allows [extra time](../docs/operations.md#operate-stop-and-roll-back)
only for waits that overlap a full verifier queue. In the larger case
the first write timed out again. The resumed transfer delivered all
1,955,012 bytes in order, once each. Across the three stalled trials
and their three healthy controls, all 960 source pictures survived.
A separate HEVC camera completed all 54 batches live. A frozen mux
without queue pressure still timed out. Replacing footage lost to a
failed mux required a source capable of replaying it.

### When selection competes with verification

Holding a selected native frame deprived the decoder of a reusable buffer.
With the same one-second 1080p H.264 inputs at 10 fps, a connected reader
delayed verification at nine process limits where verification alone
succeeded. Three of four subscribed services at 185 and 188 MiB needed
later repair. All original media survived.

The [staging change](https://github.com/coolblu/argus/commit/5ea048adc85e001de4f9ea28657e3d2e7f57e1ac)
copies the selected pixels into two private slots while decoding.
Every verdict now matched its verification-only control in the same
34 pairs. All four subscribed services committed on the first attempt.
Ten more workers had their address space capped at their measured peak
plus half a picture. All ten failed the selection comparison before the
change and all ten passed afterward. An intentionally damaged final
picture prevented delivery of earlier selections.

The memory file still consumes system memory. With just one descriptor
free, a worker could open the mandatory input but lost the live offer.
That group required replay between two live deliveries. All 30 pictures
and all three acknowledgments survived. A reader unable to allocate
its own replay batch must still report unavailable.

### How much can one stalled camera hold?

The transport package recorded 45 lossless 3840×2160 H.264 pictures
at 10 fps in nine groups. A reader stopped after the first reply header.
At both four and eight commits, one picture pair was in progress and
three were queued on the socket. Their four sealed memory files occupied
94.94 MiB of allocated pages. The reader's sampled PSS was only
6.56–6.73 MiB. Budget separately for queued pictures, decoder buffers,
an active selection and model memory.

Draining the socket used four live batches and replayed four.
Killing the reader instead required all eight again. In both trials the
ninth batch arrived live. All 45 source pictures and 18 selections
matched. A separate 16 MiB file limit allowed one picture but interrupted
the second. Verification still succeeded. The constrained reader saved no
receipt and reported incomplete work. A new reader recovered the complete
pair. These short, compressible patterns test queue limits and integrity.
They cannot establish 4K throughput.

## Can the VM keep pace at 30 or 40 cameras?

No. In four runs the VM preserved all the video but needed longer than
one minute to finish each minute of input. The four-core quota provides
240 CPU seconds per minute. Recording and analysis delivery alone
exceeded that in every run, before model work or the test harness.

The 30-camera run used ten copies of each 360p, 1080p and 720p profile
from the six-camera trial. At 40 the counts were 14, 13 and 13. Sources
kept unsent video and caught up when possible. The first sender shared
a process with the observers. The second scheduled sends in a separate
process, using independent write positions per camera. Each condition
ran once, in the order below.

| Sender | Cameras | Recorder and reader CPU s | Elapsed s | Sends late by a frame | Scheduled commit p95 s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Shared | 30 | 253.2 | 67.6 | 52.5% | 6.04 |
| Shared | 40 | 349.8 | 94.0 | 95.4% | 32.79 |
| Separate | 30 | 294.3 | 79.0 | 9.5% | 25.81 |
| Separate | 40 | 400.4 | 106.5 | 19.4% | 46.48 |

The last column measures from the last picture's **scheduled** send
to seeing the commit, excluding the first and last groups. The separate
sender delivered more pictures on time, but verification queues filled.
At 40 cameras, 422 of 1,120 interior groups took more than five seconds
to appear. A producer that cannot buffer or replay could lose footage.

Both 30-camera runs matched all 21,000 pictures, 900 receipts and 1,290
selections. At 40 the totals were 27,900, 1,200 and 1,718. While one
reader paused for 12 seconds all the others progressed. Only that
camera replayed two or three batches. This validates recovery under
pressure. Real-time capacity on the intended host remains unmeasured.

## Upgrade safety

Follow the [offline migration procedure](../docs/operations.md#upgrade-a-millisecond-archive).
The new reader and writer reject old schemas until conversion. Old readers
cannot interpret the new clock columns. Conversion preserves the original
byte identities and rebuilds the interval projection from committed rows.
It leaves media alone. `recover` can reconcile pending files. Neither
operation can certify a previously omitted tail in an old sealed file.

For each of the media and Unix clocks the VM interrupted a conversion of
120,000 rows at 1 MiB and 6 MiB of WAL writes. It also imposed a write
limit on the migration process. Each failure left every original identity
and all 12,000 disjoint ranges intact. Repeating conversion then preserved
all rows, scaled times and byte identities. This exercise used synthetic
index data. The guest upgrade also checked actual video.

We repeated the upgrade from a clean 4.7 guest copy to `95351bc`.
The six-service guest migrated 19 media files with 152 indexed intervals
and 13 planned gaps. Three archives used media time and three used a Unix
mapping. The older reader refused every converted archive. The feed
completed 152 historical batches and confirmed them again on restart
without reprocessing the pictures.

The VM then received four 29-picture H.264 groups at 15 fps per camera.
The host stopped the guest without shutdown after 24 commits and 19
new receipts. All 696 new pictures matched on reboot. Only the two
affected feeds replayed work, four groups on one camera and one on the
other. All original file hashes still matched. The host retained power
and its disk caches. This test cannot certify a drive or UPS.

In another guest exercise the revised package had an isolated 1 MiB
receipt volume for one of six cameras. With zero blocks free, SQLite
reported disk full and the worker refused to acknowledge group 2.
All six recorders committed through group 4. The five other workers
saved their results live. Restoring space replayed groups 2–4 on the
affected camera only. Group 5 arrived live on all six. The audit checked
540 original pictures, 60 selections and 30 receipts. No recorder
restarted. A full shared filesystem can affect every camera on it.

In a separate guest test the worker had persisted its second result
but its acknowledgment was still outstanding. The guest kernel killed
that reader when its own memory limit dropped below its working set.
Only that reader needed to restart. It recovered the same three groups
and reused the saved second result. A matching control with the same
acknowledgment withheld kept all three batches live. Both trials saved
all 30 receipts, matched all 540 source pictures and left the six
recorders running. This tests isolation of a specific process limit.
It cannot predict which process the kernel would kill under global
memory exhaustion.

### What happens when the host runs short of CPU?

The [transport build](https://github.com/coolblu/argus/commit/32079f65c3fa9e75935d2083bf6f5ec34bfb5d54)
repeated the separate full-volume and reader memory tests. While other
CPU-heavy checks ran on the outer VM, one control failed **before** the
memory intervention. The driver timed out waiting for camera 0's first
commit. All six services exited with OS error 11. The journal suggests a
decoder reply deadline but does not identify the failing system call.
This run ended without checking pending files or post-restart hashes.
How much footage survived that attempt is unknown.

With the other workloads stopped and no changes to recorder deadlines,
the control completed all 30 groups live. Each isolated storage or
memory fault again needed three replays on the affected camera alone.
All three runs matched the original 540 pictures and 60 selections.
Separate camera processes still compete for shared resources.

We then deliberately stopped two successive decoder children on one
guest service. A thread was waiting for a socket reply during both
stalls. The pending MP4 contained five complete groups with just one
committed. After the second timeout, systemd restarted this recorder.
The pending file hash stayed unchanged. The same reader replayed groups
2–5 and received 6–10 live. Two other cameras stayed live. The audit
matched 360 source picture occurrences, 40 selections and all 20
receipts. History preserved the planned 15,015-tick gap between connections.
This check covers bytes already flushed to the guest disk. It cannot
establish which bytes reached storage in the earlier failed run.

Fresh guest runs on `95351bc` reproduced the full-volume, reader
memory limit and decoder restart results. The control stayed live.
Only the affected camera used replay in each intervention.

## Recheck

Run [the offline CI job](../docs/ci.md) in a disposable Linux VM. The
[archive integration tests](../crates/argus-recorder/tests/watch/archive/)
exercise exact boundaries, migration, duration and origin failures and
partial restores. [Ingest tests](test_ingest.py) drive the live services.
[Feed tests](test_feed.py) kill and stall workers, remove receipts, inject
index faults, corrupt media and verify that late or competing commits
remain visible. The comparative detector, instrumentation and nested VM
experiments run separately from CI. No model files ship with the package.
