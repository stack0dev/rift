// Makes the pictures of the materials, the light and shade of the land, and the sky with its clouds. This is done once,
// when the page starts.

struct Job {
  material: i32,
  size: i32,
}

// --- Noise that repeats ---

fn slope_at(p: vec2i, period: i32, seed: i32) -> vec2f {
  let q = ((p % period) + period) % period;
  let a = chance2(q, seed).x * 6.2831853;
  return vec2f(cos(a), sin(a));
}

fn wave(p: vec2f, period: i32, seed: i32) -> f32 {
  let i = vec2i(floor(p));
  let f = fract(p);
  let u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  let a = dot(slope_at(i, period, seed), f);
  let b = dot(slope_at(i + vec2i(1, 0), period, seed), f - vec2f(1.0, 0.0));
  let c = dot(slope_at(i + vec2i(0, 1), period, seed), f - vec2f(0.0, 1.0));
  let d = dot(slope_at(i + vec2i(1, 1), period, seed), f - vec2f(1.0, 1.0));
  return mix(mix(a, b, u.x), mix(c, d, u.x), u.y) * 1.5;
}

fn waves(uv: vec2f, period: i32, parts: i32, seed: i32) -> f32 {
  var sum = 0.0;
  var much = 0.5;
  var n = period;
  for (var i = 0; i < parts; i++) {
    sum += wave(uv * f32(n), n, seed + i) * much;
    n *= 2;
    much *= 0.5;
  }
  return sum;
}

fn sharp(uv: vec2f, period: i32, parts: i32, seed: i32) -> f32 {
  var sum = 0.0;
  var much = 0.5;
  var n = period;
  for (var i = 0; i < parts; i++) {
    let r = 1.0 - abs(wave(uv * f32(n), n, seed + i));
    sum += r * r * much;
    n *= 2;
    much *= 0.5;
  }
  return sum;
}

/// The nearest point and the next one of a grid whose points are moved by chance, and a number of the nearest.
fn cells(uv: vec2f, wide: i32, high: i32, seed: i32) -> vec3f {
  let p = uv * vec2f(f32(wide), f32(high));
  let i = vec2i(floor(p));
  var first = 9.0;
  var second = 9.0;
  var own = 0.0;
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let c = i + vec2i(x, y);
      let q = vec2i(((c.x % wide) + wide) % wide, ((c.y % high) + high) % high);
      let k = chance2(q, seed);
      let d = distance(p, vec2f(c) + 0.12 + 0.76 * k.xy);
      if (d < first) { second = first; first = d; own = k.z; } else if (d < second) { second = d; }
    }
  }
  return vec3f(first, second, own);
}

// --- The materials ---

/// Round stones that lie on each other: the height at a point, and the number of the stone on top.
fn stones(uv: vec2f, wide: i32, seed: i32, rare: f32) -> vec2f {
  let p = uv * f32(wide);
  let i = vec2i(floor(p));
  var top = vec2f(0.0);
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let c = i + vec2i(x, y);
      let q = ((c % wide) + wide) % wide;
      let k = chance2(q, seed);
      let m = chance2(q, seed + 1);
      if (m.z < rare) { continue; }
      let way = p - vec2f(c) - 0.2 - 0.6 * k.xy;
      let turn = k.z * PI;
      let along = vec2f(way.x * cos(turn) + way.y * sin(turn), way.y * cos(turn) - way.x * sin(turn));
      // No stone is a perfect egg.
      let bump = 1.0 + 0.10 * sin(atan2(along.y, along.x) * 3.0 + m.x * 6.0) + 0.06 * sin(atan2(along.y, along.x) * 5.0 + m.y * 6.0);
      let size = (0.30 + 0.34 * m.x) * bump;
      let r = length(along / vec2f(size, size * (0.62 + 0.3 * m.y)));
      if (r >= 1.0) { continue; }
      let h = pow(1.0 - r * r, 0.42) * (0.55 + 0.45 * fract(k.z * 7.3));
      if (h > top.x) { top = vec2f(h, k.z); }
    }
  }
  return top;
}

struct Beach {
  high: f32,
  own: f32,
}

/// Three sizes of stones with coarse sand between them.
fn beach(uv: vec2f) -> Beach {
  var out = Beach(0.13 + 0.10 * waves(uv, 24, 4, 40), -1.0);
  let a = stones(uv, 8, 44, 0.42);
  let b = stones(uv, 19, 46, 0.18);
  let c = stones(uv, 46, 48, 0.08);
  if (c.x * 0.30 > out.high) { out = Beach(c.x * 0.30, c.y); }
  if (b.x * 0.52 > out.high) { out = Beach(b.x * 0.52, b.y); }
  if (a.x * 0.88 > out.high) { out = Beach(a.x * 0.88, a.y); }
  return out;
}

@group(0) @binding(0) var<uniform> job: Job;
@group(0) @binding(1) var color_out: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(2) var detail_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8)
fn material(@builtin(global_invocation_id) id: vec3u) {
  let size = f32(job.size);
  if (id.x >= u32(job.size) || id.y >= u32(job.size)) { return; }
  let uv = (vec2f(id.xy) + 0.5) / size;
  if (job.material == CHANCE) {
    let a = vec4f(waves(uv, 4, 6, 200), waves(uv, 8, 5, 210), waves(uv, 32, 3, 220), waves(uv, 3, 2, 230));
    textureStore(color_out, id.xy, a * 0.7 + 0.5);
    textureStore(detail_out, id.xy, vec4f(chance2(vec2i(id.xy), 5), sharp(uv, 6, 5, 240)));
    return;
  }
  let e = 1.0 / 1024.0;
  let h = high(job.material, uv);
  let dx = high(job.material, uv + vec2f(e, 0.0)) - high(job.material, uv - vec2f(e, 0.0));
  let dy = high(job.material, uv + vec2f(0.0, e)) - high(job.material, uv - vec2f(0.0, e));
  let f = feel(job.material);
  let slope = vec2f(dx, dy) / (2.0 * e) * f.y;
  let bent = slope / sqrt(1.0 + dot(slope, slope));
  // Low parts between high ones get less light.
  var mean = 0.0;
  for (var i = 0; i < 8; i++) {
    let a = f32(i) * 0.7854;
    mean += high(job.material, uv + vec2f(cos(a), sin(a)) * 0.012);
  }
  let shade = saturate(1.0 - max(0.0, mean / 8.0 - h) * 2.6);
  textureStore(color_out, id.xy, vec4f(sqrt(max(tone(job.material, uv, h), vec3f(0.0))), saturate(h)));
  textureStore(detail_out, id.xy, vec4f(bent * 0.5 + 0.5, f.x, shade));
}

@group(0) @binding(0) var larger: texture_2d<f32>;
@group(0) @binding(1) var smaller: texture_storage_2d<rgba8unorm, write>;
@group(0) @binding(1) var smaller_light: texture_storage_2d<rgba16float, write>;

fn mean_of(id: vec2u) -> vec4f {
  let p = vec2i(id) * 2;
  return (textureLoad(larger, p, 0) + textureLoad(larger, p + vec2i(1, 0), 0) + textureLoad(larger, p + vec2i(0, 1), 0) + textureLoad(larger, p + vec2i(1, 1), 0)) * 0.25;
}

@compute @workgroup_size(8, 8)
fn shrink(@builtin(global_invocation_id) id: vec3u) { textureStore(smaller, id.xy, mean_of(id.xy)); }

@compute @workgroup_size(8, 8)
fn shrink_light(@builtin(global_invocation_id) id: vec3u) { textureStore(smaller_light, id.xy, mean_of(id.xy)); }

// --- The land: its slopes, the shadows of the hills, and how much sky it sees ---

@group(0) @binding(3) var light_out: texture_storage_2d<rgba16float, write>;

fn facts(p: vec2f, step: f32) -> vec4f {
  let h = land_height(p);
  let slope = vec2f(land_height(p + vec2f(step, 0.0)) - land_height(p - vec2f(step, 0.0)), land_height(p + vec2f(0.0, step)) - land_height(p - vec2f(0.0, step))) / (2.0 * step);
  let sun = frame.sun.xyz;
  let way = normalize(sun.xz);
  let falls = sun.y / length(sun.xz);
  var top = -60.0;
  var t = step * 1.5;
  for (var i = 0; i < 190; i++) {
    top = max(top, max(land_height(p + way * t), 0.0) - t * falls - h);
    t = t * 1.03 + step * 0.35;
    if (t > 5200.0) { break; }
  }
  var open = 0.0;
  for (var i = 0; i < 12; i++) {
    let a = f32(i) * 0.5236;
    let d = vec2f(cos(a), sin(a));
    var most = 0.0;
    var r = step * 2.0;
    for (var k = 0; k < 10; k++) {
      most = max(most, (land_height(p + d * r) - h) / r);
      r *= 1.7;
    }
    open += 1.0 - most / sqrt(1.0 + most * most);
  }
  return vec4f(slope, max(top, -60.0), open / 12.0);
}

@compute @workgroup_size(8, 8)
fn near_light(@builtin(global_invocation_id) id: vec3u) {
  let size = textureDimensions(near_map);
  if (id.x >= size.x || id.y >= size.y) { return; }
  textureStore(light_out, id.xy, facts((vec2f(id.xy) - vec2f(size - 1u) * 0.5) * 0.5, 0.5));
}

@compute @workgroup_size(8, 8)
fn far_light(@builtin(global_invocation_id) id: vec3u) {
  let size = textureDimensions(far_map);
  if (id.x >= size.x || id.y >= size.y) { return; }
  textureStore(light_out, id.xy, facts((vec2f(id.xy) - vec2f(size - 1u) * 0.5) * 12.0, 12.0));
}

// --- The sky ---

fn puffs(p: vec3f, parts: i32) -> f32 {
  var sum = 0.0;
  var much = 0.5;
  var q = p;
  for (var i = 0; i < parts; i++) {
    sum += noise3(q) * much;
    q = vec3f(q.x * 1.62 - q.z * 1.22, q.y * 2.07 + 3.7, q.x * 1.22 + q.z * 1.62);
    much *= 0.52;
  }
  return sum;
}

@compute @workgroup_size(8, 8)
fn heaven(@builtin(global_invocation_id) id: vec3u) {
  let size = textureDimensions(light_out);
  let uv = (vec2f(id.xy) + 0.5) / vec2f(size);
  let a = (uv.x - 0.5) * 2.0 * PI;
  let y = pow(uv.y, 1.5);
  let flat = sqrt(max(0.0, 1.0 - y * y));
  let dir = vec3f(cos(a) * flat, y, sin(a) * flat);
  let sun = frame.sun.xyz;
  var c = glow(dir, sun);
  let toward = saturate(dot(dir, sun));
  if (y > 0.012) {
    // Thin high clouds of ice, drawn out by the wind.
    let p = dir.xz / (y + 0.06) * 2.2;
    let q = vec2f(p.x * 0.8 + p.y * 0.6, p.y * 0.8 - p.x * 0.6);
    let thin = puffs(vec3f(q.x * 0.35, 4.0, q.y * 1.9 + 0.6 * noise3(vec3f(q * 0.6, 9.0))), 6);
    let much = smoothstep(0.02, 0.55, thin + 0.35 * noise3(vec3f(q * 0.22, 2.0))) * smoothstep(0.02, 0.2, y);
    c = mix(c, ice(toward), much * 0.62);
    // Low clouds, which the sun lights from the side and from below.
    let begins = CLOUD_LOW / y;
    let to = min(CLOUD_HIGH / y, begins + 9000.0);
    let steps = 44;
    let part = (to - begins) / f32(steps);
    var left = 1.0;
    var light = vec3f(0.0);
    let start = chance2(vec2i(id.xy), 3).x;
    for (var i = 0; i < steps; i++) {
      let at = dir * (begins + (f32(i) + start) * part);
      let d = cloud(at, 6);
      if (d <= 0.001) { continue; }
      var deep = 0.0;
      for (var k = 1; k <= 6; k++) { deep += cloud(at + sun * f32(k * k) * 34.0, 4) * f32(2 * k - 1) * 34.0; }
      let bright = exp(-deep * 0.0042) + 0.32 * exp(-deep * 0.0009);
      let up = saturate((at.y - CLOUD_LOW) / (CLOUD_HIGH - CLOUD_LOW));
      let own = cloud_light(bright, toward, up);
      let hides = 1.0 - exp(-d * part * 0.0075);
      light += left * hides * own;
      left *= 1.0 - hides;
      if (left < 0.01) { break; }
    }
    // Clouds that are far away go into the haze.
    let near = exp(-begins / 21000.0);
    c = mix(c, c * left + light, near);
  }
  textureStore(light_out, id.xy, vec4f(c, 1.0));
}
// The materials of the green hills, and their clouds.

/// The height of a material between 0 and 1.
fn high(material: i32, uv: vec2f) -> f32 {
  switch material {
    case 0: {
      let bent = uv + 0.03 * vec2f(waves(uv, 5, 4, 10), waves(uv, 5, 4, 14));
      return 0.45 + 0.34 * waves(bent, 9, 4, 18) + 0.42 * waves(vec2f(bent.x, bent.y), 64, 3, 22);
    }
    case 1: {
      let bent = uv + 0.05 * vec2f(waves(uv, 4, 4, 20), waves(uv, 4, 4, 25));
      let c = cells(bent, 5, 7, 28);
      let crack = smoothstep(0.0, 0.13, c.y - c.x);
      let d = cells(bent + 0.31, 13, 17, 29);
      let small = smoothstep(0.0, 0.2, d.y - d.x);
      let plate = c.z * 0.28 + 0.12 * d.z;
      return 0.22 + plate * crack + 0.20 * sharp(bent, 4, 7, 30) + 0.10 * small * crack + 0.16 * waves(uv, 12, 5, 37);
    }
    case 2: { return beach(uv).high; }
    case 3: {
      let bent = uv + vec2f(0.035 * waves(uv, 5, 4, 50), 0.05 * waves(uv, 4, 3, 54));
      let c = cells(bent, 14, 4, 57);
      let plate = smoothstep(0.03, 0.42, c.y - c.x);
      return 0.12 + plate * (0.55 + 0.2 * c.z) + 0.22 * waves(uv, 16, 4, 58);
    }
    case 4: {
      let grain = wave(vec2f(uv.x * 48.0 + 1.6 * waves(uv, 3, 3, 60), uv.y * 4.0), 48, 63) * 0.5 + wave(vec2f(uv.x * 128.0, uv.y * 6.0), 128, 64) * 0.4;
      let split = smoothstep(0.55, 0.8, wave(vec2f(uv.x * 22.0, uv.y * 2.0), 22, 66));
      return 0.6 + 0.26 * grain - 0.5 * split;
    }
    case 5: {
      let p = uv * 64.0 * PI * 2.0;
      let over = sin(p.x) * sin(p.y);
      return 0.5 + 0.24 * over + 0.16 * abs(sin(p.x + p.y)) + 0.35 * waves(uv, 3, 4, 70);
    }
    default: {
      let bent = uv + 0.03 * vec2f(waves(uv, 3, 3, 80), waves(uv, 3, 3, 83));
      return 0.5 + 0.5 * waves(bent, 5, 5, 86) - 0.12 * (sharp(bent, 7, 4, 91) - 0.5);
    }
  }
}

/// How rough a material is, and how much its height bends the light.
fn feel(material: i32) -> vec2f {
  let all = array<vec2f, 7>(vec2f(0.9, 0.05), vec2f(0.8, 0.13), vec2f(0.8, 0.05), vec2f(0.9, 0.09), vec2f(0.78, 0.02), vec2f(0.9, 0.012), vec2f(0.1, 0.045));
  return all[material];
}

fn tone(material: i32, uv: vec2f, h: f32) -> vec3f {
  switch material {
    // The lawn has only how light it is. The meadow has the colour.
    case 0: { return vec3f(0.30 + 0.55 * h) * (1.0 + 0.25 * waves(uv, 40, 3, 110)); }
    case 1: {
      let warm = saturate(0.5 + waves(uv, 3, 5, 120));
      let c = mix(vec3f(0.17, 0.175, 0.17), vec3f(0.27, 0.25, 0.21), warm);
      // Lichen grows in round, light spots.
      let spots = cells(uv + 0.02 * vec2f(waves(uv, 8, 3, 123), waves(uv, 8, 3, 126)), 9, 9, 129);
      let lichen = smoothstep(0.34, 0.20, spots.x) * step(0.55, spots.z) * (0.6 + 0.8 * waves(uv, 30, 3, 131));
      return mix(c * (0.45 + 0.95 * h), mix(vec3f(0.42, 0.43, 0.36), vec3f(0.45, 0.33, 0.10), step(0.86, spots.z)), saturate(lichen) * 0.6);
    }
    case 2: {
      let own = beach(uv).own;
      if (own < 0.0) { return vec3f(0.145, 0.098, 0.060) * (0.75 + 0.8 * waves(uv, 24, 5, 130)); }
      let gray = 0.10 + 0.14 * fract(own * 13.7);
      return gray * mix(vec3f(0.95, 0.98, 1.0), vec3f(1.2, 1.0, 0.78), fract(own * 31.3)) * (0.55 + 0.6 * saturate(h * 1.5));
    }
    case 3: { return mix(vec3f(0.55, 0.52, 0.48), vec3f(0.34, 0.46, 0.22), smoothstep(0.05, 0.4, waves(uv, 4, 5, 145)) * 0.7) * (0.35 + 0.95 * h) * (1.0 + 0.4 * waves(uv, 5, 4, 140)); }
    case 4: { return mix(vec3f(0.5, 0.47, 0.44), vec3f(0.62, 0.6, 0.57), saturate(0.5 + waves(uv, 3, 4, 150))) * (0.45 + 0.8 * h); }
    case 5: { return vec3f(0.5) * (0.78 + 0.4 * h); }
    default: { return vec3f(h); }
  }
}

const CLOUD_LOW = 1100.0;
const CLOUD_HIGH = 2300.0;

fn cloud(p: vec3f, parts: i32) -> f32 {
  let up = (p.y - CLOUD_LOW) / (CLOUD_HIGH - CLOUD_LOW);
  if (up < 0.0 || up > 1.0) { return 0.0; }
  // Clouds with a flat foot and a round top.
  let shape = smoothstep(0.0, 0.07, up) * smoothstep(1.0, 0.5, up);
  let field = noise3(vec3f(p.x / 5200.0, 5.3, p.z / 5200.0)) * 0.75;
  let d = puffs(vec3f(p.x / 1500.0, p.y / 1100.0, p.z / 1500.0), parts) + field - 0.10 - 0.42 * up;
  return saturate(d * 6.0) * shape;
}

/// The light of the thin high clouds. `toward` is 1 at the sun.
fn ice(toward: f32) -> vec3f { return vec3f(0.95, 1.05, 1.18) * (0.75 + 0.4 * toward) + vec3f(1.0, 0.85, 0.6) * pow(toward, 14.0); }

/// The light of a point in a low cloud. `bright` is how much sun comes to it, and `up` is 1 at the top.
fn cloud_light(bright: f32, toward: f32, up: f32) -> vec3f {
  let edge = 0.85 + 1.4 * pow(toward, 9.0);
  return vec3f(2.05, 1.88, 1.60) * bright * edge + mix(vec3f(0.42, 0.50, 0.62), vec3f(0.55, 0.70, 0.95), up);
}
