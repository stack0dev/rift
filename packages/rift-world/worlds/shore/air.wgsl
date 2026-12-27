// The snow that falls on the shore.

const DISC = vec3f(26.0, 15.0, 6.5);

@vertex
fn mote_corner(@builtin(vertex_index) i: u32, @builtin(instance_index) k: u32) -> Mote {
  let uv = SQUARE[i];
  let a = chance2(vec2i(i32(k), 0), 31);
  let b = chance2(vec2i(i32(k), 1), 32);
  let t = frame.eye.w;
  // A box of snow goes with the camera. What leaves it on one side comes in at the other.
  let box = vec3f(22.0, 13.0, 22.0);
  let falls = vec3f(0.55, -0.62 - 0.35 * b.x, -0.3) * t + 0.22 * vec3f(sin(t * (0.6 + b.y) + a.x * 6.3), 0.0, cos(t * (0.5 + b.z) + a.y * 6.3));
  let place = frame.eye.xyz + (fract(a + (falls - frame.eye.xyz) / box) - 0.5) * box;
  let far = distance(place, frame.eye.xyz);
  let size = (0.006 + 0.008 * b.y) * max(1.0, far * 0.13);
  var out: Mote;
  out.at = turned_to_eye(place, uv, vec2f(size));
  out.uv = uv;
  let sun = smoothstep(-0.5, 0.8, place.y - land_height(place.xz) - land_facts(place.xz).z);
  let v = normalize(place - frame.eye.xyz);
  let light = sky_light(vec3f(0.0, 1.0, 0.0), 1.0) * 0.9 + SUNLIGHT * sun * (0.06 + 0.35 * pow(saturate(dot(v, frame.sun.xyz)), 8.0));
  let fire = lamp(frame.fire, place, 12.0).w * vec3f(1.0, 0.42, 0.11) * 0.3;
  let much = smoothstep(0.5, 1.6, far) * smoothstep(11.0, 7.0, far) * 0.75;
  out.color = vec4f(light + fire, much);
  return out;
}
