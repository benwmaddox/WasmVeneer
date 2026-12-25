// Headless campaign replay against packed release levels and the actual Wasm driver.
// Run node examples/bellwake/verify.mjs [path-to-wasm] from the checkout root.
import assert from 'node:assert/strict'
import {readFileSync} from 'node:fs'
import {buildIsland} from './islands.mjs'
import {unpack, themes, samples, maxObjects} from './tools/level.mjs'

const wasm = new WebAssembly.Module(readFileSync(process.argv[2] ?? new URL('bellwake.wasm',import.meta.url)))
const game = () => new WebAssembly.Instance(wasm).exports
const memoryBytes = game().memory.buffer.byteLength
assert.equal(themes.length,13)
assert.equal(memoryBytes,8*65536)
const islands = themes.map((name,id) => {
  const bytes = buildIsland(id)
  assert.deepEqual(buildIsland(id), bytes, 'unstable generation: '+name)
  const level = unpack(bytes)
  assert.equal(level.id,id)
  assert.equal(level.name, name)
  assert.equal(level.objects.filter(o=>o.kind===0).length,1)
  return level
})
let maxVisible = 0, maxEnd = 0
function load(g,level,total,taken = new Set()) {
  new Float32Array(g.memory.buffer,g.terrain(),samples).set(level.heights)
  g.begin(level.id,total)
  level.objects.forEach(({kind,x,y,z,radius,yaw,variant,dx,dz},i)=>
    g.add(kind,x,y,z,radius,yaw,variant,dx,dz,taken.has(i)))
  g.spawn()
}

function inspect(g,level) {
  assert.equal(g.memory.buffer.byteLength,memoryBytes)
  assert(g.cameraPose().every(Number.isFinite) && g.position().every(Number.isFinite))
  for (const [aspect,quality] of [[.46,0],[2.2,1]]) {
    const n = g.scene(aspect,quality)
    // At most one instance per object, one player and one 18-particle burst.
    assert(n >= 0 && n <= level.objects.length+19 && n <= maxObjects+65)
    const end = g.instances()+32*n
    assert(end <= memoryBytes)
    assert(new Float32Array(g.memory.buffer,g.instances(),8*n).every(Number.isFinite))
    maxVisible = Math.max(maxVisible,n)
    maxEnd = Math.max(maxEnd,end)
  }
}

// Flood from the target around all solid scenery including procedurally placed
// trees and rocks. Route planning cannot teleport or alter the simulation.
const width = 249
const cell = (x,z) => Math.round(x*2+124)+Math.round(z*2+124)*width
const X = i => (i%width-124)/2
const Z = i => (Math.floor(i/width)-124)/2
function terrain(level) {
  const solid = new Uint8Array(width*width)
  for (const o of level.objects) {
    if (![1,2,9].includes(o.kind)) continue
    const r = o.radius+.65
    for (let a=Math.floor(2*(o.x-r));a<=2*(o.x+r);a++)
      for (let b=Math.floor(2*(o.z-r));b<=2*(o.z+r);b++)
        if (Math.hypot(a/2-o.x,b/2-o.z)<r) solid[cell(a/2,b/2)]=1
  }
  function route(x,z,target) {
    const start = cell(x,z), goal = cell(target.x,target.z)
    // Allow the final approach to the jumpable crate and escape from a contact.
    const next = new Int32Array(solid.length).fill(-1)
    const queue = [goal]
    next[goal] = goal
    for (let head=0;head<queue.length && next[start]<0;head++) {
      const i=queue[head]
      for (const offset of [-width,-1,1,width,-width-1,-width+1,width-1,width+1]) {
        const j=i+offset
        if (j<0 || j>=solid.length || next[j]>=0 || Math.abs(X(i)-X(j))>1) continue
        if (solid[j] && Math.hypot(X(j)-target.x,Z(j)-target.z)>1.8 && j!==start && Math.hypot(X(j)-x,Z(j)-z)>1) continue
        next[j]=i
        queue.push(j)
      }
    }
    assert(next[start]>=0,level.name+' no route to '+JSON.stringify(target))
    const points=[]
    for(let i=start;i!==goal;i=next[i])points.push([X(i),Z(i)])
    points.push([target.x,target.z])
    return points
  }
  return route
}

const saved = (g,level) => level.objects.flatMap((o,i)=>g.collected(i)?[i]:[])
function campaign() {
  const g = game()
  const trace = []
  let total=0
  for (const level of islands) {
    const {name,id,objects} = level
    const need = id<=1 ? 0 : id===12 ? 55 : 4*(id-1)
    assert.equal(g.requirement(id),need)
    assert(total>=need,name+' requires '+need+' but campaign only earned '+total)
    load(g,level,total)
    const route=terrain(level)
    const at = o => !!g.collected(objects.indexOf(o))
    const find = k => objects.filter(o=>o.kind===k)
    const bells = find(3)
    const gates = find(6)
    const [sx,,sz] = g.position()
    assert.equal(bells.length,id?10:0)
    assert.deepEqual(gates.map(o=>o.variant),id?[0]:Array.from({length:12},(_,i)=>i+1))
    for(const goal of [...find(0),...bells,...gates,...find(15),...find(12),...find(4),...find(11)]) {
      const obstacle = objects.find(o=>[1,2].includes(o.kind) &&
        Math.hypot(o.x-goal.x,o.z-goal.z)<o.radius+.42)
      assert(!obstacle,name+' blocked '+JSON.stringify(goal)+' by '+JSON.stringify(obstacle))
      if(goal.kind!==4)route(sx,sz,goal)
    }
    inspect(g,level)
    function walk(goal,done,label,hop=false,frameLimit=400) {
      let path,step=0,previous
      for(let i=0;i<frameLimit;i++) {
        if(done()) return
        const [x,y,z]=g.position()
        if(i%24===0) {
          path=route(x,z,goal)
          step=0
          inspect(g,level)
        }
        while(step<path.length-1 && Math.hypot(path[step][0]-x,path[step][1]-z)<1.45)step++
        const [u,v]=path[step]
        const stuck=i%12===0 && previous && Math.hypot(previous[0]-x,previous[1]-z)<.7
        const jump=stuck || (hop && g.locomotion()===0 && Math.hypot(x-goal.x,z-goal.z)<3.5)
        if(i%12===0)previous=[x,z]
        const force=Math.min(1,Math.hypot(u-x,v-z)*1.4)
        g.update(1/30,Math.atan2(u-x,v-z)-g.heading(),force,0,0,!!jump,false,false)
        trace.push(x,y,z,g.health())
      }
      assert.fail(name+' failed '+label+' at '+g.position()+' targeting '+JSON.stringify(goal)+' status '+g.status())
    }
    if (!id) {
      for(const gate of gates) {
        load(g,level,120)
        walk(gate,()=>g.status()[3]===gate.variant,'hub portal '+gate.variant)
      }
      continue
    }
    // The bell ordering is also part of the save file contract.
    assert.deepEqual(bells.map(o=>o.variant),[0,0,0,0,0,0,0,1,2,3])
    walk(bells[0],()=>at(bells[0]),'shore bell')
    walk(find(15)[0],()=>g.status()[5]===1,'relay start')
    walk(bells[8],()=>at(bells[8]),'relay bell')
    for (const i of [1,6,2])walk(bells[i],()=>at(bells[i]),'exploration bell '+i)
    walk(bells[4],()=>at(bells[4]),'crate',true)
    walk(bells[5],()=>at(bells[5]),'spring')
    const pad=find(11)[2]
    walk(pad,()=>g.audioEvent()[0]===2 && Math.hypot(g.position()[0]-pad.x,g.position()[2]-pad.z)<1.5,'crossing pad')
    walk(bells[3],()=>at(bells[3]),'crossing')
    for (const crystal of find(4)) {
      if(g.status()[1]>=10) break
      if(!at(crystal))walk(crystal,()=>at(crystal),'crystal')
    }
    walk(bells[9],()=>at(bells[9]),'crystal exchange')
    walk(bells[7],()=>at(bells[7]),'guardian',true,2400)
    for(const crystal of find(4)) {
      if(!at(crystal))walk(crystal,()=>at(crystal),'remaining crystal')
    }
    // Match the host storage format, an array of collected object indices.
    walk(find(10).find(o=>o.variant>=100),()=>g.status()[4]===5,'offshore postmark')
    const before = saved(g,level)
    assert.equal(before.length,46)
    const stats = g.status().slice(0,3)
    assert.equal(stats[0],10)
    assert.equal(stats[1],36)
    assert.equal(stats[2],total+stats[0])
    total=stats[2]
    load(g,level,total,new Set(JSON.parse(JSON.stringify(before))))
    assert.deepEqual(saved(g,level),before)
    assert.deepEqual(g.status().slice(0,3),stats)
    walk(gates[0],()=>g.status()[3]===0,'harbor portal')
  }
  return {total,trace}
}

const first = campaign()
assert.equal(first.total,120)
assert.deepEqual(campaign(),first,'replay diverged')
console.log({islands:islands.length,earned:first.total,frames:first.trace.length/4,memoryBytes,maxVisible,maxEnd})
