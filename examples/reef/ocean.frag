#version 300 es
precision highp float;
precision highp int;
precision highp sampler2DShadow;
in vec3 P,C,D;
in float lightness;
uniform float time,range;
uniform int kind,pass;
uniform vec3 eye,player;
uniform sampler2DShadow shadows;
out vec4 frag;
float hash(vec2 p){
 vec3 q=fract(p.xyx*.1031);
 q+=dot(q,q.yzx+33.33);
 return fract((q.x+q.y)*q.z);
}
float noise(vec2 p){
 vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);
 return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),mix(hash(i+vec2(0,1)),hash(i+1.),f.x),f.y);
}
float lace(vec2 p){
 mat2 m=mat2(.8,-.6,.6,.8);
 float d=1.;
 for(int i=0;i<3;i++){
   p=m*p+sin(p.yx*1.23+time*.54)*.34;
   d=min(d,length(fract(p)-.5));
 }
 return pow(clamp(d*2.,0.,1.),5.);
}
void main(){
 if(pass==1){frag=vec4(1);return;}
 vec3 d=normalize(D);
 float dist=length(D);
 vec3 light=normalize(vec3(.35,1,.24));
 float glow=max(dot(d,light),0.);
 float v=smoothstep(-.65,.72,d.y);
 vec3 fog=mix(vec3(.012,.115,.23),vec3(.025,.74,.8),v);
 fog+=vec3(.015,.082,.075)*eye.y*.055;
 float u=dot(d,vec3(.8,-.27,-.4))/(1.23+d.y*.57);
 float rays=noise(vec2(u*42.+time*.095,1.3))*.65+noise(vec2(u*121.,time*.082))*.35;
 fog+=vec3(.44,.94,1.)*(pow(rays,3.)*.15+pow(glow,6.)*.4);
 if(kind==22){
   float h=max(.01,d.y);
   vec2 uv=eye.xz*.15+d.xz*(14.-eye.y)*.15/h;
   float w=noise(uv*vec2(2.,6.)+time*.22)+.46*noise(uv*13.-time*.34);
   vec3 surface=mix(vec3(.035,.54,.69),vec3(.61,1.,.93),smoothstep(.34,1.21,w));
   surface+=smoothstep(.94,1.23,w)*.35+pow(glow,26.)*vec3(1.,1.,.79);
   frag=vec4(mix(fog,surface,smoothstep(.06,.63,d.y)*.9),1);return;
 }
 if(kind==21){
   float a=(1.-smoothstep(.14,.5,length(gl_PointCoord-.5)))*.5*smoothstep(.4,2.,dist)*(1.-smoothstep(6.,13.,dist));
   frag=vec4(.71,1.,.98,a);return;
 }
 vec3 n=normalize(cross(dFdy(P),dFdx(P)));
 if(kind>=7&&kind<=18&&(dist<2.32||length(P-player)<.85))discard;
 vec2 q=P.xz-.35*P.y*vec2(1.,.69);
 float shadow=texture(shadows,vec3(q/92.+.5,.5-P.y/40.-.0018));
 float caustic=lace(q*.82+time*.047)+.42*lace(q*1.52-time*.055);
 float diffuse=max(0.,dot(n,light));
 float edge=pow(1.-abs(dot(n,d)),3.);
 vec3 c=C;
 if(kind==19){
   float f=noise(P.xz*.78);
   float ripple=sin(P.z*24.+f*9.+sin(P.x*3.));
   c*=.76+.24*f+.041*ripple+.075*hash(floor(P.xz*120.));
   c=mix(c,vec3(.22,.43,.39),smoothstep(.54,.83,noise(P.xz*.33)));
 }
 if(kind>=7&&kind<19){
   c*=.65+.38*smoothstep(.0,.59,lightness)+noise(P.xz*18.+P.y*7.)*.16;
   if(kind==14)c*=.75+noise(P.xz*4.+P.y*1.7)*.45;
 }
 vec3 lit=c*(vec3(.39,.59,.68)+shadow*(.19+diffuse*.58)*vec3(1.04,.98,.83));
 lit+=shadow*caustic*vec3(.61,1.,.89)*(.15+c)*(.13+.83*diffuse);
 if(kind>=7&&kind<19&&kind!=14)lit+=c*.19;
 if(kind<7)lit=c*(.84+.27*n.y+.2*diffuse)+.19*edge*vec3(.42,.88,1.)+.17*caustic*diffuse;
 if(kind==20)lit=vec3(1.,.71,.2)+.35*edge+.4*diffuse;
 float haze=1.-exp(-max(dist-2.6,0.)*.070);
 if(kind>=7&&kind<19)haze=max(haze,smoothstep(range-5.,range+1.,length(P.xz-player.xz)));
 if(kind==0)haze=0.;
 if(kind==3||kind==4)haze*=.77;
 frag=vec4(mix(lit,fog,haze)+vec3(.14,.28,.3)*pow(rays,5.)*smoothstep(2.,14.,dist),1.);
}
