// Only the pinned SDK's clear T8030 recording path. No device or session.
import { readFileSync, writeFileSync } from "node:fs"
import { pathToFileURL } from "node:url"
import { resolve } from "node:path"
const sdk = resolve(process.env.EUFY_SDK, "dist/transport/p2p/recording-download.js")
const { decodeRecording, RECORDING_STATIONS } = await import(pathToFileURL(sdk))
const station = RECORDING_STATIONS.get("T8030")
const [warm, rounds, count] = process.argv.slice(2).map(Number)
const input = readFileSync(0)
const frames = []
for (let pos = 0; pos < input.length;) {
  const end = pos + 4 + input.readUInt32LE(pos)
  if (end > input.length) throw Error("short fixture")
  frames.push({ commandId: 1300, signCode: 0, raw: input.subarray(pos + 4, end) })
  pos = end
}

function assemble() {
  const output = decodeRecording(frames, station)
  if (output.missingFrames || output.frames !== count) throw Error("incomplete video")
  return output
}

for (let i = 0; i < warm; i++) assemble()
const start = process.hrtime.bigint()
for (let i = 1; i < rounds; i++) assemble()
const last = assemble()
console.error(String(process.hrtime.bigint() - start))
console.error(readFileSync("/proc/self/status", "utf8").split("VmHWM:")[1].trim().split(/\s+/)[0])
console.error(last.codec, last.frames, last.durationMs)
writeFileSync(1, last.video)
