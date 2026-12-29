// Turns the number of the triangle in each pixel into its material, its normal, and how it moved.

@group(1) @binding(0) var numbers: texture_2d<u32>;
@group(1) @binding(1) var depths: texture_depth_2d;
@group(1) @binding(2) var<storage, read> seen: array<vec2u>;
@group(1) @binding(3) var pixels: texture_storage_2d<rgba32uint, write>;

struct Inside {
  at: vec3f,
  x: vec3f,
  y: vec3f,
}

// Where a pixel is in a triangle, and how that changes to the next pixel (Schied and Dachsbacher).
fn inside(a: vec4f, b: vec4f, c: vec4f, p: vec2f) -> Inside {
  let w = 1.0 / vec3f(a.w, b.w, c.w);
  let na = a.xy * w.x;
  let nb = b.xy * w.y;
  let nc = c.xy * w.z;
  let u = nc - nb;
  let v = na - nb;
  let d = 1.0 / (u.x * v.y - u.y * v.x);
  var x = vec3f(nb.y - nc.y, nc.y - na.y, na.y - nb.y) * d * w;
  var y = vec3f(nc.x - nb.x, na.x - nc.x, nb.x - na.x) * d * w;
  var sum_x = dot(x, vec3f(1.0));
  var sum_y = dot(y, vec3f(1.0));
  let to = p - na;
  let over = w.x + to.x * sum_x + to.y * sum_y;
  let deep = 1.0 / over;
  let at = deep * vec3f(w.x + to.x * x.x + to.y * y.x, to.x * x.y + to.y * y.y, to.x * x.z + to.y * y.z);
  x *= 2.0 * frame.size.z;
  y *= -2.0 * frame.size.w;
  sum_x *= 2.0 * frame.size.z;
  sum_y *= -2.0 * frame.size.w;
  let next_x = (at * over + x) / (over + sum_x) - at;
  let next_y = (at * over + y) / (over + sum_y) - at;
  return Inside(at, next_x, next_y);
}

struct Seen {
  color: vec3f,
  gaps: f32,
  normal: vec3f,
  flat_normal: vec3f,
  rough: f32,
  // How much light goes through, from 0 to 1.
  through: f32,
  motion: vec2f,
}

fn pack(s: Seen) -> vec4u {
  let c = vec4u(vec4f(sqrt(clamp(s.color, vec3f(0.0), vec3f(1.0))), clamp(s.gaps, 0.0, 1.0)) * 255.0 + 0.5);
  let n = vec2u((to_octahedral(s.normal) * 0.5 + 0.5) * 65535.0 + 0.5);
  let g = vec2u((to_octahedral(s.flat_normal) * 0.5 + 0.5) * 1023.0 + 0.5);
  let r = u32(clamp(s.rough, 0.0, 1.0) * 255.0 + 0.5);
  let t = u32(clamp(s.through, 0.0, 1.0) * 15.0 + 0.5);
  return vec4u(c.x | (c.y << 8u) | (c.z << 16u) | (c.w << 24u), n.x | (n.y << 16u), g.x | (g.y << 10u) | (r << 20u) | (t << 28u), pack2x16float(s.motion * 64.0));
}

fn on_screen(p: vec3f, clip: mat4x4f) -> vec2f {
  let q = clip * vec4f(p, 1.0);
  return vec2f(q.x, -q.y) / q.w * 0.5;
}

// The normal of a picture on a surface that goes `along` x and `up` y of the picture.
fn bumped(n: vec3f, along: vec3f, up: vec3f, v: vec2f) -> vec3f {
  let z = sqrt(max(1.0 - dot(v, v), 0.04));
  return normalize(along * v.x + up * v.y + n * z);
}

fn thing_at(number: u32, p: vec2f, eye_way: vec3f) -> Seen {
  let one = seen[number >> 7u];
  let thing = thing_of(one.x);
  let shape = shape_of(thing.shape);
  let cluster = cluster_of(shape, one.y);
  let three = triangles[cluster.first_triangle + (number & 127u)];
  let a = corner_of(cluster.first_corner + (three & 255u));
  let b = corner_of(cluster.first_corner + ((three >> 8u) & 255u));
  let c = corner_of(cluster.first_corner + ((three >> 16u) & 255u));
  let still = mat3x3f(moved(thing, a.place), moved(thing, b.place), moved(thing, c.place));
  let now = mat3x3f(still[0] + sway(thing, shape, a.place, still[0], frame.eye.w), still[1] + sway(thing, shape, b.place, still[1], frame.eye.w), still[2] + sway(thing, shape, c.place, still[2], frame.eye.w));
  let i = inside(frame.clip * vec4f(now[0], 1.0), frame.clip * vec4f(now[1], 1.0), frame.clip * vec4f(now[2], 1.0), p);

  let uv = a.uv * i.at.x + b.uv * i.at.y + c.uv * i.at.z;
  let uv_x = a.uv * i.x.x + b.uv * i.x.y + c.uv * i.x.z;
  let uv_y = a.uv * i.y.x + b.uv * i.y.y + c.uv * i.y.z;
  let m = materials[cluster.material * 2u];
  let tint = materials[cluster.material * 2u + 1u];
  let layer = u32(m.x);
  let flags = u32(m.y);
  let color = textureSampleGrad(colors, repeated, uv, layer, uv_x, uv_y);
  let detail = textureSampleGrad(details, repeated, uv, layer, uv_x, uv_y);

  // The directions of the picture on the triangle.
  let e1 = now[1] - now[0];
  let e2 = now[2] - now[0];
  let u1 = b.uv - a.uv;
  let u2 = c.uv - a.uv;
  var face = normalize(cross(e1, e2));
  var n = normalize(turned(thing, a.normal * i.at.x + b.normal * i.at.y + c.normal * i.at.z));
  if (dot(face, n) < 0.0) { face = -face; }
  let turn = select(-1.0, 1.0, u1.x * u2.y - u2.x * u1.y > 0.0);
  let t = (e1 * u2.y - e2 * u1.y) * turn;
  // v goes down in a picture, and the green of a normal goes up.
  let s = -(e2 * u1.x - e1 * u2.x) * turn;
  let along = normalize(t - n * dot(n, t) + vec3f(1.0e-9));
  let up = normalize(s - n * dot(n, s) + vec3f(1.0e-9));
  n = bumped(n, along, up, (detail.xy * 2.0 - 1.0) * m.w);
  let away = dot(face, eye_way) < 0.0;
  if (away) {
    face = -face;
    n = -n;
  }
  // A normal that looks away from the eye gives black edges.
  let d = dot(n, eye_way);
  if (d < 0.05) { n = normalize(n + eye_way * (0.05 - d)); }

  let before = mat3x3f(still[0] + sway(thing, shape, a.place, still[0], frame.wind.w), still[1] + sway(thing, shape, b.place, still[1], frame.wind.w), still[2] + sway(thing, shape, c.place, still[2], frame.wind.w));
  let motion = on_screen(now * i.at, frame.still) - on_screen(before * i.at, frame.before);
  let own = 0.86 + 0.28 * chance(thing.own + 77u);
  let shade = color.rgb * tint.rgb * mix(1.0, own, tint.a);
  return Seen(shade, detail.w, n, face, max(detail.z * m.z, 0.04), select(0.0, 0.8, (flags & 2u) != 0u), motion);
}

fn land_seen(place: vec3f, p: vec2f, eye_way: vec3f) -> Seen {
  let far = distance(place, frame.eye.xyz);
  let base = land_normal(place.xz, max(frame.land.z / frame.land.w, far * 0.002));
  // Where the next pixels meet the plane of the land.
  let q = (p * vec2f(0.5, -0.5) + 0.5);
  let to_x = world_at(q + vec2f(frame.size.z, 0.0), 0.5) - frame.eye.xyz;
  let to_y = world_at(q + vec2f(0.0, frame.size.w), 0.5) - frame.eye.xyz;
  let high = dot(place - frame.eye.xyz, base);
  let x = frame.eye.xyz + to_x * high / min(dot(to_x, base), -1.0e-6) - place;
  let y = frame.eye.xyz + to_y * high / min(dot(to_y, base), -1.0e-6) - place;
  let most = far * 0.06;
  let dx = clamp(x.xz, vec2f(-most), vec2f(most));
  let dy = clamp(y.xz, vec2f(-most), vec2f(most));
  let level = log2(max(max(length(dx), length(dy)) * 1024.0 / 3.0, 1.0));
  let much = mix_at(place.xz, level).much;
  var color = vec3f(0.0);
  var bump = vec2f(0.0);
  var rough = 0.0;
  var gaps = 0.0;
  for (var i = 0; i < 8; i++) {
    if (much[i] <= 0.0) { continue; }
    let m = materials[i * 2];
    let uv = place.xz / m.z;
    let c = textureSampleGrad(colors, repeated, uv, i, dx / m.z, dy / m.z);
    let d = textureSampleGrad(details, repeated, uv, i, dx / m.z, dy / m.z);
    color += c.rgb * materials[i * 2 + 1].rgb * much[i];
    bump += (d.xy * 2.0 - 1.0) * much[i];
    rough += d.z * much[i];
    gaps += d.w * much[i];
  }
  // Large patches, so that the pictures do not show that they repeat.
  color *= 0.7 + 0.6 * fbm2(place.xz * 0.23, 3);
  let along = normalize(vec3f(1.0, 0.0, 0.0) - base * base.x);
  let up = normalize(cross(along, base));
  let n = bumped(base, along, -up, vec2f(bump.x, -bump.y));
  return Seen(color, gaps, n, base, rough, 0.0, on_screen(place, frame.still) - on_screen(place, frame.before));
}

@compute @workgroup_size(8, 8)
fn resolve(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2u(frame.size.xy);
  if (id.x >= size.x || id.y >= size.y) { return; }
  let depth = textureLoad(depths, id.xy, 0);
  if (depth <= 0.0) {
    // The sky moves only when the camera turns.
    let uv = (vec2f(id.xy) + 0.5) * frame.size.zw;
    let far = world_at(uv, 1.0e-6) - frame.eye.xyz;
    let q = frame.before * vec4f(frame.eye_before.xyz + far, 1.0);
    let r = frame.still * vec4f(frame.eye.xyz + far, 1.0);
    let motion = vec2f(r.x, -r.y) / r.w * 0.5 - vec2f(q.x, -q.y) / q.w * 0.5;
    textureStore(pixels, id.xy, vec4u(0u, 0u, 0u, pack2x16float(motion * 64.0)));
    return;
  }
  let uv = (vec2f(id.xy) + 0.5) * frame.size.zw;
  let p = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
  let place = world_at(uv, depth);
  let eye_way = normalize(frame.eye.xyz - place);
  let number = textureLoad(numbers, id.xy, 0).x;
  if ((number & LAND) != 0u) { textureStore(pixels, id.xy, pack(land_seen(place, p, eye_way))); }
  else { textureStore(pixels, id.xy, pack(thing_at(number, p, eye_way))); }
}
