# Decoder reuse, SIMD and HEVC integrity

These are historical results for [65e715c](https://github.com/coolblu/argus/commit/65e715ca2bad30170cbae096f3e2fbe8d2bdcb38).
[Native decoding](native-decoding.md) supersedes the single-packet design,
stream discovery and compact slice checks described below.

The previous [packet reader](packet-reader.md) already reused stream
information. This round compares against [3f3737e](https://github.com/coolblu/argus/commit/3f3737ea53bcac55a37ca22e6d3a2bbd2c412ee5).
All inputs were generated in a Debian 13 VM with an AMD EPYC 9V74,
a four-CPU quota and Rust 1.101.0. No cameras, NVIDIA hardware or
object detection models were involved.

## Which buffers can survive a picture?

The [sample reader](../crates/argus-recorder/src/archive/decoder/timing.rs)
owns one padded packet for the lifetime of one independently decodable
group. The decoder runs synchronously and is drained before reuse. The
Rust binding discards [the growth status](https://github.com/FFmpeg/FFmpeg/blob/n9.1/libavcodec/packet.c).
Requesting positive growth and checking the resulting length makes
allocation failure observable before writing the next sample.
The extra byte stays outside the payload. Shrinking restores the exact
length and zero padding. The group releases its largest buffer at the end.

An address trace covered 420 packets in 18 two-second groups. The first
version moved the buffer just after every opening keyframe. One spare
byte let all 402 subsequent packets reuse the same address. Earlier
code requested a fresh packet 420 times. These counts describe packet
storage alone. FFmpeg still allocates decoded frames and metadata.
Removing the shrink in a disposable build caused the
[warm worker test](test_ingest.py) to reject a clean first second.

Reusing the codec context across groups was unsafe for coverage. A trial
with `avcodec_flush_buffers` passed 98 simple cases, then lost the last
second of the existing 10 → 15 → 10 fps recovery test. The 15 fps group
carried its own sequence header. The next group depended on the original
10 fps header. Keep each codec context independent.

Do not turn on frame threads with the single reusable packet. An isolated
three-thread trial with fresh packets reduced median repeat verification
of 1080p H.264 from 100.1 to 52.9 ms. Worker peak RSS rose from 29.2
to 45.2 MiB. The combination of frame threads and a reusable packet
failed two six-feed runs. The second logged invalid NAL lengths and
unresolved coverage on intact inputs. A separate three-thread run
with fresh packets matched 840/840 frames. Treat asynchronous input as
owned by the decoder while in flight. A successful call to grow the
packet cannot prove exclusive ownership. For example,
[equal-size reallocations](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/libavutil/buffer.c)
can succeed before the writable check.

## Motion sampling

[Motion selection](../crates/argus-recorder/src/samples.rs) keeps the
same sample positions and half-up rounding. A full cell has 64 samples.
The sum plus 32 fits in 16 bits. Constant division lets LLVM round
several cells together. Equal consecutive grids need no second scan for
changes. That shortcut affects picture selection only. All pictures
still reach the decoder and the existing picture-hint checks.

A trial that split common widths into a dedicated routine slowed 640×352
from 20 to 122 µs per grid. Keeping the original strides and specializing
only the arithmetic removed that regression. The final x86-64 release
probe contained packed shifts and byte packing instructions. No new CPU
feature requirement, assembly or unsafe Rust was added.

Pin the old and new routines to one logical CPU. Alternate order for
12 trials of 400 frames, grouped in twenties. Compare every cell of
two seeded luma images at each size. Test the same picture throughout
and a bright rectangle entering on frame ten. Check the selected
positions and counts. Times are median µs/frame, baseline → updated.
This isolates sampling from decoding and storage.

| Size | Grid alone | Static selection | Entry selection |
| --- | ---: | ---: | ---: |
| 640×360 | 23.7 → 17.3 | 28.9 → 17.1 | 29.6 → 19.7 |
| 1280×720 | 56.3 → 49.6 | 66.8 → 49.8 | 56.2 → 44.7 |
| 1920×1080 | 58.1 → 51.9 | 72.2 → 59.5 | 67.9 → 56.8 |
| 642×362 | 109.6 → 101.8 | 123.9 → 105.3 | 115.8 → 104.1 |
| 640×352 | 24.1 → 23.5 | 31.9 → 23.2 | 29.2 → 23.7 |
| 1920×324 | 47.7 → 50.4 | 47.2 → 37.1 | 42.1 → 37.2 |

## Decoder comparisons

Each [source](media.py) lasts 12 seconds. Feed the same already demuxed
Annex B packets into each library, one access unit per packet. Time decoder
creation, decoding, timestamp and dimension checks, draining and teardown.
In a separate correctness pass compare SHA-256 of every visible I420 byte
in order against the system CLI and check each output timestamp against
the source. All 120, 120 and 180 pictures respectively matched for all
four variants. Six timed trials reversed order on alternate passes on two
logical CPUs. Values are median elapsed / process CPU milliseconds.

| Decoder | 360p H.264, 10 fps | 1080p H.264, 10 fps | 720p HEVC, 15 fps |
| --- | ---: | ---: | ---: |
| FFmpeg 7.1.5, one thread | 120 / 120 | 656 / 647 | 719 / 719 |
| Same, runtime CPU features disabled | 145 / 145 | 931 / 929 | 1,234 / 1,232 |
| Same, two frame threads | 95 / 134 | 378 / 711 | 559 / 874 |
| OpenH264 2.6.0 or libde265 1.0.15 | 217 / 217 | 1,519 / 1,514 | 1,808 / 1,804 |

FFmpeg already dispatches optimized CPU routines. Disabling runtime
features does not disable all compiler-generated SIMD. [OpenH264](https://github.com/cisco/openh264)
(BSD-2-Clause) and [libde265](https://github.com/strukturag/libde265)
(LGPL) ran with their Debian libraries and no additional worker threads.
Neither earned a production dependency. Clean pixel agreement alone
does not test damaged-input behavior or camera compatibility.

To separate library and Rust changes, link the **previous** Rust worker
against unmodified compact FFmpeg 7.1.5 and 9.1. Alternate six sessions
of six two-second groups per profile. Excluding the first group of each
session, 720p HEVC median verification fell from 101.1 to 82.5 ms.
The corresponding 1080p H.264 change was 108.4 to 105.1 ms. This
explains why a combined speedup cannot be credited to packet reuse.

## A truncated HEVC picture can still decode

Cut the eighth access unit, a predicted picture, in half. Both H.264 decoders
rejected it. On HEVC, libde265 raised a warning. FFmpeg 7.1.5 returned
all 180 pictures with the expected timestamps and different pixels,
even with the extra bitstream, buffer, careful, compliant and aggressive
error checks enabled.

The [compact build](compact.md) now pins FFmpeg 9.1. In the unmodified
[HEVC coding tree](https://github.com/FFmpeg/FFmpeg/blob/n9.1/libavcodec/hevc/hevcdec.c),
reaching the picture dimensions can end decoding even when the final
coding tree block says the slice continues. The [original patch](https://github.com/coolblu/argus/blob/65e715ca2bad30170cbae096f3e2fbe8d2bdcb38/scripts/hevc-end.patch)
requires the end flag at that location under `AV_EF_EXPLODE`. See
[ITU-T H.265](https://www.itu.int/rec/T-REC-H.265), slice segment data
syntax and the semantics of `end_of_slice_segment_flag`.

Fourteen synthetic configurations included 320×180 through 1920×1080,
cropped dimensions, several block sizes, wavefronts, multiple slices,
lossless coding and a decoded-picture hash. Remove half of one packet
or its final 184 bytes before remuxing. All builds accepted all 14
intact groups and their 14 clean replays. Stock 7.1.5 and 9.1 each
accepted 22 of the 28 damaged groups. The patched build rejected all 28.
The [archive regression](compact_integrity.py) separately demonstrates
false coverage with stock 9.1, an unknown interval with the patch and
all 30 original pictures after replay.

Moving the damage exposed the limit. In a two-second 640×360 group
remove 184 bytes from each predicted picture in turn, once from its
end and once from its middle. Remux each case independently. Repeat
with x265 `hash=1`, keeping the suffix SEI carrying the decoded picture
hash intact. All clean controls and final replays passed.

| Damaged groups rejected | 7.1.5 system | 9.1 unmodified | 9.1 patched |
| --- | ---: | ---: | ---: |
| End of picture | 0/29 | 0/29 | 29/29 |
| Middle of picture | 5/29 | 5/29 | 26/29 |
| Both positions, encoder hash present | 58/58 | 58/58 | 58/58 |

Three middle cuts still looked valid to the patched decoder. An
encoder hash provides independent information about the intended pixels.
It must originate before the loss. A checksum computed by Argus on arrival
cannot provide that guarantee. Check whether the encoder
includes these hashes before relying on them. System libraries remain
unchanged. Monitor transport gaps and preserve independent recordings.

## Recording checks

Across the previous and updated system and compact builds, 98 cases
per executable checked decoder replies, timestamps, damaged samples,
clock changes and clean replays. The regression for motion sampling
failed when a disposable build rounded exact halves down. The HEVC
archive test failed on unmodified 9.1 by publishing the damaged group.

The updated compact build kept the first 20 pictures and reported
2–8 seconds unknown under a 250,000-byte file limit. Blocking one
camera's index exposed no uncommitted video. The other camera recorded
120 frames, and all 120 on the blocked camera were recoverable. The
recorder reaped a stopped muxer and replay restored eight seconds.
An initial run hit socket timeouts while free space crossed the
512 MiB recorder reserve. Reruns used more free disk space with
unchanged timeouts and limits.

## Six concurrent streams

Pace two copies of each 12-second stream over local sockets at their
original frame rates, staggered across a two-second group. Store three
groups per file. Instrument the [service](watch.py) in temporary release
builds. Measure from completed media sync to durable index commit.
This excludes the two seconds needed to collect a group. Include first
groups and take the nearest rank for p95 across 72 groups per build.
CPU includes child processes. Sample peak proportional set size (PSS)
every 500 ms. Average CPU seconds and sampled peaks across the two runs
per build. The second pass runs the four builds in reverse order.

With no concurrent test jobs, all 6,720 recorded pictures matched the
source timestamps, durations, sizes and decoded checksums. Playback
covered both indexed groups and complete files. Each run delivered
the same 72 selected pictures in 36 batches, with the corresponding
index entries already visible. No verification queue filled.

| Build | Median ms | p95 ms | Max ms | CPU s | Peak PSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Previous system | 114.90 | 172.74 | 210.59 | 4.78 | 156.30 |
| Updated system | 114.63 | 172.92 | 243.35 | 4.98 | 167.00 |
| Previous compact | 112.83 | 150.51 | 219.83 | 4.07 | 62.15 |
| Updated compact | 100.94 | 173.95 | 290.13 | 4.00 | 54.75 |

The updated system build used 6.8% more sampled peak memory. Reusing
compressed packet buffers does not guarantee a lower resident footprint.
The compact build saved 65% versus the previous system build, but just
12% versus the previous compact build. Its median improved 10.5% over
previous compact while p95 increased 15.6%. Its two run maxima were
290.1 and 145.1 ms. The slower observation was the first 1080p H.264
group. Packet processing including decoding took 216.5 ms, input and
header discovery 56.5 ms, picture observation 14.7 ms, and index commit
1.0 ms. Queue wait was 83 µs. These short runs cannot establish an
upper bound or attribute the timing spread to one code change.

During a separate run with concurrent tests, the previous system,
updated system and updated compact builds recorded p95 times of 193.4,
168.8 and 136.2 ms. Their peak PSS values averaged 155.4, 166.3 and
54.6 MiB. The background load changed during that run.

## Isolated worker

Pin one uninstrumented release worker to one logical CPU. Alternate the
build order for six trials, feeding each worker the same six distinct
two-second groups in sequence. Compare each complete reply across builds
and check the time bounds against the source clock. Exclude the initial
request from the repeat times. The median / p95 below cover 30 repeat
inspections per profile and build, in milliseconds. These requests omit
live selection, media sync and database publication.

| Profile | Previous system | Updated system | Previous compact | Updated compact |
| --- | ---: | ---: | ---: | ---: |
| H.264 360p | 19.85 / 31.54 | 19.72 / 35.39 | 19.33 / 22.44 | 18.68 / 20.85 |
| H.264 1080p | 107.19 / 128.02 | 106.20 / 123.28 | 107.22 / 225.62 | 105.80 / 142.99 |
| HEVC 720p | 110.47 / 131.38 | 109.57 / 164.94 | 103.48 / 156.72 | 84.85 / 91.65 |

Keep the encoded rates but change the image just once per second.
Four trials yield 20 repeats per profile and build. All 720 replies
across the moving and quiet runs matched, including the picture hints.

| Quiet profile | Previous system | Updated system | Previous compact | Updated compact |
| --- | ---: | ---: | ---: | ---: |
| H.264 360p | 8.73 / 14.91 | 8.94 / 31.35 | 8.76 / 15.75 | 7.36 / 10.15 |
| H.264 1080p | 55.45 / 68.08 | 54.83 / 72.31 | 52.48 / 64.93 | 50.71 / 57.59 |
| HEVC 720p | 55.03 / 73.54 | 56.77 / 81.90 | 51.98 / 67.96 | 44.65 / 60.23 |

Keep the compact build opt-in. The most promising remaining target is
1080p packet decoding and first-group discovery. A replacement should
pass the cadence-change, damaged-input and simultaneous recording
tests before its speed matters. The VM comparison measures CPU decoding only.

[All benchmarks](README.md) · [Rust decoder experiments](native-decoding.md)
