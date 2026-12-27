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
// The ground of the shore: snow, rock, and the pebbles of the beach. And loose stones and dry grass on it.

/// The prints of the boots in the snow: the slope they add and how deep they are.
fn printed(p: vec2f) -> vec3f {
  var out = vec3f(0.0);
  let d = p - frame.body.xz;
  if (dot(d, d) > 900.0) { return out; }
  for (var i = 0; i < i32(frame.screen.w); i++) {
    let q = frame.prints[i];
    let way = p - q.xy;
    if (dot(way, way) > 0.09) { continue; }
    let c = cos(q.z);
    let s = sin(q.z);
    // Along the boot and across it.
    let a = vec2f(way.x * c - way.y * s, way.x * s + way.y * c);
    let r = length(vec2f(a.x * 2.1, a.y - clamp(a.y, -0.07, 0.07))) ;
    let deep = smoothstep(0.15, 0.085, r);
    let rim = smoothstep(0.24, 0.16, r) * smoothstep(0.13, 0.17, r);
    let steep = smoothstep(0.08, 0.115, r) * smoothstep(0.15, 0.115, r);
    let out_way = way / max(length(way), 0.01);
    out = vec3f(out.xy + out_way * steep * 0.85 - out_way * rim * 0.15, max(out.z, deep));
  }
  return out;
}

@fragment
fn land_color(in: Ground) -> @location(0) vec4f {
  let p = in.place;
  let way = frame.eye.xyz - p;
  let far = length(way);
  let v = way / far;
  let facts = land_facts(p.xz);
  var slope = facts.xy;
  let steep = length(slope);
  let step_x = dpdx(p);
  let step_y = dpdy(p);
  let dx = step_x.xz;
  let dy = step_y.xz;
  let broad = textureSampleGrad(skins, tiled, p.xz / 37.0, CHANCE * 2, dx / 37.0, dy / 37.0);
  let fine = textureSampleGrad(skins, tiled, p.xz / 5.3, CHANCE * 2, dx / 5.3, dy / 5.3);

  // Snow. Two sizes of it hide that the picture repeats.
  let s1 = skin(SNOW, p.xz / 2.7, dx / 2.7, dy / 2.7);
  let q = vec2f(p.x * 0.83 + p.z * 0.56, p.z * 0.83 - p.x * 0.56);
  let qx = vec2f(dx.x * 0.83 + dx.y * 0.56, dx.y * 0.83 - dx.x * 0.56);
  let qy = vec2f(dy.x * 0.83 + dy.y * 0.56, dy.y * 0.83 - dy.x * 0.56);
  let s2 = skin(SNOW, q / 11.0, qx / 11.0, qy / 11.0);
  let snow = both(s1, s2, 0.5);

  // Pebbles, and sand between them. Two layers take turns, and a layer that is not seen moves to another part of the
  // picture, so that the picture does not repeat.
  let turns = (broad.g + broad.b * 0.6 + fine.r * 0.25) * 9.0;
  let even = floor(turns * 0.5 + 0.5) * 2.0;
  let odd = floor(turns * 0.5) * 2.0 + 1.0;
  let g1 = skin(PEBBLES, p.xz / 2.1 + fract(even * vec2f(0.754, 0.569)), dx / 2.1, dy / 2.1);
  let g2 = skin(PEBBLES, q / 1.6 + fract(odd * vec2f(0.754, 0.569)), qx / 1.6, qy / 1.6);
  let beach = both(g1, g2, over(g1.height, g2.height, smoothstep(0.25, 0.75, abs(turns - even)), 0.1));

  // How much snow lies here. None lies where the waves come, and little lies on steep rock.
  let edge = 0.62 + (broad.r - 0.5) * 1.5 + (fine.g - 0.5) * 0.7;
  var white = smoothstep(edge - 0.12, edge + 0.42, p.y);
  white = over(beach.height, s1.height * 0.6 + 0.2, white, 0.16);
  // High in the mountains the snow stays on steeper sides, and it collects in the hollows.
  let hold = 0.20 * smoothstep(60.0, 320.0, p.y);
  let veins = textureSampleGrad(skins, tiled, p.xz / vec2f(260.0), CHANCE * 2, dx / 260.0, dy / 260.0);
  let cliff = smoothstep(0.78 + hold, 1.10 + hold, steep + (fine.r - 0.5) * 0.7 * smoothstep(300.0, 60.0, far) + (broad.g - 0.5) * 0.7 + (veins.r - 0.5) * 1.5);

  var own = both(beach, snow, white);
  var bend = own.slope * mix(0.75, 0.55, white);
  var shine = 0.04;
  var soft = 0.35 * white;
  var normal = normalize(vec3f(-slope.x - bend.x, 1.0, -slope.y - bend.y));

  // Boots.
  var deep = 0.0;
  if (white > 0.3 && far < 40.0) {
    let print = printed(p.xz);
    normal = normalize(normal + vec3f(print.x, 0.0, print.y) * -1.0 * white);
    deep = print.z * white;
  }

  if (cliff > 0.0) {
    let flat = normalize(vec3f(-slope.x, 1.0, -slope.y));
    let size = select(4.5, 34.0, far > 420.0);
    let rock = wrapped(ROCK, p, step_x, step_y, flat, size, 1.0);
    let t = over(snow.height, rock.skin.height, cliff, 0.2);
    own = both(own, rock.skin, t);
    normal = normalize(mix(normal, rock.normal, t));
    soft *= 1.0 - t;
    white *= 1.0 - t;
  }

  // Wet stones near the water are dark and smooth.
  let reach = 0.24 + 0.05 * sin(frame.eye.w * 0.55 + p.x * 0.13) + (fine.b - 0.5) * 0.3;
  let wet = (1.0 - smoothstep(reach - 0.10, reach + 0.12, p.y)) * (1.0 - white);
  var color = own.color * mix(1.0, 0.42, wet);
  var rough = mix(own.rough, 0.2, wet * 0.85);
  color *= mix(vec3f(1.0), vec3f(0.80, 0.84, 0.92), deep * 0.7);

  // Woods cover the hills behind the trees that are drawn.
  let beyond = smoothstep(225.0, 260.0, max(abs(p.x), abs(p.z)));
  if (beyond > 0.0) {
    let w = textureSampleGrad(skins, tiled, p.xz / 420.0, CHANCE * 2, dx / 420.0, dy / 420.0);
    let trees = textureSampleGrad(skins, tiled, p.xz / 90.0, CHANCE * 2, dx / 90.0, dy / 90.0);
    let grows = smoothstep(4.0, 14.0, p.y) * smoothstep(300.0, 170.0, p.y + (w.g - 0.5) * 160.0) * smoothstep(1.3, 0.8, steep);
    let wood = saturate((w.r - 0.40) * 6.0) * grows * smoothstep(0.28, 0.6, trees.b * 0.6 + trees.g * 0.4) * beyond;
    color = mix(color, vec3f(0.020, 0.030, 0.026) + 0.05 * trees.b, wood * 0.93);
    soft *= 1.0 - wood;
    rough = mix(rough, 1.0, wood);
  }

  var look = looks(color, normal, rough, facts.w * own.shade * (1.0 - 0.35 * deep));
  look.soft = soft;
  look.shine = shine;
  let sun = sunlit(p, normalize(vec3f(-slope.x, 1.0, -slope.y)), in.at.xy);
  var c = lit(look, p, sun);
  c += SUNLIGHT * sun * sparkle(p, v, far) * white * 0.9;
  return vec4f(through_air(c, p), 1.0);
}

@vertex
fn loose_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Bit {
  // The first grid has the small stones, and the third one the large ones, which are seen from farther away.
  let large = (k >> 20u) == 2u;
  let size = size_of(k);
  let cell = cell_of(k);
  let a = chance2(cell, select(701, 703, large));
  let b = chance2(cell, select(702, 704, large));
  let rank = select(0.78 * a.z, 0.78 + 0.22 * a.z, large);
  let p = (vec2f(cell) + a.xy) * size;
  let ground = land_height(p);
  let far = distance(p, frame.eye.xz);
  let reach = far / frame.more.x;
  var big = (0.025 + 0.085 * pow(rank, 5.0)) * select(smoothstep(24.0, 10.0, reach), smoothstep(56.0, 32.0, reach), large);
  if (ground > 1.25 || ground < -0.6 || (!large && b.x > 0.56)) { big = 0.0; }
  let own = BALL[SIDES[i]];
  // Each corner of a stone is moved a little, and stones are flat.
  let c = chance3(vec3i(cell, i32(SIDES[i]) + 900));
  let shape = own * (0.72 + 0.5 * c.x) * vec3f(1.0, 0.45 + 0.3 * b.y, 0.6 + 0.4 * b.z);
  let place = vec3f(p.x, ground + big * 0.1, p.y) + around(shape * big, a.z * 40.0);
  var out: Bit;
  out.place = place;
  out.normal = around(normalize(own * vec3f(1.0, 1.9, 1.3)), a.z * 40.0);
  out.kind = vec4f(b, rank);
  out.own = own * big;
  out.at = select(frame.view * vec4f(place, 1.0), vec4f(2.0, 2.0, 2.0, 1.0), big <= 0.0);
  return out;
}

@fragment
fn loose_color(in: Bit) -> @location(0) vec4f {
  let n = normalize(in.normal);
  let skin = wrapped(ROCK, in.own + in.kind.xyz * 9.0, dpdx(in.own), dpdy(in.own), n, 0.9, 0.35);
  let gray = 0.06 + 0.24 * pow(in.kind.w, 1.5);
  let tint = mix(vec3f(0.9, 0.98, 1.1), vec3f(1.2, 1.0, 0.8), in.kind.y);
  let wet = 1.0 - smoothstep(0.18, 0.42, in.place.y);
  let color = gray * tint * (0.8 + 1.2 * skin.skin.color.g) * mix(1.0, 0.45, wet);
  var look = looks(color, skin.normal, mix(0.7, 0.18, wet), 0.9);
  let sun = sunlit(in.place, n, in.at.xy);
  return vec4f(through_air(lit(look, in.place, sun), in.place), 1.0);
}

@vertex
fn grass_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Bit {
  // An instance is a tuft of 9 blades, and a blade has two parts.
  let size = size_of(k);
  let cell = cell_of(k);
  let a = chance2(cell, 711);
  let blade = i32(i / 9u);
  let b = chance3(vec3i(cell, 720 + blade));
  let d = chance3(vec3i(cell, 760 + blade));
  let middle = (vec2f(cell) + a.xy) * size;
  let p = middle + (b.xy - 0.5) * 0.34;
  let ground = land_height(p);
  let far = distance(p, frame.eye.xz);
  // Grass stands in groups behind the beach.
  let group = noise3(vec3f(middle / 6.5, 3.0)) + 0.6 * noise3(vec3f(middle / 1.9, 8.0));
  let grows = smoothstep(0.02, 0.4, group) * smoothstep(0.55, 1.0, ground) * smoothstep(5.5, 2.4, ground);
  var tall = (0.16 + 0.36 * b.z) * smoothstep(26.0, 19.0, far / frame.more.x) * smoothstep(0.0, 0.5, grows);
  if (a.z > 0.72 * grows) { tall = 0.0; }
  let turn = d.x * 6.2832;
  let lean = vec2f(cos(turn), sin(turn)) * (0.25 + 0.5 * d.y) + vec2f(0.16, 0.05) * (1.0 + 0.5 * sin(frame.eye.w * 1.9 + middle.x * 0.7 + middle.y * 0.4));
  let across = normalize(vec3f(-lean.y, 0.0, lean.x)) * 0.0045 * (1.0 + 0.10 * far);
  let steps = array<vec2f, 9>(vec2f(-1.0, 0.0), vec2f(1.0, 0.0), vec2f(-0.75, 0.55), vec2f(-0.75, 0.55), vec2f(1.0, 0.0), vec2f(0.75, 0.55), vec2f(-0.75, 0.55), vec2f(0.75, 0.55), vec2f(0.0, 1.0));
  let s = steps[i % 9u];
  let place = vec3f(p.x, ground - 0.03, p.y) + vec3f(lean.x * s.y * s.y, s.y * (1.0 - 0.2 * s.y), lean.y * s.y * s.y) * tall + across * s.x;
  var out: Bit;
  out.place = place;
  out.normal = normalize(vec3f(lean.x * 0.4, 1.0, lean.y * 0.4));
  out.kind = vec4f(b, a.z);
  out.own = vec3f(s.y, d.z, 0.0);
  out.at = select(frame.view * vec4f(place, 1.0), vec4f(2.0, 2.0, 2.0, 1.0), tall <= 0.0);
  return out;
}

@fragment
fn grass_color(in: Bit) -> @location(0) vec4f {
  let c = mix(vec3f(0.24, 0.165, 0.085), vec3f(0.42, 0.33, 0.19), in.own.y) * (0.35 + 0.65 * in.own.x);
  var look = looks(c, normalize(in.normal), 0.8, 0.35 + 0.65 * in.own.x);
  look.soft = 0.5;
  look.through = c * 1.6;
  let sun = sunlit(in.place, vec3f(0.0, 1.0, 0.0), in.at.xy);
  return vec4f(through_air(lit(look, in.place, sun), in.place), 1.0);
}
