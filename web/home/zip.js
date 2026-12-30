const MiB = 1024 ** 2
const maxVideo = 192 * MiB
const maxFiles = 200

function requireZip(ok) {
  if (!ok) throw Error("zip")
}

async function view(file, start, length) {
  requireZip(start >= 0 && length > 0 && start + length <= file.size)
  return new DataView(await file.slice(start, start + length).arrayBuffer())
}

function short(data, at) {
  requireZip(at + 2 <= data.byteLength)
  return data.getUint16(at, true)
}

function word(data, at) {
  requireZip(at + 4 <= data.byteLength)
  return data.getUint32(at, true)
}

const crc = Uint32Array.from({ length: 256 }, (_, n) => {
  for (let j = 0; j < 8; j++) n = (n >>> 1) ^ (n & 1 ? 0xedb88320 : 0)
  return n
})

async function unpack(zip, entry, boundary) {
  const { at, size, length, method, sum, name } = entry
  const head = await view(zip, at, 30)
  requireZip(word(head, 0) === 0x04034b50 && !(short(head, 6) & 1) && method === short(head, 8))
  const start = at + 30 + short(head, 26) + short(head, 28)
  requireZip(start + length <= boundary && length <= maxVideo + MiB && size <= maxVideo)
  let stream = zip.slice(start, start + length).stream()
  if (method === 8) {
    try {
      stream = stream.pipeThrough(new DecompressionStream("deflate-raw"))
    } catch {
      throw Error("zip")
    }
  }
  const chunks = []
  const reader = stream.getReader()
  let total = 0
  let checksum = -1
  try {
    for (;;) {
      const { done, value } = await reader.read()
      if (done) break
      total += value.byteLength
      requireZip(total <= size)
      for (const b of value) checksum = (checksum >>> 8) ^ crc[(checksum ^ b) & 255]
      chunks.push(value)
    }
  } catch {
    await reader.cancel().catch(() => {})
    throw Error("zip")
  }
  requireZip(total === size && (~checksum >>> 0) === sum)
  return new File(chunks, name, { type: "video/mp4" })
}

async function fromZip(file) {
  requireZip(file.size >= 22 && file.size <= 2 ** 32 - 1)
  const n = Math.min(file.size, 65557)
  const end = await view(file, file.size - n, n)
  let i = n - 22
  while (i >= 0 && (word(end, i) !== 0x06054b50 || i + 22 + short(end, i + 20) !== n)) i--
  requireZip(i >= 0 && word(end, i + 4) === 0)
  const count = short(end, i + 10)
  const bytes = word(end, i + 12)
  const start = word(end, i + 16)
  requireZip(count === short(end, i + 8) && count <= 512 && bytes <= MiB && start + bytes === file.size - n + i)
  const catalog = await view(file, start, bytes)
  let offset = 0
  const items = []
  const ranges = new Set()
  const decoder = new TextDecoder()
  for (let j = 0; j < count; j++) {
    const base = offset
    requireZip(word(catalog, base) === 0x02014b50)
    const len = short(catalog, base + 28)
    offset += 46 + len + short(catalog, base + 30) + short(catalog, base + 32)
    requireZip(offset <= bytes && len <= 1024 && short(catalog, base + 34) === 0)
    const raw = decoder.decode(new Uint8Array(catalog.buffer, base + 46, len))
    if (!/\.(mp4|m4v|mov)$/i.test(raw) || raw.startsWith("__MACOSX/")) continue
    const name = raw.split(/[/\\]/).pop()
    const entry = {
      name, method: short(catalog, base + 10), sum: word(catalog, base + 16),
      length: word(catalog, base + 20), size: word(catalog, base + 24), at: word(catalog, base + 42),
    }
    requireZip(!(short(catalog, base + 8) & 1) && [0, 8].includes(entry.method) && entry.size > 0)
    requireZip(!ranges.has(entry.at) && entry.at + 30 + entry.length <= start)
    ranges.add(entry.at)
    items.push({ name, size: entry.size, open: () => unpack(file, entry, start) })
  }
  requireZip(offset === bytes && items.length > 0)
  return items
}

export async function videos(files) {
  const items = []
  for (const file of files) {
    if (/\.zip$/i.test(file.name)) items.push(...await fromZip(file))
    else items.push({ name: file.name, size: file.size, open: () => file })
    if (items.length > maxFiles) throw Error("batch")
  }
  if (items.some(item => item.size > maxVideo || !item.size)) throw Error("size")
  return items
}
