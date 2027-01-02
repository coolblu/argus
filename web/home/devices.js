const target = id => document.getElementById(id)
const video = d => d.kind === "camera" || d.kind === "doorbell"
const lang = ctx => (en,vi) => ctx.language === "vi" ? vi : en
const button = (id, text, style = "btn") => `<button type="button" class="${style}" id="${id}">${text}</button>`

function kindName(ctx, key) {
  const tr = lang(ctx)
  return ({camera:tr("Camera","Camera"),doorbell:tr("Video doorbell","Chuông cửa có hình"),
    hub:tr("Smart hub","Bộ trung tâm"),contact:tr("Door or window","Cửa ra vào hoặc cửa sổ"),
    glass:tr("Glass break","Vỡ kính"),motion:tr("Motion sensor","Cảm biến chuyển động"),
    safety:tr("Safety sensor","Cảm biến an toàn"),other:tr("Other device","Thiết bị khác")})[key] || ctx.t.devices
}

function stateName(ctx, item) {
  const tr = lang(ctx)
  if (item.state === "on" || item.state === "off") {
    const values = item.kind === "contact" ? [tr("Closed","Đóng"),tr("Open","Mở")] :
      item.kind === "motion" ? [tr("No motion reported","Không báo chuyển động"),tr("Motion reported","Báo chuyển động")] :
      [tr("Clear","Không có cảnh báo"),tr("Alert","Cảnh báo")]
    return values[Number(item.state === "on")]
  }
  if (item.state === "unknown") return tr("Status unknown","Chưa rõ trạng thái")
  if (item.state === "unavailable") return ctx.t.viewUnavailable
  if (!video(item)) return tr("Reported available","Được báo là khả dụng")
  return item.live ? ctx.t.linkedView : tr("Status only","Chỉ trạng thái")
}

function options(ctx, rows) {
  const {h,icon} = ctx
  return `<div class="options">${rows.map(([glyph,title,hint],i) => `<button type="button" class="option" id="pick-${i}">
    <span class="tile">${icon(glyph)}</span><span><strong>${h(title)}</strong>${hint ? `<small>${h(hint)}</small>` : ""}</span>${icon("chevron")}</button>`).join("")}</div>`
}

function present(ctx, title, intro, rows, back, extra = "") {
  ctx.dialog(title, intro + options(ctx, rows) + extra, {back:back ? "flow" : null})
  rows.forEach((row,i) => { target("pick-"+i).onclick = row[3] })
  if (back) document.querySelector("#panel [data-do=back]").onclick = back
}

const guides = {
  eufy:"https://github.com/mega-yfue/ha-eufy-sdk",
  vivint:"https://github.com/natekspencer/ha-vivint",
  nest:"https://www.home-assistant.io/integrations/nest/",
  ring:"https://www.home-assistant.io/integrations/ring/",
}

function about(ctx, profile, back) {
  const tr = lang(ctx), {h,t,icon,brandName,linkStatus} = ctx
  const name = brandName(profile.brand)
  const state = linkStatus()
  const enabled = state === "ready"
  const provider = {eufy:"eufy_sdk",vivint:"vivint",ring:"ring",nest:"nest"}[profile.brand]
  const resume = () => {
    try { sessionStorage.setItem("argus.connect",profile.brand) } catch {}
  }
  const setup = enabled ? `<div class="account-links">
    <a class="btn primary" id="provider" href="https://my.home-assistant.io/redirect/config_flow_start/?domain=${provider}" target="_blank" rel="noopener noreferrer">${tr("Set up","Thiết lập")} ${h(name)} ${icon("open")}</a>
    <a class="link" id="shareDevices" href="https://my.home-assistant.io/redirect/integration/?domain=argus_home" target="_blank" rel="noopener noreferrer">${tr("Already linked? Choose devices","Đã liên kết? Chọn thiết bị")} ${icon("open")}</a></div>` : ""
  const steps = enabled ? [
    tr("Open Home Assistant and check that this device is visible under the correct account.","Mở Home Assistant và kiểm tra thiết bị trong đúng tài khoản."),
    tr("In Argus Home, choose Reconfigure to share devices.","Trong Argus Home, chọn Cấu hình lại để chia sẻ thiết bị."),
  ] : [
    t.err_link_unavailable,
    tr("Link the brand in Home Assistant, then choose what to share with Argus.","Liên kết hãng trong Home Assistant rồi chọn thiết bị chia sẻ với Argus."),
  ]
  const note = ({
    ring:tr("Choose Live View in Home Assistant. A recording plan may be needed for past events. Use the doorbell on demand.","Chọn Live View trong Home Assistant. Sự kiện cũ có thể cần gói trả phí. Chỉ mở chuông cửa khi cần."),
    nest:tr("Google requires Device Access and a one-time registration fee. Check that the camera is online in Google Home first.","Google yêu cầu Device Access và phí đăng ký một lần. Kiểm tra camera trực tuyến trong Google Home trước."),
    vivint:tr("Keep your monitoring and panel settings intact. Only share the specific cameras, hub and sensors you want to see.","Giữ nguyên giám sát và cài đặt báo động. Chỉ chia sẻ camera, trung tâm và cảm biến bạn muốn xem."),
    eufy:tr("The eufy integration needs its own linked bridge. Verify the device label and lens before watching.","Tích hợp eufy cần cầu nối đã liên kết. Kiểm tra nhãn thiết bị và ống kính trước khi xem."),
  })[profile.brand]
  ctx.dialog(name + " · Home Assistant", `<p>${note}</p>
    ${setup}<ol class="steps">${steps.map(s => `<li>${s}</li>`).join("")}<li>${tr("Return here to see shared devices.","Quay lại đây để xem thiết bị được chia sẻ.")}</li></ol>
    <p class="aside">${icon("shield")}${tr("Optional community software can lose access after vendor changes. Everyone in Argus can see shared devices. No alarm controls are available here.","Phần mềm cộng đồng có thể mất truy cập khi hãng thay đổi. Mọi người trong Argus đều thấy thiết bị đã chia sẻ. Không có điều khiển báo động ở đây.")}</p>
    <a class="guideLink" href="${guides[profile.brand]}" target="_blank" rel="noopener noreferrer">${h(name)} · ${t.guide}${icon("open")}</a>
    <div class="foot">${button("lookup",tr("Check again","Kiểm tra lại"),"btn primary")}</div>
    <p id="result" role="status"></p>`,{back:"flow"})
  document.querySelector("#panel [data-do=back]").onclick = back
  const check = target("lookup")
  const current = new Set(ctx.getShared().map(d => d.id))
  async function checkDevices(manual) {
    if (document.hidden || !check.isConnected || check.disabled) return
    check.disabled = true
    try {
      const updated = await ctx.refresh(true)
      if (!check.isConnected) return
      if (!updated) {
        target("result").textContent = t.offline
        return
      }
      const devices = ctx.getShared().filter(d => d.brand === profile.brand)
      if (devices.length && (manual || devices.some(d => !current.has(d.id)))) return sharedList(ctx,profile.brand,back)
      if (linkStatus() !== state) return about(ctx,profile,back)
      if (manual) target("result").textContent = enabled ?
        tr("No shared devices from this brand yet.","Chưa có thiết bị chia sẻ của hãng này.") :
        tr("The connector is still unavailable. You can finish later.","Cầu nối chưa khả dụng. Bạn có thể hoàn tất sau.")
    } finally { check.disabled = false }
  }
  if (enabled) {
    target("provider").onclick = resume
    target("shareDevices").onclick = resume
  }
  const resumeFromAccount = () => checkDevices(false).catch(ctx.showError)
  document.addEventListener("visibilitychange",resumeFromAccount)
  ctx.onLeave(() => {
    document.removeEventListener("visibilitychange",resumeFromAccount)
    try { sessionStorage.removeItem("argus.connect") } catch {}
  })
  check.onclick = () => ctx.task(() => checkDevices(true))
}

export async function discover(ctx, inDialog) {
  const {t, h, icon} = ctx, tr = lang(ctx)
  const back = inDialog ? ctx.add : ctx.close
  const searching = tr("Listening for cameras…","Đang tìm camera…")
  const manual = tr("Choose a brand","Chọn hãng")
  const retry = tr("Find again","Tìm lại")
  const other = tr("Missing a camera? Choose its brand to see other ways to connect.","Thiếu camera? Chọn hãng để xem cách kết nối khác.")
  present(ctx,t.discover,`<div role="status" class="looking">${icon("signal")}${searching}</div>
    <p>${t.discoverExplain}</p>`,[],back)
  const stop = new AbortController()
  const timer = setTimeout(() => stop.abort(), 9000)
  let left = false
  ctx.onLeave(() => { left = true; stop.abort(); clearTimeout(timer) })
  let data, error
  try {
    data = await ctx.request("/api/setup/discover", {}, "POST", stop.signal)
  } catch (e) {
    if (e.message === "forbidden") return
    error = t["err_" + e.message] || t.err_discovery_unavailable
  } finally {
    clearTimeout(timer)
  }
  if (left) return
  const cameras = data?.cameras || []
  const explain = cameras.length ?
    tr("Choose a device to check its picture. Nothing has been opened or saved.","Chọn thiết bị để kiểm tra hình ảnh. Chưa mở hay lưu nội dung nào.") :
    tr("No local feeds found. Choose your camera brand.","Không tìm thấy luồng cục bộ. Hãy chọn hãng camera.")
  const partial = tr("Only part of the search completed.","Chỉ hoàn tất một phần tìm kiếm.")
  function results() {
    const rows = cameras.map((item,index) => {
      const type = item.port ? "RTSP" : "ONVIF"
      const status = item.path ? tr("Ready to test","Có thể thử") : tr("Needs a stream path","Cần đường dẫn luồng")
      return ["video",item.name || type + " · " + (index + 1),type + " · " + item.address + " · " + status,
        () => review(ctx,item,results)]
    })
    const title = cameras.length ? tr("Found on your network","Tìm thấy trên mạng") : t.discover
    const info = `<p role="status">${h(error || explain)}</p>${data?.partial ? `<p class="warning">${partial}</p>` : ""}`
    if (!cameras.length && !error) {
      ctx.dialog(t.discover,info + ctx.choices() + `<div class="foot">${button("again",retry,"link")}</div>`,{brands:true,back:"flow"})
      document.querySelector("#panel [data-do=back]").onclick = back
      target("again").onclick = () => discover(ctx,inDialog)
      return
    }
    const footer = `<p class="aside">${other}</p><div class="foot spread">
      ${button("again",retry,"link")}${button("chooseBrand",manual,cameras.length ? "btn" : "btn primary")}</div>`
    present(ctx,title,info,rows,back,footer)
    target("again").onclick = () => discover(ctx,inDialog)
    target("chooseBrand").onclick = ctx.add
  }
  results()
}

function review(ctx, item, back) {
  const tr = lang(ctx), {t,h,brandName} = ctx
  const title = item.name || (item.port ? "RTSP" : "ONVIF")
  const fill = tr("This device announced a video service. Check the picture before saving.","Thiết bị đã thông báo dịch vụ video. Kiểm tra hình ảnh trước khi lưu.")
  const need = tr("Use the RTSP path published by the camera or bridge. Its control address alone doesn’t provide video.","Dùng đường dẫn RTSP mà camera hoặc cầu nối cung cấp. Địa chỉ điều khiển không cung cấp video.")
  const brands = ["other","eufy","vivint","nest","ring"].map(id =>
    `<option value="${id}">${h(brandName(id))}</option>`).join("")
  const fields = `<div class="discovery-fields"><label>${tr("RTSP port","Cổng RTSP")}
      <input required id="streamPort" type="number" min="1" max="65535" value="${h(item.port || 554)}"></label>
    <label>${tr("Stream path","Đường dẫn luồng")}
      <input id="streamPath" type="password" required maxlength="256" autocomplete="new-password" autocapitalize="none" spellcheck="false" placeholder="/…" value="${h(item.path || "")}"></label></div>`
  ctx.dialog(title, `<p>${h(item.address)} · ${item.port ? "RTSP" : "ONVIF"}</p>
    <p>${item.path ? fill : need}</p>
    <form id="foundCamera" autocomplete="off">
      <label>${t.brand}<select id="foundBrand">${brands}</select></label>
      ${item.path ? `<details class="extra"><summary>${t.method} · RTSP</summary>${fields}</details>` : fields}
      <label class="bridge-check"><input id="fromBridge" type="checkbox">${tr("Shared by a bridge","Qua cầu nối")}</label>
      <small id="foundNote" class="block" hidden>${t.bridgeHelp}</small>
      ${ctx.testButton("discovered")}
    </form><div class="foot">${button("useBrand",tr("Set up another way","Chọn cách thiết lập khác"),"link")}</div>`, {back:"flow"})
  document.querySelector("#panel [data-do=back]").onclick = back
  target("useBrand").onclick = ctx.add
  const brand = target("foundBrand"), bridge = target("fromBridge"), note = target("foundNote")
  bridge.onchange = () => { note.hidden = !bridge.checked }
  let preference = false
  brand.onchange = () => {
    if (!bridge.disabled) preference = bridge.checked
    bridge.disabled = ["ring","nest"].includes(brand.value)
    bridge.checked = bridge.disabled || preference
    bridge.onchange()
  }
  target("foundCamera").onsubmit = event => {
    event.preventDefault()
    const path = target("streamPath").value.trim()
    if (!path.startsWith("/") || /[\s\\?#@]/.test(path) || path.includes("//") || /(^|\/)\.{1,2}(\/|$)/.test(path)) {
      ctx.showError(Error("discovery_path"))
      return
    }
    const source = `rtsp://${item.address}:${Number(target("streamPort").value)}${path}`
    ctx.probe(brand.value,bridge.checked ? "bridge" : "direct",source,null,back,item.name)
  }
}

function sharedList(ctx, brand, back) {
  const rows = ctx.getShared().filter(d => d.brand === brand).map(d => [video(d) ? "video" : "signal",d.name,stateName(ctx,d),
    () => details(ctx,d,() => sharedList(ctx,brand,back))])
  rows.push(["plus",lang(ctx)("Share another device","Chia sẻ thiết bị khác"),"Home Assistant",() => about(ctx,{brand},back)])
  present(ctx,ctx.brandName(brand),`<p>${ctx.t.sharedFrom}</p>`,rows,back)
}

function linkOption(ctx, profile, back) {
  const tr = lang(ctx)
  const found = ctx.getShared().filter(d => d.brand === profile.brand).length
  return ["devices",found ? tr("Shared devices","Thiết bị chia sẻ") + " · " + found : tr("Link through Home Assistant","Liên kết qua Home Assistant"),
    found ? tr("Choose a device by name","Chọn thiết bị theo tên") : ctx.linkStatus() === "ready" ?
    tr("Choose what your household can see","Chọn thiết bị mà gia đình được xem") : t.err_link_unavailable,
    () => found ? sharedList(ctx,profile.brand,back) : about(ctx,profile,back)]
}

function hint(ctx, d) {
  const tr = lang(ctx)
  if (!video(d) && !ctx.getHome().linked)
    return tr("Save details for reference. Check live status in the original app. Argus can’t control your alarm.","Lưu thông tin để tham khảo. Xem trạng thái trong ứng dụng gốc. Argus không điều khiển báo động.")
  if (!video(d)) return tr("Keep monitoring in the original app. Argus can show a shared status, never arm or disarm the system.","Tiếp tục giám sát trong ứng dụng gốc. Argus chỉ hiển thị trạng thái chia sẻ và không điều khiển báo động.")
  if (d.brand === "eufy") {
    return tr("If Storage shows NAS (RTSP), use that feed. Otherwise check for an existing bridge. Solar power alone doesn’t mean continuous video.","Nếu Bộ nhớ có NAS (RTSP), hãy dùng luồng đó. Nếu không, kiểm tra cầu nối đã có. Năng lượng mặt trời không đảm bảo video liên tục.")
  }
  if (d.brand === "vivint") return tr("A camera address alone can’t open video. Leave the alarm and monitoring unchanged. Check Playback separately for history.","Chỉ địa chỉ camera chưa mở được video. Giữ nguyên báo động và giám sát. Kiểm tra Playback riêng để xem lịch sử.")
  if (d.brand === "ring") return tr("Start with Live View. Without a recording plan, don’t rely on saved events. A wired doorbell still needs short sessions.","Bắt đầu bằng xem trực tiếp. Khi không có gói ghi hình, đừng dựa vào sự kiện đã lưu. Chuông có dây vẫn cần phiên ngắn.")
  if (d.brand === "nest") return tr("Check that Google Home shows a current picture. For Nest Cam (battery), check whether it’s plugged in. Use a connection that renews Google’s live session.","Kiểm tra hình ảnh hiện tại trong Google Home. Với Nest Cam dùng pin, kiểm tra nguồn điện. Dùng kết nối tự gia hạn phiên trực tiếp của Google.")
  return tr("Use the camera’s published local video feed.","Dùng luồng video nội bộ mà camera cung cấp.")
}

function routes(ctx, profile, back, saved) {
  const {t, h, brandName} = ctx, tr = lang(ctx), d = profile
  const again = () => routes(ctx,d,back,saved)
  const steps = step => () => ctx.setup(d.brand, null, [step], {
    profile:d, reference:saved && {id:saved.id,revision:saved.revision}, back:again,
  })
  const rows = []
  if (guides[d.brand] && ctx.getHome().linked) rows.push(linkOption(ctx,d,again))
  if (video(d)) {
    if (saved && hasAccount(ctx,d.brand) && !listsOnly(d.brand)) rows.push(["video",t[d.brand + "Live"],"",() => account(ctx,d.brand,again,null,{
      profile:d,reference:{id:saved.id,revision:saved.revision},back:again,
    })])
    if (ctx.recentBridge()) rows.unshift(["video",tr("Choose from this bridge","Chọn từ cầu nối này"),"go2rtc",steps("go")])
    if (d.brand === "other" || d.brand === "vivint") rows.push(["video",t.haveDirect,t.haveDirectHint,steps("direct")])
    if (d.brand === "eufy") rows.push(["video",t.checkEufy,t.checkEufyHint,steps("eufy")])
    rows.push(["link",tr("Use an existing bridge","Dùng cầu nối đã có"),d.brand === "ring" ? "ring-mqtt · Scrypted · go2rtc" : "go2rtc · Scrypted · RTSP",steps("bridge")])
  }
  const footer = `<div class="foot">${button("later",saved ? t.details : video(d) ? t.saveForLater : tr("Save device details","Lưu thiết bị"),"link")}</div>`
  present(ctx, d.name || d.model || brandName(d.brand), `<p>${h(hint(ctx,d))}</p>`, rows, back, footer)
  target("later").onclick = () => edit(ctx,d,again,saved)
}

export function resume(ctx, brand) {
  if (!Object.hasOwn(guides,brand)) return
  if (!ctx.getHome().linked) return connect(ctx,brand)
  const back = () => connect(ctx,brand)
  if (ctx.getShared().some(d => d.brand === brand)) sharedList(ctx,brand,back)
  else about(ctx,{brand},back)
}

// These brands can sign in here. The recorder shares their state with its owner only.
const accounts = ["ring","vivint","eufy"]
const hasAccount = (ctx, brand) => accounts.includes(brand) && !!ctx.getHome()[brand]
// A eufy account lists cameras. It has no video for Argus yet.
const listsOnly = brand => brand === "eufy"

export function connect(ctx, brand) {
  const back = () => ctx.add()
  if (hasAccount(ctx,brand)) return account(ctx,brand,back)
  return models(ctx,brand,back)
}

export function accountSettings(ctx, current) {
  return account(ctx,current.brand,() => ctx.manage(current.id),current)
}

function account(ctx, brand, back, current = null, plan = null) {
  const {t, device, dialog, request, task, getHome, brandName} = ctx, tr = lang(ctx)
  const app = brandName(brand), api = "/api/" + brand
  const status = getHome()[brand]
  const again = () => account(ctx,brand,back,current,plan)
  const off = status.phase === "off"
  const linked = status.phase === "ready"
  const disconnect = tr(`Disconnect ${app}`,`Ngắt kết nối ${app}`)
  const alternate = () => current ? ctx.setup(brand,current) :
    plan ? ctx.setup(brand,null,["bridge"],plan) : models(ctx,brand,again)
  const rows = [], lists = listsOnly(brand)
  if (off) rows.push(["link",tr(`Connect ${app}`,`Kết nối ${app}`),lists ? tr("Find your cameras","Tìm camera của bạn") : tr("Choose a camera to preview","Chọn camera để xem thử"),() => signIn(ctx,brand,status.revision,again,show)])
  if (linked) rows.push(["video",lists ? tr("Your cameras","Camera của bạn") : tr("Choose cameras","Chọn camera"),lists ? tr("Names and models","Tên và mẫu") : tr("Preview before sharing","Xem thử trước khi chia sẻ"),event => list(event.currentTarget,status.revision)])
  rows.push(["box",tr("Other options","Tùy chọn khác"),tr("Existing bridge or device details","Cầu nối có sẵn hoặc chi tiết thiết bị"),alternate])
  const info = off ? t[brand + "Account"] :
    linked ? status.remembered ? tr("Connected on this recorder.","Đã kết nối trên đầu ghi này.") : tr("Connected until the recorder app restarts.","Đã kết nối đến khi ứng dụng đầu ghi khởi động lại.") :
    t[`err_${brand}_${status.phase === "expired" ? "expired" : "storage"}`]
  const footer = linked || status.phase === "expired" ? `<div class="foot">${button("accountDisconnect",disconnect,"link danger")}</div>` : ""
  present(ctx,app,`<div class="intro">${device(brand)}<p>${info}</p></div>`,rows,back,footer)
  if (footer) target("accountDisconnect").onclick = () => {
    dialog(disconnect,`<p>${lists ? tr("Argus forgets this sign-in. Your cameras and clips stay as they are.","Argus sẽ quên lần đăng nhập này. Camera và video vẫn giữ nguyên.") :
      tr(`This stops ${app} video for everyone. Saved clips stay in Argus.`,`Video ${app} sẽ dừng cho mọi người. Video đã lưu vẫn còn trong Argus.`)}</p>
      <div class="foot">${button("accountCancel",t.cancel)}${button("accountForget",tr("Disconnect","Ngắt kết nối"),"btn danger")}</div>`)
    target("accountCancel").onclick = again
    target("accountForget").onclick = () => task(async () => {
      const result = await request(api,{action:"disconnect",revision:status.revision})
      getHome()[brand] = result.status
      again()
    })
  }

  function list(entry, revision) {
    task(async () => {
      const previous = entry.innerHTML
      entry.innerHTML = `<span class="spinner"></span>${t.loading}`
      try {
        const result = await request(api,{action:"cameras",revision})
        if (entry.isConnected) show(result)
      } catch (error) {
        if (entry.isConnected) entry.innerHTML = previous
        if ([brand + "_expired",brand + "_changed"].includes(error.message)) {
          await ctx.refresh()
          if (entry.isConnected) again()
        }
        throw error
      }
    })
  }

  function show(result) {
    getHome()[brand] = result.status
    const connects = c => [c.model,c.battery && tr("Battery","Pin"),c.hub ? tr("Through ","Qua ") + c.hub : tr("Connects on its own","Tự kết nối")].filter(Boolean).join(" · ")
    const choices = result.cameras.map(c => ["video",c.name,lists ? connects(c) : tr("Preview","Xem thử")])
    const intro = result.partial ? lists ? tr("Couldn’t load every camera.","Không thể tải mọi camera.") : tr("Couldn’t check shared cameras.","Không thể kiểm tra camera được chia sẻ.") :
      choices.length ? lists ? tr("Found on your eufy account.","Tìm thấy trong tài khoản eufy của bạn.") : tr("Choose a camera to preview. Nothing is saved yet.","Chọn một camera để xem thử. Chưa lưu gì.") :
      tr(`No cameras found. Check that this account can open live video in the ${app} app.`,`Không tìm thấy camera. Kiểm tra xem tài khoản này mở được video trực tiếp trong ứng dụng ${app} không.`)
    const retry = result.partial || !choices.length ? `<div class="foot">${button("accountRetry",t.retry,choices.length ? "link" : "btn primary")}</div>` : ""
    dialog(tr(`${app} cameras`,`Camera ${app}`),`<p>${intro}</p><form id="accountCameras">${options(ctx,choices)}${retry}</form>`,{back:"flow"})
    if (retry) target("accountRetry").onclick = event => list(event.currentTarget,result.status.revision)
    document.querySelector("#panel [data-do=back]").onclick = again
    result.cameras.forEach((camera,i) => {
      const tile = target("pick-"+i), {name,source} = camera
      if (lists) {
        const profile = {brand,name,kind:camera.kind,model:camera.model || "",power:camera.battery ? "battery" : ""}
        tile.onclick = () => routes(ctx,profile,() => show(result))
        return
      }
      tile.onclick = () => ctx.probe(brand,brand + "Live",result.status.revision+"/"+source,current,() => show(result),name,"",plan,tile)
    })
  }
}

// The browser knows every country's name. The likely one comes first.
function countries(ctx) {
  const names = new Intl.DisplayNames([ctx.language],{type:"region",fallback:"none"})
  const letters = [..."ABCDEFGHIJKLMNOPQRSTUVWXYZ"]
  const near = new Intl.Locale(navigator.language).maximize().region
  return letters.flatMap(a => letters.map(b => a + b)).filter(id => !/^(EU|EZ|UN|QO|X[A-J]|ZZ)$/.test(id))
    .map(id => [id,names.of(id)]).filter(([,name]) => name).sort((a,b) => a[1].localeCompare(b[1],ctx.language))
    .map(([id,name]) => `<option value="${id}" ${id === near ? "selected" : ""}>${ctx.h(name)}</option>`).join("")
}

function signIn(ctx, brand, revision, back, show) {
  const {dialog,request,task,onLeave,brandName} = ctx, tr = lang(ctx), app = brandName(brand)
  const enter = tr("Sign in","Đăng nhập")
  const verify = tr("Verify","Xác nhận")
  dialog(tr(`Connect ${app}`,`Kết nối ${app}`),`<form id="accountLogin" autocomplete="off">
    <div id="accountCredentials">
      <p>${tr(`Unofficial connection. Your recorder sends your sign-in to ${app} and never saves your password.`,`Kết nối không chính thức. Đầu ghi gửi thông tin đăng nhập đến ${app} và không lưu mật khẩu.`)}</p>
      <label>${tr(`${app} email`,`Email ${app}`)}<input type="email" id="accountEmail" required maxlength="320" autocomplete="off" spellcheck="false" autocapitalize="none"></label>
      <label>${tr(`${app} password`,`Mật khẩu ${app}`)}<input type="password" id="accountPass" required maxlength="1024" autocomplete="off"></label>
      ${brand === "eufy" ? `<label>${tr("Country","Quốc gia")}<select id="accountCountry" required>${countries(ctx)}</select></label>` : ""}
      <label class="bridge-check"><input type="checkbox" id="accountStay">${tr("Stay connected","Duy trì kết nối")}</label>
      <small class="block" id="accountDuration">${tr("Otherwise, sign in again after Argus restarts.","Nếu bỏ chọn, hãy đăng nhập lại khi Argus khởi động lại.")}</small>
    </div>
    <div id="accountPicture" hidden>
      <p id="accountPictureNote" role="status"></p>
      <img id="accountImage" alt="${tr("Letters to type","Các ký tự cần nhập")}">
      <label>${tr("Letters in the picture","Ký tự trong hình")}<input id="accountAnswer" type="text" pattern="[A-Za-z0-9]{1,16}" maxlength="16" autocomplete="off" autocapitalize="none" spellcheck="false" disabled></label>
    </div>
    <div id="accountVerification" hidden>
      <p>${brand === "ring" ? tr("Enter the code Ring sent you.","Nhập mã Ring đã gửi cho bạn.") :
        brand === "eufy" ? tr("Enter the code eufy emailed you.","Nhập mã eufy đã gửi qua email cho bạn.") : tr("Enter the code Vivint sent you or the one in your authenticator app.","Nhập mã Vivint đã gửi hoặc mã trong ứng dụng xác thực.")}</p>
      <label>${tr("Verification code","Mã xác minh")}<input id="accountCode" type="text" inputmode="numeric" pattern="[0-9]{4,10}" maxlength="10" autocomplete="one-time-code" disabled></label>
    </div>
    <div class="foot"><button class="btn primary" id="accountSubmit">${enter}</button></div>
  </form>`,{back:"flow"})
  const form = target("accountLogin"), pass = target("accountPass"), email = target("accountEmail")
  const stay = target("accountStay"), code = target("accountCode"), submit = target("accountSubmit")
  const tip = target("accountDuration"), initial = tip.textContent
  const answer = target("accountAnswer"), image = target("accountImage"), country = target("accountCountry")
  const forgetPicture = () => { URL.revokeObjectURL(image.src); image.removeAttribute("src"); answer.value = "" }
  const wipe = () => { pass.value = email.value = code.value = ""; forgetPicture() }
  // One step shows at a time: the details, a picture to read, or a code.
  const step = name => {
    target("accountCredentials").hidden = name !== "details"
    target("accountPicture").hidden = name !== "picture"
    target("accountVerification").hidden = name !== "code"
    answer.disabled = !(answer.required = name === "picture")
    code.disabled = !(code.required = name === "code")
    if (name !== "picture") forgetPicture()
    const input = {picture:answer,code}[name]
    if (input) requestAnimationFrame(() => input.focus())
  }
  let expiry
  const onHide = () => { wipe(); ctx.close() }
  const clear = () => { clearTimeout(expiry); wipe(); window.removeEventListener("pagehide",onHide) }
  window.addEventListener("pagehide",onHide)
  onLeave(clear)
  stay.onchange = () => {
    tip.textContent = stay.checked ? tr("Saves authorization on this recorder. Its Linux admins can read it.","Lưu quyền truy cập trên đầu ghi. Quản trị viên Linux có thể đọc quyền này.") : initial
  }
  document.querySelector("#panel [data-do=back]").onclick = back
  form.onsubmit = event => {
    event.preventDefault()
    task(async () => {
      submit.innerHTML = `<span class="spinner"></span>${ctx.t.loading}`
      try {
        const result = await request("/api/" + brand,{action:"connect",revision,login:{
          email:email.value.trim(),password:pass.value,code:code.value,remember:stay.checked,
          ...(country && {answer:answer.value,country:country.value}),
        }})
        if (!form.isConnected) return
        if (!result.verify && !result.picture) {
          clear()
          show(result)
          return
        }
        clearTimeout(expiry)
        expiry = setTimeout(onHide,300000)
        revision = result.revision
        ctx.getHome()[brand].revision = revision
        code.value = ""
        if (result.verify) return step("code")
        forgetPicture()
        const bytes = Uint8Array.from(atob(result.picture),c => c.charCodeAt(0))
        image.src = URL.createObjectURL(new Blob([bytes],{type:"image/png"}))
        target("accountPictureNote").textContent = result.again ? tr("Not quite. Try this one.","Chưa đúng. Hãy thử hình này.") :
          tr(`${app} wants to check that you’re a person.`,`${app} muốn kiểm tra bạn là người thật.`)
        step("picture")
      } catch (error) {
        code.value = ""
        if (code.disabled) {
          pass.value = ""
          step("details")
        }
        if ([brand + "_blocked",brand + "_wait"].includes(error.message)) {
          clearTimeout(expiry)
          wipe()
          step("details")
        }
        if (error.message === brand + "_changed" && form.isConnected) {
          clear()
          await ctx.refresh()
          if (form.isConnected) back()
        }
        throw error
      } finally {
        submit.textContent = code.disabled ? enter : verify
      }
    })
  }
}

function models(ctx, brand, back) {
  const {brandName,device,t} = ctx, tr = lang(ctx)
  const again = () => models(ctx,brand,back)
  const choose = (kind, model = "", code = "") => () => routes(ctx,{brand,kind,model,code},again)
  const chooseSensor = () => present(ctx,"Vivint","",["contact","motion","glass","other"].map(kind =>
    ["signal",kindName(ctx,kind),"",choose(kind)]),again)
  if (brand === "other") return routes(ctx,{brand,kind:"camera"},back)
  const byBrand = {
    eufy:[
      ["video",kindName(ctx,"camera"),tr("Camera or HomeBase feed","Luồng camera hoặc HomeBase"),choose("camera")],
      ["box","HomeBase",kindName(ctx,"hub"),choose("hub","HomeBase")]],
    vivint:[
      ["video","Outdoor Camera Pro",tr("Check for an existing feed","Kiểm tra luồng hình đã có"),choose("camera","Outdoor Camera Pro")],
      ["box","Smart Hub",ctx.getHome().linked ? tr("Availability only","Chỉ trạng thái kết nối") : tr("Save hub details","Lưu chi tiết bộ trung tâm"),choose("hub","Smart Hub")],
      ["signal",tr("Sensor","Cảm biến"),tr("Door, window, glass or motion","Cửa, kính hoặc chuyển động"),chooseSensor],
      ["video",t.otherModel,"",choose("camera")]],
    ring:[
      ["video",tr("Wired Doorbell Plus","Wired Doorbell Plus"),tr("Previously Video Doorbell Pro","Trước đây là Video Doorbell Pro"),choose("doorbell","Wired Doorbell Plus")],
      ["video",kindName(ctx,"doorbell"),t.otherModel,choose("doorbell")],
      ["video",t.other,"",choose("camera")]],
    nest:[
      ["video","Nest Cam (battery)",tr("Plugged in or running on battery","Cắm điện hoặc dùng pin"),choose("camera","Nest Cam (battery)")],
      ["video",t.otherModel,"",choose("camera")]],
  }
  const rows = byBrand[brand]
  const question = accounts.includes(brand) && !ctx.getHome().lab && ctx.getHome()[brand] === null
    ? tr(`The recorder owner connects ${brandName(brand)}. You can still use an existing bridge.`,`Chủ đầu ghi kết nối ${brandName(brand)}. Bạn vẫn có thể dùng cầu nối có sẵn.`)
    : tr("Which device do you have?","Bạn đang dùng thiết bị nào?")
  if (ctx.linkStatus() === "ready") rows.unshift(linkOption(ctx,{brand},again))
  present(ctx,brandName(brand),`<div class="intro">${device(brand)}<p>${question}</p></div>`,rows,back)
}

function edit(ctx, d, back, saved, existing) {
  const {h,t,dialog,request,task,close,refresh,showNotice} = ctx, tr = lang(ctx)
  const linked = saved?.camera || existing?.id || null
  const api = saved ? "/api/devices/" + saved.id : "/api/devices"
  const field = (key,title,type = "text",extra = "") =>
    `<label>${title}<input name="${key}" type="${type}" value="${h(d[key] ?? "")}" ${type === "text" ? 'maxlength="48"' : ""} ${extra}></label>`
  const menu = (key,title,values) => `<label>${title}<select name="${key}"><option value="">${tr("Unsure","Chưa rõ")}</option>${Object.entries(values)
    .map(([id,value]) => `<option value="${id}" ${d[key] === id ? "selected" : ""}>${value}</option>`).join("")}</select></label>`
  const yn = {yes:tr("Yes","Có"),no:tr("No","Không")}
  const advanced = [
    field("model",tr("Model","Mẫu")),field("code",tr("Model number","Mã mẫu")),
    `<label class="tick"><input name="confirmed" type="checkbox" ${d.confirmed ? "checked" : ""}>${tr("I checked the model label","Tôi đã kiểm tra nhãn")}</label>`,
    menu("power",tr("Power","Nguồn"),{solar:tr("Solar","Mặt trời"),battery:tr("Battery","Pin"),wired:tr("Wired","Có dây")}),
    field("last_seen",tr("Last seen","Lần cuối thấy"),"date",'min="1970-01-01" max="2200-12-31"'),
    menu("plan",tr("Plan","Gói"),{none:tr("No plan","Không có"),monitoring:tr("Professional monitoring","Giám sát chuyên nghiệp"),subscription:tr("Subscription","Đăng ký")}),
    ...(video(d) ? [
      menu("storage",t.storage,{camera:kindName(ctx,"camera"),hub:kindName(ctx,"hub"),cloud:tr("Cloud","Đám mây"),external:tr("External","Bên ngoài")}),
      menu("events",tr("Event recordings","Bản ghi sự kiện"),yn),
      menu("continuous",tr("Continuous recording","Ghi hình liên tục"),yn),
      field("analytics",tr("Analytics version","Phiên bản phân tích")),
    ] : []),
    field("firmware","Firmware"),field("hardware",tr("Hardware revision","Phiên bản phần cứng")),
    menu("updates",tr("Automatic updates","Cập nhật tự động"),yn),
    field("power_level",tr("Power level","Mức nguồn"),"number",'min="0" max="255"'),
    field("signal_pct",tr("Signal (%)","Tín hiệu (%)"),"number",'min="0" max="100"'),
    field("rssi_dbm","RSSI (dBm)","number",'min="-150" max="0"'),
  ]
  const known = ctx.getHome().cameras.filter(c => c.brand === d.brand && c.method !== "files")
  dialog(saved || existing ? t.details : video(d) ? t.saveForLater : t.addDevice,
    `<form id="deviceForm" autocomplete="off">
      <small>${ctx.brandName(d.brand)} · ${h(d.model || kindName(ctx,d.kind))}</small>
      ${field("name",tr("Device name","Tên thiết bị"),"text",linked ? "required readonly" : 'required autofocus')}
      ${linked ? `<small>${tr("Rename in Cameras.","Đổi tên trong Camera.")}</small>` : video(d) ?
        `<small>${tr("Save a place in Devices. No feed will be opened.","Lưu vào Thiết bị. Chưa mở luồng hình nào.")}</small>` : ""}
      ${saved && !linked && video(d) && known.length ? `<label>${tr("Match an existing camera","Ghép với camera đã có")}<select name="match">
        <option value="">${tr("Leave unconnected","Chưa kết nối")}</option>${known.map(c => `<option value="${c.id}">${h(c.name)}</option>`).join("")}</select></label>` : ""}
      <details class="extra"><summary>${tr("Device details · optional","Chi tiết · tùy chọn")}</summary>
        <p>${tr("These notes stay as you enter them. Use one signal unit and omit addresses or account details.","Đây là ghi chú thủ công. Chỉ dùng một đơn vị tín hiệu và bỏ qua địa chỉ hay thông tin tài khoản.")}</p>
        <div class="detail-fields">${advanced.join("")}</div>
      </details>
      <div class="foot spread">${saved ? button("forget",tr("Remove details","Gỡ chi tiết"),"link danger") : ""}
        <button class="btn primary">${saved ? t.save : video(d) && !linked ? t.savePending : tr("Save details","Lưu chi tiết")}</button></div>
    </form>`,{back:back ? "flow" : null})
  if (back) document.querySelector("#panel [data-do=back]").onclick = back
  const form = target("deviceForm")
  const name = form.elements.namedItem("name")
  name.placeholder = t.example
  form.addEventListener("invalid",e => { if (e.target.closest("details")) e.target.closest("details").open = true },true)
  const match = form.elements.namedItem("match")
  if (match) match.onchange = () => {
    name.readOnly = Boolean(match.value)
    name.value = known.find(c => c.id === +match.value)?.name || d.name
  }
  if (saved) target("forget").onclick = () => {
    dialog(tr("Remove details?","Gỡ chi tiết?"),`<strong>${h(d.name)}</strong><p>${tr("Cameras, saved video and vendor devices stay in place.","Vẫn giữ camera, video đã lưu và thiết bị gốc.")}</p>
      <div class="foot">${button("keep",t.cancel)}${button("removeDetails",t.remove,"btn danger")}</div>`)
    target("keep").onclick = () => edit(ctx,d,back,saved,existing)
    target("removeDetails").onclick = () => task(async () => {
      await request(api,{revision:saved.revision},"DELETE")
      close()
      await refresh(true)
    })
  }
  form.onsubmit = e => {
    e.preventDefault()
    task(async () => {
      const values = { ...d, confirmed:form.elements.namedItem("confirmed").checked }
      for (const [key,value] of new FormData(form)) {
        if (key === "confirmed" || key === "match") continue
        values[key] = form.elements.namedItem(key).type === "number" ? (value ? +value : null) : value.trim()
      }
      if (values.signal_pct != null && values.rssi_dbm != null) {
        form.querySelector("details").open = true
        throw Error("signal_unit")
      }
      const body = {device:values, camera:Number(match?.value) || linked}
      if (saved) body.revision = saved.revision
      await request(api,body,saved ? "PATCH" : "POST")
      close()
      if (location.hash !== "#devices") location.hash = "devices"
      else await refresh(true)
      showNotice(t.saved)
    })
  }
}

export function details(ctx, item, back) {
  if (!item) return
  const tr = lang(ctx)
  const rows = []
  if (item.live) rows.push(["play",ctx.t.viewing,ctx.t.onlyPreview,() => watch(ctx,item)])
  if (video(item)) rows.push(["link",ctx.t.moreWays,tr("To record, add a compatible local feed.","Để ghi, hãy thêm luồng nội bộ tương thích."),() => connect(ctx,item.brand)])
  present(ctx,item.name,`<p>${ctx.brandName(item.brand)} · ${kindName(ctx,item.kind)} · ${stateName(ctx,item)}</p><p>${ctx.t.sharedFrom}</p>
    ${!video(item) ? `<p class="aside">${tr("Reported state only. For alarms and monitoring, use the original system.","Chỉ hiển thị trạng thái được báo. Dùng hệ thống gốc cho báo động và giám sát.")}</p>` : ""}`,rows,back)
}

export function mount(ctx) {
  const {root,h,t,icon,brandName,request,getShared,getHome} = ctx, tr = lang(ctx)
  let saved = [], disposed = false, snapshot, revision = 0
  const paint = () => {
    if (disposed || !root.isConnected) return
    const cameras = getHome().cameras.map(c => ({id:c.id, name:c.name, brand:c.brand, method:c.method}))
    const shared = getShared()
    const version = JSON.stringify([saved,shared,cameras,ctx.linkStatus()])
    if (version === snapshot) return
    snapshot = version
    const rows = []
    for (const d of shared) rows.push([d,stateName(ctx,d),() => details(ctx,d),t.sharedFrom])
    for (const c of cameras) {
      const record = saved.find(s => s.camera === c.id)
      const d = record?.device || {name:c.name,brand:c.brand,kind:"camera"}
      rows.push([d,t[c.method],() => edit(ctx,d,null,record,c),record?.device.model || ""])
    }
    for (const record of saved.filter(s => !s.camera)) {
      const d = record.device
      rows.push([d,video(d) ? tr("Finish setup","Hoàn tất") : tr("Notes only","Chỉ ghi chú"),
        () => routes(ctx,d,null,record), d.model])
    }
    const sections = [true,false].map(isCamera => {
      const list = rows.map(([d,state,_,model],i) => video(d) === isCamera ?
        `<button class="equipment" type="button" data-row="${i}"><span class="equipment-icon">${icon(video(d) ? "video" : d.kind === "hub" ? "box" : "signal")}</span>
          <span><strong>${h(d.name)}</strong><small>${d.brand === "other" ? h(model || kindName(ctx,d.kind)) : brandName(d.brand) + (model ? " · " + h(model) : "")}</small></span>
          <span class="equipment-state">${h(state)}</span>${icon("chevron")}</button>` : "").join("")
      return list ? `<section class="surface equipment-list"><h2>${isCamera ? t.cameras : tr("Hubs and sensors","Bộ trung tâm và cảm biến")}</h2>${list}</section>` : ""
    })
    root.innerHTML = `<div class="heading"><h1>${t.devices}</h1>
      ${rows.length ? `<button type="button" class="btn primary" data-do="add">${icon("plus")}${t.addDevice}</button>` : ""}</div>
      ${ctx.linkStatus() === "offline" ? `<p class="warning">${t.bridgeIssue}</p>` : ""}
      ${rows.length ? sections.join("") : `<section class="surface empty-devices">
        ${icon("devices")}<h2>${tr("No devices yet","Chưa có thiết bị")}</h2>
        <p>${tr("Add a camera, hub or sensor.","Thêm camera, bộ trung tâm hoặc cảm biến.")}</p>
        <button type="button" class="btn primary" data-do="add">${icon("plus")}${t.addDevice}</button></section>`}
      <div class="row dashboard-foot" ${!rows.length && ctx.linkStatus() === "missing" ? "hidden" : ""}><small>${ctx.linkStatus() === "ready" ? tr("Shared status is refreshed while this app is open.","Trạng thái chia sẻ cập nhật khi mở ứng dụng.") :
        tr("Manual details stay on this recorder.","Chi tiết thủ công lưu trên đầu ghi này.")}</small>
        <button type="button" data-do="reload" class="link">${tr("Refresh","Tải lại")}</button></div>`
    root.querySelectorAll("[data-row]").forEach(b => { b.onclick = rows[b.dataset.row][2] })
  }
  async function update() {
    const current = ++revision
    try {
      const data = await request("/api/devices")
      if (current !== revision) return
      saved = data.devices
      paint()
    } catch (e) {
      if (current !== revision || disposed || !root.isConnected || e.message === "forbidden") return
      snapshot = null
      root.innerHTML = `<div class="warning">${t.listIssue}<button type="button" data-do="reload" class="link">${t.retry}</button></div>`
    }
  }
  update()
  const dispose = () => { disposed = true }
  dispose.update = update
  return dispose
}

export function watch(ctx, item) {
  if (!item?.live) return
  const {t,dialog,icon} = ctx, tr = lang(ctx)
  dialog(item.name, `<div class="screen"><video id="homeView" autoplay muted playsinline hidden></video>
      <div class="view-standby" id="idle">${ctx.device(item.brand)}</div></div>
    <p id="viewNote" role="status">${tr("Watch for up to 30 seconds. This can wake a battery camera. The browser may receive video directly from the provider. No microphone or recording.","Xem tối đa 30 giây. Camera pin có thể bị đánh thức. Trình duyệt có thể nhận video trực tiếp từ nhà cung cấp. Không dùng mic hay ghi hình.")}</p>
    <div class="foot">${button("leave",t.close)}<button id="begin" type="button" class="btn primary">${icon("play")}${t.viewing}</button></div>`)
  target("leave").onclick = ctx.close
  const begin = target("begin")
  const note = target("viewNote")
  const video = target("homeView")
  const standby = target("idle")
  const controller = new AbortController()
  let peer, timeout, session
  function finish(label) {
    if (controller.signal.aborted) return
    controller.abort()
    clearTimeout(timeout)
    clearTimeout(session)
    document.removeEventListener("visibilitychange",whenHidden)
    window.removeEventListener("pagehide",leave)
    peer?.close()
    video.srcObject = null
    video.hidden = true
    standby.hidden = false
    note.textContent = label
  }
  const leave = () => finish(t.viewDone)
  const whenHidden = () => { if (document.hidden) leave() }
  ctx.onLeave(leave)
  begin.onclick = async () => {
    begin.hidden = true
    if (!window.RTCPeerConnection) return finish(t.err_view_unsupported)
    document.addEventListener("visibilitychange",whenHidden)
    window.addEventListener("pagehide",leave)
    note.textContent = t.connecting
    timeout = setTimeout(() => finish(t.err_preview_failed),24000)
    try {
      peer = new RTCPeerConnection({iceServers:[]})
      peer.ontrack = e => {
        if (e.track.kind !== "video" || controller.signal.aborted) return
        video.srcObject = new MediaStream([e.track])
        video.play().catch(() => { video.controls = true })
      }
      video.onplaying = () => {
        if (controller.signal.aborted || session || !video.videoWidth) return
        video.hidden = false
        standby.hidden = true
        note.textContent = t.onlyPreview
        clearTimeout(timeout)
        session = setTimeout(leave,30000)
      }
      peer.onconnectionstatechange = () => {
        if (peer.connectionState === "failed") finish(t.err_preview_failed)
      }
      for (const kind of ["audio","video"]) peer.addTransceiver(kind,{direction:"recvonly"})
      if (item.data_channel) peer.createDataChannel("dataSendChannel")
      await peer.setLocalDescription(await peer.createOffer())
      if (peer.iceGatheringState !== "complete") await new Promise(resolve => {
        const timer = setTimeout(resolve,3500)
        const end = () => { clearTimeout(timer); resolve() }
        peer.onicegatheringstatechange = () => { if (peer.iceGatheringState === "complete") end() }
        controller.signal.addEventListener("abort",end,{once:true})
      })
      if (controller.signal.aborted) return
      const response = await fetch("/api/connections/view", {
        method:"POST", credentials:"omit", redirect:"error", cache:"no-store", signal:controller.signal,
        headers:{"Content-Type":"application/json","X-Argus":"1"},
        body:JSON.stringify({id:item.id.slice(1),offer:peer.localDescription.sdp}),
      })
      if (response.status === 403) throw ctx.expired()
      if (!response.ok) {
        const code = (await response.json()).error
        return finish(code === "busy" ? t.err_busy_link : t["err_"+code] || t.err_preview_failed)
      }
      const reader = response.body.getReader()
      const decoder = new TextDecoder()
      const candidates = []
      let pending = ""
      while (!controller.signal.aborted) {
        const {value,done} = await reader.read()
        if (done) break
        const lines = (pending + decoder.decode(value,{stream:true})).split("\n")
        pending = lines.pop()
        for (const line of lines) {
          const data = JSON.parse(line)
          if (data.type === "answer") await peer.setRemoteDescription({type:"answer",sdp:data.answer})
          else if (data.type === "candidate") candidates.push(data.candidate)
          else return finish(t.err_preview_failed)
          if (peer.remoteDescription) while (candidates.length) await peer.addIceCandidate(candidates.shift())
        }
      }
      finish(session ? t.viewDone : t.err_preview_failed)
    } catch {
      finish(t.err_preview_failed)
    }
  }
}
