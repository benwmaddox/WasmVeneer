import {vertex,fragment} from '../bellwake/shaders/world.js'

// Keep foliage in the shadow map. Dither a soft opening along the sightline
// to the player so that crossing a trunk does not move the camera or pop trees.
const sceneFragment=fragment.replace('void main()', 'void shadeScene()')+`
uniform vec3 eye;
void main(){
  if((kind==1||kind==7||kind==0)&&pass==0){
    vec3 aim=hero+vec3(0.,.93,0.)-eye;
    float t=dot(D,aim)/max(.01,dot(aim,aim));
    float lateral=length(D-aim*t);
    float occlusion=(1.-smoothstep(.72,1.64,lateral))*(1.-smoothstep(.84,1.07,t));
    float nearEye=1.-smoothstep(.48,1.65,length(D));
    float screen=fract(52.982*fract(dot(floor(gl_FragCoord.xy),vec2(.06711,.00584))));
    if(screen<(kind==0?nearEye:max(nearEye,occlusion)))discard;
  }
  shadeScene();
}`

// Instance lane 7 carries a signed blend weight on the courier only.
// A positive weight tucks into a slide, a negative one reaches for a ledge.
const sceneVertex=vertex.replace('   mat2 yaw=turn(-angle);',`
   if(kind==0){
     float tuck=max(0.,state.w);
     float hang=max(0.,-state.w);
     float lean=.38*tuck+.11*hang;
     if(part==4||part==5){
       p.yz=vec2(.71,0.)+turn(1.32*hang)*(p.yz-vec2(.71,0.));
       n.yz=turn(1.32*hang)*n.yz;
     }
     p.y*=1.-.34*tuck;
     p.z+=p.y*lean;
     n.y-=n.z*lean;
   }
   mat2 yaw=turn(-angle);`)
export const effects={sceneVertex,sceneFragment,fadeTrees:true}
