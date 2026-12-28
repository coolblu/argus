# Recording costs and coverage checks

Compared with [1149f60](https://github.com/coolblu/argus/commit/1149f60a6e1a47fffca41615ab3d12eefc849297)
in a Debian VM on AMD EPYC 9V74 with a four-core quota, Rust 1.101.0,
FFmpeg 7.1.5 and software decoding. All video was synthetic. These tests
establish neither vendor compatibility nor capacity on the home server.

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
