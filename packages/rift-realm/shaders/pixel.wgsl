// Reads what resolve.wgsl wrote.

struct Pixel {
  color: vec3f,
  gaps: f32,
  normal: vec3f,
  flat_normal: vec3f,
  rough: f32,
  through: f32,
  // How much light the surface sends out itself.
  glow: f32,
  // A metal has no colour of its own: it colours what it mirrors.
  metal: bool,
  // Glass has none either: its `color` is that of the light from the room behind it.
  glass: bool,
  // Light goes a little way into skin and comes out beside the place.
  skin: bool,
}

fn unpack(v: vec4u) -> Pixel {
  let c = vec4f(vec4u(v.x, v.x >> 8u, v.x >> 16u, v.x >> 24u) & vec4u(255u)) / 255.0;
  let n = vec2f(f32(v.y & 65535u), f32(v.y >> 16u)) / 65535.0 * 2.0 - 1.0;
  let g = vec2f(f32(v.z & 1023u), f32((v.z >> 10u) & 1023u)) / 1023.0 * 2.0 - 1.0;
  let rough = f32((v.z >> 20u) & 255u) / 255.0;
  let through = v.z >> 28u;
  // The last steps of `through` are for skin, glass, metal, and what glows. The `rough` of the first and the last is how much light
  // comes from it, in steps of a doubling.
  if (through == 15u || through == 13u) {
    let glass = through == 13u;
    return Pixel(c.rgb * c.rgb, c.a, octahedral(n), octahedral(g), select(0.5, 0.04, glass), 0.0, exp2(rough * 10.0) - 1.0, false, glass, false);
  }
  return Pixel(c.rgb * c.rgb, c.a, octahedral(n), octahedral(g), rough, select(f32(through) / 11.0, 0.0, through == 14u || through == 12u), 0.0, through == 14u, false, through == 12u);
}

fn motion_of(v: vec4u) -> vec2f { return unpack2x16float(v.w) / 64.0; }
