// Makes the land around that of the scene, for the levels of common.wgsl, and the trees on it. All of it depends only on the
// place, so it is there again when the camera comes back.
//
// The picture `mountains` has a height for each 16 metres, which world.rift made with water that cuts the land. The noise is
// that of noise.rift, bit for bit, so world.rift knows the heights too.

struct Around {
  // The cell in the middle of the square, the metres of a cell, and the size of the trees, or 0 for a level.
  now: vec4f,
  // The cell that was in the middle before, whether there was one, and the first of the things for the trees.
  before: vec4f,
  // The metres from the camera from which its trees stand there, and to which.
  far: vec4f,
  // The first shape of the leafy trees and how many there are, and that of the firs.
  shapes: vec4f,
  // The sizes of the two, the height from which there are only firs, and the one where no tree grows.
  trees: vec4f,
  // Which materials are grass, dry grass, the floor of a wood, and sand, and then a meadow and rock.
  grounds: array<vec4f, 2>,
}

@group(1) @binding(0) var<uniform> around: Around;
@group(1) @binding(1) var mountains: texture_2d<f32>;
@group(1) @binding(2) var heights_out: texture_storage_2d<r32float, write>;
@group(1) @binding(3) var covers_out: texture_storage_2d<rgba8unorm, write>;
@group(1) @binding(4) var more_covers_out: texture_storage_2d<rgba8unorm, write>;
@group(1) @binding(5) var<storage, read_write> planted: array<vec4f>;

const TREES_SIDE = 512;

fn own_at(c: vec2i, own: i32) -> f32 {
  return chance((u32(c.x) * 73856093u) ^ (u32(c.y) * 19349663u) ^ (u32(own) * 83492791u));
}

fn smooth_noise(p: vec2f, own: i32) -> f32 {
  let i = vec2i(floor(p));
  let f = p - floor(p);
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  return mix(mix(own_at(i, own), own_at(i + vec2i(1, 0), own), u.x), mix(own_at(i + vec2i(0, 1), own), own_at(i + vec2i(1, 1), own), u.x), u.y);
}

// `rough` of noise.rift. Waves that are smaller than two cells are left out: `waves` is the length of the first, in cells.
fn rough(at: vec2f, steps: i32, own: i32, waves: f32) -> f32 {
  var p = at;
  var sum = 0.0;
  var much = 0.5;
  var wave = waves;
  for (var i = 0; i < steps; i++) {
    let part = clamp(wave * 0.7 - 1.0, 0.0, 1.0);
    if (part <= 0.0) { break; }
    sum += (smooth_noise(p, own + i) - 0.5) * much * part;
    p = vec2f(p.x * 1.6 - p.y * 1.2 + 11.3, p.x * 1.2 + p.y * 1.6 + 5.7);
    much *= 0.48;
    wave *= 0.5;
  }
  return sum;
}

fn curve(a: f32, b: f32, c: f32, d: f32, t: f32) -> f32 { return b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a))); }

fn mountain_row(c: vec2i, y: i32, t: f32) -> f32 {
  let last = vec2i(textureDimensions(mountains)) - 1;
  let one = array<i32, 4>(-1, 0, 1, 2);
  var v = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
  for (var i = 0; i < 4; i++) { v[i] = textureLoad(mountains, clamp(c + vec2i(one[i], y), vec2i(0), last), 0).x; }
  return curve(v[0], v[1], v[2], v[3], t);
}

fn mountain_at(p: vec2f) -> f32 {
  let at = (p / frame.world.x + 0.5) * f32(textureDimensions(mountains).x);
  let c = vec2i(floor(at));
  let f = at - floor(at);
  return curve(mountain_row(c, -1, f.x), mountain_row(c, 0, f.x), mountain_row(c, 1, f.x), mountain_row(c, 2, f.x), f.y);
}

fn made_high(p: vec2f, cell: f32) -> f32 {
  let high = mountain_at(p);
  let wild = smoothstep(2.0, 34.0, high);
  let more = 1.0 + 1.6 * smoothstep(150.0, 900.0, high);
  return high + (rough(p / 46.0, 5, 23, 46.0 / cell) * 13.0 + abs(rough(p / 21.0, 3, 29, 21.0 / cell)) * 7.0) * wild * more + rough(p / 40.0, 3, 31, 40.0 / cell) * 5.0 * (1.0 - wild);
}

// How many trees there are at a place, from 0 to 1.
fn wood_at(p: vec2f, high: f32, steep: f32) -> f32 {
  let patches = smooth_noise(p / 150.0, 41) * 0.45 + smooth_noise(p / 52.0, 42) * 0.25 + smooth_noise(p / 900.0, 46) * 0.3;
  // The floors of the valleys have meadows, and the mountains have clearings.
  let low = 1.0 - smoothstep(18.0, 60.0, high);
  let many = smoothstep(0.24 + 0.24 * low, 0.32 + 0.27 * low, patches);
  // Alone and in small groups they go higher than the wood does.
  let line = around.trees.w + (smooth_noise(p / 310.0, 47) - 0.5) * 260.0;
  return max(many, 0.03) * smoothstep(1.6, 5.0, high) * (1.0 - smoothstep(line - 130.0, line + 60.0, high)) * (1.0 - smoothstep(1.15, 1.5, steep));
}

fn put(cover: ptr<function, array<f32, 8>>, i: f32, much: f32) { (*cover)[i32(i)] += much; }

// The cell of the square around `middle` that has a place in a picture with `side` cells.
fn cell_of(id: vec2i, middle: vec2i, side: i32) -> vec2i {
  let first = middle - side / 2;
  return first + ((id - first) & vec2i(side - 1));
}

// Whether a cell was in the square before.
fn was_there(c: vec2i, side: i32) -> bool {
  let first = vec2i(around.before.xy) - side / 2;
  return around.before.z > 0.0 && all(c >= first) && all(c < first + side);
}

@compute @workgroup_size(8, 8)
fn fill(@builtin(global_invocation_id) id: vec3u) {
  let c = cell_of(vec2i(id.xy), vec2i(around.now.xy), LEVEL_SIDE);
  if (was_there(c, LEVEL_SIDE)) { return; }
  let cell = around.now.z;
  let p = vec2f(c) * cell;
  let high = made_high(p, cell);
  textureStore(heights_out, vec2i(id.xy), vec4f(high));
  let slope = vec2f(made_high(p + vec2f(cell, 0.0), cell) - high, made_high(p + vec2f(0.0, cell), cell) - high) / cell;
  let steep = length(slope);
  let some = rough(p * 0.11, 3, 51, 9.0 / cell);
  // Only large cells hide how steep the land is.
  let rock = smoothstep(1.0, 1.3, steep * (1.0 + 0.03 * log2(cell)) + some * 0.7 + 0.4 * smoothstep(500.0, 1100.0, high));
  let sand = (1.0 - smoothstep(0.3, 0.9, high + some * 1.6)) * (1.0 - rock);
  let trees = smoothstep(0.25, 0.7, wood_at(p, high, steep)) * (1.0 - rock) * (1.0 - sand);
  let open = (1.0 - rock) * (1.0 - sand) * (1.0 - trees);
  // High above the wood the grass is dry.
  let dry = max(0.7 * smoothstep(0.55, 0.75, smooth_noise(p / 23.0, 61) + some * 0.4), smoothstep(around.trees.w - 250.0, around.trees.w + 150.0, high) * 0.8);
  let meadow = (1.0 - smoothstep(20.0, 60.0, high)) * smoothstep(0.4, 0.5, smooth_noise(p / 75.0, 62));
  var cover = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  // From far away one sees no floor of the wood but its leaves, and very far no trees are drawn.
  let leaves = trees * 0.6 * smoothstep(2.0, 5.0, log2(cell));
  put(&cover, around.grounds[0].x, open * (1.0 - meadow) * (1.0 - dry) + leaves);
  put(&cover, around.grounds[0].y, open * (1.0 - meadow) * dry);
  put(&cover, around.grounds[0].z, trees - leaves);
  put(&cover, around.grounds[0].w, sand);
  put(&cover, around.grounds[1].x, open * meadow);
  put(&cover, around.grounds[1].y, rock);
  textureStore(covers_out, vec2i(id.xy), vec4f(cover[0], cover[1], cover[2], cover[3]));
  textureStore(more_covers_out, vec2i(id.xy), vec4f(cover[4], cover[5], cover[6], cover[7]));
}

// A place for a tree in each cell. One without a tree keeps a thing of no size, which nothing sees.
@compute @workgroup_size(8, 8)
fn plant(@builtin(global_invocation_id) id: vec3u) {
  let c = cell_of(vec2i(id.xy), vec2i(around.now.xy), TREES_SIDE);
  if (was_there(c, TREES_SIDE)) { return; }
  let k = (u32(around.before.w) + id.y * u32(TREES_SIDE) + id.x) * 4u;
  planted[k] = vec4f(0.0, 0.0, 0.0, 0.0);
  planted[k + 1u] = vec4f(0.0, 0.0, 0.0, -100000.0);
  planted[k + 2u] = vec4f(0.0, 0.0, 0.0, 0.0);
  planted[k + 3u] = vec4f(around.shapes.x, 0.0, 0.0, 1.0);
  let apart = around.now.z;
  let p = (vec2f(c) + vec2f(own_at(c, 1), own_at(c, 2)) * 0.9) * apart;
  if (own_land(p) > 0.0) { return; }
  // The heights are those of the level that is there at this distance.
  let cell = max(around.far.x / 440.0, 1.0);
  let high = made_high(p, cell);
  if (high < 1.2) { return; }
  let slope = vec2f(made_high(p + vec2f(3.0, 0.0), cell) - high, made_high(p + vec2f(0.0, 3.0), cell) - high) / 3.0;
  if (own_at(c, 3) > wood_at(p, high, length(slope))) { return; }
  let fir = smooth_noise(p / 210.0, 45) + (high - around.trees.z) * 0.0022 - own_at(c, 9) * 0.2 > 0.5;
  // Near the line where they end, trees are small.
  let size = (0.95 + 0.75 * own_at(c, 4)) * around.now.w * select(around.trees.x, around.trees.y, fir) * (1.0 - 0.45 * smoothstep(around.trees.w - 300.0, around.trees.w, high));
  let kind = select(around.shapes.xy, around.shapes.zw, fir);
  let shape = kind.x + min(floor(own_at(c, 6) * kind.y), kind.y - 1.0);
  let turn = own_at(c, 7) * 2.0 * PI;
  let up = normalize(vec3f((own_at(c, 8) - 0.5) * 0.12, 1.0, (own_at(c, 10) - 0.5) * 0.12));
  let x = normalize(cross(up, vec3f(cos(turn), 0.0, sin(turn)))) * size;
  let z = cross(x, up);
  planted[k] = vec4f(x.x, up.x * size, z.x, p.x);
  planted[k + 1u] = vec4f(x.y, up.y * size, z.y, high - 0.15 - around.far.x * 0.0005);
  planted[k + 2u] = vec4f(x.z, up.z * size, z.z, p.y);
  planted[k + 3u] = vec4f(shape, f32(u32(c.x * 71 + c.y) & 65535u), 1.0, select(-around.far.x, around.far.y, around.far.x <= 0.0));
}
