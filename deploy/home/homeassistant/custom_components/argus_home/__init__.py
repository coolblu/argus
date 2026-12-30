from homeassistant.components.camera.const import StreamType
from homeassistant.components.camera.helper import get_camera_from_entity_id
from homeassistant.const import EVENT_HOMEASSISTANT_STOP
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers import entity_registry

from .bridge import Bridge, describe

DOMAIN = "argus_home"


def selection(hass, entry):
    def features(entity_id):
        try:
            camera = get_camera_from_entity_id(hass, entity_id)
            if StreamType.WEB_RTC in camera.camera_capabilities.frontend_stream_types:
                channel = camera.async_get_webrtc_client_configuration().data_channel
                return True, channel == "dataSendChannel"
        except HomeAssistantError:
            pass
        return False, False

    return describe(entry, hass.states.get(entry.entity_id), features)


async def async_setup_entry(hass, entry):
    registry = entity_registry.async_get(hass)

    def inventory():
        records = []
        for key in entry.data["devices"]:
            device = registry.async_get(key)
            if device and device.id == key and (item := selection(hass, device)):
                records.append((item, device.entity_id))
        return records

    bridge = Bridge(inventory, lambda name: get_camera_from_entity_id(hass, name))
    await bridge.start(hass.config.path("argus"))

    async def stop(_event):
        await bridge.close()

    entry.async_on_unload(hass.bus.async_listen_once(EVENT_HOMEASSISTANT_STOP, stop))
    entry.runtime_data = bridge
    return True


async def async_unload_entry(hass, entry):
    await entry.runtime_data.close()
    return True
