// The shadow maps of the sun.

fn cascade_of(place: vec3f) -> i32 {
  for (var i = 0; i < 4; i++) {
    let p = frame.shade[i] * vec4f(place, 1.0);
    if (max(abs(p.x), abs(p.y)) < 0.97 && p.z > 0.0 && p.z < 1.0) { return i; }
  }
  return 4;
}

// One look, for the fog.
fn shade_once(maps: texture_depth_2d_array, compare: sampler_comparison, place: vec3f) -> f32 {
  let i = cascade_of(place);
  if (i > 3) { return 1.0; }
  let p = frame.shade[i] * vec4f(place, 1.0);
  return textureSampleCompareLevel(maps, compare, vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5), i, p.z - 0.0004);
}

// How much of the sun a point sees. The edge of a shadow is as wide as what throws it is far away.
fn shade_soft(maps: texture_depth_2d_array, compare: sampler_comparison, at: vec3f, n: vec3f, noise: f32) -> f32 {
  let i = cascade_of(at);
  if (i > 3) { return 1.0; }
  let pixel = frame.shade_pixel[i];
  let side = 1.0 - max(dot(n, frame.sun.xyz), 0.0);
  let place = at + n * pixel * (0.8 + 1.8 * side) + frame.sun.xyz * pixel * 0.5;
  let p = frame.shade[i] * vec4f(place, 1.0);
  let uv = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
  let size = f32(textureDimensions(maps).x);
  let deep = frame.shade_far[i];
  // The sun is half a degree wide, and a little more here.
  let wide = 0.012;
  let search = clamp(wide * 12.0 / pixel, 2.0, 24.0);
  var sum = 0.0;
  var found = 0.0;
  for (var k = 0; k < 8; k++) {
    let a = (f32(k) + noise) * 2.39996323 + noise * 6.283;
    let r = sqrt((f32(k) + 0.5) / 8.0) * search / size;
    let z = textureLoad(maps, vec2i((uv + vec2f(cos(a), sin(a)) * r) * size), i, 0);
    if (z < p.z) {
      sum += z;
      found += 1.0;
    }
  }
  if (found == 0.0) { return 1.0; }
  let gap = (p.z - sum / found) * deep;
  let blur = clamp(gap * wide / pixel, 0.9, 24.0);
  var lit = 0.0;
  for (var k = 0; k < 12; k++) {
    let a = (f32(k) + noise) * 2.39996323 + noise * 6.283;
    let r = sqrt((f32(k) + 0.5) / 12.0) * blur / size;
    lit += textureSampleCompareLevel(maps, compare, uv + vec2f(cos(a), sin(a)) * r, i, p.z);
  }
  return lit / 12.0;
}
