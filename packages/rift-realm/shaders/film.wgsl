// Writes the picture for the screen.

@group(1) @binding(0) var light: texture_2d<f32>;
@group(1) @binding(1) var glow: texture_2d<f32>;
@group(1) @binding(2) var<storage, read> taken: array<vec4f, 4>;
@group(1) @binding(3) var depths: texture_depth_2d;
@group(1) @binding(4) var<storage, read> air: array<vec4f, 16>;

struct Out {
  @builtin(position) place: vec4f,
  @location(0) uv: vec2f,
}

@vertex
fn whole(@builtin(vertex_index) i: u32) -> Out {
  let p = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
  return Out(vec4f(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0), p);
}

// The curve of a film (AgX by Sobotka, with the fit of Wrensch).
fn film_curve(x: vec3f) -> vec3f {
  let x2 = x * x;
  let x4 = x2 * x2;
  return 15.5 * x4 * x2 - 40.14 * x4 * x + 31.96 * x4 - 6.868 * x2 * x + 0.4298 * x2 + 0.1191 * x - 0.00232;
}

fn filmed(c: vec3f) -> vec3f {
  let to = mat3x3f(0.842479062253094, 0.0423282422610123, 0.0423756549057051, 0.0784335999999992, 0.878468636469772, 0.0784336, 0.0792237451477643, 0.0791661274605434, 0.879142973793104);
  let back = mat3x3f(1.19687900512017, -0.0528968517574562, -0.0529716355144438, -0.0980208811401368, 1.15190312990417, -0.0980434501171241, -0.0990297440797205, -0.0989611768448433, 1.15107367264116);
  var v = clamp((log2(max(to * c, vec3f(1.0e-10))) + 12.47393) / (4.026069 + 12.47393), vec3f(0.0), vec3f(1.0));
  v = film_curve(v);
  // More contrast and colour than the plain curve.
  v = pow(max(v, vec3f(0.0)), vec3f(1.45));
  let grey = dot(v, vec3f(0.2126, 0.7152, 0.0722));
  v = grey + (v - grey) * 1.3;
  return clamp(back * v, vec3f(0.0), vec3f(1.0));
}

// The flakes of falling snow on a ray, from `from` to `to` metres: how much of the pixel they hide. Space has cells of `cell`
// metres that fall and go with the wind, each with one flake or none. The ray goes from cell to cell.
fn flakes(way: vec3f, from: f32, to: f32, cell: f32, own: u32) -> f32 {
  let speed = vec3f(frame.wind.x * frame.wind.z * 1.6, -1.15, frame.wind.y * frame.wind.z * 1.6);
  let eye = frame.eye.xyz - speed * frame.eye.w;
  let start = (eye + way * from) / cell;
  var c = floor(start);
  let go = sign(way);
  let each = abs(1.0 / max(abs(way), vec3f(1.0e-5)));
  var next = (c + max(go, vec3f(0.0)) - start) / select(way, vec3f(1.0e-5), abs(way) < vec3f(1.0e-5));
  // What a flake falls while the picture takes light.
  let line = speed / 110.0 - way * dot(speed / 110.0, way);
  var clear = 1.0;
  for (var i = 0; i < 48; i++) {
    let at = vec3i(c);
    let h = hash1(u32(at.x) + own + hash1(u32(at.y) + hash1(u32(at.z))));
    if (chance(h) < frame.sky.w) {
      let turn = frame.eye.w * (1.0 + chance(h + 4u)) + chance(h + 5u) * 6.28;
      let flake = (c + 0.2 + 0.6 * vec3f(chance(h + 1u), chance(h + 2u), chance(h + 3u)) + 0.12 * vec3f(sin(turn), 0.0, cos(turn))) * cell - eye;
      let far = dot(flake, way);
      if (far > max(from, 1.4) && far < to) {
        let off = flake - way * far;
        let along = clamp(-dot(off, line) / dot(line, line), 0.0, 1.0);
        let round = 0.0010 + 0.0016 * chance(h + 6u);
        let pixel = far / frame.how.w;
        let much = 0.75 * smoothstep(round * 1.3 + pixel, 0.0, length(off + line * along)) * min(round / pixel, 1.0) * 2.0 * round / (2.0 * round + length(line) * 0.35);
        clear *= 1.0 - clamp(much, 0.0, 1.0);
      }
    }
    let least = min(next.x, min(next.y, next.z));
    if (from + least * cell > to) { break; }
    let which = vec3f(next <= vec3f(least));
    c += go * which;
    next += each * which;
  }
  return 1.0 - clear;
}

@fragment
fn develop(in: Out) -> @location(0) vec4f {
  let p = frame.size.zw;
  let c = textureSampleLevel(light, smooth_edge, in.uv, 0.0).rgb;
  let blur = (textureSampleLevel(light, smooth_edge, in.uv + vec2f(p.x, 0.0), 0.0).rgb + textureSampleLevel(light, smooth_edge, in.uv - vec2f(p.x, 0.0), 0.0).rgb
    + textureSampleLevel(light, smooth_edge, in.uv + vec2f(0.0, p.y), 0.0).rgb + textureSampleLevel(light, smooth_edge, in.uv - vec2f(0.0, p.y), 0.0).rgb) * 0.25;
  var color = max(c + (c - blur) * 0.35 / (1.0 + luminance(abs(c - blur)) * taken[0].x * 4.0), vec3f(0.0));
  if (frame.sky.w > 0.0) {
    let depth = textureLoad(depths, vec2i(in.place.xy), 0);
    let to_it = world_at(in.uv, max(depth, 1.0e-6)) - frame.eye.xyz;
    let far = select(length(to_it), 1.0e6, depth <= 0.0);
    let way = normalize(to_it);
    let much = 1.0 - (1.0 - flakes(way, 0.0, min(far, 6.0), 0.3, 0u)) * (1.0 - flakes(way, 6.0, min(far, 30.0), 0.8, 91u));
    let white = (air[0].rgb * 0.282095 * frame.sky.x + air[9].rgb * 0.05) * 0.9;
    color = mix(color, max(white, color), much);
  }
  color = mix(color, textureSampleLevel(glow, smooth_edge, in.uv, 0.0).rgb, 0.045);
  let d = in.uv - 0.5;
  color *= taken[0].x * (1.0 - dot(d, d) * 0.45);
  color = filmed(color);
  let grain = chance(hash2(vec2i(in.place.xy)) + u32(frame.sun.w)) - 0.5;
  return vec4f(color + grain * 0.012, 1.0);
}
