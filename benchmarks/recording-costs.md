# Recording costs and coverage checks

Compared with [1149f60](https://github.com/coolblu/argus/commit/1149f60a6e1a47fffca41615ab3d12eefc849297)
in a Debian VM on AMD EPYC 9V74 with a four-core quota, Rust 1.101.0,
FFmpeg 7.1.5 and software decoding. All video was synthetic. Capacity on physical
hardware and vendor compatibility require separate tests.

## Six simultaneous recordings

The final recorder preserved 1,680/1,680 pictures across two runs.
The baseline did too. No verification queue filled. Total CPU and memory
showed no clear improvement. The largest gains were in individual operations.

| Build in run order | Matched pictures | Worker CPU | Sampled peak PSS | Slowest close to verified |
| --- | ---: | ---: | ---: | ---: |
| Baseline | 840 | 4.756 s | 160.9 MiB | 202 ms |
| Updated | 840 | 5.127 s | 168.2 MiB | 234 ms |
| Updated | 840 | 4.980 s | 159.5 MiB | 269 ms |
| Baseline | 840 | 5.375 s | 161.0 MiB | 248 ms |

Each [capture](watch.py) used six simultaneous 12 s MPEG-TS inputs over
private sockets. Two feeds per profile shared the same generated file
across all four trials. H.264 ran at 640×360 and 1920×1080 at 10 fps.
HEVC ran at 1280×720 at 15 fps. Packet offsets from ffprobe paced each
picture. The service used two-second groups, three per archive file.
The harness extracted the indexed groups and checked playback against
source timestamps, durations, decoded sizes and pixel checksums.

Worker CPU includes the child processes. Peak proportional set size
was sampled every half second. CI shared the VM during these trials.
Two short runs per version cannot establish a change in tail latency,
power consumption or sustained camera count. The worst observed delay
was higher on the updated build. The measurement includes decoding and
publication, which the MP4 parser microbenchmark excludes.

## What made the first group slow

The four original maxima above lack stage timings. They cannot identify
the cause of the 269 ms sample. Repeating the same six-camera experiment
with temporary per-fragment probes **reversed the order**. The older build
peaked at 272 and 328 ms. [f067c2b](https://github.com/coolblu/argus/commit/f067c2bf3eeb4943e8ea8a5653c603bf4dd32b41)
peaked at 259 and 236 ms. All four maxima were the first 1080p H.264
group. In the 259 ms sample, verification waited 100 µs in the queue,
spent 455 µs reading and staging, 257,419 µs in the decoder request and
1,102 µs committing. Within the request, opening and probing took about
54 ms, processing packets took 144 ms, and observing pictures took 2 ms.
The remaining 57 ms includes process launch, scheduling, IPC and cleanup.

The live verifier now starts its child and prepares the SQLite statements
when the first bytes head to the muxer. A silent connection starts no
decoder. Reconnects reuse the verifier. This overlaps setup with receiving
video and moves some memory use earlier. Verification still waits for
media sync, reads the stored bytes back, checks the checksum, independently
decodes each group and commits it under WAL with `synchronous=FULL`.
Each group retains its own transaction. Offers follow successful commits.

### Stage comparison

Repeat the same packet-paced 12 s inputs and profiles in the VM above.
Use release builds with temporary timers at the archive stages, inside
the worker around format discovery, codec setup, packet processing and
picture observation. Run updated, f067c2b, f067c2b, updated. The probes
record after the measured work. Each arm includes 12 first groups and
60 subsequent groups. Compute p95 by nearest rank across all 72.

| Close to durable index commit | f067c2b | Updated |
| --- | ---: | ---: |
| First group median | 198.8 ms | 166.7 ms |
| Later group median | 129.6 ms | 125.2 ms |
| All groups p95 | 230.2 ms | 190.9 ms |
| Maximum | 289.2 ms | 215.1 ms |

The first request's median time outside the timed worker stages fell
from 54.5 ms to 0.76 ms. Subsequent median packet processing stayed
near 111–113 ms. Changing FFmpeg's `max_ts_probe` to zero or its byte
probe to 32 in separate, pinned decoder runs did not reduce 1080p
discovery time. Both changes were discarded. Decoder CPU, disk stalls
and scheduling remain important. An earlier paired run saw an 89 ms
index commit. A few short trials cannot establish a worst-case bound.

### Release builds without the temporary probes

Run the same comparison in reverse order. No CI job shared these four
trials. The [capture harness](watch.py) matched the complete files and
each indexed group against source timestamps, durations, decoded sizes
and pixel checksums. No verification queue filled.

| Run order | Matched pictures | Worker CPU | Sampled peak PSS | Slowest close to verified |
| --- | ---: | ---: | ---: | ---: |
| f067c2b | 840 | 4.958 s | 161.4 MiB | 223 ms |
| Updated | 840 | 4.407 s | 161.3 MiB | 168 ms |
| Updated | 840 | 4.617 s | 161.3 MiB | 203 ms |
| f067c2b | 840 | 4.668 s | 161.4 MiB | 238 ms |

On the slowest updated fragment the service reported 37 µs in the
queue, 7,664 µs reading and staging, 195,021 µs in the decoder and
763 µs in the index. The 5,446 µs media sync preceded the measured
203,487 µs. The [shutdown summary](../docs/operations.md#interpret-health) keeps the
breakdown for the same fragment even if another fragment spent longer
in the queue. Whole-service CPU and memory varied between comparisons.
These runs are too short to estimate sustained capacity.

### Publication costs

* Open 80 fresh on-disk indexes in alternating pairs, preparing the two
  cached statements early for half. Time the real first admission, then
  reopen and check the row count and merged range. Four indexes saw 480
  admissions each and the rest saw two. Median first admission fell from
  441 to 328 µs. Early preparation itself cost 115 µs. This shifts work
  out of the publication path. Later admissions showed no consistent gain.
* On one VM CPU, stage three generated I420 pictures at 0, 100 and
  600 ms, then seal the two selected pictures. Check dimensions, timestamps
  and every output byte after timing. Run old, new, new, old with 28
  repetitions per resolution per run and exclude the first two. Moving
  the first change over the opener inside the memory file reduced median
  staging and sealing from 218 to 200 µs at 640×360, 2,266 to 1,863 µs
  at 1920×1080 and 13,223 to 12,711 µs at 3840×2160. This only affects
  a requested selection with two changes. The six-camera timing trials
  had no analysis subscriber.

### Live delivery and failures

Repeat with starts spaced one third of a second apart, one live reader
per camera and other VM jobs running. Check the SQLite row and epoch
upon receipt, require sealed files, and compare selected timestamps,
sizes and pixel checksums with the source. Both 12 s release runs
delivered the same 72 pictures in 36 batches. In a separate 48 s run
during CI the updated build matched **3,360/3,360** archived pictures
and delivered 288 selected pictures in 144 batches. No queue filled.
The slowest commit took 216 ms, of which 215 ms was the decoder request.
These readers checked delivery only. No detector or GPU ran.

The [ingest regression](test_ingest.py) kills the decoder after five
source pictures, before the first complete group. Nothing was published
early and playback matched all 40 pictures after replacement. Four
silent reconnects started no decoder. Four separate four-second SD bursts
used one decoder and matched all 160 pictures.

The [archive failure drills](archive_faults.py) held a write lock on
one index while a second camera recorded. No uncommitted coverage became
visible and each camera ultimately matched 120 pictures. Replaying the
input after a stalled muxer restored eight seconds. With a forced
250,000-byte file limit, only the first 20 pictures survived. The
recorder reported the write failure and kept 2–8 s unknown. Recovering
unwritten video requires an independent source.

## Interrupted delivery

A finite session used to succeed if the first picture had reached the
socket, even if the timer interrupted a later picture. With a stalled
reader the baseline exited successfully after four pictures and 36,556
bytes of a fifth. The new worker reported an error after four pictures
and 36,544 bytes of a fifth. It keeps the hard session deadline. Recovery
still depends on a complete recording being available from another source.

The virtual-clock test stops one byte short of completing a second picture.
A separate five-byte pipe forces short writes within the length record
and payload. The history test pauses a download after 100 bytes, records
the same interval live, waits for the recorder to reconnect, then finishes
the transfer. It checks the receipt, fragment count and decoded playback.

Replacing a binary while the service was active also broke capture. The
next child tried to reopen a path that no longer existed. A regression
test replaces a private copy after the worker connects and before the
source clock arrives. Linux now starts the muxer and decoder through
`/proc/self/exe` to keep the parent and its workers on the same build.
Continue to drain the service before package changes.

## Direct RTSP worker

Use two release builds produced with `cargo build --locked --release
-p argus-ingest --features rtsp`. Set `BASELINE_INGEST` to the old binary
and `INGEST` to the new one. The [direct benchmark](adapters/direct.py)
alternates the order of 16 pairs after warming up both executables.

```sh
PYTHONPATH=benchmarks REPEAT=15 taskset -c 3 python3 benchmarks/adapters/direct.py
```

Each trial delivered all 600 timestamps and matched the decoded sizes
and checksums from one generated 60 s, 1920×1080, 10 fps H.264 stream.
The sender repeats a four-second scene over loopback as fast as possible.
The sink reads bytes without running the recorder. A separate `strace -c`
run counted 1,246 → 725 calls across `sendto`, `sendmsg`, `write` and
`writev`, including retries and session traffic. Each picture's length
record and payload can now share a write.

The final median client CPU time was 27.57 → 28.06 ms, elapsed time
115.31 → 118.02 ms and high-water RSS at the first MiB 3,016 → 3,014 KiB.
CPU improved in only seven of sixteen pairs. Earlier builds varied from
3.5% lower CPU to flat. Treat the reduction in calls as the demonstrated
gain. There is no consistent CPU or memory saving for the entire client.

## Isolated costs

Median elapsed time per call across 16 alternating pairs after warm-up,
pinned to one logical CPU. Allocation counts come from a separate run.

| Rust operation | Before | After | Heap allocations before → after |
| --- | ---: | ---: | ---: |
| Read a 24 s fragmented MP4 from memory | 352 µs | 273 µs | 52 → 6 |
| Find gaps across 1,800 ordered intervals | 4.57 µs | 2.14 µs | 10 → 0 |
| Same intervals with a late repair | 19.66 µs | 2.87 µs | 10 → 1 |
| Find gaps across 43,200 ordered intervals | 125.21 µs | 58.63 µs | 15 → 0 |
| Same intervals with a late repair | 615.89 µs | 64.94 µs | 15 → 1 |

The MP4 reader processed one generated 1920×1080 H.264 stream at 10 fps
with 12 two-second groups. The harness checked the complete byte sequence
before timing 24 parses per batch. Scratch space grows as larger fragments
arrive. Each active parser can keep up to 1 MiB between reads. A larger
fragment is still accepted within the existing 64 MiB limit and its
buffer is released before waiting for the next group. Reuse trades some
resident memory for fewer allocations and less zero filling.

The gap inputs are consecutive two-second intervals for one camera. Moving
the middle interval to the end simulates a late repair. The ordered case
borrows the original slice. The other path merges connected runs before
sorting. Widely shuffled, disjoint clips can still require linear scratch
space. The archive already merges many intervals before calling this
function. These times exclude file I/O, SQL, decoding and durable commits.

## Regression checks

Run [the offline CI suite](../docs/ci.md). The Rust tests enforce allocation
budgets on complete and partial coverage, a late repair and warmed MP4 reads.
They also check that a truncated body cannot expose bytes from the prior
group and that a large allocation is released. The test-only
[allocation-counter 0.8.1](https://crates.io/crates/allocation-counter/0.8.1)
is MIT or Apache-2.0, adds no transitive packages, and measures allocations
on the calling Rust thread. It changes the allocator in the linked test
binaries. It cannot count SQLite or FFmpeg allocations. Tokio's MIT-licensed
`test-util` feature supplies paused time. Both stay out of production builds.

The archive test tries all 1,296 four-delivery sequences over six intervals.
After each insertion it checks the SQLite coverage projection and Rust gaps
against an independent tick-by-tick membership test. The bound covers short
delivery orders and duplicate arrivals. Arbitrary concurrency and crashes
remain outside that model.

[All benchmarks](README.md) · [Decoder scheduling](recorder.md)
