// The materials of the land: up to eight, which are the first of `materials`. land_cover says how much of each there is.
// Each has a height map, and where two meet, the one that stands higher shows, so earth lies between stones.

struct Mixed {
  much: array<f32, 8>,
  height: f32,
}

fn mix_at(p: vec2f, level: f32) -> Mixed {
  let uv = (p - frame.land.xy) / frame.land.z;
  let edge = (vec2f(noise2(p * 2.3), noise2(p * 2.3 + 31.7)) - 0.5) * 0.7 / frame.land.z;
  let a = textureSampleLevel(land_cover, smooth_edge, uv + edge, 0, 0.0);
  let b = textureSampleLevel(land_cover, smooth_edge, uv + edge, 1, 0.0);
  var much = array<f32, 8>(a.x, a.y, a.z, a.w, b.x, b.y, b.z, b.w);
  var heights = array<f32, 8>(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
  var top = 0.0;
  for (var i = 0; i < 8; i++) {
    if (much[i] < 0.02) {
      much[i] = 0.0;
      continue;
    }
    let m = materials[i * 2];
    heights[i] = textureSampleLevel(bumps, repeated, p / m.z, i, level).x;
    much[i] += heights[i] * 0.55 * min(much[i] * 8.0, 1.0);
    top = max(top, much[i]);
  }
  var sum = 0.0;
  for (var i = 0; i < 8; i++) {
    much[i] = max(much[i] - top + 0.12, 0.0);
    sum += much[i];
  }
  var height = 0.0;
  for (var i = 0; i < 8; i++) {
    much[i] /= sum;
    height += much[i] * (heights[i] - 0.5) * materials[i * 2].w;
  }
  return Mixed(much, height);
}

fn bump_at(p: vec2f, level: f32) -> f32 {
  // Far away the bumps are smaller than a cell.
  if (level > 7.0) { return 0.0; }
  return mix_at(p, level).height;
}
