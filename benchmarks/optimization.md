# Segment duration, recording cost and loss on interruption

Longer segments reduced file creation and CPU use but left more video
at risk during an abrupt stop. The revised verifier passed decoded frames
by reference to the timing reporter. The [baseline](continuous.md) serialized
the raw pixels and calculated a checksum Argus discarded.
Neither path compares against a known-good image at runtime. The benchmark
does that separately using the synthetic source and raw decoded frames.

## Method

Linux VM, AMD EPYC 9V74, four-CPU quota, 16 GiB memory, overlay filesystem,
Rust 1.101.0 release, FFmpeg 7.1.5. All streams were local synthetic MPEG-TS
over Unix sockets. The [methods guide](methodology.md#controls-and-interpretation)
explains the profiles, pacing, timing and checksum comparison. Repeat from the repository root.

```sh
cargo build --release --locked
for seconds in 2 4 8; do
  python3 -B benchmarks/watch.py --counts 22 4 4 --seconds 40 --segment-seconds "$seconds"
done
python3 -B benchmarks/verify.py
```

Each trial used 30 synchronized sources. There were 22 H.264 640×360
streams at 10 fps, four H.264 1920×1080 streams at 10 fps and four HEVC
1280×720 streams at 15 fps. The originals repeat a four-second image
sequence with advancing timestamps. Each trial required 12,800 matching
frames and exact indexed ranges. CPU covers worker processes through
shutdown. Peak times start at the supervisor's observation of a closed
file, excluding the wait for the keyframe and segment closure.

| Cut target | Files | CPU seconds | Wall incl. drain | Peak PSS | Max queue wait | Max through publication |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Baseline, 2 s | 600 | 138.34 | 42.32 s | 943 MiB | different clock | unavailable |
| 2 s | 600 | 146.76 | 42.65 s | 904 MiB | 3.583 s | 5.479 s |
| 4 s | 300 | 98.92 | 43.51 s | 901 MiB | 0.034 s | 3.452 s |
| 8 s | 150 | 85.51 | 45.24 s | 959 MiB | 0.024 s | 5.209 s |

All matched the source. No trial filled the eight-job queue. The initial
decoder-only trial took 123.41 CPU seconds. That improvement over the baseline
did not repeat in the final two-second run. VM scheduling and process
startup costs vary. Treat these as single observations. Four seconds used
28% less CPU than the baseline and halved file creation. Eight seconds
saved more CPU, but an abrupt stop could put a longer unclosed recording
at risk. Neither setting reduces the encoded bitrate. A longer GOP can
extend any cut past its target. These are video-time targets, not a bound
on verification latency or a guarantee of recovery.

### Staggered 22-source check

Run `python3 -B benchmarks/watch.py --counts 16 4 2 --seconds 60 --stagger`.
The default two-second cuts produced 660 clips with all 13,800 pictures
matching. Peak queue wait was 596 ms and peak time through publication
was 2.505 s. No queue filled. The run took 63.47 s with drain, 170.21
worker CPU seconds and 519 MiB peak sampled PSS. This smaller workload
also had staggered starts, so it does not isolate the impact of staggering.

### Isolating verification

On one four-second MP4 per profile, alternate the old and new release CLI
eight times after warming both. Query through 4.5 s and require one clip
and exactly 500 ms unknown. Median child CPU time including launch was
124 → 115 ms for 360p H.264, 365 → 374 ms for 1080p H.264 and
479 → 458 ms for 720p HEVC. Removing unused pixel work gave mixed results.
The strongest observed savings came from fewer decoder launches per camera.
For nine 1080p files, a full scrub took 2.256 s and 20 indexed lookups
averaged 2.75 ms each. Indexed lookup checks metadata only.

### Failure tests

- An idle timeout used to kill the muxer with the final two seconds still
  open. Closing the input and draining it preserved the final 20 pictures.
- Twenty extra bytes of a transport packet after a valid eight-second
  burst once cost the entire burst. Forwarding complete packets and logging
  the residual bytes kept all 80 pictures. The one-shot recorder continues
  to reject an incomplete connection.
- A blocked SQLite writer filled a one-slot queue. The index returned
  unknown until writes resumed. All 120 pictures survived. Removing 31 bytes
  from the final packet in a separate run kept the first 100 pictures and
  left the last two seconds unknown. Wrongly claiming that tail would be a
  more serious failure than reporting the gap.
- A damaged H.264 picture retained all 20 MP4 packet timestamps and sizes.
  Recovery rejected it. Replacing decode with stream copy in a disposable
  build caused this test to fail.
- At 3,596 seconds a six-second cut crossed the hour boundary. It and
  the short final clip decoded to the same 80 pictures as the input. The
  scrubber reported the correct gap after damaging the second file. Filing
  by end hour instead of start hour broke the test in a disposable build.

New recordings are grouped by the source hour containing the first frame.
At regular two-second cuts this gives 1,800 files per full hour instead
of adding 43,200 daily to one directory. It does not solve inode exhaustion
or retention. Physical disk latency, power loss, production cameras, GPU
decode, noncooperative senders and long-term queue stability remain open.

## Direct library experiment

An isolated Rust executable using ffmpeg-next 7.1 and Debian FFmpeg 7.1.5
read one synthetic MP4 at a time and decoded every packet, including
flushing the decoder. It required one video track at 90 kHz, independent
first pictures and contiguous timing. It was run as a fresh process for
each input. Eight alternating warmed trials per four-second file produced
the following median CPU times.

| Profile | Current CLI scrub | Library probe |
| --- | ---: | ---: |
| 360p H.264 | 127 ms | 88 ms |
| 1080p H.264 | 385 ms | 310 ms |
| 720p HEVC | 391 ms | 345 ms |

The CLI also scanned a single-file directory, checked the file name and
computed gaps. Both accepted a nonzero offset and rejected a damaged
picture, a truncated container and a missing picture in four H.264 fixtures.
The historical probe is outside this repository. It required a
native header and binding toolchain, version coupling and library licensing
review. It has no multi-source recovery results. Keep the shipping recorder
independent of this build until a worker with the same failure isolation
passes mixed-load, malformed stream, clock-reset and repeated crash tests.

[All benchmarks](README.md) · [Continuous recording](continuous.md)
