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
// The surfaces of the shore: pines, rocks, and wood with snow on them, and the clothes of the traveller.

fn bark(in: Solid) -> vec4f {
  let n = normalize(in.own_normal);
  let turn = atan2(in.own.z, in.own.x) / (2.0 * PI);
  // The seam of the angle must not change which size of the picture is used.
  let p = vec2f(turn * 2.0, in.own.y * 0.55);
  let d = max(length(dpdx(in.own)), length(dpdy(in.own))) * 0.8;
  let s = skin(BARK, p, vec2f(d, 0.0), vec2f(0.0, d));
  let side = normalize(cross(vec3f(0.0, 1.0, 0.0), n) + vec3f(1e-4, 0.0, 0.0));
  let bent = around(normalize(n - side * s.slope.x * 1.4 - vec3f(0.0, s.slope.y, 0.0)), in.thing.w * 0.0 + 0.0);
  let turned = normalize(in.normal + (bent - n));
  var color = in.color.rgb * s.color * 1.7;
  // The wind blew snow on one side of the trunk.
  let blown = smoothstep(0.25, 0.75, dot(normalize(in.normal), normalize(vec3f(0.75, 0.25, -0.65))) + (s.height - 0.5) * 0.9 - 0.1);
  color = mix(color, vec3f(0.78, 0.83, 0.9), blown * 0.8);
  return finished(looks(color, turned, 0.92, s.shade * 0.8), in, normalize(in.normal));
}

fn built(in: Solid) -> vec4f {
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let kind = i32(in.surface.x + 0.5);
  if (kind == 2) {
    // A window with a warm room behind it.
    let glow = 0.75 + 0.25 * noise3(vec3f(in.own.xy * 3.0, 1.0));
    return vec4f(through_air(vec3f(1.0, 0.47, 0.13) * 5.2 * glow * frame.window.w, in.place), 1.0);
  }
  if (kind == 1) {
    let r = wrapped(ROCK, in.own, dx, dy, on, 0.9, 1.0);
    let bent = normalize(n + (r.normal - on));
    let cap = smoothstep(0.55, 0.8, bent.y);
    return finished(looks(mix(r.skin.color, vec3f(0.79, 0.84, 0.92), cap * 0.0), bent, 0.8, in.color.a * r.skin.shade), in, n);
  }
  if (kind == 3) {
    let s = wrapped(SNOW, in.own, dx, dy, on, 2.1, 0.6);
    var look = looks(vec3f(0.80, 0.85, 0.92), normalize(n + (s.normal - on)), 0.65, in.color.a);
    look.soft = 0.35;
    return finished(look, in, n);
  }
  if (kind == 4) { return finished(looks(in.color.rgb, n, 0.45, in.color.a), in, n); }
  let up = abs(on.y) > 0.7;
  let place = select(select(in.own.xy, in.own.zy, abs(on.x) > 0.7), in.own.zx, up);
  // Each board has a colour of its own, which also picks its part of the picture.
  let p = place * 0.9 + vec2f(0.0, in.color.r * 91.0);
  let px = select(select(dx.xy, dx.zy, abs(on.x) > 0.7), dx.zx, up);
  let py = select(select(dy.xy, dy.zy, abs(on.x) > 0.7), dy.zx, up);
  let s = skin(PLANKS, p, px * 0.9, py * 0.9);
  var color = in.color.rgb * s.color * 3.4;
  if (kind == 5) {
    // Logs that burn: black, with coal in the cracks.
    let hot = smoothstep(0.1, -0.25, s.height - 0.55 + 0.35 * noise3(vec3f(in.own * 9.0 + vec3f(0.0, frame.eye.w * 0.25, 0.0)))) * smoothstep(0.46, 0.1, in.own.y);
    let c = finished(looks(color, n, 0.95, 0.4), in, n);
    return vec4f(c.rgb * 0.5 + vec3f(1.0, 0.22, 0.03) * hot * 7.0 * frame.fire.w, 1.0);
  }
  let across = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), abs(on.x) > 0.7 || up);
  let bent = normalize(n - around(across, 0.0) * s.slope.x);
  // Snow lies along the edges of boards that look up.
  let snow = select(0.0, smoothstep(0.52, 0.66, 0.5 + 0.8 * noise3(in.own * vec3f(1.3, 1.0, 1.3)) + 0.3 * noise3(in.own * 6.0)), on.y > 0.7);
  color = mix(color, vec3f(0.79, 0.84, 0.92), snow);
  return finished(looks(color, normalize(mix(bent, n, snow)), s.rough, in.color.a * s.shade), in, n);
}

fn rock(in: Solid) -> vec4f {
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let shift = in.thing.z * 17.0;
  let a = wrapped(ROCK, in.own + shift, dx, dy, on, 2.6, 1.0);
  let b = wrapped(ROCK, in.own * 1.0 + shift * 2.0, dx, dy, on, 0.7, 0.55);
  let bent = normalize(n + (a.normal - on) + (b.normal - on));
  var color = a.skin.color * (0.55 + 2.1 * b.skin.color.g) * 1.15;
  let ground = land_height(in.place.xz);
  // Snow lies on top of the stones that the water does not reach.
  let dry = smoothstep(0.35, 0.95, ground + in.own.y * 0.6);
  let lies = smoothstep(0.50, 0.78, n.y + (bent.y - n.y) * 0.5 + (a.skin.height - 0.5) * 0.35) * dry;
  let wet = (1.0 - smoothstep(0.12, 0.5, in.place.y + (a.skin.height - 0.5) * 0.3)) * (1.0 - lies);
  color = mix(color * mix(1.0, 0.45, wet), vec3f(0.79, 0.84, 0.92), lies);
  // Snow is also blown against the foot of a stone.
  var look = looks(color, normalize(mix(bent, n, lies * 0.7)), mix(mix(0.8, 0.22, wet), 0.65, lies), mix(a.skin.shade * b.skin.shade, 1.0, lies) * mix(0.55, 1.0, smoothstep(0.0, 0.35, in.place.y - ground)));
  look.soft = 0.3 * lies;
  return finished(look, in, n);
}

@fragment
fn branch_color(in: Solid, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = textureSample(leaf, clamped, in.surface);
  let size = vec2f(textureDimensions(leaf));
  // The edge of the needles is one pixel wide at every distance.
  let wide = max(fwidth(s.a), 0.02);
  let cover = saturate((s.a - 0.42) / wide + 0.5);
  if (cover <= 0.02) { discard; }
  clear_view(in);
  let n = normalize(in.normal);
  let tone = in.color.r;
  let up = select(-1.0, 1.0, front);
  var color = mix(vec3f(0.022, 0.043, 0.028), vec3f(0.050, 0.072, 0.036), tone) * (0.35 + 1.15 * s.r);
  color = mix(color, vec3f(0.10, 0.068, 0.045), s.b * 0.8);
  let heavy = 0.38 + 0.5 * in.thing.z;
  let snow = smoothstep(0.35, 0.75, s.g) * select(0.25, 1.0, front) * smoothstep(0.0, 0.35, heavy + in.color.g * 0.3);
  color = mix(color, vec3f(0.76, 0.81, 0.90), snow);
  var look = looks(color, normalize(n + vec3f(0.0, 0.25 * up, 0.0)), 0.72, in.color.a * mix(0.75, 1.0, snow));
  look.soft = 0.45;
  look.through = mix(vec3f(0.12, 0.13, 0.045), vec3f(0.5, 0.45, 0.42), snow) * in.color.a;
  let c = finished(look, in, n);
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
  if (kind == 0) {
    let s = wrapped(CLOTH, in.own, dx, dy, on, 0.34, 1.0);
    let folds = wrapped(SNOW, in.own * vec3f(1.0, 1.6, 1.0), dx * vec3f(1.0, 1.6, 1.0), dy * vec3f(1.0, 1.6, 1.0), on, 0.55, 1.5);
    look.normal = normalize(n + (s.normal - on) * 0.9 + (folds.normal - on));
    look.color = in.color.rgb * s.skin.color * 3.6 * (0.8 + 0.4 * folds.skin.height);
    // Thin hairs at the edge of the cloth catch the light.
    look.soft = 0.12;
    // Snow stays on the shoulders and the hood.
    let lies = smoothstep(0.62, 0.95, n.y + (s.skin.height - 0.5) * 0.5 + 0.35 * noise3(in.own * 23.0)) * 0.75;
    look.color = mix(look.color, vec3f(0.8, 0.85, 0.92), lies);
  } else if (kind == 1) {
    look.color = in.color.rgb * vec3f(1.0, 0.92, 0.88);
    look.rough = 0.5;
    look.soft = 0.25;
    look.through = vec3f(0.35, 0.06, 0.03);
  } else if (kind == 2) {
    let s = wrapped(ROCK, in.own, dx, dy, on, 0.5, 0.25);
    look.normal = normalize(n + (s.normal - on));
    look.color = in.color.rgb * (0.6 + 2.0 * s.skin.color.g);
    look.rough = 0.5;
  } else {
    look.rough = 0.08;
  }
  return finished(look, in, n);
}
