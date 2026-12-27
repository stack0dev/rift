// The sky, the fire, its sparks, and the smoke. The world has the small things that are in its air.

struct Far {
  @builtin(position) at: vec4f,
  @location(0) way: vec3f,
}

@vertex
fn sky_corner(@builtin(vertex_index) i: u32) -> Far {
  let p = whole(i);
  return Far(vec4f(p, 0.0, 1.0), frame.ahead.xyz + frame.right.xyz * p.x + frame.up.xyz * p.y);
}

@fragment
fn sky_color(in: Far) -> @location(0) vec4f {
  let dir = normalize(in.way);
  let d = max(dot(dir, frame.sun.xyz), 0.0);
  let disc = smoothstep(0.99988, 0.99995, d) * smoothstep(-0.002, 0.004, dir.y);
  // A cloud before the sun hides it.
  let c = sky(dir, 0.0);
  return vec4f(min(c, vec3f(12.0)) + DISC * disc, 1.0);
}

struct Mote {
  @builtin(position) at: vec4f,
  @location(0) uv: vec2f,
  @location(1) color: vec4f,
  @location(2) own: vec4f,
}

const SQUARE = array<vec2f, 6>(vec2f(-1.0, -1.0), vec2f(1.0, -1.0), vec2f(-1.0, 1.0), vec2f(-1.0, 1.0), vec2f(1.0, -1.0), vec2f(1.0, 1.0));

fn turned_to_eye(place: vec3f, uv: vec2f, size: vec2f) -> vec4f {
  return frame.view * vec4f(place + normalize(frame.right.xyz) * uv.x * size.x + normalize(frame.up.xyz) * uv.y * size.y, 1.0);
}

@fragment
fn mote_color(in: Mote) -> @location(0) vec4f {
  let a = smoothstep(1.0, 0.1, length(in.uv)) * in.color.a;
  return vec4f(in.color.rgb * a, a);
}

@vertex
fn flame_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Mote {
  let uv = SQUARE[i];
  let kf = f32(k);
  var out: Mote;
  // Some sheets of flame stand behind each other.
  let away = normalize(vec3f(frame.eye.x - frame.fire.x, 0.0, frame.eye.z - frame.fire.z));
  let across = vec3f(-away.z, 0.0, away.x);
  let high = 0.62 + 0.1 * sin(kf * 2.4);
  let base = vec3f(frame.fire.x, frame.fire.y - 0.52, frame.fire.z) + away * (kf - 2.0) * 0.085 + across * sin(kf * 2.1) * 0.11;
  let place = base + across * uv.x * 0.36 + vec3f(0.0, (uv.y * 0.5 + 0.5) * high * 1.5, 0.0);
  out.at = frame.view * vec4f(place, 1.0);
  out.uv = uv;
  out.color = vec4f(1.0);
  out.own = vec4f(kf, 0.0, 0.0, 0.0);
  return out;
}

@fragment
fn flame_color(in: Mote) -> @location(0) vec4f {
  let t = frame.eye.w;
  let y = in.uv.y * 0.5 + 0.5;
  let k = in.own.x;
  let q = vec3f(in.uv.x * 1.7, y * 2.1 - t * 2.3, k * 7.0 + t * 0.35);
  let bend = noise3(q) * 0.55 + noise3(q * 2.3) * 0.28;
  let x = in.uv.x + bend * y * 1.15;
  let shape = 1.0 - abs(x) / (0.62 * pow(1.0 - y, 0.65) * (0.35 + 1.5 * min(y * 2.4, 0.45)) + 0.015);
  let hot = saturate(shape * 1.5 + bend * 0.55 - y * 0.45);
  let c = mix(vec3f(1.6, 0.20, 0.02), vec3f(5.5, 2.3, 0.45), smoothstep(0.15, 0.85, hot)) + vec3f(4.0, 3.2, 1.5) * smoothstep(0.75, 1.2, hot);
  let much = smoothstep(0.0, 0.35, hot) * smoothstep(1.0, 0.75, y) * frame.fire.w;
  return vec4f(c * much * 0.62, much * 0.25);
}

@vertex
fn spark_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Mote {
  let uv = SQUARE[i];
  let a = chance2(vec2i(i32(k), 7), 41);
  let life = 1.3 + 1.7 * a.x;
  let turn = frame.eye.w / life + a.y;
  let b = chance2(vec2i(i32(k), i32(floor(turn))), 43);
  let s = fract(turn);
  let r = b.x * 6.2832;
  let drift = vec3f(0.3, 0.0, -0.15) * s * s * 1.6;
  let curl = 0.16 * vec3f(sin(s * 9.0 + r), 0.0, cos(s * 7.0 + r * 2.0)) * s;
  let place = vec3f(frame.fire.x, frame.fire.y - 0.25, frame.fire.z) + vec3f(cos(r), 0.0, sin(r)) * 0.2 * b.y + vec3f(0.0, s * (1.1 + 1.6 * b.z), 0.0) + drift + curl;
  var out: Mote;
  let far = distance(place, frame.eye.xyz);
  out.at = turned_to_eye(place, uv, vec2f(max(0.006, far * 0.0011)));
  out.uv = uv;
  let much = smoothstep(1.0, 0.4, s) * smoothstep(0.0, 0.06, s) * step(0.35, b.y);
  out.color = vec4f(vec3f(9.0, 2.9, 0.5) * frame.fire.w, much);
  return out;
}

@vertex
fn smoke_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Mote {
  let uv = SQUARE[i];
  // The first half comes from the chimney, the other from the fire.
  let hut = k < 26u;
  let own = f32(k % 26u);
  let a = chance2(vec2i(i32(k), 3), 51);
  let life = select(7.0, 15.0, hut);
  let s = fract(frame.eye.w / life + own / 26.0);
  let start = select(vec3f(frame.fire.x, frame.fire.y + 0.5, frame.fire.z), vec3f(frame.right.w, frame.up.w, frame.ahead.w), hut);
  let rise = select(vec3f(1.1, 2.6, -0.6), vec3f(5.5, 5.2, -3.0), hut);
  let place = start + rise * vec3f(s * s, pow(s, 0.8), s * s) + (a - 0.5) * vec3f(0.9, 0.3, 0.9) * s;
  let size = select(mix(0.12, 0.75, s), mix(0.13, 1.7, s), hut);
  var out: Mote;
  out.at = turned_to_eye(place, uv, vec2f(size));
  out.uv = uv;
  let v = normalize(place - frame.eye.xyz);
  let light = sky_light(vec3f(0.0, 1.0, 0.0), 1.0) * 0.75 + SUNLIGHT * (0.035 + 0.12 * pow(saturate(dot(v, frame.sun.xyz)), 6.0));
  let much = smoothstep(0.0, 0.08, s) * pow(1.0 - s, 1.5) * select(0.10, 0.34, hut) * smoothstep(0.4, 2.0, distance(place, frame.eye.xyz));
  out.color = vec4f(light, much);
  out.own = vec4f(a, s);
  return out;
}

@fragment
fn smoke_color(in: Mote) -> @location(0) vec4f {
  let r = length(in.uv);
  let n = noise3(vec3f(in.uv * 1.6, in.own.w * 3.0) + in.own.xyz * 30.0) * 0.5 + noise3(vec3f(in.uv * 3.7, in.own.w * 5.0) + in.own.xyz * 60.0) * 0.3;
  let a = saturate(smoothstep(1.0, 0.0, r) * (0.75 + 1.5 * n)) * in.color.a;
  return vec4f(in.color.rgb * a, a);
}
// What floats in the air of the green hills: seeds in the sun, and lights in the wood.

const DISC = vec3f(60.0, 50.0, 34.0);

@vertex
fn mote_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Mote {
  let uv = SQUARE[i];
  let a = chance2(vec2i(i32(k), 0), 31);
  let b = chance2(vec2i(i32(k), 1), 32);
  let t = frame.eye.w;
  let elf = k % 5u == 0u;
  // A box goes with the camera. What leaves it on one side comes in at the other.
  let box = select(vec3f(24.0, 9.0, 24.0), vec3f(44.0, 7.0, 44.0), elf);
  let slow = vec3f(sin(t * (0.25 + 0.3 * b.y) + a.x * 6.3), 0.5 * sin(t * (0.4 + 0.3 * b.x) + a.z * 6.3), cos(t * (0.3 + 0.25 * b.z) + a.y * 6.3));
  let goes = select(vec3f(0.55, 0.04 * (b.x - 0.6), 0.2) * t + 0.35 * slow, 1.3 * slow, elf);
  var place = frame.eye.xyz + (fract(a + (goes - frame.eye.xyz) / box) - 0.5) * box;
  let ground = max(land_height(place.xz), 0.0);
  let far = distance(place, frame.eye.xyz);
  let v = normalize(place - frame.eye.xyz);
  var out: Mote;
  out.uv = uv;
  if (elf) {
    place.y = ground + 0.35 + 2.4 * a.y + 0.3 * slow.y;
    let there = distance(place, frame.eye.xyz);
    let beats = 0.55 + 0.45 * sin(t * (0.9 + b.x) + b.y * 6.3);
    out.at = turned_to_eye(place, uv, vec2f(max(0.035, there * 0.0026)));
    let color = mix(vec3f(0.35, 3.2, 2.4), vec3f(3.4, 2.7, 0.8), step(0.62, b.z));
    out.color = vec4f(color * beats * 1.6, smoothstep(0.55, 0.95, marks_at(place.xz).g) * smoothstep(1.0, 2.2, there) * smoothstep(22.0, 15.0, there));
    return out;
  }
  let sun = smoothstep(-0.5, 0.8, place.y - ground - land_facts(place.xz).z);
  let size = (0.005 + 0.006 * b.y) * max(1.0, far * 0.12);
  out.at = turned_to_eye(place, uv, vec2f(size));
  let light = sky_light(vec3f(0.0, 1.0, 0.0), 1.0) * 0.7 + SUNLIGHT * sun * (0.07 + 0.5 * pow(saturate(dot(v, frame.sun.xyz)), 6.0));
  let much = smoothstep(0.6, 1.8, far) * smoothstep(12.0, 7.0, far) * 0.55 * step(0.6, a.x + 0.3 * b.y);
  out.color = vec4f(light, much);
  return out;
}
