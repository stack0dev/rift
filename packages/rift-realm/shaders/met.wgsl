// What a ray meets: its colour as a surface, from the smallest pictures of its material. The shader has `met_corners` and
// `met_parts`, which rays.rift makes.

struct Met {
  color: vec3f,
  normal: vec3f,
  leaf: bool,
  // The light that it sends out itself.
  glow: vec3f,
}

fn land_met(place: vec3f) -> Met {
  let much = mix_at(place.xz, 6.0).much;
  var color = vec3f(0.0);
  for (var i = 0; i < 8; i++) {
    if (much[i] > 0.1) { color += textureSampleLevel(colors, repeated, vec2f(0.5), i, 11.0).rgb * materials[i * 2 + 1].rgb * much[i]; }
  }
  return Met(color, land_normal(place.xz, 0.7), false, vec3f(0.0));
}

// The metres from a place to where a ray meets the land around that of the scene, or -1. The solids that rays meet have only
// the land of the scene.
fn around_met(from: vec3f, d: vec3f, most: f32) -> f32 {
  if (!AROUND || (own_land(from.xz) >= 1.0 && own_land(from.xz + d.xz * most) >= 1.0)) { return -1.0; }
  // A steep ray that starts far from the land goes to the sky.
  if (d.y > 0.7 && most > 1000.0) { return -1.0; }
  var last = 0.0;
  var t = 0.2;
  for (var i = 0; i < 28 && t < most; i++) {
    let p = from + d * t;
    let high = p.y - land_at(p.xz);
    if (high < 0.0 && own_land(p.xz) < 1.0) {
      var low = last;
      var end = t;
      for (var k = 0; k < 5; k++) {
        let middle = (low + end) * 0.5;
        let q = from + d * middle;
        if (q.y < land_at(q.xz)) { end = middle; } else { low = middle; }
      }
      return end;
    }
    // No mountain is higher than this.
    if (d.y > 0.0 && p.y > 1800.0) { return -1.0; }
    last = t;
    t += max(high * 0.7, 0.3 + t * 0.12);
  }
  return -1.0;
}

// What a ray meets first, all without holes.
fn first_met(solids: acceleration_structure, from: f32, until: f32, place: vec3f, way: vec3f) -> RayIntersection {
  var query: ray_query;
  rayQueryInitialize(&query, solids, RayDesc(1u, 255u, from, until, place, way));
  rayQueryProceed(&query);
  return rayQueryGetCommittedIntersection(&query);
}

fn nearer(a: RayIntersection, b: RayIntersection) -> RayIntersection {
  if (b.kind != 0u && (a.kind == 0u || b.t < a.t)) { return b; }
  return a;
}

fn thing_met(hit: RayIntersection) -> Met {
  let thing = thing_of(hit.instance_custom_data);
  let shape = shape_of(thing.shape);
  let material = cluster_of(shape, shape.first_cluster + u32(forms[shape.first_form + hit.geometry_index * shape.forms].x)).material;
  let start = met_parts[thing.shape * u32(frame.probes.w) + hit.geometry_index] + hit.primitive_index * 3u;
  let a = moved(thing, corner_of(met_corners[start]).place);
  let b = moved(thing, corner_of(met_corners[start + 1u]).place);
  let c = moved(thing, corner_of(met_corners[start + 2u]).place);
  let m = materials[material * 2u];
  var color = textureSampleLevel(colors, repeated, vec2f(0.5), u32(m.x), 11.0).rgb * materials[material * 2u + 1u].rgb;
  let normal = normalize(cross(b - a, c - a) + vec3f(0.0, 1.0e-12, 0.0));
  let leaf = (u32(m.y) & 3u) != 0u;
  // One triangle stands for many leaves here, of which some are in the shade of others.
  if (leaf) {
    let place = a + (b - a) * hit.barycentrics.x + (c - a) * hit.barycentrics.y;
    color *= 0.4 + 1.1 * noise3(place * 3.0);
  }
  if (frame.sky.z > 0.0) { color = mix(color, vec3f(0.75), frame.sky.z * smoothstep(0.3, 0.8, normal.y)); }
  // A ray sees the mean of the rooms behind the glass. Hair has the bits of glass too.
  if ((u32(m.y) & HAIR) == GLASS) { return Met(vec3f(0.03), normal, false, vec3f(0.9, 0.48, 0.18) * m.z); }
  // The tint of a flame is brighter than any surface, which throws back at most the light that it gets. A small bright thing
  // that few rays meet would also make a spot of light around the nearest probe.
  color /= max(max(color.r, max(color.g, color.b)), 1.0);
  let glow = select(0.0, min(m.z, 12.0), (u32(m.y) & 4u) != 0u);
  return Met(color, normal, leaf, color * glow);
}
