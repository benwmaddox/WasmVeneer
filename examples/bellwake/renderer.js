import {makeModel} from './models.js'
import {vertex,fragment} from './shaders/world.js'

const turf=[
  0x83cd4a,0x86be3d,0xe7b15d,0xe2f2ff,0x57af6b,0x75544b,0x94d567,
  0x7fd068,0xef9054,0x675da2,0xb5dfed,0x579277,0xd9c450
]
const unit=([x,y,z])=>{const l=Math.hypot(x,y,z)||1;return [x/l,y/l,z/l]}
const rgb=c=>[(c>>16)/255,(c>>8&255)/255,(c&255)/255]
const clamp=(x,l,h)=>Math.max(l,Math.min(x,h))
function buildGround({heights:y,paint,theme}){
  const vertices=[],indices=[],tufts=[],blades=[]
  const snowy=theme===3||theme===10,desert=theme===2||theme===8
  const grass=rgb(turf[theme]),sand=rgb(snowy?0xa5d6ee:0xffda89)
  const rock=rgb(snowy?0xc3e3fb:theme===5?0x684952:desert?0xaf6551:0xa6a489)
  for(let z=0;z<=64;z++)for(let x=0;x<=64;x++){
    const i=z*65+x,h=y[i],v=paint[i]
    const n=unit([y[x?i-1:i]-y[x===64?i:i+1],4,y[z?i-65:i]-y[z===64?i:i+65]])
    const c=v===2?sand:v===3?rock:grass
    vertices.push(x*2-64,h,z*2-64,...n,...c,0,v===4?1:0)
    if(x<64&&z<64)indices.push(i,i+65,i+1,i+1,i+65,i+66)
  }
  // A sparse field of tiny windblown blades. Interpolate the exact same two
  // triangles as the collision mesh so nothing floats on sloped ground.
  let seed=7
  const rnd=()=>((seed=(Math.imul(seed,1664525)+1013904223)>>>0)/4294967296)
  for(let k=0;k<9700;k++){
    const x=rnd()*51+6,z=rnd()*51+6,i=(z|0)*65+(x|0)
    const u=x%1,v=z%1,t=paint[i+(u>.5?1:0)+(v>.5?65:0)]
    if(t>=2||snowy||theme===5)continue
    const h=u+v<=1?y[i]*(1-u-v)+y[i+1]*u+y[i+65]*v:
      y[i+66]*(u+v-1)+y[i+1]*(1-v)+y[i+65]*(1-u)
    if(h<.48)continue
    const X=x*2-64,Z=z*2-64
    const s=.077+rnd()*.129,q=rnd()*6.28
    for(let j=0;j<3;j++){
      const a=q+j*2.09,dx=Math.cos(a)*s,dz=Math.sin(a)*s,l=tufts.length/11
      tufts.push(X-.37*dz,h-.036,Z+.37*dx,0,0,0,...grass.map(x=>x*.77),0,0,
                 X+.37*dz,h-.036,Z-.37*dx,0,0,0,...grass.map(x=>x*.85),0,0,
                 X+dx,h+s*(.7+rnd()),Z+dz,0,1,0,...grass.map(x=>x*1.28),0,0)
      blades.push(l,l+1,l+2)
    }
  }
  return [{vertices:new Float32Array(vertices),indices:new Uint32Array(indices)},
          {vertices:new Float32Array(tufts),indices:new Uint32Array(blades)}]
}

export function createRenderer(canvas,{sceneVertex=vertex,sceneFragment=fragment,fadeTrees=false}={}){
  const mobile=matchMedia('(pointer: coarse)').matches
  const gl=canvas.getContext('webgl2',{alpha:false,antialias:!mobile,powerPreference:'high-performance'})
  if(!gl)throw Error('Bellwake needs a WebGL 2 browser.')
  const program=gl.createProgram()
  for(const [type,src] of [[gl.VERTEX_SHADER,sceneVertex],[gl.FRAGMENT_SHADER,sceneFragment]]){
    const shader=gl.createShader(type)
    gl.shaderSource(shader,src);gl.compileShader(shader)
    if(!gl.getShaderParameter(shader,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(shader))
    gl.attachShader(program,shader);gl.deleteShader(shader)
  }
  gl.linkProgram(program)
  if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program))
  gl.useProgram(program)
  const u={}
  for(const key of 'time aspect focal day weather eye look right up hero anchor theme kind pass sunDepth elevation texel economy'.split(' '))u[key]=gl.getUniformLocation(program,key)
  gl.uniform1i(u.sunDepth,0);gl.uniform1i(u.elevation,1)
  gl.enable(gl.DEPTH_TEST);gl.depthFunc(gl.LEQUAL)
  const surface=gl.createTexture(),shadows=gl.createTexture(),fb=gl.createFramebuffer()
  function texture(unit,tex){gl.activeTexture(gl.TEXTURE0+unit);gl.bindTexture(gl.TEXTURE_2D,tex)}
  function params(filter){
    for(const k of [gl.TEXTURE_MIN_FILTER,gl.TEXTURE_MAG_FILTER])gl.texParameteri(gl.TEXTURE_2D,k,filter)
    for(const k of [gl.TEXTURE_WRAP_S,gl.TEXTURE_WRAP_T])gl.texParameteri(gl.TEXTURE_2D,k,gl.CLAMP_TO_EDGE)
  }
  texture(1,surface);params(gl.NEAREST)
  gl.texStorage2D(gl.TEXTURE_2D,1,gl.R32F,65,65)
  texture(0,shadows);params(gl.LINEAR)
  const size=mobile?1024:2048
  gl.texStorage2D(gl.TEXTURE_2D,1,gl.DEPTH_COMPONENT24,size,size)
  gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_MODE,gl.COMPARE_REF_TO_TEXTURE)
  gl.uniform1f(u.texel,1/size)
  gl.bindFramebuffer(gl.FRAMEBUFFER,fb)
  gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.TEXTURE_2D,shadows,0)
  gl.drawBuffers([gl.NONE]);gl.readBuffer(gl.NONE)
  if(gl.checkFramebufferStatus(gl.FRAMEBUFFER)!==gl.FRAMEBUFFER_COMPLETE)throw Error('Shadow depth buffer unavailable')
  gl.bindFramebuffer(gl.FRAMEBUFFER,null)
  const models=new Map(),registered=new Map(),batches=new Map()
  let terrain,grass,theme=0,draws=0,triangles=0
  function attr(i,n,stride,off,divisor=0){
    gl.enableVertexAttribArray(i)
    gl.vertexAttribPointer(i,n,gl.FLOAT,false,stride,off)
    gl.vertexAttribDivisor(i,divisor)
  }
  function upload({vertices,indices},instanced=false){
    const vao=gl.createVertexArray(),vbo=gl.createBuffer(),ebo=gl.createBuffer()
    gl.bindVertexArray(vao)
    gl.bindBuffer(gl.ARRAY_BUFFER,vbo);gl.bufferData(gl.ARRAY_BUFFER,vertices,gl.STATIC_DRAW)
    gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER,ebo);gl.bufferData(gl.ELEMENT_ARRAY_BUFFER,indices,gl.STATIC_DRAW)
    attr(0,3,44,0);attr(1,3,44,12);attr(2,3,44,24);attr(3,2,44,36)
    const mesh={vao,vbo,ebo,length:indices.length}
    if(instanced){
      mesh.poses=gl.createBuffer()
      gl.bindBuffer(gl.ARRAY_BUFFER,mesh.poses)
      attr(4,4,32,0,1);attr(5,4,32,16,1)
      mesh.count=0;mesh.array=new Float32Array(64)
    }
    return mesh
  }
  function release(m){
    if(!m)return
    gl.deleteVertexArray(m.vao);gl.deleteBuffer(m.vbo);gl.deleteBuffer(m.ebo)
    if(m.poses)gl.deleteBuffer(m.poses)
  }
  function flush(){
    for(const mesh of models.values())release(mesh)
    models.clear();batches.clear()
  }
  function registerMesh(kind,variant,mesh){
    if(mesh.vertices.length%11||mesh.indices.length%3)throw Error('Invalid Bellwake mesh')
    registered.set(kind*1024+variant,mesh);flush()
  }
  function load(level){
    flush();release(terrain);release(grass)
    theme=level.theme
    const [ground,tufts]=buildGround(level)
    terrain=upload(ground);grass=upload(tufts)
    texture(1,surface)
    gl.texSubImage2D(gl.TEXTURE_2D,0,0,0,65,65,gl.RED,gl.FLOAT,level.heights instanceof Float32Array?level.heights:new Float32Array(level.heights))
    gl.uniform1i(u.theme,theme)
  }
  function prepare(frame){
    batches.clear()
    const {eye,instances:a,count}=frame
    let hero=[frame.target[0],frame.target[1]-1,frame.target[2]]
    const radius=8+frame.quality*9
    const ax=frame.target[0]-eye[0],az=frame.target[2]-eye[2],span=Math.hypot(ax,az)||1
    for(let i=0;i<count*8;i+=8){
      const kind=a[i]
      if(kind<0||kind>13)continue
      const x=a[i+1],y=a[i+2],z=a[i+3]
      if(kind===0)hero=[x,y,z]
      // Hide passable arches and broad foliage while they cover the courier.
      if(kind===6||(kind===1&&!fadeTrees)){
        const along=((x-eye[0])*ax+(z-eye[2])*az)/span
        const side=Math.abs((x-eye[0])*az-(z-eye[2])*ax)/span
        const width=a[i+4]*(kind===1?3.62:1.19)
        if(along> -width&&along<span-.35&&side<width&&eye[1]>y-.2&&
           eye[1]<(kind===1?10:3)*a[i+4]+y+2)continue
      }
      const dist=(x-eye[0])**2+(z-eye[2])**2
      const detailed=kind===0||dist<radius*radius*(kind===8?.41:1)
      let variant=a[i+7]|0
      const custom=registered.get(kind*1024+variant)
      if(!custom){
        if(kind===1)variant%=3
        else if(kind===2||kind===8||kind===10)variant%=4
        else if(kind!==6&&kind!==5)variant=0
      }
      const key=(kind*1024+variant)*2+Number(detailed)
      let m=models.get(key)
      if(!m){
        m=upload(custom||makeModel(kind,variant,detailed?1:0,theme),true)
        m.kind=kind;models.set(key,m)
      }
      if(!batches.has(key)){m.count=0;m.near=Infinity;batches.set(key,m)}
      if(m.count*8>=m.array.length){const old=m.array;m.array=new Float32Array(old.length*2);m.array.set(old)}
      for(let j=0;j<8;j++)m.array[m.count*8+j]=a[i+j]
      m.near=Math.min(dist,m.near);m.count++
    }
    for(const m of batches.values()){
      gl.bindBuffer(gl.ARRAY_BUFFER,m.poses)
      gl.bufferData(gl.ARRAY_BUFFER,m.array,gl.DYNAMIC_DRAW,0,m.count*8)
    }
    gl.uniform3fv(u.hero,hero)
  }
  function render(m,kind){
    if(!m.length)return
    gl.bindVertexArray(m.vao);gl.uniform1i(u.kind,kind)
    gl.drawElementsInstanced(gl.TRIANGLES,m.length,gl.UNSIGNED_INT,0,m.count||1)
    draws++;triangles+=m.length/3*(m.count||1)
  }
  function plane(kind){
    gl.bindVertexArray(null);gl.uniform1i(u.kind,kind)
    gl.drawArrays(gl.TRIANGLES,0,3);draws++;triangles++
  }
  function draw(frame){
    const {eye,target,time,weather,day}=frame
    draws=triangles=0
    gl.useProgram(program)
    const look=unit(target.map((x,i)=>x-eye[i]))
    const horizontal=Math.hypot(look[0],look[2]),right=horizontal?unit([-look[2],0,look[0]]):[-1,0,0]
    const up=[-look[1]*right[2],horizontal,look[1]*right[0]]
    const aspect=canvas.width/canvas.height
    gl.uniform1f(u.time,time);gl.uniform1f(u.aspect,aspect)
    gl.uniform1f(u.focal,Math.min(1.69,Math.max(1.08,aspect*1.87)))
    gl.uniform3fv(u.eye,eye);gl.uniform3fv(u.look,look);gl.uniform3fv(u.right,right);gl.uniform3fv(u.up,up)
    gl.uniform1f(u.weather,weather);gl.uniform1f(u.day,day)
    gl.uniform1i(u.economy,frame.quality<.76)
    const anchor=target.map((v,i)=>Math.round((v+(i===1?0:look[i]*7))*size/48)*48/size)
    gl.uniform3fv(u.anchor,anchor)
    prepare(frame)
    gl.bindFramebuffer(gl.FRAMEBUFFER,fb)
    texture(0,null)
    gl.viewport(0,0,size,size)
    gl.clear(gl.DEPTH_BUFFER_BIT)
    gl.uniform1i(u.pass,1)
    gl.enable(gl.POLYGON_OFFSET_FILL);gl.polygonOffset(1.3,2.)
    render(terrain,-1)
    for(const m of batches.values())if(m.kind!==13&&m.kind!==8&&m.kind!==4&&m.near<33*33)render(m,m.kind)
    gl.disable(gl.POLYGON_OFFSET_FILL)
    gl.bindFramebuffer(gl.FRAMEBUFFER,null)
    texture(0,shadows)
    gl.uniform1i(u.pass,0)
    gl.viewport(0,0,canvas.width,canvas.height);gl.clear(gl.DEPTH_BUFFER_BIT)
    render(terrain,-1)
    for(const m of batches.values())render(m,m.kind)
    if(frame.quality>.54)render(grass,-4)
    plane(-2);plane(-3)
    return {draws,triangles}
  }
  function dispose(){
    flush();release(terrain);release(grass)
    gl.deleteTexture(surface);gl.deleteTexture(shadows);gl.deleteFramebuffer(fb);gl.deleteProgram(program)
  }
  return {load,draw,registerMesh,dispose}
}
