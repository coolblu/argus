# Recording and playback

[FFmpeg vs Argus](README.md) · [Reproduce](methodology.md) · [Detection and retention](vision.md)

Argus copies compressed video and verifies it before publishing a time range.
Rust handles transport checks, the archive format, scheduling, recovery and
indexing. FFmpeg libraries handle muxing and software decoding. The
[experimental Rust decoder](#rust-h264-decoder) runs separately.

The [reference VM](README.md#test-environment) ran the clip, decoder,
restart and index tests. Earlier tests used shared EPYC 9V74 VMs,
usually with a four-core quota.
Compare alternatives **within each test**. Scene, workload, storage
and FFmpeg build all affect timing.

## Recording a short clip

[Six unpaced trials](media.py) per row, 1080p H.264 at 10 fps for six
seconds. Each input starts a new process. Cells show median **CPU seconds /
elapsed seconds / peak PSS in MiB** across all workers. The independent
playback check ran after timing and matched all 60 or 360 source frames.

| Operation | One stream | Six streams |
| --- | ---: | ---: |
| FFmpeg copy | 0.154 / 0.163 / 42.0 | 1.036 / 0.309 / 126.9 |
| FFmpeg two-second segments | 0.157 / 0.164 / 42.0 | 0.958 / 0.301 / 124.5 |
| Argus `record` with verification | 0.751 / 0.746 / 52.8 | 4.537 / 1.277 / 211.2 |

Only `record` includes a full decode and publication in these timings.
For a continuous source, use the [paced service comparison](README.md#ffmpeg-vs-argus).
An earlier [50-stream test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/results.md#capture-with-paced-mixed-inputs)
copied 118.1 Mb/s over 16 seconds with FFmpeg, using 8.97 CPU seconds
and 886 MiB of sampled PSS. That test only timed capture.

<details>
<summary>Which parts of the archive saved work?</summary>

- On 30 streams (22 SD, four HD, four HEVC) for 60 s, replacing 900
  standalone clips with 30 fragmented MP4s cut CPU from 229.67 to 133.97 s.
  Both [runs](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/archive.md) preserved 19,200 frames. Peak PSS
  grew from 925 to 1,004 MiB. With [30 synchronized sources](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/continuous.md)
  a standalone clip waited up to 4.71 s just to start verification.
  [Lengthening standalone clips](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/optimization.md)
  from two to eight seconds reduced CPU but delayed the next check.
- A [container-only test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/results.md#container-comparison)
  repackaged a preframed 60 s H.264 track in 0.171 CPU seconds via CLI,
  0.112 via the FFmpeg binding and 0.038 via a Rust MP4 prototype.
  The prototype lost a three-second origin on a separate offset fixture.
  None of those jobs included live ingest, verification or recovery.
- In a [six-stream test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/packet-reader.md) with compilation in
  progress, reading known 1080p sample tables in Rust reduced median
  repeated header discovery from 10,837 to 31 µs. Across all profiles
  median verification fell from 126.81 to 116.21 ms. Decoding still
  dominated. HEVC showed no consistent CPU gain.
- [Preparing the verifier early](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/recording-costs.md#what-made-the-first-group-slow)
  reduced first-group median verification from 198.8 to 166.7 ms.
  In a separate 203.5 ms observation, decoding took 195 ms. Detecting
  gaps in 43,200 ordered intervals took 58.6 µs in memory, excluding SQL,
  I/O and decoding.
- On a [blocked 16-second HD input](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/adaptive-sampling.md#two-failures-reproduced),
  committing each group separately cut the median time to acknowledge
  the second group from 1,285 to 301 ms after unlock. Total drain stayed
  near 1.28 s. SQLite's write-ahead log grew from 33 to 132 kB.
- Under [six simultaneous services](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/reconstruction.md#six-simultaneous-recorder-services),
  tuning glibc allocations in the decoder child reduced mean peak PSS
  from 192 to 165 MiB on system FFmpeg and from 90 to 68 MiB on compact
  FFmpeg. The system build's maximum verification latency rose from
  136 to 171 ms in those 12-second trials.
- On [40 sources](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/verification-memory.md#separate-the-effects-of-the-code-and-build)
  (28 SD, six HD, six HEVC), trimming FFmpeg 7.1.5 reduced sampled
  recorder memory by 67–70% across two recorder versions. Each 24-second
  run matched 10,320 frames. These savings depended on how FFmpeg was built.
  On [six streams with subscribers](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/compact.md), 48 seconds per
  stream, the smaller build cut peak PSS from 162.4 to 65.9 MiB. CPU
  fell only 2.8%.

</details>

## Delivery latency

Six streams, two of each [profile](methodology.md#comparing-machines), ran
for 12 seconds with staggered starts and a live subscriber per camera.
These [tests](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/recorder.md#six-camera-publication) used the compact
FFmpeg 9.1 build. **Verification** runs from sync to index commit.
**Delivery** runs from sending the final picture to receiving the verified
batch, including the muxer's wait for the next keyframe. Each row pools
72 verifications and 60 deliveries, excluding end-of-stream flushes for
delivery. Times are median / p95 in ms. The last column shows mean CPU
seconds / mean peak PSS in MiB across both runs.

| Scene and input | Verify | Deliver | CPU / PSS |
| --- | ---: | ---: | ---: |
| Dense motion, MPEG-TS | 83.32 / 118.54 | 330.19 / 406.12 | 5.00 / 67.7 |
| Same motion, complete pictures | 74.23 / 144.90 | 153.17 / 262.49 | 4.87 / 48.5 |
| Still, MPEG-TS | 34.78 / 77.45 | 312.43 / 390.11 | 1.95 / 39.1 |
| Moving patch, MPEG-TS | 26.05 / 45.20 | 310.62 / 348.93 | 1.41 / 40.8 |

Providing [complete pictures](../docs/inputs.md#picture-and-packet-inputs)
cut median delivery by **53.6%** on dense motion. Verification p95 rose.
At 1080p the muxer waited 301 ms for ordinary TS, 201 ms with explicit
packet lengths where possible and 101 ms with complete pictures. A
producer needs reliable frame boundaries upstream to realize the gain.

### Decoder scheduling

The [reader](../crates/argus-recorder/src/archive/decoder/timing.rs)
uses one thread for H.264 when the opener occupies at least half the
payload and the group contains at most 41,472,000 pixels. Other groups
use two threads. With the moving patch this reduced CPU by 31.8% and
peak PSS by 14.6% versus always using two. On stills the median
verification time rose 12.5%. Reusing a codec context across groups
lost the final second of a 10 → 15 → 10 fps test. Reusing a single
packet across frame threads also damaged intact inputs. The recorder
opens a fresh decoder per fragment and gives each packet its own bytes.

<details>
<summary>Other software decoders and SIMD</summary>

Six alternating trials per library on two logical CPUs, 12 seconds per
profile. Median elapsed / process CPU in ms, including decoder startup
and drain. The same pre-split access units produced identical I420 pixels
and timestamps in every [clean-input test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/decoder-costs.md#decoder-comparisons).

| Decoder | SD | HD | HEVC |
| --- | ---: | ---: | ---: |
| FFmpeg 7.1.5, one thread | 120 / 120 | 656 / 647 | 719 / 719 |
| Same, runtime CPU features disabled | 145 / 145 | 931 / 929 | 1,234 / 1,232 |
| Same, two frame threads | 95 / 134 | 378 / 711 | 559 / 874 |
| OpenH264 2.6.0 or libde265 1.0.15 | 217 / 217 | 1,519 / 1,514 | 1,808 / 1,804 |

Two frame threads reduced elapsed time while using more CPU. Disabling
FFmpeg's runtime CPU dispatch slowed all three profiles.

A [separate comparison](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/native-decoding.md#matching-the-work-split)
used two logical CPUs, six different run orders and the same 12 seconds
of video. Giving **both libraries** independent closed groups narrowed the
difference at HD and HEVC to under 2.2%. Here Rust means experimental
changes to third-party decoders, separate from the Argus predictor.

| Median elapsed ms | SD | HD | HEVC |
| --- | ---: | ---: | ---: |
| FFmpeg with frame threads | 84.1 | 426.1 | 531.6 |
| FFmpeg with independent groups | 66.4 | 362.5 | 476.7 |
| Rust libraries with independent groups | 58.6 | 368.7 | 487.0 |

</details>

## Rust H.264 decoder

[The predictor](prediction) accepts a subset of progressive, 8-bit 4:2:0
H.264 with one reference, one slice and no B-frames. It cannot approve
recordings. The [decoder test](methodology.md#rust-decoder) compares it
with single-threaded FFmpeg 7.1.5 on the same logical CPU. Each input
contains 120 pictures at 640×352, 10 fps. Both decoders matched every
visible byte in a separate playback pass.

The cells show **median / p95 milliseconds per 120 pictures** over 20
alternating pairs. The moving patch is 64×64 pixels. The pan moves the
image one pixel per frame. Filter indicates H.264 deblocking.

| Scene | Filter | FFmpeg | Rust |
| --- | --- | ---: | ---: |
| Patch, CABAC | Off | 222.1 / 268.9 | 169.4 / 202.8 |
| Patch, CABAC | On | 232.7 / 301.4 | 168.7 / 249.4 |
| Patch, CAVLC | Off | 42.6 / 56.5 | 37.8 / 51.0 |
| Patch, CAVLC | On | 49.4 / 61.7 | 42.4 / 51.6 |
| Pan, CABAC | Off | 257.6 / 317.1 | 255.2 / 321.3 |
| Pan, CABAC | On | 253.9 / 285.1 | 230.8 / 317.8 |
| Pan, CAVLC | Off | 94.4 / 138.0 | 113.6 / 131.3 |
| Pan, CAVLC | On | 112.9 / 138.1 | 122.2 / 147.9 |

Rust had the lower median in six of eight cases. It took 24–28% less
time on the CABAC patch and 8–20% more on the CAVLC pan. For both CABAC
pans the Rust p95 was higher. The [damage tests](#damaged-video) also
found invalid keyframes the prototype accepted.

<details>
<summary>Earlier experiment with an isolated verification worker</summary>

In the [isolated verification experiment](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/adaptive-decoding.md#same-isolated-verification-workload)
a disposable integration used stricter keyframe checks than the published
dependency. Compact FFmpeg 9.1 used two threads, Rust one. These are
median / p95 **µs per two-second group** over 50 warm requests per scene,
with median process peak RSS in KiB.

| Scene | FFmpeg | Rust | RSS FFmpeg → Rust |
| --- | ---: | ---: | ---: |
| CAVLC moving patch | 8896.5 / 11986 | 6547.5 / 9004 | 8742 → 5996 |
| CAVLC one-pixel pan | 15072 / 20693 | 21076.5 / 27084 | 8000 → 5544 |
| CABAC moving patch | 35685 / 44524 | 24771.5 / 27034 | 8570 → 5714 |
| CABAC one-pixel pan | 39702 / 60593 | 35455.5 / 41806 | 7902 → 5602 |

Rust used less memory in all four scenes. The dense CAVLC pan took 40%
longer. Three Rust workers cut elapsed time by 61.5% versus an earlier
serial build on a six-group patch backlog. Splitting a backlog cannot
speed up one arriving group.

</details>

## Damaged video

In [58 cuts per codec](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/native-decoding.md#loss-before-storage),
each trial removed 184 bytes from a predicted picture before muxing.
The source was 640×360 at 15 fps with two-second groups. The table
counts damaged groups **rejected**. All clean replays passed.

| Input | System FFmpeg 7.1.5 | [Patched compact 9.1](methodology.md#compact-build) |
| --- | ---: | ---: |
| H.264 CABAC | 54/58 | 58/58 |
| HEVC | 5/58 | 58/58 |
| HEVC with encoder picture hashes | 58/58 | 58/58 |

In another [160-cut test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/recorder.md#reliability-checks) the
system decoder accepted two shortened 1080p groups. Timestamps and sizes
matched, but 18/20 and 19/20 decoded frames differed. The compact build
rejected both. It still cannot detect every substitution or missing event.

The experimental Rust worker rejected 912 cuts to predicted pictures.
Its stock keyframe dependency **accepted all 48 shortened CABAC openers**.
A disposable fix rejected all 72 CABAC and CAVLC cuts and accepted 18
intact controls. That patch does not ship in Argus.

## Camera input and recovery

These [loopback tests](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/direct-ingest.md#reliability-checks)
use generated media. See [camera qualification](../docs/camera-research.md)
for device access.

- **Track selection.** With a 500 ms probe, H.264 survived a 400 ms
  audio lead. At 600 ms the [interleaved Opus test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/stream-integrity.md#video-only-ingest)
  failed to find video dimensions. The [RTSP fixture](rtsp_fixture.py)
  selected video at setup, skipped an advertised Opus track and retained
  all 40 frames.
- **Missing packets.** Dropping one fragment of H.264 picture 6 preserved
  36/40 pictures. Only pictures 6–9 stayed unknown. A WebRTC loss inside
  a prediction chain preserved 151/174. In two [unsized HEVC tests](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/transport-recovery.md#where-a-producer-is-still-necessary)
  a cut changed pixels while all 60 timestamps passed. With a trustworthy
  original length Argus retained 59 intact pictures and marked the last
  one unknown. [Loss position](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/packet-loss.md) matters.
- **Source clocks.** Preserving 90 kHz ticks instead of rounding to
  milliseconds kept 56/56 complete fragments across 30 cuts, up from
  32/56. All 32 fractional-rate groups survived separate tests. Across
  [six reconnects](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/archive-timing.md#mapping-a-reconnecting-source)
  all 174 frames joined exactly. Removing a 15 fps picture left exactly
  6,000 ticks unknown. Rounding every origin caused four overlaps and a gap.
- **Interrupted sessions.** [Loopback tests](test_sessions.py) covered
  denied requests, rate limits, revocation and duplicate events. A partial
  response delivered only 1.4 of 3 seconds. [Checking coverage before
  deduplication](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/sessions.md)
  allowed the retry to recover the remaining 1.6 seconds. A stalled [backfill](test_recovery.py)
  did not block recording. Retrying the same verified clip after a lost
  receipt produced no extra copy. Two seconds without a source stayed unknown.

### Vendor adapters

Warm median processing time per generated message or completed clip,
eight alternating pairs on one logical CPU. Python 3.13.5 and Node 24.22.3
ran the upstream clients. [The comparisons](methodology.md#vendor-adapters)
exclude authentication, network, camera wake, disk and picture decode.

| Input | Upstream | Rust |
| --- | ---: | ---: |
| Vivint JSON update | 3.415 µs | 0.302 µs |
| Eufy H.264, 360p, 10 fps, 2 s | 767 µs | 4.39 µs |
| Eufy HEVC, 360p, 15 fps, 589 frames | 9.54 ms | 80 µs |
| Eufy HEVC, 1620p, 15 fps, 589 frames | 143.06 ms | 17.22 ms |
| Noisy H.264, 1080p, 10 fps, 0.5 s | 22.79 ms | 398 µs |

The Python handler also updates state and dispatches callbacks. Limiting
the TypeScript codec scan reduced the 1620p difference to **26.85 vs
20.76 ms** in a separate run. That case exceeds the SDK's 32 MiB collector
limit. The fixed-rate station handoff rejects the rounded 15 fps timing.
Dropping a 400,000-byte continuation left both assemblers' counts intact.
Playback verification rejected the damaged clip. See [adapter limits](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/adapters/README.md).

## Load and failures

- **Interrupted write.** With a [128 KiB file limit](failures.py), both
  commands failed. FFmpeg's segment muxer wrote directly to the final
  name and left a 128 KiB partial MP4. Argus `record` staged the file and
  published nothing. This tests publication policy under a file limit,
  which differs from losing a disk.
- **Restart under load.** A [six-stream service test](methodology.md#other-recording-tests)
  killed one worker while the index was locked. Restart and two queries took
  412 ms. The archive recovered a two-second fragment from disk and the
  source replayed ten more pictures. All 840 frames matched the 12-second
  inputs. Without replay, the unfinished second would be unknown.
- **Simultaneous keyframes.** Over four [12-stream runs](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/soak.md#simultaneous-keyframes)
  lasting 32 s, staggered starts cut p95 verification from 822 to 313 ms
  and peak PSS from 405 to 311 MiB. Each run recovered all 4,480 frames.
  A live camera may already have its own keyframe schedule.
- **Longer replay test.** [Five minutes on six streams](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/soak.md)
  with compact FFmpeg and tmpfs preserved 21,000 frames in 900 fragments.
  Restart and two coverage queries took 79 ms. Ten buffered source frames
  filled the last second. Peak recorder PSS was 100.6 MiB.
- **Crash without replay.** At 360p H.264 and 10 fps, a [hard stop](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/history.md) left a
  median unknown tail of 1.35 s with two-second keyframes and 0.55 s with
  one-second keyframes. [Clean shutdown](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/continuity.md#shutdown-and-the-outstanding-tail)
  preserved all 1,327 supplied frames.
- **Isolation.** Over [ten minutes](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/camera-isolation.md) the
  recorder preserved 42,000 frames. Five other readers kept working while
  one paused for 12 s. Only that camera needed replay. Its six outstanding
  acknowledgments completed in 988 ms after resuming.
- **Overload.** A minute of equally mixed video plus analysis delivery
  took 67.6–79.0 s at 30 streams and 94.0–106.5 s at 40. With a separate
  sender, 422 of 1,120 interior groups at 40 took over five seconds to
  appear. Buffered senders preserved 21,000 and 27,900 frames respectively.
  A camera without buffering or replay can lose video at these loads.
  See the [pressure test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/camera-isolation.md#can-the-vm-keep-pace-at-30-or-40-cameras)
  for the stream mix and origin of each delay.
- **Compilation.** During a [120-second staggered test](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/service-reliability.md#six-paced-services-while-compiling),
  a concurrent build raised the maximum sync-to-commit time from 810 to
  1,618 ms. All 8,400 frames survived. The aligned pair varied in the
  opposite direction. Measure contention before sharing a recorder with CI.
- **Power and storage.** In a [systemd guest](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/service-reliability.md#service-and-power-tests-in-a-virtual-machine),
  a simulated UPS signal drained 80/80 frames. Abrupt VM termination left
  a six-second gap. Crossing the [free-space reserve](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/retention-costs.md#when-the-volume-reaches-its-reserve)
  on six writers preserved 18 prior files and 2,240 available frames.
  Each camera reported 16–20 s unknown. No physical power cut was tested.

## History and playback

[History](history.py) queries the index without opening video. Each test
used one camera, one row per two seconds and one missing row. The reply
had to show two indexed spans separated by the exact gap. Each query
covered the full test period.

| Period | Index rows | Fresh CLI | Warm p50 / p95 |
| --- | ---: | ---: | ---: |
| 7 days | 302,399 | 37.10 ms | 21.0 / 77.0 µs |
| 365 days | 15,767,999 | 37.58 ms | 21.1 / 38.6 µs |

Fresh times are medians of three launches. Warm times cover 200 requests
to one process, including pipe I/O. The year of synthetic metadata
occupied 1.71 GB. The number of ranges returned affects the cost.
With [10,000 disjoint ranges](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/preview-costs.md#timeline-cost)
an earlier test took 7.05 ms at the median. An interrupted
[index migration](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/archive-timing.md#upgrade-safety) preserved
all 120,000 rows and 12,000 ranges across both clock modes.

[Coverage and verification](../docs/archive.md#repeated-queries) have
different costs. For a two-second 1080p H.264 fragment, a warm coverage
request checked stored bytes in 89 µs. A full scrub also decoded the video
and took 191 ms. These are [20-request medians](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/analysis-costs.md#index-lookup-and-full-playback-are-different-operations)
with system FFmpeg 7.1.5 and a warm page cache.

### Viewer

[Chromium tests](methodology.md#viewer) used a 393×852 touch viewport
and a 10,000-entry catalog made from two synthetic clips. Paging reduced
initial DOM elements from 100,121 to 233 and median loopback startup
from 3.71 s to 235 ms. A separate test added 80 ms per response and
limited writes to 1 MB/s. Medians cover five alternating trials.

| Slow link | Paged catalog | Compact catalog and nearby posters |
| --- | ---: | ---: |
| Ready | 751 ms | 408 ms |
| Play to first frame | 167 ms | 146 ms |
| Seek | 238 ms | 236 ms |
| Response bytes through first pause | 613,392 | 191,743 |

The browser made no video requests until playback. Irregular clip lengths
reduce catalog compression. These [browser tests](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/phone.md)
exclude real phones, wireless contention, TLS and export time.

[All benchmarks](README.md) · [Archive guide](../docs/archive.md) · [Upstream designs](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/architecture.md#upstream-designs-and-licensing)
