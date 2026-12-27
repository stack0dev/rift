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
