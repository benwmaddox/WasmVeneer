import {readFileSync,writeFileSync} from "node:fs"
import {pack,unpack} from "./level.mjs"

const [input,output]=process.argv.slice(2)
if(!input||!output||!((/\.json$/i.test(input)&&/\.bw$/i.test(output))||(/\.bw$/i.test(input)&&/\.json$/i.test(output)))) {
  throw Error("Usage: node tools/pack.mjs island.json 0.bw (swap formats to unpack)")
}
const data=readFileSync(input)
const result=/\.bw$/i.test(output)?pack(JSON.parse(data.toString("utf8"))):JSON.stringify(unpack(data))
writeFileSync(output,result)
console.log(output,Buffer.byteLength(result),"bytes")
