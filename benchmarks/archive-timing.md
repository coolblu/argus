# Archive timestamps, recovery and upgrades

These experiments use a Debian 13 Linux VM with a four-CPU quota on
shared AMD EPYC 9V74 hardware, a 16 GiB memory limit, FFmpeg 7.1.5 and
software decode. All input was synthetic, including composites made
from public images for the detector. The nested Debian guest runs
two emulated CPUs, 1.5 GiB of memory, local ext4 disks and no network
interface except loopback. The tests cover software behavior on
virtual storage. They do not establish physical drive durability or UPS runtime.

We rechecked timing, interrupted playback, per-camera recovery and
decoder reuse on the [packaged recorder](https://github.com/coolblu/argus/commit/95351bcb3d6bd2845e2872b0ff8820030e457dd2).
The [first package](https://github.com/coolblu/argus/commit/2b9a7214523e52bb83c1cddac5594969e6323251)
and intermediate builds help isolate which changes affected each result.

| Decision | VM evidence | Remaining limit |
| --- | --- | --- |
| [Keep source time](#which-footage-survived) | All 1,884 eligible picture occurrences across 30 transport cuts were searchable, up from 1,310. | A producer can still drop pictures or report the wrong clock. |
| [Resume on a clean keyframe](transport-recovery.md#keeping-a-clean-suffix-after-a-transport-error) | All 2,584 intact pictures after the recovery boundary survived the 116 error-marker cases. | An ambiguous counter jump can withhold another complete group. |
| [Reuse a verified selection](decoder-reuse.md) | Two six-camera runs delivered 180 of 180 groups live per run. An explicit scrub of 66 identical admissions decoded once per codec. | Every admission still needs verification. A reader can miss a live offer. |
| [Recover per camera](camera-isolation.md) | Six interrupted readers left 34 peers live through all nine groups. | A shared resource failure can still affect multiple cameras. |
| [Drain before stopping](camera-isolation.md#restart-with-a-full-verification-queue) | After a decoder timeout, disconnect and shutdown each preserved 160 pictures, up from 112. | Power loss or a forced kill can still interrupt the drain. |
| [Allow verification headroom](camera-isolation.md#can-the-vm-keep-pace-at-30-or-40-cameras) | The 30- and 40-camera runs eventually verified every buffered picture. | Even without inference, CPU demand exceeded the VM's four-core quota for real-time capture. |

## Which footage survived?

A 15 fps source with a 29-picture group spans 174,000 ticks, or
1,933⅓ ms. The [previous recorder](stream-integrity.md) required both boundaries
to lie on whole milliseconds. Even a clean close could leave several
complete groups unsearchable. New archives preserve the 90 kHz clock from
the media through verification, indexing, review and result delivery.

For each of H.264 and HEVC, the acceptance lab generated 160×96 native
pictures and cut the transport at deliberate group and picture boundaries.
It checked timestamps against the wire PTS and pixels against the original
I420 input. It compared the physical MP4 ranges with the independently
indexed and verified ranges.

| Across 30 cuts at 10, 15, 25 and 30 fps | Whole milliseconds (`9777a8d`) | 90 kHz ticks |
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

We repeated the upgrade from a clean guest running `9777a8d` to `95351bc`.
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

[All benchmarks](README.md) · [Archive queries](../docs/archive.md)
