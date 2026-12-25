// Loop filtered noise for surf and wind. Short synthesized effects only.
let ctx,wind
export async function toggle(){
  if(!ctx){
    ctx=new AudioContext()
    const data=ctx.createBuffer(1,ctx.sampleRate*4,ctx.sampleRate)
    const a=data.getChannelData(0)
    for(let i=0;i<a.length;i++)a[i]=(Math.random()*2-1)*.23
    const source=ctx.createBufferSource()
    source.buffer=data;source.loop=true
    wind=ctx.createBiquadFilter()
    wind.frequency.value=450
    const lfo=ctx.createOscillator(),amount=ctx.createGain()
    lfo.frequency.value=.17;amount.gain.value=160
    lfo.connect(amount).connect(wind.frequency)
    source.connect(wind).connect(ctx.destination)
    lfo.start();source.start()
    await ctx.resume()
  }else if(ctx.state==='running')await ctx.suspend()
  else await ctx.resume()
  return ctx.state==='running'
}
export function effect(id,pan,weather){
  if(ctx?.state!=='running')return
  wind.frequency.setTargetAtTime(370+weather*500,ctx.currentTime,.5)
  if(!id)return
  const t=ctx.currentTime,osc=ctx.createOscillator(),gain=ctx.createGain(),p=ctx.createStereoPanner()
  const frequency=[0,225,120,980,1480,170,680][id],duration=id===3?.95:.24
  p.pan.value=pan
  osc.frequency.setValueAtTime(frequency,t)
  osc.frequency.exponentialRampToValueAtTime(frequency*(id===5?.25:id<=2?2.6:1.01),t+duration)
  gain.gain.setValueAtTime(0,t);gain.gain.linearRampToValueAtTime(.075,t+.012)
  gain.gain.exponentialRampToValueAtTime(.0001,t+duration)
  osc.connect(gain).connect(p).connect(ctx.destination)
  osc.start();osc.stop(t+duration)
}
