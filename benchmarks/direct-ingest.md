# Direct RTSP ingestion and recovery

This tests one client receiving one generated camera stream at a time.
It measures the cost of getting video to a local reader. The recorder,
verification, disk, inference and any account or device setup are outside
the timed interval. See the [input contracts](../docs/direct.md).

## Results

Median of nine measured runs after one warm-up per client and duration.
All three paths delivered all 40 or 600 pictures with matching independently
decoded frame sizes and checksums. The native reader additionally preserved
each expected picture timestamp. MPEG-TS output is checked for picture
identity only. No vendor device, hardware decoder or private video was used.

| Video duration | Reader | Process CPU ms | Wall ms | High-water RSS at 1 MiB output, KiB |
| --- | --- | ---: | ---: | ---: |
| 4 s | Native RTSP | 4.06 | 9.52 | 2,968 |
| 4 s | FFmpeg short probe | 92.55 | 99.80 | 39,552 |
| 4 s | FFmpeg standard probe | 126.65 | 133.46 | 52,608 |
| 60 s | Native RTSP | 35.82 | 152.82 | 2,992 |
| 60 s | FFmpeg short probe | 189.21 | 291.84 | 39,552 |
| 60 s | FFmpeg standard probe | 236.40 | 349.08 | 52,608 |

The shorter probe reduced FFmpeg CPU substantially. The native worker
still used about 81% less process CPU than that configuration on the
600-picture burst. The initial connection, stream probing and output
formats differ. The Rust path delivers length-prefixed access units over
a private socket. FFmpeg stream-copies to a transport stream on a pipe.
The result measures these two usable paths. It cannot distinguish every
individual library cost or predict steady-state watts, network latency,
supported camera count or hardware reliability.

## Method

Debian VM on AMD EPYC 9V74, four-core quota, benchmark pinned to a
single logical CPU, Rust 1.101.0 release and FFmpeg 7.1.5. The general
test suite also ran in the VM, so wall times can vary with scheduling.
The generator uses 1920×1080 H.264, 10 fps, closed groups, multiple
slices and no B pictures. One four-second scene repeats fifteen times
for the longer run. Playback is unpaced on TCP loopback. Each client
gets a fresh process, the same RTP source packets and a sender report
halfway through the first group. The test rotates execution order.

Linux `wait4` supplies client user plus kernel CPU. Wall time includes
startup through collection of the final bytes and process exit.
`VmHWM` is sampled from the client after reading the first MiB while
output is still pending. This avoids counting the Python launcher's
memory. Later peaks, startup without a timely report and the rest of
the pipeline require separate measurement. Decode checks run outside
the timing interval and reuse results for byte-identical files.

In an offline VM with [the CI prerequisites](../docs/ci.md), select one
available logical CPU in place of `3` if necessary.

```sh
cargo build --locked --release -p argus-ingest --features rtsp
export INGEST="${CARGO_TARGET_DIR:-target}/release/argus-ingest"
export PYTHONPATH=benchmarks
for count in 1 15
do
    REPEAT="$count" taskset -c 3 timeout 150s \
      target/vision-test/bin/python -B benchmarks/adapters/direct.py
done
```

## Reliability checks

- A simulated ODC350 offered audio before video, wrapped both sequence
  and RTP time, dropped picture 6 and disconnected. The archive verified
  pictures 0–5 and 10–39. After a two-second outage a new session added
  ten pictures. Both gaps remained at the original times.
- A synthetic standalone T8170 profile preserved HEVC video. A separate
  H.264 session reached its time budget, issued teardown and kept its last
  picture. A recorder disconnect released a silent session.
- Refusal, no sender report, a mismatched device and a foreign producer
  cannot establish direct recording. The worker can reclaim its own socket
  after a crash.
- A stalled transfer left live recording free to commit. A reconnect
  recovered the missed four-second clip. The two seconds between that
  clip and the next live evidence remained unknown. A lost receipt and
  restart produced no extra copy. Deliberate disk damage triggered a new
  download. An incomplete table, a corrupt later picture or a mismatched
  duration earned no receipt. Changing the stored activation boundary
  disabled recovery alone.

A disposable build moved the sender mapping forward one picture,
allowed a clip beginning before activation, accepted a short clip and
trusted a damaged prior copy. Four independent assertions failed on
those changes and passed again on the unchanged workers.

[All benchmarks](README.md) · [RTSP inputs and recovery](../docs/direct.md)
