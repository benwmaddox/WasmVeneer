// Bellwake geometry. One local-space mesh per species and detail level, shared
// by every instance. Colors are sRGB. The last two lanes select shading and rig.
const {sin,cos,PI,abs,max,min}=Math, TAU=2*PI
const bark=0x86462c, dark=0x28233a, gold=0xffbf32, cream=0xffedc4, white=0xfffffa
const fur=0xfaa55e, teal=0x167685, scarlet=0xef2637, leather=0xa45131
const dot=(a,b)=>a[0]*b[0]+a[1]*b[1]+a[2]*b[2]
const cross=(a,b)=>[a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]]
const unit=a=>{const len=Math.sqrt(dot(a,a))||1;return a.map(t=>t/len)}
const sub=(a,b)=>a.map((t,i)=>t-b[i])
const offset=(a,b,s)=>a.map((t,i)=>t+b[i]*s)
const rgb=c=>[(c>>16)/255,(c>>8&255)/255,(c&255)/255]
const tint=(c,s)=>rgb(c).map(x=>min(x*s,1))
const spring=0xd82940
// Each palette has a dark and a sunlit leaf pigment.
const leaves=[
 [0x157759,0x88c943],[0x34763a,0xc6db45],[0x557e42,0x9eb443],
 [0x2b646e,0xc1effc],[0x1f757f,0x79ce89],[0x663340,0xf46b36],
 [0xd76588,0xffb7bf],[0x0e9673,0x87d962],[0xaa402a,0xf9ad32],
 [0x4b3a91,0xc588ff],[0x0e717b,0xb2e5fa],[0x165552,0x7da676],[0xc85f2e,0xffdf52]
]
export function makeModel(kind,variant=0,lod=1,theme=0){
 const vertices=[],indices=[]
 const high=lod>0
 let material=0,part=0,seed=37+variant*8+kind*11
 function random(){seed=(Math.imul(seed,1664525)+1013904223)>>>0;return seed/4294967296}
 function vertex(p,n,c){
   const i=vertices.length/11
   vertices.push(...p,...n,...(typeof c==='number'?rgb(c):c),material,part)
   return i
 }
 function triangle(a,b,c,color){
   const n=unit(cross(sub(b,a),sub(c,a)))
   indices.push(vertex(a,n,color),vertex(b,n,color),vertex(c,n,color))
 }
 function quad(a,b,c,d,col){triangle(a,b,c,col);triangle(a,c,d,col)}
 // Connect circular sections. Flat caps use a separate normal from the wall.
 function join(a,b,n){
   for(let i=0;i<n;i++){const j=(i+1)%n;indices.push(a+i,b+i,b+j,a+i,b+j,a+j)}
 }
 function orb(x,y,z,rx,ry,rz,c,n=high?10:6,m=Math.max(3,n>>1),roll=0){
   const cr=cos(roll),sr=sin(roll)
   for(let j=0;j<=m;j++){
     const h=j*PI/m-PI/2
     const a=vertices.length/11
     for(let i=0;i<n;i++){
       const t=i*TAU/n, u=sin(t)*cos(h),v=sin(h),w=cos(t)*cos(h)
       const normal=unit([cr*u/rx-sr*v/ry,sr*u/rx+cr*v/ry,w/rz])
       vertex([x+u*rx*cr-v*ry*sr,y+u*rx*sr+v*ry*cr,z+w*rz],normal,c)
     }
     if(j)join(a-n,a,n)
   }
 }
 function rod(a,b,r,s,c,n=high?9:5,cap=true){
   const d=unit(sub(b,a)),u=unit(cross(d,abs(d[1])>.9?[0,0,1]:[0,1,0])),v=cross(d,u)
   const slope=(r-s)/(Math.hypot(...sub(b,a))||1)
   const start=vertices.length/11
   for(const [o,size] of [[a,r],[b,s]]){
     for(let i=0;i<n;i++){
       const t=i*TAU/n, p=offset(u.map(z=>z*cos(t)),v,sin(t))
       vertex(offset(o,p,size),unit(offset(p,d,slope)),c)
     }
   }
   join(start,start+n,n)
   if(cap)for(const [o,size,dir] of [[a,r,-1],[b,s,1]]){
     if(!size)continue
     const normal=d.map(z=>z*dir),center=vertex(o,normal,c)
     for(let i=0;i<n;i++){
       const t=i*TAU/n
       vertex(offset(offset(o,u,size*cos(t)),v,size*sin(t)),normal,c)
       indices.push(center,center+i+1,center+1+(i+1)%n)
     }
   }
 }
 function column(x,y,z,r,s,h,c,n,cap=true){rod([x,y,z],[x,y+h,z],r,s,c,n,cap)}
 function box(x,y,z,w,h,d,c){
   for(let j=0;j<3;j++)for(const sign of [-1,1]){
     const u=(j+1)%3,v=(j+2)%3
     const p=[x,y,z],extent=[w,h,d],normal=[0,0,0]
     normal[j]=sign
     p[j]+=sign*extent[j]*.5
     const base=vertices.length/11
     for(const [a,b] of [[-1,-1],[1,-1],[1,1],[-1,1]]){
       const q=p.slice()
       q[u]+=a*extent[u]*.5;q[v]+=b*extent[v]*.5
       vertex(q,normal,c)
     }
     indices.push(base,base+1,base+2,base,base+2,base+3)
   }
 }
 function hoop(x,y,z,r,thick,c,n=high?18:10,arc=TAU){
   const m=high?7:4
   for(let j=0;j<=n;j++){
     const a=j*arc/n,b=vertices.length/11
     for(let i=0;i<m;i++){
       const t=i*TAU/m,rad=r+thick*cos(t)
       vertex([x+rad*cos(a),y+rad*sin(a),z+thick*sin(t)],[cos(a)*cos(t),sin(a)*cos(t),sin(t)],c)
     }
     if(j)join(b-m,b,m)
   }
 }
 function courier(){
   // Tawny cat courier with a peaked cap, long scarf and brass mail clasp.
   const coat=kind===0?teal:[0x4663b0,0xc76d37,0x713d8e,0x168778][variant%4]
   const skin=kind===0?fur:[0xac6e49,0xf1e3c7,0xa6b1c3,0xe5823c][variant%4]
   const hat=kind===0?0x1e4969:coat
   const cloth=kind===0?scarlet:gold
   const detail=high?18:9
   part=1
   orb(0,.58,0,.318,.363,.255,coat,detail)
   orb(0,.4,0,.292,.16,.22,0x21364f)
   for(const side of [-1,1]){
     part=side===1?2:3
     rod([side*.14,.39,0],[side*.158,.15,0],.109,.103,0x263348)
     orb(side*.158,.116,.047,.133,.118,.202,0x6b3628)
     orb(side*.158,.056,.045,.139,.053,.207,0x422a2a)
     column(side*.158,.176,0,.12,.132,.056,leather)
     part=side===1?4:5
     rod([side*.255,.727,0],[side*.375,.476,.02],.11,.093,coat)
     orb(side*.37,.467,.022,.104,.085,.104,gold)
     orb(side*.38,.411,.033,.101,.112,.102,cream)
   }
   part=1
   orb(0,1.16,0,.459,.408,.409,skin,detail,high?12:6)
   orb(0,1.045,.169,.427,.244,.275,cream,detail)
   for(const side of [-1,1]){
     // Round triangular ears with dark point, rose inset and cream cheek tufts.
     rod([side*.294,1.355,-.008],[side*.414,1.712,-.07],.17,.023,skin,8)
     rod([side*.32,1.39,.09],[side*.409,1.664,.002],.087,.009,0xf0806c,7)
     rod([side*.394,1.66,-.056],[side*.42,1.747,-.075],.05,.014,0x72301e,7)
     orb(side*.164,1.172,.37,.054,.078,.039,dark)
     orb(side*.175,1.199,.403,.017,.022,.013,white,7)
     orb(side*.263,1.084,.367,.062,.028,.018,0xff967b,8)
     orb(side*.048,1.041,.42,.069,.052,.031,0xfff6dd,8)
     if(high)rod([side*.278,1.063,.322],[side*.492,1.093,.35],.009,.003,0x825545,5)
   }
   for(const side of [-1,1]){
     orb(side*.266,1.288,-.291,.041,.098,.024,0xbe5e31,8,4,-side*.33)
     orb(side*.35,1.241,-.237,.031,.073,.021,0xd36535,8,4,-side*.4)
   }
   orb(0,1.083,.449,.041,.028,.023,0x462328)
   orb(0,1.44,.016,.377,.152,.366,hat,detail)
   orb(0,1.492,.004,.373,.119,.355,coat,detail)
   orb(0,1.398,.305,.315,.04,.22,hat,detail)
   orb(0,1.484,.368,.079,.08,.024,gold)
   orb(0,1.617,.002,.046,.037,.046,gold)
   orb(0,.862,.006,.38,.117,.349,cloth,detail)
   orb(-.25,.86,-.241,.12,.114,.118,cloth)
   // The UV-free curved scarf is skinned along -Z in the vertex shader.
   part=6
   for(let j=0;j<10;j++){
     const p=(i,u)=>[-.238-i*.041,.84+u*.098-.122*sin(i*.247),-.275-.079*i]
     quad(p(j,-1),p(j,1),p(j+1,1),p(j+1,-1),j===8?0xff9347:cloth)
   }
   part=1
   rod([.254,.802,.059],[-.246,.45,.163],.034,.034,leather)
   box(.033,.573,-.249,.453,.36,.181,0x76412b)
   box(.033,.628,-.344,.471,.203,.069,0xc77a39)
   box(.033,.596,-.389,.232,.131,.018,cream)
   for(const side of [-1,1])rod([.033+side*.112,.655,-.404],[.033,.581,-.404],.009,.009,leather,5)
   orb(.033,.569,-.412,.032,.031,.016,gold,8)
   part=7
   rod([.087,.357,-.168],[.35,.236,-.449],.071,.093,skin)
   rod([.35,.236,-.449],[.471,.408,-.582],.093,.102,skin)
   orb(.35,.236,-.449,.093,.09,.093,skin)
   orb(.477,.431,-.59,.103,.14,.105,cream)
   if(kind===0){
     part=8
     for(const side of [-1,1]){
       const apex=[0,1.99,.32],tip=[side*1.43,1.674,-.38],tail=[0,1.802,-.68]
       triangle(apex,tip,tail,cream)
       triangle(apex,tip,[side*.89,1.7,-.49],scarlet)
       rod(apex,tip,.036,.022,leather,6)
       rod([side*.97,1.72,-.205],[side*.376,.518,.027],.012,.012,leather,5)
     }
   }
 }

 function tree(){
   const [shade,leaf]=leaves[theme], conifer=[3,10,11].includes(theme), palm=[2,7].includes(theme)
   const shape=variant%3
   material=6
   const h=(palm?6.5:conifer?4.9:4.6)+shape*.38, lean=.3*shape
   const wood=theme===3?0x666876:bark
   rod([0,-.58,0],[lean,h,0],1.12,.47,wood,high?10:6)
   if(high)for(let j=0;j<5;j++){
     const a=j*TAU/5
     rod([0,1.46,0],[1.42*sin(a),-.12,1.42*cos(a)],.531,.26,wood,6)
   }
   if(conifer){
     material=1
     for(let i=0;i<4;i++){
       const y=h*.415+i*1.633,r=3.54-i*.57
       column(lean,y,0,r,.033,3.79,shade,12)
       column(lean,y+(theme===11?.655:.356),0,r*.912,.047,3.64,leaf,12)
     }
   }else if(palm){
     material=1
     for(let i=0;i<11;i++){
       const a=i*2.4, len=4.27+.51*sin(a*7),height=.776+1.155*sin(a)
       const pt=(t,u)=>[lean+sin(a)*t*len+cos(a)*u,h+4*t*(1-t)+height*t-t*t*.92-.364*abs(u),cos(a)*t*len-sin(a)*u]
       for(let j=0;j<5;j++)for(const side of [-1,1]){
         const p=j/5,q=(j+1)/5
         quad(pt(p,0),pt(p,sin(p*PI)*side*.72),pt(q,sin(q*PI)*side*.72),pt(q,0),side<0?shade:leaf)
       }
     }
     for(let j=0;j<4;j++)orb(lean+.52*sin(j*1.57),h-.21,.52*cos(j*1.57),.48,.62,.49,0x9f581e,7)
   }else{
     for(let i=0;i<5;i++){
       const a=i*2.4, x=lean+sin(a)*1.85,z=cos(a)*1.85,y=h+random()*1.37
       material=6
       if(high)rod([lean,h*.56,0],[x,y,z],.428,.214,wood,6)
       material=1
       orb(x,y,z,2.177,1.85,2.106,tint(leaf,.74+random()*.22),high?9:6)
       if(high){
         orb(x*1.15,y-.986,z*1.15,1.42,1.06,1.36,shade,7)
         orb(x,y+1.09,z,1.576,1.192,1.407,tint(leaf,1.106),7)
       }
     }
     orb(lean,h+2.125,0,2.967,2.064,2.712,leaf,high?12:7)
     if(high)for(let i=0;i<11;i++){
       const a=i*2.4
       orb(lean+sin(a)*3.09,h-.31+random()*1.19,cos(a)*3.09,.316,.315,.32,theme===1?0xff3934:theme===9?0x91f9ff:0xffc947,6)
     }
   }
 }
 function bell(x,y,z,s){
   material=2
   column(x,y+.183*s,z,.692*s,.56*s,.2*s,gold,12)
   column(x,y+.38*s,z,.562*s,.465*s,.52*s,0xffab1d,12)
   orb(x,y+.862*s,z,.469*s,.355*s,.469*s,gold,12)
   column(x,y+.151*s,z,.712*s,.712*s,.103*s,0xffdb4e,14)
   orb(x,y+.101*s,z,.185*s,.191*s,.185*s,0xcc6519)
   hoop(x,y+1.25*s,z,.16*s,.057*s,gold,10)
   column(x,y+.42*s,z,.562*s,.56*s,.044*s,0xffeb78,12)
   material=0
 }
 function gem(x,y,z,r,c){
   for(let i=0;i<6;i++){
     const a=i*TAU/6,b=(i+1)*TAU/6
     const p=[x+r*.68*cos(a),y+r*.82,z+r*.68*sin(a)],q=[x+r*.68*cos(b),y+r*.82,z+r*.68*sin(b)]
     triangle(p,q,[x,y+1.86*r,z],tint(c,1.23-.06*(i%3)))
     triangle(q,p,[x,y,z],tint(c,.83+.075*(i%3)))
   }
 }
 function enemy(){
   const s=variant%5,boss=variant>=30
   const color=[0x7f548c,0xd34868,0x007e89,0x5c53ae,0xb25535,0x263356][(Math.floor(variant/5)+s)%6]
   const d=high?12:7
   orb(0,.79,0,.923,.729,.824,color,d)
   orb(0,.696,.57,.714,.46,.352,0x30273f,d)
   for(const side of [-1,1]){
     orb(side*.254,.763,.882,.088,.155,.057,0xffca45,7,4,side*-.26)
     orb(side*.272,.824,.921,.032,.041,.018,cream,6)
     rod([side*.099,.91,.92],[side*.472,1.041,.746],.074,.097,dark,6)
     if(s!==3){
       part=side<0?2:3
       orb(side*.481,.143,.179,.33,.196,.45,0x3a2533,7)
       part=0
     }
     if(s===0||s===2){
       rod([side*.53,1.073,.175],[side*1.011,1.61,.487],.219,.006,cream,8)
       orb(side*.834,.446,.287,.255,.336,.335,color,7)
     }else if(s===1){
       orb(side*.43,1.531,-.113,.214,.574,.188,color,7,4,-.46*side)
       orb(side*.45,1.56,.029,.125,.407,.086,0xff9b8a,7,4,-.46*side)
     }else if(s===3){
       part=side<0?9:10
       triangle([side*.592,.67,0],[side*1.99,1.63,-.32],[side*1.41,.57,0],color)
       triangle([side*.552,.95,0],[side*1.41,.57,0],[side*.95,.266,.05],color)
       rod([side*.67,.89,.022],[side*1.99,1.63,-.32],.103,.03,dark,5)
       part=0
     }
   }
   if(s===4){
     part=11
     for(let j=0;j<8;j++)rod([0,.62,0],[1.22*sin(j*PI/4),.61,1.22*cos(j*PI/4)],.237,.052,gold,5)
     part=0
   }else if(!boss&&s!==1){
     orb(0,1.442,-.047,.664,.291,.66,tint(color,1.23),d)
     rod([0,1.46,-.119],[0,1.891,-.346],.246,.022,gold,7)
   }
   if(boss){
     material=2
     column(0,1.322,0,.526,.6,.26,gold,12)
     for(let j=0;j<6;j++)column(.48*sin(j*PI/3),1.57,.48*cos(j*PI/3),.177,.01,.362,gold,7)
     material=3
     gem(0,1.335,.609,.174,0xf34055)
   }
 }
 function portal(){
   const locked=variant<0
   const stone=locked?0x62647a:0xe6c78b, metal=locked?0x413f5c:0x237b85
   const colors=[0xffd652,0xff6650,0xffb339,0x7bdafd,0xa0fd86,0xff5539,0xff91da,0x3dd7ca,0xff8446,0xbd8aff,0x82e9fd,0x6199de,0xffef92]
   const key=colors[abs(variant)%13]
   for(const side of [-1,1]){
     box(side,-.034,0,.647,.32,.812,metal)
     box(side,.169,0,.551,.125,.617,stone)
     column(side,.211,0,.244,.19,1.126,stone,8)
     column(side,.25,0,.266,.26,.084,gold,8)
     column(side,1.28,0,.219,.293,.165,metal,8)
     column(side,1.444,0,.31,.307,.09,gold,8)
     if(high){
       column(side,.44,0,.246,.227,.159,metal,8)
       for(const face of [-1,1])gem(side,.757,face*.225,.137,key)
     }
   }
   hoop(0,1.49,0,1,.212,stone,22,PI)
   for(const side of [-1,1])hoop(0,1.49,.155*side,1,.058,metal,20,PI)
   for(let i=1;i<8;i++){
     const t=i*PI/8
     orb(cos(t),1.49+sin(t),0,.175,.183,.237,gold,7)
   }
   material=3
   gem(0,2.202,0,.367,locked?0x88849c:key)
   material=locked?5:4
   for(let i=0;i<22;i++){
     const t=i*PI/22,v=(i+1)*PI/22
     triangle([0,1.49,0],[cos(t),1.49+sin(t),0],[cos(v),1.49+sin(v),0],key)
   }
   quad([-1,0,0],[1,0,0],[1,1.49,0],[-1,1.49,0],key)
   material=0
   if(locked){
     for(const face of [-1,1]){
       hoop(0,1.189,face*.046,.165,.048,gold,10,PI)
       box(0,1.011,face*.05,.483,.388,.067,gold)
       orb(0,1.034,face*.09,.052,.072,.018,dark)
     }
   }
 }
 if(kind===0||kind===10)courier()
 else if(kind===1)tree()
 else if(kind===2){
   const c=[0x8d8082,0x787c82,0xa59875,0x959d99][variant%4]
   const n=high?10:7, base=vertices.length
   orb(0,.457,0,1,1.14,.96,c,n,high?6:4)
   for(let i=base;i<vertices.length;i+=11){
     const x=vertices[i], y=vertices[i+1], z=vertices[i+2], d=1+.071*sin(5*x+7*z+4*y)
     vertices[i]*=d;vertices[i+2]*=d;vertices[i+1]=Math.min(y,1.412+.1*x)
     if(y>1.23&&theme!==5){
       const moss=[3,10].includes(theme)?white:theme===2?0xdeac64:leaves[theme][0]
       vertices.splice(i+6,3,...tint(moss,1.185))
     }
   }
 }else if(kind===3)bell(0,0,0,1.16)
 else if(kind===4){material=3;gem(0,0,0,1,0x2cdbff)}
 else if(kind===5)enemy()
 else if(kind===6)portal()
 else if(kind===7){
   column(0,.02,0,.74,.967,.318,0x77513d,16)
   column(0,.338,0,1,1,.146,0xe6bd75,16)
   column(0,.484,0,1,.974,.116,leaves[theme][1],16)
   if(high)for(let i=0;i<12;i++){
     const a=i*TAU/12
     orb(sin(a)*.931,.484,cos(a)*.931,.083,.072,.084,leaves[theme][0],5)
   }
 }else if(kind===8){
   material=1
   const flower=[0xffd331,0xff6b52,0xfffbe1,0xea85ff][variant%4]
   for(let i=0;i<(high?7:4);i++){
     const a=i*2.4,h=.42+random()*.76
     triangle([-.154,0,0],[.154,0,.06],[sin(a)*.678,h,cos(a)*.678],tint(leaves[theme][1],.75+.25*random()))
   }
   for(let i=0;i<(high?3:1);i++){
     const x=.411*sin(i*2.4),z=.411*cos(i*2.4),y=.86+i*.153
     rod([x*.45,0,z*.45],[x,y,z],.047,.029,0x4a8e38,4,false)
     for(let j=0;j<5;j++){
       const a=j*TAU/5,b=(j+1)*TAU/5
       if(high)orb(x+.154*sin(a),y+.059,z+.154*cos(a),.135,.061,.135,flower,5,2)
       else triangle([x,y,z],[x+.342*sin(a),y+.132,z+.342*cos(a)],[x+.342*sin(b),y+.132,z+.342*cos(b)],flower)
     }
     if(high)orb(x,y+.102,z,.126,.103,.126,0xffb420,5)
   }
 }else if(kind===9){
   box(0,1,0,1.97,1.97,1.97,0x99542a)
   for(const s of [-1,1]){
     for(const t of [-1,1]){
       box(.884*s,1+.884*t,0,.246,.243,2.02,0xe3a54f)
       box(0,1+.884*t,.884*s,2.02,.246,.243,0xe3a54f)
       box(.884*s,1,.884*t,.25,2.02,.25,0xf5bf69)
     }
     rod([-.76,.273,s*.967],[.76,1.742,s*.967],.134,.134,0xda8c3a,5)
     rod([s*.967,.273,-.76],[s*.967,1.742,.76],.134,.134,0xda8c3a,5)
   }
 }else if(kind===11){
   column(0,0,0,1,.96,.143,0x633643,16)
   column(0,.142,0,.93,.904,.103,spring,16)
   column(0,.245,0,.875,.826,.037,gold,16)
   column(0,.282,0,.756,.713,.018,spring,16)
   for(const s of [-1,1])quad([0,.303,.51],[s*.47,.303,-.095],[s*.347,.303,-.25],[0,.303,.21],cream)
 }else if(kind===12){
   column(0,0,0,.33,.19,.372,leather,8)
   column(0,.14,0,.078,.047,2.86,0xffe2a2,7)
   orb(0,3.09,0,.15,.15,.15,gold,8)
   part=12
   quad([0,2.96,0],[.82,2.96,0],[.82,2.08,0],[0,2.08,0],scarlet)
   triangle([.82,2.96,0],[1.48,2.96,0],[.82,2.43,0],scarlet)
   triangle([.82,2.08,0],[1.48,2.08,0],[.82,2.55,0],scarlet)
 }else if(kind===13){material=3;gem(0,-.84,0,1,0xffdb65)}
 return {vertices:new Float32Array(vertices),indices:new Uint32Array(indices)}
}
