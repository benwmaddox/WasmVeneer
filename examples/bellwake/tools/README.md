# Bellwake island and mesh tools

From `examples/bellwake/`, build the runtime and serve this directory over HTTP.
The editor and preview share local storage, so use the same host and port for both.

```sh
node build.mjs
python -m http.server 8080 --bind 127.0.0.1
```

Open [the island editor](http://127.0.0.1:8080/tools/). It reads the same packed
islands as the game. The authoring tools run locally without a package install.

## Editing an island

- Choose a shipped island and **Load**, or start with **New**. The editor uses an
  orthographic terrain map. Wheel to zoom, right drag to orbit, or use Pan and the
  view buttons. On small screens open **Tools** to choose a brush.
- Raise, lower, flatten, smooth or paint the terrain. Flatten takes its target
  height from the first point of a stroke. The follow option moves objects within
  10 cm of the original ground, preserving their offset.
- **Place** stamps the selected kind. **Select** and drag a marker to move it.
  Edit its absolute base height, footprint radius, variant and heading in degrees.
  Use **Ground** to snap it to the surface. Hide trees and flowers to edit crowded areas.
- **Path** sets a selected foe or platform's horizontal movement offset. Tap the
  other end of the path. The dashed segment connects the base and offset.
- The camera trigger turns the camera toward its heading while the player is inside
  its radius. Pair a mission trigger of variant 0 with variant 1 to start and finish
  the relay. Bell variants 1, 2 and 3 require a defeated guardian, completed relay
  and ten crystals respectively. A portal's variant is the destination island ID.
- Undo and redo work across edits and imports. **Playtest** stores the island in
  `bellwake.preview` and opens the game at `../index.html?preview`. The preview
  isolates progression and disables gate travel. Export your work separately.
- **JSON** saves editable data. **Pack** saves a compact binary. Import accepts
  either format. To try a replacement in the campaign, put the packed file in
  `worlds/<id>.bw` after building. A fresh build regenerates that folder from
  `islands.mjs`. Preserve object ordering for existing save slots.

## Offline commands

```sh
node tools/pack.mjs island.json 3.bw
node tools/pack.mjs 3.bw island.json
node tools/gltf.mjs statue.glb statue.bwm
node tools/gltf.mjs guardian.gltf guardian-pose.bwm 0 1.25
node --test tools/tests.mjs
```

The level codec uses a 65 × 65 row-major height and paint grid at 2 m intervals,
X and Z from −64 to 64. Elevation, object position, radius and path offsets
use 1/128 m resolution. The minimum radius rounds upward. Yaw is in radians in
JSON and signed half-turn units in the pack. File order defines object IDs.

## Blender export

Model with the origin at the feet. Export glTF 2.0 with **+Y up**, forward +Z,
triangle meshes, normals, transforms, and a maximum of four bone influences
per vertex. Leave mesh compression off. The converter flattens the active scene
and keeps its scale. Use untextured material base colors and vertex colors.
External buffers must be next to the source or in its subdirectories.

The optional final arguments select a zero-based animation clip and time in
seconds. The converter bakes one pose, including skinned node transforms and
inverse bind matrices. It supports step, linear and cubic-spline transform keys.
Textures, morph targets, material graphs and runtime skeleton playback are
outside this mesh format. The converter emits opaque, matte geometry.

To replace a rock model in the served game, add the import and registration to
`host.js`. Register after creating the renderer and before loading the level.

```js
import {decodeMesh} from './tools/mesh.mjs'
// Inside start(), after createRenderer(canvas)
renderer.registerMesh(2, 0, decodeMesh(await bytes('statue.bwm')))
```

This replaces every rock of variant 0. The instance radius scales the model.
Collision still comes from the object's authored radius and gameplay kind.
For offline embedding also add `tools/mesh.mjs` to the module list and call
`data('statue.bwm')` in `build.mjs` before creating the HTML. A BWM1 file stores
a 24-byte header, 12 bytes per vertex and 2 or 4 bytes per index.
