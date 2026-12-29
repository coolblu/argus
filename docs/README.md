# Argus documentation

[Get started](getting-started.md) · [Cameras](camera-research.md) · [Playback](phone.md) · [Benchmarks](../benchmarks/README.md)

## Record and review

| Task | Guide |
| --- | --- |
| Set up Argus | [Build the recorder and make your first recording](getting-started.md) |
| Connect a video source | [Choose a recording mode](recording.md) or [import an MP4](clip-import.md) |
| Review footage | [Open the timeline on a phone or desktop](phone.md) |
| Investigate a gap | [Query the archive and verify playback](archive.md) |

## Cameras

Check [camera compatibility](camera-research.md) for supported inputs
and vendor requirements.

- [Connect an RTSP source](direct.md) and configure recovery from a
  separate history provider. Both features are experimental.
- [Prepare camera input](inputs.md) with the correct timestamps, video
  format and packet boundaries.

## Deployment

- [Run a camera worker](service.md) from a Linux source build, set a storage
  budget and check the connection.
- [Monitor the recorder](operations.md), stop it safely, upgrade or roll
  back the service and move recordings to another disk.
- [Install the Debian package](debian.md) to use the optional systemd unit.

## Development

- [Read verified pictures](analysis.md) without blocking the recorder.
- [Compare Argus with FFmpeg](../benchmarks/README.md) and
  [run the same workload on your hardware](../benchmarks/methodology.md).
- [Contribute to Argus](../CONTRIBUTING.md) and [run the test suite](ci.md).

[Back to Argus](../README.md)
