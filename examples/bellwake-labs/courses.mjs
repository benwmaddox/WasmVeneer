// Shared world coordinates, in metres. Each station looks along +Z.
const movement = [
  ["Sprint straight", "Hold sprint through the flags. Release to brake at the last stripe."],
  ["Gap jumps", "Jump, jump again in air, then try slide + jump for the long gap."],
  ["Kick canyon", "Jump into a wall and jump again to kick off. Grab the far ledges."],
  ["Sunset slope", "Hold slide down the hill, then jump and hold to glide."],
  ["Pearl lagoon", "Swim through the crystals. Jump out onto the far beach."],
  ["Drift pads", "Ride each moving pad. Jump when the next one lines up."]
]
const camera = [
  ["Tree slalom", "Weave between the trunks. Drag to look and center to realign."],
  ["Market alleys", "Hug the corners and drag to orbit inside the narrow turns."],
  ["Clifftop dive", "Look down over the cliff. Jump and hold to glide into the cove."],
  ["Ribbon trail", "Follow the winding crystals uphill. Center after each turn."],
  ["Boss ring", "Circle the boss while keeping it in view. Try a tight orbit."],
  ["Reveal garden", "Enter the flag gate, let the view turn, then drag to look away."]
]

function ramp(a, b, n) {
  const t = Math.max(0, Math.min(1, (n - a) / (b - a)))
  return t*t*(3 - 2*t)
}
const ribbon = z => -34 + 8 * Math.sin((z - 12) * Math.PI / 14)
const hill = z => ramp(10, 48, z)

export function course(lab = 0, index = 0) {
  if (![0, 1].includes(lab) || !Number.isInteger(index) || index < 0 || index >= 6)
    throw new RangeError("Choose lab 0–1 and station 0–5")

  const heights = [], paint = [], objects = []
  const level = {id:lab, theme:lab ? 1 : 7, name:lab ? "Orchard Bluffs" : "Sunwake Cay", heights, paint, objects}
  for (let z = -64; z <= 64; z += 2) {
    for (let x = -64; x <= 64; x += 2) {
      const coast = 57 - (x**8 + z**8)**.125
        + 1.7 * Math.sin(x*.28 + z*.08) + 1.2 * Math.cos(z*.42)
      const lane = Math.min(Math.abs(x), Math.abs(x-34), Math.abs(x+34))
      const outer = ramp(5, 14, lane) * ramp(3, 12, Math.abs(z))
      let h = 2 + outer * (1.4 + Math.sin(x*.31 + z*.19) + Math.cos(z*.37))
      let p = lane <= 2 || Math.abs(z) <= 2 || Math.abs(z) === 48 ? 4 : 1
      const strip = (cx, r, w) => ramp(r+w, r, Math.abs(x-cx))
      const pool = (cx, cz, rx, rz) => ramp(1.1, .66, Math.hypot((x-cx)/rx, (z-cz)/rz))
      if (!lab) {
        // The palm-lined straight sits between a tidal inlet and a raised bank.
        h -= 7 * pool(-51, -24, 12, 22)
        if (Math.abs(x+34) <= 4 && z >= -44 && z <= -4 && (z+44)%10 === 0) p = 3
        h -= 3.5 * strip(0, 4, 6) * ramp(-40,-34,z) * ramp(-2,-8,z)
        h += 11 * strip(-34, 5, 12) * ramp(2,10,z) * (1-hill(z))
        h -= 7 * pool(0,30,14,16)
        h -= 6 * strip(34, 6, 7) * ramp(14,20,z) * ramp(46,40,z)
      } else {
        h += 15 * strip(34, 6, 12) * ramp(-60,-50,z) * ramp(-32,-36,z)
        h -= 7 * pool(34,-20,13,14)
        if (z >= 8 && x < -16) {
          const d = Math.abs(x-ribbon(z))
          h += (9 * hill(z) + 1.3 * ramp(7,2,d)) * strip(-34,10,7) * ramp(60,50,z) * ramp(8,14,z)
          p = d < 3 ? 4 : 1
        }
        const ring = Math.hypot(x,z-30)
        if (ring < 14) {
          h = 2
          p = ring < 4 || ring > 11 ? 3 : 2
        }
        if (Math.hypot(x-46,z-30) < 6) p = 3
      }
      h = -5 + (h+5) * ramp(-5, 4, coast)
      heights.push(h)
      paint.push(h < 1.4 ? 2 : p)
    }
  }
  // Same triangle split as the collision heightfield.
  function ground(x,z) {
    const u = x/2+32, v = z/2+32, a = u%1, b = v%1
    const i = Math.floor(v)*65+Math.floor(u)
    return a+b <= 1 ? heights[i]*(1-a-b)+heights[i+1]*a+heights[i+65]*b
      : heights[i+66]*(a+b-1)+heights[i+65]*(1-a)+heights[i+1]*(1-b)
  }
  const stations = level.stations = (lab ? camera : movement).map(([name,hint],i) => {
    const x = (i%3-1)*34, z = i < 3 ? -44 : 12
    return {name,hint,x,z,y:ground(x,z),yaw:0}
  })
  function put(kind,x,z,radius,{y=ground(x,z),yaw=0,variant=0,dx=0,dz=0}={}) {
    objects.push({kind,x,y,z,radius,yaw,variant,dx,dz})
  }
  const start = stations[index]
  put(0,start.x,start.z,.45)
  const gem = (x,z,y=ground(x,z)+.8) => put(4,x,z,.29,{y})
  const bell = (x,z,y=ground(x,z)+.85) => put(3,x,z,.47,{y})
  function gate(x,z,w=3) {
    for (const side of [-1,1]) put(12,x+side*w,z,.72,{yaw:side<0 ? .12 : Math.PI-.12})
  }
  let seed = 357 + lab
  const roll = () => (seed = Math.imul(seed,1664525)+1013904223 >>> 0) / 4294967296
  const tree = (x,z,r) => put(1,x,z,r,{yaw:roll()*6.28,variant:Math.floor(3*roll())})
  const blooms = (x,z) => put(8,x,z,.36+roll()*.33,{variant:Math.floor(roll()*4),yaw:roll()*6.28})
  if (!lab) {
    for (let z=-44; z<=-4; z+=10) {
      gate(-34,z,3.5)
      if (z > -44) gem(-34,z)
      for (const side of [-1,1]) {
        tree(-34+side*6.5,z+2,.65+roll()*.22)
        for (let k=0; k<4; k++) blooms(-34+side*(4+roll()*2),z+roll()*5)
      }
    }
    // Successive gaps require a running jump, a second jump and a launch.
    for (const [z,top,r] of [[-35,3,2.5],[-25,4.5,2.6],[-11,4.5,3]]) {
      put(7,0,z,r,{y:top-.6})
      gem(0,z,top+.8)
    }
    bell(0,-4)
    for (const side of [-1,1]) {
      for (let z=-36; z<=-24; z+=4) {
        for (const y of [2,6]) put(9,34+side*3.7,z,2,{y})
      }
      gem(34+side,-30+side*3,6+2*side)
    }
    for (let i=0;i<3;i++) {
      const z=-20+3.6*i, top=5.6+i*2.8
      for (let y=top-3.6;y> -1.6;y-=3.6) put(9,34,z,1.8,{y})
      gem(34,z,top+.8)
    }
    for (const side of [-1,1]) {
      for (const z of [12,24,36,46]) {
        tree(-34+side*6,z,.8)
        tree(34+side*9,z,.69)
        for (let i=0;i<5;i++) blooms(-34+side*(3.5+roll()*2),z+roll()*3)
      }
      for (const z of [14,46]) {
        tree(side*6,z,.82)
        for (let i=0;i<9;i++) blooms(side*(3+roll()*4),z+roll()*2)
      }
    }
    gate(-34,16)
    for (let z=18;z<=38;z+=4) gem(-34,z)
    put(11,-34,40,1.2)
    gate(-34,46)
    for (let z=19;z<=42;z+=3) gem(3*Math.sin(z*.42),z,.48)
    gate(0,46)
    for (let i=0;i<4;i++) {
      const z=19+i*7
      put(7,34,z,2.15,{y:1.6+i*.25,dx:i%2 ? -2.8 : 2.8})
    }
    bell(34,46)
  } else {
    for (let i=0;i<6;i++) {
      const sign = i%2 ? -1 : 1, z = -38+i*6
      tree(-34+sign*.85,z,.9)
      tree(-34-sign*6,z,.69)
      gem(-34-sign*2,z)
      for (let i=0;i<7;i++) blooms(-34+sign*(2+roll()*3),z-2+roll()*4)
    }
    gate(-34,-4)
    for (let i=0;i<10;i++) {
      const z=-38+i*3.2, x=i<3 ? 0 : i<7 ? 2 : 0
      for (const sign of [-1,1]) {
        for (const y of [2,5.2]) put(9,x+3.6*sign,z,1.6,{y})
      }
      if (i%2 === 0) gem(x,z)
    }
    gate(34,-36)
    for (let i=0;i<6;i++) gem(34,-34+i*3,16-i*3)
    for (let z=14;z<=48;z+=2) {
      const x=ribbon(z)
      gem(x,z)
      blooms(x+3.4,z)
      blooms(x-3.4,z)
    }
    bell(ribbon(50),50)
    put(5,0,30,1.5,{variant:31,dx:3,dz:2})
    for (let i=0;i<12;i++) {
      const a=i*Math.PI/6
      gem(10*Math.cos(a),30+10*Math.sin(a))
      if (i%3===0) put(12,13*Math.cos(a),30+13*Math.sin(a),.7)
    }
    for (let i=0;i<36;i++) {
      const a=i*Math.PI/18
      blooms(13.5*Math.cos(a),30+13.5*Math.sin(a))
      if (Math.cos(a)>-.7) blooms(46+5*Math.cos(a),30+5*Math.sin(a))
    }
    gate(34,20)
    put(14,34,29,9,{yaw:Math.PI/2})
    for (let x=36;x<=42;x+=2) gem(x,30)
    put(7,46,30,3,{y:3.1})
    bell(46,30,4.65)
    gate(46,30,4)
    for (const side of [-1,1]) tree(49,30+side*5,.97)
  }

  // Plant in groves along the ridges, keeping all approach lines open.
  for (const center of [-50,-17,17,50]) {
    for (let z=-47;z<49;z+=5) {
      const x=center+roll()*5-2.5
      if (Math.abs(z)<5 || (lab && center===50 && Math.abs(z-30)<10)) continue
      const y=ground(x,z)
      if (y<.6) continue
      if (roll()<.76) tree(x,z,.47+roll()*.48)
      else put(2,x,z,1+roll()*1.7,{y:y-.3,yaw:roll()*6})
      for (let i=0;i<5;i++) {
        const bx=x+roll()*7-3.5, bz=z+roll()*5-2.5
        if (ground(bx,bz)>.6) blooms(bx,bz)
      }
    }
  }
  for (let i=0;i<120;i++) {
    const a=roll()*2*Math.PI, r=(55+roll()*5)/(Math.cos(a)**8+Math.sin(a)**8)**.125
    const x=r*Math.cos(a),z=r*Math.sin(a)
    if (Math.abs(z+44)<10 && Math.abs(x)<42) continue
    put(2,x,z,.55+roll()*2.6,{y:Math.max(-2,ground(x,z)-.3),yaw:a})
  }
  return level
}
