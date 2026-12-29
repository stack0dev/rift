// How much of the sun the clouds let through to a place, from the picture `cloud_shades` that clouds.wgsl made.

const SHADES = 12288.0;

fn cloud_shade(place: vec3f) -> f32 {
  if (frame.clouds.x <= 0.0) { return 1.0; }
  let q = place.xz - frame.sun.xz / max(frame.sun.y, 0.1) * place.y;
  return textureSampleLevel(cloud_shades, smooth_edge, (q - frame.eye.xz + frame.clouds_move.xz) / SHADES + 0.5, 0.0).x;
}
