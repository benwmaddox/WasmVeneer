// Authoring only. Each route has a distinct outline, elevation and landmark layout.
// Keep object order deterministic: save slots are keyed by island and object index.
import {themes,pack,unpack} from './tools/level.mjs'
const {sin,cos,hypot,PI,max,min,exp}=Math
const routes=[
  // summit, hidden cove, guardian, relay finish, crossing, hill height, coastline lobes
  [[0,0],[0,0],[0,0],[0,0],[0,0],2,5],
  [[-16,16],[32,-9],[17,17],[-30,-6],[6,4],8,4],
  [[17,9],[-24,28],[-12,15],[32,-10],[-14,-4],10,3],
  [[0,22],[11,-36],[-24,2],[24,14],[14,-5],15,6],
  [[23,-2],[-33,-11],[0,25],[-18,23],[-9,8],5,7],
  [[2,9],[-14,-36],[23,-8],[-32,4],[-16,-5],17,5],
  [[-22,-4],[35,14],[4,22],[20,-19],[10,7],11,8],
  [[-17,18],[-32,-18],[16,-4],[22,22],[0,3],6,6],
  [[-22,8],[30,-22],[14,19],[-6,32],[4,-8],13,4],
  [[11,21],[-36,7],[-8,-6],[33,2],[-16,12],9,9],
  [[-12,25],[-8,-37],[25,4],[-32,-3],[9,-3],14,5],
  [[24,5],[25,-30],[-16,10],[6,32],[-11,-5],12,7],
  [[0,23],[36,3],[0,0],[-25,19],[16,12],18,6]
]
export function makeIsland(id){
  let seed=1823+id*373
  const rand=()=>((seed=(Math.imul(seed,1664525)+1013904223)>>>0)/4294967296)
  const [peak,cove,boss,finish,cross,height,lobes]=routes[id]
  // A tiny unmarked post office lies offshore in the direction of the cove.
  const bearing=Math.atan2(...cove)
  const post=[55*sin(bearing),55*cos(bearing)]
  const heights=[],paint=[],objects=[]
  const dist=(x,z,[a,b])=>hypot(x-a,z-b)
  const hill=(d,w)=>exp(-d*d/(w*w))
  for(let z=-64;z<=64;z+=2)for(let x=-64;x<=64;x+=2){
    const angle=Math.atan2(x,z),d=hypot(x,z)
    const shore=43+5*cos(lobes*angle+id)+3*sin(angle*3-id)-d
    const path=id?Math.abs(x-5*sin((z+25)*.15)):min(Math.abs(d-16),Math.abs(sin(angle*6))*d/6)
    let y=2.5+1.2*sin(x*.16+id)*cos(z*.13)+.42*sin(z*.34+x*.27)
    if(id){
      y+=height*hill(dist(x,z,peak),13)
      if([4,6,7,10].includes(id))y-=5*hill(d-21,4.3)*min(1,Math.abs(x)*.12)
      if(id===5)y-=6*hill(dist(x,z,peak),4)
      if(id===8)y-=5*hill(x+z*.25,4)
      if(id===2||id===3)y+=1.6*cos(z*.24+sin(x*.18))
      if(id===9)y+=sin(x*.4)*sin(z*.32)
      for(const marker of [boss,finish,cross,cove,[0,-25],[-8,-14],[8,-14]]){
        const t=hill(dist(x,z,marker),6)
        y+=t*(3.1-y)
      }
    }else{
      y=2.4+(y-2.5)*min(1,max(0,(d-16)*.12))+4*hill(d-33,7)*(z>0?min(1,z/12):.08)
    }
    y=min(y,shore*.63)
    y=max(y,2.3-dist(x,z,cove)*.45)
    if(id)y=max(y,2.2-dist(x,z,post)*.46)
    heights.push(Math.round(max(-6,y)*128)/128)
    paint.push(y<1?2:path<1.7?4:y>8||id===5?3:0)
  }
  function ground(x,z){
    const u=x/2+32,v=z/2+32,i=Math.floor(v)*65+Math.floor(u)
    const a=u%1,b=v%1
    return a+b<=1?heights[i]*(1-a-b)+heights[i+1]*a+heights[i+65]*b
      :heights[i+66]*(a+b-1)+heights[i+65]*(1-a)+heights[i+1]*(1-b)
  }
  function put(kind,x,z,radius,lift=0,variant=0,yaw=0,dx=0,dz=0){
    objects.push({kind,x,z,y:max(ground(x,z),kind===0?0:-.3)+lift,radius,variant,yaw,dx,dz})
  }
  put(0,0,-26,.45)
  put(10,-2.6,-22,.55,0,id,PI)
  if(!id){
    for(let i=0;i<12;i++){
      const a=i*PI/6
      put(6,16*sin(a),-16*cos(a),1.6,0,i+1,-a)
      for(const side of [-1,1]){
        const x=16*sin(a)+2.65*side*cos(a),z=-16*cos(a)+2.65*side*sin(a)
        put(1,x,z,.38,0,i)
      }
    }
    for(let i=0;i<5;i++)put(4,.55*sin(i),-24+i*1.55,.29,.75)
    put(11,0,0,1.15)
    for(let i=0;i<9;i++)put(7,5*sin(i*.698),5*cos(i*.698),1.65,1.5+i*.7)
  }else{
    put(6,0,-31,1.6)
    put(12,...cross,.7)
    put(11,peak[0],peak[1]-5,1.15)
    put(5,...boss,1.48,0,30+id%5,PI,1.75,.7)
    // Ten bells. Seven for exploration, one each for a guardian, relay and exchange.
    put(3,0,-19,.48,.68)
    put(3,...peak,.48,.8)
    put(3,...cove,.48,.75)
    put(3,...cross,.48,5.35)
    put(3,-8,-14,.48,2.75)
    put(3,8,-14,.48,4.5)
    put(3,-peak[0]*.68,31,.48,.75)
    put(3,...boss,.48,1,1)
    put(3,...finish,.48,.72,2)
    put(3,4,-23,.48,.75,3)
    put(9,-8,-14,1)
    put(11,8,-14,1.15)
    put(7,...cross,2,3.8,0,0,2.4,0)
    for(let i=1;i<=3;i++){
      const x=cross[0]-i*3.1,z=cross[1]-i
      put(7,x,z,1.75,(3.8-i*1.18)+ground(...cross)-max(ground(x,z),-.3),0,0,0,i%2)
    }
    put(11,cross[0],cross[1]-3,1.15)
    put(15,-4,-20,1.7)
    put(12,-4,-20,.56)
    put(15,...finish,2,0,1)
    put(12,...finish,.56)
    for(let i=0;i<36;i++){
      const a=i*PI/18,d=12+i%3*1.6
      put(4,d*sin(a),d*cos(a),.29,.74)
    }
    for(let i=0;i<8;i++){
      const a=PI*(i/5-.66)
      put(5,22*sin(a),21*cos(a),.65,0,((id-1)*5+i)%30,a+PI,3*cos(a),-3*sin(a))
    }
  }
  const protectedSites=objects.slice()
  // Scenery stays clear of the starting view and the authored paths.
  for(let i=0;i<1550;i++){
    const x=rand()*96-48,z=rand()*96-48,y=ground(x,z)
    if(y<.35)continue
    const kind=i<360?(rand()<.57?1:2):8
    if(kind!==8){
      const a=Math.atan2(x,z),d=hypot(x,z)
      if(!id&&(d<20||Math.abs(sin(a*6))*d<11))continue
      if(Math.abs(x)<3.2&&z<2)continue
      if(protectedSites.some(o=>hypot(x-o.x,z-o.z)<o.radius+2.1))continue
    }
    const r=kind===1?.32+.29*rand():kind===2?.4+1.35*rand():.24+.45*rand()
    put(kind,x,z,r,kind===2?-.16:0,i%5,rand()*6.28)
  }
  if(id){
    put(10,...post,.6,0,100+id,bearing+PI)
    put(1,post[0]+2,post[1]+1,.42)
    put(12,post[0]-1.5,post[1]+1,.7,0,0,bearing+PI)
    put(11,cove[0]+sin(bearing)*2,cove[1]+cos(bearing)*2,1.15)
  }
  return {id,theme:id,name:themes[id],heights,paint,objects}
}
export function buildIsland(id){
  const bytes=pack(makeIsland(id))
  const level=unpack(bytes)
  if(level.id!==id||level.objects.filter(o=>o.kind===3).length!==(id?10:0))throw Error('Bad island '+id)
  return bytes
}
