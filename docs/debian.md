# Debian recorder operations

Use this runbook in a disposable **Debian 13 amd64** VM with synthetic
video first. It describes an operator-managed installation. Installing the
package does not change SSH, firewall, GPU, UPS or boot policy, mount disks,
enable units, enroll cameras or register a build runner.

The [VM evidence](../benchmarks/phase46.md) covers an isolated systemd
guest. The physical host, disk firmware, network, UPS and GPU each need
separate qualification. Keep existing alarms and recording systems running
independently.

## First local run

Start with the recorder alone. The [smoke test](../scripts/smoke) runs as
an ordinary user on a local Linux filesystem. It needs Python 3, FFmpeg
with libx264, a new output directory and more than 512 MiB free after
building. It uses private Unix sockets and leaves service and disk
configuration unchanged. No GPU driver, network, model or camera is required.

From a reviewed checkout on a Debian 13 amd64 build VM, provision
`build-essential git ca-certificates ffmpeg libclang-dev pkg-config
libavformat-dev libavcodec-dev libavutil-dev python3` and
[rustup](https://rustup.rs/). The checkout pins the Rust toolchain.
Fetch once on the build VM, then disconnect it and run the remaining
commands offline. A complete release also needs the [CI checks](ci.md).

```sh
cargo fetch --locked
cargo build --offline --locked --release -p argus-recorder --features archive
./scripts/smoke ./target/release/argus-recorder ./recordings/smoke
```

Expect live `ready=1` on both connections, four verified two-second
fragments, exactly `unknown 4000..5000 ms` and a final `PASS 80 pictures`
line. The reconnect message and gap are deliberate. The check starts
the actual `serve` process, reconnects a synthetic H.264 feed, drains it and
scrubs the archive. FFmpeg separately decodes the inputs, stored video
and two fast-start previews. All 80 picture hashes and timestamps must
match, allowing each preview to start at zero. Reuse of an existing
output path fails. Inspect errors before retrying in a fresh directory.

```sh
./target/release/argus-recorder history ./recordings/smoke/fixture 0 9000
./target/release/argus-recorder verify ./recordings/smoke/fixture 0 9000
# Optional, on a machine with a display
ffplay -autoexit ./recordings/smoke/0-4000.mp4
ffplay -autoexit ./recordings/smoke/5000-9000.mp4
```

For [iPhone playback](phone.md), export the verified archive from the
checkout. Keep the archive, its database and the recorder sockets private.

```sh
./scripts/viewer ./target/release/argus-recorder ./recordings/smoke/fixture 0 9000 ./recordings/view --name 'Test camera'
```

This tests a short CPU-only recording. Camera support, inference performance
and physical power-loss durability still need separate validation. Keep
the test directories separate from camera archives. Leave services
disabled for this test.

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

| Setting | Meaning |
| --- | --- |
| `volume_id` | Required, 1–48 lowercase ASCII letters, digits, underscores or hyphens. Start with a letter or digit. Camera IDs follow the same rule. |
| `reserve_mib` | Required positive free-space floor in MiB, measured using blocks available to the service user. The example preserves 192 GiB. |
| `max_used_mib` | Required positive high-water mark for **the entire filesystem**, including the OS and other applications. The example is about 750 GB decimal. |
| `idle_ms` | Optional, 100–60,000. The default is 10,000. Set above normal GOP spacing and expected source stalls. |
| `archive_fragments` | Optional, 1–3,600, default 60. A file with 60 two-second GOPs holds about two minutes. |
| `source_clock` | Optional, `media` by default. Use `unix_ms` for a trusted [UTC mapping](#source-clocks) in a new camera directory. |
| `recover_since_ms` | Optional, off by default. Fixed UTC go-live time in Unix milliseconds for [automatic recovery](direct.md#recovery). Requires `source_clock=unix_ms` and a trusted local history provider. |
| `source_format` | Optional, `mpegts` by default. A producer with original picture or packet boundaries can use [`h264`, `hevc` or `rtp_h264`](#picture-and-packet-inputs). |

Capture requires both space checks and 1,024 available inodes. The guard
also checks the byte count of each encoded fragment before writing it.
It remembers a refused size before reconnecting. The limit is advisory.
Simultaneous writes, filesystem allocation and SQLite transactions consume
additional space. Leave a substantial reserve. A full budget pauses capture
and can cost video. No footage is automatically deleted. At 12 Mbit/s
aggregate, video alone uses about 129.6 GB/day. Estimate days from the
remaining budget and observed **on-disk** growth, including the index.

### Run the installed unit once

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
upgrade, follow the [rollback procedure](#operate-stop-and-roll-back)
with a compatible package and archive snapshot.

### Supply an ongoing source

Choose a new camera ID and private recording directory for a qualified
source. For an instance named `front`, a trusted producer must listen on
`/run/argus/front/source.sock`, accept reconnects and send the configured
format. It owns cleanup of
that path. The recorder owns `health.sock` and the optional local
[`analysis.sock`](analysis.md). The private runtime directory
survives a service restart, then disappears on reboot. Coordinate lifetimes
and remove a stale producer socket only when no producer owns it.
The [media contract](../README.md#experimental-linux-archive) requires a
stable time origin, supported cadence and decodable independent GOPs.
Check the rate signaled by the encoded video as well as the container
timestamps. The [archive verifier](../benchmarks/packet-reader.md)
requires the decoder to report a matching rate. In particular a playable
HEVC export with no encoded timing can leave an unknown interval.
For the default 188-byte MPEG-TS packets, use a single picture per PES
on a stable video PID. Include the
length where possible. Keep the six-byte prefix in the first packet and
the span within 357 transport packets, including tables and padding.
Then an interrupted picture can be held back without losing its predecessor.
Check packet continuity before remuxing. Changing the encoded frame rate
to cover upstream losses can make missing footage appear continuous.
Only the first video track is copied. Camera enrollment is separate.

For FFmpeg producers, [`-omit_video_pes_length 0`](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/doc/muxers.texi#L3101-L3106)
asks for explicit lengths. [The muxer still writes zero](https://github.com/FFmpeg/FFmpeg/blob/n7.1.5/libavformat/mpegtsenc.c#L1667-L1679)
when the picture and headers exceed the 16-bit field. Check complete
pictures before forwarding them, especially large keyframes. Verify a
test interruption at the producer and at the local socket separately.
A new length attached to previously damaged bytes cannot reveal the loss.

If the journal reports a transport error, check the affected interval
with `argus-recorder verify DIR --ticks90k START END`. Use [the camera's
own clock](#source-clocks) for both endpoints.
The service can start a separate file at a later clean keyframe on the
same clock. It can report the earlier damage again when the connection
closes. With no reliable earlier timestamp, reconnect using a trusted
origin. A healthy service tells you that it can receive new footage.
It cannot establish continuity of the preceding recording.

```sh
sudo systemctl status argus-recorder@front.service
sudo journalctl -u argus-recorder@front.service -n 40
sudo -u argus argus-recorder verify /srv/argus/recordings/front 0 8000
sudo /usr/sbin/argus-host-check --disk /dev/nvme0n1 --gpu
```

Use the actual media or UTC interval in place of `0 8000`.
Replace the example disk with the actual **whole disk**. Repeat `--disk`
for each device. Omit `--gpu` for CPU-only commissioning. This read-only
check reports labels, never raw account names, peers or SMART output.
It checks default sshd policy, Tailscale node state, synchronized time,
SMART, NUT and storage. GPU mode compares five synthetic H.264 and
five HEVC pictures decoded through CUDA hardware download against software
pixels. Missing utilities or unavailable hardware require review.
It cannot establish firewall reachability, conditional SSH policy, backup
quality, actual UPS runtime, camera readiness or inference throughput.

## Picture and packet inputs

`serve` accepts one video track per connection. Select the format in
that camera's configuration. The [instance override](#source-clocks)
lets cameras share storage settings while using different inputs.
The recorder has no access to the camera network. A trusted local producer
must establish the source identity, obtain authorized video and supply
timing before it writes to `source.sock`. Keep preview frames, synthesized
slates, audio, other cameras and credentials off this socket.

For all three new formats, send the optional clock header described below
first. Then send a little-endian 32-bit picture duration in 90 kHz ticks
once per connection. Supported steps are 9000, 6006, 6000, 3600, 3003 and
3000. Require a fixed cadence, no B pictures, a single active set of
decoder parameters and regular independent pictures. Argus refreshes
the MP4 initialization on an observed parameter change and resumes at
independent video. Multiple simultaneous parameter sets are unsupported.
Never round a jittery source, number
received frames consecutively to hide losses or assign receipt time as
capture time. Reconnect on a source restart or profile change.

### Complete pictures

Use `h264` or `hevc` when the source already identifies complete compressed
pictures. For each picture send a nonnegative, unwrapped local PTS in
90 kHz ticks (64 bits, up to signed 64-bit range), then the original
byte length (32 bits), then exactly one Annex B access unit. Both integers
are little-endian. The picture limit including headers is 4 MiB.
Supply in-band SPS and PPS at the first usable IDR, plus VPS for HEVC.
HEVC clean random access pictures also work in the no-reordering profile.

In Python, the on-wire representation after the optional clock header is

```python
sock.sendall(struct.pack("<I", step))
for pts, declared_size, picture in source:
    if len(picture) != declared_size:
        raise ValueError("incomplete source picture")
    sock.sendall(struct.pack("<QI", pts, declared_size))
    sock.sendall(picture)
```

Obtain the length from the original trusted boundary. If a producer has
already emitted a length and cannot finish that picture, close the
connection immediately. If it discovers damage before sending, omit the
whole picture and preserve the next picture's original PTS. Measuring
bytes after a relay has silently truncated a picture cannot detect the cut.

### Ordered H.264 RTP

Use `rtp_h264` for one negotiated 90 kHz video track **before**
depacketization. The receiver owns authentication, decryption, jitter
buffering, retransmission repair and removal of non-media tracks. Keep the
original media sequence numbers and marker bits. Send the session fields
once, immediately after the step, with no alignment padding. Then use
[RFC 4571](https://www.rfc-editor.org/rfc/rfc4571#section-2) lengths.

```python
sock.sendall(struct.pack("<IIIBHQ", step, ssrc, base_rtp_timestamp,
                         payload_type, expected_first_sequence, local_pts_at_base))
for packet in ordered_video:
    sock.sendall(struct.pack("!H", len(packet)) + packet)
```

The base is a 32-bit RTP timestamp mapped to a nonnegative 64-bit local
PTS in ticks. Supply the expected first 16-bit media sequence number
from the trusted receiver. Anchoring blindly to the first surviving
packet can conceal startup loss. Use dynamic payload types 96–127 and
[RFC 6184](https://www.rfc-editor.org/rfc/rfc6184#section-5) single NAL,
STAP-A or FU-A packets in decoding order. Exclude RTSP interleaving
headers, RTCP, SRTP, RTX and FEC. A change of track requires a new
connection. This input expects in-band configuration. If parameter
sets exist only in session metadata, the producer must validate and
assemble complete pictures with the matching headers. Use `h264` for
that case.

The recorder logs `rtp_loss`, `source_gap`, `source_wait` and
`source_resume` as applicable. It closes the usable prefix before a gap
and waits for independent video. Missing packets can make an entire
prediction chain unusable. A partial final picture or RTP record ends the
session with an error after draining the prefix. Query the archive for
actual coverage. Neither an empty queue nor a healthy connection proves
that video existed before the receiver. See the [loss tests](../benchmarks/phase49.md).

## Source clocks

Use one clock per camera directory. With `media` the producer starts with
the configured media format on every connection. It must maintain one time
origin across reconnects. The recorder has no UTC mapping for this input.

With `unix_ms` the producer starts **each** connection with exactly 16
bytes. Send ASCII `ARGUS01` and a newline, followed by eight bytes
representing a positive little-endian unsigned Unix millisecond value.
Then send the configured format. For MPEG-TS a synthetic producer can write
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

Supply one presentation timestamp per picture. The supported streams
have no reordering. A supplied decode timestamp must agree. The worker
counts 33-bit wraps within a connection, including before the first keyframe.
It rejects a repeated timestamp or a forward step of 2,147,483,647 ticks
or more (about 6 h 38 min). The MP4 writer could otherwise rewrite a long
jump as one tick. A reset near a wrap can look like forward progress.
Reconnect with a fresh, trusted origin on a reset or extended pause.
Raw media time cannot recover the number of wraps before a connection.

When a producer knows the first picture's Unix timestamp in 90 kHz
ticks, split it with integer division by 90. Send the quotient as the
header's milliseconds and the remainder as the first local PTS. Add
the original clock deltas to that PTS. For example, 14 pictures at
15 fps span 84,000 ticks. If the first starts at local tick 1, the
next contiguous connection begins 933 ms later in the header and at
local tick 31. Rounding each session to milliseconds can invent gaps
and overlaps. Recompute from the source clock on every connection.
See the [reconnect experiment](../benchmarks/phase48.md#mapping-a-reconnecting-source).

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

Media-clock archives use index version 3. Unix-clock archives use
version 4. The service exits 78 for an incompatible clock or unsupported
index version. The input header still uses milliseconds. The stored
timestamps include the applied origin exactly once. The [archive
commands](../README.md#experimental-linux-archive) take milliseconds by
default. Use `--ticks90k` for exact unrounded timestamps and intervals.

## Upgrade a millisecond archive

Fresh cameras need no conversion. Drain **all** recorder instances before
replacing the Debian package. The package refuses replacement while any
instance is active. Then convert and validate each stopped camera separately.
Keep independent recording available throughout maintenance.

1. Stop the source, service, readers and analysis workers. Prevent
   automatic restarts. Record the clock domain, the old revision, original
   indexed ranges, original gaps and file inventory. Keep the compatible
   binary. Close all query sessions before changing schema.
2. Preserve the **whole** stopped camera on a separate trusted volume,
   including hard links, hidden pending files and the matching SQLite
   state. Follow the [copy checks](#move-to-a-different-disk). Work on
   a disposable copy first. Reserve room for both indexes, the WAL
   and temporary sorting space proportional to the fragment count.
3. Use the new executable as the archive owner. For example, with the
   stopped camera copy at `/srv/argus/recordings/front` run

   ```sh
   camera=/srv/argus/recordings/front
   sudo -u argus argus-recorder migrate "$camera"
   sudo -u argus argus-recorder recover "$camera"
   ```

   Check each exit status before continuing. `migrate` takes the camera
   lock and replaces the millisecond index under one immediate transaction.
   Versions 0 and 1 become version 3. Version 2 becomes version 4.
   The conversion checks integer bounds before multiplying by 90,
   preserves media identity and byte ranges, and rebuilds merged history.
   It leaves media and pending links untouched. It refuses current or
   unrecognized layouts, unsafe extensions and clock changes.
4. Compare original media hashes, indexed intervals, unknown intervals
   and recovered pending data. Run `verify DIR --ticks90k START END`
   across the full retained clock range and check representative
   playback before enabling the service. Old checksums and timestamps
   still require a fresh scrub. The conversion cannot recover a previously
   rejected tail in a sealed file. Preserve originals for separate
   investigation. Never supply a new clock by changing `user_version`.
5. Start one instance and verify new commits and health before repeating
   elsewhere. Older readers and writers cannot use the new schema.
   For rollback, stop all users and preserve any post-upgrade evidence
   separately. Restore the matching old volume snapshot, binary and
   settings together. Do not overwrite newer media with the old snapshot.

## Interpret health

Read the single line as space-separated `key=value` fields. Use names
and tolerate new fields. Counters are per process. Only a verified
observation from the current connection supplies the following detail.

| Field | Interpretation |
| --- | --- |
| `media_end_90k`, `media_end_ms`, `sequence` | Exact exclusive end in ticks, its millisecond floor and the relation to the prior maximum end. Values include `first`, `contiguous`, `gap`, `overlap` and `nonadvancing`. The maximum survives restart. A late clip can fill an earlier gap. |
| `freshness`, `capture_age_ms` | Signed UTC age of that end. The difference is rounded down after subtraction. `future` is negative, `late` exceeds `idle_ms` and `recent` is in between. `unmapped` and `none` indicate no usable clock comparison. A bad source or host clock can skew the result. |
| `picture`, `unchanged_ms` | `changing`, `unchanged`, `single` or `unknown`. Duration accumulates across adjacent multi-picture fragments with matching still imagery. |
| `offer` | Latest attempt to share selected pictures with a [local worker](analysis.md). `idle` means no subscriber, `disabled` means no listener, `queued` means handed to the socket, `full` means three credits are in use and `failed` means selection or transfer failed. |
| `offered`, `offer_missed` | Cumulative queued batches and missed offers due to a full queue or failed handoff. Neither proves model completion. The receipt database tracks that separately. |
| `repeat` | `yes` if a matching visual fingerprint appeared among the last 32 accepted fragments in this process, `no` otherwise, `unknown` if unavailable. Fingerprints cover visible I420 pixels. Real stillness, repeated content and collisions are possible. |
| `sync_us`, `queue_us`, `read_us`, `decode_us`, `index_us` | Latest fragment's media sync, verifier queue, checked read and staging, worker decode and reply, and durable index update. These exclude capture, mux lookahead and transport delay. |

On a clean archive shutdown, the `verification peak` log reports the
slowest successful live commit. Its `total_us` starts **after** media sync
and ends when SQLite commits. The same fragment's `queue_us`, `read_us`,
`decode_us` and `index_us` account for that time within 3 µs of rounding.
`sync_us` is separate. `wait_ms` is the largest queue wait across all
attempts, which can belong to a different fragment. With no successful
commit, the total and stage fields stay zero. Use the health counters
to distinguish that case from a fast recorder.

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
- A rejection with `event=decode_unresolved` means two decoders returned
  the same ambiguous error. A failed allocation can look like damaged
  media. The interval stays unknown, and the affected file retains its
  `.pending` link even if the following group is torn. Check the instance's
  memory and logs. After fixing resource issues, use the next restart or
  stop that instance and run `recover` on its directory. Check gaps again
  with `verify`. Later groups can succeed even with one group outstanding,
  so a successful recovery exit alone does not certify every interval.
  A genuinely damaged group can remain pending across restarts.
- Each template instance gets its own process, write path and cgroup.
  Instances share a Unix identity and disk. They are one trust domain.
  FFmpeg and the decoder stay inside that instance. The unit prioritizes
  CPU and I/O, uses a 512 MiB memory high threshold and a 768 MiB cap.
  An OOM or crash can lose uncommitted video. A malformed configuration
  exits 78 and suppresses automatic restart. Inspect errors before restarting.
- Scheduling weights cannot guarantee a decoder will run in time. A
  verifier waits up to 15 seconds for a reply and can retry the same
  checked bytes once in a fresh process. Two stalled decoders can take
  down that camera's service. Check the instance journal for decoder
  retries and restarts, then reconcile the pending media and check the
  exact interval around the outage. Keep model jobs and CI outside the
  recorder units. Reserve CPU, memory and storage headroom for capture
  and recovery across all cameras before increasing analysis load.
- `verification queue full` means that camera has paused reads. A live
  source may discard video while blocked. If a mux write times out during
  this pause, the archive recorder waits up to 30 more seconds for a
  writable socket, then retries only the unsent bytes. That write has
  its own `idle_ms` allowance. A close overlapping a full queue also
  gets 30 seconds beyond `idle_ms`. These are separate waits. Neither
  extends the systemd stop deadline. If pressure recurs, reduce competing
  load and check storage latency before restarting the recorder.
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
  compatibility. Restore matching configuration and the [correct archive
  snapshot](#upgrade-a-millisecond-archive). Start one instance,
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
