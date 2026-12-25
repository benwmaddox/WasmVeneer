#version 300 es
layout(location=0) in vec3 position;
layout(location=1) in vec4 tint;
uniform vec3 ball;
uniform vec4 view;
uniform bool pullPin;
uniform vec2 heading;
uniform vec2 scale;
uniform int pass;
out vec3 world, color, ray, light;
flat out int kind;
void main(){
  vec3 forward=vec3(heading.x,0,heading.y), right=vec3(heading.y,0,-heading.x);
  vec3 up=vec3(0,1,0);
  vec3 look=forward*view.z-up*view.w, vertical=forward*view.w+up*view.z;
  world=position;
  color=tint.bgr;
  kind=int(round(tint.a*255.));
  vec3 p=position-ball+forward*view.x-up*view.y;
  float depth=dot(p,look);
  gl_Position=vec4(vec2(dot(p,right),dot(p,vertical))/scale,depth*1.001-0.16,depth);
  ray=p;
  light=vec3(position.x-position.y*.94,position.z-10.-position.y*.62,-position.y)/vec3(16,19,18);
  if(pass==0) gl_Position=vec4(light,1);
  if((kind==4||kind==10)&&(pullPin||pass==0)) gl_Position=vec4(2,2,2,1);
  if(pass==1){
    vec2 uv=vec2(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.);
    gl_Position=vec4(uv,1,1);
    ray=look+uv.x*scale.x*right+uv.y*scale.y*vertical;
    kind=5;
  }
}
