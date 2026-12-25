import {readFileSync, writeFileSync, mkdirSync} from 'node:fs'
import {execFileSync} from 'node:child_process'
import {gzipSync} from 'node:zlib'
import {fileURLToPath} from 'node:url'
process.chdir(fileURLToPath(new URL('../../',import.meta.url)))
const read=name=>readFileSync('examples/reef/'+name,'utf8')
mkdirSync('target',{recursive:true})
const path='target/tideglass'
const run=(...args)=>execFileSync('cargo',['run','--quiet','--release','--',...args],{stdio:'inherit'})
run('build','examples/reef/main.vn','-o',path+'.wasm')
if(process.argv.includes('--test'))run('test','examples/reef/main.vn')
const page=read('index.html').replace('/*HOST*/',()=>read('host.js'))
  .replace('WASM_DATA',readFileSync(path+'.wasm').toString('base64'))
  .replace('VERTEX_SOURCE',()=>JSON.stringify(read('ocean.vert')))
  .replace('FRAGMENT_SOURCE',()=>JSON.stringify(read('ocean.frag')))
const bytes=gzipSync(page,{level:9}).length
if(bytes>4000000)throw Error('Game exceeds budget')
writeFileSync(path+'.html',page)
console.log(Buffer.byteLength(page),'bytes,',bytes,'gzipped')
