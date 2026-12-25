# Bellwake Field Labs

Two practice islands for testing movement and camera behavior independently of the
campaign. The labs never read or write Bellwake's campaign progress. Rebuild from
the repository root with Rust and Node 22 or newer.

```sh
node examples/bellwake-labs/build.mjs --test
```

Open `target/Bellwake-Labs.html` directly in a WebGL 2 browser. Append
`#camera` to start on Orchard Bluffs. For the unbundled development version,
serve the whole examples directory so that shared Bellwake modules resolve.

```sh
python -m http.server 8080 --bind 127.0.0.1 --directory examples
```

Visit [the field labs](http://127.0.0.1:8080/bellwake-labs/).
The build writes only the labs WASM and its standalone HTML. Shared geometry,
rendering, world storage and encounter code come from Bellwake. The labs provide
their own controller, camera, shaders for fading and poses, and course layouts.

## Play

| Action | Keyboard and mouse | Touch |
|---|---|---|
| Move | WASD or arrows, hold X to walk | Left stick, small deflection to walk |
| Sprint | Hold Shift | Toggle Sprint |
| Look | Drag or turn with Q and E | Drag the view |
| Jump | Space | Jump |
| Slide | Hold F | Hold Slide |
| Center behind the courier | C | Crosshair |
| Reset current station | R | Circular arrow |
| Change station | [ and ] or station menu | Station arrows or menu |
| Tune | T or sliders button | Sliders button |
| Switch setups | V | A or B in Tune |

Release Jump early for a low hop. Press it again in midair for a double jump
or against a wall to kick away. Hold it during descent to glide. Jump while
moving and sliding to launch forward. Push into a ledge on the way down to
grab it. Jump to climb or slide to drop. The spring pad at Sunset slope launches
you without a button press.

**Movement — Sunwake Cay.** The flags on Sprint straight are spaced ten metres
apart. Test braking, then use Gap jumps, Kick canyon, Sunset slope, Pearl lagoon
and Drift pads for platforming, climbing, sliding, swimming and moving landings.
The display measures horizontal speed, the current or most recent jump's peak
above takeoff, and the fastest speed since reset.

**Camera — Orchard Bluffs.** Weave through Tree slalom, orbit close to Market
alleys, glide off Clifftop dive, climb Ribbon trail, circle the Boss ring and
cross the flag gate in Reveal garden. The readout shows camera distance to the
player pivot and pitch. Manual look takes priority for 1.6 seconds. Center
eases toward the courier's facing direction and can be interrupted by dragging.
Trees and thin platforms fade where they obscure the player. A very confined
space can bring the eye close enough for the courier to fade out entirely.

## Comparing settings

Open Tune and copy A to B. Change one setting in B, then reset and repeat
the same station with each profile. Both profiles include movement and camera
settings. Changes apply immediately and persist under `bellwake.field-labs.v1`
when browser storage is available. Defaults restores only the active lab in the
selected profile. Half speed slows the simulation for inspection.

## Verification

The build's `--test` option runs exact and optimized WasmVeneer tests, validates
course geometry and replays 480 frames at each station. The replay checks eye
clearance from terrain and crates, finite camera coordinates, instance capacity,
water entry and camera travel between frames. The distance limit applies to
these scripted paths at 60 Hz. Deliberate teleports and arbitrary tuning
combinations have different bounds.

For browser checks, use Playwright with Chromium and run
`node examples/bellwake-labs/browser.mjs`. Set `PLAYWRIGHT_MODULE` to a module
URL and `CHROMIUM_PATH` to an executable for an existing installation.
The test uses software WebGL, exercises keyboard and simultaneous touch input,
checks profile switching and saves layout screenshots in `target/`.
Physical phone handling and sustained frame rates still need device testing.
