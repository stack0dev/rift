// Water: a round net around the camera. The world has its waves and its colours.

struct Wet {
  @builtin(position) at: vec4f,
  @location(0) place: vec3f,
  @location(1) deep: f32,
}

// The parts of the net around the camera and away from it, as in view.rift.
const AROUND = 180u;
const RINGS = 190u;

fn swell(p: vec2f) -> f32 {
  let t = frame.eye.w;
  return 0.055 * sin(dot(p, vec2f(0.21, -0.33)) + t * 0.9) + 0.035 * sin(dot(p, vec2f(-0.41, -0.29)) + t * 1.25) + 0.02 * sin(dot(p, vec2f(0.13, -0.92)) + t * 1.9);
}

@vertex
fn water_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) first: u32) -> Wet {
  let cell = i / 6u;
  let steps = array<vec2u, 6>(vec2u(0, 0), vec2u(0, 1), vec2u(1, 0), vec2u(1, 0), vec2u(0, 1), vec2u(1, 1));
  let s = steps[i % 6u];
  let ring = f32(cell % RINGS + s.x);
  let a = f32(cell / RINGS + first + s.y) / f32(AROUND) * 2.0 * PI;
  let r = 0.32 * (pow(1.062, ring) - 1.0) / 0.062 + max(0.0, ring - 150.0) * 60.0;
  let p = frame.eye.xz + vec2f(cos(a), sin(a)) * r;
  let ground = land_height(p);
  let deep = -ground;
  let calm = smoothstep(0.0, 1.6, deep) * smoothstep(900.0, 200.0, r);
  let y = swell(p) * WAVES * calm + surf(p, deep).x + 0.035 * sin(frame.eye.w * 0.55 + p.x * 0.13) * smoothstep(3.0, 0.3, deep);
  let place = vec3f(p.x, y, p.y);
  return Wet(frame.view * vec4f(place, 1.0), place, y - ground);
}

fn ripple(p: vec2f, size: f32, way: vec2f) -> vec4f {
  let uv = (p + way * frame.eye.w) / size;
  let dx = dpdx(p) / size;
  let dy = dpdy(p) / size;
  let s = skin(RIPPLES, uv, dx, dy);
  return vec4f(s.slope, s.height, 0.0);
}

@fragment
fn water_color(in: Wet) -> @location(0) vec4f {
  let p = in.place;
  let way = frame.eye.xyz - p;
  let far = length(way);
  let v = way / far;
  let ground = land_height(p.xz);
  let deep = p.y - ground;
  if (deep < -0.02) { discard; }
  let a = ripple(p.xz, 3.1, vec2f(0.22, 0.31));
  let b = ripple(vec2f(p.z, -p.x), 7.7, vec2f(-0.38, 0.12));
  let c = ripple(p.xz * mat2x2f(0.8, 0.6, -0.6, 0.8), 23.0, vec2f(0.4, 0.55));
  let d = ripple(p.xz, 97.0, vec2f(0.7, 0.9));
  let near = smoothstep(0.0, 0.7, deep);
  var slope = (a.xy * 0.42 + b.yx * 0.5 * vec2f(-1.0, 1.0)) * smoothstep(120.0, 12.0, far) + c.xy * 0.5 + d.xy * 0.45;
  slope *= mix(0.25, 0.62, near) * WAVES;
  // The surf leans the water toward the shore.
  let e = 0.35;
  let here = surf(p.xz, deep);
  if (deep < 4.0) {
    let sx = surf(p.xz + vec2f(e, 0.0), p.y - land_height(p.xz + vec2f(e, 0.0))).x - here.x;
    let sz = surf(p.xz + vec2f(0.0, e), p.y - land_height(p.xz + vec2f(0.0, e))).x - here.x;
    slope += vec2f(sx, sz) / e * 1.4;
  }
  let n = normalize(vec3f(-slope.x, 1.0, -slope.y));
  let nv = max(dot(n, v), 0.02);
  let shine = 0.02 + 0.98 * pow(1.0 - nv, 5.0) * mix(1.0, 0.72, smoothstep(40.0, 600.0, far));

  // What the water mirrors: the sky, or the hills under it.
  var r = reflect(-v, n);
  r.y = abs(r.y) + 0.01;
  r = normalize(r);
  var mirror = sky(r, clamp(log2(far / 60.0), 1.0, 3.5));
  var t = 6.0;
  for (var i = 0; i < 9; i++) {
    let q = p + r * t;
    let h = land_height(q.xz);
    if (h > q.y && h > 0.5) {
      let sunny = 1.0 - smoothstep(-2.0, 6.0, land_facts(q.xz).z);
      let hill = mix(HILL_SHADE, HILL_SUN, sunny);
      mirror = mix(through_air(hill, q), mirror, smoothstep(0.0, 12.0, q.y - h));
      break;
    }
    t *= 2.1;
  }
  let sun = sunlit(p, vec3f(0.0, 1.0, 0.0), in.at.xy);
  let rough = mix(0.16, 0.26, smoothstep(20.0, 500.0, far));
  let glitter = SUNLIGHT * sun * glint(n, v, frame.sun.xyz, rough, 0.02) * 1.4;

  // The colour of the water itself. Waves let the light through at their tops.
  let body = mix(SHALLOW, DEEP, smoothstep(0.3, 5.0, deep));
  let light = sky_light(vec3f(0.0, 1.0, 0.0), 0.0) * 1.3 + SUNLIGHT * sun * 0.10;
  let murk = body * light * 2.2 + vec3f(0.03, 0.16, 0.13) * SUNLIGHT * sun * here.x * 1.3;
  let hides = 1.0 - exp(-max(deep, 0.0) * 1.15 / max(nv, 0.35));

  // Foam: at the edge of the water, on the breaking waves, and in thin lines behind them.
  let bubbles = textureSample(skins, tiled, p.xz / 2.3 + vec2f(0.02, 0.05) * frame.eye.w, CHANCE * 2);
  let lace = textureSample(skins, tiled, p.zx / 0.9 - vec2f(0.03, 0.02) * frame.eye.w, CHANCE * 2);
  let net = smoothstep(0.17, 0.0, abs(bubbles.g - 0.5)) * 0.55 + smoothstep(0.12, 0.0, abs(lace.r - 0.5)) * 0.6;
  let edge = smoothstep(0.16, 0.015, deep) * 0.85 * FOAM;
  let breaks = smoothstep(0.25, 0.85, here.y + (bubbles.r - 0.5) * 0.7);
  let trail = smoothstep(16.0, 2.0, shore_far(deep)) * 0.42;
  let foam = saturate(breaks * (0.45 + 0.75 * net) + (edge + trail) * net * 1.15) * smoothstep(90.0, 45.0, far * 0.6);
  var white = looks(vec3f(0.78, 0.82, 0.86), normalize(vec3f(-slope.x, 1.6, -slope.y)), 0.8, 1.0);
  white.soft = 0.3;

  let cover = saturate(shine + (1.0 - shine) * hides);
  var color = mirror * shine + murk * (1.0 - shine) * hides + glitter;
  color = mix(color, lit(white, p, sun), foam);
  let alpha = mix(cover, 1.0, foam);
  // The thin edge of the water fades out on the stones.
  let thin = smoothstep(-0.02, 0.02, deep);
  color = through_air(color / max(alpha, 1e-3), p) * alpha;
  return vec4f(color, alpha) * thin;
}
// The sea of the shore, whose waves break on the beach.

const SHALLOW = vec3f(0.035, 0.115, 0.13);
const DEEP = vec3f(0.010, 0.040, 0.062);
// How high its waves are, and how much foam is at its edge.
const WAVES = 1.0;
const FOAM = 1.0;
// The hills that the water mirrors.
const HILL_SHADE = vec3f(0.10, 0.12, 0.20);
const HILL_SUN = vec3f(0.42, 0.28, 0.24);

/// How far a point is from the shore, by the depth of the water there.
fn shore_far(deep: f32) -> f32 { return -log(max(1.0 - max(deep, 0.0) / 14.0, 0.01)) / 0.0062; }

/// The waves that run to the shore: their height and whether they break.
fn surf(p: vec2f, deep: f32) -> vec2f {
  let far = shore_far(deep);
  let t = frame.eye.w;
  let bend = 1.6 * noise3(vec3f(p / 17.0, t * 0.03));
  let phase = far * 0.62 + t * 0.95 + bend;
  let wave = 0.5 + 0.5 * sin(phase);
  let crest = pow(wave, 5.0);
  let near = smoothstep(26.0, 4.0, far) * smoothstep(-0.1, 0.5, deep);
  let long = 0.55 + 0.45 * noise3(vec3f(p / 23.0, 4.0 + t * 0.05));
  return vec2f(crest * 0.15 * near * long, crest * near * long);
}
