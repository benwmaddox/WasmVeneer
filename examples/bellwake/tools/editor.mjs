import {themes,kinds,samples,maxObjects,validate,pack,unpack} from "./level.mjs"

const $ = id => document.getElementById(id)
const canvas = $("map"), ctx = canvas.getContext("2d")
const clamp = (v,a,b) => Math.min(b,Math.max(a,v))
const radians = Math.PI/180
const message = text => $("status").textContent = text
const colors = ["#fe8160","#327d51","#b2b4b3","#ffcd46","#7ff8fa","#de5877","#a396ff","#ab7347",
  "#ffb2e1","#e58b4b","#efbb76","#ef634c","#ffdf93",null,"#77cbfd","#ff94c4"]
const glyph = ["S","♠","◆","B","✦","!","◎","▬","✿","□","N","↑","⚑","","C","M"]
const defaults = [.45,1,.9,.65,.35,.65,1.5,2,.55,.8,.6,1,.6,0,4,4]
function object(kind,x,y,z) { return {kind,x,y,z,radius:defaults[kind],yaw:0,variant:0,dx:0,dz:0} }
function blank(){
  const heights=Array.from({length:samples},(_,i)=>clamp(12-Math.hypot(i%65-32,Math.floor(i/65)-32)*.65,-3,2))
  return {id:0,theme:0,name:"New island",heights,paint:Array(samples).fill(0),objects:[object(0,0,2,0)]}
}
let level=blank(), selected=-1, mode="Select", preset=object(1,0,0,0)
let drag=null, dirty=false, loading=0, pointer=null
const past=[],future=[]
const camera={angle:-18,tilt:58,zoom:1,x:0,y:0}
const tools={
  Select:"Click an object to inspect it. Drag its center to move it.",
  Place:"Choose a kind below and tap the terrain. Spawn replaces the previous start.",
  Raise:"Drag to build hills.",Lower:"Drag to cut channels.",
  Smooth:"Brush across steep slopes to soften them.",Flatten:"Drag to level ground at the first point’s height.",
  Paint:"Brush the selected material onto the ground.",
  Path:"Select a foe or moving platform, then tap or drag its destination.",
  Pan:"Drag to move the view.",Orbit:"Drag to rotate the view."
}
const fields={x:["X",-64,64],z:["Z",-64,64],y:["Base Y",-64,128],radius:["Radius",.05,16],
  yaw:["Yaw °",-360,360],variant:["Variant",0,255],dx:["Path X",-64,64],dz:["Path Z",-64,64]}
const current=()=>level.objects[selected] ?? preset
const terrainTool=()=>["Raise","Lower","Smooth","Flatten","Paint"].includes(mode)

function ground(x,z) {
  const u=clamp(x/2+32,0,64),v=clamp(z/2+32,0,64)
  const i=Math.min(63,Math.floor(u)),j=Math.min(63,Math.floor(v)),p=j*65+i
  const f=u-i,g=v-j,h=level.heights
  return f+g<=1?h[p]+f*(h[p+1]-h[p])+g*(h[p+65]-h[p]):
    h[p+66]+(1-f)*(h[p+65]-h[p+66])+(1-g)*(h[p+1]-h[p+66])
}

function snapshot(){return {level:structuredClone(level),selected}}
function remember(){
  past.push(snapshot())
  if(past.length>50)past.shift()
  future.length=0
  dirty=true
  loading++
}
function history(from,to){
  if(!from.length)return
  to.push(snapshot())
  ;({level,selected}=from.pop())
  dirty=true
  loading++
  mode="Select"
  sync()
}
$("undo").onclick=()=>history(past,future)
$("redo").onclick=()=>history(future,past)
function remove(){
  if(selected<0)return
  remember()
  level.objects.splice(selected,1)
  selected=-1
  sync()
}
$("delete").onclick=remove
$("land").onclick=()=>{const o=current();remember();o.y=ground(o.x,o.z);sync()}
window.addEventListener("keydown",e=>{
  if(e.target.matches("input,select"))return
  if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==="z"){e.preventDefault();$(e.shiftKey?"redo":"undo").click()}
  if(e.key==="Delete")remove()
  if(e.key==="Escape"){selected=-1;mode="Select";sync()}
})
function choose(name) {
  if(name==="Place" && selected>=0){preset={...current()};selected=-1}
  mode=name
  sync()
}
for(const name of Object.keys(tools)){
  const b=document.createElement("button")
  b.textContent=name
  b.onclick=()=>choose(name)
  $("tools").append(b)
}
for(const id of ["world","theme"])themes.forEach((name,i)=>$(id).add(new Option(i+" · "+name,i)))
kinds.forEach((name,i)=>{if(name)$("kind").add(new Option(name,i))})
$("kind").onchange=()=>{
  if(selected>=0)remember()
  const kind=Number($("kind").value),o=current()
  Object.assign(o,object(kind,o.x,o.y,o.z))
  sync()
}
for(const [key,[title,min,max]] of Object.entries(fields)){
  const label=document.createElement("label"),input=document.createElement("input")
  label.textContent=title
  Object.assign(input,{id:key,type:"number",min,max,step:key==="variant"?"1":"any"})
  input.onchange=()=>{
    if(!input.value || !input.checkValidity()){message("Check "+title+" bounds");sync();return}
    if(selected>=0)remember()
    current()[key]=Number(input.value)*(key==="yaw"?radians:1)
    sync()
  }
  label.append(input)
  $("fields").append(label)
}
$("name").onchange=()=>{remember();level.name=$("name").value.trim()||"New island";sync()}
$("slot").onchange=()=>{remember();level.id=clamp(Math.round(Number($("slot").value)),0,12);sync()}
$("theme").onchange=()=>{remember();level.theme=Number($("theme").value);sync()}
$("size").oninput=$("power").oninput=()=>{$("brushSize").value=$("size").value+" m";$("brushPower").value=$("power").value}
$("size").oninput()
$("panel").onclick=$("close").onclick=()=>document.querySelector("aside").classList.toggle("shown")
function sync(){
  $("name").value=level.name
  $("slot").value=level.id
  $("theme").value=level.theme
  $("undo").disabled=!past.length
  $("redo").disabled=!future.length
  for(const b of $("tools").children)b.setAttribute("aria-pressed",b.textContent===mode)
  $("help").textContent=tools[mode]
  $("brush").hidden=!terrainTool()
  $("powerLabel").hidden=mode==="Paint"
  $("paintLabel").hidden=mode!=="Paint"
  $("object").hidden=selected<0&&mode!=="Place"
  const o=current()
  $("kind").value=o.kind
  $("objectTitle").textContent=selected<0?"Place object":"Object "+(selected+1)
  $("land").disabled=$("delete").disabled=selected<0
  for(const key of Object.keys(fields)){
    $(key).value=+((key==="yaw"?o.yaw/radians:o[key]).toFixed(4))
    $(key).parentElement.hidden=(selected<0&&["x","y","z"].includes(key))||
      (["dx","dz"].includes(key)&&![5,7].includes(o.kind))
  }
  $("variant").max=o.kind===6?12:255
  $("kindHelp").textContent=({3:"Bell variant 0 is free, 1 guarded, 2 for a relay win, 3 for ten crystals.",5:"Foe variants 0–29. Boss variants start at 30.",6:"Variant selects the destination island (0–12).",
    7:"Set the base height, then use Path to set the far end.",14:"Radius controls the camera zone. Set its heading with Yaw.",
    15:"Variant 0 starts an 18-second relay. Variant 1 marks the finish."})[o.kind]||"Radius sets the footprint in metres."
  $("stats").textContent=level.objects.length+" / "+maxObjects+" objects · "+mode
  draw()
}

let width,height,scale,cos,sin,up,depth,queued=false
function draw(){
  if(queued)return
  queued=true
  requestAnimationFrame(render)
}
function project(x,y,z){
  return [width/2+camera.x+scale*(x*cos+z*sin),height/2+camera.y+scale*((z*cos-x*sin)*depth-y*up)]
}
function plane(x,y,h){
  const a=(x-width/2-camera.x)/scale,b=((y-height/2-camera.y)/scale+h*up)/depth
  return [clamp(a*cos-b*sin,-64,64),clamp(a*sin+b*cos,-64,64)]
}
function pick(x,y){
  let h=0
  for(let i=0;i<6;i++){const [u,v]=plane(x,y,h);h=ground(u,v)}
  return plane(x,y,h)
}
function visible(o){return $("plants").checked||![1,8].includes(o.kind)}
$("plants").onchange=draw
function nearest(x,y){
  let best=-1,limit=15
  level.objects.forEach((o,i)=>{
    if(!visible(o)&&i!==selected)return
    const [a,b]=project(o.x,o.y,o.z),d=Math.hypot(a-x,b-y)
    if(d<limit){limit=d;best=i}
  })
  return best
}
function ring(x,y,z,r,c){
  const [a,b]=project(x,y,z)
  ctx.beginPath()
  ctx.ellipse(a,b,r*scale,r*scale*depth,0,0,2*Math.PI)
  ctx.strokeStyle=c
  ctx.stroke()
}
function render(){
  queued=false
  width=canvas.clientWidth;height=canvas.clientHeight
  const ratio=Math.min(2,devicePixelRatio)
  if(!width||!height)return
  if(canvas.width!==Math.round(width*ratio)||canvas.height!==Math.round(height*ratio)){
    canvas.width=Math.round(width*ratio);canvas.height=Math.round(height*ratio)
  }
  ctx.setTransform(ratio,0,0,ratio,0,0)
  scale=Math.min(width,height)*camera.zoom/162
  cos=Math.cos(camera.angle*radians);sin=Math.sin(camera.angle*radians)
  up=Math.cos(camera.tilt*radians);depth=Math.sin(camera.tilt*radians)
  ctx.fillStyle="#0a303f";ctx.fillRect(0,0,width,height)
  const grid=level.heights.map((h,i)=>project((i%65)*2-64,h,Math.floor(i/65)*2-64))
  const h=level.heights
  const hue=[116,96,42,193,151,19,137,164,26,255,187,204,52][level.theme]
  ctx.lineWidth=.7
  const rows=cos>0?0:63, cols=sin<0?0:63
  for(let j=0;j<64;j++)for(let i=0;i<64;i++){
    const p=Math.abs(rows-j)*65+Math.abs(cols-i)
    const l=clamp(42+h[p]*1.3+5*(h[p]-h[p+1])+4*(h[p]-h[p+65]),23,80)
    const style=["hsl("+hue+" 40% "+l+"%)","hsl(105 51% "+l+"%)","hsl(44 70% "+(l+18)+"%)","hsl(220 12% "+l+"%)","hsl(27 41% "+(l+10)+"%)"]
    ctx.fillStyle=h[p]<0?"hsl(194 68% "+clamp(36+h[p]*4,18,40)+"%)":style[level.paint[p]]
    ctx.beginPath()
    ctx.moveTo(...grid[p]);ctx.lineTo(...grid[p+1]);ctx.lineTo(...grid[p+66]);ctx.lineTo(...grid[p+65])
    ctx.closePath()
    ctx.fill()
    ctx.strokeStyle=scale>5?"#06242a32":ctx.fillStyle
    ctx.stroke()
  }
  ctx.font="bold 11px system-ui"
  ctx.textAlign="center";ctx.textBaseline="middle"
  function marker(o,active){
    const [a,b]=project(o.x,o.y,o.z)
    if(!active&&o.kind===8&&scale<10){
      ctx.fillStyle="#ffca94";ctx.fillRect(a-1,b-1,2,2);return
    }
    const r=active?10:clamp(o.radius*scale,4,8),color=active?"#fff":colors[o.kind]
    ctx.lineWidth=active?2:1
    if(active||o.radius*scale>r||o.kind>=14)ring(o.x,o.y,o.z,o.radius,color)
    if(o.dx||o.dz){
      const end=project(o.x+o.dx,o.y,o.z+o.dz)
      ctx.setLineDash([5,4]);ctx.strokeStyle=color
      ctx.beginPath();ctx.moveTo(a,b);ctx.lineTo(...end);ctx.stroke()
      ring(o.x+o.dx,o.y,o.z+o.dz,o.radius,color)
      ctx.setLineDash([])
    }
    if(active||o.kind===14||o.kind===0){
      ctx.strokeStyle=color;ctx.beginPath();ctx.moveTo(a,b)
      ctx.lineTo(...project(o.x+Math.sin(o.yaw)*(o.radius+3),o.y,o.z+Math.cos(o.yaw)*(o.radius+3)));ctx.stroke()
    }
    ctx.beginPath();ctx.arc(a,b,r,0,Math.PI*2);ctx.fillStyle=color;ctx.fill()
    ctx.strokeStyle="#112633";ctx.stroke()
    if(r>=6||o.kind===0){ctx.fillStyle="#102531";ctx.fillText(glyph[o.kind],a,b)}
  }
  for(const scenery of [true,false])level.objects.forEach((o,i)=>{
    if(i!==selected&&visible(o)&&([1,2,8].includes(o.kind)===scenery))marker(o,false)
  })
  if(selected>=0)marker(current(),true)
  if(pointer&&terrainTool()){
    const [x,z]=pointer;ring(x,ground(x,z),z,Number($("size").value),"white")
  }
}
function view(){
  $("angle").value=camera.angle;$("tilt").value=camera.tilt;draw()
}
$("fit").onclick=()=>{Object.assign(camera,{zoom:1,x:0,y:0});view()}
$("orbit").onclick=()=>{camera.angle=-18;camera.tilt=52;view()}
$("flat").onclick=()=>{camera.angle=0;camera.tilt=90;view()}
$("angle").oninput=$("tilt").oninput=()=>{camera.angle=+$("angle").value;camera.tilt=+$("tilt").value;draw()}
function zoom(factor,x=width/2,y=height/2){
  const next=clamp(camera.zoom*factor,.3,10)
  camera.x+=(x-width/2-camera.x)*(1-next/camera.zoom)
  camera.y+=(y-height/2-camera.y)*(1-next/camera.zoom)
  camera.zoom=next;view()
}
$("in").onclick=()=>zoom(1.25)
$("out").onclick=()=>zoom(.8)
canvas.onwheel=e=>{e.preventDefault();zoom(Math.exp(-e.deltaY*.001),e.offsetX,e.offsetY)}
canvas.oncontextmenu=e=>e.preventDefault()
new ResizeObserver(draw).observe(canvas)

function dab(x,z){
  const r=Number($("size").value),strength=Number($("power").value)
  const h=level.heights, original=mode==="Smooth"?h.slice():h
  const shifts=$("follow").checked&&mode!=="Paint"?level.objects.map(o=>o.y-ground(o.x,o.z)):[]
  for(let v=Math.max(-64,2*Math.ceil((z-r)/2));v<=Math.min(64,z+r);v+=2){
    for(let u=Math.max(-64,2*Math.ceil((x-r)/2));u<=Math.min(64,x+r);u+=2){
      const d=Math.hypot(u-x,v-z)/r
      if(d>=1)continue
      const index=(v/2+32)*65+(u/2+32)
      if(mode==="Paint"){level.paint[index]=$("paint").selectedIndex;continue}
      const amount=strength*(1-d*d)**2
      let delta=mode==="Raise"?amount:-amount
      if(mode==="Flatten")delta=(drag.h-h[index])*Math.min(1,amount)
      if(mode==="Smooth"){
        const neighbors=[u>-64?index-1:index,u<64?index+1:index,v>-64?index-65:index,v<64?index+65:index]
        const average=neighbors.reduce((a,i)=>a+original[i],0)/4
        delta=(average-h[index])*Math.min(1,amount)
      }
      h[index]=clamp(h[index]+delta,-64,128)
    }
  }
  shifts.forEach((gap,i)=>{
    const o=level.objects[i]
    if(Math.abs(gap)<.1)o.y=clamp(ground(o.x,o.z)+gap,-64,128)
  })
}
canvas.onpointerdown=e=>{
  if(drag)return
  const a=e.offsetX,b=e.offsetY,[x,z]=pick(a,b)
  canvas.setPointerCapture(e.pointerId)
  const action=e.button===2?"Orbit":e.button===1?"Pan":mode
  drag={id:e.pointerId,a,b,h:ground(x,z),x,z,action}
  if(action==="Select"){
    selected=nearest(a,b)
    if(selected>=0)drag.h=current().y
  }else if(action==="Place"){
    if(level.objects.length>=maxObjects){drag=null;message("Island is full");return}
    remember()
    if(preset.kind===0)level.objects=level.objects.filter(o=>o.kind!==0)
    if([1,8].includes(preset.kind))$("plants").checked=true
    level.objects.push({...preset,x,z,y:drag.h})
    message("Placed "+kinds[preset.kind])
  }else if(action==="Path"){
    if(selected<0||![5,7].includes(current().kind)){
      selected=nearest(a,b)
      if(selected<0||![5,7].includes(current().kind))message("Select a foe or platform first")
      else message("Tap a destination")
      drag=null
    }else{remember();setEnd(x,z)}
  }else if(terrainTool()&&action===mode){
    remember()
    dab(x,z)
  }
  sync()
}
function setEnd(x,z){
  const o=current()
  o.dx=clamp(x-o.x,-64,64);o.dz=clamp(z-o.z,-64,64)
}
canvas.onpointermove=e=>{
  if(drag&&e.pointerId!==drag.id)return
  const a=e.offsetX,b=e.offsetY,[x,z]=drag?plane(a,b,drag.h):pick(a,b)
  $("coords").textContent="X "+x.toFixed(1)+"  ·  Y "+ground(x,z).toFixed(1)+"  ·  Z "+z.toFixed(1)
  pointer=[x,z]
  if(!drag){if(terrainTool())draw();return}
  const dx=a-drag.a,dy=b-drag.b
  if(drag.action==="Pan"){camera.x+=dx;camera.y+=dy;view()}
  else if(drag.action==="Orbit"){
    camera.angle=(camera.angle+dx*.55+540)%360-180
    camera.tilt=clamp(camera.tilt+dy*.35,20,90);view()
  }else if(drag.action==="Select"&&selected>=0){
    if(!drag.moved){remember();drag.moved=true}
    const o=current(),gap=o.y-ground(o.x,o.z)
    o.x=x;o.z=z;o.y=clamp(ground(x,z)+gap,-64,128)
    sync()
  }else if(drag.action==="Path"&&selected>=0){setEnd(x,z);sync()}
  else if(terrainTool()&&drag.action===mode){
    const distance=Math.hypot(x-drag.x,z-drag.z)
    if(distance<.35)return
    const n=Math.ceil(distance/Math.min(1.5,Number($("size").value)/3))
    for(let i=1;i<=n;i++)dab(drag.x+(x-drag.x)*i/n,drag.z+(z-drag.z)*i/n)
    drag.x=x;drag.z=z;draw()
  }
  drag.a=a;drag.b=b
}
canvas.onlostpointercapture=e=>{if(drag?.id===e.pointerId){drag=null;sync()}}
canvas.onpointerleave=()=>{pointer=null;draw()}

function loadLevel(data,initial=false){
  validate(data)
  if(!initial)remember()
  level=data;selected=-1;mode="Select";dirty=false
  $("world").value=level.id
  $("fit").click();sync();message(level.name+" loaded")
}
function guard(fn){
  return async()=>{try{await fn()}catch(error){message(error.message)}}
}
function discard(){return !dirty||confirm("Replace unsaved changes? You can still undo this action.")}
async function loadWorld(initial=false){
  if(!initial&&!discard())return
  const ticket=++loading
  const response=await fetch("../worlds/"+$("world").value+".bw")
  if(ticket!==loading)return
  if(!response.ok)throw Error("Build the game worlds first, or import a JSON or BW file")
  const data=unpack(await response.arrayBuffer())
  if(ticket===loading)loadLevel(data,initial)
}
$("load").onclick=guard(()=>loadWorld())
$("new").onclick=()=>{if(discard())loadLevel(blank())}
$("import").onclick=()=>$("file").click()
$("file").onchange=guard(async()=>{
  const file=$("file").files[0];$("file").value=""
  if(!file||!discard())return
  if(file.size>3000000)throw Error("Level file too large")
  const id=++loading
  const data=file.name.toLowerCase().endsWith(".bw")?unpack(await file.arrayBuffer()):JSON.parse(await file.text())
  if(id===loading)loadLevel(data)
})
for(const type of ["json","bw"])$(type).onclick=guard(()=>{
  validate(level)
  const bytes=type==="json"?JSON.stringify(level):pack(level)
  const url=URL.createObjectURL(new Blob([bytes]))
  const a=document.createElement("a")
  a.href=url;a.download=level.id+"."+type;a.click()
  setTimeout(()=>URL.revokeObjectURL(url),30000)
  dirty=false
  message("Exported "+a.download)
})
$("test").onclick=guard(()=>{
  validate(level)
  localStorage.setItem("bellwake.preview",JSON.stringify(level))
  window.open("../index.html?preview","_blank","noopener")
  message("Playtest opened in a new tab")
})
window.addEventListener("beforeunload",e=>{if(dirty){e.preventDefault();e.returnValue=""}})
sync();view()
guard(()=>loadWorld(true))()
