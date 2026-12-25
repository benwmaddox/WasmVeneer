#version 300 es
precision highp float;
precision highp int;
precision highp sampler2DShadow;
uniform sampler2DShadow depthMap;
uniform vec3 ball;
uniform bool showBall;
uniform float time;
uniform int course;
uniform vec2 heading;
uniform vec4 view;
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
float terrain(vec2 p){
  float f=0.;
  mat2 m=mat2(1.57,1.33,-1.33,1.57);
  for(int i=0;i<5;i++){
    f+=abs(noise(p)-.5)*exp2(-float(i));
    p=m*p+3.7;
  }
  return f;
}
const vec3 sunset=vec3(1,.52,.17);
vec3 sky(vec3 d){
  vec3 sun=normalize(vec3(.38,.126,1));
  float glow=max(0.,dot(d,sun));
  float height=max(d.y,0.);
  vec3 c=mix(vec3(1.,.65,.4),vec3(.11,.45,.72),smoothstep(-.035,.33,height));
  c=mix(c,vec3(.04,.22,.48),smoothstep(.32,.82,height));
  bool night=course==3;
  if(course==2)c=mix(vec3(.86,.95,1.),vec3(.08,.51,.91),smoothstep(0.,.46,height));
  if(night){
    c=mix(vec3(.32,.28,.53),vec3(.018,.042,.17),smoothstep(0.,.42,height));
    vec2 stars=d.xy/(1.2+abs(d.z))*310.;
    float star=hash(floor(stars));
    c+=smoothstep(.987,1.,star)*(1.-smoothstep(.03,.42,length(fract(stars)-.5)))*(.68+.31*sin(time*2.+star*1230.));
    float u=atan(d.x,d.z);
    for(int i=0;i<3;i++){
      float k=float(i);
      float base=.2+.064*sin(6.*u+time*.17+k)+.037*sin(13.*u+k)+.043*k;
      float curtain=height-base;
      float filament=noise(vec2(u*112.+time*.8,k*7.));
      c+=mix(vec3(.08,.89,.68),vec3(.49,.24,.77),smoothstep(.0,.14,curtain))*
        smoothstep(-.022,.015,curtain)*exp(-max(curtain,0.)*11.)*(.27+.45*filament);
    }
  }
  if(d.y>0.){
    vec2 p=d.xz/(height+.085)*vec2(1.5,3.2)+time*.009;
    float cloud=terrain(p*.67);
    if(!night)c=mix(c,mix(vec3(1.,.87,.69),course==2?vec3(.9,.96,1.):vec3(.77,.61,.66),smoothstep(.32,.75,cloud)),
          smoothstep(.23,.55,cloud)*smoothstep(.025,.17,height)*.83);
    if(night)c+=vec3(.55,.78,1.)*(.23*pow(glow,66.)+1.-smoothstep(.031,.033,length(d-sun)));
    else if(course==2)c+=vec3(.86,.95,1.)*(.35*pow(glow,90.)+1.-smoothstep(.026,.028,length(d-sun)));
    else c+=sunset*(.47*pow(glow,12.)+.48*pow(glow,170.))+vec3(1.,.93,.68)*(1.-smoothstep(.035,.038,length(d-sun)));
    // Each distant ridge has its own silhouette, snow line and atmospheric tint.
    vec2 dir=normalize(d.xz);
    for(int i=0;i<3;i++){
      float k=float(i);
      if(height>.36-.095*k)break;
      vec2 q=dir*(3.2+k*2.)+k*19.7;
      float ridge=(.295-.083*k)*(.22+terrain(q))-.093*pow(glow,32.);
      if(height<ridge){
        float h=ridge-height;
        float face=terrain(q*3.+vec2(height*6.+h, height*4.));
        float snow=smoothstep(.135,.16,height+face*.092-h*.42);
        vec3 rock=mix(vec3(.26,.32,.48),vec3(.8,.52,.44),smoothstep(.21,.65,face));
        rock=mix(rock,mix(vec3(.66,.69,.8),vec3(1.,.9,.73),smoothstep(.28,.59,face)),snow);
        float fog=.34-.12*k+min(.47,h*3.);
        if(night)c=mix(rock*vec3(.16,.23,.46),vec3(.41,.43,.68),fog*.75);
        else if(course==2)c=mix(rock*vec3(.7,.86,1.13),vec3(.65,.86,1.),fog);
        else c=mix(rock,vec3(.94,.69,.61),fog)+sunset*.42*pow(glow,24.);
      }
    }
  }else{
    vec2 p=d.xz*(-3.67-ball.y-view.y)/min(d.y,-.001)+ball.xz-heading*view.x;
    float wave=noise(p*vec2(.42,3.)+time*.45)*.73+.27*noise(p*vec2(1.,10.)-time*.58);
    float shine=pow(max(0.,dot(normalize(d.xz),normalize(sun.xz))),72.);
    c=mix(vec3(.15,.39,.52),vec3(.04,.69,.68),smoothstep(.025,.55,-d.y));
    if(night)c*=vec3(.25,.41,.59);
    c+=vec3(.41,.68,.8)*(smoothstep(.64,.77,wave)*.29+wave*.14);
    c+=(night?vec3(.48,.71,1.):vec3(1,.72,.36))*shine*(.18+.85*smoothstep(.46,.68,wave));
  }
  vec3 mist=night?vec3(.28,.34,.55):course==2?vec3(.72,.89,1.):vec3(.93,.7,.58);
  return mix(c,mist,exp(-abs(d.y)*36.)*.93);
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
  vec3 n=normalize(cross(dFdy(world),dFdx(world)));
  vec3 l=normalize(vec3(.94,1,.62));
  vec3 c=color;
  float shade=shadow();
  if(kind==1){
    vec2 p=world.xz;
    vec2 tile=floor((p+.006*noise(p*43.))/1.32);
    float mow=mod(tile.x+tile.y,2.);
    c=mix(vec3(.14,.58,.32),vec3(.35,.709,.32),mow*.69);
    vec2 blades=p*vec2(182.,88.);
    blades.x+=floor(blades.y)*.51;
    float tuft=noise(blades+noise(blades*.3)*2.);
    c+=.064*(noise(p*3.)-.5)+.15*(tuft-.5)+.035*(hash(floor(p*250.))-.5);
    c*=.94+.07*noise(p*.92);
    c+=vec3(.17,.105,.018)*pow(1.-max(0.,dot(n,-d)),3.);
    // Soft contact near rails and bumpers, sampled from the static depth map.
    float ao=0.;
    for(int j=0;j<8;j++){
      float phi=float(j)*2.39996;
      vec2 off=vec2(cos(phi),sin(phi))*(.002+.00135*float(j));
      ao+=texture(depthMap,light*.5+.5+vec3(off,-.0029));
    }
    c*=.52+.06*ao;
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
  if(kind==6){
    float grain=terrain(world.xz+world.y*vec2(.73,3.));
    lit*=.77+.57*grain;
    if(color.g>color.b*1.8) lit+=color*.22;
  }
  if(kind==8){
    lit+=color*.21+vec3(.36,.24,.04)*pow(max(dot(-d,-l),0.),4.)*max(n.y,0.);
    lit*=.83+.35*noise(world.xz*26.+world.y*11.);
  }
  if(kind==9){
    lit=color*(.8+.42*sun);
    if(color.g>.6&&color.b<.4)lit=vec3(1.8,1.55,.66);
  }
  if(kind==7){
    float edge=pow(1.-abs(dot(d,n)),3.);
    lit+=vec3(.18,.29,.38)*edge+color*.14;
    if(color.r>.8)lit+=vec3(.55,.35,.08)*(.65+edge);
  }
  if(kind==7) lit+=vec3(1,.77,.44)*pow(max(0.,dot(reflect(d,n),l)),18.)*.42;
  if(kind==0 && color.r>color.g*1.35){
    vec2 grain=world.zx*vec2(2.,73.)+world.y*73.;
    lit*=.88+.22*noise(grain+noise(grain*.16));
  }
  float haze=1.-exp(-.00025*pow(max(length(ray)-9.,0.),2.));
  vec3 air=mix(lit,vec3(.93,.81,.78),haze*.97);
  air+=vec3(1.,.62,.23)*pow(max(0.,dot(d,normalize(vec3(.36,.117,1)))),24.)*.19;
  air+=vec3(1,.61,.25)*.86*exp(-length(world-vec3(-12,10,43))*1.24);
  if(course==2)air=mix(lit*vec3(.94,1.02,1.08),vec3(.76,.91,1.),haze);
  if(course==3){
    air=mix(lit*vec3(.37,.57,.89),vec3(.22,.28,.51),haze);
    if(kind==1)air+=c*vec3(.24,.32,.35);
    if(kind==2||kind==3||kind==4)air=lit;
    if((kind==7||kind==0||kind==9)&&color.r>.94&&color.g>.61)air=vec3(1.,.74,.29);
    if(kind==8)air+=vec3(.04,.1,.18)*max(n.y,0.);
  }
  // Mark only the hidden part of the ball on the surface blocking it.
  if(showBall && kind!=2 && length(ray)<length(view.xy)){
    vec3 centre=vec3(heading.x*view.x,-view.y,heading.y*view.x);
    float radius=length(centre-d*dot(centre,d))/.145;
    if(radius<1.)air=mix(air,vec3(1.,.86,.39),.18+.82*smoothstep(.68,.84,radius));
  }
  pixel=vec4(air,1);
}
