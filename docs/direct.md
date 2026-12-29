# Direct video and automatic gap recovery

An optional Rust worker reads an authorized RTSP stream. A separate
recovery path can ask a private history provider for missing footage.
Both paths have been tested with synthetic sources in a Linux VM. Neither
controls the camera, signs in to a vendor account, publishes a stream,
changes monitoring or requires a NAS.

[VM test](#reproduce-without-hardware) · [Direct reader](#direct-reader) ·
[Recovery](#recovery) · [Measurements](../benchmarks/phase52.md)

## What the VM tests establish

**Vivint Outdoor Camera Pro Gen 2.** The worker selects the HD path from a
scoped ODC350 record, pulls live video and reconnects after transport loss.
A real camera still needs an authorized current record, stream credentials,
a reachable local endpoint and verified timing. Check that the official
app and vendor recording continue to work alongside the reader.

**Standalone eufy SoloCam S340.** The worker reads an already published
T8170 endpoint on the camera's own IP for one bounded session. Confirm the
standalone topology, publication, authentication, timing, power use and
continued native event capture. The test assumes no HomeBase, P2P wake
or cloud access.

**Missed footage.** Argus requests recordings from a private test provider,
rejects bad transfers, retries interruptions, verifies playback and adds
the footage to the archive. A real provider must be authorized to list and
fetch finalized recordings with accurate camera identity and picture times.
Neither vendor provider exists in Argus yet.

A live reader can record continuously for as long as the source supplies
usable video. It cannot keep a sleeping camera filming, restore pictures
that were never captured or turn an event-only subscription into a DVR.
The [device evidence](camera-research.md) explains why a solar T8170 is
unsuitable for an unqualified permanent pull. Ending RTSP playback can
leave publication active and consuming battery. Keep the native recorder
and alarm independent.

## Reproduce without hardware

Use the [offline VM setup](ci.md). The tests create a private runtime and
temporary volume, generate H.264 and HEVC video, run the actual client and
recorder, and compare independently decoded pictures and timestamps. No
camera configuration files are required.

```sh
cargo build --locked -p argus-recorder --features archive
cargo build --locked -p argus-ingest --features rtsp
export ARGUS_RECORDER="${CARGO_TARGET_DIR:-target}/debug/argus-recorder"
export ARGUS_INGEST="${CARGO_TARGET_DIR:-target}/debug/argus-ingest"
target/vision-test/bin/python -B benchmarks/test_direct.py -v
target/vision-test/bin/python -B benchmarks/test_recovery.py -v
```

## Direct reader

Run one `argus-ingest live CAMERA_RUNTIME` process per active camera outside
the recorder's network sandbox. The runtime directory must already be private
and named after the recorder alias. Its `source.sock` points to the worker's
`direct.sock`. The worker takes an exclusive lock on the directory, waits
for the recorder to connect and ends playback when the recorder goes away.
Build and run this optional worker separately from the recorder.

A trusted local launcher supplies one JSON object on **stdin** and closes
the pipe. Use a private pipe, keep the source record scoped to the enrolled
device and omit all unrelated account data. Never pass media URLs, credentials
or vendor responses through shell arguments, logs or source control. The
16 KiB limit applies to the complete input. The examples below describe
the generated loopback fixture. There is no automatic credential renewal.

```json
{
  "camera": "alpha",
  "model": "ODC350",
  "device_id": 7,
  "device": {
    "_id": 7, "act": "vivint_odc350_camera_device", "cda": true,
    "caip": "127.0.0.1", "cap": 8554, "cdp": "fixture"
  },
  "codec": "h264",
  "step90k": 9000,
  "sender_clock_verified": true
}
```

```json
{
  "camera": "alpha",
  "model": "T8170",
  "standalone": true,
  "ip": "127.0.0.1",
  "device": {"rtspStream": true, "rtspUrl": "rtsp://127.0.0.1:8554/fixture"},
  "seconds": 30,
  "codec": "hevc",
  "step90k": 9000,
  "sender_clock_verified": true
}
```

- The launcher must bind the Vivint panel and device number or the standalone
  eufy device and IP to the alias. The eufy example uses the SDK's flat
  publication properties. Supply a sanitized endpoint, with optional RTSP
  `username` and `password` separately at the top level. Only private and
  loopback IP literals are accepted. Plain RTSP requires an isolated trusted
  network. A private address alone establishes neither identity nor privacy.
- The ODC350 profile allows continuous pulls, with 1–30 seconds between
  retries. A positive `seconds` selects a single finite session. The T8170
  profile requires 1–120 seconds per invocation, an Argus safety choice.
  Do not schedule these sessions back to back. Authorization refusal or
  incompatible setup requires operator review.
- A scheduled stop succeeds only between complete picture writes after
  timed video has started. If the deadline interrupts a write, the worker
  exits with an error. The socket may already contain a partial picture.
  Check verified archive coverage for any gap. Even a successful write
  cannot prove that the recorder has committed the picture.
- Use [recorder settings](service.md#optional-settings) `source_clock=unix_ms`, matching
  `source_format=h264` or `hevc`, and allow setup and the first sender
  report to complete, for example with `idle_ms=30000`. Only one video
  track over interleaved RTSP/TCP is accepted. Audio is never requested.
  The qualified fixed duration in 90 kHz ticks must be one of 9000, 6006,
  6000, 3600, 3003 or 3000. Require independent playback of closed GOPs.
- Qualify the camera's clock against UTC before trusting it. A sender report
  maps an RTP timestamp to NTP time. The client buffers at most 16 MiB of
  completed compressed pictures for up to 12 seconds after setup for this
  mapping. It rejects reports over 60 seconds from host time and stops a
  session when the mapping shifts by more than half a picture. A wall-clock
  check alone cannot prove the capture time. Missing or unqualified timing
  leaves a gap. After loss, wait for random access. Never synthesize pictures.

[Retina 0.4.22](https://docs.rs/retina/0.4.22/retina/) exposes sender
reports, RTP timing, packet loss and complete frames. It shares the
MIT or Apache-2.0 licensing choice with `futures` for reading frame streams
and `url` for endpoint validation. Tokio (MIT) provides a single-threaded
runtime with timeouts and recorder-disconnect cancellation. This optional
feature adds 105 entries to the workspace lockfile. The release worker was
2.61 MiB in this VM. The recorder dependency tree excludes Retina and
Tokio. FFmpeg libraries still mux and verify the archive. See the
[VM comparison](../benchmarks/phase52.md).

## Recovery

The recorder service accepts an optional `recover_since_ms` in a camera's
private configuration. Set this to the authorized UTC activation instant
once. Use a Unix-clock archive. Keep it stable across restarts. The archive
persists the first configured boundary. A discrepancy disables recovery
and logs `event=recovery_disabled` while live recording continues.
Existing media is never deleted. A clip beginning before activation is
skipped in full, even when its tail extends past activation.

A separate thread connects to `history.sock` in the same private runtime
directory at startup and periodically, including when live video is down.
The provider must already be authorized for exactly this camera. It owns
the vendor session, pagination, retention limits and an outstanding-work
list. It must revisit late events and unconfirmed items even if no new
notification arrived. Avoid rescanning media for confirmed items. Neither
the history listing nor its download has access to the live writer queue.
The only shared write is a short archive index transaction.

The following local protocol uses ASCII lines and raw MP4 bytes. Times
are absolute **90 kHz UTC ticks**. Ends are exclusive. Use the actual
first picture and end of the last picture, independent of the motion
alert, filename, transfer time or first network packet.

1. Recorder sends `list CAMERA FLOOR THROUGH` for the commissioned window.
2. Provider sends `clip CAMERA START END BYTES` for each finalized recording.
   Send the next offer only after the previous reply. A wrong camera,
   pre-activation, future, empty or oversized offer gets `skip`.
3. `covered` means stored fragments already span the interval and pass
   byte checks. It makes no assertion about identical camera content.
   On `get`, send exactly the declared bytes of a seekable, finalized
   H.264 or HEVC MP4. Only the video track is retained. Both input and
   remuxed file have a 64 MiB limit. Long DVR exports require smaller
   independently playable source clips.
4. Only `stored` acknowledges a newly verified durable clip. `retry`,
   timeout or disconnect leaves the transfer unresolved. A concurrent
   live commit can also earn `covered` after transfer. For a partial
   overlap, keep the full verified clip and the original live evidence.
5. Provider sends `end` after its last offer. Normal scans are 30 seconds
   apart, with a 1–30 second backoff after connection failures. A listing
   line plus its transfer has a 60-second budget. The provider must honor
   vendor rate limits separately. Local checks do not require a new cloud
   request every 30 seconds.

Allow room for one full clip plus one maximum live fragment over the
configured reserve. The downloader stages one transfer in memory, remuxes
to disk without re-encoding, then decodes each independent fragment. Only
a complete contiguous match to the declared span enters pending recovery
and the durable index. Backfill stays out of live health counters.
A camera can reuse one recovery decoder process across a listing. Each
fragment opens a fresh codec context. The process stays separate from live
verification and exits when the listing ends or the connection closes.
The encoded frame rate must corroborate the MP4 sample durations. A
missing or conflicting rate gets `retry` and leaves coverage unconfirmed.
A crash after publication can repeat a listing safely. Use `verify` to
inspect current playback and gaps. Watch `recovery_unavailable` and
`recovery_deferred` separately from live readiness.

The existing Vivint inbox handles scoped event references. A history ID
or event time alone lacks the timing and media evidence required here.
A HomeBase 3 transfer cannot establish standalone T8170 behavior. Until an
authorized provider supplies those facts, real automatic clip retrieval
remains unverified. Unavailable, expired and never-recorded intervals stay
unknown.

[All guides](README.md) · [Camera research](camera-research.md) · [Recorder operations](operations.md)
