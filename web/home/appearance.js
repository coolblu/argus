const appearance = (() => {
  const key = "argus.appearance"
  const system = matchMedia("(prefers-color-scheme: dark)")
  const modes = ["system", "light", "dark"]
  const colors = {
    graphite: "", blue: "#3164dc", iris: "#6554cf",
    pine: "#167461", clay: "#b05327", berry: "#b43e61",
  }
  const hex = /^#[0-9a-f]{6}$/i
  const root = document.documentElement
  const chrome = document.querySelector('meta[name="theme-color"]')
  let mode = "system", accent = ""
  try {
    const saved = JSON.parse(localStorage.getItem(key))
    if (modes.includes(saved?.mode)) mode = saved.mode
    if (typeof saved?.accent === "string" && hex.test(saved.accent)) accent = saved.accent.toLowerCase()
  } catch {}

  function luminance(rgb) {
    return rgb.reduce((sum, channel, i) => {
      const c = channel / 255
      const linear = c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4
      return sum + linear * [.2126, .7152, .0722][i]
    }, 0)
  }

  function paint() {
    const dark = mode === "system" ? system.matches : mode === "dark"
    root.dataset.theme = dark ? "dark" : "light"
    const base = dark ? "#121315" : "#f8f8f9"
    if (!accent) {
      chrome.content = base
      for (const name of ["--solid", "--on-solid", "--accent", "--canvas"]) root.style.removeProperty(name)
      return
    }
    const channels = color => color.slice(1).match(/../g).map(pair => parseInt(pair, 16))
    const rgb = channels(accent)
    const canvas = channels(base).map((c, i) => Math.round(.975 * c + .025 * rgb[i]))
    chrome.content = "#" + canvas.map(c => c.toString(16).padStart(2, "0")).join("")
    root.style.setProperty("--canvas", chrome.content)
    root.style.setProperty("--solid", accent)
    root.style.setProperty("--on-solid", luminance(rgb) > .179 ? "#000" : "#fff")
    let ink = rgb
    while (dark ? luminance(ink) < .5 : luminance(ink) > .105) {
      ink = ink.map(c => Math.round(.85 * c + (dark ? .15 * 255 : 0)))
    }
    root.style.setProperty("--accent", `rgb(${ink.join(" ")})`)
  }

  function open({ dialog, t, icon }) {
    dialog(t.appearance, `<div class="appearance">
      <fieldset><legend>${t.colorMode}</legend>
        <div class="modes">${modes.map(value => `<label>
          <input type="radio" name="theme-mode" value="${value}">
          <span class="preview ${value}" aria-hidden="true"></span>${t[value]}
        </label>`).join("")}</div>
      </fieldset>
      <fieldset><legend>${t.accentColor}</legend>
        <div class="swatches">${Object.entries(colors).map(([name, color]) => `
          <label title="${t[name]}"><input type="radio" name="theme-accent" aria-label="${t[name]}" value="${color}">
            <span>${icon("check")}</span></label>`).join("")}
        </div>
      </fieldset>
      <div class="custom-color">
        <label><input id="customColor" type="color">${t.custom}</label>
        <input id="hexColor" type="text" autocomplete="off" autocapitalize="characters" spellcheck="false"
          maxlength="7" aria-label="${t.hexColor}" aria-describedby="colorHelp">
      </div>
      <small id="colorHelp" hidden>${t.hexHint}</small>
      <div class="row"><small>${t.appearanceLocal}</small><button type="button" class="link" id="resetTheme">${t.reset}</button></div>
    </div>`)
    const form = document.querySelector(".appearance")
    const picker = form.querySelector("#customColor")
    const field = form.querySelector("#hexColor")
    const help = form.querySelector("#colorHelp")
    for (const input of form.querySelectorAll("[name=theme-accent]")) {
      if (input.value) input.nextElementSibling.style.backgroundColor = input.value
    }

    function sync() {
      for (const input of form.querySelectorAll("[type=radio]")) {
        input.checked = input.value === (input.name === "theme-mode" ? mode : accent)
      }
      picker.value = accent || "#242528"
      if (document.activeElement !== field) field.value = picker.value.toUpperCase()
      field.removeAttribute("aria-invalid")
      help.hidden = true
    }
    function save() {
      try { localStorage.setItem(key, JSON.stringify({mode, accent})) } catch {}
    }

    function apply(persist = true) {
      paint()
      sync()
      if (persist) save()
    }

    form.oninput = ({target}) => {
      if (target.name === "theme-mode") mode = target.value
      else if (target.name === "theme-accent" || target === picker) accent = target.value
      else if (target === field) {
        const value = "#" + field.value.replace(/^#/, "")
        if (!hex.test(value)) return
        accent = value.toLowerCase()
      } else return
      apply(target !== picker)
    }
    picker.onchange = save
    field.onblur = () => {
      if (hex.test("#" + field.value.replace(/^#/, ""))) sync()
      else {
        field.setAttribute("aria-invalid", "true")
        help.hidden = false
      }
    }
    form.querySelector("#resetTheme").onclick = () => {
      mode = "system"
      accent = ""
      apply()
    }
    sync()
  }

  paint()
  system.addEventListener("change", () => { if (mode === "system") paint() })
  return { open }
})()
