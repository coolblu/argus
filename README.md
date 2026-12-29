<p align="center">
  <img src="web/icon.svg" width="72" height="72" alt="">
</p>

<h1 align="center">Argus</h1>

<p align="center">A self-hosted home security platform.</p>

<p align="center">
  <a href="docs/getting-started.md"><strong>Setup</strong></a> ·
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

Argus records video on your own hardware and checks that it plays back.
Use the timeline on your phone or desktop to find recordings, spot gaps
and save clips.

## Getting started

[Set up Argus on Linux](docs/getting-started.md) with a sample stream or
[check camera compatibility](docs/camera-research.md).

## What works today

- **Recording** — The [Rust recorder](docs/recording.md) saves H.264 and HEVC
  video without re-encoding it.
- **Playback** — [Review H.264 recordings](docs/phone.md) in a read-only
  web viewer with English and Vietnamese controls.
- **Cameras** — [Direct RTSP recording and recovery](docs/direct.md) are
  experimental. Filling gaps requires a replay source.

Argus is in early development. Keep existing alarms and recorders in service.
Live viewing, vendor sign-in and automatic alerts aren't available yet.
