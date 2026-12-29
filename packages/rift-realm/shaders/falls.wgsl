// Water that falls from an edge. It flies out along `way` with its first speed, so it makes sheets with the form of a
// parabola, and the way of a ray meets each of them where a square equation says.

struct Fall {
  // The middle of the edge, and how wide the water is there.
  top: vec3f,
  wide: f32,
  // The direction in which it leaves the edge along x and z, its speed, and the height that it falls to.
  way: vec2f,
  speed: f32,
  low: f32,
}

const FALLS = 2;
const SHEETS = 5;

fn fall_of(i: i32) -> Fall {
  let a = frame.falls[i * 2];
  let b = frame.falls[i * 2 + 1];
  return Fall(a.xyz, a.w, b.xy, b.z, b.w);
}

// Where the water comes down.
fn fall_end(fall: Fall) -> vec3f {
  let long = fall.speed * sqrt((fall.top.y - fall.low) / 4.905);
  return vec3f(fall.top.x + fall.way.x * long, fall.low, fall.top.z + fall.way.y * long);
}

// How much water is on a sheet: `across` goes from the middle in metres, and `t` is the time since the water left the edge.
// Water keeps its noise while it falls, so that the noise gets longer as the water gets faster.
fn fall_much(fall: Fall, across: f32, t: f32, own: f32, pixel: f32) -> f32 {
  let half = fall.wide * (0.5 + 0.09 * t);
  let u = abs(across) / half;
  if (u >= 1.0) { return 0.0; }
  let left = frame.eye.w - t;
  // Strands that are thinner than a pixel give their mean.
  let thin = clamp(1.2 - pixel * 9.0, 0.0, 1.0);
  let broad = noise2(vec2f(across * 1.1 / (1.0 + 0.2 * t) + own * 17.0, left * 1.3 + own * 5.0));
  let strand = mix(0.5, noise2(vec2f(across * 6.5 / (1.0 + 0.15 * t) + own * 31.0, left * 2.2)), clamp(1.4 - pixel * 3.0, 0.0, 1.0));
  let fine = mix(0.5, noise2(vec2f(across * 21.0 + own * 7.0, left * 6.0)), thin);
  let much = broad * 0.45 + strand * 0.4 + fine * 0.25 - u * u * u * 0.4;
  let least = 0.4 + 0.05 * t;
  return smoothstep(least, least + 0.22, much) * smoothstep(0.0, 0.12, t);
}

// The part of the light behind that the water hides, and the place of the first water, along a way that ends after `away`.
fn fall_seen(fall: Fall, eye: vec3f, way: vec3f, away: f32) -> vec4f {
  let a = dot(eye.xz - fall.top.xz, fall.way);
  let b = dot(way.xz, fall.way);
  let c = fall.top.y - eye.y;
  let side = vec2f(-fall.way.y, fall.way.x);
  var passed = 1.0;
  var place = vec3f(0.0);
  var sum = 0.0;
  for (var i = 0; i < SHEETS; i++) {
    let speed = fall.speed * (0.7 + 0.15 * f32(i));
    let k = 4.905 / (speed * speed);
    // k (a + b r)^2 = c - way.y r
    let square = k * b * b;
    let half = k * a * b + way.y * 0.5;
    let rest = k * a * a - c;
    let d = half * half - square * rest;
    if (d < 0.0) { continue; }
    let root = sqrt(d);
    for (var s = -1.0; s < 2.0; s += 2.0) {
      var r = (-half + s * root) / square;
      if (square < 1.0e-6) { r = -rest / (2.0 * half); }
      let along = a + b * r;
      let p = eye + way * r;
      if (r <= 0.0 || r >= away || along < 0.0 || p.y < fall.low || p.y > fall.top.y) { continue; }
      let much = fall_much(fall, dot(p.xz - fall.top.xz, side), along / speed, f32(i) + 1.0, r / frame.how.w) * 0.6;
      place += p * much;
      sum += much;
      passed *= 1.0 - much;
      if (square < 1.0e-6) { break; }
    }
  }
  return vec4f(place / max(sum, 1.0e-5), 1.0 - passed);
}

// How much spray is in a cubic metre of air.
fn spray(p: vec3f) -> f32 {
  var sum = 0.0;
  for (var i = 0; i < FALLS; i++) {
    let fall = fall_of(i);
    if (fall.wide <= 0.0) { continue; }
    let end = fall_end(fall);
    let far = p - end;
    let size = fall.wide * 1.6 + 2.0;
    let around = dot(far.xz, far.xz) / (size * size);
    sum += exp(-around - max(far.y, 0.0) / (size * 0.8)) * 0.09;
    // Drops that the wind takes out of the water on its way.
    let t = sqrt(max(fall.top.y - p.y, 0.0) / 4.905);
    let middle = fall.top.xz + fall.way * fall.speed * t;
    let off = p.xz - middle;
    let thick = fall.wide * (0.5 + 0.2 * t);
    if (p.y < fall.top.y && p.y > fall.low) { sum += exp(-dot(off, off) / (thick * thick)) * 0.012 * t; }
  }
  return sum;
}
