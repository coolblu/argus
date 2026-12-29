# Packet loss and picture boundaries

The [Linux recorder](../docs/inputs.md#picture-and-packet-inputs) accepts original compressed pictures or ordered H.264 RTP instead of
requiring an intermediate MPEG-TS conversion. This is an opt-in change.
Existing producers still speak MPEG-TS. None of the tests enrolled a
camera or proved a vendor's service will deliver a stream.

## Loss at picture boundaries

Two controlled cuts removed 100 bytes from the last HEVC picture at a
whole TS packet boundary. The PES had no declared size. In both cases
the previous package verified all 60 pictures, but the final decoded
SHA-256 differed from the original. With the original access-unit length
provided before transfer, playback matched **59/59** surviving pictures.
Only ticks 354000–360000 were unknown. Four intact controls each matched
all 60 pictures. A separate noisy HEVC test exercises a final picture
larger than 65,535 bytes, where requesting explicit PES lengths can
still leave a zero length.

In an H.264 RTSP control, dropping a middle FU-A fragment from picture
6 left the first second unverified after a relay remux. Receiving the
ordered packets let Argus retain the first 600 ms and resume at 1 s.
No re-encoding or alternate decode path is needed. The unchanged
verifier checks every fragment before it becomes searchable.

| Synthetic input | Original pictures | Verified pictures matching independent playback | Unknown picture numbers, zero-based |
| --- | ---: | ---: | --- |
| RTSP over TCP, intact | 40 | 40 | None |
| RTSP, one missing fragment in picture 6 | 40 | 36 | 6–9 |
| WebRTC, intact | 174 | 174 | None |
| WebRTC, one missing fragment before the next IDR | 174 | 173 | 57 |
| WebRTC, cut during a packet and reconnect at the next IDR | 174 | 173 | 57 |
| WebRTC, one loss inside a prediction chain | 174 | 151 | 64–86 |
| WebRTC, no delimiters, startup-only headers, damaged first IDR | 174 | 145 | 0–28 |
| WebRTC, no delimiters, whole picture lost before fresh headers | 174 | 173 | 57 |

The GStreamer 1.26.2 RTSP receiver selected only H.264 despite an Opus
track offered first. It passed every received RTP byte through
`rtpstreampay` to the recorder, 130 packets on the intact run and 129
with the loss. The fixture supplied the absolute origin and cadence.
The [GStreamer source](https://gstreamer.freedesktop.org/documentation/rtsp/rtspsrc.html)
negotiated the RTP time and sequence bases. Monitor the receiver's own
drops and do not use a leaky queue on this path.

The WebRTC trials used paired loopback peers and generated 320×192
H.264 at 15 fps with 29-picture groups. The table includes controlled
replays after the receiving peer. In a separate live test, 268 packets
arrived, one was deliberately lost, and 267 reached the recorder.
A simulated renewal refusal ended the lease at picture 80, before
recovery at 87 was possible. All 64 intact pictures were searchable
while connected. Sender reports and a common VM clock provided a
testable origin. An untrusted sender clock cannot establish UTC.

## Reusing stream configuration after loss

- A sequence gap or incomplete fragmented slice invalidates a picture.
  After loss, a naked IDR slice can be missing an earlier slice. A new
  timestamp with an access-unit delimiter or complete leading SPS/PPS
  provides stronger evidence of a new picture. The receiver also handles
  a single missing end packet of an open FU-A before the next timestamp.
- A complete configuration received before a damaged slice can still
  initialize a later independent picture. The cache belongs to that
  connection. It never supplies pixels, a timestamp or a missing slice.
  A session with no usable configuration must wait.
- Even at unchanged resolution, a new H.264 PPS can change the initial
  quantizer. An intermediate build incorrectly verified ten pictures
  in a later standalone fragment after a quality change. Comparing
  parameter sets and refreshing the MP4 initialization on change fixed
  all 185 expected picture occurrences across seven synthetic controls,
  including a PPS-only update before a lost slice. Identical repeats
  keep the current movie open.
- The receiver has no way to identify a frame a source never emitted,
  a silent substitution before handoff, a missed wake event or a
  changed header that never arrived. Compare independent observations,
  session limits and original recordings [per ecosystem](../docs/camera-research.md#media-handoff-by-protocol).

## Cost of the input path

Debian 13 VM, shared AMD EPYC 9V74, four-CPU quota, 16 GiB limit,
FFmpeg 7.1.5 and software verification. Each run sent six paced
synthetic feeds for 20 seconds, with two each of H.264 640×360 at
10 fps, H.264 1920×1080 at 10 fps and HEVC 1280×720 at 15 fps.
Each group lasted two seconds. The input order was T, A, R, R, A, T.
The same release-mode development binary handled all six runs before
the final loss and parameter-change fixes.

| Input | Socket bytes per run | Recorder CPU seconds in each run | Median total PSS | Median / p95 to verified index |
| --- | ---: | ---: | ---: | ---: |
| T · TS with sizes requested | 28,631,460 | 18.25, 25.03 | 163.3 MiB | 453 / 1,051 ms |
| A · complete H.264 and HEVC pictures | 27,424,521 | 14.58, 17.55 | 141.2 MiB | 278 / 696 ms |
| R · RTP for the four H.264 feeds, complete HEVC pictures | 27,558,043 | 14.97, 15.85 | 141.4 MiB | 275 / 680 ms |

Independent FFmpeg playback matched presentation time, duration,
decoded size and SHA-256 for all 8,400 picture occurrences. Latency
starts at return from the last picture's socket write and ends at
observation of the committed group in SQLite. There were 108 timed
groups per input, excluding final drains. Polling requested a 3 ms
interval. PSS sampled the recorder process groups about every 200 ms,
excluding startup and drain. CPU includes process startup and shutdown.
Inputs were prepared ahead of time. The measurements exclude the
network, relay, inference and post-run checks. Other VM jobs ran during
these trials. The few milliseconds between A and R do not establish
a winner. Prefer the earliest trustworthy boundary the source offers.

An isolated release-mode parser test used a six-second 1920×1080
15 fps H.264 stream, 2,813 packets and 1,200-byte maximum payloads.
It dropped each packet once and separately duplicated each one. Across
5,626 trials the 503,530 returned access units matched expected NAL
bytes and 90 kHz timestamps. Three missing delimiters left all other
NALs recoverable. All 28 cuts in the final picture reported incomplete
input. The median block average was 4.83 µs per picture over 12 blocks
of 750 clean in-memory replays. This measures packet assembly alone.
The actual durability and decode costs remain much higher.

## Repeat the committed regressions

Run on Linux with the [offline CI prerequisites](../docs/ci.md), local
Unix sockets, FFmpeg, ffprobe and the x264 and x265 test encoders.

```sh
cargo test --locked -p argus-recorder --features archive mux::rtp::tests
cargo build --locked -p argus-recorder --features archive
ARGUS_RECORDER="${CARGO_TARGET_DIR:-target}/debug/argus-recorder" \
  python3 -B benchmarks/test_source.py -v
```

[The integration suite](test_source.py) constructs the actual source
records, interrupts writes, runs the service and checks each verified
MP4 range against an independent decode. The RTSP, WebRTC, exhaustive
packet sweep and timed comparisons above were separate VM experiments.

[All benchmarks](README.md) · [Source formats and clocks](../docs/inputs.md)
