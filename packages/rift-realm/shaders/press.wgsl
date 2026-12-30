// Presses feet into the land. Each foot changes the part of `pressed` below it once, and ground.wgsl works out from the time
// how much of it is filled again.

struct Foot {
  // Where it is, which way it looks as a turn, and when it came.
  at: vec4f,
  // How large it is, 1 for that of a grown person, how hard it presses, and -1 for a left one or 1 for a right one.
  how: vec4f,
}

@group(1) @binding(0) var<uniform> feet: array<Foot, 16>;
@group(1) @binding(1) var<storage, read_write> pressing: array<vec2u>;

// The metres that a foot sinks into the land at a place.
fn soft_at(p: vec2f) -> f32 {
  let mixed = mix_at(p, 3.0);
  var soft = 0.0;
  for (var i = 0; i < 8; i++) { soft += mixed.much[i] * materials[i * 2].y; }
  return soft;
}

@compute @workgroup_size(8, 8)
fn press(@builtin(global_invocation_id) id: vec3u) {
  let foot = feet[id.z];
  let c = vec2i(floor(foot.at.xy * TRACK_FINE)) + vec2i(id.xy) - 24;
  let p = (vec2f(c) + 0.5) / TRACK_FINE;
  let ahead = vec2f(sin(foot.at.z), -cos(foot.at.z));
  let off = (p - foot.at.xy) / foot.how.x;
  // x goes to the outer side of the foot, and y to its toes.
  let q = vec2f((off.x * -ahead.y + off.y * ahead.x) * foot.how.z, dot(off, ahead));
  let ball = length((q - vec2f(0.006, 0.06)) * vec2f(18.0, 10.0));
  let heel = length((q - vec2f(-0.004, -0.095)) * vec2f(22.0, 17.0));
  let arch = length((q - vec2f(0.004, -0.03)) * vec2f(27.0, 11.0));
  // The edge breaks by chance.
  let sole = min(min(ball, heel), arch) + (noise2(p * 60.0) - 0.5) * 0.3 + (noise2(p * 23.0 + 9.0) - 0.5) * 0.25;
  if (sole > 2.6) { return; }
  let soft = soft_at(p) * foot.how.y;
  if (soft < 0.002) { return; }
  let inside = 1.0 - smoothstep(0.75, 1.2, sole);
  // The toes push off, so they go in deeper than the middle.
  let sunk = inside * soft * (0.85 + 0.9 * abs(q.y)) - inside * (noise2(p * 40.0) - 0.5) * soft * 0.12;
  // What had to go stands around it, most of it behind the heel and beside the ball.
  let rim = smoothstep(1.0, 1.35, sole) * (1.0 - smoothstep(1.4, 2.5, sole)) * soft * 0.32 * (0.4 + 1.1 * noise2(p * 14.0 + 5.0));
  let at = track_index(c);
  let old = track_of(pressing[at], c, foot.at.w);
  let deep = select(max(old.x, sunk), old.x - rim * step(old.x, 0.01), inside <= 0.0);
  pressing[at] = track_packed(vec2f(deep, max(old.y, inside)), c, foot.at.w);
}
