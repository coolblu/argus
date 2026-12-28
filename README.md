# Argus

Argus is a local-first video intelligence project written in Rust. The recorder
archives video from trusted local producers, checks playback and reports
gaps on a per-camera timeline. Its Debian service is validated with synthetic
feeds. An optional Rust worker pulls qualified direct RTSP video. The
recorder can request and verify missed footage from a private history
provider. A mobile viewer plays verified H.264 archive snapshots in
English and Vietnamese. Vendor login, device qualification, real history
providers, production inference and live camera viewing are still pending.

- [Record, reconnect and check playback](docs/debian.md#first-local-run) without a camera or service installation.
- [Open a private archive on iPhone](docs/phone.md) and review clips and gaps.
- [Run an isolated Debian recorder](docs/debian.md) and check its storage and readiness.
- [Inspect and import a completed MP4](docs/clip-import.md) on its own relative timeline.
- [Consume verified pictures](docs/analysis.md) and resume unfinished analysis per camera.
- [Choose a source format](docs/debian.md#picture-and-packet-inputs) and [inspect the VM loss tests](benchmarks/phase49.md).
- [Check direct streaming and automatic gap recovery](docs/direct.md) in a VM.
- [Compare camera integration paths](docs/camera-research.md) and outstanding device tests.
- [Reproduce the Vivint and HomeBase 3 comparisons](benchmarks/adapters/README.md).

## Record and play a synthetic stream

Install [rustup](https://rustup.rs/) and FFmpeg with the `libx264` encoder.
The recorder uses FFmpeg libraries even in the default build. On Debian 13
install `build-essential ffmpeg pkg-config libclang-dev libavcodec-dev
libavformat-dev libavutil-dev`. Run these commands from the repository root
with a new output directory for each demo.

```sh
cargo run --locked -p argus-recorder -- demo recordings
cargo run --locked -p argus-recorder -- verify recordings 0 5000
```

Open the two MP4s in a video player or use FFplay on a machine with a display.

```sh
ffplay -autoexit recordings/0-2000.mp4
ffplay -autoexit recordings/3000-5000.mp4
```

The demo runs on a synthetic clock at 10 frames per second. It records frames
0–19, cuts the next connection inside a transport packet and reconnects at
frame 30 for another 20 frames. An FFmpeg error during the cut is expected.
The verifier decodes every clip from disk, checks its frame timestamps against
its filename and sends the playable ranges to
[`argus-timeline`](crates/argus-timeline/src/lib.rs). Both commands should report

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
ffmpeg -v error -re -f lavfi -i testsrc2=size=640x360:rate=10:duration=4 \
  -c:v libx264 -bf 0 -g 10 -mpegts_copyts 1 -f mpegts pipe:1 |
  target/debug/argus-recorder record recordings/second-camera
target/debug/argus-recorder verify recordings/second-camera 0 4000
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
with the originals before removing the temporary files.

```sh
cargo build --release --locked -p argus-recorder
python3 -B benchmarks/watch.py --seconds 12 --counts 1 1 1
```

For a persistent recording, run one worker per source. A trusted local
producer listens on a Unix stream socket and sends MPEG-TS on each
connection. Prefer a single video-only program. Buffered
audio before the first keyframe can [exhaust stream discovery](benchmarks/phase47.md#video-only-ingest).

```sh
target/release/argus-recorder watch recordings/cam1 /tmp/argus-cam1.sock
# In another terminal
target/release/argus-recorder coverage recordings/cam1 0 10000
# After stopping the worker, to retry pending verification manually
target/release/argus-recorder recover recordings/cam1
```

- Use a dedicated directory and a shared **source clock** across reconnects.
  `watch` expects raw TS with a consistent media timeline. For a source
  that restarts its clock, `serve` also supports [explicit UTC origins](docs/debian.md#source-clocks)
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
  connection counts its own 33-bit wraps. [Start a new clock mapping](docs/debian.md#source-clocks)
  on resets or long jumps.
- The worker copies the first video stream, targeting two seconds per cut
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
- The worker retries disconnected or idle sources with a delay of 100 ms to
  5 s. The default idle threshold is `--idle-ms 10000`. On idle timeout,
  EOF or graceful stop, it attempts a bounded drain of the valid prefix.
  Loss of packet sync ends the connection. An empty reconnect starts no muxer.
- A transport error on the selected video stream can end a movie
  without ending the connection. With an established clock the worker
  can resume in a new file at a clean keyframe. Check verified coverage.
  A damaged start, an ambiguous counter jump or a displaced parser
  warning can also exclude intact pictures. Finite `record` fails
  when it detects a transport error on the selected video.
- Declare the PES size when possible (FFmpeg `-omit_video_pes_length 0`).
  The pump holds one unfinished, explicitly sized video PES for up to
  357 transport packets.
  Interleaved tables, stuffing, adaptation-only packets and other streams
  count toward this limit without contributing video bytes. The complete
  span goes to the muxer in order as soon as the picture is complete.
  On a cutoff the pump excludes the unfinished video, reports the error
  and forwards the other packet IDs. A new video start ends the previous
  guard. Unsized packets, split PES headers, concurrent video starts and
  spans that cannot fit still rely on the demuxer. Damage can cost the open clip.
  [An unsized HEVC example](benchmarks/phase48.md#transport-boundaries)
  produced a wrong final picture with no decoder error. Require trusted
  producer framing before relying on an interrupted tail.
- `--queue 8` bounds pending verification jobs per worker. A full queue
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
- `--reserve-mib 512` pauses capture below the free-space threshold and
  retries. It is a sampled safeguard. Concurrent writes can still exhaust
  storage. A publishing or index I/O failure stops the worker for operator
  attention. There is no automatic eviction. Monitor free bytes and inodes.
- New `watch` clips use the start hour on the source clock. For example,
  `hour-000000/3596000-3602000.mp4` spans the first hour boundary.
  `coverage` prints paths relative to the camera directory. Prior flat
  recordings stay in place. `verify` scrubs both layouts.
- `coverage` reads overlapping verified clips from `coverage.sqlite` and
  excludes missing or changed files using filesystem identity, size and
  modification time. A gap means **unknown**, including pending validation.
  Metadata checks cannot rule out silent corruption. Use `verify` for a
  fresh decode. Standalone `record` and `demo` outputs have no index.
- On startup or `recover`, the worker rechecks `.capture-watch/*.ready`
  including a hard link left before an interrupted index commit.
  Unconfirmed `.part` and invalid or conflicting `.rejected` files stay
  private for inspection. Recovery requires the original index and staging
  directory to preserve prior history. Power-loss durability is untested.

The Unix worker uses rusqlite (MIT) with bundled SQLite (public domain) for
local transactions and range queries, rustix (MIT or Apache-2.0) for free
space, socket readiness and nonblocking pipe reads, and signal-hook (MIT or Apache-2.0) for
shutdown flags. SQLite adds a native build step and local database writes.
No database service is required.

## Experimental Linux archive

The optional `archive` feature keeps a Rust verification process alive per
camera. Rust reads the movie header, checks the sample table and validates
each length-prefixed H.264 or HEVC unit. A fresh libavcodec context
reconstructs each group from independently owned packets. Small H.264 groups
dominated by their opener use one thread. Other groups retain two frame
threads. The [scheduling measurements](benchmarks/recorder.md) describe
the thresholds and results. Use
Linux with procfs, a local filesystem supporting hard links and SQLite WAL,
and a fresh camera directory.

The optional [compact build](benchmarks/compact.md) links a reduced
FFmpeg and [checks H.264 and HEVC slice termination](benchmarks/native-decoding.md).
It requires manual security updates. Normal builds use system libraries
and can accept damaged pictures from either codec even with strict decoding.

```sh
cargo build --release --locked --features archive
target/release/argus-recorder watch recordings/a1 /tmp/argus-cam1.sock --archive-fragments 30
# In another terminal
target/release/argus-recorder history recordings/a1 0 10000
target/release/argus-recorder coverage recordings/a1 0 10000
target/release/argus-recorder verify recordings/a1 0 10000
```

The source controls the keyframe spacing. A closed GOP every two seconds
gives roughly a minute per 30-fragment file. `--segment-seconds` applies
only to the original clip mode. Keep one source clock across reconnects.
The supported fixtures use H.264 and HEVC video without B-frames. A
synthetic H.264/AAC test verifies that only the video track is archived.
Use this mode for trusted synthetic media while fault testing continues.

The verifier commits each successful fragment separately. A subsequent
index failure leaves that prefix searchable. This adds SQLite writes when
verification falls behind. New archives use 1 KiB SQLite pages to reduce
WAL traffic. Existing indexes retain their page size. Recovery still
requires readable media and the matching index. If an archive has MP4
or pending files but no usable index, preserve the directory and restore
a matching backup. Recreating a blank database could mix clock domains.

Archive verification checks the origin in the MP4 edit list, the fragment
decode time, the effective sample durations, sample count and payload
length on the same bytes sent to the decoder. A nominal duration inferred
by FFmpeg cannot override a contradictory final sample. The first picture
must agree with the declared origin and decode time to the tick.
Keep the recorder's single-track fragmented layout, fixed cadence and
independently decodable keyframes. This parser only handles that profile.
Archive verification rejects decoder-reported concealment and missing
references. Some altered bitstreams decode without reporting any error.
An encoder-supplied decoded-picture checksum can catch additional damage
in HEVC. Stored CRC32 checks for changes since recording. None of these
checks establish the identity of the sender.

Choose a command according to the evidence you need.

| Command | What it checks | Intended use |
| --- | --- | --- |
| `history` | Only SQLite entries | Browse a timeline quickly. `indexed` spans can include missing or changed video. |
| `coverage` | The bytes of each selected fragment against its stored CRC32 | Find accessible ranges before playback. |
| `verify` | CRC32 plus independent decoding and frame timing | Scrub stored footage. Returns a failure on damage and continues past isolated bad fragments. |

`history` merges touching or overlapping intervals and clips them to the
requested window. Its output cannot establish current playback availability.
All three commands print gaps as `unknown`. Missing footage says nothing
about activity. Use one camera directory and its own source clock per query.

For repeated archive lookups, keep one read-only session open per camera
and command. `history`, `coverage` and `verify` accept `DIR --stdin`.
Send one `START_MS END_MS` pair per line. Successful replies end with `done`.
A damaged fragment produces a gap in `coverage`. A damaged scrub makes
`verify` exit with an error before `done`, even if it printed other ranges.
Each request rechecks the selected evidence at the chosen level. A warm
scrub reuses the worker process. It skips a second decode only after
matching a same-time copy byte for byte to a verified fragment in that
request. Each distinct fragment must decode independently.

A request must fit in 64 bytes including its newline. End input to close
the session. A malformed request or database error stops the command.
Discard a partial reply if the process exits before `done`. Each request
queries the current index. Versions 0–2 require an
[offline archive migration](docs/debian.md#upgrade-a-millisecond-archive)
before this reader or writer can use them. `recover` only reconciles
pending files on a compatible archive.

```sh
printf '0 2000\n2000 10000\n' | target/release/argus-recorder history recordings/a1 --stdin
```

`coverage` and `verify` print `fragment PATH INIT OFFSET LENGTH START_MS END_MS`.
To play one independently, concatenate the first `INIT` bytes of the file
with `LENGTH` bytes at `OFFSET`. Only the listed byte ranges are verified.
Growing files and leftover bytes after a failed write can contain
unverified material. Directory listings cannot establish playback coverage.

For exact boundaries, put `--ticks90k` immediately after `DIR`. This applies
to `history`, `coverage`, `verify` and `review` in one-shot and `--stdin` mode.
One millisecond is 90 ticks. Use decimal integers through 9223372036854775807
ticks, including for Unix time. Preserve these as integers in clients.

```sh
target/release/argus-recorder history recordings/a1 --ticks90k 0 522000
printf '0 522000\n' | target/release/argus-recorder verify recordings/a1 --ticks90k --stdin
```

- Exact ranges end in `ticks90k`. Exact media rows read
  `fragment90k PATH INIT OFFSET LENGTH START END`. Use the original fragment
  endpoints for review even when querying only a part of the fragment.
- Millisecond history reports only whole milliseconds backed by the union of
  indexed ranges. Adjacent partial milliseconds merge before projection.
  If an entire millisecond cannot be established it remains unknown.
- Millisecond `coverage` and `verify` fail when an eligible result cannot
  express both endpoints exactly. Discard partial output and repeat in ticks.
  A millisecond review key never rounds to a nearby fragment.
- Commit notices remain best effort. Whole-millisecond notices keep their
  format. Other notices carry `PATH OFFSET START END ticks90k`. Use the
  camera index for reconciliation.

Archive media checks stream bytes in 16 KiB chunks, comparing same-time
replays byte for byte before collapsing identical copies. Checks retain
up to 64 representatives for the current interval in query order. A copy
of an evicted recording may be listed and decoded again. The decoder
receives a complete checked fragment through a private Linux memory file.
A failed comparison against a vanished earlier copy leaves the intact
copy visible and fails a scrub.

Media queries read up to 64 index entries at a time and release
SQLite before opening media, decoding or printing results. Each request
takes its upper time key and latest commit ID together. Footage committed
after that point, including earlier footage restored during recovery,
becomes eligible on the next request. This fixes the set of entries for
an append-only archive. Files can still change or disappear during reads.
A broad scrub still reads all selected bytes.
The index-only `history` command copies the matching disjoint ranges
to a connection-local SQLite temp table before writing to stdout. Very
fragmented replies can require temporary disk space. Checksums
detect accidental changes and provide no authentication. `recover` and
startup inspect pending files, preserve incomplete tails for inspection
and verify complete fragments missing from the index. A lost worker or
an ambiguous codec error gets one fresh decoder on the same checked
bytes. Two lost replies leave the file pending and stop this camera.
Two ambiguous replies also keep it pending, while later groups can
still commit. Look for `event=decode_unresolved` and check coverage.
The next startup or `recover` revisits unindexed groups. A persistent
codec error can therefore add work at each restart. No recovery command
can reconstruct a lost database.
There is no automatic retention or deletion policy.

## Review an exact archive interval

Use the `START_MS` and `END_MS` of one fragment from `coverage` for
`argus-recorder review DIR START_MS END_MS`. This Linux archive command
returns private **binary video data**. Pipe it into a consumer such as
[the home benchmark](benchmarks/home.py). It works even if preview
sampling was off at capture time.

The reader checks the stored checksums, compares same-interval replays
byte for byte, decodes the entire fragment and verifies its timing before
returning the adaptive selection at native resolution. `review DIR
--ticks90k START END` uses the exact fragment key, a `frames90k` header
and original 90 kHz PTS in place of the millisecond fields below. Missing, damaged
or conflicting same-time copies fail the request. Each picture must use
the same even dimensions and 8-bit planar YUV 4:2:0. The selector runs
again with the reader's current algorithm, so pin the same recorder build
for an exact replay of earlier sample decisions.

- Read one ASCII line `frames N WIDTH HEIGHT` with a trailing newline.
  For each of the one or two pictures, read an unsigned little-endian
  64-bit source timestamp in milliseconds, rounded down, followed by
  `WIDTH * HEIGHT * 3 / 2` bytes of packed I420 in Y, U, V plane order.
- Check the exit status for a single request. With `review DIR --stdin`,
  use the same line requests as `verify`. Read exactly the stated payload
  before consuming the `done` line. Discard partial replies on any error.
  Close stdin to finish. Treat failed intervals as unknown.

The software decoder requests checksum verification when the codec
and stream support it. A clean decode cannot establish that the camera
sent intact pixels before Argus computed the archive checksum.

## Experimental preview sampling

The Linux `archive` feature includes a separate, opt-in scheduler. For
trusted fixtures, start `argus-recorder schedule PRIVATE_DIR COUNT` with
a fresh, owner-only directory on a trusted local filesystem. After the
`ready` line, add `--sample-socket PRIVATE_DIR/0.sock` to the first
`watch --archive-fragments N` command, then use `1.sock` and so on.
Treat the directory and the consumer's output as private video. Stop
the senders before disposing of the directory. Existing socket names
are never unlinked automatically, even after a crash.

Send one byte `0x01` on the scheduler's stdin per request. Read the
complete reply before asking again. Each reply contains three little-endian
64-bit unsigned integers (camera number, pictures replaced in its slot
since last service, picture timestamp rounded down to ms), then 86,400
bytes of 320×180 I420. Close stdin to finish. See [the load test](benchmarks/sample_load.py)
for a consumer.

Choose at most one preview option per archive worker. `--sample-socket`
selects the opening picture. `--adaptive-socket PRIVATE_DIR/0.sock` selects
one or two pictures from each independently decoded fragment using changes
in local brightness averages on an 80×45 grid. It compares against
the previous picture and checks for gradual local changes since the
opening picture. A second nearby-in-time arrival can qualify in a
different area. Two qualifying changes displace the opener.
A pair travels in one nonblocking datagram. Each picture still requires
its own consumer request. The scheduler rotates among the first pictures
of waiting fragments before rotating among second pictures. Sustained
overload can starve second pictures.
A newer fragment can replace either or both pending pictures. Receiver
downtime, full buffers and unsupported formats can lose previews. On clean
shutdown `sent` and `skipped` count fragments and `pairs` counts successful
two-picture sends. Delivery can precede the database commit. Never use
previews to establish coverage or decide which recordings to discard.

For committed native pictures, use the [per-camera analysis feed](docs/analysis.md).
It reuses the verification decode from `serve` and reconciles incomplete
work against the camera's own archive. Keep the model's outputs separate
from recorder coverage.

See [Phase 4.9 home video ingest](benchmarks/phase49.md),
[Phase 4.8 exact timing and per-camera recovery](benchmarks/phase48.md),
[Phase 4.7 clocks, integrity and retention](benchmarks/phase47.md),
[Phase 4.6 service and transport tests](benchmarks/phase46.md),
[Phase 4.5 home capture, replay and detection tests](benchmarks/phase45.md),
[Phase 4.4 verification sessions and missed detections](benchmarks/phase44.md),
[Phase 4.3 measurements and the optional FFmpeg build](benchmarks/phase43.md),
[Phase 4.2 measurements](benchmarks/phase42.md),
[Phase 4.1 measurements](benchmarks/phase41.md),
[Phase 4 detector and recording experiments](benchmarks/vision.md),
[Phase 3.8 VM results](benchmarks/continuity.md),
[Phase 3.7 VM results](benchmarks/history.md) and the
[original archive experiments](benchmarks/archive.md) for measurements,
build costs, recovery assumptions and outstanding risks.

## Run the checks

```sh
./scripts/check
```

The full suite needs the Linux archive build prerequisites above. Rustup
installs the pinned compiler, rustfmt and Clippy on first use.
[The independent CI job](docs/ci.md) also checks the lockfile against
RustSec and runs the commissioning, loopback RTSP and
[vision tests](benchmarks/README.md#setup) without downloading
model weights. The [recording tests](crates/argus-recorder/tests/recording.rs)
require FFmpeg and FFprobe and run without a display, camera, credentials, inference, GPU
or network service. They compare decoded pictures against an uninterrupted
source and exercise corruption, collisions and process termination. Run
`cargo test -p argus-recorder` or `cargo test -p argus-timeline` while iterating.

See [CONTRIBUTING.md](CONTRIBUTING.md) for change and review rules.
No project license has been selected.

See the [media benchmark guide](benchmarks/README.md) for the optional
synthetic workloads, failure experiments and Phase 3 architecture review.
