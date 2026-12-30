# Your first recording

[Argus Home](home.md) runs on Linux and opens as a private web app.
It uses a native video verifier. Start with a synthetic test. No camera,
account, GPU, service installation or FFmpeg is needed for that test.

## Prerequisites

Use a trusted Linux build environment with [the pinned Rust toolchain](../rust-toolchain.toml),
Clippy, rustfmt, Git, a C compiler and linker, libc headers, binutils,
Python 3.12 or newer and util-linux. Allow room for Rust build products,
the dependency cache and temporary video on a local filesystem with
SQLite locking. Keep development away from private cameras and recordings.
The installed app needs the two executables, their system libraries,
`prlimit` and private Tailscale Serve. It does not need a compiler.

## Build from source

From the source root, fetch the native dependencies before isolating the build.

```sh
cargo fetch --locked
export CARGO_NET_OFFLINE=true
./scripts/check
sh scripts/check-home
```

The second check builds a matched pair under
`${CARGO_TARGET_DIR:-target}/home-check/release`. It runs the real
Home service against disposable libraries and loopback cameras. Look
for `onboarding passed`, `watch passed`, `discovery_policy passed`
and `malformed_reader passed`. The last case checks that an invalid
verification result cannot publish a clip. Test data is temporary.

For a separate release build, use `sh scripts/build-home`. Keep
`argus-home` and `argus-recorder` together in the release directory.
See [Debian packaging](debian.md) for the optional binary package.

## Connect and record

1. Follow [private installation](home.md#private-installation) for an
   approved recorder. Keep the service and library private. Choose
   [where to store video](storage.md) before the first recording.
2. Open the HTTPS address with Tailscale connected. On iPhone, open in
   Safari and follow the [Home Screen steps](home.md#use-on-iphone).
3. Choose **Find cameras** or the brand. Confirm a current picture
   before saving. See [setup options](home.md#start-with-one-camera)
   for cameras that do not advertise a feed.
4. Start a short recording on a compatible feed. Check the camera, time
   and playback under **Recordings**. A saved name or a preview alone
   never establishes coverage.

## Existing archives

Home uses a separate library. Preserve the original archive, its index
and the compatible tools together. The default reader supports native
verification of compatible existing fragments. It does not capture,
migrate or repair legacy archives. See the [reference workflow](ci.md)
for the original recorder and viewer tests.

[All guides](README.md)
