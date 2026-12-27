// What all shaders share: the values of a frame, the land, noise, the sky, shadows, and light. `web/host.mjs` puts this
// file and `light.wgsl` of the world before each of the others. Colours are linear, and lengths are metres.

struct Frame {
  view: mat4x4f,
  shade: array<mat4x4f, 3>,
  // The camera, and the time in seconds.
  eye: vec4f,
  // Right and up reach from the middle of the picture to its sides, one metre ahead. Their last numbers and that of `ahead`
  // are the place of the chimney.
  right: vec4f,
  up: vec4f,
  ahead: vec4f,
  // The way to the sun.
  sun: vec4f,
  // How many metres a texel of each shadow map covers, and how many texels a map has on a side.
  texel: vec4f,
  // The traveller, and how they are turned.
  body: vec4f,
  // The fire and a second lamp, with how strong their light is.
  fire: vec4f,
  window: vec4f,
  // The size of the picture in pixels, the number of layers of the fur, and how many prints there are.
  screen: vec4f,
  // How far the grass and the loose things go, how fast the traveller goes, how tall they are next to a grown person, and
  // how many places of a shadow map a pixel reads.
  more: vec4f,
  // The prints of the boots: x, z, the turn, and 1 for a right boot or -1 for a left one.
  prints: array<vec4f, 40>,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var near_map: texture_2d<f32>;
@group(0) @binding(2) var far_map: texture_2d<f32>;
@group(0) @binding(3) var near_facts: texture_2d<f32>;
@group(0) @binding(4) var far_facts: texture_2d<f32>;
@group(0) @binding(5) var sky_map: texture_2d<f32>;
@group(0) @binding(6) var skins: texture_2d_array<f32>;
@group(0) @binding(7) var leaf: texture_2d<f32>;
@group(0) @binding(8) var shades: texture_depth_2d_array;
@group(0) @binding(9) var shade_sampler: sampler_comparison;
@group(0) @binding(10) var tiled: sampler;
@group(0) @binding(11) var clamped: sampler;
@group(0) @binding(12) var marks: texture_2d<f32>;

const PI = 3.14159265;

// --- Numbers by chance ---

fn stirred(v: vec3u) -> vec3u {
  var h = v * 1664525u + 1013904223u;
  h.x += h.y * h.z; h.y += h.z * h.x; h.z += h.x * h.y;
  h ^= h >> vec3u(16u);
  h.x += h.y * h.z; h.y += h.z * h.x; h.z += h.x * h.y;
  return h;
}

fn chance3(p: vec3i) -> vec3f { return vec3f(stirred(bitcast<vec3u>(p)) >> vec3u(8u)) / 16777216.0; }

fn chance2(p: vec2i, seed: i32) -> vec3f { return chance3(vec3i(p, seed)); }

/// Noise between about -1 and 1.
fn noise3(p: vec3f) -> f32 {
  let i = vec3i(floor(p));
  let f = fract(p);
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  var sum = 0.0;
  for (var k = 0; k < 8; k++) {
    let c = vec3i(k & 1, (k >> 1) & 1, k >> 2);
    let w = mix(1.0 - u, u, vec3f(c));
    sum += w.x * w.y * w.z * dot(chance3(i + c) * 2.0 - 1.0, f - vec3f(c));
  }
  return sum * 1.3;
}

/// A number for each pixel, whose neighbours are all different.
fn dither(pixel: vec2f) -> f32 { return fract(52.9829189 * fract(dot(pixel, vec2f(0.06711056, 0.00583715)))); }

fn around(p: vec3f, turn: f32) -> vec3f {
  let c = cos(turn);
  let s = sin(turn);
  return vec3f(p.x * c + p.z * s, p.y, p.z * c - p.x * s);
}

// --- The land ---

fn height_in(map: texture_2d<f32>, step: f32, p: vec2f) -> f32 {
  let size = vec2f(textureDimensions(map));
  let at = clamp(p / step + (size - 1.0) * 0.5, vec2f(0.0), size - 1.001);
  let i = vec2i(at);
  let f = fract(at);
  let a = textureLoad(map, i, 0).r;
  let b = textureLoad(map, i + vec2i(1, 0), 0).r;
  let c = textureLoad(map, i + vec2i(0, 1), 0).r;
  let d = textureLoad(map, i + vec2i(1, 1), 0).r;
  return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

/// How much of a point the coarse map of the mountains has: none where the traveller and the camera can be, because
/// `walk.rift` reads only the fine map.
fn farness(p: vec2f) -> f32 { return smoothstep(241.0, 254.0, max(abs(p.x), abs(p.y))); }

fn land_height(p: vec2f) -> f32 {
  let far = farness(p);
  if (far >= 1.0) { return height_in(far_map, 12.0, p); }
  let h = height_in(near_map, 0.5, p);
  if (far <= 0.0) { return h; }
  return mix(h, height_in(far_map, 12.0, p), far);
}

/// The slopes along x and z, how high above the land the shadow of the hills ends, and how much sky the land sees.
fn land_facts(p: vec2f) -> vec4f {
  let far = farness(p);
  let near_size = vec2f(textureDimensions(near_facts));
  let far_size = vec2f(textureDimensions(far_facts));
  let a = textureSampleLevel(near_facts, clamped, (p / 0.5 + near_size * 0.5) / near_size, 0.0);
  let b = textureSampleLevel(far_facts, clamped, (p / 12.0 + far_size * 0.5) / far_size, 0.0);
  return mix(a, b, far);
}

// --- The sky ---

fn sky_place(dir: vec3f) -> vec2f {
  return vec2f(atan2(dir.z, dir.x) / (2.0 * PI) + 0.5, pow(max(dir.y, 0.0), 0.6667));
}

/// The sky with its clouds. `soft` picks a smaller size of the picture.
fn sky(dir: vec3f, soft: f32) -> vec3f {
  let size = vec2f(textureDimensions(sky_map)) ;
  let at = sky_place(dir);
  return textureSampleLevel(sky_map, tiled, vec2f(at.x, clamp(at.y, 1.0 / size.y, 1.0 - 1.0 / size.y)), soft).rgb;
}

/// What a point looks like through the air between it and the camera.
fn through_air(color: vec3f, place: vec3f) -> vec3f {
  let way = place - frame.eye.xyz;
  let far = length(way);
  let dir = way / far;
  // The air is thicker near the water.
  let rise = way.y / AIR_HIGH;
  let low = exp(-max(frame.eye.y, 0.0) / AIR_HIGH);
  let path = far * low * select((1.0 - exp(-rise)) / rise, 1.0, abs(rise) < 1e-3);
  let much = 1.0 - exp(-path * AIR);
  let haze = glow(normalize(vec3f(dir.x, max(dir.y, 0.0) * 0.5 + 0.015, dir.z)), frame.sun.xyz);
  return mix(color, min(haze, vec3f(2.6)), much);
}

// --- Shadows ---

const TAPS = array<vec2f, 9>(
  vec2f(0.0, 0.0), vec2f(0.53, 0.18), vec2f(-0.31, 0.49), vec2f(-0.47, -0.36), vec2f(0.24, -0.58),
  vec2f(0.86, -0.46), vec2f(0.42, 0.88), vec2f(-0.92, 0.27), vec2f(-0.35, -0.93));

/// How much of the sun a point gets that the hills, the trees, and the traveller do not hide.
fn sunlit(place: vec3f, normal: vec3f, pixel: vec2f) -> f32 {
  let facts = land_facts(place.xz);
  let ground = land_height(place.xz);
  let hills = smoothstep(-0.35, 0.9, place.y - ground - facts.z);
  if (hills <= 0.0) { return 0.0; }
  let turn = dither(pixel) * 6.2832;
  let spin = mat2x2f(cos(turn), sin(turn), -sin(turn), cos(turn));
  for (var i = 0; i < 3; i++) {
    let texel = frame.texel[i];
    let p = place + normal * texel * 1.6;
    let at = (frame.shade[i] * vec4f(p, 1.0)).xyz;
    let edge = max(abs(at.x), abs(at.y));
    if (edge > 0.97 || at.z < 0.0 || at.z > 1.0) { continue; }
    let uv = at.xy * vec2f(0.5, -0.5) + 0.5;
    // A shadow is soft over some centimetres.
    let taps = i32(frame.more.w);
    let wide = max(1.4, 0.035 / texel) / frame.texel.w * select(1.0, 1.35, taps < 9);
    var sum = 0.0;
    for (var k = 0; k < taps; k++) {
      sum += textureSampleCompareLevel(shades, shade_sampler, uv + spin * TAPS[k] * wide, i, at.z);
    }
    let lit = sum / frame.more.w;
    if (i == 2) { return hills * mix(lit, 1.0, smoothstep(0.8, 0.97, edge)); }
    return hills * lit;
  }
  return hills;
}

// --- Materials ---

struct Skin {
  color: vec3f,
  height: f32,
  slope: vec2f,
  rough: f32,
  shade: f32,
}

fn skin_of(color: vec4f, detail: vec4f) -> Skin {
  return Skin(color.rgb * color.rgb, color.a, detail.xy * 2.0 - 1.0, detail.z, detail.w);
}

fn skin(material: i32, uv: vec2f, dx: vec2f, dy: vec2f) -> Skin {
  return skin_of(textureSampleGrad(skins, tiled, uv, material * 2, dx, dy), textureSampleGrad(skins, tiled, uv, material * 2 + 1, dx, dy));
}

fn both(a: Skin, b: Skin, t: f32) -> Skin {
  return Skin(mix(a.color, b.color, t), mix(a.height, b.height, t), mix(a.slope, b.slope, t), mix(a.rough, b.rough, t), mix(a.shade, b.shade, t));
}

/// How much the second of two materials covers the first. The high parts of each stay longest.
fn over(a: f32, b: f32, t: f32, soft: f32) -> f32 {
  return smoothstep(-soft, soft, (b - a) * 0.5 + (t * 2.0 - 1.0) * (0.5 + soft));
}

/// A material that lies on a solid from three sides. `place` and `normal` are those of the solid itself, and the new
/// normal comes back in `slope` and `height` together.
struct Wrapped {
  skin: Skin,
  normal: vec3f,
}

///
/// `step_x` and `step_y` are how `place` changes from pixel to pixel.
fn wrapped(material: i32, place: vec3f, step_x: vec3f, step_y: vec3f, normal: vec3f, size: f32, strong: f32) -> Wrapped {
  var w = pow(abs(normal), vec3f(5.0));
  w /= w.x + w.y + w.z;
  let p = place / size;
  let dx = step_x / size;
  let dy = step_y / size;
  let a = skin(material, p.zy, dx.zy, dy.zy);
  let b = skin(material, p.xz, dx.xz, dy.xz);
  let c = skin(material, p.xy, dx.xy, dy.xy);
  var s: Skin;
  s.color = a.color * w.x + b.color * w.y + c.color * w.z;
  s.height = a.height * w.x + b.height * w.y + c.height * w.z;
  s.rough = a.rough * w.x + b.rough * w.y + c.rough * w.z;
  s.shade = a.shade * w.x + b.shade * w.y + c.shade * w.z;
  let bend = vec3f(0.0, a.slope.y, a.slope.x) * w.x + vec3f(b.slope.x, 0.0, b.slope.y) * w.y + vec3f(c.slope.x, c.slope.y, 0.0) * w.z;
  return Wrapped(s, normalize(normal - bend * strong));
}

// --- Light ---

struct Look {
  color: vec3f,
  normal: vec3f,
  rough: f32,
  // How much light a surface sends back when it is seen from the front.
  shine: f32,
  // How much of the sky the surface sees.
  sky: f32,
  // How much light goes around the surface, as in snow and in needles.
  soft: f32,
  // The colour of the light that comes through from behind.
  through: vec3f,
}

fn looks(color: vec3f, normal: vec3f, rough: f32, sky: f32) -> Look {
  return Look(color, normal, rough, 0.04, sky, 0.0, vec3f(0.0));
}

fn glint(n: vec3f, v: vec3f, l: vec3f, rough: f32, shine: f32) -> f32 {
  let h = normalize(v + l);
  let nl = max(dot(n, l), 0.0);
  let nv = max(dot(n, v), 1e-3);
  let nh = max(dot(n, h), 0.0);
  let a = rough * rough;
  let d = nh * nh * (a * a - 1.0) + 1.0;
  let f = shine + (1.0 - shine) * pow(1.0 - max(dot(v, h), 0.0), 5.0);
  let k = a * 0.5;
  return min(a * a / (PI * d * d) * f * nl / (4.0 * mix(nl, 1.0, k) * mix(nv, 1.0, k) + 1e-4) , 40.0);
}

/// The light of a lamp: its way and how strong it is there.
fn lamp(at: vec4f, place: vec3f, reach: f32) -> vec4f {
  let way = at.xyz - place;
  let far = max(length(way), 0.05);
  let end = saturate(1.0 - pow(far / reach, 4.0));
  return vec4f(way / far, at.w * 5.0 * end * end / (far * far + 0.35));
}

fn lit(look: Look, place: vec3f, sun: f32) -> vec3f {
  let v = normalize(frame.eye.xyz - place);
  let l = frame.sun.xyz;
  let n = look.normal;
  let nl = saturate((dot(n, l) + look.soft) / (1.0 + look.soft) / (1.0 + look.soft));
  var c = look.color * SUNLIGHT * nl * sun / PI;
  c += look.through * SUNLIGHT * sun * pow(saturate(dot(-v, l)), 3.0) * 0.35;
  c += SUNLIGHT * sun * glint(n, v, l, look.rough, look.shine);
  c += look.color * sky_light(n, 1.0) * look.sky;
  // The sky in smooth surfaces.
  let r = reflect(-v, n);
  let f = look.shine + (max(1.0 - look.rough, look.shine) - look.shine) * pow(1.0 - saturate(dot(n, v)), 5.0);
  c += sky_light(r, 0.6) * f * look.sky * (1.0 - look.rough * 0.6);
  for (var i = 0; i < 2; i++) {
    let at = select(frame.window, frame.fire, i == 0);
    let color = select(LAMP, FIRE, i == 0);
    let p = lamp(at, place, select(9.0, 17.0, i == 0));
    if (p.w > 0.0) {
      c += look.color * color * p.w * saturate((dot(n, p.xyz) + look.soft * 0.5) / (1.0 + look.soft * 0.5));
      c += color * p.w * glint(n, v, p.xyz, max(look.rough, 0.3), look.shine);
    }
  }
  return c;
}

/// Small bright points of single crystals.
fn sparkle(place: vec3f, v: vec3f, far: f32) -> f32 {
  let size = max(0.012, far * 0.0022);
  let level = exp2(ceil(log2(size)));
  let cell = place / level;
  let k = chance3(vec3i(floor(cell)));
  let f = fract(cell) - 0.5;
  let spot = smoothstep(0.35, 0.0, length(f));
  let turn = fract(k.x + dot(v, vec3f(3.1, 5.7, 4.3)) * (1.0 + k.y));
  return spot * smoothstep(0.985, 1.0, turn) * smoothstep(38.0, 6.0, far);
}

/// The two triangles, or the one, that cover all of a picture.
fn whole(i: u32) -> vec2f { return vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0; }
// The light and the materials of the green hills: a sun in the morning, a blue sky, and mist in the distance.

const SUNLIGHT = vec3f(1.0, 0.87, 0.64) * 7.2;
const FIRE = vec3f(1.0, 0.42, 0.11);
const LAMP = vec3f(1.0, 0.5, 0.17);
// How much each metre of air hides, and how high the thick air goes.
const AIR = vec3f(0.00030, 0.00040, 0.00056);
const AIR_HIGH = 170.0;

// The materials of `skins`. Each has a layer of colour and height, and one of slopes, roughness, and shade.
const LAWN = 0;
const ROCK = 1;
const EARTH = 2;
const BARK = 3;
const PLANKS = 4;
const CLOTH = 5;
const RIPPLES = 6;
const CHANCE = 7;

/// The light of the sky without its clouds.
fn glow(dir: vec3f, sun: vec3f) -> vec3f {
  let up = max(dir.y, 0.0);
  let toward = dot(normalize(dir.xz + vec2f(1e-5)), normalize(sun.xz)) * 0.5 + 0.5;
  let low = mix(vec3f(0.50, 0.72, 0.95), vec3f(1.00, 0.95, 0.80), pow(toward, 3.0));
  let middle = mix(vec3f(0.19, 0.42, 0.90), vec3f(0.34, 0.56, 0.92), pow(toward, 3.0));
  let high = vec3f(0.065, 0.19, 0.56);
  var c = mix(low, middle, smoothstep(0.0, 0.24, up));
  c = mix(c, high, smoothstep(0.10, 0.85, up));
  let d = max(dot(dir, sun), 0.0);
  return c + vec3f(0.55, 0.42, 0.24) * pow(d, 18.0) + vec3f(3.6, 2.8, 1.7) * pow(d, 380.0);
}

/// The light from all of the sky and from the land on a surface that looks along `n`. `white` is how light the land is.
fn sky_light(n: vec3f, white: f32) -> vec3f {
  let toward = dot(n, normalize(vec3f(frame.sun.x, 0.12, frame.sun.z))) * 0.5 + 0.5;
  let side = mix(vec3f(0.34, 0.46, 0.60), vec3f(0.78, 0.74, 0.60), toward * toward);
  let above = vec3f(0.36, 0.55, 0.92);
  let below = mix(vec3f(0.06, 0.09, 0.05), vec3f(0.15, 0.20, 0.09), white);
  return mix(mix(side, above, smoothstep(0.0, 1.0, n.y)), below, smoothstep(0.0, -1.0, n.y)) * 1.35;
}

/// What `marks` says about a point of the ground: a path, a wood, the light of mushrooms, and earth without grass.
fn marks_at(p: vec2f) -> vec4f { return textureSampleLevel(marks, clamped, p / 512.0 + 0.5, 0.0); }

/// The light of the tall mushrooms on what is near them.
fn elf_light(place: vec3f, up: f32) -> vec3f {
  let high = max(place.y - land_height(place.xz), 0.0);
  return vec3f(0.10, 0.78, 0.66) * marks_at(place.xz).b * exp(-high * 1.1) * mix(0.55, 1.0, up) * 0.75;
}

/// How strong the wind is at a point, between about 0 and 1. Gusts go over the hills.
fn gust(p: vec2f) -> f32 {
  let t = frame.eye.w;
  return textureSampleLevel(skins, tiled, p / 62.0 - vec2f(0.052, 0.021) * t, CHANCE * 2, 0.0).a * 0.65 + textureSampleLevel(skins, tiled, p / 21.0 - vec2f(0.13, 0.045) * t, CHANCE * 2, 0.0).a * 0.35;
}
