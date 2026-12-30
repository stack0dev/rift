// Clouds as a room of small drops (Schneider, "The Real-Time Volumetric Cloudscapes of Horizon Zero Dawn"). A frame works
// out one of 64 parts of the picture of the sky with the clouds as they were at the start of the 64 frames, and the
// frames in between move the last whole picture with the wind.

@group(1) @binding(0) var out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(1) var shades_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(2) var noise_out: texture_storage_3d<rgba16float, write>;
@group(1) @binding(3) var noises: texture_3d<f32>;
@group(1) @binding(4) var through: texture_2d<f32>;
@group(1) @binding(5) var sky: texture_2d<f32>;
@group(1) @binding(6) var clouds: texture_2d<f32>;
@group(1) @binding(7) var<storage, read> light: array<vec4f, 16>;

// The metres that the picture of the shades has: see cover.wgsl.
const SHADES = 12288.0;

// --- The noise ---

const NOISE = 128;

fn hash_in(c: vec3i, cells: i32, own: u32) -> u32 {
  let q = ((c % cells) + cells) % cells;
  return hash1(u32(q.x + q.y * 157 + q.z * 24593) + own * 977u);
}

// One less the distance to the nearest of the points that lie in cells. It repeats after `cells`.
fn balls(p: vec3f, cells: i32) -> f32 {
  let q = p * f32(cells);
  let i = vec3i(floor(q));
  var near = 1.0;
  for (var k = 0; k < 27; k++) {
    let c = i + vec3i(k % 3, (k / 3) % 3, k / 9) - 1;
    let h = hash_in(c, cells, 1u);
    let to = vec3f(c) + vec3f(chance(h), chance(h + 1u), chance(h + 2u)) - q;
    near = min(near, dot(to, to));
  }
  return 1.0 - sqrt(near);
}

fn balls_in(p: vec3f, cells: i32) -> f32 { return balls(p, cells) * 0.625 + balls(p, cells * 2) * 0.25 + balls(p, cells * 4) * 0.125; }

fn smooth_in(p: vec3f, cells: i32) -> f32 {
  let q = p * f32(cells);
  let i = vec3i(floor(q));
  let f = fract(q);
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  var sum = 0.0;
  for (var k = 0; k < 8; k++) {
    let c = vec3i(k & 1, (k >> 1u) & 1, k >> 2u);
    let w = select(1.0 - u, u, c == vec3i(1));
    sum += chance(hash_in(i + c, cells, 2u)) * w.x * w.y * w.z;
  }
  return sum;
}

@compute @workgroup_size(4, 4, 4)
fn make_noise(@builtin(global_invocation_id) id: vec3u) {
  let p = (vec3f(id) + 0.5) / f32(NOISE);
  var soft = 0.0;
  var much = 0.5;
  for (var i = 0; i < 5; i++) {
    soft += smooth_in(p, 4 << u32(i)) * much;
    much *= 0.5;
  }
  let round = balls_in(p, 4);
  textureStore(noise_out, id, vec4f(mix(soft * 1.03, round, 0.45), round, balls_in(p, 8), balls_in(p, 14)));
}

// --- A cloud ---

fn part_of(v: f32, low: f32, high: f32) -> f32 { return clamp((v - low) / (high - low), 0.0, 1.0); }

// How far the wind took the clouds in a time.
fn blown(time: f32) -> vec3f { return vec3f(frame.wind.x, 0.0, frame.wind.y) * 12.0 * time; }

// How thick the clouds are at a place in metres, whose height goes from 0 to 1 between their lowest and their highest.
fn drops(p: vec3f, h: f32, fine: bool) -> f32 {
  if (h <= 0.0 || h >= 1.0) { return 0.0; }
  let q = p - blown(frame.clouds_at.w);
  // Where there are clouds, and how high they reach there.
  let weather = textureSampleLevel(noises, repeated, vec3f(q.x / 21000.0, 0.37, q.z / 21000.0), 0.0).x;
  let cover = clamp((weather - 0.5) * 2.6 + frame.clouds.x, 0.0, 1.0);
  if (cover <= 0.02) { return 0.0; }
  let top = 0.35 + 0.65 * cover;
  let shape = smoothstep(0.0, 0.09, h) * (1.0 - smoothstep(top * 0.35, top, h));
  let n = textureSampleLevel(noises, repeated, q / 5200.0, 0.0);
  // A cover above 1 closes the gaps that are left.
  let whole = part_of(n.x, 0.28 - max(frame.clouds.x - 1.0, 0.0), 0.78);
  var d = part_of(whole * shape, 1.0 - cover, 1.0) * cover;
  if (d <= 0.0) { return 0.0; }
  if (fine) {
    let m = textureSampleLevel(noises, repeated, q / 1150.0, 0.0);
    let small = mix(1.0 - m.z, m.w, clamp(h * 4.0, 0.0, 1.0));
    d = part_of(d, (1.0 - small) * 0.42, 1.0);
  }
  return d * mix(0.5, 1.3, h) * frame.clouds.w;
}

fn high_of(p: vec3f) -> f32 { return (length(vec3f(p.x, p.y + EARTH * 1000.0, p.z)) - EARTH * 1000.0 - frame.clouds.y) / (frame.clouds.z - frame.clouds.y); }

// How many times a ray to the sun gets thinned by a factor of e.
fn to_sun(p: vec3f, first: f32) -> f32 {
  var sum = 0.0;
  var step = first;
  var at = 0.0;
  for (var i = 0; i < 6; i++) {
    let q = p + frame.sun.xyz * (at + step * 0.5);
    sum += drops(q, high_of(q), i < 3) * step;
    at += step;
    step *= 1.75;
  }
  return sum;
}

fn forward(c: f32, g: f32) -> f32 { return (1.0 - g * g) / (4.0 * PI * pow(1.0 + g * g - 2.0 * g * c, 1.5)); }

fn clouds_along(way: vec3f, noise: f32) -> vec4f {
  let from = vec3f(0.0, EARTH + frame.clouds_at.y * 0.001, 0.0);
  // A camera between the clouds starts at once, and one above them has none in the directions of the picture, which go up.
  let inside = frame.clouds_at.y >= frame.clouds.y && frame.clouds_at.y < frame.clouds.z;
  let start = select(until(from, way, EARTH + frame.clouds.y * 0.001) * 1000.0, 0.0, inside);
  let end = min(until(from, way, EARTH + frame.clouds.z * 0.001) * 1000.0, start + 24000.0);
  if (start < 0.0 || start > 70000.0) { return vec4f(0.0, 0.0, 0.0, 1.0); }
  let c = dot(way, frame.sun.xyz);
  let sun = textureSampleLevel(through, smooth_edge, through_uv(EARTH + 2.0, frame.sun.y), 0.0).rgb * frame.sun_light.rgb;
  let above = (light[0].rgb * 0.282095 + light[1].rgb * 0.488603) * frame.sky.x / PI;
  let below = (light[0].rgb * 0.282095 - light[1].rgb * 0.3) * frame.sky.x / PI;
  let steps = 192;
  let dt = clamp((end - start) / f32(steps), 18.0, 80.0);
  var passed = 1.0;
  var color = vec3f(0.0);
  var far = 0.0;
  var t = start + noise * dt;
  // Large steps go through clear air. At a cloud the ray goes back one of them and takes small ones.
  var left = 0;
  for (var i = 0; i < steps; i++) {
    if (t >= end) { break; }
    let p = frame.clouds_at.xyz + way * t;
    let h = high_of(p);
    let d = drops(p, h, left > 0);
    if (left == 0) {
      if (d <= 0.0) { t += dt * 5.0; } else { t = max(t - dt * 4.0, start); left = 12; }
      continue;
    }
    t += dt;
    if (d <= 0.0) { left -= 1; continue; }
    left = 12;
    let deep = to_sun(p, 45.0);
    // Light that is scattered many times goes deeper and in all directions (Wrenninge and others).
    var lit = 0.0;
    var a = 1.0;
    for (var k = 0; k < 4; k++) {
      lit += a * exp(-deep * a) * mix(forward(c, 0.78 * a), forward(c, -0.25 * a), 0.35);
      a *= 0.42;
    }
    let s = sun * lit * 1.35 + mix(max(below, above * 0.35), above, smoothstep(0.0, 0.8, h));
    let part = exp(-d * dt);
    color += passed * (1.0 - part) * s;
    far += passed * (1.0 - part) * t;
    passed *= part;
    if (passed < 0.01) { passed = 0.0; break; }
  }
  // Far clouds get the colour of the air before them.
  let much = 1.0 - passed;
  if (much <= 0.0) { return vec4f(0.0, 0.0, 0.0, 1.0); }
  let clear = exp(-far / much / 26000.0);
  let air = clear_sky(sky, way, normalize(frame.sun.xz + vec2f(1.0e-6, 0.0)));
  return vec4f(color * clear + air * much * (1.0 - clear), passed);
}

// The pixel that a frame works out in each square of 8 by 8.
fn pixel_of(id: vec2u) -> vec2u {
  if (frame.clouds_move.w < 0.0) { return id; }
  let k = (u32(frame.clouds_move.w) * 37u) & 63u;
  return id * 8u + vec2u(k & 7u, k >> 3u);
}

@compute @workgroup_size(8, 8)
fn see_clouds(@builtin(global_invocation_id) id: vec3u) {
  let at = pixel_of(id.xy);
  let uv = (vec2f(at) + 0.5) / vec2f(textureDimensions(out));
  let high = uv.y * uv.y * PI * 0.5;
  let a = (uv.x - 0.5) * 2.0 * PI;
  textureStore(out, at, clouds_along(vec3f(cos(high) * cos(a), sin(high), cos(high) * sin(a)), dither(vec2f(at), 0.0)));
}

@compute @workgroup_size(8, 8)
fn see_shades(@builtin(global_invocation_id) id: vec3u) {
  let at = pixel_of(id.xy);
  let q = ((vec2f(at) + 0.5) / vec2f(textureDimensions(shades_out)) - 0.5) * SHADES;
  let sun = vec3f(frame.sun.x, max(frame.sun.y, 0.1), frame.sun.z);
  var sum = 0.0;
  let step = (frame.clouds.z - frame.clouds.y) / 16.0;
  for (var i = 0; i < 16; i++) {
    let high = frame.clouds.y + (f32(i) + 0.5) * step;
    let p = vec3f(frame.clouds_at.x + q.x, 0.0, frame.clouds_at.z + q.y) + sun / sun.y * high;
    sum += drops(p, (f32(i) + 0.5) / 16.0, false) * step / sun.y;
  }
  textureStore(shades_out, at, vec4f(0.06 + 0.94 * exp(-sum * 0.8), 0.0, 0.0, 1.0));
}

// The small picture of the sky with its clouds, for the light that comes from all sides. It is laid out as that of sky.wgsl.
@compute @workgroup_size(8, 8)
fn join(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2f(textureDimensions(out));
  let uv = (vec2f(id.xy) + 0.5) / size;
  let v = uv.y * 2.0 - 1.0;
  let high = -sign(v) * v * v * PI * 0.5;
  let clear = textureSampleLevel(sky, smooth_edge, uv, 0.0).rgb;
  let sun = normalize(frame.sun.xz + vec2f(1.0e-6, 0.0));
  // This reads the picture that was just made, which `frame.clouds_move` is not about yet.
  let gone = frame.eye.xyz - frame.clouds_at.xyz - blown(frame.eye.w - frame.clouds_at.w);
  var sum = vec4f(0.0);
  for (var i = 0; i < 16; i++) {
    let a = uv.x * 2.0 * PI + ((f32(i & 3) + 0.5) / 4.0 - 0.5) / size.x * 2.0 * PI;
    let up = max(high, 0.0) + ((f32(i >> 2u) + 0.5) / 4.0 - 0.5) * 0.03;
    let flat = sun * cos(a) + vec2f(-sun.y, sun.x) * sin(a);
    sum += clouds_in(vec3f(cos(up) * flat.x, max(sin(up), 0.0), cos(up) * flat.y), gone) / 16.0;
  }
  textureStore(out, id.xy, vec4f(select(clear, clear * sum.a + sum.rgb, high > 0.0), 1.0));
}
