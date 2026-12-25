export function controls(canvas,command){
  const get=id=>document.getElementById(id)
  const stick=get('stick'), knob=stick.firstElementChild,keys=new Set()
  let pointer=null,orbit=null,ax=0,az=0,turn=0,tilt=0,pressed=false,fast=false
  const sprint=on=>{
    fast=on
    get('sprint').classList.toggle('active',on)
    get('sprint').setAttribute('aria-pressed',on)
  }
  function neutral(){
    pointer=null;ax=az=0;knob.style.transform=''
  }
  function clear(){
    keys.clear();neutral();sprint(false)
    orbit=null;turn=tilt=0;pressed=false
    for(const name of ['jump','slide'])get(name).classList.remove('held')
  }
  window.addEventListener('blur',clear)
  document.addEventListener('visibilitychange',clear)
  const shortcuts={KeyC:'center',KeyR:'restart',KeyT:'tune',BracketLeft:'prev',BracketRight:'next',Escape:'close',KeyV:'swap'}
  window.addEventListener('keydown',e=>{
    if(e.ctrlKey||e.metaKey||e.altKey)return
    const editing=e.target.matches('select,input')
    if(editing&&['ArrowUp','ArrowDown','ArrowLeft','ArrowRight','Space'].includes(e.code))return
    if(shortcuts[e.code]){
      if(!e.repeat)command(shortcuts[e.code])
      return
    }
    if(e.code==='Space'){
      e.preventDefault()
      if(!e.repeat)pressed=true
    }
    keys.add(e.code)
  })
  window.addEventListener('keyup',e=>keys.delete(e.code))
  function bind(el,down,move,end){
    el.onpointerdown=e=>{
      if(e.button!==0)return
      e.preventDefault()
      document.activeElement.blur()
      el.setPointerCapture(e.pointerId)
      down(e)
    }
    el.onpointermove=move
    el.onpointerup=el.onpointercancel=end
    el.onlostpointercapture=end
  }
  bind(canvas,e=>{orbit=e},e=>{
    if(e.pointerId!==orbit?.pointerId)return
    turn+=(e.clientX-orbit.clientX)*4.2/innerWidth
    tilt+=(e.clientY-orbit.clientY)*2/innerHeight
    orbit=e
  },e=>{if(e.pointerId===orbit?.pointerId)orbit=null})
  function aim(e){
    if(e.pointerId!==pointer)return
    const b=stick.getBoundingClientRect()
    const x=b.left+b.width/2-e.clientX,z=b.top+b.height/2-e.clientY
    const length=Math.hypot(x,z),ratio=Math.min(1,length/(b.width*.34))
    const gain=Math.max(0,(ratio-.13)/.87)**1.3
    ax=x*gain/(length||1);az=z*gain/(length||1)
    knob.style.transform='translate('+-ax*35+'px,'+-az*35+'px)'
  }
  bind(stick,e=>{pointer=e.pointerId;aim(e)},aim,e=>{if(e.pointerId===pointer)neutral()})
  for(const id of ['jump','slide']){
    const button=get(id)
    let owner
    bind(button,e=>{
      owner=e.pointerId;keys.add(id);button.classList.add('held')
      if(id==='jump')pressed=true
    },null,e=>{
      if(e.pointerId===owner){keys.delete(id);button.classList.remove('held');owner=null}
    })
  }
  get('sprint').onclick=()=>sprint(!fast)
  const down=(a,b)=>keys.has(a)||keys.has(b)
  function step(g,dt){
    const x=ax+down('KeyA','ArrowLeft')-down('KeyD','ArrowRight')
    const z=az+down('KeyW','ArrowUp')-down('KeyS','ArrowDown')
    const force=Math.min(1,Math.hypot(x,z))*(keys.has('KeyX')?.36:1)
    turn+=dt*2.4*(keys.has('KeyQ')-keys.has('KeyE'))
    g.sprint(fast||down('ShiftLeft','ShiftRight'))
    g.update(dt,Math.atan2(x,z),force,turn,tilt,pressed,down('Space','jump'),down('KeyF','slide'))
    pressed=false;turn=tilt=0
    return force
  }
  return {clear,step}
}
