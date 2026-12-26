# Run the checks on a trusted revision

GitHub stores source. The runner is a disposable Linux VM with no access
to cameras, the management network, recordings, hardware or deployment
credentials. Use the same command locally and on a dedicated runner.
There is no GitHub Actions workflow, webhook, listener or automatic deploy.

## Prepare a Debian 13 x86-64 VM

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
target/vision-test/bin/python -m pip install --only-binary=:all: --require-hashes -r benchmarks/vision-ci.txt
```

Refresh the tooling, OS security updates and advisory data for each
release. The check after `cargo fetch` looks for yanks in the cached
registry. Use a fresh cache and resolve any lookup warnings before
publishing. The isolated job checks RustSec only. It rejects dirty
checkouts and snapshots older than cargo-audit's 90-day threshold.
RustSec includes some advisories for bundled C libraries. Check SQLite,
FFmpeg, the Python wheels and the build tools against upstream advisories
and the Debian security tracker separately. Hash pinning establishes
the identity of each wheel.

## Isolate and test

Disconnect the guest NIC. Keep loopback enabled for synthetic transport.
Set a time limit outside the job and retain the exit status and complete
test log alongside the commit and RustSec revisions. Discard the VM.

```sh
export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2
timeout 30m ./scripts/ci
```

A self-hosted GitHub Actions runner still requires GitHub Actions. A
recorder sharing its CPU and SSD with builds also shares their failure
domain. Prefer another host. If co-locating trusted jobs, start with one
disposable VM, two vCPUs, 4 GiB RAM, no device passthrough or shared
folders and an independently capped scratch disk. Bound CPU and disk I/O
on the host. Measure capture lag and available space under load, cancel
builds first and disable co-location if recording degrades. Never execute
fork or pull-request code on the recorder. A Unix account or container
alone is insufficient isolation for arbitrary build scripts.
