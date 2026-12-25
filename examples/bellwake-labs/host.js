import {createRenderer} from '../bellwake/renderer.js'
import {effects} from './effects.js'
import {controls} from './controls.js'
import {course} from './courses.mjs'
import {tuning} from './tuning.js'

const $=id=>document.getElementById(id)
function text(id,value){
  if($(id).textContent!==value)$(id).textContent=value
}
const modes=['Run','Jump','Swim','Glide','Slide','Double','Long jump','Wall kick','Ledge','Sprint']
async function start(){
  const bytes=globalThis.labWasm?Uint8Array.from(atob(globalThis.labWasm),c=>c.charCodeAt(0)):
    await (await fetch('./labs.wasm')).arrayBuffer()
  const {instance}=await WebAssembly.instantiate(bytes)
  const g=instance.exports,canvas=document.querySelector('canvas')
  const renderer=createRenderer(canvas,effects), tune=tuning(g)
  const poses=new Float32Array(g.memory.buffer,g.instances(),2113*8)
  const input=controls(canvas,command)
  let lab=-1,level,index=0,station,peak=0,highest=0,last=0,quality=1,frameTime=17,frames=0
  let lastHeight=0,base=0,air=false,tuck=0,prevYaw=0,turnRate=0,grip=0
  function load(id,n){
    input.clear()
    if(id!==lab){
      lab=id;level=course(id,n)
      level.heights=Float32Array.from(level.heights)
      new Float32Array(g.memory.buffer,g.terrain(),4225).set(level.heights)
      renderer.load(level)
      $('stations').replaceChildren(...level.stations.map((s,i)=>new Option('0'+(i+1)+'  /  '+s.name,i)))
      $('movement').classList.toggle('active',!lab)
      $('camera').classList.toggle('active',!!lab)
      text('unit1',lab?'Distance':'Peak jump');text('unit2',lab?'Pitch':'Top speed')
      tune.select(lab)
    }
    index=(n+level.stations.length)%level.stations.length
    station=level.stations[index]
    $('stations').value=index
    text('help',station.hint)
    g.begin(level.id,120)
    for(const o of level.objects){
      if(o.kind===0)continue
      g.add(o.kind,o.x,o.y,o.z,o.radius,o.yaw,o.variant,o.dx,o.dz,false)
    }
    g.add(0,station.x,station.y??g.ground(station.x,station.z),station.z,.45,station.yaw,0,0,0,false)
    g.spawn();g.resetMovement();g.resetCamera()
    lastHeight=base=g.position()[1];highest=peak=last=tuck=turnRate=0
    prevYaw=g.heading();air=false
  }
  function command(name){
    switch(name){
      case 'camera':case 'movement':load(Number(name==='camera'),0);break
      case 'restart':load(lab,index);break
      case 'next':case 'prev':load(lab,index+(name==='next'?1:-1));break
      case 'center':g.recenter();break
      case 'swap':tune.swap();break
      case 'tune':case 'close':
        $('panel').hidden=name==='close'||!$('panel').hidden
        $('tune').classList.toggle('active',!$('panel').hidden)
        break
    }
  }
  for(const id of ['movement','camera','restart','next','prev','center','tune','close']){
    $(id).onclick=()=>command(id)
  }
  $('stations').onchange=e=>{load(lab,Number(e.target.value));e.target.blur()}
  document.addEventListener('visibilitychange',()=>last=0)
  load(location.hash==='#camera'?1:0,0)
  function frame(now){
    const ms=last?now-last:16.67;last=now
    frameTime+=(ms-frameTime)*.05
    const dt=Math.min(ms*.001,.1)*tune.rate
    if(++frames%30===0)quality=Math.max(.5,Math.min(1,quality+(frameTime>24?-.1:frameTime<17.5?.05:0)))
    const ratio=Math.min(devicePixelRatio,1.6,Math.sqrt(1500000/(innerWidth*innerHeight)))*quality
    const w=Math.round(innerWidth*ratio),h=Math.round(innerHeight*ratio)
    if(canvas.width!==w||canvas.height!==h){canvas.width=w;canvas.height=h}
    grip=input.step(g,dt)
    const [speed,vertical,state]=g.motion(),[distance,yaw,pitch]=g.cameraStats()
    const [a,b,c,x,y,z]=g.cameraPose()
    const count=g.scene(w/h,quality)
    tuck+=((state===4?1:state===8?-1:0)-tuck)*(1-Math.exp(-16*dt))
    for(let i=0;i<count*8;i+=8)if(poses[i]===0){poses[i+7]=tuck;break}
    renderer.draw({time:g.seconds(),eye:[a,b,c],target:[x,y,z],instances:poses,count,quality,weather:.04,day:1})
    const height=g.position()[1],inAir=[1,3,5,6,7,8].includes(state)
    if(inAir&&!air){base=lastHeight;highest=0}
    if(inAir)highest=Math.max(highest,height-base)
    air=inAir;lastHeight=height;peak=Math.max(peak,speed)
    turnRate=Math.abs(Math.atan2(Math.sin(yaw-prevYaw),Math.cos(yaw-prevYaw)))*180/Math.PI/Math.max(.001,dt)
    prevYaw=yaw
    text('mode',state===0&&speed<.12?'Idle':state===0&&grip<=.45?'Walk':modes[state])
    text('speed',speed.toFixed(1)+' m/s')
    text('stat1',(lab?distance:highest).toFixed(2)+' m')
    text('stat2',lab?Math.round(pitch*180/Math.PI)+'°':peak.toFixed(1)+' m/s')
    if(!$('panel').hidden)text('readout',tune.slot+'  ·  '+(lab?Math.round(turnRate)+'°/s turn':vertical.toFixed(1)+' m/s vertical')+'  ·  '+Math.round(1000/frameTime)+' FPS')
    $('status').hidden=true
    requestAnimationFrame(frame)
  }
  requestAnimationFrame(frame)
}
start().catch(e=>{text('status',e.message);console.error(e)})
