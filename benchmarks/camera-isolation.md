# Per-camera recovery and failure isolation

These [VM tests](archive-timing.md) interrupt analysis clients, fill
queues and restrict CPU and memory. We checked the footage and the
progress of other cameras during each interruption.

## Restarting one analysis client

The [six-camera inference test](decoder-reuse.md#six-cameras-with-real-inference)
ran for ten minutes with the same staged minute repeated. One feed process died after receiving group 8 and
before acknowledging it. The restarted worker received the batch again
in 145 ms and acknowledged it in 184 ms. During a separate 12-second
pause on that camera the other five workers each completed six groups.
At resume three live batches remained queued and three needed replay.
All six acknowledgments finished within 988 ms of resuming.

All 30 MP4 files matched the control digests. The audit checked 42,000
source pictures, 1,800 admitted groups, 2,580 selected pictures and
1,800 saved receipts. Only the interrupted camera used replay. Of its
five replays, four corresponded to the planned interruptions. Group 152
also came from storage, several minutes later. It took 44 ms to receive
against a median of 1.6 ms for live deliveries on that camera. Its
source interval, selected picture and prediction matched the earlier
live run. Its two neighbors arrived live. The trace does not establish
why it needed replay. Retain the ability to retrieve a missing batch
even if the consumer is running normally.

The workers matched 620 of 660 repeated appearances, 618 within
five seconds. One match took 12.35 seconds. Recovery preserves the
opportunity to analyze footage, even when an alert would be late.

Forty concurrent 160×96 sources sent nine groups each. Half were H.264
at 15 fps with 17-picture groups. Half were HEVC at 30 fps with
23-picture groups. All notification pipes were full. Six clients stopped
reading, died, paused before acknowledgment, disconnected, lost write
access to a receipt WAL through a process file limit, or blocked partway
through a response. The 34 other clients completed each round live.
All 360 commits, 7,200 original picture hashes and 720 selections matched.
The clients completed 320 batches live and replayed 40 on the six
affected cameras. This tests independent progress, with no inference or
claim about 40 HD cameras in real time.

The order of writes in an analysis worker matters. A separate consumer
ran both models on two selected pictures from each camera's first
archived group. It saved the results to its own SQLite database, including
empty detections. Across 18 forced exits the restarted process reproduced
the reference results with one receipt per batch. It reran inference if
the transaction had rolled back, reused already committed predictions
after a lost acknowledgment, and resumed idle if only the final reply
was unread. Six deliberately faulty runs acknowledged before committing.
All six restarted idle with missing results.

On restart, the feed checks the last contiguous acknowledgment. For a
hole it walks the two sets of commit IDs in order. A blocked lookup
in the receipt database could hold an archive read transaction open
and prevent the recorder from truncating its SQLite write-ahead log.
The [feed](https://github.com/coolblu/argus/commit/b94e5f9)
now releases the archive transaction before checking receipts. It
reads one identity first, then pages of at most 256. With a receipt
read deliberately stalled, a concurrent recorder commit and truncating
checkpoint both succeeded. The previous checkpoint reported busy.

We placed 100,000 completed metadata rows between two real two-second
160×96 H.264 groups and made the first file unavailable. An earlier
prototype cut median time to check the completed suffix from 453 ms
to 104 ms. In a separate comparison of the two packages before and
after the checkpoint fix, the same scan took 101 and 93 ms respectively.
Each package ran four times on one CPU with temporary databases on
tmpfs. Median warm idle latency held near 21 µs. The median of four
p95s over 500 polls each rose from 59 to 77 µs.

One run used 1,576,800 rows, equivalent to a year at 10% occupancy
with two-second groups. The index and receipts occupied 297 MiB.
A healthy idle poll took 22 µs at p50 and 186 µs at p95 over 1,000
requests. With the first file missing, a restarted reader took 1.60 s
to confirm the completed suffix and report incomplete. Repair replayed
just the first group. This scan remains linear in the suffix size.
The test used a single continuous history range and only two actual
media groups. It measures metadata work alone.

Limiting a decoder's open files previously caused a permanent rejection
of intact media. The worker now exits without a verdict on a read or
resource failure. A single retry used the same checked bytes and restored
all four seconds of a live example. Losing two consecutive workers
preserved the pending file and returned failure. A new recovery process
verified all three groups. No media was accepted solely because a
decoder failed.

An H.264 picture allocation failure can surface as invalid data.
Retesting in a new worker fixed the transient failure. With a sustained
process address-space limit, two workers could still report invalid
data on playable input. Five of 18 limits in the 176–193 MiB range
reproduced the omission on one half-second 1080p group. Keeping the
affected file pending let ordinary recovery restore every group when the
limit was removed. A separate live test retained the next two groups,
one in the same file and one in the next. Only the missed group needed
replay. These artificial limits test error handling. They do not size
production memory.

## Can the other recorders continue?

On the transport package, six lossless 160×96 sources used the same
15 and 30 fps profiles as the forty-camera test. We blocked one
camera's SQLite writer after its first group and killed its recorder
with two complete groups on disk. The index and receipt database each
held one entry. While that process was down the other five each
confirmed four more groups live. Reopening the camera admitted the
second group and its existing reader replayed just that selection.

We also stopped the verifier's decoder process during the second group.
The other five cameras each saved a new live result before the 15 s
deadline. The first timeout triggered a fresh decoder. If allowed to
run, it verified the same bytes and published the pictures live. When
we stopped that decoder too, each peer saved another result before
the second timeout. The affected recorder exited with an error and
kept the file pending. Restart recovered the missing group.

Both H.264 and HEVC interruptions matched their corresponding graceful
controls across 30 MP4 files, 54 groups, 1,080 original pictures and
108 selected pictures per run. The affected source sent no video during
downtime. A camera that keeps transmitting may lose that interval.

## Restart with a full verification queue

When a decoder stopped answering, the verifier could wait 15 seconds
before retrying. Closing the source or stopping the service gave the
muxer only 10 seconds by default. Tracing the socket writes showed
that **all 160 pictures reached the muxer** in both cases. Only 112
were recoverable. Restarting could not restore the lost 3.2 seconds.
Larger pictures also filled the mux input socket during the stall.

The [recorder](https://github.com/coolblu/argus/commit/95351bc)
now allows [extra time](../docs/operations.md#operate-stop-and-roll-back)
only for waits that overlap a full verifier queue. In the larger case
the first write timed out again. The resumed transfer delivered all
1,955,012 bytes in order, once each. Across the three stalled trials
and their three healthy controls, all 960 source pictures survived.
A separate HEVC camera completed all 54 batches live. A frozen mux
without queue pressure still timed out. Replacing footage lost to a
failed mux required a source capable of replaying it.

## When selection competes with verification

Holding a selected native frame deprived the decoder of a reusable buffer.
With the same one-second 1080p H.264 inputs at 10 fps, a connected reader
delayed verification at nine process limits where verification alone
succeeded. Three of four subscribed services at 185 and 188 MiB needed
later repair. All original media survived.

The [staging change](https://github.com/coolblu/argus/commit/5ea048adc85e001de4f9ea28657e3d2e7f57e1ac)
copies the selected pixels into two private slots while decoding.
Every verdict now matched its verification-only control in the same
34 pairs. All four subscribed services committed on the first attempt.
Ten more workers had their address space capped at their measured peak
plus half a picture. All ten failed the selection comparison before the
change and all ten passed afterward. An intentionally damaged final
picture prevented delivery of earlier selections.

The memory file still consumes system memory. With just one descriptor
free, a worker could open the mandatory input but lost the live offer.
That group required replay between two live deliveries. All 30 pictures
and all three acknowledgments survived. A reader unable to allocate
its own replay batch must still report unavailable.

## How much can one stalled camera hold?

The transport package recorded 45 lossless 3840×2160 H.264 pictures
at 10 fps in nine groups. A reader stopped after the first reply header.
At both four and eight commits, one picture pair was in progress and
three were queued on the socket. Their four sealed memory files occupied
94.94 MiB of allocated pages. The reader's sampled PSS was only
6.56–6.73 MiB. Budget separately for queued pictures, decoder buffers,
an active selection and model memory.

Draining the socket used four live batches and replayed four.
Killing the reader instead required all eight again. In both trials the
ninth batch arrived live. All 45 source pictures and 18 selections
matched. A separate 16 MiB file limit allowed one picture but interrupted
the second. Verification still succeeded. The constrained reader saved no
receipt and reported incomplete work. A new reader recovered the complete
pair. These short, compressible patterns test queue limits and integrity.
They cannot establish 4K throughput.

## Can the VM keep pace at 30 or 40 cameras?

No. In four runs the VM preserved all the video but needed longer than
one minute to finish each minute of input. The four-core quota provides
240 CPU seconds per minute. Recording and analysis delivery alone
exceeded that in every run, before model work or the test harness.

The 30-camera run used ten copies of each 360p, 1080p and 720p profile
from the six-camera trial. At 40 the counts were 14, 13 and 13. Sources
kept unsent video and caught up when possible. The first sender shared
a process with the observers. The second scheduled sends in a separate
process, using independent write positions per camera. Each condition
ran once, in the order below.

| Sender | Cameras | Recorder and reader CPU s | Elapsed s | Sends late by a frame | Scheduled commit p95 s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Shared | 30 | 253.2 | 67.6 | 52.5% | 6.04 |
| Shared | 40 | 349.8 | 94.0 | 95.4% | 32.79 |
| Separate | 30 | 294.3 | 79.0 | 9.5% | 25.81 |
| Separate | 40 | 400.4 | 106.5 | 19.4% | 46.48 |

The last column measures from the last picture's **scheduled** send
to seeing the commit, excluding the first and last groups. The separate
sender delivered more pictures on time, but verification queues filled.
At 40 cameras, 422 of 1,120 interior groups took more than five seconds
to appear. A producer that cannot buffer or replay could lose footage.

Both 30-camera runs matched all 21,000 pictures, 900 receipts and 1,290
selections. At 40 the totals were 27,900, 1,200 and 1,718. While one
reader paused for 12 seconds all the others progressed. Only that
camera replayed two or three batches. This validates recovery under
pressure. Real-time capacity on the intended host remains unmeasured.

[All benchmarks](README.md) · [Recorder operations](../docs/operations.md)
