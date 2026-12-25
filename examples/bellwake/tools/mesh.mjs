// BWM1. Two counts and three axis ranges, then 12 bytes/vertex and 16- or 32-bit indices.
export function encodeMesh({vertices,indices}) {
  const n=vertices.length/11, m=indices.length
  if(!Number.isInteger(n)||!n||!m||m%3)throw Error("Expected indexed triangles with 11 float lanes per vertex")
  const ranges=[0,0,0]
  for(let i=0;i<vertices.length;i+=11)for(let k=0;k<3;k++)ranges[k]=Math.max(ranges[k],Math.abs(vertices[i+k]))
  const width=n>65536?4:2
  const view=new DataView(new ArrayBuffer(24+12*n+width*m))
  view.setUint32(0,0x42574d31)
  view.setUint32(4,n,true);view.setUint32(8,m,true)
  ranges.forEach((r,k)=>view.setFloat32(12+4*k,r||1,true))
  let p=24
  for(let i=0;i<n;i++,p+=12)for(let k=0;k<3;k++){
    const offset=11*i+k
    const x=vertices[offset],normal=vertices[offset+3],color=vertices[offset+6]
    if(![x,normal,color].every(Number.isFinite))throw Error("Non-finite mesh data")
    view.setInt16(p+2*k,Math.round(32767*x/(ranges[k]||1)),true)
    view.setInt8(p+6+k,Math.round(127*Math.max(-1,Math.min(1,normal))))
    view.setUint8(p+9+k,Math.round(255*Math.max(0,Math.min(1,color))))
  }
  for(const index of indices){
    if(!Number.isInteger(index)||index<0||index>=n)throw Error("Invalid mesh index")
    if(width===2)view.setUint16(p,index,true)
    else view.setUint32(p,index,true)
    p+=width
  }
  return new Uint8Array(view.buffer)
}

export function decodeMesh(input) {
  const view=ArrayBuffer.isView(input)?new DataView(input.buffer,input.byteOffset,input.byteLength):new DataView(input)
  if(view.byteLength<24||view.getUint32(0)!==0x42574d31)throw Error("Expected a BWM1 mesh")
  const n=view.getUint32(4,true),m=view.getUint32(8,true),width=n>65536?4:2
  if(!n||!m||m%3||24+12*n+width*m!==view.byteLength)throw Error("Invalid BWM1 counts")
  const vertices=new Float32Array(n*11),indices=new Uint32Array(m)
  let p=24
  for(let i=0;i<n;i++,p+=12)for(let k=0;k<3;k++){
    const offset=11*i+k
    vertices[offset]=view.getInt16(p+2*k,true)*view.getFloat32(12+4*k,true)/32767
    vertices[offset+3]=view.getInt8(p+6+k)/127
    vertices[offset+6]=view.getUint8(p+9+k)/255
  }
  for(let i=0;i<m;i++,p+=width){
    indices[i]=width===2?view.getUint16(p,true):view.getUint32(p,true)
    if(indices[i]>=n)throw Error("Invalid mesh index")
  }
  return {vertices,indices}
}
