// Reads the sky that sky.wgsl made. `sun` is the way to the sun on the ground.

fn clear_sky(sky: texture_2d<f32>, d: vec3f, sun: vec2f) -> vec3f {
  let high = asin(clamp(d.y, -1.0, 1.0));
  let v = -sign(high) * sqrt(abs(high) / (PI * 0.5));
  let flat = normalize(d.xz + vec2f(1.0e-6, 0.0));
  var a = atan2(sun.x * flat.y - sun.y * flat.x, dot(sun, flat));
  if (a < 0.0) { a += 2.0 * PI; }
  // Both ends of the picture are the same way, so its last pixels are not mixed.
  let size = vec2f(textureDimensions(sky));
  let uv = vec2f(clamp(a / (2.0 * PI), 0.5 / size.x, 1.0 - 0.5 / size.x), clamp(v * 0.5 + 0.5, 0.5 / size.y, 1.0 - 0.5 / size.y));
  return textureSampleLevel(sky, smooth_edge, uv, 0.0).rgb;
}
