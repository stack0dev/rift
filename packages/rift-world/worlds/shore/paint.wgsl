// The materials of the shore, and its clouds.

/// The height of a material between 0 and 1.
fn high(material: i32, uv: vec2f) -> f32 {
  switch material {
    case 0: {
      return 0.5 + 0.55 * waves(uv, 3, 5, 10) + 0.10 * waves(uv, 48, 3, 17);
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
      let c = cells(bent, 11, 4, 57);
      let plate = smoothstep(0.03, 0.42, c.y - c.x);
      return 0.12 + plate * (0.55 + 0.2 * c.z) + 0.22 * waves(vec2f(uv.x, uv.y), 16, 4, 58);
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
      return 0.5 + 0.5 * waves(bent, 5, 5, 86) - 0.18 * (sharp(bent, 7, 4, 91) - 0.5);
    }
  }
}

/// How rough a material is, and how much its height bends the light.
fn feel(material: i32) -> vec2f {
  let all = array<vec2f, 7>(vec2f(0.62, 0.035), vec2f(0.72, 0.13), vec2f(0.62, 0.075), vec2f(0.9, 0.09), vec2f(0.74, 0.02), vec2f(0.9, 0.012), vec2f(0.1, 0.06));
  return all[material];
}

fn tone(material: i32, uv: vec2f, h: f32) -> vec3f {
  switch material {
    case 0: { return vec3f(0.80, 0.85, 0.92) * (0.95 + 0.07 * waves(uv, 6, 4, 110)); }
    case 1: {
      let warm = saturate(0.5 + waves(uv, 3, 5, 120));
      let c = mix(vec3f(0.125, 0.122, 0.13), vec3f(0.23, 0.195, 0.165), warm);
      let moss = smoothstep(0.2, 0.5, waves(uv, 4, 5, 126)) * 0.55;
      return mix(c, vec3f(0.17, 0.155, 0.075), moss) * (0.45 + 0.95 * h);
    }
    case 2: {
      let own = beach(uv).own;
      if (own < 0.0) { return vec3f(0.150, 0.120, 0.095) * (0.75 + 0.7 * waves(uv, 32, 4, 130)); }
      let gray = 0.075 + 0.25 * pow(fract(own * 13.7), 1.7);
      let tint = mix(vec3f(0.88, 0.98, 1.12), vec3f(1.22, 1.0, 0.80), fract(own * 31.3));
      // Some stones have light veins.
      let vein = smoothstep(0.06, 0.0, abs(waves(uv, 9, 4, 136 + i32(own * 5.0)))) * step(0.72, fract(own * 53.1));
      return (gray * tint * (0.85 + 0.4 * waves(uv, 40, 4, 134)) + vein * 0.12) * (0.5 + 0.6 * saturate(h * 1.5));
    }
    case 3: { return vec3f(0.55, 0.52, 0.5) * (0.35 + 0.95 * h) * (1.0 + 0.4 * waves(uv, 5, 4, 140)); }
    case 4: { return mix(vec3f(0.5, 0.47, 0.44), vec3f(0.62, 0.6, 0.6), saturate(0.5 + waves(uv, 3, 4, 150))) * (0.45 + 0.8 * h); }
    case 5: { return vec3f(0.5) * (0.78 + 0.4 * h); }
    default: { return vec3f(h); }
  }
}

const CLOUD_LOW = 1500.0;
const CLOUD_HIGH = 2350.0;

fn cloud(p: vec3f, parts: i32) -> f32 {
  let up = (p.y - CLOUD_LOW) / (CLOUD_HIGH - CLOUD_LOW);
  if (up < 0.0 || up > 1.0) { return 0.0; }
  let shape = smoothstep(0.0, 0.16, up) * smoothstep(1.0, 0.35, up);
  let field = noise3(vec3f(p.x / 9000.0, 1.7, p.z / 6000.0)) * 0.55;
  let d = puffs(vec3f(p.x / 2100.0, p.y / 900.0, p.z / 1500.0), parts) + field - 0.12 - 0.35 * up;
  return saturate(d * 4.2) * shape;
}

/// The light of the thin high clouds. `toward` is 1 at the sun.
fn ice(toward: f32) -> vec3f { return vec3f(1.35, 0.72, 0.52) * (0.55 + 0.75 * toward) + vec3f(1.6, 0.7, 0.25) * pow(toward, 14.0); }

/// The light of a point in a low cloud. `bright` is how much sun comes to it, and `up` is 1 at the top.
fn cloud_light(bright: f32, toward: f32, up: f32) -> vec3f {
  let edge = 0.75 + 2.6 * pow(toward, 9.0);
  return vec3f(2.7, 1.08, 0.46) * bright * edge + mix(vec3f(0.20, 0.17, 0.27), vec3f(0.19, 0.24, 0.42), up);
}
