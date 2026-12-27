// The materials of the green hills, and their clouds.

/// The height of a material between 0 and 1.
fn high(material: i32, uv: vec2f) -> f32 {
  switch material {
    case 0: {
      let bent = uv + 0.03 * vec2f(waves(uv, 5, 4, 10), waves(uv, 5, 4, 14));
      return 0.45 + 0.34 * waves(bent, 9, 4, 18) + 0.42 * waves(vec2f(bent.x, bent.y), 64, 3, 22);
    }
    case 1: {
      let bent = uv + 0.05 * vec2f(waves(uv, 4, 4, 20), waves(uv, 4, 4, 25));
      let c = cells(bent, 5, 7, 28);
      let crack = smoothstep(0.0, 0.13, c.y - c.x);
      let d = cells(bent + 0.31, 13, 17, 29);
      let small = smoothstep(0.0, 0.2, d.y - d.x);
      let plate = c.z * 0.28 + 0.12 * d.z;
      return 0.22 + plate * crack + 0.20 * sharp(bent, 4, 7, 30) + 0.10 * small * crack + 0.16 * waves(uv, 12, 5, 37);
    }
    case 2: { return beach(uv).high; }
    case 3: {
      let bent = uv + vec2f(0.035 * waves(uv, 5, 4, 50), 0.05 * waves(uv, 4, 3, 54));
      let c = cells(bent, 14, 4, 57);
      let plate = smoothstep(0.03, 0.42, c.y - c.x);
      return 0.12 + plate * (0.55 + 0.2 * c.z) + 0.22 * waves(uv, 16, 4, 58);
    }
    case 4: {
      let grain = wave(vec2f(uv.x * 48.0 + 1.6 * waves(uv, 3, 3, 60), uv.y * 4.0), 48, 63) * 0.5 + wave(vec2f(uv.x * 128.0, uv.y * 6.0), 128, 64) * 0.4;
      let split = smoothstep(0.55, 0.8, wave(vec2f(uv.x * 22.0, uv.y * 2.0), 22, 66));
      return 0.6 + 0.26 * grain - 0.5 * split;
    }
    case 5: {
      let p = uv * 64.0 * PI * 2.0;
      let over = sin(p.x) * sin(p.y);
      return 0.5 + 0.24 * over + 0.16 * abs(sin(p.x + p.y)) + 0.35 * waves(uv, 3, 4, 70);
    }
    default: {
      let bent = uv + 0.03 * vec2f(waves(uv, 3, 3, 80), waves(uv, 3, 3, 83));
      return 0.5 + 0.5 * waves(bent, 5, 5, 86) - 0.12 * (sharp(bent, 7, 4, 91) - 0.5);
    }
  }
}

/// How rough a material is, and how much its height bends the light.
fn feel(material: i32) -> vec2f {
  let all = array<vec2f, 7>(vec2f(0.9, 0.05), vec2f(0.8, 0.13), vec2f(0.8, 0.05), vec2f(0.9, 0.09), vec2f(0.78, 0.02), vec2f(0.9, 0.012), vec2f(0.1, 0.045));
  return all[material];
}

fn tone(material: i32, uv: vec2f, h: f32) -> vec3f {
  switch material {
    // The lawn has only how light it is. The meadow has the colour.
    case 0: { return vec3f(0.30 + 0.55 * h) * (1.0 + 0.25 * waves(uv, 40, 3, 110)); }
    case 1: {
      let warm = saturate(0.5 + waves(uv, 3, 5, 120));
      let c = mix(vec3f(0.17, 0.175, 0.17), vec3f(0.27, 0.25, 0.21), warm);
      // Lichen grows in round, light spots.
      let spots = cells(uv + 0.02 * vec2f(waves(uv, 8, 3, 123), waves(uv, 8, 3, 126)), 9, 9, 129);
      let lichen = smoothstep(0.34, 0.20, spots.x) * step(0.55, spots.z) * (0.6 + 0.8 * waves(uv, 30, 3, 131));
      return mix(c * (0.45 + 0.95 * h), mix(vec3f(0.42, 0.43, 0.36), vec3f(0.45, 0.33, 0.10), step(0.86, spots.z)), saturate(lichen) * 0.6);
    }
    case 2: {
      let own = beach(uv).own;
      if (own < 0.0) { return vec3f(0.145, 0.098, 0.060) * (0.75 + 0.8 * waves(uv, 24, 5, 130)); }
      let gray = 0.10 + 0.14 * fract(own * 13.7);
      return gray * mix(vec3f(0.95, 0.98, 1.0), vec3f(1.2, 1.0, 0.78), fract(own * 31.3)) * (0.55 + 0.6 * saturate(h * 1.5));
    }
    case 3: { return mix(vec3f(0.55, 0.52, 0.48), vec3f(0.34, 0.46, 0.22), smoothstep(0.05, 0.4, waves(uv, 4, 5, 145)) * 0.7) * (0.35 + 0.95 * h) * (1.0 + 0.4 * waves(uv, 5, 4, 140)); }
    case 4: { return mix(vec3f(0.5, 0.47, 0.44), vec3f(0.62, 0.6, 0.57), saturate(0.5 + waves(uv, 3, 4, 150))) * (0.45 + 0.8 * h); }
    case 5: { return vec3f(0.5) * (0.78 + 0.4 * h); }
    default: { return vec3f(h); }
  }
}

const CLOUD_LOW = 1100.0;
const CLOUD_HIGH = 2300.0;

fn cloud(p: vec3f, parts: i32) -> f32 {
  let up = (p.y - CLOUD_LOW) / (CLOUD_HIGH - CLOUD_LOW);
  if (up < 0.0 || up > 1.0) { return 0.0; }
  // Clouds with a flat foot and a round top.
  let shape = smoothstep(0.0, 0.07, up) * smoothstep(1.0, 0.5, up);
  let field = noise3(vec3f(p.x / 5200.0, 5.3, p.z / 5200.0)) * 0.75;
  let d = puffs(vec3f(p.x / 1500.0, p.y / 1100.0, p.z / 1500.0), parts) + field - 0.10 - 0.42 * up;
  return saturate(d * 6.0) * shape;
}

/// The light of the thin high clouds. `toward` is 1 at the sun.
fn ice(toward: f32) -> vec3f { return vec3f(0.95, 1.05, 1.18) * (0.75 + 0.4 * toward) + vec3f(1.0, 0.85, 0.6) * pow(toward, 14.0); }

/// The light of a point in a low cloud. `bright` is how much sun comes to it, and `up` is 1 at the top.
fn cloud_light(bright: f32, toward: f32, up: f32) -> vec3f {
  let edge = 0.85 + 1.4 * pow(toward, 9.0);
  return vec3f(2.05, 1.88, 1.60) * bright * edge + mix(vec3f(0.42, 0.50, 0.62), vec3f(0.55, 0.70, 0.95), up);
}
