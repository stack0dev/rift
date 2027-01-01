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
  // The light on hair goes by the way of its strands. Its `normal` is that of all the hair there.
  hair: bool,
  strand: vec3f,
  // It is a part of someone who moves.
  body: bool,
}

fn unpack(v: vec4u) -> Pixel {
  // The last bit of the gaps says whether it is a body.
  let body = (v.x & BODY) != 0u;
  let c = vec4f(vec4u(v.x, v.x >> 8u, v.x >> 16u, v.x >> 24u) & vec4u(255u, 255u, 255u, 254u)) / vec4f(255.0, 255.0, 255.0, 254.0);
  let n = vec2f(f32(v.y & 65535u), f32(v.y >> 16u)) / 65535.0 * 2.0 - 1.0;
  let g = vec2f(f32(v.z & 1023u), f32((v.z >> 10u) & 1023u)) / 1023.0 * 2.0 - 1.0;
  let rough = f32((v.z >> 20u) & 255u) / 255.0;
  let through = v.z >> 28u;
  // The last steps of `through` are for hair, skin, glass, metal, and what glows. The `rough` of the first and the last is how much light
  // comes from it, in steps of a doubling.
  if (through == 15u || through == 13u) {
    let glass = through == 13u;
    return Pixel(c.rgb * c.rgb, c.a, octahedral(n), octahedral(g), select(0.5, 0.04, glass), 0.0, exp2(rough * 10.0) - 1.0, false, glass, false, false, vec3f(0.0), body);
  }
  let hair = through == 11u;
  let round = octahedral(g);
  let fine = octahedral(n);
  return Pixel(c.rgb * c.rgb, c.a, select(fine, round, hair), round, rough, select(f32(through) / 10.0, 0.0, through > 10u), 0.0, through == 14u, false, through == 12u, hair, fine, body);
}

fn motion_of(v: vec4u) -> vec2f { return unpack2x16float(v.w) / 64.0; }
