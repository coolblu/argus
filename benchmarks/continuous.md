# Continuous recording with per-clip verification

This experiment kept one FFmpeg muxer per source, decoded each closed
clip in a separate FFmpeg process and published verified intervals in
a per-camera SQLite database. The [fragmented archive](archive.md)
uses a different strategy. Both can slow ingestion when verification
falls behind.

## Reproduce

Run the [setup](README.md#setup) on an otherwise idle VM. The release build
used Rust 1.101.0, Debian 13 x86-64, FFmpeg 7.1.5 and an overlay filesystem.
The VM exposed five logical CPUs (AMD EPYC 9V74) with a four-CPU quota and
16 GiB memory. All transport used local Unix sockets and synthetic media.
No inference, GPU, network cameras or physical storage tests ran.

```sh
python3 -B benchmarks/watch.py --counts 16 4 2 --seconds 120 --stagger
python3 -B benchmarks/watch.py --counts 22 4 4 --seconds 40
python3 -B benchmarks/verify.py
```

## Capture, verification and indexing

The three counts correspond to 640×360 H.264 at 10 fps, 1920×1080 H.264 at
10 fps and 1280×720 HEVC at 15 fps. Each fixture repeats every four seconds
with advancing timestamps. A successful run requires the exact expected
two-second clip ranges for every source and matching decoded frame checksums,
presentation times, sizes and durations. Identical files share a verification
cache in the benchmark only. Each recorder always performs its own decode.

| Inputs | Duration per input | Clips | Frames | Wall time with drain | Worker CPU seconds | Peak sampled PSS | Max sender lag |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 22 staggered | 120 s | 1,320 | 27,600 | 123.82 s | 348.57 | 561 MiB | 240 ms |
| 30 synchronized | 40 s | 600 | 12,800 | 44.14 s | 151.94 | 896 MiB | 334 ms |

All expected clips and pictures matched. Neither run filled the eight-job
queue. The 22-source run logged no verification delay above the two-second
warning threshold. A separate synchronized 22-source trial reached 3.38 s.
At 30 synchronized sources, the worst delay from file modification to
starting verification was 4.714 s, before decoding and committing. During
that delay a query may report recent footage as unknown. With 151.94 CPU
seconds for 40 seconds of input and a four-CPU quota, the VM had little
headroom for any additional work. These individual observations do not
establish a safe stream limit or isolate the effect of staggering starts.

## Coverage query

The indexed command returned exactly the first clip for the first second of
a 1080p H.264 history. For comparison the integrity command decoded every
file, checked the names and verified the gap calculation.

| Two-second clips | Mean of 20 indexed CLI calls | One exhaustive scrub |
| ---: | ---: | ---: |
| 1 | 3.405 ms | 0.881 s |
| 3 | 3.748 ms | 1.115 s |
| 9 | 1.611 ms | 3.210 s |

These are warm, local lookups including process startup. The scrub timing
also includes process sampling. This small run cannot predict query cost
for a year of recordings. A metadata check can detect missing or replaced
evidence but cannot establish that all bits remain readable.

## Failure boundaries

The [integration tests](../crates/argus-recorder/tests/watch/mod.rs) cover
stalled and truncated input, a reconnect gap, a blocked SQLite writer,
a forced kill between linking and committing, repeated recovery, a full
queue, file changes and a deliberately unreachable free-space reserve.
A missed interval remains unknown. The low-space test leaves real free
space available. True ENOSPC, power loss, sustained write latency, clock
rollover and multi-day queue stability remain unmeasured.

At two seconds per file a continuously active camera creates 43,200 files
per day. Before a long deployment, test longer segments with independent
keyframe boundaries, directory partitioning, retention and recovery on
large histories. Keep the small cuts for fast synthetic fault tests.

[All benchmarks](README.md) · [Fragmented MP4](archive.md)
