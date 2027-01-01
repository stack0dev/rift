// The light of each pixel: the sun with its shadows, the sky, and the fog in between.

@group(1) @binding(0) var pixels: texture_2d<u32>;
@group(1) @binding(1) var depths: texture_depth_2d;
@group(1) @binding(2) var maps: texture_depth_2d_array;
@group(1) @binding(3) var compare: sampler_comparison;
@group(1) @binding(4) var<storage, read> light: array<vec4f, 16>;
@group(1) @binding(5) var sky: texture_2d<f32>;
@group(1) @binding(6) var gaps: texture_2d<f32>;
@group(1) @binding(7) var fog: texture_3d<f32>;
@group(1) @binding(8) var out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(9) var<storage, read> probes: array<vec4f>;
@group(1) @binding(10) var solids: acceleration_structure;
// The people.
@group(1) @binding(16) var crowd: acceleration_structure;
@group(1) @binding(11) var<storage, read> met_corners: array<u32>;
@group(1) @binding(12) var<storage, read> met_parts: array<u32>;
@group(1) @binding(13) var clouds: texture_2d<f32>;
@group(1) @binding(14) var cloud_shades: texture_2d<f32>;
// The picture of the frame before, and how far each pixel was from the camera, which is 0 where there is none yet.
@group(1) @binding(15) var last: texture_2d<f32>;

// Surfaces that are less rough than this send a ray for what they mirror. Leaves are too small to show it.
const MIRROR = 0.3;

// The light from all sides on a surface, divided by pi.
fn around(n: vec3f) -> vec3f {
  let e = light[0].rgb * 0.282095 + light[1].rgb * 0.488603 * n.y + light[2].rgb * 0.488603 * n.z + light[3].rgb * 0.488603 * n.x
    + light[4].rgb * 1.092548 * n.x * n.y + light[5].rgb * 1.092548 * n.y * n.z + light[6].rgb * 0.315392 * (3.0 * n.z * n.z - 1.0)
    + light[7].rgb * 1.092548 * n.x * n.z + light[8].rgb * 0.546274 * (n.x * n.x - n.y * n.y);
  return max(e, vec3f(0.0));
}

// How far light reaches past the edge where a surface turns away from it, in red, green, and blue.
const SKIN_SOFT = vec3f(0.26, 0.12, 0.08);

fn shine(n: vec3f, v: vec3f, l: vec3f, rough: f32, f0: vec3f) -> vec3f {
  let h = normalize(v + l);
  let nh = max(dot(n, h), 0.0);
  let nv = max(dot(n, v), 1.0e-3);
  let nl = max(dot(n, l), 1.0e-3);
  let a = rough * rough;
  let a2 = a * a;
  let d = a2 / (PI * pow(nh * nh * (a2 - 1.0) + 1.0, 2.0));
  let g = 0.5 / (nl * sqrt(nv * nv * (1.0 - a2) + a2) + nv * sqrt(nl * nl * (1.0 - a2) + a2));
  let f = f0 + (1.0 - f0) * pow(1.0 - max(dot(v, h), 0.0), 5.0);
  return min(d * g, 40.0) * f;
}

// The part of the light from all sides that a surface throws back like a mirror (Karis).
fn mirror_part(f0: vec3f, rough: f32, nv: f32) -> vec3f {
  let r = rough * vec4f(-1.0, -0.0275, -0.572, 0.022) + vec4f(1.0, 0.0425, 1.04, -0.04);
  let a = min(r.x * r.x, exp2(-9.28 * nv)) * r.x + r.y;
  let ab = vec2f(-1.04, 1.04) * a + r.zw;
  return f0 * ab.x + ab.y;
}

fn bell(wide: f32, x: f32) -> f32 { return exp(-0.5 * x * x / (wide * wide)) / (sqrt(2.0 * PI) * wide); }

fn hair_mirror(c: f32) -> f32 { return 0.046 + 0.954 * pow(1.0 - clamp(c, 0.0, 1.0), 5.0); }

// The light that a strand sends to the eye: what its outside mirrors, what goes through it, and what its far side mirrors after
// that (Marschner and others 2003, in the form of Karis 2016), and what many strands send on to each other. `lit` is how much
// light reaches the place.
fn strand_light(p: Pixel, v: vec3f, l: vec3f, lit: f32) -> vec3f {
  let t = p.strand;
  let sl = clamp(dot(t, l), -1.0, 1.0);
  let sv = clamp(dot(t, v), -1.0, 1.0);
  let vl = dot(v, l);
  let cos_d = max(cos(0.5 * abs(asin(sv) - asin(sl))), 0.05);
  let across_l = l - sl * t;
  let across_v = v - sv * t;
  let cos_phi = dot(across_l, across_v) * inverseSqrt(dot(across_l, across_l) * dot(across_v, across_v) + 1.0e-4);
  let half_phi = sqrt(clamp(0.5 + 0.5 * cos_phi, 0.0, 1.0));
  let bend = 1.19 / cos_d + 0.36 * cos_d;
  let tilt = 0.035;
  let wide = p.rough * p.rough;
  // The colour of the light that goes through is that of the strand many times.
  let color = clamp(p.color, vec3f(1.0e-3), vec3f(1.0));

  let sa = sin(-2.0 * tilt);
  let ca = cos(-2.0 * tilt);
  let shift = 2.0 * sa * (ca * half_phi * sqrt(1.0 - sv * sv) + sa * sv);
  var sum = vec3f(bell(wide * sqrt(2.0) * max(half_phi, 0.05), sl + sv - shift) * 0.25 * half_phi * hair_mirror(sqrt(clamp(0.5 + 0.5 * vl, 0.0, 1.0))));

  let a = 1.0 / bend;
  let h = half_phi * (1.0 + a * (0.6 - 0.8 * cos_phi));
  let through = 1.0 - hair_mirror(cos_d * sqrt(clamp(1.0 - h * h, 0.0, 1.0)));
  sum += bell(wide * 0.5, sl + sv - tilt) * exp(-3.65 * cos_phi - 3.98) * through * through * pow(color, vec3f(0.5 * sqrt(max(1.0 - h * h * a * a, 0.0)) / cos_d));

  let back = hair_mirror(cos_d * 0.5);
  sum += bell(wide * 2.0, sl + sv - 4.0 * tilt) * exp(17.0 * cos_phi - 16.78) * (1.0 - back) * (1.0 - back) * back * pow(color, vec3f(0.8 / cos_d));

  let facing = normalize(across_v + vec3f(1.0e-6));
  let round = normalize(mix(facing, p.normal, 0.6));
  let spread = clamp((dot(round, l) + 0.6) / 2.56, 0.0, 1.0) / PI;
  // The strands above keep what mirrors at the roots in the dark.
  return (min(sum, vec3f(1.5)) * p.gaps * p.gaps + pow(color, vec3f(0.85)) * spread * (0.4 + 0.6 * p.gaps)) * lit;
}

// How much a lamp gives to a place when nothing stands between them, or 0.
fn lamp_weight(lamp: Lamp, place: vec3f, v: vec3f, p: Pixel) -> f32 {
  let to = lamp.place - place;
  let far = length(to);
  if (far >= lamp.reach) { return 0.0; }
  // Light that goes through a leaf comes from its other side, and light in skin reaches a little past the edge.
  let edge = select(select(0.0, -SKIN_SOFT.r * far, p.skin), -0.5 * far, p.hair);
  if (dot(p.flat_normal, to) <= edge && p.through <= 0.0) { return 0.0; }
  var much = abs(dot(p.normal, to / far)) + 0.1;
  // A smooth surface mirrors a lamp that gives it little other light. A usual surface throws a tenth of that back.
  if (p.rough < 0.5) { much += 10.0 * shine(p.normal, v, to / far, max(p.rough, 0.12), vec3f(0.04)).g; }
  return luminance(lamp.light) * lamp_part(lamp, far) * much;
}

fn sky_seen(d: vec3f) -> vec3f {
  let cloud = clouds_in(d, frame.clouds_move.xyz);
  return clear_sky(sky, d, normalize(frame.sun.xz + vec2f(1.0e-6, 0.0))) * cloud.a + cloud.rgb;
}

// The fog on a part of a way that starts at a height. It has no shadows, so near the camera fog.wgsl has the fog.
fn far_fog(color: vec3f, at: vec3f, way: vec3f, from: f32, away: f32) -> vec3f {
  if (away <= from) { return color; }
  let high = at.y - frame.fog.z;
  let start = high + way.y * from;
  let k = way.y / frame.fog.y;
  let long = away - from;
  let part = select((1.0 - exp(-clamp(k * long, -20.0, 20.0))) / k, long, abs(k) < 1.0e-4);
  let much = frame.fog.x * exp(-max(start, 0.0) / frame.fog.y) * min(part, 1.0e5);
  let g = frame.fog_color.w;
  let c = dot(way, frame.sun.xyz);
  let forward = (1.0 - g * g) / (4.0 * PI * pow(1.0 + g * g - 2.0 * g * c, 1.5));
  let sun = light[9].rgb * cloud_shade(at + way * min(from + long * 0.5, 4000.0));
  let shade = (sun * (mix(1.0 / (4.0 * PI), forward, 0.8) * 0.8 + AGAIN) + light[0].rgb * 0.282095 / PI) * frame.fog_color.rgb;
  return mix(shade, color, exp(-much));
}

// The air between the eye and a place far away: it takes some of the light, blue most of all, and sends that of the sky at
// the horizon. `frame.world.w` is how much haze is in it.
fn far_air(color: vec3f, way: vec3f, away: f32) -> vec3f {
  let long = min(away, 60000.0) * 0.001;
  let left = exp(-(RAYLEIGH + MIE_LOST * frame.world.w) * long * exp(-max(frame.eye.y + way.y * away * 0.5, 0.0) / 2500.0));
  let side = normalize(vec3f(way.x, 0.03, way.z));
  return mix(clear_sky(sky, side, normalize(frame.sun.xz + vec2f(1.0e-6, 0.0))) * 0.8, color, left);
}

@compute @workgroup_size(8, 8)
fn shine_on(@builtin(global_invocation_id) id: vec3u) {
  if (id.x >= u32(frame.size.x) || id.y >= u32(frame.size.y)) { return; }
  let depth = textureLoad(depths, id.xy, 0);
  let uv = (vec2f(id.xy) + 0.5) * frame.size.zw;
  let noise = dither(vec2f(id.xy), frame.sun.w);
  var color: vec3f;
  var away = 1.0e5;
  let way = normalize(world_at(uv, max(depth, 1.0e-6)) - frame.eye.xyz);
  if (depth <= 0.0) {
    let up = normalize(vec3f(way.x, max(way.y, 0.002), way.z));
    let c = dot(way, frame.sun.xyz);
    color = sky_seen(up) + light[9].rgb * smoothstep(0.99996, 0.99998, c) * 400.0 * clouds_in(up, frame.clouds_move.xyz).a;
  } else {
    let place = world_at(uv, depth);
    away = distance(place, frame.eye.xyz);
    let p = unpack(textureLoad(pixels, id.xy, 0));
    let v = -way;
    let l = frame.sun.xyz;
    let gap = textureSampleLevel(gaps, smooth_edge, uv, 0.0);
    let open_way = normalize(gap.xyz * 2.0 - 1.0);
    let open = min(gap.a, p.gaps);
    // What metal does not throw back like a mirror it takes.
    let f0 = select(vec3f(0.04), p.color, p.metal);
    let own_color = select(p.color, vec3f(0.0), p.metal || p.glass);
    let nl = dot(p.normal, l);
    let facing = dot(p.flat_normal, l);
    var lit = 0.0;
    // The skin of a far tree stands for many leaves: light goes some metres into it, and comes out on every side.
    let crown = p.through > 0.1 && p.through < 0.5;
    var turned_to = 1.0;
    if (p.body) {
      // The folds of someone who moves turn single triangles away from the sun, so here the light ends where the smooth normal and
      // the shadow say.
      lit = shade_soft(maps, compare, place + l * 0.022 + p.normal * 0.006, select(-p.normal, p.normal, nl > 0.0), noise);
    } else {
      // Where a round surface turns away from the sun its triangles do so one by one, and the light must not end at their sides.
      turned_to = smoothstep(-0.22, 0.04, facing);
      let side_out = select(-p.flat_normal, p.flat_normal, facing > select(-0.22, 0.0, p.through > 0.0));
      if (turned_to > 0.0 || p.through > 0.0) { lit = shade_soft(maps, compare, place + select(vec3f(0.0), l * 3.0, crown), side_out, noise); }
    }
    let sun = light[9].rgb * lit * cloud_shade(place);
    color = sun * max(nl, 0.0) * turned_to * (own_color / PI * (1.0 - p.through * 0.4) + shine(p.normal, v, l, max(p.rough, 0.08), f0));
    if (crown) { color = sun * (max(nl * 0.6 + 0.4, 0.0) * 0.65 + 0.1) * own_color / PI; }
    if (p.skin) {
      // Red light goes farthest into skin, so it reaches past the edge of the light, and the edge of a shadow is red.
      let past = max((vec3f(nl) + SKIN_SOFT) / (1.0 + SKIN_SOFT), vec3f(0.0));
      color = light[9].rgb * cloud_shade(place) * pow(vec3f(lit), vec3f(0.75, 1.0, 1.1)) * (past * own_color / PI + max(nl, 0.0) * shine(p.normal, v, l, max(p.rough, 0.2), vec3f(0.028)));
    }
    if (p.hair) {
      // The hair at the edge of the light is thin, so the light ends softly there and not where the shadow map has its steps.
      color = light[9].rgb * cloud_shade(place) * strand_light(p, v, l, lit * smoothstep(-0.05, 0.45, facing));
    }
    // A leaf is bright from behind, with more of its own colour.
    let behind = pow(clamp(dot(-v, l), 0.0, 1.0), 4.0) * 0.8 + 0.4;
    color += sun * p.through * max(-nl, 0.0) * behind * own_color * (own_color * 1.6 + 0.35) / PI;
    // Two rays look for lamps. Each goes to a lamp by chance, and the brighter a lamp is here the more often it is the one
    // (Talbot and others 2005). With one or two lamps in reach the rays go to those.
    var all_lamps = 0.0;
    var reached = 0u;
    for (var i = 0u; i < lamp_count(); i++) {
      let part = lamp_weight(lamp_of(i), place, v, p);
      all_lamps += part;
      reached += select(0u, 1u, part > 0.0);
    }
    // Over the frames each pixel takes steps that fill the range evenly, so the mean of a few frames is smooth already.
    let turn = fract(frame.sun.w * vec4f(0.618034, 0.754878, 0.569840, 0.430160));
    let pick = fract(dither(vec2f(id.xy) + 23.0, 0.0) + turn.x);
    var passed = 0.0;
    for (var i = 0u; i < lamp_count() && all_lamps > 0.0; i++) {
      let lamp = lamp_of(i);
      let part = lamp_weight(lamp, place, v, p);
      if (part <= 0.0) { continue; }
      let from = passed / all_lamps * 2.0;
      passed += part;
      let until = passed / all_lamps * 2.0;
      let hits = select(0.0, 1.0, pick >= from && pick < until) + select(0.0, 1.0, pick + 1.0 >= from && pick + 1.0 < until);
      let times = select(hits * all_lamps / (2.0 * part), 1.0, reached <= 2u);
      if (times <= 0.0) { continue; }
      let to = lamp.place - place;
      let far = length(to);
      let side = dot(p.normal, to / far);
      let front = p.skin || p.hair || dot(p.flat_normal, to) > 0.0;
      let spot = vec2f(id.xy) + f32(i) * vec2f(5.3, 11.7);
      let more = fract(vec3f(dither(spot, 0.0), dither(spot.yx + 31.0, 0.0), dither(spot + 67.0, 0.0)) + turn.yzw) * 2.0 - 1.0;
      if (!lamp_seen(solids, crowd, lamp, place + select(-p.flat_normal, p.flat_normal, front) * (0.004 + far * 0.001), more, p.body)) { continue; }
      let much = lamp.light * lamp_part(lamp, far) * times;
      if (p.hair) {
        color += much * strand_light(p, v, to / far, 1.0);
        continue;
      }
      if (p.skin) { color += much * max((vec3f(side) + SKIN_SOFT) / (1.0 + SKIN_SOFT) - max(side, 0.0), vec3f(0.0)) * own_color / PI; }
      color += much * max(side, 0.0) * (own_color / PI * (1.0 - p.through * 0.4) + shine(p.normal, v, to / far, max(p.rough, 0.12), f0));
      color += much * p.through * max(-side, 0.0) * own_color * (own_color * 1.6 + 0.35) * 0.5 / PI;
    }
    let near = bounced_at(place, p.flat_normal);
    let open_side = normalize(p.normal + open_way * 0.7);
    let from = mix(around(open_side) * frame.sky.x, bounced_on(near, open_side), near.sure);
    // Light that bounces in a gap takes the colour of its walls (Jimenez and others).
    let bounced = max(vec3f(open), ((open * (2.0404 * own_color - 0.3324) + (-4.7951 * own_color + 0.6417)) * open + (2.7552 * own_color + 0.6903)) * open);
    color += from * bounced * own_color * 0.9;
    let r = reflect(-v, p.normal);
    let nv = max(dot(p.normal, v), 0.0);
    let hidden = clamp(pow(nv + open, exp2(-16.0 * p.rough - 1.0)) - 1.0 + open, 0.0, 1.0);
    let far_side = around(r) * frame.sky.x;
    let near_side = mix(far_side, bounced_on(near, r), near.sure);
    // What stands around hides the sky from a mirror as much as from a rough surface.
    let sky_part = min(luminance(near_side) / max(luminance(far_side), 1.0e-4), 1.0);
    var mirrored: vec3f;
    if (p.rough < MIRROR && p.through <= 0.0) {
      // A smooth surface shows what stands around it: one ray in a frame, and over many frames all that its roughness spreads.
      let own = id.x + id.y * 8191u + u32(frame.sun.w) * 131071u + 977u;
      let spread = (vec3f(chance(own), chance(own + 1u), chance(own + 2u)) * 2.0 - 1.0) * p.rough * p.rough * 1.4;
      var way_out = normalize(r + spread);
      way_out += p.flat_normal * max(0.02 - dot(way_out, p.flat_normal), 0.0);
      let start = place + p.flat_normal * (0.004 + away * 0.001);
      var met = mirrored_on_screen(start, way_out, noise);
      if (met.a <= 0.0 && p.rough > 0.1 && !p.metal) {
        // Damp stone shows so little that the mean light there is enough.
        met = vec4f(near_side, 1.0);
      } else if (met.a <= 0.0) {
        let sky = sky_seen(vec3f(way_out.x, abs(way_out.y), way_out.z)) * frame.sky.x;
        met = vec4f(mirrored_by(start, way_out, sky, !p.body), 1.0);
      }
      // A single bright place that a rough surface meets would leave a spot.
      let most = select(1.0e6, luminance(near_side) * 6.0 + 0.02, p.rough > 0.1);
      mirrored = mix(met.rgb * min(1.0, most / max(luminance(met.rgb), 1.0e-6)), near_side, smoothstep(MIRROR - 0.12, MIRROR, p.rough));
    } else {
      mirrored = mix(sky_seen(vec3f(r.x, abs(r.y), r.z)) * frame.sky.x * sky_part, near_side, smoothstep(0.1, 0.7, p.rough));
    }
    // Few of the strands at a place mirror the sky to the eye.
    color += mirrored * mirror_part(f0, p.rough, nv) * hidden * select(1.0, 0.15 * p.gaps, p.hair);
    color += p.color * p.glow;
  }
  let water = (frame.water.x - frame.eye.y) / min(way.y, -1.0e-6);
  if (way.y < 0.0 && water < away && frame.eye.y > frame.water.x) {
    color = water_seen(frame.eye.xyz + way * water, way, color, away - water, water / frame.how.w, noise);
    away = water;
  }
  for (var i = 0; i < FALLS; i++) {
    let fall = fall_of(i);
    if (fall.wide <= 0.0) { continue; }
    let water = fall_seen(fall, frame.eye.xyz, way, away);
    if (water.a <= 0.0) { continue; }
    let g = 0.6;
    let c = dot(way, frame.sun.xyz);
    let forward = (1.0 - g * g) / (4.0 * PI * pow(1.0 + g * g - 2.0 * g * c, 1.5));
    let sun = light[9].rgb * shade_once(maps, compare, water.xyz) * cloud_shade(water.xyz);
    let shine = sun * (0.55 / PI + forward * 0.5) + (around(vec3f(0.0, 1.0, 0.0)) + around(-way)) * frame.sky.x * 0.4;
    color = mix(color, shine * vec3f(0.92, 0.97, 1.0), water.a);
    away = mix(away, distance(water.xyz, frame.eye.xyz), water.a);
  }
  if (AROUND && (depth > 0.0 || away < 1.0e5)) { color = far_air(color, way, away); }
  color = far_fog(color, frame.eye.xyz, way, frame.fog.w, away);
  let slice = log(max(min(away, frame.fog.w), 0.3) / 0.3) / log(frame.fog.w / 0.3);
  let near = textureSampleLevel(fog, smooth_edge, vec3f(uv, slice), 0.0);
  color = color * near.a + near.rgb;
  textureStore(out, id.xy, vec4f(color, away));
}
