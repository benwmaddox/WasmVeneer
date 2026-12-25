import {test} from "node:test"
import assert from "node:assert/strict"
import {validate} from "../bellwake/tools/level.mjs"
import {course} from "./courses.mjs"

const height = (level,x,z) => level.heights[(z/2+32)*65+x/2+32]
function clear(level,x,z,width) {
  for (const o of level.objects) {
    if (![1,2,5,7,9].includes(o.kind)) continue
    const d = Math.max(Math.abs(x-o.x)-Math.abs(o.dx), Math.abs(z-o.z)-Math.abs(o.dz))
    assert.ok(d > o.radius+width, "Obstacle at " + [o.x,o.z] + " blocks " + [x,z])
  }
}

for (const lab of [0,1]) {
  const initial = course(lab)
  test(initial.name + " has six clear starts on one stable island", () => {
    assert.equal(initial.stations.length,6)
    assert.equal(new Set(initial.stations.map(s=>s.name)).size,6)
    for (const [index,s] of initial.stations.entries()) {
      const level = validate(course(lab,index))
      assert.equal(level.objects.filter(o=>o.kind===0).length,1)
      const spawn = level.objects[0]
      assert.equal(spawn.kind,0)
      assert.deepEqual([spawn.x,spawn.y,spawn.z,spawn.yaw],[s.x,s.y,s.z,s.yaw])
      assert.equal(s.y,height(level,s.x,s.z))
      assert.ok(s.y > 1)
      assert.ok(s.hint.length > 0 && s.hint.length < 70 && !s.hint.includes("\n"))
      for (let dz=-7;dz<=2;dz++) clear(level,s.x,s.z+dz,1)
      assert.deepEqual(level.heights,initial.heights)
      assert.deepEqual(level.paint,initial.paint)
      assert.deepEqual(level.objects.slice(1),initial.objects.slice(1))
    }
  })
}
test("Movement routes provide a level sprint, gaps, walls, descent, water and ferries", () => {
  const l = course(0)
  for (let z=-44;z<=-4;z+=2) {
    clear(l,-34,z,2)
    assert.equal(height(l,-34,z),2)
    if ((z+44)%10===0) assert.equal(l.paint[(z/2+32)*65+15],3)
  }
  assert.equal(l.objects.filter(o=>o.kind===7 && !o.dx).length,3)
  assert.equal(l.objects.filter(o=>o.kind===7 && o.dx).length,4)
  assert.ok(l.objects.some(o=>o.kind===9 && o.y>5 && !o.yaw))
  assert.ok(height(l,-34,12)-height(l,-34,46)>10)
  assert.ok(height(l,0,30)<-2)
})
test("Camera routes include nearby occluders, a drop, a climb, a boss and a scripted view", () => {
  const l = course(1)
  assert.ok(l.objects.some(o=>o.kind===1 && Math.abs(o.x+34)<1 && o.z<-6))
  assert.ok(l.objects.some(o=>o.kind===9 && Math.abs(o.x)<4 && o.z<-6))
  assert.ok(height(l,34,-44)-height(l,34,-20)>15)
  assert.ok(height(l,-34,48)-height(l,-34,12)>6)
  assert.ok(l.objects.some(o=>o.kind===5 && o.variant>=30))
  assert.ok(l.objects.some(o=>o.kind===14 && o.yaw!==0))
})
