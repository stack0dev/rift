// Makes the picture of what hides things: for each square of the screen how far the farthest point in it is. Each level has
// half the squares of the one before. Depths go down with the distance, so the farthest is the smallest.

@group(1) @binding(0) var depths: texture_depth_2d;
@group(1) @binding(1) var<storage, read_write> hidden: array<f32>;
// The level to make.
@group(1) @binding(2) var<uniform> level: vec4f;

@compute @workgroup_size(8, 8)
fn from_depth(@builtin(global_invocation_id) id: vec3u) {
  let size = vec2f(textureDimensions(depths));
  let wide = vec2f(hidden_size(0u));
  let from = vec2i(floor(vec2f(id.xy) / wide * size));
  let to = min(vec2i(ceil(vec2f(id.xy + 1u) / wide * size)), vec2i(size));
  var far = 1.0;
  for (var y = from.y; y < to.y; y++) {
    for (var x = from.x; x < to.x; x++) { far = min(far, textureLoad(depths, vec2i(x, y), 0)); }
  }
  hidden[hidden_start(0u) + id.y * u32(wide.x) + id.x] = far;
}

@compute @workgroup_size(8, 8)
fn from_level(@builtin(global_invocation_id) id: vec3u) {
  let l = u32(level.x);
  let wide = hidden_size(l);
  if (any(id.xy >= wide)) { return; }
  let below = hidden_size(l - 1u);
  let start = hidden_start(l - 1u);
  let a = min(id.xy * 2u, below - 1u);
  let b = min(id.xy * 2u + 1u, below - 1u);
  let far = min(min(hidden[start + a.y * below.x + a.x], hidden[start + a.y * below.x + b.x]), min(hidden[start + b.y * below.x + a.x], hidden[start + b.y * below.x + b.x]));
  hidden[hidden_start(l) + id.y * wide.x + id.x] = far;
}
