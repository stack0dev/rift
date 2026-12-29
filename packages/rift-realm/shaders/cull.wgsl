// Finds what a view can see: first the things, with the form that each needs, and then the clusters of those forms. The
// triangles of the clusters go into one index buffer, so the view is drawn with two calls.

struct View {
  clip: mat4x4f,
  // The camera of the picture, and the pixels of a metre at one metre from it.
  eye: vec4f,
  // The largest error of a form and the smallest size of a thing, in pixels, then the size of a pixel of a shadow map in
  // metres or 0, and the number of the things.
  how: vec4f,
}

@group(1) @binding(0) var<uniform> view: View;
@group(1) @binding(1) var<storage, read_write> tried: array<vec2u>;
@group(1) @binding(2) var<storage, read_write> seen: array<vec2u>;
@group(1) @binding(3) var<storage, read_write> index: array<u32>;
// 0 to 4 draw what is solid, 5 to 9 what has holes, 10 to 12 start the second step, then the number of the clusters to try
// and of those that are seen.
@group(1) @binding(4) var<storage, read_write> counts: array<atomic<u32>, 32>;
@group(1) @binding(5) var<storage, read_write> made: array<atomic<u32>, 4>;

const MOST_TRIED = 1048576u;
const MOST_SEEN = 393216u;
const HALF = 25165824u;

fn in_view(ball: vec4f) -> bool {
  let m = transpose(view.clip);
  for (var i = 0; i < 4; i++) {
    let row = m[i / 2];
    let plane = m[3] + select(-row, row, i % 2 == 0);
    if (dot(plane.xyz, ball.xyz) + plane.w < -ball.w * length(plane.xyz)) { return false; }
  }
  // A shadow map also has what is between the sun and its box. A camera sees nothing behind it.
  let deep = select(m[3], m[3] - m[2], view.how.z > 0.0);
  return dot(deep.xyz, ball.xyz) + deep.w >= -ball.w * length(deep.xyz);
}

fn ball_of(thing: Thing, ball: vec4f) -> vec4f { return vec4f(moved(thing, ball.xyz), ball.w * size_of(thing)); }

@compute @workgroup_size(1)
fn start() {
  for (var i = 0; i < 32; i++) { atomicStore(&counts[i], 0u); }
  atomicStore(&counts[1], 1u);
  atomicStore(&counts[6], 1u);
  atomicStore(&counts[7], HALF);
}

@compute @workgroup_size(64)
fn cull_things(@builtin(global_invocation_id) id: vec3u) {
  let i = id.x;
  if (i >= u32(view.how.w) + atomicLoad(&made[0])) { return; }
  let thing = thing_of(i);
  let shape = shape_of(thing.shape);
  let ball = ball_of(thing, shape.ball);
  if (!in_view(ball)) { return; }
  let away = max(distance(ball.xyz, view.eye.xyz) - ball.w, 0.05);
  if (thing.far > 0.0 && away > thing.far * (0.75 + 0.5 * chance(thing.own))) { return; }
  let pixels = view.eye.w / away;
  if (ball.w * pixels < view.how.y) { return; }
  if (view.how.z > 0.0 && ball.w < view.how.z * 4.0) { return; }
  let size = size_of(thing);
  let allowed = max(view.how.x / pixels, view.how.z * 2.5);
  for (var part = 0u; part < shape.parts; part++) {
    var form = shape.first_form + part * shape.forms;
    let last = form + shape.forms - 1u;
    while (form < last && forms[form + 1u].z * size <= allowed) { form++; }
    let count = u32(forms[form].y);
    let at = atomicAdd(&counts[13], count);
    if (at + count > MOST_TRIED) { return; }
    for (var k = 0u; k < count; k++) { tried[at + k] = vec2u(i, shape.first_cluster + u32(forms[form].x) + k); }
  }
}

@compute @workgroup_size(1)
fn ready() {
  atomicStore(&counts[10], (min(atomicLoad(&counts[13]), MOST_TRIED) + 63u) / 64u);
  atomicStore(&counts[11], 1u);
  atomicStore(&counts[12], 1u);
}

@compute @workgroup_size(64)
fn cull_clusters(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= min(atomicLoad(&counts[13]), MOST_TRIED)) { return; }
  let one = tried[id.x];
  let thing = thing_of(one.x);
  let cluster = cluster_of(shape_of(thing.shape), one.y);
  if (cluster.triangles == 0u) { return; }
  var ball = ball_of(thing, cluster.ball);
  ball.w += thing.bend * 0.3;
  if (!in_view(ball)) { return; }
  let number = atomicAdd(&counts[14], 1u);
  if (number >= MOST_SEEN) { return; }
  let holes = u32(materials[cluster.material * 2u].y) & 1u;
  let count = cluster.triangles * 3u;
  let at = atomicAdd(&counts[holes * 5u], count);
  if (at + count > HALF) {
    atomicSub(&counts[holes * 5u], count);
    return;
  }
  seen[number] = one;
  var to = at + holes * HALF;
  for (var t = 0u; t < cluster.triangles; t++) {
    let three = triangles[cluster.first_triangle + t];
    index[to] = (number << 8u) | (three & 255u);
    index[to + 1u] = (number << 8u) | ((three >> 8u) & 255u);
    index[to + 2u] = (number << 8u) | ((three >> 16u) & 255u);
    to += 3u;
  }
}
