// Offline conversion of Blender glTF 2.0 scenes. No image or native dependencies.
import {readFileSync,writeFileSync,realpathSync} from "node:fs"
import {dirname,resolve,relative,isAbsolute} from "node:path"
import {pathToFileURL} from "node:url"
import {encodeMesh} from "./mesh.mjs"

function readScene(path) {
  const bytes=readFileSync(path)
  let json=bytes,binary
  if(bytes.subarray(0,4).toString()==="glTF"){
    if(bytes.readUInt32LE(4)!==2||bytes.readUInt32LE(8)!==bytes.length)throw Error("Malformed GLB header")
    for(let p=12;p<bytes.length;){
      const length=bytes.readUInt32LE(p),type=bytes.readUInt32LE(p+4)
      p+=8
      if(p+length>bytes.length)throw Error("Truncated GLB chunk")
      if(type===0x4e4f534a)json=bytes.subarray(p,p+length)
      if(type===0x004e4942)binary=bytes.subarray(p,p+length)
      p+=length
    }
  }
  const doc=JSON.parse(json.toString("utf8"))
  if(doc.asset.version!=="2.0")throw Error("Expected glTF 2.0")
  const folder=realpathSync(dirname(path))
  const buffers=doc.buffers.map(({uri,byteLength})=>{
    let data=binary
    if(uri?.startsWith("data:")){
      if(!uri.includes(";base64,"))throw Error("Expected a base64 buffer")
      data=Buffer.from(uri.slice(uri.indexOf(",")+1),"base64")
    }else if(uri){
      const file=realpathSync(resolve(folder,decodeURIComponent(uri)))
      const rel=relative(folder,file)
      if(rel.startsWith("..")||isAbsolute(rel))throw Error("Keep .bin files inside the source folder")
      data=readFileSync(file)
    }
    if(!data||data.length<byteLength)throw Error("Missing or truncated glTF buffer")
    return data
  })
  return {doc,buffers}
}
const components={5120:[1,"readInt8",127],5121:[1,"readUInt8",255],
  5122:[2,"readInt16LE",32767],5123:[2,"readUInt16LE",65535],
  5125:[4,"readUInt32LE",4294967295],5126:[4,"readFloatLE",1]}
function readArray(doc,buffers,a,size,type,count,normalized=false){
  const view=doc.bufferViews[a.bufferView],data=buffers[view.buffer]
  const [bytes,read,denominator]=components[type]
  const start=(view.byteOffset??0)+(a.byteOffset??0),stride=view.byteStride??size*bytes
  if(stride<size*bytes||start+(count-1)*stride+size*bytes>(view.byteOffset??0)+view.byteLength)
    throw Error("Accessor overflow")
  return Array.from({length:count},(_,i)=>Array.from({length:size},(_,k)=>{
    const x=data[read](start+i*stride+k*bytes)
    return normalized?Math.max(-1,x/denominator):x
  }))
}
const identity=[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]
const product=(a,b)=>identity.map((_,i)=>{
  const r=i%4,c=i-r
  return a[r]*b[c]+a[4+r]*b[c+1]+a[8+r]*b[c+2]+a[12+r]*b[c+3]
})
const normalize=a=>{const length=Math.hypot(...a)||1;return a.map(x=>x/length)}
const sub=(a,b)=>a.map((v,i)=>v-b[i])
const dot=(a,b)=>a.reduce((s,x,k)=>s+x*b[k],0)
const cross=([x,y,z],[a,b,c])=>[y*c-z*b,z*a-x*c,x*b-y*a]
const point=(m,[x,y,z])=>[0,1,2].map(i=>m[i]*x+m[4+i]*y+m[8+i]*z+m[12+i])
const srgb=c=>c<=.0031308?c*12.92:1.055*Math.pow(c,1/2.4)-.055
const mix=(a,b,t)=>a.map((v,i)=>v*(1-t)+t*b[i])
function transform(node) {
  if(node.matrix)return node.matrix
  const [x,y,z,w]=normalize(node.rotation??[0,0,0,1])
  const s=node.scale??[1,1,1]
  const m=[
    1-2*y*y-2*z*z,2*x*y+2*z*w,2*x*z-2*y*w,0,
    2*x*y-2*z*w,1-2*x*x-2*z*z,2*y*z+2*x*w,0,
    2*x*z+2*y*w,2*y*z-2*x*w,1-2*x*x-2*y*y,0,
    ...(node.translation??[0,0,0]),1]
  return m.map((v,i)=>i<12?v*s[i>>2]:v)
}
function sample(times,values,method,time,rotation){
  let i=0
  while(i+1<times.length&&time>=times[i+1][0])i++
  const j=Math.min(times.length-1,i+1),duration=times[j][0]-times[i][0]
  const t=duration?Math.max(0,(time-times[i][0])/duration):0
  if(method==="STEP")return values[i]
  if(method==="CUBICSPLINE"){
    const f=t*t*(3-2*t)
    return mix(values[i*3+1],values[j*3+1],f).map((v,k)=>v+
      duration*t*(1-t)*((1-t)*values[i*3+2][k]-t*values[j*3][k]))
  }
  const a=values[i],b=values[j]
  if(!rotation)return mix(a,b,t)
  const cos=dot(a,b),angle=Math.acos(Math.min(1,Math.abs(cos))),sign=cos<0?-1:1
  if(angle<.001)return mix(a,b.map(v=>v*sign),t)
  return a.map((x,k)=>(x*Math.sin((1-t)*angle)+sign*b[k]*Math.sin(t*angle))/Math.sin(angle))
}

export function convert(path,{clip,time=0}={}){
  const {doc,buffers}=readScene(path),cache=new Map()
  function attr(index){
    if(index==null)return null
    if(cache.has(index))return cache.get(index)
    const a=doc.accessors[index],size={SCALAR:1,VEC2:2,VEC3:3,VEC4:4,MAT4:16}[a.type]
    if(!size||!components[a.componentType])throw Error("Unsupported accessor")
    const rows=a.bufferView==null?Array.from({length:a.count},()=>Array(size).fill(0)):
      readArray(doc,buffers,a,size,a.componentType,a.count,a.normalized)
    const s=a.sparse
    if(s){
      const indices=readArray(doc,buffers,s.indices,1,s.indices.componentType,s.count)
      const values=readArray(doc,buffers,s.values,size,a.componentType,s.count,a.normalized)
      indices.forEach(([i],j)=>{if(i>=a.count)throw Error("Invalid sparse index");rows[i]=values[j]})
    }
    cache.set(index,rows)
    return rows
  }
  if(clip!=null){
    const animation=doc.animations?.[clip]
    if(!animation||!Number.isFinite(time))throw Error("Specify a valid clip index and time in seconds")
    for(const {sampler,target} of animation.channels){
      if(!["translation","rotation","scale"].includes(target.path))throw Error("Only node transforms and skin animation can be baked")
      const s=animation.samplers[sampler]
      doc.nodes[target.node][target.path]=sample(attr(s.input),attr(s.output),s.interpolation,time,target.path==="rotation")
    }
  }
  const nodes=doc.nodes,parents=new Map(),world=new Map()
  nodes.forEach((n,i)=>n.children?.forEach(child=>parents.set(child,i)))
  function matrix(i){
    if(!world.has(i)){
      world.set(i,null)
      const m=transform(nodes[i])
      world.set(i,parents.has(i)?product(matrix(parents.get(i)),m):m)
    }
    if(!world.get(i))throw Error("Cyclic node hierarchy")
    return world.get(i)
  }
  const vertices=[],indices=[],seen=new Set()
  function visit(i){
    if(seen.has(i))return
    seen.add(i)
    const node=nodes[i]
    node.children?.forEach(visit)
    if(node.mesh==null)return
    const skin=doc.skins?.[node.skin],bind=attr(skin?.inverseBindMatrices)
    const joints=skin?.joints.map((joint,k)=>product(matrix(joint),bind?.[k]??identity))
    for(const prim of doc.meshes[node.mesh].primitives){
      if((prim.mode??4)!==4||prim.extensions?.KHR_draco_mesh_compression)throw Error("Export uncompressed triangles from Blender")
      const a=prim.attributes,pos=attr(a.POSITION),norm=attr(a.NORMAL),rgb=attr(a.COLOR_0)
      const ids=attr(a.JOINTS_0),weights=attr(a.WEIGHTS_0)
      const material=doc.materials?.[prim.material]?.pbrMetallicRoughness?.baseColorFactor??[1,1,1,1]
      const base=vertices.length/11,points=[],normals=[]
      if(a.JOINTS_1!=null)throw Error("Limit Blender bone influences to four per vertex")
      let mirrored=false
      for(let k=0;k<pos.length;k++){
        let m=matrix(i)
        if(joints&&ids&&weights){
          const total=weights[k].reduce((sum,w)=>sum+w,0)
          if(total>0)m=identity.map((_,p)=>weights[k].reduce((sum,w,r)=>w?sum+w*joints[ids[k][r]][p]/total:sum,0))
        }
        const [u,v,w]=[0,4,8].map(q=>m.slice(q,q+3))
        const cofactors=[cross(v,w),cross(w,u),cross(u,v)]
        const sign=dot(u,cofactors[0])<0?-1:1
        if(!k)mirrored=sign<0
        points.push(point(m,pos[k]))
        normals.push(norm?normalize([0,1,2].map(j=>sign*norm[k].reduce((sum,q,r)=>sum+q*cofactors[r][j],0))):[0,0,0])
      }
      const order=attr(prim.indices)?.flat()??pos.map((_,k)=>k)
      for(let k=0;k<order.length;k+=3){
        const x=order[k],y=order[k+(mirrored?2:1)],z=order[k+(mirrored?1:2)]
        if(!points[x]||!points[y]||!points[z])throw Error("Invalid triangle index")
        indices.push(base+x,base+y,base+z)
        if(!norm){
          const face=cross(sub(points[y],points[x]),sub(points[z],points[x]))
          for(const n of [x,y,z])for(let j=0;j<3;j++)normals[n][j]+=face[j]
        }
      }
      points.forEach((p,k)=>vertices.push(...p,...normalize(normals[k]),
        ...[0,1,2].map(j=>srgb(material[j]*(rgb?.[k][j]??1))),0,0))
    }
  }
  const roots=doc.scenes?.[doc.scene??0]?.nodes??nodes.map((_,i)=>i).filter(i=>!parents.has(i))
  roots.forEach(visit)
  if(!vertices.length)throw Error("No triangle meshes in the active scene")
  return {vertices:new Float32Array(vertices),indices:new Uint32Array(indices)}
}
if(process.argv[1]&&pathToFileURL(process.argv[1]).href===import.meta.url){
  const [input,output,clip,time]=process.argv.slice(2)
  if(!input||!output?.endsWith(".bwm"))throw Error("Usage: node tools/gltf.mjs model.glb model.bwm [clipIndex seconds]")
  const mesh=convert(input,{clip:clip==null?undefined:Number(clip),time:Number(time??0)})
  const bytes=encodeMesh(mesh)
  writeFileSync(output,bytes)
  console.log(mesh.vertices.length/11,"vertices,",mesh.indices.length/3,"triangles,",bytes.length,"bytes")
}
