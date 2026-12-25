// Bellwake .bw v1. All multibyte integers are little-endian.
// BW, version, id, theme, UTF-8 name length, object count (u16), name,
// delta/zigzag varint heights, run-length paint, then 16 bytes per object.
export const themes = [
  "Sunbell Harbor", "Orchard Isle", "Amber Dunes", "Frostcap", "Lotus Marsh",
  "Cinder Peak", "Sky Gardens", "Coral Keys", "Copper Canyon", "Moonwood",
  "Crystal Fjord", "Stormwatch", "Crown of Dawn"
]
export const kinds = [
  "Spawn", "Tree", "Rock", "Bell", "Crystal", "Foe", "Portal", "Platform",
  "Flowers", "Crate", "NPC", "Spring pad", "Checkpoint", null, "Camera trigger", "Mission trigger"
]
export const side = 65, samples = side * side, maxObjects = 2048

function number(value, key, min, max, whole = false) {
  if (!Number.isFinite(value) || value < min || value > max || (whole && !Number.isInteger(value))) {
    throw new RangeError(key + " must be " + (whole ? "an integer " : "") + "between " + min + " and " + max)
  }
  return value
}
function checkObject(o, i) {
  const key = "objects[" + i + "]."
  if (!kinds[number(o.kind, key + "kind", 0, kinds.length - 1, true)]) throw new Error("Unknown " + key + "kind")
  number(o.variant, key + "variant", 0, o.kind === 6 ? 12 : 255, true)
  for (const field of ["x","z","dx","dz"]) number(o[field], key + field, -64, 64)
  number(o.y, key + "y", -64, 128)
  number(o.radius, key + "radius", .05, 16)
  if (!Number.isFinite(o.yaw)) throw new Error(key + "yaw must be finite")
}
export function validate(level) {
  number(level.id, "id", 0, 12, true)
  number(level.theme, "theme", 0, 12, true)
  if (typeof level.name !== "string" || !level.name.trim() || new TextEncoder().encode(level.name).length > 255) {
    throw new Error("Use a nonempty name of at most 255 UTF-8 bytes")
  }
  if (level.heights?.length !== samples || level.paint?.length !== samples) {
    throw new Error("Expected a 65 × 65 terrain and paint grid")
  }
  for (let i = 0; i < samples; i++) {
    number(level.heights[i], "height " + i, -64, 128)
    number(level.paint[i], "paint " + i, 0, 4, true)
  }
  if (!Array.isArray(level.objects) || level.objects.length > maxObjects) throw new Error("Expected up to 2048 objects")
  for (let i = 0; i < level.objects.length; i++) checkObject(level.objects[i], i)
  return level
}

export function pack(level) {
  validate(level)
  const name = new TextEncoder().encode(level.name)
  const count = level.objects.length
  const bytes = [66, 87, 1, level.id, level.theme, name.length, count & 255, count >> 8, ...name]
  function write(v) {
    while (v >= 128) { bytes.push(128 | (v & 127)); v >>>= 7 }
    bytes.push(v)
  }
  let last = 0
  for (const h of level.heights) {
    const next = Math.round(h * 128), diff = next - last
    write((diff << 1) ^ (diff >> 31))
    last = next
  }
  for (let i = 0; i < samples;) {
    let j = i + 1
    while (level.paint[i] === level.paint[j]) j++
    write(((j - i - 1) << 3) | level.paint[i])
    i = j
  }
  const word = v => bytes.push(v & 255, (v >> 8) & 255)
  for (const o of level.objects) {
    bytes.push(o.kind, o.variant)
    for (const field of ["x", "y", "z"]) word(Math.round(o[field] * 128))
    word(Math.max(7, Math.round(o.radius * 128)))
    word(Math.round(Math.atan2(Math.sin(o.yaw), Math.cos(o.yaw)) * (32767 / Math.PI)))
    word(Math.round(o.dx * 128))
    word(Math.round(o.dz * 128))
  }
  return Uint8Array.from(bytes)
}

export function unpack(input) {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input)
  let pos = 0
  function byte() {
    if (pos >= bytes.length) throw new Error("Truncated Bellwake level")
    return bytes[pos++]
  }
  const word = () => (byte() | (byte() << 8)) << 16 >> 16
  function read() {
    let n = 0
    for (let shift = 0; shift <= 14; shift += 7) {
      const next = byte()
      n |= (next & 127) << shift
      if (next < 128) return n
    }
    throw new Error("Invalid terrain data")
  }
  if (byte() !== 66 || byte() !== 87 || byte() !== 1) throw new Error("Expected a Bellwake v1 level")
  const id = byte(), theme = byte(), size = byte(), count = word()
  if (count < 0 || count > maxObjects) throw new Error("Invalid object count")
  const name = new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(pos, pos + size))
  pos += size
  const heights = [], paint = [], objects = []
  let h = 0
  while (heights.length < samples) {
    const delta = read()
    h += (delta >>> 1) ^ -(delta & 1)
    heights.push(h / 128)
  }
  while (paint.length < samples) {
    const run = read(), length = (run >>> 3) + 1
    if (paint.length + length > samples) throw new Error("Invalid paint run")
    for (let i = 0; i < length; i++) paint.push(run & 7)
  }
  if (bytes.length - pos !== count * 16) throw new Error("Incorrect object table size")
  for (let i = 0; i < count; i++) {
    objects.push({kind: byte(), variant: byte(), x: word()/128, y: word()/128, z: word()/128,
      radius: word()/128, yaw: word()*(Math.PI / 32767), dx: word()/128, dz: word()/128})
  }
  return validate({id, theme, name, heights, paint, objects})
}
