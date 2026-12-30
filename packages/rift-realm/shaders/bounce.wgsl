// Reads the light that comes to a place from all sides, from the probes that probe.wgsl fills. The probes stand on a grid
// around the camera, in layers that follow the land: frame.probe has the metres between two, the height of the lowest layer,
// how much higher each next one is, and frame.probes how many there are along x, up, and along z.
//
// Each probe has five vectors: its cell of the grid, how many frames it has, and whether it stands in the open; and then the
// first four parts of the light in spherical harmonics.

fn probe_index(cell: vec2i, layer: i32) -> u32 {
  let wide = i32(frame.probes.x);
  let c = ((cell % wide) + wide) % wide;
  return u32((layer * wide + c.y) * wide + c.x) * 5u;
}

fn probe_height(layer: i32) -> f32 { return frame.probe.y * pow(frame.probe.z, f32(layer)); }

fn probe_place(cell: vec2i, layer: i32) -> vec3f {
  let p = (vec2f(cell) + 0.5) * frame.probe.x;
  return vec3f(p.x, land_at(p) + probe_height(layer), p.y);
}

struct Bounced {
  parts: array<vec3f, 4>,
  // From 0, where there are no probes, to 1.
  sure: f32,
}

// The light around a place. `n` is the side of a surface that gets it, or 0 for the air.
fn bounced_at(place: vec3f, n: vec3f) -> Bounced {
  var out = Bounced(array<vec3f, 4>(vec3f(0.0), vec3f(0.0), vec3f(0.0), vec3f(0.0)), 0.0);
  let p = place + n * 0.25;
  let at = p.xz / frame.probe.x - 0.5;
  let middle = floor(frame.eye.xz / frame.probe.x);
  let half_wide = frame.probes.x * 0.5;
  let off = max(abs(at.x - middle.x), abs(at.y - middle.y));
  let edge = clamp((half_wide - 1.5 - off) / (half_wide * 0.25), 0.0, 1.0);
  if (edge <= 0.0) { return out; }
  let high = max(p.y - land_at(p.xz), 0.01);
  let up = clamp(log(high / frame.probe.y) / log(frame.probe.z), 0.0, frame.probes.y - 1.0);
  let cell = vec2i(floor(at));
  let f = at - floor(at);
  let layer = min(i32(up), i32(frame.probes.y) - 2);
  let g = up - f32(layer);
  var all = 0.0;
  for (var i = 0; i < 8; i++) {
    let one = vec3i(i & 1, (i >> 1u) & 1, (i >> 2u) & 1);
    let c = cell + vec2i(one.x, one.z);
    let k = probe_index(c, layer + one.y);
    let about = probes[k];
    if (about.x != f32(c.x) || about.y != f32(c.y) || about.z < 1.0) { continue; }
    var much = mix(1.0 - f.x, f.x, f32(one.x)) * mix(1.0 - f.y, f.y, f32(one.z)) * mix(1.0 - g, g, f32(one.y)) * about.w + 1.0e-5;
    if (dot(n, n) > 0.0) {
      // A probe behind the surface sees the other side of it.
      let side = dot(normalize(probe_place(c, layer + one.y) - place), n) * 0.5 + 0.5;
      much *= side * side + 0.03;
    }
    for (var j = 0u; j < 4u; j++) { out.parts[j] += probes[k + 1u + j].rgb * much; }
    all += much;
  }
  if (all <= 0.0) { return out; }
  for (var j = 0; j < 4; j++) { out.parts[j] /= all; }
  // Above the highest layer there are only the tops of trees. Where all probes around stand inside things, such as under a
  // dome, they say nothing about its outer side.
  out.sure = edge * clamp(all * 25.0, 0.0, 1.0);
  return out;
}

// The light that a surface gets from one side, divided by pi.
fn bounced_on(b: Bounced, n: vec3f) -> vec3f {
  return max(b.parts[0] * 0.282095 + (b.parts[1] * n.y + b.parts[2] * n.z + b.parts[3] * n.x) * 0.488603 * 0.666667, b.parts[0] * 0.02);
}
