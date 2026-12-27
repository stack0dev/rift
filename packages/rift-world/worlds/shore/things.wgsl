// The surfaces of the shore: pines, rocks, and wood with snow on them, and the clothes of the traveller.

@fragment
fn bark_color(in: Solid) -> @location(0) vec4f {
  in_share(in);
  clear_view(in);
  let n = normalize(in.own_normal);
  let turn = atan2(in.own.z, in.own.x) / (2.0 * PI);
  // The seam of the angle must not change which size of the picture is used.
  let p = vec2f(turn * 2.0, in.own.y * 0.55);
  let d = max(length(dpdx(in.own)), length(dpdy(in.own))) * 0.8;
  let s = skin(BARK, p, vec2f(d, 0.0), vec2f(0.0, d));
  let side = normalize(cross(vec3f(0.0, 1.0, 0.0), n) + vec3f(1e-4, 0.0, 0.0));
  let bent = around(normalize(n - side * s.slope.x * 1.4 - vec3f(0.0, s.slope.y, 0.0)), in.thing.w * 0.0 + 0.0);
  let turned = normalize(in.normal + (bent - n));
  var color = in.color.rgb * s.color * 1.7;
  // The wind blew snow on one side of the trunk.
  let blown = smoothstep(0.25, 0.75, dot(normalize(in.normal), normalize(vec3f(0.75, 0.25, -0.65))) + (s.height - 0.5) * 0.9 - 0.1);
  color = mix(color, vec3f(0.78, 0.83, 0.9), blown * 0.8);
  return finished(looks(color, turned, 0.92, s.shade * 0.8), in, normalize(in.normal));
}

@fragment
fn built_color(in: Solid) -> @location(0) vec4f {
  in_share(in);
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let kind = i32(in.surface.x + 0.5);
  if (kind == 2) {
    // A window with a warm room behind it.
    let glow = 0.75 + 0.25 * noise3(vec3f(in.own.xy * 3.0, 1.0));
    return vec4f(through_air(vec3f(1.0, 0.47, 0.13) * 5.2 * glow * frame.window.w, in.place), 1.0);
  }
  if (kind == 1) {
    let r = wrapped(ROCK, in.own, dx, dy, on, 0.9, 1.0);
    let bent = normalize(n + (r.normal - on));
    let cap = smoothstep(0.55, 0.8, bent.y);
    return finished(looks(mix(r.skin.color, vec3f(0.79, 0.84, 0.92), cap * 0.0), bent, 0.8, in.color.a * r.skin.shade), in, n);
  }
  if (kind == 3) {
    let s = wrapped(SNOW, in.own, dx, dy, on, 2.1, 0.6);
    var look = looks(vec3f(0.80, 0.85, 0.92), normalize(n + (s.normal - on)), 0.65, in.color.a);
    look.soft = 0.35;
    return finished(look, in, n);
  }
  if (kind == 4) { return finished(looks(in.color.rgb, n, 0.45, in.color.a), in, n); }
  let up = abs(on.y) > 0.7;
  let place = select(select(in.own.xy, in.own.zy, abs(on.x) > 0.7), in.own.zx, up);
  // Each board has a colour of its own, which also picks its part of the picture.
  let p = place * 0.9 + vec2f(0.0, in.color.r * 91.0);
  let px = select(select(dx.xy, dx.zy, abs(on.x) > 0.7), dx.zx, up);
  let py = select(select(dy.xy, dy.zy, abs(on.x) > 0.7), dy.zx, up);
  let s = skin(PLANKS, p, px * 0.9, py * 0.9);
  var color = in.color.rgb * s.color * 3.4;
  if (kind == 5) {
    // Logs that burn: black, with coal in the cracks.
    let hot = smoothstep(0.1, -0.25, s.height - 0.55 + 0.35 * noise3(vec3f(in.own * 9.0 + vec3f(0.0, frame.eye.w * 0.25, 0.0)))) * smoothstep(0.46, 0.1, in.own.y);
    let c = finished(looks(color, n, 0.95, 0.4), in, n);
    return vec4f(c.rgb * 0.5 + vec3f(1.0, 0.22, 0.03) * hot * 7.0 * frame.fire.w, 1.0);
  }
  let across = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), abs(on.x) > 0.7 || up);
  let bent = normalize(n - around(across, 0.0) * s.slope.x);
  // Snow lies along the edges of boards that look up.
  let snow = select(0.0, smoothstep(0.52, 0.66, 0.5 + 0.8 * noise3(in.own * vec3f(1.3, 1.0, 1.3)) + 0.3 * noise3(in.own * 6.0)), on.y > 0.7);
  color = mix(color, vec3f(0.79, 0.84, 0.92), snow);
  return finished(looks(color, normalize(mix(bent, n, snow)), s.rough, in.color.a * s.shade), in, n);
}

@fragment
fn rock_color(in: Solid) -> @location(0) vec4f {
  in_share(in);
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let shift = in.thing.z * 17.0;
  let a = wrapped(ROCK, in.own + shift, dx, dy, on, 2.6, 1.0);
  let b = wrapped(ROCK, in.own * 1.0 + shift * 2.0, dx, dy, on, 0.7, 0.55);
  let bent = normalize(n + (a.normal - on) + (b.normal - on));
  var color = a.skin.color * (0.55 + 2.1 * b.skin.color.g) * 1.15;
  let ground = land_height(in.place.xz);
  // Snow lies on top of the stones that the water does not reach.
  let dry = smoothstep(0.35, 0.95, ground + in.own.y * 0.6);
  let lies = smoothstep(0.50, 0.78, n.y + (bent.y - n.y) * 0.5 + (a.skin.height - 0.5) * 0.35) * dry;
  let wet = (1.0 - smoothstep(0.12, 0.5, in.place.y + (a.skin.height - 0.5) * 0.3)) * (1.0 - lies);
  color = mix(color * mix(1.0, 0.45, wet), vec3f(0.79, 0.84, 0.92), lies);
  // Snow is also blown against the foot of a stone.
  var look = looks(color, normalize(mix(bent, n, lies * 0.7)), mix(mix(0.8, 0.22, wet), 0.65, lies), mix(a.skin.shade * b.skin.shade, 1.0, lies) * mix(0.55, 1.0, smoothstep(0.0, 0.35, in.place.y - ground)));
  look.soft = 0.3 * lies;
  return finished(look, in, n);
}

@fragment
fn branch_color(in: Solid, @builtin(front_facing) front: bool) -> @location(0) vec4f {
  let s = textureSample(leaf, clamped, in.surface);
  let size = vec2f(textureDimensions(leaf));
  // The edge of the needles is one pixel wide at every distance.
  let wide = max(fwidth(s.a), 0.02);
  let cover = saturate((s.a - 0.42) / wide + 0.5);
  if (cover <= 0.02) { discard; }
  clear_view(in);
  let n = normalize(in.normal);
  let tone = in.color.r;
  let up = select(-1.0, 1.0, front);
  var color = mix(vec3f(0.022, 0.043, 0.028), vec3f(0.050, 0.072, 0.036), tone) * (0.35 + 1.15 * s.r);
  color = mix(color, vec3f(0.10, 0.068, 0.045), s.b * 0.8);
  let heavy = 0.38 + 0.5 * in.thing.z;
  let snow = smoothstep(0.35, 0.75, s.g) * select(0.25, 1.0, front) * smoothstep(0.0, 0.35, heavy + in.color.g * 0.3);
  color = mix(color, vec3f(0.76, 0.81, 0.90), snow);
  var look = looks(color, normalize(n + vec3f(0.0, 0.25 * up, 0.0)), 0.72, in.color.a * mix(0.75, 1.0, snow));
  look.soft = 0.45;
  look.through = mix(vec3f(0.12, 0.13, 0.045), vec3f(0.5, 0.45, 0.42), snow) * in.color.a;
  let c = finished(look, in, n);
  return vec4f(c.rgb, share_of(cover, in));
}

@fragment
fn body_color(in: Solid) -> @location(0) vec4f {
  let dx = dpdx(in.own);
  let dy = dpdy(in.own);
  let n = normalize(in.normal);
  let on = normalize(in.own_normal);
  let kind = i32(in.surface.x + 0.5);
  var look = looks(in.color.rgb, n, 0.85, in.color.a);
  if (kind == 0) {
    let s = wrapped(CLOTH, in.own, dx, dy, on, 0.34, 1.0);
    let folds = wrapped(SNOW, in.own * vec3f(1.0, 1.6, 1.0), dx * vec3f(1.0, 1.6, 1.0), dy * vec3f(1.0, 1.6, 1.0), on, 0.55, 1.5);
    look.normal = normalize(n + (s.normal - on) * 0.9 + (folds.normal - on));
    look.color = in.color.rgb * s.skin.color * 3.6 * (0.8 + 0.4 * folds.skin.height);
    // Thin hairs at the edge of the cloth catch the light.
    look.soft = 0.12;
    // Snow stays on the shoulders and the hood.
    let lies = smoothstep(0.62, 0.95, n.y + (s.skin.height - 0.5) * 0.5 + 0.35 * noise3(in.own * 23.0)) * 0.75;
    look.color = mix(look.color, vec3f(0.8, 0.85, 0.92), lies);
  } else if (kind == 1) {
    look.color = in.color.rgb * vec3f(1.0, 0.92, 0.88);
    look.rough = 0.5;
    look.soft = 0.25;
    look.through = vec3f(0.35, 0.06, 0.03);
  } else if (kind == 2) {
    let s = wrapped(ROCK, in.own, dx, dy, on, 0.5, 0.25);
    look.normal = normalize(n + (s.normal - on));
    look.color = in.color.rgb * (0.6 + 2.0 * s.skin.color.g);
    look.rough = 0.5;
  } else {
    look.rough = 0.08;
  }
  return finished(look, in, n);
}
