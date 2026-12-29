// Puts plants and stones on the land around the camera. Each kind has a grid, and what stands in a cell depends only on the
// cell, so it is there again when the camera comes back.

struct Kind {
  // The first shape, how many there are, the metres of a cell, and how far the kind can be seen.
  shapes: vec4f,
  // The smallest and the largest size, how much it bends, and the steepest land, as the y of its normal.
  sizes: vec4f,
  // How many of the cells have one on each material of the land.
  on: array<vec4f, 2>,
  // The metres of a clump, how much clumps count, how much it leans with the land, and how deep it stands in it.
  clump: vec4f,
}

@group(1) @binding(0) var<uniform> kind: Kind;
@group(1) @binding(1) var<storage, read_write> grown: array<vec4f>;
@group(1) @binding(2) var<storage, read_write> made: array<atomic<u32>, 4>;

const MOST_GROWN = 393216u;

@compute @workgroup_size(1)
fn clear_land() { atomicStore(&made[0], 0u); }

@compute @workgroup_size(8, 8)
fn grow(@builtin(global_invocation_id) id: vec3u) {
  let cell = kind.shapes.z;
  let far = kind.shapes.w;
  let side = i32(ceil(far / cell));
  if (any(vec2i(id.xy) >= vec2i(side * 2))) { return; }
  let c = vec2i(floor(frame.eye.xz / cell)) + vec2i(id.xy) - side;
  let own = hash1(hash2(c) + u32(kind.shapes.x) * 7919u);
  let p = (vec2f(c) + vec2f(chance(own + 1u), chance(own + 2u))) * cell;
  let away = distance(p, frame.eye.xz);
  if (away > far) { return; }
  let uv = (p - frame.land.xy) / frame.land.z;
  if (any(uv < vec2f(0.002)) || any(uv > vec2f(0.998))) { return; }
  let a = textureSampleLevel(land_cover, smooth_edge, uv, 0, 0.0);
  let b = textureSampleLevel(land_cover, smooth_edge, uv, 1, 0.0);
  var much = dot(a, kind.on[0]) + dot(b, kind.on[1]);
  let clump = smoothstep(0.35, 0.65, fbm2(p / kind.clump.x + kind.shapes.x * 13.7, 3));
  much *= mix(1.0, clump * 1.6, kind.clump.y);
  if (chance(own + 3u) >= much) { return; }
  let n = land_normal(p, 0.4);
  if (n.y < kind.sizes.w) { return; }
  let edge = clamp((far - away) / (far * 0.25) - chance(own + 4u) * 0.6, 0.0, 1.0);
  if (edge <= 0.0) { return; }
  let size = mix(kind.sizes.x, kind.sizes.y, chance(own + 5u)) * (0.4 + 0.6 * edge) * mix(1.0, 0.55 + 0.6 * clump, kind.clump.y);
  let turn = chance(own + 6u) * 2.0 * PI;
  let up = normalize(mix(vec3f(0.0, 1.0, 0.0), n, kind.clump.z) + vec3f(chance(own + 7u) - 0.5, 0.0, chance(own + 8u) - 0.5) * 0.2);
  let along = normalize(cross(up, vec3f(cos(turn), 0.0, sin(turn))));
  let across = cross(along, up);
  let x = along * size;
  let y = up * size;
  let z = across * size;
  let shape = u32(kind.shapes.x) + min(u32(chance(own + 9u) * kind.shapes.y), u32(kind.shapes.y) - 1u);
  let level = log2(max(cell, 0.05) * 1024.0 / 3.0);
  let at = vec3f(p.x, land_at(p) + bump_at(p, min(level, 6.0)) - kind.clump.w * size, p.y);
  let i = atomicAdd(&made[0], 1u);
  if (i >= MOST_GROWN) {
    atomicSub(&made[0], 1u);
    return;
  }
  let k = (u32(frame.how.x) + i) * 4u;
  grown[k] = vec4f(x.x, y.x, z.x, at.x);
  grown[k + 1u] = vec4f(x.y, y.y, z.y, at.y);
  grown[k + 2u] = vec4f(x.z, y.z, z.z, at.z);
  grown[k + 3u] = vec4f(f32(shape), f32(own & 65535u), kind.sizes.z, 0.0);
}
