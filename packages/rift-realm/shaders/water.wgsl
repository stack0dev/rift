// Still water: a lake or a slow river at one height.

// How the water leans at a place. `wide` is the size of a pixel there: waves that are smaller only make the water rougher.
fn waves(p: vec2f, wide: f32) -> vec2f {
  let time = frame.eye.w;
  var lean = vec2f(0.0);
  var size = 9.0;
  var way = normalize(frame.wind.xy + vec2f(1.0e-4, 0.0));
  for (var i = 0; i < 6; i++) {
    let seen = 1.0 - smoothstep(0.12, 0.5, wide / size);
    if (seen <= 0.0) { break; }
    let q = p / size + way * time * (0.55 / sqrt(size)) + f32(i) * 19.7;
    let e = 0.08;
    let here = noise2(q);
    lean += vec2f(noise2(q + vec2f(e, 0.0)) - here, noise2(q + vec2f(0.0, e)) - here) / e * seen;
    size *= 0.47;
    way = vec2f(way.x * 0.62 - way.y * 0.78, way.x * 0.78 + way.y * 0.62);
  }
  return lean * frame.water.y;
}

// The light that comes back from a mirror or from water in one direction: from what stands around it, or from the sky.
fn mirrored_by(place: vec3f, r: vec3f, above: vec3f) -> vec3f {
  var from = 0.05;
  var at: vec3f;
  var long: f32;
  var met: Met;
  for (var i = 0; i < 2; i++) {
    var query: ray_query;
    rayQueryInitialize(&query, solids, RayDesc(1u, 255u, from, 4000.0, place, r));
    rayQueryProceed(&query);
    let hit = rayQueryGetCommittedIntersection(&query);
    if (hit.kind == 0u) { return above; }
    long = hit.t;
    at = place + r * long;
    if ((hit.instance_custom_data & LAND) != 0u) { met = land_met(at); } else { met = thing_met(hit); }
    // The rays meet a simpler form than the one that is drawn, so a place can lie a little inside its own thing. A ray that
    // leaves a thing through its back right after its start goes on.
    if (met.leaf || long > 4.0 || dot(met.normal, r) <= 0.0) { break; }
    from = long + 0.02;
  }
  if (dot(met.normal, r) > 0.0) { met.normal = -met.normal; }
  let nl = dot(met.normal, frame.sun.xyz);
  var sun = max(nl, 0.0);
  if (met.leaf) { sun = sun * 0.7 + 0.25; }
  if (sun > 0.0) { sun *= shade_once(maps, compare, at + met.normal * 0.5) * cloud_shade(at); }
  let near = bounced_at(at, met.normal);
  let color = met.color * (light[9].rgb * sun / PI + mix(around(met.normal) * frame.sky.x * 0.6, bounced_on(near, met.normal), near.sure)) + met.glow;
  return far_fog(color, place, r, 0.0, long);
}

// `below` is the light of the ground under the water, `long` metres behind the surface.
fn water_seen(place: vec3f, way: vec3f, below: vec3f, long: f32, wide: f32, noise: f32) -> vec3f {
  let lean = waves(place.xz, wide * max(1.0, 0.35 / max(-way.y, 0.02)));
  let n = normalize(vec3f(-lean.x, 1.0, -lean.y));
  var r = reflect(way, n);
  r.y = max(r.y, 0.004);
  r = normalize(r);
  let facing = max(dot(-way, n), 0.0);
  let mirror = 0.02 + 0.98 * pow(1.0 - facing, 5.0);
  let sun = light[9].rgb * shade_soft(maps, compare, place, vec3f(0.0, 1.0, 0.0), noise) * cloud_shade(place);
  let lost = exp(-long / frame.water.z * vec3f(2.6, 0.95, 0.75));
  let deep = frame.water_color.rgb * (sun * max(frame.sun.y, 0.0) + around(vec3f(0.0, 1.0, 0.0)) * frame.sky.x * PI) / PI;
  var color = below * lost + deep * (1.0 - lost);
  // Foam where the water gets shallow.
  let high = long * -way.y;
  let time = frame.eye.w;
  let edge = 1.0 - smoothstep(0.02, 0.3, high + 0.09 * sin(time * 0.7 + fbm2(place.xz * 0.3, 2) * 9.0));
  let foam = edge * smoothstep(0.42, 0.62, fbm2(place.xz * 3.1 + frame.wind.xy * time * 0.1, 4) + edge * 0.16) * frame.water.w;
  // White water where a fall comes down, in rings that go out.
  var white = 0.0;
  for (var i = 0; i < FALLS; i++) {
    let fall = fall_of(i);
    if (fall.wide <= 0.0) { continue; }
    let d = distance(place.xz, fall_end(fall).xz) / fall.wide;
    let churn = fbm2(place.xz * 1.7 - normalize(place.xz - fall_end(fall).xz + 1.0e-4) * time * 1.6, 4);
    white = max(white, smoothstep(0.25, 0.75, churn + 0.95 - d * 0.55) * smoothstep(3.2, 0.8, d));
  }
  let above = sky_seen(r) * frame.sky.x;
  color = mix(color, mirrored_by(place + vec3f(0.0, 0.02, 0.0), r, above), mirror);
  let rough = clamp(0.06 + 0.25 * smoothstep(0.02, 1.2, wide), 0.06, 0.3);
  color += sun * shine(n, -way, frame.sun.xyz, rough, vec3f(0.02)) * max(frame.sun.y, 0.0);
  return mix(color, vec3f(0.75) * (sun * max(frame.sun.y, 0.0) / PI + around(vec3f(0.0, 1.0, 0.0)) * frame.sky.x), max(foam, white * 0.9));
}
