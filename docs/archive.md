# Query and verify an archive

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

The Linux `archive` feature stores video in fragmented MP4 files and
indexes verified intervals in SQLite. Each query covers **one camera** and
a half-open interval. A query from `0` to `9000` includes time zero and
excludes the endpoint at nine seconds.

[Queries](#choose-a-check) · [Exact timestamps](#exact-timestamps) ·
[Recording](#record-an-archive) · [Recovery](#recovery)

## Choose a check

| Command | What it checks |
| --- | --- |
| `history` | Reads only the SQLite index for quick browsing. Files may have changed or disappeared. |
| `coverage` | Compares the selected bytes with their stored CRC32 before playback. |
| `verify` | Checks CRC32, decodes video and checks frame timing. A one-shot scrub continues past isolated bad fragments and exits with an error on damage. |

`history` merges touching or overlapping intervals and clips them to the
requested window. An `indexed` range records what passed verification when
it was written. Use `coverage` or `verify` to check the files again.

All three commands print gaps as `unknown`. Missing footage says nothing
about activity. Use one camera directory and its own source clock per query.

Try all three commands on the [first recording](getting-started.md).
Each should report the same gap, `unknown 4000..5000 ms`.

```sh
target=${CARGO_TARGET_DIR:-target}
recorder=$target/release/argus-recorder
camera=./recordings/smoke/fixture
"$recorder" history "$camera" 0 9000
"$recorder" coverage "$camera" 0 9000
"$recorder" verify "$camera" 0 9000
```

`coverage` and `verify` print `fragment PATH INIT OFFSET LENGTH START_MS END_MS`.
To play one independently, concatenate the first `INIT` bytes of the file
with `LENGTH` bytes at `OFFSET`. Only the listed byte ranges are verified.
Growing files and leftover bytes after a failed write can contain
unverified material. Directory listings cannot establish playback coverage.

### Repeated queries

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
[offline archive migration](operations.md#upgrade-a-millisecond-archive)
before this reader or writer can use them. `recover` only reconciles
pending files on a compatible archive.

```sh
printf '0 2000\n2000 9000\n' | "$recorder" history "$camera" --stdin
```

## Exact timestamps

For exact boundaries, put `--ticks90k` immediately after `DIR`. This applies
to `history`, `coverage`, `verify` and `review` in one-shot and `--stdin` mode.
One millisecond is 90 ticks. Use decimal integers through 9223372036854775807
ticks, including for Unix time. Preserve these as integers in clients.

```sh
"$recorder" history "$camera" --ticks90k 0 522000
printf '0 522000\n' | "$recorder" verify "$camera" --ticks90k --stdin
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

Use [`review`](analysis.md#review-an-exact-archive-interval) to replay selected pictures at the original resolution.

## Record an archive

Install the [build prerequisites](getting-started.md#prerequisites) and
use Linux with procfs, a local filesystem supporting hard links and
SQLite WAL, and a fresh camera directory. Start a [trusted local producer](recording.md#continuous-recording-on-linux)
on the socket before running `watch`.

```sh
cargo build --release --locked -p argus-recorder --features archive
target=${CARGO_TARGET_DIR:-target}
"$target/release/argus-recorder" watch recordings/a1 \
  "$XDG_RUNTIME_DIR/argus-cam1.sock" --archive-fragments 30
```

The source controls the keyframe spacing. A closed GOP every two seconds
gives roughly a minute per 30-fragment file. `--segment-seconds` applies
only to the original clip mode. Keep one source clock across reconnects.
The supported fixtures use H.264 and HEVC video without B-frames. A
synthetic H.264/AAC test verifies that only the video track is archived.
Use this mode for trusted synthetic media while fault testing continues.

## Verification and integrity

The optional `archive` feature keeps a Rust verification process alive per
camera. Rust reads the movie header, checks the sample table and validates
each length-prefixed H.264 or HEVC unit. A fresh libavcodec context
reconstructs each group from independently owned packets. Small H.264 groups
dominated by their opener use one thread. Other groups retain two frame
threads. The [scheduling measurements](../benchmarks/recording.md#decoder-scheduling) describe
the thresholds and results.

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

The optional [compact build](../benchmarks/methodology.md#compact-build) links a reduced
FFmpeg and [checks H.264 and HEVC slice termination](../benchmarks/recording.md#damaged-video).
It requires manual security updates. Normal builds use system libraries
and can accept damaged pictures from either codec even with strict decoding.

### Concurrent readers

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
detect accidental changes and provide no authentication.

## Recovery

The verifier commits each successful fragment separately. A subsequent
index failure leaves that prefix searchable. This adds SQLite writes when
verification falls behind. New archives use 1 KiB SQLite pages to reduce
WAL traffic. Existing indexes retain their page size. Recovery still
requires readable media and the matching index. If an archive has MP4
or pending files but no usable index, preserve the directory and restore
a matching backup. Recreating a blank database could mix clock domains.

`recover` and startup inspect pending files, preserve incomplete tails for inspection
and verify complete fragments missing from the index. A lost worker or
an ambiguous codec error gets one fresh decoder on the same checked
bytes. Two lost replies leave the file pending and stop this camera.
Two ambiguous replies also keep it pending, while later groups can
still commit. Look for `event=decode_unresolved` and check coverage.
The next startup or `recover` revisits unindexed groups. A persistent
codec error can therefore add work at each restart. No recovery command
can reconstruct a lost database.

There is no automatic retention or deletion policy.

[All guides](README.md) · [Recorder operations](operations.md) · [Analysis and sampling](analysis.md)
