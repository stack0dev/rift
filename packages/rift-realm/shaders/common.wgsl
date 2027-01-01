// What all shaders of the renderer share: the numbers of a frame, the models, and the pictures of their materials.
// bake.rift says what the buffers of the models have. Whole numbers in them are floats, which hold them exactly.

struct Frame {
  // World to screen: with the small shift of this frame, without it, and without it one frame before.
  clip: mat4x4f,
  still: mat4x4f,
  before: mat4x4f,
  // Screen to world, with the shift.
  back: mat4x4f,
  // The camera, and the time in seconds.
  eye: vec4f,
  // The camera one frame before, and the part of the time since then in which the picture takes light.
  eye_before: vec4f,
  // Pixels, and one over them.
  size: vec4f,
  // To the sun, and the number of the frame.
  sun: vec4f,
  // The light of the sun outside the air, and how much light the picture takes.
  sun_light: vec4f,
  // How fast the wind blows along x and z, how strong, and the time one frame before.
  wind: vec4f,
  // How thick the fog is near the ground, the height at which it is a third of that, where the ground is, and how far
  // the fog reaches that has shafts of light.
  fog: vec4f,
  // The colour that the fog scatters, and how much it scatters forward.
  fog_color: vec4f,
  // The corner of the land with the smallest x and z, its size in metres, and the pixels of its height map.
  land: vec4f,
  // The shadow maps: world to each of them, and the size of a pixel of each in metres.
  shade: array<mat4x4f, 4>,
  shade_pixel: vec4f,
  shade_far: vec4f,
  // The probes that bounce.wgsl describes, how old all that people built looks, and the most parts of a shape.
  probe: vec4f,
  probes: vec4f,
  // How many things the scene has placed, the metres to the near side of the view, the metres of the smallest cell of the
  // land, and the pixels of a metre at one metre from the camera.
  how: vec4f,
  // How much of the light of the sky counts, the material of the land that settles on things: moss, or snow, how much snow
  // lies on all things from 0 to 1, and how much of it falls.
  sky: vec4f,
  // The height of the water, or far below the land, how high its waves are, how many metres one sees into it, and its foam.
  water: vec4f,
  // The colour that deep water throws back, and how many metres wide the lens of the camera is.
  water_color: vec4f,
  // How much of the sky has clouds, from 0 to 1, the heights between which they are, and how fast light gets lost in them.
  clouds: vec4f,
  // The camera and the time for which clouds.wgsl makes its next picture.
  clouds_at: vec4f,
  // How far the camera went and the wind did not since the picture that is shown, and the part of the next one that this
  // frame makes, or -1 for all of it.
  clouds_move: vec4f,
  // Two falls, as falls.wgsl reads them. One that is 0 metres wide is not there.
  falls: array<vec4f, 4>,
  // The corner of the marks in the land with the smallest x and z, their size in metres, or 0, and the deepest one in metres.
  marks: vec4f,
  // The material of the land that shows in them, how wet all things are, the seconds in which the tracks of feet fill, and
  // whether there are any.
  marks_below: vec4f,
  // The land around that of the scene: its side in metres, or 0 for none, the height from which snow lies on it, the
  // metres of the band at the edge of the scene's land in which the one goes over into the other, and how much haze is in
  // the air.
  world: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> shapes: array<vec4u>;
@group(0) @binding(2) var<storage, read> forms: array<vec4f>;
@group(0) @binding(3) var<storage, read> clusters: array<vec4f>;
@group(0) @binding(4) var<storage, read> corners: array<f32>;
@group(0) @binding(5) var<storage, read> triangles: array<u32>;
@group(0) @binding(6) var<storage, read> materials: array<vec4f>;
@group(0) @binding(7) var<storage, read> things: array<vec4f>;
// Colour and cover, and normal x and y, roughness, and light in gaps.
@group(0) @binding(8) var colors: texture_2d_array<f32>;
@group(0) @binding(9) var details: texture_2d_array<f32>;
@group(0) @binding(10) var repeated: sampler;
@group(0) @binding(11) var smooth_edge: sampler;
@group(0) @binding(12) var land_height: texture_2d<f32>;
@group(0) @binding(13) var land_cover: texture_2d_array<f32>;
@group(0) @binding(14) var bumps: texture_2d_array<f32>;
// What pressed the land down: how deep, and how much of what is below shows.
@group(0) @binding(16) var land_marks: texture_2d<f32>;
// The tracks of feet around the camera: see ground.wgsl.
@group(0) @binding(17) var<storage, read> tracks: array<vec2u>;
// The land around the camera outside of the scene's: see `level_at`. Two layers of covers belong to each of heights.
@group(0) @binding(18) var level_heights: texture_2d_array<f32>;
@group(0) @binding(19) var level_covers: texture_2d_array<f32>;

const PI = 3.14159265359;
// The part of the sun that drops of mist send on to each other, which lights the mist in a shadow too.
const AGAIN = 0.035;
const LAND = 0x80000000u;
// Whether there is land around that of the scene. The renderer sets it to false for a scene without it (`shaders` in
// render.rift), so that its shaders do not have that code.
const AROUND = true;
// The bit of a pixel that says that it is a part of someone who moves: see pixel.wgsl.
const BODY = 0x1000000u;
// Which of the flags of a material says that it is metal: `Look` in render.rift.
const METAL = 0x200000u;
// And that no snow lies on it.
const CLEAN = 0x400000u;
// And that it is the glass of a window, with a room behind it.
const GLASS = 0x800000u;
// Hair has both of these flags. Its holes are where a strand is not, and how much of a pixel is one has steps.
const HAIR = 0xA00000u;
// And that it is skin, into which light goes. Skin has no holes: with this flag the float of the flags has no room for theirs.
const SKIN = 0x1000000u;

// --- Chance and noise ---

fn hash1(n: u32) -> u32 {
  var x = n * 747796405u + 2891336453u;
  x = ((x >> ((x >> 28u) + 4u)) ^ x) * 277803737u;
  return (x >> 22u) ^ x;
}

fn chance(n: u32) -> f32 { return f32(hash1(n)) / 4294967296.0; }

fn hash2(p: vec2i) -> u32 { return hash1(u32(p.x) ^ hash1(u32(p.y))); }

fn noise2(p: vec2f) -> f32 {
  let i = vec2i(floor(p));
  let f = p - floor(p);
  let u = f * f * (3.0 - 2.0 * f);
  let a = mix(chance(hash2(i)), chance(hash2(i + vec2i(1, 0))), u.x);
  let b = mix(chance(hash2(i + vec2i(0, 1))), chance(hash2(i + vec2i(1, 1))), u.x);
  return mix(a, b, u.y);
}

// A smooth number from 0 to 1 for a place in space.
fn noise3(p: vec3f) -> f32 {
  let i = vec3i(floor(p));
  let f = fract(p);
  let u = f * f * (3.0 - 2.0 * f);
  var sum = 0.0;
  for (var k = 0; k < 8; k++) {
    let c = vec3i(k & 1, (k >> 1u) & 1, k >> 2u);
    let w = select(1.0 - u, u, c == vec3i(1));
    let q = i + c;
    sum += chance(u32(q.x) ^ hash2(q.yz)) * w.x * w.y * w.z;
  }
  return sum;
}

fn fbm2(at: vec2f, steps: i32) -> f32 {
  var p = at;
  var sum = 0.0;
  var much = 0.5;
  for (var i = 0; i < steps; i++) {
    sum += noise2(p) * much;
    much *= 0.5;
    p = vec2f(p.x * 1.6 - p.y * 1.2, p.x * 1.2 + p.y * 1.6) + 17.3;
  }
  return sum;
}

// A number from 0 to 1 for a pixel, spread so that neighbours differ (Jimenez), which moves with each frame.
fn dither(p: vec2f, n: f32) -> f32 {
  let q = p + 5.588238 * (n - 64.0 * floor(n / 64.0));
  return fract(52.9829189 * fract(dot(q, vec2f(0.06711056, 0.00583715))));
}

// --- Directions ---

fn octahedral(v: vec2f) -> vec3f {
  var n = vec3f(v, 1.0 - abs(v.x) - abs(v.y));
  let t = max(-n.z, 0.0);
  n.x += select(t, -t, n.x >= 0.0);
  n.y += select(t, -t, n.y >= 0.0);
  return normalize(n);
}

fn to_octahedral(n: vec3f) -> vec2f {
  let p = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
  let s = vec2f(select(-1.0, 1.0, p.x >= 0.0), select(-1.0, 1.0, p.y >= 0.0));
  return select((1.0 - abs(p.yx)) * s, p, n.z >= 0.0);
}

// Two directions that stand on `n` and on each other (Duff and others).
fn frame_of(n: vec3f) -> mat3x3f {
  let s = select(-1.0, 1.0, n.z >= 0.0);
  let a = -1.0 / (s + n.z);
  let b = n.x * n.y * a;
  return mat3x3f(vec3f(1.0 + s * n.x * n.x * a, s * b, -s * n.x), vec3f(b, s + n.y * n.y * a, -n.y), n);
}

// --- Models ---

// The skin of a crown has holes where a pixel is smaller than this many metres.
const SKIN_HOLES = 0.28;

struct Corner {
  place: vec3f,
  normal: vec3f,
  uv: vec2f,
  // How much the surface bends out, in one over the unit of the shape.
  bend: f32,
}

struct Shape {
  ball: vec4f,
  first_form: u32,
  forms: u32,
  first_cluster: u32,
  first_corner: u32,
  first_triangle: u32,
  first_material: u32,
  height: f32,
  parts: u32,
  // For a person, how many corners after those of this frame the ones of the frame before come, and else 0.
  before: u32,
}

struct Cluster {
  ball: vec4f,
  first_corner: u32,
  first_triangle: u32,
  corners: u32,
  triangles: u32,
  material: u32,
  // Whether it is a part of a closed skin in place of leaves: see canopy.rift.
  canopy: bool,
}

// A thing in the world: three rows of its transform, and its shape, a number by chance, and its kind.
struct Thing {
  rows: mat3x4f,
  shape: u32,
  own: u32,
  // How much it bends in the wind, or below 0 how much settles on it. How far it can be seen in metres, or 0.
  bend: f32,
  far: f32,
}

fn shape_of(i: u32) -> Shape {
  let b = shapes[i * 4u + 1u];
  let c = shapes[i * 4u + 2u];
  return Shape(bitcast<vec4f>(shapes[i * 4u]), b.x, b.y, b.z, b.w, c.x, c.y, bitcast<f32>(c.z), c.w, shapes[i * 4u + 3u].x);
}

fn cluster_of(shape: Shape, i: u32) -> Cluster {
  let b = clusters[i * 2u + 1u];
  let counts = u32(b.z);
  let material = u32(b.w);
  // The parts of a body move, so each of them can be anywhere in its ball.
  let ball = select(clusters[i * 2u], shape.ball, shape.before > 0u);
  return Cluster(ball, shape.first_corner + u32(b.x), shape.first_triangle + u32(b.y), counts >> 8u, counts & 255u, shape.first_material + (material & 65535u), material > 65535u);
}

fn corner_of(i: u32) -> Corner {
  let k = i * 6u;
  // `facing` in bake.rift.
  let bits = bitcast<u32>(corners[k + 3u]);
  let n = ((bits >> 31u) << 23u) | (bits & 8388607u);
  let v = vec2f(f32(n >> 12u), f32(n & 4095u)) / 4095.0 * 2.0 - 1.0;
  return Corner(vec3f(corners[k], corners[k + 1u], corners[k + 2u]), octahedral(v), vec2f(corners[k + 4u], corners[k + 5u]), f32((bits >> 23u) & 255u) - 128.0);
}

fn thing_of(i: u32) -> Thing {
  let k = i * 4u;
  let last = things[k + 3u];
  return Thing(mat3x4f(things[k], things[k + 1u], things[k + 2u]), u32(last.x), u32(last.y), last.z, last.w);
}

fn moved(thing: Thing, p: vec3f) -> vec3f { return vec4f(p, 1.0) * thing.rows; }

fn turned(thing: Thing, n: vec3f) -> vec3f { return vec4f(n, 0.0) * thing.rows; }

fn size_of(thing: Thing) -> f32 { return length(vec3f(thing.rows[0].x, thing.rows[1].x, thing.rows[2].x)); }

// --- Birds ---
//
// The thing of a bird stands still in the middle of what its flock flies around (`flies` in render.rift).

fn is_bird(thing: Thing) -> bool { return thing.bend <= -100.0; }

// Where a bird is around the middle of its flock. The flock goes around in one direction, and the middle of it wanders.
fn bird_at(thing: Thing, time: f32) -> vec3f {
  let wide = -100.0 - thing.bend;
  let own = thing.own * 16u;
  let flock = chance(u32(thing.rows[0].w * 8.0 + thing.rows[2].w * 64.0 + 65536.0));
  let around = wide * mix(0.22, 0.6, chance(own + 1u));
  let speed = mix(8.0, 11.0, chance(own + 2u)) / around * select(-1.0, 1.0, flock > 0.5);
  let a = chance(own + 3u) * 6.283 + time * speed + 0.5 * sin(time * 0.31 + chance(own + 4u) * 6.283);
  let far = around * (1.0 + 0.3 * sin(time * 0.23 + chance(own + 5u) * 6.283));
  let up = wide * 0.12 * (chance(own + 6u) * 2.0 - 1.0 + 0.6 * sin(time * 0.41 + chance(own + 7u) * 6.283));
  let drift = wide * 0.2 * vec2f(sin(time * 0.067 + flock * 9.0), sin(time * 0.049 + flock * 17.0));
  return vec3f(cos(a) * far + drift.x, up, sin(a) * far + drift.y);
}

// Where a point of the model of a bird is around the middle of its flock.
fn flight(thing: Thing, p: vec3f, time: f32) -> vec3f {
  let own = thing.own * 16u;
  // It beats its wings for a while and then glides. The hand follows the arm.
  let beat = mix(0.12, 1.0, smoothstep(-0.45, 0.1, sin(time * 0.7 + chance(own + 8u) * 6.283)));
  let phase = (time * mix(3.1, 3.9, chance(own + 9u)) + chance(own + 10u)) * 6.283;
  let arm = max(abs(p.x) - 0.03, 0.0);
  let hand = max(abs(p.x) - 0.2, 0.0);
  let lift = 0.14 + beat * 0.62 * sin(phase);
  let more = beat * 0.75 * sin(phase - 1.1) - 0.1;
  let near = arm - hand;
  var q = p;
  if (arm > 0.0) {
    q.x = sign(p.x) * (0.03 + near * cos(lift) + hand * cos(lift + more));
    q.y += near * sin(lift) + hand * sin(lift + more);
  }
  q.y -= beat * 0.02 * sin(phase);
  let here = bird_at(thing, time);
  let front = normalize(bird_at(thing, time + 0.08) - here);
  let later = normalize(bird_at(thing, time + 0.4) - bird_at(thing, time + 0.32));
  let level = normalize(vec3f(-front.z, 0.0, front.x));
  // It leans into its turn, as far as the turn is tight.
  let up = normalize(cross(level, front) + level * clamp(dot(later - front, level) * 3.0, -0.9, 0.9));
  let right = normalize(cross(front, up));
  return here + (right * q.x + cross(right, front) * q.y - front * q.z) * size_of(thing);
}

// How far the wind moves a point of a plant: the whole plant leans, and its leaves shake. For a bird, how far it is from its place.
fn sway(thing: Thing, shape: Shape, p: vec3f, place: vec3f, time: f32) -> vec3f {
  if (is_bird(thing)) { return vec3f(thing.rows[0].w, thing.rows[1].w, thing.rows[2].w) + flight(thing, p, time) - place; }
  if (thing.bend <= 0.0) { return vec3f(0.0); }
  let root = vec2f(thing.rows[0].w, thing.rows[2].w);
  let along = frame.wind.xy;
  let phase = time * 0.9 - dot(root, along) * 0.11 + chance(thing.own) * 2.0;
  let gust = 0.55 + 0.45 * sin(phase * 0.37 + dot(root, vec2f(0.031, 0.043)));
  let up = clamp(p.y / max(shape.height, 0.01), 0.0, 1.2);
  let lean = (sin(phase) * 0.45 + sin(phase * 2.3 + 1.3) * 0.2 + 0.35) * gust * up * up * shape.height * size_of(thing) * 0.05;
  let out = length(p.xz) / max(shape.ball.w, 0.01);
  let shake = sin(time * 5.1 + dot(place, vec3f(3.1, 2.7, 3.7))) * out * gust * min(shape.height * size_of(thing), 3.0) * 0.012;
  let strength = frame.wind.z * thing.bend;
  return vec3f(along.x * lean, shake * 0.7, along.y * lean) * strength + vec3f(-along.y, 0.0, along.x) * shake * strength;
}

// The farthest that `sway` moves a point of a thing.
fn sway_most(thing: Thing, shape: Shape) -> f32 {
  if (is_bird(thing)) { return -100.0 - thing.bend + size_of(thing); }
  let tall = shape.height * size_of(thing);
  let along = length(frame.wind.xy);
  return frame.wind.z * max(thing.bend, 0.0) * (tall * along * 0.072 + min(tall, 3.0) * max(along, 1.0) * 0.03);
}

// --- The land ---

// Where a place is on the pictures of the land, from 0 to 1. Behind its edge the land goes on as in a mirror.
fn land_uv(p: vec2f) -> vec2f {
  let at = (p - frame.land.xy) / frame.land.z;
  return 1.0 - abs(1.0 - (at - 2.0 * floor(at * 0.5)));
}

// The height that the scene has for a place.
fn own_land_at(p: vec2f) -> f32 {
  let at = land_uv(p) * (frame.land.w - 1.0);
  let i = min(vec2i(floor(at)), vec2i(i32(frame.land.w) - 2));
  let f = at - vec2f(i);
  let a = mix(textureLoad(land_height, i, 0).x, textureLoad(land_height, i + vec2i(1, 0), 0).x, f.x);
  let b = mix(textureLoad(land_height, i + vec2i(0, 1), 0).x, textureLoad(land_height, i + vec2i(1, 1), 0).x, f.x);
  return mix(a, b, f.y);
}

// How much of the land at a place is that of the scene, from 0 to 1.
fn own_land(p: vec2f) -> f32 {
  if (!AROUND) { return 1.0; }
  let half = frame.land.z * 0.5;
  let from = abs(p - frame.land.xy - half);
  return smoothstep(0.0, frame.world.z, half - max(from.x, from.y));
}

// The land around it is in levels, squares around the camera of LEVEL_SIDE cells. The cells of the first have a metre, and
// those of each next one are twice as large. A level stays where it is while the camera moves: a cell is always at the same
// place of its picture, and world.wgsl makes only those that come into the square.
const LEVEL_SIDE = 1024;
const LEVELS = 7;

// The level for a place, and how much of the next one there is, so that no edge shows.
struct Level {
  i: i32,
  cell: f32,
  next: f32,
}

fn level_at(p: vec2f) -> Level {
  let from = abs(p - frame.eye.xz);
  let far = max(from.x, from.y);
  let i = clamp(i32(ceil(log2(max(far / 440.0, 1.0)))), 0, LEVELS - 1);
  let cell = f32(1u << u32(i));
  return Level(i, cell, select(smoothstep(330.0, 430.0, far / cell), 0.0, i == LEVELS - 1));
}

// Behind the last level the land goes on as it is at its edge.
fn in_levels(p: vec2f) -> vec2f {
  let most = 440.0 * f32(1 << (LEVELS - 1));
  return clamp(p, frame.eye.xz - most, frame.eye.xz + most);
}

fn height_in(p: vec2f, i: i32) -> f32 {
  let at = p / f32(1u << u32(i));
  let c = vec2i(floor(at));
  let f = at - floor(at);
  let most = vec2i(LEVEL_SIDE - 1);
  let a = mix(textureLoad(level_heights, c & most, i, 0).x, textureLoad(level_heights, (c + vec2i(1, 0)) & most, i, 0).x, f.x);
  let b = mix(textureLoad(level_heights, (c + vec2i(0, 1)) & most, i, 0).x, textureLoad(level_heights, (c + vec2i(1, 1)) & most, i, 0).x, f.x);
  return mix(a, b, f.y);
}

fn around_at(place: vec2f) -> f32 {
  let p = in_levels(place);
  let level = level_at(p);
  let high = height_in(p, level.i);
  return select(high, mix(high, height_in(p, min(level.i + 1, LEVELS - 1)), level.next), level.next > 0.0);
}

fn land_at(p: vec2f) -> f32 {
  let own = own_land(p);
  if (own >= 1.0) { return own_land_at(p); }
  if (own <= 0.0) { return around_at(p); }
  return mix(around_at(p), own_land_at(p), own);
}

fn land_normal(p: vec2f, least: f32) -> vec3f {
  let wide = select(max(least, level_at(p).cell), least, own_land(p) > 0.0);
  let x = land_at(p + vec2f(wide, 0.0)) - land_at(p - vec2f(wide, 0.0));
  let z = land_at(p + vec2f(0.0, wide)) - land_at(p - vec2f(0.0, wide));
  return normalize(vec3f(-x, 2.0 * wide, -z));
}

// --- Screen and world ---

fn world_at(uv: vec2f, depth: f32) -> vec3f {
  let p = frame.back * vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
  return p.xyz / p.w;
}

fn luminance(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
