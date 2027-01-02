# Argus Home provider experiment

**Lab only.** The private Tailscale service does not open this connector,
even when a local socket exists. Use [Find cameras](home.md#start-with-one-camera)
or a published stream from another device. The [Ring connection](home.md#connect-ring)
is a separate feature of the private service. This experiment never
installs a provider, signs in to a vendor or alters an alarm. A remote bridge can
use other software, including FFmpeg. Its dependencies are unverified.

[Home Assistant OS and Container include FFmpeg](https://www.home-assistant.io/integrations/ffmpeg/).
Running that stack on the recorder conflicts with a native-only host.
The component below documents a possible provider interface for offline
testing. Do not install it on the recorder. The tests exercise synthetic
interfaces without Home Assistant, vendor accounts or private footage.

## In the app

These screens apply only to a connected loopback lab. The production
brand guides offer local feeds, external bridges, optional Ring setup and device notes.

1. In Argus, choose **Devices → Add device** and the brand. A connected
   household can open the list of shared devices immediately. Otherwise
   choose a model or **Other or unsure** and review the available paths.
2. Choose **Link through Home Assistant**. The brand button opens the
   relevant integration in Home Assistant. The household needs access to
   that installation. Complete any provider consent there. Argus does
   not collect provider passwords or account sessions.
3. Choose **Already linked? Choose devices**, open **Reconfigure** for
   Argus Home and select only the devices the household may see. Save
   and return to Argus. Choose **Check again** if the browser stayed open
   in a second window. There is no background network scan.
4. Check names and status on **Devices**. Compare a short view with a
   recent, naturally changing scene in the original app. Do not trigger
   the alarm or change monitoring to test it. Treat unavailable readings
   and missing footage as unknown. A motion signal is not video.
5. To revoke access, deselect the device in the same sharing screen.
   Saving an empty selection unshares all devices. Reload or refresh
   Argus. This does not delete local recordings or change vendor setup.
   A device with a new registry identity requires a new selection.

The direct links use [My Home Assistant redirects](https://github.com/home-assistant/my.home-assistant.io/blob/main/redirect.json)
and contain only the integration domain. If the browser has no instance
selected, open the correct private Home Assistant instance and use
**Settings → Devices & services**. No public access to Argus is needed.

## Which connection fits?

| Brand | Provider and prerequisites | What to verify |
| --- | --- | --- |
| eufy | The suggested [community integration](https://github.com/mega-yfue/ha-eufy-sdk) uses a [separate bridge](https://github.com/mega-yfue/ha-eufy-sdk-bridge). The picker also recognizes existing `eufy_security` entries. | Check the product label for T8170 / SoloCam S340 and verify each lens. The app's HomeBase branding does not establish pairing or storage location. Do not assume NAS or continuous video. A [wake-up delay](https://github.com/mega-yfue/ha-eufy-sdk-bridge/issues/99) or cached image can be misleading. |
| Vivint | The [community integration](https://github.com/natekspencer/ha-vivint) can supply camera entities and sensor readings. Video may need a supported Home Assistant WebRTC provider. | Argus reads hub availability, contact, motion and safety states. The [sensor adapter](https://github.com/natekspencer/ha-vivint/blob/main/custom_components/vivint/binary_sensor.py) can classify glass break as generic safety. Avoid inferring the model from that class. Check playback rights separately. |
| Ring | Use the built-in [Ring integration](https://www.home-assistant.io/integrations/ring/). Only its [live entity](https://github.com/home-assistant/core/blob/2026.12.4/homeassistant/components/ring/camera.py) is eligible. | A saved event is not a live feed. Check Live View first. Subscription-dependent history is separate. Keep viewing on demand even on a wired doorbell. |
| Nest | Use the built-in [Nest integration](https://www.home-assistant.io/integrations/nest/). Google requires a [Device Access project](https://developers.google.com/nest/device-access/project/create), account consent and registration. | Verify current connectivity in Google Home and whether the battery model is plugged in. It uses a [time-limited WebRTC session](https://developers.google.com/nest/device-access/api/camera-battery). A previous contact date cannot confirm current access. |

Home Assistant's built-in integrations and community extensions have
different maintenance and permission models. A community provider can
stop working after a vendor change or require reauthorization. Some
providers, including Vivint integrations, can themselves control equipment.
Review those permissions separately. The Argus connector offers no control
operation and never invokes an alarm service. It cannot narrow permissions
already granted to other software. Keep professional monitoring and
existing recorders independent.

## Administrator setup

Review the [component](../deploy/home/homeassistant/custom_components/argus_home)
and its providers before any installation. The target API is Home
Assistant Core [2026.12.4](https://github.com/home-assistant/core/releases/tag/2026.12.4).
The component uses Home Assistant's own selector, registry, configuration
flow and [camera WebRTC API](https://github.com/home-assistant/core/blob/2026.12.4/homeassistant/components/camera/entity.py).
Its configuration form uses the [schema package included with Core](https://github.com/home-assistant/core/blob/2026.12.4/pyproject.toml#L91).
The component manifest has no additional Python requirements. This is an
experimental connection. The repository tests simulate the Home Assistant
boundary and exercise the actual Argus component, socket and API. They
do not commission an account or establish physical device support.

The [isolated test](ci.md#verify-a-mapped-connector) maps a disposable
`connections` directory to the provider's test path. Use an empty
owner-only directory and synthetic fixtures. Both processes must use
the same numeric user. Argus checks the socket type, mode 0600, owner
and peer UID. The test application accepts loopback only. Never forward
the lab or expose the private recorder directory to provider software.

## Boundaries

The connector lists up to 128 explicitly selected supported entities.
It resolves registry IDs on every request. Unsupported platforms, disabled
entries, lock controls, previous Ring recordings and alarm arming states
are not shared. Argus receives a local reference, name, category, status
and live capabilities. Vendor identifiers and raw attributes stay outside
the response. Listing devices never opens a video stream.

Only a deliberate **Live view** request negotiates video. The maximum
is one linked viewer per camera and four concurrent linked views.
The browser requests receive-only media and displays muted video.
It never requests a microphone. The setup phase times out after
24 seconds and playback is capped at 30 seconds. The bridge caps the
whole interaction at 42 seconds. Leaving the view stops the offer and
requests session closure. A view can wake a device or consume battery.

Signaling passes through the private socket. The browser can connect
directly to a provider for media, so Tailscale HTTPS access to Argus alone
does not guarantee video delivery. This path supplies no ICE relay or
vendor credentials to the browser. Connectivity, a provider's candidate
handling, codec support and network topology can prevent a picture.
A camera without WebRTC stays status-only. No linked view is recorded.
Use a verified compatible local feed for recording.
