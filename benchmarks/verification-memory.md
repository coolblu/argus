# Verification memory, archive reads and noisy scenes

The largest fleet memory saving came from isolating a smaller FFmpeg
build. The Rust changes bound scratch space for reading the archive and
reduce SQLite log growth. Keep every fragment independently decodable,
keep full synchronization, and leave adaptive analysis opt-in. These
experiments provide no basis for automatically deleting footage.

## Scope and controls

Linux VM, AMD EPYC 9V74, four CPU quota, 16 GiB RAM, overlay storage,
Rust 1.101.0 and FFmpeg 7.1.5. No GPU, camera connection, physical storage,
private video or alarm access. The stock tools generate the synthetic
inputs and independently decode the results in both configurations.

For the 40-source mix use 28 H.264 640×360 and six H.264 1920×1080
streams at 10 fps, plus six HEVC 1280×720 streams at 15 fps. Pace four
seconds of repeating encoded patterns by bytes over local sockets.
Stagger starts over two seconds. Use two-second closed GOPs, no B-frames
and ten fragments per MP4. Each source has its own recorder, muxer and
verification process. Check coverage, byte ranges, rotation and frame
count, then compare source, reconstructed fragments and whole files for
decoded pixel checksums, sizes, durations and timestamps. Only SHA-256
identical inputs reuse a playback decode.

### Separate the effects of the code and build

The baseline uses the [adaptive sampler](adaptive-sampling.md). The revised
recorder bounds archive reads and changes the SQLite page size. Both
were tested with the distribution and reduced FFmpeg builds.

Each 24-second trial recorded 480 fragments in 80 files and matched
10,320 frames. Each scrubbed the first six seconds of one source per
format while recording. No inference during these four runs. Use the
same allocator settings throughout. The first stock trial overlapped
source extraction. CPU contention varied. Treat single-run maxima as
observations rather than a speed guarantee.

| Recorder / FFmpeg | Peak recorder PSS, MiB | Worker CPU, s | Worst verification queue, ms | Worst sync to commit, ms |
| --- | ---: | ---: | ---: | ---: |
| Baseline / stock | 1,136.8 | 72.74 | 529 | 2,299 |
| Baseline / reduced | 346.0 | 57.98 | 32 | 1,036 |
| Revised / reduced | 379.5 | 67.13 | 88 | 1,647 |
| Revised / stock | 1,143.1 | 84.70 | 837 | 2,660 |

The reduced build cut sampled fleet memory by 67–70% within each Rust
revision. The same-build comparisons do **not** demonstrate a fleet
memory or latency win from Rust alone. The revised pair preceded refinements
to duplicate handling and allocation before supervision. No same-time
replays occur in this workload. The last two columns measure maxima across
all sources, from after synchronization. They exclude network, keyframe,
muxing and file flush time. No verification queue filled.

Peak PSS samples worker groups every half-second, including FFmpeg and
decoders. It excludes the load generator, concurrent scrub process,
unmapped memory files, filesystem cache and inference. Peaks between
samples can be higher. The reduced libraries loaded eight entries in
`ldd` on the recorder versus 136 with the distribution build. This count
includes the loader. Both recorder and muxer changed together. There is
no evidence here that fewer linked libraries alone explain the effect.

### Inference failure during capture

Run the reduced profile with adaptive sampling and a low-priority
single-CPU YOLOX-Nano consumer via ONNX Runtime. Kill its scheduler after
a sample reaches two-thirds of the duration. Read every committed end
after termination and require progress through the end of every source.
The independent playback comparisons cover the entire interval.

| Duration / scrub | Matched frames | Fragments | Peak PSS, recorder / observer MiB | Peak queue / sync to commit, ms | Max send lateness |
| --- | ---: | ---: | ---: | ---: | ---: |
| 60 s / 10 s | 25,800 | 1,200 | 406.5 / 91.2 | 473 / 2,098 | 268 ms |
| 32 s / 6 s | 13,760 | 640 | 364.8 / 109.5 | 37 / 1,424 | 201 ms |

The longer trial overlapped other benchmark jobs and preceded the fix
for disappearance of an earlier duplicate. The shorter trial used the
final release binary. After scheduler death, committed ends ranged from
42–44 and 20–24 seconds respectively. Each source subsequently reached
the full duration. Neither trial filled a recording verification queue.
The observer measurement is a single PSS sample before termination.

The longer trial processed 667 pictures, replaced 895 and had 152
unaccounted for at scheduler death. The final trial processed 624,
replaced 206 and had 58 unaccounted for. These totals count two pictures
per successful preview datagram. There were also 343 and 196 skipped
datagrams including deliberate downtime. The residual includes pending
pictures and unreported replacement counts. Median inference including
conversion and postprocessing took 30,140 and 24,123 µs. These losses
in analytics are serious for event recall. They did not alter recording
in these trials. The synthetic producer can tolerate stalls. No conclusion
about 24/7 uptime or a camera's own buffering follows.

### Bounded reads and replay integrity

Verification streams the initialization and body through a 16 KiB buffer
into the reusable decoder memory file, checking the original CRC before
signaling the decoder. Coverage streams to a sink. A second 16 KiB buffer
checks potential same-time duplicates. Equal checksums alone never prove
equality. Large GOPs still consume memory for capture, the memory file
and decoded pictures. The 64 MiB size limit remains. The parent retains
the checked bytes across a worker restart, then releases the memory file
contents. A missing or truncated prior copy is reported separately, so a
good current replay is still available and a scrub signals the problem.

The large-range probe uses **synthetic bytes** to exercise coverage.
Two matching 16 MiB + 7 byte bodies have different file offsets. Verify
that the first alone is returned, flip its last byte, then require only
the intact second copy. Four trials per build per condition alternated
order. Median peak RSS of a stock-linked coverage process fell from
50,996 to 18,784 KiB on duplicates and 35,138 to 18,720 KiB after the
corruption. This isolated measurement uses RSS, unlike the fleet PSS.

### Smaller index writes

Run the actual schema with 43,200 synthetic rows, truncate the WAL at
checkpoint, then add 1,000 separate FULL-synchronized transactions. Turn
off automatic checkpoints for this probe only. Repeat page sizes in
reverse order, run SQLite integrity checks and verify the merged interval.
Both passes yielded these byte counts.

| Page size | WAL bytes | Database bytes |
| ---: | ---: | ---: |
| 4,096 | 18,177,472 | 3,420,160 |
| 2,048 | 9,746,720 | 3,426,304 |
| 1,024 | 5,446,488 | 3,447,808 |
| 512 | 3,154,928 | 3,396,608 |

Use 1 KiB for fresh indexes, a 70% reduction in this log workload.
512-byte pages reduced bytes further with fewer entries per page and
more page splits to investigate at larger scale. Commit times overlapped.
Physical write volume, flash wear and hard-drive latency cannot be
inferred from WAL length. Existing databases retain their page size,
with no rewrite or schema migration. The worker still synchronizes the
media before verification and commits one verified fragment at a time.

## Cold verification and warm browsing

Run six interleaved trials per build on one logical CPU. Each launches a
fresh CLI for the same first two seconds from four-second recordings,
with process startup included. Require one exact fragment range and the
same result from all builds. The cold label refers to processes, with
warm filesystem caches. The reduced profile also includes a shell exec.

| Input | Baseline, stock | Revised, stock | Revised, reduced |
| --- | ---: | ---: | ---: |
| SD H.264 | 52,291 / 114,238 | 42,562 / 124,946 | 5,487 / 33,591 |
| HD H.264 | 51,743 / 310,028 | 61,756 / 313,155 | 6,835 / 213,201 |
| HEVC | 51,808 / 258,469 | 51,858 / 312,978 | 5,958 / 193,743 |

Cells give median **coverage / full verify in µs**. Coverage checks bytes
against the index. Full verification also decodes all 20 or 30 pictures.
This is a cold scrub benchmark. Live verification reuses a worker.
Elapsed time varied under other VM work. A persistent stock-linked
`history --stdin` session on these tiny indexes took 10.6–10.8 µs median
over 200 warm requests per source. History performs only an index lookup
and cannot establish playback integrity. No full decode approached that
latency.

## Detection experiments

The optional adaptive sampler compares averages of centered luma patches
up to 8×8 pixels per cell on an 80×45 grid. At 640×360 this covers the
full luma plane. The cap limits work on HD. Other thresholds, the two
picture limit and the scheduling policy are unchanged. No detector runs
inside capture. The extra work occurs during verification only with
`--adaptive-socket`. Fixed sampling remains available for comparison.

Repeat [the staged experiment](adaptive-sampling.md) with both models, 10 labeled
appearances in each 60-second 640×360 H.264 scene at 10 fps. Check the
entire archive against the source, compare sampled pixels with a separate
decode and verify file hashes after scoring. Score ≥0.25 confidence and
≥0.50 IoU. Both variants use ONNX Runtime CPU. The experiment takes all
available previews without simulating overload.

| Scene | Samples before → now | YOLOX-Nano hits | YOLO26n hits | Hypothetical fragment bytes kept now, Nano / 26n |
| --- | ---: | ---: | ---: | ---: |
| Day | 42 → 42 | 9 → 8 | 8 → 8 | 57.9% / 57.9% |
| Dim | 60 → 42 | 3 → 7 | 2 → 8 | 96.6% / 49.9% |
| Rain | 60 → 42 | 2 → 8 | 3 → 8 | 53.1% / 53.1% |

These fixtures informed the algorithm. The method traded one daylight
hit for better noisy-scene results. Nano triggered 16 times outside
the appearances in dim light. In rain both models would discard 25
of 98 person frames with the simulated one-second padding policy.
This disqualifies detection-only deletion.

### Held-out public footage

[OpenCV vtest.avi](https://raw.githubusercontent.com/opencv/opencv/master/samples/data/vtest.avi)
was separate from the staged fixtures. The benchmark checks its SHA-256
before use. Re-encode the first 76 seconds of 768×576, 10 fps video as
H.264 at 640×360, preserving aspect ratio with side padding. Check all
760 re-encoded frames against playback. At 320×180 preview resolution,
classify occupancy by a person box's bottom center on the lower left lawn.
In coordinates scaled back to the encoded image the region is
80 ≤ x < 356 and y ≥ 225. Manually reviewed half-second samples identify
eight occupied two-second windows from 54–70 s and 28 clear windows
from 0–52 and 72–76 s. Exclude the two transition windows.

Both models reported all eight positive windows and zero alerts in the
28 negative windows with each policy. Fixed used 38 previews, uniform
and adaptive each used 76. Continuous movement consumed the entire
adaptive budget. This one extended visit cannot measure individual
identity, fine event boundaries, missed short crossings or fleet false
alarm rates. Neither model is selected.

## Checks and failure limits

The repository checks passed with the stock libraries, including formatting,
Clippy with warnings denied, documentation, 45 tests including the
doctest in each of debug and release, 12 default recorder tests and seven
offline Python tests. Three tests first demonstrated isolated bright pixels
consuming a motion slot, new indexes using larger pages and an unreadable
prior hiding a valid replay. The latter also checks a truncated file and
a final-byte difference. Mutation tests in separate copies disabled CRC,
omitted rewind, cleared the memory file on restart and broke duplicate
suppression. All four failed the intended assertions.

Both FFmpeg profiles passed the same fault probes. A file-size limit of
250,000 bytes preserved 20 matching frames and marked 2–8 s unknown. A
forced writer lock exposed no pending rows, the other camera continued,
and both eventually yielded 120 matching frames. Killing a stalled muxer
restored the full eight seconds only with source replay. A live device
might have no replay. Independent recording remains essential.

## Reproduce in a VM

Use [the archive setup](../docs/archive.md#record-an-archive) and [offline model inputs](vision.md#reproduction).
Build the Rust binary with the matching 7.1 development headers. Keep
the full distribution tools for generating fixtures and independently
checking output. The default build and CI stay on those libraries.

For the optional reduced profile use a private absolute scratch directory
`T`, GCC, make, NASM and the [Debian source archive](https://deb.debian.org/debian/pool/main/f/ffmpeg/ffmpeg_7.1.5.orig.tar.xz).
The hash matches [Debian's source manifest](https://deb.debian.org/debian/pool/main/f/ffmpeg/ffmpeg_7.1.5-0+deb13u1.dsc).
The benchmark uses the upstream tarball without Debian packaging patches.
Assess security updates and rebuild when necessary. The configure output
reported LGPL 2.1 or later. See [FFmpeg licensing](https://ffmpeg.org/legal.html)
before distributing binaries. No FFmpeg binaries, footage or models are
bundled.

```sh
cargo build --release --locked --all-features
(
  set -e
  cd "$T"
  digest=de668509caf9e35e3cd162473441fdb29538c6d96ed080292b3cf9e6fc5d558f
  printf '%s  %s\n' "$digest" ffmpeg_7.1.5.orig.tar.xz | sha256sum -c -
  tar -xf ffmpeg_7.1.5.orig.tar.xz
  cd ffmpeg-7.1.5
  ./configure --prefix="$T/lean" --disable-autodetect --disable-everything \
    --disable-network --disable-doc --disable-debug --disable-ffplay --disable-ffprobe \
    --disable-avdevice --enable-shared --disable-static \
    --enable-protocol=file,pipe --enable-demuxer=mpegts,mov \
    --enable-muxer=mp4,segment,framecrc --enable-encoder=wrapped_avframe \
    --enable-decoder=h264,hevc --enable-parser=h264,hevc \
    --enable-bsf=extract_extradata,h264_mp4toannexb,hevc_mp4toannexb \
    --enable-filter=null,format
  make -j3
  make install
)
LD_LIBRARY_PATH="$T/lean/lib" PATH="$T/lean/bin:$PATH" \
  target/release/argus-recorder verify "$CAMERA_FIXTURE" 0 2000
python3 -B benchmarks/test_vision.py -v
python3 -B benchmarks/pedestrians.py "$V" "$T/vtest.avi"
python3 -B benchmarks/scenes.py "$V"
python3 -B benchmarks/archive_faults.py
export MALLOC_ARENA_MAX=1 MALLOC_TRIM_THRESHOLD_=131072
python3 -B benchmarks/sample_load.py "$V" --counts 28 6 6 \
  --seconds 60 --scrub 10 --adaptive
```

Set `CAMERA_FIXTURE` to an existing disposable archive. Scope both
environment variables to the recorder process only. The commands above
run the Python benchmarks with stock libraries. The historical reduced
build used an isolated launcher outside the repository. See the
[compact build](compact.md) for a reproducible configuration.

The reduced build omits networking, GPU acceleration,
general encoders, fixture generation and many input formats. It is a
research profile for the supported archive fixtures. It cannot replace
the system installation or establish real camera compatibility.

[All benchmarks](README.md) · [Repeated verification](verification-sessions.md)
