import {readFileSync} from 'node:fs'
import assert from 'node:assert/strict'
import {course} from './courses.mjs'
const g=new WebAssembly.Instance(new WebAssembly.Module(readFileSync(new URL('labs.wasm',import.meta.url)))).exports
let frames=0,hidden=0,worst=0
for(const lab of [0,1])for(let station=0;station<6;station++){
  const level=course(lab,station)
  new Float32Array(g.memory.buffer,g.terrain(),4225).set(level.heights)
  g.begin(lab,120)
  for(const o of level.objects)g.add(o.kind,o.x,o.y,o.z,o.radius,o.yaw,o.variant,o.dx,o.dz,false)
  g.spawn();g.resetMovement();g.resetCamera()
  assert(Math.abs(g.cameraStats()[0]-7.4)<.01)
  const solids=level.objects.filter(o=>o.kind===9)
  const start=g.position()
  let previous=g.cameraStats()[0]
  const seen=new Set()
  for(let i=0;i<480;i++){
    const jump=i===236||i===254
    g.update(1/60,0,i<366?1:0,i>=260?.025:0,0,jump,i>=236&&i<290,false)
    frames++
    const pose=g.cameraPose(),[x,y,z]=pose
    assert(pose.every(Number.isFinite))
    const label=level.stations[station].name+' frame '+i
    assert(y>g.ground(x,z),label+' underground')
    for(const o of solids){
      assert(!(Math.abs(o.x-x)<o.radius&&Math.abs(o.z-z)<o.radius&&y>o.y&&y<o.y+2*o.radius),label+' inside a crate')
    }
    const n=g.scene(1.65,.8)
    assert(n<=2113)
    const distance=g.cameraStats()[0]
    if(distance<.47)hidden++
    const change=Math.abs(distance-previous)
    worst=Math.max(worst,change)
    assert(change<.65,label+' camera distance changed by '+change.toFixed(2)+' m')
    previous=distance
    seen.add(g.locomotion())
    if(i===185&&!lab&&!station)assert(g.position()[2]-start[2]>25)
  }
  if((!lab&&station===4)||(lab&&station===2))assert(seen.has(2),'Water entry')
}
console.log('12 station replays · '+frames+' frames · '+hidden+' close camera frames · maximum boom change '+worst.toFixed(2)+' m')
