# Review an Argus archive on iPhone

The viewer is a read-only, installable snapshot of a selected recording
window. It has no account service, live feed or access to a recorder socket.
A green check means the recorder scrubbed the exported footage when the
snapshot was built. It says nothing about the camera's current state.

## Make a test window

On Debian 13 amd64 use Python 3, FFmpeg with libx264, ffprobe and an
archive-enabled recorder. The [Debian test](debian.md#first-local-run)
includes the build and unprivileged package extraction steps. Run the
following from the checkout, skipping the smoke command if you already
created this fixture. Change the first line to the extracted recorder
path when using the package.

```sh
recorder=./target/release/argus-recorder
./scripts/smoke "$recorder" ./recordings/smoke
./scripts/viewer "$recorder" ./recordings/smoke/fixture 0 9000 \
  ./recordings/view --name 'Test camera'
```

The exporter creates a new directory. Keep it private and separate from
the archive. Never serve its parent. The output contains video and
thumbnails, even if you only open the timeline. On a desktop, you can
open `recordings/view/index.html` locally in a browser that permits
sibling file access.

## Open it privately on your phone

Join the iPhone and Debian host to the same Tailscale network. Enable
HTTPS in the tailnet and restrict access to the intended people and
devices. Anyone permitted to reach the chosen service can see every
camera in this export. The viewer adds no second login. Use a free port
and a dedicated service origin. Check for existing mappings before
starting [Tailscale Serve](https://tailscale.com/kb/1242/tailscale-serve).

```sh
tailscale serve status
sudo tailscale serve --bg --https=8443 "$(realpath ./recordings/view)"
```

Open the HTTPS URL printed by Tailscale in Safari. Confirm the hostname
and port. Use **Share → Add to Home Screen** and choose **Open as Web App**
if shown. No App Store submission or Apple developer membership is needed.
Keep Tailscale connected. Use Serve only. Funnel and public port forwarding
would expose video outside the tailnet.

- Tap play. The clock over the video is relative to that clip. The timeline
  uses elapsed time from the beginning of the export, including gaps.
- Playback advances across touching clips, then stops at the striped gap.
  The smoke example contains four seconds of video, one second unknown,
  and four more seconds of video. Use **Next recording** to resume.
- Drag the timeline to seek. Tap a row to select it. The download button
  saves that clip. Use the globe for English or Vietnamese. The information
  button shows exact source ticks, including fractional frame boundaries.
- Check inline play, seeking, saving, rotation and resuming after locking
  the device. The VM checks Chromium. Safari, the phone's supported H.264
  profiles and your tailnet still need local checks. A static file host
  must support byte ranges for reliable seeking. A request for the first
  two bytes of an MP4 should return HTTP 206.

Stop just this mapping when finished. A background mapping persists across
reboots. Do not reset other services.

```sh
sudo tailscale serve --https=8443 off
```

Protect exported clips like the original recordings. Snapshots have no
automatic retention. Remove old copies from the export volume and from
devices that downloaded them. The app registers no service worker, offline
media cache, analytics or third-party scripts. A browser can still retain
its own files and history. Use a new URL when publishing another snapshot
so cached files from different reviews cannot mix.

## Use an existing archive

Pass one trusted camera directory and a half-open source interval in
milliseconds. Use `--ticks90k` with the exact endpoints printed by
`argus-recorder verify CAMERA_DIR --ticks90k START END` when needed.
The source clock might be relative to camera startup. Avoid inferring
a wall-clock date from those numbers. For several cameras use
`--add 'Side gate' /path/to/other-camera` only if both sources share the
same clock and access policy. The camera title becomes a selector.

Choose an interval of **whole** independently decodable fragments.
The exporter rejects a boundary that would disclose adjacent footage,
ambiguous overlaps, changes detected during the copy and failed scrubs.
An interval with no coverage shows an explicit gap. Run on closed files
and keep the destination off the recorder's reserved space. The snapshot
uses roughly the selected compressed video size plus thumbnails and the
small viewer assets. Exporting checks all selected data and takes time.
It neither runs on the recording path nor needs to run per page view.

The exporter remuxes one H.264 video track without transcoding, rebases
each playable clip to zero and moves the MP4 index to the beginning.
It preserves the original picture format, profile, level and bit depth.
HEVC and unqualified phone formats require separate validation. A saved
clip is a playback copy. Preserve the original archive and its index for
evidence. Vendor camera sign-in, a continuously updated dashboard and
push notifications are outside this viewer.
