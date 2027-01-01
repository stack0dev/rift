// The lamps near the camera: lanterns, torches, and fires.

struct Lamp {
  place: vec3f,
  // How far its light goes, in metres.
  reach: f32,
  light: vec3f,
  // Things nearer than this to the middle do not stand in its light: they are the lamp.
  size: f32,
}

@group(0) @binding(15) var<storage, read> lamps: array<vec4f>;

fn lamp_count() -> u32 { return u32(lamps[0].x); }

fn lamp_of(i: u32) -> Lamp {
  let a = lamps[i * 2u + 1u];
  let b = lamps[i * 2u + 2u];
  return Lamp(a.xyz, a.w, b.rgb, b.w);
}

// The light that comes from a lamp at a distance: the square law, down to nothing at the reach (Karis).
fn lamp_part(lamp: Lamp, away: f32) -> f32 {
  let k = away / lamp.reach;
  let edge = clamp(1.0 - k * k * k * k, 0.0, 1.0);
  return edge * edge / max(away * away, 0.01);
}

// The form of a body that rays meet is up to some centimetres from its skin. A ray that starts on someone looks for bodies only
// this far from there, so that they give no shade to the place itself.
const OFF_BODY = 0.25;

fn way_free(solids: acceleration_structure, place: vec3f, way: vec3f, from: f32, until: f32) -> bool {
  if (until <= from) { return true; }
  var query: ray_query;
  rayQueryInitialize(&query, solids, RayDesc(5u, 255u, from, until, place, way));
  rayQueryProceed(&query);
  return rayQueryGetCommittedIntersection(&query).kind == 0u;
}

// Whether a lamp and a place see each other. `more` moves the place on the lamp, so that its shadows are soft, and `body` says
// that the place is on someone.
fn lamp_seen(solids: acceleration_structure, crowd: acceleration_structure, lamp: Lamp, place: vec3f, more: vec3f, body: bool) -> bool {
  let to = lamp.place + more * lamp.size * 0.35 - place;
  let away = length(to);
  if (away <= lamp.size) { return true; }
  let until = away - lamp.size;
  return way_free(solids, place, to / away, 0.004, until) && way_free(crowd, place, to / away, select(0.004, OFF_BODY, body), until);
}
