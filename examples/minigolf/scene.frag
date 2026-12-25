#version 300 es
precision highp float;
precision highp int;
precision highp sampler2DShadow;
uniform sampler2DShadow depthMap;
uniform vec3 ball;
uniform float time;
uniform int pass;
in vec3 world,color,ray,light;
flat in int kind;
out vec4 pixel;
float hash(vec2 p){
  vec3 q=fract(p.xyx*.1031);
  q+=dot(q,q.yzx+33.33);
  return fract((q.x+q.y)*q.z);
}
float noise(vec2 p){
  vec2 i=floor(p), f=fract(p);
  f=f*f*(3.-2.*f);
  return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),
             mix(hash(i+vec2(0,1)),hash(i+1.),f.x),f.y);
}
vec3 sky(vec3 d){
  vec3 sun=normalize(vec3(.36,.117,1));
  float glow=max(0.,dot(d,sun));
  vec3 c=mix(vec3(1.,.81,.59),vec3(.21,.64,.88),smoothstep(-.02,.34,d.y));
  if(d.y>0.){
    vec2 p=d.xz/(d.y+.03)*vec2(1.3,3.)+time*.012;
    float cloud=noise(p)*.65+.25*noise(p*2.7)+.1*noise(p*6.);
    c=mix(c,vec3(1,.92,.81),smoothstep(.54,.73,cloud)*smoothstep(0.,.18,d.y)*.8);
  }else{
    vec2 p=d.xz*(-6.-ball.y)/d.y;
    float wave=noise(p*vec2(.62,5.)+time*.55)*.7+.3*noise(p*vec2(2.,18.)-time*.7);
    c=mix(vec3(.18,.68,.72),vec3(.05,.34,.53),smoothstep(.05,.65,-d.y));
    c+=vec3(.52,.78,.8)*(smoothstep(.63,.74,wave)*.53+wave*.18);
    c+=vec3(1,.71,.3)*pow(glow,14.)*smoothstep(.45,.68,wave);
  }
  return c+vec3(1,.65,.32)*(.52*pow(glow,18.)+.5*pow(glow,230.)+smoothstep(.9991,.9993,glow));
}
float shadow(){
  vec3 uv=light*.5+.5;
  if(max(abs(light.x),abs(light.y))>.997) return 1.;
  float sum=0.;
  for(int i=-1;i<=1;i++) for(int j=-1;j<=1;j++)
    sum+=texture(depthMap,uv+vec3(float(i)/2048.,float(j)/2048.,-.00039));
  return sum/9.;
}
void main(){
  if(pass==0){pixel=vec4(1);return;}
  vec3 d=normalize(ray);
  if(kind==5){pixel=vec4(sky(d),1);return;}
  if((kind==6 && length(ray)<4.3)||(kind==7 && length(ray)<4.5 && abs(d.y+.48)<.18)) discard;
  vec3 n=normalize(cross(dFdy(world),dFdx(world)));
  vec3 l=normalize(vec3(.94,1,.62));
  vec3 c=color;
  float shade=shadow();
  if(kind==1){
    vec2 p=world.xz;
    vec2 tile=floor(p/1.32);
    float mow=mod(tile.x+tile.y,2.);
    c=mix(vec3(.14,.58,.32),vec3(.35,.709,.32),mow*.69);
    c+=.045*(noise(p*3.)-.5)+.061*(hash(floor(p*250.))-.5);
    vec2 delta=p-ball.xz;
    vec2 offset=delta+vec2(.13,.086);
    c*=1.-.48*exp(-dot(delta,delta)*42.)-.37*(1.-smoothstep(.12,.2,length(offset)));
  }
  if(kind==2){
    n=normalize(world-ball);
    vec2 uv=vec2(atan(n.x,n.z),asin(n.y))*10.;
    uv.x+=.5*mod(floor(uv.y),2.);
    float dent=length(fract(uv)-.5);
    c=vec3(1.,1.,.99)-.085*(1.-smoothstep(.16,.43,dent));
  }
  float sun=max(dot(n,l),0.)*shade;
  vec3 lit=c*(vec3(.43,.52,.65)+.17*n.y+vec3(.64,.54,.33)*sun);
  if(kind==2) lit=c*mix(vec3(.44,.57,.69),vec3(1.15,1.1,1.01),smoothstep(-.68,.6,dot(n,l)))+.15*pow(1.-abs(dot(n,d)),3.);
  if(kind==3||kind==4) lit=c*(.9+.1*abs(n.z));
  if(kind==7) lit+=vec3(1,.77,.44)*pow(max(0.,dot(reflect(d,n),l)),18.)*.42;
  if(kind==0 && color.r>color.g*1.35){
    vec2 grain=world.zx*vec2(2.,73.)+world.y*73.;
    lit*=.88+.22*noise(grain+noise(grain*.16));
  }
  float haze=1.-exp(-.00046*pow(max(length(ray)-9.,0.),2.));
  vec3 air=mix(lit,vec3(.93,.81,.78),haze*.97);
  air+=vec3(1.,.62,.23)*pow(max(0.,dot(d,normalize(vec3(.36,.117,1)))),24.)*.19;
  pixel=vec4(air,1);
}
