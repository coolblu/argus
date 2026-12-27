# Exact archive timing and per-camera analysis

These experiments use a Debian 13 Linux VM with a four-CPU quota on
shared AMD EPYC 9V74 hardware, a 16 GiB memory limit, FFmpeg 7.1.5 and
software decode. All input was synthetic. The nested Debian guest runs
two emulated CPUs, 1.5 GiB of memory, local ext4 disks and no network
interface except loopback. No home cameras, GPU, SSD, hard drive or UPS
were tested. Keep the existing independent security systems in service.

## Which footage survived?

A 15 fps source with a 29-picture group spans 174,000 ticks, or
1,933⅓ ms. The [previous recorder](phase47.md) required both boundaries
to lie on whole milliseconds. Even a clean close could leave several
complete groups unsearchable. New archives preserve the 90 kHz clock from
the media through verification, indexing, review and result delivery.

For each of H.264 and HEVC, the acceptance lab generated 160×96 native
pictures and cut the transport at deliberate group and picture boundaries.
It checked timestamps against the wire PTS and pixels against the original
I420 input. It compared the physical MP4 ranges with the independently
indexed and verified ranges.

| Across 30 cuts at 10, 15, 25 and 30 fps | 4.7 (`9777a8d`) | 4.8 |
| --- | ---: | ---: |
| Complete fragments admitted | 32/56 | 56/56 |
| Source pictures in those fragments | 1,310/1,884 | 1,884/1,884 |
| Cases missing at least one fragment | 20 | 0 |

Cuts overlap. This is a regression suite designed to expose a defect.
It gives no estimate of a field loss rate. A valid decode alone cannot
validate the declared final sample duration or the origin of an edited
track. The recorder checks both against its narrow fragmented MP4
profile. A missing picture, inconsistent declaration or concealed decode
cannot extend verified coverage. Use [exact queries](../README.md#experimental-linux-archive)
for partial milliseconds. The old history view counts only whole cells
covered by the union of the indexed fragments.

## Transport boundaries

The source can help the recorder keep one more picture on disconnect.
With one video picture per packetized elementary stream (PES) packet
and a declared payload length, Argus can hold the incomplete tail.
Across 41 clean and interrupted H.264 and HEVC cuts, the number of
retained source pictures increased from 2,859 to 2,876 out of 2,876.
These cases include repeated prefixes. The input buffer grew by
19,176 bytes per active source. A completed packet passed through
without waiting for the next one.

For example, after 59 intact 15 fps pictures the producer sent only the
first 188 bytes of the next video packet and stopped. The earlier mux
lost the 59th picture too. Both codecs now retain [0,354000) ticks.
Reconnecting at 354000 leaves no gap. Reconnecting at 360000 leaves
exactly [354000,360000) unknown.

The guard requires an explicit nonzero length, a complete PES header
prefix, and a contiguous packet run within 357 transport packets. Ask
the local producer to set `-omit_video_pes_length 0` where possible.
An oversize picture may still omit the length. A cut inside an unsized
HEVC picture produced a different final pixel hash while all 60
timestamps passed, including with FFmpeg's aggressive error checks.
The same problem was present before this change. A stored CRC can only
detect later changes. Preserve independent recording and establish
complete picture boundaries upstream when adapting a new camera.

## What work can be reused?

A trusted [analysis feed](../docs/analysis.md) can consume the native
selection from an already required verification decode. Each camera
writes and verifies its own archive independently. A full socket skips
the live offer. Its missing analysis remains discoverable through the
commit index, even if there is no subsequent notification. The worker
persists results before acknowledging the exact selection. A crash in
between can repeat work. Use idempotent result writes.

- Every newly admitted fragment must pass the complete verification
  decode. A live selection is published only after the index transaction
  commits. The inference process can be absent.
- On a missed offer or a lost acknowledgment the feed rechecks and
  decodes the specific stored fragment. A durable receipt lets a later
  process skip it. Newer live work and older missing work can alternate.
  Different recordings with the same timestamps stay independently
  addressable.
- A fresh storage scrub still reads every selected copy. For each codec
  the VM traced 66 admissions for 66 byte-identical groups at one time.
  A single `verify` query took one worker decode instead of 66. A
  distinct group with the same interval required a second decode.
  Deliberate byte damage still failed the scrub. A time-only `review`
  refused conflicting groups. With six alternating copies of two
  different recordings, the scrub decoded each recording once.
  The comparison retains the last 64 distinct representatives of one
  interval. Evicted copies can cost another decode.

A fast consumer could see a commit just before its offer. In a
counterbalanced test with a single 160×96 H.264 or HEVC source,
15 fps and nine pictures per group, rapid polling caused 16 replays
in 512 offers. A reader-only readiness poll of up to 1 ms on the
newest pending group reduced this to one. With a 20 ms delay after
an idle response, both versions used all 512 offers. At each setting
24 genuinely missed tails completed without any further source input.
The median warm replay request to response header rose from 2,979 to
3,987 µs. The recorder did not wait. These are scheduling observations
in a shared VM. A delayed live offer can still race a replay.

At a lower level, FFmpeg can also decode a first picture when it discovers
stream properties. On 180 independent groups it produced 120 extra H.264
keyframes and no extra HEVC pictures during discovery. In a diagnostic
comparison, bypassing discovery lost durations on 180 out of 180 HEVC
pictures. Keep discovery and check the timestamps. Another experiment
omitted scene checksums during replay. In eight trials on the same six
one-minute feeds, the mean CPU cost was 40.16 s with and 40.17 s without.
There was no reason to add a separate decoder mode.

Reusing the demuxer across groups cut H.264 discovery keyframe traces
from 120 to four in a separate prototype. All 4,200 steady pictures
matched. A 10 to 15 to 10 fps transition exposed stale timing even
with fresh codec instances. The prototype refused a valid final group
and admitted a contradictory one. The recorder reopens each group.

## Failure isolation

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

## Upgrade safety

Follow the [offline migration procedure](../docs/debian.md#upgrade-a-millisecond-archive).
The new reader and writer reject old schemas until conversion. Old readers
cannot interpret the new clock columns. Conversion preserves the original
byte identities and rebuilds the interval projection from committed rows.
It leaves media alone. `recover` can reconcile pending files. Neither
operation can certify a previously omitted tail in an old sealed file.

For each of the media and Unix clocks the VM interrupted a conversion of
120,000 rows at 1 MiB and 6 MiB of WAL writes. It also imposed a write
limit on the migration process. Each failure left every original identity
and all 12,000 disjoint ranges intact. Repeating conversion then preserved
all rows, scaled times and byte identities. This exercise used synthetic
index data. The guest upgrade also checked actual video.

## Recheck

Run [the offline CI job](../docs/ci.md) in a disposable Linux VM. The
[archive integration tests](../crates/argus-recorder/tests/watch/archive/)
exercise exact boundaries, migration, duration and origin failures and
partial restores. [Ingest tests](test_ingest.py) drive the live services.
[Feed tests](test_feed.py) kill and stall workers, remove receipts, inject
index faults, corrupt media and verify that late or competing commits
remain visible. The comparative detector, instrumentation and nested VM
experiments run separately from CI. No model files ship with the package.
