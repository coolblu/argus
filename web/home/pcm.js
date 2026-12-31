class VoiceFrames extends AudioWorkletProcessor {
  constructor() {
    super()
    this.samples = new Float32Array(960)
    this.used = 0
  }

  process(inputs) {
    const mono = inputs[0]?.[0]
    if (!mono) return true
    for (const sample of mono) {
      this.samples[this.used++] = sample
      if (this.used === this.samples.length) {
        this.port.postMessage(this.samples, [this.samples.buffer])
        this.samples = new Float32Array(960)
        this.used = 0
      }
    }
    return true
  }
}

registerProcessor("voice-frames", VoiceFrames)
