// What is done with the finished picture: bright parts glow, and the light becomes the colours of a screen.

@group(1) @binding(0) var picture: texture_2d<f32>;
@group(1) @binding(1) var light: texture_2d<f32>;

struct Spot {
  @builtin(position) at: vec4f,
  @location(0) uv: vec2f,
}

@vertex
fn corner(@builtin(vertex_index) i: u32) -> Spot {
  let p = whole(i);
  return Spot(vec4f(p, 0.0, 1.0), p * vec2f(0.5, -0.5) + 0.5);
}

fn seen(uv: vec2f) -> vec3f { return min(textureSampleLevel(picture, clamped, uv, 0.0).rgb, vec3f(60.0)); }

/// Half the size. Each pixel gets the mean of 13 places. The first time, single bright pixels count less.
fn half_size(uv: vec2f, first: bool) -> vec3f {
  let d = 1.0 / vec2f(textureDimensions(picture));
  var sum = vec3f(0.0);
  var all = 0.0;
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      let c = seen(uv + vec2f(f32(x), f32(y)) * d * 2.0);
      var w = f32((2 - abs(x)) * (2 - abs(y)));
      if (first) { w /= 1.0 + max(c.r, max(c.g, c.b)); }
      sum += c * w;
      all += w;
    }
  }
  for (var k = 0; k < 4; k++) {
    let c = seen(uv + (vec2f(f32(k & 1), f32(k >> 1)) * 2.0 - 1.0) * d);
    var w = 4.0;
    if (first) { w /= 1.0 + max(c.r, max(c.g, c.b)); }
    sum += c * w;
    all += w;
  }
  return sum / all;
}

@fragment
fn first_down(in: Spot) -> @location(0) vec4f { return vec4f(half_size(in.uv, true), 1.0); }

@fragment
fn down(in: Spot) -> @location(0) vec4f { return vec4f(half_size(in.uv, false), 1.0); }

/// The picture of this size together with the soft light of the next smaller one.
@fragment
fn up(in: Spot) -> @location(0) vec4f {
  let d = 1.0 / vec2f(textureDimensions(light));
  var sum = vec3f(0.0);
  for (var y = -1; y <= 1; y++) {
    for (var x = -1; x <= 1; x++) {
      sum += textureSampleLevel(light, clamped, in.uv + vec2f(f32(x), f32(y)) * d, 0.0).rgb * f32((2 - abs(x)) * (2 - abs(y)));
    }
  }
  return vec4f(mix(seen(in.uv), sum / 16.0, 0.62), 1.0);
}

/// Bright light loses its colour slowly, as on film.
fn film(x: vec3f) -> vec3f {
  let a = mat3x3f(0.59719, 0.07600, 0.02840, 0.35458, 0.90834, 0.13383, 0.04823, 0.01566, 0.83777) * x;
  let b = (a * (a + 0.0245786) - 0.000090537) / (a * (0.983729 * a + 0.4329510) + 0.238081);
  return saturate(mat3x3f(1.60475, -0.10208, -0.00327, -0.53108, 1.10813, -0.07276, -0.07367, -0.00605, 1.07602) * b);
}

@fragment
fn finish(in: Spot) -> @location(0) vec4f {
  let size = vec2f(textureDimensions(picture));
  let d = 1.0 / size;
  let middle = seen(in.uv);
  // A little sharper than it was drawn.
  let near = (seen(in.uv + vec2f(d.x, 0.0)) + seen(in.uv - vec2f(d.x, 0.0)) + seen(in.uv + vec2f(0.0, d.y)) + seen(in.uv - vec2f(0.0, d.y))) * 0.25;
  var c = max(middle + clamp((middle - near) * 0.35, -middle * 0.25, middle * 0.25), vec3f(0.0));
  c = mix(c, textureSampleLevel(light, clamped, in.uv, 0.0).rgb, 0.085);
  let q = in.uv - 0.5;
  c *= 1.0 - dot(q, q) * 0.55;
  c = film(c * 1.18);
  // Cool shadows and warm light.
  let l = dot(c, vec3f(0.2126, 0.7152, 0.0722));
  c = mix(vec3f(l), c, 1.10);
  c = saturate(c * mix(vec3f(0.97, 0.99, 1.05), vec3f(1.03, 1.0, 0.96), smoothstep(0.05, 0.7, l)));
  let s = select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c < vec3f(0.0031308));
  return vec4f(s + (dither(in.at.xy) - 0.5) / 255.0, 1.0);
}
