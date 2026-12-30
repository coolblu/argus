# Run a camera worker on Linux

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

Use the `argus-recorder` binary from the [first recording](getting-started.md).
Run one `serve` process per camera. This example starts a worker in your
shell, sends it eight seconds of synthetic video and checks the archive.

[Setup](#prepare-a-private-test-directory) · [Test stream](#send-a-test-stream) ·
[Shutdown](#stop-the-worker) · [Settings](#required-settings) · [Disk space](#space-limits)

## Prepare a private test directory

From the repository root, create a fresh test volume and runtime directory.
This example caps filesystem usage at 256 MiB above current usage and keeps
512 MiB free. Review the [space limits](#space-limits) before choosing a
budget for a persistent recorder.

```sh
(
  set -eu
  umask 077
  mkdir -p recordings
  mkdir recordings/worker
  cd recordings/worker
  mkdir -p video/front run/front
  id=$(cat /proc/sys/kernel/random/uuid)
  used=$(df -Pm video | awk 'NR == 2 {print $3}')
  printf '%s\n' "$id" > video/.argus-volume
  printf '%s\n' "volume_id=$id" reserve_mib=512 \
    "max_used_mib=$((used + 256))" > recorder.conf
)
```

Stop on any error. For an existing volume, preserve the marker, configuration,
video and index together. Never regenerate the ID to bypass a mismatch.

## Start the worker

Run these commands as the user who owns the test directories. Check the
configuration and storage report before starting the process.

```sh
target=${CARGO_TARGET_DIR:-target}
recorder=$target/release/argus-recorder
base=recordings/worker
"$recorder" check-config "$base/recorder.conf"
"$recorder" storage "$base/recorder.conf" "$base/video"
```

If both checks succeed, start the worker as a background job. Keep this
shell open so you can stop the same process later.

```sh
"$recorder" serve front "$base/recorder.conf" \
  "$base/video" "$base/run" &
worker=$!
```

The last two arguments are parent directories. Under `recordings/worker`,
Argus writes to `video/front` and connects to `run/front/source.sock`.
A [trusted local producer](inputs.md) listens on that socket. The worker
waits until the producer sends usable video. Starting it alone does not
connect to a camera.

## Check the connection

Query the camera's own runtime directory. For this command, include the
camera name in the path.

```sh
"$recorder" health "$base/run/front"
```

If the status socket is still starting, retry once it appears. Expect
exit `3` while waiting for video. Exit `0` and `ready=1` mean the
current connection made a recent verified commit. See [health fields](operations.md#interpret-health)
for gaps, delays and storage pressure.

## Send a test stream

Use this command **once, on the empty test archive**. FFmpeg listens on
the private socket and sends the video when the worker connects. Never
start a second producer on an existing camera's socket.

```sh
ffmpeg -nostdin -v error -xerror \
  -f lavfi -i testsrc2=size=320x192:rate=10:duration=8 \
  -c:v libx264 -threads 1 -preset veryfast -bf 0 -g 20 -sc_threshold 0 \
  -mpegts_copyts 1 -omit_video_pes_length 0 -f mpegts \
  -listen 1 -timeout 30000 "unix:$base/run/front/source.sock"
```

After FFmpeg exits, the worker waits for another connection. The health
check can return `3` again even if all eight seconds reached the archive.

## Stop the worker

If a source is connected, drain it first. In the same shell, signal only
the recorder supervisor and wait for it to finish verification.

```sh
kill -TERM "$worker"
wait "$worker"
```

Check that `wait` exits successfully. Signaling the whole process group
can [interrupt the last write](recording.md#load-and-shutdown).

```sh
"$recorder" history "$base/video/front" 0 8000
"$recorder" verify "$base/video/front" 0 8000
```

Expect `indexed 0..8000 ms` from `history` and four two-second fragments
from `verify`. Check both outputs for `unknown` intervals. A query can
succeed even with missing video. See
[archive checks](archive.md) for how to read the results.

## Run under a service manager

For a persistent installation, run `serve` in the foreground under your
service manager. Restrict the recorder to local sockets. Mount the
recording volume before starting the worker and recreate each private
runtime directory (mode `0700`) at boot. The optional [Debian package](debian.md)
provides a systemd unit. Keep independent recording active during maintenance.

## Required settings

- `volume_id` accepts 1–48 lowercase ASCII letters, digits, underscores or
  hyphens. Start with a letter or digit. Camera IDs follow the same rule.
- `reserve_mib` sets the minimum free space in MiB using blocks available
  to the service user. Set a positive value.
- `max_used_mib` sets a positive usage limit for **the entire filesystem**,
  including the OS and other applications.

## Optional settings

- `idle_ms` accepts 100–60,000 and defaults to 10,000. Allow for normal
  keyframe spacing and expected source stalls.
- `archive_fragments` accepts 1–3,600 and defaults to 60. A file with 60
  two-second groups of pictures holds about two minutes.
- `source_clock` defaults to `media`. Use `unix_ms` for a trusted
  [UTC mapping](inputs.md#source-clocks) in a new camera directory.
- `recover_since_ms` sets the fixed UTC go-live time in Unix milliseconds
  for [automatic recovery](direct.md#recovery). Recovery defaults to off.
  It needs `source_clock=unix_ms` and a trusted local history provider.
- `source_format` defaults to `mpegts`. If the producer has original
  picture or packet boundaries, consider
  [`h264`, `hevc` or `rtp_h264`](inputs.md#picture-and-packet-inputs).

## Space limits

Capture requires both space checks and 1,024 available inodes. The guard
also checks the byte count of each encoded fragment before writing it.
It remembers a refused size before reconnecting. The limit is advisory.
Simultaneous writes, filesystem allocation and SQLite transactions consume
additional space. Leave a substantial reserve. A full budget pauses capture
and can cost video. No footage is automatically deleted. At 12 Mbit/s
aggregate, video alone uses about 129.6 GB/day. Estimate days from the
remaining budget and observed **on-disk** growth, including the index.

[All guides](README.md) · [Source formats](inputs.md) · [Operations](operations.md)
