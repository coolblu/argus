import { canTalk, microphone } from "/talk.js"

export function liveScreen(icon,t,direct) {
  const key = (id, name, label, extra = "") => `<button type="button" id="${id}" ${extra}>
    <span class="dial">${icon(name)}</span><span>${label}</span></button>`
  return `<div class="theater">
    <div class="projection">
      <div id="pan"><div id="lens">
        <video id="live" muted preload="auto" playsinline disableRemotePlayback></video>
        <img id="still" hidden alt="${t.lastFrame}" draggable="false">
      </div></div>
      <div id="liveStatus" hidden><span role="status"></span><time></time></div>
      <div id="liveMotion" class="motion-tag" role="status" hidden>${t.motion}</div>
      <div id="connect"><i></i><span>${t.waitingFeed}</span></div>
      <button id="livePlay" type="button" class="play" hidden aria-label="${t.tapPlay}">${icon("play")}</button>
      <div class="lens-tools">
        <button id="zoom" type="button">1×</button>
        <button id="snapshot" type="button" aria-label="${t.savePhoto}" disabled>${icon("snapshot")}</button>
        <button id="pip" type="button" aria-label="${t.pictureInPicture}" hidden>${icon("pip")}</button>
        <button id="expand" type="button" aria-label="${t.fullView}">${icon("expand")}</button>
      </div>
      <p id="liveError" hidden role="alert"></p>
    </div>
    <p id="liveHint" role="status"></p>
    <div id="liveActions">
      ${key("listen","muted",t.soundControl,'aria-pressed="false" disabled')}
      ${direct ? key("talk","mutedmic",t.talkControl,'aria-pressed="false" disabled') : ""}
      ${key("liveRecord","record",t.record)}
      ${key("leave","end",t.endView)}
    </div>
    <div id="finished" hidden>
      <button id="liveAgain" type="button">${icon("play")}${t.enterAgain}</button>
      <button id="reviewLast" type="button">${icon("recordings")}${t.review}</button>
    </div>
  </div>`
}

function magnify(surface, lens, button, t, signal) {
  const points = new Map()
  let scale = 1, x = 0, y = 0, previous, lastTap = 0
  const constrain = (v, bound) => Math.max(-bound,Math.min(bound,v))
  const bbox = () => {
    const [a,b] = [...points.values()]
    return b ? {x:(a.x+b.x)/2,y:(a.y+b.y)/2,d:Math.hypot(a.x-b.x,a.y-b.y)} : a
  }
  function draw() {
    const video = lens.querySelector("video")
    const w = surface.clientWidth, h = surface.clientHeight
    const ratio = video.videoWidth / video.videoHeight || w/h
    x = constrain(x, Math.max(0,(Math.min(w,h*ratio)*scale-w)/2))
    y = constrain(y, Math.max(0,(Math.min(h,w/ratio)*scale-h)/2))
    lens.style.transform = `translate3d(${x}px,${y}px,0) scale(${scale})`
    button.textContent = `${+scale.toFixed(1)}×`
    button.setAttribute("aria-label", t.zoomControl + " " + button.textContent)
    surface.classList.toggle("magnified", scale > 1)
  }
  function zoom(next, pivot, at) {
    const rect = surface.getBoundingClientRect()
    const s = Math.max(1, Math.min(5, next))
    if (pivot) {
      const factor = s / scale
      x += at.x - pivot.x + (1 - factor) * (pivot.x - rect.left - rect.width/2 - x)
      y += at.y - pivot.y + (1 - factor) * (pivot.y - rect.top - rect.height/2 - y)
    }
    scale = s
    draw()
  }
  button.onclick = () => zoom(scale < 1.9 ? 2 : scale < 3.9 ? 4 : 1)
  surface.onpointerdown = e => {
    if (e.button !== 0 || points.size >= 2) return
    surface.setPointerCapture(e.pointerId)
    points.set(e.pointerId, {x:e.clientX,y:e.clientY})
    previous = bbox()
    if (points.size === 1 && e.timeStamp - lastTap < 300 && lastTap) {
      zoom(scale > 1 ? 1 : 2, previous, previous)
      lastTap = 0
    } else lastTap = points.size === 1 ? e.timeStamp : 0
  }
  surface.onpointermove = e => {
    if (!points.has(e.pointerId)) return
    points.set(e.pointerId,{x:e.clientX,y:e.clientY})
    const at = bbox()
    zoom(previous.d ? scale*at.d/previous.d : scale, previous, at)
    previous = at
  }
  surface.onlostpointercapture = e => {
    points.delete(e.pointerId)
    previous = bbox()
  }
  surface.onwheel = e => {
    e.preventDefault()
    const at = {x:e.clientX,y:e.clientY}
    zoom(scale*Math.exp(-e.deltaY*.002),at,at)
  }
  window.addEventListener("resize", draw, {signal})
  lens.querySelector("video").addEventListener("resize",draw,{signal})
  draw()
}

function once(target, event, signal) {
  return new Promise((resolve, reject) => {
    const timeout = setTimeout(() => finish({type:"timeout"}),4500)
    function finish(e) {
      clearTimeout(timeout)
      target.removeEventListener(event, finish)
      target.removeEventListener("error", finish)
      signal.removeEventListener("abort", finish)
      if (e.type === event) resolve()
      else reject(Error(e.type))
    }
    target.addEventListener(event, finish)
    target.addEventListener("error", finish)
    signal.addEventListener("abort", finish, { once: true })
    if (signal.aborted) finish({ type: "abort" })
  })
}

const pause = ms => new Promise(resolve => setTimeout(resolve,ms))

function streamType(Source,codec) {
  const mimes = [codec,codec.replace(",opus",",Opus")].map(c => `video/mp4; codecs="${c}"`)
  return mimes.find(mime => Source?.isTypeSupported(mime))
}

function switchQuality(buffer,previous,mime) {
  const avc = /^video\/mp4; codecs="avc1\.[a-f0-9]{6},opus"$/i
  if (!buffer?.changeType || !avc.test(previous) || !avc.test(mime)) return false
  try {
    buffer.changeType(mime)
    return true
  } catch {
    return false
  }
}

export function playSequence(video,spans,first,offset,failed) {
  const Source = window.ManagedMediaSource || window.MediaSource
  if (!Source || !window.ReadableStream) return
  const controller = new AbortController()
  const {signal} = controller
  const source = new Source()
  const url = URL.createObjectURL(source)
  const placements = []
  let buffer, mime, seek
  function close() {
    controller.abort()
    URL.revokeObjectURL(url)
  }
  function position() {
    if (seek>0) return
    const part = placements.findLast(p => p.base <= video.currentTime+.0001)
    return part && {index:part.index,elapsed:video.currentTime-part.base+part.skipped}
  }
  async function waitForRoom() {
    while (!signal.aborted && buffer?.buffered.length) {
      const end = buffer.buffered.end(buffer.buffered.length-1)
      if (end-Math.max(video.currentTime,seek || 0) <= 6) break
      await pause(150)
    }
    signal.throwIfAborted()
  }
  async function run() {
    video.disableRemotePlayback = true
    const ready = once(source,"sourceopen",signal)
    video.src = url
    await ready
    let base = 0
    for (let index=first;index<spans.length;index++) {
      await waitForRoom()
      const clip = spans[index].clip
      const at = index === first ? Math.floor(offset*90000) : 0
      const r = await fetch(`/api/media/${clip.id}?replay=${at}`,{signal,credentials:"omit",cache:"no-store",redirect:"error"})
      const type = streamType(Source,r.headers.get("x-codec") || "")
      const skipped = Number(r.headers.get("x-start"))/90000
      const duration = Number(r.headers.get("x-duration"))
      if (!r.ok || !r.body || !type || !(0<=skipped && skipped<=at/90000) ||
          !Number.isSafeInteger(duration) || duration<=0) throw Error("unsupported")
      if (!buffer) {
        buffer = source.addSourceBuffer(type)
        seek = offset-skipped
      } else if (mime !== type && !switchQuality(buffer,mime,type)) {
        await r.body.cancel()
        break
      }
      mime = type
      placements.push({index,base,skipped})
      buffer.timestampOffset = base
      const reader = r.body.getReader()
      for (;;) {
        await waitForRoom()
        const {done,value} = await reader.read()
        if (done) break
        if (video.currentTime>15 && buffer.buffered.length && buffer.buffered.start(0)<video.currentTime-12) {
          buffer.remove(0,video.currentTime-8)
          await once(buffer,"updateend",signal)
        }
        buffer.appendBuffer(value)
        await once(buffer,"updateend",signal)
        if (seek>0 && buffer.buffered.length && buffer.buffered.end(buffer.buffered.length-1)>=seek) {
          video.currentTime = seek
          seek = 0
        }
      }
      base += duration/90000
    }
    if (source.readyState==="open") source.endOfStream()
  }
  run().catch(()=>{ if (!signal.aborted) failed() })
  return {position,close}
}

function readPart(url,session,viewer,direct,signal,after,output) {
  const options = {signal,credentials:"omit",redirect:"error",cache:"no-store"}
  if (!direct) return fetch(`${url}/live/${after}`,options)
  return fetch(url+"/view",{...options,method:"POST",
    headers:{"X-Argus":"1","Content-Type":"application/json"},
    body:JSON.stringify({session,viewer,after,output})})
}

async function follow({url,session,viewer,direct,signal,video,playing,tracks,status,expired,finish},initial) {
  const Source = window.ManagedMediaSource || window.MediaSource
  if (!Source) {
    initial?.body?.cancel().catch(() => {})
    throw Error("unsupported")
  }
  let src, object, buffer, previousMime, after = 0, failures = 0, primed = false
  function reset() {
    if (object) URL.revokeObjectURL(object)
    src = buffer = object = previousMime = null
    primed = false
    after = 0
  }
  signal.addEventListener("abort",reset,{once:true})
  async function push(r) {
    const codec = r.headers.get("x-codec") || ""
    const mime = streamType(Source,codec)
    if (!mime) {
      r.body?.cancel().catch(() => {})
      throw Error("unsupported")
    }
    if (video.error && src) throw Error("decode")
    const next = Number(r.headers.get("x-part"))
    const independent = r.headers.get("x-sync") !== "0"
    if (!Number.isSafeInteger(next) || next <= after) throw Error("sequence")
    if (direct && after && next !== after + 1 && !independent) throw Error("sequence")
    if (!src || previousMime !== mime) {
      if (!independent) throw Error("sequence")
      if (!direct || !switchQuality(buffer,previousMime,mime)) {
        reset()
        src = new Source()
        object = URL.createObjectURL(src)
        video.disableRemotePlayback = true
        const ready = once(src,"sourceopen",signal)
        video.src = object
        await ready
        buffer = src.addSourceBuffer(mime)
        buffer.mode = "sequence"
      }
      previousMime = mime
    }
    const bytes = await r.arrayBuffer()
    if (signal.aborted) return
    if (video.currentTime > 12 && buffer.buffered.length && buffer.buffered.start(0) < video.currentTime - 9) {
      buffer.remove(0,video.currentTime-6)
      await once(buffer,"updateend",signal)
    }
    buffer.appendBuffer(bytes)
    await once(buffer,"updateend",signal)
    const n = buffer.buffered.length
    if (n) {
      const end = buffer.buffered.end(n-1)
      const lag = end - video.currentTime
      if (lag > (direct ? 1.4 : 5)) video.currentTime = Math.max(buffer.buffered.start(n-1),end-(direct ? .55 : 1.6))
      video.playbackRate = direct && lag > .92 && lag <= 1.4 ? 1.05 : 1
      if (!primed && (!direct || lag >= .48)) {
        primed = true
        playing()
      }
    }
    after = next
    tracks(codec.includes(","),r.headers.get("x-talk"),direct ? r.headers.get("x-audio") === "1" : undefined)
  }
  while (!signal.aborted) {
    try {
      const r = initial || await readPart(url,session,viewer,direct,signal,after)
      initial = null
      if (signal.aborted) return
      if (r.status === 403) { expired(); return }
      if (r.status === 409) { finish(); return }
      if (r.status === 204) {
        await pause(direct ? 55 : 230)
        continue
      }
      if (!r.ok) throw Error("stream")
      await push(r)
      failures = 0
    } catch (e) {
      if (signal.aborted) return
      reset()
      if (++failures > 2 || e.message === "unsupported") throw e
      status("retry")
      await pause(failures*240)
    }
  }
}

async function progressive(options) {
  const {url,session,viewer,direct,signal,video,still,playing,tracks,expired,finish,alternate} = options
  let object, after = 0, failures = 0
  let motion = Boolean(video.canPlayType("video/mp4"))
  const framesOnly = () => {
    if (!motion || signal.aborted) return
    motion = false
    after = 0
    alternate(false)
  }
  signal.addEventListener("abort",() => { if (object) URL.revokeObjectURL(object) },{once:true})
  video.onerror = framesOnly
  video.pause()
  video.removeAttribute("src")
  video.load()
  alternate(motion)
  while (!signal.aborted && (motion || direct)) {
    try {
      const r = await readPart(url,session,viewer,direct,signal,after,motion ? "group" : "still")
      if (signal.aborted) return
      if (r.status === 403) return expired()
      if (r.status === 409) return finish()
      if (r.status === 204) {
        await pause(motion ? 300 : 950)
        continue
      }
      const next = Number(r.headers.get("x-part"))
      if (!r.ok || !Number.isSafeInteger(next) || next <= after) throw Error("stream")
      const blob = await r.blob()
      if (signal.aborted) return
      if (motion !== (blob.type === "video/mp4")) continue
      const previous = object
      object = URL.createObjectURL(blob)
      if (motion) {
        video.src = object
        playing()
        tracks(Boolean(r.headers.get("x-codec")?.includes(",")),null)
      } else still.src = object
      if (previous) URL.revokeObjectURL(previous)
      after = next
      failures = 0
      await pause(motion ? 300 : 950)
    } catch {
      if (++failures >= 3) framesOnly()
      await pause(1200)
    }
  }
}

export function attachViewer(opts) {
  const {panel, t, icon, elapsed, url, session, viewer, direct, request, signal, refresh, expired, leave, save, stop, review, restart, error} = opts
  const find = id => panel.querySelector("#"+id)
  const video = find("live"), still = find("still"), theater = panel.querySelector(".theater")
  const hint = find("liveHint"), state = find("liveStatus"), spinner = find("connect"), play = find("livePlay")
  const sound = find("listen"), talk = find("talk"), record = find("liveRecord"), end = find("leave")
  const pip = find("pip"), expand = find("expand"), warning = find("liveError")
  let job, received = 0, first = 0, latest = -1, view = "waiting", speaking = "idle"
  let audioTrack = false, lastAudio = 0, talkState = "off", supported, feedback = "", timer, fallback = false
  let slower = false, frameAt = 0, videoTime = 0, frameRequest
  const playback = new AbortController()
  const on = () => job && job.phase !== "finished" && job.phase !== "error"
  const pictureInPicture = () => document.pictureInPictureElement === video || video.webkitPresentationMode === "picture-in-picture"
  const muted = () => {
    sound.setAttribute("aria-pressed",String(!video.muted))
    label(sound,video.muted ? "muted" : "volume",video.muted ? t.soundControl : t.soundOff)
  }
  function label(button, glyph, text) {
    const dial = button.firstElementChild
    if (dial.dataset.icon !== glyph) {
      dial.innerHTML = icon(glyph)
      dial.dataset.icon = glyph
    }
    if (button.lastElementChild.textContent !== text) button.lastElementChild.textContent = text
  }
  function message(text) {
    feedback = text
    clearTimeout(timer)
    if (text) timer = setTimeout(() => { feedback = ""; render() },3600)
    render()
  }
  const mic = direct ? microphone({url:url+"/talk",session,viewer,request,t,update(phase, text) {
    speaking = phase
    talk.setAttribute("aria-pressed",String(phase !== "idle"))
    label(talk,phase === "idle" ? "mutedmic" : "mic",phase === "idle" ? t.talkControl : t.stopTalk)
    message(text || "")
  }}) : null
  if (talk) {
    canTalk().then(ok => { supported = ok; render() })
    talk.onclick = () => {
      if (speaking !== "idle") return mic.stop()
      if (talkState === "busy") return message(t.talkBusy)
      if (!supported) return message(t.talkUnsupported)
      if (talkState !== "ready") return message(t.talkMissing)
      mic.toggle()
    }
  }
  function playing() {
    video.play().catch(() => { if (!signal.aborted && on() && video.paused) play.hidden = false })
  }
  play.onclick = playing
  function presented() {
    frameAt = performance.now()
    frameRequest = video.requestVideoFrameCallback(presented)
  }
  if (video.requestVideoFrameCallback) frameRequest = video.requestVideoFrameCallback(presented)
  video.onplaying = () => {
    play.hidden = true
    if (!signal.aborted && on() && !fallback) {
      frameAt = performance.now()
      first ||= frameAt
      view = "playing"
      received = performance.now()
      render()
    }
  }
  video.onpause = () => {
    if (!on() || fallback || !first || signal.aborted) return
    if (!video.ended) play.hidden = false
    mic?.stop()
    render()
  }
  video.onvolumechange = muted
  sound.onclick = () => {
    if (video.muted && !audioTrack) return message(t.noLiveAudio)
    video.muted = !video.muted
    muted()
    if (!video.muted) playing()
  }
  record.onclick = () => job.watch ? save() : stop()
  end.onclick = leave
  find("liveAgain").onclick = restart
  find("reviewLast").onclick = review
  magnify(find("pan"), find("lens"), find("zoom"),t,signal)
  const shot = find("snapshot")
  shot.onclick = () => {
    const frame = document.createElement("canvas")
    frame.width = video.videoWidth
    frame.height = video.videoHeight
    try {
      frame.getContext("2d").drawImage(video,0,0)
      frame.toBlob(image => {
        if (signal.aborted) return
        if (!image) return message(t.photoFailed)
        const link = document.createElement("a")
        link.href = URL.createObjectURL(image)
        link.download = "argus-" + Date.now() + ".jpg"
        link.click()
        setTimeout(() => URL.revokeObjectURL(link.href),30000)
      }, "image/jpeg", .94)
    } catch { message(t.photoFailed) }
  }
  function presentation() {
    const full = document.fullscreenElement === theater || theater.classList.contains("immersive")
    expand.innerHTML = icon(full ? "shrink" : "expand")
    expand.setAttribute("aria-label",full ? t.exitFullView : t.fullView)
  }
  expand.onclick = async () => {
    try {
      if (document.fullscreenElement) await document.exitFullscreen()
      else if (theater.requestFullscreen && document.fullscreenEnabled) await theater.requestFullscreen()
      else if (video.webkitEnterFullscreen && video.readyState >= 1) video.webkitEnterFullscreen()
      else theater.classList.toggle("immersive")
    } catch { theater.classList.toggle("immersive") }
    presentation()
  }
  document.addEventListener("fullscreenchange",presentation,{signal})
  pip.onclick = async () => {
    try {
      if (document.pictureInPictureElement) await document.exitPictureInPicture()
      else if (document.pictureInPictureEnabled && video.requestPictureInPicture) await video.requestPictureInPicture()
      else video.webkitSetPresentationMode(pictureInPicture() ? "inline" : "picture-in-picture")
    } catch { pip.hidden = true }
  }
  video.onloadedmetadata = () => {
    pip.hidden = !(document.pictureInPictureEnabled && video.requestPictureInPicture || video.webkitSupportsPresentationMode?.("picture-in-picture"))
  }
  const returned = () => { if (document.hidden && !pictureInPicture()) leave() }
  video.addEventListener("leavepictureinpicture",returned,{signal})
  video.addEventListener("webkitpresentationmodechanged",returned,{signal})
  function tracks(hasAudio,available,present = hasAudio) {
    received = performance.now()
    audioTrack = hasAudio
    if (present) lastAudio = received
    talkState = available || "off"
    if (talkState !== "ready" && speaking !== "idle") mic?.stop()
    if (view === "retry" && first && !video.paused) view = "playing"
  }
  function render() {
    if (!job || signal.aborted) return
    const running = on(), stopping = job.phase === "stopping"
    const now = performance.now()
    if (!video.requestVideoFrameCallback && video.currentTime !== videoTime) {
      frameAt = now
      videoTime = video.currentTime
    }
    const stalled = first && now - Math.min(received,frameAt) > (direct && !slower ? 2200 : 8000)
    const ready = running && first && !stopping && !fallback && !stalled && !video.paused && view === "playing"
    const saving = running && !job.watch
    const quiet = direct && ready && (saving || !video.muted) && now - Math.max(first,lastAudio) > 2200
    const retry = view === "retry" || stalled
    if (!ready && speaking !== "idle") mic?.stop()
    const status = !running ? (job.saved ? t.stopDone : t.liveEnded)
      : stopping ? t.stopping : saving ? t.recordingNow : ready ? slower ? t.delayed : t.hereNow : !still.hidden ? t.lastFrame : ""
    state.hidden = !status
    state.classList.toggle("saving",saving)
    state.classList.toggle("active",Boolean(ready && !slower))
    if (state.firstElementChild.textContent !== status) state.firstElementChild.textContent = status
    const seconds = Math.max(Math.floor((performance.now() - first)/1000), Math.floor((job.duration || 0)/90000))
    const time = saving ? elapsed(job.recorded || 0) : ready ? elapsed(seconds*90000) : ""
    if (state.lastElementChild.textContent !== time) state.lastElementChild.textContent = time
    spinner.hidden = Boolean(!running || ready || !play.hidden || !still.hidden || stopping)
    const prompt = retry ? t.reconnectingView : t.waitingFeed
    if (spinner.lastElementChild.textContent !== prompt) spinner.lastElementChild.textContent = prompt
    warning.hidden = !job.error
    if (job.error) warning.textContent = job.saved && job.error === "stream" ? t.stoppedPartial : error(Error(job.error))
    const note = feedback || (speaking === "pending" ? t.sending : speaking === "speaking" ? t.talkLoud :
      fallback && running ? still.hidden ? t.unavailableLive : t.livePost : quiet ? t.noLiveAudio :
      saving ? t.liveSaving : job.interruptions && running ? t.recovered : "")
    if (hint.textContent !== note) hint.textContent = note
    hint.classList.toggle("talking",speaking === "speaking")
    if (!direct && fallback && running && job.groups && latest !== job.groups) {
      latest = job.groups
      still.src = url + "/image?" + latest
    }
    shot.disabled = !ready
    sound.disabled = !ready && video.muted
    if (talk) talk.disabled = speaking === "idle" && (!ready || stopping)
    record.hidden = job.watch && !direct
    record.disabled = stopping || (job.watch && !ready && still.hidden)
    record.classList.toggle("saving",saving)
    label(record,saving ? "stop" : "record",saving ? t.shortStop : t.record)
    record.setAttribute("aria-label",saving ? t.stop : t.record)
    label(end,"end",saving ? t.exitView : t.endView)
    find("liveActions").hidden = !running
    find("finished").hidden = Boolean(running)
    find("reviewLast").hidden = !job.saved
    find("liveAgain").hidden = job.retry_after > Date.now()
    if (!running) {
      playback.abort()
      play.hidden = true
      video.pause()
    }
  }
  still.onload = () => {
    if (signal.aborted || !on() || !fallback || !still.naturalWidth) return
    still.hidden = false
    render()
  }
  function alternate(motion) {
    if (playback.signal.aborted || !on()) return
    slower = true
    fallback = !motion
    mic?.stop()
    video.hidden = fallback
    pip.hidden = true
    play.hidden = true
    render()
  }
  const clock = setInterval(render,500)
  signal.addEventListener("abort",() => {
    playback.abort()
    if (frameRequest != null) video.cancelVideoFrameCallback(frameRequest)
    mic?.stop()
    clearInterval(clock)
    clearTimeout(timer)
    if (document.pictureInPictureElement === video) document.exitPictureInPicture().catch(() => {})
    if (document.fullscreenElement === theater) document.exitFullscreen().catch(() => {})
  },{once:true})
  let started = false
  return {
    update(next) {
      job = next
      render()
      if (started || !on()) return
      started = true
      const options = {url,session,viewer,direct,signal:playback.signal,video,still,playing,tracks,expired,alternate,
        status:next => { view = next; render() },finish:refresh}
      follow(options,opts.initial).catch(() => {
        if (!playback.signal.aborted) return progressive(options)
      })
    },
    muteMic() { mic?.stop() },
    background() {
      mic?.stop()
      if (!pictureInPicture()) leave()
    },
  }
}
