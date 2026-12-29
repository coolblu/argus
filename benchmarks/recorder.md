# Decoder scheduling and delivery latency

When a producer has complete H.264 or HEVC pictures with trustworthy lengths
and timestamps, keep those boundaries all the way to the recorder. This
saved more time on the VM than changing how many threads decode a group.
The separate scheduling change reduced memory and CPU use on quiet H.264
groups. Both paths still decode every picture before publishing coverage.

## Measurements

Compare [4309e23](https://github.com/coolblu/argus/commit/4309e2332ebb4ff03def4f385001983fecc03d48)
with the updated recorder. The Debian 13 VM exposed five AMD EPYC 9V74
vCPUs with a four-CPU quota. Tests used Rust 1.101 release builds and
CPU decoding, either the [compact 9.1 SDK](compact.md) or the system's
FFmpeg 7.1.5 libraries. There was no camera, NVIDIA device or physical
recorder disk in this test.

Use the [standard synthetic profiles](media.py), with two-second closed
groups, no B-pictures and 12 seconds per source. The dense scene uses the
normal testsrc2 fixture. Generate two additional scenes by repeating its
first frame, either alone or with a centered 120×96 moving testsrc2 patch.
Encode those at CRF 24 with the same veryfast preset and group cadence.

## How long does a source wait before verification can even start?

Pace three sources over local pipes at their frame deadlines. Time from
the completed write of the group's last picture to receipt of the complete
MP4 media box. This ends before storage sync. Omit each final group because
closing the source immediately flushes the muxer. Each cell is a median
in milliseconds over five live boundaries in each of three scenes.

| Source | Default MPEG-TS | Explicit PES lengths where possible | Complete access units |
| --- | ---: | ---: | ---: |
| 640×360 H.264, 10 fps | 300.35 | 200.34 | 100.39 |
| 1920×1080 H.264, 10 fps | 300.56 | 201.11 | 101.31 |
| 1280×720 HEVC, 15 fps | 200.88 | 134.04 | 67.28 |

The usual wait was approximately three, two and one frame periods
respectively. The muxer still needs the next keyframe to close the group.
Each paced result matched the prior compact muxer's entire MP4 output
for the same input format. Remuxing with explicit PES lengths preserved
the elementary video bytes. For complete units, independent FFmpeg playback
also matched every timestamp, duration, size and decoded frame hash of the
source TS.

This compares **existing input formats**. The test driver extracted the
original units from known intact fixtures before timing. A producer that
first waits for MPEG-TS demux cannot reclaim the time already spent. Use
the [complete-picture contract](../docs/inputs.md#picture-and-packet-inputs)
only at a trustworthy boundary. Preserve original RTP sequence numbers
and markers when available. Transport loss remains a separate concern.

## Choosing the decode schedule

The [sample reader](../crates/argus-recorder/src/archive/decoder/timing.rs)
reads the opener once and uses its compressed length to choose a schedule.
Run H.264 synchronously when the opener occupies at least half the media
payload and the declared work is positive and at most 41,472,000 pixels
across the group, equivalent to 20 pictures at 1920×1080. Other groups,
including HEVC, retain two frame threads. Container dimensions guide
scheduling only. The worker checks the actual decoded pictures, duration,
rate and span as before. Each fragment starts with a fresh codec context
and each packet still owns its storage.

The work limit matters. Using only the opener's share slowed the median
repeat request on a moving-patch 720p/30 group from 44.6 to 52.6 ms,
1080p/30 from 107.0 to 119.9 ms and 4K/15 from 212.2 to 270.7 ms. Each
comparison used four alternating sessions with five warm requests apiece.
These are scheduling observations on this VM. There is no new limit on
the number of frames, frame size or group duration accepted.

In a separate dense-scene trial, handing picture observation to another
thread through a one-entry queue took 94.0 versus 88.3 ms on 1080p H.264
and 86.7 versus 76.5 ms on HEVC. H.264 peak worker RSS grew by about
3.4 MiB. The recorder keeps observation in the decoder worker's main loop.

### Isolated worker

Run ten alternating six-group sessions per scene and build with the
compact worker on two VM CPUs, during other VM work. Compare each reply's
time bounds and picture hint, the seals and SHA-256 of every selected
picture batch. Time the worker request before hashing the reply. The table
shows the median and nearest-rank p95 for the 50 noninitial requests,
median CPU time for all six requests per worker including startup, and
median high-water RSS. Values are previous → updated.

| H.264 scene | Median ms | p95 ms | CPU ms | Peak KiB |
| --- | ---: | ---: | ---: | ---: |
| Still 360p | 6.49 → 4.27 | 8.71 → 6.10 | 45.9 → 27.2 | 7,214 → 5,796 |
| Still 1080p | 40.78 → 36.12 | 128.42 → 49.98 | 336.0 → 230.7 | 20,530 → 13,846 |
| Patch 360p | 7.72 → 7.20 | 10.20 → 12.49 | 58.4 → 48.5 | 7,246 → 5,868 |
| Patch 1080p | 42.56 → 49.74 | 83.78 → 79.10 | 345.3 → 294.2 | 20,504 → 13,948 |

Across the 40 pairs of H.264 worker sessions, the updated worker used
less peak RSS in all 40, less CPU in 35 and had a lower median warm
request time in 28. The 1080p patch median and 360p patch p95 increased
despite lower CPU and memory. The 1080p still worker's anonymous RSS after
the sixth reply fell from 1,422 to 960 KiB. Idle memory and peak RSS
measure different parts of the workload.

## Reliability checks

- Extend the [real preview and review test](../crates/argus-recorder/tests/watch/archive.rs)
  with a sparse 20-picture group whose only appearance occurs at 1.9 s.
  The next group has two distinct appearances and the final one is quiet.
  A disposable build ignoring predicted pictures during serial observation
  sent 86,408 bytes for the first group instead of 172,816. The updated
  recorder returned the opener and final change in both live and review
  output, with all three two-second coverage ranges.
- The 98-case worker matrix matched before and after on both SDKs. It
  covered six rates, inconsistent durations, bad NAL lengths, shifted
  sample offsets and intact replays. Both HEVC groups without an
  independently established encoded rate remained unknown.
- In the first group of each still and patch H.264 fixture, cut each of
  20 pictures at its midpoint and tail in separate trials. Remove up to
  184 bytes from the coded slice and repair all three lengths before
  submitting the damaged group. Repeat the intact group immediately after
  each cut. The compact workers rejected **160 of 160** cuts and every
  replay matched. The system workers both accepted the same two damaged
  1080p pictures, a 120-byte tail loss from the still scene and a 184-byte
  tail loss from the patch scene.
- Independently replay both damaged groups with the stock Debian FFmpeg
  7.1.5 CLI, one decoder thread, `-xerror -err_detect crccheck+explode`
  and `-f framecrc` on the raw YUV420P output. Both plays exited cleanly.
  All 20 timestamps and frame sizes per group matched, yet the decoded
  checksums differed from the intact source on **18 of 20 still pictures**
  and **19 of 20 patch pictures**. Every picture from the cut to the end
  of each group changed. Neither schedule fixed those stock-library
  failures. Prefer the compact build for this integrity check.
- The separate [filtered CAVLC charts](reconstruction.md) contributed
  another 228 middle and tail cuts across all predicted pictures of six
  first groups. Both compact schedules rejected all 228 and all replays
  agreed. These tests cannot establish that every corruption is detectable
  or that an upstream device delivered every event.

## Six-camera publication

Start two sources per profile, staggered across a two-second group, each
with a live reader. Compare both builds, then reverse order. Check every
archived picture's decoded checksum, timestamp, size and duration against
independent source playback. Require the exact committed index entry to
be visible when the sealed live batch arrives and verify its selected
pictures against the source. Keep the same selection timestamps across
builds within a scene.

**Verification** starts after media sync and ends at the durable index
commit. **Delivery** starts when the feeder finishes sending the group's
last picture to the local source socket and ends when the subscriber
receives the sealed offer. Delivery includes mux lookahead, media sync,
verification and publication. Neither interval includes camera latency
or the time to collect the group. Pool 72 verification observations per
row and 60 delivery observations after excluding end-of-stream flushes
from delivery only. Use nearest-rank p95. CPU is mean worker CPU seconds
per 12-second run including child processes. Memory is mean peak worker
PSS in MiB sampled every 40 ms and can miss short peaks.

Each timing cell gives median / p95. TS uses the default MPEG-TS fixture.
Units use the existing complete access-unit protocol. The last two rows
use system FFmpeg. All other rows use the compact SDK.

| Scene | Recorder and input | Verification ms | Delivery ms | CPU s | PSS MiB |
| --- | --- | ---: | ---: | ---: | ---: |
| Dense | Prior TS | 74.92 / 119.37 | 321.49 / 431.39 | 4.85 | 67.9 |
| Dense | Updated TS | 83.32 / 118.54 | 330.19 / 406.12 | 5.00 | 67.7 |
| Dense | Prior units | 76.55 / 131.98 | 158.88 / 240.49 | 4.32 | 48.5 |
| Dense | Updated units | 74.23 / 144.90 | 153.17 / 262.49 | 4.87 | 48.5 |
| Still | Prior TS | 30.92 / 86.31 | 310.00 / 387.49 | 2.08 | 46.3 |
| Still | Updated TS | 34.78 / 77.45 | 312.43 / 390.11 | 1.95 | 39.1 |
| Patch | Prior TS | 28.94 / 57.11 | 311.39 / 347.30 | 2.07 | 47.9 |
| Patch | Updated TS | 26.05 / 45.20 | 310.62 / 348.93 | 1.41 | 40.8 |
| Patch system | Prior TS | 31.34 / 63.36 | 310.95 / 365.95 | 2.59 | 148.3 |
| Patch system | Updated TS | 36.16 / 63.17 | 316.81 / 364.41 | 2.46 | 140.9 |

All 20 runs matched **16,800 archived pictures** across 240 files and
1,200 selected pictures in 720 live batches. No verification queue filled.
Each live reader checked the receipt against the committed index and
compared every selected picture with its source.

The dense inputs kept two frame threads in both builds. On the updated
binary, passing complete units reduced median delivery latency by 53.6%,
p95 by 35.4% and sampled peak PSS by 28.4% compared with ordinary TS.
The previous binary already gained 50.6% at the median by changing input
format. Producers with trusted frame boundaries can benefit immediately.

The dense verification step showed no consistent gain. Updated TS
verification had a higher median and similar p95. The complete-unit
comparison increased verification p95 and measured CPU relative to the
prior binary. The largest updated unit-input delay was a 358.6 ms HEVC
verification, including 354.1 ms in the decoder request. The two updated
unit-input runs used 4.19 and 5.54 worker CPU seconds. Background VM
work varied, so the short trials cannot attribute the tail to a specific
instruction or predict worst-case latency on physical hardware.

On the compact patch workload, the new schedule used 31.8% less CPU
and 14.6% less sampled peak PSS. Its pooled verification p95 fell
20.9%. On stills, CPU fell 6.1% and sampled peak PSS fell 15.6%,
but median verification rose 12.5% while p95 fell 10.3%. Some individual
profiles regressed. The compact 1080p patch median rose 13.9% and still
360p p95 rose from 21.77 to 63.87 ms, each based on 24 groups per build.
The unchanged HEVC path also varied substantially. Treat these as
short-run scheduling and memory tradeoffs. Repeat the same comparison
on the intended machine before sizing capacity.

On system FFmpeg the patch workload used about 5% less CPU and peak PSS,
with a 15.4% higher median verification time and similar p95. Storage,
monitoring and detector performance over days remain unmeasured here.

[All benchmarks](README.md) · [Coverage checks](recording-costs.md)
