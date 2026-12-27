# Exact archive timing and per-camera analysis

These experiments use a Debian 13 Linux VM with a four-CPU quota on
shared AMD EPYC 9V74 hardware, a 16 GiB memory limit, FFmpeg 7.1.5 and
software decode. All input was synthetic. The nested Debian guest runs
two emulated CPUs, 1.5 GiB of memory, local ext4 disks and no network
interface except loopback. No home cameras, GPU, SSD, hard drive or UPS
were tested. Keep the existing independent security systems in service.

Unless otherwise identified, the packaged tests used recorder
[`2b9a721`](https://github.com/coolblu/argus/commit/2b9a7214523e52bb83c1cddac5594969e6323251).
The follow-up checks use separate builds to isolate the effects of
query ordering, broadcast timing, selection memory and transport framing.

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
Use [exact queries](../README.md#experimental-linux-archive)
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

### Mapping a reconnecting source

Two local WebRTC peers carried a 15 fps H.264 stream across RTP sequence
and timestamp wraps. Six connections each delivered 29 pictures from the
received video. We used the same synthetic RTCP sender reports to place
the first picture on a 90 kHz Unix timeline. The producer put whole
milliseconds in the [session header](../docs/debian.md#source-clocks)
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

An error flag on a continuing stream is different. Marking the middle
or end of picture 56 (numbered from zero) left just 55 of 121 pictures
on both codecs. Strict FFmpeg alone did the same. Marking a secondary
video instead left all 121 primary pictures intact. Disconnecting on
that flag would have retained only 57. The recorder cannot guarantee
recovery inside a damaged session.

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

Reusing the demuxer across groups cut H.264 discovery keyframe traces
from 120 to four in a separate prototype. All 4,200 steady pictures
matched. A 10 to 15 to 10 fps transition exposed stale timing even
with fresh codec instances. The prototype refused a valid final group
and admitted a contradictory one. The recorder reopens each group.

## Six cameras with real inference

Each minute used two copies of three profiles, each with a different
staged scene. The profiles were 640×360 and 1920×1080 H.264 at 10 fps,
and 1280×720 HEVC at 15 fps. The synthetic producers sent pictures at
their source rates with staggered starts and two-second closed groups.

The same package ran both paths. Each camera had its own client, with
two shared inference slots and a 20 ms pause after an idle reply.
Each slot used single-threaded ONNX Runtime 1.32.0 on CPU, YOLO26n at
512×288 and YOLOX-Nano on up to two detail crops per selected picture.
Both clients synced each result before proceeding. The feed additionally
required the recorder's saved receipt. Model initialization and the
independent post-run audit are outside the CPU totals.

| Run in order | Recorder CPU s | Reader and model CPU s | Peak combined PSS MiB | Commit p95 ms | Hits by 2 s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Review | 46.40 | 65.08 | 537.3 | 767 | 41 |
| Live feed | 47.97 | 27.54 | 497.3 | 769 | 46 |
| Live feed | 39.93 | 22.42 | 499.6 | 655 | 48 |
| Review | 40.32 | 55.40 | 531.8 | 687 | 40 |

Combined CPU time averaged 103.60 s for review and 68.93 s for the feed,
a **33.5% reduction**. Reader and inference CPU fell 58.5%. Recorder CPU
rose 1.4%. Commit delays overlapped. This small comparison does not
establish faster recording. Commit time runs from sending a group's last
picture to observing the index row, excluding each camera's first and
last group. PSS samples can miss brief peaks and memory queued on sockets.
An interrupted earlier comparison encountered an observer error while
enumerating an exiting process. All four trials above ran again after
the sampler was corrected.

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
was 1,522 ms. Waiting for the source to finish the relevant group took
927 ms of that. Receiving the verified pictures took another 448 ms,
including muxing, verification and transfer. Inference took 146 ms.
These timings exclude missed people and phone delivery. Repeating the
same staged scenes adds no evidence of field accuracy.

## Failure isolation

The six-camera inference test ran for ten minutes with the same staged
minute repeated. One feed process died after receiving group 8 and
before acknowledging it. The restarted worker received the batch again
in 126 ms and acknowledged it in 172 ms. During a separate 12-second
pause on that camera the other five workers each completed six groups.
At resume three live batches remained queued and three needed replay.
All six acknowledgments finished within 745 ms of resuming.

All 30 MP4 files matched the control digests. The audit checked 42,000
source pictures, 1,800 admitted groups, 2,580 selected pictures and
1,800 saved receipts. Only the interrupted camera needed the four
replays. The workers matched 620 of 660 repeated appearances, 618 within
five seconds. One match took 12.36 seconds. Recovery preserves the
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
hole it walks the two sets of commit IDs in order, releasing the read
transactions at least every 256 rows. An earlier prototype comparison
used a missing first file, 100,000 completed metadata rows and a real
two-second 160×96 H.264 group at either end. Median wall time to scan
the completed suffix fell from 453 ms to 104 ms in four runs per
variant. A separate single run on the packaged build took 108 ms.
A healthy idle request took 34 µs at p50 and 52 µs at p95 across
500 polls. Scanning a long completed suffix is still linear in its size.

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

## Upgrade safety

Follow the [offline migration procedure](../docs/debian.md#upgrade-a-millisecond-archive).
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

## Recheck

Run [the offline CI job](../docs/ci.md) in a disposable Linux VM. The
[archive integration tests](../crates/argus-recorder/tests/watch/archive/)
exercise exact boundaries, migration, duration and origin failures and
partial restores. [Ingest tests](test_ingest.py) drive the live services.
[Feed tests](test_feed.py) kill and stall workers, remove receipts, inject
index faults, corrupt media and verify that late or competing commits
remain visible. The comparative detector, instrumentation and nested VM
experiments run separately from CI. No model files ship with the package.
