const config = {
  codec: "opus", sampleRate: 48000, numberOfChannels: 1, bitrate: 24000,
  opus: { format: "opus", frameDuration: 20000 },
}

export async function canTalk() {
  if (!window.AudioEncoder || !window.AudioData || !window.AudioWorkletNode || !navigator.mediaDevices?.getUserMedia) return false
  try {
    return (await AudioEncoder.isConfigSupported(config)).supported
  } catch { return false }
}

export function microphone({url, session, viewer, request, update, t}) {
  let active

  function end(turn, message = "") {
    if (!turn || active !== turn) return
    active = null
    turn.controller.abort()
    clearTimeout(turn.timeout)
    turn.mic?.getTracks().forEach(track => track.stop())
    turn.node?.disconnect()
    turn.source?.disconnect()
    if (turn.encoder && turn.encoder.state !== "closed") turn.encoder.close()
    turn.context?.close().catch(() => {})
    if (turn.opened) {
      fetch(url, {
        method:"POST", keepalive:true, credentials:"omit", redirect:"error",
        headers:{"X-Argus":"1","Content-Type":"application/json"},
        body:JSON.stringify({...turn.id, command:{kind:"end"}}),
      }).catch(() => {})
    }
    update("idle", message)
  }

  function send(turn, command) {
    return request(url, {...turn.id,command}, "POST", turn.controller.signal)
  }

  async function flush(turn) {
    if (turn.sending || turn.queue.length < 3) return
    turn.sending = true
    try {
      while (turn === active && turn.queue.length >= 3) {
        const packets = turn.queue.splice(0, 6)
        await send(turn,{kind:"audio",packets,sequence:turn.sequence++})
        if (turn !== active) return
        if (turn.sequence === 1) update("speaking")
        clearTimeout(turn.timeout)
        turn.timeout = setTimeout(() => end(turn, t.micOff), 1100)
      }
    } catch { end(turn, t.micOff) }
    finally { turn.sending = false }
  }

  async function toggle() {
    if (active) return end(active)
    const turn = {
      id:{session,viewer,turn:crypto.getRandomValues(new Uint32Array(1))[0] || 1},
      controller:new AbortController(),queue:[],sequence:0,
    }
    active = turn
    update("pending")
    try {
      const context = turn.context = new AudioContext({sampleRate:48000,latencyHint:"interactive"})
      const ready = Promise.all([context.resume(),context.audioWorklet.addModule("/pcm.js")])
      const input = navigator.mediaDevices.getUserMedia({
        audio:{channelCount:1,echoCancellation:true,noiseSuppression:true,autoGainControl:true},video:false,
      }).then(mic => {
        if (turn !== active) mic.getTracks().forEach(track => track.stop())
        else turn.mic = mic
      })
      await Promise.all([ready,input])
      if (turn !== active) return
      if (context.sampleRate !== 48000) throw Error("format")
      const stop = () => end(turn,t.micOff)
      for (const track of turn.mic.getAudioTracks()) {
        track.onended = stop
        track.onmute = stop
      }
      context.onstatechange = () => { if (context.state !== "running") stop() }
      const encoder = turn.encoder = new AudioEncoder({error:stop,output:chunk => {
        if (turn !== active) return
        if (turn.queue.length >= 12 || chunk.byteLength > 512) return stop()
        const bytes = new Uint8Array(chunk.byteLength)
        chunk.copyTo(bytes)
        turn.queue.push(Array.from(bytes))
        flush(turn)
      }})
      encoder.configure(config)
      const source = turn.source = context.createMediaStreamSource(turn.mic)
      const node = turn.node = new AudioWorkletNode(context,"voice-frames",{numberOfInputs:1,numberOfOutputs:1,channelCount:1,channelCountMode:"explicit"})
      let timestamp = 0
      node.port.onmessage = ({data}) => {
        if (turn !== active) return
        if (encoder.encodeQueueSize > 8) return stop()
        const frame = new AudioData({format:"f32",numberOfChannels:1,sampleRate:48000,numberOfFrames:960,timestamp,data})
        try { encoder.encode(frame) } catch { stop() }
        finally { frame.close() }
        timestamp += 20000
      }
      turn.opened = true
      turn.timeout = setTimeout(stop, 3000)
      await send(turn,{kind:"begin"})
      if (turn !== active) return
      source.connect(node)
      node.connect(context.destination)
    } catch (e) {
      end(turn, e.name === "NotAllowedError" ? t.micDenied : t["err_"+e.message] || t.micOff)
    }
  }

  return { toggle, stop: () => end(active) }
}
