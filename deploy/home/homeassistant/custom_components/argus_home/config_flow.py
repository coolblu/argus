import probatio

from homeassistant import config_entries
from homeassistant.helpers import entity_registry, selector

from . import DOMAIN
from .bridge import describe


class ArgusFlow(config_entries.ConfigFlow, domain=DOMAIN):
    async def async_step_user(self, user_input=None):
        return self.form(user_input, None)

    async def async_step_reconfigure(self, user_input=None):
        return self.form(user_input, self._get_reconfigure_entry())

    def form(self, user_input, previous):
        registry = entity_registry.async_get(self.hass)
        eligible = {
            entry.entity_id: entry for entry in registry.entities.values()
            if describe(entry, self.hass.states.get(entry.entity_id))
        }
        errors = {}
        if user_input is not None:
            ids = list(dict.fromkeys(user_input.get("devices", [])))
            if len(ids) <= 128 and all(name in eligible for name in ids):
                data = {"devices": [eligible[name].id for name in ids]}
                if previous:
                    return self.async_update_reload_and_abort(previous, data=data)
                return self.async_create_entry(title="Argus Home", data=data)
            errors["base"] = "unsupported"
        fields = {}
        if eligible:
            saved = set(previous.data["devices"]) if previous else set()
            chosen = [name for name, entry in eligible.items() if entry.id in saved]
            pick = selector.EntitySelectorConfig(include_entities=list(eligible), multiple=True)
            fields[probatio.Optional("devices", default=chosen)] = selector.EntitySelector(pick)
        return self.async_show_form(step_id="reconfigure" if previous else "user",
                                    data_schema=probatio.Schema(fields), errors=errors)
