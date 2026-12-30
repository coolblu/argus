# Recorder operations

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

Check each [camera worker](service.md) separately. A running process alone
cannot tell you whether recent video was verified. The systemd examples
use the [Debian package](debian.md). For a source build, use your own
recorder binary, runtime directory and supervisor.

[Health](#interpret-health) · [Shutdown](#operate-stop-and-roll-back) ·
[Archive migration](#upgrade-a-millisecond-archive) · [Storage moves](#move-to-a-different-disk)

## Interpret health

Run `argus-recorder health` with the camera's runtime directory. For a
packaged instance named `front`, also check the unit.

```sh
sudo systemctl status argus-recorder@front.service
sudo -u argus argus-recorder health /run/argus/front
```

Exit status `0` from `health` means a fresh verified commit on the current
connection. Exit `3` means waiting, idle, verifying, rejected, pressure
or stale. Other errors include an unreachable status socket.

Read the single line as space-separated `key=value` fields. Use names
and tolerate new fields. Counters are per process. Only a verified
observation from the current connection supplies the following detail.

- `media_end_90k`, `media_end_ms`, `sequence` — Exact exclusive end in ticks,
  its millisecond floor and the relation to the prior maximum end. Values
  include `first`, `contiguous`, `gap`, `overlap` and `nonadvancing`. The
  maximum survives restart. A late clip can fill an earlier gap.
- `freshness`, `capture_age_ms` — Signed UTC age of that end. The difference
  is rounded down after subtraction. `future` is negative, `late` exceeds
  `idle_ms` and `recent` is in between. `unmapped` and `none` indicate no
  usable clock comparison. A bad source or host clock can skew the result.
- `picture`, `unchanged_ms` — `changing`, `unchanged`, `single` or `unknown`.
  Duration accumulates across adjacent multi-picture fragments with matching
  still imagery.
- `offer` — Latest attempt to share selected pictures with a [local
  worker](analysis.md). `idle` means no subscriber, `disabled` means no
  listener, `queued` means handed to the socket, `full` means three credits
  are in use and `failed` means selection or transfer failed.
- `offered`, `offer_missed` — Cumulative queued batches and missed offers due
  to a full queue or failed handoff. Neither proves model completion. The
  receipt database tracks that separately.
- `repeat` — `yes` if a matching visual fingerprint appeared among the last 32
  accepted fragments in this process, `no` otherwise, `unknown` if
  unavailable. Fingerprints cover visible I420 pixels. Real stillness,
  repeated content and collisions are possible.
- `sync_us`, `queue_us`, `read_us`, `decode_us`, `index_us` — Latest
  fragment's media sync, verifier queue, checked read and staging, worker
  decode and reply, and durable index update. These exclude capture, mux
  lookahead and transport delay.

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

`verified` and `rejected` count this worker's decisions since boot of
the process. Age begins after the fragment's media bytes have been
synced. It excludes capture and media write delay. Alert on failed units,
stale coverage, pressure, rising rejection counts and gaps. An active
service alone cannot establish coverage. Check sleeping sources against
their expected availability.

A rejection with `event=decode_unresolved` means two decoders returned
the same ambiguous error. A failed allocation can look like damaged
media. The interval stays unknown, and the affected file retains its
`.pending` link even if the following group is torn. Check the instance's
memory and logs. After fixing resource issues, use the next restart or
stop that instance and run `recover` on its directory. Check gaps again
with `verify`. Later groups can succeed even with one group outstanding,
so a successful recovery exit alone does not certify every interval.
A genuinely damaged group can remain pending across restarts.

### Resource limits

Each packaged systemd instance gets its own process, write path and cgroup.
Instances share a Unix identity and disk. They are one trust domain.
FFmpeg and the decoder stay inside that instance. The unit prioritizes
CPU and I/O, uses a 512 MiB memory high threshold and a 768 MiB cap.
An OOM or crash can lose uncommitted video. A malformed configuration
exits 78 and suppresses automatic restart. Inspect errors before restarting.

Scheduling weights cannot guarantee a decoder will run in time. A
verifier waits up to 15 seconds for a reply and can retry the same
checked bytes once in a fresh process. Two stalled decoders can take
down that camera's service. Check the instance journal for decoder
retries and restarts, then reconcile the pending media and check the
exact interval around the outage. Keep model jobs and CI outside the
recorder units. Reserve CPU, memory and storage headroom for capture
and recovery across all cameras before increasing analysis load.

`verification queue full` means that camera has paused reads. A live
source may discard video while blocked. If a mux write times out during
this pause, the archive recorder waits up to 30 more seconds for a
writable socket, then retries only the unsent bytes. That write has
its own `idle_ms` allowance. A close overlapping a full queue also
gets 30 seconds beyond `idle_ms`. These are separate waits. Neither
extends the systemd stop deadline. If pressure recurs, reduce competing
load and check storage latency before restarting the recorder.

### Stop or replace a build

Keep independent recording available during maintenance. Drain the
sources and stop every worker using the build. Check exit status, pending
files and playback. Record downtime as unknown. Back up the **whole**
stopped archive and settings before replacing the executable.

- **Source build** — [Signal each supervisor](service.md#stop-the-worker)
  and wait for it to exit. Keep the previous executable and matching
  libraries available for rollback.
- **Packaged service** — Use `systemctl stop` for each instance. The unit
  signals the supervisor first and allows 90 seconds to stop. The package
  manager blocks replacement of active template services. To reinstall an
  approved prior package, verify its digest and schema compatibility before
  running `sudo apt install --allow-downgrades "$previous_deb"`.

For rollback, restore matching configuration and the [correct archive
snapshot](#upgrade-a-millisecond-archive). Start one instance, verify old
footage, gaps and new commits, then resume the rest. Enable automatic
startup only for tested instances. Disable it before removal. Keep
recordings and service identity until intentional decommissioning.

## Upgrade a millisecond archive

Fresh cameras need no conversion. Follow the [shutdown procedure](#stop-or-replace-a-build)
before replacing a build, then convert and validate each stopped camera
separately.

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

[All guides](README.md) · [Source formats and clocks](inputs.md) · [Archive queries](archive.md)
