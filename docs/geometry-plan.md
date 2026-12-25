# Optional geometry library

Deferred until the buffer API has seen more use. The intended next step is an
opt-in `std/geometry` library for procedural boxes, cylinders, cones and spheres.

Use the [vertex buffer example](../examples/vertex_buffer.vn) to evaluate how
callers can choose a vertex layout, check capacity before writing and obtain
vertex and index counts. Keep rendering, materials and GPU uploads in applications.
Test winding, seams and bounds before adding terrain generation.
