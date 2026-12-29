// Reads the picture `clouds` that clouds.wgsl made: the light of the clouds in each direction, and how much comes through
// them.

fn cloud_uv(d: vec3f) -> vec2f {
  let high = asin(clamp(d.y, 0.0, 1.0));
  let size = vec2f(textureDimensions(clouds));
  return vec2f(atan2(d.z, d.x) / (2.0 * PI) + 0.5, clamp(sqrt(high / (PI * 0.5)), 0.5 / size.y, 1.0 - 0.5 / size.y));
}

// The clouds in a direction above the horizon. `gone` is how far the camera went and the wind did not since their picture was
// made.
fn clouds_in(d: vec3f, gone: vec3f) -> vec4f {
  if (frame.clouds.x <= 0.0) { return vec4f(0.0, 0.0, 0.0, 1.0); }
  let radius = EARTH + mix(frame.clouds.y, frame.clouds.z, 0.3) * 0.001;
  let far = min(until(vec3f(0.0, EARTH + 0.01, 0.0), d, radius), 60.0) * 1000.0;
  let to = normalize(d * far + gone);
  return textureSampleLevel(clouds, repeated, cloud_uv(vec3f(to.x, max(to.y, 0.0), to.z)), 0.0);
}
