// Shared forward and sun-depth projection. Camera basis is supplied by the host.
export const vertex = `#version 300 es
precision highp float;
layout(location=0) in vec3 position;
layout(location=1) in vec3 normal;
layout(location=2) in vec3 tint;
layout(location=3) in vec2 rig;
layout(location=4) in vec4 place;
layout(location=5) in vec4 state;
uniform int kind,pass;
uniform float time,aspect,focal;
uniform vec3 eye,look,right,up,anchor;
out vec3 P,N,C,L,D;
out vec2 local;
flat out int mat;
mat2 turn(float a){float c=cos(a),s=sin(a);return mat2(c,s,-s,c);}
void main(){
 vec3 p=position,n=normal;
 mat=int(rig.x+.5);
 int part=int(rig.y+.5);
 float scale=state.x,angle=state.y,phase=state.z;
 float anim=time+phase;
 C=tint;
 local=kind==-1?vec2(rig.y,0.):p.xy;
 if(kind>=0){
   if(kind==8)scale*=.71;
   if(kind==0||kind==10){
     bool hero=kind==0;
     float stride=hero?phase:0.;
     bool flying=stride< -2.5,swim=stride< -1.5&&!flying;
     float swing=stride<0.?0.:sin(stride);
     scale/=hero?.45:.55;
     if(part==8&&!flying)p=vec3(0.);
     if(part==2||part==3||part==4||part==5){
       bool leg=part<=3;
       float side=part==2||part==4?1.:-1.;
       float a=(leg?.81:-.77)*swing*side;
       if(stride<0.)a=leg?-.66+.32*side:1.2;
       if(swim)a=sin(8.*time)*side;
       vec2 pivot=vec2(leg?.37:.71,0.);
       p.yz=pivot+turn(a)*(p.yz-pivot);
       n.yz=turn(a)*n.yz;
       if(!leg&&stride<0.)p.x+=side*.216;
     }
     if(part==6){
       float f=max(0.,-p.z-.275);
       p.x+=sin(time*5.+p.z*5.)*f*.105;
       p.y+=f*(.196*sin(time*4.+p.z*7.)-.174+.37*abs(swing));
     }
     if(part==7)p.x+=max(0.,-.18-p.z)*.43*sin(3.*time+phase);
     if(swim){p.yz=turn(.65)*(p.yz-vec2(.62,0.))+vec2(.62,0.);n.yz=turn(.65)*n.yz;}
     p.y+=abs(swing)*.087+.014*sin(3.1*time+place.z)*p.y;
   }else if(kind==5){
     if(part==2||part==3)p.z+=.187*(part==2?1.:-1.)*sin(8.*time+place.x);
     if(part==9||part==10)p.y+=.63*sin(time*10.6+place.z)*max(0.,abs(p.x)-.6);
     if(part==11)p.xz=turn(time*4.7)*p.xz;
     p.y*=1.+.046*sin(4.3*time+place.x);
   }else if(kind==1||kind==8){
     float wind=sin(1.84*time+place.x*.78+place.z*.51+p.y*.226);
     p.x+=wind*max(p.y,0.)*(kind==1?.032:.143);
     C*=.97+.05*sin(place.z+place.x*3.);
   }else if(kind==7){
     p.y/=scale;
   }else if(kind==12&&part==12){
     p.z+=p.x*.162*sin(5.*time+p.x*4.);
   }
   mat2 yaw=turn(-angle);
   p.xz=yaw*p.xz;n.xz=yaw*n.xz;
   p=p*scale+place.yzw;
 }else if(kind==-2){
   p=vec3(eye.x+float(gl_VertexID==1?1200:-400),0.,eye.z+float(gl_VertexID==2?1200:-400));
 }else if(kind==-4){
   p.x+=normal.y*.063*sin(2.6*time+p.x+p.z);
   n=vec3(0.,1.,0.);
 }
 P=p;N=n;D=P-eye;
 vec3 delta=p-anchor;
 L=vec3(delta.x+.58*delta.y,delta.z-.42*delta.y,-delta.y)/vec3(24.,24.,35.);
 float z=dot(D,look);
 gl_Position=vec4(dot(D,right)*focal/aspect,dot(D,up)*focal,z*1.00085-.156,z);
 if(pass==1)gl_Position=vec4(L,1.);
 if(kind==-3){
   vec2 uv=vec2(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.);
   gl_Position=vec4(uv,1,1);
   D=look+(uv.x*right*aspect+uv.y*up)/focal;
 }
}`

export const fragment = `#version 300 es
precision highp float;
precision highp int;
precision highp sampler2DShadow;
uniform highp sampler2DShadow sunDepth;
uniform highp sampler2D elevation;
uniform float day,time,weather,texel;
uniform bool economy;
uniform int pass,kind,theme;
uniform vec3 hero;
in vec3 P,N,C,L,D;
in vec2 local;
flat in int mat;
out vec4 pixel;
const vec3 sun=vec3(-.471,.813,.341);
float hash(vec2 p){
 vec3 a=fract(p.xyx*.1031);a+=dot(a,a.yxz+33.33);
 return fract((a.x+a.y)*a.z);
}
float noise(vec2 p){
 vec2 q=floor(p),s=fract(p);
 s=s*s*(3.-2.*s);
 return mix(mix(hash(q),hash(q+vec2(1,0)),s.x),mix(hash(q+vec2(0,1)),hash(q+1.),s.x),s.y);
}
vec3 air(){
 vec3 c=mix(vec3(.21,.25,.49),vec3(1.,.76,.55),smoothstep(0.,.47,day));
 return mix(mix(c,vec3(.76,.92,.995),smoothstep(.46,.92,day)),vec3(.58,.68,.76)*(.45+.55*day),weather*.84);
}
vec3 sky(vec3 d){
 vec3 horizon=air();
 vec3 top=mix(vec3(.025,.05,.19),vec3(.049,.48,.893),day);
 if(theme==9)top=mix(top,vec3(.32,.19,.61),.52);
 if(theme==5)top=mix(top,vec3(.74,.26,.21),.4);
 float h=max(0.,d.y);
 vec3 c=mix(horizon,top,smoothstep(0.,.67,h));
 vec2 dir=normalize(d.xz+vec2(.0001));
 vec3 light=normalize(vec3(-.58,.37,.74));
 float glow=max(0.,dot(d,light));
 if(day<.47){
   vec2 stars=d.xz/(1.+h)*260.;
   c+=smoothstep(.993,1.,hash(floor(stars)))*(1.-smoothstep(.04,.28,length(fract(stars)-.5)))*(1.-day*2.)*smoothstep(.08,.47,h);
 }
 // Broad wind-driven cloud bands with dense, sunlit tops.
 vec2 p=d.xz/(.11+h)*vec2(1.05,1.46)+vec2(time*.007,0.);
 float cl=noise(p*1.44)*.719+.208*noise(p*3.7)+.073*noise(p*8.);
 float lit=noise(p*1.44+vec2(-.03,.18));
 vec3 cloud=mix(vec3(.71,.79,.93),vec3(1.,.994,.932),smoothstep(.32,.65,lit+.18*glow));
 c=mix(c,cloud*mix(vec3(.26,.32,.55),vec3(1),day),smoothstep(.534-weather*.14,.625-weather*.13,cl)*smoothstep(.022,.115,h));
 c+=vec3(1.,.76,.44)*(.38*pow(glow,18.)+.32*pow(glow,96.));
 c+=vec3(1.,.93,.84)*(1.-smoothstep(.047,.05,length(d-light)));
 if(h<.24){
   for(int i=0;i<2;i++){
     float k=float(i);
     vec2 q=dir*(3.5+k*3.8)+k*39.;
     float ridge=(.206-.061*k)*(.76*noise(q)+.23*noise(q*3.)+.081*noise(q*9.))-.034;
     vec3 mountain=mix(vec3(.33,.56,.71),vec3(.18,.45,.58),k)*(.38+.62*day);
     c=mix(c,mix(mountain,horizon,.38+max(0.,ridge-h)*1.4),1.-smoothstep(ridge-.001,ridge+.001,h));
   }
 }
 return mix(c,horizon,weather*.46);
}
float shade(){
 vec3 uv=L*.5+.5;
 float edge=max(abs(L.x),abs(L.y));
 if(edge>.993||uv.z<.01||uv.z>.99)return 1.;
 uv.z-=.00064;
 if(economy)return mix(texture(sunDepth,uv),1.,smoothstep(.84,.993,edge));
 vec2 a=vec2(.37,1.)*texel;
 float s=texture(sunDepth,uv+vec3(a,0.))+texture(sunDepth,uv-vec3(a,0.))+
         texture(sunDepth,uv+vec3(a.y,-a.x,0.))+texture(sunDepth,uv+vec3(-a.y,a.x,0.));
 return mix(.25*s,1.,smoothstep(.84,.993,edge));
}
float bed(vec2 xz){
 vec2 q=clamp(xz*.5+32.,vec2(0),vec2(63.999));
 ivec2 ij=ivec2(q);
 vec2 t=fract(q);
 float a=texelFetch(elevation,ij,0).r,b=texelFetch(elevation,ij+ivec2(1,0),0).r;
 float c=texelFetch(elevation,ij+ivec2(0,1),0).r,d=texelFetch(elevation,ij+ivec2(1,1),0).r;
 return t.x+t.y<1.?a+(b-a)*t.x+(c-a)*t.y:d+(b-d)*(1.-t.y)+(c-d)*(1.-t.x);
}
vec3 water(vec3 d,float distance){
 vec2 p=P.xz;
 float depth=max(0.,-bed(p));
 float swell=noise(p*.85+time*.23);
 float ripple=noise(p*vec2(2.3,7.7)-time*.61);
 float wave=.42*swell+.58*ripple;
 vec3 c=mix(vec3(.034,.46,.73),vec3(.12,.83,.78),exp(-depth*.38));
 c=mix(c,vec3(.53,.94,.8),.75*exp(-depth*1.8));
 float foam=1.-smoothstep(.024,.094,abs(depth-.23-.094*sin(time*2.+p.x*.42)-.18*wave));
 c=mix(c,vec3(.92,1.,.988),max(foam,1.-smoothstep(.03,.13,depth)));
 c+=.12*(wave-.46)+.38*smoothstep(.66,.76,wave);
 float sunbeam=pow(max(dot(normalize(d.xz),vec2(-.617,.787)),0.),36.);
 c+=vec3(1.,.78,.43)*sunbeam*smoothstep(.42,.75,wave);
 c*=mix(vec3(.28,.39,.62),vec3(1),day)*(.77+.23*shade());
 return mix(c,air(),smoothstep(29.,128.,distance));
}
void main(){
 if(pass==1){pixel=vec4(1);return;}
 vec3 d=normalize(D); float dist=length(D);
 if(kind==-3){pixel=vec4(sky(d),1.);return;}
 if(kind==-2){pixel=vec4(water(d,dist),1.);return;}
 if(kind==-4&&dist>23.)discard;
 vec3 n=normalize(N),c=C;
 if(dot(n,d)>.0)n=-n;
 float shadow=shade();
 if(kind==-1){
   vec2 p=P.xz;
   float fine=noise(p*5.2);
   vec3 path=theme==3||theme==10?vec3(.49,.76,.86):theme==5?vec3(.89,.44,.176):vec3(.975,.765,.417);
   c=mix(c,path,smoothstep(.396,.52,local.x+.15*(fine-.5)));
   c*=.866+.159*noise(p*.79)+.133*fine;
   if(!economy)c+=.049*(noise(p*24.)-.5);
   if(!economy&&local.x>.62){
     vec2 stones=p*vec2(2.4,3.8);
     stones.x+=.51*floor(stones.y);
     float id=hash(floor(stones));
     float mark=1.-smoothstep(.19,.3,length((fract(stones)-.5)*vec2(.77,1.)));
     c*=1.+.155*mark*step(.71,id);
   }
   float stone=1.-smoothstep(.55,.789,n.y);
   vec3 rock=mix(vec3(.38,.28,.3),vec3(.72,.55,.39),.44+.32*noise(p*1.57)+.14*sin(5.*P.y+fine));
   if(theme==3||theme==10)rock*=vec3(.84,1.11,1.43);
   c=mix(c,rock,stone);
   c*=1.-.38*exp(-dot(P.xz-hero.xz,P.xz-hero.xz)*4.7)*exp(-abs(P.y-hero.y)*.99);
 }else if(mat==1){
   vec2 q=P.xz*6.7+P.y*vec2(2.,4.);
   float fleck=noise(q);
   c*=.913+.22*fleck;
   c+=vec3(.081,.09,.028)*smoothstep(.64,.73,fleck);
 }else if(mat==6){
   vec2 q=vec2(P.x+.77*P.z,P.y*.14);
   c*=.8+.32*noise(q*12.+noise(q*3.));
 }else if(mat==4){
   float m=length(local-vec2(0.,1.23));
   float a=atan(local.y-1.23,local.x);
   float curl=sin(m*15.-time*2.7+sin(a*3.+m*7.-time)*.66);
   c=mix(vec3(.18,.28,.66),c,.22+.39*m+.114*curl);
   c+=vec3(.61,.93,1.)*(.78*exp(-m*m*5.)+.33*smoothstep(.86,1.,curl));
 }else if(mat==5){
   c=vec3(.114,.101,.19)+.042*step(.94,fract(local.x*6.));
 }
 float light=max(0.,dot(n,sun));
 float hemi=.5+.5*n.y;
 vec3 ambient=mix(vec3(.41,.318,.394),vec3(.71,.817,.959),hemi);
 vec3 diffuse=ambient*.82+vec3(.59,.508,.306)*light*shadow*(1.-.72*weather);
 vec3 lit=c*diffuse*mix(vec3(.52,.598,.88),vec3(1),day);
 float rim=pow(1.-abs(dot(n,d)),3.);
 float spec=max(0.,dot(reflect(d,n),sun));
 if(mat==1)lit+=c*.097*hemi;
 if(mat==2)lit+=vec3(1.,.85,.49)*(.28*rim+.79*pow(spec,23.))+.155*c;
 if(mat==3||mat==4)lit=c*(.72+.19*hemi+.31*light)+rim*.17+.71*pow(spec,26.);
 if(kind==0||kind==10)lit+=.089*c+rim*vec3(.17,.115,.062);
 if(kind==4||kind==3||kind==13)lit+=.26*C;
 float density=.00059+.00131*weather;
 float fog=1.-exp(-density*pow(max(0.,dist-7.),2.));
 pixel=vec4(mix(lit,air(),fog),1.);
}`
