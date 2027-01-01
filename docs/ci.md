# Testing and continuous integration

The [Linux workflow](../.github/workflows/linux.yml) runs on pull requests
targeting `main` in public repositories. The `native` and `reference` jobs
run independently on standard GitHub-hosted Ubuntu runners. Pushing a
branch without a pull request or merging one does not schedule another run.
The jobs use read-only repository permissions, discard checkout credentials
and run project code as an unprivileged user in a Debian container. They
use synthetic data and never deploy, contact equipment or join a tailnet.

Both checks must pass on the current base before merging into `main`.
If the base moves, update the branch and wait for the new results.
Maintainers configuring a fork can require the `native` and `reference`
checks from GitHub Actions in a branch ruleset. Keep their names in sync
with the workflow.

## Local checks

Start with the [build prerequisites](getting-started.md#prerequisites).
The all-features tests also need `libssl-dev` and `pkg-config` on Debian
for the optional Ring backend. Fetch the native workspace dependencies
before isolating the build.

```sh
cargo fetch --locked
export CARGO_NET_OFFLINE=true PYTHONDONTWRITEBYTECODE=1
./scripts/check
sh scripts/check-home
python3 -I -B benchmarks/test_host.py -v
```

For Home interface changes, also run `node --test benchmarks/home-ui.cjs`
on a development machine with the Playwright JavaScript package and its
Chromium browser. Set `CHROMIUM` to use another local Chromium executable.
The browser loads the actual Home assets with synthetic API responses.
Every request is intercepted. The test checks appearance, legibility,
local preferences, mobile filters, discovery, Ring setup and switching
cameras in Live View without contacting a recorder. On browsers with MP4
recording and H.264/Opus playback, a canvas and silent audio track exercise
a sound gap and a missing video segment. The player must stay connected,
let the viewer mute and resume at the next key frame. The test reports a skip if the browser
lacks the codecs. The Rust tests simulate the provider and a WebRTC
sender locally. A delayed Opus packet must return in order. A lost one
must let later packets reach the player before the video buffer expires.
A synthetic large H.264 picture exercises actual WebRTC retransmission.
Live tests check that a delayed picture and a disconnect preserve complete
video and audio in order. A simulated storage failure must stop publication
while a replacement connection is starting. A full queue must be reported
and retried with backoff for continuous Ring recordings. The health
reader must accept both older and current session reports and reject
malformed counters. No real account or camera belongs in CI.
Playwright (Apache-2.0) and Node are optional test tools. Neither is
needed to build or run Home.

The standard check formats both source trees, checks the native lock and
connector policy, runs Clippy and tests for all native workspace features,
and builds documentation with warnings denied. The default recorder
uses `native-archive`. That reader verifies supported indexed video.
`native-fragment` keeps just the fragment reader. Neither feature enables
the legacy FFmpeg recorder.

[Home checks](../scripts/check-home) build both variants and a tuned
Home pair under a separate target directory. A small synthetic H.264
stream exercises actual preview, recording, interruption, replay and a
malformed verification response. Other cases cover independent viewers,
device registration, discovery policy, diagnostic reports and provider
fixtures. Storage cases exercise first setup, pause and live viewing,
a mid-recording change, a detached or read-only folder, stale settings,
cross-volume playback, quota and journal recovery. Recommended limits
use one filesystem at a time, include pending space from other locations
and change with the destination in a single shared revision. The upgrade case
opens the earlier catalog layout and checks playback, pending cleanup
and deletion after selecting a new destination. Drive setup tests use
synthetic inventories and a local Unix socket with a real directory
descriptor from a separate filesystem. A rejected first connection must
leave the previous settings intact and reuse the pending identity on retry.
The tests check that a slow drive
leaves the app responsive, the selected drive opens first and shutdown
can interrupt a stalled drive check without clearing the selection.
A manual folder registration must preserve previously connected drives.
The media test compares the video and JPEG against files on a second
filesystem, then verifies playback after reconnecting. Handing back a
folder on the catalog filesystem must preserve the previous choice,
including across a restart. Formatting tests replace the system
utilities and disk reads at their boundary. They verify the new disk
checks, explicit one-use review, denied access, replay, changed media
and failed results. No test runs a formatter.
The test process needs a writable `/dev/shm` distinct from its temporary
directory. No test mounts a disk or needs root. These tests use disposable
folders and synthetic video. Check actual mount and service permissions
separately before relying on a deployment. The lab does
not send multicast packets. The [connector
test](../crates/argus-home/tests/connector.py) simulates the Home Assistant
boundary. It neither installs a vendor integration nor authenticates
to a real account.

The native CI job also checks for FFmpeg tools and Debian libraries on
the build image and assembles the native package. [Dependency
checks](../scripts/check-native) reject known media packages in the native
lock, direct FFmpeg references in the connector sources, new unreviewed
component requirements, unexpected runtime linkage and extra package
contents. They cannot certify unrelated software on other devices.

### Verify a mapped connector

For the optional connector, also check the two mount paths from
[administrator setup](home-connections.md#administrator-setup) in an
isolated Linux test environment. Use a fresh private test directory
`/work`. Bind its empty, mode 0700 `connections` subdirectory at
`/config/argus` in the test namespace. Keep both paths writable by the
same test user. Run from the source root with the test binaries in
`/app`. Use synthetic data only.

```sh
python3 -I -B - <<'PY'
import asyncio
import sys
from pathlib import Path

sys.path.insert(0, str(Path("crates/argus-home/tests").resolve()))
from acceptance import App
from connector import exercise

root = Path("/work")
connector = Path("/config/argus")
assert list(root.iterdir()) == [root / "connections"]
assert connector.samefile(root / "connections") and not any(connector.iterdir())
app = App(Path("/app/argus-home"), root)
asyncio.run(exercise(app, connector))
PY
```

This exercises registration, selected devices, reconfiguration and
socket removal while each process sees its own directory name.

## Reference comparisons

Only the GitHub-hosted `reference` job installs FFmpeg, FFprobe, encoder
tools and development headers. It fetches a [separate manifest and
lock](../benchmarks/reference/Cargo.toml). This manifest reuses the
original recorder sources for the old transport, muxer, index, recovery
and viewer tests. The workspace never enables these features, even
with `--all-features`. The reference build and media commands check
[GitHub's runner environment](https://docs.github.com/en/actions/reference/workflows-and-actions/variables)
to prevent accidental local use. These flags are workflow checks,
not a security boundary.

[Reference checks](../scripts/check-reference) build and test the old
CLI in a separate target directory, exercise the archive and viewer,
then build a fresh native pair and compare synthetic codec profiles and
the extended Home suite against independent media tools. Do not point
a service at the reference target. Never install reference dependencies
on the recorder. A local native pass cannot establish reference parity.

## Prepare the build VM

Use a clean, disposable Debian 13 amd64 environment without access to
camera networks, private footage or deployment secrets. Pin the compiler
and review build scripts before running them. Keep enough free space for
build products and fixtures above the recorder's 512 MiB reserve.
For release review, check both lockfiles against current RustSec data,
review yanks, and check bundled SQLite and the relevant system libraries
against upstream and Debian advisories. Tool and Python wheel audits are
separate. The two standard jobs do not perform those release audits.

## Isolate and test

Run local tests with loopback and private Unix sockets available. The
broader [release harness](../scripts/ci) includes legacy media tests and
is restricted to GitHub-hosted infrastructure. It is separate from the
two standard jobs. It requires the native and reference caches, the
reference toolchain, cargo-audit, a clean advisory checkout at `RUSTSEC_DB`
updated in the last 90 days and the Python environment pinned by
[vision-ci.txt](../benchmarks/vision-ci.txt). Run its test phase offline.
Keep simultaneous jobs in separate target directories.

| Area | What the tests check |
| --- | --- |
| [Host](../benchmarks/test_host.py) | Commissioning and migration policy using simulated device and account data. |
| [Source](../benchmarks/test_source.py) | Intact and interrupted H.264, HEVC and RTP through the recorder and independent playback. |
| [RTSP](../benchmarks/test_ingest.py) | Local TCP and UDP streams, disconnects and corrupt input. |
| [Direct reader](../benchmarks/test_direct.py) and [recovery](../benchmarks/test_recovery.py) | Rust RTSP client and retrieval of completed clips over a private history socket. |
| [Adapters](../benchmarks/test_adapter.py) and [sessions](../benchmarks/test_sessions.py) | Generated station messages, Rust replay and a loopback HTTP lease server. |
| [Import](../benchmarks/test_clip.py) and [viewer](../benchmarks/test_viewer.py) | Compressed and decoded pictures, damaged MP4s and incorrect timelines. |
| [Analysis](../benchmarks/test_feed.py) and [retention](../benchmarks/vision.md#retention) | Interrupted consumers, replay, recorded byte counts and event coverage. |

The [upstream client comparisons](../benchmarks/methodology.md#vendor-adapters) run
separately. CI needs no vendor libraries, Node, credentials or model
weights. For playback or rendering changes, also run the [browser
checks](../benchmarks/methodology.md#viewer) with Chromium and Playwright on
synthetic footage.

### Runner isolation

Apply time, disk and resource limits on the host. Save the exit status
and log with the commit and RustSec revisions, then discard the VM.
Keep release packaging and deployment separate.

Prefer a dedicated build host. If trusted jobs share a machine with
recording, use a disposable VM without device passthrough or shared
folders. Limit CPU, memory and disk I/O. Monitor capture lag and free
space. Stop the build first if recording degrades.
The [contention tests](../benchmarks/recording.md#load-and-failures)
show how compilation affects verification latency.

Never run code from forks or pull requests on a recorder. A separate
Unix account or container alone cannot isolate untrusted build scripts.

## Build and verify the Debian package

Build a trusted, clean commit twice in separate clean environments with
matching Debian libraries, headers, compiler, Cargo cache and linker.
Install the native build prerequisites and `dpkg-dev` in the build
environment. Run `cargo fetch --locked` then `./scripts/package`.
Compare both `target/packages/argus-home_*.deb` files with `cmp`.
The source epoch and abbreviated commit identify the version. The
`X-Argus-Revision` control field records the full revision. Different
toolchains or Debian updates can change binary output.

For Ring peers with RSA certificates, set `export ARGUS_RING_OPENSSL=1`
before building both copies, checking the extracted binaries and
validating the package. Use `libssl-dev` and `pkg-config` in the build
environment. This variant has a `+openssl` version suffix and links
Home to the system OpenSSL 3 libraries. The recorder helper and media
dependencies stay the same. Unset the variable for the portable build.
The native CI job tests and packages both variants.

Keep an independently authenticated digest, the approved package and its
predecessor off the recorder. The adjacent checksum detects corruption
but does not authenticate a replacement. The workflow's package check
is an assembly test, not a release. Never deploy pull-request artifacts.
Run the [extracted package tests](debian.md#install-a-reviewed-build)
before an approved installation. Repeat relevant boot and fault tests
for changes to units, storage or shutdown handling.

[All guides](README.md) · [Contribution rules](../CONTRIBUTING.md) · [Debian installation](debian.md)
