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
