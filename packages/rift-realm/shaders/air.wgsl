// The air: how much light comes through it, the light that it scatters many times, and the sky (Hillaire 2020). Lengths are
// in thousands of metres.

const EARTH = 6360.0;
const TOP = 6460.0;
const RAYLEIGH = vec3f(0.005802, 0.013558, 0.0331);
const MIE = 0.003996;
const MIE_LOST = 0.00444;
const OZONE = vec3f(0.00065, 0.001881, 0.000085);

struct Air {
  rayleigh: vec3f,
  mie: f32,
  lost: vec3f,
}

fn air_at(high: f32) -> Air {
  let r = RAYLEIGH * exp(-high / 8.0);
  let m = exp(-high / 1.2);
  return Air(r, MIE * m, r + MIE_LOST * m + OZONE * max(1.0 - abs(high - 25.0) / 15.0, 0.0));
}

// How far a ray goes until a ball around the middle of the earth, or -1.
fn until(p: vec3f, d: vec3f, radius: f32) -> f32 {
  let b = dot(p, d);
  let c = dot(p, p) - radius * radius;
  let h = b * b - c;
  if (h < 0.0) { return -1.0; }
  let s = sqrt(h);
  if (-b - s > 0.0) { return -b - s; }
  return select(-1.0, -b + s, -b + s > 0.0);
}

fn through_uv(r: f32, up: f32) -> vec2f {
  let h = sqrt(TOP * TOP - EARTH * EARTH);
  let rho = sqrt(max(r * r - EARTH * EARTH, 0.0));
  let d = max(-r * up + sqrt(max(r * r * (up * up - 1.0) + TOP * TOP, 0.0)), 0.0);
  return vec2f((d - (TOP - r)) / (rho + h - (TOP - r)), rho / h);
}
