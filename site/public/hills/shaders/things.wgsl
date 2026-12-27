// What stands on the land: trees, rocks, what somebody built, and the traveller. The world has their colours.

@group(1) @binding(0) var<storage, read> corners: array<f32>;
// Two for each thing: its place and turn; its size, its share, and two chances. For the traveller, three for each bone.
@group(1) @binding(1) var<storage, read> things: array<vec4f>;

struct Solid {
  @builtin(position) at: vec4f,
  @location(0) place: vec3f,
  @location(1) normal: vec3f,
  @location(2) color: vec4f,
  @location(3) surface: vec2f,
  // The place and the normal in the thing itself, and its chances.
  @location(4) own: vec3f,
  @location(5) own_normal: vec3f,
  @location(6) @interpolate(flat) thing: vec4f,
}

fn three(i: u32) -> vec3f { return vec3f(corners[i], corners[i + 1u], corners[i + 2u]); }

fn placed(i: u32, k: u32) -> Solid {
  let c = i * 12u;
  let a = things[k * 2u];
  let b = things[k * 2u + 1u];
  var out: Solid;
  out.own = three(c) * b.x;
  out.own_normal = three(c + 3u);
  out.place = around(out.own, a.w) + a.xyz;
  out.normal = around(out.own_normal, a.w);
  out.color = vec4f(three(c + 6u), corners[c + 9u]);
  out.surface = vec2f(corners[c + 10u], corners[c + 11u]);
  out.thing = b;
  return out;
}

@vertex
fn solid_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Solid {
  var out = placed(i, k);
  out.at = frame.view * vec4f(out.place, 1.0);
  return out;
}

@vertex
fn solid_shade(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> @builtin(position) vec4f {
  return frame.view * vec4f(placed(i, k).place, 1.0);
}

/// Leaves out pixels of a thing that goes over between its full mesh and its simple one, or that is at the end of its reach.
/// `placed` in render.rift gives the share of the pixels that the mesh has.
fn in_share(in: Solid) {
  if (dither(in.at.xy) >= in.thing.y) { discard; }
}

/// The same for leaves, whose alpha says how many of the four samples of a pixel they cover.
fn share_of(cover: f32, in: Solid) -> f32 {
  if (in.thing.y >= 1.0) { return cover; }
  return cover * saturate(in.thing.y + (dither(in.at.xy) - 0.5) * 0.25);
}

/// Leaves out the parts of a tree that are close to the camera, or stand between it and the traveller.
fn clear_view(in: Solid) {
  let way = frame.body.xyz + vec3f(0.0, 1.25 * frame.more.z, 0.0) - frame.eye.xyz;
  let to = in.place - frame.eye.xyz;
  let along = dot(to, way) / dot(way, way);
  if (along > 0.88) { return; }
  let close = smoothstep(2.3, 1.5, length(to));
  let off = length(to - way * max(along, 0.0));
  if (dither(in.at.xy) < smoothstep(1.0, 0.55, off) * smoothstep(0.88, 0.75, along) + close) { discard; }
}

fn finished(look: Look, in: Solid, face: vec3f) -> vec4f {
  var own = look;
  own.sky *= mix(1.0, land_facts(in.place.xz).w, 0.7);
  let sun = sunlit(in.place, face, in.at.xy);
  return vec4f(through_air(lit(own, in.place, sun), in.place), 1.0);
}

// --- Solid things ---

// The world has `bark`, `built`, and `rock`. A shader with `discard` keeps a phone from skipping what is hidden, and small
// triangles then cost many times as much. So only the things that need holes, which `placed` in render.rift finds, are
// drawn with the shaders that make them.

@fragment
fn bark_color(in: Solid) -> @location(0) vec4f { return bark(in); }

@fragment
fn built_color(in: Solid) -> @location(0) vec4f { return built(in); }

@fragment
fn rock_color(in: Solid) -> @location(0) vec4f { return rock(in); }

@fragment
fn bark_part(in: Solid) -> @location(0) vec4f {
  in_share(in);
  clear_view(in);
  return bark(in);
}

@fragment
fn built_part(in: Solid) -> @location(0) vec4f {
  in_share(in);
  return built(in);
}

@fragment
fn rock_part(in: Solid) -> @location(0) vec4f {
  in_share(in);
  return rock(in);
}

// --- Branches ---

fn swaying(i: u32, k: u32) -> Solid {
  var out = placed(i, k);
  let t = frame.eye.w;
  let far = out.color.g;
  let sway = sin(t * 1.1 + out.place.x * 0.35 + out.place.z * 0.27) * 0.6 + sin(t * 2.7 + out.place.x * 1.3 + out.color.r * 9.0) * 0.4;
  out.place += vec3f(0.022, 0.03 * far, 0.012) * sway * (far + out.own.y * 0.06);
  return out;
}

@vertex
fn branch_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Solid {
  var out = swaying(i, k);
  out.at = frame.view * vec4f(out.place, 1.0);
  return out;
}

struct Leaf {
  @builtin(position) at: vec4f,
  @location(0) uv: vec2f,
}

@vertex
fn branch_shade(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Leaf {
  let s = swaying(i, k);
  return Leaf(frame.view * vec4f(s.place, 1.0), s.surface);
}

@fragment
fn branch_hole(in: Leaf) {
  if (textureSample(leaf, clamped, in.uv).a < 0.42) { discard; }
}

// --- The traveller ---

struct Moved {
  place: vec3f,
  normal: vec3f,
}

/// A corner of the traveller after the bones moved it. `out_by` is how far it is from the skin.
fn moved(c: u32, out_by: f32) -> Moved {
  var p = vec4f(three(c) + three(c + 3u) * out_by, 1.0);
  if (corners[c + 10u] == 5.0) {
    // Cloth that hangs free goes back when the traveller goes fast, and waves run down it.
    let down = saturate((1.25 - p.y) / 0.8);
    let fast = frame.more.y;
    let t = frame.eye.w;
    let wave = sin(t * (2.1 + 1.1 * fast) + p.y * 6.0 + p.x * 7.0) * 0.6 + sin(t * (3.4 + fast) + p.y * 9.0 - p.x * 11.0) * 0.4;
    p.z -= down * down * (0.02 + 0.055 * fast + (0.018 + 0.012 * fast) * wave);
    p.x += down * down * 0.02 * sin(t * 1.7 + p.y * 5.0);
  }
  let n = three(c + 3u);
  var place = vec3f(0.0);
  var normal = vec3f(0.0);
  for (var k = 0u; k < 4u; k++) {
    let much = corners[c + 16u + k];
    let b = u32(corners[c + 12u + k]) * 3u;
    let x = things[b];
    let y = things[b + 1u];
    let z = things[b + 2u];
    place += much * vec3f(dot(x, p), dot(y, p), dot(z, p));
    normal += much * vec3f(dot(x.xyz, n), dot(y.xyz, n), dot(z.xyz, n));
  }
  return Moved(around(place, frame.body.w) + frame.body.xyz, normalize(around(normal, frame.body.w)));
}

fn worn(i: u32, out_by: f32) -> Solid {
  let c = i * 20u;
  let m = moved(c, out_by);
  var out: Solid;
  out.place = m.place;
  out.normal = m.normal;
  out.at = frame.view * vec4f(m.place, 1.0);
  out.color = vec4f(three(c + 6u), corners[c + 9u]);
  out.surface = vec2f(corners[c + 10u], corners[c + 11u]);
  out.own = three(c);
  out.own_normal = three(c + 3u);
  return out;
}

@vertex
fn body_corner(@builtin(vertex_index) i: u32) -> Solid { return worn(i, 0.0); }

@vertex
fn body_shade(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
  return frame.view * vec4f(moved(i * 20u, 0.0).place, 1.0);
}

struct Hair {
  @builtin(position) at: vec4f,
  @location(0) place: vec3f,
  @location(1) normal: vec3f,
  @location(2) color: vec4f,
  @location(3) own: vec3f,
  @location(4) layer: f32,
}

@vertex
fn fur_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Hair {
  let c = i * 20u;
  let layer = (f32(k) + 1.0) / frame.screen.z;
  let long = corners[c + 10u];
  let m = moved(c, long * layer);
  // Hair falls a little, and the wind moves it.
  let wind = 0.3 * sin(frame.eye.w * 3.0 + three(c).y * 21.0);
  let place = m.place + (vec3f(0.35 + wind, -0.8, 0.2)) * long * layer * layer * 0.45;
  return Hair(frame.view * vec4f(place, 1.0), place, m.normal, vec4f(three(c + 6u), corners[c + 9u]), three(c), layer);
}

@fragment
fn fur_color(in: Hair) -> @location(0) vec4f {
  // A hair for each cell of a fine grid. It gets thinner to its end, and hairs lean together in tufts.
  let tuft = vec3f(noise3(in.own * 90.0), noise3(in.own * 90.0 + 31.0), noise3(in.own * 90.0 + 67.0));
  let p = (in.own + tuft * 0.005 * in.layer) * 430.0;
  let cell = floor(p);
  let c = chance3(vec3i(cell));
  let tall = 0.45 + 0.55 * c.x;
  let thick = 0.72 * (1.0 - in.layer / tall);
  let far = distance(fract(p), vec3f(0.5) + (c - 0.5) * 0.4);
  let wide = max(fwidth(far), 0.05);
  let cover = select(saturate((thick - far) / wide + 0.5), 1.0, in.layer < 0.08);
  if (cover < 0.05 || in.layer > tall) { discard; }
  let n = normalize(in.normal);
  let color = in.color.rgb * (0.5 + 0.8 * c.y) * mix(0.55, 1.35, in.layer);
  var look = looks(color, n, 0.75, in.color.a * mix(0.3, 1.0, in.layer));
  look.soft = 0.5;
  look.through = in.color.rgb * 2.2 * in.layer;
  let sun = sunlit(in.place, n, in.at.xy);
  return vec4f(through_air(lit(look, in.place, sun * mix(0.45, 1.0, in.layer)), in.place), cover);
}
// The surfaces of the green hills: oaks and ferns, stones with moss, houses of clay and thatch, mushrooms, and the clothes of
// the traveller.

/// A finished surface with the light of the mushrooms on it.
fn done(look: Look, in: Solid, face: vec3f) -> vec4f {
  let c = finished(look, in, face);
  return vec4f(c.rgb + look.color * elf_light(in.place, 0.5 - 0.5 * look.normal.y), 1.0);
}

/// How much moss grows on a point.
fn mossy(place: vec3f, n: vec3f, h: f32) -> f32 {
  let shade = dot(n, normalize(vec3f(-frame.sun.x, 0.0, -frame.sun.z))) * 0.28;
  return smoothstep(0.42, 0.82, n.y * 0.62 + shade + 0.55 * noise3(place * 0.9) + 0.3 * noise3(place * 3.1) + (h - 0.5) * 0.5 + 0.08);
}

fn moss_color(place: vec3f) -> vec3f { return mix(vec3f(0.055, 0.105, 0.014), vec3f(0.135, 0.175, 0.024), 0.5 + 0.9 * noise3(place * 5.0)); }

fn bark(in: Solid) -> vec4f {
  let n = normalize(in.own_normal);
  // The bark lies on the wood from three sides, because the limbs of an oak go to all sides.
  let s = wrapped(BARK, in.own, dpdx(in.own), dpdy(in.own), n, 1.1, 1.5);
  let bent = normalize(in.normal + (s.normal - n));
  let moss = mossy(in.place, normalize(in.normal), s.skin.height) * smoothstep(5.5, 0.5, in.own.y);
  let color = mix(in.color.rgb * s.skin.color * 2.3, moss_color(in.place), moss * 0.85);
  return done(looks(color, bent, 0.92, s.skin.shade * 0.8), in, normalize(in.normal));
}

/// Stones that lie on each other in rows around a tower: how high a point is, and the number of its stone.
fn rows_of(place: vec3f, high: f32, long: f32) -> vec2f {
  let y = place.y / high + 0.25 * noise3(place * vec3f(0.7, 0.3, 0.7));
  let row = floor(y);
  let around_it = atan2(place.x, place.z) * 2.4 / long;
  let shift = chance2(vec2i(i32(row), 3), 91);
  let x = around_it * (0.85 + 0.3 * shift.y) + shift.x * 7.0;
  let at = vec2f(fract(x), fract(y)) - 0.5;
  let gap = min((0.5 - abs(at.x)) * long, (0.5 - abs(at.y)) * high);
  return vec2f(smoothstep(0.0, 0.05, gap), chance2(vec2i(i32(floor(x)), i32(row)), 92).x);
}

/// How near a point of a flat surface is to three spirals that belong together: 1 on a line.
fn spirals(p: vec2f) -> f32 {
  var much = 0.0;
  for (var k = 0; k < 3; k++) {
    let a = f32(k) * 2.0944 + 1.5708;
    let q = p - 0.27 * vec2f(cos(a), sin(a));
    let r = length(q);
    let turn = r / 0.062 - (atan2(q.y, q.x) - a) / (2.0 * PI);
    let line = abs(fract(turn) - 0.5);
    much = max(much, smoothstep(0.24, 0.36, line) * smoothstep(0.27, 0.245, r));
  }
  return much;
}

fn built(in: Solid) -> vec4f {
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let kind = i32(in.surface.x + 0.5);
  if (kind == 1 || kind == 10) {
    // Loose stones and laid ones.
    let r = wrapped(ROCK, in.own + in.thing.z * 9.0, dx, dy, on, 0.9, 1.0);
    var bent = normalize(n + (r.normal - on));
    var color = r.skin.color * 1.5;
    var shade = r.skin.shade;
    if (kind == 10) {
      let s = rows_of(in.own, 0.34, 0.62);
      color = in.color.rgb * (0.45 + 1.8 * r.skin.color.g) * (0.72 + 0.6 * s.y) * mix(0.42, 1.0, s.x);
      shade *= mix(0.6, 1.0, s.x);
    }
    let moss = mossy(in.place, bent, r.skin.height) * select(1.0, smoothstep(9.0, 0.0, in.own.y), kind == 10);
    return done(looks(mix(color, moss_color(in.place), moss * 0.9), bent, 0.88, in.color.a * shade), in, n);
  }
  if (kind == 4) {
    return done(looks(in.color.rgb, n, 0.5, in.color.a), in, n);
  }
  if (kind == 6) {
    // Thatch: straw that goes down the roof.
    let turn = atan2(in.own.x, in.own.z);
    let r = length(in.own.xz);
    // The roof gets wider toward its rim, so the picture goes around it twice as often at twice the width.
    let level = log2(max(r, 0.12));
    let often = exp2(floor(level)) * 4.0 / (2.0 * PI);
    let down = in.own.y * 0.34;
    let d = max(length(dx), length(dy));
    let s = both(skin(PLANKS, vec2f(turn * often, down), vec2f(d * 0.9, 0.0), vec2f(0.0, d * 0.5)),
      skin(PLANKS, vec2f(turn * often * 2.0, down + 0.37), vec2f(d * 0.9, 0.0), vec2f(0.0, d * 0.5)), smoothstep(0.0, 1.0, fract(level)));
    let old = 0.5 + 0.8 * noise3(in.own * 0.8 + 3.0) + 0.3 * noise3(in.own * 3.0);
    var color = in.color.rgb * mix(vec3f(0.62, 0.62, 0.62), vec3f(1.35, 1.15, 0.85), saturate(old)) * (0.35 + 1.55 * max(s.color.g, 0.24));
    let side = normalize(cross(vec3f(0.0, 1.0, 0.0), n) + vec3f(1e-4, 0.0, 0.0));
    let bent = normalize(n - side * s.slope.x * 0.9 - vec3f(0.0, 0.25 * s.slope.y, 0.0));
    let moss = smoothstep(0.35, 1.0, mossy(in.place + 7.0, n, s.height)) * 0.5 * step(0.0, n.y);
    color = mix(color, moss_color(in.place), moss);
    var look = looks(color, bent, 0.8, in.color.a * s.shade);
    look.soft = 0.1;
    return done(look, in, n);
  }
  if (kind == 7 || kind == 13) {
    // Clay that somebody smoothed by hand, and light inside the house.
    let s = wrapped(LAWN, in.own, dx, dy, on, 2.6, 0.5);
    let dirt = smoothstep(1.0, 0.3, in.own.y + 0.35 * noise3(in.own * 2.5));
    let color = mix(in.color.rgb * (0.72 + 0.45 * s.skin.color.g), vec3f(0.20, 0.16, 0.10), dirt * 0.55);
    let c = done(looks(color, normalize(n + (s.normal - on)), 0.9, in.color.a), in, n);
    let inside = select(0.0, 1.0, kind == 13) * vec3f(1.0, 0.42, 0.12) * (0.55 + 0.25 * noise3(vec3f(frame.eye.w * 1.7, 1.0, 4.0)));
    return vec4f(c.rgb + color * inside, 1.0);
  }
  if (kind == 8) {
    // The cap of a tall mushroom: spots on a wet skin, and a light rim.
    let out = in.surface.y;
    let p = in.own * 3.1 + 0.4 * noise3(in.own * 2.0);
    let i = vec3i(floor(p));
    var best = 9.0;
    for (var k = 0; k < 27; k++) {
      let c = i + vec3i(k % 3, (k / 3) % 3, k / 9) - 1;
      let r = chance3(c);
      best = min(best, distance(p, vec3f(c) + 0.2 + 0.6 * r) / (0.20 + 0.28 * r.x));
    }
    let spot = smoothstep(1.05, 0.85, best) * smoothstep(1.0, 0.85, out);
    var color = in.color.rgb * mix(0.65, 1.35, smoothstep(0.0, 1.0, out)) * (0.85 + 0.35 * noise3(in.own * 4.0));
    color = mix(color, vec3f(0.72, 0.68, 0.55), spot);
    var look = looks(color, normalize(n + 0.10 * vec3f(noise3(in.own * 6.0), 0.0, noise3(in.own * 6.0 + 9.0))), mix(0.28, 0.6, spot), 0.9);
    look.soft = 0.25;
    look.through = in.color.rgb * 1.6;
    return done(look, in, n);
  }
  if (kind == 9) {
    // The gills under a cap, which give light.
    let lines = 0.6 + 0.4 * sin(atan2(in.own.x, in.own.z) * 90.0);
    let beats = 0.85 + 0.15 * sin(frame.eye.w * 0.8 + in.thing.z * 6.3);
    return vec4f(through_air(in.color.rgb * lines * beats * mix(1.7, 0.7, in.surface.y), in.place), 1.0);
  }
  if (kind == 12) {
    var look = looks(in.color.rgb * (0.8 + 0.4 * noise3(in.own * vec3f(9.0, 2.0, 9.0))), n, 0.6, in.color.a);
    look.soft = 0.3;
    return done(look, in, n);
  }
  let up = abs(on.y) > 0.7;
  let place = select(select(in.own.xy, in.own.zy, abs(on.x) > 0.7), in.own.zx, up);
  // Each board has a colour of its own, which also picks its part of the picture.
  let p = place * 0.9 + vec2f(0.0, in.color.r * 91.0);
  let px = select(select(dx.xy, dx.zy, abs(on.x) > 0.7), dx.zx, up);
  let py = select(select(dy.xy, dy.zy, abs(on.x) > 0.7), dy.zx, up);
  let s = skin(PLANKS, p, px * 0.9, py * 0.9);
  var color = in.color.rgb * s.color * 3.6;
  if (kind == 5) {
    // Logs that burn: black, with coal in the cracks.
    let hot = smoothstep(0.1, -0.25, s.height - 0.55 + 0.35 * noise3(vec3f(in.own * 9.0 + vec3f(0.0, frame.eye.w * 0.25, 0.0)))) * smoothstep(0.46, 0.1, in.own.y);
    let c = finished(looks(color, n, 0.95, 0.4), in, n);
    return vec4f(c.rgb * 0.5 + vec3f(1.0, 0.22, 0.03) * hot * 7.0 * frame.fire.w, 1.0);
  }
  let across = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), abs(on.x) > 0.7 || up);
  let bent = normalize(n - across * s.slope.x);
  color = mix(color, moss_color(in.place), 0.45 * smoothstep(0.35, 0.7, 0.45 + 0.8 * noise3(in.place * 1.1)) * step(0.5, n.y));
  return done(looks(color, bent, s.rough, in.color.a * s.shade), in, n);
}

fn rock(in: Solid) -> vec4f {
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let shift = in.thing.z * 17.0;
  let a = wrapped(ROCK, in.own + shift, dx, dy, on, 2.6, 0.7);
  let b = wrapped(ROCK, in.own + shift * 2.0, dx, dy, on, 0.7, 0.35);
  var bent = normalize(n + (a.normal - on) + (b.normal - on));
  var color = a.skin.color * (0.6 + 2.0 * b.skin.color.g) * 0.80;
  let ground = land_height(in.place.xz);
  let carved = in.surface.x > 10.5;
  let wet = 1.0 - smoothstep(0.02, 0.3, in.place.y + (a.skin.height - 0.5) * 0.3);
  var moss = mossy(in.place, bent, a.skin.height) * (1.0 - wet);
  // Moss also climbs from the grass at the foot of a stone.
  moss = max(moss, smoothstep(0.55, 0.0, in.place.y - ground + 0.4 * noise3(in.place * 2.3)) * 0.7 * (1.0 - wet));
  var line = 0.0;
  if (carved && on.z > 0.4) {
    line = spirals(in.own.xy - vec2f(0.0, 0.86));
    moss *= 1.0 - line;
    color *= 1.0 - 0.6 * line;
  }
  color = mix(color * mix(1.0, 0.45, wet), moss_color(in.place), moss * 0.92);
  var look = looks(color, normalize(mix(bent, n, moss * 0.4)), mix(mix(0.85, 0.25, wet), 0.95, moss), a.skin.shade * b.skin.shade * mix(0.5, 1.0, smoothstep(0.0, 0.45, in.place.y - ground)));
  look.soft = 0.2 * moss;
  let c = done(look, in, n);
  let beats = 0.75 + 0.25 * sin(frame.eye.w * 0.9);
  return vec4f(c.rgb + vec3f(0.10, 1.25, 0.95) * line * beats * 1.5, 1.0);
}

@fragment
fn branch_color(in: Solid, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = textureSample(leaf, clamped, in.surface);
  // The edge of a leaf is one pixel wide at every distance.
  let wide = max(fwidth(s.a), 0.02);
  let cover = saturate((s.a - 0.42) / wide + 0.5);
  if (cover <= 0.02) { discard; }
  clear_view(in);
  let n = normalize(in.normal);
  let fern = in.surface.x > 0.5;
  let tone = in.color.r;
  let bloom = in.color.b;
  let gorse = bloom > 1.0;
  // Each tree has a green of its own.
  var green = mix(vec3f(0.040, 0.098, 0.016), vec3f(0.108, 0.172, 0.026), saturate(tone * 0.7 + in.thing.z * 0.45));
  if (fern) { green = mix(vec3f(0.052, 0.128, 0.018), vec3f(0.115, 0.190, 0.030), tone * 0.6 + 0.4 * in.color.g); }
  if (gorse) { green = vec3f(0.030, 0.062, 0.018); }
  var color = green * (0.40 + 1.05 * s.r);
  color = mix(color, vec3f(0.10, 0.075, 0.045), s.b * 0.8);
  let flower = select(saturate(bloom), saturate(bloom - 1.0) * 1.5, gorse) * smoothstep(0.4, 0.7, s.g);
  color = mix(color, select(vec3f(0.80, 0.77, 0.72), vec3f(0.86, 0.56, 0.02), gorse) * (0.7 + 0.4 * s.r), saturate(flower * 1.3));
  let up = select(-1.0, 1.0, front);
  var look = looks(color, normalize(n + 0.12 * up * normalize(in.own_normal) + vec3f(0.0, 0.12, 0.0)), 0.85, in.color.a);
  look.soft = 0.40;
  look.shine = 0.02;
  look.through = color * vec3f(1.3, 1.4, 0.4) * in.color.a;
  let c = done(look, in, n);
  return vec4f(c.rgb, share_of(cover, in));
}

@fragment
fn body_color(in: Solid) -> @location(0) vec4f {
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let kind = i32(in.surface.x + 0.5);
  var look = looks(in.color.rgb, n, 0.85, in.color.a);
  if (kind == 0 || kind == 5) {
    let s = wrapped(CLOTH, in.own, dx, dy, on, 0.34, 1.0);
    let folds = wrapped(RIPPLES, in.own * vec3f(1.0, 0.5, 1.0), dx * vec3f(1.0, 0.5, 1.0), dy * vec3f(1.0, 0.5, 1.0), on, 0.6, 0.9);
    look.normal = normalize(n + (s.normal - on) * 0.9 + (folds.normal - on));
    look.color = in.color.rgb * s.skin.color * 3.6 * (0.8 + 0.4 * folds.skin.height);
    // Thin hairs at the edge of the cloth catch the light.
    look.soft = 0.12;
    look.through = in.color.rgb * select(0.0, 0.9, kind == 5);
  } else if (kind == 1) {
    look.color = in.color.rgb * vec3f(1.0, 0.92, 0.88);
    look.rough = 0.5;
    look.soft = 0.25;
    look.through = vec3f(0.35, 0.06, 0.03);
  } else if (kind == 2) {
    let s = wrapped(ROCK, in.own, dx, dy, on, 0.5, 0.25);
    look.normal = normalize(n + (s.normal - on));
    look.color = in.color.rgb * (0.7 + 1.5 * s.skin.color.g);
    look.rough = 0.5;
  } else if (kind == 4) {
    let s = wrapped(ROCK, in.own, dx, dy, on, 0.4, 0.2);
    look.normal = normalize(n + (s.normal - on));
    look.color = in.color.rgb * 0.35;
    look.rough = 0.32;
    look.shine = 0.55;
  } else {
    look.rough = 0.08;
  }
  return done(look, in, n);
}
