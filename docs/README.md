# Argus documentation

## Argus Home

| Task | Guide |
| --- | --- |
| Build and test | [First recording](getting-started.md) · [Debian package](debian.md) |
| Connect a phone | [Private installation](home.md#private-installation) · [iPhone setup](home.md#use-on-iphone) |
| Add cameras | [Discovery and brand guides](home.md#start-with-one-camera) · [Camera compatibility](camera-research.md) |
| Choose where to save clips | [Recording storage and limits](storage.md) |
| Share a library | [Household permissions and sessions](home.md#a-shared-household) |
| Investigate a problem | [Admin graphs and agent diagnostics](observability.md) |

## Development

- [Test the native workspace and run GitHub-hosted comparisons](ci.md).
- [Compare Argus with FFmpeg](../benchmarks/README.md) and
  [reproduce the measurements](../benchmarks/methodology.md).
- [Check linked camera providers](home-connections.md).
- [Contribute to Argus](../CONTRIBUTING.md).

## Original archive recorder

The following material documents the reference implementation and older
installations. Its recording, service and export commands are outside
the native Home build. Keep original archives separate from Home.

- [Recording](recording.md), [source formats](inputs.md), [direct ingest](direct.md)
  and [import](clip-import.md).
- [Archive queries](archive.md), [viewer](phone.md) and [analysis](analysis.md).
- [Worker service](service.md) and [operations for existing archives](operations.md).

[Back to Argus](../README.md)
