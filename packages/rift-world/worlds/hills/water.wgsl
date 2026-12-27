// The lake of the green hills. Its waves are small.

const SHALLOW = vec3f(0.050, 0.115, 0.085);
const DEEP = vec3f(0.010, 0.040, 0.050);
// How high its waves are, and how much foam is at its edge.
const WAVES = 0.32;
const FOAM = 0.3;
// The hills that the water mirrors.
const HILL_SHADE = vec3f(0.030, 0.060, 0.030);
const HILL_SUN = vec3f(0.17, 0.27, 0.07);

/// How far a point is from the shore, by the depth of the water there. Foam of the open sea starts near 0, and the lake
/// has none.
fn shore_far(deep: f32) -> f32 { return 30.0 + deep; }

/// The waves that run to the shore: their height and whether they break. Those of the lake do not break.
fn surf(p: vec2f, deep: f32) -> vec2f { return vec2f(0.0); }
