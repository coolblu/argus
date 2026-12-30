# Compare Rust and FFmpeg on an existing archive

The default workspace and [Argus Home](../docs/home.md) use native
verification. The explicit `--native-archive` option selects the same
mode. The comparisons below use the older archive implementation with
synthetic inputs only in [GitHub-hosted CI](../docs/ci.md#reference-comparisons).
Its standalone build and the `--reference` option use a separate target.

## Run one fragment

Start with the [Linux tools](../docs/getting-started.md) and Python 3.12 or
newer. Fetch pinned dependencies before isolating the build from the network.

```sh
cargo fetch --locked
cargo fetch --locked --manifest-path benchmarks/reference/Cargo.toml
cargo build --offline --locked --release --manifest-path benchmarks/reference/Cargo.toml \
  --features codec-shadow --target-dir target/reference
recorder=target/reference/release/argus-recorder
./scripts/smoke "$recorder" recordings/shadow
"$recorder" shadow-export recordings/shadow/fixture 0 180000 > first.mp4
python3 benchmarks/codec_build.py --reference
"$recorder" shadow-export recordings/shadow/fixture 0 180000 > tuned.mp4
cmp first.mp4 tuned.mp4
```

Use fresh output paths. Both builds write the same executable path, so save a
copy of the baseline before the second build for repeated comparisons.
The reference archive build alone omits the optional native codecs. The experimental
feature adds the Rust HEVC 1.0.0 decoder (Apache-2.0) and H.264 1.0.0 decoder
(BSD-2-Clause) with their transitive dependencies. These give an independent
pixel comparison without introducing another system library. Expect larger
binaries, a second decode and an extra packet read per frame.

The optional build script verifies the exact registry archives against Cargo.lock,
extracts them under a temporary directory and uses Cargo path overrides only
for that build. It requires Git. The HEVC patches advance the scan index only
for significant coefficients. The decoder scans in descending order, so
the highest set bit in the greater-than-one mask gives the first matching
position. The decoder also processes groups of 2 to 16 CABAC bypass
bits in one division when all requested bits are buffered. The unary
prefix path counts leading ones from the distance to the upper end of
the arithmetic interval. It falls back to individual bins when a refill
is needed inside the run or the prefix reaches its limit. Tracing keeps
the original per-bit loops.
The H.264 change requires CABAC termination and checks the consumed length.
These changes are experimental. Review the dependency licenses and test
additional streams before considering release.

## Check fragments in the recorder worker

Use the codec-shadow build above with a disposable synthetic archive.

```sh
ARGUS_SHADOW_VERIFY=1 "$recorder" verify recordings/shadow/fixture 0 2000
```

Set this variable only for a single test process. Unset it for normal use.
An unsupported build or value makes the worker unavailable. The switch applies
to all requests from that process to the private decoder worker, including
inspection and selection. It does not affect the separate review decoder.

Both decoders open independent views of the same staged bytes. Each fragment
starts with fresh reference pictures. One FFmpeg frame thread and the Rust
decoder run concurrently with a one-picture queue. A successful reply, preview
or analysis handoff requires agreement on timing, dimensions and every visible
I420 byte through the final drain. Standard error reports one shadow_frames
line per successful comparison. Check the requested coverage as well.

FFmpeg retains its rejection and retry rules. If only Rust fails or the two
outputs differ, the worker exits without a verdict. The supervisor retries the
same bytes in a fresh process. Persistent disagreement can block work and must
be investigated. Keep this experiment off live recorders. It requires FFmpeg
and does not establish native-only evidence verification.

## Output and limits

Supply a camera directory and one exact half-open interval in 90 kHz ticks.
Use `verify DIR --ticks90k START END` to find boundaries. Output is the original
initialization segment followed by a single fragment, preserving its clock.
No new flat MP4 or preview is generated. Save output only on exit status zero.
A missing interval, conflict, failed checksum, decoding failure, disagreement
or timeline mismatch stops the export before media is emitted. Output I/O
failure can still leave a partial file.

The experiment targets independently decodable, fixed-rate 8-bit I420
fragments. H.264 compares pictures in presentation order. It does not independently recover
frame timestamps. HEVC also checks the native frame timestamp and rejects
generated references and reported decode errors. Avoid drawing conclusions
about interlacing, unusual profiles, reordered frames or arbitrary input.

Standard error reports the number of pictures and cumulative microseconds
spent fetching and comparing native pictures on the Rust side.
The reference decoder runs with one frame thread and passes frames through
a one-slot queue. The normal archive verifier keeps its existing thread policy.
This omits initialization, final drain and export. Time the whole command
separately. It includes the reference decode, process startup, SQLite query,
checksum check and output. Compare the same groups in alternating order and
check every byte against the original archive before accepting timings.

## Train the native decoder build

For profile-guided optimization, put trusted, independently decodable synthetic
MP4 fragments (initialization plus one group per file) in a separate directory.
Use both codecs if comparing both. Reserve different fragments for measurements.
Use Linux with the matching Rust llvm-tools component and space for two builds.
The training binary runs native-check directly on each regular `*.mp4` file in
the directory. Symlinks and nested directories are ignored. An empty set or a
failed decode stops the build before the optimized pass.

```sh
RUSTFLAGS="-C target-cpu=native" CARGO_TARGET_DIR=target/trained \
  python3 benchmarks/codec_build.py --train-on recordings/training
host=$(rustc -vV | sed -n 's/^host: //p')
recorder=target/trained/$host/release/argus-recorder
```

The training executable and profiles are temporary. The optimized build uses
an explicit host target so the profile flags apply only to target code. Add
`--native` for standalone fragment decoding. For an archive comparison use
the trained native-verify and keep verify in the original untrained build.
Match CPU flags and core affinity. Time full responses with one group per
request and report CPU time along with latency. Recheck every decoded pixel
and the rejection cases when changing training data or compiler versions.

## Verify an archive with the native decoder

Use the opt-in codec-shadow build from the first section, preferably the
pinned codec_build.py build with the extra H.264 termination checks. Only
use synthetic, disposable archives. For a benchmark on the build host:

```sh
RUSTFLAGS="-C target-cpu=native" CARGO_TARGET_DIR=target/local python3 benchmarks/codec_build.py --reference
recorder=target/local/reference/release/argus-recorder
"$recorder" native-verify recordings/shadow/fixture 0 2000
"$recorder" verify recordings/shadow/fixture 0 2000
```

Omit the CPU flag for a portable binary. Leave ARGUS_SHADOW_VERIFY unset
for the FFmpeg baseline. The native query supports the same half-open ranges,
--ticks90k and --stdin as verify. For timings, keep both sessions open, warm
them up and alternate the same queries. Compare the full rows, errors and
exit status as well as elapsed time.

For read-only indexed verification without linking FFmpeg, use a separate
Linux target with the same pinned sources. This binary exposes native-verify,
native-check, native-decode, native-poster and the internal native worker.
Argus Home also uses index-check and index-poster on its own pre-indexed
fragments. These allow independently supplied sample timing, including
variable frame durations, and return a checked count and dimensions.
The poster mode emits the first picture and checks the remaining pictures.
The stricter archive timing checks remain in native-check and native-verify.
The native archive build has no archive capture, migration, recovery or
export commands.

~~~sh
CARGO_TARGET_DIR=target/reader python3 benchmarks/codec_build.py --native-archive --overlap
target/reader/release/argus-recorder native-verify recordings/shadow/fixture 0 4000
cargo test --offline --locked -p argus-recorder --no-default-features --features native-archive
~~~

Only the reference archive executable links FFmpeg. The native query dispatches only
the Rust worker, including after a restart. The worker also builds with the
native-fragment feature alone, without FFmpeg. It reopens the staged input
for each request, verifies every picture and returns the decoded interval.
The supervisor retains archive checksum, duplicate, index time and retry
checks. This path neither authorizes recordings nor sends preview pictures.
On glibc each native query worker uses a 4 MiB mmap threshold and a 16 MiB
heap trim threshold unless the caller has set those variables. This can reduce
allocation costs at the expense of more resident memory. These thresholds
are not memory caps. Ordinary FFmpeg verification retains its own settings.

### Parallel native queries

```sh
"$recorder" native-verify recordings/shadow/fixture --parallel 0 4000
"$recorder" native-verify recordings/shadow/fixture --parallel --ticks90k 0 360000
```

Place --parallel before --ticks90k or --stdin. The default is serial.
Parallel mode checks up to two adjacent groups with different time ranges
at once. Each worker gets its own staged bytes and retry state. The query
consumes the results in index order, including gaps and failures. Rows for
the same interval still rely on earlier verified copies for duplicate checks.
A second worker starts only when there is a pair to check. Persistent sessions
retain both workers once started.

Use this mode for multi-group windows when two cores and a second worker's
memory are available. It can delay the first result until the pair finishes.
It does not split individual pictures or accelerate a one-group request.
Measure complete query latency through the final done line. Compare the same
ranges, report CPU time per request and distinguish one-group latency from
multi-group throughput.

Native verification and native-check intentionally reject unsupported inputs.
The basic test profile uses 8-bit 4:2:0, an IDR opener and one slice per
picture. AVC uses picture order count type 2 and consecutive reference I/P
pictures with sliding-window marking. HEVC uses a single layer, consecutive
picture order counts and matching timestamps.

With --overlap, both codecs also accept contiguous independent slices. HEVC
allows Main 10 with matching component depths. The native fragment reader
accepts trun composition offsets aligned to the frame duration, within 16
frame periods. Version 0 can use a matching edit delay bounded to the same
window. Version 1 uses signed offsets without a media delay.
Tests cover both encodings with reordered HEVC and
type 0 AVC. The presentation timeline must start at the fragment origin
and have no gaps. AVC compares twice the display index with the decoded
picture order count and holds at most 16 future frames. HEVC compares both
the decoded count and timestamp in display order. Coded dimensions are capped at
4096 by 2304. These checks do not establish general codec conformance.
An unsupported group may appear as a gap even if another player can decode
it. Keep using ordinary verify for production decisions.

## Overlap work within a single fragment

Use a separate target directory for this opt-in synthetic experiment.
Run the builds separately and keep the same CPU limits for both workers.

```sh
CARGO_TARGET_DIR=target/overlap python3 benchmarks/codec_build.py --overlap
target/overlap/release/argus-recorder native-decode first.mp4 > overlap.i420
cmp first.i420 overlap.i420
```

Build the reference first.i420 from the same fragment using the instructions
below. The switch also works with --native and --train-on. Use one archive
query at a time. Two decoder threads can reduce latency but increase CPU
time relative to serial Rust. Avoid stacking this with parallel queries.
The normal build and the default verifier remain unchanged.

For the checked I/P AVC profile, two workers reconstruct adjacent pictures.
The reader waits for the motion-compensation footprint, including interpolation
taps. The publisher holds back the last filtered macroblock row until the
next boundary is settled. Multiple references or more than 512 samples use
the serial path. The threaded path buffers the bounded fragment and emits
frames in validated picture order.

For HEVC, syntax and motion parsing for the next picture overlap
prediction, residual reconstruction and in-loop filtering of the previous
one. Each independent slice has a separate replay plan and reference list.
The next slice must begin at the exact end of the preceding slice in tile
scan order. Reconstruction and filters require a complete picture.
Only motion metadata is available early. The decoder replaces pending
references with the completed picture before dependent reconstruction or
output. This experiment excludes range extensions, PCM, incomplete pictures
and sizes above 4096 by 2160. Both raw output and verification require the
strict picture-order checks in this build. Compare every decoded frame
with the reference and discard partial output on error.

## Native fragment compatibility checks

Build with --overlap and run the synthetic comparison on Linux.

```sh
python3 benchmarks/codec_compat.py target/overlap/release/argus-recorder
```

The test requires FFmpeg with libx264 and libx265. It compares decoded I420
bytes, dimensions, frame count and time boundaries with an independent decode
and known input timing. It also checks damaged configuration records, timing
mismatches and missing, duplicated or reversed AVC slices. HEVC fixtures
in the basic suite always use one slice.

Add --profiles to the command above to test 2, 3 and 4 independent HEVC
slices per picture, damaged slice layouts, B pictures, 10-bit HEVC and
invalid composition offsets. This requires the standalone x265 command.
Use the two-worker pool with WPP enabled for slice generation. The
single-slice libx265 configuration with pools disabled is unsafe for
generating multiple slices here. The fixture generator verifies the slice
count of every sample and checks for actual reordering in the B tests.

The native reader accepts complete parameter sets in the first sample or
in the MP4 avcC or hvcC box. Do not split parameter sets across both.
Short AVC length fields expand into four-byte fields within the fragment
size budget. HEVC uses the declared field width directly. The patched AVC
decoder checks the next expected macroblock at every slice boundary.
In the overlap build, motion compensation waits once for the reference
footprint before borrowing the three planes. HEVC transfers only the used
coefficient rows of larger transforms between stages, reducing DC-only
blocks to one coefficient. It retains full
4x4, transform-skip and bypass blocks.

The standard archive still links FFmpeg. Ingest, remux, clip decoding,
archive verification, preview sampling and export need separate coverage
before the recorder can run without FFmpeg. The muxer rejects reordered
timestamps and the production reader expects fixed cadence without
composition offsets. Reordered fragment support is experimental and does
not change the recording path.

## Decode one archived fragment without FFmpeg

Build the Linux native-only target into a separate directory. Start with a
trusted synthetic fragment consisting of the original initialization segment
and exactly one matching moof/mdat pair. The first.mp4 file above is one
such input. A whole multi-fragment recording is outside this command's scope.

```sh
cargo fetch --locked
CARGO_TARGET_DIR=target/native python3 benchmarks/codec_build.py --native
native=target/native/release/argus-recorder
"$native" native-check first.mp4
"$native" native-decode first.mp4 > first.i420
```

For the unpatched registry decoders, use
`CARGO_TARGET_DIR=target/native cargo build --locked --offline --release -p argus-recorder --no-default-features --features native-fragment`.
The native build omits FFmpeg and does not provide the recording service.
It reads samples with a reusable Rust buffer. Four-byte H.264 length prefixes are
converted in place. HEVC units are sent directly to the decoder.
The normal archive build retains independent ref-counted FFmpeg packets for
frame workers. The two paths share sample bounds, cadence and NAL checks.

Both commands decode every picture. On success they print the picture count,
dimensions and half-open 90 kHz time range on standard error. Only native-decode
writes raw planar YUV 4:2:0 pixels to standard output. Samples are 8-bit by
default. For 10-bit HEVC the summary starts with depth=10 and each sample
is stored in a little-endian 16-bit word. A later error can
leave partial output. Discard it on failure. These commands use the fragment
file directly without consulting the archive checksum or coverage index.
Do not use them to certify evidence, record live footage or replace verify.

The target is independently decodable, fixed-cadence, progressive video with
complete parameter sets and the picture order constraints above. Timing is compared with
the sequence parameters using two clock ticks per H.264 frame or one per
HEVC frame for these test profiles. HEVC output also has to match the
submitted packet timestamps. Raw H.264 output uses the sample table for timestamps.
The stricter order checks above apply to native-check and native-verify. There is no general handling of fields, variable frame rates or
multiple temporal layers. The H.264 sequence parser uses h264-reader 0.9.0
(MIT or Apache-2.0), already pinned by the workspace. It adds Rust parsing
code to the native binary and no system libraries.

For the native-only tests run
`cargo test --locked --offline -p argus-recorder --no-default-features --features native-fragment`.
The all-feature recorder tests additionally compare raw output with the
reference decoder and reject an inconsistent declared frame duration.
