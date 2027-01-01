// Turns the number of the triangle in each pixel into its material, its normal, and how it moved.

@group(1) @binding(0) var numbers: texture_2d<u32>;
@group(1) @binding(1) var depths: texture_depth_2d;
@group(1) @binding(2) var<storage, read> seen: array<vec2u>;
@group(1) @binding(3) var pixels: texture_storage_2d<rgba32uint, write>;
@group(1) @binding(4) var<storage, read> light: array<vec4f, 16>;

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
  // The normal between the corners, without what a picture adds. What lies on a thing goes with it, so no edges of triangles
  // show.
  round_normal: vec3f,
  rough: f32,
  // How much light goes through, from 0 to 1, or 2 when the surface glows, and `rough` then says how much, 3 for metal,
  // 4 for glass, whose `color` and `rough` are the light of the room behind it, 5 for skin, or 6 for hair, whose `normal`
  // is the way of the strand.
  through: f32,
  motion: vec2f,
}

fn pack(s: Seen) -> vec4u {
  let c = vec4u(vec4f(sqrt(clamp(s.color, vec3f(0.0), vec3f(1.0))), clamp(s.gaps, 0.0, 1.0)) * 255.0 + 0.5);
  let n = vec2u((to_octahedral(s.normal) * 0.5 + 0.5) * 65535.0 + 0.5);
  let g = vec2u((to_octahedral(s.flat_normal) * 0.5 + 0.5) * 1023.0 + 0.5);
  let r = u32(clamp(s.rough, 0.0, 1.0) * 255.0 + 0.5);
  // The last five steps say that the surface is hair, skin, glass, or metal, or glows: see pixel.wgsl.
  var t = u32(clamp(s.through, 0.0, 1.0) * 10.0 + 0.5);
  if (s.through > 1.0) { t = 17u - u32(s.through); }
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

// What a picture does not show when the eye is so near that a texel covers more than a pixel: grain that is dark in its pits.
// `at` is in texels. Gives the slope of its small bumps and its tone.
fn grain(at: vec2f, much: f32) -> vec3f {
  let here = fbm2(at * 0.45, 5);
  let step = 0.35;
  let slope = vec2f(fbm2((at + vec2f(step, 0.0)) * 0.45, 5), fbm2((at + vec2f(0.0, step)) * 0.45, 5)) - here;
  return vec3f(slope / step * 0.8, (here - 0.47) * 1.5) * much;
}

// What settled on a thing: more of it on faces that look up, in gaps, and near the land, in patches.
fn settled(s: Seen, place: vec3f, much: f32, uv_wide: f32) -> Seen {
  let near_land = exp(-max(place.y - land_at(place.xz), 0.0) * 0.8);
  let side = place.x * 0.8 + place.z * 0.6;
  let patches = fbm2(place.xz * 1.7 + place.y * 0.9, 4);
  let fine = fbm2(vec2f(side * 7.0, place.y * 7.0), 3);
  let up = s.normal.y * 0.35 + s.round_normal.y * 0.65;
  let want = up * 0.75 + near_land * 0.35 + (1.0 - s.gaps) * 0.5 + (patches - 0.47) * 1.7 + (fine - 0.44) * 0.5;
  let part = smoothstep(0.36, 0.62, want * much);
  let m = materials[u32(frame.sky.y) * 2u];
  // From above, or from the side where the face stands.
  let a = abs(s.round_normal);
  var uv = place.xz;
  if (a.x > a.y && a.x > a.z) { uv = place.zy; }
  else if (a.z > a.y) { uv = place.xy; }
  let wide = vec2f(uv_wide / m.z * 1.6, 0.0);
  let color = textureSampleGrad(colors, repeated, uv * 1.6 / m.z, u32(frame.sky.y), wide, wide.yx);
  let detail = textureSampleGrad(details, repeated, uv * 1.6 / m.z, u32(frame.sky.y), wide, wide.yx);
  var out = s;
  // Water that ran down leaves dark lines.
  let lines = fbm2(vec2f(side * 5.0, place.y * 0.6), 3);
  let dark = 1.0 - smoothstep(0.4, 0.75, lines) * 0.55 * min(much, 1.0) * (1.0 - abs(s.round_normal.y));
  out.color = mix(s.color * dark, color.rgb * materials[u32(frame.sky.y) * 2u + 1u].rgb, part);
  out.rough = mix(s.rough, max(detail.z, 0.8), part);
  out.gaps = mix(s.gaps, detail.w, part * 0.7);
  out.normal = normalize(mix(s.normal, normalize(s.round_normal + vec3f(detail.x - 0.5, 0.0, 0.5 - detail.y) * 1.6), part * 0.7));
  return out;
}

// The snow that lies on a thing. On a solid it lies where the surface looks up, with an edge that frays, and it hides the
// shape below. A leaf has some on its upper side, and rime on all of it, more of it far from the land.
fn snowed(s: Seen, place: vec3f, uv_wide: f32, leafy: bool) -> Seen {
  let k = u32(frame.sky.y);
  let m = materials[k * 2u];
  let white = materials[k * 2u + 1u].rgb;
  let wide = vec2f(uv_wide / m.z, 0.0);
  let color = textureSampleGrad(colors, repeated, place.xz / m.z, k, wide, wide.yx).rgb * white;
  let detail = textureSampleGrad(details, repeated, place.xz / m.z, k, wide, wide.yx);
  var out = s;
  if (leafy) {
    let bits = noise2(vec2f(place.x + place.y * 0.7, place.z - place.y * 0.5) * 23.0);
    let lies = smoothstep(0.75, 1.15, abs(s.flat_normal.y) * 0.75 + bits * 0.75) * smoothstep(-0.1, 0.25, s.normal.y);
    let rime = 0.72 * smoothstep(0.0, 0.4, place.y - land_at(place.xz)) * (0.72 + 0.28 * noise2(place.xz * 1.3 + 5.0));
    let part = max(lies * 0.92, rime) * frame.sky.z;
    out.color = mix(s.color, color * mix(vec3f(0.82, 0.9, 1.0), vec3f(1.0), lies), part);
    out.rough = mix(s.rough, 0.9, part);
    out.through = select(s.through, s.through * (1.0 - part * 0.9), s.through <= 1.0);
    return out;
  }
  let frays = fbm2(place.xz * 5.0 + place.y * 3.1, 6) - 0.47;
  let heaps = fbm2(place.xz * 0.9 + place.y * 0.6, 3) - 0.47;
  let up = s.round_normal.y * 0.88 + s.normal.y * 0.12;
  let part = smoothstep(0.0, 0.16, up + frays * 0.5 + heaps * 0.7 - 1.0 + frame.sky.z * 0.62);
  if (part <= 0.0) { return s; }
  out.color = mix(s.color, color, part);
  out.rough = mix(s.rough, max(detail.z, 0.75), part);
  out.gaps = mix(s.gaps, 0.6 + 0.4 * detail.w, part * 0.8);
  let soft = normalize(s.round_normal + vec3f(detail.x - 0.5, 0.35, 0.5 - detail.y));
  out.normal = normalize(mix(s.normal, soft, part * 0.85));
  out.through = select(s.through, 0.0, part > 0.5);
  return out;
}

// A thing after rain. What takes up water gets darker, all of it gets smoother, and where the ground is flat the water stands:
// first in the joints and pits, then over all.
fn wetted(s: Seen, place: vec3f) -> Seen {
  let wet = frame.marks_below.y;
  if (wet <= 0.0 || s.through > 1.0) { return s; }
  var out = s;
  if (s.through > 0.0) {
    out.color = s.color * (1.0 - 0.2 * wet);
    out.rough = mix(s.rough, s.rough * 0.6, wet);
    return out;
  }
  let up = s.round_normal.y;
  let rains = wet * smoothstep(-0.2, 0.5, up);
  out.color = s.color * mix(1.0, 0.45, rains * smoothstep(0.2, 0.7, s.rough));
  out.rough = mix(s.rough, s.rough * 0.38, rains);
  let flat_part = smoothstep(0.95, 0.99, up);
  if (flat_part <= 0.0) { return out; }
  let hollow = fbm2(place.xz * 0.4 + 11.0, 4) - 0.47 + (wet - 1.0) * 0.3;
  let water = flat_part * smoothstep(0.0, 0.12, hollow * 1.5 + (1.0 - s.gaps) * 0.5 - 0.03);
  // The wind moves it a little.
  let wind = frame.wind.xy * frame.eye.w * 0.5;
  let ripple = vec2f(noise2(place.xz * 9.0 + wind * 6.0), noise2(place.zx * 9.0 - wind * 6.0 + 40.0)) - 0.5;
  out.color *= 1.0 - 0.35 * water;
  out.rough = mix(out.rough, 0.03, water);
  out.gaps = mix(s.gaps, 1.0, water);
  out.normal = normalize(mix(s.normal, vec3f(ripple.x * 0.02, 1.0, ripple.y * 0.02), water));
  return out;
}

// The colour that autumn gives to the leaves of a thing: `share` of the things turn yellow, orange, or red, more of them in
// some parts of the land than in others.
fn autumn(own: u32, place: vec2f, share: f32) -> vec3f {
  let here = share * 2.0 * smoothstep(0.25, 0.75, noise2(place * 0.012 + 3.0));
  let turned = smoothstep(0.0, 0.18, here - chance(own + 79u));
  let kind = chance(own + 80u);
  let hue = mix(mix(vec3f(2.1, 1.05, 0.6), vec3f(2.3, 0.72, 0.5), smoothstep(0.3, 0.6, kind)), vec3f(1.8, 0.42, 0.45), smoothstep(0.7, 0.95, kind));
  return mix(vec3f(1.0), hue, turned * (0.55 + 0.45 * chance(own + 81u)));
}

// The bunch of leaves at a place, in cells of about 1: the way it looks, and how near the place is to the next bunch, from 0
// to 1.
fn bunch(p: vec3f) -> vec4f {
  let from = vec3i(floor(p - 0.5));
  var near = 9.0;
  var next = 9.0;
  var own = 0u;
  for (var k = 0; k < 8; k++) {
    let c = from + vec3i(k & 1, (k >> 1u) & 1, k >> 2u);
    let h = hash1(u32(c.x) + hash1(u32(c.y) + hash1(u32(c.z))));
    let to = vec3f(c) + 0.15 + 0.7 * vec3f(chance(h), chance(h + 1u), chance(h + 2u)) - p;
    let d = dot(to, to);
    if (d < near) {
      next = near;
      near = d;
      own = h;
    } else { next = min(next, d); }
  }
  return vec4f(vec3f(chance(own + 3u), chance(own + 4u), chance(own + 5u)) * 2.0 - 1.0, 1.0 - clamp((sqrt(next) - sqrt(near)) * 3.0, 0.0, 1.0));
}

// The leaves of a tree from far away, on a closed skin. `s.gaps` is how open the place lies, and `pixel` the metres of a pixel.
fn canopy(s: Seen, place: vec3f, pixel: f32, thing: Thing, differ: f32) -> Seen {
  let own = thing.own;
  var out = s;
  var bump = vec3f(0.0);
  var tone = 0.0;
  var wide = 0.9;
  for (var k = 0; k < 4; k++) {
    // What is smaller than two pixels would only flicker.
    let much = clamp(wide / pixel * 0.5 - 0.5, 0.0, 1.0);
    if (much <= 0.0) { break; }
    let p = place / wide + f32(own & 255u) * 3.7;
    let here = noise3(p);
    bump += (vec3f(noise3(p + vec3f(0.35, 0.0, 0.0)), noise3(p + vec3f(0.0, 0.35, 0.0)), noise3(p + vec3f(0.0, 0.0, 0.35))) - here) * much;
    tone += (here - 0.5) * much;
    wide *= 0.45;
  }
  // Bunches of leaves, and the leaves in them, each look another way.
  var ways = vec3f(0.0);
  wide = 0.42;
  for (var k = 0; k < 2; k++) {
    let much = clamp(wide / pixel * 0.5 - 0.5, 0.0, 1.0);
    if (much <= 0.0) { break; }
    let b = bunch(place / wide + f32(own & 255u) * 1.9);
    ways += b.xyz * much;
    tone += (b.x * 0.35 - b.w * b.w * 0.45 + 0.12) * much;
    wide *= 0.4;
  }
  out.normal = normalize(s.normal - turned(thing, bump) / size_of(thing) * 2.2 + ways * 1.1);
  // Between two bunches of leaves one looks into the dark of the crown.
  let open = smoothstep(-0.6, 0.6, tone * 1.5 + (s.gaps - 0.5) * 0.6);
  out.gaps = mix(0.25, 1.0, open);
  let tree = chance(own + 77u);
  let kind = chance(own + 78u);
  let hue = mix(vec3f(0.5, 0.66, 0.72), vec3f(1.6, 1.08, 0.55), tree * tree * 0.8 + clamp(tone + 0.5, 0.0, 1.0) * 0.25);
  out.color = s.color * mix(vec3f(1.0), hue, differ) * mix(0.12, 1.25, open) * (0.6 + 0.6 * kind);
  return out;
}

// The colour, and the numbers of the other picture, for rock whose pictures lie on it by its place: from the side to which a
// part looks most, and from the others where they meet. `n` is the normal there.
struct Laid {
  color: vec3f,
  normal: vec3f,
  rough: f32,
  gaps: f32,
}

fn laid(p: vec3f, dx: vec3f, dy: vec3f, n: vec3f, layer: i32, wide: f32, bumpy: f32) -> Laid {
  var much = pow(abs(n), vec3f(6.0));
  much /= much.x + much.y + much.z;
  var color = vec3f(0.0);
  var lean = vec3f(0.0);
  var rough = 0.0;
  var gaps = 0.0;
  let mean = textureSampleLevel(colors, repeated, vec2f(0.5), layer, 11.0).rgb;
  for (var i = 0; i < 3; i++) {
    let m = much[i];
    if (m < 0.02) { continue; }
    var u = vec3f(1.0, 0.0, 0.0);
    var v = vec3f(0.0, -1.0, 0.0);
    if (i == 0) { u = vec3f(0.0, 0.0, 1.0); }
    if (i == 1) { v = vec3f(0.0, 0.0, 1.0); }
    let at = vec2f(dot(p, u), dot(p, v)) / wide;
    let at_x = vec2f(dot(dx, u), dot(dx, v)) / wide;
    let at_y = vec2f(dot(dy, u), dot(dy, v)) / wide;
    let c = textureSampleGrad(colors, repeated, at, layer, at_x, at_y).rgb;
    let d = textureSampleGrad(details, repeated, at, layer, at_x, at_y);
    // The same picture much larger hides that it repeats.
    let again = textureSampleGrad(colors, repeated, at * 0.17 + 0.37, layer, at_x * 0.17, at_y * 0.17).rgb;
    color += mix(c, c * again / max(mean, vec3f(0.02)), 0.6) * m;
    let b = (d.xy * 2.0 - 1.0) * bumpy;
    lean += (u * b.x - v * b.y) * m;
    rough += d.z * m;
    gaps += d.w * m;
  }
  // Layers of rock have tones of their own.
  let tone = noise2(vec2f(p.y * 0.55 + noise2(p.xz * 0.12) * 3.0, (p.x + p.z) * 0.03));
  return Laid(color * (0.6 + 0.8 * tone), normalize(n + lean), rough, gaps);
}

// What rain and dirt leave on walls: long dark lines, and a dark foot.
fn stain(p: vec3f) -> vec3f {
  let along = p.x + p.z;
  let lines = smoothstep(0.35, 0.7, fbm2(vec2f(along * 0.9, p.y * 0.13), 4));
  let patches = smoothstep(0.3, 0.7, fbm2(vec2f(along * 0.21 + 9.0, p.y * 0.27), 4));
  return mix(vec3f(0.5, 0.5, 0.49), vec3f(1.12, 1.1, 1.07), lines * 0.6 + patches * 0.4);
}

// The mean colour of the land at a place.
fn land_mean(p: vec2f) -> vec3f {
  let much = mix_at(p, 6.0).much;
  var color = vec3f(0.0);
  for (var i = 0; i < 8; i++) {
    if (much[i] > 0.1) { color += textureSampleLevel(colors, repeated, vec2f(0.5), i, 11.0).rgb * materials[i * 2 + 1].rgb * much[i]; }
  }
  return color;
}

// The marks of years on what people built, each where it comes from: hands and carts rub the outer edges, dirt stays in the
// inner corners, rain throws earth against the foot of a wall, and flames leave soot above them.
fn aged(s: Seen, place: vec3f, bend: f32) -> Seen {
  let old = frame.probe.w;
  if (old <= 0.0) { return s; }
  var out = s;
  let side = place.x * 0.8 + place.z * 0.6;
  let rough_part = fbm2(vec2f(side * 3.1, place.y * 3.1), 4);
  let fine = fbm2(vec2f(side * 19.0 + 5.0, place.y * 19.0 + place.z * 11.0), 3);
  let high = place.y - land_at(place.xz);
  let metal = s.through == 3.0;

  // What lies flat on the ground gets walked on, so it has no edges to hold and no thrown earth stays there.
  let standing = smoothstep(0.9, 0.5, s.flat_normal.y);
  // One reaches up to two metres, and rain and wind wear what is above that less.
  let reached = (1.0 - 0.6 * smoothstep(1.6, 3.0, high)) * mix(standing, 1.0, smoothstep(0.1, 0.3, high));
  let rubbed = old * reached * smoothstep(6.0, 22.0, bend) * smoothstep(0.38, 0.56, rough_part * 0.5 + fine * 0.6);
  out.color = mix(s.color, mix(s.color, vec3f(luminance(s.color)), 0.3) * select(2.1, 1.5, metal), rubbed);
  out.rough = mix(s.rough, s.rough * 0.6, rubbed);

  let kept = old * clamp(smoothstep(-1.0, -14.0, bend) + smoothstep(0.75, 0.35, s.gaps) * 0.6, 0.0, 1.0) * smoothstep(0.2, 0.5, rough_part * 0.6 + fine * 0.4);
  out.color = mix(out.color, out.color * vec3f(0.3, 0.26, 0.21), kept);
  out.rough = mix(out.rough, 1.0, kept * 0.8);

  if (high < 0.9 && standing > 0.0) {
    // Close to the ground it is a coat, and higher up there are drops.
    let coat = smoothstep(0.5, 0.0, high + (rough_part - 0.47) * 1.3);
    let drops = smoothstep(0.52, 0.62, fine + (0.5 - high) * 0.25) * smoothstep(0.9, 0.3, high);
    let thrown = old * standing * clamp(coat * 0.85 + drops * 0.6, 0.0, 0.9);
    out.color = mix(out.color, land_mean(place.xz) * vec3f(0.36, 0.29, 0.22), thrown);
    out.rough = mix(out.rough, 1.0, thrown);
    if (metal && thrown > 0.4) { out.through = 0.0; }
  }

  for (var i = 0u; i < lamp_count(); i++) {
    let lamp = lamp_of(i);
    let to = place - lamp.place;
    let up = to.y - 0.1;
    if (up <= 0.0 || up > 1.6) { continue; }
    // The smoke gets wider and thinner as it rises.
    let wide = 0.5 + up * 0.25;
    let soot = old * exp(-dot(to.xz, to.xz) / (wide * wide)) * smoothstep(1.6, 0.2, up) * smoothstep(0.0, 0.15, up) * mix(0.6, 1.0, rough_part * 2.0 - 0.4);
    out.color *= 1.0 - 0.8 * clamp(soot, 0.0, 1.0);
  }
  return out;
}

fn bare_at(number: u32, p: vec2f, eye_way: vec3f) -> Seen {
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
  var color = textureSampleGrad(colors, repeated, uv, layer, uv_x, uv_y);
  var detail = textureSampleGrad(details, repeated, uv, layer, uv_x, uv_y);
  // Leaves, lamps, metal, and pieces of stone, which have a finer picture, need no grain.
  let texels = vec2f(textureDimensions(colors));
  let stretched = 1.0 - smoothstep(0.25, 0.9, max(length(uv_x * texels), length(uv_y * texels)));
  if (stretched > 0.0 && !cluster.canopy && (flags & (14u | METAL)) == 0u) {
    let more = grain(uv * texels, stretched);
    color = vec4f(color.rgb * (1.0 + more.z), color.a);
    detail = vec4f(detail.xy + more.xy, detail.zw);
  }

  // The directions of the picture on the triangle.
  let e1 = now[1] - now[0];
  let e2 = now[2] - now[0];
  let u1 = b.uv - a.uv;
  let u2 = c.uv - a.uv;
  var face = normalize(cross(e1, e2));
  var rounded = normalize(turned(thing, a.normal * i.at.x + b.normal * i.at.y + c.normal * i.at.z));
  // The normals of a bird do not turn with it.
  if (is_bird(thing)) { rounded = face; }
  var n = rounded;
  if (dot(face, n) < 0.0) { face = -face; }
  let turn = select(-1.0, 1.0, u1.x * u2.y - u2.x * u1.y > 0.0);
  let t = (e1 * u2.y - e2 * u1.y) * turn;
  // v goes down in a picture, and the green of a normal goes up.
  let s = -(e2 * u1.x - e1 * u2.x) * turn;
  let along = normalize(t - n * dot(n, t) + vec3f(1.0e-9));
  let up = normalize(s - n * dot(n, s) + vec3f(1.0e-9));
  // The picture of a skin is that of one leaf, whose bumps say nothing about the crown.
  if (!cluster.canopy) { n = bumped(n, along, up, (detail.xy * 2.0 - 1.0) * m.w); }
  let away = dot(face, eye_way) < 0.0;
  if (away) {
    face = -face;
    rounded = -rounded;
  }
  // A blade of grass has the normal of the meadow, which looks up on both of its sides.
  if (select(away, dot(n, eye_way) < -0.1, (flags & 2u) != 0u)) { n = -n; }
  // A normal that looks away from the eye gives black edges.
  let d = dot(n, eye_way);
  if (d < 0.05) { n = normalize(n + eye_way * (0.05 - d)); }

  var before = still;
  if (shape.before > 0u) {
    for (var k = 0; k < 3; k++) { before[k] = moved(thing, corner_of(cluster.first_corner + shape.before + ((three >> (8u * u32(k))) & 255u)).place); }
  } else {
    before = mat3x3f(still[0] + sway(thing, shape, a.place, still[0], frame.wind.w), still[1] + sway(thing, shape, b.place, still[1], frame.wind.w), still[2] + sway(thing, shape, c.place, still[2], frame.wind.w));
  }
  let motion = on_screen(now * i.at, frame.still) - on_screen(before * i.at, frame.before);
  let own = 0.86 + 0.28 * chance(thing.own + 77u);
  var shade = color.rgb * tint.rgb * mix(1.0, own, tint.a);
  let share = f32((flags >> 16u) & 31u) / 31.0;
  if (share > 0.0) { shade *= autumn(thing.own, now[0].xz, share); }
  // The plants of leaves.rift have a tone for each leaf in the whole part of u.
  if ((flags & 2u) != 0u && uv.x >= 1.0) { shade *= mix(vec3f(0.62, 0.7, 0.75), vec3f(1.65, 1.3, 0.8), clamp(floor(uv.x) / 7.0, 0.0, 1.0)); }
  // The pieces of stone.rift have theirs in each 16 of u.
  if ((flags & 16u) != 0u) { shade *= mix(vec3f(0.6, 0.61, 0.64), vec3f(1.3, 1.24, 1.14), clamp(floor(uv.x / 16.0) / 7.0, 0.0, 1.0)) * stain(now * i.at); }
  if ((flags & 8u) != 0u) {
    let size = size_of(thing);
    let at = mat3x3f(a.place, b.place, c.place) * size;
    let own_n = normalize(a.normal * i.at.x + b.normal * i.at.y + c.normal * i.at.z);
    let l = laid(at * i.at + f32(thing.own & 63u) * 5.3, at * i.x, at * i.y, own_n, i32(layer), f32((flags >> 5u) & 2047u) / 16.0, m.w);
    var out_n = normalize(turned(thing, l.normal));
    let d2 = dot(out_n, eye_way);
    if (d2 < 0.05) { out_n = normalize(out_n + eye_way * (0.05 - d2)); }
    let rock = Seen(l.color * tint.rgb * mix(1.0, own, tint.a), l.gaps, out_n, face, rounded, max(l.rough * m.z, 0.04), 0.0, motion);
    if (thing.bend >= 0.0 || is_bird(thing)) { return rock; }
    let place = now * i.at;
    return settled(rock, place, -thing.bend, distance(place, frame.eye.xyz) / frame.how.w);
  }
  if (cluster.canopy) {
    let own_place = a.place * i.at.x + b.place * i.at.y + c.place * i.at.z;
    let leaf = textureSampleLevel(colors, repeated, a.uv, layer, 5.0);
    let pixel = distance(now * i.at, frame.eye.xyz) / frame.how.w;
    var skin = leaf.rgb / clamp(leaf.a, 0.1, 1.0) * tint.rgb;
    if (share > 0.0) { skin *= autumn(thing.own, now[0].xz, share); }
    return canopy(Seen(skin, dot(floor(vec3f(a.uv.x, b.uv.x, c.uv.x)), i.at) / 63.0 * select(1.0, 0.2, away), n, face, rounded, 1.0, 0.3, motion), own_place * size_of(thing), pixel, thing, tint.a);
  }
  if ((flags & HAIR) == HAIR) {
    // Less light comes down to the roots.
    return Seen(shade, mix(0.35, 1.0, smoothstep(0.0, 0.7, uv.y)), normalize(s + vec3f(1.0e-9)), rounded, rounded, clamp(0.34 * m.z, 0.04, 1.0), 6.0, motion);
  }
  if ((flags & GLASS) != 0u) {
    let at = on_glass(a.uv) * i.at.x + on_glass(b.uv) * i.at.y + on_glass(c.uv) * i.at.z;
    let way = -eye_way;
    // The light of the sky from all sides, as around() in light.wgsl has it.
    let day = light[0].rgb * 0.282095 * frame.sky.x / PI;
    let room = room_seen(window_of(a.uv), thing.own, at, vec3f(dot(way, along), dot(way, up), max(dot(way, -face), 1.0e-4)), day, m.z);
    // What one sees moves as the place in the room does.
    let behind = now * i.at + way * room.far * size_of(thing);
    let inner = on_screen(behind, frame.still) - on_screen(behind, frame.before);
    // How bright it is has few steps, which `pack` keeps exactly, so the finer steps of the colour make no bands.
    let bright = max(room.light.r, max(room.light.g, room.light.b));
    let step = clamp(ceil(log2(bright + 1.0) * 1.5), 1.0, 15.0) / 15.0;
    // Each pane sits a little askew.
    let pane = vec2u(floor((at + 8.0) / vec2f(0.17, 0.24)));
    let askew = vec2f(chance(pane.x * 71u + pane.y * 977u + thing.own), chance(pane.x * 311u + pane.y * 53u + thing.own)) - 0.5;
    return Seen(room.light / (exp2(step * 10.0) - 1.0) * tint.rgb, 1.0, normalize(n + (along * askew.x + up * askew.y) * 0.035), face, rounded, step, 4.0, inner);
  }
  if ((flags & 4u) != 0u) { return Seen(shade, 1.0, n, face, rounded, log2(m.z + 1.0) * 0.1, 2.0, motion); }
  var whole = Seen(shade, detail.w, n, face, rounded, max(detail.z * m.z, 0.04), select(select(0.0, 0.8, (flags & 2u) != 0u), select(5.0, 3.0, (flags & METAL) != 0u), (flags & (METAL | SKIN)) != 0u), motion);
  if (is_bird(thing) || (flags & 2u) != 0u) { return whole; }
  let place = now * i.at;
  // Only what people built has pieces or metal. On a wide triangle, such as that of a plank, only the part where the rounded
  // normal leaves that of the triangle is at an edge.
  if ((flags & (16u | METAL)) != 0u) {
    let across = length(cross(e1, e2)) / max(length(e1), max(length(e2), distance(now[1], now[2])));
    let rim = mix(1.0, smoothstep(0.02, 0.12, 1.0 - dot(face, rounded)), smoothstep(0.05, 0.12, across));
    whole = aged(whole, place, dot(vec3f(a.bend, b.bend, c.bend), i.at) / size_of(thing) * rim);
  }
  if (thing.bend >= 0.0) { return whole; }
  return settled(whole, place, -thing.bend, distance(place, frame.eye.xyz) / frame.how.w);
}

fn thing_at(number: u32, p: vec2f, eye_way: vec3f, place: vec3f) -> Seen {
  let bare = bare_at(number, p, eye_way);
  // What glows melts it.
  if (frame.sky.z <= 0.0 || bare.through == 2.0 || bare.through == 4.0) { return bare; }
  let one = seen[number >> 7u];
  if ((u32(materials[cluster_of(shape_of(thing_of(one.x).shape), one.y).material * 2u].y) & CLEAN) != 0u) { return bare; }
  return snowed(bare, place, distance(place, frame.eye.xyz) / frame.how.w, bare.through > 0.0 && bare.through <= 1.0);
}

// Two moves of a picture, and how much there is of the second one. They change from place to place, so far away the picture
// does not show that it repeats (Quilez, "texture repetition").
struct Spread {
  a: vec2f,
  b: vec2f,
  part: f32,
}

fn spread_at(uv: vec2f) -> Spread {
  let k = noise2(uv * 0.37) * 8.0;
  let i = floor(k);
  return Spread(sin(vec2f(3.0, 7.0) * i) * 5.0, sin(vec2f(3.0, 7.0) * (i + 1.0)) * 5.0, smoothstep(0.25, 0.75, k - i));
}

fn land_color(uv: vec2f, layer: i32, x: vec2f, y: vec2f, far: f32) -> vec4f {
  let one = textureSampleGrad(colors, repeated, uv, layer, x, y);
  if (far <= 0.0) { return one; }
  let s = spread_at(uv);
  return mix(one, mix(textureSampleGrad(colors, repeated, uv + s.a, layer, x, y), textureSampleGrad(colors, repeated, uv + s.b, layer, x, y), s.part), far);
}

fn land_detail(uv: vec2f, layer: i32, x: vec2f, y: vec2f, far: f32) -> vec4f {
  let one = textureSampleGrad(details, repeated, uv, layer, x, y);
  if (far <= 0.0) { return one; }
  let s = spread_at(uv);
  return mix(one, mix(textureSampleGrad(details, repeated, uv + s.a, layer, x, y), textureSampleGrad(details, repeated, uv + s.b, layer, x, y), s.part), far);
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
  var wall_bump = vec2f(0.0);
  var rough = 0.0;
  var gaps = 0.0;
  // Steep land takes its pictures from the side, or they would be long lines.
  let steep = smoothstep(0.55, 0.8, 1.0 - base.y * base.y);
  let side = select(vec2f(0.0, 1.0), vec2f(1.0, 0.0), abs(base.z) > abs(base.x) * (0.7 + 0.6 * noise2(place.xz * 0.6)));
  let wall = vec2f(dot(place.xz, side), -place.y);
  let wall_x = vec2f(clamp(dot(x.xz, side), -most, most), clamp(-x.y, -most, most));
  let wall_y = vec2f(clamp(dot(y.xz, side), -most, most), clamp(-y.y, -most, most));
  let spread = smoothstep(25.0, 70.0, far);
  for (var i = 0; i < 8; i++) {
    if (much[i] <= 0.0) { continue; }
    let m = materials[i * 2];
    var again = vec3f(0.0);
    var c = vec4f(0.0);
    var d = vec4f(0.0);
    if (steep < 1.0) {
      c = land_color(place.xz / m.z, i, dx / m.z, dy / m.z, spread) * (1.0 - steep);
      d = land_detail(place.xz / m.z, i, dx / m.z, dy / m.z, spread) * (1.0 - steep);
      again = textureSampleGrad(colors, repeated, place.xz.yx / m.z * 0.13, i, dx.yx / m.z * 0.13, dy.yx / m.z * 0.13).rgb * (1.0 - steep);
      bump += (d.xy * 2.0 - (1.0 - steep)) * much[i];
    }
    if (steep > 0.0) {
      c += land_color(wall / m.z, i, wall_x / m.z, wall_y / m.z, spread) * steep;
      let on_wall = land_detail(wall / m.z, i, wall_x / m.z, wall_y / m.z, spread) * steep;
      again += textureSampleGrad(colors, repeated, wall.yx / m.z * 0.13, i, wall_x.yx / m.z * 0.13, wall_y.yx / m.z * 0.13).rgb * steep;
      wall_bump += (on_wall.xy * 2.0 - steep) * much[i];
      d += on_wall;
    }
    // The same picture much larger hides that it repeats far away.
    let mean = textureSampleLevel(colors, repeated, vec2f(0.5), i, 11.0).rgb;
    color += mix(c.rgb, c.rgb * again / max(mean, vec3f(0.02)), 0.2 + 0.4 * smoothstep(20.0, 150.0, far)) * materials[i * 2 + 1].rgb * much[i];
    rough += d.z * much[i];
    gaps += d.w * much[i];
  }
  let mark = mark_at(place.xz);
  if (mark.y > 0.0 && frame.marks.z <= 0.0) {
    // Pressed earth is darker and smoother.
    color *= 1.0 - 0.5 * mark.y;
    rough *= 1.0 - 0.2 * mark.y;
  } else if (mark.y > 0.0) {
    let i = u32(frame.marks_below.x);
    let m = materials[i * 2u];
    let c = textureSampleGrad(colors, repeated, place.xz / m.z, i, dx / m.z, dy / m.z).rgb * materials[i * 2u + 1u].rgb;
    // Some snow stays in it.
    let part = 0.82 * smoothstep(0.25, 0.6, mark.y + (fbm2(place.xz * 14.0, 4) - 0.47) * 0.8);
    color = mix(color, c, part);
    rough = mix(rough, 0.7, part);
  }
  // Large patches, so that the pictures do not show that they repeat.
  color *= 0.7 + 0.6 * fbm2(place.xz * 0.23, 3);
  // Far away the plants on the land are not drawn: their tufts and the patches of other kinds are tones of the land.
  let wild = smoothstep(50.0, 160.0, far) * (1.0 - steep);
  if (wild > 0.0) {
    let pixel = far / frame.how.w;
    let tufts = (noise2(place.xz * 0.9) - 0.5) * clamp(1.1 / pixel - 0.5, 0.0, 1.0) + (noise2(place.xz * 0.31 + 7.0) - 0.5) * clamp(3.2 / pixel - 0.5, 0.0, 1.0);
    let patches = fbm2(place.xz * 0.045 + 31.0, 4);
    let kinds = mix(vec3f(0.62, 0.78, 0.7), vec3f(1.3, 1.08, 0.8), smoothstep(0.35, 0.65, patches));
    color *= mix(vec3f(1.0), kinds * max(0.8 + tufts * 1.1, 0.2), wild);
  }
  // Snow lies on high mountains where they are not too steep.
  if (AROUND && place.y > frame.world.y - 250.0) {
    let up = (place.y - frame.world.y) / 220.0 + (fbm2(place.xz * 0.012, 5) - 0.47) * 2.6;
    let lies = smoothstep(0.0, 0.5, up) * smoothstep(0.58, 0.76, base.y + (fbm2(place.xz * 0.06, 4) - 0.47) * 0.35);
    color = mix(color, vec3f(0.8, 0.84, 0.9), lies);
    rough = mix(rough, 0.8, lies);
    gaps = mix(gaps, 1.0, lies);
    bump *= 1.0 - 0.8 * lies;
    wall_bump *= 1.0 - 0.8 * lies;
  }
  // The two ways of a picture on the land and on a wall, each on the slope. v goes along z and down, and the green of a normal
  // goes the other way.
  let tilt = vec3f(bump.x, wall_bump.y, -bump.y) + wall_bump.x * vec3f(side.x, 0.0, side.y);
  var n = normalize(tilt - base * dot(tilt, base) + base * sqrt(max(1.0 - dot(tilt, tilt), 0.04)));
  if (frame.marks.z > 0.0 || frame.marks_below.w > 0.0) {
    let by = max(0.016, far / frame.how.w);
    let slope = vec2f(mark_at(place.xz + vec2f(by, 0.0)).x - mark_at(place.xz - vec2f(by, 0.0)).x, mark_at(place.xz + vec2f(0.0, by)).x - mark_at(place.xz - vec2f(0.0, by)).x) / (2.0 * by);
    n = normalize(n + vec3f(slope.x, 0.0, slope.y));
    gaps *= 1.0 - 0.6 * clamp(mark.x / 0.08, 0.0, 1.0);
  }
  // Earth and small stones throw light back less like a mirror than their pictures say when one looks along them.
  return Seen(color, gaps, n, base, base, mix(rough, 1.0, 0.6), 0.0, on_screen(place, frame.still) - on_screen(place, frame.before));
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
  if ((number & LAND) != 0u) { textureStore(pixels, id.xy, vec4u(pack(wetted(land_seen(place, p, eye_way), place))) & vec4u(~BODY, vec3u(0xffffffffu))); }
  else {
    var out = pack(wetted(thing_at(number, p, eye_way, place), place));
    let body = shape_of(thing_of(seen[number >> 7u].x).shape).before > 0u;
    out.x = select(out.x & ~BODY, out.x | BODY, body);
    textureStore(pixels, id.xy, out);
  }
}
