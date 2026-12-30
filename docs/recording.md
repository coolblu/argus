# Record a stream

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

Start with the [Linux prerequisites](getting-started.md#prerequisites).
Each camera needs a private directory and a consistent clock. For a first
test of the service and viewer, use the [nine-second walkthrough](getting-started.md).

| Command | What it records |
| --- | --- |
| [`demo`](#record-and-play-a-synthetic-stream) | Two MP4 clips with a simulated disconnect. |
| [`record`](#capture-another-test-stream) | One MP4 from a finite stream on stdin. |
| [`watch`](#continuous-recording-on-linux) | Indexed clips from a local source. [Archive mode](archive.md#record-an-archive) groups fragments in a file. |
| [`serve`](service.md) | A per-camera archive with health reporting. |

## Record and play a synthetic stream

This five-second example exercises standalone clips. Use a new output
directory and run the commands from the repository root.

```sh
mkdir -p recordings
cargo run --locked -p argus-recorder -- demo recordings/demo
cargo run --locked -p argus-recorder -- verify recordings/demo 0 5000
```

Open the two MP4s in a video player or use FFplay on a machine with a display.

```sh
ffplay -autoexit recordings/demo/0-2000.mp4
ffplay -autoexit recordings/demo/3000-5000.mp4
```

The demo runs on a synthetic clock at 10 frames per second. It records frames
0–19, cuts the next connection inside a transport packet and reconnects at
frame 30 for another 20 frames. An FFmpeg error during the cut is expected.
The verifier decodes every clip from disk, checks its frame timestamps against
its filename and sends the playable ranges to
[`argus-timeline`](../crates/argus-timeline/src/lib.rs). Both commands should report

```text
unknown 2000..3000 ms
verified 2 clips
```

The missing second is unknown. Argus cannot rule out activity during it.

## Capture another test stream

`record` accepts one finite MPEG-TS connection on stdin. Supply H.264 video at
10 fps with 188-byte transport packets and millisecond-aligned timestamps.
Use one directory per camera and a common timestamp origin across connections.
For example, to send a paced stream through a real pipe, run

```sh
cargo build --locked -p argus-recorder
target=${CARGO_TARGET_DIR:-target}
recorder=$target/debug/argus-recorder
ffmpeg -v error -re -f lavfi -i testsrc2=size=640x360:rate=10:duration=4 \
  -c:v libx264 -bf 0 -g 10 -mpegts_copyts 1 -f mpegts pipe:1 |
  "$recorder" record recordings/second-camera
"$recorder" verify recordings/second-camera 0 4000
```

An isolated Rust worker uses libavformat to copy compressed video into MP4.
It counts 33-bit timestamp wraps before writing packets, including wraps
before the first keyframe. At EOF the recorder runs FFmpeg to check for
continuous frame timing. It publishes a verified clip with a hard link on the
same filesystem, refusing to overwrite an existing clip. A crash can leave a
hidden `.capture-*` directory that contributes no coverage. A later invocation
can record into the same directory. The demo drives reconnects. A standalone
`record` invocation needs its caller to restart the source after a disconnect.

`verify DIR START_MS END_MS` rechecks every MP4 in the directory and reports
gaps in the half-open query window. A damaged clip is excluded and produces
a nonzero exit. Missing coverage alone is a valid query result. This full
decode is an offline integrity check for trusted test inputs.

## Continuous recording on Linux

Run a synthetic end-to-end example with Python 3.11+, FFmpeg with libx264
and libx265, and a local filesystem that supports hard links and locking.
It starts three sources, checks the index and compares the decoded video
with the originals before removing the temporary files. Keep `archive`
enabled so the same executable can still read your first recording.

```sh
cargo build --release --locked -p argus-recorder --features archive
target=${CARGO_TARGET_DIR:-target}
recorder=$target/release/argus-recorder
python3 -B benchmarks/watch.py --binary "$recorder" \
  --directory "$target" --seconds 12 --counts 1 1 1
```

For a persistent recording, run one worker per source. A trusted local
producer listens on a Unix stream socket and sends MPEG-TS on each
connection. In this example, the producer owns `$XDG_RUNTIME_DIR/argus-cam1.sock`
in a private runtime directory. Prefer a single video-only program. Buffered
audio before the first keyframe can [exhaust stream discovery](../benchmarks/recording.md#camera-input-and-recovery).

```sh
"$recorder" watch recordings/cam1 "$XDG_RUNTIME_DIR/argus-cam1.sock"
```

In another terminal, select the same build to check coverage.

```sh
target=${CARGO_TARGET_DIR:-target}
recorder=$target/release/argus-recorder
"$recorder" coverage recordings/cam1 0 10000
```

After [stopping the worker](#load-and-shutdown), use
`"$recorder" recover recordings/cam1` to retry pending verification.

### Timing and segment boundaries

Use a dedicated directory and a shared **source clock** across reconnects.
`watch` expects raw TS with a consistent media timeline. For a source
that restarts its clock, `serve` also supports [explicit UTC origins](inputs.md#source-clocks)
supplied by a trusted producer on each connection. The recorder cannot
infer a camera's clock or compensate for its drift.

Send 188-byte packets, one picture per video PES, a stable video PID
and closed GOPs without B-frames. The fixtures use square pixels,
H.264 at 10 fps or HEVC at 15 fps. Both recording modes
accept constant 10, 15, 25 or 30 fps. Standalone clips require
whole-millisecond boundaries. The Linux fragmented archive also accepts
15000/1001 and 30000/1001 fps at exactly 6,006 and 3,003 ticks per
picture on its 90 kHz clock. Use matching recorder, recovery and playback
builds. Older readers can reject these rates even with the same index
version. Preserve original timing and gaps at the source. A producer
that drops pictures and rewrites the clock can hide upstream losses.
Supply a PTS on every picture and matching DTS when present. Each
connection counts its own 33-bit wraps. [Start a new clock mapping](inputs.md#source-clocks)
on resets or long jumps.

The worker copies the first video stream, targeting two seconds per cut
at keyframes. Standalone `watch` can wait two more keyframes for a whole
millisecond boundary at 15 or 30 fps. Choose regularly spaced closed
keyframes and whole-millisecond starts and ends for this format. A
standalone clip with a fractional boundary stays unindexed. Use the
archive for exact ticks. Each closed clip must decode independently with contiguous
timestamps. The verifier passes decoded frames by reference inside FFmpeg
using `wrapped_avframe`. The benchmark separately compares pixel checksums.
Set `--segment-seconds 8` to experiment with fewer files and decoder starts.
Longer cuts delay searchable coverage and leave more footage in the open
file at risk in a crash. Keep the two-second default for short recovery windows.

### Disconnects and incomplete pictures

The worker retries disconnected or idle sources with a delay of 100 ms to
5 s. The default idle threshold is `--idle-ms 10000`. On idle timeout,
EOF or graceful stop, it attempts a bounded drain of the valid prefix.
Loss of packet sync ends the connection. An empty reconnect starts no muxer.

A transport error on the selected video stream can end a movie
without ending the connection. With an established clock the worker
can resume in a new file at a clean keyframe. Check verified coverage.
A damaged start, an ambiguous counter jump or a displaced parser
warning can also exclude intact pictures. Finite `record` fails
when it detects a transport error on the selected video.

Declare the PES size when possible (FFmpeg `-omit_video_pes_length 0`).
The pump holds one unfinished, explicitly sized video PES for up to
357 transport packets.
Interleaved tables, stuffing, adaptation-only packets and other streams
count toward this limit without contributing video bytes. The complete
span goes to the muxer in order as soon as the picture is complete.
On a cutoff the pump excludes the unfinished video, reports the error
and forwards the other packet IDs. A new video start ends the previous
guard. Unsized packets, split PES headers, concurrent video starts and
spans that cannot fit still rely on the demuxer. Damage can cost the open clip.
[An unsized HEVC example](../benchmarks/recording.md#camera-input-and-recovery)
produced a wrong final picture with no decoder error. Require trusted
producer framing before relying on an interrupted tail.

### Load and shutdown

`--queue 8` bounds pending verification jobs per worker. A full queue
logs a warning and blocks reads for that source. Producers that cannot
pause may lose video. The worker logs verification delays of at least
two seconds. Send SIGINT or SIGTERM to the supervisor alone. It samples
the number of bytes queued on the input socket once, attempts to
forward that many bytes, closes the muxer's input and waits for
queued verification. A write or close timeout can lose the unsaved
tail. Inspect the exit status and verify the final interval.
A sender can keep running without extending the drain. Bytes arriving
later, a signal to the entire process group, SIGKILL or power loss can
still leave an unknown tail. An idle connection may have no video.

`--reserve-mib 512` pauses capture below the free-space threshold and
retries. It is a sampled safeguard. Concurrent writes can still exhaust
storage. A publishing or index I/O failure stops the worker for operator
attention. There is no automatic eviction. Monitor free bytes and inodes.

### Find and recover clips

New `watch` clips use the start hour on the source clock. For example,
`hour-000000/3596000-3602000.mp4` spans the first hour boundary.
`coverage` prints paths relative to the camera directory. Prior flat
recordings stay in place. `verify` scrubs both layouts.

`coverage` reads overlapping verified clips from `coverage.sqlite` and
excludes missing or changed files using filesystem identity, size and
modification time. A gap means **unknown**, including pending validation.
Metadata checks cannot rule out silent corruption. Use `verify` for a
fresh decode. Standalone `record` and `demo` outputs have no index.

On startup or `recover`, the worker rechecks `.capture-watch/*.ready`
including a hard link left before an interrupted index commit.
Unconfirmed `.part` and invalid or conflicting `.rejected` files stay
private for inspection. Recovery requires the original index and staging
directory to preserve prior history. Power-loss durability is untested.

## Build dependencies

The Unix worker uses rusqlite (MIT) with bundled SQLite (public domain) for
local transactions and range queries, rustix (MIT or Apache-2.0) for free
space, socket readiness and nonblocking pipe reads, and signal-hook (MIT or Apache-2.0) for
shutdown flags. SQLite adds a native build step and local database writes.
No database service is required.

[All guides](README.md) · [Source formats and clocks](inputs.md) · [Archive queries](archive.md)
