# Inspect and import an exported clip

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

Use these Linux commands on a trusted, completed file. They need no vendor
account or camera connection. Keep originals. The importer copies one video
track, drops audio and container tags, and leaves the source unchanged.
Pictures, overlays and data embedded in the compressed video may still
identify people or locations. Keep real media and its logs out of CI.

## Try it with synthetic video

Use the [recorder build prerequisites](getting-started.md#prerequisites).
Run from the repository root inside a disposable Linux VM.

```sh
cargo build --locked -p argus-recorder
target=${CARGO_TARGET_DIR:-target}
recorder=$target/debug/argus-recorder
work=$(mktemp -d)
ffmpeg -v error -f lavfi -i testsrc2=size=320x180:rate=15:duration=2 \
  -c:v libx264 -threads 1 -bf 0 -g 15 -output_ts_offset 12 "$work/source.mp4"
"$recorder" check-clip < "$work/source.mp4"
"$recorder" import-clip "$work/event" < "$work/source.mp4"
"$recorder" verify "$work/event" 0 14000
```

The input starts at 12 seconds on its own clock. Only the two seconds
of pictures belong to this event. Expect

```text
codec=h264 samples=30 avg_fps=15/1
packet_duration_ms=2000
recorded 0-2000.mp4
unknown 2000..14000 ms
verified 1 clips
```

## What each result means

- `check-clip` scans video packets without writing media. It reports only
  codec, declared sample count, average rate and relative duration on
  success. A header line alone is insufficient. Check the exit status.
  A damaged picture can still have valid timing.
- `import-clip NEW_DIR` does the packet checks in the same pass as the copy.
  Skip the separate check when importing. It requires a new directory,
  makes it private, and decodes the closed output once. The decoded start,
  cadence and end must match the packets before publication. On a rejected
  input the directory can remain empty. Retry in a fresh directory.
- `verify DIR START_MS END_MS` independently replays the stored file.
  Time zero is the first picture. An app notification, a filename or the
  export time cannot place that picture on a camera's UTC timeline.
  Keep every event separate from the live archive. Gaps between clips,
  missing lead-in and video never supplied by the camera remain unknown.

Redirect a regular file. Pipes and URLs are unsupported. The initial
profile is a finalized MP4 with a declared sample count, one H.264 or
HEVC video track, an initial keyframe, no frame reordering and continuous
10, 15, 25 or 30 fps timing. The standalone filename requires an exact
whole-millisecond end. At 15 or 30 fps the frame count must be divisible
by three. Each video sample must fit in 4 MiB.
Keep unsupported exports intact. Transcoding, filling gaps or discarding
one lens would change the evidence. No camera model or app export has
been qualified through these synthetic tests.

[All guides](README.md) · [Record a stream](recording.md)
