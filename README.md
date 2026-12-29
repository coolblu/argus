<p align="center">
  <img src="web/icon.svg" width="72" height="72" alt="">
</p>

<h1 align="center">Argus</h1>

<p align="center">Local-first video recording in Rust.</p>

<p align="center">
  <a href="docs/getting-started.md"><strong>Get started</strong></a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="benchmarks/README.md">Benchmarks</a> ·
  <a href="CONTRIBUTING.md">Contribute</a>
</p>

<p align="center">
  <picture>
    <source media="(max-width: 540px)" srcset=".github/readme/portrait.webp">
    <img src=".github/readme/playback.webp" width="100%" alt="Argus playing synthetic courtyard footage. A striped interval marks one second of missing video.">
  </picture>
</p>

Argus stores video on your Linux machine and checks that it plays back.
Each camera has a timeline that shows verified footage and marks gaps
where a recording is missing.

## Try it locally

Install the [Linux build and playback tools](docs/getting-started.md#prerequisites),
then run these commands from the repository root. No camera, GPU or account
is required.

```sh
cargo build --locked --release \
  -p argus-recorder --features archive
target=${CARGO_TARGET_DIR:-target}
recorder=$target/release/argus-recorder
demo=recordings/smoke
python3 -I scripts/smoke \
  "$recorder" "$demo"
python3 -I scripts/viewer \
  "$recorder" "$demo/fixture" 0 9000 \
  recordings/view --name 'Test camera'
```

Look for `PASS 80 pictures`. Open `recordings/view/index.html` to see two
clips separated by a one-second gap. The test uses moving color bars.
The [walkthrough](docs/getting-started.md) explains how to inspect the
recording and repeat the test with fresh directories.

## Project status

The [recorder](docs/recording.md) handles H.264 and HEVC. The
[viewer](docs/phone.md) opens a read-only snapshot of verified H.264
recordings in English or Vietnamese. Both have been tested with synthetic
streams in a Linux VM.

[Direct camera streaming and gap recovery](docs/direct.md) are experimental.
Check the [camera research](docs/camera-research.md) for device-specific
limits. Vendor sign-in, live viewing and production detection are still pending.

---

No project license has been selected.
