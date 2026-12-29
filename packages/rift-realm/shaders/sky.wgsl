// Fills the pictures of the air, and sums the light of the sky for what stands in it.

@group(1) @binding(0) var through_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(1) var many_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(2) var sky_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(3) var through: texture_2d<f32>;
@group(1) @binding(4) var many: texture_2d<f32>;
@group(1) @binding(5) var sky: texture_2d<f32>;
// Nine numbers of each colour for the light from all sides (Ramamoorthi and Hanrahan), then the light of the sun here.
@group(1) @binding(6) var<storage, read_write> light: array<vec4f, 16>;

@compute @workgroup_size(8, 8)
fn see_through(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2f(textureDimensions(through_out));
  let uv = (vec2f(id.xy) + 0.5) / size;
  let h = sqrt(TOP * TOP - EARTH * EARTH);
  let rho = h * uv.y;
  let r = sqrt(rho * rho + EARTH * EARTH);
  let least = TOP - r;
  let d = least + uv.x * (rho + h - least);
  let up = select(clamp((h * h - rho * rho - d * d) / (2.0 * r * d), -1.0, 1.0), 1.0, d == 0.0);
  let way = vec3f(sqrt(1.0 - up * up), up, 0.0);
  var sum = vec3f(0.0);
  for (var i = 0; i < 40; i++) {
    let p = vec3f(0.0, r, 0.0) + way * d * (f32(i) + 0.5) / 40.0;
    sum += air_at(length(p) - EARTH).lost * d / 40.0;
  }
  textureStore(through_out, id.xy, vec4f(exp(-sum), 1.0));
}

fn sun_through(p: vec3f, sun: vec3f) -> vec3f {
  let r = length(p);
  let up = dot(p, sun) / r;
  if (until(p, sun, EARTH) > 0.0 && up < 0.0) { return vec3f(0.0); }
  return textureSampleLevel(through, smooth_edge, through_uv(r, up), 0.0).rgb;
}

struct Marched {
  light: vec3f,
  // The light that comes back for each light that is everywhere.
  again: vec3f,
}

fn march(from: vec3f, way: vec3f, sun: vec3f, steps: i32, first: bool) -> Marched {
  let ground = until(from, way, EARTH);
  let far = select(until(from, way, TOP), ground, ground > 0.0);
  let c = dot(way, sun);
  let rayleigh = 3.0 / (16.0 * PI) * (1.0 + c * c);
  let g = 0.8;
  let mie = 3.0 / (8.0 * PI) * (1.0 - g * g) * (1.0 + c * c) / ((2.0 + g * g) * pow(1.0 + g * g - 2.0 * g * c, 1.5));
  var passed = vec3f(1.0);
  var sum = vec3f(0.0);
  var again = vec3f(0.0);
  var t = 0.0;
  for (var i = 0; i < steps; i++) {
    let next = far * pow((f32(i) + 1.0) / f32(steps), 1.6);
    let dt = next - t;
    let p = from + way * (t + dt * 0.5);
    t = next;
    let air = air_at(max(length(p) - EARTH, 0.0));
    let part = exp(-air.lost * dt);
    let scattered = air.rayleigh + air.mie;
    let sunny = sun_through(p, sun);
    var s: vec3f;
    if (first) { s = scattered * sunny / (4.0 * PI); }
    else {
      let uv = vec2f(dot(normalize(p), sun) * 0.5 + 0.5, (length(p) - EARTH) / (TOP - EARTH));
      s = (air.rayleigh * rayleigh + air.mie * mie) * sunny + scattered * textureSampleLevel(many, smooth_edge, uv, 0.0).rgb;
    }
    let lost = max(air.lost, vec3f(1.0e-7));
    sum += passed * (s - s * part) / lost;
    again += passed * (scattered - scattered * part) / lost;
    passed *= part;
  }
  if (ground > 0.0) {
    let p = from + way * ground;
    sum += passed * sun_through(p * 1.0001, sun) * max(dot(normalize(p), sun), 0.0) * 0.15 / PI;
  }
  return Marched(sum, again);
}

@compute @workgroup_size(8, 8)
fn scatter_many(@builtin(global_invocation_id) id: vec3u) {
  let uv = (vec2f(id.xy) + 0.5) / vec2f(textureDimensions(many_out));
  let up = uv.x * 2.0 - 1.0;
  let sun = vec3f(sqrt(1.0 - up * up), up, 0.0);
  let from = vec3f(0.0, EARTH + 0.01 + uv.y * (TOP - EARTH - 0.02), 0.0);
  var sum = vec3f(0.0);
  var again = vec3f(0.0);
  for (var i = 0; i < 64; i++) {
    let z = 1.0 - (f32(i) + 0.5) / 32.0;
    let a = f32(i) * 2.39996323;
    let r = sqrt(1.0 - z * z);
    let m = march(from, vec3f(r * cos(a), z, r * sin(a)), sun, 16, true);
    sum += m.light / 64.0;
    again += m.again / 64.0;
  }
  textureStore(many_out, id.xy, vec4f(sum / (1.0 - again), 1.0));
}

// The sky around the camera, by the angle from the sun and the height, with more pixels near the horizon.
@compute @workgroup_size(8, 8)
fn see_sky(@builtin(global_invocation_id) id: vec3u) {
  let uv = (vec2f(id.xy) + 0.5) / vec2f(textureDimensions(sky_out));
  let v = uv.y * 2.0 - 1.0;
  let high = -sign(v) * v * v * PI * 0.5;
  let a = uv.x * 2.0 * PI;
  let sun = frame.sun.xyz;
  let sun_side = sqrt(max(1.0 - sun.y * sun.y, 0.0));
  let way = vec3f(cos(high) * cos(a), sin(high), cos(high) * sin(a));
  let m = march(vec3f(0.0, EARTH + 0.2, 0.0), way, vec3f(sun_side, sun.y, 0.0), 40, false);
  textureStore(sky_out, id.xy, vec4f(m.light * frame.sun_light.rgb, 1.0));
}

@compute @workgroup_size(1)
fn sum_light() {
  var sums: array<vec3f, 9>;
  for (var i = 0; i < 9; i++) { sums[i] = vec3f(0.0); }
  let count = 1024;
  let sun = normalize(vec2f(frame.sun.x, frame.sun.z) + vec2f(1.0e-6, 0.0));
  for (var i = 0; i < count; i++) {
    let y = 1.0 - (f32(i) + 0.5) * 2.0 / f32(count);
    let a = f32(i) * 2.39996323;
    let r = sqrt(1.0 - y * y);
    let d = vec3f(r * cos(a), y, r * sin(a));
    let c = clear_sky(sky, d, sun);
    var basis = array<f32, 9>(0.282095, 0.488603 * d.y, 0.488603 * d.z, 0.488603 * d.x, 1.092548 * d.x * d.y, 1.092548 * d.y * d.z, 0.315392 * (3.0 * d.z * d.z - 1.0), 1.092548 * d.x * d.z, 0.546274 * (d.x * d.x - d.y * d.y));
    for (var k = 0; k < 9; k++) { sums[k] += c * basis[k] * 4.0 * PI / f32(count); }
  }
  // Light from all sides that a surface gets, for each part of the sum.
  var part = array<f32, 9>(1.0, 0.666667, 0.666667, 0.666667, 0.25, 0.25, 0.25, 0.25, 0.25);
  for (var k = 0; k < 9; k++) { light[k] = vec4f(sums[k] * part[k], 0.0); }
  light[9] = vec4f(sun_through(vec3f(0.0, EARTH + 0.2, 0.0), frame.sun.xyz) * frame.sun_light.rgb, 0.0);
}
