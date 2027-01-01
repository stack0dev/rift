// Fills the probes: each sends some rays per frame and keeps a mean of what they meet over many frames. A place that a ray
// meets is lit by the sun and by the probes themselves, so light bounces many times.

@group(1) @binding(0) var maps: texture_depth_2d_array;
@group(1) @binding(1) var compare: sampler_comparison;
@group(1) @binding(2) var<storage, read> light: array<vec4f, 16>;
@group(1) @binding(3) var sky: texture_2d<f32>;
@group(1) @binding(4) var solids: acceleration_structure;
// The people.
@group(1) @binding(10) var crowd: acceleration_structure;
// The probes of the frame before, and those of this one.
@group(1) @binding(5) var<storage, read> probes: array<vec4f>;
@group(1) @binding(8) var<storage, read_write> filled: array<vec4f>;
@group(1) @binding(9) var cloud_shades: texture_2d<f32>;
// The corners of the triangles that rays meet, and where those of each part of a shape start, frame.probes.w for a shape.
@group(1) @binding(6) var<storage, read> met_corners: array<u32>;
@group(1) @binding(7) var<storage, read> met_parts: array<u32>;

// One after another, so more of them take longer although the GPU has room for more probes.
const RAYS = 8;

@compute @workgroup_size(64)
fn trace(@builtin(global_invocation_id) id: vec3u) {
  let wide = i32(frame.probes.x);
  let number = i32(id.x);
  if (number >= wide * wide * i32(frame.probes.y)) { return; }
  let layer = number / (wide * wide);
  let own = vec2i(number % wide, (number / wide) % wide);
  // The cell near the camera that has this place in the buffer.
  let first = vec2i(floor(frame.eye.xz / frame.probe.x)) - wide / 2;
  let cell = first + (((own - first) % wide) + wide) % wide;
  let from = probe_place(cell, layer);
  let spin = f32(hash1(u32(number) * 71u + u32(frame.sun.w) * 7919u) >> 8u) / 16777216.0;
  let more = f32(hash1(u32(number) * 113u + u32(frame.sun.w) * 6151u) >> 8u) / 16777216.0;
  var sums = array<vec3f, 4>(vec3f(0.0), vec3f(0.0), vec3f(0.0), vec3f(0.0));
  var inside = 0.0;
  for (var i = 0; i < RAYS; i++) {
    let y = 1.0 - (f32(i) + more) * 2.0 / f32(RAYS);
    let a = (f32(i) + spin * f32(RAYS)) * 2.39996323;
    let r = sqrt(max(1.0 - y * y, 0.0));
    let d = vec3f(r * cos(a), y, r * sin(a));
    var hit = first_met(solids, 0.01, 200.0, from, d);
    let someone = first_met(crowd, 0.01, 200.0, from, d);
    // Someone who walks through a probe does not take its light.
    if (someone.kind != 0u && dot(thing_met(someone).normal, d) < 0.0) { hit = nearer(hit, someone); }
    var color: vec3f;
    let on_land = around_met(from, d, select(hit.t, 200.0, hit.kind == 0u));
    if (hit.kind == 0u && on_land < 0.0) {
      color = clear_sky(sky, normalize(vec3f(d.x, max(d.y, 0.01), d.z)), normalize(frame.sun.xz + vec2f(1.0e-6, 0.0))) * frame.sky.x;
    } else {
      let place = from + d * select(hit.t, on_land, on_land >= 0.0);
      var met: Met;
      if (on_land >= 0.0 || (hit.instance_custom_data & LAND) != 0u) { met = land_met(place); } else { met = thing_met(hit); }
      let back = dot(met.normal, d) > 0.0;
      if (back && !met.leaf) { inside += 1.0 / f32(RAYS); }
      if (back) { met.normal = -met.normal; }
      let nl = dot(met.normal, frame.sun.xyz);
      var sun = max(nl, 0.0);
      // Light also goes through leaves.
      if (met.leaf) { sun = sun * 0.7 + max(-nl, 0.0) * 0.4; }
      if (sun > 0.0) { sun *= shade_once(maps, compare, place + met.normal * 0.08) * cloud_shade(place); }
      let b = bounced_at(place, met.normal);
      // What is very close to a lamp is bright, but so few rays meet it that each one would make a spot of its colour for a while.
      var lamp_light = vec3f(0.0);
      for (var j = 0u; j < lamp_count(); j++) {
        let lamp = lamp_of(j);
        let to = lamp.place - place;
        let far = length(to);
        let side = dot(met.normal, to / far);
        if (far >= lamp.reach || side <= 0.0) { continue; }
        if (lamp_seen(solids, crowd, lamp, place + met.normal * 0.02, vec3f(0.0), false)) { lamp_light += lamp.light * lamp_part(lamp, max(far, 0.4)) * side; }
      }
      color = met.color * ((light[9].rgb * sun + lamp_light) / PI + bounced_on(b, met.normal) * b.sure * 0.95) + met.glow;
    }
    sums[0] += color * 0.282095;
    sums[1] += color * 0.488603 * d.y;
    sums[2] += color * 0.488603 * d.z;
    sums[3] += color * 0.488603 * d.x;
  }
  let k = probe_index(cell, layer);
  let about = probes[k];
  var age = 0.0;
  if (about.x == f32(cell.x) && about.y == f32(cell.y)) { age = about.z; }
  let part = max(1.0 / (age + 1.0), 0.02);
  for (var j = 0u; j < 4u; j++) { filled[k + 1u + j] = vec4f(mix(probes[k + 1u + j].rgb, sums[j] * 4.0 * PI / f32(RAYS), part), 0.0); }
  filled[k] = vec4f(vec2f(cell), age + 1.0, mix(about.w, select(0.0, 1.0, inside < 0.25), part));
}
