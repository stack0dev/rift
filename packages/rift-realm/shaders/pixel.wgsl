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
}

fn unpack(v: vec4u) -> Pixel {
  let c = vec4f(vec4u(v.x, v.x >> 8u, v.x >> 16u, v.x >> 24u) & vec4u(255u)) / 255.0;
  let n = vec2f(f32(v.y & 65535u), f32(v.y >> 16u)) / 65535.0 * 2.0 - 1.0;
  let g = vec2f(f32(v.z & 1023u), f32((v.z >> 10u) & 1023u)) / 1023.0 * 2.0 - 1.0;
  let rough = f32((v.z >> 20u) & 255u) / 255.0;
  let through = v.z >> 28u;
  // A surface that glows has no other use for the last step of `through`. Its `rough` is how much, in steps of a doubling.
  if (through == 15u) { return Pixel(c.rgb * c.rgb, c.a, octahedral(n), octahedral(g), 0.5, 0.0, exp2(rough * 10.0) - 1.0); }
  return Pixel(c.rgb * c.rgb, c.a, octahedral(n), octahedral(g), rough, f32(through) / 15.0, 0.0);
}

fn motion_of(v: vec4u) -> vec2f { return unpack2x16float(v.w) / 64.0; }
