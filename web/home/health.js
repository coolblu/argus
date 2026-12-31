const finite = Number.isFinite
const empty = "—"

function plot(data, get, max, selected) {
  const left = data[0]?.at_ms
  const span = Math.max(1, data.at(-1)?.at_ms - left)
  const x = p => (6 + (p.at_ms - left) * 348 / span).toFixed(1)
  const y = n => (80 - n / max * 72).toFixed(1)
  const runs = []
  let line = []
  let last
  for (const p of data) {
    const n = get(p)
    if (!finite(n) || p.at_ms - last > 16000) line = []
    if (finite(n)) {
      if (!line.length) runs.push(line)
      line.push([x(p), y(n)])
    }
    last = p.at_ms
  }
  const paths = runs.map(points => {
    const d = points.join(" ")
    if (points.length === 1) return `<circle cx="${points[0][0]}" cy="${points[0][1]}" r="3"/>`
    return `<polygon points="${points[0][0]},80 ${d} ${points.at(-1)[0]},80"/><polyline points="${d}" vector-effect="non-scaling-stroke"/>`
  }).join("")
  const point = selected && finite(get(selected)) ? `<line x1="${x(selected)}" x2="${x(selected)}" y1="0" y2="80"/>
    <circle cx="${x(selected)}" cy="${y(get(selected))}" r="4.5"/>` : ""
  return `<svg class="trend" viewBox="0 0 360 87" preserveAspectRatio="none" aria-hidden="true">
    <path d="M6 8H354M6 44H354M6 80H354"/>${paths}${point}</svg>`
}

export function mount({root, t, language, h, icon, size, stamp, request, adminSwitch, getHome}) {
  const tr = (en, vi) => language === "vi" ? vi : en
  const node = s => root.querySelector(s)
  const clock = ms => new Date(ms).toLocaleTimeString(language, {hour:"numeric", minute:"2-digit", second:"2-digit"})
  const num = n => finite(n) ? n.toLocaleString(language, {maximumFractionDigits:2}) : empty
  const percent = n => finite(n) ? num(n) + "%" : empty
  const bytes = n => finite(n) ? size(n) : empty
  const rate = n => finite(n) ? size(n) + "/s" : empty
  const time = n => !finite(n) ? empty : n < 1000 ? num(n) + " µs" : n < 1000000 ? num(n / 1000) + " ms" : num(n / 1000000) + " s"
  function liveSound(c) {
    if (!finite(c.live_audio_ms)) return ""
    const notes = [[tr("Live audio","Âm thanh trực tiếp"), c.live_audio_ms]]
    if (c.live_fill_ms) notes.push([tr("Silence added","Bù im lặng"), c.live_fill_ms])
    if (c.audio_gap_ms) notes.push([tr("Input gaps","Ngắt đầu vào"), c.audio_gap_ms])
    if (c.audio_late_ms) notes.push([tr("Late","Đến trễ"), c.audio_late_ms])
    if (c.audio_skew_ms > 220) notes.push([tr("Clock offset","Độ lệch đồng hồ"), c.audio_skew_ms])
    return `<small class="sound-stats">${notes.map(([label,ms]) => `<span>${label} ${ms ? time(ms*1000) : "0 ms"}</span>`).join(" ")}</small>`
  }
  const lines = entries => `<dl class="readings">${entries.map(([label,value]) =>
    `<div><dt>${label}</dt><dd>${value}</dd></div>`).join("")}</dl>`
  const parts = {app: "Argus", host: tr("Linux host","Máy Linux"), work: tr("Stages","Công đoạn"), log: tr("Incidents","Sự cố")}
  const recent = tr("Latest","Mới nhất")
  const unknown = tr("No reading","Chưa có dữ liệu")
  const headline = tr("Performance","Hiệu năng")
  const reportLabel = tr("Agent report","Báo cáo cho trợ lý")
  const oneCore = tr("100% uses one CPU core","100% tương ứng một lõi CPU")
  const sampleTime = tr("Sample time","Thời điểm đo")
  const startTime = tr("Since restart","Từ khi khởi động")
  let report, timer, stopped = false, polling = false, tab = "app", minutes = 15, cursor = null
  let stage = "", group = "all", order = "p95_us", samples = []
  const pills = (items, attr, selected) => Object.entries(items).map(([key, label]) =>
    `<button type="button" data-${attr}="${key}" aria-pressed="${String(selected) === key}">${label}</button>`).join("")
  root.innerHTML = `<section class="health">
    <div class="heading"><div><h1>${headline}</h1><small id="freshness" role="status">${t.loading}</small></div>
      <button class="btn" id="report" disabled title="${reportLabel}" aria-label="${reportLabel}">
        ${icon("download")}<span>${reportLabel}</span></button></div>
    <div class="switcher" id="sections" role="group" aria-label="${headline}">${pills(parts,"part",tab)}</div>
    <p class="warning" id="healthError" role="alert" hidden></p>
    <div id="range">
      <div class="row health-range">
        <button class="link" id="latest" disabled>${recent}</button>
        <div class="switcher" role="group" aria-label="${tr("Time range","Khoảng thời gian")}">
          ${pills({5:"5 min",15:"15 min",60:"1 h"},"minutes",minutes)}</div>
      </div>
      <input type="range" id="scrub" min="0" max="0" value="0" aria-label="${sampleTime}" disabled>
    </div>
    <div id="workControls" class="metric-controls" hidden>
      <label>${tr("Sort by","Sắp xếp")}<select id="order"><option value="p95_us">p95</option>
        <option value="median_us">${tr("Median","Trung vị")}</option><option value="failed">${tr("Failures","Lỗi")}</option>
        <option value="n">${tr("Samples","Số mẫu")}</option><option value="sampled_us">${tr("Total time","Tổng thời gian")}</option></select></label>
      <label>${tr("Stage","Công đoạn")}<input id="stage" type="search" autocomplete="off" maxlength="40"></label>
    </div>
    <div id="eventControls" class="switcher" role="group" aria-label="${parts.log}" hidden>
      ${pills({all:tr("All","Tất cả"),recent:tr("Last 15 min","15 phút qua"),camera:t.cameras},"group",group)}
    </div>
    <div id="numbers"></div>
    <p class="caption">${tr("The report includes technical readings and numeric camera IDs. Keep it private.","Báo cáo có chỉ số kỹ thuật và mã số camera. Hãy giữ riêng tư.")}</p>
    ${adminSwitch()}
  </section>`

  function resources() {
    const last = samples.at(-1)
    if (!last) return `<p>${unknown}</p>`
    const data = samples.filter(p => p.at_ms >= last.at_ms - minutes * 60000)
    let index = cursor === null ? data.length - 1 : data.findIndex(p => p.at_ms >= cursor)
    if (index < 0) index = data.length - 1
    const choice = data[index], host = choice.host, app = choice.app
    const scrub = node("#scrub")
    scrub.disabled = data.length < 2
    scrub.max = data.length - 1
    scrub.value = index
    scrub.setAttribute("aria-valuetext",stamp(choice.at_ms))
    node("#latest").disabled = cursor === null
    node("#latest").textContent = (cursor === null ? recent : tr("Go live","Hiện tại")) + " · " + clock(choice.at_ms)
    const chart = (title, get, fmt, hint, floor = 0) => {
      const ys = data.map(get).filter(finite)
      const max = Math.max(...ys, 1, finite(floor) ? floor : 0)
      const range = ys.length > 1 ? `<div class="row"><small>${clock(data[0].at_ms)}</small>
        <small>0 – ${fmt(max)}</small><small>${clock(last.at_ms)}</small></div>` : ""
      return `<article class="surface metric"><div class="row"><h2>${title}</h2>
        <small>${ys.length ? tr("Peak","Đỉnh") + " " + fmt(Math.max(...ys)) : ""}</small></div>
        <strong class="reading">${fmt(get(choice))}</strong><small>${hint}</small>
        ${ys.length > 1 ? plot(data,get,max,choice) + range :
          `<div class="warming">${data.length < 2 || ys.length === 1 ? tr("Waiting for the next sample","Đợi lần đo tiếp theo") : unknown}</div>`}</article>`
    }
    const grid = cards => `<div class="metrics">${cards.join("")}</div>`
    const waits = (s, key) => `<section class="surface"><h2>${tr("Time waiting for resources","Thời gian chờ tài nguyên")}</h2>
      <p>${tr("Linux pressure average over 10 seconds. Higher means more waiting.","Áp lực tài nguyên trung bình 10 giây. Càng cao thì thời gian chờ càng dài.")}</p>
      ${lines([["CPU",percent(s.cpu_wait_pct)],["RAM",percent(s.memory_wait_pct)],["I/O",percent(s.io_wait_pct)]])}
      ${finite(s.io_wait_pct) && data.length > 1 ? plot(data,p => p[key].io_wait_pct,100,choice) + "<small>I/O · 0–100%</small>" : ""}</section>`
    const disk = tr("Recording volume","Ổ lưu bản ghi")
    if (tab === "host") return grid([
      chart(tr("Total CPU","CPU toàn máy"),p => p.host.cpu_pct,percent,num(host.cpus) + tr(" logical CPUs"," CPU logic")),
      chart(tr("Available RAM","RAM khả dụng"),p => p.host.memory_available,bytes,bytes(host.memory_total) + tr(" total"," tổng cộng"),host.memory_total),
      chart(tr("Read","Đọc"),p => p.host.read_bps,rate,disk),
      chart(tr("Write","Ghi"),p => p.host.write_bps,rate,disk),
      chart(tr("Network in","Mạng nhận"),p => p.host.rx_bps,rate,tr("Sum across non-loopback interfaces","Tổng giao diện ngoài loopback")),
      chart(tr("Network out","Mạng gửi"),p => p.host.tx_bps,rate,tr("May include tunnel traffic twice","Có thể tính trùng lưu lượng qua tunnel")),
      `<section class="surface"><h2>${disk}</h2>${lines([[tr("Available","Khả dụng"),bytes(host.disk_free)],[tr("Capacity","Dung lượng"),bytes(host.disk_total)],[tr("Swap used","Swap đã dùng"),bytes(host.swap_used)]])}</section>`,
      waits(host,"host")
    ])
    const total = finite(app.cpu_pct)
    const unit = finite(app.memory)
    const charts = [
      chart(total ? tr("Service CPU","CPU dịch vụ") : tr("Server CPU","CPU máy chủ"),
        p => total ? p.app.cpu_pct : p.app.main_cpu_pct,percent,oneCore),
      chart(unit ? tr("Service memory","Bộ nhớ dịch vụ") : tr("Server memory","Bộ nhớ máy chủ"),
        p => unit ? p.app.memory : p.app.rss,bytes,unit ? tr("Including workers and cache","Gồm tiến trình con và bộ nhớ đệm") : tr("Resident memory of main process","RAM thường trú của tiến trình chính")),
    ]
    if (finite(app.read_bps) || finite(app.write_bps)) {
      charts.push(chart(tr("Disk reads","Đọc đĩa"),p => p.app.read_bps,rate,tr("Service I/O","I/O dịch vụ")),
        chart(tr("Disk writes","Ghi đĩa"),p => p.app.write_bps,rate,tr("Service I/O","I/O dịch vụ")))
    }
    charts.push(`<section class="surface"><h2>${tr("Allocation","Phân bổ")}</h2>
      ${lines([[tr("Main process","Tiến trình chính"),percent(app.main_cpu_pct)],[tr("Completed children","Tiến trình con đã xong"),percent(app.child_cpu_pct)],
        [tr("Threads","Luồng"),num(app.threads)],["RSS",bytes(app.rss)],[tr("Private / anonymous","Bộ nhớ ẩn danh"),bytes(app.anonymous)],
        [tr("File cache","Bộ nhớ đệm tệp"),bytes(app.file)],[tr("Kernel","Nhân"),bytes(app.kernel)],[tr("Peak RAM","RAM cao nhất"),bytes(app.peak)],
        [tr("Soft / hard limit","Giới hạn mềm / cứng"),bytes(app.high)+" / "+bytes(app.limit)],["OOM",num(app.oom_kills)]])}
      </section>`, waits(app,"app"))
    return grid(charts)
  }

  function work() {
    const p = report.pipeline, cams = p.camera_sessions, storage = p.storage
    const entries = Object.entries(report.stages).filter(([name]) => name.includes(stage))
      .sort(([a,x],[b,y]) => (y[order] ?? -1) - (x[order] ?? -1) || a.localeCompare(b))
    const queued = report.stages.decode_wait?.active || 0
    const names = {storage:t.whereToSave, discovery:tr("Camera discovery","Tìm camera"), linked_view:tr("Connection request","Yêu cầu kết nối"), linked_answer:tr("Video negotiation","Thương lượng video"),
      verify_h264:"H.264", verify_hevc:"HEVC", first_keyframe:tr("First keyframe","Khung hình chính đầu tiên"),
      catalog_wait:tr("Database wait","Chờ cơ sở dữ liệu"),queue_wait:tr("Video queue","Hàng đợi video"),
      decode_wait:tr("Decoder wait","Chờ giải mã"),file_sync:tr("File sync","Đồng bộ tệp")}
    return `<div class="metrics">
      <section class="surface"><h2>${tr("Active work","Hoạt động hiện tại")}</h2>
        ${lines([[tr("Free decoders","Bộ giải mã trống"),p.decode_free+" / 2"],[tr("Waiting","Đang chờ"),num(queued)],
          [tr("Free upload slots","Chỗ tải lên trống"),p.import_free+" / 1"],[tr("Free setup slots","Chỗ cài đặt trống"),p.setup_free+" / 1"],
          ...(getHome()?.linked ? [[tr("Free linked views","Lượt xem liên kết trống"),num(p.linked_free)+" / 4"]] : []),
          [t.whereToSave,t["drive_" + storage?.state] || unknown], [tr("Library used","Đã dùng"),bytes(storage?.bytes)],[t.available,bytes(storage?.available)]])}</section>
      <section class="surface"><h2>${tr("Camera sessions","Phiên camera")}</h2>
      ${cams == null ? `<p>${unknown}</p>` : !cams.length ? `<p>${tr("No active camera sessions.","Hiện không có phiên camera.")}</p>` :
        cams.map(c => `<div class="session-row"><strong>#${c.camera} · ${h(t[c.state] || c.state)}</strong>
          <small>${num(c.frames)} ${t.verifiedFrames} · ${bytes(c.video_bytes)}</small>
          ${liveSound(c)}
          ${c.watch ? `<small>${num(c.viewers)} ${tr(c.viewers === 1 ? "viewer" : "viewers","người xem")}</small>` : ""}
          <small>${tr("Queue peak","Đỉnh hàng đợi")} ${num(c.queue_peak)} · ${tr("Interruptions","Gián đoạn")} ${num(c.interruptions)}</small>
          <small>${tr("Total verification incl. wait","Tổng xác minh gồm chờ")} ${time(c.verification_us)}</small></div>`).join("")}
      </section></div>
      <section class="surface breakdown"><h2>${tr("Stage timings","Thời gian từng công đoạn")}</h2>
      <p>${tr("Up to 256 successful samples per stage in 15 minutes. Total time adds their durations. Stages overlap. Errors count since restart.",
        "Tối đa 256 mẫu thành công trong 15 phút. Tổng thời gian cộng các mẫu của mỗi công đoạn. Các bước có thể chồng lấn. Lỗi tính từ lúc khởi động.")}</p>
      <div class="stage-table"><div class="stage-line table-title"><span>${tr("Stage","Công đoạn")}</span>
        <span>${tr("Median","Trung vị")}</span><span>p95</span><span>${tr("Errors","Lỗi")}</span></div>
        ${entries.map(([key,v]) => `<div class="stage-line"><div><strong>${h(names[key] || key.replaceAll("_"," "))}</strong>
          <small>${num(v.n)} ${tr("samples","mẫu")}${v.active ? " · "+num(v.active)+" "+tr("active","đang chạy") : ""}</small>
          ${order === "sampled_us" ? `<small>${time(v.sampled_us)} ${tr("total","tổng cộng")}</small>` : ""}</div>
          <span>${time(v.median_us)}</span><span>${time(v.p95_us)}</span><span class="${v.failed ? "attention" : ""}">${num(v.failed)}</span></div>`).join("") || `<p>${unknown}</p>`}</div></section>`
  }

  function events() {
    const records = report.incidents.filter(e => group === "all" || (group === "camera" ? e.camera !== null : report.at_ms - e.last_ms <= 900000))
    return `<section class="surface incidents"><h2>${parts.log}</h2><p>${startTime} · ${stamp(report.started_ms)} · ${num(report.incident_count)} ${tr("signals. Related failures may appear in several stages.","tín hiệu. Một lỗi có thể xuất hiện ở nhiều công đoạn.")}</p>
      ${records.map(e => `<article class="event-line"><div><strong>${e.camera === null ? "" : "#"+e.camera+" · "}${h(e.stage)} / ${h(e.code)}</strong>
        <time>${stamp(e.last_ms)}</time></div><b>× ${e.count}</b>
        <small>${h(t["err_"+e.code] || (e.code === "forbidden" ? t.forbidden : tr("Review this stage in the agent report.","Xem công đoạn này trong báo cáo.")))}</small></article>`).join("") ||
          `<div class="quiet">${icon("check")}${tr("No matching incidents in the retained log.","Không có sự cố phù hợp trong nhật ký.")}</div>`}
      <p class="caption">${tr("Latest 32 groups. Repeats under a minute apart are grouped.","32 nhóm gần đây. Các lỗi lặp lại cách nhau dưới một phút được gộp lại.")}</p></section>`
  }

  function draw() {
    node("#range").hidden = !["host","app"].includes(tab)
    node("#workControls").hidden = tab !== "work"
    node("#eventControls").hidden = tab !== "log"
    for (const attr of ["part","group","minutes"]) {
      for (const b of root.querySelectorAll(`[data-${attr}]`))
        b.setAttribute("aria-pressed",String(b.dataset[attr] === String({part:tab, group, minutes}[attr])))
    }
    if (!report) return
    const date = report.resources?.at_ms
    const old = !date || report.at_ms - date > 25000 || report.at_ms < date
    node("#freshness").textContent = (old ? tr("Delayed","Bị trễ") : tr("Sampled every 10 s","Đo mỗi 10 giây")) + (date ? " · "+clock(date) : "")
    node("#numbers").innerHTML = (report.observer.write_failures ? `<p class="warning">${tr("Some agent reports could not be saved.","Một số báo cáo không lưu được.")} × ${report.observer.write_failures}</p>` : "") +
      (tab === "work" ? work() : tab === "log" ? events() : resources() + `<p class="caption">${tr("Drag the timeline to inspect a reading. Gaps and dashes mean unavailable data.","Kéo thanh thời gian để xem một mẫu. Khoảng trống và dấu gạch là dữ liệu chưa có.")}</p>`)
  }

  async function update() {
    clearTimeout(timer)
    if (polling || stopped || document.hidden) return
    polling = true
    try {
      const after = samples.at(-1)?.at_ms || 0
      const incoming = await request("/api/admin/diagnostics" + (after ? "?after="+after : ""))
      if (stopped || !root.isConnected) return
      if (report?.started_ms !== incoming.started_ms || incoming.resources?.at_ms < after) {
        samples = []
        cursor = null
      }
      report = incoming
      if (incoming.history.length) samples.push(...incoming.history)
      if (!samples.length && incoming.resources) samples.push(incoming.resources)
      samples = samples.slice(-360)
      node("#healthError").hidden = true
      node("#report").disabled = false
      draw()
    } catch {
      if (stopped || !root.isConnected) return
      node("#healthError").textContent = tr("Update failed. Showing the last readings. Retrying…","Không thể cập nhật. Đang hiện mẫu cũ và thử lại…")
      node("#healthError").hidden = false
      node("#report").disabled = true
    } finally {
      polling = false
      if (!stopped && !document.hidden) timer = setTimeout(update,10000)
    }
  }

  root.onclick = e => {
    const b = e.target.closest("button")
    if (!b) return
    if (b.dataset.part) tab = b.dataset.part
    else if (b.dataset.group) group = b.dataset.group
    else if (b.dataset.minutes) { minutes = Number(b.dataset.minutes); cursor = null }
    else if (b.id === "latest") cursor = null
    else if (b.id === "report" && report) {
      const a = document.createElement("a")
      a.href = URL.createObjectURL(new Blob([JSON.stringify({...report,history:samples})], {type:"application/json"}))
      a.download = "argus-health-" + report.at_ms + ".json"
      a.click()
      setTimeout(() => URL.revokeObjectURL(a.href), 3000)
      return
    } else return
    draw()
  }
  node("#scrub").oninput = e => {
    const point = samples.at(-1 - (Number(e.target.max) - e.target.valueAsNumber))
    cursor = point?.at_ms ?? null
    draw()
  }
  node("#stage").oninput = e => { stage = e.target.value.trim().toLowerCase().replaceAll(" ","_"); draw() }
  node("#order").onchange = e => { order = e.target.value; draw() }
  document.addEventListener("visibilitychange",update)
  update()
  return () => {
    stopped = true
    clearTimeout(timer)
    document.removeEventListener("visibilitychange",update)
  }
}
