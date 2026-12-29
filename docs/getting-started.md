# Your first recording

Record nine seconds on a synthetic clock. The source disconnects after
four seconds and comes back one second later. You should be able to play
both clips and identify the second that Argus cannot account for.

This uses a local Linux filesystem and private Unix sockets. You can leave
your services, cameras and GPU alone.

## Prerequisites

On Debian 13 amd64, install [rustup](https://rustup.rs/) and the build
and playback tools. The checkout pins the Rust toolchain. FFmpeg needs the
`libx264` encoder and the recorder links to the FFmpeg libraries.

```sh
sudo apt update
sudo apt install build-essential git ca-certificates python3 ffmpeg \
  pkg-config libclang-dev libavformat-dev libavcodec-dev libavutil-dev
```

If you need a checkout, clone the repository first.

```sh
git clone https://github.com/coolblu/argus.git
cd argus
```

Run the remaining commands as a regular user from the repository root.
Leave more than 512 MiB free on the recording filesystem **after** building.

## Record and reconnect

```sh
cargo build --locked --release -p argus-recorder --features archive
recorder=./target/release/argus-recorder
./scripts/smoke "$recorder" ./recordings/smoke
```

If you set `CARGO_TARGET_DIR`, point `recorder` at the release binary under
that directory. For an offline build, fetch the pinned toolchain and run
`cargo fetch --locked` while connected, then add `--offline` to `cargo build`.

The [smoke test](../scripts/smoke) starts the actual recorder, checks both
connections, then drains and verifies the archive. Watch for three results.

| Output | Meaning |
| --- | --- |
| `ready=1` on each connection | The recorder received video before and after the disconnect. |
| `unknown 4000..5000 ms` | Exactly one second is unaccounted for. Activity during that second is unknown. |
| `PASS 80 pictures` | The decoded pictures and timestamps match the source across all four fragments and both playback copies. |

A reconnect warning is expected. If a command fails, inspect its output.
Both the smoke test and the viewer require **new output directories** on
each run. To repeat the example, change `smoke` and `view` to new names
throughout the commands. Keep test data separate from camera archives.

## Open the viewer

In the same shell, export the full nine-second window.

```sh
./scripts/viewer "$recorder" ./recordings/smoke/fixture 0 9000 \
  ./recordings/view --name 'Test camera'
```

Open `recordings/view/index.html` in a desktop browser that allows access
to adjacent files, or [open the snapshot privately on your phone](phone.md#open-it-privately-on-your-phone).
The test uses moving color bars. Play the first clip, stop at the striped
gap and choose **Next recording** to continue. The globe switches between
English and Vietnamese.

## Inspect the result

`history` reads the index. `verify` reads and decodes the stored video again.
Both use elapsed milliseconds here. These commands query the same window.

```sh
"$recorder" history ./recordings/smoke/fixture 0 9000
"$recorder" verify ./recordings/smoke/fixture 0 9000
```

To play just the two MP4 copies on a machine with a display, use FFplay.

```sh
ffplay -autoexit ./recordings/smoke/0-4000.mp4
ffplay -autoexit ./recordings/smoke/5000-9000.mp4
```

For a longer run, see [continuous recording](recording.md#continuous-recording-on-linux)
or [the Debian service](debian.md). This short CPU test cannot establish
camera compatibility, inference speed or physical power-loss durability.

[All guides](README.md)
