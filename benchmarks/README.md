# Argus benchmarks

[Setup](#setup) · [Methods](methodology.md) · [Test suite](../docs/ci.md)

These reports cover recording, playback and video analysis in Linux VMs.
Some describe earlier designs. See the [recording guide](../docs/recording.md)
for current behavior. Use the same media and environment when comparing
builds. Camera counts in the reports describe test loads.

## Recording and playback

| Topic | Reports |
| --- | --- |
| Camera inputs | [Direct RTSP and backfill](direct-ingest.md) · [Vendor adapters](adapters/README.md) · [Short sessions](sessions.md) |
| Missing footage | [Packet loss](packet-loss.md) · [Transport boundaries](transport-recovery.md) · [Source clocks](stream-integrity.md) |
| Recovery | [Per-camera isolation](camera-isolation.md) · [Recorder crashes](soak.md) · [Service and disk failures](service-reliability.md) |
| Archive | [Timestamps and upgrades](archive-timing.md) · [History queries](history.md) · [Scrubbing during recording](continuity.md) |
| Storage | [Endurance and capacity](retention-costs.md) · [Event retention](evidence.md) |
| Web viewer | [Startup, seeking and large catalogs](phone.md) |

## Object detection

| Topic | Reports |
| --- | --- |
| Models | [Detectors and inference engines](vision.md) · [Input size and accuracy](detector-tradeoffs.md) |
| Missed events | [Small subjects and dim scenes](detection-recall.md) · [Adaptive sampling](adaptive-sampling.md) · [Sample recovery](sample-recovery.md) |
| Latency | [Time to first detection](detection-latency.md) · [Sharing verified pictures](decoder-reuse.md) |
| CPU and memory | [Sampling costs](analysis-costs.md) · [Preview generation](preview-costs.md) · [Repeated verification](verification-sessions.md) · [Bounded reads](verification-memory.md) |

## Recorder performance

| Topic | Reports |
| --- | --- |
| Verification | [Scheduling and publication](recorder.md) · [Coverage checks](recording-costs.md) · [Fragmented MP4](archive.md) |
| Rust decoding | [Archive packets](packet-reader.md) · [Decoder trials](native-decoding.md) · [Picture reconstruction](reconstruction.md) · [Parallel H.264](adaptive-decoding.md) |
| FFmpeg | [Buffer reuse and SIMD](decoder-costs.md) · [Compact build](compact.md) |
| Design studies | [Architecture](architecture.md) · [Stream copy](results.md) · [Segment length](optimization.md) · [Continuous recording](continuous.md) |

## Setup

Start with the [Linux build tools](../docs/getting-started.md#prerequisites),
Python 3.11 or later and FFmpeg with `libx264`. Add `libx265` for HEVC tests. The memory sampler reads
`/proc/*/smaps_rollup`. Use a local filesystem and an idle machine.
The benchmark looks for the release binary under `target/` and writes
temporary video there.

From the repository root, compare three ways to record four seconds of
synthetic 1080p H.264 at 10 frames per second.

```sh
cargo build --release --locked \
  -p argus-recorder --features archive --target-dir target
python3 -B benchmarks/media.py \
  --profile hd --counts 1 --seconds 4
```

Expect three JSON lines. Each must report **40 frames**. The benchmark
decodes the outputs and checks their pixels and timestamps against the
source before reporting a result.

| `mode` | Files | Work measured |
| --- | ---: | --- |
| `copy` | 1 | FFmpeg stream copy |
| `segment` | 2 | FFmpeg splitting at two-second keyframes |
| `record` | 1 | Argus recording, verification and publication |

See [measurement methods](methodology.md) for mixed H.264 and HEVC
workloads, vision tests, failure injection and how to read the timings.

[Documentation](../docs/README.md) · [Contributing](../CONTRIBUTING.md)
