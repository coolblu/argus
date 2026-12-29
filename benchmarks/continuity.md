# Live recording during integrity checks

The archive remains opt-in. All trials used local synthetic streams,
Linux on a shared AMD EPYC 9V74 VM with a four-CPU quota, 16 GiB RAM,
overlay storage, Rust 1.101.0 and FFmpeg 7.1.5. No accelerator, remote
camera, private footage or physical disk was involved.

## HEVC investigation

Once per round, each build scrubbed the same 20 seconds from an archived
1280×720 HEVC 15 fps source. Six rounds rotated the sequence, reversed
adjacent pairs, pinned all processes to one CPU, and covered all three
20-second windows twice. Each invocation independently decoded ten
fragments and returned exactly the same indexed ranges as its peers.
Times include the process and its decoder.

| Build | Median CPU s | Mean CPU s | Minimum to maximum |
| --- | ---: | ---: | ---: |
| Socket transfer | 2.053 | 2.054 | 1.797–2.335 |
| Shared file, default discovery | 1.927 | 1.948 | 1.726–2.282 |
| Shared file, bounded discovery | 1.999 | 2.014 | 1.689–2.460 |

The [earlier HEVC slowdown](history.md#decoder-work) of 12.5% did not
reproduce. With bounded discovery, median CPU time was 2.6% below the
socket baseline, within the observed variability. The intermediate build
used the shared file with FFmpeg's default timing discovery.
The samples give no clear reason to change codec parameters or maintain
a second HEVC configuration. The production decoder code is unchanged.
This trial did not explore different encoders, open GOPs or B-frames.

## SQLite and live footage

A previously running verification held a SQLite read transaction for
the full media scan. Stopping it just after its first output and recording
four more fragments reproduced a busy TRUNCATE checkpoint with 36 WAL
pages. The writer continued to commit. The risk was sustained WAL growth.

Coverage and verification now fetch 64 rows at a time in index order,
including start, end, archive ID and byte offset. This avoids skipping
different recordings with identical times. The query releases its read
transaction before media I/O, FFmpeg calls or printing. The cursor advances
even on damaged or duplicate rows. A page contains index metadata only.
The code retains merged intervals to report gaps after the media list,
so memory scales with disjoint ranges. No database migration is needed.

A second regression showed a paused reader following later appends into a
future-ended window. The first lookup now captures the last eligible key
and longest duration together. Subsequent pages stop at that key. A
paused reader over 140 seconds followed by eight new seconds must
report the latter interval unknown. A fresh coverage query must show
all 148 seconds after commit. The checkpoint must truncate to zero pages
even while the first reader is stopped. A separate test places two
distinct recordings with the same time on opposite sides of a page cut.

The scan is bounded, without a single database snapshot spanning the
whole scrub. A newly backfilled interval before the cursor may be missed.
A backfill between the cursor and the upper key can appear. For a
definitive export, repeat queries over a settled source window. Index-only
history still uses a single read transaction. No command authenticates
evidence or proves that the camera clock reflects wall time.

## Shutdown and the outstanding tail

A paused supervisor received eight seconds of transport data before
SIGTERM. The original pump could exit with all eight seconds unknown.
It now reads the queued byte count once, finishes those bytes, reports
partial transport packets and closes FFmpeg input. This avoids waiting
for a live sender to disconnect. Signals should go to the supervisor
alone. Stopping an entire process group can terminate FFmpeg too early.

If an active stream sent complete packets and FFmpeg rejects them,
the worker returns failure even when termination was requested. A
connection stopped before its first complete packet can close quietly.
A separate race occurred when a shutdown signal arrived just after a
storage-reserve warning. The worker now distinguishes a retry before
connecting from failure during an active session. It retains the error
from an active session and drains earlier jobs before returning.

Twelve pairs of burst trials used the same seed, source frame counts,
acknowledgment thresholds and rotation points. Input was a 640×360
H.264 stream at 10 fps with closed two-second GOPs. Each trial left
the socket open and signaled the supervisor. The driver decoded every
reported range and compared it with the corresponding source pictures,
timestamps, sizes and durations. Graceful trials also required all
coverage to be available before manual recovery.

| Stop | Frames supplied | Committed at exit | Playable after recovery | Median unknown tail | Maximum observed |
| --- | ---: | ---: | ---: | ---: | ---: |
| SIGTERM | 1,327 | 1,327 | 1,327 | 0 s | 0 s |
| SIGKILL | 1,327 | 1,000 | 1,180 | 1.35 s | 2.1 s |

SIGKILL prevented the drain. No committed frame was lost, but 147
socket-supplied frames were unavailable after recovery. This repeats
the [earlier two-second GOP result](history.md). No improvement
in sudden process death or power-loss durability is claimed. For live-only
sources, prefer a short closed GOP where the device supports one and
test its quality and bitrate. Preserve independent recording. For sources
with replay, measure time to backfill before relying on that capability.

## Recording budget before adding inference

One paced trial used 16 H.264 640×360 10 fps, four H.264 1920×1080
10 fps and two HEVC 1280×720 15 fps sources. The producers repeated
a four-second synthetic pattern with advancing timestamps, staggering
connection times across two seconds. Each sent 200 seconds over local
Unix sockets. The aggregate input was 880,676,600 bytes, about 35.2 Mb/s.
Actual camera bitrates and network overhead will vary.

Six Linux procfs samples at 20-second intervals covered 100 seconds of
the live trial. Each counted the supervisor, muxer and decoder of each
source, excluding independent scrubs and synthetic producers. CPU is
the change in total user and system time divided by elapsed wall time.
Peak memory is the highest sampled profile total divided by source count.
These averages can obscure individual peaks.

| Profile | Mean CPU cores per source | Peak sampled PSS per source |
| --- | ---: | ---: |
| 360p H.264 | 0.023 | 25.9 MiB |
| 1080p H.264 | 0.109 | 30.7 MiB |
| 720p HEVC | 0.113 | 29.4 MiB |

The workers averaged 1.03 cores across those samples. Codec, dimensions,
frame rate and pattern all changed across profiles. These numbers do
not isolate the cost of any single variable.

### Concurrent playback checks

The first trial used staggered starts, 30 fragments per file and a
132-second live scrub per profile. It exercised the initial page release
and drain changes before adding the upper key and refining shutdown
errors. Its live windows ended in already committed video. The second
trial used the final build with 22 SD H.264, four HD H.264 and four
HEVC sources. It synchronized starts and rotated every ten fragments.
It scrubbed 16 seconds per profile during capture.

Each run verified one source per profile in sequence while recording
continued, then checked those results against the same ranges in the
final coverage. Worker CPU and PSS exclude the separate scrubs. CPU is
total CPU seconds divided by source duration, including startup and
drain. Peak delays begin after a fragment is synced. They exclude
keyframe wait, muxing, network time and storage flush latency.

| Sources | Duration | Worker cores | Scrub CPU seconds | Peak worker PSS | Peak queue wait | Max sync to commit | Queue full events | MP4s | Matching frames |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 22 | 200 s | 1.20 | 25.86 | 683.1 MiB | 20 ms | 1256 ms | 0 | 88 | 46,000 |
| 30 | 40 s | 2.32 | 3.68 | 952.6 MiB | 1300 ms | 2371 ms | 0 | 60 | 12,800 |

The driver reconstructed every indexed fragment and compared it with
whole-file playback and the original source using FFmpeg frame checksums,
presentation times, sizes and durations. Byte-identical content shared a
decode cache during post-run comparison. The fixtures loop four seconds
of imagery with advancing timestamps. No private footage was used.
These runs cover multiple file rotations and synchronized bursts. Neither
is a multi-day soak, a hardware throughput rating or a live camera test.

### Proposed admission limits for future VM experiments

These are test thresholds for a four-CPU VM, not hardware sizing or
implemented scheduling rules.

The synchronized 30-source test used 2.32 core equivalents for recording
and another 0.09 averaged over the run for its scrubs. That leaves only
about 0.38 core equivalents under the proposed budget below. The slowest
synthetic send finished 1.15 s late, compared with 0.169 s in the
staggered test. The sender could wait for the receiver. A live camera
may drop data instead. Keep general-purpose AI workloads out of the
capture path and measure co-scheduled load before admitting them.

- Keep 30% of CPU capacity free for bursts and recovery. This leaves
  2.8 core equivalents across capture, verification, scrubs and future
  analytics. Measure CPU consumed per second over the whole worker tree.
  Use the higher of a representative trial and a measured busy period.
- Protect recording first. Initially allow one low-priority background
  scrub at a time, counting it against the same CPU budget. Postpone
  analytics when a queue fills, a verification wait exceeds the source
  GOP, or disk headroom is low. Drain recording work before resuming.
  Keep frame-by-frame verification intact even under pressure.
- Use 2 GiB as a recorder PSS warning threshold for these fixtures.
  The earlier 40-source run reached about 1.23 GiB sampled PSS. This
  warning level is not a safe memory cap. Short peaks, file cache and
  larger fragments can raise total RAM use. Observe system pressure
  separately. No inference model or VRAM capacity was tested.
- The [synchronized 30- and 40-source trials](history.md#measurements) used about 1.99 and
  2.90 CPU seconds per second of source time. The latter already
  exceeds the proposed 2.8 target before adding vision models.
  Do not extrapolate a production camera count from the lightest mix.

### Failure-oriented checks

The tests first reproduced the blocked checkpoint, missing queued tail,
a moving query end and a muxer failure reported as a successful stop.
The storage-reserve test exposed a race while waiting for space. All
passed after the fixes. In a disposable copy, using only timestamps
to advance to the next page skipped one of the recordings at
126000–128000 ms. The new overlap test caught that specific error.

## Reproduction

Use the [Linux build guide](../docs/archive.md#record-an-archive).
Each comparison binary should be a release build with the archive feature.
The decoder trial takes a 60-second HEVC archive with two-second starts
at zero. The three archived clips in the previous VM package include the
HEVC fixture. The intermediate shared-file build is optional for a
two-version comparison. Run the benchmarks separately.

```sh
cargo build --release --locked --features archive
python3 -B benchmarks/decoder_cost.py path/to/hevc path/to/v36 path/to/v37
python3 -B benchmarks/watch.py --counts 16 4 2 --stagger --seconds 200 \
  --archive-fragments 30 --scrub-seconds 132
python3 -B benchmarks/watch.py --counts 22 4 4 --seconds 40 \
  --archive-fragments 10 --scrub-seconds 16
python3 -B benchmarks/crash_window.py --graceful
python3 -B benchmarks/crash_window.py
python3 -B benchmarks/archive_faults.py
./scripts/check
cargo test --locked -p argus-recorder
cargo test --release --locked --workspace --all-features
```

[All benchmarks](README.md) · [Per-camera isolation](camera-isolation.md)
