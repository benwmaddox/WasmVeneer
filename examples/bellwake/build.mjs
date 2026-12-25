import {readFileSync,writeFileSync,mkdirSync} from 'node:fs'
import {execFileSync} from 'node:child_process'
import {gzipSync} from 'node:zlib'
import {fileURLToPath} from 'node:url'
import {buildIsland} from './islands.mjs'
process.chdir(fileURLToPath(new URL('.',import.meta.url)))
const run=(cmd,...args)=>execFileSync(cmd,args,{stdio:'inherit'})
const compiler=process.argv.includes('--debug')?'debug':'release'
run('cargo','build',...compiler==='debug'?[]:['--release'])
const vn='../../target/'+compiler+'/wasmveneer'+(process.platform==='win32'?'.exe':'')
run(vn,'build','main.vn','-o','bellwake.wasm','--strip-names')
mkdirSync('worlds',{recursive:true})
const embedded={},data=name=>embedded[name]=readFileSync(name).toString('base64')
data('bellwake.wasm')
for(let i=0;i<=12;i++){
  const name='worlds/'+i+'.bw'
  writeFileSync(name,buildIsland(i));data(name)
}
if(process.argv.includes('--test')){
  run(vn,'test','main.vn')
  run(process.execPath,'--test','tools/tests.mjs')
  run(process.execPath,'verify.mjs')
}
// An import map keeps ES module scope intact in the standalone, offline build.
const files=['tools/level.mjs','controls.js','sound.js','renderer.js','models.js','shaders/world.js','host.js']
const imports={}
let initial=0
for(const file of files){
  const source=readFileSync(file,'utf8').replaceAll("from './","from 'bellwake/")
  imports['bellwake/'+file]='data:text/javascript;base64,'+Buffer.from(source).toString('base64')
  initial+=gzipSync(source).length
}
const index=readFileSync('index.html','utf8')
const html=index.replace('<script type="module" src="./host.js"></script>',()=>
  '<script>globalThis.embedded='+JSON.stringify(embedded)+'</script>\n'+
  '<script type="importmap">'+JSON.stringify({imports})+'</script>\n'+
  '<script type="module">import "bellwake/host.js"</script>')
initial+=gzipSync(index).length+gzipSync(readFileSync('worlds/0.bw')).length+gzipSync(readFileSync('bellwake.wasm')).length
const size=gzipSync(html,{level:9}).length
if(size>4000000)throw Error('Bellwake exceeds the compressed budget')
writeFileSync('../../target/Bellwake.html',html)
console.log('Web entry including harbor (gzip):',initial,'bytes. Offline HTML:',Buffer.byteLength(html),'bytes,',size,'gzipped.')
