// Moves the corners of people as their bones do, for this frame and for the one before, and puts each person where they stand.
// The rest of the renderer then finds a person as it finds a stone.

struct Person {
  // The first corner in rest, how many there are, where they go, and the number of the thing.
  corners: vec4u,
  // The number of the shape, where the joints and weights start, and where the matrices of this frame and of the one before do.
  bones: vec4u,
  // The rows of where the person stands now and stood in the frame before. y is above the land.
  now: mat3x4f,
  last: mat3x4f,
  // The hip, the knee, the ankle, and the toes of each leg, with how thick it is there, in both frames.
  legs: array<vec4f, 8>,
  legs_last: array<vec4f, 8>,
  // The same in rest, which is how the cloth fell. They turn with the root of the pose, so each frame has its own.
  legs_rest: array<vec4f, 8>,
  legs_rest_last: array<vec4f, 8>,
}

@group(1) @binding(0) var<storage, read> people: array<Person>;
@group(1) @binding(1) var<storage, read_write> bodies: array<u32>;
@group(1) @binding(2) var<storage, read_write> placed: array<vec4f>;
// Four joints and four weights of 8 bits for each corner, and three rows for each joint. The weights add to 255, or to 254 for
// cloth that hangs free around the legs.
@group(1) @binding(3) var<storage, read> skin: array<vec2u>;
@group(1) @binding(4) var<storage, read> matrices: array<vec4f>;
// The corners that a view can ask for: the first group of 64 that moves them, the person, the first corner, and how many. The
// row before them has how many rows there are.
@group(1) @binding(5) var<storage, read> rows: array<vec4u>;

fn hangs(i: u32) -> bool {
  let w = skin[i].y;
  return (w & 255u) + ((w >> 8u) & 255u) + ((w >> 16u) & 255u) + (w >> 24u) == 254u;
}

fn largest(a: f32, b: f32) -> f32 {
  // Round where the two are alike (Quilez).
  let k = 0.05;
  let h = max(k - abs(a - b), 0.0) / k;
  return max(a, b) + h * h * k * 0.25;
}

// How far a leg reaches from `middle` in the direction `out` at a height.
fn reach(a: vec4f, b: vec4f, c: vec4f, d: vec4f, high: f32, middle: vec2f, out: vec2f) -> f32 {
  var sum = 0.0;
  // Cloth lies over a knee as a round line, and hangs down from it more than it follows the lower leg.
  for (var k = -2; k <= 2; k++) {
    let y = high + f32(k) * 0.07;
    let part = clamp((a.y - y) / max(a.y - b.y, 0.05), 0.0, 1.0);
    let low = clamp((b.y - y) / max(b.y - c.y, 0.05), 0.0, 1.0);
    let at = mix(mix(a, b, part), c, low);
    let shin = max(dot(at.xz - middle, out), mix(-10.0, dot(b.xz - middle, out) - 0.03, smoothstep(0.0, 0.2, low))) + at.w;
    let toes = dot(d.xz - middle, out) + d.w;
    sum += mix(shin, max(shin, toes), smoothstep(0.4, 0.9, low));
  }
  return sum * 0.2;
}

// How far both legs reach at a height. The cloth lies around them at once, as one closed line without dents.
fn reach_of_both(legs: array<vec4f, 8>, high: f32, out: vec2f) -> f32 {
  let middle = (legs[0].xz + legs[4].xz) * 0.5;
  return largest(reach(legs[0], legs[1], legs[2], legs[3], high, middle, out), reach(legs[4], legs[5], legs[6], legs[7], high, middle, out));
}

// Where cloth is that hangs at `p`. A leg that comes out moves the cloth before it with all its folds, and cloth falls back
// only a part of the way after a leg that goes in. What the belt holds stays.
fn draped(p: vec3f, legs: array<vec4f, 8>, legs_rest: array<vec4f, 8>) -> vec3f {
  let middle = (legs[0].xz + legs[4].xz) * 0.5;
  let away = p.xz - middle;
  let far = max(length(away), 0.0001);
  let out = away / far;
  let most = reach_of_both(legs, p.y, out);
  let rest = reach_of_both(legs_rest, p.y + legs_rest[0].y - legs[0].y, out);
  let more = most - rest;
  // Where a leg pushes, what lay over other cloth still does.
  let over = far - rest;
  let least = most + 0.006 + 0.7 * clamp(over, 0.0, 0.1) + 0.4 * max(over - 0.1, 0.0) + 0.3 * min(over, 0.0);
  let free = smoothstep(0.14, 0.03, p.y - (legs[0].y + legs[4].y) * 0.5);
  let at = middle + out * mix(far, largest(far + max(more, more * 0.3), least), free);
  return vec3f(at.x, p.y, at.y);
}

// Which way cloth at `p` that looked to `n` looks once it is draped.
fn draped_normal(p: vec3f, n: vec3f, legs: array<vec4f, 8>, legs_rest: array<vec4f, 8>) -> vec3f {
  let step = 0.01;
  let along = normalize(cross(n, select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.9)));
  let up = cross(n, along);
  return cross(draped(p + along * step, legs, legs_rest) - draped(p - along * step, legs, legs_rest), draped(p + up * step, legs, legs_rest) - draped(p - up * step, legs, legs_rest));
}

fn matrix_of(first: u32, i: u32) -> mat3x4f {
  let joints = unpack4x8unorm(skin[i].x) * 255.0;
  let weights = unpack4x8unorm(skin[i].y);
  var sum = mat3x4f();
  for (var k = 0; k < 4; k++) {
    let j = (first + u32(joints[k] + 0.5)) * 3u;
    sum += mat3x4f(matrices[j], matrices[j + 1u], matrices[j + 2u]) * weights[k];
  }
  return sum * (1.0 / (weights.x + weights.y + weights.z + weights.w));
}

fn on_land(rows: mat3x4f) -> mat3x4f {
  var out = rows;
  out[1].w += land_at(vec2f(rows[0].w, rows[2].w));
  return out;
}

// `facing` in bake.rift, with the bend that was there.
fn packed(n: vec3f, bend: u32) -> u32 {
  let v = vec2u((clamp(to_octahedral(n), vec2f(-1.0), vec2f(1.0)) * 0.5 + 0.5) * 4095.0 + 0.5);
  let both = (v.x << 12u) | v.y;
  return ((both >> 23u) << 31u) | (bend & 0x7f800000u) | (both & 8388607u);
}

@compute @workgroup_size(64)
fn pose(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) k: u32) {
  // The last row that starts at this group or before it.
  let at = group.y * 256u + group.x;
  var low = 1u;
  var high = rows[0].x;
  while (low < high) {
    let middle = (low + high + 1u) / 2u;
    if (rows[middle].x <= at) { low = middle; } else { high = middle - 1u; }
  }
  let row = rows[low];
  let past = (at - row.x) * 64u + k;
  if (past >= row.w) { return; }
  let i = row.z + past;
  let own = people[row.y];
  let now = on_land(own.now);
  if (past == 0u) {
    let to = own.corners.w * 4u;
    placed[to] = now[0];
    placed[to + 1u] = now[1];
    placed[to + 2u] = now[2];
    placed[to + 3u] = vec4f(f32(own.bones.x), f32(own.corners.w), 0.0, 0.0);
  }
  let from = (own.corners.x + i) * 6u;
  let to = (own.corners.z + i) * 6u;
  let place = vec4f(bitcast<f32>(bodies[from]), bitcast<f32>(bodies[from + 1u]), bitcast<f32>(bodies[from + 2u]), 1.0);
  let bits = bodies[from + 3u];
  let both = ((bits >> 31u) << 23u) | (bits & 8388607u);
  let normal = octahedral(vec2f(f32(both >> 12u), f32(both & 4095u)) / 4095.0 * 2.0 - 1.0);
  let m = matrix_of(own.bones.z, own.bones.y + i);
  let free = hangs(own.bones.y + i);
  var p = place * m;
  var looks = normalize(vec4f(normal, 0.0) * m);
  if (free) {
    looks = normalize(draped_normal(p, looks, own.legs, own.legs_rest));
    p = draped(p, own.legs, own.legs_rest);
  }
  bodies[to] = bitcast<u32>(p.x);
  bodies[to + 1u] = bitcast<u32>(p.y);
  bodies[to + 2u] = bitcast<u32>(p.z);
  bodies[to + 3u] = packed(looks, bits);
  bodies[to + 4u] = bodies[from + 4u];
  bodies[to + 5u] = bodies[from + 5u];
  // Where the corner was, seen from where the person stands now, which only turned and moved.
  let last = on_land(own.last);
  var there = place * matrix_of(own.bones.w, own.bones.y + i);
  if (free) { there = draped(there, own.legs_last, own.legs_rest_last); }
  let was = vec4f(there, 1.0) * last - vec3f(now[0].w, now[1].w, now[2].w);
  let q = mat3x3f(now[0].xyz, now[1].xyz, now[2].xyz) * was;
  let old = to + own.corners.y * 6u;
  bodies[old] = bitcast<u32>(q.x);
  bodies[old + 1u] = bitcast<u32>(q.y);
  bodies[old + 2u] = bitcast<u32>(q.z);
  bodies[old + 3u] = bodies[to + 3u];
}
