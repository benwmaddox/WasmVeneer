const $=s=>document.querySelector(s), canvas=$('canvas'), dialog=$('dialog')
const gl=canvas.getContext('webgl2',{antialias:false,alpha:false})
if(!gl){$('#hint').textContent='WebGL 2 is required. Please enable hardware acceleration.';throw Error('WebGL 2 unavailable')}
const {instance:{exports:g}}=await WebAssembly.instantiate(Uint8Array.from(atob('WASM_DATA'),c=>c.charCodeAt(0)))
const program=gl.createProgram()
for(const [type,source] of [[gl.VERTEX_SHADER,VERTEX_SOURCE],[gl.FRAGMENT_SHADER,FRAGMENT_SOURCE]]){
 const shader=gl.createShader(type)
 gl.shaderSource(shader,source);gl.compileShader(shader)
 if(!gl.getShaderParameter(shader,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(shader))
 gl.attachShader(program,shader)
}
gl.linkProgram(program)
if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program))
gl.useProgram(program)
const u={}
for(const name of 'time aspect swim kind pass eye look right up player range'.split(' '))u[name]=gl.getUniformLocation(program,name)
const buffer=()=>{const b=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,b);return b}
const models=[]
const poses=buffer(),data=new Float32Array(g.memory.buffer,g.poses(),24*256*8),counts=new Int32Array(g.memory.buffer,g.counts(),24)
gl.bufferData(gl.ARRAY_BUFFER,data.byteLength,gl.DYNAMIC_DRAW)
function attr(i,n,type,unit,stride,offset){
 gl.enableVertexAttribArray(i);gl.vertexAttribPointer(i,n,type,unit,stride,offset)
}
for(let i=0;i<22;i++){
 const n=g.mesh(i),vao=gl.createVertexArray()
 gl.bindVertexArray(vao);buffer()
 gl.bufferData(gl.ARRAY_BUFFER,new Uint8Array(g.memory.buffer,g.modelBase(),n*16),gl.STATIC_DRAW)
 attr(0,3,gl.FLOAT,false,16,0);attr(1,4,gl.UNSIGNED_BYTE,true,16,12)
 gl.bindBuffer(gl.ARRAY_BUFFER,poses)
 for(let j=0;j<2;j++){attr(2+j,4,gl.FLOAT,false,32,i*8192+j*16);gl.vertexAttribDivisor(2+j,1)}
 models.push({vao,n})
}
gl.enable(gl.DEPTH_TEST);gl.depthFunc(gl.LEQUAL)
function draw(i){
 if(!counts[i])return
 const {vao,n}=models[i]
 gl.bindVertexArray(vao);gl.uniform1i(u.kind,i)
 gl.drawArraysInstanced(i===21?gl.POINTS:gl.TRIANGLES,0,n,counts[i])
}
const tex=gl.createTexture(),fb=gl.createFramebuffer()
gl.bindTexture(gl.TEXTURE_2D,tex)
gl.texStorage2D(gl.TEXTURE_2D,1,gl.DEPTH_COMPONENT24,2048,2048)
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_MODE,gl.COMPARE_REF_TO_TEXTURE)
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.LINEAR)
gl.bindFramebuffer(gl.FRAMEBUFFER,fb)
gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.TEXTURE_2D,tex,0)
gl.bindTexture(gl.TEXTURE_2D,null)
g.init()
function upload(){
 gl.bindBuffer(gl.ARRAY_BUFFER,poses)
 gl.bufferSubData(gl.ARRAY_BUFFER,0,data)
}
g.scene(100,1);upload()
gl.uniform1i(u.pass,1);gl.viewport(0,0,2048,2048);gl.clear(gl.DEPTH_BUFFER_BIT)
for(let i=7;i<=18;i++)draw(i)
gl.bindFramebuffer(gl.FRAMEBUFFER,null);gl.bindTexture(gl.TEXTURE_2D,tex)
gl.uniform1i(u.pass,0)
let boom=1,showFish=true
let quality=innerWidth<800?.82:1,last=0,frames=0,sample=0
let mode=0,turn=0,tilt=0,cruise=false,drag=null,press=0,lastTap=0,muted=true
const keys=new Set(), touches=new Set()
function clearInput(){keys.clear();touches.clear();press=0;drag=null;cruise=false;turn=tilt=0}
function menu(){clearInput();dialog.showModal()}
$('#menu').onclick=$('#mode').onclick=menu
$('#close').onclick=()=>dialog.close()
dialog.oncancel=e=>{if(g.outcome())e.preventDefault()}
const modes=['Free swim','Pearl hunt','Open water']
for(const btn of document.querySelectorAll('[data-mode]'))btn.onclick=()=>{
 mode=Number(btn.dataset.mode);g.restart(mode);dialog.close()
 $('#mode').textContent=modes[mode]+' ⌄';$('#mission').hidden=!mode
 $('#title').textContent='Choose your dive';$('#close').hidden=false
}
function hide(){ $('main').hidden=!$('main').hidden }
addEventListener('keydown',e=>{
 if(dialog.open)return
 if(e.code==='KeyH'&&!e.repeat)hide()
 if(e.code==='Escape')menu()
 keys.add(e.code)
})
addEventListener('keyup',e=>keys.delete(e.code))
addEventListener('blur',clearInput)
for(const [id,value] of [['#swim',1],['#boost',2]]){
 const b=$(id)
 b.onpointerdown=e=>{b.setPointerCapture(e.pointerId);press=value}
 b.onlostpointercapture=()=>{if(press===value)press=0}
 b.oncontextmenu=e=>e.preventDefault()
}
canvas.onpointerdown=e=>{
 canvas.setPointerCapture(e.pointerId);touches.add(e.pointerId)
 if(touches.size===2){hide();drag=null;return}
 drag={id:e.pointerId,x:e.clientX,y:e.clientY,moved:0}
}
canvas.onpointermove=e=>{
 if(drag?.id!==e.pointerId)return
 const dx=e.clientX-drag.x,dy=e.clientY-drag.y
 drag.moved+=Math.abs(dx)+Math.abs(dy)
 turn+=dx*3.3/innerWidth;tilt-=dy*2.2/innerHeight
 drag.x=e.clientX;drag.y=e.clientY
}
canvas.onlostpointercapture=e=>{
 touches.delete(e.pointerId)
 if(drag?.id!==e.pointerId)return
 if(drag.moved<7){
   if(performance.now()-lastTap<330)cruise=!cruise
   lastTap=performance.now()
 }
 drag=null
}
// Procedural ocean ambience. Independent filtered noise beds and sparse bubbles.
let ac,master,surge
function audioOn(){
 ac=new AudioContext()
 master=ac.createGain();master.gain.value=0;master.connect(ac.destination)
 for(let i=0;i<2;i++){
   const src=ac.createBufferSource(),buf=ac.createBuffer(2,ac.sampleRate*(7+i*2),ac.sampleRate)
   for(let c=0;c<2;c++){
     const samples=buf.getChannelData(c)
     for(let j=0;j<samples.length;j++)samples[j]=Math.random()*2-1
   }
   const f=ac.createBiquadFilter(),gain=ac.createGain()
   f.type='lowpass';f.frequency.value=i?730:155;gain.gain.value=i?.12:.68
   if(i)surge=gain
   src.buffer=buf;src.loop=true;src.connect(f).connect(gain).connect(master);src.start()
 }
 setInterval(()=>{
   if(muted||document.hidden||Math.random()>.28)return
   const osc=ac.createOscillator(),gain=ac.createGain(),t=ac.currentTime,f=350+Math.random()*840
   osc.frequency.setValueAtTime(f,t);osc.frequency.exponentialRampToValueAtTime(f*1.67,t+.095)
   gain.gain.setValueAtTime(0,t);gain.gain.linearRampToValueAtTime(.016,t+.005);gain.gain.exponentialRampToValueAtTime(.00001,t+.11)
   osc.connect(gain).connect(master);osc.start();osc.stop(t+.12)
 },330)
}
$('#sound').onclick=()=>{
 if(!ac)audioOn()
 ac.resume();muted=!muted
 master.gain.setTargetAtTime(muted?0:.72,ac.currentTime,.2)
 $('#waves').setAttribute('d',muted?'M16 9l6 6m0-6-6 6':'M16 8q4 4 0 8M19 5q7 7 0 14')
 $('#sound').classList.toggle('on',!muted)
}
document.onvisibilitychange=()=>{
 clearInput();last=0
 if(ac)document.hidden?ac.suspend():ac.resume()
}
function label(id,s){const el=$(id);if(el.textContent!==s)el.textContent=s}
function frame(now){
 requestAnimationFrame(frame)
 if(document.hidden||dialog.open){last=0;return}
 const dt=last?Math.min(.09,(now-last)/1000):0;last=now
 if(!frames)sample=now
 if(++frames===45){
   const ms=(now-sample)/44
   quality=Math.max(.53,Math.min(1.24,quality*(ms>29?.87:ms<19?1.06:1)))
   frames=0
 }
 const key=k=>Number(keys.has(k))
 const dash=press===2||key('ShiftLeft')||key('ShiftRight')
 g.update(dt,turn+dt*1.65*(key('ArrowRight')-key('ArrowLeft')+key('KeyD')-key('KeyA')),
 tilt+dt*1.2*(key('ArrowUp')-key('ArrowDown')),Number(Boolean(press||dash||cruise||key('KeyW')||key('Space'))),dash)
 turn=tilt=0
 const yaw=g.heading(),pitch=g.elevation(),s=Math.sin(yaw),c=Math.cos(yaw),a=Math.sin(pitch),b=Math.cos(pitch)
 const x=g.x(),y=g.y(),z=g.z(),t=g.clock()
 const radius=quality<.86?12:19
 g.scene(radius,innerWidth/innerHeight)
 if(mode===2)data[5*2048+4]=Math.atan2(-g.dx(),-g.dz())
 upload()
 const ratio=Math.min(devicePixelRatio,quality*Math.min(1.45,1280/Math.max(innerWidth,innerHeight)))
 const w=Math.round(innerWidth*ratio),h=Math.round(innerHeight*ratio)
 if(canvas.width!==w||canvas.height!==h){canvas.width=w;canvas.height=h}
 gl.viewport(0,0,w,h)
 gl.uniform1f(u.time,t);gl.uniform1f(u.aspect,w/h);gl.uniform1f(u.range,radius);gl.uniform1f(u.swim,g.velocity())
 const back=w<h?3.25:2.78
 const dx=-s*(back*b+.54*a),dy=-back*a+.54*b,dz=-c*(back*b+.54*a)
 // Retract immediately, ease back out. Switch to the fish's view in tight spaces.
 boom=Math.min(g.camera(dx,dy,dz),boom+dt*1.4)
 showFish=boom*back>(showFish?1.08:1.38)
 gl.uniform3f(u.player,x,y,z)
 gl.uniform3f(u.eye,x+dx*boom,y+dy*boom,z+dz*boom)
 gl.uniform3f(u.look,s*b,a,c*b);gl.uniform3f(u.up,-s*a,b,-c*a);gl.uniform3f(u.right,c,0,-s)
 gl.clear(gl.DEPTH_BUFFER_BIT)
 if(showFish)draw(0)
 for(let i=1;i<=20;i++)draw(i)
 gl.uniform1i(u.kind,22);gl.drawArrays(gl.TRIANGLES,0,3)
 gl.enable(gl.BLEND);gl.blendFunc(gl.SRC_ALPHA,gl.ONE_MINUS_SRC_ALPHA);draw(21);gl.disable(gl.BLEND)
 label('#depth',(14-y).toFixed(1)+' m')
 label('#zone',x<-13?'Kelp forest':z>15?'Sunlit canyon':z< -9?'Manta basin':x>12?'Blue shelf':'Coral gardens')
 $('#hint').hidden=g.elapsed()>10||g.velocity()>.3
 if(Math.hypot(x,z)>33){label('#hint','Reef edge · Turn back toward the lagoon');$('#hint').hidden=false}
 else label('#hint','Drag to look around · Hold Swim to move')
 $('#swim').classList.toggle('on',cruise)
 label('#swim',cruise?'Cruising':'Swim')
 $('#meter').style.transform='scaleX('+g.stamina()+')'
 if(ac&&!muted)surge.gain.setTargetAtTime(.09+.035*Math.sin(t*.73)+g.velocity()*.05,ac.currentTime,.22)
 if(mode){
   label('#goal',mode===1?g.collected()+' / 6 pearls':Math.ceil(60-g.elapsed())+'s · '+Math.max(0,Math.round(g.life()*100))+'% life')
   $('#arrow').style.transform='rotate('+(Math.atan2(g.dx(),g.dz())-yaw)+'rad)'
   label('#dist',(mode===2?'Shark ':'')+g.distance().toFixed(1)+' m'+(g.dy()>1?' · Up':g.dy()< -1?' · Down':''))
 }
 if(g.outcome()){
   $('#title').textContent=g.outcome()<0?'Caught by the shark':mode===1?'Six pearls found':'Safe at last'
   $('#close').hidden=true;menu()
 }
}
requestAnimationFrame(frame)
