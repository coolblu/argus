# Recorder memory and verification costs

Two changes have different effects. Reusing a recovery worker removes
process launches between clips. Linking a small FFmpeg build into the
recorder reduces startup work and memory across its child processes.
The latter is an opt-in VM experiment. Keep the distribution libraries for
the normal Debian package so it continues to receive system updates.

## Build and boundaries

Use the [Linux build prerequisites](../docs/getting-started.md#prerequisites)
plus NASM, binutils, patch, xz-utils and a populated Cargo cache. Provide the
[upstream 9.1 source archive](https://deb.debian.org/debian/pool/main/f/ffmpeg/ffmpeg_9.1.orig.tar.xz)
locally. The [script](../scripts/build-compact) checks the SHA-256 from
[Debian's manifest](https://deb.debian.org/debian/pool/main/f/ffmpeg/ffmpeg_9.1-3.dsc)
before extraction. The [strict slice checks](../scripts/slice-end.patch)
reject missing termination and unread nonzero data beyond CABAC lookahead
in H.264 and HEVC. See the [loss experiments](native-decoding.md) for
the remaining limits. Run the integrity check before using this build.

```sh
cargo build --offline --locked --release -p argus-recorder --features archive
./scripts/build-compact /path/to/ffmpeg_9.1.orig.tar.xz
export ARGUS_RECORDER="${CARGO_TARGET_DIR:-target}/compact/release/argus-recorder"
readelf -d "$ARGUS_RECORDER" | grep NEEDED
python3 -B benchmarks/compact_integrity.py -v
python3 -B benchmarks/test_recovery.py -v
```

Only the recorder's media libraries are statically linked. Its embedded
FFmpeg handles MPEG-TS, MOV/MP4 and raw H.264 and HEVC input, software
decoding and video remuxing. It excludes network protocols, hardware
acceleration and encoders. Direct RTSP runs in the separate ingest worker.
Keep the system FFmpeg CLI for commands that invoke it and for independent
playback checks. The [decoder comparison](decoder-costs.md) covers the
current build, the limits of the check and the unmodified library.

This uses the upstream source without Debian packaging patches. Track
security fixes, update the pin and rebuild explicitly. Cargo audit does
not cover these C libraries. Configure reported LGPL 2.1 or later.
Review [FFmpeg licensing](https://ffmpeg.org/legal.html), including source
and relinking obligations, before distributing a statically linked build.

## Earlier measurements with unmodified FFmpeg 7.1.5

Use the [original script](https://github.com/coolblu/argus/blob/3f3737ea53bcac55a37ca22e6d3a2bbd2c412ee5/scripts/build-compact)
with [the matching source](https://deb.debian.org/debian/pool/main/f/ffmpeg/ffmpeg_7.1.5.orig.tar.xz)
to reproduce these historical numbers.

Debian 13 VM, AMD EPYC 9V74, four-core quota, Rust 1.101.0, FFmpeg
7.1.5, release builds. Baseline is
[eb72a40](https://github.com/coolblu/argus/commit/eb72a4070802f60ac9453cde0888958435eca112)
with system FFmpeg. **Reuse** changes only the Rust recovery path.
**Compact** includes both changes. Rebuilding with the script produced
the same SHA-256 as the compact binary used for timings.

Each generated [source](media.py) lasts 12 seconds. H.264 runs at 640×360
or 1920×1080 at 10 fps and HEVC at 1280×720 at 15 fps. All use two-second
closed groups. CPU includes child processes. Peak proportional set size
(PSS) samples recorder process groups through Linux procfs. It excludes
unmapped storage and the load generator. Short runs can miss brief peaks.

### Archive queries

For each source, record once and check playback against the original.
Query six different two-second intervals, alternating build order.
Check the exact fragment and interval in each reply. These are medians
for a new process per query with warm filesystem caches. Sample PSS
every 3 ms.

| Full verify | Elapsed, ms | CPU, ms | Peak PSS, MiB |
| --- | ---: | ---: | ---: |
| 360p H.264 | 105.24 → 31.67 | 103.93 → 31.05 | 27.73 → 9.31 |
| 1080p H.264 | 183.61 → 117.69 | 182.75 → 117.25 | 35.84 → 17.44 |
| 720p HEVC | 179.19 → 113.11 | 177.58 → 112.45 | 34.96 → 16.90 |

The 360p case saved at least 50% on all three measures. Longer decodes
benefited less. Repeating each request six times through one
`verify --stdin` process brought elapsed time per request to 36.73 → 23.96 ms,
129.74 → 124.80 ms and 132.10 → 111.93 ms respectively. Most of the
advantage comes from process startup. A fresh `coverage` query took
32–40 → 2.3–2.8 ms across the three profiles. It checks stored bytes
without testing playback and cannot substitute for verification.

### Recovery

Split each source into three standalone four-second MP4s by stream copy.
Send all nine clips through one camera's [history socket](../docs/direct.md#recovery)
while live input is idle. Run baseline, reuse, compact, then reverse the
order. Report the mean of two runs. Receipt time runs from the first
offer to the last durable acknowledgment. CPU includes service startup
and shutdown. Sample PSS every 10 ms.

| Build | Decoder launches | Nine receipts | CPU | Peak PSS |
| --- | ---: | ---: | ---: | ---: |
| Baseline | 9 | 2.335 s | 2.344 s | 37.5 MiB |
| Reuse | 1 | 2.266 s | 2.210 s | 43.2 MiB |
| Compact | 1 | 1.782 s | 1.745 s | 19.3 MiB |

The regular build spent 5.7% less CPU and used 15% more peak memory
during recovery. One idle decoder can overlap the next remux. The decoder
belongs to one camera listing and starts only when there is work. Each
fragment opens its own codec. A failed verification discards the worker.
The live verifier remains independent. All six runs matched each of 420
pictures, 18 indexed groups and the merged interval. A separate regression
test changes codec and dimensions across a two-second hole. It found
two decoder launches on the baseline and one after reuse, preserving
the gap and all 60 pictures.

### Six live cameras

Use [capture](watch.py) with two copies per profile, starts aligned,
packet offsets from ffprobe to pace each picture, three groups per
file and no analysis reader. Sample worker PSS every 500 ms. The last
column measures the longest interval from completed media sync through
the durable index commit.

| Build in run order | Worker CPU | Peak PSS | Slowest verification |
| --- | ---: | ---: | ---: |
| Baseline | 5.362 s | 170.7 MiB | 185.1 ms |
| Compact | 5.135 s | 61.7 MiB | 194.1 ms |
| Compact | 4.243 s | 61.7 MiB | 200.0 ms |
| Baseline | 5.138 s | 161.3 MiB | 196.3 ms |

Mean sampled peak PSS fell 63% and mean worker CPU fell 11%. The
largest observed latency increased slightly. The 199,989 µs sample
spent 1,173 µs queued, 47,904 µs reading and staging, 150,108 µs in
the decoder request and 801 µs in the index, with rounding per stage.
These samples cannot establish a worst-case bound. The recorder still
reads and checks the synced bytes, independently decodes each group and
commits each successful group under SQLite FULL synchronization.

### With live analysis readers

Stagger the six starts evenly over two seconds and attach one local
reader per camera. At each notification check the committed SQLite row,
file seals and selected picture bytes against the decoded source.
Run compact, baseline, baseline, compact. No detector ran in this test.

| Two 12 s trials per build | Mean worker CPU | Mean peak PSS | Largest verification time |
| --- | ---: | ---: | ---: |
| Baseline | 5.477 s | 162.3 MiB | 249.6 ms |
| Compact | 4.429 s | 63.8 MiB | 287.3 ms |

The readers received identical selections in all four runs, 72 pictures
in 36 batches per run. Memory savings persisted. Of the 287.3 ms peak,
285.7 ms were inside the decoder request. The other compact trial peaked
at 172 ms.

One longer run per build used the same six readers and 48 s per source.
Baseline ran first. Peak PSS fell from 162.4 to 65.9 MiB. CPU fell from
15.644 to 15.205 s (2.8%) and the slowest commit moved from 228.5 to
209.1 ms. Each run matched 3,360 pictures and the same 288 selections.
The change in peak latency reversed direction between experiments.
The repeatable gain was memory.

Across the ten capture runs above, all 13,440 recorded pictures
matched the sources in timestamp, duration, decoded size and checksum.
The harness checked both individual fragments and complete files. No
verification queue filled. These totals include both builds and repeated
inputs.

### Fault checks

The [storage and worker drills](archive_faults.py) exercised the compact
release. A 250,000-byte limit preserved the first 20 pictures and reported
the missing 2–8 seconds. A blocked index kept uncommitted footage private.
The healthy and recovered paths each matched 120 pictures. A stalled
muxer was reaped and source replay restored eight seconds. These checks
require retained source footage to repair a gap. They cannot establish
power-loss durability, camera compatibility or GPU performance.

[All benchmarks](README.md) · [Alternative decoders](decoder-costs.md)
