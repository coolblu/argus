# Run the checks on a trusted revision

GitHub stores source. The runner is a disposable Linux VM with no access
to cameras, the management network, recordings, hardware or deployment
credentials. Use the same command locally and on a dedicated runner.
There is no GitHub Actions workflow, webhook, listener or automatic deploy.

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
loopback RTSP and [vision tests](../benchmarks/README.md#setup) without
model weights. Give concurrent jobs separate checkouts or `CARGO_TARGET_DIR`
values so different feature builds cannot replace one another's test binaries.

## Prepare the build VM

For a local build, follow the [Linux quickstart](getting-started.md).
The release checks below use Debian 13 x86-64 as a reproducible reference
environment for the optional package.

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

Disconnect the guest NIC. Keep loopback enabled for synthetic RTSP over
TCP and UDP, along with private Unix sockets for the recorder. The checks
run formatting, Clippy, Rust tests with and without the archive feature,
documentation, commissioning and migration policy, actual decoded playback,
and offline vision tests. The [source tests](../benchmarks/test_source.py)
exercise intact and interrupted H.264, HEVC and H.264 RTP through the
private socket, archive and independent playback checks.
The [direct tests](../benchmarks/test_direct.py) exercise the optional
Rust RTSP client and the [recovery tests](../benchmarks/test_recovery.py)
supply finalized recordings over a synthetic private history socket.
The [adapter tests](../benchmarks/test_adapter.py) use generated station messages,
the Rust replay example and these same recorder checks. The optional
[upstream comparisons](../benchmarks/adapters/README.md) run separately.
CI requires neither a vendor library nor Node.
The [export tests](../benchmarks/test_clip.py) compare compressed video and
decoded pictures, then exercise incomplete, damaged and ambiguous MP4 files.
The host checks use synthetic inputs in CI. They
never consult the recorder's accounts, disks or devices.
The [session suite](../benchmarks/sessions.md) also uses a synthetic
HTTP lease server on loopback. [Retention tests](../benchmarks/evidence.md)
read recorded bytes and score event coverage. No credentials, external
model service or automatic deletion is involved.
Set a time limit outside the job and retain the exit status and complete
test log alongside the commit and RustSec revisions. Discard the VM.

```sh
export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2
timeout 30m ./scripts/ci
```

Use a host-side timeout and a scratch disk limit as well. The guest
cannot enforce its own containment. Keep release packaging and deployment
separate. The [load experiment](../benchmarks/phase46.md) measures
contention and does not establish a secure isolation boundary.

A self-hosted GitHub Actions runner still requires GitHub Actions. A
recorder sharing its CPU and SSD with builds also shares their failure
domain. Prefer another host. If co-locating trusted jobs, start with one
disposable VM, two vCPUs, 4 GiB RAM, no device passthrough or shared
folders and an independently capped scratch disk. Bound CPU and disk I/O
on the host. Measure capture lag and available space under load, cancel
builds first and disable co-location if recording degrades. Never execute
fork or pull-request code on the recorder. A Unix account or container
alone is insufficient isolation for arbitrary build scripts.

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

The offline suite also exports the two recordings and exercises the
[phone viewer](phone.md) against altered media and timeline errors.
For changes to playback or rendering, run the [browser checks](../benchmarks/phone.md#repeat)
separately with Chromium and Playwright on synthetic footage.

[All guides](README.md) · [Contribution rules](../CONTRIBUTING.md) · [Debian installation](debian.md)
