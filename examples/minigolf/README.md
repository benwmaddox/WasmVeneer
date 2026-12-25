# Cape Pines

Three holes of mini golf in WasmVeneer. The game has no third-party runtime dependencies or external assets. Use a browser with WebGL 2 enabled.

From the repository root, build and serve the example.

```sh
cargo run -- build examples/minigolf/golf.vn -o examples/minigolf/golf.wasm
python -m http.server 8000 --bind 127.0.0.1 --directory examples/minigolf
```

Open [Cape Pines](http://127.0.0.1:8000/). Run the physics and round tests with `cargo run -- test examples/minigolf/golf.vn`.

For an offline copy, run `node examples/minigolf/bundle.mjs` after the build. Open `target/Cape-Pines.html` directly in a browser. The optional packaging script checks that the standalone file stays under 1 MB.

## Playing

- Press anywhere on the course and drag left or right to turn. Pull down to increase power. Release to putt. Return to the starting height before releasing to turn without shooting.
- Alternatively, aim with the left and right arrow keys. Hold Shift for smaller adjustments. Hold Space to charge, then release to putt.
- White dots show the initial direction. Hills and banks change the path. A fast shot can skip the cup. The camera turns toward the pin when the ball stops.
- Finish all three holes in 12 strokes for par. The circular arrow restarts the round.

## Camera

The camera follows the ball at a fixed angle and distance. Shoreline pines sit
outside its orbit. A gold outline marks the part of the ball hidden by scenery.
The flagstick comes out within two metres of the cup or when it would block the
view. After a putt the camera pauses briefly and turns smoothly toward the pin.
Drag, aim with the arrow keys or press Space to take control mid-turn.

## Rendering

`golf.vn` builds the terrain, obstacles, scenery and moving meshes in exported memory. Its fixed 5 ms simulation uses the same centre line and height functions as the mesh. The game uses `std/math` for angles and clamping, `std/vector` for distances and reflections, and `std/buffer` for checked vertex indexing. The cursor counts vertices internally. The exported `reset` and `frame` functions return byte counts for WebGL. Each vertex occupies 16 bytes with three little-endian floats followed by blue, green, red and a material ID.

`index.html` handles browser input, the score display and WebGL calls. It uploads the static mesh and builds the shadow map once per hole. Each frame it updates the dynamic tail of the vertex buffer. The two GLSL shaders handle projection, lighting, surface detail, sky and water.
