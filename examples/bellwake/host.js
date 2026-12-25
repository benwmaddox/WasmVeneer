import {unpack,validate,themes} from './tools/level.mjs'
import {createRenderer} from './renderer.js'
import {controls} from './controls.js'
import {toggle,effect} from './sound.js'
const $=id=>document.getElementById(id), canvas=document.querySelector('canvas')
const preview=new URLSearchParams(location.search).has('preview')
const key='bellwake.v1'
function label(id,text){
  if($(id).textContent!==String(text))$(id).textContent=text
}
async function bytes(path){
  if(globalThis.embedded)return Uint8Array.from(atob(globalThis.embedded[path]),ch=>ch.charCodeAt(0))
  const response=await fetch(path)
  if(!response.ok)throw Error('Could not load '+path)
  return new Uint8Array(await response.arrayBuffer())
}
function failed(e){$('hint').hidden=false;label('hint',e.message);console.error(e)}
async function start(){
  const {instance}=await WebAssembly.instantiate(await bytes('bellwake.wasm'))
  const g=instance.exports, renderer=createRenderer(canvas)
  const instances=new Float32Array(g.memory.buffer,g.instances(),2113*8)
  let level,busy=false,total=0,gate=-1,progress={},last=0,quality=1,ema=17,tipUntil=0
  let saved=true,victory=false,stamps=[]
  if(!preview){
    try{
      const data=JSON.parse(localStorage.getItem(key))
      if(data?.worlds){progress=data.worlds;total=data.total;victory=data.victory;stamps=data.stamps||[]}
    }catch{saved=false}
  }
  const input=controls(canvas,()=>pause($('menu').hidden),enter)
  function pause(open){
    input.clear()
    $('menu').hidden=!open
    $('chart').hidden=true
    label('story',(victory?'The Sunbell rings again! ':'Restore the Sunbell on the Crown of Dawn. ')+
      total+' / 120 bells · '+stamps.length+' / 12 postmarks · '+(preview?'Editor preview':saved?'Progress saves on this device.':'Session only. Storage unavailable.'))
  }
  function save(){
    if(preview)return
    progress[level.id]=level.objects.flatMap((o,i)=>g.collected(i)?[i]:[])
    if(!saved)return
    try{localStorage.setItem(key,JSON.stringify({worlds:progress,total,victory,stamps}))}catch{saved=false}
  }
  async function visit(id){
    if(busy)return
    busy=true;pause(false)
    try{
      level=preview?validate(JSON.parse(localStorage.getItem('bellwake.preview'))):unpack(await bytes('worlds/'+id+'.bw'))
      level.heights=new Float32Array(level.heights);level.paint=new Uint8Array(level.paint)
      new Float32Array(g.memory.buffer,g.terrain(),4225).set(level.heights)
      g.begin(level.id,total)
      const taken=new Set(progress[id]||[])
      level.objects.forEach(({kind,x,y,z,radius,yaw,variant,dx,dz},i)=>g.add(kind,x,y,z,radius,yaw,variant,dx,dz,taken.has(i)))
      g.spawn();renderer.load(level)
      label('title',level.name)
      $('enter').hidden=true
      last=0;gate=-1;tipUntil=6;nextGuide=0;prevBells=prevGems=-1
      const touch=matchMedia('(pointer: coarse)').matches
      label('hint',level.id?'Find ten bells  ·  Hold jump to glide':touch?'Follow the crystals to the first gate':'WASD to move  ·  Drag to look  ·  Space to jump')
    }catch(e){failed(e);throw e}
    finally{busy=false}
  }
  function enter(){
    if(!preview&&gate>=0&&total>=g.requirement(gate))visit(gate)
  }
  $('enter').onclick=enter
  $('pause').onclick=()=>pause(true)
  $('resume').onclick=()=>pause(false)
  $('reset').onclick=()=>{g.spawn();pause(false)}
  $('home').onclick=()=>visit(0)
  $('home').hidden=$('map').hidden=preview
  $('debug').onclick=()=>{$('prof').hidden=!$('prof').hidden;pause(false)}
  $('sound').style.opacity='.72'
  $('sound').onclick=async()=>{
    const on=await toggle()
    $('sound').style.opacity=on?'1':'.72'
    label('sound',on?'♫':'♪')
  }
  $('map').onclick=()=>{
    const chart=$('chart')
    chart.hidden=!chart.hidden;chart.replaceChildren()
    themes.forEach((name,id)=>{
      const btn=document.createElement('button'),cost=g.requirement(id)
      btn.disabled=cost>total
      btn.textContent=name+(btn.disabled?' · '+cost+' bells':stamps.includes(id)?' ✉':'')
      btn.onclick=()=>visit(id);chart.append(btn)
    })
  }
  document.addEventListener('visibilitychange',()=>{if(document.hidden)pause(true)})
  let prevBells=-1,prevGems=-1,nextGuide=0,frames=0,sim=0,draw=0
  await visit(0)
  function guide(x,z,relay,gems){
    let nearest=Infinity,goal=''
    for(let i=0;i<level.objects.length;i++){
      const o=level.objects[i]
      if(relay){
        if(o.kind!==15||o.variant!==1)continue
      }else if(level.id){
        if(o.kind!==3||g.collected(i))continue
      }else if(o.kind!==6||total<g.requirement(o.variant))continue
      const dx=o.x-x,dz=o.z-z,d=Math.hypot(dx,dz)
      const priority=d+(!relay&&level.id&&o.variant===3&&gems<10?100:0)
      if(priority>=nearest)continue
      nearest=priority
      const dir=Math.atan2(dx,dz)-g.heading()
      const arrow='↑↖←↙↓↘→↗'[(Math.round(dir*4/Math.PI)%8+8)%8]
      const name=relay?'Finish':level.id?(['Bell','Guardian','Relay','Exchange'][o.variant]||'Bell'):themes[o.variant]
      goal=arrow+'  '+name+' · '+Math.round(d)+' m'
    }
    return goal||'Island complete · Open the sea chart'
  }
  function frame(now){
    requestAnimationFrame(frame)
    if(!$('menu').hidden||busy){last=0;return}
    const elapsed=last?now-last:16.7;last=now
    const dt=Math.min(.1,elapsed/1000)
    // Cap simulation catch-up independently of measured presentation time.
    ema+=.045*(elapsed-ema)
    if(++frames%45===0)quality=Math.max(.5,Math.min(1,quality+(ema>23?-.1:ema<17.8?.05:0)))
    const ratio=Math.min(devicePixelRatio,1.65,Math.sqrt(1600000/(innerWidth*innerHeight)))*quality
    const w=Math.round(innerWidth*ratio),h=Math.round(innerHeight*ratio)
    if(canvas.width!==w||canvas.height!==h){canvas.width=w;canvas.height=h}
    const t0=performance.now()
    input.step(g,dt)
    const time=g.seconds(),count=g.scene(w/h,quality)
    const [a,b,c,x,y,z]=g.cameraPose()
    const [bells,gems,earned,dest,note,race,timer,boss]=g.status()
    const [event,pan]=g.audioEvent()
    const weather=Math.max(0,Math.sin(time*.037+level.theme)*.65+(level.theme===11?.45:0))
    const day=.56+.44*Math.cos(time*.021+(level.theme===9?3:0))
    const t1=performance.now()
    const stats=renderer.draw({time,eye:[a,b,c],target:[x,y,z],instances,count,quality,weather,day})
    sim+=t1-t0;draw+=performance.now()-t1
    if(frames%30===0){
      if(!$('prof').hidden)label('prof',Math.round(1000/ema)+' FPS · '+ema.toFixed(1)+' ms\nSim '+(sim/30).toFixed(2)+' ms · submit '+(draw/30).toFixed(2)+' ms\n'+count+' visible · '+level.objects.length+' objects\n'+stats.draws+' draws · '+stats.triangles+' tris\n'+g.memory.buffer.byteLength/1024+' KiB WASM · '+w+' × '+h)
      sim=draw=0
    }
    if(event||frames%30===0)effect(event,pan,weather)
    gate=dest;total=earned
    if(note===5&&!stamps.includes(level.id)){
      stamps.push(level.id);save();effect(3,0,weather)
    }
    if(prevBells!==bells||prevGems!==gems){
      if(level.id===12&&!victory&&level.objects.some((o,i)=>o.kind===3&&o.variant===1&&g.collected(i))){
        victory=true;pause(true)
      }
      if(prevBells>=0||event===3||event===4)save()
      prevBells=bells;prevGems=gems
      label('bells',level.id?bells+'/10':total+'/120');label('gems',gems)
    }
    label('life','♥'.repeat(g.health())+'♡'.repeat(3-g.health()))
    if(now>=nextGuide){
      label('guide',race===1?guide(x,z,true,gems)+' · '+timer+' s':boss?'Guardian · '+'♥'.repeat(boss):guide(x,z,false,gems))
      nextGuide=now+120
    }
    const open=gate>=0&&total>=g.requirement(gate)&&!preview
    $('enter').hidden=!open
    if(open)label('enter','Enter '+themes[gate]+' →')
    const tip=gate>=0&&!open?(preview?'Gate preview':themes[gate]+' · '+g.requirement(gate)+' bells required'):
      note?['','Stomp the guardian three times','Run from the pennant by the landing','Bring 10 crystals · '+gems+'/10',level.id?'Find the little post office beyond the cove':'Restore the Sunbell · Collect 55 bells','Offshore postmark · '+stamps.length+' / 12'][note]:
      event===6?'Pennant reached':event===3?'Bell recovered!':event===5?'Ouch! Jump onto enemies':''
    if(tip){label('hint',tip);tipUntil=time+2}
    $('hint').hidden=open||time>tipUntil
  }
  requestAnimationFrame(frame)
}
start().catch(failed)
