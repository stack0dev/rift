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
// `people` says whether it can be someone. A ray that starts on someone would meet the simple form of their own body.
fn mirrored_by(place: vec3f, r: vec3f, above: vec3f, people: bool) -> vec3f {
  var from = 0.05;
  var at: vec3f;
  var long: f32;
  var met: Met;
  for (var i = 0; i < 2; i++) {
    var hit = first_met(solids, from, 4000.0, place, r);
    if (people) { hit = nearer(hit, first_met(crowd, from, 4000.0, place, r)); }
    let on_land = around_met(place, r, select(hit.t, 14000.0, hit.kind == 0u));
    if (hit.kind == 0u && on_land < 0.0) { return far_fog(above, place, r, 0.0, 1.0e5); }
    long = select(hit.t, on_land, on_land >= 0.0);
    at = place + r * long;
    if (on_land >= 0.0 || (hit.instance_custom_data & LAND) != 0u) { met = land_met(at); } else { met = thing_met(hit); }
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
  var color = met.color * (light[9].rgb * sun / PI + mix(around(met.normal) * frame.sky.x * 0.6, bounced_on(near, met.normal), near.sure)) + met.glow;
  if (AROUND) { color = far_air(color, r, long); }
  return far_fog(color, place, r, 0.0, long);
}

// The steps of a ray over the picture, and those that find the place between the last two.
const SEEN_STEPS = 40;
const SEEN_FINER = 6;

// What a ray meets that the camera sees too, as it was in the frame before, and 1, or 0 when the picture does not show it.
// The picture has every leaf, and the forms that `mirrored_by` meets are simple.
fn mirrored_on_screen(place: vec3f, r: vec3f, noise: f32) -> vec4f {
  if (frame.sun.w < 1.0) { return vec4f(0.0); }
  let near = frame.how.y;
  let a = frame.clip * vec4f(place, 1.0);
  // The ray ends before it comes behind the camera.
  let toward = (frame.clip * vec4f(r, 0.0)).w;
  let long = select(4000.0, min((a.w - near) / max(-toward, 1.0e-6) * 0.95, 4000.0), toward < 0.0);
  let b = frame.clip * vec4f(place + r * long, 1.0);
  // The place on the picture and the depth both go evenly along the ray.
  let start = on_picture(a);
  let whole = on_picture(b) - start;
  // The part of the ray that is on the picture. A ray that goes straight up or across meets only one pair of its sides.
  let side = select(vec2f(0.0), vec2f(1.0), whole.xy > vec2f(0.0));
  let edge = select((side - start.xy) / whole.xy, vec2f(1.0), abs(whole.xy) < vec2f(1.0e-9));
  let part = clamp(min(edge.x, edge.y), 0.0, 1.0);
  let step = whole * part / f32(SEEN_STEPS);
  var before = start;
  for (var i = 0; i < SEEN_STEPS; i++) {
    let at = start + step * (f32(i) + 0.3 + noise * 0.7);
    if (hides(at)) {
      var front = before;
      var behind = at;
      for (var k = 0; k < SEEN_FINER; k++) {
        let middle = (front + behind) * 0.5;
        if (hides(middle)) { behind = middle; } else { front = middle; }
      }
      let depth = depth_seen(behind.xy);
      let far = near / max(depth, 1.0e-6);
      // A ray that is far behind what the picture shows went on behind it, where the camera does not see.
      if (near / max(behind.z, 1.0e-6) - far < 0.02 + far * 0.015) {
        let met = world_at(behind.xy, depth);
        let old = frame.before * vec4f(met, 1.0);
        let uv = on_picture(old).xy;
        // The picture ends in steps by chance, which the mean of the frames makes smooth.
        let inside = min(min(uv.x, uv.y), min(1.0 - uv.x, 1.0 - uv.y));
        if (met.y < frame.water.x || old.w <= 0.0 || inside < 0.06 * noise) { return vec4f(0.0); }
        // Something nearer that hid the place one frame before has another colour.
        let then = textureLoad(last, vec2i(uv * frame.size.xy), 0).a;
        if (then < distance(met, frame.eye_before.xyz) * 0.9) { return vec4f(0.0); }
        // The colour has the fog up to the camera, which is a little more than up to the water.
        return vec4f(textureSampleLevel(last, smooth_edge, uv, 0.0).rgb, 1.0);
      }
    }
    before = at;
  }
  return vec4f(0.0);
}

// Where a point is on the picture, from 0 to 1, and its depth.
fn on_picture(p: vec4f) -> vec3f { return vec3f(p.xy / p.w * vec2f(0.5, -0.5) + 0.5, p.z / p.w); }

fn depth_seen(uv: vec2f) -> f32 {
  return textureLoad(depths, clamp(vec2i(uv * frame.size.xy), vec2i(0), vec2i(frame.size.xy) - 1), 0);
}

// Whether something in the picture is before a place on it.
fn hides(at: vec3f) -> bool { return depth_seen(at.xy) > at.z; }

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
  let from = place + vec3f(0.0, 0.02, 0.0);
  let seen = mirrored_on_screen(from, r, noise);
  var mirrored = seen.rgb;
  if (seen.a <= 0.0) { mirrored = mirrored_by(from, r, sky_seen(r) * frame.sky.x, true); }
  color = mix(color, mirrored, mirror);
  let rough = clamp(0.06 + 0.25 * smoothstep(0.02, 1.2, wide), 0.06, 0.3);
  color += sun * shine(n, -way, frame.sun.xyz, rough, vec3f(0.02)) * max(frame.sun.y, 0.0);
  return mix(color, vec3f(0.75) * (sun * max(frame.sun.y, 0.0) / PI + around(vec3f(0.0, 1.0, 0.0)) * frame.sky.x), max(foam, white * 0.9));
}
