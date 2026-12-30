// The room behind the glass of a window. No model of it exists: a line from the eye goes on through the glass into a box with a
// floor, walls, beams, some furniture, and curtains, so the room moves behind the window as a real one does (van Dongen,
// "interior mapping"). x goes along the wall from the middle of the window, y up from its sill, and z into the room.

struct Window {
  // Its number, its height, and half of its width in metres.
  own: u32,
  high: f32,
  half_wide: f32,
}

// What `glazed` in mason.rift wrote into a corner of the glass.
fn window_of(uv: vec2f) -> Window {
  let k = vec2u(floor(uv / 16.0));
  return Window(k.x & 31u, f32(k.y) * 0.25, f32(k.x >> 5u) * 0.05);
}

// Where a corner is, in metres from the middle of the sill.
fn on_glass(uv: vec2f) -> vec2f {
  let k = uv - floor(uv / 16.0) * 16.0;
  return vec2f(k.x - 8.0, 15.0 - k.y);
}

struct Wall {
  far: f32,
  normal: vec3f,
  color: vec3f,
}

fn nearer(a: Wall, b: Wall) -> Wall {
  if (b.far > 0.0 && b.far < a.far) { return b; }
  return a;
}

// A box from `low` to `high` that the line meets from outside.
fn chest(from: vec3f, way: vec3f, low: vec3f, high: vec3f, color: vec3f) -> Wall {
  let a = (low - from) / way;
  let b = (high - from) / way;
  let near = min(a, b);
  let last = max(a, b);
  let first = max(near.x, max(near.y, near.z));
  if (first <= 0.0 || first > min(last.x, min(last.y, last.z))) { return Wall(-1.0, vec3f(0.0), color); }
  var n = vec3f(0.0, 0.0, -sign(way.z));
  if (first == near.x) { n = vec3f(-sign(way.x), 0.0, 0.0); }
  else if (first == near.y) { n = vec3f(0.0, -sign(way.y), 0.0); }
  return Wall(first, n, color);
}

struct Room {
  light: vec3f,
  // How far behind the glass the place is that one sees.
  far: f32,
}

// `day` is the light of the sky outside, and `lit` how many of the rooms have a lamp.
fn room_seen(w: Window, thing: u32, at: vec2f, way_in: vec3f, day: vec3f, lit: f32) -> Room {
  let own = w.own * 64u + thing * 4099u;
  // No part of the way is 0, so nothing divides by it.
  let way = select(way_in, vec3f(1.0e-5), abs(way_in) < vec3f(1.0e-5));
  let from = vec3f(at, 0.0);
  let lamp_on = chance(own + 1u) < lit;
  let low = vec3f(-w.half_wide - 0.5 - 1.6 * chance(own + 2u), -0.95, 0.0);
  let high = vec3f(w.half_wide + 0.5 + 1.6 * chance(own + 3u), max(w.high + 0.35, 1.7), 2.8 + 1.8 * chance(own + 4u));
  let lamp = vec3f(mix(low.x, high.x, 0.3 + 0.4 * chance(own + 5u)), min(high.y - 0.65, 1.5), high.z * 0.55);
  let lamp_light = select(vec3f(0.0), vec3f(1.15, 0.56, 0.19) * (0.7 + 0.6 * chance(own + 6u)), lamp_on);
  let area = 2.0 * w.half_wide * w.high;
  let cloth = mix(vec3f(0.5, 0.42, 0.3), mix(vec3f(0.42, 0.07, 0.05), vec3f(0.1, 0.18, 0.26), step(0.5, chance(own + 8u))), step(0.4, chance(own + 7u)));

  // Curtains hang just behind the glass and leave a part of it open, or none.
  let hang = 0.12;
  let on_hang = from + way * hang / way.z;
  let drawn = chance(own + 9u);
  var open = w.half_wide * (0.55 + 0.4 * chance(own + 10u));
  if (drawn < 0.18) { open = 0.0; }
  if (drawn > 0.6) { open = 100.0; }
  let fold = sin(on_hang.x * 46.0 + sin(on_hang.y * 1.7 + f32(own & 255u)) * 1.2);
  if (abs(on_hang.x) > open + fold * 0.015 + 0.05 * on_hang.y / max(w.high, 0.5)) {
    let to = lamp - on_hang;
    let through = lamp_light * 0.3 / (dot(to, to) + 0.3);
    return Room(cloth * (day * 0.4 * (0.75 + 0.25 * fold) + through * (0.8 - 0.2 * fold)), hang / way.z);
  }

  // The walls, the floor, and the ceiling.
  let end = (select(low, high, way > vec3f(0.0)) - from) / way;
  var met = Wall(end.z, vec3f(0.0, 0.0, -1.0), vec3f(0.0));
  if (end.x < met.far) { met = Wall(end.x, vec3f(-sign(way.x), 0.0, 0.0), vec3f(0.0)); }
  if (end.y < met.far) { met = Wall(end.y, vec3f(0.0, -sign(way.y), 0.0), vec3f(0.0)); }
  let on = from + way * met.far;
  let wood = vec3f(0.22, 0.12, 0.065);
  if (met.normal.y > 0.5) {
    met.color = wood * (0.6 + 0.7 * chance(own + 100u + u32((on.x - low.x) * 6.0))) * (0.6 + 0.8 * noise2(on.xz * vec2f(40.0, 3.0))) * smoothstep(0.0, 0.04, fract((on.x - low.x) * 6.0));
    // A rug.
    if (abs(on.x - lamp.x) < 0.9 && abs(on.z - lamp.z) < 0.65) { met.color = cloth * (0.7 + 0.3 * step(0.12, min(0.9 - abs(on.x - lamp.x), 0.65 - abs(on.z - lamp.z)))); }
  } else if (met.normal.y < -0.5) {
    met.color = wood * 0.7 * (0.7 + 0.6 * chance(own + 500u + u32((on.z + 1.0) * 5.0))) * smoothstep(0.0, 0.08, fract((on.z + 1.0) * 5.0));
  } else {
    let u = select(on.x, on.z, abs(met.normal.x) > 0.5);
    // Old plaster, with soot below the ceiling and a rough grain.
    let worn = fbm2(vec2f(u, on.y) * 1.6 + f32(own & 63u), 5);
    met.color = vec3f(0.44, 0.35, 0.25) * (0.45 + 1.1 * worn) * (0.85 + 0.3 * noise2(vec2f(u, on.y) * 38.0));
    met.color *= 1.0 - 0.45 * smoothstep(0.9, 0.0, high.y - on.y + worn * 0.5);
    // Boards cover the low part, and a picture or a cloth hangs above them.
    if (on.y < 0.1) { met.color = wood * (0.7 + 0.5 * chance(own + 200u + u32((u + 8.0) * 5.0))) * (0.6 + 0.8 * noise2(vec2f(u * 40.0, on.y * 3.0))) * smoothstep(0.0, 0.06, fract((u + 8.0) * 5.0)); }
    let hung = vec2f(u - select(0.4 * low.x, 0.55 * high.z, abs(met.normal.x) > 0.5), on.y - 0.85);
    let edge = max(abs(hung.x) - 0.32, abs(hung.y) - 0.42);
    if (edge < 0.0 && chance(own + 11u) < 0.75) { met.color = select(cloth * (0.5 + fbm2(hung * 9.0 + f32(own & 31u), 3)), vec3f(0.35, 0.22, 0.07), edge > -0.05); }
  }
  // Beams below the ceiling go to the back.
  for (var i = 0; i < 3; i++) {
    let x = mix(low.x, high.x, (f32(i) + 0.5) / 3.0);
    met = nearer(met, chest(from, way, vec3f(x - 0.08, high.y - 0.16, 0.2), vec3f(x + 0.08, high.y + 1.0, high.z + 1.0), wood * 0.7));
  }
  // A table with two legs, and what stands on it.
  let t = vec3f(lamp.x, -0.2, lamp.z);
  let table_low = t + vec3f(-0.6, -0.05, -0.36);
  let table_high = t + vec3f(0.6, 0.0, 0.36);
  met = nearer(met, chest(from, way, table_low, table_high, wood * 1.5));
  for (var i = 0; i < 2; i++) {
    let x = t.x + f32(i) * 1.0 - 0.5;
    met = nearer(met, chest(from, way, vec3f(x - 0.04, low.y, t.z - 0.3), vec3f(x + 0.04, t.y - 0.05, t.z + 0.3), wood));
  }
  let put = t.x - 0.4 + 0.5 * chance(own + 12u);
  met = nearer(met, chest(from, way, vec3f(put, t.y, t.z - 0.15), vec3f(put + 0.26, t.y + 0.1 + 0.16 * chance(own + 13u), t.z + 0.05), cloth * 0.9));
  // A cupboard at the back with shelves.
  let side = select(low.x + 0.1, high.x - 1.0, chance(own + 14u) < 0.5);
  let shelves_low = vec3f(side, low.y, high.z - 0.45);
  let shelves_high = vec3f(side + 0.9, min(0.95, high.y - 0.3), high.z);
  var board = chest(from, way, shelves_low, shelves_high, wood * 1.2);
  if (board.far > 0.0 && board.normal.z < -0.5) {
    let q = from + way * board.far - vec3f(side, low.y, 0.0);
    let cell = vec2f(q.x * 9.0, q.y / 0.38);
    let tall = 0.45 + 0.4 * chance(own + 300u + u32(cell.x) * 7u + u32(cell.y) * 31u);
    let book = chance(own + 400u + u32(cell.x) * 5u + u32(cell.y) * 17u);
    if (fract(cell.y) > 0.1) {
      board.color = select(vec3f(0.02), mix(vec3f(0.35, 0.1, 0.05), vec3f(0.12, 0.2, 0.2), book) * (0.5 + book), fract(cell.y) < tall && fract(cell.x) > 0.08);
    }
  }
  met = nearer(met, board);

  // The lamp itself is a small ball.
  let to_lamp = lamp - from;
  let along = dot(to_lamp, way);
  let beside = dot(to_lamp, to_lamp) - along * along;
  if (lamp_on && along > 0.0 && along < met.far && beside < 0.0064) { return Room(lamp_light * 10.0, along); }

  let place = from + way * met.far;
  let to = lamp - place;
  let far2 = dot(to, to);
  // The table and the cupboard keep the light of the lamp from what is behind them.
  let start = place + met.normal * 0.01;
  let to_light = (lamp - start) + vec3f(1.0e-5);
  let top = chest(start, to_light, table_low, table_high, wood);
  let shelves = chest(start, to_light, shelves_low, shelves_high, wood);
  let open_to = select(1.0, 0.0, (top.far > 0.0 && top.far < 1.0) || (shelves.far > 0.0 && shelves.far < 1.0));
  var light = lamp_light * (open_to * max(dot(to, met.normal), 0.0) / sqrt(far2) / (far2 + 0.15) + 0.07);
  // The day comes in through the window, and through others of the room.
  let gone = vec3f(0.0, w.high * 0.5, 0.0) - place;
  let gone2 = dot(gone, gone);
  let facing = max(dot(gone, met.normal), 0.0) * max(-gone.z, 0.0) / max(gone2, 1.0e-3);
  light += day * (area * facing / (PI * gone2 + area) * 1.5 + 0.06 + 0.05 * area);
  // Corners get less of it.
  let from_low = place - low;
  let from_high = high - place;
  let corner = min(min(max(from_low.x, 0.0), max(from_high.x, 0.0)) + abs(met.normal.x), min(max(from_low.y, 0.0), max(from_high.y, 0.0)) + abs(met.normal.y));
  light *= 0.55 + 0.45 * smoothstep(0.0, 0.5, corner);
  return Room(met.color * light, met.far);
}
