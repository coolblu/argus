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
    <img src=".github/readme/playback.webp" width="100%" alt="Argus Home showing the camera setup screen with network discovery and brand options.">
  </picture>
</p>

Argus records video on your own hardware and checks that it plays back.
Use your phone or desktop to preview cameras, find recordings and save
clips. Choose a [light, dark or custom appearance](docs/home.md#change-the-appearance)
in each browser.

## Getting started

[Set up Argus Home](docs/getting-started.md) on Linux. Open the private
web app from a phone or desktop. Use **Find cameras** or choose a brand,
check the picture and decide what to record. See
[camera compatibility](docs/camera-research.md) for device limits.

## What works today

- **Recording** — Home stores video from compatible H.264 and HEVC RTSP
  feeds without re-encoding. It writes its own MP4 library.
- **Storage** — [Connect a recording drive](docs/storage.md), select a folder,
  pause saving or set limits. Existing clips stay in their original locations.
- **Playback** — Review checked footage, preview a feed and save clips
  with English and Vietnamese controls. Browser codec support varies.
- **Household access** — Choose who can use private Tailscale access.
  Everyone admitted has the same permissions. Admin mode reveals
  [diagnostics](docs/observability.md).
- **Development** — The default recorder and Home package are native.
  The original archive recorder and FFmpeg comparisons live in
  [GitHub-hosted reference CI](docs/ci.md).

Argus is in early development. Keep existing alarms and recorders in service.
Home works with local feeds, existing bridges, finished video exports
and an optional [Ring Live View connection](docs/home.md#connect-ring).
Keep vendor apps for alerts.
