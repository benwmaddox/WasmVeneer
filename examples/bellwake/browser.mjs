// Optional browser checks. Playwright and Chromium are test tools only.
import assert from 'node:assert/strict'
import {readFileSync} from 'node:fs'
import {fileURLToPath} from 'node:url'
const {chromium}=await import(process.env.PLAYWRIGHT_MODULE||'playwright')
const browser=await chromium.launch({executablePath:process.env.CHROMIUM_PATH,args:['--enable-unsafe-swiftshader']})
try{
  const page=await browser.newPage({hasTouch:true,viewport:{width:800,height:480}})
  page.setDefaultTimeout(90000)
  const errors=[]
  page.on('pageerror',e=>{errors.push(e.message);console.error(e.message)})
  const shot=name=>page.screenshot({path:fileURLToPath(new URL('../../target/bell-'+name+'.png',import.meta.url))})
  const wait=title=>page.waitForFunction(t=>document.getElementById('title').textContent===t,title)
  await page.goto(new URL('../../target/Bellwake.html',import.meta.url).href)
  await wait('Sunbell Harbor')
  await page.waitForSelector('#guide:not(:empty)')
  await shot('offline')
  // Serve the separate module build. Unvisited islands must not be requested.
  const requested=[]
  await page.route('https://bellwake.test/**',async route=>{
    const file=new URL(route.request().url()).pathname.slice(1)
    requested.push(file)
    const contentType=file.endsWith('html')?'text/html':file.endsWith('js')?'text/javascript':'application/octet-stream'
    await route.fulfill({body:readFileSync(new URL(file,import.meta.url)),contentType})
  })
  await page.goto('https://bellwake.test/index.html')
  await wait('Sunbell Harbor')
  assert.deepEqual(requested.filter(x=>x.endsWith('.bw')),['worlds/0.bw'])
  await page.keyboard.down('w')
  await page.waitForFunction(()=>!document.getElementById('enter').hidden)
  await page.keyboard.up('w')
  await page.keyboard.press('e')
  await wait('Orchard Isle')
  await shot('orchard')
  await page.keyboard.down('w')
  await page.waitForFunction(()=>document.querySelector('#bells').textContent==='1/10')
  await page.keyboard.up('w')
  await page.keyboard.press('Escape')
  await page.click('#map')
  assert.equal(await page.locator('#chart button:disabled').count(),11)
  await page.click('#chart button:first-child')
  await wait('Sunbell Harbor')
  await page.reload()
  await wait('Sunbell Harbor')
  await page.waitForFunction(()=>document.querySelector('#bells').textContent==='1/120')
  await page.setViewportSize({width:390,height:844})
  await shot('portrait')
  const cd=await page.context().newCDPSession(page)
  const touch=(type,...touchPoints)=>cd.send('Input.dispatchTouchEvent',{type,touchPoints})
  await touch('touchStart',{id:0,x:82,y:760})
  await touch('touchMove',{id:0,x:82,y:706})
  await page.waitForFunction(()=>!document.getElementById('enter').hidden)
  await touch('touchEnd')
  await page.tap('#enter')
  await wait('Orchard Isle')
  await page.waitForFunction(()=>document.querySelector('#bells').textContent==='1/10')
  await page.tap('#jump')
  await page.tap('#sound')
  await page.tap('#pause')
  await page.tap('#debug')
  await page.waitForSelector('#prof:not(:empty)')
  console.log(await page.innerText('#prof'))
  await page.tap('#pause')
  const budgets=await page.evaluate(async()=>{
    const {createRenderer}=await import('./renderer.js')
    const {unpack}=await import('./tools/level.mjs')
    const {instance}=await WebAssembly.instantiate(await (await fetch('bellwake.wasm')).arrayBuffer())
    const g=instance.exports,canvas=document.createElement('canvas'),renderer=createRenderer(canvas)
    const gl=canvas.getContext('webgl2')
    const peaks=[{draws:0,triangles:0},{draws:0,triangles:0}]
    for(let id=0;id<=12;id++){
      const level=unpack(new Uint8Array(await (await fetch('worlds/'+id+'.bw')).arrayBuffer()))
      new Float32Array(g.memory.buffer,g.terrain(),4225).set(level.heights)
      g.begin(id,0)
      for(const o of level.objects)g.add(o.kind,o.x,o.y,o.z,o.radius,o.yaw,o.variant,o.dx,o.dz,false)
      g.spawn();renderer.load(level)
      const [a,b,c,x,y,z]=g.cameraPose()
      for(const quality of [.5,1]){
        canvas.width=quality===1?402:128;canvas.height=quality===1?226:280
        const count=g.scene(canvas.width/canvas.height,quality)
        const instances=new Float32Array(g.memory.buffer,g.instances(),count*8)
        const data=renderer.draw({time:2,eye:[a,b,c],target:[x,y,z],day:1,quality,instances,count,weather:0})
        if(gl.getError()||data.draws>=100||data.triangles>300000)throw Error('Rendering budget exceeded on '+level.name)
        const peak=peaks[Number(quality===1)]
        peak.draws=Math.max(peak.draws,data.draws)
        peak.triangles=Math.max(peak.triangles,data.triangles)
      }
    }
    renderer.dispose()
    return peaks
  })
  console.log('Peak spawn costs at low and high quality',budgets)
  assert.deepEqual(errors,[])
  console.log('Standalone, streaming, controls, gate, progress and mobile layout passed')
} finally {await browser.close()}
