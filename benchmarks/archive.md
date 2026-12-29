# Fragmented MP4 and persistent verification

On the same 30 synthetic sources, a persistent decoder per camera and
independent fragments in longer MP4 files reduced CPU time by 42%.
The archive wrote 30 files instead of 900. Both runs verified all 19,200
pictures. These short runs cannot establish a production capacity limit.

## Reproduce

Follow [the build guide](../docs/archive.md#record-an-archive). Use
a local Linux filesystem. The baseline used [standalone two-second clips](optimization.md)
and the corresponding release binary and capture driver.

```sh
cargo build --release --locked --features archive
python3 -B benchmarks/watch.py --counts 22 4 4 --seconds 60 --archive-fragments 30
python3 -B benchmarks/watch.py --counts 28 6 6 --seconds 40 --archive-fragments 30
python3 -B benchmarks/watch.py --counts 16 4 2 --seconds 120 --archive-fragments 30 --stagger
python3 -B benchmarks/archive_faults.py
./scripts/check
```

The Debian 13 VM exposed AMD EPYC 9V74 cores with a four-CPU quota and
16 GiB memory, using overlay storage, Rust 1.101.0 and FFmpeg 7.1.5.
The three profile counts respectively select H.264 640×360 at 10 fps,
H.264 1920×1080 at 10 fps and HEVC 1280×720 at 15 fps. Local producers
repeated a four-second test pattern with advancing timestamps. All
fixtures had two-second closed GOPs and no B-frames. Only the 22-source
run spread initial connections over two seconds.

| Trial | Profile counts | Video per source | CPU seconds | Peak PSS | Max queue | Max through commit | MP4 files | Frames |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Standalone clips | 22/4/4 | 60 s | 229.67 | 925 MiB | 4.816 s | 6.899 s | 900 | 19,200 |
| Archive, staggered | 16/4/2 | 120 s | 194.97 | 697 MiB | 0.021 s | 1.740 s | 44 | 27,600 |
| Archive | 22/4/4 | 60 s | 133.97 | 1,004 MiB | 0.955 s | 3.208 s | 30 | 19,200 |
| Archive | 28/6/6 | 40 s | 157.29 | 1,285 MiB | 3.195 s | 7.037 s | 40 | 17,200 |

CPU time includes capture, file syncs, verification, index writes and
shutdown. PSS is sampled across worker groups. Queue and commit times
start after staging and syncing a complete unit. They exclude muxing,
waiting for keyframes, filesystem flush time and blocked pipe writes.
Fragment count and MP4 count differ. The 30-source archive wrote 900
fragments to 30 MP4s, a 96.7% reduction in video file count. This saves
directory operations and inodes. It does not reduce the encoded bitrate.
Peak sampled PSS rose 8.5% in the matched comparison. All 64,000 frames
across the three archive runs matched. No paced run filled its queue.
These single runs preceded final fixes to failure handling, including
the muxer shutdown deadline and recovery acknowledgments.

Archive validation reconstructs each fragment from its indexed byte ranges
and compares decoded checksums, sample sizes, durations and presentation
timestamps with the original source and full-file playback. Byte-identical
files share a post-test decode cache. This independent comparison runs after
timing ends. Repeated images and a short synthetic trial cannot model
all cameras or sustained I/O. In particular, the 40-source trial spent
nearly four CPU seconds per second of footage across the group. Do not
budget additional analytics capacity from that result.

## Design and tradeoffs

1. The existing FFmpeg muxer stream-copies video to a pipe. It emits
   initialization boxes and keyframe-aligned movie fragments with relative
   data offsets. Rust accepts only this box sequence, caps each reconstructed
   fragment at 64 MiB, repeats initialization on rotation, and syncs each
   completed fragment. The writer uses a pending hard link so a crash leaves
   unfinished archives discoverable. A file in the archive can contain
   unverified bytes.
2. One bounded queue carries offsets per camera. Full queues block that
   source and warn. A producer unable to pause can still lose footage.
   Verification reads the bytes back and compares them with their write-time
   CRC32. A separate process receives initialization plus one fragment
   over a private socket and reuses a Linux memory file and frame buffer.
   Each fragment gets a fresh demuxer and codec context so independent
   playback is tested. A failed established worker is replaced and the
   current request retried. A recurring transport failure stops the worker.
3. The verifier drains up to eight available jobs per transaction without
   waiting for a batch. The SQLite WAL uses FULL synchronization. Only
   successful decodes with a keyframe, acceptable durations and contiguous
   timestamps enter the index. There is no cross-camera worker pool. The
   tests measured the combined architecture, so the savings cannot be
   attributed to any single component.
4. Queries verify byte ranges against their CRCs. Identical replays with
   the same bounds are collapsed when adjacent in the results. Different
   bytes for the same times are flagged. Neither checksums nor offsets
   authenticate evidence or establish wall-clock time. Querying a long
   window reads the selected compressed bytes and can be expensive.

## Failure boundaries

- A real SIGKILL with the source still open left three acknowledged
  two-second GOPs readable from eight seconds supplied. The open final
  two seconds remained unknown. The test synchronized on the third
  acknowledgement. Earlier buffered input, a long GOP or power loss can
  enlarge that window.
- With a competing SQLite writer reserving the database, a forced recorder
  termination left no premature coverage. Tearing the pending tail by 31
  bytes and recovering twice returned the same complete six-second prefix.
- Terminating the decoder between two input sessions triggered a retry.
  The test requires all eight adjacent ranges across both sessions.
- Freezing the muxer with SIGSTOP before EOF initially prevented a new
  connection for the entire 12-second test deadline. Both modes now bound
  the close wait by the larger of five seconds and the idle setting. In
  the archive test the supervisor reaped the stalled child and reconnected.
  The synthetic source replayed all eight seconds, restoring full coverage.
  A live-only camera may permanently lose the buffered tail.
- Holding one camera's SQLite write lock filled its one-slot queue. All
  120 frames on a second camera were searchable before releasing the lock.
  The blocked camera showed no uncommitted coverage and recovered its own
  120 frames after release. Both outputs matched their source pictures.
- A changed fragment sequence number survived playback but invalidated the
  original CRC. Recovery initially announced the changed fragment again.
  It now compares previously indexed ranges with their stored metadata,
  logs a mismatch and acknowledges only new entries. A separate test checks
  that standalone recording refuses to write inside an archive directory.
- A corrupted picture in a pending MP4 was rejected while earlier and
  later keyframes remained usable. A one-byte change after publication
  excluded only the changed range. Replaying the original times initially
  duplicated entries. The new test requires one copy in the timeline, the
  correct gap before the next session and all original files retained.
- A per-process 250,000-byte limit forced an actual partial write. The
  initial implementation logged the error and exited successfully. The
  corrected recorder returned failure. The first 20 pictures remained
  identical to the source. This exercises EFBIG. Physical disk exhaustion
  and power loss remain untested.

Four deliberately broken builds in disposable copies confirmed that the
tests catch bypassed checksums, skipped pending recovery, abandoning later
keyframes after a bad picture and dropping a request on decoder restart.

## Dependencies and remaining work

The opt-in Linux path uses ffmpeg-next 7.1 and ffmpeg-sys-next 7.1
(WTFPL wrappers), crc32fast 1.5 (MIT or Apache-2.0), and rustix memory
files. The build requires matching libavformat, libavcodec and libavutil
headers plus libclang and pkg-config. Review FFmpeg library build flags,
redistribution and codec obligations before distribution. No project
license is selected. Linux procfs exposes the memory file to the decoder.
The process boundary limits decoder failure propagation. It is not a
sandbox for untrusted inputs.

Remaining uncertainties include power cuts, slow physical disks, camera
timestamp resets, variable frame rates, open GOPs, B-frames, codec changes,
long outages and multi-day backlog. The test series does not validate any
vendor integration, GPU acceleration, physical camera or production network.

[All benchmarks](README.md) · [Archive storage and playback](../docs/archive.md)
