# Offline camera ingestion comparisons

The [Rust library](../../crates/argus-ingest/src/lib.rs) processes already delivered
camera metadata and clear video. The optional [direct worker](../../docs/direct.md)
is measured separately. Vendor authentication and device archives remain unqualified. [Camera qualification](../../docs/camera-research.md)
covers the separate checks for direct access and independent vendor recording.

## Results

One synthetic input at a time in a Debian 13 VM on an AMD EPYC 9V74. CPU
quota of four cores, 16 GiB memory limit, workers pinned to the same single
logical CPU. Rust 1.101.0 release, Python 3.13.5, Node 24.22.3 and FFmpeg
7.1.5. Median elapsed time per update or completed video, with median
process high-water RSS in MiB for upstream and Rust respectively.

| Input | Upstream | Rust | Ratio | Peak MiB |
| --- | ---: | ---: | ---: | ---: |
| Vivint JSON update | 3.415 µs | 0.302 µs | 11.29× | 63.0 / 1.2 |
| H.264, 640×360, 10 fps, 2 s | 767.4 µs | 4.39 µs | 174.66× | 57.6 / 1.5 |
| HEVC, 640×360, 15 fps, 589 pictures, 39.27 s | 9.54 ms | 80.1 µs | 119.10× | 71.3 / 7.0 |
| HEVC, 2880×1620, 15 fps, 589 pictures, 39.27 s | 143.06 ms | 17.22 ms | 8.31× | 218.4 / 88.1 |
| Noisy H.264, 1920×1080, 10 fps, 0.5 s, 22 continuation chunks | 22.79 ms | 398 µs | 57.27× | 146.7 / 20.7 |

The largest input was 45,543,633 bytes of compressed video. This tests
the assemblers directly. The SDK's [32 MiB collector limit](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/transport/p2p/recording-download.ts#L75-L82)
would have stopped that transfer earlier. Rust accepts up to 64 MiB of
video messages including headers, with a 4 MiB picture limit. Apply the
bound during collection, serialize transfers per station and report
oversized recordings as unresolved. The larger sample is a generated
stress case. Its bitrate and resolution are independent of the field report.

**Control for an inexpensive TypeScript optimization.** The upstream
[codec scanner](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/transport/p2p/annexb.ts#L18-L52)
checks its offset limit after a generator finds the next marker. That search
can traverse an entire delta picture. In a separate compiled copy, inside
`sniffAnnexbCodec` only, change `nalStarts(buf)` to
`nalStarts(buf.subarray(0, 68))`. Repeat with the same inputs and byte checks.
The small HEVC case took 1.704 ms vs 81.0 µs (21.04×). At 2880×1620 it took
**26.85 ms vs 20.76 ms (1.29×)**. The benefit depends strongly on the
algorithm, input size and copying. Use this smaller margin for planning.
Compare camera wake and transfer delays separately before prioritizing more
CPU tuning.

## What was compared

- [vivintpy camera handler](https://github.com/natekspencer/vivintpy/blob/8fd29929e25597a6ed4778577c681c249efb4ca4/vivintpy/devices/camera.py#L292-L311)
  (MIT) and Rust both parse JSON, check identity and produce one event label
  per message. Python updates its device object and dispatches callbacks.
  Rust returns a label and has no device state or event bus. The measured
  ratio applies to this task only. The workload repeats ten hand-labeled
  cases 100 times per batch, with five warm batches and 50 measured.
  Separately, both workers returned identical labels for a 5,184-message
  cross product of camera IDs and optional fields including blank dates,
  false flags, combined visitor and doorbell updates and unrelated status.
- [eufy-sdk decodeRecording](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/transport/p2p/recording-download.ts#L449-L529)
  (Apache-2.0) runs its unmodified compiled T8030 path in the primary
  comparison. Both sides receive identical clear video messages and build
  a contiguous Annex B buffer **inside** the timer. No audio or sealed
  recordings. Rust requires the archive picture count and ordered source
  timestamps. The SDK also computes an average rate and loss statistics.
  FFprobe supplies packet boundaries independently of both assemblers.
  Each process warms on 15 transfers, then repeats 20–1,000 times according
  to size.
- Eight fresh pairs alternate AB and BA. Times are medians of process means.
  The final output of every process must match the hand labels or original
  FFmpeg bytes, codec, picture count and first-to-last span. Fixture generation,
  startup, input framing and writing the answer are outside the timer.
  Linux `VmHWM` includes runtime, input, warm-up and allocations. These are
  hot repeated inputs. No network, storage, decoding, camera or GPU speed
  follows from these timings.
- In a separate single-transfer test, the Rust handoff wrote directly from
  the received chunks. A 38,810,437-byte noisy H.264 clip (1920×1080, 20
  pictures at 10 fps, 82 continuations) used 38.2 MiB vs 75.2 MiB with a
  contiguous copy. Eight alternating runs per path measured worker high-water
  RSS after output began. Removing handoff headers recovered identical bytes.
  The recorder and verifier run separately.

## Recovery and timing

Use camera notifications to prompt a history read. The SQLite inbox stores
one binding per database and stable recording references, expected frame
counts and retry times. Keep this sensitive state in a private directory.
One consumer per camera can resume unfinished work. Merge overlapping pages
to catch late clips. Surface rejected references and unavailable listings.
A longer version of a station recording invalidates a prior receipt. Only
call `confirm_verified` after durable storage and independent verification.
The caller must enforce that ordering. Retention of completed references,
transfer scheduling and authenticated sessions still need integration.

[Offline CI](../../docs/ci.md) covers these invariants and
[recorder playback](../test_adapter.py). The tests compare decoded checksums
and times after a truncated transfer and complete retry, and after a large
split transfer. Dropping a whole interior 400,000-byte continuation left the
picture count unchanged in **both** assemblers. The recorder rejected the
damaged video and reported the full 500 ms unknown. Require transport
integrity and a genuine finish signal too. Decoding alone cannot detect all
missing bytes.

The 589-picture test preserves compressed video and individual rounded
millisecond stamps in memory. The existing fixed-rate recorder handoff
requires exact 10 or 25 fps and rejects that 15 fps example before writing.
Do not fabricate presentation times, discard the original or mark it
archived. Variable timing, clock mapping and the final picture's duration
need independent evidence. No UTC coverage is inferred from a notification.

The new direct JSON dependency is `serde_json` (MIT OR Apache-2.0). It
provides checked parsing of variable vendor objects and allocates a JSON
tree per page. Bound incoming pages at the session boundary. The inbox
reuses the workspace's bundled SQLite via `rusqlite` (MIT). Neither
upstream client ships with the recorder. They are comparison tools only.

## Reproduce

Use a disposable Linux VM with the [repository prerequisites](../../docs/ci.md),
FFmpeg with libx264 and libx265, Node 24, npm, Python 3.13 and uv. Run from
the repository root. Fetch and review pinned public sources during setup.
No device, account or vendor login is needed. Leave SDKs outside the repo.

```sh
set -eu
lab=$(mktemp -d)
git init -q "$lab/vivintpy"
git -C "$lab/vivintpy" fetch --depth=1 \
  https://github.com/natekspencer/vivintpy.git \
  8fd29929e25597a6ed4778577c681c249efb4ca4
git -C "$lab/vivintpy" checkout --detach FETCH_HEAD
(
  cd "$lab/vivintpy"
  uv sync --python python3.13 --frozen --no-dev --no-build \
    --no-install-project --no-install-package pubnub
)
export EUFY_SDK="$lab/eufy"
git init -q "$EUFY_SDK"
git -C "$EUFY_SDK" fetch --depth=1 \
  https://github.com/mega-yfue/eufy-sdk.git \
  98bed08621a3a1dfd3a97e4a53aaac44c50df30a
git -C "$EUFY_SDK" checkout --detach FETCH_HEAD
(
  cd "$EUFY_SDK"
  npm ci --ignore-scripts --no-audit --no-fund
  ./node_modules/.bin/tsc -p tsconfig.build.json
)
cargo build --locked --release -p argus-ingest --example replay
export REPLAY="${CARGO_TARGET_DIR:-target}/release/examples/replay"
export PYTHONPATH="$lab/vivintpy"
```

Disconnect the guest network and run the comparison. PubNub transport is
unused. The runner supplies already delivered updates to the Python handler.

```sh
"$lab/vivintpy/.venv/bin/python" -B benchmarks/adapters/compare.py
```

Each JSON line includes the output digest, iterations, eight per-item means
in nanoseconds and eight worker peaks in KiB for each side. Arrays list
upstream first, Rust second. Compare results only for matching fixtures.

[All benchmarks](../README.md) · [Camera compatibility](../../docs/camera-research.md)
