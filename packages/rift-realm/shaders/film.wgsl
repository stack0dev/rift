// Writes the picture for the screen.

@group(1) @binding(0) var light: texture_2d<f32>;
@group(1) @binding(1) var glow: texture_2d<f32>;
@group(1) @binding(2) var<storage, read> taken: array<vec4f, 4>;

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

@fragment
fn develop(in: Out) -> @location(0) vec4f {
  let p = frame.size.zw;
  let c = textureSampleLevel(light, smooth_edge, in.uv, 0.0).rgb;
  let blur = (textureSampleLevel(light, smooth_edge, in.uv + vec2f(p.x, 0.0), 0.0).rgb + textureSampleLevel(light, smooth_edge, in.uv - vec2f(p.x, 0.0), 0.0).rgb
    + textureSampleLevel(light, smooth_edge, in.uv + vec2f(0.0, p.y), 0.0).rgb + textureSampleLevel(light, smooth_edge, in.uv - vec2f(0.0, p.y), 0.0).rgb) * 0.25;
  var color = max(c + (c - blur) * 0.35 / (1.0 + luminance(abs(c - blur)) * taken[0].x * 4.0), vec3f(0.0));
  color = mix(color, textureSampleLevel(glow, smooth_edge, in.uv, 0.0).rgb, 0.045);
  let d = in.uv - 0.5;
  color *= taken[0].x * (1.0 - dot(d, d) * 0.45);
  color = filmed(color);
  let grain = chance(hash2(vec2i(in.place.xy)) + u32(frame.sun.w)) - 0.5;
  return vec4f(color + grain * 0.012, 1.0);
}
