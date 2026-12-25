# Optional geometry library

The opt-in [std/geometry](../std/geometry.vn) library now provides surface samples
for procedural boxes, cylinders, cones and spheres. See the [API notes](libraries.md)
and [seam, winding and overflow tests](../tests/game_libraries.vn).

Callers choose their own vertex layout, check capacity before writing and track
vertex and index counts. The [vertex buffer example](../examples/vertex_buffer.vn)
shows checked storage. Applications handle rendering, materials and GPU uploads.
