# Shared decoder input, indexed history and crash recovery

The Linux archive remains opt-in. The verifier still decodes all pictures,
requires the first keyframe, checks timing and starts a fresh demuxer and
codec context for each fragment. Reusing codec state across independent
playback requests could hide missing references. There is one software
decoder implementation in this mode. A worker crash triggers a bounded
retry of the same operation. No alternate engine takes over.

## Measurements

Linux VM, AMD EPYC 9V74, four-CPU quota, 16 GiB, overlay filesystem,
Rust 1.101.0, FFmpeg 7.1.5. Synthetic video only. The baseline sent
compressed pictures over a socket. The revised worker read them from a
shared memory file and reduced timing analysis during stream discovery. All paced sources started together with two-second closed
GOPs and no B-frames. The profile counts are H.264 640×360 at 10 fps,
H.264 1920×1080 at 10 fps and HEVC 1280×720 at 15 fps, in that order.

| Decoder input | Profiles | Seconds per source | Worker CPU seconds | Peak PSS MiB | Max queue | Max sync to commit | Matched frames |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Socket | 22/4/4 | 60 | 123.039 | 975.4 | 46 ms | 1,899 ms | 19,200 |
| Shared file | 22/4/4 | 60 | 119.198 | 985.8 | 195 ms | 2,167 ms | 19,200 |
| Shared file | 28/6/6 | 40 | 115.846 | 1,258.7 | 1,876 ms | 3,533 ms | 17,200 |

The matched 30-source run used 3.1% fewer CPU seconds, with 1.1% higher
sampled memory and a 268 ms longer worst observed verification delay.
Treat the difference as inconclusive. These are single runs on a shared VM,
and short validation jobs overlapped the edges of the 30-source trials.
The timer starts after a complete fragment has been written and synced.
It excludes time to reach a keyframe and storage flush latency. None of
the paced runs filled its queue. Post-run checks compared decoded frame
checksums, presentation timestamps, sizes and durations for the source,
individual reconstructed fragments and whole archives. See the
[archive methodology](archive.md) for cache details and source limitations.

### Decoder work

A mid-run process CPU snapshot put 30.29 of 42.75 sampled CPU seconds
in decoder workers. Previously the parent sent compressed video through
a Unix socket and the worker copied it into a Linux memory file. Now the
parent loads the exact CRC-checked bytes into one reusable memory file.
The worker inherits a read-only view. The socket carries a one-byte
request and a 16-byte response. Only one request is in flight. The parent
resizes the file to the exact request length and waits for a complete
reply before reuse. This removes the payload transfer through the socket.
It still copies the checked bytes into the memory file.

An exploratory 32-byte stream probe produced FFmpeg rate-estimation
warnings on the test files. We dropped that setting. The current reader
bounds initial timing analysis and disables FPS estimation. It validates
actual frame timing against the 90 kHz clock. Startup, format discovery,
and full software decode still cost CPU. No new library was added.

Four additional pairs of full scrubs alternated build order. Each build
checked the same first 20 seconds from each of three archived profiles.
Median CPU time per sweep fell from 4.50 s with the socket to 4.43 s with
the shared file. H.264 medians fell from 0.476 to 0.425 s at 360p and 2.236 to
2.015 s at 1080p. HEVC rose from 1.781 to 2.004 s. All runs reported the
same fragment lists. The small sample and variation make a general speedup
uncertain, particularly on HEVC. Keep the archive experimental.

### Indexed history

The new history query streams ordered start/end pairs from a covering
SQLite index. It merges overlapping and touching entries, clips both
boundaries and explicitly prints gaps. The maximum fragment duration
index bounds how far back a narrow lookup needs to start. The command
retains a single merged interval while scanning. It reads no media.

A synthetic single-camera database had 15,767,999 entries, one per two
seconds across 365 days except for one missing interval. It occupied
1,338,716,160 bytes with these artificial offsets, IDs and checksums.
This is a database benchmark with no video. Each of three invocations
per window had to identify the exact missing two seconds. The medians
include launching a new CLI process. The VM cache was warm and other
validation work ran concurrently.

| Requested range | Median |
| --- | ---: |
| 1 minute | 44.73 ms |
| 1 hour | 50.00 ms |
| 1 day | 59.54 ms |
| 365 days | 4.68 s |

A timeline marked indexed may include media that has since changed or
disappeared. Coverage requires a successful CRC check. Verification also
decodes the media and compares actual bounds with the index. A scrub now
continues after an isolated unreadable or rejected fragment and returns
failure after reporting the remaining good intervals and gaps. A decoder
transport or database failure can still abort the query. Run scrubs in
short windows to bound memory, I/O and the lifetime of SQLite snapshots.

### Crash experiment

The driver used a 16-second H.264 640×360 10 fps source and a seeded
sequence of 12 packet-aligned cuts. It stopped sending before EOF and
killed the supervisor after a chosen minimum acknowledged time. Each
pair used the same source frame count, target acknowledgment time and
archive duration. Input was sent in bursts. The end of the measurement
is the last complete picture supplied to the socket. That includes data
still buffered upstream of the muxer. Each recovered prefix had to
include every previously indexed range and match source playback.

| Keyframe spacing | Frames sent | Committed before recovery | Playable after recovery | Median unknown tail | Largest observed |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2 seconds | 1,327 | 1,000 | 1,180 | 1.35 s | 2.1 s |
| 1 second | 1,327 | 1,100 | 1,250 | 0.55 s | 1.1 s |

All committed frames survived. A shorter source GOP doubled the number
of syncs and independent verification requests per unit of video. It
may change compression or quality. The recorder stream-copies its input
and cannot introduce extra keyframes. No camera settings were changed.
These samples do not bound power-loss exposure or guarantee zero loss.

An additional eight trials with seed 137 checked the committed ranges
after updating the harness to tolerate an unfinished file outside those
ranges. All previously committed footage remained available. Across both
seeds the largest tails observed were 1.2 s for a one-second GOP and
2.1 s for a two-second GOP. Across 16 trials per spacing the medians were
0.65 s and 1.25 s respectively. All 2,740 committed frames survived.
A real outage could be much longer. The
old and new harnesses compare the recovered pictures, timing and packet
sizes. The original also demanded a clean file ending, which a real
interruption can legitimately prevent.

### Accelerated endurance

A separate H.264 160×90 10 fps test sent an hour of synthetic footage
as fast as the worker would accept it. Both versions produced 60 files,
1,800 independently verified two-second fragment entries and 36,000
matching pictures. The driver checked every indexed offset, byte length,
CRC-backed coverage and full-file playback against the source. This
long test did not separately extract every fragment for a second decode.

| Decoder input | CPU seconds | Wall seconds through drain | Full queue events |
| --- | ---: | ---: | ---: |
| Socket | 16.04 | 17.54 | 229 |
| Shared file | 12.74 | 13.06 | 231 |

These long-clock runs overlapped other validation jobs and used a small
frame size. They exercise pressure, rotation and chronological integrity.
They do not simulate a full hour of wall time or a real camera's response
to blocked writes. The synthetic sender can pause. A live-only producer
may lose footage upstream.

### Regression checks

- Failed scrubs previously stopped at the first damaged range. A real
  byte flip now leaves the later intact range visible. Altering the end
  time in SQLite while leaving the video intact also fails the scrub.
- Deleting every MP4 leaves the stale index visible to history. Coverage
  reports the entire query window unknown. Tests also check exact edges,
  partial windows, gaps and time overlaps from a replay.
- Three disposable changes deliberately broke end clipping, stopped a
  scrub at the first bad fragment, or wrote into the shared file at the
  wrong offset. The intended assertions failed.
- The file-size limit, competing SQLite writer and stopped FFmpeg muxer
  exercises still passed. Recovery after the muxer timeout required replay
  by the source. No physical disk exhaustion or power cut was simulated.

## Reproduce

Use the [Linux prerequisites](../docs/archive.md#record-an-archive).
Run performance comparisons sequentially on an idle host for cleaner
timings. The 365-day fixture needs several GiB of free scratch space.
The history driver defaults to seven days.

```sh
cargo build --release --locked --features archive
python3 -B benchmarks/watch.py --counts 22 4 4 --seconds 60 --archive-fragments 30
python3 -B benchmarks/watch.py --counts 28 6 6 --seconds 40 --archive-fragments 30
python3 -B benchmarks/history.py --days 365
python3 -B benchmarks/endurance.py --minutes 60
python3 -B benchmarks/crash_window.py --gop 2
python3 -B benchmarks/crash_window.py --gop 1
python3 -B benchmarks/crash_window.py --seed 137 --trials 4 --gop 2
python3 -B benchmarks/crash_window.py --seed 137 --trials 4 --gop 1
python3 -B benchmarks/archive_faults.py
./scripts/check
cargo test --locked -p argus-recorder
cargo test --release --locked --workspace --all-features
```

[All benchmarks](README.md) · [Timestamp precision](archive-timing.md)
