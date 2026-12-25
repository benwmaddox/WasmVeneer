# Bellwake

A third-person platformer built around an original island courier. Restore the
Sunbell by recovering 55 bells, reaching Crown of Dawn and defeating its guardian.
For full completion find 120 bells, 432 challenge crystals, five harbor crystals
and twelve offshore postmarks.

## Build and play

Run these commands from the WasmVeneer repository root with Rust and Node 22 or newer.

```sh
node examples/bellwake/build.mjs --test
python -m http.server 8080 --bind 127.0.0.1 --directory examples/bellwake
```

Open [the game](http://127.0.0.1:8080/) or [the editor](http://127.0.0.1:8080/tools/).
The build also produces `target/Bellwake.html`, which opens directly in a modern
WebGL 2 browser with import map support. The offline copy embeds all islands.
The served version downloads one island at a time. The browser stores collected
items locally. File URL storage varies between browsers. Use the HTTP version
for reliable saves, editor previews and an independently cacheable web build.

| Action | Keyboard and mouse | Touch |
|---|---|---|
| Move | WASD or arrow keys | Left stick |
| Look | Drag or turn with Q and R | Drag the view |
| Jump and glide | Press and hold Space | Hold Jump |
| Slide | Hold Shift | Hold Slide |
| Enter a gate | E or click Enter | Tap Enter |
| Pause and travel | Escape or pause icon | Tap pause |
| Ambient audio | Music note button | Music note button |

Follow the crystals to the first gate. The compass points to nearby bells.
Each island has seven exploration bells and three challenges. Stomp a guardian
three times, run between pennants in 18 seconds, and bring ten crystals to the
exchange. A spring pad launches the courier. Hold jump on the descent to glide.
Slide into smaller foes except spinners. Find the hidden mail carrier on a tiny
islet beyond each cove for a postmark. The sea chart shows an envelope on visited
outposts. Rescue returns to the last checkpoint. Health and relay state reset on
a fresh visit. Checkpoints last for the current visit.

## Code and data

- [main.vn](main.vn) is the compiler entry point. [island.vn](island.vn) owns
  the memory layout, height samples and static spatial grid. A linked list keeps
  moving objects independent of the grid.
- [movement.vn](movement.vn) simulates at 120 Hz, with buffered input, a short
  grace period after a ledge, sliding, swimming, gliding and moving platforms.
  [encounters.vn](encounters.vn) owns the relay, checkpoints, enemies, unlocks
  and sound events. Thirty regular enemy variants combine five movement patterns
  with six speed and color groups. Each island has one three-hit guardian.
- [scene.vn](scene.vn) interpolates motion, checks camera clearance, culls
  scenery and writes consecutive 32-byte instance records. Eight WebAssembly
  pages (512 KiB) cover a 65 × 65 height grid, 2,048 objects, 256 cell heads and
  space for 2,113 visible instances. This figure excludes browser and GPU memory.
- [host.js](host.js) handles streaming, saves, UI and quality control. The
  [renderer](renderer.js) shares procedural [meshes](models.js) between
  instances. [Shaders](shaders/world.js) animate articulated characters,
  foliage and water, and render sun shadows, clouds and changing light.
  The [sound host](sound.js) builds filtered wind, surf and positional effects
  on demand. No game runtime packages or remote assets are required.
- [islands.mjs](islands.mjs) generates deterministic terrain and encounter
  layouts offline. The worlds share rules and several challenge designs.
  The [tools guide](tools/README.md) covers terrain editing, playtesting and
  Blender glTF/GLB conversion. The build regenerates `worlds/*.bw`. Keep
  authored edits outside that directory. Saves use object indices, so preserve
  existing collectible order or migrate the `bellwake.v1` storage schema.

## Verification and profiling

The build with `--test` runs exact and optimized WasmVeneer tests, level and mesh
codec tests, and two complete [campaign replays](verify.mjs). The replays navigate
via movement inputs and check restored collection state, gate requirements,
finite camera and instance data and stable memory use.

For browser checks, install Playwright with Chromium separately and run
`node examples/bellwake/browser.mjs`. Set `PLAYWRIGHT_MODULE` to a module URL and
`CHROMIUM_PATH` to an executable if using an existing installation. The test
covers the offline package and streamed game, keyboard and touch, saving and
reloading, and both quality settings on all 13 spawn views. It checks WebGL
errors and budgets of fewer than 100 draws and at most 300,000 triangles,
including the shadow pass.

Open **Pause → Performance** to see frame time, CPU simulation and submission
time, scene counts, WebAssembly memory and internal resolution. Submission time
does not measure GPU completion. Mobile devices use a 1,024-pixel shadow map
and omit multisample antialiasing. Sustained slow frames reduce resolution,
distance, shadow filtering and vegetation. For device acceptance, play for at
least 15 minutes on each target phone, including a crowded portal view and a
guardian encounter. Record hot and cold frame times, peak memory and resolution.
Aim for 60 FPS on recent phones and 30 FPS on lower-powered models. Desktop
software rendering cannot establish these results.
