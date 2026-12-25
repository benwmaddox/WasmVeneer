# Tideglass

Swim through a procedural reef as a clownfish. Free swim has no timer, damage or score.
Choose Pearl hunt to collect six pearls in sequence, or Open water to evade a shark
for a minute. The arrow gives the relative bearing to the next pearl or pursuing shark.

Drag to turn and pitch. Hold Swim or Dash, or double-tap the water to toggle cruising.
On a keyboard use arrows to steer, W to swim and Shift to dash. H or a two-finger tap
toggles the interface. The speaker enables synthesized current noise and bubble sounds.

From the WasmVeneer root with Rust and Node installed, run
`node examples/reef/build.mjs --test`. Open `target/tideglass.html` in a WebGL 2 browser.
The compiler resolves the imports in `main.vn`. The build compiles one module, embeds shaders and browser
code, and checks the gzip size against 4,000,000 bytes. No asset server is needed.

- `ocean.vn` contains movement, seabed height, placement, game rules and memory layout.
- `scene.vn` batches and culls visible instances. The renderer uploads one reusable mesh
  for each animal and habitat model from `animals.vn` and `habitat.vn`.
- `host.js` handles input, adaptive resolution, WebGL and Web Audio. The two shaders
  animate the fish and plants and shade the reef, particles and water surface.
- `tests.vn` checks challenge transitions in exact and optimized WebAssembly.

The swimmer slides around solid reef formations and over their tops. The game
uses rounded contact against columns measured from each mesh, including plant sway.
The camera retracts when blocked and switches to first person in narrow gaps.
Schooling animals give the swimmer room. The mobile quality setting reduces distant colonies
and render resolution as frame time rises.
