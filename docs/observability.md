# Argus Home diagnostics

Use the report before looking through system logs. The recorder samples
itself. It does not run a metrics server, send telemetry outside the home,
or require a separate database, collector or chat service.

## Triage from an agent

Run the reader as the account that owns the recorder data. It is a
read-only Python standard library tool in this checkout. The default
data directory is `~/argus-home/data`. For another installation pass
`--data` with the absolute path of its private data directory.

```sh
scripts/argus-health
scripts/argus-health --stage verify_hevc
scripts/argus-health --history 4
scripts/argus-health --full
```

The script prints one JSON object with schema `argus.health.v1`. Start
with `fresh`, `age_s`, `skipped_slots` and `investigate`. Its exit status
is about report availability. It does not certify that a camera is
recording. A quiet log does not prove continuous coverage.

| Exit | Meaning | Next check |
| --- | --- | --- |
| 0 | A recent snapshot was read. | Review activity, time and capacity before drawing conclusions. |
| 1 | Age is over 150 seconds or the clock is over five seconds ahead. | Check the clock, recorder uptime, current service state and write errors. |
| 2 | No valid snapshot, unknown stage or invalid arguments. | Check the selected installation, ownership and schema. Never loosen permissions to make a report readable. |

By default `report` includes the six highest p95 stages with samples
and up to five recent incident groups. Omitted counts include stages
with no recent successes. Use `--full` for failures without successes,
`--stage` for one timing record and `--history N` for up to 96 retained
quarter-hour snapshots from the last day. The tool rejects unexpected
objects, oversized files, links, unsafe permissions and invalid slots.
Check skipped slots even when the newest valid one is fresh.

## Decide what to investigate

1. Compare `started_ms` and `uptime_ms` first. Counters restart with the
   process. Never subtract counts across a restart. Timestamps ending in
   `_ms` are Unix milliseconds except durations and intervals. Timings
   ending in `_us` are microseconds. All byte rates ending in `_bps`
   are **bytes per second**. Null means the reading was unavailable.
2. Check `pipeline.camera_sessions` for numeric IDs, state, frames, bytes,
   last group, interruptions, peak queue and aggregate verification time.
   `video_bytes` and `audio_bytes` measure encoded payload in checked groups.
   Earlier snapshots omit `audio_bytes`. A nonzero value confirms that an
   audio track is present. It cannot tell you whether the scene was silent.
   Direct live sessions also report milliseconds of source audio included
   in the live stream (`live_audio_ms`) and silence added to keep the
   transport playing (`live_fill_ms`). `audio_gap_ms` counts gaps between
   incoming audio timestamps, including possible silence suppression.
   `audio_late_ms` counts packets arriving after their live interval closed,
   by duration. These values can overlap. Do not add them to infer lost
   coverage. `audio_skew_ms` is the largest absolute difference between the
   relative sender clocks and the initial arrival offset. Argus ignores
   corrections beyond the 220 ms buffer. The buffer adjusts its estimate
   by at most 1 ms per second. Once audio starts, the source sample clock
   determines packet placement. Changing sender reports alone cannot add
   silence or discard sound. A new sequence can start with a fresh offset.
   A short audio tail may arrive in the next group. The live counters
   restart on a new connection.

   Live playback and recording start their clocks on the first accepted
   picture. While establishing an audio timeline, Argus can correct a
   delayed picture's arrival estimate when later pictures show a lead
   beyond the existing wait and packet allowance. A live part waiting
   for sound can be held until the next part or the 220 ms deadline from
   the boundary picture's arrival. Argus checks that deadline as input
   advances. It holds at most one part and never waits on it to save a
   recording. On a repeating keyframe interval, Live View can
   send complete pictures before the next keyframe arrives. This requires
   sound for both parts. The previous group length guides delivery only.
   Actual picture timestamps determine duration and the recording path
   stays independent. Compare inserted silence and source audio on both
   paths.

   For saved media, the camera job in
   `/api/home` reports
   `recorded` in 90 kHz video ticks, `recorded_audio_ticks` for source
   audio and `recorded_fill_ticks` for inserted silence, both at 48 kHz.
   Only published groups count. Subtract `recorded_hold_ticks` from
   `recorded` to exclude known holds in the presentation timeline.
   `recorded_no_audio_ticks` uses the 90 kHz picture clock for Ring
   groups with no audio track. A missing track can leave both 48 kHz
   counters at zero. Compare durations and inspect interruptions and
   the actual saved sample tables before drawing conclusions.

   To investigate a direct Ring session, compare these fields over the
   same interval. A retry count alone cannot measure missing footage.

   - `video_gap_ms` sums positive differences between the end of a verified
     group and the start of the next on the same media clock. It includes
     jumps in that clock. `clock_reversals` counts backwards boundaries.
     Within those forward gaps, `blocked_frames` counts dependent pictures
     received while waiting for a new key frame. `key_wait_ms` is the part
     of `video_gap_ms` from the first such picture until usable video returns.
     The rest of a gap can include a missing picture or a clock jump.
     Neither counter measures network packet loss. `video_hold_ms` counts
     holds inside a saved presentation, including waits where source audio
     was retained. `missing_audio_ms` counts time with no Ring audio
     track. Do not add these overlapping audio and video counters together.
     Recovered audio does not imply a recovered picture.
   - `retries` counts attempts to recover. `reconnections` counts recoveries
     with verified groups on both sides. `reconnect_ms` estimates the time
     between those groups from their first packet arrivals and the previous
     duration. It includes arrival jitter. These totals span the camera job,
     exclude initial startup and leave unfinished outages unmeasured.
   - `last_ring_end` is the last close or error indication for the active
     input in this recording or viewing job. It persists through retries.
     Check `at_ms` before attributing an interruption to that indication.
     Compare `stream_ms` since the start of this connected stream, including
     successful handoffs, with `input_ms` on the most recent peer. Both
     restart after a full reconnect. `same_session` reports whether the last
     handoff kept the same provider session identifier. A new identifier
     can still refer to the same underlying camera stream. No identifier is
     logged. `talk_negotiated` means both peers agreed to bidirectional
     audio. It says nothing about microphone use or whether the doorbell
     applied a specific timeout.
     `since_ping_ms` and `since_pong_ms` measure the age of each
     keepalive at close. Null means no matching sample.
     When available, `close_code` reports a small numeric provider code
     (0 to 63). A close with a timeout code alone cannot establish a missed ping.
     `close_ping_timeout` requires an explicit ping timeout. A normal close
     does not identify who set a deadline. The field can be absent for
     transport errors, local stops and older snapshots.
   - `ring_video` describes the current WebRTC peer and resets on replacement.
     `audio_packets`, `audio_breaks` and `audio_wait_ms` report delivered
     audio packets, discontinuities and the largest observed assembly delay.
     The receiver allows 145 ms for reordered audio after later packets
     arrive. The 220 ms media deadline still limits waiting for sound.
     The peer snapshot is refreshed during a picture stall. After two
     consecutive healthy keyframes, the recorder waits for two measured
     keyframe intervals plus 500 ms, bounded to 4.5–12 seconds since the
     last accepted picture. A loss or refresh request keeps the previous
     estimate until another uninterrupted interval is available.
     `frames` counts frames delivered by WebRTC, including frames that may
     still need a reference. `breaks` counts discontinuities reported by WebRTC.
     `max_frame_packets` is the largest packet sequence span of a delivered
     frame. `max_assembly_ms` measures the longest delay from its first packet
     to delivery, including any reordering and retransmission wait.
   - `rtx` indicates a retransmission payload mapping. The receiver samples
     `packets`, retransmission requests (`nacks`), picture refresh requests
     (`plis`), `jitter_ms` and round-trip time (`rtt_ms`) once per second.
     `ice_rtt_ms` samples the active connection's ICE round trip separately.
     The media receiver can lack a round-trip estimate even on an active path.
     Null means unavailable. Requests do not prove that a packet was repaired.
     Counts and times can overlap. Check the saved files for actual coverage.
   A null list indicates a busy lock. An empty list means no active local
   jobs. `viewers` counts registered on-demand viewers. Watching a recording
   does not register a separate capture job. In the loopback lab, `linked_free` reports spare
   provider slots. Production disables that provider. A free slot says
   nothing about available cameras.
3. Look at recent `incidents` by `stage`, `code` and optional numeric
   `camera`. The last 32 groups are retained. Repetitions less than 60
   seconds apart increase `count`. A single failure can surface in several
   stages. Check `first_ms` and `last_ms` against the incident interval.
4. Compare `n`, `median_us`, `p95_us`, `max_us` and `sampled_us`. Only
   successful completions from the last 15 minutes count, capped at the
   newest 256 per stage. Median averages the middle pair to whole
   microseconds. p95 uses nearest rank. A single observation is weak
   evidence. `sampled_us` sums those elapsed durations. Parent and child
   stages overlap, and elapsed time includes waiting. Do not add stages
   to infer CPU cost. `active` is instantaneous. `ok`, `failed`,
   `cancelled` and successful `bytes` are cumulative since startup.
5. Compare the stage with `resources.app` and `resources.host` over the
   same period. Explain the evidence, uncertainty, and smallest next
   read-only check. Get authorization before any configuration change,
   service operation, device action or deployment.

| Signal | What to distinguish |
| --- | --- |
| `connect`, `first_keyframe`, `capture` or `retry` | Transport establishment, waiting for a decodable group, gaps and reconnects. A frozen or cached preview is not proof of current video. |
| `trigger` | An event asked an armed camera to record. `code` names the source, such as `manual` or another camera reporting motion. A clip starts only when the camera is set to record on events, is idle, and is past its debounce; otherwise the event is skipped. A trigger cannot establish that the upstream event was timely or complete. |
| `ring_peer` with `loss`, `clock_gap` or `clock_order` | WebRTC marked a discontinuity, a group had an outlying forward interval, or two pictures had conflicting or reversed times. Check published coverage on both sides. A gap can be identified when the next independent picture closes the group. An identical adjacent replay is skipped without an incident. |
| `ring_peer` with `timing` | A continuous Ring call supplied unusable media timing. Argus keeps verified groups and retries the input. A storage or verification error can still stop recording. |
| `ring_refresh` | `initial_key` means the first incoming video could not start playback and Argus requested a keyframe. During a stall, `waiting_for_key` means new video reached the peer, `audio_only` means only audio advanced, and `no_media` means neither advanced since the last check. These counters cannot localize upstream loss. |
| `live_wait` | Authenticated Live View responses include same-origin `Server-Timing` values in milliseconds. Compare `access` and `live` (request checks and waiting for media) with the browser's time to first byte. Direct parts report `part-age` since publication and, when available, `part-interval` since the previous publication. For a joined opening these describe the newest part. These measurements overlap. They cannot establish camera-to-screen latency. |
| `motion_alert` | Check access, stale or full queues and provider delivery. Success indicates provider acceptance or expiry processing. A device can still suppress a notification. |
| `ring_end` | A fixed category for a remote close, a provider error or a WebSocket close. Includes setup and replacement calls. Use the camera's `last_ring_end` for the active stream. The report excludes provider text and identifiers. |
| `motion` | Time processing the brightness grid after verification. Bytes count grid samples. A missing grid means unknown activity. Capture continues with a valid poster from an older reader. This metric excludes decoding and does not establish delivery of a Ring alert. |
| `ring_ticket` or `ring_signal_tls` with `slow` | Ring had not answered a connection step within one second. Argus started a second request, on another Ring address when one exists, and used the first success. |
| `ring_prepare`, `ring_handoff`, `ring_retire` | Establishing an overlapping call, matching its media to the running recording and releasing the previous call. An unmatched attempt leaves the current stream in place. Check `retry` and the camera interruption count to distinguish reconnects. |
| `archive_audio` | Time to attach audio to a completed group, including any extra wait for late packets. Check source and fill counts separately. |
| `preserve_parts` | The camera kept recording with the existing files after a timing, size or format error during consolidation. Check the individual files and the `consolidate` error. |
| `queue_wait` and `decode_wait` | Queued media versus waiting for one of two decode slots. A high peak alone does not establish sustained congestion. |
| `verify_h264`, `verify_hevc` and `thumbnail` | Native validation of one group, including subprocess and result validation, versus conversion of a checked frame to JPEG. Compare similar clips and frame counts. |
| `index`, `live_pack`, `pack` and `consolidate` | Preparation for verification, live fragment packaging, MP4 generation and grouping complete segments. |
| `catalog_wait`, `file_sync`, `commit` and `publish` | Catalog lock contention, durable file work, the database transaction and the outer publication path. Compare disk pressure and available space. |
| `discovery` | One user-requested search, including the three-second listening window. An empty list is a successful search. A partial result means one method failed. `discovery_wait` means the ten-second cooldown is active. No candidate addresses or stream paths are retained in diagnostics. |
| `devices`, `linked_view` and `linked_answer` | Listing shared devices, accepting a request and receiving a provider answer. An answer alone never proves a picture reached the browser. A later provider error appears as `linked_signal`. |
| `storage` | Listing, connecting and selecting recording drives. Check for a changed drive, unavailable helper or active recording before retrying. |
| `drive_review` | Owner checks for a new drive. Existing signatures, nonzero sample data or incomplete reads block formatting. |
| `drive_format` | Single confirmed operation. For an unknown result, verify the actual filesystem. Never automate a retry. |
| `drive_reopen` | Startup check for a registered drive. The selected drive runs first. While a check is pending the app remains available. Check drive power and the helper if it fails. |
| `access`, `home`, `media_open` and `admin` | Access decision, library overview, opening a media response and diagnostics. HTTP timings end when the response is created, before streaming finishes. |

During setup, `storage_task` in `GET /api/home` shows checking, formatting,
connecting, selecting, importing, verifying or limits. An idle recorder
reports null. It names the operation without identifying a person or disk.
A busy response means the request did not start. Never retry a format
automatically if its result is unknown.

Check `pipeline.storage.state` first. Only `ready` permits saving.
`paused` means there is no selection, `offline` means the selected
location could not be verified, and `read_only` means it cannot be
written. Older snapshots omit this field. The agent report flags
blocked states without exposing paths or labels. Compare `available`
with the library-wide `limit`, `bytes` including `pending`, and the
selected location's `free` space minus `reserve`. See
[recording storage](storage.md) for recovery. Do not clear clips, pending files,
or unknown paths during triage. `observer.write_failures` counts failed
diagnostic writes. Capture continues if a report cannot be saved.
The stored report describes the preceding completed write. Its own
`at_ms` is the timestamp to use for freshness.

## In the app

Choose **Admin mode** from the privacy button or **Storage**. It is a
personal display preference. Every authorized family member has the same
rights. On **Admin**, choose **Argus**, **Linux host**, **Stages** or
**Incidents**. Drag the timeline through 5, 15 or 60 minutes of readings,
then choose **Go live**. Missing observations break the line. Sort stages
by p95, median, total sampled time, sample count or failures. **Agent
report** downloads a private JSON copy of the current in-memory report.

`GET /api/admin/diagnostics` uses the normal private application checks
and returns up to 360 readings at ten-second intervals. Use
`?after=<last sample at_ms>` for newer samples only. A changed start time
or a backward clock change invalidates the cursor. Fetch the full history
again. The browser pauses diagnostic polling in the background. No camera
is opened to generate a report.

## Reading Linux metrics

- Total CPU is a fraction of the whole host. A service at 100% uses one
  logical CPU and may exceed 100%. Process CPU and CPU charged for
  completed children are separate readings. A busy child may only appear
  when it exits. Avoid adding these to the service total.
- When the recorder runs in its own `argus-home.service`
  [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html), the
  service counters include workers, memory, file cache, kernel memory,
  limits, pressure and I/O when available. A standalone test falls back
  to the main process. RSS and a cgroup memory charge measure different
  things. External connector processes have their own resource costs.
- [Pressure](https://docs.kernel.org/accounting/psi.html) uses the Linux
  `some avg10` percentage. Compare CPU, memory and I/O stalls over time.
  [Disk counters](https://www.kernel.org/doc/html/latest/block/stat.html)
  describe the selected recording filesystem where exposed. Changing
  devices resets the rate baseline. A paused or missing location has no
  current disk sample. Service I/O can still include catalog activity.
  Network traffic sums
  non-loopback interfaces and can count a tunnel and its transport.
- The first sample has no counter deltas. Missing kernel files, resets,
  unavailable service boundaries and transient locks remain unknown.

## Retention and privacy

The sampler keeps one hour in memory and saves a report at startup,
roughly once per minute, after restoring the selected drive and when it
sees new incidents. It rotates through 96 slots in `data/diagnostics`. Each slot covers
15 minutes and is capped at 64 KiB, for at most 6 MiB of completed
snapshots. Slots are replaced on use. An interrupted write can leave a
staging file. There are eight staging names, `.pending-0` through
`.pending-7`, capped at 512 KiB of additional Argus data in total.
Argus skips occupied names. If all eight are occupied, new reports
pause, the service records a write failure and capture continues.
Check these names when reports are stale. Confirm the cause and get
approval before any cleanup. Stopping the service does not erase old
files. The directory is private and files are owner-only.
Stderr receives compact incident notices and observer health failures.
Existing journal retention applies.

Reports omit device labels, stream URLs, account details, WebRTC
payloads, media and raw provider messages. They still reveal usage
patterns, timing, capacity and numeric IDs. Keep them private.
