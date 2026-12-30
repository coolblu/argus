# Source formats and clocks

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

A local producer supplies video to a [Linux camera worker](service.md).
Choose the format that preserves the original picture boundaries and
timestamps. Keep a single source clock for each camera directory.

[MPEG-TS](#supply-an-ongoing-source) · [Complete pictures](#complete-pictures) ·
[H.264 RTP](#ordered-h264-rtp) · [Source clocks](#source-clocks)

## Supply an ongoing source

Choose a new camera ID and private recording directory for a qualified
source. For an instance named `front`, a trusted producer listens on
`front/source.sock` under the runtime root passed to `serve`. It accepts
reconnects, sends the configured format and owns cleanup of that path.
The recorder owns `health.sock` and the optional local [`analysis.sock`](analysis.md).

The [packaged service](debian.md) uses `/run/argus/front` for this example.
That private runtime directory survives a service restart and disappears
on reboot. Coordinate lifetimes and remove a stale producer socket only
when no producer owns it.

The [media contract](recording.md#timing-and-segment-boundaries) requires a
stable time origin, supported cadence and decodable independent GOPs.
Check the rate signaled by the encoded video as well as the container
timestamps. The [archive verifier](archive.md#verification-and-integrity)
requires the decoder to report a matching rate. In particular a playable
HEVC export with no encoded timing can leave an unknown interval.
For the default 188-byte MPEG-TS packets, use a single picture per PES
on a stable video PID. Include the
length where possible. Keep the six-byte prefix in the first packet and
the span within 357 transport packets, including tables and padding.
Then an interrupted picture can be held back without losing its predecessor.
Check packet continuity before remuxing. Changing the encoded frame rate
to cover upstream losses can make missing footage appear continuous.
Only the first video track is copied. Camera enrollment is separate.

For FFmpeg producers, [`-omit_video_pes_length 0`](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/doc/muxers.texi#L3101-L3106)
asks for explicit lengths. [The muxer still writes zero](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/libavformat/mpegtsenc.c#L1667-L1679)
when the picture and headers exceed the 16-bit field. Check complete
pictures before forwarding them, especially large keyframes. Verify a
test interruption at the producer and at the local socket separately.
A new length attached to previously damaged bytes cannot reveal the loss.

### Investigate transport errors

If the recorder logs a transport error, check the affected interval
with `argus-recorder verify DIR --ticks90k START END`. Use [the camera's
own clock](#source-clocks) for both endpoints.
The service can start a separate file at a later clean keyframe on the
same clock. It can report the earlier damage again when the connection
closes. With no reliable earlier timestamp, reconnect using a trusted
origin. A healthy service tells you that it can receive new footage.
It cannot establish continuity of the preceding recording.

For the packaged systemd service, inspect the unit, logs and archive.

```sh
sudo systemctl status argus-recorder@front.service
sudo journalctl -u argus-recorder@front.service -n 40
sudo -u argus argus-recorder verify /srv/argus/recordings/front 0 8000
```

Use the actual media or UTC interval in place of `0 8000`.
See [the host check](debian.md#check-the-host) for disk, power and GPU
checks.

## Picture and packet inputs

`serve` accepts one video track per connection. Select the format in
that camera's configuration. The [instance override](#source-clocks)
lets cameras share storage settings while using different inputs.
The packaged unit isolates the recorder from the network. Apply the same
restriction under other supervisors. A trusted local producer must
establish the source identity, obtain authorized video and supply
timing before it writes to `source.sock`. Keep preview frames, synthesized
slates, audio, other cameras and credentials off this socket.

For all three framed formats, send the optional clock header described below
first. Then send a little-endian 32-bit picture duration in 90 kHz ticks
once per connection. Supported steps are 9000, 6006, 6000, 3600, 3003 and
3000. Require a fixed cadence, no B pictures, a single active set of
decoder parameters and regular independent pictures. Argus refreshes
the MP4 initialization on an observed parameter change and resumes at
independent video. Multiple simultaneous parameter sets are unsupported.
Never round a jittery source, number
received frames consecutively to hide losses or assign receipt time as
capture time. Reconnect on a source restart or profile change.

### Complete pictures

Use `h264` or `hevc` when the source already identifies complete compressed
pictures. For each picture send a nonnegative, unwrapped local PTS in
90 kHz ticks (64 bits, up to signed 64-bit range), then the original
byte length (32 bits), then exactly one Annex B access unit. Both integers
are little-endian. The picture limit including headers is 4 MiB.
Supply in-band SPS and PPS at the first usable IDR, plus VPS for HEVC.
HEVC clean random access pictures also work in the no-reordering profile.

In Python, the on-wire representation after the optional clock header is

```python
sock.sendall(struct.pack("<I", step))
for pts, declared_size, picture in source:
    if len(picture) != declared_size:
        raise ValueError("incomplete source picture")
    sock.sendall(struct.pack("<QI", pts, declared_size))
    sock.sendall(picture)
```

Obtain the length from the original trusted boundary. If a producer has
already emitted a length and cannot finish that picture, close the
connection immediately. If it discovers damage before sending, omit the
whole picture and preserve the next picture's original PTS. Measuring
bytes after a relay has silently truncated a picture cannot detect the cut.

### Ordered H.264 RTP

Use `rtp_h264` for one negotiated 90 kHz video track **before**
depacketization. The receiver owns authentication, decryption, jitter
buffering, retransmission repair and removal of non-media tracks. Keep the
original media sequence numbers and marker bits. Send the session fields
once, immediately after the step, with no alignment padding. Then use
[RFC 4571](https://www.rfc-editor.org/rfc/rfc4571#section-2) lengths.

```python
sock.sendall(struct.pack("<IIIBHQ", step, ssrc, base_rtp_timestamp,
                         payload_type, expected_first_sequence, local_pts_at_base))
for packet in ordered_video:
    sock.sendall(struct.pack("!H", len(packet)) + packet)
```

The base is a 32-bit RTP timestamp mapped to a nonnegative 64-bit local
PTS in ticks. Supply the expected first 16-bit media sequence number
from the trusted receiver. Anchoring blindly to the first surviving
packet can conceal startup loss. Use dynamic payload types 96–127 and
[RFC 6184](https://www.rfc-editor.org/rfc/rfc6184#section-5) single NAL,
STAP-A or FU-A packets in decoding order. Exclude RTSP interleaving
headers, RTCP, SRTP, RTX and FEC. A change of track requires a new
connection. This input expects in-band configuration. If parameter
sets exist only in session metadata, the producer must validate and
assemble complete pictures with the matching headers. Use `h264` for
that case.

The recorder logs `rtp_loss`, `source_gap`, `source_wait` and
`source_resume` as applicable. It closes the usable prefix before a gap
and waits for independent video. Missing packets can make an entire
prediction chain unusable. A partial final picture or RTP record ends the
session with an error after draining the prefix. Query the archive for
actual coverage. Neither an empty queue nor a healthy connection proves
that video existed before the receiver. See the [loss tests](../benchmarks/recording.md#camera-input-and-recovery).

## Source clocks

Use one clock per camera directory. With `media` the producer starts with
the configured media format on every connection. It must maintain one time
origin across reconnects. The recorder has no UTC mapping for this input.

With `unix_ms` the producer starts **each** connection with exactly 16
bytes. Send ASCII `ARGUS01` and a newline, followed by eight bytes
representing a positive little-endian unsigned Unix millisecond value.
Then send the configured format. For MPEG-TS a synthetic producer can write
`b"ARGUS01\n" + struct.pack("<Q", epoch_ms) + transport`. A new origin
requires a new connection. Send the complete header within `idle_ms`.

The value identifies **PTS zero** for that connection. A first picture
at local 400 ms appears at `epoch_ms + 400`. Preserve the 90 kHz clock
and cadence, including missing frames. Prefer a normalized local origin
near zero. Supply the corresponding UTC mapping before any packets.
Use a source with reliable capture timing. Receipt time, a motion
notification and a session's start time can all differ from exposure time.
If the mapping is uncertain, keep the recording on an independent media
timeline until the relationship is established. Requalify after clock
resets, device sleep or firmware changes.

Supply one presentation timestamp per picture. The supported streams
have no reordering. A supplied decode timestamp must agree. The worker
counts 33-bit wraps within a connection, including before the first keyframe.
It rejects a repeated timestamp or a forward step of 2,147,483,647 ticks
or more (about 6 h 38 min). The MP4 writer could otherwise rewrite a long
jump as one tick. A reset near a wrap can look like forward progress.
Reconnect with a fresh, trusted origin on a reset or extended pause.
Raw media time cannot recover the number of wraps before a connection.

When a producer knows the first picture's Unix timestamp in 90 kHz
ticks, split it with integer division by 90. Send the quotient as the
header's milliseconds and the remainder as the first local PTS. Add
the original clock deltas to that PTS. For example, 14 pictures at
15 fps span 84,000 ticks. If the first starts at local tick 1, the
next contiguous connection begins 933 ms later in the header and at
local tick 31. Rounding each session to milliseconds can invent gaps
and overlaps. Recompute from the source clock on every connection.
See the [reconnect experiment](../benchmarks/recording.md#camera-input-and-recovery).

Pass a separate configuration path to `serve` for each camera that needs
a different clock. Run `argus-recorder check-config PATH` before switching
to a new configuration and use a fresh camera directory.

The packaged systemd template shares one configuration by default.
For a timed camera named `front`, create a complete `/etc/argus/front.conf`
with the same volume settings and permissions. Set `source_clock=unix_ms`.
Run `sudo -u argus argus-recorder check-config /etc/argus/front.conf`.
With the instance stopped and a fresh volume directory for `front`,
use `sudo systemctl edit argus-recorder@front.service` to apply this
drop-in to that instance only.

```ini
[Service]
ExecStart=
ExecStart=/usr/bin/argus-recorder serve %i /etc/argus/front.conf /srv/argus/recordings /run/argus
```

Media-clock archives use index version 3. Unix-clock archives use
version 4. The service exits 78 for an incompatible clock or unsupported
index version. The input header still uses milliseconds. The stored
timestamps include the applied origin exactly once. The [archive
commands](archive.md#exact-timestamps) take milliseconds by
default. Use `--ticks90k` for exact unrounded timestamps and intervals.

[All guides](README.md) · [Direct streaming](direct.md) · [Archive queries](archive.md)
