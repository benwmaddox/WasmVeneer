#version 300 es
layout(location=0) in vec3 pos;
layout(location=1) in vec4 color;
layout(location=2) in vec4 place;
layout(location=3) in vec4 motion;
uniform float time,aspect,swim;
uniform int kind,pass;
uniform vec3 eye,look,right,up,player;
out vec3 P,C,D;
out float lightness;
mat2 rot(float a){return mat2(cos(a),sin(a),-sin(a),cos(a));}
void main(){
  vec3 p=pos;
  C=color.bgr*motion.w;
  float t=motion.z+time;
  if(kind<=6){
    float beat=kind==0?2.3+swim*1.15:kind==5?3.:5.;
    float wave=sin(motion.z+time*beat+p.z*5.);
    if(kind==4||kind==3)p.y+=sin(t*2.3+p.z*1.8)*pow(abs(p.x),1.6)*.61;
    else p.x+=wave*(.012+.42*pow(max(.12-p.z,0.),2.));
  }
  if(kind==11||kind==12||kind==13||kind==16)
    p.xz+=vec2(sin(t*1.15+p.y),cos(t*.78))*p.y*.106;
  lightness=p.y;
  p.yz=rot(-motion.y)*p.yz;
  p.xz=rot(-motion.x)*p.xz;
  P=p*place.w+place.xyz;
  if(kind==21){
    vec3 span=vec3(26,16,26);
    P=mod(pos+vec3(.1,.062,.035)*time-eye,span)-span*.5+eye;
  }
  D=P-eye;
  float z=dot(D,look);
  gl_Position=vec4(dot(D,right)/aspect,dot(D,up),z*1.003-.14,z);
  gl_Position.xy*=1.59;
  gl_PointSize=clamp(7./max(.2,z),1.,4.);
  if(pass==1)gl_Position=vec4((P.xz-P.y*vec2(.35,.24))/46.,-P.y/20.,1.);
  if(kind==22){
    vec2 uv=vec2(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.);
    gl_Position=vec4(uv,1,1);
    D=look+(uv.x*right*aspect+uv.y*up)/1.59;
  }
}
