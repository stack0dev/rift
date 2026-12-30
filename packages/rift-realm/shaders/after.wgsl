// What a camera does with the light: it takes many frames into one picture, glows around what is bright, finds how much
// light to take, and gives the colours of a film.

@group(1) @binding(0) var now: texture_2d<f32>;
@group(1) @binding(1) var last: texture_2d<f32>;
@group(1) @binding(2) var pixels: texture_2d<u32>;
@group(1) @binding(3) var depths: texture_depth_2d;
@group(1) @binding(4) var out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(5) var<storage, read_write> taken: array<vec4f, 4>;

fn squeeze(c: vec3f) -> vec3f { return c / (1.0 + luminance(c)); }
fn release(c: vec3f) -> vec3f { return c / max(1.0 - luminance(c), 1.0e-3); }
fn to_ycocg(c: vec3f) -> vec3f { return vec3f(dot(c, vec3f(0.25, 0.5, 0.25)), dot(c, vec3f(0.5, 0.0, -0.5)), dot(c, vec3f(-0.25, 0.5, -0.25))); }
fn from_ycocg(c: vec3f) -> vec3f { return vec3f(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z); }

// A sharp look into the last picture with five samples (Catmull and Rom).
fn sharp(uv: vec2f) -> vec3f {
  let at = uv * frame.size.xy;
  let c = floor(at - 0.5) + 0.5;
  let f = at - c;
  let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
  let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
  let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
  let w3 = f * f * (-0.5 + 0.5 * f);
  let w = w1 + w2;
  let a = (c - 1.0) * frame.size.zw;
  let b = (c + w2 / w) * frame.size.zw;
  let d = (c + 2.0) * frame.size.zw;
  var sum = textureSampleLevel(last, smooth_edge, b, 0.0).rgb * w.x * w.y;
  sum += textureSampleLevel(last, smooth_edge, vec2f(b.x, a.y), 0.0).rgb * w.x * w0.y;
  sum += textureSampleLevel(last, smooth_edge, vec2f(a.x, b.y), 0.0).rgb * w0.x * w.y;
  sum += textureSampleLevel(last, smooth_edge, vec2f(d.x, b.y), 0.0).rgb * w3.x * w.y;
  sum += textureSampleLevel(last, smooth_edge, vec2f(b.x, d.y), 0.0).rgb * w.x * w3.y;
  let all = w.x * w.y + w.x * w0.y + w0.x * w.y + w3.x * w.y + w.x * w3.y;
  return max(sum / all, vec3f(0.0));
}

@compute @workgroup_size(8, 8)
fn steady(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2i(frame.size.xy);
  let i = vec2i(id.xy);
  if (any(i >= size)) { return; }
  var low = vec3f(1.0e9);
  var high = vec3f(-1.0e9);
  var mean = vec3f(0.0);
  var square = vec3f(0.0);
  var filtered = vec3f(0.0);
  var weights = 0.0;
  var near = 0.0;
  var near_at = i;
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let q = clamp(i + vec2i(x, y), vec2i(0), size - 1);
      let c = to_ycocg(squeeze(textureLoad(now, q, 0).rgb));
      mean += c;
      square += c * c;
      low = min(low, c);
      high = max(high, c);
      let much = exp(-f32(x * x + y * y) * 1.6);
      filtered += c * much;
      weights += much;
      let z = textureLoad(depths, q, 0);
      if (z > near) {
        near = z;
        near_at = q;
      }
    }
  }
  mean /= 9.0;
  let spread = sqrt(max(square / 9.0 - mean * mean, vec3f(0.0)));
  let current = filtered / weights;
  // How far the pixel is from the camera, for the water of the next frame.
  let away = textureLoad(now, i, 0).a;
  let motion = motion_of(textureLoad(pixels, near_at, 0));
  let from = (vec2f(i) + 0.5) * frame.size.zw - motion;
  if (any(from < vec2f(0.0)) || any(from > vec2f(1.0)) || frame.sun.w < 1.0) {
    textureStore(out, i, vec4f(release(from_ycocg(current)), away));
    return;
  }
  let speed = length(motion * frame.size.xy);
  let box = mix(1.9, 1.0, clamp(speed * 0.25, 0.0, 1.0));
  var old = to_ycocg(squeeze(sharp(from)));
  let least = max(mean - spread * box, low - (high - low) * 0.1);
  let most = min(mean + spread * box, high + (high - low) * 0.1);
  let middle = (least + most) * 0.5;
  let half_box = (most - least) * 0.5 + 1.0e-4;
  let v = (old - middle) / half_box;
  let out_by = max(max(abs(v.x), abs(v.y)), abs(v.z));
  if (out_by > 1.0) { old = middle + (old - middle) / out_by; }
  let much = mix(0.06, 0.16, clamp(speed * 0.1, 0.0, 1.0));
  textureStore(out, i, vec4f(max(release(from_ycocg(mix(old, current, much))), vec3f(0.0)), away));
}

// --- The glow, in six steps down and up (Jimenez) ---

@compute @workgroup_size(8, 8)
fn smaller(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2f(textureDimensions(out));
  if (any(vec2f(id.xy) >= size)) { return; }
  let uv = (vec2f(id.xy) + 0.5) / size;
  let p = 1.0 / vec2f(textureDimensions(now));
  var sum = vec3f(0.0);
  var all = 0.0;
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let much = f32((2 - abs(x)) * (2 - abs(y)));
      let c = textureSampleLevel(now, smooth_edge, uv + vec2f(f32(x), f32(y)) * p * 1.5, 0.0).rgb;
      // A single bright pixel does not make a large glow.
      let w = much / (1.0 + luminance(c) * 0.02);
      sum += c * w;
      all += w;
    }
  }
  textureStore(out, id.xy, vec4f(sum / all, 1.0));
}

@compute @workgroup_size(8, 8)
fn larger(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2f(textureDimensions(out));
  if (any(vec2f(id.xy) >= size)) { return; }
  let uv = (vec2f(id.xy) + 0.5) / size;
  let p = 1.0 / vec2f(textureDimensions(last));
  var sum = vec3f(0.0);
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) { sum += textureSampleLevel(last, smooth_edge, uv + vec2f(f32(x), f32(y)) * p, 0.0).rgb * f32((2 - abs(x)) * (2 - abs(y))) / 16.0; }
  }
  textureStore(out, id.xy, vec4f(mix(textureLoad(now, id.xy, 0).rgb, sum, 0.62), 1.0));
}

// How much light the picture takes, from the mean of its logarithm. The middle counts more.
@compute @workgroup_size(1)
fn measure() {
  let size = vec2i(textureDimensions(now));
  var sum = 0.0;
  var all = 0.0;
  for (var y = 0; y < size.y; y++) {
    for (var x = 0; x < size.x; x++) {
      let d = (vec2f(f32(x), f32(y)) + 0.5) / vec2f(size) - 0.5;
      let much = exp(-dot(d, d) * 4.0);
      sum += log2(max(luminance(textureLoad(now, vec2i(x, y), 0).rgb), 1.0e-4)) * much;
      all += much;
    }
  }
  let wanted = clamp(0.24 / exp2(sum / all), 0.02, 60.0) * frame.sun_light.w;
  let before = taken[0].x;
  taken[0].x = select(mix(before, wanted, 0.04), wanted, before <= 0.0 || frame.sun.w < 12.0);
}
