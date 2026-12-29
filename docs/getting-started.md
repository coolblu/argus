# Your first recording

Record two four-second clips with a one-second disconnect between them.
Then open the viewer to see how Argus marks that gap on the timeline.

Run the walkthrough as a regular user on Linux. It builds Argus from
source and sends synthetic video over a private Unix socket. You can
try it without a camera, GPU or system service.

## Prerequisites

Install [rustup](https://rustup.rs/) for the [pinned Rust toolchain](../rust-toolchain.toml).
Use your distribution's package manager for the remaining tools.

| Component | What you need |
| --- | --- |
| Build tools | Git, a C compiler and linker, C headers, `pkg-config` and the `libclang` shared library. |
| FFmpeg libraries | Development headers and matching libraries for `libavformat`, `libavcodec` and `libavutil`. |
| Test and export tools | A supported Python 3 release, `ffmpeg` with the `libx264` encoder and `ffprobe` on your path. |
| Storage | Linux with `/proc` mounted and a local filesystem supporting hard links and SQLite locking. Leave more than 512 MiB free after building. |

<details>
<summary>Package examples for APT and pacman</summary>

**APT** (Ubuntu or Debian)

```sh
sudo apt update
sudo apt install build-essential git ca-certificates python3 ffmpeg \
  pkg-config libclang-dev libavformat-dev libavcodec-dev libavutil-dev
```

**pacman** (Arch Linux)

```sh
sudo pacman -S --needed base-devel git ca-certificates python \
  pkgconf clang ffmpeg
```

</details>

Check that the build can find all three libraries and that FFmpeg can
encode a test frame. Expect three version numbers and a successful exit.

```sh
pkg-config --modversion libavformat libavcodec libavutil
ffmpeg -v error -f lavfi -i color=size=320x192 \
  -frames:v 1 -c:v libx264 -f null -
```

- **Missing FFmpeg library** — Install its development package or point
  `PKG_CONFIG_PATH` at the directory containing its `.pc` file.
- **Unknown encoder `libx264`** — Use an FFmpeg build with x264 enabled
  for the synthetic source.
- **Unable to find libclang** — Install the shared library. If it lives
  outside the standard search paths, set `LIBCLANG_PATH` to its directory.

## Build from source

Skip the clone if you already have a checkout.

```sh
git clone https://github.com/coolblu/argus.git
cd argus
```

From the repository root, build the recorder with archive support. Keep
this shell open for the rest of the walkthrough.

```sh
cargo build --locked --release \
  -p argus-recorder --features archive
target=${CARGO_TARGET_DIR:-target}
recorder=$target/release/argus-recorder
```

For an offline build, fetch the pinned toolchain and run
`cargo fetch --locked` while connected, then add `--offline` to `cargo build`.

## Record and reconnect

Choose a new output directory.

```sh
demo=recordings/smoke
python3 -I scripts/smoke \
  "$recorder" "$demo"
```

The [smoke test](../scripts/smoke) starts the actual recorder, checks both
connections, then drains and verifies the archive. Watch for three results.

| Output | Meaning |
| --- | --- |
| `ready=1` on each connection | The recorder received video before and after the disconnect. |
| `unknown 4000..5000 ms` | Exactly one second is unaccounted for. Activity during that second is unknown. |
| `PASS 80 pictures` | The decoded pictures and timestamps match the source across all four fragments and both playback copies. |

A reconnect warning is expected. If a command fails, inspect its output.
Both the smoke test and the viewer require **new output directories** on
each run. To repeat the example, change the value of `demo` and choose a
new viewer directory. Keep test data separate from camera archives.

## Open the viewer

In the same shell, export the full nine-second window.

```sh
python3 -I scripts/viewer \
  "$recorder" "$demo/fixture" 0 9000 \
  recordings/view --name 'Test camera'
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
"$recorder" history "$demo/fixture" 0 9000
"$recorder" verify "$demo/fixture" 0 9000
```

To play just the two MP4 copies on a machine with a display, use FFplay.

```sh
ffplay -autoexit "$demo/0-4000.mp4"
ffplay -autoexit "$demo/5000-9000.mp4"
```

For a longer run, see [continuous recording](recording.md#continuous-recording-on-linux)
or [run a camera worker](service.md). This short CPU test cannot establish
camera compatibility, inference speed or physical power-loss durability.

[All guides](README.md)
