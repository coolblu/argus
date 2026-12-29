# Archive decoding and integrity

The archive reader now identifies the video stream in Rust and feeds
libavcodec directly. The compact build also checks both ends of the
failure observed in the [previous comparison](decoder-costs.md). A slice
can run out of data at the picture edge or falsely signal completion
with unread data still in the middle.

## What counts as verified

The [reader](../crates/argus-recorder/src/archive/decoder/video.rs)
handles the recorder's single-track fragmented MP4 profile. It checks
the track identity, 90 kHz video clock, one sample description and one
codec configuration. It reads the NAL length width from `avcC` or `hvcC`,
walks the length-prefixed units in each sample, checks forbidden bits
and HEVC temporal IDs and requires picture data. These checks use the
same bytes passed to the decoder. They do not prove that the compressed
payload is intact.

The previous first-fragment discovery could decode the opener before
the real verification pass. Reading the configuration directly removes
that probe and its cache. A fresh context per fragment preserves the
10 → 15 → 10 fps recovery case, where an in-band sequence header must
expire at the group boundary. The
[timing checks](../crates/argus-recorder/src/archive/decoder/timing.rs)
still enforce contiguous samples, the encoded rate, the entire payload
extent and the exact decoded interval. Failure leaves coverage unknown.
A new frame thread can hold the previous packet past a successful drain,
so every packet owns its storage. No picture is omitted to improve timing.

The [ingest regressions](test_ingest.py) cover an extra declared sample
description and a damaged delimiter beside an otherwise playable slice.
The previous reader granted coverage in both cases. The new one rejects
the group and accepts the intact replay. The [slice fault fixture](../crates/argus-recorder/tests/watch/mod.rs)
now preserves the transport delimiter and the following length, so it
still reaches libavcodec and tests the retry after an ambiguous error.

## Loss before storage

The [compact regression](compact_integrity.py) removes one 184-byte
payload before muxing. The new sample lengths and storage checksum
therefore describe the damaged input correctly. It requires unknown
coverage, intact replay and matching decoded pictures. Run it on the
[compact build](compact.md) with the pinned 9.1 source. The default
Debian libraries do not include the [slice checks](../scripts/slice-end.patch).

The broader VM sweep used 640×360 testsrc2, 15 fps, a two-second closed
group, one keyframe, 29 predicted pictures, no B-frames, 1800 kbit/s
and the veryfast preset. For each predicted picture in turn remove 184
bytes from its middle or tail. Keep the suffix SEI intact when present.
Each cell counts damaged groups rejected out of 58. The prior compact
column isolates the old slice patch with the new reader. Every clean opener
and restored group was accepted with matching picture hints.

| Input | System 7.1.5 | Prior compact 9.1 | Updated compact 9.1 |
| --- | ---: | ---: | ---: |
| H.264 CABAC | 54 | 54 | 58 |
| HEVC | 5 | 55 | 58 |
| HEVC with encoder picture hashes | 58 | 58 | 58 |

The four H.264 middle cuts at predicted pictures 9, 11, 14 and 23
and three HEVC middle cuts at 1, 3 and 20 had escaped the earlier
compact checks. In strict mode the patch requires termination at the
picture edge and rejects nonzero bytes beyond CABAC lookahead after a
terminator. It allows zero padding. It does not detect all substitutions,
damage within lookahead, or an upstream device omitting an entire event.
Keep transport sequencing, timestamps and encoder hashes when available.

A second HEVC sweep varied dimensions, CTU sizes, encoder hashes, loop
filters, lossless coding, repeated headers, wavefront processing and
multiple slices. Across 14 configurations the compact build rejected
all 28 half-picture and tail losses, with all 14 clean and 14 replay
groups accepted. The system build rejected 6 of 28. Across four
recorder builds, 98 cases each agreed on spans and picture hints for
clean and repaired groups, malformed samples and six cadences. The
two no-VUI cases per build remained unknown because an independent
encoded clock could not be established.

## Independent Rust experiments

The VM harness kept codec dependencies out of the recorder workspace.
It compared [rust_h264 0.6.1](https://crates.io/crates/rust_h264/0.6.1)
(MIT or Apache-2.0), [rusty_h264-decoder 1.0.0](https://crates.io/crates/rusty_h264-decoder/1.0.0)
(BSD-2-Clause) and [rusty_h265 1.0.0](https://crates.io/crates/rusty_h265/1.0.0)
(Apache-2.0). These licenses describe the crates. Review transitive
dependencies and codec distribution rights before adopting a backend.

- **H.264.** The faster Rust decoder returned a complete frame count
  after losing half of the eighth access unit at both resolutions.
  Its CABAC reader zero-fills lookahead and the macroblock loop could
  exit at the frame boundary without a terminator. A local experimental
  change requires the terminator and checks consumption against the
  slice. On the 58 CABAC cuts, stock rusty_h264 rejected or returned
  incomplete output for 20, rust_h264 for 32, and the modified decoder
  for 58. In a separate baseline CAVLC sweep the three results were
  58, 56 and 58 respectively.
- **HEVC.** Stock rusty_h265 missed the same three middle cuts as the
  earlier compact decoder. It had reached an early terminator with
  unread nonzero bytes. The Rust experiment checked the consumed byte
  position, trailing data and reconstructed block coverage. It caught
  58 of 58 with and without picture hashes. The residual data check
  led directly to the compact fix.
- **Negative controls.** For both modified crates and their stock
  counterparts, the visible Y, U and V bytes of all 30 pictures per
  configuration matched FFmpeg on nine H.264 and 14 HEVC clean inputs,
  including non-block-aligned dimensions and multiple slices. A returned
  decoder error or incomplete output fails the synthetic harness. These
  experiments do not exercise an alternative recorder's recovery lifecycle.

### A narrow custom decoder

An Argus Rust experiment implements reconstruction of an entire CAVLC
P_Skip picture. It borrows the preceding decoded image only after proving
a complete skip run and valid trailing bits, one progressive slice, one
short-term reference, contiguous frame numbers, no list modifications
and no weighting. Under these restrictions the predicted motion vector
is zero throughout and there are no residuals or filtering changes.
It uses rust_h264 for syntax and rusty_h264 for intra pictures.

A 640×360 Baseline fixture at 10 fps changed brightness at each of six
IDRs. Median time for all 120 pictures across ten runs was 2.63 ms
for the experiment, 6.78 ms for stock rusty_h264 and 11.96 ms for
FFmpeg. All pixel digests matched. Cutting a predicted unit or changing
brightness inside the group caused explicit rejection. Even repeating
a detailed test chart produced a coded correction in the first predicted
picture. Treat this as a special case for a future full decoder. Visual
similarity alone cannot authorize reference reuse.

## SIMD and motion

[Motion selection](../crates/argus-recorder/src/samples.rs) first takes
the maximum absolute difference across each 80-cell row. LLVM emitted
packed byte operations on this VM. A quiet row contributes no changes
but still separates the rows on either side. A disposable build ignoring
the last column failed the new right-edge adjacency test.

On an 80×45 grid, compare the old and new routines in rotating order,
12 trials of 1,200 iterations each. Check counts, adjacency and bounds
against the old routine before timing. Median comparison time went from
2,660 to 288 ns with only sensor noise, 6,101 to 4,122 ns with roughly
one third changing, and 10,886 to 6,544 ns with every cell randomized.
The exact-grid equality shortcut already existed and precedes this work.

The picture hint already used hardware-dispatched crc32fast. A separate
1080p I420 microbenchmark with 64 bytes of row padding measured 136 µs
per picture versus 712 µs for the crate's software baseline, with equal
CRCs. That differential was already available in the previous build.
Checksums are computed over visible pixels only and never grant coverage.

## Recorder comparison

The baseline is [65e715c](https://github.com/coolblu/argus/commit/65e715ca2bad30170cbae096f3e2fbe8d2bdcb38).
These are release builds in a Debian 13 VM, AMD EPYC 9V74, four CPU
quota, Rust 1.101.0. No physical cameras, GPU, storage hardware or
detection models were involved. All sustained-load conclusions are
limited by the short synthetic runs.

Use the three [generated streams](media.py) for 12 seconds each. Each
has six independently decodable groups, no B-frames and 90 kHz timestamps.

| Input | Frame size | Frames/s | Target rate | Pictures |
| --- | ---: | ---: | ---: | ---: |
| H.264 | 640×360 | 10 | 800 kbit/s | 120 |
| H.264 | 1920×1080 | 10 | 4 Mbit/s | 120 |
| HEVC | 1280×720 | 15 | 1.8 Mbit/s | 180 |

### Why two threads

An isolated first pass with independently allocated packets at one,
two, three and four threads gave median repeat 1080p verification times
of 128.3, 73.9, 58.8 and 69.3 ms respectively. Three threads looked
attractive for one feed. With six paced feeds and the same packet
ownership, the two-thread maxima were 127 and 123 ms, versus 150 and
140 ms with three. Two threads used 187 MiB across workers versus 195
and 205 MiB with three. The single-thread reader used about 160 MiB
and reached 239 and 296 ms. All six runs matched the 840 original
pictures and the same 72 live selections. Choose two for the latency
tradeoff at this load. Capacity at 30–40 cameras remains unmeasured.

### Live verification

Run six `serve` processes, two per input, with starts staggered by one
third of a second. Attach a live subscriber to each camera. Rotate
after three fragments. Compare system before and after, compact before
and after, then reverse that order. Use identical timers for each stage in
disposable builds. The interval starts **after media sync** and ends
at the durable index commit. It excludes camera transport, waiting
for the group to close and the preceding sync. Percentiles pool 72
groups per build. CPU is mean total worker CPU seconds per 12-second
run. Memory is the mean of sampled peak proportional set sizes across
the six process groups and can miss short peaks.

| Build | Median ms | p95 ms | Max ms | CPU s | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| System before | 120.08 | 180.25 | 197.48 | 5.29 | 167.0 |
| System after | 88.13 | 137.19 | 467.70 | 6.19 | 187.9 |
| Compact before | 110.66 | 209.37 | 348.10 | 4.60 | 61.3 |
| Compact after | 74.24 | 108.14 | 129.21 | 4.65 | 83.4 |

All eight runs matched the original 840 pictures across 36 fragments
in 12 files. All 36 live batches per run contained the same 72 selections
with matching timestamps and pixel checksums. No verification queue filled.
A file-size limit preserved the first 20 complete pictures and reported
2–8 s unknown. A slow index kept uncommitted work invisible and recovered
120 pictures. A stalled muxer was reaped and replay restored all 8 seconds.

The compact p95 fell 48.3% overall, 58.8% for 1080p H.264 and 57.9%
for 720p HEVC. The peak memory increase was 22.2 MiB on the same six
feeds. The system build also used more CPU and its maximum regressed.
In that 467.70 ms request, 355.12 ms was in the index transaction and
104.96 ms in decode. The earlier compact maximum included a 202.86 ms
index transaction. The timers cannot separate scheduling, SQLite and
storage waits inside that transaction. The system decode maximum itself
fell from 196.23 to 166.26 ms, and compact from 290.31 to 122.64 ms.
Keep synchronous FULL writes and the existing commit boundary. Moving
the timer before commit would hide the problem.

Median first-group setup through decoder lookup was 8,058 → 564 µs
on system and 2,789 → 53 µs on compact, from 12 first groups each.
Subsequent setup was 35 → 56 µs and 35 → 34 µs respectively. That
small system repeat cost buys fresh header validation. Reconstructing
pictures still dominates normal requests.

### Repeated verification without the timers

For each build and source, launch a new `decode-worker90k` four times.
Inspect the six groups through its private socket, alternating build order.
Compare the full 22-byte responses across the four releases and a system
copy with the CRC specialization disabled. All intervals and hints matched.
Medians below compare before → after within each build. First and repeat
are wall ms for one group. CPU is ms for a complete six-group worker.
RSS is the worker high-water mark in MiB.

| Build and input | First | Repeat | CPU | RSS |
| --- | ---: | ---: | ---: | ---: |
| System 360p H.264 | 57.0 → 60.1 | 22.1 → 18.3 | 174 → 213 | 21.4 → 22.9 |
| System 1080p H.264 | 170.9 → 113.2 | 105.4 → 70.6 | 785 → 819 | 29.1 → 38.0 |
| System 720p HEVC | 159.7 → 115.0 | 109.5 → 80.4 | 719 → 761 | 28.7 → 29.2 |
| Compact 360p H.264 | 34.7 → 14.3 | 23.1 → 15.4 | 160 → 190 | 6.2 → 7.6 |
| Compact 1080p H.264 | 142.5 → 84.1 | 104.4 → 67.1 | 682 → 796 | 14.1 → 20.6 |
| Compact 720p HEVC | 94.3 → 74.2 | 88.7 → 67.1 | 555 → 644 | 14.0 → 14.5 |

The system 360p cold median regressed by 3.1 ms. All repeat medians
improved, with higher CPU per worker. For the new system build, forcing
software CRC increased 1080p worker CPU from 819 to 1,055 ms. End-to-end
results are much smaller than the CRC microbenchmark suggests.

### Which parallel strategy works for Rust?

These are **component** trials on one 12-second input at a time. Stage
the same Annex B access units in memory, verify no B-frames and compare
the SHA-256 of the ordered, visible I420 bytes with the FFmpeg CLI in
a separate pass. Check dimensions and picture count and compare PTS
when the API returns them. Alternate six timed runs per implementation
on the same logical CPUs. Time codec creation through the last picture,
without hashing, file I/O, a GUI, disk commits or conversion of HEVC
planes to an export format. Compare against Debian libavcodec 7.1.5
with strict error reporting. For the parallel experiment use two CPUs.
Times are medians in milliseconds for the whole stream.

| Input | FFmpeg frame threads | Modified Rust frame threads | Rust independent groups |
| --- | ---: | ---: | ---: |
| 360p H.264 | 90.6 | 125.7 | 58.5 |
| 1080p H.264 | 382.9 | 1,022.5 | 367.3 |
| 720p HEVC | 549.9 | untested | 429.0 |

The H.264 library's [frame scheduler](https://docs.rs/crate/rusty_h264-decoder/1.0.0/source/src/frame_mt.rs)
waits for complete reference pictures by default. With these predictive
chains that limits useful overlap. Its whole-stream API also assembles
packets and holds output for reordering. The trial included joining
the input into one buffer for that API. Enabling experimental row
progress produced different pixels at both H.264 resolutions. Publishing
the rows incrementally still differed at 1080p. The mismatches exclude
both modes from the timing comparison. The exact cause remains open.

The custom scheduler instead hands alternate closed groups to two
Rust workers. Each starts a fresh decoder, uses no reference from the
other worker and checks every picture. For the hash pass, bounded
channels return pixels to the consumer in group order. The timing pass
keeps the pixels local and reports completed groups. It tests the
potential for batch recovery when more than one independent group
is already available. FFmpeg used two threads within a single stream.
The difference measures scheduling and decoder choice together.
It cannot predict the latency of a lone live group. A recorder trial
must retain per-group clock validation, ordered commits and recovery
after a worker dies. Do not hold live footage waiting for another group.

### Matching the work split

Repeat with a third implementation that also hands alternate groups
to two workers, each opening a fresh single-threaded FFmpeg decoder
per group. Rotate through all six orders on the same two logical CPUs.
Only the separate digest pass collects pixels. The three ordered pixel
digests matched the CLI for every input. Medians in ms for 12 seconds
of video follow.

| Input | FFmpeg frame threads | FFmpeg independent groups | Rust independent groups |
| --- | ---: | ---: | ---: |
| 360p H.264 | 84.1 | 66.4 | 58.6 |
| 1080p H.264 | 426.1 | 362.5 | 368.7 |
| 720p HEVC | 531.6 | 476.7 | 487.0 |

Rust finished ahead in all six paired 360p trials. At 1080p and 720p
the independent-group medians were within 2.2% of each other and trial
ranges overlapped. Much of the apparent advantage over FFmpeg came from
scheduling. Both system FFmpeg modes returned full counts after cutting
the eighth HEVC picture in half. The modified Rust decoder rejected that
cut. This comparison used stock Debian libraries. The patched compact
build has separate loss results above.

### One CPU and the cost of checking errors

Use one pinned logical CPU and feed one complete access unit at a time.
The prior frame-thread timings used two logical CPUs. Each value is the
median wall time in ms over six alternating runs of the same 12-second
input. The parallel Rust comparison above uses the modified decoders.

| Input | FFmpeg 7.1.5 | Stock rusty_h264 or rusty_h265 | Modified Rust |
| --- | ---: | ---: | ---: |
| 360p H.264 | 129.9 | 107.6 | 112.2 |
| 1080p H.264 | 740.6 | 608.5 | 695.4 |
| 720p HEVC | 719.0 | 710.1 | 781.2 |

An earlier six-run screen of rust_h264 on the H.264 inputs measured
316.8 and 2,314.4 ms versus matched FFmpeg times of 149.6 and 792.7 ms.
It rejected both half-frame cuts. Its syntax reader supported the
P_Skip experiment even though full reconstruction took longer here.

The modified H.264 implementation retained its advantage in this run
despite stricter checks. The HEVC run was 8.6% slower than FFmpeg. Timings overlap
across trials, and rebuilding changes code layout as well as checks.
The Rust results warrant a recorder-level comparison before adopting
a codec dependency. In particular, a full decision requires native
handling of the MP4 configuration, midstream rate changes, corrupted
inputs that return partial output, memory under multiple cameras and
the same exact decoded-span and live-selection checks.

### Targeting x86-64-v3

Rebuild the standalone Rust trials with `-C target-cpu=x86-64-v3` and
repeat the six alternating single-CPU trials with both Rust builds and
FFmpeg. The VM supports these instructions. Cache sizes, cooling and
scheduling vary across processors that support this target.

| Input | FFmpeg ms | Modified Rust ms | Same Rust with v3 ms |
| --- | ---: | ---: | ---: |
| 360p H.264 | 116.8 | 108.6 | 107.6 |
| 1080p H.264 | 624.3 | 827.8 | 611.2 |
| 720p HEVC | 699.1 | 746.6 | 844.7 |

The generic 1080p ranking reversed between rounds. In the second round
v3 reduced H.264 wall time at that resolution by 26%, but increased
HEVC time by 13%. The small margin over FFmpeg on 1080p does not
establish a stable lead. Both modified builds matched all 23 clean
configurations. Each rejected or withheld full output for the same 232
cuts across H.264 CABAC, H.264 CAVLC and HEVC with and without hashes.
Keep the portable build. Measure H.264 and HEVC separately before
targeting specific CPUs.

### Allocator control

With the updated compact worker, four sessions per input, compare
default glibc 2.41 against one arena and against one arena with mmap
and trim thresholds of 128 KiB. All responses matched. On 1080p the
default, single-arena and threshold runs peaked at 21,148, 21,040 and
21,224 KiB RSS respectively. The largest reduction on any input was
292 KiB. Allocator settings did not recover the memory spent on frame
parallelism. No allocator environment variables are required.

[All benchmarks](README.md) · [Picture reconstruction](reconstruction.md)
