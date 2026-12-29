# Testing and continuous integration

Use [`./scripts/check`](../scripts/check) for development and
[`./scripts/ci`](../scripts/ci) for a full offline run. Both run on
demand. Neither script deploys to a recorder.

[Local checks](#local-checks) · [Build VM](#prepare-the-build-vm) ·
[Offline tests](#isolate-and-test) · [Packaging](#build-and-verify-the-debian-package)

## Local checks

Install the [build prerequisites](getting-started.md#prerequisites). The
test suite also needs FFmpeg with `libx265` to generate HEVC fixtures.
Run the standard checks from the repository root.

```sh
./scripts/check
```

Rustup installs the pinned compiler, rustfmt and Clippy on first use.
For a focused run, use `cargo test -p argus-recorder` or
`cargo test -p argus-timeline`. The [recorder tests](../crates/argus-recorder/tests/recording.rs)
use FFmpeg and FFprobe without a display or a camera. They compare decoded
pictures with an uninterrupted source and exercise corruption, collisions
and process termination.

The full job also checks the lockfile against RustSec and runs commissioning,
loopback RTSP and [vision tests](../benchmarks/methodology.md#vision-tests) without
model weights. Give concurrent jobs separate checkouts or `CARGO_TARGET_DIR`
values so different feature builds cannot replace one another's test binaries.

## Prepare the build VM

Use a disposable Linux VM with no access to cameras, the management
network, private recordings or deployment credentials. The release checks
below use Debian 13 x86-64 as a reference environment for the optional
package. See [Linux prerequisites](getting-started.md#prerequisites) for
other distributions.

Leave room for build products and fixtures above the recorder's 512 MiB
free-space reserve on the temporary filesystem. Below that reserve the
recorder waits before connecting, which can look like a test timeout.

Install `build-essential git ca-certificates pkg-config libclang-dev
libavformat-dev libavcodec-dev libavutil-dev ffmpeg python3-venv` and
[rustup](https://rustup.rs/). Use an ordinary user. Supply a full commit
ID from a reviewed revision, independently of the branch name. Run these
commands in a fresh directory with `REV` set to that ID.

```sh
set -eu
git clone --no-checkout https://github.com/coolblu/argus.git source
cd source
git checkout --detach "$REV"
test "$(git rev-parse HEAD)" = "$REV"
cargo fetch --locked
cargo install --locked --version 0.23.0 cargo-audit
export RUSTSEC_DB="$PWD/../advisory-db"
git clone --depth=1 https://github.com/RustSec/advisory-db.git "$RUSTSEC_DB"
cargo audit --db "$RUSTSEC_DB" --no-fetch --deny warnings
python3 -m venv target/vision-test
target/vision-test/bin/python -m pip install \
  --only-binary=:all: --require-hashes -r benchmarks/vision-ci.txt
```

Refresh the tooling, OS security updates and advisory data for each
release. The check after `cargo fetch` looks for yanks in the cached
registry. Use a fresh cache and resolve any lookup warnings before
publishing. The isolated job checks RustSec only. It rejects a dirty
advisory database or a snapshot older than 90 days.
RustSec includes some advisories for bundled C libraries. Check SQLite,
FFmpeg, the Python wheels and the build tools against upstream advisories
and the Debian security tracker separately. Hash pinning establishes
the identity of each wheel.

The locked installer for cargo-audit 0.23.0 reported yanked versions of
`pin-project-lite` (0.2.17) and `serde`, `serde_core` and `serde_derive`
(1.0.229). These belong to the build tool. The Argus lockfile passed the
separate advisory and yank checks. Review the build tool independently
when provisioning the VM and keep it off the recorder.

## Isolate and test

Disconnect the guest network interface. Keep loopback enabled for the
test servers. The recorder also needs access to private Unix sockets.

```sh
export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2
timeout 30m ./scripts/ci
```

The job checks RustSec advisories, runs the local checks and tests the
recorder with and without archive support. The additional suites use
synthetic fixtures.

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

Use the same clean Git checkout and Debian compiler, linker, C headers
and library versions for both builds. Install `dpkg-dev` and `python3`.
Run `./scripts/package` in each of two independently checked out copies
of the same revision. Compare the actual bytes with `cmp`. The package
and SHA-256 sidecar are under `target/packages/`. The version contains
the source timestamp and abbreviated commit ID. The package manager retains
the full ID even on minimal installs that exclude documentation. Read it
with `dpkg-query -W -f='${X-Argus-Revision}\n' argus-recorder`.

Archive both the approved package and its predecessor away from the
recorder. Obtain the expected SHA-256 from a trusted, independent build
log. A sidecar travelling with a package detects accidental corruption
but cannot authenticate a replacement. Do not install or distribute a
binary from a pull request. Keep builds internal pending licensing review.
Reproducible builds here require the same toolchain and system libraries.
Different Debian updates can change both generated code and dependencies.
Follow the [installation guide](debian.md) and the
[rollback procedure](operations.md#stop-or-replace-a-build).
Before installing, run the [unprivileged package test](debian.md#install-a-reviewed-build)
against the extracted recorder. This catches missing runtime libraries
and exercises actual synthetic recording and playable MP4s without a camera.
Repeat the guest boot and fault tests for changes to systemd units, account
policy, package scripts, storage or shutdown handling.

[All guides](README.md) · [Contribution rules](../CONTRIBUTING.md) · [Debian installation](debian.md)
