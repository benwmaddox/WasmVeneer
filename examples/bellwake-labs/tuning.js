const settings=[
  [
    ['Run speed',4,14,.1,8.8,' m/s'],
    ['Acceleration',3,35,1,16],
    ['Braking',3,45,1,21],
    ['Jump speed',6,17,.1,11.8,' m/s'],
    ['Gravity',12,45,1,27,' m/s²'],
    ['Air control',1,14,.1,5.4]
  ],
  [
    ['Distance',3,13,.1,7.4,' m'],
    ['Follow response',3,20,.5,8],
    ['Return from obstacles',1,14,.1,4.8],
    ['Look ahead',0,3,.05,1,' m'],
    ['Vertical lag',0,2.5,.05,1.15,' m'],
    ['Automatic turn',0,1,1,true]
  ]
]
const get=id=>document.getElementById(id)
const key='bellwake.field-labs.v1'
export function tuning(g){
  let lab=0,slot=0,slow=false
  const defaults=i=>settings[i].map(row=>row[4])
  const profiles=[[defaults(0),defaults(1)],[defaults(0),defaults(1)]]
  try{
    const data=JSON.parse(localStorage.getItem(key))
    for(const s of [0,1])for(const i of [0,1]){
      settings[i].forEach(([,min,max,,base],k)=>{
        const value=data?.[s]?.[i]?.[k]
        if(typeof value===typeof base&&value>=min&&value<=max)profiles[s][i][k]=value
      })
    }
  }catch{}
  function apply(){
    g.tuneMovement(...profiles[slot][0])
    g.tuneCamera(...profiles[slot][1])
  }
  function save(){
    apply()
    try{localStorage.setItem(key,JSON.stringify(profiles))}
    catch{get('panel').querySelector('p').textContent='Changes apply immediately for this session.'}
  }
  function render(){
    get('section').textContent=lab?'Camera tuning':'Movement tuning'
    get('copy').textContent=slot?'Copy B → A':'Copy A → B'
    get('a').classList.toggle('active',slot===0)
    get('b').classList.toggle('active',slot===1)
    get('params').replaceChildren()
    const current=profiles[slot][lab]
    settings[lab].forEach(([name,min,max,step,base,units=''],i)=>{
      const label=document.createElement('label'),input=document.createElement('input'),out=document.createElement('output')
      label.textContent=name
      const check=typeof base==='boolean'
      if(check){
        input.type='checkbox';input.checked=current[i]
      }else{
        Object.assign(input,{type:'range',min,max,step,value:current[i]})
        out.value=current[i]+units;label.append(out)
      }
      input.setAttribute('aria-label',name)
      input.oninput=()=>{
        current[i]=check?input.checked:input.valueAsNumber
        out.value=current[i]+units
        save()
      }
      label.append(input);get('params').append(label)
    })
    get('manual').textContent=lab?'Drag or Q/E to orbit. C centers the view. V swaps profiles.':'X walks. Jump again in air or near a wall. Jump to climb a ledge or slide to drop. V swaps profiles.'
    apply()
  }
  function choose(s){
    slot=s;render()
    get('tune').querySelector('span').textContent='Tune · '+(slot?'B':'A')
  }
  get('a').onclick=()=>choose(0)
  get('b').onclick=()=>choose(1)
  get('copy').onclick=()=>{
    profiles[1-slot]=profiles[slot].map(values=>values.slice());save();choose(1-slot)
  }
  get('defaults').onclick=()=>{profiles[slot][lab]=defaults(lab);save();render()}
  get('slow').onclick=()=>{slow=!slow;get('slow').classList.toggle('active',slow)}
  return {select(i){lab=i;render()},swap(){choose(1-slot)},get rate(){return slow?.5:1},get slot(){return slot?'B':'A'}}
}
