// The land: square tiles that are finer near the camera. The world has their colours, and the loose things and the grass
// on them.

// x, z, the side, and the distance at which the tile has gone over into the next coarser one.
@group(1) @binding(1) var<storage, read> tiles: array<vec4f>;

const PARTS = 16.0;

struct Ground {
  @builtin(position) at: vec4f,
  @location(0) place: vec3f,
}

@vertex
fn land_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Ground {
  let tile = tiles[k];
  let cell = vec2f(f32(i % 17u), f32(i / 17u));
  let part = tile.z / PARTS;
  let far = distance(tile.xy + cell * part, frame.eye.xz);
  // Every second corner goes to its neighbour, so that the tile fits the coarser one next to it.
  let t = saturate((far / tile.w - 0.84) / 0.15);
  let p = tile.xy + (cell - fract(cell * 0.5) * 2.0 * t) * part;
  let place = vec3f(p.x, land_height(p), p.y);
  return Ground(frame.view * vec4f(place, 1.0), place);
}

// --- Loose things and grass, which stand around the camera ---

struct Bit {
  @builtin(position) at: vec4f,
  @location(0) place: vec3f,
  @location(1) normal: vec3f,
  @location(2) @interpolate(flat) kind: vec4f,
  @location(3) own: vec3f,
}

const BALL = array<vec3f, 12>(
  vec3f(-0.526, 0.851, 0.0), vec3f(0.526, 0.851, 0.0), vec3f(-0.526, -0.851, 0.0), vec3f(0.526, -0.851, 0.0),
  vec3f(0.0, -0.526, 0.851), vec3f(0.0, 0.526, 0.851), vec3f(0.0, -0.526, -0.851), vec3f(0.0, 0.526, -0.851),
  vec3f(0.851, 0.0, -0.526), vec3f(0.851, 0.0, 0.526), vec3f(-0.851, 0.0, -0.526), vec3f(-0.851, 0.0, 0.526));
const SIDES = array<u32, 60>(
  0, 11, 5, 0, 5, 1, 0, 1, 7, 0, 7, 10, 0, 10, 11, 1, 5, 9, 5, 11, 4, 11, 10, 2, 10, 7, 6, 7, 1, 8,
  3, 9, 4, 3, 4, 2, 3, 2, 6, 3, 6, 8, 3, 8, 9, 4, 9, 5, 2, 4, 11, 6, 2, 10, 8, 6, 7, 9, 8, 1);

/// How many cells a grid has on a side here.
fn across_of(all: i32) -> i32 { return i32(f32(all) * frame.more.x); }

/// The cell of a grid around the camera that has the number `k`.
fn cell_of(k: u32, across: i32, size: f32) -> vec2i {
  let middle = vec2i(floor((frame.eye.xz + frame.ahead.xz * size * f32(across) * 0.36) / size));
  return middle + vec2i(i32(k) % across, i32(k) / across) - across / 2;
}
