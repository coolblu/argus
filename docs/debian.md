# Debian recorder operations

Use this runbook in a disposable **Debian 13 amd64** VM with synthetic
video first. It describes an operator-managed installation. Installing the
package does not change SSH, firewall, GPU, UPS or boot policy, mount disks,
enable units, enroll cameras or register a build runner.

The [VM evidence](../benchmarks/phase46.md) covers an isolated systemd
guest. The physical host, disk firmware, network, UPS and GPU each need
separate qualification. Keep existing alarms and recording systems running
independently.

## Prepare the host

- Confirm the release, architecture, disk layout, free space and time
  synchronization locally. Inspect `cat /etc/os-release`, `dpkg --print-architecture`,
  `lsblk -f`, `df -hT`, `df -i`, `systemctl --failed` and
  `timedatectl show -p NTPSynchronized --value`. Keep hardware identifiers
  and command output private. Use one time service. Monitor drift independently
  of the source media clock.
- Use wired Ethernet, stable DHCP reservations and a local console. Apply
  security updates, retain a known-good kernel, test reboot and control
  maintenance windows. Automatic package updates must not restart recorders
  without draining and checking them. Keep the OS, drivers and FFmpeg
  versions with the deployment record.
- Use local ext4 storage with normal write barriers. Protect disks at rest
  and plan authorized unattended recovery before enabling encryption.
  Monitor temperature, free inodes, NVMe wear, media errors, read-only
  remounts and SMART self-test history. Configure Debian's `smartmontools`
  and `smartd` for the actual disks and test delivery of alerts to an
  administrator. Qualify any replacement disk offline first.
- Treat boot after AC restoration, stop time at peak load, battery runtime,
  cooling and memory stability as physical tests. A UPS cannot compensate
  for a storage device that reports successful flushes prematurely.

## Install a reviewed build

Follow [the clean build and verification procedure](ci.md). Keep the
previous package, configuration and a verified backup on separate media.
Check the SHA-256 from an independent trusted log, then inspect the control
metadata and contents. Set `deb` to the path of **one** approved local
package including `./`, and `expected` to that digest.

```sh
(
    set -eu
    printf '%s  %s\n' "${expected:?missing digest}" "${deb:?missing package}" | sha256sum --check -
    dpkg-deb --info "$deb"
    dpkg-deb --contents "$deb"
)
```

Stop on any mismatch. Check the revision, dependencies and paths before
installing. Use a directory writable only by the trusted operator. Recheck
the digest immediately before installation.

```sh
(
    set -eu
    printf '%s  %s\n' "${expected:?missing digest}" "${deb:?missing package}" | sha256sum --check -
    sudo apt install "$deb"
    dpkg-query -W -f='${X-Argus-Revision}\n' argus-recorder
    sudo systemd-analyze verify argus-recorder@fixture.service
)
```

The Debian package uses systemd-sysusers and
tmpfiles to establish the non-login `argus` account, private state under
`/var/lib/argus`, root-managed configuration and recording roots.
A conflicting account, group or shared local numeric identity blocks
installation. Resolve collisions administratively. Do not adopt a login
account or add operators to the service group.

## Protect management access

1. At the console, install `openssh-server` and `nftables`. Establish a
   separate non-root administrator with a working public key and sudo.
   Enroll [Tailscale](https://tailscale.com/kb/1031/install-linux) locally.
   Restrict tailnet grants to administrators and TCP 22 on this machine.
   Use ordinary OpenSSH over the kernel `tailscale0` interface. Keep
   Tailscale SSH, public forwarding, Funnel and router port forwards off.
   Test a second admin session over the tailnet before restricting access.
2. Inspect `/usr/share/argus/sshd.conf`. If suitable, install it as
   `/etc/ssh/sshd_config.d/00-argus.conf`, owned by root, mode 0644.
   Back up existing policy first. Check `sudo sshd -t` and `sudo sshd -T`,
   then `sshd -T -C` with the intended user, client address and host to
   evaluate conditional rules. Check actual listeners with `sudo ss -lntp`,
   including any systemd socket activation. Require public keys, no root
   login, passwords, interactive authentication or forwarding, and only
   port 22. Reload `ssh.service` and test a new login.
3. Inspect `/usr/share/argus/management.nft`. It owns only the
   `inet argus_management` table. It drops TCP 22 outside loopback and
   `tailscale0`. It neither grants access through other filters nor secures
   other ports. From the console check `sudo nft -c -f /usr/share/argus/management.nft`.
   Apply the reviewed file with `sudo nft -f` and its path. Verify an
   allowed login and a denied connection. Persist the policy in the
   site's firewall configuration and retest after reboot. Keep a copy of
   the prior policy. Do not flush Tailscale's rules or apply this from the
   only remote session.
4. No camera endpoint or health socket needs a public listener. Keep
   relay processes out of the recorder's systemd network namespace.
   Do not forward credentials or logs from this machine to the build VM.

## Monitor power and hardware

Install `nut-server` and `nut-client`. Identify the supported local USB
driver and test it with the actual unit. The [upstream list](https://github.com/networkupstools/nut/blob/425175de1641ad86d6c6d7e03df4ff22f4003dfe/data/driver.list.in#L296-L329)
contains several similar products. A name or VA rating alone cannot confirm
that the driver reports accurate status, runtime and low-battery flags.
A [field report](https://github.com/networkupstools/nut/issues/2008)
shows how useful line and battery readings can coexist with a self-test
warning. Check the test result separately where the driver supports it.

For a single attached UPS, use NUT's standalone mode, the local name
`argus` in `ups.conf` and a loopback-only `upsd.conf` listener. Grant a
dedicated local monitoring identity only `upsmon primary`, use a locally
generated secret in root-controlled NUT configuration, and configure
`upsmon.conf` with a matching `MONITOR` entry, `MINSUPPLIES 1`, system
shutdown command and Debian's matching power-down flag. Keep secrets
out of command lines. Verify the enumerated driver, `nut-server` and
`nut-monitor`, then read `upsc argus@localhost ups.status`. Establish that
battery runtime covers the **measured** worst-case shutdown time with
margin. Never trigger a simulated shutdown on a live recorder. Test USB
loss, battery replacement and recovery during a dedicated maintenance
window with independent protection.

The recording service uses CPU decoding and has no GPU requirement.
For a separate NVIDIA workload, use a supported
[packaged driver](https://docs.nvidia.com/datacenter/tesla/driver-installation-guide/debian.html)
with the open kernel modules for Blackwell and matching userspace and
firmware. [NVIDIA lists the desktop RTX 5060](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/README.md#L1009-L1013)
in a [versioned driver tree](https://github.com/NVIDIA/open-gpu-kernel-modules/blob/f6913565e860631c94879f463d0f3e0a7e7da9e2/README.md#L1-L24).
Check actual hardware support before installing. This example establishes
support in a specific release. Test after each kernel update, including
the ability to record when the driver is unavailable.

## Configure an SSD for synthetic capture

Use a fresh empty directory under `/srv/argus/recordings`. Confirm its
backing device with `findmnt -T /srv/argus/recordings`. An SSD directory
on the OS filesystem is permitted. For a separate volume, mount it
**before** creating the marker and camera directories. Use the persistent
filesystem UUID in `/etc/fstab`. Require the mount and check it on boot.
The marker is an additional guard against writing to the underlying path.

The following is an example for an initial 1 TB SSD. Use a unique opaque
ID generated locally, for example from `/proc/sys/kernel/random/uuid`.
Place that ID alone on one line in `/srv/argus/recordings/.argus-volume`.
Use UTF-8 for both files. Set the marker and `/etc/argus/recorder.conf`
to root:argus, mode 0640.
Use the same ID in the configuration.

```ini
volume_id=replace-with-a-fresh-id
reserve_mib=196608
max_used_mib=715255
idle_ms=10000
archive_fragments=60
```

| Setting | Meaning |
| --- | --- |
| `volume_id` | Required, 1–48 lowercase ASCII letters, digits, underscores or hyphens. Start with a letter or digit. Camera IDs follow the same rule. |
| `reserve_mib` | Required positive free-space floor in MiB, measured using blocks available to the service user. The example preserves 192 GiB. |
| `max_used_mib` | Required positive high-water mark for **the entire filesystem**, including the OS and other applications. The example is about 750 GB decimal. |
| `idle_ms` | Optional, 100–60,000. The default is 10,000. Set above normal GOP spacing and expected source stalls. |
| `archive_fragments` | Optional, 1–3,600, default 60. A file with 60 two-second GOPs holds about two minutes. |
| `source_clock` | Optional, `media` by default. Use `unix_ms` only for the framed input below, in a new camera directory. |

Capture requires both space checks and 1,024 available inodes. The guard
also checks the byte count of each encoded fragment before writing it.
It remembers a refused size before reconnecting. The limit is advisory.
Simultaneous writes, filesystem allocation and SQLite transactions consume
additional space. Leave a substantial reserve. A full budget pauses capture
and can cost video. No footage is automatically deleted. At 12 Mbit/s
aggregate, video alone uses about 129.6 GB/day. Estimate days from the
remaining budget and observed **on-disk** growth, including the index.

```sh
sudo install -d -o argus -g argus -m 0700 /srv/argus/recordings/fixture
sudo -u argus argus-recorder check-config /etc/argus/recorder.conf
sudo -u argus argus-recorder storage /etc/argus/recorder.conf /srv/argus/recordings
sudo systemctl start argus-recorder@fixture.service
sudo -u argus argus-recorder health /run/argus/fixture
```

The unit can start before the status socket exists. If the first probe
cannot connect, retry once the socket appears. Check the unit and journal
if it stays unreachable. A disconnected fixture should report
`ready=0 state=waiting` and exit 3.
A trusted producer must listen on `/run/argus/fixture/source.sock`,
accept reconnects and send 188-byte MPEG-TS packets. It owns cleanup of
that path. The recorder owns `health.sock`. The private runtime directory
survives a service restart, then disappears on reboot. Coordinate lifetimes
and remove a stale producer socket only when no producer owns it.
The [media contract](../README.md#experimental-linux-archive) requires a
stable time origin, supported cadence and decodable independent GOPs.
Only the first video track is copied. Camera enrollment is separate.

```sh
sudo systemctl status argus-recorder@fixture.service
sudo journalctl -u argus-recorder@fixture.service -n 40
sudo -u argus argus-recorder verify /srv/argus/recordings/fixture 0 8000
sudo /usr/sbin/argus-host-check --disk /dev/nvme0n1 --gpu
```

Replace the example disk with the actual **whole disk**. Repeat `--disk`
for each device. Omit `--gpu` for CPU-only commissioning. This read-only
check reports labels, never raw account names, peers or SMART output.
It checks default sshd policy, Tailscale node state, synchronized time,
SMART, NUT and storage. GPU mode compares five synthetic H.264 and
five HEVC pictures decoded through CUDA hardware download against software
pixels. Missing utilities or unavailable hardware require review.
It cannot establish firewall reachability, conditional SSH policy, backup
quality, actual UPS runtime, camera readiness or inference throughput.

## Source clocks

Use one clock per camera directory. With `media` the producer sends raw
188-byte MPEG-TS packets on every connection. It must maintain one time
origin across reconnects. The recorder has no UTC mapping for this input.

With `unix_ms` the producer starts **each** connection with exactly 16
bytes. Send ASCII `ARGUS01` and a newline, followed by eight bytes
representing a positive little-endian unsigned Unix millisecond value.
Then send TS packets. For example, a synthetic producer can write
`b"ARGUS01\n" + struct.pack("<Q", epoch_ms) + transport`. A new origin
requires a new connection. Send the complete header within `idle_ms`.

The value identifies **PTS zero** for that connection. A first picture
at local 400 ms appears at `epoch_ms + 400`. Preserve the 90 kHz clock
and cadence, including missing frames. Prefer a normalized local origin
near zero. Supply the corresponding UTC mapping before any packets.
Use a source with reliable capture timing. Receipt time, a motion
notification and a session's start time can all differ from exposure time.
If the mapping is uncertain, keep the recording on an independent media
timeline until the relationship is established. Requalify after clock
resets, device sleep or firmware changes.

The template normally shares one configuration. For a timed camera
named `front`, create a complete `/etc/argus/front.conf` with the same
volume settings and permissions, and set `source_clock=unix_ms` in it.
Run `sudo -u argus argus-recorder check-config /etc/argus/front.conf`.
With the instance stopped and a fresh volume directory for `front`,
use `sudo systemctl edit argus-recorder@front.service` to apply this
drop-in to that instance only.

```ini
[Service]
ExecStart=
ExecStart=/usr/bin/argus-recorder serve %i /etc/argus/front.conf /srv/argus/recordings /run/argus
```

Timed archives use index version 2. Media-clock archives use version 1.
The service exits 78 for a mismatched clock or unsupported index version.
Query bounds and results use the archive's clock in milliseconds, including
after `recover`.
Keep a compatible reader and a matching backup for each version. Earlier
writers cannot resume a timed archive. Stop writers and close query
sessions before migrating. Each request checks the index version, but
a migration during a running query is unsafe. Never change `user_version`
or replace the index to bypass this check.

## Interpret health

Read the single line as space-separated `key=value` fields. Use names
and tolerate new fields. Counters are per process. Only a verified
observation from the current connection supplies the following detail.

| Field | Interpretation |
| --- | --- |
| `media_end_ms`, `sequence` | Exclusive end of the latest decision and its relation to the prior maximum end. Values include `first`, `contiguous`, `gap`, `overlap` and `nonadvancing`. The maximum survives restart. A late clip can fill an earlier gap. |
| `freshness`, `capture_age_ms` | Signed UTC age of that end. `future` is negative, `late` exceeds `idle_ms` and `recent` is in between. `unmapped` and `none` indicate no usable clock comparison. A bad source or host clock can skew the result. |
| `picture`, `unchanged_ms` | `changing`, `unchanged`, `single` or `unknown`. Duration accumulates across adjacent multi-picture fragments with matching still imagery. |
| `repeat` | `yes` if a matching visual fingerprint appeared among the last 32 accepted fragments in this process, `no` otherwise, `unknown` if unavailable. Fingerprints cover visible I420 pixels. Real stillness, repeated content and collisions are possible. |
| `sync_us`, `queue_us`, `read_us`, `decode_us`, `index_us` | Latest fragment's media sync, verifier queue, checked read and staging, worker decode and reply, and durable index update. These exclude capture, mux lookahead and transport delay. |

`ready=1` means the current connection is making verified recording
progress. A replay, a quiet room or a late clip can also satisfy it.
Use `history` and `verify` to investigate gaps. Imagery hints never veto
coverage or authorize deletion. Logs and commit notifications are
best effort. `log_loss=1` flags dropped diagnostic bytes on a blocked
service pipe or journal socket since process start. Preserve a separate
health check even when logs look quiet.

## Operate, stop and roll back

- Only `health` exit 0 means a fresh verified commit on the current
  connection. Exit 3 means waiting, idle, verifying, rejected, pressure
  or stale. Other errors include an unreachable status socket.
  `verified` and `rejected` count this worker's decisions since boot of
  the process. Age begins after the fragment's media bytes have been
  synced. It excludes capture and media write delay. Alert on failed units,
  stale coverage, pressure, rising rejection counts and gaps. An active
  service alone cannot establish coverage. Check sleeping sources against
  their expected availability.
- Each template instance gets its own process, write path and cgroup.
  Instances share a Unix identity and disk. They are one trust domain.
  FFmpeg and the decoder stay inside that instance. The unit prioritizes
  CPU and I/O, uses a 512 MiB memory high threshold and a 768 MiB cap.
  An OOM or crash can lose uncommitted video. A malformed configuration
  exits 78 and suppresses automatic restart. Inspect errors before restarting.
- Enable only tested instances with `systemctl enable --now`. Drain the
  source, then `systemctl stop` each instance. SIGTERM goes to the
  supervisor first. Its drain is bounded by the service's 90-second
  stop deadline. Check exit status, pending files and playback. Record
  downtime as unknown and arrange independent recording during maintenance.
- Before replacing the package, stop all instances and any manually
  launched workers. The package manager blocks replacement of active
  template services. Back up the **whole** stopped archive and settings.
  For rollback use `sudo apt install --allow-downgrades "$previous_deb"`
  with an approved prior build after verifying its digest and schema
  compatibility. Restore matching configuration. A future incompatible
  schema needs a separately validated restore plan. Start one instance,
  verify old footage, gaps and new commits, then resume the rest.
  Disable instances before removal. Keep recordings and service identity
  until intentional decommissioning.

## Move to a different disk

Schedule an outage. Keep the original volume intact. Never migrate a live
SQLite database by copying just its main file. Use a trusted local target
that preserves POSIX ownership, hard links and durability. This procedure
assumes a fresh filesystem with sufficient capacity.

1. Drain every source, writer, reader and verifier. Prevent restarts for
   the entire copy. Mount the new disk at a separate temporary mount
   point and independently compare its UUID and device against the
   intended hardware. Check the empty target and mount options. Never
   format a device or copy over an unverified destination.
2. With `src=/srv/argus/recordings` and `dst` set to the **mounted**
   target, verify `mountpoint -q "$dst"` and inspect `findmnt -T` for
   each path. Copy as root with `cp -a --reflink=never "$src/." "$dst/"`,
   run `sync`, then `sudo /usr/sbin/argus-verify-copy "$src" "$dst"`.
   Abort on error. This compares relative names, file bytes, ownership,
   modes and hard-link relationships, including pending and SQLite state.
   It rejects shared filesystems, active stage locks, special files,
   symlinks, nested devices and nonempty `lost+found`. A full comparison
   reads both copies. It cannot validate ACLs, filesystem health, trusted
   origin, concurrent modifications or the contents of already damaged video.
3. While writers are stopped, issue a **fresh** ID on the new target,
   update the configuration, and sync. Keep the old marker unchanged.
   Unmount the temporary mount. Change the persistent UUID mount for the
   recording path, run `systemctl daemon-reload` and mount the destination.
   When the old archive shares the root filesystem, mounting over its
   directory hides it without freeing its space. Budget for this.
4. Verify the mounted UUID, marker, permissions, `storage` and independent
   `verify` queries for each camera against pre-migration results.
   Reboot with a controlled test source. Confirm a new commit and playback
   after reboot. If cutover fails, stop writers, retain any new data
   separately and restore the original mount, ID and configuration.
   Never merge histories or discard the source automatically.
