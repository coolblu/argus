# Reproduce the VM media experiments

- [Phone startup, playback and large catalogs](phone.md)
- [Recording across a service crash](soak.md)
- [Frame scheduling and publication latency](recorder.md)
- [Parallel Rust H.264 experiments](adaptive-decoding.md)

See [reconstruction and publication](reconstruction.md) for the custom Rust
prediction experiment, recorder memory and checkpoint measurements.

See [native decoding](native-decoding.md) for the Rust header reader, safe
frame threading, Rust codec trials and paired payload-loss tests.
See [decoder comparisons](decoder-costs.md) for buffer reuse, SIMD,
threading, alternative decoders and the compact HEVC regression.
See [archive packet reads](packet-reader.md) for the Rust sample reader,
frame-rate checks and the remaining cost of H.264 and HEVC decoding.
See [compact recorder measurements](compact.md) for live memory, recovery
and cold versus persistent verification with a restricted FFmpeg build.
See [recording and recovery checks](recording-costs.md) for paired Rust
builds, memory allocation budgets and bounded coverage checks.
See [Phase 5.2](phase52.md) for direct home camera ingestion.
See [Phase 4.9](phase49.md) for picture boundaries and packet loss before recording.
See [Phase 4.8](phase48.md) for exact timestamps, recovery per camera
and sharing verification pictures with local analysis.
See [Phase 4.7](phase47.md) for source clocks, integrity and retention.
See [Phase 4.6](phase46.md) for the Debian service, RTSP ingress,
power and storage failures, and CI sharing the recording host.
See [Phase 4.5](phase45.md) for six paced home feeds, archive replay,
detection under load, lighting and burst tests, and a 1 TB storage budget.
See [Phase 4.4](phase44.md) for verification sessions, motion costs,
parallel inference and small-object recovery.
See [Phase 4.3](phase43.md) for bounded verification reads, an optional
FFmpeg build, SQLite page costs and public pedestrian footage.
See [Phase 4.2](phase42.md) for adaptive previews, staged lighting and rain,
shutdown and verification under load. See [Phase 4.1](phase41.md) for preview sampling, failure isolation,
retention simulations and the interval index. See [Phase 4](vision.md) for offline detector comparisons, sampling,
recording under inference load and repeated timeline lookups. See
[the Phase 3.8 measurements](continuity.md) for concurrent scrubbing,
shutdown and resource budgets, [the Phase 3.7 measurements](history.md) for history queries, sustained
fragment processing and abrupt stops, [the Phase 3.6 archive](archive.md)
for persistent decoding and recovery,
[verification and cut duration](optimization.md) for Phase 3.5,
[continuous recording](continuous.md) for the Phase 3 results,
[the source review](architecture.md) for the design and
[the earlier comparison](results.md) for Phase 2.5. Run these opt-in benchmarks
from the repository root on an otherwise idle Linux VM. The production build
and normal checks do not depend on the benchmark scripts.

## Setup

CI runs the small vision tests with FFmpeg and two hash-pinned Python
wheels. To run the same checks locally on x86-64 Linux with Python 3.12 or 3.13,
use a disposable environment. No model, GPU or download of footage is
needed for these tests.

```sh
python3 -m venv target/vision-test
target/vision-test/bin/python -m pip install --only-binary=:all: --require-hashes -r benchmarks/vision-ci.txt
target/vision-test/bin/python -B benchmarks/test_vision.py -v
```

Use Python 3.11 or later, procfs with readable `smaps_rollup`, the pinned Rust
toolchain and FFmpeg 7.1 with libx264 and libx265. Keep the output directory
on a local filesystem. The suite writes transient synthetic videos under
`target/`. Start small, since the 50-worker runs can temporarily consume
several GiB of memory.

```sh
cargo build --release --locked -p argus-recorder
export PYTHONDONTWRITEBYTECODE=1
python3 benchmarks/media.py --profile hd --counts 1
python3 benchmarks/media.py --profile mix --seconds 16 --paced > paced.jsonl
python3 benchmarks/media.py --profile hd --repeat 3 > hd.jsonl
python3 benchmarks/verify.py > verify.jsonl
python3 benchmarks/watch.py --counts 16 4 2 --seconds 120 --stagger > watch.json
python3 benchmarks/watch.py --counts 22 4 4 --seconds 40 --segment-seconds 8
timeout 90s python3 benchmarks/failures.py > failures.json
```

The optional MP4 comparison uses two standalone Rust binaries in the separate
experiment bundle. They never link into Argus. Build them with the matching
FFmpeg development headers and libclang, then set `PROBE` to the directory
containing `library` and `rust`.

```sh
python3 benchmarks/media.py --profile hd --counts 1 22 40 --repeat 3 --probe "$PROBE" > mux.jsonl
```

## What is timed

- **phase2** runs one release Argus process per input, including its FFmpeg
  remux, full software decode, timestamp checks and hard-link publication.
- **copy** runs one FFmpeg per input with stream copy and fast start. It omits
  Argus's stricter checks and its publication protocol.
- **segment** keeps one FFmpeg per input for the batch and writes two-second
  MP4s at keyframes. **paced** additionally uses FFmpeg's input rate control.
  Both write directly into disposable storage. They measure the capture stage
  only. A closed segment must still be checked before it counts as evidence.
- **cli-mp4**, **library** and **rust** each receive an already muxed single
  H.264 track. They repackage the same samples, including process startup.
  The library path calls FFmpeg from Rust. The Rust path uses the mp4 crate.
  This isolates container work and excludes live transport and depacketization.
- **verify** queries the same first second after successively adding two-second
  clips to a single camera directory. Recovery populates the index outside
  the timer. `wall_s` includes process sampling during an exhaustive scrub.
  `mean_indexed_ms` averages 20 separate warm CLI queries including startup.
  Each indexed result must select exactly the first clip.
- **watch** runs the continuous recorder with per-camera sockets, full decode,
  SQLite publication and a graceful stop. Counts select SD, HD and HEVC
  in that order. Supply a positive multiple of four seconds. Each source
  loops a four-second fixture with increasing timestamps, sending proportional
  byte slices every 100 ms. `--stagger` spreads starts across two seconds.
  Use multiples of the fixture's two-second keyframe interval for
  `--segment-seconds`. The benchmark checks the final short clip as well.
  Elapsed time runs from the first scheduled start through shutdown. CPU
  includes worker startup. PSS is sampled about twice per second. Sender
  lateness measures the slowest write against its scheduled deadline.
  `max_queue_ms` measures the longest time from staging a closed file to
  starting verification, including time blocked enqueueing it.
  `max_close_to_verified_ms` also includes decoding and publication.
  Both use a monotonic clock. They exclude time spent waiting for a
  keyframe or a close notification. Previous runs estimated queue age
  from file modification time and only measured warnings above two seconds.
  After shutdown, check every indexed range and compare decoded pictures
  and timestamps with the inputs. These checks are outside the timer.
- **failures** reads the segment-close list after a hard stop, blocks one
  producer during a separate healthy capture and limits individual output files
  to 128 KiB in a child process. A file-size limit simulates a failed write.
  It does not reproduce disk exhaustion, latency or power loss.

## Controls and interpretation

The driver generates `testsrc2` once per profile, closes the GOP every two
seconds and disables B-frames. Profiles are 640×360 H.264 at 10 fps targeting
0.8 Mb/s, 1920×1080 H.264 at 10 fps targeting 4 Mb/s and 1280×720 HEVC at
15 fps targeting 1.8 Mb/s. Mixed runs cycle through these in order. Each
worker reads its own file descriptor, with identical compressed content per
profile. Use `input_bytes` for observed rates. No network, AI, GPU or camera
service participates.

Each row represents a complete batch. Test generation and comparison are
outside the timer. CPU seconds sum user and system time for reaped workers
and their waited-for children. Wall time includes starting workers, waiting
for all to exit and polling. Proportional set size (PSS) apportions shared
pages among processes. Samples span all worker groups, at least 25 ms apart
plus scan time. This can miss short peaks. Null means no usable sample.
Short jobs are especially sensitive to launch, polling and VM scheduling.
Modes rotate across repetitions. Never run separate suites concurrently.

Each source has a known frame count and timestamp grid. Reopen each distinct
output by content digest, decode with errors fatal and compare the ordered
presentation timestamps, durations, sample sizes and checksums of decoded
pictures with the original. Identical files share a cached result. Missing,
repeated or reordered pictures fail the run. This validates final playback
for the fixtures. It cannot measure packet arrival jitter, durable writes or
worst-case playback latency.

For the additional single-input container trial, repeat the probe command
with `--counts 1 --seconds 60 --repeat 3`. The experiment bundle also
contains an offset and transport compatibility check in `probe/offsets.py`.

Use `--archive-fragments 30` with the Linux archive feature to rotate
after 30 source GOPs. The archive driver checks full files and independent
fragment playback. See [the archive tests](archive.md) for the matched
baseline, burst backpressure and write failure procedure.
