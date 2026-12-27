// The light and the materials of the shore: a sun low over the sea, and a pink and blue sky.

const SUNLIGHT = vec3f(1.0, 0.53, 0.235) * 9.5;
const FIRE = vec3f(1.0, 0.42, 0.11);
const LAMP = vec3f(1.0, 0.5, 0.17);
// How much each metre of air hides, and how high the thick air goes.
const AIR = vec3f(0.00036, 0.00042, 0.00052);
const AIR_HIGH = 140.0;

// The materials of `skins`. Each has a layer of colour and height, and one of slopes, roughness, and shade.
const SNOW = 0;
const ROCK = 1;
const PEBBLES = 2;
const BARK = 3;
const PLANKS = 4;
const CLOTH = 5;
const RIPPLES = 6;
const CHANCE = 7;

/// The light of the sky without its clouds.
fn glow(dir: vec3f, sun: vec3f) -> vec3f {
  let up = max(dir.y, 0.0);
  let toward = dot(normalize(dir.xz + vec2f(1e-5)), normalize(sun.xz)) * 0.5 + 0.5;
  let low = mix(vec3f(0.40, 0.33, 0.47), vec3f(1.75, 0.72, 0.26), pow(toward, 3.5));
  let middle = mix(vec3f(0.27, 0.33, 0.56), vec3f(0.80, 0.52, 0.44), pow(toward, 4.0));
  let high = vec3f(0.075, 0.14, 0.34);
  var c = mix(low, middle, smoothstep(0.0, 0.21, up));
  c = mix(c, high, smoothstep(0.08, 0.75, up));
  let d = max(dot(dir, sun), 0.0);
  return c + vec3f(1.3, 0.52, 0.17) * pow(d, 24.0) + vec3f(4.5, 2.2, 0.85) * pow(d, 420.0);
}

/// The light from all of the sky and from the land on a surface that looks along `n`.
fn sky_light(n: vec3f, white: f32) -> vec3f {
  let toward = dot(n, normalize(vec3f(frame.sun.x, 0.12, frame.sun.z))) * 0.5 + 0.5;
  let side = mix(vec3f(0.30, 0.31, 0.50), vec3f(0.98, 0.56, 0.36), toward * toward);
  let above = vec3f(0.23, 0.33, 0.62);
  let below = mix(vec3f(0.10, 0.08, 0.08), vec3f(0.27, 0.26, 0.36), white);
  return mix(mix(side, above, smoothstep(0.0, 1.0, n.y)), below, smoothstep(0.0, -1.0, n.y)) * 0.95;
}
