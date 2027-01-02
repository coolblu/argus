# Native Argus Home on Debian

The optional Debian 13 amd64 package is `argus-home`. It contains only
`/usr/lib/argus-home/argus-home` and the matching native
`/usr/lib/argus-home/argus-recorder`. Its dependencies are `util-linux`,
`libc6` and `libgcc-s1`. The optional `+openssl` variant also needs
`libssl3t64` for Ring video. Neither package includes hooks, systemd
units, user creation, network changes, camera registrations or FFmpeg
dependencies.

## First local run

Start with [native tests](getting-started.md) on a trusted build host.
Keep the previous archive recorder and its data separate. Its
[operator guide](operations.md) applies only to existing installations.
Home does not convert the original archives or replace those services.
The [earlier VM tests](../benchmarks/recording.md#load-and-failures) cover
that recorder. Test Home with synthetic video before connecting hardware.

## Prepare the host

Confirm Debian 13 amd64, enough storage and a trusted account with a
private data directory. Review [private installation](home.md#private-installation)
and the [build procedure](ci.md#build-and-verify-the-debian-package)
before changing a host. Check the currently running executable paths.
A package install does not update a separately managed home directory.

## Install a reviewed build

Before any installation, use the matching source and a disposable
directory to inspect a trusted build as an ordinary user. Set `package`
to the absolute path of the reviewed file. Compare its digest against
the independent build record before running either executable.
For a reviewed `+openssl` build, set `export ARGUS_RING_OPENSSL=1`
before the checks. Leave it unset for the standard package.

```sh
sha256sum "$package"
dpkg-deb --field "$package" Package Version Architecture Depends X-Argus-Revision
python3 -I -B scripts/check-native --deb "$package"
trial=$(mktemp -d)
dpkg-deb --extract "$package" "$trial"
pair="$trial/usr/lib/argus-home"
python3 -I -B scripts/check-native --pair "$pair"
python3 -I -B crates/argus-home/tests/acceptance.py "$pair/argus-home"
```

Review the package manager's planned changes before authorizing an
installation. Use the verified pair from one release. Point an approved
Home service at the actual executable and private data directory, or
use the separately managed [user-directory layout](home.md#private-installation).
Keep the previous pair and its configuration together for rollback.
Do not start two writers against a library.

## Protect management access

Preserve independent management access. Use a private HTTPS Serve route
to the Unix socket. Avoid changes to network policy when the app's own
identity check is the cause of an HTTP denial. Review the audience in
[the installation guide](home.md#private-installation).

## Monitor power and hardware

Keep existing power and monitoring arrangements in place. Review Linux
pressure, disk usage, memory and process data in [diagnostics](observability.md).

### CPU and GPU support

Native validation uses CPU decoding. The package requires no GPU, device
passthrough, hardware encoder or driver changes. See the
[decoder comparison](../benchmarks/recording.md#rust-h264-decoder) and
[damaged video tests](../benchmarks/recording.md#damaged-video) for
limitations of the tested configurations.

## Prepare a recording volume

Keep the catalog on a local filesystem with SQLite locking. Follow
[recording storage](storage.md) to enable the optional drive helper or
register an existing folder. Choose a destination in the app and verify
an actual save. The helper and its optional new disk formatting capability
are separate from the package. Keep backups
of the library, media and configuration. Package installation does not
prepare a disk or change mounts.

## Run the installed unit once

Confirm no recording or viewing job is active before an approved service
restart. Verify the exact unit, executable path and service user. Check
the HTTPS address from an authorized client and confirm normal service
state. Avoid live tests that change devices or monitoring arrangements.

## Check the host

Use [agent reports](observability.md#triage-from-an-agent) for Argus Home.
The archived host commissioning scripts and worker units do not ship
in this package. Keep independent alarms and monitoring in place.

## Supply an ongoing source

Use [camera setup](home.md#start-with-one-camera) and verify a short
recording before relying on longer capture. A successful preview alone
does not establish continuous coverage. Review the original source's
power and subscription limits.

[All guides](README.md)
