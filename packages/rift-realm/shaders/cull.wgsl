// Finds what a view can see: first the things, with the form that each needs, and then the clusters of those forms. The
// triangles of the clusters go into one index buffer, so a step is drawn with two calls.
//
// The camera has two steps, so that it does not draw what stands behind other things. The first draws the clusters that
// nothing hid one frame before. far.wgsl then makes a picture of how far one can see, and the second step draws the others
// that this picture does not hide.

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
// 0 to 4 draw what is solid, 5 to 9 what has holes, 10 to 12 start the search for clusters, then the number of the clusters
// to try and of those that are seen. 16 to 25 draw the second step. 30 is how much coarser the forms are than they should be,
// and 31 the corners that all the draws asked for.
@group(1) @binding(4) var<storage, read_write> counts: array<atomic<u32>, 32>;
@group(1) @binding(5) var<storage, read_write> made: array<atomic<u32>, 4>;
@group(1) @binding(6) var<storage, read_write> hidden: array<f32>;

const MOST_TRIED = 1048576u;
const MOST_SEEN = 393216u;
// The corners of triangles that fit. Those of what is solid fill the room from its start, and those of what has holes from its end.
const MOST_CORNERS = 50331648u;
const DONE = 0xffffffffu;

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

// A ball around all places to which the wind can move what is in `ball`.
fn ball_of(thing: Thing, shape: Shape, ball: vec4f) -> vec4f { return vec4f(moved(thing, ball.xyz), ball.w * size_of(thing) + sway_most(thing, shape)); }

// Whether the picture of far.wgsl hides a ball. `clip` is the camera of that picture.
fn is_hidden(ball: vec4f, clip: mat4x4f) -> bool {
  var low = vec2f(1.0e9);
  var high = vec2f(-1.0e9);
  var near = 0.0;
  for (var i = 0u; i < 8u; i++) {
    let corner = ball.xyz + (vec3f(vec3u(i & 1u, (i >> 1u) & 1u, i >> 2u)) * 2.0 - 1.0) * ball.w;
    let p = clip * vec4f(corner, 1.0);
    if (p.w <= frame.how.y) { return false; }
    let at = p.xy / p.w * vec2f(0.5, -0.5) + 0.5;
    low = min(low, at);
    high = max(high, at);
    near = max(near, p.z / p.w);
  }
  if (any(high <= vec2f(0.0)) || any(low >= vec2f(1.0))) { return false; }
  low = clamp(low, vec2f(0.0), vec2f(1.0));
  high = clamp(high, vec2f(0.0), vec2f(1.0));
  let wide = (high - low) * vec2f(hidden_size(0u));
  let level = min(u32(ceil(log2(max(max(wide.x, wide.y) * 0.5, 1.0)))), HIDDEN_LEVELS - 1u);
  let size = hidden_size(level);
  let from = min(vec2u(low * vec2f(size)), size - 1u);
  let to = min(vec2u(high * vec2f(size)), size - 1u);
  let start = hidden_start(level);
  var far = 1.0;
  for (var y = from.y; y <= to.y; y++) {
    for (var x = from.x; x <= to.x; x++) { far = min(far, hidden[start + y * size.x + x]); }
  }
  return near < far;
}

@compute @workgroup_size(1)
fn start() {
  // When the buffers get full, the forms get coarser, before clusters are lost: in larger steps the more is asked for,
  // because a shadow map is drawn only in some frames.
  // A triangle with holes takes longer to draw, so it counts for more.
  let holed = atomicLoad(&counts[5]) + atomicLoad(&counts[21]);
  let most = (f32(atomicLoad(&counts[31])) + f32(holed) * 0.8) / f32(MOST_CORNERS);
  let clusters_most = max(f32(atomicLoad(&counts[13])) / f32(MOST_TRIED), f32(atomicLoad(&counts[14])) / f32(MOST_SEEN));
  // The shadow maps after the nearest one, whose pixels are 9 mm, show less and get half the room.
  let full = max(most, clusters_most) * select(1.0, 2.0, view.how.z > 0.02);
  var coarser = max(bitcast<f32>(atomicLoad(&counts[30])), 1.0);
  if (full > 0.85) { coarser = min(coarser * clamp(sqrt(full / 0.75), 1.07, 2.0), 16.0); } else if (full < 0.65) { coarser = max(coarser * 0.98, 1.0); }
  atomicStore(&counts[30], bitcast<u32>(coarser));
  for (var i = 0; i < 30; i++) { atomicStore(&counts[i], 0u); }
  atomicStore(&counts[1], 1u);
  atomicStore(&counts[6], 1u);
  atomicStore(&counts[31], 0u);
}

@compute @workgroup_size(64)
fn cull_things(@builtin(global_invocation_id) id: vec3u) {
  let i = id.x;
  if (i >= u32(view.how.w) + atomicLoad(&made[0])) { return; }
  let thing = thing_of(i);
  // A bird is too small and too far for its shadow to show.
  if (is_bird(thing) && view.how.z > 0.0) { return; }
  let shape = shape_of(thing.shape);
  let ball = ball_of(thing, shape, shape.ball);
  if (!in_view(ball)) { return; }
  let away = max(distance(ball.xyz, view.eye.xyz) - ball.w, 0.05);
  // A tree of world.wgsl that stands for smaller ones is there only from some way on, to twice as far.
  let ends = abs(thing.far) * (0.75 + 0.5 * chance(thing.own));
  if (thing.far > 0.0 && away > ends) { return; }
  if (thing.far < 0.0 && (away < ends || away > ends * 2.0)) { return; }
  let pixels = view.eye.w / away;
  if (ball.w * pixels < view.how.y) { return; }
  if (view.how.z > 0.0 && ball.w < view.how.z * 4.0) { return; }
  let size = size_of(thing);
  let allowed = max(view.how.x / pixels, view.how.z * 1.2) * bitcast<f32>(atomicLoad(&counts[30]));
  for (var part = 0u; part < shape.parts; part++) {
    var form = shape.first_form + part * shape.forms;
    let last = form + shape.forms - 1u;
    while (form < last && forms[form + 1u].z * size <= allowed) { form++; }
    let count = u32(forms[form].y);
    let at = atomicAdd(&counts[13], count);
    // The search looks at each entry below the limit, so those that fit are filled.
    for (var k = 0u; k < count && at + k < MOST_TRIED; k++) { tried[at + k] = vec2u(i, shape.first_cluster + u32(forms[form].x) + k); }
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
  let shape = shape_of(thing.shape);
  let cluster = cluster_of(shape, one.y);
  let ball = ball_of(thing, shape, cluster.ball);
  let camera = view.how.z <= 0.0;
  if (cluster.triangles == 0u || !in_view(ball)) {
    if (camera) { tried[id.x].y = DONE; }
    return;
  }
  if (camera) {
    if (is_hidden(ball, frame.before)) { return; }
    tried[id.x].y = DONE;
  }
  add(one, cluster, ball, 0u);
}

// Says where the draws of what has holes start, which is known when all their triangles are there.
@compute @workgroup_size(1)
fn end_draws() {
  let first = MOST_CORNERS - atomicLoad(&counts[5]);
  atomicStore(&counts[7], first);
  atomicStore(&counts[23], first - atomicLoad(&counts[21]));
}

// The draw of the second step of what is solid starts where that of the first ends.
@compute @workgroup_size(1)
fn ready_again() {
  atomicStore(&counts[17], 1u);
  atomicStore(&counts[18], atomicLoad(&counts[0]));
  atomicStore(&counts[22], 1u);
}

@compute @workgroup_size(64)
fn cull_again(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= min(atomicLoad(&counts[13]), MOST_TRIED)) { return; }
  let one = tried[id.x];
  if (one.y == DONE) { return; }
  let thing = thing_of(one.x);
  let shape = shape_of(thing.shape);
  let cluster = cluster_of(shape, one.y);
  let ball = ball_of(thing, shape, cluster.ball);
  if (!is_hidden(ball, view.clip)) { add(one, cluster, ball, 16u); }
}

// Puts the triangles of a cluster into the draws that start at `draws`.
fn add(one: vec2u, cluster: Cluster, ball: vec4f, draws: u32) {
  let number = atomicAdd(&counts[14], 1u);
  if (number >= MOST_SEEN) { return; }
  // A skin has holes where a pixel is smaller than they are: see `is_hole` in draw.wgsl.
  // The nearest depth in the ball decides, because `holed` there takes the depth of each corner.
  let pixel = select(view.how.z, ((view.clip * vec4f(ball.xyz, 1.0)).w - ball.w) / view.eye.w, view.how.z <= 0.0);
  let holes = select(u32(materials[cluster.material * 2u].y) & 1u, select(0u, 1u, pixel < SKIN_HOLES), cluster.canopy);
  let count = cluster.triangles * 3u;
  // A cluster gets its place only when there is room for it, so the two ends never meet.
  if (atomicAdd(&counts[31], count) + count > MOST_CORNERS) { return; }
  let before = select(0u, atomicLoad(&counts[holes * 5u]), draws > 0u);
  let at = before + atomicAdd(&counts[draws + holes * 5u], count);
  seen[number] = one;
  var to = select(at, MOST_CORNERS - at - count, holes == 1u);
  for (var t = 0u; t < cluster.triangles; t++) {
    let three = triangles[cluster.first_triangle + t];
    index[to] = (number << 8u) | (three & 255u);
    index[to + 1u] = (number << 8u) | ((three >> 8u) & 255u);
    index[to + 2u] = (number << 8u) | ((three >> 16u) & 255u);
    to += 3u;
  }
}
