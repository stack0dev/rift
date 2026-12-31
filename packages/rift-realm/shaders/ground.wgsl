// The materials of the land: up to eight, which are the first of `materials`. land_cover says how much of each there is.
// Each has a height map, and where two meet, the one that stands higher shows, so earth lies between stones.

struct Mixed {
  much: array<f32, 8>,
  height: f32,
}

// How much there is of each of the materials at a place.
struct Cover {
  a: vec4f,
  b: vec4f,
}

fn cover_in(p: vec2f, i: i32) -> Cover {
  let uv = (p / f32(1u << u32(i)) + 0.5) / f32(LEVEL_SIDE);
  return Cover(textureSampleLevel(level_covers, repeated, uv, i * 2, 0.0), textureSampleLevel(level_covers, repeated, uv, i * 2 + 1, 0.0));
}

fn cover_mix(a: Cover, b: Cover, part: f32) -> Cover { return Cover(mix(a.a, b.a, part), mix(a.b, b.b, part)); }

fn cover_at(p: vec2f) -> Cover {
  let own = own_land(p);
  var out = Cover(vec4f(0.0), vec4f(0.0));
  if (own < 1.0) {
    let q = in_levels(p);
    let level = level_at(q);
    out = cover_in(q, level.i);
    if (level.next > 0.0) { out = cover_mix(out, cover_in(q, level.i + 1), level.next); }
  }
  if (own > 0.0) {
    let uv = land_uv(p);
    out = cover_mix(out, Cover(textureSampleLevel(land_cover, smooth_edge, uv, 0, 0.0), textureSampleLevel(land_cover, smooth_edge, uv, 1, 0.0)), own);
  }
  return out;
}

fn mix_at(p: vec2f, level: f32) -> Mixed {
  let cover = cover_at(p + (vec2f(noise2(p * 2.3), noise2(p * 2.3 + 31.7)) - 0.5) * 0.7);
  let a = cover.a;
  let b = cover.b;
  var much = array<f32, 8>(a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w);
  var heights = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  var top = 0.0;
  for (var i = 0; i < 8; i++) {
    if (much[i] < 0.02) {
      much[i] = 0.0;
      continue;
    }
    let m = materials[i * 2];
    heights[i] = textureSampleLevel(bumps, repeated, p / m.z, i, level).x;
    much[i] += heights[i] * 0.55 * min(much[i] * 8.0, 1.0);
    top = max(top, much[i]);
  }
  var sum = 0.0;
  for (var i = 0; i < 8; i++) {
    much[i] = max(much[i] - top + 0.12, 0.0);
    sum += much[i];
  }
  var height = 0.0;
  for (var i = 0; i < 8; i++) {
    much[i] /= sum;
    height += much[i] * (heights[i] - 0.5) * materials[i * 2].w;
  }
  return Mixed(much, height);
}

// --- Tracks ---

// `tracks` has a cell for each 1/64 of a metre of a square of 32 metres. The land goes over it again and again, and each cell
// says which of the squares its foot was in, so old tracks do not come back in another place. It has how deep the place is, or
// how high a rim is, how much the foot covered it, and when.
const TRACK_FINE = 64.0;
const TRACK_SIDE = 2048;
const TRACK_MOST = 0.15;

fn track_index(c: vec2i) -> i32 { return (c.x & (TRACK_SIDE - 1)) + (c.y & (TRACK_SIDE - 1)) * TRACK_SIDE; }

fn track_square(c: vec2i) -> u32 { return u32((c.x >> 11u) & 255) | (u32((c.y >> 11u) & 255) << 8u); }

fn track_packed(t: vec2f, c: vec2i, time: f32) -> vec2u {
  let deep = u32(clamp(t.x / TRACK_MOST, -1.0, 1.0) * 511.0 + 512.5);
  return vec2u(deep | (u32(clamp(t.y, 0.0, 1.0) * 63.0 + 0.5) << 10u) | (track_square(c) << 16u), bitcast<u32>(time));
}

// What is left of the track in a cell: the metres that it is deep, below 0 for a rim, and how much the foot shows.
fn track_of(cell: vec2u, c: vec2i, time: f32) -> vec2f {
  if ((cell.x & 1023u) == 0u || (cell.x >> 16u) != track_square(c)) { return vec2f(0.0); }
  let left = clamp(1.0 - (time - bitcast<f32>(cell.y)) / frame.marks_below.z, 0.0, 1.0);
  return vec2f((f32(cell.x & 1023u) - 512.0) / 511.0 * TRACK_MOST, f32((cell.x >> 10u) & 63u) / 63.0) * left;
}

fn track_at(p: vec2f) -> vec2f {
  let far = distance(p, frame.eye.xz);
  if (frame.marks_below.w <= 0.0 || far > 15.0) { return vec2f(0.0); }
  let at = p * TRACK_FINE - 0.5;
  let c = vec2i(floor(at));
  let f = at - floor(at);
  let c1 = c + vec2i(1, 0);
  let c2 = c + vec2i(0, 1);
  let c3 = c + vec2i(1, 1);
  let time = frame.eye.w;
  let low = mix(track_of(tracks[track_index(c)], c, time), track_of(tracks[track_index(c1)], c1, time), f.x);
  let high = mix(track_of(tracks[track_index(c2)], c2, time), track_of(tracks[track_index(c3)], c3, time), f.x);
  return mix(low, high, f.y) * (1.0 - smoothstep(12.0, 15.0, far));
}

// The mark at a place: the metres that it is deep, and how much of what is below shows, from 0 to 1.
fn mark_at(p: vec2f) -> vec2f {
  let old = old_mark_at(p);
  let track = track_at(p);
  // A foot in a rut goes in less. In snow the earth shows in parts of the track, and other land is dark in all of it.
  return vec2f(old.x + track.x * select(1.0, 0.5, old.x > 0.03), max(old.y, select(track.y, track.y * 0.75 * smoothstep(0.25, 0.7, noise2(p * 17.0 + 3.0)), frame.marks.z > 0.0)));
}

// The marks that the scene came with.
fn old_mark_at(p: vec2f) -> vec2f {
  if (frame.marks.z <= 0.0) { return vec2f(0.0); }
  let uv = (p - frame.marks.xy) / frame.marks.z;
  if (any(uv <= vec2f(0.0)) || any(uv >= vec2f(1.0))) { return vec2f(0.0); }
  return textureSampleLevel(land_marks, smooth_edge, uv, 0.0).xy * vec2f(frame.marks.w, 1.0);
}

fn bump_at(p: vec2f, level: f32) -> f32 {
  // Far away the bumps are smaller than a cell.
  if (level > 7.0) { return 0.0; }
  return mix_at(p, level).height - mark_at(p).x;
}
