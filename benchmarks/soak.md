# Recording across a service crash

Run [watch.py](watch.py) in a disposable Linux VM with the
[media prerequisites](README.md#setup), Python 3.11+ and ffprobe. It
creates temporary synthetic sources, local sockets, recorder state and
archives. It sends SIGKILL only to the first recorder process group
it started. No camera, account or existing Argus volume is needed.

```sh
cargo build --locked --release -p argus-recorder --features archive
recorder="${CARGO_TARGET_DIR:-target}/release/argus-recorder"
python3 -B benchmarks/watch.py --binary "$recorder" --directory /tmp \
    --counts 1 1 1 --seconds 12 --service --archive-fragments 2 --restart
python3 -B benchmarks/watch.py --binary "$recorder" --directory /tmp \
    --counts 2 2 2 --seconds 300 --service --archive-fragments 30 --restart \
    --scrub-seconds 120
```

Choose an existing scratch directory with at least 2 GiB free for the
five-minute test. The script deletes its temporary files on exit.
If /tmp is on tmpfs, the writes consume RAM. Choose a directory on
the intended recording filesystem when testing local disk behavior.

## What must pass

The three counts select 640×360 H.264 at 10 fps, 1920×1080 H.264 at
10 fps and 1280×720 HEVC at 15 fps. Four seconds of synthetic movement
loop with advancing timestamps and a closed group of pictures every
two seconds. The driver checks every packet against the source clock
with ffprobe, then sends each picture at its deadline to an independent
`serve` process. All sources start together by default.

With 30 groups per file, the first camera has committed 0–58 seconds
when the fixture takes a SQLite writer lock. Video continues through
61 seconds. The fixture kills that service and its children. The other
five cameras keep recording. Check the exact same committed prefix and
unknown interval from 58–61 seconds after the kill. Starting the same
service against its existing files must publish 58–60 seconds before
any new video arrives. The unfinished second must remain unknown.

The synthetic source can rewind to the last keyframe. It replays just
the unfinished second and continues on its original schedule. A camera
without a buffer or history provider cannot supply that replay. The
benchmark distinguishes recovery of local pending data from this
upstream requirement. It cannot establish field recovery or power-loss
durability.

During recording, scrub the first 120 seconds of one camera per profile.
After shutdown, compare each live result to final coverage, run a full
`verify` for every camera, and check all fragment times, byte ranges
and file rotations. Independently decode both the extracted fragments
and complete MP4s using FFmpeg. Every timestamp, duration, decoded size
and frame checksum must match the input in order. Identical bytes may
share an oracle decode. The recording workers always decode separately.

Two deliberate changes in disposable copies checked that this benchmark
can fail. Hiding the pending file left 2–5 seconds unknown on restart.
Resuming a keyframe too late left 4–6 seconds unknown after shutdown.
In the original eight-second H.264 test, all 80 pictures matched. We
also checked that the killed process group left no unreaped children.
Linux reassigns the orphaned muxer and decoder to the benchmark while
it waits for them. This lets the driver count their CPU time even
inside a VM whose PID 1 leaves zombies behind.

## VM stress runs

The Debian 13 VM exposed five AMD EPYC 9V74 vCPUs with a four-CPU quota
and 16 GiB RAM. The launcher and recording groups shared CPUs 0–2.
Other experiments ran concurrently in the VM. These results measure
integrity under CPU pressure. They exclude physical storage performance,
GPU acceleration, camera availability and detection recall.

The five-minute run used the [compact FFmpeg 9.1](compact.md) release
recorder on tmpfs. The shorter trials used the Debian FFmpeg 7.1.5
release recorder and overlay storage. Both used Rust 1.101 and the
recorder from `4309e23` with diagnostic timing prints. Every playback
oracle used Debian's FFmpeg 7.1.5 CLI. The builds, storage and stream
counts differ across these two workloads.

To repeat a shorter trial with the Debian build, use the same setup
as above. Omit `--stagger` to synchronize the sources.

```sh
python3 -B benchmarks/watch.py --binary "$recorder" --directory /tmp \
    --counts 4 4 4 --seconds 32 --service --archive-fragments 4 --restart \
    --scrub-seconds 16 --stagger
```

### Integrity and recovery

The six services preserved **21,000 of 21,000 pictures**, 900 fragments
and 30 MP4 files (542,838,658 bytes). The recovery and two coverage
queries took 79 ms from the kill. Ten buffered pictures supplied the
remaining second. None of the verification queues filled. The slowest
regular send finished 86 ms late. The replay burst, reported separately,
started with 979 ms of lag. Live scrubs of the first 120 seconds of each
profile took 6.23 s for HD, 6.13 s for HEVC and 1.12 s for SD.

Recording and drain took 300.46 s. With fixture setup and the independent
postchecks, the command took 630 s. Sampled peak recorder memory was
100.6 MiB. The run consumed about 104.5 recorder CPU seconds and 17.1
live scrub CPU seconds. This run preceded the child reaping change.
Its recorder total includes about 1.0 s measured separately from the
two terminated helpers via procfs.

Each of four 12-service runs preserved **4,480 of 4,480 pictures**, 192
fragments and 48 MP4 files (115,840,308 bytes). Each run recovered
6–8 seconds from local pending data and replayed ten upstream pictures
to close 8–9 seconds. All three 16-second prefix scrubs finished while
recording. No verification queue filled. In all five runs we also checked
every publication announcement against the expected per-camera clock.

### Simultaneous keyframes

The 12-source trials ran synchronized, staggered, staggered and
synchronized. Staggering starts a source every 167 ms across one
two-second keyframe interval. Every source still gets the same full
32 seconds. The VM also ran independent playback checks and other CPU
work. The amount of contention varied between trials.

| Source timing | Median ms | p95 ms | p99 ms | Max ms | Peak MiB | Recorder CPU s | Through drain s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Synchronized | 524.9 | 821.6 | 906.9 | 918.9 | 405.0 | 27.97 | 32.59 |
| Staggered | 148.3 | 313.2 | 443.6 | 492.4 | 311.4 | 28.35 | 34.06 |

Median and p95 verification fell 72% and 62% in these trials. The worst
time fell 46%, mean peak memory fell 23%, and CPU use rose 1.3%. The
p95 difference persisted when excluding the first and last group per
camera and the replayed group (817 vs 320 ms). The sender controls
keyframe timing here. A camera may already be running on its own clock
when Argus connects. Measure the actual overlap before tuning camera
start times. Never delay available footage just to spread out arrivals.

The slowest synchronized group spent 911 of 919 ms in the decoder,
including time waiting to run. Storage also mattered. In the second
staggered trial, the slowest group spent 144 ms decoding and 259 ms
in index admission. Only 82 µs of that index time went to insertion.
Two other cameras recorded media syncs of 244 and 266 ms near the
same point in the run. The VM cannot identify a physical drive cause.

### Measurement details

Verification starts after media sync and ends at durable index admission.
It excludes time waiting for the keyframe, syncing the video, notifying
a consumer or performing inference. Diagnostic builds printed the queue,
read, decode and index durations in whole microseconds for every
successful admission, and split index insert from commit. Sum the four
stages per sample. Exclude the one staged recovery per trial, which is
timed during startup. The table uses nearest-rank percentiles over 382
live groups per schedule and averages the other columns across two runs.
The regular CLI reports shutdown peaks, so a process killed before
shutdown cannot contribute its earlier peak.

The six-source run yielded 899 ordinary live groups. Median, p95 and
maximum verification were 169, 312 and 518 ms. Median queue, read and
index times were 14, 351 and 138 µs respectively. The worst group spent
517 ms in the decoder. These tmpfs numbers exclude physical storage
latency.

With `--restart`, the driver samples proportional set size across all
recorder process groups approximately every 40 ms plus scan time. This
excludes the launcher, separate scrubber and tmpfs storage, and may
miss short peaks. Recorder CPU includes startup, shutdown and coverage
queries at the interruption. The concurrent scrub and post-run playback
checks are outside that figure.

### Alternating quiet scenes and movement

Replace `--stagger` with `--alternate` in the shorter command to start
all sources together and switch between two seconds of still input and
two seconds of movement. This makes successive H.264 groups exercise
different decoder scheduling decisions. The usual bitrate target let the encoder
spend bytes refining a stationary picture. The opening picture was only
46% of one quiet 360p group. This fixture uses fixed QP 22 and checks
with ffprobe that the opener accounts for most bytes only in quiet
groups. Compare identical fixtures when measuring performance.

We repeated the synchronized 12-service workload on overlay storage
using the uninstrumented Debian release with adaptive H.264 threading.
In the alternating trial, ffprobe checked all 48 archived MP4s. The
opener accounted for 96.5–97.3% of the bytes in the 64 quiet H.264
groups and 6.5–8.6% in the 64 moving H.264 groups. The remaining 64
groups were HEVC.

We also ran two full-motion trials with this release. Each of the three
trials passed the live scrub, crash and replay checks. Each published
all 192 expected intervals in order across 48 files, including the group
recovered on restart. All 4,480 pictures per trial matched playback and
no verification queue filled.

| Source timing and content | Archive bytes | Peak PSS (MiB) | Recorder CPU (s) | Max reported verification (ms) |
| --- | ---: | ---: | ---: | ---: |
| Synchronized, alternating | 70,059,332 | 382.3 | 21.34 | 575 |
| Synchronized, motion | 115,840,308 | 399.8 | 29.51 | 650 |
| Staggered, motion | 115,840,308 | 313.6 | 29.45 | 484 |

Codec settings, input content and VM contention affect these numbers.
They cannot isolate the effect of changing decoder thread counts.

[All benchmarks](README.md) · [Recovery and shutdown](../docs/operations.md)
