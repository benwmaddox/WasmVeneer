export function controls(canvas,toggle,enter){
  const keys=new Set(), stick=document.querySelector('#stick'), knob=document.querySelector('#knob')
  let pad=null,look=null,x=0,z=0,turn=0,tilt=0,pressed=false
  const clear=()=>{
    keys.clear()
    pad=look=null
    turn=tilt=x=z=0
    pressed=false
    knob.style.transform=''
  }
  window.addEventListener('blur',clear)
  window.addEventListener('keydown',e=>{
    if(e.code==='Escape'&&!e.repeat)toggle()
    if(!document.querySelector('#menu').hidden)return
    if(e.code==='KeyE'&&!e.repeat)enter()
    if(e.code==='Space'){
      e.preventDefault()
      if(!e.repeat)pressed=true
    }
    keys.add(e.code)
  })
  window.addEventListener('keyup',e=>keys.delete(e.code))
  function bind(el,start,move,end){
    el.onpointerdown=e=>{
      if(e.button!==0)return
      el.setPointerCapture(e.pointerId)
      start(e)
    }
    el.onpointermove=move
    el.onlostpointercapture=end
  }
  bind(canvas,e=>look=e,e=>{
    if(look?.pointerId!==e.pointerId)return
    turn+=(e.clientX-look.clientX)*4/innerWidth
    tilt+=(e.clientY-look.clientY)*2/innerHeight
    look=e
  },e=>{if(e.pointerId===look?.pointerId)look=null})
  function aim(e){
    if(e.pointerId!==pad)return
    const b=stick.getBoundingClientRect()
    const dx=e.clientX-b.left-b.width/2,dz=b.top+b.height/2-e.clientY
    const n=Math.max(36,Math.hypot(dx,dz))
    x=-dx/n;z=dz/n
    knob.style.transform='translate('+-x*34+'px,'+-z*34+'px)'
  }
  bind(stick,e=>{pad=e.pointerId;aim(e)},aim,e=>{
    if(e.pointerId!==pad)return
    x=z=0;pad=null;knob.style.transform=''
  })
  for(const name of ['jump','slide']){
    const button=document.querySelector('#'+name)
    bind(button,()=>{keys.add(name);if(name==='jump')pressed=true},null,()=>keys.delete(name))
  }
  const down=(...names)=>names.some(n=>keys.has(n))
  return {clear,step(g,dt){
    const a=x+down('KeyA','ArrowLeft')-down('KeyD','ArrowRight')
    const b=z+down('KeyW','ArrowUp')-down('KeyS','ArrowDown')
    turn+=dt*2.2*(down('KeyQ')-down('KeyR'))
    g.update(dt,Math.atan2(a,b),Math.min(1,Math.hypot(a,b)),turn,tilt,pressed,down('Space','jump'),down('ShiftLeft','ShiftRight','slide'))
    pressed=false;turn=tilt=0
  }}
}
