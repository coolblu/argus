# Camera compatibility

[Argus Home](home.md) offers guided eufy, Vivint, Ring and Nest setup
for local RTSP feeds, finished exports, optional [Ring Live View](home.md#connect-ring) and a lab
[Home Assistant connection](home-connections.md). Home can list selected
devices and request receive-only WebRTC views. A provider offer or a
registered device alone cannot establish video compatibility. Check the
vendor notes below for access, power, subscription and firmware constraints.

The archive recorder saves video supplied by a [local producer](inputs.md). Check the
video format first, then check how the camera grants access. A device
that sends motion alerts may expose neither a live stream nor a recording.

| Source | What Argus can do | What to check |
| --- | --- | --- |
| [IP camera](#standards-based-ip-cameras) | Accept MPEG-TS, complete H.264 or HEVC pictures, or ordered H.264 RTP from a local producer. | Codec, timestamps, keyframes and stream access. |
| [Vivint](#vivint) | The [account connection](home.md#connect-vivint) lists cameras and selects a direct or panel RTSP address. The experimental RTSP reader accepts a supported camera record. | Direct access, panel permissions and concurrent recording. |
| [eufy](#eufy) | The [account connection](home.md#connect-eufy) lists cameras and how they connect. The experimental reader can open a short session on a supported, already published endpoint. | Camera or station ownership, power use and clip availability. |
| [Ring](#ring) | Home also accepts clips and bridged feeds. Native Ring setup requests video on demand. | Account eligibility, webhook delivery, WebRTC sessions and clip rights. |
| [Google Nest](#google-nest) | Home accepts clips and bridged feeds. The optional connector supports requesting the Nest WebRTC data channel. | Device Access, stream traits, Pub/Sub events and session expiry. |
| [Exported MP4](clip-import.md) | Inspect and import a completed clip on its own timeline. | Original file, supported codec and picture timing. |

The [direct reader](direct.md) and [adapter tests](../benchmarks/recording.md#vendor-adapters)
use synthetic sources. Compatibility with physical cameras and firmware
still needs device tests. The optional Ring connection handles sign-in
on the private recorder. Argus does not download vendor recordings.

## Test alongside an existing recorder

Connect Argus as a second reader. Keep the existing recorder, official
app and alarm running independently. A camera may still need an account
or hub to start or renew a local stream. Remote playback in a vendor app
does not tell you where the camera stores its clips.

Compare vendor recordings before, during and after a second reader connects.
Check the first and last pictures of an event, image quality, stalls,
reconnections and battery use. Repeat with concurrent streams. Stop if the
app, recorder or alarm is affected. Distinguish a stream that stays open
from one that can start again when a vendor service is unavailable.
Simulate outages only in an isolated lab.

To capture the seconds before an event, the recorder needs a running feed
or access to an earlier recording. Opening a live session after a sleeping
camera wakes can leave the start of the event missing.

## Standards-based IP cameras

Look for a documented RTSP profile and check ONVIF capabilities if
available. Confirm the advertised stream actually delivers the required
resolution and frame cadence. The direct reader only accepts the profiles
listed under [supported inputs](direct.md#supported-inputs). A generic RTSP URL
alone is insufficient. Use a trusted producer to supply a supported
[local input](inputs.md) for other sources.

Test live access, event delivery, recorded clips and control independently.
Preserve every gap, even when the reason is known. Examples include a
sleeping camera, an expired session and a clock discontinuity.

## Vendor research

The following notes summarize public device documentation and pinned
client code reviewed in December 2026. No real camera, account, private
stream or alarm panel participated.

### Vivint

Cloud and firmware dependencies make maintenance expensive. Test LAN
panel control, access to on-device analytics and operation without a
subscription separately before relying on any of them.

- Use [camera updates](https://github.com/natekspencer/vivintpy/blob/8fd29929e25597a6ed4778577c681c249efb4ca4/vivintpy/devices/camera.py#L292-L311)
  to prompt a history read. [VintLens](https://github.com/RobbieSanders/vintlens/blob/e9a47663408ba44ff67a1e060e3e48e862783a2e/plugins/vivint/src/vivint.ts#L504-L583)
  shows a bounded panel history query and a separate permission check and
  clip lookup. Revisit recent history on startup and after interruptions.
  An unavailable listing, an empty page and a clip awaiting finalization have
  different meanings. A bounded history can age out during a long outage.
  Prove the usable window and actual download rights before relying on it.
- [vivintpy's device mapping](https://github.com/natekspencer/vivintpy/blob/8fd29929e25597a6ed4778577c681c249efb4ca4/vivintpy/devices/camera.py#L26-L46)
  names ODC350. Its [stream selection](https://github.com/natekspencer/vivintpy/blob/8fd29929e25597a6ed4778577c681c249efb4ca4/vivintpy/devices/camera.py#L182-L245)
  depends on the advertised direct capability and actual type. It distinguishes
  high and standard definitions, local camera RTSP, panel access and external
  endpoints that can require TLS. A private IP does not establish reachability
  from another LAN segment. In synthetic ODC350 records the upstream client
  selected the camera for both resolutions only with direct access reported.
  This checks route selection alone. Never put a credential-bearing URL in a process
  argument, environment dump or log.
- The [MIT client](https://github.com/natekspencer/vivintpy/blob/8fd29929e25597a6ed4778577c681c249efb4ca4/LICENSE) shows an authenticated account,
  [PubNub device updates and panel state](https://github.com/natekspencer/vivintpy/blob/8fd29929e25597a6ed4778577c681c249efb4ca4/README.md#L21-L91) and
  [single-use refresh tokens](https://github.com/natekspencer/vivintpy/blob/8fd29929e25597a6ed4778577c681c249efb4ca4/README.md#L159-L182).
  Serialize refresh per account and persist a replacement before another
  request. The DVR examples depend on that recorder being present.
- [VivintOne's preview](https://github.com/mikezio/vivintone-home-assistant/blob/ff1d7e0d8cc3fb01fc3569fdcffd60d891f7aed3/README.md#L46-L84) describes panel-local
  events. The [project boundary](https://github.com/mikezio/vivintone-home-assistant/blob/ff1d7e0d8cc3fb01fc3569fdcffd60d891f7aed3/README.md#L179-L206) is material.
  The MIT Home Assistant adapter omits the private provisioning and protocol
  core. Its native enrollment can change the device. It is unsuitable as a
  dependency for a read-only feasibility test.
- Compare a **naturally occurring** door event and an authorized live
  view against the official app on separate clocks. Measure duplicate, delayed
  and missed events, concurrent app access and actual codec/audio tracks.
  No arming, disarming, sensor re-pairing, provisioning, alarm interruption
  or subscription change belongs in that test. Monitoring, emergency dispatch
  and local notifications have different operators and guarantees.

### eufy

A proprietary protocol and battery limits make this a high-maintenance
integration. RTSP availability, always-on capture, pre-wake video and
operation during a vendor outage still need device tests.

- Test publication and recording mode separately. In the pinned
  [SDK catalog](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/model/capabilities/things-catalog.generated.json),
  T8170 appears under `nas_stream_switch`. It is absent from
  `nas_select_video_type` and `device_continuous_recording_switch`.
  The [mode control](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/model/capabilities/rtsp.ts#L250-L258)
  depends on reported device state. The SDK warns of battery drain and
  describes the app offering continuous mode on wired or attached cameras.
  This is third-party evidence. The switch alone cannot establish
  continuous recording support on a battery-powered device. Ending a client session leaves a
  [published endpoint](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/docs/rtsp.md#L31-L42)
  published.

- Identify the station and where *each camera* records. A
  [T8170 on a T8030 with an SSD](https://github.com/mega-yfue/eufy-sdk/issues/710#issuecomment-7389834779)
  reportedly delivered 589 H.265 pictures in about 6.4 seconds after a
  storage-path correction. The [current path checks](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/transport/p2p/recording-download.ts#L155-L183)
  cover internal and drive storage. Query the station archive, serialize
  transfers per station and require a matching camera and finish signal.
  Keep live wake-up independent of history. The [download matrix](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/docs/live-media.md#L374-L455)
  documents a different HomeBase 2 path and lacks a standalone S340 download.
- The [archived client](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/README.md#L4-L7)
  points to [eufy-sdk](https://github.com/mega-yfue/eufy-sdk/blob/f590e122f3f5400c18c30b42985f653be12d1fad/README.md#L26-L53).
  Check capabilities on each device. [Native camera RTSP](https://github.com/mega-yfue/eufy-sdk/blob/f590e122f3f5400c18c30b42985f653be12d1fad/docs/rtsp.md#L3-L15)
  and a relay's RTSP endpoint have different dependencies.
  A [T8170 field report](https://github.com/alaraun/homeassistant-eufy-home-security/issues/253)
  describes third-party live view working on only one of two units.
- Keep preview streams separate from evidence. A bridge can send a
  [cached frame](https://github.com/mega-yfue/ha-eufy-sdk-bridge/blob/2c52da3f7cc0ab9e7d3951afeef4b205f714a1de/src/stream-primer.mjs#L1-L14)
  or a [synthetic stand-in](https://github.com/mega-yfue/ha-eufy-sdk-bridge/blob/2c52da3f7cc0ab9e7d3951afeef4b205f714a1de/test/stream-instant-start.test.mjs#L411-L432) during wake.
  Require a trusted current-session boundary and
  [matching channel](https://github.com/mega-yfue/eufy-sdk/blob/f590e122f3f5400c18c30b42985f653be12d1fad/src/transport/p2p/live-stream.ts#L253-L281)
  before forwarding video. Decode success, apparent motion and fresh
  relay timestamps cannot establish origin. A real scene can also be
  completely still. Leave wake delays and ambiguous intervals unknown.
- The [client changelog](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/README.md#L231-L292) identifies T8170
  as **SoloCam S340**. Its [properties](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/src/http/types.ts#L7136-L7185)
  and [commands](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/src/http/types.ts#L10448-L10461) include battery
  and detection state, stream start/stop, download, talkback, pan/tilt and
  presets. [Detection settings](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/src/http/device.ts#L1206-L1220)
  distinguish human, vehicle and other motion. The device still needs to
  return the expected events and complete each advertised operation.
- The older property table lacks a switch. The newer
  [SDK catalog](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/model/capabilities/things-catalog.generated.json)
  includes T8170 under `nas_stream_switch` and `hb_connect_nas_switch`.
  [Actual capability detection](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/src/model/capabilities/rtsp.ts#L296-L303)
  requires device evidence. With synthetic paired and standalone T8170
  records, the SDK reported RTSP when the stream switch was present, even
  when off. It omitted RTSP for the same records without that field.
  The [SDK's RTSP notes](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/docs/rtsp.md#L27-L44)
  place the endpoint on the station when paired and on the camera when
  standalone. They [report one publication per station and battery drain](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/docs/rtsp.md#L93-L108).
  Confirm concurrency limits for each station. It does not establish a
  universal firmware limit or rule out [concurrent P2P sessions](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/docs/live-media.md#L35-L55).
  Check the actual topology and [battery budget](https://github.com/mega-yfue/eufy-sdk/blob/98bed08621a3a1dfd3a97e4a53aaac44c50df30a/docs/live-media.md#L552-L568)
  before considering sustained viewing. Keep any permitted streams private.
- The [MIT library](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/package.json#L1-L30) implements
  [account access](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/src/eufysecurity.ts#L1199-L1220) and
  [station-controlled live sessions](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/src/eufysecurity.ts#L1307-L1347).
  Its [media path](https://github.com/bropat/eufy-security-client/blob/3bfef130bdcbff8f2f68286a5f63ec7e48177202/src/p2p/session.ts#L2282-L2315) handles protected
  video. P2P does not guarantee offline enrollment or direct LAN transport.
  Use only supported, authorized session negotiation.
- An [independent experimental S340 installation](https://github.com/cydjohn/eufy-wildlife-follow/blob/621bcdf6157babc95d152f45bd7f1b1ebc7a16d1/README.md#L3-L59)
  reports short event-driven streams, cloud plus P2P connectivity and
  interference with infrared lighting when ending a stream early. Its
  [AGPL-3.0 terms](https://github.com/cydjohn/eufy-wildlife-follow/blob/621bcdf6157babc95d152f45bd7f1b1ebc7a16d1/README.md#L153-L158)
  merit review before reusing code. Its session lengths are application
  choices. Avoid interrupting an existing owner session or changing aiming,
  illumination and recording behavior.
- Compare battery versus wired operation if the manufacturer permits
  both. Measure event-to-first-picture delay, charge over day and night,
  retrigger gaps, whether two lenses are exposed independently, clip
  availability and timeline alignment. Record standalone or HomeBase mode
  and repeat the same checks after an automatic update.

### Ring

Ring documents [Live View](https://ring.com/support/articles/sjo2f/Using-Live-View)
for owners and Shared Users without a plan. This does not grant a local
RTSP feed. The official [developer FAQ](https://developer.amazon.com/docs/ring/developer-faq.html)
requires an active plan or trial for private apps.

Home offers an experimental [community connection](home.md#connect-ring).
[Home Assistant](https://www.home-assistant.io/integrations/ring/) and
[python-ring-doorbell](https://github.com/python-ring-doorbell/python-ring-doorbell)
provide protocol references. The Rust implementation requests Live View
only for a chosen camera. Account access, provider eligibility, firmware
and network compatibility require real-device verification. Synthetic
tests cover account lifecycle and video reception independently.

New [shared-device permissions](https://github.com/python-ring-doorbell/python-ring-doorbell/issues/568#issuecomment-7869730624)
can leave the original camera list empty. The additional
[device inventory](https://github.com/dgreif/ring/pull/1924) also
contains non-video devices. Home filters by [camera family](https://github.com/python-ring-doorbell/python-ring-doorbell/blob/master/ring_doorbell/const.py)
and combines results by ID, keeping existing names. A four-second
limit bounds the extra lookup. The `ring_shared` diagnostic stage records
the outcome of the additional request without device or account data.
A camera in the list still needs a successful Live View test.

For Live View, Argus identifies itself on the WebSocket upgrade as well
as the HTTP requests. The [community streaming client](https://github.com/dgreif/ring/blob/main/packages/ring-client-api/streaming/webrtc-connection.ts)
reports that omitting the User-Agent can end the connection immediately.
Check `ring_ticket`, `ring_signal_tls`, `ring_upgrade`, `ring_offer`,
`ring_answer` and `ring_activate` in order, then `first_keyframe`.
A `ring_signal` incident identifies the failed read or message check
using a fixed code. If activation succeeded but no frame arrived,
check `ring_peer` for a transport, packet or disconnection failure.
The default receiver negotiates DTLS 1.2 or 1.3 with ECDSA peers.
The optional [OpenSSL build](ci.md#build-and-verify-the-debian-package)
uses DTLS 1.2 and also accepts peers with RSA certificates. Both check
the fingerprint from the session description before accepting video.
There is no retry with a different backend on a verification failure.
A `dtls` incident or one of its subcategories means the secure media
connection failed.
A missing client or server certificate refers to the WebRTC peer
roles, regardless of which side requested Live View. Format or curve
errors indicate that the receiver could not interpret a certificate.
Provider error text never enters the diagnostic report.
Status notices cannot interrupt a call or change its selected camera.
A start notice without a session ID leaves the call
waiting within its original timeout. Home keeps the full opaque ID
(up to 16 KiB) in memory for activation and checks subsequent IDs
against it. Keep account data, handshake payloads, network addresses
and images out of diagnostics.

Start with Amazon's official examples before considering an unofficial
client. [Ring API Hello World](https://github.com/AmazonAppDev/ring-api-helloworld/blob/76100aa2892b2f4ece7879701bd9934d3f1e7743/README.md#L76-L128)
([MIT](https://github.com/AmazonAppDev/ring-api-helloworld/blob/76100aa2892b2f4ece7879701bd9934d3f1e7743/LICENSE)) demonstrates capabilities and event history.
Its [live examples](https://github.com/AmazonAppDev/ring-api-helloworld/blob/76100aa2892b2f4ece7879701bd9934d3f1e7743/README.md#L154-L217) include WebRTC and
webhooks. Event history is metadata. Check separately for rights to access
and retain the video.

[Watchtower](https://github.com/AmazonAppDev/ring-appstore-watchtower-sample/blob/b8f19f9b9f12142a3d1db3efab2f816e41c98776/README.md#L63-L68)
([MIT-0](https://github.com/AmazonAppDev/ring-appstore-watchtower-sample/blob/b8f19f9b9f12142a3d1db3efab2f816e41c98776/LICENSE)) illustrates account linking with a deployed
callback endpoint, signed webhook handling and user revocation. Its
[stream and token lifecycle](https://github.com/AmazonAppDev/ring-appstore-watchtower-sample/blob/b8f19f9b9f12142a3d1db3efab2f816e41c98776/docs/how-it-works.md#L131-L171)
shows WHEP, explicit session teardown, limits by power source, bounded
rate-limit handling and **rotating refresh tokens**. Its
[WebRTC offer](https://github.com/AmazonAppDev/ring-appstore-watchtower-sample/blob/b8f19f9b9f12142a3d1db3efab2f816e41c98776/frontend/src/webrtc.js#L7-L34) receives audio
and video. It does not demonstrate returning microphone audio.

A vendor callback cannot target a tailnet-only host from the public internet.
Do not expose the recorder or forward its ports. First confirm the
[developer program](https://developer.amazon.com/docs/ring/get-started.html),
eligible region, account, plan, quota, consent, data retention and callback
requirements. If an internet-facing component is required, evaluate a
separate minimal authenticated event receiver. Reject the integration path
if it cannot meet the security or cost constraints.

[Home Assistant](https://github.com/home-assistant/home-assistant.io/blob/f13a3239a595f3f7d1695ea6dc3b482a1b4d3e29/source/_integrations/ring.markdown#L60-L76)
documents two-way audio under specific conditions and
[a subscription for last recording](https://github.com/home-assistant/home-assistant.io/blob/f13a3239a595f3f7d1695ea6dc3b482a1b4d3e29/source/_integrations/ring.markdown#L250-L254).
The unofficial [Python client](https://github.com/python-ring-doorbell/python-ring-doorbell/blob/33bbd53a10238b34b4446d73017b9fbf1283ea2e/pyproject.toml#L1-L8)
(LGPL-3.0-or-later) illustrates [refresh coordination](https://github.com/python-ring-doorbell/python-ring-doorbell/blob/33bbd53a10238b34b4446d73017b9fbf1283ea2e/ring_doorbell/auth.py#L142-L166).
The [MIT Node client](https://github.com/dgreif/ring/blob/41317d7aee688cba933a71abf269053681882779/packages/ring-client-api/package.json#L73-L80)
has [a local live capture helper](https://github.com/dgreif/ring/blob/41317d7aee688cba933a71abf269053681882779/packages/ring-client-api/ring-camera.ts#L679-L695).
Measure the device limit separately from the helper's default duration.
Neither client establishes access for a specific doorbell or account.

A [legacy doorbell bridge report](https://github.com/koush/scrypted/issues/2120#issuecomment-7632007198)
describes buffered audio arriving before the first video keyframe.
Qualify signaling, track selection and startup latency at the receiver.
The [loopback test](../benchmarks/recording.md#camera-input-and-recovery) covers
RTSP negotiation. Test WebRTC separately. Keep microphone access and
talkback off unless enabled for a specific authorized use.

### Google Nest

Expect moderate maintenance for quotas, token expiry and revocation on
the supported API. Local video discovery, paid history access and
indefinite streaming are unconfirmed.

[Google's SDM API description](https://github.com/googleapis/google-api-go-client/blob/e0f566e061fdf8ff5063e01b4aee31e142d91ab1/smartdevicemanagement/v1/smartdevicemanagement-api.json#L112-L135)
exposes authenticated device commands. The [Device Access program](https://developers.google.com/nest/device-access)
and advertised traits determine eligibility. [Home Assistant's enrollment guide](https://github.com/home-assistant/home-assistant.io/blob/f13a3239a595f3f7d1695ea6dc3b482a1b4d3e29/source/_integrations/nest.markdown#L22-L26)
documents a US$5 registration fee. Confirm current pricing, account
eligibility and any Google Cloud billing for event delivery before enrolling.
Review the [OAuth testing-mode expiry](https://github.com/home-assistant/home-assistant.io/blob/f13a3239a595f3f7d1695ea6dc3b482a1b4d3e29/source/_integrations/nest.markdown#L108-L114)
and the [Pub/Sub setup](https://github.com/home-assistant/home-assistant.io/blob/f13a3239a595f3f7d1695ea6dc3b482a1b4d3e29/source/_integrations/nest.markdown#L179-L211).

The [device matrix](https://github.com/home-assistant/home-assistant.io/blob/f13a3239a595f3f7d1695ea6dc3b482a1b4d3e29/source/_integrations/nest.markdown#L311-L336)
places the battery model on WebRTC with motion and person events.
The [Apache-2.0 SDM client](https://github.com/allenporter/python-google-nest-sdm/blob/b4f6f79b3ce4508fff9f09fbd0f9026c277b0ca4/LICENSE) implements
[generate](https://github.com/allenporter/python-google-nest-sdm/blob/b4f6f79b3ce4508fff9f09fbd0f9026c277b0ca4/google_nest_sdm/camera_traits.py#L264-L290),
[expiry, extension and stop](https://github.com/allenporter/python-google-nest-sdm/blob/b4f6f79b3ce4508fff9f09fbd0f9026c277b0ca4/google_nest_sdm/camera_traits.py#L169-L201).
Consume the returned expiry, explicitly close a session and handle refusal
to extend. Confirm actual power, wake behavior, event payloads and clip
rights. A direct WebRTC media path can still depend on Google signaling.

## Media handoff by protocol

Choose the [recorder input](inputs.md#picture-and-packet-inputs) that
preserves the source timestamps and picture boundaries. The
[loss experiments](../benchmarks/recording.md#camera-input-and-recovery) show which errors the
receiver can detect after handoff.

| Available media | Handoff and checks |
| --- | --- |
| RTSP over TCP | Select the video track. Preserve H.264 RTP when available. Check whether reconnects reset the clock or hide loss. |
| Complete pictures from a live session or clip | Forward H.264 or HEVC access units with their original timestamps. Exclude cached previews. Check the first genuine picture against the event start. |
| WebRTC | A separate client must handle signaling, session security and repair. Forward only a supported ordered video track and preserve renewal gaps. |
| File export | Confirm the app returns an original video file. A share link alone cannot be imported. Keep each [offline import](clip-import.md) separate from live coverage. |

## Integration checklist

1. Keep the recorder isolated from vendor accounts. Adapters should
   deliver only validated media over the private Unix socket. Protect secrets
   in a separate local identity. Treat stream descriptors and WebRTC session
   data as secrets. No subscription changes or live enrollment in CI.
2. Associate each session with a source identifier, media clock, uncertainty
   and independently justified time origin. Keep device time, event time and
   receipt time separate. Handle wrap, reboot, drift and late clips before
   merging epochs. Quarantine ambiguous timing. An event timestamp alone
   cannot support a claim of continuous recording.
3. [Loopback session tests](../benchmarks/test_sessions.py) exercise denied and
   exhausted sessions, duplicate and late events, failed renewal, access
   revocation and recovery. For physical tests, stage events with consent.
   Measure event count, first decodable picture, retained lead-in, verified
   end, picture loss, power use and effects on the manufacturer's app.
   Repeat after software, firmware or account permissions change.
4. The [timed recorder input](inputs.md#source-clocks) accepts a validated
   mapping from the producer. The [VM transport studies](../benchmarks/recording.md#camera-input-and-recovery)
   used synthetic peers. An RTP sender report can map a packet clock to
   the sender's wall clock. Check that the sender timestamps actual exposure,
   measure delay and drift, and detect resets before trusting that mapping.
   No provider authenticated these tests.

No upstream implementation is bundled by this research. A source license
and permission to use a vendor service are separate decisions. Recheck
upstream terms and support documentation before integration. The developer
portal links are follow-up references. This snapshot relies on the pinned
public code and project documentation where portal access was unavailable.

[All guides](README.md) · [Source formats and clocks](inputs.md) · [Direct streaming](direct.md)
