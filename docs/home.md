# Argus Home

Argus Home is a private Linux camera library. Its web app, SQLite
catalog, MP4 writer and native picture verifier work with
compatible local RTSP feeds, optional Ring Live View and finished video. Home has its own
library. Keep older recorder archives in their original locations.

## Start with one camera

On **Cameras**, tap **Find cameras**. If cameras are already set up,
choose **Add camera → Find cameras**. This asks the Linux recorder to
look for advertised video services on its own network. The phone can
be elsewhere on Tailscale. There is no inventory file to prepare.

1. Pick a result you recognize. An RTSP announcement can supply the port
   and a published stream path. ONVIF identifies a camera service, not a
   playable URL. Supply the camera's published RTSP path if missing.
   Port 554 is an editable suggestion when only ONVIF was announced.
   Use **Set up another way** for a complete address.
2. Choose the brand. Select **Shared by a bridge** for a stream supplied
   by another device. Nest and Ring RTSP sources require a bridge. **Test
   connection** requests a short video sample only from the selected
   source. Test a battery camera sparingly.
3. Confirm the picture, name it, and choose **Save camera**. Discovery
   alone never opens a video, enrolls a camera or starts a recording.

An empty list can mean multicast is blocked, the camera is asleep or
its video is only available through the vendor. Try the brand under
**Cameras** or **Devices → Add device**. Keep the original app for
account setup. A private IP, hub entry or online status never proves
an RTSP feed exists. The brand guides offer these options.

- **Existing local video** — use a published private RTSP feed or
  select a stream from a bridge. Check the picture before saving.
  Testing may wake a battery camera. Compare a natural change in the
  scene against the vendor app. A decodable picture can be cached or
  belong to another lens.
- **Finish later** — save a name and optional details. Use **Devices**
  to resume, revise or remove them. Notes about power, signal, recording
  or subscription describe what you entered. They are neither live
  measurements nor a change to a camera. Removing details leaves the
  camera, recordings and vendor equipment intact. If someone else
  edited the same details, refresh before saving again.

| Device | First check |
| --- | --- |
| eufy | [Connect the account](#connect-eufy) to list cameras by name and model. For video, use [NAS (RTSP)](https://service.eufy.com/article-description/Device-NAS-RTSP-Configuration-Guide) only if already published, or an existing bridge. Solar power alone cannot establish continuous operation. |
| Vivint | Try the [optional Vivint connection](#connect-vivint) for cameras. Smart Hub and sensor entries are details only. Keep monitoring and panel settings intact. An IP address cannot establish video access or playback rights. |
| Google Nest | Confirm Google Home shows a current picture, and check power. An existing bridge must renew [Google’s stream sessions](https://developers.google.com/nest/device-access/traits/device/camera-live-stream). |
| Ring | Try the [optional Ring connection](#connect-ring) for Live View. Check live video independently of saved events. With [ring-mqtt](https://github.com/tsightler/ring-mqtt/wiki/Video-Streaming), use `_live`. The `_event` feed plays an earlier recording. |

Existing saved videos have a separate path under **Recordings**.
The first successful import creates the chosen camera and its clip
together. Select the same camera for later uploads. Add a live connection
later without replacing its imported clips.

See the [camera research](camera-research.md) for capability limits.
No synthetic test certifies a physical camera or firmware version.

### Connect Ring

On a private HTTPS recorder, the owner can open **Cameras → Ring →
Connect Ring**. Start from **Add camera** if you already have cameras.
No local search or subscription purchase is part of setup. First confirm
that [Live View](https://ring.com/support/articles/sjo2f/Using-Live-View)
works in Ring. A separate Ring Shared User can limit the account's access
to the cameras you choose.

1. Sign in through your own trusted recorder. Complete Ring verification
   if prompted. **Stay connected** is off by default.
2. Choose a camera for a short video-only preview. Check the picture.
3. Choose **Save camera** to let everyone with Argus access watch and
   record that camera. Recording requires a separate action and available
   recording storage. Other camera names stay in the owner's picker.

For shared homes, Argus combines Ring's camera list with its newer
device list and shows each camera once. When the newer list is unavailable,
cameras from the original list are still available. If a saved camera is
missing from an incomplete list, the next recording attempt checks Ring
again. It never uses a stale camera entry. **Try again** refreshes the
list without opening video. If there are still no cameras, check
Live View in the Ring app under the same account and location.

This experimental community connection uses Ring's cloud. Ring can change
or decline it. The recorder contacts Ring only for explicit account or
camera requests. It needs outgoing HTTPS, secure WebSocket signaling and
UDP to public IPv4 media endpoints. During a video request, the recorder
also tries an [Amazon Kinesis STUN server](https://docs.aws.amazon.com/kinesisvideostreams-webrtc-dg/latest/devguide/troubleshooting.html)
over UDP 443 to learn its public address. This sends a random request ID
and no camera or account data. If unavailable, Argus still tries direct
media negotiation. Networks that require a relay may fail.
It does not require a public callback,
a forwarded port, a local bridge or another process. A saved direct Ring
camera can send H.264 video and Opus audio on demand. Camera, account
and browser support vary. Ring handles doorbell and motion notifications,
Quick Replies and device controls. Some cameras may pause Ring motion alerts
while Live View is active. **Until stopped** keeps Live View in use. For
Ring alerts, stop that recording, close any viewers and check the Ring app
with a known event. See the [community report](https://github.com/tsightler/ring-mqtt/wiki/Frequently-Asked-Questions-%28FAQ%29).
Argus does not change Ring's detection settings, send events to Ring or
retrieve cloud recordings. Use **Other options** for an existing bridge.

The recorder handles sign-in details in memory and never saves your Ring
password. One account can be linked at a time. Without **Stay connected**,
restart requires sign-in again. With it, the recorder stores renewable
Ring access and a device identifier in `data/ring-access.v1.json` with
mode `0600`. The file has no separate at-rest encryption. The recorder
user, Linux administrators and anyone with a copy of that file may gain
account access. Exclude it from backups, support bundles and logs.
The vendor may authorize broader account rights than Argus uses.

Open **Ring → Disconnect Ring** to end linked views for everyone and remove
local authorization. Saved camera entries and previous clips remain.
Reconnecting the same devices restores access to saved entries. Remove
unwanted entries before reconnecting. To revoke access at Ring, review
authorized devices in Ring Control Center. Never share sign-in details,
verification codes or provider responses in bug reports.

If saved Ring access is unreadable, Argus leaves the file alone and
disables the connection. Revoke the recorder's access in Ring Control
Center. When the recorder is idle, a Linux administrator can stop Home,
move only its own regular, single-link access file into a private
quarantine outside the data directory, then restart Home and reconnect.
Leave unexpected ownership or links for an administrator to investigate.

### Connect Vivint

On a private HTTPS recorder, the owner can open **Cameras → Vivint →
Connect Vivint**. Sign in, enter the verification code if Vivint asks for
one, then choose a camera by the name it has in the Vivint app. Check the
preview before saving. Everyone with Argus access can then watch and
record that camera.

This experimental community connection follows the public
[vivintpy client](https://github.com/natekspencer/vivintpy/tree/8fd29929e25597a6ed4778577c681c249efb4ca4).
Vivint can change or decline it. Tests use synthetic replies. No Vivint
camera, firmware or panel has been certified.

Argus asks Vivint which cameras exist and where their video is, then opens
RTSP inside the home network. It tries the camera itself when Vivint
reports direct access, then the stream the Smart Hub shares. Both need the
recorder to reach that private address. A camera that Vivint offers only
through its cloud is declined. RTSP on the home network is not encrypted.

Apart from signing in, the connection only reads. It has no code to arm,
disarm, provision or change a panel, sensor or camera. The access Vivint
grants is broader than that, so protect it like a house key. Vivint
passwords are never saved. Without **Stay connected**, restart requires
sign-in again. With it, renewable access is stored in
`data/vivint-access.v1.json` with mode `0600` and the same limits as the
Ring file above. Camera addresses and their passwords stay in memory.

Once a camera has been found, recording continues at its last address if
Vivint is unreachable or the sign-in expires. After Argus restarts it needs
Vivint again to find the camera. **Vivint → Disconnect Vivint** stops linked
video and removes the saved access. Previous clips remain.

### Connect eufy

On a private HTTPS recorder, the owner can open **Cameras → eufy → Connect
eufy**. Sign in with the country set in the eufy app. eufy may show letters
to type or email a code. Argus then lists each camera with the name and
model eufy reports, whether it reports a battery, and the `HomeBase` it
connects through, if any. Nothing in this list is guessed.

This connection does not open video yet. Choosing a camera shows the other
ways to add its feed or saves its details.

This experimental community connection follows the Apache-2.0
[eufy-sdk client](https://github.com/mega-yfue/eufy-sdk/tree/98bed08621a3a1dfd3a97e4a53aaac44c50df30a).
eufy can change or decline it. Tests use synthetic replies. No eufy camera
or firmware has been certified.

Apart from signing in, the connection only reads. It has no code to change
a camera, `HomeBase`, security mode or stream setting. The access eufy grants
is broader than that, so protect it like a house key. Argus identifies
itself to eufy as its own device, separate from your phone.

eufy passwords are never saved. Without **Stay connected**, restart
requires sign-in again. With it, access is stored in
`data/eufy-access.v1.json` with mode `0600` and the same limits as the Ring
file above. eufy does not offer renewal without a password, so sign in
again when that access ends. **eufy → Disconnect eufy** removes it.

### Already have a bridge?

Use a bridge already running on a different device. Argus neither installs
it nor verifies what it runs. It may depend on `FFmpeg`. For an entirely
native workflow, choose a camera with a directly published feed.
The production recorder rejects loopback and its own local addresses.
The same-machine [provider experiment](home-connections.md) is lab-only.
[go2rtc](https://github.com/AlexxIT/go2rtc) can list streams by name. Provide
one private IP or its local HTTP home page on port 1984. Argus requests
`/api/streams` on that host only. It returns up to 128 suitable names, omits
source details and tests only the stream you choose. The open tab can reuse
that list for another camera for five minutes. The default RTSP
port in the picker is 8554. If the API is private or bound to a different
port, keep its protections and use a published stream instead.

With [Scrypted](https://docs.scrypted.app/add-camera.html), make sure the
relevant plugin already shows the camera. Use that camera’s local RTSP
rebroadcast. A bridge can handle an upstream cloud connection that Argus
cannot open directly. A bridge that pulls video continuously can drain a
battery camera. Use an on-demand source and check that it really disconnects.

Keep stream addresses private. Paste a complete address only in Argus,
never in logs, a shell command, a screenshot or an issue report. The
recorder needs a reachable private IP on the camera side. The URL is masked
in the browser and saved in the recorder’s private SQLite database. It is
not encrypted separately at rest. A local RTSP feed may be unencrypted on
the camera network. Use a trusted segment and keep the source’s own
authentication enabled.

## Using Live View

Choose **Live view** on a saved camera. On a direct Ring camera, tap
the picture to open Live View. The picture can be from an older recording.
Tap the clip count to see saved footage. Playback starts muted.
**Sound** controls listening on this device. It does not mute a recording.
On a direct Ring connection, **Record** saves video with the camera's
audio when available. Everyone with access to the library can play and
download it. Check permissions and inform people who may be recorded.

- Use **Talk** to request microphone permission and open the doorbell
  speaker when the camera and browser support it. Only one viewer can
  talk at a time. Choose **Mute mic** to stop. Changing cameras, leaving
  the view or backgrounding the app turns off this microphone. Argus
  does not mix the outgoing microphone into the recording. Sound heard
  by the camera itself can be recorded, including the doorbell speaker.
- Pinch or double-tap to zoom, then drag to pan. The zoom control cycles
  through 1×, 2× and 4×. **Save snapshot** downloads a full frame to your
  device. Full screen and picture in picture depend on the browser.
  Use the camera name to switch between available live cameras.
- The live player holds a short buffer for late packets. A gap in incoming
  sound keeps the picture playing. The Sound button stays responsive
  during gaps and applies your choice as soon as camera audio returns.
  When a large video frame arrives late, Argus can send earlier complete
  frames with their sound first. Existing viewers can finish the valid
  part before a break. New viewers wait for fresh, decodable video.
  When a direct Ring stream changes H.264 quality, compatible browsers
  keep playing queued video and sound during the switch. Older players
  may need to reload. After missing video, playback resumes at a complete
  key frame. The timeline marks the break between the saved portions.
  It tries short fragments first. If the browser cannot play
  them, it tries complete groups with more delay, then still pictures.
  Pictures marked **Last image** can be old. A live preview is not proof
  of a recording. Storage uses verified video groups and checks the
  framing and timing of compressed audio without listening to it.
- For a powered direct Ring camera, choose **Record → Until stopped** on
  the camera card. Recording continues after you close the app. Tap the
  camera to join that recording. Argus sends recent video with the first
  response when available. Joining does not open a new Ring call.
- **Record** in a direct Ring view starts saving at the next independent
  video group. An immediate stop can leave no complete group to save.
  **Leave** exits without stopping a recording. **Stop** ends the shared
  recording. Check **Recordings** for what was saved.

## A shared household

Authorized users share the library. The recorder owner alone manages
the Ring account and chooses its cameras. Drive setup has its own
[permissions](storage.md). Adding a
camera, changing storage settings, starting or stopping a recording, and
deleting footage affect everyone. Pins are local to this browser.
Search, date filters and **Admin mode** are independent in each tab.
The Admin toggle controls visibility. It grants no extra permissions.
See [diagnostics](observability.md) for Linux graphs, stage timings and
agent reports.

Multiple viewers can join the same camera session. Each direct Ring view
uses a separate handle. The recorder releases silent viewers after 25 seconds
without a request, checked every five seconds. Starting or stopping a session,
starting a recording and opening the microphone refresh the private viewer
check. Continuing media requests reuse the existing five-second identity cache.
Each viewer leaves independently. The shared deadline does not extend
when another viewer joins. A viewer leaving a recording in progress
does not end the recording.

## What gets stored

- **Testing and viewing** do not save video. A test ends at a suitable
  group boundary or after a brief sequence of forward-ordered frames.
  A usable short sample that ended early carries a warning. Missing packets
  fail the test. Live view allows up to ten minutes for direct Ring cameras
  and 30 seconds for local feeds. Ring can end a session earlier. The last
  viewer leaving requests an early stop when no recording is in progress.
- **Record** offers 15, 30, 60 or 120 seconds and, for direct Ring cameras,
  ten minutes. **Until stopped** is available for direct Ring, supported wired
  eufy cameras set to Continuous Mode and suitable Vivint or standard RTSP
  feeds. This setting persists across a restart. The selected drive and camera
  must be available, and Ring needs a saved connection to resume.
  Allow two minutes between successful sessions on Ring bridges and
  non-continuous eufy feeds.
- **Recordings** groups camera footage by local date saved. Open a day to
  scrub across files, jump ten seconds or choose a motion time. Use
  **Current file** for individual file actions. Imports stay separate.
  The timeline marks measured gaps, held pictures and separate sessions.
  The time between sessions is an estimate from the last saved group
  and the first group of the next session. It is shown separately from
  gaps on the same camera clock. Clock labels use the recorder's arrival
  times. Seeking and the timeline use the original media durations.
  Supported browsers read ahead across files using the same decoder. Argus
  remuxes verified groups in memory without re-encoding or writing a second
  copy. To join video and Opus tracks after a seek, playback holds the last
  picture or supplies silence to the next shared 2.5 ms boundary. It keeps
  every remaining sample. Saved files and coverage figures stay unchanged.
  Two replay readers can run at once. Other viewers, incompatible
  browsers and large files can use ordinary playback with a brief pause
  between files.
  A direct Ring camera shows **Saving delayed** if no new group has
  been saved for over six seconds during active recording. **Review gaps**
  opens the camera's recordings after a reported interruption.
  File times for older recordings are estimates. Missing timing information
  cannot establish continuous coverage.
- **Motion** marks changes in verified Ring and RTSP pictures. A marker
  can trail Live View by a group. The detector combines nearby changes
  across consecutive pictures and groups activity within one second.
  It opens no extra camera connection. Lighting and weather can cause
  false detections. Brief or distant movement can be missed. Activity
  during a video gap is unknown. There is no person recognition.
- Use the bell to choose in-app notices or opt in to background alerts
  on this browser. On iPhone, add Argus to your Home Screen, open it there
  and allow notifications when prompted. Alerts require a running
  recording. They never start one. Each member manages their own devices.
  A notification opens Recordings and requires access to Argus.
- For **Until stopped**, Argus starts a replacement Ring call after nine
  minutes. It checks the overlapping video and, when present, audio against
  the current stream before switching. Only one call supplies the recording
  and speaker at a time. If the first replacement is unavailable or does
  not match, Argus tries again at nine minutes and 30 seconds. If both
  attempts fail, it keeps receiving the working call until you stop it,
  the source ends or the stream stalls. Ring can end the camera stream
  across overlapping calls. Network loss and reconnects can leave gaps.
  After at least 30 seconds saved on a direct Ring connection, Argus
  retries a dropped call immediately. It can connect while it combines the
  previous clips. It starts receiving new video once storage is ready.
  If a queue fills, Argus keeps the last complete group for storage and
  reports the interruption. Short attempts and full queues back off from
  two seconds to one minute. When a sound packet is late at a video
  boundary, the recorder can wait up to 220 ms more for it while Live
  View continues. If the saved files cannot be combined due to timing,
  size or a format change, Argus keeps the originals and continues.
  A failed write still stops the recording.
  Review interruptions and recorded coverage. This mode needs sustained
  internet access and can drain a battery. Recording stops if storage
  fills or access is revoked.
- Four active camera sessions share two verification slots, a single
  import slot and bounded queues. A slow reader or a transport gap is
  reported. Complete verified groups can survive a disconnect. Compatible
  groups are combined without crossing a known interruption. Missing video
  remains unknown. Short groups are written promptly for recovery, then
  joined into files of up to two minutes within the payload and format
  limits. The recording timeline spans those files. During Ring video
  loss, a jump to a later keyframe or an unexpected close, the recorder can keep up to four
  seconds of available sound. It marks the held picture and excludes it from
  motion detection. A playing file can still contain a video or audio gap.
- Local streams use a single H.264 or HEVC video track with a 90 kHz
  RTP clock over RTSP/TCP. Direct Ring uses WebRTC. Imports accept supported,
  unencrypted, self-contained MP4, M4V and MOV files. Limit each to
  192 MiB, 54,000 pictures, 4 MiB per picture and 4096 × 2160 coded
  dimensions. A batch can contain up to 200 videos. Ring ZIP imports
  support standard stored or deflated entries. Unzip locally if necessary.
- The browser preview uses its own decoder. Some browsers cannot play
  HEVC. A JPEG test image and a verified file download can still be
  available. Prefer H.264 when multiple compatible profiles exist.
- Keep the original export. The importer saves video without sound,
  preserves supported sample timing and rotation, and discards unrelated
  metadata. The displayed save time is the recorder’s time. It is not
  evidence of when an imported event happened.
- Choose a [recording location](storage.md) and limits in **Storage**.
  With the optional Linux drive helper, a compatible preformatted disk
  can be connected directly in the app. The operator can separately
  enable formatting for new, empty disks. Existing folders can also be
  offered without the helper. The default limit is 50 GiB with an 8 GiB
  reserve. Both are adjustable. **Use recommended limits** sizes them
  from the selected filesystem's free space and the existing library.
  Argus stops saving at capacity. It never expires earlier footage to make
  room. Review and download wanted recordings before deleting anything.
  A cleanup journal counts outstanding deletions until the filesystem
  confirms removal. A restart retries only journaled files.

## Change the appearance

Choose the half-filled circle in the top bar. **System** follows your
device’s light or dark mode. Choose **Light** or **Dark** to keep one
mode, then pick an accent or enter a six-digit hex color. The canvas takes a
subtle tint and Argus adjusts text contrast. **Reset** restores System and Graphite.

Appearance stays in this browser. It does not change the recorder or
another browser. If the browser blocks storage, changes last until you
reload. The offline page and exported archive viewer follow the system.

## Use on iPhone

On the phone, connect Tailscale with the account allowed by the recorder.
Open the full private HTTPS URL in Safari. A shared device needs its
[full DNS name](https://tailscale.com/docs/features/sharing). The
desktop **Set up on phone** button displays a QR code for that
address. A camera-specific code can also resume a setup step. No camera
address, password or authorization is included.

Open the Share menu, tap **Add to Home Screen**, turn on **Open as Web App**
where offered and tap **Add**. If the action is missing, use **Edit Actions**
in the Share menu. See [Apple’s guide](https://support.apple.com/guide/iphone/open-as-web-app-iphea86e5236/27/ios/27).
The new icon opens the camera list. Linux runs the recorder independently
of the phone. Tailscale must be connected while using the app.

The browser remembers the language preference. The current tab can
remember a brand and setup steps while you switch apps. The service
worker only handles visits to the start page. It can show reconnect
instructions if the network or recorder is down. It stores no responses
in Cache Storage and never handles media requests. Access denials pass
through unchanged. Keep exported files and downloads private on the
device that stored them.

## Build and check

Follow the [prerequisites](getting-started.md#prerequisites). Use
a Linux build environment without camera access or deployment credentials.

```sh
cargo fetch --locked
export CARGO_TARGET_DIR="$PWD/target/home"
sh scripts/build-home
```

The build verifies the native dependency graph, applies the reviewed
[decoder changes](../benchmarks/codec-shadow.md) in a temporary directory
and checks the resulting binaries. Keep `argus-home` and `argus-recorder`
from the same release directory together. The recorder's default build
includes indexed native verification. Home uses the tuned build for
capture and playback checks. Neither has an `FFmpeg` fallback. See
[offline acceptance and reference tests](ci.md#local-checks).

The home service runs a separate, resource-limited native reader via
`/usr/bin/prlimit`. For camera groups, Home requests a 48 by 27 brightness
grid for each decoded frame from the same reader. The samples stay in
memory. The catalog stores detected intervals and timing metadata, including
held-picture ranges in 90 kHz ticks. Camera media is remuxed without
re-encoding. Where possible the recorder uses marked silence to preserve
sound timing.

### Background alerts

Production Home creates a private Web Push identity on the first setup
request. Treat the catalog and backups as private. Device registrations
include the subscription, the Tailscale member and the peer address.
Access is checked again before delivery. The recorder sends an encrypted
generic motion message through the browser's Apple, Google or Mozilla
push service. It excludes footage, camera names and home addresses.
The provider can observe delivery timing and network addresses. No
inbound public port, relay account or Argus cloud service is required.
The laboratory server cannot register or send notifications.

There is room for 32 registrations. Open Argus on each opted-in device at
least once every 30 days to renew. On a shared browser, only the registered
member can renew. If someone else explicitly turns on alerts in that
browser, the registration moves to them. Each browser profile has a
single subscription. Disable alerts on that device to remove it. Browser settings and device power policies can delay or suppress
delivery. Updates are limited to once per camera per 20 seconds. An
unavailable provider or a full notification queue can drop a notice
while recording continues.

Production authorization uses
`/usr/bin/tailscale whois --json`. The private library belongs to one
existing Linux account. Anyone controlling that account, the system
administrator or the disk can access the data. Take appropriate backups.

## Private installation

1. Pick an existing non-root Linux account and a fresh private directory
   named `argus-home` under its home. Use mode 0700 for the directory
   and its `bin` and `data` children. Install the two executables under
   `bin`. Do not share `data` with another service or the archive recorder.
2. In `data/service.json`, set `hostname` to the recorder’s full `MagicDNS`
   name without a trailing dot. Set `owner` to the positive numeric
   `UserProfile.ID` reported on the recorder for your own untagged
   Tailscale client. Verify the same ID is present in `Node.User` and that
   the address belongs to the client. Keep this file private with mode
   0600. These example values are fictitious.

   ```json
   {"hostname":"argus.example.ts.net","owner":77}
   ```

   Choose one access policy for this private service.

   - Omit both optional fields for owner-only access.
   - Add `members` for a list of up to 16 other distinct positive numeric
     profile IDs. Only the owner and those people can enter.
   - Set `"allow_all_serve_users": true` to admit **every verified person
     who can reach this private Serve endpoint**, including external users
     who accepted a device share. New people with network access inherit
     the same permissions. This permits changing settings and deleting
     footage. Do not combine it with a nonempty `members` list.

   Keep `owner` set in every production mode. Network restrictions still
   apply. Policy changes require a reviewed configuration update and
   service restart. Admin mode in the app cannot change the policy.
   Older builds reject unknown fields. Restore their matching configuration
   before restarting a previous version.

   Before first start, [configure recording storage](storage.md) if video
   should go on a separate drive or saving should start paused. Otherwise
   a new installation saves recordings and JPEGs under `data/media`.

3. In a copy of the [service definition](../deploy/home/argus-home.service),
   replace `User=argus` and the `/home/argus/` prefix with the intended
   account and home directory. Verify the resulting paths and unit.
   A system administrator can install this reviewed definition as
   `/etc/systemd/system/argus-home.service`, then enable and start that
   unit. It runs as the selected account. The socket is `data/argus.sock`.
   A second process cannot take over an open library.
4. Check existing Serve routes and permission to use TCP 443. Only on a
   free HTTPS endpoint, have the administrator connect private
   [Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve)
   to the socket, using the actual absolute path.

   ```sh
   tailscale serve --bg --https=443 unix:/home/argus/argus-home/data/argus.sock
   ```

   Use a version with Unix socket support and a root-owned Tailscale
   daemon. Do not expose the recorder through Funnel. Issuing the
   [HTTPS certificate](https://tailscale.com/docs/how-to/set-up-https-certificates)
   publishes the machine DNS name in public certificate logs. Access is
   still subject to the owning network’s rules. Reachability on SSH
   port 22 alone does not prove HTTPS access.
5. Confirm the unit is active, that the Serve route targets only that
   socket and that Funnel is disabled. Open the full HTTPS name from
   the intended client with normal certificate checks. Confirm the
   shield in the top bar after the SSH session has closed. Open it to
   review who can reach this address.
   A timeout means no HTTP response arrived. Check device connectivity
   and access rules with the network owner. A denial calls for checking
   the exact hostname, the client's untagged identity and the selected audience.

Production accepts a privileged Unix peer, the configured HTTPS host
and the authenticated Tailscale device. The app verifies the forwarded
IP with the Tailscale daemon. The address must belong directly to an
unexpired, untagged device whose numeric user and profile agree. The
[Serve identity](https://tailscale.com/docs/features/tailscale-serve#identity-headers)
must be present. Funnel requests are refused. A positive device lookup
is cached for at most five seconds. Writes also require a
matching browser origin and an application header. The test configuration
with `owner` zero and `address` set to an unprivileged loopback socket
has no identity check. Use it only in an isolated test environment.
Never forward a test instance.

## Local discovery

A tap starts a three-second search on the recorder's default private
IPv4 multicast route. Argus sends one [DNS-SD](https://www.rfc-editor.org/rfc/rfc6763)
`_rtsp._tcp.local` question and one [ONVIF](https://www.onvif.org/specs/core/ONVIF-Core-Specification.pdf)
streaming-scope request with one-hop multicast limits. It checks
request identifiers, service types and sender addresses. It does not
scan address ranges, try ports, fetch control URLs or send credentials.
Results are untrusted hints. Verify the source before use.

A single reply must contain the matching RTSP service and IPv4 records.
A proxy, separate VLAN, secondary interface, sleeping device or incomplete
announcement can leave a device undiscovered. Results are limited to
24, shared setup runs one at a time and searches are ten seconds apart.
Closing the dialog discards its results. The isolated test listener never
sends discovery traffic. No daemon or additional inbound listener is needed.

## Dependencies

Ring support uses `str0m` for WebRTC, `h264-reader` for picture dimensions,
`tokio-rustls` for TLS, `getrandom` for connection identifiers and `zeroize`
for clearing sensitive buffers. Each uses MIT or Apache-2.0 terms.
`tokio-tungstenite` (MIT) handles WebSocket signaling. `webpki-roots`
(CDLA-Permissive-2.0) supplies trust anchors. Both transports use AWS-LC,
which builds native code and includes ISC, Apache-2.0 and other notices.
These dependencies increase compile time and binary size. Each active
stream uses a UDP socket, a signaling connection and bounded recording
queues. Idle cameras need no polling service.

The native build uses `simple-dns` (MIT) for DNS records and `roxmltree`
(MIT or Apache-2.0) for namespace-aware ONVIF XML parsing. These compile
into Home. Each search bounds datagram sizes, reply counts and XML nodes.
No discovery process runs between searches.

The web service uses Axum, Hyper, the HTTP body utilities and Tokio
utilities for HTTP, bounded uploads, local bridge queries and streaming
downloads. They add compiled Rust code and connection buffers. Axum,
Hyper, http-body-util and tokio-util are MIT licensed. The HTTP stack
also includes Apache-2.0 and dual MIT/Apache-2.0 terms, and matchit uses
MIT and BSD-3-Clause terms. The QR library uses MIT or Apache-2.0 and
renders an SVG on demand. The JPEG encoder uses MIT or Apache-2.0
together with IJG terms. It creates a preview from a checked picture.
Preserve all applicable notices before distribution. The other direct
dependencies are shared with the workspace. SQLite is built into the
binary and keeps the catalog on the local disk.
