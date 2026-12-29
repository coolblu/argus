# Install the Debian recorder

Use this runbook in a disposable **Debian 13 amd64** VM with synthetic
video first. It describes an operator-managed installation. Installing the
package does not change SSH, firewall, GPU, UPS or boot policy, mount disks,
enable units, enroll cameras or register a build runner.

The [VM evidence](../benchmarks/phase46.md) covers an isolated systemd
guest. The physical host, disk firmware, network, UPS and GPU each need
separate qualification. Keep existing alarms and recording systems running
independently.

[Host](#prepare-the-host) · [Package](#install-a-reviewed-build) ·
[Access](#protect-management-access) · [Power](#monitor-power-and-hardware) ·
[Storage](#configure-an-ssd-for-synthetic-capture) · [First start](#run-the-installed-unit-once) · [Host check](#check-the-host)

## First local run

[Build and test the recorder](getting-started.md) as a regular user before
installing the service. Check both connections, the one-second gap and all
80 pictures. Run the [full CI job](ci.md) before preparing a release.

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
installing. Use a directory writable only by the trusted operator.

For a first test on the recorder, transfer just the approved package
and use its own smoke check before installing it. With the listed runtime
dependencies already present, this works offline without a compiler,
Git checkout, root access or systemd changes. The new directory under
`$HOME` holds both the extracted package and the test output.

```sh
(
    set -eu
    stage=$(mktemp -d "$HOME/argus-test.XXXXXXXX")
    printf 'Test directory %s\n' "$stage"
    dpkg-deb --extract "${deb:?missing package}" "$stage"
    "$stage/usr/bin/argus-smoke" "$stage/usr/bin/argus-recorder" "$stage/recordings"
)
```

Require the same results as the [first local run](#first-local-run).
An extracted package leaves the package database and service configuration
untouched. For an installation, recheck the digest immediately beforehand.

```sh
(
    set -eu
    printf '%s  %s\n' "${expected:?missing digest}" "${deb:?missing package}" | sha256sum --check -
    revision=$(dpkg-deb --field "$deb" X-Argus-Revision)
    test -n "$revision"
    sudo apt install "$deb"
    test "$(dpkg-query -W -f='${X-Argus-Revision}' argus-recorder)" = "$revision"
    sudo systemd-analyze verify argus-recorder@fixture.service
)
```

The package installs the recorder, smoke check, service template and
host utilities. The optional [RTSP worker](direct.md) and
[phone export](phone.md) run separately from the checkout. The package
uses systemd-sysusers and tmpfiles to establish the non-login `argus`
account, private state under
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

### CPU and GPU support

The Debian recorder uses the system FFmpeg libraries for CPU decoding.
The [compact build](../benchmarks/compact.md) and experimental Rust
decoder benchmarks are separate. Some damaged streams can still decode
without errors, so retain upstream loss information and verify known
intervals. In the [damaged group tests](../benchmarks/recorder.md#reliability-checks)
the stock decoder accepted two shortened CABAC groups with altered pixels.
Preserve the independent recorder. No CUDA driver is needed to record
or replay this fixture.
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
backing device with `sudo findmnt -T /srv/argus/recordings`. An SSD directory
on the OS filesystem is permitted. For a separate volume, mount it
**before** creating the marker and camera directories. Use the persistent
filesystem UUID in `/etc/fstab`. Require the mount and check it on boot.
The marker is an additional guard against writing to the underlying path.

This one-time setup is for the **first installation** on a 1 TB SSD,
after checking the actual filesystem size. It gives the volume and
configuration a matching local ID. Review the limits below first.
Stop if a fixture directory, marker or configuration already exists. Preserve
existing state and diagnose partial setup before continuing.

```sh
sudo sh -eu <<'SH'
set -C
umask 077
volume=/srv/argus/recordings
config=/etc/argus/recorder.conf
for path in "$config" "$volume/.argus-volume" "$volume/fixture" /run/argus/fixture
do
    if test -e "$path" || test -L "$path"; then
        echo "Existing path $path" >&2
        exit 1
    fi
done
id=$(cat /proc/sys/kernel/random/uuid)
printf '%s\n' "$id" > "$volume/.argus-volume"
printf '%s\n' "volume_id=$id" reserve_mib=196608 max_used_mib=715255 > "$config"
chown root:argus "$volume/.argus-volume" "$config"
chmod 0640 "$volume/.argus-volume" "$config"
install -d -o argus -g argus -m 0700 "$volume/fixture"
SH
```

### Required settings

- `volume_id` accepts 1–48 lowercase ASCII letters, digits, underscores or
  hyphens. Start with a letter or digit. Camera IDs follow the same rule.
- `reserve_mib` sets the minimum free space in MiB using blocks available
  to the service user. Set a positive value. The example preserves 192 GiB.
- `max_used_mib` sets a positive usage limit for **the entire filesystem**,
  including the OS and other applications. The example allows about 750 GB
  decimal.

### Optional settings

- `idle_ms` accepts 100–60,000 and defaults to 10,000. Allow for normal
  keyframe spacing and expected source stalls.
- `archive_fragments` accepts 1–3,600 and defaults to 60. A file with 60
  two-second groups of pictures holds about two minutes.
- `source_clock` defaults to `media`. Use `unix_ms` for a trusted
  [UTC mapping](inputs.md#source-clocks) in a new camera directory.
- `recover_since_ms` sets the fixed UTC go-live time in Unix milliseconds
  for [automatic recovery](direct.md#recovery). Recovery defaults to off.
  It needs `source_clock=unix_ms` and a trusted local history provider.
- `source_format` defaults to `mpegts`. If the producer has original
  picture or packet boundaries, consider
  [`h264`, `hevc` or `rtp_h264`](inputs.md#picture-and-packet-inputs).

### Space limits

Capture requires both space checks and 1,024 available inodes. The guard
also checks the byte count of each encoded fragment before writing it.
It remembers a refused size before reconnecting. The limit is advisory.
Simultaneous writes, filesystem allocation and SQLite transactions consume
additional space. Leave a substantial reserve. A full budget pauses capture
and can cost video. No footage is automatically deleted. At 12 Mbit/s
aggregate, video alone uses about 129.6 GB/day. Estimate days from the
remaining budget and observed **on-disk** growth, including the index.

## Run the installed unit once

```sh
sudo -u argus argus-recorder check-config /etc/argus/recorder.conf &&
sudo -u argus argus-recorder storage /etc/argus/recorder.conf /srv/argus/recordings &&
sudo systemctl start argus-recorder@fixture.service &&
sudo -u argus argus-recorder health /run/argus/fixture
```

The unit can start before the status socket exists. If the first probe
cannot connect, retry once the socket appears. Check the unit and journal
if it stays unreachable. A disconnected fixture should report
`ready=0 state=waiting` and exit 3.

On that fresh fixture **only**, send eight seconds of generated video,
then drain the service. This uses FFmpeg's Unix socket listener. Never
run it against an existing producer or reuse this synthetic time origin
in a nonempty archive.

```sh
sudo -u argus ffmpeg -nostdin -v error -xerror \
  -f lavfi -i testsrc2=size=320x192:rate=10:duration=8 \
  -c:v libx264 -threads 1 -preset veryfast -bf 0 -g 20 -sc_threshold 0 \
  -mpegts_copyts 1 -omit_video_pes_length 0 -f mpegts \
  -listen 1 -timeout 30000 unix:/run/argus/fixture/source.sock
sudo systemctl stop argus-recorder@fixture.service
sudo -u argus argus-recorder history /srv/argus/recordings/fixture 0 8000
sudo -u argus argus-recorder verify /srv/argus/recordings/fixture 0 8000
```

Check every exit status. Expect `indexed 0..8000 ms` followed by four
two-second `fragment` rows and **no** `unknown` rows. A valid gap query
can still exit successfully. Check `sudo journalctl -u argus-recorder@fixture.service`
if these differ. Leave this fixture stopped and disabled. The package
and test data can remain in place during evaluation.

To undo a **fixture-only** installation, confirm no other instances or
manual workers are in use. Stop the fixture, then run `sudo apt remove
argus-recorder`. This leaves the configuration, service identity, index
and recordings in place. Reinstalling uses the existing state. For an
upgrade, follow the [rollback procedure](operations.md#operate-stop-and-roll-back)
with a compatible package and archive snapshot.

## Check the host

```sh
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

## Supply an ongoing source

After the fixture succeeds, give each new camera its own directory. Follow
the [producer setup](inputs.md) to choose the input format and clock, then
[check readiness](operations.md#interpret-health) on the active connection.

[All guides](README.md) · [Direct streaming](direct.md) · [Recorder operations](operations.md)
