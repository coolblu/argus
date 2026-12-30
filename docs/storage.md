# Recording storage

Open **Storage** to see where Argus will save the next recording and
how much room it can use. For a new drive, follow [in-app setup](#connect-a-drive-in-the-app).
**Choose location** or **Change location**
lists the folders offered by the recorder. Pick one and tap **Save**.
This choice applies to everyone. Finish any recording or import first.
If someone changes a setting while you are choosing, reopen the picker.

Drive setup, the recording destination and both limits are shared.
Storage shows the current task while another phone is checking, formatting
or connecting a drive. Argus accepts one change at a time. Closing the app
after confirming a format does not cancel it. Keep the disk connected,
reopen **Storage** and wait for the current task to finish. If the outcome
is unclear, check the drive again before taking any further action.
Pins stay in this browser. Each tab keeps its own searches and Admin view.

Each clip and its JPEG stay in their original folder. You can still
play earlier clips while saving is paused or another location is selected.
If an earlier clip is unavailable, reconnect its original storage and
tap **Check again**. Argus never moves old footage or switches destinations
automatically. A lost drive can interrupt a recording. After recovery,
check the timeline for gaps and restart any interrupted recording.

## Choose a setup

| Goal | Setup |
| --- | --- |
| Use one disk for everything | Keep the initial **Recorder folder**. New installations without a storage policy use `data/media`. |
| Watch live until a recording drive is ready | Set up `--hold` before the first start. Nobody can enable saving from the app until a folder is registered. |
| Connect a prepared drive without shell access | Enable the optional Linux helper at install time and review the drive in **Storage**. |
| Set up a new, unused disk in the app | Separately opt in to [new disk formatting](#format-a-new-disk). Only the recorder owner can confirm it. |
| Keep videos off the system disk | Register only folders on verified separate hardware. The catalog, settings and diagnostics can stay on the system disk. |
| Choose among several folders or volumes | Register each folder once. Select one at a time for new recordings and imports. |
| Use an existing storage pool | Present it as one mounted Linux filesystem with durable writes and the required permissions. The host manages the disks and redundancy. |

In **Change limits**, set the library limit in GiB or TiB and how many
GiB to keep free. Both values must represent whole GiB, at least one.
The defaults are 50 GiB and 8 GiB. The library limit covers all videos,
JPEGs and pending deletions across locations, even disconnected ones.
Free space and the reserve apply to the selected filesystem. The smaller
remaining allowance determines **Available to record**. Lowering a limit
never erases footage. Other applications can still consume space.

### Recommended limits

Select **Use recommended limits** when connecting a drive or choosing a
location. Argus measures the writable filesystem when you confirm. It
saves the location and both limits together, once for the household.
Leave the box unchecked to keep your current limits. Opening a screen,
restarting or reconnecting automatically never replaces saved limits.

In **Change limits**, **Use recommended limits** fills in both fields for
the current destination. Edit either value or cancel. Only **Save** updates
the household. Recommendations change as space changes.

Argus keeps 5% of the selected filesystem's capacity free, rounded up to
whole GiB. It adds the remaining free space available to the recorder to
the size of the existing library, then rounds the total down to whole GiB.
For example, on a 200 GiB volume with 80 GiB available and a 30 GiB
library, Argus suggests a 100 GiB library limit and a 10 GiB reserve.
That leaves room for 70 GiB of new recordings. A second allowed folder
adds no capacity to this calculation, even if it is on a different disk.

An offline or read-only location has no estimate. Argus also needs a
limit that leaves at least 1 GiB for new recordings after rounding.
If it cannot apply the recommendation, the destination and both limits
stay unchanged. A drive connection may already have created its private
folder and marker. Free up space or clear the checkbox to retry with
your existing limits.

## Connect a drive in the app

On a recorder with drive setup enabled, open **Storage** and connect a
trusted, preformatted disk to the recorder. The app checks while this
page is visible. **Check again** refreshes the list. If the disk needs
power, a controller or hardware preparation, Linux must recognize it
first. Only connect or disconnect hardware in a way the hardware supports.

1. Match the model, usable partition size, type and filesystem. If two
   devices look identical, make sure only the intended new disk is present.
2. Tap **Review drive**. Give the location a name and review the recording
   limit and space to keep free. To size both for this drive, check
   **Use recommended limits**. Canceling here makes no storage changes.
3. Tap **Use for recordings**. This authorizes a private read-write mount,
   including normal filesystem journal recovery, and creation of a private
   `Argus Recordings` directory on the volume. Connecting a drive leaves
   its filesystem, partitions, other files and existing directories in place.
   The choice of recording destination applies to the household.
4. Verify **Ready**, **Available to record** and **Change limits**. Confirm
   a short recording and its preview on the intended disk before relying on
   it. A connected disk with less free space than the reserve cannot record.

Pausing saving or choosing a different destination keeps existing drives
connected for playback. Neither action ejects a drive.

Use a dedicated, unmounted ext4 or XFS filesystem with a stable, unique
UUID and a root-owned volume root that other accounts cannot change.
A whole filesystem or a Linux data partition is supported. A disk used
by the system, a mounted sibling, a swap partition, an active storage
stack or a virtual block device makes the disk ineligible. For encrypted
storage, pools, network shares and already mounted filesystems, use the
existing directory workflow below. Keep other files and backups intact.

After a restart you can open Argus while it checks the saved drives.
Argus checks the selected drive first. Saving stays blocked until its
identity and marker match. Other drives are checked in the background.
If a disk was missing, reconnect the original,
open **Change location** and select **Reconnect**. No other drive takes
its place. If the private folder exists and its identity cannot be
verified, leave it intact and check the original catalog and disk. Never
remove a marker or copy it to make another disk pass.

## Format a new disk

Use this only for a trusted, new, unused drive. If the disk could hold
anything you care about, stop and have it inspected separately. Formatting
is irreversible. A quick check can miss data between samples.

1. On **Storage**, select **Check new drive** for the intended disk.
   Normal discovery only reads Linux metadata. The separate read-only
   check looks for partition tables, filesystem signatures and other data.
   Argus checks the first and last MiB and 32 evenly spaced 4 KiB samples.
   These bounded reads cover 2.125 MiB in addition to signature probes.
2. Match the model, capacity and, when shown, the last four serial
   characters to the physical disk. Verify it is new and empty. Check the box and confirm **Format as ext4** or **Format
   as XFS**, depending on the operator's setting. Canceling before
   confirmation leaves the disk untouched.
3. Keep the disk connected while the format runs. If confirmation is
   lost, check the result before doing anything else. Do not retry a
   format just because the page disconnected.
4. After a successful format, return to **Storage**. Once the refreshed
   filesystem appears, **Review drive** and choose **Use for recordings**
   to change the recording destination. Formatting alone keeps the
   previous selection.

Only a whole physical disk of at least 1 GiB with a unique hardware
identifier, no partitions, no detected signatures and no detected data
in the sample can qualify. Ambiguous devices, mounted drives, read errors,
device changes or existing data block the operation. A review expires
after three minutes and can be used once. Another successful review
replaces it. The helper repeats the checks immediately before formatting.
It creates a filesystem directly on the whole device. It never creates a
partition table, forces a format or automatically retries one.

## Enable the optional helper once

This is an installation choice for the Linux operator. Ordinary drive
setup afterwards uses the app. The standard package and service continue
to work without this helper. Use a host with systemd, Linux mount
namespaces, udev metadata, Python 3, `lsblk` with `--properties-by udev`,
`blkid`, `mount` and the kernel support required by the chosen filesystem.

- Review the [helper](../deploy/home/argus-drives), its
  [socket](../deploy/home/argus-drives.socket) and its
  [per-connection service](../deploy/home/argus-drives@.service). Set
  `SocketUser=` in the installation copy to the actual non-root recorder
  account. Keep the socket private. The web app continues to run without
  device access or elevated privileges.
- The administrator installs the reviewed helper as root-owned
  `/usr/local/libexec/argus-drives` and both units as root-owned files in
  `/etc/systemd/system/`. Only root may write these files or their parent
  directories. Verify unit syntax, reload the service manager and enable
  and start only `argus-drives.socket`. The service starts on demand.
- Keep `PrivateMounts=yes` and `MountFlags=slave` together. The helper
  rejects a shared staging mount, even inside its own namespace. If a
  drive appears but fails to connect, verify the running helper has a
  writable, non-shared tmpfs at `/run/argus-volume`. Correct the service
  before retrying the same drive. No reformat is needed.
- Back up the catalog and policy together. Stop Argus after recordings
  and imports finish. Run the [storage tool](../scripts/argus-storage)
  as the recorder account, setting `data` to its private data directory.
  For a new held recorder, include `--hold` with both commands below.
  An existing managed recorder keeps its list and current selection.
  Preview first, review the result and apply once.

  ```sh
  python3 -I -B scripts/argus-storage --data "$data" --drive-setup
  python3 -I -B scripts/argus-storage --data "$data" --drive-setup --apply
  ```

  By default `--drive-setup` means `--drive-setup owner`. To also let
  verified members connect prepared drives, use `--drive-setup household`
  in both commands. With access enabled for all private Serve users,
  household access includes verified shared guests. Both policies keep
  the choice of registered locations and limits available to all authorized
  people. The Admin display switch only changes the interface.

  Start Argus to load the policy. Adding a drive from the app needs no
  restart. For later manual folder registrations, stop Argus first so
  the tool can check the catalog for duplicate names and the location
  limit. Keep any unfinished journal intact for recovery.
- The helper has permission to mount filesystems in a private namespace.
  Its only interface is a local Unix socket restricted to the configured
  recorder account. It checks the peer and accepts a drive identity from
  inventory, never a command or filesystem path. A scan reads metadata.
  Connection rechecks the physical disk and filesystem, then passes an open
  directory descriptor to the recorder. Mounts are private to this workflow.
  Nothing is added to `/etc/fstab`. Trust the attached media and the local
  recorder account. Do not enable the helper on a host with untrusted media.
- Keep the library catalog with the registered drive identities and
  the private folder markers. A registration interrupted during mounting
  can leave an unselected identity in the catalog. Retry with the same
  drive and catalog. Preserve incomplete folders for review before retrying.
  Disabling the helper and withdrawing drive setup can make those locations
  unavailable. Pause saves and preserve backups before changing the policy.

### Optional formatting capability

The helper cannot format disks in its standard configuration. To opt in,
the operator reviews the [new disk drop-in](../deploy/home/format-new-drives.conf)
and installs a root-owned copy under
`/etc/systemd/system/argus-drives@.service.d/format-new-drives.conf`.
Set `ARGUS_FORMAT_NEW` in that copy to `ext4` or `xfs`. Keep the extended
timeout and memory budget with this setting. Verify `wipefs`, `blkid`,
the matching filesystem creator and kernel support on the host. Review
the unit and reload the service manager. Without the necessary tools the
helper leaves new disk setup unavailable. The normal app never invokes a
formatter directly. Only the configured recorder owner can request this
operation in the app. Trust the recorder service account and its local
socket as part of this decision. For existing filesystems, leave the
drop-in absent.

## Prepare a location on Linux

A recorder operator decides which directories to offer. Browser users
choose labels, never arbitrary host paths. Use a trusted, existing mount.
This manual workflow only registers an existing directory. Verify the
filesystem and its backing devices before registering it. A second
filesystem can still share the same physical disk. For example, with
`folder` set to the absolute destination, inspect the host with

```sh
findmnt --target "$folder" --output TARGET,SOURCE,FSTYPE
lsblk --tree --output NAME,TYPE,SIZE,FSTYPE,MOUNTPOINTS
```

For persistent mounts, use a [stable identifier](https://manpages.debian.org/trixie/mount/fstab.5.en.html)
where available. On systems that must boot without this drive, review
[optional mount behavior](https://manpages.debian.org/trixie/systemd/systemd.mount.5.en.html).
Verify the mount from the service's environment before relying on it.

1. Choose an empty, dedicated folder owned by the recorder account, mode
   `0700`. Use a real absolute path without symbolic links. Keep it outside
   `data/media`, `data/diagnostics`, `data/connections` and other registered
   folders. Avoid placing a marker under an unmounted path.
2. Give the running service write access to that folder. The sample
   [unit](../deploy/home/argus-home.service) permits writes under its
   private data directory. A separate mount under that tree can work.
   For an external path, review [ReadWritePaths](https://manpages.debian.org/trixie/systemd/systemd.exec.5.en.html)
   and how the unit behaves when that path is absent. Preserve the
   sandbox and the data directory. Managed locations require Linux
   [openat2](https://man7.org/linux/man-pages/man2/openat2.2.html) support.
3. From the source root, run the [setup tool](../scripts/argus-storage)
   as the recorder account. Set `data` to the private directory containing
   `service.json`, `folder` to the chosen directory and `label` to a short
   name everyone can recognize. The tool is optional and uses Python 3.

```sh
python3 -I -B scripts/argus-storage --data "$data" --add "$folder" --label "$label"
```

The first run checks the selection without writing. By default it
requires a filesystem different from the catalog. Use
`--allow-same-filesystem` only for an intentional shared setup.
After reviewing the result, repeat the same command with `--apply`.
To start with no destinations instead, use `--hold` in place of
`--add "$folder" --label "$label"` and repeat with `--apply`. This is
a first-time operation. For an existing list use **Pause saving**.

Restart just Argus after reviewing the change. Until then the running
process uses its previous configuration. The first managed startup pauses
saving. Open **Storage**, select the label and confirm **Ready**. Make
a short test recording, confirm that its MP4 and JPEG landed on the
intended filesystem and play it back. A successful live view alone
does not establish recording coverage.

## Configuration and recovery

The tool writes `data/storage.json` with mode `0600`. It never changes
`service.json`. A declarative installation can supply the same file.
`{"locations":[]}` holds saving. There can be 32 manual and connected
locations in total. Optional top-level `drive_setup` takes `"owner"`
or `"household"`. Omit it to disable the helper. Each entry in
`locations` has a unique `id` (1–64 ASCII letters, digits, hyphens or underscores),
a unique human-readable `label` (1–48 characters), an absolute `path`
and an optional boolean `require_separate_device`. Set this flag to
`true` to reject the catalog filesystem. The tool sets it by default.
The folder's private `.argus-volume` file holds its ID on a single line.
Preserve those IDs and markers with their original footage.

An unavailable, mismatched or read-only location blocks new saves.
Check the mount, ownership and original marker before retrying. Never
copy the marker to a replacement disk to make a warning go away.
If setup was interrupted, preserve the previous policy and inspect
`.storage.json.pending` before retrying. Match its entries against
the prior policy, the intended filesystem and the marker. If the
marker already exists, a fresh registration will reject that folder.
Only after verifying the original policy, new entry, mount and marker
together should the operator complete the pending replacement. When
in doubt keep all files intact and restore from a verified backup.

Invalid policies block startup. Removing the policy or withdrawing
the selected entry clears the selection on the next managed start.
Restoring the list alone leaves saving paused until a fresh choice is
made. A drive that remains listed but is disconnected keeps its selection.

Back up a consistent catalog, policy, markers and media before upgrading.
The new catalog tracks the location of each clip and pending deletion.
Restore a compatible application, catalog and configuration together
when rolling back. Older releases do not enforce the storage policy.
