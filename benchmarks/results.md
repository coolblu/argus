# Argus Phase 2.5 · VM results

**Keep stream copy and decouple validation.** A supervisor can keep recording
while a separate bounded queue handles integrity checks. At 40 streams the
current full path consumed 9.7 CPU-seconds per second of input in
this short batch, beyond the VM's four-CPU quota. Moving that same work
off-thread would still leave a backlog. Preserve unknown intervals while
testing a lower-cost validation policy. No change to recording or evidence
semantics shipped with these benchmarks.

## Environment

Linux x86-64 VM, AMD EPYC 9V74 virtual CPU model, five visible logical CPUs
with a four-CPU cgroup quota, 16 GiB memory limit, overlay filesystem.
Rust 1.101.0 release builds and Debian FFmpeg 7.1.5. No GPU inference or
physical cameras. Page cache, shared video fixtures, common keyframe times
and VM scheduling all affect these numbers. No disk flush guarantee was timed.

## Capture with paced mixed inputs

One 16-second trial per count. The three synthetic profiles rotate in the
order described in [the benchmark guide](README.md). The one-stream case is
360p only. Mb/s is the actual aggregate transport input over media time.
Wall time includes worker startup and shutdown. PSS is the sampled peak
across all workers. Each closed file was accounted for and decoded content
was compared outside the timer, with exact duplicate files sharing results.

| Streams | Mb/s | Wall s | CPU s | PSS MiB | MP4s | Frames |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 0.8 | 16.12 | 0.33 | 35 | 8 | 160 |
| 16 | 36.2 | 16.74 | 3.81 | 296 | 128 | 2,960 |
| 22 | 50.3 | 16.74 | 4.43 | 400 | 176 | 4,080 |
| 30 | 70.7 | 16.97 | 6.44 | 541 | 240 | 5,600 |
| 40 | 92.7 | 17.67 | 7.55 | 709 | 320 | 7,440 |
| 50 | 118.1 | 17.49 | 8.97 | 886 | 400 | 9,280 |

These are short local replays with FFmpeg rate control. Even perfect final
output can conceal temporary lag. A production capacity claim requires a
long run with independent arrival deadlines and measured queue depth.

## Six-second burst of 1080p H.264, 10 fps

Each cell is **wall seconds / aggregate CPU seconds**, medians of three
trials with rotating order. Each worker received the same 60-frame input
(4.40 Mb/s). Phase 2 includes a full decode
before publication. Both other modes omit that check. Differences include
pipe forwarding, probing, process setup and publication as well as decoding.

| Streams | Phase 2 | FFmpeg copy | FFmpeg 2 s segments |
|---:|---:|---:|---:|
| 1 | 0.50 / 0.99 | 0.19 / 0.18 | 0.16 / 0.15 |
| 16 | 4.47 / 17.29 | 0.93 / 3.55 | 0.78 / 3.01 |
| 22 | 5.91 / 22.95 | 1.15 / 4.42 | 1.03 / 3.89 |
| 30 | 8.20 / 31.98 | 1.73 / 6.66 | 1.36 / 5.26 |
| 40 | 14.90 / 58.48 | 2.43 / 9.40 | 2.30 / 8.93 |
| 50 | 17.28 / 67.58 | 4.12 / 16.04 | 3.12 / 12.09 |

At 40 streams, median peak PSS was 3072 MiB for Phase 2
and 734 MiB for segmentation. The segment path used
85% less CPU for its narrower job.
Rushing all cameras through a cold start is a stress case. Avoid interpreting
these process peaks as steady-state memory or buying guidance.

The three 40-stream Phase 2 runs took 10.625, 19.354 and 14.905 s. For the
same workload, segmentation took 1.649, 3.050 and 2.302 s. The large spread
limits precise comparisons. All three segmented batches finished faster than
the fastest Phase 2 batch.

## Container comparison

Isolated experiments on already framed H.264 samples in MP4, 1080p at 10 fps.
Each cell is the median aggregate CPU seconds for three batches, including
process startup. The timed programs each handle one input per process.
The separate experiment bundle includes source, the lockfile and negative
cases. No Rust bindings or MP4 dependencies were added to the product.

| Inputs × media length | FFmpeg CLI | Rust + ffmpeg-next 7.1 | Rust + mp4 0.14 |
|---|---:|---:|---:|
| 1 × 6 s | 0.122 | 0.093 | 0.005 |
| 22 × 6 s | 4.839 | 1.838 | 0.121 |
| 40 × 6 s | 7.061 | 2.859 | 0.295 |
| 1 × 60 s | 0.171 | 0.112 | 0.038 |

All zero-origin fixtures preserved decoded pictures and timestamps. These tiny
jobs favor programs that load fewer libraries and do less probing. Very short
processes can finish between PSS samples. Disregard memory numbers for the
native probe. The 60-second input is a single file processed at full speed,
not a sustained camera run. A separate offset check briefly shared the VM
during that longer experiment.

Two correctness results limit what we can conclude.

- A 640×360 H.264 clip with 60 frames at 10 fps began at 3,000 ms. Both
  FFmpeg paths retained that offset. The tested native implementation kept
  all pictures but started at 0 ms. A camera timeline would misplace the
  entire clip. Explicitly persist the mapping from local media time to source
  time, then retest edit lists, seeks and discontinuities before adopting it.
- The direct library probe failed on MPEG-TS input because it copied tag
  0x1b into MP4, which expects avc1. This is a limitation of the tested
  adapter. FFmpeg's CLI handled the same class of input. The
  [wrapper example](https://docs.rs/crate/ffmpeg-next/7.1.0/source/examples/remux.rs)
  clears the tag through an unsafe pointer. Argus forbids unsafe code. Review
  safe alternatives before binding a native library to the capture process.

## Verification and failures

Querying just the first second of one 1080p H.264 camera took 0.193 s with
one two-second clip, 0.774 s with three and 1.792 s with nine. These are
single observations. The [current verifier](../crates/argus-recorder/src/main.rs)
decodes each MP4 before applying the requested time window. Indexing verified
intervals is a higher priority than a faster general-purpose container writer.

The fault tests used eight seconds of 1080p H.264 at 10 fps.

- Killing a segmenter during a write left two completed clips with all 40
  expected frames, plus one unclosed file. Use the close events and validation,
  never directory membership alone.
- A second worker finished while the first pipe was stalled. The partial
  input was rejected at EOF. Explicitly retrying all eight seconds took
  0.91 s including process launch and verification. The test controls the
  retry. A permanently blocked source still needs a watchdog.
- A 128 KiB per-file limit stopped the segmenter with signal 25 and left a
  131,072-byte MP4 visible. Argus exited with an error and published nothing.
  Retain private staging and no-overwrite publication even on a faster path.

## Decision boundary

Proceed with a Rust supervisor and ongoing FFmpeg stream copy. Prototype
native writing behind the same evidence checks only after it passes offset
and transport tests. Require bounded verification lag, uninterrupted healthy
channels and accurate gap reporting before promoting any path. The VM work
covered local replay, stalled pipes, process death and a write limit. It did
not measure real RTSP over a network, a production disk, crash durability
after power loss, a long soak, GPU capacity, power or vendor camera support.
