import { routes, importSteps } from "/flow.js"
import { byDay, timeline, rail, readRecordingPage, readDay, playDay } from "/timeline.js"
import { videos } from "/zip.js"
import { alertSettings, updateAlerts, renewAlerts } from "/alerts.js"
import { strings } from "/text.js"
import { attachViewer, liveScreen, playSequence } from "/live.js"

const $ = selector => document.querySelector(selector)
const content = $("#content")
const panel = $("#panel")
const pages = ["cameras", "recordings", "devices", "storage"]
let admin = false
let pins = new Set()
let query = ""
let shared = []
let linkIssue = false
let linkTime = 0
let bridgeCatalog
let disposePage
let displayed = ""
try {
  admin = sessionStorage.getItem("argus.admin") === "on"
  const saved = JSON.parse(sessionStorage.getItem("argus.pins") || localStorage.getItem("argus.pins") || "[]")
  if (Array.isArray(saved)) pins = new Set(saved.filter(id => Number.isSafeInteger(id) || /^x[0-9a-f]{32}$/.test(id)).slice(-192))
} catch {}
const visiblePages = () => home && admin ? [...pages, "admin"] : pages
const brands = { eufy: "eufy", vivint: "Vivint", nest: "Google Nest", ring: "Ring" }
const GiB = 1024 ** 3
const end = 9000000000000
const h = value => String(value).replaceAll("&", "&amp;").replaceAll("<", "&lt;")
  .replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&#39;")
const icon = name => `<svg class="i" aria-hidden="true"><use href="#i-${name}"/></svg>`
const device = brand => `<svg class="device" viewBox="0 0 260 174" aria-hidden="true"><use href="#${brand}" width="260" height="174"/></svg>`
const localDate = n => new Date(n).toLocaleDateString(language, { month: "short", day: "numeric", year: "numeric" })
const localTime = n => new Date(n).toLocaleTimeString(language, { hour: "numeric", minute: "2-digit", second: "2-digit" })
const stamp = n => `${localDate(n)} · ${localTime(n)}`
const count = n => `${n.toLocaleString(language)} ${n === 1 ? t.clip : t.clips}`
const camera = id => home.cameras.find(c => c.id === Number(id))
const extraCameras = () => shared.filter(c => c.kind === "camera" || c.kind === "doorbell")
const shown = id => String(id).startsWith("x") ? shared.find(c => c.id === id) : camera(id)
const brandName = brand => brands[brand] || t.other
const active = job => Boolean(job && !["finished", "error"].includes(job.phase))
const error = e => t["err_" + e.message] || (e.message === "forbidden" ? t.forbidden : t.err_unknown)
const endpoint = id => `/api/cameras/${id}`
const page = () => visiblePages().includes(location.hash.slice(1)) ? location.hash.slice(1) : "cameras"
const delay = ms => new Promise(resolve => setTimeout(resolve, ms))

function languageChoice() {
  try {
    const saved = localStorage.getItem("argus-home-lang")
    if (saved === "vi" || saved === "en") return saved
  } catch {}
  return navigator.language.startsWith("vi") ? "vi" : "en"
}

let language = languageChoice()
let t = strings(language)
let clean, liveSession, home, timer, noticeTimer, stream, viewer, liveCamera, lastFocus, viewHandle
let locked = false
let loading = 0
let dialogRevision = 0
let cameraFilter = 0
let dateFilter = ""
let listRevision = 0
let clips = []
let previous = ""
let uploading, testing, handoff
const setupKey = "argus-steps"

function remember(steps) {
  try {
    if (steps) sessionStorage.setItem(setupKey, steps.join("/"))
    else sessionStorage.removeItem(setupKey)
  } catch {}
}

function resumeSetup() {
  let brandToLink
  try {
    brandToLink = sessionStorage.getItem("argus.connect")
    sessionStorage.removeItem("argus.connect")
  } catch {}
  if (brandToLink && Object.hasOwn(brands,brandToLink)) return toolsForDevice("resume",brandToLink)
  let saved
  try { saved = sessionStorage.getItem(setupKey) } catch {}
  if (!saved) return
  const [brand, ...path] = saved.split("/")
  remember()
  if (!Object.hasOwn(brands, brand) && brand !== "other") return
  if (!path.length || path.length > 8 || path[0] !== "start") return
  for (let i = 1; i < path.length; i++) {
    if (["files", "webRing", "classic", "homeWeb"].includes(path[i - 1])) return
    const route = routes(t, brandName(brand), brand, path[i - 1])
    if (route.choices?.some(c => c.next === path[i])) continue
    if (route.method === "direct" && path[i] === "missing") continue
    if (route.method && path[i] === "files") continue
    if (route.picker && path[i] === "shared") continue
    return
  }
  setup(brand, null, path)
}

function expired() {
  listRevision++
  loading++
  clearTimeout(timer)
  disposePage?.()
  disposePage = null
  displayed = ""
  admin = false
  try { sessionStorage.removeItem("argus.admin") } catch {}
  query = ""
  home = undefined
  shared = []
  linkIssue = false
  linkTime = 0
  bridgeCatalog = null
  previous = ""
  header()
  clips = []
  cameraFilter = 0
  dateFilter = ""
  uploading?.abort()
  close()
  $("#notice").hidden = true
  $("#notice").textContent = ""
  $("#offline").hidden = false
  $("#offline").textContent = t.forbidden
  content.innerHTML = btn("reload", t.retry, "link")
  schedule(5000, true)
  return Error("forbidden")
}

function size(n) {
  const i = n > 0 ? Math.min(Math.floor(Math.log2(n) / 10), 5) : 0
  const digits = n && n / 1024 ** i < 10 ? 2 : 1
  return `${(n / 1024 ** i).toLocaleString(language, { maximumFractionDigits: digits })} ${["B", "KiB", "MiB", "GiB", "TiB", "PiB"][i]}`
}

function elapsed(ticks) {
  const sec = Math.round(ticks / 90000)
  if (!ticks) return "0:00"
  if (sec < 1) return `${(ticks / 90000).toFixed(2)} ${t.seconds}`
  return `${Math.floor(sec / 60)}:${String(sec % 60).padStart(2, "0")}`
}

function btn(action, label, glyph, css = "btn", id = "") {
  return `<button type="button" class="${css}" data-do="${action}" data-id="${id}">${glyph ? icon(glyph) : ""}<span>${label}</span></button>`
}

function square(action, label, glyph, id = "") {
  return `<button type="button" class="square" data-do="${action}" data-id="${id}" aria-label="${h(label)}" title="${h(label)}">${icon(glyph)}</button>`
}

function primary(action, label, glyph, id) {
  return btn(action, label, glyph, "btn primary", id)
}

function showNotice(text) {
  clearTimeout(noticeTimer)
  const node = $("#notice")
  node.textContent = text
  node.hidden = false
  noticeTimer = setTimeout(() => { node.hidden = true }, 4000)
}

function showError(e) {
  if (!panel.open) return showNotice(error(e))
  const node = $("#problem")
  node.hidden = false
  node.textContent = error(e)
  node.scrollIntoView({ block: "nearest" })
}

async function request(url, body, method = body === undefined ? "GET" : "POST", signal, video = false) {
  const opts = { method, credentials: "omit", cache: "no-store", redirect: "error", signal }
  if (method !== "GET") {
    opts.headers = { "X-Argus": "1", "Content-Type": "application/json" }
    if (video) opts.headers.Accept = "video/mp4"
    if (body !== undefined) opts.body = JSON.stringify(body)
  }
  if (method === "GET" && AbortSignal.timeout) {
    if (!signal) opts.signal = AbortSignal.timeout(10000)
    else if (AbortSignal.any) opts.signal = AbortSignal.any([signal, AbortSignal.timeout(10000)])
  }
  const r = await fetch(url, opts)
  if (r.status === 403) {
    if (r.headers.get("content-type")?.includes("application/json")) {
      const problem = await r.json()
      if (["drive_owner", "ring_owner", "vivint_owner", "eufy_owner"].includes(problem.error)) throw Error(problem.error)
    }
    throw expired()
  }
  if (r.status === 204 || r.status === 202) return
  if (video && r.ok && r.headers.get("content-type") === "video/mp4") return r
  const result = await r.json()
  if (!r.ok) throw Error(result.error)
  return result
}

function busy(on) {
  locked = on
  panel.querySelectorAll("form").forEach(form => { form.inert = on })
  panel.setAttribute("aria-busy", String(on))
}

async function task(work) {
  if (locked) return
  busy(true)
  if ($("#problem")) $("#problem").hidden = true
  try {
    await work()
  } catch (e) {
    if (e.message !== "forbidden") showError(e)
  } finally {
    busy(false)
  }
}

function endView() {
  const job = home?.jobs[liveCamera]
  if (!viewHandle || (!job?.watch && !job?.live) || job.session !== liveSession || !active(job) || job.phase === "stopping") return
  leaveView(liveCamera,liveSession,viewHandle)
  liveSession = null
  viewHandle = null
}

function leaveView(id,session,viewer) {
  const url = endpoint(id) + "/stop"
  const options = {
    method: "POST", credentials: "omit", keepalive: true, redirect: "error",
    headers: { "X-Argus": "1", "Content-Type": "application/json" },
    body: JSON.stringify({ session, viewer }),
  }
  fetch(url, options).then(r => {
    if (!r.ok && r.status !== 409) showNotice(t.err_stream)
    if (!document.hidden) refresh()
  }).catch(() => showNotice(t.offline))
}

function release() {
  endView()
  testing?.abort()
  handoff = null
  dialogRevision++
  if (clean) clean()
  clean = null
  stream?.abort()
  stream = null
  viewer = null
  liveCamera = null
  liveSession = null
  viewHandle = null
  const v = $("dialog video")
  if (v) {
    v.pause()
    v.removeAttribute("src")
    v.load()
  }
  panel.replaceChildren()
}

function close() {
  remember()
  if (!panel.open) return
  release()
  panel.close()
  if (lastFocus?.isConnected) lastFocus.focus({ preventScroll: true })
  else content.focus({ preventScroll: true })
}

function dialog(label, html, options = {}) {
  if (!panel.open) lastFocus = document.activeElement
  $("#notice").hidden = true
  release()
  panel.className = options.wide ? "wide" : options.brands ? "choose" : ""
  panel.innerHTML = `<div class="dhead">
      ${options.back ? square("back", t.back, "back", options.back) : ""}
      <h2 id="dialogTitle">${h(label)}</h2>${square("close", t.close, "close")}
    </div>
    <div id="problem" class="warning" role="alert" hidden></div>
    ${html}`
  if (!panel.open) panel.showModal()
  panel.scrollTop = 0
  const revision = dialogRevision
  requestAnimationFrame(() => {
    if (revision === dialogRevision) {
      const target = $("#panel [autofocus]") || $("#panel .square[data-do=close]")
      target?.focus({ preventScroll: true })
    }
  })
}

panel.addEventListener("cancel", e => {
  e.preventDefault()
  if (testing) return testing.abort()
  if (!locked) close()
})
panel.addEventListener("click", e => {
  if (e.target !== panel || locked) return
  const r = panel.getBoundingClientRect()
  if (e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom) close()
})

function header() {
  document.documentElement.lang = language
  document.title = `${t[page()]} · Argus`
  $(".skip").textContent = t.skip
  const nav = $("nav")
  const items = visiblePages()
  nav.setAttribute("aria-label", t.menu)
  if (nav.lang !== language || nav.childElementCount !== items.length) {
    nav.lang = language
    nav.innerHTML = items.map(p => `<a href="#${p}">${icon(p)}<span>${t[p]}</span></a>`).join("")
  }
  for (const link of nav.children) {
    if (link.hash === "#" + page()) link.setAttribute("aria-current", "page")
    else link.removeAttribute("aria-current")
  }
  const privacy = $(".privacy")
  privacy.querySelector("span").textContent = admin && home ? t.adminMode : home?.lab ? t.lab : t.shortPrivate
  privacy.title = admin && home ? t.adminMode : home?.lab ? t.lab : t.private
  privacy.setAttribute("aria-label", privacy.title + " · " + t.access)
  const bell = $('[data-do="alerts"]')
  bell.setAttribute("aria-label", t.alerts)
  bell.title = t.alerts
  const theme = $('[data-do="appearance"]')
  theme.setAttribute("aria-label", t.appearance)
  theme.title = t.appearance
  $("#lang span").textContent = language.toUpperCase()
  $("#lang").setAttribute("aria-label", t.language)
  $("#lang").title = t.language
}

function choices() {
  return `<div class="brands">${Object.entries(brands).map(([id, name]) => `
    <button class="brand" data-do="setup" data-id="${id}">
      ${device(id)}<span>${name}</span>${icon("chevron")}
    </button>`).join("")}</div>
    <div class="utility">${btn("setup", t.otherLabel, "video", "link", "other")}
    ${btn("guide", t.how, "help", "link muted")}</div>`
}

function offerInstall() {
  const apple = /iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1)
  return apple && window.isSecureContext && !navigator.standalone && !matchMedia("(display-mode: standalone)").matches
}

function install() {
  dialog(t.installTitle, [
    ["share", t.shareSafari, t.shareHint],
    ["plus", t.addHome, t.addHint],
    ["check", t.openApp, t.iconHint],
  ].map(([glyph, title, hint]) => `<div class="explain">${icon(glyph)}<div><h3>${title}</h3><p>${hint}</p></div></div>`).join("")
    + `<p class="aside">${icon("shield")}${t.installNote}</p>`)
}

function installLink() {
  return btn("install", t.installShort, "share", "link install")
}

function gettingStarted() {
  return `<section class="onboarding">
    <div class="welcome">
      <div class="optics" aria-hidden="true">
        <svg viewBox="0 0 400 320">
          <use href="#objective" width="400" height="320"/>
          <use class="barrel" href="#barrelFace" width="400" height="320"/>
        </svg>
      </div>
      <div class="invitation"><h1>${t.first}</h1><p>${t.intro}</p>
        ${primary("discover", t.discover, "scan")}
      </div>
    </div>
    <h2 class="divider">${t.orBrand}</h2>
    ${choices()}
    ${offerInstall() ? installLink() : btn("phone", t.phone, "phone", "link handoff", "home")}
  </section>`
}

function setupGuide(returnTo) {
  const ways = home?.linked ? ["assistantLink", "direct", "bridge"] : ["discover", "direct", "bridge"]
  dialog(t.howTitle, ways.map((key, i) => `
    <div class="explain">${icon(["devices", "video", "link"][i])}<div><h3>${t[key]}</h3><p>${t[key + "Explain"]}</p></div></div>`).join("")
    + `<p class="aside">${t.noLink}</p>`, { back: returnTo })
}

function status(c, job) {
  if (job?.phase === "error") return "error"
  if (active(job)) return job.phase
  if (job?.retry_after > home.now) return "rest"
  return c.method === "files" ? "importOnly" : "idle"
}

function badge(phase) {
  return `<span class="badge ${phase}"><i></i>${t[phase]}</span>`
}

function captureActions(c, job) {
  if (c.method === "files") return primary("import", t.files, "upload", c.id) + btn("edit", t.connect, "link", "btn", c.id)
  if (active(job)) return primary("preview", t.view, "play", c.id) +
    (job.watch ? "" : btn("stop", t.stop, "stop", "btn danger", c.id))
  if (job?.retry_after > home.now) return `<span class="aside">${icon("time")}${t.restInfo} ${localTime(job.retry_after)}</span>`
  return primary("watch", t.viewing, "play", c.id) + btn("record", t.record, "video", "btn", c.id)
}

function ringAction(c, job) {
  if (job?.phase === "stopping" || (active(job) && job.watch)) return badge(status(c,job))
  if (active(job)) return btn("stop", t.stop, "stop", "btn danger", c.id)
  if (job?.retry_after > home.now) return badge("rest") + `<small>${localTime(job.retry_after)}</small>`
  return btn("record", t.record, "record", "btn", c.id)
}

function savingDelayed(job) {
  return job?.phase === "recording" && job.live && !job.watch && job.last_group_ms > 0 && home.now - job.last_group_ms > 6000
}

function recentMotion(job) {
  const age = home.now - job?.last_motion_ms
  return job?.last_motion_ms > 0 && age >= 0 && age < 10000 && ["recording","viewing"].includes(job.phase)
}

function motionTag() {
  return `<span class="motion-tag" title="${t.argusMotion}"><span>${t.motion}</span></span>`
}

function refreshPoster(cover, src) {
  cover.dataset.poster = src
  if (cover.querySelector("img[data-incoming]")) return
  const current = cover.querySelector("img")
  if (current.getAttribute("src") === src && (!current.complete || current.naturalWidth)) return
  const next = document.createElement("img")
  next.alt = ""
  next.loading = "lazy"
  next.dataset.incoming = ""
  function finish(ok) {
    next.onload = next.onerror = null
    if (ok) {
      delete next.dataset.incoming
      current.remove()
    } else next.remove()
    if (cover.isConnected && cover.dataset.poster !== src) refreshPoster(cover, cover.dataset.poster)
  }
  next.onload = () => next.decode ? next.decode().then(() => finish(true), () => finish(false)) : finish(true)
  next.onerror = () => finish(false)
  next.src = src
  current.after(next)
}

function updateCamera(card, update) {
  const cover = card.firstElementChild
  const replacement = update.firstElementChild
  const poster = replacement.querySelector("img")
  const previous = cover.querySelector("img")
  if (previous && poster && cover.dataset.do === replacement.dataset.do && cover.tagName === replacement.tagName) {
    refreshPoster(cover, poster.getAttribute("src"))
    if (replacement.dataset.do === "play") {
      cover.dataset.id = replacement.dataset.id
      cover.setAttribute("aria-label", replacement.getAttribute("aria-label"))
      cover.querySelector("time").textContent = replacement.querySelector("time").textContent
    }
  } else if (!cover.isEqualNode(replacement)) {
    const src = poster?.getAttribute("src")
    if (previous?.naturalWidth && poster) poster.replaceWith(previous)
    cover.replaceWith(replacement)
    if (previous?.naturalWidth && poster) refreshPoster(replacement, src)
  }
  const motion = card.querySelector(":scope > .motion-tag")
  const tag = update.querySelector(":scope > .motion-tag")
  if (tag && !motion) card.firstElementChild.after(tag)
  if (!tag) motion?.remove()
  for (const selector of [".camhead > div:first-child", ".camera-tools", ".cambody"]) {
    const before = card.querySelector(selector)
    const after = update.querySelector(selector)
    if (!before.isEqualNode(after)) before.replaceWith(after)
  }
}

function cameraCard(c) {
  const ready = c.linked && c.live && c.state !== "unavailable"
  const job = home.jobs[c.id]
  const method = c.linked ? (ready ? t.linkedView : t.linkStatus) : (c.mode === "events" ? t.events : t[c.method])
  const direct = !c.linked && c.method === "ringLive"
  const join = direct && job?.phase !== "stopping" && !(job?.retry_after > home.now)
  const poster = c.latest ? `<img loading="lazy" src="/api/poster/${c.latest.id}" alt="">` : device(c.brand)
  const cover = join
    ? `<button class="thumb enter${c.latest ? "" : " empty"}" data-do="watch" data-id="${c.id}" aria-describedby="camera-${c.id}">
        ${poster}<span>${icon("play")}${t.viewing}</span>
      </button>`
    : c.latest && !direct
      ? `<button class="thumb" data-do="play" data-id="${c.latest.id}" aria-label="${h(t.play + " · " + c.name)}">
          ${poster}<span class="play">${icon("play")}</span><time>${elapsed(c.latest.duration)}</time>
        </button>`
      : `<div class="thumb${c.latest ? "" : " empty"}">${poster}</div>`
  const interrupted = job?.interruptions > 0 && !job.error
  const review = direct && btn("review", interrupted ? t.reviewGaps : t.timeline, "recordings", interrupted ? "link gaps" : "link", c.id)
  const details = c.linked
    ? `<p class="caption">${c.state === "unavailable" ? t.viewUnavailable : ready ? t.onlyPreview : t.sharedFrom}</p>
        <div class="actions">${ready ? primary("linked", t.viewing, "play", c.id) : ""}${btn("deviceInfo", t.details, "info", "btn", c.id)}</div>`
    : `${direct ? "" : `<div class="row">${badge(status(c, job))}
        <button class="link" data-do="review" data-id="${c.id}">${c.method === "files" ? count(c.count) : t.timeline} ${icon("chevron")}</button>
      </div>`}
      ${!direct && interrupted ? `<div class="warning">${t.recovered}</div>` : ""}
      ${savingDelayed(job) ? `<div class="save-delay" role="status">${icon("time")}${t.savingDelayed}</div>` : ""}
      ${job?.error ? `<div class="warning">${error(Error(job.error))} ${btn("manage", t.manage, "", "link", c.id)}</div>` : ""}
      ${direct ? `<div class="row door-actions">${review}${ringAction(c,job)}</div>`
        : `<div class="actions">${captureActions(c, job)}</div>`}`
  return `<article class="camera" data-card="${c.id}">
    ${cover}
    ${recentMotion(job) ? motionTag() : ""}
    <div class="camhead"><div><h2${direct ? ` id="camera-${c.id}"` : ""}>${h(c.name)}</h2>
      <small>${c.latest ? t.saved + " " + stamp(c.latest.saved) : brandName(c.brand) + " · " + method}</small></div>
      <div class="camera-tools">
        <button type="button" class="square" data-do="pin" data-id="${c.id}" aria-pressed="${pins.has(c.id)}" aria-label="${h((pins.has(c.id) ? t.unpin : t.pin) + " · " + c.name)}">${icon("pinIcon")}</button>
        ${c.linked ? "" : square("manage", t.manage + " · " + c.name, "more", c.id)}
      </div>
    </div>
    <div class="cambody">${details}</div>
  </article>`
}

function storageAlert() {
  const s = home.storage
  if (linkIssue) return `<div class="warning">${t.bridgeIssue}</div>` + storageDetails(s)
  return storageDetails(s)
}

function driveNotice(s) {
  if (home.destination.connecting) return t.driveCheckWait
  if (s.state === "offline") return t.storageMissing
  if (s.state === "read_only") return t.storageLocked
  if (s.state === "paused") return home.destination.choices ? t.storagePaused : home.drive_setup ? (home.drive_setup === "shared" ? t.driveOwner : t.driveOffscreen) : t.noStorage
  return ""
}

function storageDetails(s) {
  if (driveNotice(s)) return page() === "storage" ? "" : `<div class="warning">${driveNotice(s)} <a href="#storage">${t.storage}</a></div>`
  if (s.pending) return `<div class="warning">${t.pendingCleanup} ${size(s.pending)}</div>`
  if (s.available > Math.min(GiB, s.limit * .1)) return ""
  return `<div class="warning">${s.available < 1024 ** 2 ? t.full : t.low} <a href="#storage">${t.storage}</a></div>`
}

function sortedCameras() {
  return [...home.cameras, ...extraCameras()].sort((a, b) => Number(pins.has(b.id)) - Number(pins.has(a.id)))
}

function applySearch() {
  const field = $("#cameraQuery")
  if (!field) return
  const key = query.toLocaleLowerCase(language).trim()
  let matches = 0
  for (const node of content.querySelectorAll("[data-card]")) {
    const c = shown(node.dataset.card)
    node.hidden = !c || !`${c.name} ${brandName(c.brand)}`.toLocaleLowerCase(language).includes(key)
    if (!node.hidden) matches++
  }
  $("#noMatch").hidden = matches !== 0
}

function togglePin(id) {
  const value = shown(id)?.id
  if (!value) return
  if (pins.has(value)) pins.delete(value)
  else pins.add(value)
  pins = new Set([...pins].slice(-192))
  const data = JSON.stringify([...pins])
  try { sessionStorage.setItem("argus.pins", data) } catch {}
  try { localStorage.setItem("argus.pins", data) } catch {}
  render(true)
  content.querySelector(`[data-card="${value}"] [data-do="pin"]`)?.focus({preventScroll: true})
  showNotice(pins.has(value) ? t.pinned : t.unpinned)
}

function renderCameras() {
  if (!home.cameras.length && !extraCameras().length) return `<div id="spaceAlert">${storageAlert()}</div>` + gettingStarted()
  return `<div class="heading camera-heading"><h1>${t.cameras}</h1>${primary("add", t.add, "plus")}
    <label class="camera-query">${icon("searchIcon")}<input id="cameraQuery" type="search" maxlength="80" autocomplete="off" aria-label="${t.searchCameras}" placeholder="${t.searchCameras}" value="${h(query)}"></label></div>
    <div id="spaceAlert">${storageAlert()}</div><div class="cameras">${sortedCameras().map(cameraCard).join("")}</div>
    <p id="noMatch" hidden>${t.noMatch}</p>
    ${offerInstall() ? installLink() : btn("phone", t.phone, "phone", "link handoff", "home")}`
}

function refreshStorage() {
  previous = ""
  $("#newDrives")?.remove()
  queueMicrotask(() => refresh(true))
}

function lockStorageForm() {
  const form = $("#panel form:is(#chooseStorage,#quota,#attachDrive,#formatDrive)")
  if (!form || form.dataset.blocked) return false
  form.dataset.blocked = "true"
  form.onsubmit = event => event.preventDefault()
  form.querySelectorAll("input, select, .primary, .red, #fillLimits").forEach(field => { field.disabled = true })
  clean = refreshStorage
  return true
}

async function storageRequest(url, data) {
  try {
    await request(url, data)
  } catch (e) {
    const unknown = e instanceof TypeError || e instanceof SyntaxError || e.name === "AbortError"
    if (unknown || ["drive_changed","drive_swapped","drive_existing","drive_owner","busy"].includes(e.message)) lockStorageForm()
    if (e.message === "busy") throw Error("storage_busy")
    if (unknown) throw Error("drive_unconfirmed")
    throw e
  }
}

function canConnectDrive() {
  return home.drive_setup === "owner" || home.drive_setup === "household"
}

function driveDetails(drive) {
  const unit = drive.size >= 1e12 ? "TB" : "GB"
  const capacity = (drive.size / (unit === "TB" ? 1e12 : 1e9)).toLocaleString(language, {maximumFractionDigits:2})
  return [capacity + " " + unit, drive.kind === "hdd" ? "HDD" : "SSD", drive.filesystem,
    drive.partition ? t.drivePartition + " " + drive.partition : "",
    drive.ending ? t.driveSerial + " " + drive.ending : ""].filter(Boolean).join(" · ")
}

function driveName(drive) {
  return drive.model || (drive.kind === "hdd" ? t.driveHdd : t.driveSsd)
}

function driveCard(drive) {
  return `<div class="driveReview"><strong>${h(driveName(drive))}</strong><small>${h(driveDetails(drive))}</small></div>`
}

async function checkNewDrive(drive) {
  const target = {disk:drive.disk, stamp:drive.stamp, filesystem:drive.prepare_as, revision:home.destination.revision}
  dialog(t.newDriveCheck, `${driveCard(drive)}<p role="status">${t.newDriveWait}</p><div class="foot">${btn("close", t.cancel)}</div>`)
  const opened = dialogRevision
  let result
  try {
    result = await request("/api/storage/drives/check", target)
  } catch (e) {
    if (opened === dialogRevision) {
      dialog(t.newDriveCheck, `${driveCard(drive)}<div class="foot">${btn("close", t.newDriveBack)}</div>`)
      clean = refreshStorage
      showError(e)
    }
    return
  }
  if (opened !== dialogRevision) return
  const label = t.newDriveFormat + " " + (drive.prepare_as === "xfs" ? "XFS" : drive.prepare_as)
  dialog(t.newDriveHeading, `<form id="formatDrive">
    ${driveCard(drive)}
    <p>${t.newDriveClear}</p>
    <p class="warning">${t.newDriveLoss}</p>
    <label class="driveOption"><input id="emptyDisk" type="checkbox" required autocomplete="off">
      <span>${t.newDriveConsent}</span></label>
    <p class="caption" role="status">${t.newDriveHold}</p>
    <div class="foot">${btn("close", t.cancel)}<button class="btn red" disabled>${h(label)}</button></div>
  </form>`)
  const form = $("#formatDrive")
  const confirm = $("#emptyDisk")
  const submit = form.querySelector(".red")
  confirm.onchange = () => { submit.disabled = !confirm.checked }
  form.onsubmit = event => {
    event.preventDefault()
    if (!confirm.checked || submit.disabled) return
    task(async () => {
      submit.disabled = confirm.disabled = true
      panel.querySelectorAll('[data-do="close"]').forEach(button => { button.disabled = true })
      $("#dialogTitle").textContent = t.newDriveRunning
      submit.textContent = t.newDriveRunning
      form.querySelector(".caption").textContent = t.newDriveProgress
      try {
        await request("/api/storage/drives/format", {target, review:result.review, confirmed:true})
        dialog(t.newDriveDone, `${driveCard({...drive,filesystem:drive.prepare_as})}<p>${t.newDriveReady}</p><p class="caption">${t.newDriveHold}</p>
          <div class="foot">${btn("close", t.newDriveBack, "", "btn primary")}</div>`)
      } catch (e) {
        if (e.message === "forbidden") throw e
        dialog(t.newDriveCheck, `${driveCard(drive)}<div class="foot">${btn("close", t.newDriveBack)}</div>`)
        if (e instanceof TypeError || e instanceof SyntaxError || e.name === "AbortError") throw Error("drive_format_unknown")
        throw e
      } finally {
        if (panel.open) clean = refreshStorage
      }
    })
  }
}

function limitSummary(limits) {
  const limit = limits.gib % 1024 ? `${limits.gib.toLocaleString(language)} GiB` : size(limits.gib * GiB)
  return `<span>${t.space} <b>${limit}</b></span> <span>${t.storageReserve} <b>${limits.reserve_gib.toLocaleString(language)} GiB</b></span>`
}

function limitOption(limits) {
  return `<label class="driveOption limitChoice">
    <input type="checkbox" name="recommended">
    <span><strong>${t.useRecommended}</strong>${limits
      ? `<small class="limitPair">${limitSummary(limits)}</small>`
      : `<small>${t.recommendOnConnect}</small>`}</span></label>`
}

function inspectDrive(drive) {
  const {revision} = home.destination
  const {limit, reserve} = home.storage
  dialog(t.driveNew, `<form id="attachDrive">
    ${driveCard(drive)}
    <label>${t.driveLabel}<input id="diskLabel" maxlength="48" required autocomplete="off" value="${h(driveName(drive))}"></label>
    ${limitOption()}
    <div id="currentLimits">
      <small class="limitPair">${limitSummary({gib:limit / GiB, reserve_gib:reserve / GiB})}</small>
      ${drive.size <= reserve ? `<p class="warning">${t.driveTooSmall}</p>` :
        limit - home.storage.bytes > drive.size - reserve ? `<small class="limitNote">${t.limitsExceeded}</small>` : ""}</div>
    <p class="caption">${t.driveExplain}</p>
    <div class="foot">${btn("close",t.cancel)}<button class="btn primary">${t.driveConfirm}</button></div>
  </form>`)
  const form = $("#attachDrive")
  const field = $("#diskLabel")
  const option = form.elements.recommended
  option.onchange = () => { $("#currentLimits").hidden = option.checked }
  const submit = form.querySelector(".primary")
  field.oninput = () => { submit.disabled = !field.value.trim() }
  form.onsubmit = e => {
    e.preventDefault()
    const label = field.value.trim()
    if (!label) return
    task(async () => {
      submit.textContent = t.driveConnecting
      try {
        const recommended = option.checked
        await storageRequest("/api/storage/drives", {revision, label, disk:drive.disk, stamp:drive.stamp, recommended})
        close()
        await refresh(true)
        showNotice(recommended ? t.limitsSaved : t.driveSaved)
      } finally {
        submit.textContent = t.driveConfirm
      }
    })
  }
}

async function scanDrives(force = false) {
  const node = $("#newDrives")
  if (!node || document.hidden || panel.open || node.busy || (!force && Date.now() - node.lastScan < 7500)) return
  node.busy = true
  node.lastScan = Date.now()
  const results = node.querySelector(".driveResults")
  const button = node.querySelector("button")
  button.disabled = true
  node.setAttribute("aria-busy", "true")
  try {
    const data = await request("/api/storage/drives")
    if (!node.isConnected) return
    const fingerprint = JSON.stringify(data)
    if (!force && node.previous === fingerprint) return
    node.previous = fingerprint
    node.classList.toggle("compact", !data.drives.length && home.destination.choices > 0)
    results.innerHTML = data.drives.map((drive,i) => `<div class="driveMatch">
      <div><strong>${drive.matches ? h(drive.matches) + " × " : ""}${h(driveName(drive))}</strong><small>${h(driveDetails(drive))}</small></div>
      ${drive.state === "available" ? `<button type="button" class="btn primary" data-review="${i}">${t.driveReview}</button>` :
        drive.state === "new" && home.drive_setup === "owner" ? `<button type="button" class="btn" data-check="${i}">${t.newDriveCheck}</button>` :
        `<p>${t["detected_" + drive.state] || t.detected_unidentified}</p>`}
    </div>`).join("") || `<p>${home.destination.choices ? t.driveEmpty : t.driveAttach}</p>`
    results.querySelectorAll("[data-check]").forEach(button => {
      button.onclick = () => checkNewDrive(data.drives[button.dataset.check])
    })
    results.querySelectorAll("[data-review]").forEach(button => {
      button.onclick = () => inspectDrive(data.drives[button.dataset.review])
    })
  } catch (e) {
    node.previous = null
    node.classList.remove("compact")
    if (node.isConnected) results.textContent = e.message === "busy" ? t.driveBusy : e.message === "drive_owner" ? t.err_drive_owner : t.err_drive_helper
  } finally {
    node.busy = false
    button.disabled = false
    node.setAttribute("aria-busy", "false")
  }
}

function storagePage() {
  const s = home.storage
  const activity = home.storage_task
  const status = activity === "formatting" ? t.storageFormatting : activity === "checking" ? t.storageChecking :
    activity === "connecting" || activity === "selecting" ? t.storageConnecting : t.storageWorking
  const pct = Math.min(100, 100 * s.bytes / s.limit)
  const limits = home.destination.recommended
  const empty = s.state === "paused" && !home.destination.choices && !s.bytes && !s.pending && !home.cameras.length
  return `<div class="heading"><h1>${t.storage}</h1></div>
    ${storageAlert()}
    <section class="surface destination">
      <div class="driveSummary">
        <div class="diskIcon">${icon("storage")}</div>
        <div>${home.destination.label ? `<small>${t.whereToSave}</small>` : ""}
          <h2>${h(home.destination.label || (s.state === "paused" ? t.placeEmpty : home.destination.managed ? t.locationUnavailable : t.storageHere))}</h2>
          <span class="driveState ${s.state}">${home.destination.connecting ? t.driveCheckStatus : t["drive_" + s.state]}</span>
          ${s.state === "ready" ? `<small>${size(s.free)} ${t.spaceFree}</small>` : ""}
        </div>
      </div>
      ${!activity && empty && home.drive_setup ? btn("quota", t.adjust, "", "link") : ""}
      ${activity || (home.drive_setup && !home.destination.choices) ? "" : btn("locations", !home.destination.choices ? t.storageSetup : s.state === "paused" ? t.chooseLocation : t.changeLocation, "", "btn" + (s.state === "ready" ? "" : " primary"))}
      ${!activity && driveNotice(s) && !(canConnectDrive() && !home.destination.choices) ? `<p>${driveNotice(s)}</p>` : ""}
      ${activity ? `<p role="status" data-storage-task="${h(activity)}">${status}</p>` : canConnectDrive() ? `<div id="newDrives" data-revision="${home.destination.revision}">
        <div class="row"><h3>${t.driveTitle}</h3>${btn("rescanDrives",t.driveRecovered,"","link")}</div>
        <div class="driveResults" role="status"><p>${t.driveSearching}</p></div>
      </div>` : ""}
    </section>
    ${empty && home.drive_setup ? "" : `<div class="storageGrid">
      <section class="surface">
        <div class="row"><h2>${t.used}</h2>${icon("storage")}</div>
        <p class="stat">${size(s.bytes)} <small>/ ${size(s.limit)}</small></p>
        <progress max="100" value="${pct}" aria-label="${t.used}"></progress>
        <div class="row"><small>${t.available}</small><strong>${size(s.available)}</strong></div>
        <div class="row"><small>${t.storageReserve}</small><strong>${size(s.reserve)}</strong></div>
        ${!activity && limits && (s.limit !== limits.gib * GiB || s.reserve !== limits.reserve_gib * GiB)
          ? `<p class="limitAdvice"><strong>${t.recommendedFor} ${h(home.destination.label ?? t.storageHere)}</strong><small class="limitPair">${limitSummary(limits)}</small></p>` : ""}
        ${activity ? "" : btn("quota", t.adjust, "storage")}
      </section>
      ${home.cameras.length ? `<section class="surface"><h2>${t.byCamera}</h2>
      ${home.cameras.map(c => `<button data-do="review" data-id="${c.id}" class="line">
        <span>${h(c.name)}</span><small>${count(c.count)}</small>${icon("chevron")}</button>`).join("")}</section>` : ""}
    </div>`}${adminSwitch()}`
}


function guide(url, label = t.guide) {
  return url ? `<a class="guideLink" href="${url}" target="_blank" rel="noopener noreferrer">${label}${icon("open")}</a>` : ""
}

function suggestion(brand) {
  const name = brandName(brand)
  const used = new Set(home.cameras.map(c => c.name.toLowerCase()))
  for (let i = 1; ; i++) {
    const value = i === 1 ? name : `${name} ${i}`
    if (!used.has(value.toLowerCase())) return value
  }
}

function field(name) {
  return `<label>${t.name}<input id="name" type="text" value="${h(name)}" required maxlength="48" autocomplete="off"
    placeholder="${h(t.example)}"></label>`
}

function stepPath(step) {
  if (!step || step === "start") return ["start"]
  if (["solo", "station", "unknown"].includes(step)) return ["start", "eufy", step]
  if (["go", "shared", "learn", "mqtt", "scrypted"].includes(step)) return ["start", "bridge", step]
  return ["start", step]
}

function phone(route = "home") {
  const [brand, step, app] = route.split(".")
  const existing = brand === "import" ? camera(step) : null
  const hash = existing ? "#import/" + step + (app ? "/" + app : "") : brand === "home" ? "" : "#add/" + brand + (step ? "/" + step : "")
  const url = location.origin + "/" + hash
  const title = existing?.name || (brand === "home" ? "" : brandName(brand))
  dialog(t.phone, `${title ? `<h3>${h(title)}</h3>` : ""}<p>${t.phoneInfo}</p>
    <img class="qr" width="232" height="232" src="/api/phone/${route}" alt="${t.qr}">
    <div class="address">${h(url)}</div><p class="caption">${t.phonePrivate}</p>
    <p class="aside">${t.transferInfo}</p>${hash ? "" : `<p class="caption">${t.installPhone}</p>`}`, { back: hash ? "flow" : null })
  if (hash) $("[data-do=back]").onclick = () => existing ? importClips(step, app) : setup(brand, null, stepPath(step))
  handoff = { existing, brand, ids: home.cameras.map(c => c.id) }
  refresh()
}

function phoneResult() {
  if (!handoff) return
  const { existing, brand, ids } = handoff
  const found = existing
    ? home.cameras.find(c => c.id === existing.id && c.count > existing.count)
    : home.cameras.find(c => !ids.includes(c.id) && (brand === "home" || c.brand === brand))
  if (!found) return
  remember()
  dialog(existing ? t.complete : t.phoneReady, `<div class="intro">${device(found.brand)}
    <div><strong>${h(found.name)}</strong><p>${t[found.method]} · ${count(found.count)}</p></div></div>
    <div class="foot">${btn("close", t.done)}${found.count ? primary("review", t.review, "recordings", found.id) :
      primary("watch", t.viewing, "play", found.id)}</div>`)
}

function help(label, text) {
  return text ? `<details class="extra"><summary>${label}</summary><p>${text}</p></details>` : ""
}

function handOff(brand, step) {
  const id = step === "start" ? brand : brand + "." + step
  return btn("phone", step === "start" ? t.phone : t.handOff, "phone", "link handoff", id)
}

function setup(brand, current, stack = [], plan = null) {
  const label = brandName(brand)
  function show(step) {
    if (!current && !plan) remember([brand, ...stack, step])
    if (step === "disconnect") {
      dialog(t.sourceChanged, `<p>${t.removeInfo}</p><div class="foot">${btn("return", t.cancel)}${primary("disconnect", t.save)}</div>`)
      $("[data-do=return]").onclick = back
      $("[data-do=disconnect]").onclick = () => task(async () => {
        await request(endpoint(current.id), { name: current.name, method: "files" }, "PATCH")
        close()
        await refresh(true)
        showNotice(t.saved)
      })
      return
    }
    if (["files", "classic", "webRing", "homeWeb"].includes(step)) {
      newImport(brand, step === "files" ? brand : step, back)
      return
    }
    const route = routes(t, label, brand, step, current)
    const choices = (route.choices || []).filter(o => !plan || o.glyph !== "upload").map(o => `<button type="button" class="option" data-next="${o.next}">
      <span class="tile">${icon(o.glyph)}</span><span><strong>${o.title}</strong><small>${o.hint}</small></span>${icon("chevron")}
    </button>`).join("")
    const intro = route.info ? `<p>${route.info}</p>` : ""
    const heading = route.product ? `<div class="intro">${device(brand)}${intro}</div>` : intro
    const steps = route.steps ? `<ol class="steps">${route.steps.map(line => `<li>${line}</li>`).join("")}</ol>` : ""
    const tip = route.note ? `<p class="aside">${route.note}</p>` : ""
    const more = (route.links || []).map(([name, url]) => guide(url, name)).join("")
    const modePicker = route.modes ? `<label>${t.modeQuestion}<select id="mode">
      <option value="">${t.modeUnclear}</option><option value="events">${t.events}</option>
      <option value="continuous">${t.modeWired}</option></select></label>
      <small class="block" id="modeInfo" hidden></small>` : ""
    const shared = route.method ? `<form id="probe" autocomplete="off">
      ${modePicker}
      <label>${t.source}<input type="password" required autocomplete="new-password" id="source" maxlength="2048"
        spellcheck="false" autocapitalize="none" placeholder="${t.paste}" aria-describedby="hiddenInfo"></label>
      <small class="block" id="hiddenInfo">${t.hidden}</small>
      <div id="manualIp" hidden><p class="caption">${t.ipNeeded}</p>
        <label>${t.bridgeIp}<input type="text" autocomplete="off" id="host" maxlength="48" placeholder="192.168.1.20"></label>
      </div>
      ${testButton(brand)}
      ${!current && !plan ? `<button type="button" class="link fallback" data-next="files" hidden>${t.tryFiles}</button>` : ""}
    </form>` : ""
    const picker = route.picker ? `<form id="find">
        <label>${t.goAddress}<input required autocomplete="off" id="ip" maxlength="48" placeholder="192.168.1.20" spellcheck="false"></label>
        <button class="btn primary">${t.goRead}</button>
      </form>
      <form id="select" hidden>
        <div id="listing"></div>
        <details><summary>${t.goPort}</summary><label>${t.goPort}<input id="port" type="number" min="1" max="65535" value="8554" required></label></details>
        ${testButton(brand)}
      </form>
      <button type="button" class="link" data-next="shared">${t.goAlternate}</button>` : ""
    const action = route.method === "direct" ? `<button type="button" class="link noAddress" data-next="missing">${t.noAddress}</button>` : ""
    dialog(route.title, `${heading}${steps}${guide(route.guide)}${action}${tip}
      ${more ? `<div class="actions guides">${more}</div>` : ""}
      ${choices ? `<div class="options">${choices}</div>` : ""}
      ${shared}${picker}
      ${help(route.modes ? t.nasHelp : t.bridgeGuidance, route.help)}
      ${!current && !plan && step !== "missing" ? handOff(brand, step) : ""}`,
      { back: "flow" })
    $("[data-do=back]").onclick = back
    for (const b of panel.querySelectorAll("[data-next]")) {
      b.onclick = () => {
        if (locked) return
        stack.push(step)
        show(b.dataset.next)
      }
    }
    if (route.method) {
      const mode = $("#mode")
      if (mode) {
        mode.value = current?.mode || ""
        mode.onchange = () => {
          $("#test span").textContent = mode.value === "events" ? t.testMotion : t.testStream
          $("#modeInfo").hidden = !mode.value
          $("#modeInfo").textContent = mode.value === "events" ? t.eventInfo : t.modeLong
        }
        mode.onchange()
      }
      $("#source").oninput = () => {
        $("#manualIp").hidden = true
        $("#host").required = false
      }
      $("#probe").onsubmit = e => {
        e.preventDefault()
        try {
          const source = localFeed($("#source").value.trim(), step)
          probe(brand, route.method, source, current, () => show(step), null, mode?.value || "", plan)
        } catch (err) {
          if ($(".fallback")) $(".fallback").hidden = false
          showError(err)
        }
      }
    }
    if (route.picker) pickerEvents(brand, current, () => show(step), plan)
  }
  function back() {
    if (locked) return
    if (stack.length) show(stack.pop())
    else if (plan) plan.back()
    else if (current) manage(current.id)
    else if (home.cameras.length || page() !== "cameras") actions.add()
    else close()
  }
  show(stack.pop() || "start")
}

function localFeed(text, step) {
  if (/^https?:/i.test(text)) throw Error("shared")
  if (!/^rtsp:\/\//i.test(text) || /[\s\\]/.test(text)) throw Error("link")
  let uri
  try { uri = new URL(text) } catch { throw Error("link") }
  if (!uri.hostname || uri.hash) throw Error("link")
  if (step === "mqtt" && !/_live\/?$/i.test(uri.pathname)) throw Error("mqtt")
  if (!/^[\d.]+$/.test(uri.hostname) && !uri.hostname.startsWith("[")) {
    const host = $("#host")
    const replacement = host.value.trim()
    if ($("#manualIp").hidden || !/^(?:[0-9.]+|[a-f\d:]*:[a-f\d:]+)$/i.test(replacement)) {
      $("#manualIp").hidden = false
      host.required = true
      host.focus()
      throw Error("local")
    }
    try {
      uri.hostname = replacement.includes(":") ? `[${replacement}]` : replacement
    } catch { throw Error("local") }
    if (!/^[\d.]+$/.test(uri.hostname) && !uri.hostname.startsWith("[")) throw Error("local")
  }
  return uri.href
}

function bridgeAddress(value) {
  const address = value.trim()
  if (!address.includes("://")) return address.replace(/^\[([0-9a-f:]+)\]$/i, "$1")
  let page
  try { page = new URL(address) } catch { throw Error("bridge_address") }
  if (page.protocol !== "http:" || page.port !== "1984" || page.pathname !== "/" ||
    page.username || page.password || page.search || page.hash) throw Error("bridge_address")
  return page.hostname.replace(/^\[([0-9a-f:]+)\]$/i, "$1")
}

function pickerEvents(brand, current, back, plan) {
  let ip
  function showStreams(address, names) {
    const streams = names.filter(s => brand !== "ring" || !/_event$/i.test(s))
    if (!streams.length) throw Error("empty")
    ip = address
    $("#listing").innerHTML = `<label>${t.goList}<select id="stream" required>
      <option value="">${t.goSelect}</option>
      ${streams.map(s => `<option value="${h(s)}">${h(s.replaceAll("_"," "))}</option>`).join("")}
    </select></label>`
    $("#select").hidden = false
    $("#stream").focus()
  }
  $("#ip").oninput = () => { ip = null; $("#select").hidden = true }
  $("#find").onsubmit = e => {
    e.preventDefault()
    task(async () => {
      const address = bridgeAddress($("#ip").value)
      $("#select").hidden = true
      const data = await request("/api/setup/streams", { address })
      bridgeCatalog = {address, names:data.streams, at:Date.now()}
      showStreams(address, data.streams)
    })
  }
  if (bridgeCatalog && Date.now() - bridgeCatalog.at < 300000) {
    $("#ip").value = bridgeCatalog.address
    if (bridgeCatalog.names.some(s => brand !== "ring" || !/_event$/i.test(s))) {
      showStreams(bridgeCatalog.address,bridgeCatalog.names)
    }
  }
  $("#select").onsubmit = e => {
    e.preventDefault()
    if (!ip) return
    const host = ip.includes(":") ? `[${ip}]` : ip
    const name = $("#stream").value
    const source = `rtsp://${host}:${$("#port").valueAsNumber}/${encodeURIComponent(name)}`
    probe(brand, "bridge", source, current, back, name.replace(/_live$/i, "").replaceAll("_", " ").slice(0, 48), "", plan)
  }
}

function testButton(brand) {
  const hint = ["ring", "eufy", "nest", "discovered"].includes(brand) ? t.testWake : t.testHint
  return `<p class="caption testHint">${icon("shield")}${hint}</p>
    <button id="test" class="btn primary">${icon("video")}<span>${t.testStream}</span></button>`
}

function probe(brand, method, source, current, back, selectedName, mode = "", plan = null, trigger = null) {
  task(async () => {
    if (brand === "ring" && /_event(?:\?|$)/i.test(source)) throw Error("ring")
    const button = trigger || $("#test")
    const before = button.innerHTML
    button.innerHTML = `<span class="spinner"></span>${t.testWorking}`
    const body = JSON.stringify({ brand, method, source, sample: true })
    const cancel = document.createElement("button")
    cancel.type = "button"
    cancel.className = "link cancel-test"
    cancel.textContent = t.cancel
    button.closest("form").after(cancel)
    testing = new AbortController()
    cancel.onclick = () => testing?.abort()
    try {
      const r = await fetch("/api/setup/preview", {
        signal: testing.signal,
        method: "POST", credentials: "omit", redirect: "error",
        headers: { "Content-Type": "application/json", "X-Argus": "1" }, body,
      })
      if (r.status === 403) throw expired()
      if (!r.ok) throw Error((await r.json()).error)
      const pair = r.headers.get("content-type")?.startsWith("multipart/") ? await r.formData() : null
      const image = pair ? pair.get("poster") : await r.blob()
      const sample = pair?.get("clip")
      if (!button.isConnected || !image || testing.signal.aborted) return
      const duration = elapsed(Number(r.headers.get("x-duration")))
      const pictures = Number(r.headers.get("x-frames"))
      testing = null
      const width = Number(r.headers.get("x-width"))
      const height = Number(r.headers.get("x-height"))
      const codec = r.headers.get("x-codec") === "hevc" ? "HEVC" : "H.264"
      const description = ["ringLive", "vivintLive"].includes(method) ? t.confirmRing : method === "bridge" ? t.confirmHintBridge : t.confirmHint
      const name = current?.name || plan?.profile.name || selectedName || suggestion(brand)
      dialog(t.confirmCamera, `<div class="screen">
        <video id="sample" playsinline muted loop autoplay controls hidden></video>
        <img id="preview" alt="${t.previewAlt}"></div>
        <div class="row"><strong>${brandName(brand)}</strong><small>${width} × ${height} · ${codec}</small></div>
        <div class="sampleInfo"><span id="replay">${t.testPhoto}</span>
          <small>${pictures} ${t.verifiedFrames} · ${duration}</small></div>
        ${r.headers.get("x-ended") ? `<p class="warning">${t.endedTest}</p>` : ""}
        <p>${description}</p>
        ${mode === "continuous" ? `<p class="aside">${t.modeConfirm}</p>` : ""}
        <form id="confirm">
        ${field(name)}<div class="foot"><button class="btn primary">${t.saveCamera}</button></div></form>`, { back: "flow" })
      const url = URL.createObjectURL(image)
      $("#preview").src = url
      const video = $("#sample")
      const clip = sample && URL.createObjectURL(sample)
      if (clip) {
        video.poster = url
        video.onloadeddata = () => {
          if (!video.isConnected) return
          $("#replay").textContent = t.testReplay
          video.hidden = false
          $("#preview").hidden = true
          video.play().catch(() => {})
        }
        video.onerror = () => {
          if (!video.isConnected) return
          video.hidden = true
          $("#preview").hidden = false
          $("#replay").textContent = t.testPhoto
        }
        video.src = clip
      }
      clean = () => {
        URL.revokeObjectURL(url)
        if (clip) URL.revokeObjectURL(clip)
      }
      $("[data-do=back]").onclick = back
      $("#confirm").onsubmit = e => {
        e.preventDefault()
        task(async () => {
          const name = $("#name").value.trim()
          const data = { name, source, method, mode }
          if (current) await request(endpoint(current.id), data, "PATCH")
          else {
            const device = plan && (plan.reference || { ...plan.profile, name })
            await request("/api/cameras", { ...data, brand, device })
          }
          close()
          history.replaceState(null, "", "#cameras")
          await refresh(true)
          showNotice(t.added)
        })
      }
    } catch (e) {
      button.innerHTML = before
      if (e.name === "AbortError") {
        if (button.isConnected) showNotice(t.testAborted)
        return
      }
      if ($(".fallback")) $(".fallback").hidden = false
      if (brand === "eufy" && ["timeout", "no_video", "stream"].includes(e.message)) throw Error("sleeping")
      throw e
    } finally {
      testing = null
      cancel.remove()
    }
  })
}

function manage(id) {
  const c = camera(id)
  if (!c) throw Error("missing")
  const running = active(home.jobs[id])
  dialog(t.manage, `<form id="rename">
      ${field(c.name)}<button class="btn primary">${t.save}</button>
    </form>
    <div class="divide"></div>
    <h3>${brandName(c.brand)} · ${t[c.method]}</h3>
    ${btn("import", t.files, "upload", "line", id)}
    ${running ? `<p>${t.stopFirst}</p>${primary("preview", t.view, "play", id)}` : `
      ${btn("edit", t.edit, "link", "line", id)}
      ${c.count ? `<p>${t.removeBlocked}</p>${btn("review", t.review, "recordings", "line", id)}` : btn("remove", t.remove, "trash", "line danger", id)}
    `}`)
  $("#rename").onsubmit = e => {
    e.preventDefault()
    task(async () => {
      await request(endpoint(id), { name: $("#name").value.trim() }, "PATCH")
      close()
      await refresh(true)
      showNotice(t.saved)
    })
  }
}

function storageInstructions() {
  return `<p>${t.driveWaiting}</p><p>${t.driveNext}</p>`
}

function locations() {
  dialog(t.whereToSave, `<p role="status">${t.loading}</p>`)
  const opened = dialogRevision
  request("/api/storage").then(data => {
    if (opened !== dialogRevision) return
    if (!data.locations.length) {
      if (home.drive_setup) {
        close()
        location.hash = "#storage"
        return
      }
      dialog(t.storageSetup, storageInstructions())
      return
    }
    const choices = [...data.locations, {id:null, label:t.pauseStorage, state:"paused"}]
    const rows = choices.map((drive, i) => {
      const usable = drive.reconnect || ["ready", "paused"].includes(drive.state)
      const detail = drive.reconnect ? t.driveReconnect : drive.id === null ? t.viewOnly : drive.state === "ready"
        ? `${size(drive.free)} ${t.spaceFree} · ${size(drive.total)} ${t.totalCapacity}` : t["drive_" + drive.state]
      return `<label class="driveOption">
        <input type="radio" name="location" value="${i}" ${drive.id === data.selected ? "checked" : ""} ${usable ? "" : "disabled"}>
        <span><strong>${h(drive.label ?? t.storageHere)}</strong><small>${detail}</small></span></label>`
    }).join("")
    dialog(t.whereToSave, `<form id="chooseStorage">
      <fieldset><legend>${t.destinationHint}</legend>${rows}</fieldset>
      <div id="driveLimits" aria-live="polite"></div>
      ${home.drive_setup ? "" : `<details><summary>${t.storageSetup}</summary>${storageInstructions()}</details>`}
      <div class="foot">${btn("close", t.cancel)}<button class="btn primary" disabled>${t.save}</button></div>
    </form>`)
    const form = $("#chooseStorage")
    const selected = () => choices[form.elements.location.value]
    const submit = form.querySelector("button.primary")
    form.onchange = event => {
      const drive = selected()
      if (!event || event.target.name === "location") {
        $("#driveLimits").innerHTML = drive?.recommended || drive?.reconnect ? limitOption(drive.recommended)
          : drive?.state === "ready" ? `<p class="caption">${t.recommendUnavailable}</p>` : ""
      }
      submit.disabled = !drive || (!drive.reconnect && drive.id === data.selected && !form.elements.recommended?.checked)
      submit.textContent = drive?.reconnect ? t.driveReopen : t.save
    }
    form.onchange()
    form.onsubmit = e => {
      e.preventDefault()
      const drive = selected()
      if (!drive || submit.disabled) return
      const recommended = Boolean(form.elements.recommended?.checked)
      task(async () => {
        await storageRequest("/api/storage", {revision:data.revision, id:drive.id, recommended})
        close()
        await refresh(true)
        showNotice(drive.id === null ? t.storagePaused : recommended ? t.limitsSaved : t.driveSaved)
      })
    }
  }).catch(e => {
    if (opened === dialogRevision) {
      dialog(t.whereToSave, btn("locations", t.retry))
      showError(e)
    }
  })
}

function quota() {
  const {revision, recommended, label} = home.destination
  const storage = home.storage
  const advice = recommended ? `<div class="limitAdvice">
    <strong>${t.recommendedFor} ${h(label ?? t.storageHere)}</strong>
    <span class="limitPair">${limitSummary(recommended)}</span>
    <button type="button" id="fillLimits" class="link">${t.useRecommended}</button>
  </div>` : `<p class="caption">${storage.state === "ready" ? t.recommendUnavailable : t.recommendChoose}</p>`
  dialog(t.quotaUpdate, `<form id="quota">${advice}<div class="capacityFields">
    <label>${t.space}<input type="number" required id="limit" min="0" step="any"></label>
    <label>${t.quotaUnits}<select id="quotaUnit"><option value="1">GiB</option><option value="1024">TiB</option></select></label></div>
    <label>${t.storageReserve} (GiB)<input type="number" required id="reserve" min="1" step="1"></label>
    <p id="limitWarning" role="status" class="warning" hidden>${t.limitsExceeded}</p>
    <p class="caption">${t.limitInfo}</p><div class="foot">${btn("close",t.cancel)}<button class="btn primary">${t.save}</button></div></form>`)
  const form = $("#quota")
  const field = $("#limit")
  const unit = $("#quotaUnit")
  const keep = $("#reserve")
  const fill = $("#fillLimits")
  const amount = () => field.valueAsNumber * +unit.value
  function update() {
    const limit = amount()
    const reserve = keep.valueAsNumber
    $("#limitWarning").hidden = storage.state !== "ready" || !(reserve > 0 && limit > 0 &&
      limit * GiB > storage.bytes + Math.max(0, storage.free - reserve * GiB))
    if (fill) {
      fill.disabled = limit === recommended.gib && reserve === recommended.reserve_gib
      fill.textContent = fill.disabled ? t.limitsMatch : t.useRecommended
    }
  }
  function setValues(gib, reserve) {
    unit.value = gib % 1024 === 0 ? "1024" : "1"
    field.value = gib / +unit.value
    keep.value = reserve
    update()
  }
  setValues(storage.limit / GiB, storage.reserve / GiB)
  if (fill) fill.onclick = () => setValues(recommended.gib, recommended.reserve_gib)
  form.oninput = update
  form.onsubmit = e => {
    e.preventDefault()
    task(async () => {
      const limit = amount()
      const reserve = keep.valueAsNumber
      if (![limit,reserve].every(n => n > 0 && Number.isSafeInteger(n) && Number.isSafeInteger(n * GiB))) throw Error("quota")
      await storageRequest("/api/quota", {gib:limit, reserve_gib:reserve, revision})
      close()
      await refresh(true)
      showNotice(t.saved)
    })
  }
}

function confirmation(label, prompt, details, path, back) {
  dialog(label, `<strong>${h(details)}</strong><p>${prompt}</p>
    <div class="foot">${btn("cancel", t.cancel)}${btn("destroy", label, "trash", "btn red")}</div>`)
  $("[data-do=cancel]").onclick = back
  $("[data-do=destroy]").onclick = () => task(async () => {
    await request(path, undefined, "DELETE")
    close()
    await refresh(true)
  })
}

function upload(id, brand, name, file, progress) {
  return new Promise((resolve, reject) => {
    if (!file.size || file.size > 192 * 1024 ** 2) return reject(Error("size"))
    const req = new XMLHttpRequest()
    uploading = req
    req.open("POST", id ? endpoint(id) + "/import" : "/api/setup/import/" + brand)
    if (!id) req.setRequestHeader("X-Argus-Label", encodeURIComponent(name))
    req.onloadend = () => { if (uploading === req) uploading = null }
    req.responseType = "json"
    req.setRequestHeader("X-Argus", "1")
    req.setRequestHeader("Content-Type", "application/octet-stream")
    req.upload.onprogress = e => progress(Math.min(100, Math.round(100 * e.loaded / file.size)))
    req.onload = () => {
      if (req.status === 200 && req.response?.id) resolve(req.response)
      else if (req.status === 403) reject(expired())
      else reject(Error(req.response?.error || "upload"))
    }
    req.onerror = () => reject(Error("upload"))
    req.onabort = () => reject(Error("upload"))
    req.send(file)
  })
}


function importClips(id, app) {
  const c = camera(id)
  if (!c) throw Error("missing")
  const choices = importSteps(t, c.brand).apps
  newImport(c.brand, choices.some(o => o.value === app) ? app : c.brand, null, c)
}

function newImport(brand, app, back, existing) {
  if (driveNotice(home.storage)) return locations()
  const info = importSteps(t, brand, app)
  const accept = "video/mp4,video/quicktime,.mov,.mp4,.m4v" + (brand === "ring" ? ",.zip,application/zip" : "")
  const label = existing?.name || brandName(brand)
  const apps = info.apps.length ? `<label class="appField">${t.chooseApp}
      <select id="sourceApp">${info.apps.map(a => `<option value="${a.value}" ${app === a.value ? "selected" : ""}>${a.name}</option>`).join("")}</select></label>` : ""
  dialog(t.files, `<h3>${h(label)}</h3>
    <div id="fileSteps">
      ${apps}<p class="guide">${info.text} ${guide(info.guide)}</p>
      ${help(t.cannotSave, info.help)}
      ${existing ? btn("phone", t.handOff, "phone", "link handoff", "import." + existing.id + (app === brand ? "" : "." + app)) :
          handOff(brand, app === brand ? "files" : app)}
    </div>
    <div class="drop">
      <input type="file" multiple id="files" accept="${accept}" hidden>
      ${primary("pick", t.choose, "upload")}<small>${t.drop}</small>
    </div>
    <p class="caption" id="importHint">${t.importHint} ${brand === "ring" ? t.zipHint : ""}</p>
    <div id="selected" hidden></div>
    <form id="commit" hidden>
      ${existing ? "" : field(suggestion(brand))}
      ${existing ? "" : `<p class="caption">${t.notLive}</p>`}
      <div class="foot"><button class="btn primary">${icon("upload")}${t.uploadNow}</button></div>
    </form>
    <div class="batch" aria-live="polite"></div><div class="foot" id="uploadFoot"></div>`,
    { back: back ? "flow" : null })
  if (back) $("[data-do=back]").onclick = back
  if ($("#sourceApp")) $("#sourceApp").onchange = e => {
    app = e.target.value
    const data = importSteps(t, brand, app)
    $("#fileSteps .guide").innerHTML = `${data.text} ${guide(data.guide)}`
    if (existing) {
      $("#fileSteps .handoff").dataset.id = "import." + existing.id + (app === brand ? "" : "." + app)
    } else {
      const step = app === brand ? "files" : app
      $("#fileSteps .handoff").dataset.id = brand + "." + step
      remember([brand, "start", step])
    }
  }
  const zone = $(".drop")
  const select = $("#files")
  const commit = $("#commit")
  const selected = $("#selected")
  const batch = $(".batch")
  let chosen = []
  let id = existing?.id
  let files = []
  let objectURL
  let previewRevision = 0
  function clearSample() {
    previewRevision++
    const video = selected.querySelector("video")
    if (video) {
      video.pause()
      video.removeAttribute("src")
      video.load()
    }
    if (objectURL) URL.revokeObjectURL(objectURL)
    objectURL = null
  }
  clean = clearSample
  async function sample(index) {
    clearSample()
    const revision = previewRevision
    const file = files[index]
    const video = selected.querySelector("video")
    const info = $("#localInfo")
    video.closest(".screen").hidden = false
    info.textContent = t.localOnly
    $("#localFile").textContent = file.name
    selected.querySelectorAll("[data-preview]").forEach(b => b.setAttribute("aria-pressed", String(+b.dataset.preview === index)))
    function failed(e) {
      if (previewRevision !== revision) return
      video.closest(".screen").hidden = true
      info.textContent = e?.message === "zip" ? t.err_zip : t.localUnavailable
    }
    try {
      const data = await file.open()
      if (previewRevision !== revision) return
      objectURL = URL.createObjectURL(data)
      video.onerror = failed
      video.src = objectURL
    } catch (e) {
      failed(e)
    }
  }
  function selection() {
    const toggles = selected.querySelectorAll("input")
    chosen = files.filter((_, i) => !toggles.length || toggles[i].checked)
    $("#total").textContent = chosen.length ? count(chosen.length) : t.noneSelected
    $("#totalSize").textContent = size(chosen.reduce((sum, file) => sum + file.size, 0))
    commit.querySelector("button").disabled = !chosen.length
  }
  function pick(input) {
    if (!input.length || locked) return
    task(async () => {
      const rev = dialogRevision
      const next = await videos(input)
      if (rev !== dialogRevision) return
      clearSample()
      files = next
      batch.replaceChildren()
      $("#fileSteps").hidden = $("#importHint").hidden = true
      zone.hidden = true
      selected.innerHTML = `<div class="row"><strong id="total"></strong><small id="totalSize"></small></div>
        <div class="screen"><video muted controls playsinline preload="metadata" aria-label="${t.sampleClip}"></video></div>
        <strong id="localFile"></strong>
        <small class="block" id="localInfo" role="status"></small>
        ${files.length > 1 ? `<p class="caption">${t.sameCamera}</p><ul>${files.map((file,i) => `
          <li><label><input type="checkbox" checked>
          <span dir="auto">${h(file.name)}</span></label>
          <button type="button" data-preview="${i}" aria-label="${h(t.sampleClip + ' ' + file.name)}">${icon("play")}</button></li>`).join("")}</ul>` : ""}`
      selected.onchange = selection
      selected.onclick = e => {
        const b = e.target.closest("[data-preview]")
        if (b && !locked) sample(+b.dataset.preview)
      }
      selection()
      commit.hidden = selected.hidden = false
      $("#uploadFoot").innerHTML = btn("replace", t.replace, "", "link")
      $("[data-do=replace]").onclick = () => {
        if (locked) return
        select.value = ""
        select.click()
      }
      sample(0)
      panel.scrollTop = 0
    })
  }
  select.onchange = () => pick([...select.files])
  zone.ondragover = e => { e.preventDefault(); zone.classList.add("over") }
  zone.ondragleave = () => zone.classList.remove("over")
  zone.ondrop = e => {
    e.preventDefault()
    zone.classList.remove("over")
    pick([...e.dataTransfer.files])
  }
  commit.onsubmit = e => {
    e.preventDefault()
    task(async () => {
      if (!chosen.length) throw Error("select")
      const name = id ? "" : $("#name").value.trim()
      if (!id && !name) throw Error("name")
      const rev = dialogRevision
      clearSample()
      selected.hidden = commit.hidden = true
      $("#uploadFoot").replaceChildren()
      batch.innerHTML = `<strong>${t.keepOpen}</strong>
        <ul>${chosen.map(f => `<li><span>${h(f.name)}</span><small>${t.pending}</small></li>`).join("")}</ul>`
      let saved = 0
      const rows = batch.querySelectorAll("li")
      for (const [i, file] of chosen.entries()) {
        const row = rows[i]
        const state = row.querySelector("small")
        state.textContent = t.uploading
        try {
          const data = await file.open()
          if (rev !== dialogRevision) return
          const clip = await upload(id, brand, name, data, pct => {
            state.textContent = pct === 100 ? t.checking : `${t.uploading} ${pct}%`
          })
          if (rev !== dialogRevision) return
          if (!id) {
            id = clip.camera
            remember()
            $("#commit label").remove()
            $("#commit p").remove()
            $("#panel h3").textContent = name
            $("#panel [data-do=back]")?.remove()
          }
          saved++
          row.className = "ok"
          state.innerHTML = `${icon("check")}${t.saved} · ${elapsed(clip.duration)}`
        } catch (e) {
          if (rev !== dialogRevision) return
          if (!id && ["duplicate", "name", "camera_limit"].includes(e.message)) {
            commit.hidden = selected.hidden = false
            sample(files.indexOf(chosen[0]))
            batch.replaceChildren()
            if (e.message === "duplicate") throw Error("taken")
            throw e
          }
          row.className = "danger"
          state.textContent = error(e)
        }
      }
      await refresh(true)
      if (rev !== dialogRevision) return
      $(".batch strong").textContent = saved === chosen.length ? t.complete : saved ? t.partial : t.none
      select.value = ""
      files = chosen = []
      selected.replaceChildren()
      zone.hidden = false
      if (!saved) $("#fileSteps").hidden = $("#importHint").hidden = false
      $("#uploadFoot").innerHTML = saved ? primary("review", t.review, "recordings", id) : btn("close", t.close)
      $("#uploadFoot")?.scrollIntoView({ block: "nearest" })
    })
  }
}

function recordingPage() {
  if (!camera(cameraFilter)) cameraFilter = 0
  return `<div class="heading"><h1>${t.recordings}</h1>
      ${home.cameras.length ? btn("pickImport", t.files, "upload") : ""}
    </div>
    <div class="filters" ${home.cameras.length || dateFilter ? "" : "hidden"}>
      <label>${t.cameras}<select id="filter"><option value="0">${t.all}</option>
        ${home.cameras.map(c => `<option value="${c.id}" ${c.id === cameraFilter ? "selected" : ""}>${h(c.name)}</option>`).join("")}
      </select></label>
      <label>${t.date}<input type="date" min="1970-01-02" max="2200-01-01" id="date" value="${dateFilter}"></label>
    </div>
    <div class="library-head">
      <h2 id="firstDay" hidden></h2>
      <button id="fresh" class="link" data-do="refreshList" hidden>${t.fresh}</button>
      ${btn("clear", t.clear, "close", "link muted")}
    </div>
    <div id="results"></div><div id="paging" aria-live="polite"></div>`
}

content.addEventListener("error", e => {
  if (e.target.matches?.(".thumb img")) e.target.hidden = true
}, true)

function clipCard(c) {
  return `<button class="clip" data-do="play" data-id="${c.id}">
    <span class="thumb"><img src="/api/poster/${c.id}" loading="lazy" alt="">
      ${c.motion?.length ? motionTag() : ""}
      <span class="play">${icon("play")}</span><time>${elapsed(c.duration)}</time>
    </span>
    <span class="meta"><strong>${h(camera(c.camera)?.name || t.other)}</strong>
      <time datetime="${new Date(c.saved).toISOString()}">${localTime(c.saved)}${c.origin === "upload" ? " · " + t.upload : ""}</time>
    </span>
  </button>`
}

function dayCard(items) {
  const c = items[0]
  if (c.origin !== "capture" || !Number.isSafeInteger(c.sequence)) return clipCard(c)
  const line = timeline(items)
  const range = localTime(line.from) + " – " + localTime(line.until)
  const warnings = [(line.breaks.length || line.holds.length) && t.videoGaps, line.fill && t.audioFilled].filter(Boolean)
  const state = warnings.length ? warnings.join(" · ") : line.estimated ? t.timingUnknown : line.sessions.length ? t.separateRuns : ""
  return `<button class="clip recording-day" data-do="play" data-id="${c.id}">
    <span class="thumb"><img src="/api/poster/${c.id}" loading="lazy" alt=""><span class="play">${icon("play")}</span>
      ${line.marks.length ? motionTag() : ""}
    </span>
    <span class="meta">
      <strong>${h(camera(c.camera)?.name || t.other)}</strong><time>${range}</time>
      ${rail(line)}
      ${state ? `<span class="day-note${warnings.length ? " incomplete" : ""}">${state}</span>` : ""}
    </span>
  </button>`
}

async function openDay(c, initial) {
  const title = camera(c.camera)?.name || t.other
  dialog(title, `<div class="screen">
      <video id="movie" playsinline controls preload="metadata"></video>
    </div>
    <section class="day-player">
      <div class="row"><span>${localDate(c.saved)}</span><strong id="playTime"></strong></div>
      <div class="day-scrub">
        <div class="scrub-rail"></div>
        <input type="range" aria-label="${t.seekRecording}" id="timelineSeek" min="0" max="1" step="1" value="0" disabled>
      </div>
      <div class="row day-ends"><time id="firstTime"></time><time id="lastTime"></time></div>
      <div class="day-controls">
        <button id="daySound" type="button" aria-label="${t.soundControl}">${icon("volume")}</button>
        <button id="dayBack" type="button" aria-label="${t.backTen}">${icon("rewind")}</button>
        <button id="dayPlay" type="button" aria-label="${t.play}">${icon("play")}</button>
        <button id="dayNext" type="button" aria-label="${t.nextTen}">${icon("forward")}</button>
        <button id="dayFull" type="button" aria-label="${t.fullView}">${icon("expand")}</button>
      </div>
      <div id="coverageNote" class="coverage-note" hidden></div>
      <div id="timelineStatus" role="status">${t.loading}</div>
      <div class="event-list" role="group" aria-label="${t.motion}" hidden></div>
      <button type="button" class="link" id="partDetails" disabled>${t.currentPart}${icon("chevron")}</button>
    </section>`, {wide:true})
  const controller = new AbortController()
  clean = () => controller.abort()
  const read = () => readDay(c,request,controller.signal)
  try {
    const line = await read()
    if (controller.signal.aborted) return
    $("#partDetails").disabled = $("#timelineSeek").disabled = false
    playDay(panel,line,{t,localTime,read,initial,showFile:playClip,failed:showError,playSequence,signal:controller.signal})
  } catch (e) {
    if (!controller.signal.aborted) {
      $("#timelineStatus").textContent = ""
      showError(e)
    }
  }
}

function firstRecordingActions() {
  return `<div class="empty-actions">${primary("add", t.add, "plus")}${btn("pickImport", t.savedVideo, "upload", "link")}</div>`
}

async function list(append = false) {
  const results = $("#results")
  if (!results) return
  const version = ++listRevision
  const paging = $("#paging")
  if (!append) {
    results.replaceChildren()
    clips = []
    $("#fresh").hidden = true
    $("#firstDay").hidden = true
  }
  $("[data-do=clear]").hidden = !(dateFilter || cameraFilter)
  let from = 0
  let until = end
  if (dateFilter) {
    const day = new Date(dateFilter + "T00:00:00")
    from = day.getTime()
    day.setDate(day.getDate() + 1)
    until = day.getTime()
  }
  const before = clips.at(-1)?.id || end
  paging.textContent = t.loading
  try {
    const active = () => version === listRevision && results.isConnected
    const data = await readRecordingPage(`/api/clips/${cameraFilter}/${from}/${until}/`,before,request,active)
    if (!active()) return
    const known = new Set(clips.map(c => c.id))
    clips.push(...data.clips.filter(c => !known.has(c.id)))
    let lastDay = null
    let next = ""
    for (const group of byDay(clips)) {
      const day = localDate(group[0].saved)
      if (lastDay !== day) {
        const label = day === localDate(Date.now()) ? t.today : day
        if (lastDay === null) {
          $("#firstDay").textContent = label
          $("#firstDay").hidden = false
        } else next += `<h2>${label}</h2>`
        lastDay = day
      }
      next += dayCard(group)
    }
    results.innerHTML = next
    paging.innerHTML = data.more ? btn("more", t.more) : ""
    const filtered = dateFilter || cameraFilter
    $(".filters").hidden = !clips.length && !filtered
    if (!clips.length) {
      results.innerHTML = `<section class="blank">${icon("recordings")}
        <h2>${filtered ? t.noResults : t.noClips}</h2>
        ${filtered ? "" : home.cameras.length
          ? `<p>${t.noClipsInfo}</p><a class="btn" href="#cameras">${t.cameras}</a>`
          : firstRecordingActions()}</section>`
    }
  } catch (e) {
    if (version !== listRevision || !results.isConnected) return
    paging.innerHTML = `${error(e)} ${btn("refreshList", t.retry)}`
    if (!clips.length && !home.cameras.length) {
      results.innerHTML = `<section class="blank">${icon("recordings")}${firstRecordingActions()}</section>`
    }
  }
}

function play(id) {
  const c = clips.find(c => c.id === +id) || home.cameras.find(c => c.latest?.id === +id)?.latest
  if (!c) throw Error("missing")
  if (c.origin === "capture" && Number.isSafeInteger(c.sequence)) return openDay(c)
  playClip(c)
}

function motionJumps(clip) {
  if (!clip.motion?.length) return ""
  const buttons = clip.motion.map(([ticks]) => {
    const seconds = Math.floor(ticks / 9000) / 10
    const stamp = Math.floor(seconds / 60) + ":" + (seconds % 60).toFixed(1).padStart(4, "0").replace(/\.0$/, "")
    return `<button type="button" disabled aria-label="${t.playMotion} ${stamp}">${icon("play")}${stamp}</button>`
  })
  return `<div class="motion-jumps" role="group" aria-label="${t.argusMotion}">
    <strong>${t.motion}</strong><div>${buttons.join("")}</div>
  </div>`
}

function playClip(c) {
  const id = c.id
  const name = camera(c.camera)?.name || t.other
  const url = `/api/media/${c.id}`
  const quality = `${c.width} × ${c.height} · ${c.codec === "h264" ? "H.264" : "HEVC"} · ${c.depth}-bit · ${size(c.bytes)}`
  dialog(name, `<div class="screen">
      <video id="movie" controls playsinline preload="metadata" poster="/api/poster/${c.id}"></video>
    </div><p id="format" class="warning" hidden>${t.unsupported}</p>
    ${motionJumps(c)}
    <h3>${t.saved} ${stamp(c.saved)}</h3><small>${quality} · ${elapsed(c.duration)}</small>
    <div class="foot spread">
      ${square("delete", t.delete, "trash", c.id)}
      ${btn("check", t.check, "shield", "link", c.id)}
      <a class="btn primary" download="argus-${c.id}.mp4" href="${url}">${icon("download")}${t.download}</a>
    </div>`, { wide: true })
  const video = $("#movie")
  const jumps = panel.querySelector(".motion-jumps")
  if (jumps) video.onloadedmetadata = () => {
    jumps.querySelectorAll("button").forEach((button,i) => {
      const start = c.motion[i][0] / 90000
      button.disabled = start >= video.duration
      button.onclick = () => {
        video.currentTime = start
        video.play().catch(() => {})
      }
    })
  }
  video.onerror = async () => {
    if (!video.isConnected) return
    if (jumps) jumps.hidden = true
    let status
    try {
      const response = await fetch(url, {
        method: "HEAD", credentials: "omit", cache: "no-store", redirect: "error",
        signal: AbortSignal.timeout?.(8000)
      })
      status = response.status
    } catch {}
    if (!video.isConnected) return
    if (status === 403) return expired()
    const hint = $("#format")
    if (status !== 200) {
      video.closest(".screen").hidden = true
      hint.textContent = status === 507 ? t.clipLocationUnavailable
        : status === 404 ? t.err_missing : status === 409 ? t.err_changed : t.err_unknown
      panel.querySelector(".foot").innerHTML = primary("play", status === 507 ? t.driveRecovered : t.retry, "play", c.id)
    }
    hint.hidden = false
  }
  video.src = url
  video.play().catch(() => {})
  $("[data-do=delete]").onclick = () => confirmation(t.delete, t.deleteConfirm, `${name} · ${stamp(c.saved)}`,
    `${endpoint(c.camera)}/clips/${id}`, () => play(id))
}

async function check(id) {
  const button = $("[data-do=check]")
  const rev = dialogRevision
  button.disabled = true
  button.textContent = t.checking
  try {
    await request("/api/recheck/" + id, {})
    if (rev === dialogRevision) button.innerHTML = icon("check") + t.verified
  } catch (e) {
    if (rev === dialogRevision) {
      showError(e)
      button.textContent = t.retry
      button.disabled = false
    }
  }
}

function record(id) {
  if (driveNotice(home.storage)) return locations()
  const c = camera(id)
  const continuous = nativeRing(id) || ["vivint", "other"].includes(c.brand) || c.mode === "continuous"
  const rests = !continuous && !nativeRing(id) && ["eufy", "ring"].includes(c.brand)
  const choices = [15, 30, 60, 120]
  if (nativeRing(id)) choices.push(600)
  if (continuous) choices.push(0)
  dialog(c.name, `<form id="start"><label>${t.duration}
    <select id="length">${choices.map(s => `<option value="${s}" ${s === 30 ? "selected" : ""}>${s === 600 ? t.tenMinutes : s ? s + " " + t.seconds : t.continuous}</option>`).join("")}</select>
    </label>
    ${nativeRing(id) ? `<p class="aside">${t.recordSound}</p>` : ""}
    ${continuous ? `<p class="aside" id="continuous" hidden>${nativeRing(id) ? t.ringContinuous : t.continuousInfo}</p>` : ""}
    ${rests ? `<p>${c.mode === "events" ? t.eventInfo + " " : ""}${t.shortInfo}</p>` : ""}
    <div class="foot"><button class="btn primary">${icon("video")}${t.start}</button></div></form>`)
  if (continuous) $("#length").onchange = () => { $("#continuous").hidden = $("#length").value !== "0" }
  $("#start").onsubmit = e => {
    e.preventDefault()
    task(() => start(id, +$("#length").value))
  }
}

const nativeRing = id => camera(id)?.method === "ringLive"
const watchTime = id => nativeRing(id) ? 600 : 30

async function start(id, seconds, watch = false) {
  const revision = dialogRevision
  const handle = watch || nativeRing(id) ? crypto.getRandomValues(new Uint32Array(1))[0] || 1 : undefined
  const result = await request(endpoint(id) + "/start", { seconds, watch, viewer: handle }, "POST", undefined, watch && nativeRing(id))
  const initial = result instanceof Response ? result : null
  const job = initial ? JSON.parse(initial.headers.get("x-job")) : result
  const joined = job.watch || job.live ? handle : undefined
  if (!home || revision !== dialogRevision || document.hidden) {
    initial?.body?.cancel().catch(() => {})
    if (joined) leaveView(id,job.session,joined)
    if (home && !document.hidden) await refresh()
    return
  }
  home.jobs[id] = job
  preview(id, joined, initial)
  await refresh()
}

function viewerHeader(id) {
  const choices = home.cameras.filter(c => c.method !== "files" && !(home.jobs[c.id]?.retry_after > home.now))
  if (choices.length < 2) return
  const title = $("#dialogTitle")
  title.innerHTML = `<span>${h(camera(id).name)}</span>${icon("chevron")}
    <select aria-label="${t.switchCamera}">${choices.map(c => `<option value="${c.id}">${h(c.name)}</option>`).join("")}</select>`
  const input = title.querySelector("select")
  input.value = String(id)
  input.onchange = () => {
    const next = input.value
    input.value = String(id)
    if (next === String(id) || locked) return
    viewer.muteMic()
    task(() => start(next,watchTime(next),true))
  }
}

function recentClips(id,signal) {
  const location = camera(id)
  if (!location?.latest) return
  const recent = document.createElement("section")
  recent.className = "recent"
  recent.innerHTML = `<div class="row"><h3>${t.recent}</h3>
      <button data-do="review" data-id="${location.id}">${t.seeAll}${icon("chevron")}</button></div>
    <div class="recent-cards"></div>`
  panel.append(recent)
  function show(items) {
    const cards = recent.querySelector(".recent-cards")
    cards.replaceChildren(...byDay(items).slice(0,2).map(group => {
      const clip = group[0]
      const button = document.createElement("button")
      const time = new Date(clip.saved).toLocaleTimeString(language,{hour:"numeric",minute:"2-digit"})
      const day = localDate(clip.saved) === localDate(Date.now()) ? "" :
        new Date(clip.saved).toLocaleDateString(language,{month:"short",day:"numeric"}) + " · "
      button.innerHTML = `<span class="thumb"><img alt="" loading="lazy" src="/api/poster/${clip.id}">
          ${clip.motion?.length ? motionTag() : ""}
          <span class="play">${icon("play")}</span><time>${clip.sequence ? t.timeline : elapsed(clip.duration)}</time></span>
        <span>${day}${time}</span>`
      button.setAttribute("aria-label", [t.play,stamp(clip.saved),clip.motion?.length ? t.motion : ""].filter(Boolean).join(" · "))
      button.onclick = () => {
        if (locked) return
        if (clip.origin === "capture" && Number.isSafeInteger(clip.sequence)) {
          openDay(clip,clip.timing?.start_ms ?? clip.saved - clip.duration / 90)
        } else playClip(clip)
      }
      return button
    }))
  }
  show([location.latest])
  if (location.count < 2) return
  request(`/api/clips/${location.id}/0/${end}/${end}`).then(({clips}) => {
    if (!signal.aborted && clips.length && !recent.matches(":focus-within")) show(clips)
  }).catch(() => {})
}

function preview(id, handle, initial) {
  const job = home.jobs[id]
  const direct = Boolean(job.live && handle)
  const session = job.session
  const url = endpoint(id)
  dialog(camera(id).name,liveScreen(icon,t,direct),{wide:true})
  panel.classList.add("viewer")
  liveCamera = id
  liveSession = session
  viewHandle = handle
  stream = new AbortController()
  const signal = stream.signal
  viewerHeader(id)
  recentClips(id,signal)
  viewer = attachViewer({
    panel,t,icon,elapsed,url,session,viewer:handle,direct,initial,request,signal,refresh,expired,error,
    leave:close,
    save:() => task(async () => {
      const updated = await request(url+"/record",{session,viewer:handle})
      if (signal.aborted) return
      home.jobs[id] = updated
      liveStatus()
      await refresh()
    }),
    stop:() => actions.stop(id),
    review:() => review(id),
    restart:() => task(() => start(id,watchTime(id),true)),
  })
  liveStatus()
}

function liveStatus() {
  if (!liveCamera) return
  const job = home.jobs[liveCamera]
  if (job?.session !== liveSession) return close()
  $("#liveMotion").hidden = !recentMotion(job)
  viewer.update(job)
}

function adminSwitch() {
  return `<div class="admin-switch">
    <div>${icon("admin")}<div><strong>${t.adminMode}</strong><small>${t.onlyHere}</small></div></div>
    <button type="button" data-do="adminMode" role="switch" aria-checked="${admin}" aria-label="${t.adminMode}"><span></span></button>
  </div>`
}

function setAdmin() {
  if (!home) return
  admin = !admin
  try { sessionStorage.setItem("argus.admin", admin ? "on" : "off") } catch {}
  close()
  const next = admin ? "#admin" : "#storage"
  if (location.hash === next) render(true)
  else location.hash = next
}

function context(root) {
  return { root, t, language, h, icon, device, size, stamp, brandName, choices, request, dialog, close, task, refresh,
    setup, probe, testButton, showNotice, getHome: () => home, getShared: () => shared, adminSwitch, expired, showError,
    onLeave: fn => { clean = fn }, add: actions.add, manage,
    linkStatus: () => linkIssue ? "offline" : home?.linked ? "ready" : "missing",
    recentBridge: () => bridgeCatalog && Date.now() - bridgeCatalog.at < 300000 }
}

async function toolsForDevice(action, item) {
  const revision = dialogRevision
  try {
    const tools = await import("/devices.js")
    if (home && revision === dialogRevision) await tools[action](context(content), item)
  } catch (err) { showError(err) }
}

function specialPage(view) {
  const root = document.createElement("div")
  root.innerHTML = `<div class="wait" role="status">${t[view]}…</div>`
  content.replaceChildren(root)
  const assets = view === "admin" ? import("/health.js") : import("/devices.js")
  assets.then(module => {
    if (!root.isConnected || !home || page() !== view) return
    disposePage = module.mount(context(root))
  }).catch(() => {
    if (root.isConnected) root.innerHTML = btn("reload", t.retry, "link")
  })
}

function render(force) {
  const where = page()
  if (!force && displayed === where && ["devices", "admin"].includes(where)) {
    if (where === "devices") disposePage?.update?.()
    return
  }
  disposePage?.()
  disposePage = null
  const changedPage = displayed !== where
  displayed = where
  const ready = Object.values(home.jobs).map(j => [j.retry_after > home.now, recentMotion(j), savingDelayed(j)])
  const key = JSON.stringify([page(), language, admin, shared, linkIssue, home.linked, home.cameras, home.jobs, home.storage.limit, home.storage.reserve, home.storage.bytes, home.storage.pending, home.storage.state, home.destination, home.drive_setup, where === "storage" && home.storage_task, where === "storage" ? Math.floor(home.storage.free / 1048576) : storageAlert(), home.lab, ready])
  if (!force && key === previous) return
  previous = key
  if (!force && page() === "recordings" && $("#fresh")) {
    $("#fresh").hidden = false
    return
  }
  if (!force && page() === "cameras" && $(".cameras") && sortedCameras().length) {
    const cards = document.querySelectorAll("[data-card]")
    const sorted = sortedCameras()
    if (cards.length === sorted.length && sorted.every((c, i) => cards[i].dataset.card === String(c.id))) {
      for (const [i, c] of sorted.entries()) {
        const html = cameraCard(c)
        const card = cards[i]
        if (card.dataset.version === html) continue
        const current = card.contains(document.activeElement) ? document.activeElement.dataset.do : null
        const tpl = document.createElement("template")
        tpl.innerHTML = html
        const update = tpl.content.firstElementChild
        updateCamera(card, update)
        card.dataset.version = html
        if (current && !card.contains(document.activeElement)) card.querySelector(`[data-do="${current}"]`)?.focus({ preventScroll: true })
      }
      $("#spaceAlert").innerHTML = storageAlert()
      applySearch()
      return
    }
  }
  header()
  if (where === "devices" || where === "admin") specialPage(where)
  if (where === "cameras") {
    content.innerHTML = renderCameras()
    const field = $("#cameraQuery")
    if (field) field.oninput = () => { query = field.value; applySearch() }
    applySearch()
  }
  if (page() === "storage") {
    const finder = !force && $("#newDrives")
    const focused = document.activeElement
    content.innerHTML = storagePage()
    const slot = $("#newDrives")
    if (finder && slot && finder.dataset.revision === slot.dataset.revision) {
      slot.replaceWith(finder)
      if (finder.contains(focused)) focused.focus({ preventScroll:true })
    }
    scanDrives()
  }
  if (page() === "recordings") {
    content.innerHTML = recordingPage()
    $("#filter").onchange = e => { cameraFilter = +e.target.value; list() }
    $("#date").onchange = e => { dateFilter = e.target.value; list() }
    list()
  }
  if (changedPage && matchMedia("(prefers-reduced-motion: no-preference)").matches && !document.activeElement?.matches(":focus-visible")) {
    const easing = "cubic-bezier(.23, 1, .32, 1)"
    content.animate([{ opacity: .55, transform: "translateY(5px)" }, { opacity: 1, transform: "none" }],
      { duration: 190, easing })
    $(".optics .barrel")?.animate([{ transform: "rotate(-18deg) scale(.9)" }, { transform: "none" }],
      { duration: 460, easing })
  }
}

function schedule(ms, force = false) {
  clearTimeout(timer)
  if (!document.hidden) timer = setTimeout(() => refresh(force), ms)
}

async function refresh(force = false) {
  const revision = ++loading
  clearTimeout(timer)
  let result
  try {
    result = await request("/api/home")
  } catch (e) {
    if (revision === loading) {
      if (liveCamera && $("#liveHint")) $("#liveHint").textContent = t.stale
      $("#offline").hidden = false
      $("#offline").textContent = e.message === "forbidden" ? t.forbidden : t.offline
      if (!home) content.innerHTML = btn("reload", t.retry, "link")
      schedule(5000, true)
    }
    return
  }
  if (revision !== loading) return
  $("#offline").hidden = true
  const first = !home
  if (!result.linked) {
    linkIssue = false
    shared = []
    linkTime = 0
  } else if (first || force || Date.now() - linkTime > 15000) {
    try {
      const data = await request("/api/connections")
      if (revision !== loading) return
      shared = data.devices.map(item => ({...item, linked:true, id:"x"+item.id}))
      linkIssue = false
    } catch (e) {
      if (revision !== loading || e.message === "forbidden") return
      shared = []
      linkIssue = true
    }
    linkTime = Date.now()
  }
  home = result
  if (first) renewAlerts(request)
  updateAlerts(home, ids => {
    if (panel.open) return
    const id = ids.length === 1 ? ids[0] : ""
    const name = camera(id)?.name
    showNotice("")
    const link = document.createElement("button")
    link.textContent = name ? t.alertMotion + " · " + name : t.alertMotion
    link.dataset.do = "review"
    link.dataset.id = id
    $("#notice").appendChild(link)
  })
  if (home.storage_task && panel.open && !locked && lockStorageForm()) showError(Error("storage_busy"))
  render(force)
  if (page() === "storage") scanDrives()
  if (first && !openLink()) resumeSetup()
  phoneResult()
  liveStatus()
  const running = (home.storage_task && page() === "storage") || home.destination.connecting || handoff || Object.values(home.jobs).some(j => active(j) || (j.retry_after > home.now && j.retry_after - home.now < 9000))
  schedule(running ? 1000 : 8000)
  return true
}

function review(id) {
  close()
  cameraFilter = +id
  dateFilter = ""
  if (page() === "recordings") render(true)
  else location.hash = "recordings"
}

function archiveBrand() {
  dialog(t.savedVideo, [...Object.entries(brands), ["other",t.other]].map(([brand,label]) =>
    btn("archive", label, "video", "line", brand)).join(""))
}

function pickImport() {
  if (!home.cameras.length) return archiveBrand()
  if (cameraFilter || home.cameras.length === 1) return importClips(cameraFilter || home.cameras[0].id)
  dialog(t.files, home.cameras.map(c => btn("import", h(c.name), "video", "line", c.id)).join("")
    + btn("archiveBrand", t.other, "plus", "line"))
}

const actions = {
  close,
  alerts: () => alertSettings({ dialog, t, request, task }),
  appearance: () => appearance.open({ dialog, t, icon }),
  language: () => {
    language = language === "en" ? "vi" : "en"
    t = strings(language)
    try { localStorage.setItem("argus-home-lang", language) } catch {}
    if (home) render(true)
    else { header(); refresh(true) }
  },
  install,
  adminMode: setAdmin,
  pin: togglePin,
  access: () => dialog(t.access, (home?.lab ? `<p>${t.accessLab}</p>` :
    `<p>${home?.all_serve_users ? t.accessServe : t.accessInfo}</p><div class="address">${h(location.origin)}</div><p>${t.transport}</p>${offerInstall() ? installLink() : ""}`)
    + (home ? adminSwitch() + `<p class="caption">${t.sharedChanges}</p>` : "")),
  guide: () => setupGuide(panel.open ? "add" : "home"),
  add: () => { remember(); dialog(page() === "devices" ? t.addDevice : t.add, primary("discover", t.discover, "scan") + choices(), { brands: true }) },
  discover: () => toolsForDevice("discover",panel.open),
  setup: brand => toolsForDevice("connect",brand),
  linked: id => toolsForDevice("watch",shown(id)),
  deviceInfo: id => toolsForDevice("details",shown(id)),
  phone,
  back: id => {
    if (id === "flow") return
    if (id.startsWith("setup-")) return setup(id.slice(6))
    if (id === "home") return close()
    if (id === "add") return actions.add()
    manage(id)
  },
  manage,
  edit: id => {
    const current = camera(id)
    if (["ring", "vivint"].includes(current.brand) && home[current.brand]) return toolsForDevice("accountSettings",current)
    setup(current.brand,current)
  },
  remove: id => confirmation(t.remove, t.removeConfirm, camera(id).name, endpoint(id), () => manage(id)),
  quota,
  locations,
  rescanDrives: () => scanDrives(true),
  import: importClips,
  pick: () => $("#files").click(),
  pickImport,
  archiveBrand,
  archive: brand => newImport(brand, brand, archiveBrand),
  review,
  play,
  check,
  record,
  preview: id => home.jobs[id]?.watch || home.jobs[id]?.live ? task(() => start(id, watchTime(id), true)) : preview(id),
  watch: id => task(() => start(id, watchTime(id), true)),
  stop: id => task(async () => {
    const session = liveCamera ? liveSession : home.jobs[id]?.session
    if (!session) return
    await request(endpoint(id) + "/stop", { session })
    await refresh()
  }),
  clear: () => review(0),
  refreshList: () => refresh(true),
  more: () => list(true),
  reload: () => refresh(true),
}

document.addEventListener("click", e => {
  const link = e.target.closest("a[href='#recordings']")
  if (link) {
    cameraFilter = 0
    dateFilter = ""
    if (home && page() === "recordings") render(true)
  }
  const button = e.target.closest("[data-do]")
  if (button?.dataset.do === "close" && testing) return testing.abort()
  if (!button?.isConnected || locked) return
  const action = actions[button.dataset.do]
  if (action) {
    try { action(button.dataset.id) } catch (e) { showError(e) }
  }
})

function openLink() {
  const upload = location.hash.match(/^#import\/(\d{1,16})(?:\/(homeWeb|classic|webRing))?$/)
  if (upload) {
    history.replaceState(null, "", "#cameras")
    if (camera(upload[1])) importClips(upload[1], upload[2])
    else showNotice(t.err_missing)
    return true
  }
  const m = location.hash.match(/^#add\/(eufy|vivint|nest|ring|other)(?:\/([A-Za-z]{1,12}))?$/)
  if (!m) return false
  history.replaceState(null, "", "#cameras")
  if (["ring", "vivint", "eufy"].includes(m[1]) && !m[2] && home[m[1]]) {
    remember()
    toolsForDevice("connect",m[1])
    return true
  }
  remember([m[1], ...stepPath(m[2])])
  resumeSetup()
  if (!panel.open) setup(m[1])
  return true
}

window.addEventListener("pagehide", () => { if (liveCamera) close() })
window.addEventListener("hashchange", () => {
  if (!locked) close()
  if (home) render(true)
  if (location.hash !== "#content") window.scrollTo({ top: 0 })
  if (home && !locked) openLink()
})
document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    clearTimeout(timer)
    viewer?.background()
  } else if (!locked) refresh()
  else schedule(1000)
})
header()
refresh(true)
if (window.isSecureContext && "serviceWorker" in navigator) {
  navigator.serviceWorker.register("/sw.js", { updateViaCache: "none" }).catch(() => {})
}
