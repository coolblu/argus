import asyncio
import json
from pathlib import Path
import sys
from types import SimpleNamespace
from unittest.mock import patch

COMPONENTS = Path(__file__).resolve().parents[3] / "deploy/home/homeassistant/custom_components"


class Flow:
    def __init_subclass__(cls, domain):
        assert domain == "argus_home"

    def async_show_form(self, **values):
        return values

    def async_create_entry(self, **values):
        return SimpleNamespace(**values, async_on_unload=self.unload.append)

    def _get_reconfigure_entry(self):
        return self.previous

    def async_update_reload_and_abort(self, previous, data):
        assert previous is self.previous
        return data


def modules(registry, camera):
    def lookup(hass, name):
        assert name in {"camera.nursery", "camera.renamed"}
        return camera
    return {
        "homeassistant": SimpleNamespace(config_entries=SimpleNamespace(ConfigFlow=Flow)),
        "homeassistant.components.camera.const": SimpleNamespace(StreamType=SimpleNamespace(WEB_RTC="webrtc")),
        "homeassistant.components.camera.helper": SimpleNamespace(get_camera_from_entity_id=lookup),
        "homeassistant.const": SimpleNamespace(EVENT_HOMEASSISTANT_STOP="stop"),
        "homeassistant.exceptions": SimpleNamespace(HomeAssistantError=RuntimeError),
        "homeassistant.helpers": SimpleNamespace(
            entity_registry=SimpleNamespace(async_get=lambda hass: registry),
            selector=SimpleNamespace(EntitySelectorConfig=dict, EntitySelector=lambda cfg: cfg)),
        "probatio": SimpleNamespace(Schema=lambda fields: fields, Optional=lambda key, default: key),
    }


async def exercise(app, mount):
    registers = {}
    states = {}
    def add(name, key, brand, unique_id, state="idle"):
        entry = SimpleNamespace(entity_id=name, platform=brand, unique_id=unique_id, id=key, disabled_by=None)
        registers[name] = entry
        states[name] = SimpleNamespace(state=state, attributes={"friendly_name": "Label " + key})
        return entry
    selected = add("camera.nursery", "selected", "nest", "one")
    add("camera.hall", "history", "ring", "back-last_recording")
    add("camera.porch", "unshared", "ring", "back-live_view")
    add("alarm_control_panel.entry", "hub", "vivint", "panel", "armed_home")
    add("binary_sensor.tamper", "tamper", "vivint", "case", "on")
    states["binary_sensor.tamper"].attributes["device_class"] = "tamper"
    add("camera.spare", "off", "vivint", "disabled").disabled_by = "user"
    def get(key):
        return registers.get(key) or next((r for r in registers.values() if r.id == key), None)
    registry = SimpleNamespace(entities=registers, async_get=get)
    camera = SimpleNamespace(
        camera_capabilities=SimpleNamespace(frontend_stream_types={"webrtc"}),
        async_get_webrtc_client_configuration=lambda: SimpleNamespace(data_channel="dataSendChannel"))
    directory = app.root / "connections"
    if mount:
        assert mount.name == "argus" and directory.samefile(mount)
    else:
        directory.mkdir(mode=0o700)
    def path(name):
        assert name == "argus"
        return str(mount or directory)
    stops = []
    def listen(event, callback):
        assert event == "stop"
        stops.append(callback)
        return lambda: stops.remove(callback)
    hass = SimpleNamespace(config=SimpleNamespace(path=path), states=states, bus=SimpleNamespace(async_listen_once=listen))
    with patch.dict(sys.modules, modules(registry, camera)), patch.object(sys, "path", [str(COMPONENTS), *sys.path]):
        import argus_home
        from argus_home.config_flow import ArgusFlow
        flow = ArgusFlow()
        flow.hass = hass
        flow.unload = []
        first = await flow.async_step_user()
        assert first["step_id"] == "user" and not first["errors"]
        choices = first["data_schema"]["devices"]
        assert choices["multiple"] and set(choices["include_entities"]) == {
            "camera.nursery", "camera.porch", "alarm_control_panel.entry"}
        assert (await flow.async_step_user({})).data["devices"] == []
        for name in ["camera.hall", "camera.gone", "binary_sensor.tamper", "camera.spare"]:
            denied = await flow.async_step_user({"devices": [name]})
            assert denied["errors"]["base"] == "unsupported"
        entry = await flow.async_step_user({"devices": ["camera.nursery", "alarm_control_panel.entry", "camera.nursery"]})
        assert entry.data == {"devices": ["selected", "hub"]}
        flow.previous = entry
        with app.serve():
            assert await argus_home.async_setup_entry(hass, entry)
            assert len(stops) == 1
            async def devices():
                raw = await asyncio.to_thread(app.request, "/api/connections")
                assert b"armed_home" not in raw and b"Label unshared" not in raw
                return json.loads(raw)["devices"]
            try:
                rows = await devices()
                assert [r["name"] for r in rows] == ["Label selected", "Label hub"]
                assert rows[0]["live"] and rows[0]["data_channel"]
                assert not rows[1]["live"] and rows[1]["kind"] == "hub" and rows[1]["state"] == "available"
                registers["camera.renamed"] = registers.pop("camera.nursery")
                states["camera.renamed"] = states.pop("camera.nursery")
                selected.entity_id = "camera.renamed"
                add("camera.nursery", "replacement", "nest", "second")
                assert await devices() == rows
                camera.camera_capabilities.frontend_stream_types.clear()
                assert not (await devices())[0]["live"]
                registers.pop("camera.renamed")
                assert await devices() == rows[1:]
                assert (await flow.async_step_reconfigure())["step_id"] == "reconfigure"
                assert await flow.async_step_reconfigure({"devices": []}) == {"devices": []}
            finally:
                assert await argus_home.async_unload_entry(hass, entry)
                for callback in flow.unload:
                    callback()
            assert not stops and not app.home()["linked"]


def connector_sharing(app):
    asyncio.run(exercise(app, None))
