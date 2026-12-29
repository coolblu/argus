# Transport boundaries and recovery after packet loss

These [VM experiments](archive-timing.md) cut H.264 and HEVC streams at
known boundaries. They compare the recovered video with the original
pictures and timestamps, including the last picture before a disconnect.

## Declared packet lengths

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

## When unrelated packets interrupt a picture

The first guard gave up on a program table between two video packets.
This occurred with ordinary FFmpeg constant-rate output at 256 kb/s.
After 56 intact H.264 pictures, a cut just after the tables preserved
only 55 pictures. HEVC kept 57 of 58. Two more cuts moved a stuffing
packet into the last incomplete picture. Each lost one good picture.

The [transport change](https://github.com/coolblu/argus/commit/32079f65c3fa9e75935d2083bf6f5ec34bfb5d54)
keeps the original buffer bound. Only payload on the held video PID
contributes to its declared size. At a cutoff the pump releases the
other packet IDs in order. The revised package retained all 232 picture
occurrences across these four 160×96, 15 fps cases. Each MP4 matched the
clean cutoff byte for byte. All 20 additional packet boundary cases and
14 stream ID checks passed. They include idle timeout, lost sync and
second streams. SIGINT and SIGTERM preserved the same pictures with
short and long input queues.

An error flag on a continuing stream exposed another loss. In that
build, marking the middle or end of picture 56 (numbered from zero)
left just 55 of 121 pictures
on both codecs. Strict FFmpeg alone did the same. Marking a secondary
video instead left all 121 primary pictures intact. Disconnecting on
that flag would have retained only 57.

## Keeping a clean suffix after a transport error

The [next worker](https://github.com/coolblu/argus/commit/f25e579)
associates transport error flags and unexplained payload counter jumps
with the affected video packet before copying it. The parser can flag
one or two earlier pictures or miss a flag at a packet start. Each
PID has separate state during discovery. Once the video PID is known,
the scanner follows that stream alone.

After an error the worker can start a new file at a clean keyframe
on the existing clock. If there is no earlier reliable timestamp,
the connection may start on the wrong side of a wrap. The worker
refuses it. A second movie header inside one pending file on disk
still requires quarantine. A separate regression replaced that
rejection with success and caught the resulting incorrect seal.

We kept the acceptance criterion for a lost last payload before a
keyframe. A valid declared length can account for the missing bytes.
An errored length cannot. With a zero length, a lost payload and an
unexplained jump at the subsequent keyframe can produce identical
received bytes. Argus leaves that ambiguous group unknown.

On `fc2b47e` and `95351bc`, 116 transport marker cases kept all 2,584 eligible
pictures after the clean restart points. The recorder still excluded
74 of 12,728 eligible picture occurrences overall, all one or two
pictures before a marker. No picture identified as unsafe by the
independent fixture entered the verified intervals.

In a separate study on `fc2b47e` we removed actual transport packets
from 121-picture sources at 15 fps. Picture numbers start at zero.
Picture 60 is a keyframe.
Each cell lists the inclusive range missing from verified coverage.
H.264 and HEVC gave the same ranges.

| Removed before the keyframe | Declared length | No declared length |
| --- | --- | --- |
| Nothing | None | None |
| All of picture 56 | 56–59 | 54–59 |
| All of picture 59 | 59 | 57–59 |
| Last packet of picture 59 | 58–59 | 58–89 |

The next keyframe survived in 14 of 16 distinct inputs. The last row
cost **two additional seconds of clean video** on both unsized streams.
Each failure occurred twice. The two removal methods produced the
same input for each codec and length in that row. We kept both results
and counted each unique stream once.

## Bursts and adjacent errors

An initial 32-entry queue joined separate incidents. In one test
it hid six clean pictures. The [revised worker](https://github.com/coolblu/argus/commit/fc2b47e)
groups contiguous damage and associates a parser flag with the
current exclusion before considering a later one. Otherwise a flag
on an already damaged picture could cost the next 61 clean pictures.

The 32 KiB input buffer fits 174 whole transport packets. The queue
grows on demand to cover one read plus an earlier exclusion. Discovery
shares this allowance across PIDs while always keeping at least the
first fault on each affected PID. A longer lookahead can still merge
exclusions across an intact interval. The scanner inspects transport
headers without another picture decode.

A separate control supplied a marked picture and a keyframe with its
declared length off by one byte. The demuxer could attach both errors
to the first picture. Argus now checks both excess and missing bytes
on the keyframe independently. The finite recorder also refuses a
stream ending at a PES header with declared video still outstanding.
The paired clean ending still published exactly 30 pictures.

## Where a producer is still necessary

The guard requires an explicit nonzero length, a six-byte PES header
prefix in the first packet and a span within 357 transport packets.
It follows only one video start at a time. Ask
the local producer to set `-omit_video_pes_length 0` where possible.
An oversize picture may still omit the length. A cut inside an unsized
HEVC picture produced a different final pixel hash while all 60
timestamps passed, including with FFmpeg's aggressive error checks.
The same problem was present before this change. A stored CRC can only
detect later changes. Preserve independent recording and establish
complete picture boundaries upstream when adapting a new camera.

A second experiment paired intact and interrupted HEVC inputs with the
same packet headers, padding, continuity counters and total length. One
pair ended with 184 payload bytes and the other with 131. The interrupted
streams each lost 100 coded bytes from the final picture. All six inputs,
including four intact controls, passed the timing and decoder checks.
Only the two interrupted streams differed at tick 354000. Neither padding
nor decode success establishes completeness for a lengthless packet.

A separate producer experiment buffered one compressed picture at a time.
It received the exact byte count from the intact source before each
simulated cut. All 598 eligible picture occurrences across 12 trials
matched. With a 471,316-byte HEVC keyframe at 720p, stopping one byte
short kept 30 pictures. The last byte made the 31st picture available.
Two controls in which damage preceded the size declaration still produced
the wrong final pixels. This requires an upstream boundary the producer
can trust. The experiment added no recorder protocol or extra decode.

[All benchmarks](README.md) · [Packet loss experiments](packet-loss.md)
