# Per-camera analysis feed

Use the Linux `archive` build for trusted local workers. `serve` can share
one or two native I420 pictures from the verification decode after the
fragment is durably indexed. `feed` delivers those selections and catches up
from the same camera's committed archive. It does not run a detector. The
[tests](../benchmarks/test_feed.py) drive real recorder processes and read
the binary replies.

## Connect a worker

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

## Pipe protocol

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

## Failure behavior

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
