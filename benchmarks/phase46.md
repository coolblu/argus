# Phase 4.6 · Debian service, recording under load and synthetic camera input

**Decision.** Keep the recorder independent of the build system. A complete
CI job and six synthetic recorders ran together without losing a verified
interval. The slowest verification in the staggered run took 1.618 s with
CI and 0.810 s alone. This is enough reason to test contention before
placing routine builds on a recording host.

The following results are from disposable VMs. There was no GPU, camera,
vendor account, real UPS, physical power cut or access to a private LAN.
The [operating procedure](../docs/debian.md) and [build instructions](../docs/ci.md)
separate commissioning, recording and release checks.

## A. Publication and checks

The Linux job is `./scripts/ci`. It runs offline after provisioning the
[toolchain, locked inputs and advisories](../docs/ci.md). This phase used
Rust 1.101.0, FFmpeg 7.1.5, Python 3.13.5, NumPy 2.3.5, OpenCV 5.1.0,
cargo-audit 0.23.0 and [this RustSec revision](https://github.com/RustSec/advisory-db/commit/bc59f0e1a3b483937cc168f612e1fee83e0216ec).
The old lockfile hit [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html).
The published tree uses rusqlite 0.41.1 and libsqlite3-sys 0.39.1.
The original and upgraded readers agreed on an archive extended after the
upgrade, including a one-second gap. The initial media stayed byte-identical.
Recheck advisories before each release.

Build two clean checkouts with `./scripts/package` on the same Debian
toolchain. Require matching package bytes, the expected commit in
`X-Argus-Revision`, a valid checksum and successful installation in an
isolated guest. A changed byte must fail checksum verification. Neither
GitHub Actions nor a standing runner is needed.

## B–D. Guest verification

Separate from the timed runs below, boot Debian 13.8, Linux 6.12.117 and
systemd 257.13 as PID 1 in QEMU x86-64 software emulation with two CPUs
and 1,536 MiB RAM. Use no NIC, host shares or passed-through hardware.
Attach disposable ext4 system, source and replacement disks and read-only
fixtures. Run any power and policy tests **only inside the disposable guest**.
Use a synthetic 160×96 H.264 source at 10 fps with one-second closed GOPs,
an eight-second reference and copies starting at 10 s and 20 s. Compare
the actual ranges and the decoded YUV pixels, including after remounts.

| Guest experiment | Observed result |
| --- | --- |
| Install, identity and upgrade | A conflicting login blocked installation before tmpfiles rules were installed. A duplicate numeric user ID and shared primary group were also refused. The package upgraded while stopped and refused replacement with live units. |
| Two enabled camera instances | A forced kill after a verified commit restarted one worker. The second PID stayed up. The first reconnected to the same producer socket. A normal stop drained eight fragments. |
| Reboot, host check and management | Enabled units started with readiness false. Prior ranges and gaps matched. The optional SSH policy allowed a real loopback key login. Removing loopback from the test allowlist blocked the connection. Restoring it restored login. Absent Tailscale and GPU checks failed visibly. |
| NUT shutdown | A real NUT monitor connected to `dummy-ups`. Online to on-battery plus low-battery initiated systemd poweroff with a stream open. All 80 frames of that stream matched after reboot. |
| Offline migration and rollback | A one-byte change failed copy verification. An intact copy with a new marker survived remount. Wrong and missing volumes failed. Downgrading to `25d76b0` and then upgrading preserved the verified ranges and gaps. |
| Filesystem pressure | A high-water mark paused both cameras. Removing the filler allowed recording again. A read-only disk failed the storage check. With less space than a full GOP, the worker held off reconnects. Under a second refusal four complete GOPs survived. After space returned, the next eight were readable. The only gaps were 0–10 s and 14–20 s. |
| Abrupt VM termination | Terminate the emulator after four verified GOPs with a pending file still open. The reboot recovered 0–4 s. A new session added 10–18 s. The full 4–10 s gap stayed unknown. A prior session could not mark the new one ready. |

Several of these tests first failed. Removing a runtime directory on
restart unlinked a surviving producer. A positive number of free bytes
did not guarantee room for the next GOP. A restored link could redirect
the index off the guarded disk. The service now preserves the producer's
directory, remembers the size it refused and checks the archive paths.
The filesystem budget still has concurrent writers and metadata costs.
It is a guard with explicit pressure reporting. No automatic deletion,
quota enforcement, physical cache durability or indefinite uptime is
established here.

[Host and copy tests](test_host.py) also cover NVMe wear, unsafe
SSH settings, tool output privacy, pending hard links and writer locks.
[Service tests](../crates/argus-recorder/tests/watch/service.rs) exercise
the actual binary with a saturated socket backlog, an unavailable volume,
unsafe links and reconnects. In a separate disposable checkout at
`4501f78`, 21 deliberate defects were caught by the expected tests,
including stale readiness, lost picture coverage, altered timestamps,
a skipped last comparison block and missing storage checks. The restored
tree passed the full job.

## Six paced services while compiling

On the outer Debian 13.7 Linux VM (AMD EPYC 9V74 reported, CPUs 0–4
allowed, four CPU equivalents of quota and 16 GiB memory), run six release
`serve` processes with CPU verification. Use two of each profile, four
seconds of synthetic pictures looped to 120 s, no B-frames, two-second
closed GOPs and 60 fragments per archive. Encoder targets are 640×360
H.264 10 fps at 0.8 Mbit/s, 1920×1080 H.264 10 fps at 4 Mbit/s and
1280×720 HEVC 15 fps at 1.8 Mbit/s.

```sh
cargo build --locked --release -p argus-recorder --features archive
python3 -B benchmarks/watch.py --service --seconds 120 --archive-fragments 60 --counts 2 2 2
python3 -B benchmarks/watch.py --service --seconds 120 --archive-fragments 60 --counts 2 2 2 --stagger
```

For each shared run, use a second checkout of the same revision with a
cold Cargo target and preloaded dependencies. Launch the job after camera
zero's first `verified archive/` message. Adapt the CPU numbers to the VM.

```sh
CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 ionice -c 3 nice -n 15 taskset -c 2,3 timeout 30m ./scripts/ci
```

| Order and revision | CI | Capture + drain (s) | Peak recorder PSS (MiB) | Peak CI PSS (MiB) | Worst sender lag (ms) | Max queue wait (ms) | Max close to verified (ms) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 · aligned `168fb99` | off | 120.442 | 232.0 | — | 93 | 8 | 650 |
| 2 · aligned `168fb99` | on | 120.500 | 228.3 | 629.8 | 93 | 8 | 503 |
| 3 · staggered `4501f78` | on | 122.316 | 207.1 | 616.8 | 591 | 11 | 1,618 |
| 4 · staggered `4501f78` | off | 122.132 | 203.1 | — | 140 | 5 | 810 |

Each run checked **360 intervals and 8,400 decoded pictures** against
the source, including presentation time, duration, decoded size and CRC.
All four runs matched. Both CI jobs passed. There were zero queue-full
reports. Staggering offsets starts by 0–1.667 s. Capture plus drain includes
that offset and excludes setup and offline playback. Sender lag measures
the synthetic producer's delay relative to its own pacing schedule.
Close-to-verified timing starts after the media file sync. It excludes
GOP formation and that sync, and includes queueing, decoding and index
commit. PSS samples cover recorder process groups every 500 ms during
feeding and the CI process group about every 200 ms, including overlap
with offline playback. They can miss peaks and detached children.

This is one pair per configuration. Workload order, host contention,
different code revisions between pairs and filesystem caching limit
comparisons. There is no consistent speedup. CI and capture shared an
outer VM, with no nested runner isolation or enforced disk bandwidth cap.
There was no concurrent GPU inference. These data cannot qualify a Ryzen
host, predict the 99th percentile, or establish a safe camera limit.

## E. Synthetic media boundary

[The RTSP peer](rtsp_fixture.py) serves real H.264 NAL units over loopback
UDP or interleaved TCP. [The tests](test_ingest.py) use FFmpeg to pull the
stream, remux into MPEG-TS, feed the private socket and decode archived
fragments. Check against the source elementary stream, exact times and
explicit unknown ranges. Sequence numbers and the 90 kHz RTP clock wrap.
Keep `-copyts` on this relay. Omitting it produced initial timestamps
`0, 1, 9000` instead of `0, 9000, 18000` in the fixture.

| Case | Required evidence |
| --- | --- |
| UDP, variable GOP length | 40 pictures, exact boundaries 0, 1, 3 and 4 s |
| TCP, 15 fps resolution changes | 45 pictures at 640×360, 1920×1080, then 640×360. Change at an independent picture within one archive file and again at rollover. Check native decoded sizes, CRCs and exact 6,000-tick intervals |
| TCP cut after 14 pictures, RTSP 401, new session | 0–1.4 s and 6–10 s survive. 1.4–6 s stays unknown |
| Loss of one UDP picture | Reject the affected 0–1 s GOP. Recover at the next independent picture |
| Late clip | A 0–4 s clip arriving after 6–7.4 s fills only its own span. Keep 4–6 s and 7.4–8 s unknown |
| 50 ms timestamp step | Reject 0–1.05 s and resume at the next independent picture |
| Connected but sleeping source | Readiness stays false. All three queried seconds are unknown |
| H.264 plus AAC input | Account for one 48 kHz AAC frame of priming. Retain the 42 video pictures at 1–5.2 s. No audio is archived |

Preserve the original RTP clock. In a separate FFmpeg 7.1.5 experiment,
assigning 15 fps to an untimed raw H.264 or HEVC file produced timestamp
102,001 instead of 102,000 on picture 18 of the MPEG-TS output. The
one-tick step caused the second one-second HEVC fragment to remain unknown.
The TCP fixture uses a real 90 kHz media clock. Constructing timestamps
from picture counts in a live adapter could hide actual loss.

The fixture supplies a known session origin. A real adapter needs an
independent clock mapping, explicit uncertainty and evidence for each
reconnect or delayed clip. RTSP refusal tests do not exercise credential
renewal. WebRTC negotiation, proprietary transports, talkback, wake delay,
firmware compatibility and continuous coverage remain open. See the
[device evidence and validation order](../docs/camera-research.md).
