import {execFileSync} from 'node:child_process'
import {readFileSync,writeFileSync} from 'node:fs'
import {fileURLToPath} from 'node:url'
import {gzipSync} from 'node:zlib'
import {posix} from 'node:path'
process.chdir(fileURLToPath(new URL('.',import.meta.url)))
const run=(cmd,...args)=>execFileSync(cmd,args,{stdio:'inherit'})
run('cargo','build','--release')
const vn='../../target/release/wasmveneer'+(process.platform==='win32'?'.exe':'')
run(vn,'build','main.vn','--strip-names','-o','labs.wasm')
if(process.argv.includes('--test')){
  run(vn,'test','main.vn')
  run(process.execPath,'--test','course-tests.mjs')
  run(process.execPath,'replay.mjs')
}
// Bundle exactly the same modules as the served labs. Resolve relative module
// imports before turning each file into a data URL for offline use.
const imports={}
function include(file){
  const key='field/'+file
  if(!(key in imports)){
    imports[key]=''
    const source=readFileSync(file,'utf8').replace(/from (['"])(\.{1,2}\/[^'"]+)\1/g,(_,q,path)=>
      'from '+q+include(posix.join(posix.dirname(file),path))+q)
    imports[key]='data:text/javascript;base64,'+Buffer.from(source).toString('base64')
  }
  return key
}
include('host.js')
const html=readFileSync('index.html','utf8').replace('<script type="module" src="./host.js"></script>',()=>
  '<script>globalThis.labWasm="'+readFileSync('labs.wasm').toString('base64')+'"</script>\n'+
  '<script type="importmap">'+JSON.stringify({imports})+'</script>\n'+
  '<script type="module">import "field/host.js"</script>')
writeFileSync('../../target/Bellwake-Labs.html',html)
console.log('Bellwake-Labs.html',Buffer.byteLength(html),'bytes,',gzipSync(html).length,'gzipped')
