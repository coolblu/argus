# Running the benchmarks

[FFmpeg vs Argus](README.md) · [Recording and playback](recording.md) · [Detection and retention](vision.md)

## Setup

Run FFmpeg comparisons only in the [GitHub-hosted reference job](../docs/ci.md#reference-comparisons).
Use its prepared Cargo cache, Python 3.11 or newer, `ffprobe` and FFmpeg
with `libx264` and `libx265`. Run one test at a time from the repository root.
For local Home verification use the [native tests](../docs/ci.md#local-checks).
Use a short, private scratch path on a local filesystem with room for the
build and several GiB of temporary files. Keep the test separate from live
recordings. All camera inputs below are generated locally.

```sh
cargo build --locked --release --manifest-path benchmarks/reference/Cargo.toml \
  --features archive --target-dir target/reference
python3 -B benchmarks/compare_recording.py --counts 1 1 1 --seconds 4 --repeat 1
```

The short check prints a trial and a summary with `"frames": 140`.
A failed media check aborts the run. Use the same FFmpeg version for
the command-line tools and the libraries linked by the release build.
All tests here use software decoding.

## Comparing machines

Record the revision, CPU model, available cores and quota, RAM limit, storage
type, free space, compiler and FFmpeg versions alongside the measurements.
Use the same revision and flags on each host. Run once on a memory filesystem
to isolate CPU cost, then on the intended recording filesystem to include
write and sync latency. Label those results separately.

```sh
git rev-parse HEAD
uname -srmo
rustc --version
ffmpeg -version
pkg-config --modversion libavcodec libavformat libavutil
lscpu
for limit in cpu.max memory.max
do
  if test -r "/sys/fs/cgroup/$limit"; then
    printf '%s ' "$limit"
    cat "/sys/fs/cgroup/$limit"
  fi
done
df -Th target
```

[compare_recording.py](compare_recording.py) writes one JSON line per pair
and a final summary. Check `source_sha256` before comparing machines.
Different FFmpeg builds can generate different input bytes from the same
command. By default the benchmark creates temporary files in `target/`.
To change filesystems, add `--directory /path/to/scratch` to each
command. The directory must exist. To match the VM, use a private
directory made with `mktemp -d /dev/shm/argus.XXXXXXXX` after checking
tmpfs size and the memory limit. The archive service reserves 256 MiB
of free space.

Allow about 20 minutes for the first four comparisons on the reference VM.
The last three stress the recorder. Run those separately on an idle hosted runner.

```sh
(
  set -eu
  out=$(mktemp -d)
  printf 'Results in %s\n' "$out"
  python3 -B benchmarks/compare_recording.py --counts 0 1 0 > "$out/hd.jsonl"
  python3 -B benchmarks/compare_recording.py --counts 2 2 2 > "$out/six.jsonl"
  python3 -B benchmarks/compare_recording.py --counts 4 4 4 > "$out/twelve.jsonl"
  python3 -B benchmarks/compare_recording.py --decode-input > "$out/live.jsonl"
  python3 -B benchmarks/compare_recording.py --counts 10 10 10 --repeat 2 > "$out/thirty.jsonl"
  python3 -B benchmarks/compare_recording.py --counts 14 13 13 --repeat 2 > "$out/forty.jsonl"
  python3 -B benchmarks/compare_recording.py --counts 14 13 13 \
    --seconds 60 --repeat 2 --decode-input > "$out/live-forty.jsonl"
  tail -n 1 "$out/six.jsonl" | python3 -m json.tool
)
```

<details>
<summary>Reference input hashes</summary>

Compare the SHA-256 values below with the last line of each run. The
[VM trials](recording.csv) include the stream mix and run order. Keep
results separate if the input bytes differ.

```text
20 seconds
sd    ac8f1ffa792d97916c750c6be8e9dd7fffb690dd5a50443558d7d306a09e8f43
hd    5b511ab20c182fe1ca03025d5de2dce8445fa306e69c325a4cd84959bab666bc
hevc  1367fe0e3f219a07f79447545d65973aa0f38c1136f4938f2d90c7d95c865089

60 seconds
sd    8844e1f8aa4949be8dddad9db34ffd7cd62329da860e7546eca7b449f303645d
hd    3e4d59907cbcafe1a4af3b936482b9856afa7593065b4e4260a31c1bc89d55ad
hevc  b1afd204ee120716f2df51451046ed379f3c558e02af8117992b6122514bf19f
```

</details>

`--counts` takes the number of streams in each column below. Each profile
uses one `testsrc2` source per run, a closed keyframe group every two seconds
and no B-frames. Each stream has a separate socket and file. The sender
paces pictures at their packet boundaries and spreads starts over two seconds.

| Profile | SD | HD | HEVC |
| --- | ---: | ---: | ---: |
| Codec | H.264 | H.264 | HEVC |
| Frame size | 640 × 360 | 1920 × 1080 | 1280 × 720 |
| Frames/s | 10 | 10 | 15 |
| Target Mb/s | 0.8 | 4.0 | 1.8 |

Each pair runs the two paths in sequence. The order alternates. The
default is four pairs of 20 seconds per stream.
Use `--seconds` in multiples of four from 4 to 120 and an even `--repeat`
to balance order. Check the trial rows for outliers.

- **FFmpeg** copies each MPEG-TS video into one fragmented MP4. Probe time
  is capped at 500,000 µs on both paths. After all files close, a second
  FFmpeg per stream decodes the file with two threads and errors set to
  `crccheck+explode`. It emits timing records via `wrapped_avframe`.
  `checked` includes the copy. Do not add the two columns.
- **Live decode** (`--decode-input`) runs a separate set of pairs. Each
  FFmpeg process copies compressed video to MP4 and decodes the live
  input in the same pass. This removes the second process and defers
  all checks of the saved file to the independent playback test.
  The CSV leaves the copy-only columns empty for those trials.
- **Argus** runs one `serve` process per stream. It writes one archive
  file, syncs each two-second fragment, reads it back, checks the container
  and decoded frames, and commits the result to SQLite while recording.
  There is no detector or external analysis subscriber.
- **Playback** runs after timing. A separate FFmpeg decode compares frame
  CRCs, sizes, presentation times and durations with the source. The harness
  checks the FFmpeg timing records, each indexed Argus fragment and the full
  MP4. Identical files share a cached decode. These checks can catch missing
  or altered output. They cannot detect a frame missing from the input.
- **CPU seconds** sum worker and child user and system time including
  startup and shutdown. Divide by input duration for the average cores
  required to keep pace. Fixture generation, pacing and final comparisons
  are excluded. **Finish** measures seconds from the first scheduled start
  through completion, including staggering and drain. The FFmpeg readback
  starts only after capture. A slow sender can hide an overloaded recorder.
- **Peak PSS** apportions shared pages across processes. Each sample sums
  worker groups via Linux `smaps_rollup` about every 25 ms plus scan time.
  Argus sampling ends when the senders finish. The checked FFmpeg result
  uses the higher peak of the two steps when decoding the saved file.
  Brief peaks can escape sampling. A missing measurement is `null`.
- The summary takes medians for CPU, finish and memory. It reports the
  worst sender delay, most queue-full warnings and longest Argus interval
  from media sync to index commit across trials. The last interval excludes
  collection of the group, muxer lookahead and the sync itself.

## Other recording tests

With the same reference release, compare stream copy, segmentation and
verified recording on a four-second synthetic clip.

```sh
python3 -B benchmarks/media.py --profile hd --counts 1 --seconds 4
```

Expect three results, each with 40 frames. The benchmark checks decoded
pixels and timestamps before reporting CPU time, memory and file counts.

```sh
python3 -B benchmarks/media.py --profile hd --seconds 6 --counts 1 6 --repeat 6
python3 -B benchmarks/verify.py
python3 -B benchmarks/history.py --days 7
python3 -B benchmarks/watch.py --service --seconds 12 --archive-fragments 3 --counts 2 2 2 --stagger
python3 -B benchmarks/failures.py
```

[Media](media.py) rotates unpaced copy, two-second segmentation and
the finite `record` command. [Verify](verify.py) compares full scrubs
with 20 warm CLI queries. [History](history.py) creates an index with a
known gap. Use `--days 365` with several GiB free for the year-long index.
[Watch](watch.py) loops four seconds of each profile, normally pacing
100 ms byte slices. It checks all 840 frames in the example. Add `--restart`
to interrupt one service and replay the unfinished group.
[Failures](failures.py) tests a hard stop, a stalled peer and a 128 KiB
file limit. Expect `healthy_during_stall` to be true and `file_limit.record`
to have no visible bytes. A file limit only simulates a failed write.

## RTSP reader

Build the optional [direct worker](../docs/direct.md). Select an available
logical CPU in place of `3`. [The loopback peer](adapters/direct.py) sends
one four-second scene once or fifteen times, as fast as the client accepts it.

```sh
cargo build --locked --release -p argus-ingest --features rtsp --target-dir target
for count in 1 15
do
  REPEAT="$count" PYTHONPATH=benchmarks INGEST="$PWD/target/release/argus-ingest" \
    taskset -c 3 timeout 180s python3 -B benchmarks/adapters/direct.py
done
```

## Compact build

[build-compact](../scripts/build-compact) targets Debian amd64. It needs
NASM, binutils, patch, xz-utils, a populated Cargo cache and the upstream
[FFmpeg 9.1 source](https://deb.debian.org/debian/pool/main/f/ffmpeg/ffmpeg_9.1.orig.tar.xz).
It checks the [manifest digest](https://deb.debian.org/debian/pool/main/f/ffmpeg/ffmpeg_9.1-3.dsc)
and applies the [slice checks](../scripts/slice-end.patch).

```sh
cargo build --offline --locked --release --manifest-path benchmarks/reference/Cargo.toml \
  --features archive --target-dir target/reference
./scripts/build-compact /path/to/ffmpeg_9.1.orig.tar.xz
export ARGUS_RECORDER="${CARGO_TARGET_DIR:-target}/compact/release/argus-recorder"
readelf -d "$ARGUS_RECORDER" | grep NEEDED
python3 -B benchmarks/compact_integrity.py -v
python3 -B benchmarks/test_recovery.py -v
```

Only the software media libraries are statically linked. The compact
build omits networking, hardware acceleration and encoders. Keep the
system CLI for playback checks. Patch and rebuild explicitly for security
updates. Review [FFmpeg licensing](https://ffmpeg.org/legal.html), including
source and relinking obligations, before distributing it.

## Rust decoder

The [H.264 predictor](prediction) lives outside the recorder workspace.
The [pixel test](prediction/check.py) compares 28 streams against FFmpeg,
in serial and parallel. It also drops, retimes and truncates pictures.
For timings, the [comparison](prediction/compare.py) builds on the same
fixtures. Compile the small [libavcodec driver](prediction/ffmpeg.c)
with the system C compiler. It is used only in this experiment.

```sh
cargo build --release --locked --manifest-path benchmarks/prediction/Cargo.toml \
  --target-dir target/prediction
python3 -B benchmarks/prediction/check.py target/prediction/release/predict
cc -O3 -Wall -Wextra -Werror benchmarks/prediction/ffmpeg.c -o target/decoder \
  $(pkg-config --cflags --libs libavcodec libavutil)
python3 -B benchmarks/prediction/compare.py target/decoder target/prediction/release/predict
```

The comparison pins both decoders to the first available logical CPU.
Each receives identical H.264 access units. First, the harness compares
both outputs with the CLI's YUV420p bytes, then runs one warmup per
decoder. Each of the 20 alternating pairs uses fresh processes. Their
timers cover decoder setup, reconstruction, drain and teardown. Input
framing, packet allocation, process startup and pixel output are excluded.
Each JSON line includes the raw times, median and nearest-rank p95 in µs.

## Viewer

Create the [two-session export](../docs/phone.md) in a test VM with
Chromium and Python Playwright. The loopback test checks gap seeks,
pagination, playback and the initial request budget. Add
`--compare ./previous-view` for a matching earlier export.

```sh
python3 -B benchmarks/phone.py ./recordings/view --repeat 6
```

## Vendor adapters

Use a disposable VM with Node 24, npm, Python 3.13 and uv.
The [pinned client setup](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/adapters/README.md#reproduce)
installs vivintpy and eufy-sdk outside the checkout and builds the Rust
`replay` example. Disconnect the network after setup. In that same shell run

```sh
"$lab/vivintpy/.venv/bin/python" -B benchmarks/adapters/compare.py
```

Each side receives identical synthetic updates or clear video chunks.
Compare the eight per-item times and worker peaks only after the output
digest, frame count and time span match.

## Vision tests

On x86-64 Linux with Python 3.12 or 3.13 the [offline CI checks](../docs/ci.md)
need only two pinned wheels. They run without model weights.

```sh
python3 -m venv target/vision-test
target/vision-test/bin/python -m pip install \
  --only-binary=:all: --require-hashes -r benchmarks/vision-ci.txt
target/vision-test/bin/python -B benchmarks/test_vision.py -v
```

### Model benchmarks

In a separate disposable environment, review the terms of the
[public inputs](vision.sources) and put the files in an absolute directory
`V` under their listed names. The reference used Python 3.12, NumPy 2.3.5,
OpenCV headless 5.1.0.95, ONNX Runtime 1.32.0 and OpenVINO 2026.5.1.
After setup run offline. Choose an available CPU in place of `1`.

```sh
manifest="$PWD/benchmarks/vision.sha256"
(cd "$V" && sha256sum -c "$manifest") || exit 1
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1
export ORT_DISABLE_TELEMETRY=1 OPENVINO_TELEMETRY_DISABLED=1
for m in nano tiny yoloxs v5n v5s v10n v11n v26n; do
  for e in ort ov opencv; do
    taskset -c 1 python3 -B benchmarks/detectors.py "$V" "$m" "$e" || exit 1
  done
done
taskset -c 1 python3 -B benchmarks/evidence.py "$V"
```

[Detectors](detectors.py) measures the full dataset sample. The short
sequential timings used a separate runner. [Evidence](evidence.py)
checks retained clips against source playback. For concurrent recording
and deliberate observer failure, see the [original load commands](https://github.com/coolblu/argus/blob/f115b9c489fecb21774317c3064b9f588471cf75/benchmarks/vision.md#reproduction).

[All benchmarks](README.md) · [Test suite](../docs/ci.md)
