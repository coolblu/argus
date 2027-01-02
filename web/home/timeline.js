const dayStart = when => new Date(when).setHours(0,0,0,0)
const capture = c => c.origin === "capture" && Number.isSafeInteger(c.sequence)
const began = c => c.timing?.start_ms ?? c.saved - Math.round(c.duration/90)

export function byDay(clips) {
  const groups = new Map()
  for (const clip of clips) {
    const key = capture(clip) ? clip.camera + "/" + dayStart(clip.saved) : "file/" + clip.id
    if (!groups.has(key)) groups.set(key, [])
    groups.get(key).push(clip)
  }
  return [...groups.values()]
}

function spanIndex(spans,ms) {
  let lo=0, hi=spans.length-1
  while (lo<hi) {
    const mid=(lo+hi)>>>1
    if (spans[mid].end>ms) hi=mid
    else lo=mid+1
  }
  return lo
}

function clockTime(span,ms) {
  if (ms < span.at) return span.start - (span.at-ms)
  return span.start + (ms-span.at) * (span.until-span.start) / (span.end-span.at)
}

function seekTime(line,time) {
  const span = line.spans.findLast(s=>s.start<=time)
  if (!span) return 0
  if (time >= span.until) return span.end
  return span.at + (time-span.start) * (span.end-span.at) / (span.until-span.start)
}

export function timeline(clips) {
  const spans = [], marks = [], breaks = [], holds = [], sessions = []
  let end = 0, fill = 0, estimated = false
  const ordered = [...clips].sort((a,b) => a.id - b.id)
  const from = began(ordered[0])
  for (const c of ordered) {
    const previous = spans.at(-1)
    const timing = c.timing
    const start = began(c)
    const until = timing?.end_ms > start ? timing.end_ms : start + c.duration/90
    estimated ||= !timing
    const restart = previous && previous.clip.sequence !== c.sequence
    let gap = timing?.before_ms || 0
    if (restart) {
      gap = Math.max(0, start - previous.until)
      sessions.push({at:end, gap})
    } else if (timing?.interrupted || gap) {
      breaks.push({at:end, gap:previous ? gap : 0})
    }
    const at = end + (previous ? gap : 0)
    end = at + c.duration / 90
    fill += timing?.silent ? c.duration/90 : timing?.fill_ms || 0
    const span = {clip:c,at,end,start,until}
    spans.push(span)
    for (const [a,b] of timing?.holds || []) {
      if (a>=0 && b>a && b<=c.duration) holds.push({at:at+a/90,gap:(b-a)/90})
    }
    for (const [start] of c.motion || []) {
      const pos = at + start/90
      if (!marks.length || pos-marks.at(-1).at>1000) marks.push({at:pos,time:clockTime(span,pos)})
    }
  }
  return {spans,marks,breaks,holds,sessions,fill,estimated,from,until:spans.at(-1).until,end}
}

export function rail(line) {
  const x = ms => (ms * 1000 / line.end).toFixed(2)
  const bar = (kind,start,stop,width) =>
    `<rect class="${kind}" x="${x(start)}" width="${Math.max(width,+x(stop-start))}" y="1" height="10" rx="1"/>`
  return `<svg class="time-rail" aria-hidden="true" viewBox="0 0 1000 12" preserveAspectRatio="none">
    ${line.marks.map(({at})=>bar("activity-mark",at,at,7)).join("")}
    ${line.sessions.map(b=>bar("session-mark",b.at,b.at+b.gap,4)).join("")}
    ${line.holds.map(b=>bar("hold-mark",b.at,b.at+b.gap,5)).join("")}
    ${line.breaks.map(b=>bar("break-mark",b.at,b.at+b.gap,5)).join("")}
  </svg>`
}

export async function readRecordingPage(base,before,request,active) {
  const data = await request(base+before+"?timeline")
  const last = data.clips.at(-1)
  if (!last || !capture(last)) return data
  const day = dayStart(last.saved)
  while (data.more && data.clips.length < 50000 && active()) {
    const cursor = data.clips.at(-1)?.id
    if (!(cursor > 0 && cursor < before)) throw Error("range")
    const next = await request(base+cursor+"?timeline")
    const boundary = next.clips.findIndex(c => dayStart(c.saved) !== day || !capture(c))
    if (boundary >= 0) {
      data.clips.push(...next.clips.slice(0,boundary))
      break
    }
    data.clips.push(...next.clips)
    data.more = next.more
    before = cursor
  }
  return data
}

export async function readDay(clip,request,signal) {
  const from = dayStart(clip.saved)
  const until = new Date(from)
  until.setDate(until.getDate()+1)
  let before = 9000000000000
  const items = []
  let replay = true
  for (;;) {
    const page = await request(`/api/clips/${clip.camera}/${from}/${+until}/${before}?timeline`,undefined,"GET",signal)
    replay &&= page.replay === true
    items.push(...page.clips.filter(c=>capture(c) && c.camera===clip.camera && dayStart(c.saved)===from))
    if (!page.more) break
    const cursor = page.clips.at(-1)?.id
    if (!(cursor>0 && cursor<before) || items.length>=50000) throw Error("range")
    before = cursor
  }
  if (!items.length) throw Error("missing")
  return {...timeline(items),replay}
}

export function playDay(root,line,{t,localTime,read,showFile,failed,initial,playSequence,signal}) {
  const video = root.querySelector("#movie")
  const seek = root.querySelector("#timelineSeek")
  const status = root.querySelector("#timelineStatus")
  const position = root.querySelector("#playTime")
  const events = root.querySelector(".event-list")
  const note = root.querySelector("#coverageNote")
  const sec = ms => +(ms/1000).toFixed(3) + " s"
  let index = 0, scrubbing = false, restoring = false, change = 0, cursor = 0, resume = false
  let sequence, direct = !line.replay
  const live = () => video.isConnected && !signal?.aborted
  signal?.addEventListener("abort",()=>sequence?.close(),{once:true})
  function fallback() {
    if (!live() || !sequence) return
    direct = true
    move(cursor,!video.paused || Boolean(video.error))
  }
  function clock(ms,span=line.spans[index]) {
    position.textContent = localTime(clockTime(span,ms))
    seek.setAttribute("aria-valuetext",position.textContent)
  }
  function move(ms,play) {
    const target = Math.min(Math.max(0,ms),line.end-1)
    const next = spanIndex(line.spans,target)
    const span = line.spans[next]
    const offset = Math.max(0,target-span.at)/1000
    const crossed = target < span.at || (next===index+1 && line.spans[index].end<span.at)
    const id = ++change
    status.textContent = crossed ? t.gapSkipped : ""
    cursor = span.at + offset*1000
    seek.value = String(cursor)
    index = next
    clock(cursor)
    sequence?.close()
    sequence = null
    video.onloadedmetadata = null
    if (!direct) {
      video.poster = "/api/poster/"+span.clip.id
      sequence = playSequence?.(video,line.spans,index,offset,fallback)
      if (sequence) {
        if (play) video.play().catch(update)
        else video.pause()
        return
      }
    }
    const url = "/api/media/"+span.clip.id
    const ready = () => {
      if (!live() || id!==change) return
      if (Math.abs(video.currentTime-offset)>.001) video.currentTime = offset
    }
    video.onloadedmetadata = ready
    if (video.getAttribute("src")===url) {
      if (video.readyState>=1) ready()
    } else {
      video.poster = "/api/poster/"+span.clip.id
      video.src = url
    }
    if (!play) video.pause()
    else if (video.paused) video.play().catch(update)
  }
  function draw() {
    seek.max = String(Math.ceil(line.end))
    root.querySelector(".scrub-rail").innerHTML = rail(line)
    root.querySelector("#firstTime").textContent = localTime(line.from)
    root.querySelector("#lastTime").textContent = localTime(line.until)
    const notes = []
    const lost = line.breaks.reduce((total,b)=>total+b.gap,0)
    if (line.breaks.length) notes.push(t.videoGaps+(lost ? " · "+sec(lost) : ""))
    if (line.holds.length) notes.push(t.frozen+" · "+sec(line.holds.reduce((n,b)=>n+b.gap,0)))
    const between = line.sessions.reduce((total,b)=>total+b.gap,0)
    if (line.sessions.length) notes.push(between ? t.betweenRuns+" · ≈"+sec(between) : t.separateRuns)
    if (line.fill) notes.push(t.audioFilled+" · "+sec(line.fill))
    if (line.estimated) notes.push(t.timingUnknown)
    note.textContent = notes.join("  /  ")
    note.hidden = !notes.length
    events.replaceChildren()
    events.hidden = !line.marks.length
    for (const {at,time} of line.marks) {
      const btn = document.createElement("button")
      btn.type = "button"
      btn.textContent = localTime(time)
      btn.setAttribute("aria-label",t.playMotion+" "+btn.textContent)
      btn.onclick = () => move(at,true)
      events.append(btn)
    }
  }
  const toggle = root.querySelector("#dayPlay")
  const sound = root.querySelector("#daySound")
  const full = root.querySelector("#dayFull")
  function action(button,name,label) {
    button.querySelector("use").setAttribute("href","#i-"+name)
    button.setAttribute("aria-label",label)
    button.title = label
  }
  function update() {
    action(toggle,video.paused ? "play" : "pause",video.paused ? t.play : t.pause)
    action(sound,video.muted ? "muted" : "volume",video.muted ? t.unmute : t.soundOff)
  }
  toggle.onclick = () => {
    if (video.ended) move(0,true)
    else if (video.paused) video.play().catch(update)
    else video.pause()
  }
  video.onclick = () => { if (!video.controls) toggle.click() }
  video.onplay = video.onpause = video.onvolumechange = update
  sound.onclick = () => { video.muted = !video.muted }
  root.querySelector("#dayBack").onclick = () => {
    const at = Math.max(0,cursor-10000)
    const gap = spanIndex(line.spans,at)
    const point = gap>0 && at<line.spans[gap].at ? Math.max(0,line.spans[gap-1].end-10000) : at
    move(point,!video.paused)
  }
  root.querySelector("#dayNext").onclick = () => move(cursor+10000,!video.paused)
  full.hidden = !(video.requestFullscreen || video.webkitEnterFullscreen)
  full.onclick = async () => {
    try {
      if (video.requestFullscreen) await video.requestFullscreen()
      else video.webkitEnterFullscreen()
    } catch { video.controls = true }
  }
  video.onfullscreenchange = () => { video.controls = document.fullscreenElement === video }
  video.controls = false
  update()
  video.ontimeupdate = () => {
    if (!video.readyState || scrubbing || video.seeking) return
    let elapsed = video.currentTime
    if (sequence) {
      const part = sequence.position()
      if (!part) return
      if (part.index !== index) {
        status.textContent = line.spans[index].end < line.spans[part.index].at ? t.gapSkipped : ""
        index = part.index
      }
      elapsed = part.elapsed
    }
    cursor = Math.min(line.spans[index].end,line.spans[index].at+elapsed*1000)
    seek.value = String(cursor)
    clock(cursor)
    const held = line.holds.some(b=>cursor>=b.at && cursor<b.at+b.gap)
    if (held) status.textContent = t.frozen
    else if (status.textContent===t.frozen) status.textContent = ""
  }
  seek.oninput = () => {
    if (!scrubbing) resume = !video.paused
    scrubbing = true
    const ms = Math.min(+seek.value,line.end)
    clock(ms,line.spans[spanIndex(line.spans,ms)])
  }
  seek.onchange = () => {
    move(+seek.value,scrubbing ? resume : !video.paused)
    scrubbing = false
  }
  seek.onpointercancel = () => {
    scrubbing = false
    seek.value = String(cursor)
    clock(cursor)
  }
  root.querySelector("#partDetails").onclick = () => showFile(line.spans[index].clip)
  video.onended = () => {
    if (sequence) index = sequence.position()?.index ?? index
    if (!scrubbing && index+1<line.spans.length) move(line.spans[index].end,true)
  }
  video.onerror = async () => {
    if (!live() || restoring || !video.hasAttribute("src")) return
    if (sequence) return fallback()
    const id = change
    const time = clockTime(line.spans[index],cursor)
    const previous = line.spans[index].clip.id
    restoring = true
    try {
      const updated = await read()
      if (!live() || id!==change) return
      if (updated.spans.some(s=>s.clip.id===previous)) throw Error("changed")
      line = updated
      index = 0
      draw()
      move(seekTime(line,time),true)
    } catch(e) {
      if (live() && id===change) failed(e)
    } finally {
      restoring = false
    }
  }
  draw()
  move(initial == null ? 0 : seekTime(line,initial),true)
}
