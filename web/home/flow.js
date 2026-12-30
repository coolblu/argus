const sources = {
  eufy: "https://service.eufy.com/article-description/Download-and-Delete-Videos-via-eufy-App",
  vivint: "https://support.vivint.com/article/Smart-Home-App-Save-Clip?language=en_US",
  nest: "https://support.google.com/googlehome/answer/9207572",
  ring: "https://ring.com/support/articles/6shp7/managing-your-ring-videos",
  nas: "https://service.eufy.com/article-description/Device-NAS-RTSP-Configuration-Guide",
  scrypted: "https://docs.scrypted.app/add-camera.html",
  ringMqtt: "https://github.com/tsightler/ring-mqtt/wiki/Video-Streaming",
  google: "https://developers.google.com/nest/device-access/project/create",
  googleDevices: "https://developers.google.com/nest/device-access/supported-devices",
  playback: "https://support.vivint.com/s/article/Playback-Can-t-Access-Playback",
  go2rtc: "https://github.com/AlexxIT/go2rtc#module-rtsp",
}

export function importSteps(t, brand, app = brand) {
  const key = "files" + app[0].toUpperCase() + app.slice(1)
  const title = brand[0].toUpperCase() + brand.slice(1)
  const options = brand === "nest" ? ["nest", "classic", "homeWeb"] : brand === "ring" ? ["ring", "webRing"] : []
  const apps = options.map(value => ({ value, name: t["use" + value[0].toUpperCase() + value.slice(1)] }))
  return { text: t[key], help: t["missing" + title], guide: sources[brand], apps }
}

export function routes(t, name, brand, step, editing) {
  const option = (next, glyph, title, hint) => ({ next, glyph, title, hint })
  const files = option("files", "upload", t.tryFiles, t.notLive)
  const bridge = option("bridge", "link", t.haveBridge, "go2rtc · Scrypted · RTSP")
  const live = option("bridge", "signal", t.liveOption, t.liveHint)
  const use = (app, next = "files") => option(next, "upload", t["use" + app], t["use" + app + "Hint"])
  const other = option("shared", "link", t.otherBridge, t.otherBridgeHint)
  const options = {
    eufy: [option("eufy", "video", t.checkEufy, t.checkEufyHint), use("Eufy"), bridge],
    vivint: [use("Vivint"), option("direct", "video", t.haveDirect, t.haveDirectHint), bridge],
    nest: [live, use("Nest"), use("Classic", "classic"), use("HomeWeb", "homeWeb")],
    ring: [live, use("Ring"), use("WebRing", "webRing")],
    other: [option("direct", "video", t.haveDirect, t.haveDirectHint), use("Other"), bridge],
  }
  const fallback = editing ? [] : [files]
  const help = t["bridge" + brand[0].toUpperCase() + brand.slice(1) + "Help"]
  const cloud = ["nest", "ring"].includes(brand)
  if (step === "start") {
    const choices = options[brand].filter(o => !editing || o.glyph !== "upload")
    if (editing && editing.method !== "files") choices.push(option("disconnect", "box", t.sourceChanged, t.removeInfo))
    return {
      title: name, product: true,
      info: t["onboard" + brand[0].toUpperCase() + brand.slice(1)],
      choices,
    }
  }
  if (step === "eufy") return {
    title: t.answerEufy,
    choices: [
      option("solo", "video", t.solo, t.soloHint),
      option("station", "storage", t.station, t.stationHint),
      option("unknown", "help", t.unknown, t.unknownHint),
    ],
    note: t.sleeping,
  }
  if (step === "bridge") {
    const choices = [option("go", "box", "go2rtc", t.goPick)]
    if (brand === "ring") choices.push(option("mqtt", "signal", "ring-mqtt", t.ringMqttHint))
    if (cloud) choices.push(option("scrypted", "box", "Scrypted", brand === "ring" ? t.ringPlugin : t.nestPlugin))
    choices.push(other, option("learn", "help", t.needBridge, t.needBridgeHint))
    return { title: t.bridgeChoice, info: t.bridgeHelp, choices, help }
  }
  if (step === "learn") {
    const key = brand === "nest" ? "Nest" : brand === "ring" ? "Ring" : "Other"
    return {
      title: t.liveOption,
      info: t["noBridge" + key],
      note: t["live" + key],
      links: cloud ? [["Scrypted", sources.scrypted], brand === "ring" ?
        ["ring-mqtt", sources.ringMqtt] : ["Google Device Access", sources.google]] : [],
      choices: editing ? [] : cloud ? options[brand].filter(o => o.glyph === "upload") : fallback,
    }
  }
  if (step === "missing") return {
    title: t.noStream, info: brand === "vivint" ? t.noVivint : t.noDirect,
    guide: brand === "vivint" ? sources.playback : brand === "eufy" ? sources.nas : null, choices: [...fallback, bridge],
  }
  if (step === "scrypted" && cloud) return {
    title: "Scrypted",
    steps: [brand === "ring" ? t.chooseRing : t.chooseNest, t.copyShared, t.checkShared],
    note: t.onDemand, guide: sources.scrypted, method: "bridge",
  }
  if (step === "go") return {
    title: "go2rtc", info: t.goDetails, picker: true, guide: sources.go2rtc,
  }
  if (step === "mqtt") return {
    title: "ring-mqtt", info: t.ringTip, guide: sources.ringMqtt, note: t.ringRest, method: "bridge",
  }
  if (step === "shared") return {
    title: t.otherBridge, info: t["bridge" + brand[0].toUpperCase() + brand.slice(1)],
    guide: brand === "nest" ? sources.googleDevices : null, help, method: "bridge",
  }
  if (brand === "eufy" && ["solo", "station", "unknown"].includes(step)) return {
    title: t.checkEufy,
    steps: [t.directSteps, t[step + "Steps"], t.copyEufy],
    help: step === "station" ? t.stationCheck : t.soloCheck,
    guide: sources.nas, method: "direct", modes: true,
  }
  if (step === "direct") return {
    title: t.direct,
    steps: brand === "vivint" ? [t.vivintFirst, t.vivintSecond] : [t.directOther],
    method: "direct",
  }
  throw Error("input")
}
