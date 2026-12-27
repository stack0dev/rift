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
