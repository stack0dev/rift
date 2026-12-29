// Draws a view: into a shadow map, or the number of a triangle for each pixel, which resolve.wgsl turns into colours.

struct View {
  clip: mat4x4f,
  eye: vec4f,
  how: vec4f,
  // The first ring of the land that this view draws.
  land: vec4f,
}

@group(1) @binding(0) var<uniform> view: View;
@group(1) @binding(1) var<storage, read> seen: array<vec2u>;

struct Solid {
  @builtin(position) place: vec4f,
  // The first corner of a triangle has its number: bake.rift gives each triangle a first corner of its own.
  @location(0) @interpolate(flat, first) triangle: u32,
}

struct Holed {
  @builtin(position) place: vec4f,
  @location(0) @interpolate(flat, first) triangle: u32,
  @location(1) @interpolate(flat, first) layer: u32,
  @location(2) uv: vec2f,
}

struct Placed {
  place: vec4f,
  corner: Corner,
  cluster: Cluster,
}

fn placed(i: u32) -> Placed {
  let one = seen[i >> 8u];
  let thing = thing_of(one.x);
  let shape = shape_of(thing.shape);
  let cluster = cluster_of(shape, one.y);
  let corner = corner_of(cluster.first_corner + (i & 255u));
  let p = moved(thing, corner.place);
  return Placed(view.clip * vec4f(p + sway(thing, shape, corner.place, p, frame.eye.w), 1.0), corner, cluster);
}

@vertex
fn solid(@builtin(vertex_index) i: u32) -> Solid { return Solid(placed(i).place, ((i >> 8u) << 7u) | (i & 127u)); }

@vertex
fn holed(@builtin(vertex_index) i: u32) -> Holed {
  let p = placed(i);
  return Holed(p.place, ((i >> 8u) << 7u) | (i & 127u), u32(materials[p.cluster.material * 2u].x), p.corner.uv);
}

@fragment
fn number(in: Solid) -> @location(0) vec4u { return vec4u(in.triangle, 0u, 0u, 0u); }

@fragment
fn number_holed(in: Holed) -> @location(0) vec4u {
  if (textureSample(colors, repeated, in.uv, in.layer).a < 0.5) { discard; }
  return vec4u(in.triangle, 0u, 0u, 0u);
}

@fragment
fn shade_holed(in: Holed) {
  if (textureSample(colors, repeated, in.uv, in.layer).a < 0.4) { discard; }
}

// --- The land ---
//
// Square rings around the camera, each with cells twice as large as the one inside. At the outer side of a ring its odd
// corners go to where the next ring has its edges, so there are no gaps.

const RING = 256;

struct Ground {
  @builtin(position) place: vec4f,
}

fn land_corner(i: u32, ring: u32) -> vec3f {
  let quad = i32(i / 6u);
  let k = i % 6u;
  let c = vec2i(quad % RING, quad / RING) + vec2i(select(0, 1, k == 2u || k == 4u || k == 5u), select(0, 1, k == 1u || k == 2u || k == 4u));
  let cell = frame.how.z * f32(1u << ring);
  let middle = floor(frame.eye.xz / (cell * 2.0)) * 2.0;
  var at = vec2f(c - RING / 2);
  let quad_at = vec2i(quad % RING, quad / RING);
  // The ring inside covers the middle, except of the first one.
  let inside = vec2f(quad_at - RING / 2) + 0.5;
  if (ring > u32(view.land.x) && max(abs(inside.x), abs(inside.y)) < f32(RING / 4 - 1)) { return vec3f(0.0, -1.0e9, 0.0); }
  var p = (middle + at) * cell;
  let out = max(abs(p.x - frame.eye.x), abs(p.y - frame.eye.z)) / (cell * f32(RING / 2));
  let go = clamp((out - 0.8) / 0.15, 0.0, 1.0);
  let odd = vec2f((c - RING / 2) & vec2i(1));
  p -= odd * cell * go;
  let level = log2(max(cell * 1024.0 / 3.0, 1.0)) + go;
  return vec3f(p.x, land_at(p) + bump_at(p, level), p.y);
}

@vertex
fn land(@builtin(vertex_index) i: u32, @builtin(instance_index) ring: u32) -> Ground { return Ground(view.clip * vec4f(land_corner(i, ring), 1.0)); }

@fragment
fn land_number(in: Ground) -> @location(0) vec4u { return vec4u(LAND, 0u, 0u, 0u); }
