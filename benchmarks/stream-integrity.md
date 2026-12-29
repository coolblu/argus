# Stream integrity, clock mapping and RTSP track selection

A damaged picture can still decode successfully. These tests examine
what the recorder can establish from decoder flags, source timestamps
and transport metadata. The inputs came from synthetic sources in a
VM. No camera compatibility or GPU performance was measured.

## What changed

- [Timed producers](../docs/inputs.md#source-clocks) can map a new local
  TS origin to UTC at connection start. The default remains media time.
  An archive rejects writers using a different clock. The service
  reports age, replay and still-image hints independently of readiness.
- A bad packet boundary now closes that session after draining complete
  input. A full or disconnected service journal can lose diagnostics.
  Inspect `log_loss` on the [health socket](../docs/operations.md#interpret-health).
- The archive rejects pictures with decoder-reported errors, including
  concealed damage. This protects new commits, recovery, `verify` and
  `review`. Previously indexed damaged video may still pass `coverage`.
  Scrub old evidence before trusting it.
- The [RTSP fixture](rtsp_fixture.py) asks FFmpeg to include the video PES
  length when representable. Real producers control that choice. The
  recorder remains compatible with implicit lengths.
- [Session](sessions.md) and [retention](evidence.md) tests are synthetic.
  They exercise the recorder without deploying an account client,
  inference service or deletion policy.

## Why use both decoder flags?

A 184-byte overwrite inside a predicted H.264 picture left the packet
boundaries and times intact. FFmpeg concealed damage. The old archive
worker accepted the entire four seconds even with `EXPLODE` enabled.
[The regression](test_ingest.py) checks the independent CLI rejection,
an explicit two-second gap, and decoded pictures from the following GOP.
It then recreates a historical entry with the **correct storage checksum
for the damaged bytes**. Scrubbing rejects it and review returns no pixels.

The pinned [safe Rust bindings](https://github.com/zmwangx/rust-ffmpeg/blob/v9.1.0/src/util/frame/mod.rs)
expose `has_decode_errors` in addition to `is_corrupt`. This allowed the
worker to inspect both without adding unsafe Rust. The binding moved from
7.1.0 to 9.1.0. Both trials used the same Debian FFmpeg 7.1.5 libraries.
See FFmpeg's [frame flags](https://github.com/FFmpeg/FFmpeg/blob/n7.1/libavutil/frame.h)
and [decoder checks](https://github.com/FFmpeg/FFmpeg/blob/n7.1/fftools/ffmpeg_dec.c).

A separate fault matrix used two muxers over the same deliberately
altered payloads. Rows count runs. The two muxers gave identical decisions.

| Damaged source | Old worker rejected | Revised worker rejected |
| --- | ---: | ---: |
| H.264, 360p and 1080p | 6/20 | 20/20 |
| HEVC without picture hashes | 2/10 | 2/10 |
| HEVC with x265 decoded-picture hashes | 10/10 | 10/10 |

All eight clean controls passed for each worker. Every intact second
GOP survived. In the missed HEVC cases 27 pictures differed even though
the decoder returned success. Where the source is controlled, qualify
[encoder-supplied picture hashes](https://x265.readthedocs.io/en/stable/cli.html#cmdoption-hash).
Adding hashes after receipt cannot establish the original pixels.

## Clocks and reconnects

An accelerated 10 fps TS crossed the 33-bit transport clock boundary
during a single connection. Verification covered all 478 fragments over
95,450 seconds of media. Separate short tests compare every decoded
picture before and after wrap, restart, backfill and a rejected second
header. The accelerated case checks timing and decoding, not 26 hours
of operating stability.

In an isolated WebRTC lab two local GStreamer peers exercised refused
renewals and revocation. Three H.264 bridges preserved all 90 pictures
in the authorized spans and a further 30 after an intentional cadence
break per bridge. Explicit timestamps were essential. Assigning a frame
rate to untimed elementary video distorted timing even for some constant
cadence inputs. That experiment deliberately discarded the RTP clock.

Four receiver-clock trials placed 270 frames using synthetic RTCP sender
reports. With no usable reports, 90 more frames stayed on a separate
media timeline and UTC coverage remained empty. The delayed mapping
needed up to 47 buffered pictures on a repeat. These lab peers shared
a clock. An actual provider might timestamp transmission, withhold
timing, end a session or refuse video entirely. See the [camera
integration constraints](../docs/camera-research.md).

## Video-only ingest

The [RTSP fixture](rtsp_fixture.py) now asks for video at setup. Output
mapping alone still requested the advertised Opus track before recording.
The [regression](test_ingest.py) rejects any such request at the loopback
peer and checks the timestamps and pixels of all 40 H.264 pictures.

Prefer a **single video program with no auxiliary tracks**. An aligned
AAC control also passed. Only video is archived.
An independent FFmpeg 7.1.5 experiment interleaved four seconds
of 160×96 H.264 at 10 fps with Opus silence in MPEG-TS. Feeding the pipe
immediately, the 500 ms discovery limit allowed all 40 pictures at 0 and
400 ms audio lead. For the tested leads of 600 ms, 3, 6, 7.2 and 12
seconds, discovery failed before locating video dimensions. Disabling
audio output did not help. The recorder kept those intervals unknown.
After reconnection the isolated video from the 7.2 s case yielded
all 40 pictures at their original timestamps.
The [discovery budget](https://github.com/FFmpeg/FFmpeg/blob/3a0867c2bfda4a4d4309ca1a8cbdc6175e67f587/libavformat/demux.c#L2823-L2851)
uses media time. A socket timeout measures elapsed time.

Increasing the limit to eight seconds recovered the 7.2 s case, but a
single-program control advertising AAC without sending any audio packets
then read all 40 video packets during discovery instead of seven. Reducing
frame-rate probing and ending discovery after the program map could not resolve
that missing stream. Keep the short probe and select tracks upstream.
The recorder does not repair an already interleaved audio lead.

## Where the time went

Debian 13 x86-64, AMD EPYC 9V74 virtual CPUs, a four-CPU quota and
16 GiB of memory. Other jobs ran in this VM. These are development
measurements from intermediate builds, not hardware acceptance criteria.

Six independently paced services ran four 96-second trials in ABBA
order. A used implicit video PES lengths and B requested explicit lengths.
Each trial used two 640×360 and two 1920×1080 H.264 streams at 10 fps,
plus two 1280×720 HEVC streams at 15 fps. Keyframes were two seconds apart.
The elementary streams matched by SHA-256. Single-fragment and whole-file
playback matched the input timestamps, duration, decoded size and checksum
for 26,880 pictures in 1,152 fragments. No verification queue filled.

From return of the final picture's socket write to observation of its
verified interval, excluding startup and final drain, there were 552
samples per condition. Values are nearest-rank microseconds. The observer
polled at a requested 3 ms interval. Scheduling can add more.

| Stage | Implicit median | Explicit median | Implicit p95 | Explicit p95 |
| --- | ---: | ---: | ---: | ---: |
| Last picture to observable commit | 376,921 | 300,507 | 512,441 | 482,320 |
| Media sync | 1,653 | 1,554 | 4,850 | 5,088 |
| Verifier queue | 41 | 41 | 404 | 302 |
| Checked read and staging | 396 | 360 | 1,531 | 1,546 |
| Decoder and reply | 147,806 | 146,415 | 232,357 | 208,101 |
| Index commit | 1,347 | 1,315 | 3,962 | 4,053 |

Subtracting those stages from each observation left a median 302,036
versus 202,608 µs. The remainder includes transport, mux lookahead,
writing and observation. Percentiles cannot be added. Large video packets
can still require a later boundary. Recording also has to wait for the
pictures themselves. A sample near the beginning of a GOP can wait
almost two additional seconds.

### Should we replace the muxer?

A disposable Rust prototype parsed a narrow H.264/HEVC TS subset and
wrote fragmented MP4. With **known fixed GOPs and a sized final packet**
it could close a fragment immediately. With variable GOPs it needed
evidence of the next keyframe. In 46 steady 360p H.264 fragments per
path, median time from starting the last picture write to complete
media was 200,352 µs for the CLI, 100,788 µs for the variable Rust path
and 271 µs for the fixed one. The latter's p95 was 10,539 µs.
These measurements end before media sync, verification and index commit.

The first custom version stopped after a lost picture where the CLI
resumed recording at the next intact GOP. Keep the existing muxer.
Qualify recovery, packet loss, changed parameter sets, clock drift,
unsupported formats, decoder safety and sustained load before revisiting
that decision. A separate TS *producer* comparison found only 1.67 versus
1.10 µs of warm CPU cost per small picture for explicit `ffmpeg-next`
and standalone Rust. Keep producers warm and preserve the packet clock.

## Inference and retention

A 60 s mixed-resolution replay used the [six-stream workload](sample-recovery.md#how-to-read-the-results)
and a separate CPU reader. All 4,200 pictures survived. All 258 selected
pictures matched the independently decoded source. YOLO26n at 512×288
matched a person during 43 of 66 staged appearances. YOLOX-Nano refinement
on 203 crops raised this to 62. Four visits were missed despite a sampled
time in each. There were also 13 unmatched person boxes. The class and
overlap test used confidence ≥0.25 and IoU ≥0.5. The same person appears
repeatedly. The repeated subject limits how well these results generalize.

Per two-second fragment, median reread and native decode took 203,583 µs,
the first pass including image preparation 59,067 µs and refinement
19,265 µs. The six recorder process groups peaked at a sampled 209.8 MiB
PSS, and the analysis group at 203.2 MiB, sampled separately. Among hits,
arrival to first matching refined result reached 7.08 s at p95. Keep
this work outside the recording path. The models remain evaluation inputs.
No weights are packaged.

[Native fragment retention](evidence.md) preserved context for a sparse
visit at 17.68–19.61% of original bytes in two scenes. The same schedule
needed 90.03% in dim light. The result depends on scene noise and missed
events as well as actual movement. Missing analysis must protect footage.

## Recheck

Run [the trusted VM checks](../docs/ci.md). They require no external
accounts or weights. The repeatable regressions include real TS prefixes,
decoder concealment, corrupt prior indexes, changed clock domains, stalled
pipes and journal sockets, timed session retries, and sparse MP4 replay.
The comparative muxers, WebRTC peers and model studies are separate VM
experiments. They are excluded from CI and the Debian package.

[All benchmarks](README.md) · [Packet loss](packet-loss.md)
