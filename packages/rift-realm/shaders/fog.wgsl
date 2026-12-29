// The fog near the camera, in boxes that get longer with the distance: how much light each scatters to the eye, with the
// shadows of the sun in it, and then the sum along each way (Wronski, Hillaire).

@group(1) @binding(0) var maps: texture_depth_2d_array;
@group(1) @binding(1) var compare: sampler_comparison;
@group(1) @binding(2) var<storage, read> light: array<vec4f, 16>;
@group(1) @binding(3) var last: texture_3d<f32>;
@group(1) @binding(4) var fog_out: texture_storage_3d<rgba16float, write>;
@group(1) @binding(5) var scattered: texture_3d<f32>;
@group(1) @binding(6) var<storage, read> probes: array<vec4f>;
@group(1) @binding(7) var cloud_shades: texture_2d<f32>;

fn deep_of(slice: f32, count: f32) -> f32 { return 0.3 * pow(frame.fog.w / 0.3, slice / count); }

@compute @workgroup_size(4, 4, 4)
fn scatter(@builtin(global_invocation_id) id: vec3u) {
  let size = vec3f(textureDimensions(fog_out));
  if (any(vec3f(id) >= size)) { return; }
  let move_by = fract(dither(vec2f(id.xy), frame.sun.w));
  let uv = (vec2f(id.xy) + 0.5) / size.xy;
  let way = normalize(world_at(uv, 0.5) - frame.eye.xyz);
  let deep = deep_of(f32(id.z) + move_by, size.z);
  let p = frame.eye.xyz + way * deep;
  let ground = land_at(p.xz);
  let high = max(p.y - mix(frame.fog.z, ground, 0.65), 0.0);
  let drift = p.xz * 0.045 - frame.wind.xy * frame.eye.w * 0.03;
  let clump = 0.45 + 1.1 * fbm2(drift + p.y * 0.05, 3);
  let much = frame.fog.x * exp(-high / frame.fog.y) * clump + spray(p) * clump;
  let day = cloud_shade(p);
  let sun = shade_once(maps, compare, p) * day;
  let g = frame.fog_color.w;
  let c = dot(way, frame.sun.xyz);
  let forward = (1.0 - g * g) / (4.0 * PI * pow(1.0 + g * g - 2.0 * g * c, 1.5));
  let phase = mix(1.0 / (4.0 * PI), forward, 0.8);
  let near = bounced_at(p, vec3f(0.0));
  let around = mix(light[0].rgb * frame.sky.x, near.parts[0], near.sure) * 0.282095 / PI;
  // Less of it comes to a place that lies under trees.
  let open = min(luminance(around) / max(luminance(light[0].rgb * frame.sky.x) * 0.282095 / PI, 1.0e-6), 1.0);
  var from_lamps = vec3f(0.0);
  for (var i = 0u; i < lamp_count(); i++) {
    let lamp = lamp_of(i);
    let far = distance(lamp.place, p);
    // A box of the fog is larger than a lamp.
    if (far < lamp.reach) { from_lamps += lamp.light * lamp_part(lamp, max(far, 0.25)) / (4.0 * PI); }
  }
  var s = vec4f((light[9].rgb * (sun * phase + day * open * open * AGAIN) + around + from_lamps) * frame.fog_color.rgb * much, much);
  // The same place one frame before.
  let q = frame.before * vec4f(frame.eye.xyz + way * deep_of(f32(id.z) + 0.5, size.z), 1.0);
  if (q.w > 0.0) {
    let old_deep = distance(frame.eye.xyz + way * deep_of(f32(id.z) + 0.5, size.z), frame.eye_before.xyz);
    let old = vec3f(q.x / q.w * 0.5 + 0.5, 0.5 - q.y / q.w * 0.5, log(old_deep / 0.3) / log(frame.fog.w / 0.3));
    if (all(old > vec3f(0.0)) && all(old < vec3f(1.0)) && frame.sun.w > 1.0) { s = mix(textureSampleLevel(last, smooth_edge, old, 0.0), s, 0.08); }
  }
  textureStore(fog_out, id, s);
}

@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3u) {
  let size = textureDimensions(fog_out);
  if (any(id.xy >= size.xy)) { return; }
  var sum = vec3f(0.0);
  var passed = 1.0;
  var from = 0.0;
  for (var z = 0u; z < size.z; z++) {
    let to = deep_of(f32(z) + 1.0, f32(size.z));
    let s = textureLoad(scattered, vec3u(id.xy, z), 0);
    let part = exp(-s.a * (to - from));
    sum += passed * s.rgb * (1.0 - part) / max(s.a, 1.0e-6);
    passed *= part;
    from = to;
    textureStore(fog_out, vec3u(id.xy, z), vec4f(sum, passed));
  }
}
