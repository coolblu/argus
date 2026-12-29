# Running and interpreting the benchmarks

Start with the [single-stream benchmark](README.md#setup). Run one
workload at a time from the repository root. The reference runs used
FFmpeg 7.1 with `libx264` and `libx265`. Mixed workloads require both
encoders. Large runs can use several GiB of RAM and temporary disk space.

## Recording workloads

[Media](media.py) compares recording strategies. [Verify](verify.py)
times archive queries and full playback. [Watch](watch.py) exercises
multiple cameras in real time. [Failures](failures.py) interrupts recording
and inspects the surviving media. Use a fresh directory for reports.

```sh
(
  set -eu
  results=$(mktemp -d)
  printf 'Reports in %s\n' "$results"
  export PYTHONDONTWRITEBYTECODE=1
  python3 benchmarks/media.py --profile mix --seconds 4 --counts 3 --paced \
    > "$results/paced.jsonl"
  python3 benchmarks/media.py --profile hd --counts 1 --repeat 3 > "$results/hd.jsonl"
  python3 benchmarks/verify.py > "$results/verify.jsonl"
  python3 benchmarks/watch.py --counts 1 1 1 --seconds 8 --stagger > "$results/watch.json"
  timeout 90s python3 benchmarks/failures.py > "$results/failures.json"
)
```

The paced run sends 140 frames across three streams. The HD run repeats
each strategy three times. The index comparison uses one, three and nine
clips. The continuous run checks 280 pictures. The failure report should
show `healthy_during_stall: true` and an empty `visible_bytes` list for
`file_limit.record`.

For [larger media comparisons](results.md), omit `--counts` to run the
default series up to 50 streams. The mixed test used 16 seconds and
the HD test used six. For [continuous runs](continuous.md) the three
counts specify SD H.264, HD H.264 and HEVC streams respectively.

```sh
python3 -B benchmarks/watch.py --counts 16 4 2 --seconds 120 --stagger
python3 -B benchmarks/watch.py --counts 22 4 4 --seconds 40 --segment-seconds 8
```

## Vision tests

CI runs the small vision tests with FFmpeg and two hash-pinned Python
wheels. To run the same checks locally on x86-64 Linux with Python 3.12 or 3.13,
use a disposable environment. No model, GPU or download of footage is
needed for these tests.

```sh
python3 -m venv target/vision-test
target/vision-test/bin/python -m pip install \
  --only-binary=:all: --require-hashes -r benchmarks/vision-ci.txt
target/vision-test/bin/python -B benchmarks/test_vision.py -v
```

For model benchmarks, see [inputs, provenance and reproduction](vision.md#reproduction).

## What is timed

- **record** runs one release Argus process per input, including its FFmpeg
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

For the historical [MP4 container comparison](results.md), `--probe`
takes a directory containing two external executables named `library` and
`rust`. Those research binaries and their offset checks are outside this
repository. The comparison used H.264, counts of 1, 22 and 40 and three
repetitions. A separate single-input trial ran for 60 seconds.

Use `--archive-fragments 30` with `watch.py` and the Linux archive feature to rotate
after 30 source GOPs. The archive driver checks full files and independent
fragment playback. See [the archive tests](archive.md) for the matched
baseline, burst backpressure and write failure procedure.

[All benchmarks](README.md) · [Continuous integration](../docs/ci.md)
