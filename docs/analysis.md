# Analysis and sampling

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

| Command | When to use it |
| --- | --- |
| [`feed`](#connect-a-worker) | Process committed footage per camera and catch up from the archive. |
| [`review`](#review-an-exact-archive-interval) | Recheck one fragment and read selected pictures. |
| [`schedule`](#experimental-preview-sampling) | Request small previews that can be replaced or lost before commit. |

Keep detector output separate from recording coverage. A sample can miss
an event even when the underlying video is intact.

## Per-camera analysis feed

Use the Linux `archive` build for trusted local workers. `serve` can share
one or two native I420 pictures from the verification decode after the
fragment is durably indexed. `feed` delivers those selections and catches up
from the same camera's committed archive. It does not run a detector. The
[tests](../benchmarks/test_feed.py) drive real recorder processes and read
the binary replies.

### Connect a worker

Run one child process per camera and analysis pipeline. Give each a private
persistent directory owned by the worker, mode 0700, outside the recording
directory. Prefer another volume with its own space budget. Maintain a
separate, bounded input queue for each camera if scheduling several on one
accelerator. Service available workers independently. A serial loop waiting
on every camera would make a single blocked worker stall the others.

```sh
argus-recorder feed CAMERA_DIR STATE_DIR --live CAMERA_RUNTIME
```

`CAMERA_DIR` contains `archive/index.sqlite`. `CAMERA_RUNTIME` is the
private directory containing this instance's `source.sock` and `health.sock`.
Use the same trusted Unix identity as the recorder. An open `analysis.sock`
carries private native pictures. Keep it off networks. Give only one local
consumer the live socket. Omit `--live CAMERA_RUNTIME` for archive-only
catch-up, including footage recorded with `watch --archive-fragments`.
The archive must already exist.

Use a new state directory when changing the model, selection algorithm
or processing contract. Pin the recorder build across worker processes.
Back up the receipt database and model outputs together. A missing state
directory cannot be reconstructed from the recorder's health counters.

### Pipe protocol

Start by writing `next` followed by LF. Flush each request and consume the
complete reply. Requests are ASCII and must fit in 128 bytes including LF.
All timestamps are decimal 90 kHz integers on this archive's clock.

| Response line | Action |
| --- | --- |
| `samples SOURCE EPOCH COMMIT ID POS CRC START END N WIDTH HEIGHT` | Read the following binary payload before sending anything else. |
| `idle` | No outstanding work observed. Wait before polling again. New commits can arrive immediately. |
| `unavailable COMMIT START END` | The stored selection could not be verified or delivered. Keep that interval unresolved. Ask for later work and inspect this worker's error log. |
| `incomplete` | This session passed at least one unavailable fragment and has no further work right now. Repair the cause and restart this feed to retry it. |

`SOURCE` is `live` for an offered selection and `replay` for a fresh
archive decode. Neither measures elapsed time. A stalled worker can
receive a queued live batch late. Record actual event and completion
times separately. Late analysis cannot restore a timely notification.

`EPOCH` identifies the archive in 32 hex digits. `COMMIT` is its positive
admission sequence. `ID` identifies `archive/ID.mp4`, `POS` the byte offset
and `CRC` the stored CRC32 of the initialization and fragment. `[START,END)`
is the exact verified interval. Overlapping clips and late footage retain
their own identities. Never infer completeness from the largest PTS.

For each of `N` pictures, read exactly eight bytes of unsigned little-endian
PTS followed by `WIDTH × HEIGHT × 3 / 2` bytes of I420 in Y, U, V order.
The dimensions are even, at most 8,294,400 pixels in area. The selection
contains one or two pictures with increasing PTS. Treat the response as
private footage and discard a truncated batch.

1. Commit all model results for the batch, including empty detections, to the
   worker's durable output. Make that write idempotent by analysis pipeline,
   camera, epoch, commit and PTS. An older result may arrive after a newer one.
2. Send `ack EPOCH COMMIT PTS` or `ack EPOCH COMMIT PTS1 PTS2` with the
   exact archive epoch and each decimal timestamp in the original order.
   Use single spaces and LF. Reply on the same feed that delivered the
   pictures. Two pipelines processing the same batch can have identical
   acknowledgment lines. Keep their pipes and receipt directories separate.
   Read `saved` before requesting another batch. Close stdin between
   batches to stop.
3. If the pipe fails or the result is uncertain, restart with the same state.
   A crash between storing results and saving the receipt can repeat the batch.
   An incomplete or mismatched acknowledgment cannot retire it. The recorder
   cannot prove the worker actually ran its model or persisted its output.

### Failure behavior

While decoding, the worker copies selected pixels into a private memory
file. It keeps at most two pictures there so the codec can reuse its own
buffers. A second change displaces the opener. The worker uses Linux
`copy_file_range` between disjoint slots of the same memory file. Allow
that call in any custom syscall filter. A staging error discards the
whole offer and verification continues. The recorder publishes only a
sealed, complete selection after the corresponding archive commit.

The recorder owns a nonblocking local socket. It allows up to three
unacknowledged transport messages per camera. Each references a sealed
Linux memory file. Receiving a file frees transport credit. Only the
worker's complete acknowledgment advances the separate `receipts.sqlite`.
The feed releases its recording index snapshot before reading the
receipt database. Waiting for a consumer to read pictures, run its
models or acknowledge a result holds no database transaction. A stall
inside the recording index scan itself can still delay that camera's
checkpoint. Monitor free space and the size of its write-ahead log.

An idle feed can still hold the picture it is processing.
Three queued pairs plus one in progress can
occupy roughly 95 MiB at 3840×2160. Budget separately for decoding,
staging, replay and model memory. The transport bound assumes a
cooperative peer that releases its files. Process PSS can miss unmapped
memory files.

A reader can see the newest committed row just before the recorder sends
the matching pictures. If the socket is connected but empty, the reader
allows up to 1 ms for that newest offer. The poll runs without either
database transaction. Older missing groups and the recorder never wait
for this check. A delayed or lost offer can still cost a replay.

The producer can reconnect while verification of its last group is
still in progress. A feed can return `idle` during that interval.
Before declaring a session complete, check that the expected groups
appeared in the archive and have matching saved results. Poll the
index even if a notification is late or missing.

The worker looks up outstanding commitments directly in the index,
including the last fragment when there is no later notice. It gives
missed work a turn after a newer offer. It reads and decodes an
unconfirmed fragment by exact identity, validating its CRC, declared
durations, decoded pictures and interval. A time-based `review` request
can be ambiguous where two recordings overlap. This recovery path
retains both identities. Distinct recordings still require independent
verification. A fresh `verify` remains the integrity check for storage.

Keep the index, media and receipts on trusted filesystems. Stop all users
before restoring any of them. Leave the receipt database to its one
writer. Even an external WAL truncation can change SQLite's data version
and stop the feed during a batch. Restart the feed with the same state
to retry unacknowledged work. Recording continues independently.

The cursor accelerates a normal restart. To reconcile a missing receipt,
the feed walks the archive and receipt keys in commit order, releasing
both read transactions at least every 256 records. It releases them
before delivering pictures or waiting for the next command.
Offline edits to indexed fragments require rechecking saved identities.
A mismatched archive epoch or identity needs investigation. Never edit the
cursor to force completion. Recovery depends on intact media, metadata
and worker results. It cannot recreate a camera outage, a missed
observation between samples or a clip lost before commit.

## Review an exact archive interval

Use the `START_MS` and `END_MS` of one fragment from `coverage` for
`argus-recorder review DIR START_MS END_MS`. This Linux archive command
returns private **binary video data**. Pipe it into a consumer such as
[the multi-camera benchmark](../benchmarks/home.py). It works even if preview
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
bytes of 320×180 I420. Close stdin to finish. See [the load test](../benchmarks/sample_load.py)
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

[All guides](README.md) · [Archive queries](archive.md) · [Analysis benchmarks](../benchmarks/vision.md)
