const preference = "argus.alerts.inApp"
let foreground = true
try { foreground = sessionStorage.getItem(preference) !== "off" } catch {}
let registered = false
let warning = false
let subscription
let pending = Promise.resolve()
function serialize(work) {
  if (navigator.locks) return navigator.locks.request("argus-alerts",work)
  const result = pending.then(work)
  pending = result.catch(() => {})
  return result
}

const observed = new Map()
const sent = new Map()

function appleTab() {
  return (/iPhone|iPad|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1)) &&
    !navigator.standalone && !matchMedia("(display-mode: standalone)").matches
}

function canPush() {
  return isSecureContext && "Notification" in window && "PushManager" in window && "serviceWorker" in navigator
}

async function manager() {
  let timer
  try {
    const registration = await Promise.race([navigator.serviceWorker.ready,
      new Promise((_,reject) => { timer = setTimeout(() => reject(Error("alert_device")), 8000) })])
    return registration.pushManager
  } finally {
    clearTimeout(timer)
  }
}

function call(request, action, sub) {
  let subscription
  if (sub) {
    const { endpoint, keys } = sub.toJSON()
    subscription = {endpoint, keys}
  }
  return request("/api/alerts", { action, subscription })
}

function enabled(on) {
  registered = on
  warning = false
}

async function remove(request, sub) {
  let detached = !sub
  if (sub) {
    try { await call(request, "remove", sub); detached = true } catch {}
    try { if (await sub.unsubscribe()) detached = true } catch {}
  }
  if (!detached) throw Error("alert_device")
  subscription = null
  enabled(false)
}

export async function renewAlerts(request) {
  if (!canPush() || appleTab() || Notification.permission !== "granted") {
    enabled(false)
    return
  }
  try {
    await serialize(async () => {
      subscription = await (await manager()).getSubscription()
      const status = subscription && await call(request,"renew",subscription)
      enabled(status?.active === true)
    })
  } catch {
    registered = false
    warning = true
  }
}

function decode(value) {
  const base = value.replaceAll("-", "+").replaceAll("_", "/")
  const raw = atob(base.padEnd(Math.ceil(base.length/4)*4,"="))
  if (raw.length !== 65 || raw.charCodeAt(0) !== 4) throw Error("alert_device")
  return Uint8Array.from(raw, c => c.charCodeAt(0))
}

async function enable(request) {
  const push = await manager()
  const {key} = await call(request, "key")
  const applicationServerKey = decode(key)
  const existing = await push.getSubscription()
  const current = existing?.options?.applicationServerKey
  if (current && new Uint8Array(current).join() !== applicationServerKey.join()) {
    if (!await existing.unsubscribe()) throw Error("alert_device")
  }
  const candidate = await push.getSubscription() || await push.subscribe({userVisibleOnly:true, applicationServerKey})
  try {
    await call(request, "subscribe", candidate)
  } catch (e) {
    if (!existing || existing.endpoint !== candidate.endpoint) await candidate.unsubscribe().catch(() => {})
    throw e
  }
  subscription = candidate
  enabled(true)
}

export function alertSettings({dialog, t, request, task}) {
  const ios = appleTab()
  const capable = !ios && canPush()
  dialog(t.alerts, `
    <button class="line alert-option" id="inAppToggle" aria-pressed="${foreground}"><span>${t.inApp}</span><i></i></button>
    <button class="line alert-option" id="pushToggle" aria-pressed="${registered}" ${capable ? "" : "disabled"} aria-describedby="pushHelp">
      <span>${t.onDevice}</span><i></i>
    </button>
    <p class="muted alert-help" id="pushHelp"></p>
    <div id="alertStatus" role="status"></div>`)
  const local = document.getElementById("inAppToggle")
  const push = document.getElementById("pushToggle")
  const help = document.getElementById("pushHelp")
  const status = document.getElementById("alertStatus")
  function render() {
    push.setAttribute("aria-pressed", String(registered))
    help.textContent = ios ? t.alertIOS : !capable ? t.alertUnsupported :
      Notification.permission === "denied" ? t.alertDenied : t.alertInfo
    status.textContent = warning ? t.alertFailed : ""
  }
  local.onclick = () => {
    foreground = !foreground
    try { sessionStorage.setItem(preference,foreground ? "on" : "off") } catch {}
    local.setAttribute("aria-pressed", String(foreground))
  }
  push.onclick = () => task(async () => {
    status.textContent = t.alertUpdating
    push.disabled = true
    try {
      const turnOn = !registered
      if (turnOn && Notification.permission !== "granted" && await Notification.requestPermission() !== "granted") throw Error("alert_denied")
      await serialize(async () => {
        if (turnOn) await enable(request)
        else await remove(request,await (await manager()).getSubscription() || subscription)
      })
    } catch (e) {
      warning = e.message !== "alert_denied"
      render()
      if (e.message === "alert_denied") status.textContent = t.alertDenied
      else if (e.message === "alert_limit") status.textContent = t.alertLimit
      return
    } finally {
      push.disabled = false
    }
    render()
    status.textContent = registered ? t.alertOn : t.alertOff
  })
  render()
  if (capable && Notification.permission === "granted") {
    push.disabled = true
    push.setAttribute("aria-busy","true")
    renewAlerts(request).then(() => {
      push.disabled = false
      push.removeAttribute("aria-busy")
      render()
    })
  }
}

export function updateAlerts(home, send) {
  for (const key of observed.keys()) {
    if (!home.jobs[key]) { observed.delete(key); sent.delete(key) }
  }
  const ids = []
  for (const [id, job] of Object.entries(home.jobs)) {
    const when = job.last_motion_ms
    if (!when || observed.get(id) === when) continue
    observed.set(id,when)
    const age = home.now - when
    if (job.phase !== "recording" || job.watch || !foreground || document.hidden || age < 0 || age > 10000) continue
    const before = sent.get(id)
    if (before && when > before && when - before < 20000) continue
    sent.set(id,when)
    ids.push(id)
  }
  if (ids.length) send(ids)
}
