import test from "node:test"
import assert from "node:assert/strict"
import {mkdtempSync,writeFileSync,rmSync} from "node:fs"
import {join} from "node:path"
import {tmpdir} from "node:os"
import {makeIsland} from "../islands.mjs"
import {pack,unpack,themes} from "./level.mjs"
import {encodeMesh,decodeMesh} from "./mesh.mjs"
import {convert} from "./gltf.mjs"

test("all island packs are stable and preserve save order",()=>{
  for(let id=0;id<themes.length;id++){
    const source=makeIsland(id)
    source.heights=Float32Array.from(source.heights)
    source.paint=Uint8Array.from(source.paint)
    const bytes=pack(source),level=unpack(bytes)
    assert.deepEqual(pack(level),bytes)
    assert.deepEqual(level.paint,[...source.paint])
    assert.equal(level.name,source.name)
    assert.equal(level.objects.length,source.objects.length)
    level.objects.forEach((o,i)=>{
      const a=source.objects[i]
      assert.equal(o.kind,a.kind)
      assert.equal(o.variant,a.variant)
      for(const k of ["x","y","z","dx","dz","radius"])assert(Math.abs(o[k]-a[k])<=1/128)
      assert(Math.abs(Math.sin((o.yaw-a.yaw)/2))<.00003)
    })
  }
})

test("corrupt packs, invalid paint and unsafe parameters fail before loading",()=>{
  const level=makeIsland(0),bytes=pack(level)
  assert.throws(()=>unpack(bytes.slice(0,40)))
  assert.throws(()=>unpack(bytes.slice(0,-1)))
  assert.throws(()=>unpack(new Uint8Array(8)))
  level.paint[100]=5
  assert.throws(()=>pack(level),/paint/)
  level.paint[100]=0
  level.objects[0].x=NaN
  assert.throws(()=>pack(level),/objects/)
})

test("indexed GLB animation, skin, normalized color, and external glTF",t=>{
  const folder=mkdtempSync(join(tmpdir(),"bellwake-mesh-"))
  t.after(()=>rmSync(folder,{recursive:true,force:true}))
  const doc={asset:{version:"2.0"},buffers:[],bufferViews:[],accessors:[],
    nodes:[{mesh:0,skin:0},{translation:[0,1,0]}],skins:[{joints:[1]}],
    scenes:[{nodes:[0,1]}],scene:0}
  const chunks=[]
  function put(array,type,lanes,normalized=false){
    const offset=chunks.reduce((n,c)=>n+c.length,0)
    const k=doc.bufferViews.length
    doc.bufferViews.push({buffer:0,byteLength:array.byteLength,byteOffset:offset})
    doc.accessors.push({bufferView:k,componentType:array instanceof Float32Array?5126:5121,
      count:array.length/lanes,type,normalized})
    chunks.push(Buffer.from(array.buffer),Buffer.alloc((4-array.byteLength%4)%4))
    return k
  }
  const attrs={
    POSITION:put(new Float32Array([0,0,0,1,0,0,0,1,0]),"VEC3",3),
    JOINTS_0:put(new Uint8Array(12),"VEC4",4),
    WEIGHTS_0:put(new Float32Array([1,0,0,0,1,0,0,0,1,0,0,0]),"VEC4",4),
    COLOR_0:put(new Uint8Array([255,0,0,0,255,0,0,0,255]),"VEC3",3,true)
  }
  doc.meshes=[{primitives:[{attributes:attrs,indices:put(new Uint8Array([0,1,2]),"SCALAR",1)}]}]
  const input=put(new Float32Array([0,1]),"SCALAR",1)
  const output=put(new Float32Array([0,1,0,0,5,0]),"VEC3",3)
  doc.animations=[{channels:[{sampler:0,target:{node:1,path:"translation"}}],samplers:[{input,output}]}]
  const bin=Buffer.concat(chunks)
  doc.buffers.push({byteLength:bin.length})
  const json=Buffer.from(JSON.stringify(doc).padEnd(Math.ceil(JSON.stringify(doc).length/4)*4))
  const words=(...values)=>Buffer.from(new Uint32Array(values).buffer)
  const glb=Buffer.concat([words(0x46546c67,2,28+json.length+bin.length,json.length,0x4e4f534a),json,
    words(bin.length,0x004e4942),bin])
  const path=join(folder,"model.glb")
  writeFileSync(path,glb)
  const baked=convert(path,{clip:0,time:.5})
  assert.deepEqual([...baked.vertices.slice(0,11)],[0,3,0,0,0,1,1,0,0,0,0])
  const bytes=encodeMesh(baked)
  const mesh=decodeMesh(bytes)
  assert(Math.abs(mesh.vertices[1]-3)<.0001)
  assert.deepEqual([...mesh.indices],[0,1,2])
  assert.throws(()=>decodeMesh(bytes.slice(0,-1)))
  const file=join(folder,"external.gltf")
  doc.buffers[0].uri="external.bin"
  writeFileSync(join(folder,"external.bin"),bin)
  writeFileSync(file,JSON.stringify(doc))
  assert.deepEqual(convert(file),convert(path))
  assert.equal(convert(file).vertices[1],1)
})
