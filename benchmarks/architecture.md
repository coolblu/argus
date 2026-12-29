# Recording architecture review

This review compares recording designs and the upstream projects that
informed them. See [recording modes](../docs/recording.md) for current
commands and [archive queries](../docs/archive.md) for playback checks.

## Continuous recording

Use a Rust supervisor and one long-lived FFmpeg stream-copy worker per
active source, a private staging directory and a bounded verification queue.
Treat a camera or recorder channel as its own failure domain. Launching one
worker for each clip makes cleanup easy but repeats probing and process startup.
An analytics consumer may disconnect without ending the recording subscription.

Separate *captured*, *verified playable*, *failed* and *expired*. A segment
close event is permission to inspect a file. It cannot establish coverage.
Check the worker result, container, timestamp continuity, random access and
write outcome. Publish without replacement. Keep suspect intervals unknown.
Until a cheaper integrity check can be validated, do full decoding off the
capture path before declaring playable coverage. Track queue age, oldest
unverified timestamp, dropped inputs and disk headroom. A growing queue must
surface degraded coverage. Moving work to a different thread saves no CPU.

Record each verified interval once. A time query should read an interval index
and check the availability of selected evidence. The original verifier decoded
every file in the directory even for a narrow query. Keep an exhaustive scan
for offline integrity checks. Persist provenance, detect
subsequent changes, and invalidate missing or corrupt evidence. Reconcile
staged files and index entries on restart. File close, atomic publication and
power-loss durability are three separate guarantees.

## Upstream designs and licensing

These are source observations from the linked revisions. They are not
benchmarks of the upstream products. License notes identify review obligations
for specific components, without selecting an Argus license.

| Project and source | Observation and implication for Argus | Reuse and maintenance |
| --- | --- | --- |
| [Moonfire NVR](https://github.com/scottlamb/moonfire-nvr/blob/5e064ceb55875b3d92aaa09928e223eb0c1591c5/server/src/streamer.rs#L183-L250) · [writer](https://github.com/scottlamb/moonfire-nvr/blob/5e064ceb55875b3d92aaa09928e223eb0c1591c5/server/db/writer.rs#L110-L173) | Waits for a keyframe, rotates at keyframes and considers parameter changes. The writer uses the next timestamp to determine the previous sample's duration. Stagger rotation and handle an uncertain last sample explicitly. | [GPL-3.0-or-later with linking exception](https://github.com/scottlamb/moonfire-nvr/blob/5e064ceb55875b3d92aaa09928e223eb0c1591c5/README.md#L63-L65). Study the design. Adopting the recording store would also commit us to its indexing and recovery semantics. |
| [Retina](https://github.com/scottlamb/retina/blob/efd1179b6a78e44f0bea36ae782608873b30d467/src/client/mod.rs#L1708-L1719) · [frame semantics](https://github.com/scottlamb/retina/blob/efd1179b6a78e44f0bea36ae782608873b30d467/src/codec/mod.rs#L749-L793) | RTSP sessions expose demuxed frames, timestamps, packet loss and random-access markers. With open GOPs some leading pictures can still depend on an earlier segment. Require independent decode before trusting a cut. | [MIT or Apache-2.0](https://github.com/scottlamb/retina/blob/efd1179b6a78e44f0bea36ae782608873b30d467/Cargo.toml#L9). Strong candidate for a Rust RTSP adapter. Requires actual transport, timestamp-reset and codec-change fixtures first. |
| [Frigate](https://github.com/blakeblackshear/frigate/blob/e97e6fde376bf614095feb241e3bfcdee0b4eea8/frigate/record/maintainer.py#L631-L760) · [retention](https://github.com/blakeblackshear/frigate/blob/e97e6fde376bf614095feb241e3bfcdee0b4eea8/frigate/record/maintainer.py#L768-L879) | Probes cached segments and distinguishes corrupt recordings from footage discarded by retention. Capture must survive a delayed retention decision. Put hard byte and age bounds on the cache. | [MIT](https://github.com/blakeblackshear/frigate/blob/e97e6fde376bf614095feb241e3bfcdee0b4eea8/LICENSE). Keep the policy concept. No need for its whole service stack. |
| [go2rtc](https://github.com/AlexxIT/go2rtc/blob/d9f8b7ab499831d312135a34bd5ed6d03cd776dc/internal/streams/add_consumer.go#L39-L150) | Matches codecs and attaches tracks to an existing producer, requesting a keyframe for late consumers when supported. Keep recording subscribed while viewers join or leave. | [MIT](https://github.com/AlexxIT/go2rtc/blob/d9f8b7ab499831d312135a34bd5ed6d03cd776dc/LICENSE). A separate relay is optional where protocol translation pays for another process, credentials and upgrades. |
| [Scrypted prebuffer](https://github.com/koush/scrypted/blob/63f915a0e94a66b1338f893f43b68b0b581a049c/plugins/prebuffer-mixin/src/main.ts#L722-L740) · [sync selection](https://github.com/koush/scrypted/blob/63f915a0e94a66b1338f893f43b68b0b581a049c/plugins/prebuffer-mixin/src/main.ts#L903-L931) | Keeps a rolling chunk window and searches for a sync frame when needed. Bound pre-roll by both time and bytes. A prebuffer cannot recover events from a sleeping camera. | [Plugin Apache-2.0](https://github.com/koush/scrypted/blob/63f915a0e94a66b1338f893f43b68b0b581a049c/plugins/prebuffer-mixin/package.json#L6). [Licenses vary](https://github.com/koush/scrypted/blob/63f915a0e94a66b1338f893f43b68b0b581a049c/LICENSE.md). Reference for adapters, no general assumption about its NVR. |
| [MediaMTX](https://github.com/bluenviron/mediamtx/blob/8243bcddb2d95b7ceeeeb441955ed88b05a3c38b/internal/recorder/format_fmp4_track.go#L95-L148) · [parts](https://github.com/bluenviron/mediamtx/blob/8243bcddb2d95b7ceeeeb441955ed88b05a3c38b/internal/recorder/format_fmp4_segment.go#L138-L225) | Derives sample durations from DTS and splits fMP4 parts separately from segments. Test small flushes with longer files to limit loss and inode churn. | [MIT](https://github.com/bluenviron/mediamtx/blob/8243bcddb2d95b7ceeeeb441955ed88b05a3c38b/LICENSE). Valuable design reference for crash windows. Its Go streaming server introduces an additional deployment boundary. |
| [GStreamer splitmuxsink](https://github.com/GStreamer/gstreamer/blob/3e29c9a77650d5d1b860d5538aa9d41883f9f258/subprojects/gst-plugins-good/gst/multifile/gstsplitmuxsink.c#L1-L51) | A segment can exceed target length by waiting for a keyframe. Standalone playback needs closed GOPs. Asynchronous finalization lets new media flow while the old muxer finishes. | LGPL family for this plugin. Audit each element. Graph backpressure and plugin packaging add operational work. |
| [FFmpeg segment muxer](https://github.com/FFmpeg/FFmpeg/blob/3a0867c2bfda4a4d4309ca1a8cbdc6175e67f587/libavformat/segment.c#L912-L945) · [remux loop](https://github.com/FFmpeg/FFmpeg/blob/3a0867c2bfda4a4d4309ca1a8cbdc6175e67f587/doc/examples/remux.c#L150-L175) | The reference stream, keyframe flags and target time govern cuts. The library API requires explicit packet ownership and clock rescaling. Keep the process boundary until direct integration buys a measured advantage. | [Build-dependent](https://github.com/FFmpeg/FFmpeg/blob/3a0867c2bfda4a4d4309ca1a8cbdc6175e67f587/LICENSE.md). The VM's Debian executable enables GPL and libx264. Check the exact linked libraries, build flags, redistribution model and codec obligations before shipping. |

## Evaluation criteria

1. Measure the age of the oldest outstanding verification during a long,
   asynchronously staggered run. A processing backlog that grows with wall
   time is a failure, even when all files are eventually playable.
2. Compare native RTSP ingestion and direct libavformat on the same captured
   **synthetic** RTP packet traces. Include loss, reordering, jitter, B-frames,
   changing parameter sets, open GOPs and clock discontinuities. Reject a
   speedup if it changes playable intervals or weakens isolation.
3. Compare pre-roll retention using event recall and measured bitrate times
   retained seconds. Never mark a deleted interval as a quiet scene.
4. Measure hardware decoding, disk flush latency, power and camera session
   limits on the deployment host. The synthetic VM results cannot establish
   those limits.

[All benchmarks](README.md) · [Recorder modes](../docs/recording.md)
