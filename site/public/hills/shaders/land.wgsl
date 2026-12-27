// The land: square tiles that are finer near the camera. The world has their colours, and the loose things and the grass
// on them.

// For the land: x, z, the side, and the distance at which the tile has gone over into the next coarser one. After those
// tiles are the blocks of the grids of loose things and grass.
@group(1) @binding(1) var<storage, read> tiles: array<vec4f>;

const PARTS = 16.0;

struct Ground {
  @builtin(position) at: vec4f,
  @location(0) place: vec3f,
}

@vertex
fn land_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Ground {
  let tile = tiles[k];
  let cell = vec2f(f32(i % 17u), f32(i / 17u));
  let part = tile.z / PARTS;
  let far = distance(tile.xy + cell * part, frame.eye.xz);
  // Every second corner goes to its neighbour, so that the tile fits the coarser one next to it.
  let t = saturate((far / tile.w - 0.84) / 0.15);
  let p = tile.xy + (cell - fract(cell * 0.5) * 2.0 * t) * part;
  let place = vec3f(p.x, land_height(p), p.y);
  return Ground(frame.view * vec4f(place, 1.0), place);
}

// --- Loose things and grass, which stand around the camera ---

struct Bit {
  @builtin(position) at: vec4f,
  @location(0) place: vec3f,
  @location(1) normal: vec3f,
  @location(2) @interpolate(flat) kind: vec4f,
  @location(3) own: vec3f,
}

const BALL = array<vec3f, 12>(
  vec3f(-0.526, 0.851, 0.0), vec3f(0.526, 0.851, 0.0), vec3f(-0.526, -0.851, 0.0), vec3f(0.526, -0.851, 0.0),
  vec3f(0.0, -0.526, 0.851), vec3f(0.0, 0.526, 0.851), vec3f(0.0, -0.526, -0.851), vec3f(0.0, 0.526, -0.851),
  vec3f(0.851, 0.0, -0.526), vec3f(0.851, 0.0, 0.526), vec3f(-0.851, 0.0, -0.526), vec3f(-0.851, 0.0, 0.526));
const SIDES = array<u32, 60>(
  0, 11, 5, 0, 5, 1, 0, 1, 7, 0, 7, 10, 0, 10, 11, 1, 5, 9, 5, 11, 4, 11, 10, 2, 10, 7, 6, 7, 1, 8,
  3, 9, 4, 3, 4, 2, 3, 2, 6, 3, 6, 8, 3, 8, 9, 4, 9, 5, 2, 4, 11, 6, 2, 10, 8, 6, 7, 9, 8, 1);

/// How many cells a block of a grid has on a side, as in view.rift.
const BLOCK = 8u;

/// The block of the thing `k`: its first cell and the side of a cell. The high bits of `k` have the number of the grid.
fn block_of(k: u32) -> vec4f { return tiles[(k & 0xfffffu) / (BLOCK * BLOCK)]; }

fn size_of(k: u32) -> f32 { return block_of(k).z; }

/// The cell of a grid that has the thing `k`.
fn cell_of(k: u32) -> vec2i {
  let n = k % (BLOCK * BLOCK);
  return vec2i(block_of(k).xy) + vec2i(vec2u(n % BLOCK, n / BLOCK));
}
// The ground of the green hills: meadows, paths, the earth of the woods, rock, and far fields. And flowers and grass on it.

/// The colour of the meadow at a point. The ground and the grass on it have the same.
fn meadow(p: vec2f, wood: f32) -> vec3f {
  let broad = textureSampleLevel(skins, tiled, p / 83.0, CHANCE * 2, 1.0);
  let fine = textureSampleLevel(skins, tiled, p / 17.0, CHANCE * 2, 1.0);
  let dry = smoothstep(0.35, 0.75, broad.r + (fine.g - 0.5) * 0.6);
  let c = mix(vec3f(0.066, 0.158, 0.022), vec3f(0.172, 0.228, 0.036), dry);
  return mix(c * (0.80 + 0.45 * fine.r), vec3f(0.050, 0.098, 0.020), wood * 0.75);
}

@fragment
fn land_color(in: Ground) -> @location(0) vec4f {
  let p = in.place;
  let way = frame.eye.xyz - p;
  let far = length(way);
  let facts = land_facts(p.xz);
  let slope = facts.xy;
  let steep = length(slope);
  let step_x = dpdx(p);
  let step_y = dpdy(p);
  let dx = step_x.xz;
  let dy = step_y.xz;
  let broad = textureSampleGrad(skins, tiled, p.xz / 37.0, CHANCE * 2, dx / 37.0, dy / 37.0);
  let fine = textureSampleGrad(skins, tiled, p.xz / 5.3, CHANCE * 2, dx / 5.3, dy / 5.3);
  let mark = marks_at(p.xz);
  let q = vec2f(p.x * 0.83 + p.z * 0.56, p.z * 0.83 - p.x * 0.56);
  let qx = vec2f(dx.x * 0.83 + dx.y * 0.56, dx.y * 0.83 - dx.x * 0.56);
  let qy = vec2f(dy.x * 0.83 + dy.y * 0.56, dy.y * 0.83 - dy.x * 0.56);

  // The lawn. Two sizes of it hide that the picture repeats.
  var lawn = both(skin(LAWN, p.xz / 1.9, dx / 1.9, dy / 1.9), skin(LAWN, q / 8.7, qx / 8.7, qy / 8.7), 0.45);
  lawn.color = meadow(p.xz, mark.g) * (0.45 + 1.0 * lawn.color.g);

  // Earth with stones: on paths, around the houses, and at the lake.
  let e1 = skin(EARTH, p.xz / 2.3, dx / 2.3, dy / 2.3);
  let e2 = skin(EARTH, q / 3.1, qx / 3.1, qy / 3.1);
  var earth = both(e1, e2, smoothstep(0.4, 0.6, broad.g));
  let beach = smoothstep(0.62, 0.22, p.y + (fine.r - 0.5) * 0.5);
  earth.color *= mix(vec3f(1.12, 1.05, 0.95), vec3f(1.25, 1.35, 1.45), beach);
  // Trodden earth lies over most of the stones.
  let trodden = smoothstep(0.30, 0.62, fine.a * 0.6 + broad.b * 0.4) * (1.0 - beach);
  earth.color = mix(earth.color, vec3f(0.185, 0.128, 0.076) * (0.7 + 0.6 * lawn.height), trodden * 0.75);
  let bare = max(max(mark.r, mark.a) * 1.05 + (fine.g - 0.5) * 0.5, beach);
  var own = both(lawn, earth, over(lawn.height, earth.height, smoothstep(0.25, 0.85, bare), 0.2));

  // Under the trees lie old leaves and moss.
  let litter = saturate(mark.g * 1.2 - 0.2 + (fine.b - 0.5) * 0.9) * (1.0 - smoothstep(0.3, 0.7, bare));
  let leaves = mix(vec3f(0.115, 0.070, 0.030), vec3f(0.055, 0.095, 0.018), smoothstep(0.40, 0.58, fine.a)) * (0.5 + 0.9 * lawn.height);
  own.color = mix(own.color, leaves, litter * 0.7);

  var normal = normalize(vec3f(-slope.x - own.slope.x * 0.7, 1.0, -slope.y - own.slope.y * 0.7));
  var soft = 0.22;

  // Far away are fields with hedges between them, woods, and on the mountains heather and rock.
  let beyond = smoothstep(190.0, 260.0, max(abs(p.x), abs(p.z)));
  if (beyond > 0.0) {
    let bent = p.xz + (textureSampleLevel(skins, tiled, p.xz / 700.0, CHANCE * 2, 0.0).rg - 0.5) * 130.0;
    let cell = bent / vec2f(96.0, 128.0);
    let i = vec2i(floor(cell));
    var first = 9.0;
    var second = 9.0;
    var lot = vec3f(0.0);
    for (var k = 0; k < 9; k++) {
      let c = i + vec2i(k % 3 - 1, k / 3 - 1);
      let r = chance2(c, 811);
      let w = cell - vec2f(c) - 0.2 - 0.6 * r.xy;
      let d = max(abs(w.x), abs(w.y)) * 0.6 + 0.4 * (abs(w.x) + abs(w.y));
      if (d < first) { second = first; first = d; lot = chance2(c, 812); } else if (d < second) { second = d; }
    }
    let low = smoothstep(150.0, 70.0, p.y) * smoothstep(0.75, 0.4, steep);
    let field = mix(mix(vec3f(0.070, 0.165, 0.024), vec3f(0.150, 0.225, 0.040), lot.x), vec3f(0.27, 0.25, 0.07), step(0.86, lot.y));
    own.color = mix(own.color, field * (0.75 + 0.5 * broad.r), beyond * low * 0.85);
    let trees = textureSampleGrad(skins, tiled, p.xz / 90.0, CHANCE * 2, dx / 90.0, dy / 90.0);
    let w = textureSampleLevel(skins, tiled, p.xz / 830.0, CHANCE * 2, 0.0);
    let hedge = smoothstep(0.075, 0.035, (second - first) + (trees.b - 0.5) * 0.05) * low * smoothstep(2.0, 5.0, p.y);
    let wood = max(hedge, smoothstep(0.54, 0.60, w.r + (trees.g - 0.5) * 0.18) * smoothstep(210.0, 120.0, p.y) * smoothstep(3.0, 7.0, p.y));
    own.color = mix(own.color, vec3f(0.026, 0.058, 0.018) * (0.4 + 1.3 * trees.b), wood * beyond * 0.94);
    let heath = smoothstep(110.0, 230.0, p.y + (w.g - 0.5) * 120.0) * beyond;
    own.color = mix(own.color, mix(vec3f(0.125, 0.115, 0.045), vec3f(0.13, 0.085, 0.10), smoothstep(0.4, 0.6, w.b)) * (0.7 + 0.6 * trees.r), heath * 0.85);
    normal = normalize(mix(normal, vec3f(-slope.x, 1.0, -slope.y), beyond * 0.5));
  }

  let cliff = smoothstep(0.80, 1.15, steep + (fine.r - 0.5) * 0.6 * smoothstep(300.0, 60.0, far) + (broad.g - 0.5) * 0.7);
  if (cliff > 0.0) {
    let flat = normalize(vec3f(-slope.x, 1.0, -slope.y));
    let rock = wrapped(ROCK, p, step_x, step_y, flat, select(4.5, 34.0, far > 420.0), 1.0);
    let t = over(lawn.height, rock.skin.height, cliff, 0.2);
    own = both(own, rock.skin, t);
    normal = normalize(mix(normal, rock.normal, t));
    soft *= 1.0 - t;
  }

  let wet = 1.0 - smoothstep(0.04, 0.26, p.y + (fine.b - 0.5) * 0.2);
  var look = looks(own.color * mix(1.0, 0.5, wet), normal, mix(own.rough, 0.25, wet * 0.8), facts.w * own.shade);
  look.soft = soft;
  look.shine = 0.03;
  let sun = sunlit(p, normalize(vec3f(-slope.x, 1.0, -slope.y)), in.at.xy);
  let c = lit(look, p, sun) + own.color * elf_light(p, 1.0);
  return vec4f(through_air(c, p), 1.0);
}

const PETAL = array<vec2f, 6>(vec2f(0.0, 0.10), vec2f(-0.42, 0.72), vec2f(0.42, 0.72), vec2f(-0.42, 0.72), vec2f(0.0, 1.0), vec2f(0.42, 0.72));

/// A flower: a stem of 6 corners, 6 petals of 6, and a middle of 6.
@vertex
fn loose_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Bit {
  let size = size_of(k);
  let cell = cell_of(k);
  let a = chance2(cell, 701);
  let b = chance2(cell, 702);
  let p = (vec2f(cell) + a.xy) * size;
  let ground = land_height(p);
  let far = distance(p, frame.eye.xz);
  let mark = marks_at(p);
  // Flowers of one colour stand together.
  let group = textureSampleLevel(skins, tiled, p / 29.0, CHANCE * 2, 0.0);
  let lot = textureSampleLevel(skins, tiled, p / 47.0 + 0.37, CHANCE * 2, 0.0);
  let there = smoothstep(0.42, 0.68, group.r) * (1.0 - mark.g * 0.7) * smoothstep(0.35, 0.1, mark.r + mark.a) + 0.06 * (1.0 - mark.r - mark.a);
  var tall = (0.17 + 0.20 * b.x) * smoothstep(21.0, 15.0, far / frame.more.x);
  if (ground < 0.7 || a.z > there) { tall = 0.0; }
  let wind = gust(p);
  let lean = vec2f(0.75, 0.3) * wind * 0.5 + (b.yz - 0.5) * 0.4;
  let top = vec3f(p.x + lean.x * tall, ground + tall, p.y + lean.y * tall);
  let kind = select(select(select(0.0, 1.0, lot.g > 0.46), 2.0, lot.g > 0.55), 3.0, mark.g > 0.5);
  let big = array<f32, 4>(0.030, 0.026, 0.034, 0.024)[i32(kind)] * (1.0 + 0.045 * far) * (0.8 + 0.5 * b.y);
  var out: Bit;
  let face = normalize(vec3f(lean.x * 0.9 + 0.25 * (b.z - 0.5), 1.0, lean.y * 0.9 - 0.25));
  let side = normalize(cross(face, vec3f(0.0, 0.0, 1.0)));
  let other = cross(side, face);
  var place = top;
  var part = 0.0;
  if (i < 6u) {
    let s = array<vec2f, 6>(vec2f(-1.0, 0.0), vec2f(1.0, 0.0), vec2f(-1.0, 1.0), vec2f(-1.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0))[i];
    place = mix(vec3f(p.x, ground - 0.02, p.y), top, s.y) + normalize(frame.right.xyz) * s.x * 0.0022 * (1.0 + 0.12 * far);
    out.own = vec3f(s.y, 0.0, 0.0);
  } else if (i < 42u) {
    let one = (i - 6u) / 6u;
    let petals = select(6.0, 5.0, kind == 1.0);
    let turn = f32(min(one, u32(petals) - 1u)) / petals * 2.0 * PI + b.x * 6.0;
    let s = PETAL[(i - 6u) % 6u];
    let out_way = side * cos(turn) + other * sin(turn);
    let cross_way = other * cos(turn) - side * sin(turn);
    let cup = select(0.18, 0.75, kind >= 1.0);
    place = top + (out_way * s.y + cross_way * s.x + face * cup * s.y * s.y) * big;
    part = 1.0;
    out.own = vec3f(s.y, 0.0, 0.0);
  } else {
    let s = SQUARE_OF[i - 42u];
    place = top + (side * s.x + other * s.y) * big * 0.27 + face * big * 0.16;
    part = 2.0;
    out.own = vec3f(1.0, 0.0, 0.0);
  }
  out.place = place;
  out.normal = face;
  out.kind = vec4f(kind, part, b.y, a.z);
  out.at = select(frame.view * vec4f(place, 1.0), vec4f(2.0, 2.0, 2.0, 1.0), tall <= 0.0);
  return out;
}

const SQUARE_OF = array<vec2f, 6>(vec2f(-1.0, 0.0), vec2f(0.0, -1.0), vec2f(1.0, 0.0), vec2f(-1.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0));

@fragment
fn loose_color(in: Bit) -> @location(0) vec4f {
  let kind = i32(in.kind.x + 0.5);
  let petals = array<vec3f, 4>(vec3f(0.82, 0.82, 0.78), vec3f(0.90, 0.62, 0.03), vec3f(0.42, 0.13, 0.52), vec3f(0.16, 0.17, 0.72));
  var color = vec3f(0.06, 0.14, 0.02);
  if (in.kind.y > 1.5) { color = vec3f(0.75, 0.45, 0.03); } else if (in.kind.y > 0.5) { color = petals[kind] * (0.65 + 0.4 * in.own.x) * (0.8 + 0.3 * in.kind.z); }
  var look = looks(color, normalize(in.normal), 0.75, 0.9);
  look.soft = 0.5;
  look.through = color * 0.7;
  let sun = sunlit(in.place, vec3f(0.0, 1.0, 0.0), in.at.xy);
  return vec4f(through_air(lit(look, in.place, sun) + color * elf_light(in.place, 1.0), in.place), 1.0);
}

/// A tuft of blades of 9 corners. The first grid has fine blades near the camera, and the second has wide ones farther away.
@vertex
fn grass_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Bit {
  let near = (k >> 20u) == 1u;
  let size = size_of(k);
  let cell = cell_of(k);
  let a = chance2(cell, select(713, 711, near));
  let blade = i32(i / 9u);
  let b = chance3(vec3i(cell, 720 + blade));
  let d = chance3(vec3i(cell, 760 + blade));
  let p = (vec2f(cell) + a.xy) * size + (b.xy - 0.5) * size * 1.25;
  let ground = land_height(p);
  let far = distance(p, frame.eye.xz);
  let mark = marks_at(p);
  let facts = land_facts(p);
  let patches = textureSampleLevel(skins, tiled, p / 11.0, CHANCE * 2, 0.0);
  // Reeds stand in the lake at its edge.
  let reed = smoothstep(0.30, 0.10, ground) * smoothstep(-0.65, -0.35, ground) * smoothstep(0.50, 0.60, patches.r);
  let bare = max(mark.r, mark.a);
  var tall = mix(0.17, 0.38, smoothstep(0.30, 0.75, patches.g)) * (0.6 + 0.8 * b.z);
  tall *= smoothstep(0.75, 0.15, bare + (d.y - 0.5) * 0.4) * smoothstep(0.30, 0.60, ground) * smoothstep(1.1, 0.7, length(facts.xy));
  tall *= mix(1.0, 0.75, mark.g);
  if (d.y < mark.g * 0.55) { tall = 0.0; }
  tall = max(tall, reed * (0.9 + 0.8 * b.z) * step(d.y, 0.45));
  let reach = far / frame.more.x;
  if (near) {
    tall *= smoothstep(17.0, 11.0, reach + 3.0 * a.z);
  } else {
    tall *= smoothstep(8.0, 14.0, far + 3.0 * a.z) * smoothstep(62.0, 40.0, reach + 9.0 * a.z) * 1.15;
  }
  let wind = gust(p);
  let turn = d.x * 6.2832;
  let flutter = 0.10 * sin(frame.eye.w * (2.6 + 1.4 * d.z) + p.x * 1.9 + p.y * 1.3) * wind;
  var lean = vec2f(cos(turn), sin(turn)) * (0.18 + 0.42 * d.y) + vec2f(0.86, 0.35) * (wind * 0.95 - 0.16 + flutter);
  // The feet of the traveller push the grass aside.
  let pushed = p - frame.body.xz;
  let step_far = length(pushed);
  lean += pushed / max(step_far, 0.05) * smoothstep(0.55, 0.12, step_far) * 1.2;
  let eye_way = normalize(p - frame.eye.xz);
  let across = normalize(vec3f(-eye_way.y, 0.0, eye_way.x) + 0.6 * vec3f(-sin(turn), 0.0, cos(turn))) * select(0.0125 + 0.00040 * far, 0.0046 + 0.00058 * far, near) * (1.0 + 0.5 * reed);
  let steps = array<vec2f, 9>(vec2f(-1.0, 0.0), vec2f(1.0, 0.0), vec2f(-0.8, 0.5), vec2f(-0.8, 0.5), vec2f(1.0, 0.0), vec2f(0.8, 0.5), vec2f(-0.8, 0.5), vec2f(0.8, 0.5), vec2f(0.0, 1.0));
  let s = steps[i % 9u];
  let bend = min(length(lean), 1.3);
  let place = vec3f(p.x, ground - 0.02, p.y) + vec3f(lean.x * s.y * s.y, s.y * (1.0 - 0.28 * bend * s.y), lean.y * s.y * s.y) * tall + across * s.x;
  var out: Bit;
  out.place = place;
  // The light on a blade is mostly that of the ground, so that a meadow looks soft.
  out.normal = normalize(vec3f(-facts.x + lean.x * 0.45, 1.0, -facts.y + lean.y * 0.45));
  out.kind = vec4f(meadow(p, mark.g), reed);
  out.own = vec3f(s.y, d.z, wind);
  out.at = select(frame.view * vec4f(place, 1.0), vec4f(2.0, 2.0, 2.0, 1.0), tall <= 0.02);
  return out;
}

@fragment
fn grass_color(in: Bit) -> @location(0) vec4f {
  let up = in.own.x;
  var c = in.kind.rgb * mix(0.60, 1.40, up) * (0.8 + 0.4 * in.own.y);
  // Some blades are old and dry.
  c = mix(c, vec3f(0.30, 0.25, 0.09), step(0.90, in.own.y) * 0.6 * up);
  c = mix(c, mix(vec3f(0.05, 0.10, 0.03), vec3f(0.22, 0.24, 0.08), up), in.kind.a);
  var look = looks(c, normalize(in.normal), 0.85, 0.45 + 0.55 * up);
  look.soft = 0.35;
  look.shine = 0.02;
  look.through = c * vec3f(1.0, 1.15, 0.35) * up;
  let sun = sunlit(in.place, vec3f(0.0, 1.0, 0.0), in.at.xy) * mix(0.65, 1.0, up);
  return vec4f(through_air(lit(look, in.place, sun) + c * elf_light(in.place, 1.0), in.place), 1.0);
}
