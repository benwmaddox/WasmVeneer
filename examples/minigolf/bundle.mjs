// Optional offline packaging step after compiling golf.vn. No npm dependencies.
import { readFileSync, writeFileSync } from 'node:fs'

const read = file => readFileSync(new URL(file, import.meta.url))
const shaders = Object.fromEntries(['scene.vert', 'scene.frag'].map(file => [file, read(file).toString()]))
const wasm = read('golf.wasm').toString('base64')
const page = read('index.html').toString()
  .replace("WebAssembly.instantiateStreaming(fetch('golf.wasm'))",
    `WebAssembly.instantiate(Uint8Array.from(atob('${wasm}'),c=>c.charCodeAt(0)))`)
  .replace('await (await fetch(path)).text()', () => JSON.stringify(shaders) + '[path]')

if (page.includes('fetch(')) throw Error('Unbundled resource in game')
const bytes = Buffer.byteLength(page)
if (bytes >= 1_000_000) throw Error('Game exceeds 1 MB')
writeFileSync(new URL('../../target/Cape-Pines.html', import.meta.url), page)
console.log(`Cape-Pines.html (${bytes} bytes)`)
