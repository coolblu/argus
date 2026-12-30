# Review recordings on a phone or desktop

> This guide covers the original archive workflow. Its FFmpeg and
> legacy recorder examples belong to [hosted reference CI](ci.md#reference-comparisons).
> For the native Linux recorder, use [Argus Home](home.md).

The viewer opens a read-only snapshot of a selected H.264 recording window.
**Verified** means the recorder checked the exported footage when it built
the snapshot. It tells you nothing about the camera's current state.

[Export](#make-a-test-window) · [Phone access](#open-it-privately-on-your-phone) ·
[Controls](#use-the-timeline) · [Existing archives](#use-an-existing-archive)

## Make a test window

Follow [your first recording](getting-started.md) through the viewer step.
If you already exported `recordings/view`, use it as is. On a desktop,
open `recordings/view/index.html` in a browser that allows sibling file
access. If your browser blocks local files, use the private HTTPS option below.

To make a fresh test window from an existing [source build](getting-started.md#build-from-source),
run these commands from the repository root. Choose unused output paths.

```sh
target=${CARGO_TARGET_DIR:-target}
recorder=$target/release/argus-recorder
demo=recordings/smoke
python3 -I scripts/smoke "$recorder" "$demo"
python3 -I scripts/viewer "$recorder" "$demo/fixture" 0 9000 \
  recordings/view --name 'Test camera'
```

> **Keep the export private.** It contains video and thumbnails. Serve
> only the export directory. Its parent can contain original recordings,
> databases and other cameras.

## Open it privately on your phone

Serve only the export directory over private HTTPS. Use a dedicated
origin with access controls and support for byte ranges. The viewer
has no login of its own. Anyone who can reach the service can see
every camera in the export.

### Example with Tailscale Serve

Join the phone and the host to the same Tailscale network. Enable HTTPS
in the tailnet and restrict access to the intended people and devices.
Choose a free port. Check for existing mappings before starting
[Tailscale Serve](https://tailscale.com/kb/1242/tailscale-serve).

```sh
tailscale serve status
sudo tailscale serve --bg --https=8443 "$(realpath ./recordings/view)"
```

Confirm the hostname and port, then open the printed HTTPS URL on the
phone. Keep Tailscale connected. Funnel and public port forwarding would
expose video outside the tailnet.

On iPhone, open the URL in Safari. Use **Share → Add to Home Screen**
and choose **Open as Web App** if shown.

## Use the timeline

| Control | What it does |
| --- | --- |
| Play | Shows time within the clip. Playback continues across adjacent clips and stops at a gap. |
| Timeline | Drag to seek within the export. The clock includes missing time. |
| Next recording | Resumes after the striped gap. The test contains four seconds of video on each side of a one-second gap. |
| Recording row | Selects a clip. The download button saves a playback copy. |
| Globe | Switches between English and Vietnamese. |
| Information | Shows exact source ticks, including fractional frame boundaries. |

## Check playback

Test inline playback, seeking, downloads, rotation and resuming after
locking the device. The VM checks Chromium. Safari, phone support for the
source H.264 profile and your private network need separate checks.

For reliable seeking, the server must support byte ranges. With `url` set
to the private HTTPS address of the test export, expect HTTP `206` from
this optional check.

```sh
curl -sS --range 0-1 -o /dev/null -w '%{http_code}\n' "${url%/}/0-0.mp4"
```

## Stop sharing

If you used Tailscale Serve, stop just this mapping when finished. A
background mapping persists across reboots. Leave other services running.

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

[All guides](README.md) · [Archive queries](archive.md) · [Viewer benchmarks](../benchmarks/recording.md#viewer)
