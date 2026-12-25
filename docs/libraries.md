# Optional libraries for games

Select helpers with `use "std/random";` or `use "game/world";`. The compiler
embeds the sources. These libraries have no host imports or hidden global state.
The optimizer removes unreachable helpers. Exact builds keep all functions in
selected libraries, including their dependencies.

The examples in [game_libraries.vn](../tests/game_libraries.vn) exercise the
contracts in exact and optimized modes. Run them with
`cargo run -- test tests/game_libraries.vn`. For the memory and dependency
checks as well, use `cargo test --test game_libraries`.

## Storage

Declare a 32-bit linear memory with the default 64 KiB pages. The arena and pool
support nonnegative signed addresses below 2 GiB. Their initializers check
that the declared regions fit in memory. Callers must reserve those regions,
keep them separate and leave allocator metadata untouched.

```text
memory 2;
use "std/arena";
use "std/pool";
layout {
  SCRATCH: ARENA_BYTES;
  BYTES: 8192;
  HANDLES: POOL_BYTES + 128 * POOL_SLOT_BYTES;
}
export fn setup() {
  arena_init(SCRATCH, BYTES, BYTES.size);
  pool_init(HANDLES, 128);
}
```

- [std/arena](../std/arena.vn) reserves `ARENA_BYTES` for its header, separate
  from the supplied data span. `arena_alloc(header, bytes, alignment)` returns
  an aligned address, or -1 on exhaustion, negative size or invalid alignment.
  Alignment must be a positive power of two. Failure leaves the cursor unchanged.
  Save `arena_mark(header)` before a batch. `arena_rewind(header, mark)`
  accepts an address between the span start and the current cursor, inclusive,
  and returns success. Only pass a saved mark from this arena. `arena_reset(header)`
  reclaims the entire span. Neither operation clears memory.
- [std/pool](../std/pool.vn) manages integer slot indices for caller-owned
  payloads. Reserve `POOL_BYTES + capacity * POOL_SLOT_BYTES` for metadata.
  `pool_take(header)` returns an index or -1. `pool_release(header, slot)` returns
  false for an invalid or already-free slot. `pool_count(header)` and
  `pool_live(header, slot)` query occupancy. Recycling is immediate, so discard
  stale indices after release. Use a [typed buffer](../std/buffer.vn) to store
  payloads separately.

## Sampling and rotations

- [std/random](../std/random.vn) has a reproducible 32-bit stream for games.
  Assign `seed = random_next(seed);` on each draw. Any `uint` seed works.
  `random_unit(seed)` gives a double in [0, 1). `random_range(seed, lo, hi)`
  rescales it. `random_index(seed, count)` maps the upper product bits to an
  index below a positive int count. These conversions leave the seed unchanged.
- [std/quaternion](../std/quaternion.vn) uses four doubles in XYZW order.
  `quat_axis(x, y, z, radians)` normalizes the axis. `quat_normalize(x, y, z, w)`
  returns identity for a zero quaternion. `quat_mul` takes eight components
  and applies the second rotation first. `quat_rotate` takes a unit quaternion
  followed by XYZ and returns XYZ. `quat_nlerp` takes two unit quaternions and
  a fraction from 0 to 1 for shortest-arc normalized linear interpolation.
  This produces smooth orientations with nonuniform angular speed.
- [std/geometry](../std/geometry.vn) samples Y-up primitives using double UVs
  in [0, 1]. `geom_ring(u)` returns XZ, `geom_sphere(u, v)` returns XYZ on the unit
  sphere from south to north. `geom_frustum(u, v, bottom, top, height)` samples
  an uncapped side from Y = 0 up. Use equal radii for cylinders or a zero radius
  for a cone tip. `geom_box(face, u, v)` samples one unit-cube face, numbered
  0 through 5 in +X, -X, +Y, -Y, +Z, -Z order.

For a grid of C columns and R rows of quads, reserve (C+1) × (R+1) vertices
and at most 6 × C × R indices per surface. Store vertices in increasing U,
then V. Duplicate the seam at U = 1 for texture coordinates.
`geom_quad(first, C+1)` returns six indices for two outward-facing triangles
starting at the lower-left vertex index. Skip the first triangle on collapsed
bottom edges and the second on collapsed top edges. The caller chooses the
format and checks buffer capacity before storing vertices or indices.

## Animation and presentation

- [game/collision](../game/collision.vn) interpolates a height grid split along
  the northeast to southwest diagonal with `collision_surface(a,b,c,d,u,v)`.
  Supply corners in row-major order. For horizontal circles, pass the centre
  displacement and the sum of radii to `collision_overlap` and `collision_push`.
  Multiply the displacement by the latter to obtain a correction. Callers must
  supply a direction for coincident centres. `collision_landing` checks descending
  crossings of a platform top, allowing an 8 cm contact tolerance.
- [game/camera](../game/camera.vn) provides `camera_turn(angle,target,step)`
  for the shortest bounded arc in radians, `camera_follow(old,goal,dt,maxLag)`
  to damp a tracking coordinate and `camera_boom(distance,clear,dt)` to recover
  after an obstruction. Supply seconds and a nonnegative clearance. Bellwake's
  [scene](../examples/bellwake/scene.vn) computes clearance from terrain and props.

- [game/animation](../game/animation.vn) stores rigid joint poses in
  `POSE_BYTES` (28 bytes) as three float32 translation components and four
  float32 rotation components. `pose_set(p, x, y, z, qx, qy, qz, qw)` normalizes
  the rotation. `pose_blend(dst, a, b, t)` clamps the fraction, blends local
  poses and permits either input as the destination. Convert the root with
  `pose_matrix(dst, pose)`. Walk children in parent-first order with
  `pose_world(dst, parentMatrix, localPose)` using separate matrix destinations.
  Each result occupies `MAT4_BYTES` (64 bytes) in [column-major order](../std/matrix.vn).
  For skinning, multiply each world matrix by its inverse bind matrix.
- [game/world](../game/world.vn) maps a scalar coordinate with
  `world_cell(coordinate, width)`, flooring across zero. Use a positive width.
  `world_resident(x, z, cx, cz, radius)` checks a square of cells.
  `world_entering(x, z, oldX, oldZ, cx, cz, radius)` flags newly covered cells.
  `world_slot(x, z, span)` wraps into a square cache. Use span = 2 × radius + 1
  (at most 46340), retain cell coordinates with cached values, and fill the
  entire window on first use. These functions plan streaming. Applications own I/O.
- [game/render](../game/render.vn) tests a bounding sphere conservatively with
  `render_visible(x, y, depth, radius, tanX, tanY, near, far)`. Depth is positive
  in front of the camera. Supply tangents of the two half field-of-view angles.
  `render_lod(distanceSquared, near, far)` returns 0, 1, or 2. Pass linear
  thresholds in increasing order. Equality chooses the coarser level.
- [game/audio](../game/audio.vn) computes mix coefficients. Use listener-relative
  horizontal offsets in `audio_pan(right, forward)`. `audio_gain(distance, reference, limit)`
  fades smoothly from unity at the reference distance to silence at the cutoff.
  `audio_stereo(gain, pan)` returns equal-power left and right gains, with
  pan clamped to [-1, 1]. Apply these coefficients to a mono source in the host
  or a sample loop.
