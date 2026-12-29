// How much of the light from all sides gets into the small gaps that the picture shows (Jimenez and others, "Practical
// Realtime Strategies for Accurate Indirect Occlusion"), and which way is open.

@group(1) @binding(0) var pixels: texture_2d<u32>;
@group(1) @binding(1) var depths: texture_depth_2d;
@group(1) @binding(2) var gaps_out: texture_storage_2d<rgba8unorm, write>;
@group(1) @binding(3) var gaps_in: texture_2d<f32>;

fn angle(x: f32) -> f32 { return acos(clamp(x, -1.0, 1.0)); }

@compute @workgroup_size(8, 8)
fn find_gaps(@builtin(global_invocation_id) id: vec3u) {
  let half_size = textureDimensions(gaps_out);
  if (id.x >= half_size.x || id.y >= half_size.y) { return; }
  let at = min(id.xy * 2u + vec2u(u32(frame.sun.w) & 1u, (u32(frame.sun.w) >> 1u) & 1u), vec2u(frame.size.xy) - 1u);
  let depth = textureLoad(depths, at, 0);
  if (depth <= 0.0) {
    textureStore(gaps_out, id.xy, vec4f(0.5, 0.5, 0.5, 1.0));
    return;
  }
  let uv = (vec2f(at) + 0.5) * frame.size.zw;
  let place = world_at(uv, depth);
  let n = unpack(textureLoad(pixels, at, 0)).normal;
  let view = normalize(frame.eye.xyz - place);
  let away = distance(frame.eye.xyz, place);
  let reach = min(1.6, away * 0.25 + 0.15);
  let wide = min(reach * frame.how.w / away, frame.size.y * 0.25);
  let noise = dither(vec2f(id.xy), frame.sun.w);
  let more = fract(noise * 7.31 + 0.37);
  // The two directions of the screen in the world.
  let right = normalize(world_at(uv + vec2f(frame.size.z, 0.0), depth) - place);
  let down = normalize(world_at(uv + vec2f(0.0, frame.size.w), depth) - place);
  var seen = 0.0;
  var open_way = vec3f(0.0);
  const SLICES = 2;
  const STEPS = 5;
  for (var s = 0; s < SLICES; s++) {
    let a = (f32(s) + noise) * PI / f32(SLICES);
    let d = vec2f(cos(a), sin(a));
    let along = normalize(right * d.x + down * d.y);
    let flat = along - view * dot(along, view);
    let axis = normalize(cross(flat, view));
    let part = n - axis * dot(n, axis);
    let size = length(part);
    let turn = sign(dot(flat, part)) * angle(dot(part, view) / max(size, 1.0e-4));
    var horizon = vec2f(-1.0);
    for (var side = 0; side < 2; side++) {
      let to = select(1.0, -1.0, side == 0);
      for (var k = 0; k < STEPS; k++) {
        let r = pow((f32(k) + more) / f32(STEPS), 1.8) * wide + 1.3;
        let q = vec2f(at) + 0.5 + d * r * to;
        if (any(q < vec2f(0.0)) || any(q >= frame.size.xy)) { break; }
        let z = textureLoad(depths, vec2u(q), 0);
        if (z <= 0.0) { continue; }
        let v = world_at(q * frame.size.zw, z) - place;
        let long = length(v);
        let fall = clamp(1.0 - (long - reach * 0.4) / (reach * 0.9), 0.0, 1.0);
        horizon[side] = max(horizon[side], mix(-1.0, dot(v / long, view), fall));
      }
    }
    var h0 = turn + max(-angle(horizon.x) - turn, -PI * 0.5);
    var h1 = turn + min(angle(horizon.y) - turn, PI * 0.5);
    let arc0 = (cos(turn) + 2.0 * h0 * sin(turn) - cos(2.0 * h0 - turn)) * 0.25;
    let arc1 = (cos(turn) + 2.0 * h1 * sin(turn) - cos(2.0 * h1 - turn)) * 0.25;
    seen += size * (arc0 + arc1);
    let middle = (h0 + h1) * 0.5;
    open_way += (view * cos(middle) + normalize(flat) * sin(middle)) * size;
  }
  textureStore(gaps_out, id.xy, vec4f(normalize(open_way + n * 0.2) * 0.5 + 0.5, clamp(seen / f32(SLICES), 0.03, 1.0)));
}

// Mixes the pixels around that lie on the same surface.
@compute @workgroup_size(8, 8)
fn blur_gaps(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2i(textureDimensions(gaps_out));
  let i = vec2i(id.xy);
  if (any(i >= size)) { return; }
  let full = vec2i(frame.size.xy) - 1;
  let z = frame.how.y / max(textureLoad(depths, min(i * 2, full), 0), 1.0e-7);
  var sum = vec4f(0.0);
  var all = 0.0;
  for (var y = -2; y <= 2; y++) {
    for (var x = -2; x <= 2; x++) {
      let q = clamp(i + vec2i(x, y), vec2i(0), size - 1);
      let zq = frame.how.y / max(textureLoad(depths, min(q * 2, full), 0), 1.0e-7);
      let much = exp(-abs(zq - z) / (z * 0.01) - f32(x * x + y * y) * 0.15);
      sum += textureLoad(gaps_in, q, 0) * much;
      all += much;
    }
  }
  textureStore(gaps_out, i, sum / max(all, 1.0e-4));
}
