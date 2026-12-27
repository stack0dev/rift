// The Metal code of rift_film_macos.h.
#pragma once
static NSString *const FILM_SHADER = @R"(
#include <metal_stdlib>
#include <metal_raytracing>
using namespace metal;
using namespace metal::raytracing;

struct Look { float2 size; float samples, bounces; float4 back_top, back_low;
              float glow, glow_from, vignette, grain, split, exposure, seed, smoothing; };
struct Step { float4 stage[4]; float4 eye, right, up, forward, sky, horizon, ground; };
struct Flat { float4 place[3]; float4 color, color_to, axis, clip, box; float mesh, kind, line, time; float4 view, grade; };
struct Solid { float4 place[3]; float4 color, light; float clear, index, spread, mesh; float4 deep, second, along, under, marks; };
struct Lamp { float4 center, u, v, color; };
struct Corner { packed_float3 at, normal; };
// The rows of a shape. A shape of hairs has rows of a place and a radius, and `pieces` curves in each hair.
// `picture` is what a finish of PRINT shows. A finish of MAPS has the places of the corners in its pictures in
// `maps`, and the other pictures too.
struct Map { packed_float2 at; packed_float4 color; };
struct Shape { const device Corner *corners; const device Map *maps; uint pieces, unused; texture2d<float> picture, rough, normal, glow; };
// `to` goes from the world to a box or a ball with a half side or a radius of 1.
struct Smoke { float4 to[3]; float4 center, color, light, drift; float round, gaps, soft, unused; };
struct Pass { uint number, count, lamps, solids; float2 jitter; uint top, glass, smokes; };

// What the solids of a frame need. A kernel without these parts is faster.
constant bool HAS_SMOKE [[function_constant(0)]];
constant bool HAS_DEEP [[function_constant(1)]];
constant bool HAS_HAIR [[function_constant(2)]];
constant bool HAS_FINISH [[function_constant(3)]];
constant bool HAS_COVER = HAS_SMOKE || HAS_HAIR;

// Numbers that look random and are the same for the same seeds.
struct Random {
    uint state;
    Random(uint2 pixel, uint a, uint b) {
        state = pixel.x * 1973u + pixel.y * 9277u * 65537u + a * 26699u + b * 1664525u;
        next(); next();
    }
    uint next() {
        state = state * 747796405u + 2891336453u;
        uint word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
        return (word >> 22u) ^ word;
    }
    float one() { return float(next() >> 8) * 0x1p-24f; }
    float2 two() { float a = one(); return float2(a, one()); }
};

// --- Flat shapes ---

constant float MESH = 0, BOX = 1, PICTURE = 2;
struct Vary { float4 position [[position]]; float2 local; float2 stage; };

static Vary to_stage(float2 local, constant Flat &f, constant Step &step, constant Pass &pass, constant Look &look) {
    float4 p = float4(local, 0, 1);
    float4 s = float4(dot(f.place[0], p), dot(f.place[1], p), dot(f.place[2], p), 1);
    float4 c = float4(dot(step.stage[0], s), dot(step.stage[1], s), dot(step.stage[2], s), dot(step.stage[3], s));
    c.xy += pass.jitter * 2 / look.size * c.w;
    return { c, local, s.xy };
}

vertex Vary mesh_vertex(uint id [[vertex_id]], const device Corner *corners [[buffer(0)]], constant Flat &f [[buffer(1)]],
                        constant Step &step [[buffer(2)]], constant Pass &pass [[buffer(3)]], constant Look &look [[buffer(4)]]) {
    return to_stage(float3(corners[id].at).xy, f, step, pass, look);
}

vertex Vary box_vertex(uint id [[vertex_id]], constant Flat &f [[buffer(1)]], constant Step &step [[buffer(2)]],
                       constant Pass &pass [[buffer(3)]], constant Look &look [[buffer(4)]]) {
    float2 half_size = f.box.xy + f.box.w * 1.5 + 2;
    return to_stage(mix(-half_size, half_size, float2(id & 1, id >> 1)), f, step, pass, look);
}

static float box_distance(float2 p, float2 half_size, float radius) {
    float2 d = abs(p) - half_size + radius;
    return length(max(d, 0)) + min(max(d.x, d.y), 0.0) - radius;
}

static float inside(float distance) { return saturate(0.5 - distance / max(fwidth(distance), 1e-5)); }

static float4 colored(constant Flat &f, float2 local) {
    float t = saturate(dot(local - f.axis.xy, f.axis.zw) / max(dot(f.axis.zw, f.axis.zw), 1e-9));
    float4 c = mix(f.color, f.color_to, t);
    return float4(c.rgb * c.a, c.a);
}

static float clipped(constant Flat &f, float2 p) {
    float2 low = p - f.clip.xy, high = f.clip.zw - p;
    float2 one = max(fwidth(p), 1e-5);
    float2 cover = saturate(low / one + 0.5) * saturate(high / one + 0.5);
    return cover.x * cover.y;
}

fragment float4 mesh_fragment(Vary in [[stage_in]], constant Flat &f [[buffer(1)]]) {
    return colored(f, in.local) * clipped(f, in.stage);
}

static float3 to_screen(float3 c) { return select(1.055 * pow(max(c, 1e-6), 1 / 2.4) - 0.055, 12.92 * c, c <= 0.0031308); }
static float3 to_light(float3 c) { return select(pow((c + 0.055) / 1.055, 2.4), c / 12.92, c <= 0.04045); }

// Changes the colours of a picture as photo programs do: with the numbers that a screen gets.
// `grade` has the saturation, the contrast, the brightness, and the warmth.
static float4 graded(float4 c, float4 grade) {
    if (all(grade == float4(1, 1, 1, 0)) || c.a <= 0) return c;
    float3 s = to_screen(saturate(c.rgb / c.a));
    s = mix(float3(dot(s, float3(0.2126, 0.7152, 0.0722))), s, grade.x);
    s = ((s - 0.5) * grade.y + 0.5) * grade.z * float3(1 + 0.15 * grade.w, 1, 1 - 0.15 * grade.w);
    return float4(to_light(saturate(s)) * c.a, c.a);
}

// Where a box has the picture that fills it. The picture keeps its form, so a part of it is outside
// the box. `view` has the place in the picture that is in the middle of the box, and the zoom. Near an
// edge of the picture it is as close to the middle as it can be.
static float2 covered(float2 uv, float2 half_size, float2 size, float4 view) {
    float box = half_size.x / max(half_size.y, 1e-6), form = size.x / size.y;
    float2 part = min(float2(box / form, form / box), 1.0) / max(view.z, 1e-3);
    return clamp(view.xy, part * 0.5, 1 - part * 0.5) + (uv - 0.5) * part;
}

// `turns` is how many quarter turns to the right the picture needs.
fragment float4 box_fragment(Vary in [[stage_in]], constant Flat &f [[buffer(1)]], constant uint &turns [[buffer(5)]],
                             texture2d<float> picture [[texture(0)]]) {
    float d = box_distance(in.local, f.box.xy, min(f.box.z, min(f.box.x, f.box.y)));
    float cover;
    if (f.box.w > 0) {
        float t = saturate(0.5 - d / (2 * f.box.w));
        cover = t * t * (3 - 2 * t);
    } else {
        cover = inside(d);
        if (f.line > 0) cover *= 1 - inside(d + f.line);
    }
    float4 c = colored(f, in.local);
    if (f.kind == PICTURE) {
        constexpr sampler smooth_sampler(filter::linear, mip_filter::linear, max_anisotropy(8), address::clamp_to_edge);
        float2 size = float2(picture.get_width(), picture.get_height());
        float2 uv = covered(in.local / f.box.xy * float2(0.5, -0.5) + 0.5, f.box.xy, turns & 1 ? size.yx : size, f.view);
        switch (turns) {
        case 1: uv = float2(uv.y, 1 - uv.x); break;
        case 2: uv = 1 - uv; break;
        case 3: uv = float2(1 - uv.y, uv.x); break;
        }
        c *= graded(picture.sample(smooth_sampler, uv), f.grade);
    }
    return c * cover * clipped(f, in.stage);
}

// --- Strokes ---

struct Along { float4 position [[position]]; float2 local [[sample_no_perspective]]; float2 stage; float4 ends [[flat]]; float2 parts [[flat]]; };

// A box around one straight part, wide enough for its round ends.
vertex Along stroke_vertex(uint id [[vertex_id]], uint row [[instance_id]], const device Corner *rows [[buffer(0)]],
                           constant Flat &f [[buffer(1)]], constant Step &step [[buffer(2)]], constant Pass &pass [[buffer(3)]],
                           constant Look &look [[buffer(4)]]) {
    float3 a = rows[row].at, b = rows[row].normal;
    float2 along = normalize(b.xy - a.xy) * f.line * 0.5, side = float2(-along.y, along.x);
    float2 local = (id & 1 ? b.xy + along : a.xy - along) + (id >> 1 ? side : -side);
    Vary v = to_stage(local, f, step, pass, look);
    return { v.position, v.local, v.stage, float4(a.xy, b.xy), float2(a.z, b.z) };
}

fragment float4 stroke_fragment(Along in [[stage_in]], constant Flat &f [[buffer(1)]]) {
    float from = max(f.box.x, in.parts.x), to = min(f.box.y, in.parts.y);
    if (to < from || f.box.y <= f.box.x) discard_fragment();
    float2 a = in.ends.xy, d = in.ends.zw - a;
    float whole = max(in.parts.y - in.parts.x, 1e-9);
    float t = clamp(dot(in.local - a, d) / dot(d, d), (from - in.parts.x) / whole, (to - in.parts.x) / whole);
    if (distance(in.local, a + d * t) > f.line * 0.5) discard_fragment();
    float each = f.box.z + f.box.w;
    if (f.box.w > 0 && fract((in.parts.x + t * whole) / each) * each > f.box.z) discard_fragment();
    return colored(f, in.local) * clipped(f, in.stage);
}

// --- Sparks ---

struct Sparks { float2 area; float angle, turn, speed, slowest; float2 pull; float drag, wander, life, shortest, during, again, size, streak, seed, unused; };
struct Spark { float4 position [[position]]; float2 local; float2 stage; float2 half_size [[flat]]; float4 color [[flat]]; };

// The place of a spark after `t` seconds in still air, or with `drag`.
static float2 flown(float2 speed, float2 pull, float drag, float t) {
    if (drag < 0.05) return speed * t + pull * t * t * 0.5;
    float held = (1 - exp(-drag * t)) / drag;
    return speed * held + pull * (t - held) / drag;
}

vertex Spark spark_vertex(uint id [[vertex_id]], uint number [[instance_id]], constant Sparks &p [[buffer(0)]],
                          constant Flat &f [[buffer(1)]], constant Step &step [[buffer(2)]], constant Pass &pass [[buffer(3)]],
                          constant Look &look [[buffer(4)]]) {
    Random first(uint2(number, uint(p.seed)), 3, 5);
    float born = first.one() * p.during, age = f.time - born, turn = 0;
    if (p.again > 0) {
        float each = max(max(p.during, p.life), 1e-3);
        turn = floor(age / each);
        // Those of the time before 0 are there already.
        age -= turn * each;
    }
    Random random(uint2(number, uint(p.seed)), uint(int(turn) + 4096), 9);
    float life = p.life * mix(p.shortest, 1.0, random.one());
    Spark none = { float4(2, 2, 2, 1), 0, 0, 1, 0 };
    if (age < 0 || age >= life) return none;
    float2 start = (random.two() * 2 - 1) * p.area;
    float angle = p.angle + (random.one() * 2 - 1) * p.turn;
    float2 speed = p.speed * mix(p.slowest, 1.0, random.one()) * float2(cos(angle), sin(angle));
    float4 sway = float4(random.two(), random.two());
    float2 wave = p.wander * (sin(sway.xy * 6.2832 + age * (0.6 + sway.zw * 1.4)) - sin(sway.xy * 6.2832));
    float2 at = start + flown(speed, p.pull, p.drag, age) + wave;
    float2 way = (at - (start + flown(speed, p.pull, p.drag, max(age - 0.01, 0.0)) + wave)) / 0.01;
    float fast = length(way);
    float2 along = fast > 1e-3 ? way / fast : float2(1, 0);
    float x = age / life, size = p.size * mix(0.5, 1.0, random.one()) * 0.5;
    float2 half_size = float2(size + fast * p.streak * 0.5, size);
    // The box has room for the soft edge.
    float2 local = (float2(id & 1, id >> 1) * 2 - 1) * (half_size + size);
    Vary v = to_stage(at - along * (half_size.x - size) + along * local.x + float2(-along.y, along.x) * local.y, f, step, pass, look);
    float4 c = mix(f.color, f.color_to, x);
    c.a *= smoothstep(0.0, 0.06, x) * (1 - smoothstep(0.6, 1.0, x));
    return { v.position, local, v.stage, half_size, float4(c.rgb * c.a, c.a) };
}

fragment float4 spark_fragment(Spark in [[stage_in]], constant Flat &f [[buffer(1)]]) {
    float size = in.half_size.y;
    float d = length(float2(max(abs(in.local.x) - (in.half_size.x - size), 0.0), in.local.y)) / size;
    float soft = 1 - smoothstep(0.3, 2.0, d);
    // Light adds to what is behind it, so a spark covers nothing.
    return float4(in.color.rgb * soft * soft * clipped(f, in.stage), 0);
}

// --- Groups ---

vertex Vary group_vertex(uint id [[vertex_id]], constant Flat &f [[buffer(1)]], constant Step &step [[buffer(2)]],
                         constant Pass &pass [[buffer(3)]], constant Look &look [[buffer(4)]]) {
    return to_stage((float2(id & 1, id >> 1) * 2 - 1) * 20000, f, step, pass, look);
}

constant int RIPPLE = 1, ARCH = 2, TEAR = 3, WATER = 4;

// How steep the water is at a place, to the right and to the camera.
static float2 slope_of(constant Flat &f, float2 at) {
    float swell = f.box.z, length_of = max(f.box.w, 1e-3), time = f.view.y, front = f.view.z, across = f.view.w;
    float ring = f.grade.x, ring_length = max(f.grade.y, 1e-3);
    int count = max(int(f.grade.z), 1);
    float2 slope = 0;
    // Long waves are faster than short ones, and no two of these go the same way.
    for (int i = 0; i < 6; i++) {
        float angle = 0.7 + float(i) * 2.4, part = pow(0.76, float(i));
        float2 way = float2(cos(angle), sin(angle));
        slope += way * swell * cos(6.2832 * (dot(way, at) / (length_of * part) + time / sqrt(part)) + float(i) * 1.9);
    }
    for (int i = 0; i < count && ring != 0; i++) {
        float2 from = float2(count == 1 ? 0.0 : mix(-across, across, float(i) / float(count - 1)), f.grade.w);
        float far = max(distance(at, from), 1e-3), behind = front - far;
        if (behind > 0) slope += (at - from) / far * ring * smoothstep(0.0, ring_length, behind) * sin(6.2832 * behind / ring_length);
    }
    return slope;
}

// What water shows at a place under the line on which a flat picture stands. The camera is at the
// height of the horizon.
static float2 mirrored(constant Flat &f, float2 p) {
    if (p.y >= 0) return p;
    float high = max(f.box.x, 1e-3), far = max(f.box.y, 1e-3);
    float3 ray = float3(p.x, p.y - high, -far);
    float t = high / (high - p.y);
    float3 at = float3(p.x * t, 0, far * (1 - t));
    float2 slope = slope_of(f, at.xz);
    ray = reflect(ray, normalize(float3(-slope.x, 1, -slope.y)));
    // The light comes from the side of the camera, where there is no picture.
    if (ray.z > -1e-3 * far) return float2(1e6);
    float3 seen = at + ray * (at.z / -ray.z);
    // A steep wave can send it down to the water again.
    return float2(seen.x, abs(seen.y));
}

// Where the picture of a group has what shows at a place.
static float2 warped(constant Flat &f, float2 p) {
    switch (int(f.time)) {
    case RIPPLE: {
        float reach = f.box.x * (1 + f.box.w * max(-p.y, 0.0)), turn = 6.2832 * p.y / f.box.y, t = f.box.z * 6.2832;
        return p + reach * float2(sin(turn + t) + 0.6 * sin(turn * 1.7 - t * 1.3 + p.x * 0.004), 0.35 * sin(turn * 0.8 + t * 0.7 + p.x * 0.006));
    }
    case ARCH: {
        float x = p.x / f.box.y;
        return p - float2(0, f.box.x * (1 - x * x));
    }
    case TEAR: {
        Random random(uint2(int2(int(floor(p.y / f.box.y)), 0)), uint(int(f.box.z)), 1);
        float far = random.one() * 2 - 1;
        return p - float2(f.box.x * far * far * far, 0);
    }
    case WATER: return mirrored(f, p);
    }
    return p;
}

fragment float4 group_fragment(Vary in [[stage_in]], constant Flat &f [[buffer(1)]], constant Step &step [[buffer(2)]],
                               constant Pass &pass [[buffer(3)]], constant Look &look [[buffer(4)]],
                               texture2d<float> shown [[texture(0)]], texture2d<float> mask [[texture(1)]]) {
    constexpr sampler around(filter::linear, address::clamp_to_zero);
    float2 uv = in.position.xy / look.size;
    if (f.time > 0) {
        float4 c = to_stage(warped(f, in.local), f, step, pass, look).position;
        uv = c.xy / c.w * float2(0.5, -0.5) + 0.5;
    }
    float4 c = shown.sample(around, uv) * colored(f, in.local) * clipped(f, in.stage);
    if (f.line != 0) {
        float part = saturate(mask.sample(around, uv).a);
        c *= f.line > 0 ? part : 1 - part;
    }
    return c;
}

struct Whole { float4 position [[position]]; float2 uv; };
vertex Whole whole_vertex(uint id [[vertex_id]]) {
    float2 uv = float2((id << 1) & 2, id & 2);
    return { float4(uv.x * 2 - 1, 1 - uv.y * 2, 0, 1), uv };
}
fragment float4 back_fragment(Whole in [[stage_in]], constant Look &look [[buffer(4)]]) {
    return float4(mix(look.back_top.rgb, look.back_low.rgb, in.uv.y), 1);
}
fragment float4 world_fragment(Whole in [[stage_in]], constant Flat &f [[buffer(1)]], texture2d<float> world [[texture(0)]]) {
    return world.read(uint2(in.position.xy)) * f.color.a;
}

// Where the light through a pixel of glass comes from, and how far around that place, squared.
static float3 bend_of(float4 bend) {
    float2 to = bend.xy / max(bend.w, 1e-9);
    return float3(to, max(bend.z / max(bend.w, 1e-9) - dot(to, to), 0.0));
}

// The solids over a copy of the layers behind them, which glass shows where the light through it goes.
fragment float4 glass_fragment(Whole in [[stage_in]], constant Flat &f [[buffer(1)]], constant Look &look [[buffer(4)]],
                               texture2d<float> world [[texture(0)]], texture2d<float> tint [[texture(1)]],
                               texture2d<float> bend [[texture(2)]], texture2d<float> behind [[texture(3)]]) {
    constexpr sampler smooth_sampler(filter::linear, mip_filter::linear, address::clamp_to_edge);
    uint2 pixel = uint2(in.position.xy);
    float4 c = world.read(pixel), b = bend.read(pixel);
    if (b.w > 0) {
        // Light that goes to many places, as in rough glass, shows a blurred picture.
        float3 from = bend_of(b);
        float2 uv = in.position.xy / look.size + from.xy * float2(look.size.y / look.size.x, 1);
        float4 shown = behind.sample(smooth_sampler, uv, level(log2(max(sqrt(from.z) * look.size.y * 2, 1.0))));
        float3 t = tint.read(pixel).rgb;
        // What is behind can be clear itself, such as in a group.
        c.rgb += t * shown.rgb;
        c.a -= dot(t, float3(1.0 / 3)) * (1 - saturate(shown.a));
    }
    return c * f.color.a;
}

// --- Path traced solids ---

static float light_of(float3 c) { return dot(c, float3(0.2126, 0.7152, 0.0722)); }

static float3x3 frame_of(float3 n) {
    float s = n.z >= 0 ? 1.0 : -1.0, a = -1 / (s + n.z), b = n.x * n.y * a;
    return float3x3(float3(1 + s * n.x * n.x * a, s * b, -s * n.x), float3(b, s + n.y * n.y * a, -n.y), n);
}

static float2 disk(float2 r) {
    float angle = 2 * M_PI_F * r.x;
    return sqrt(r.y) * float2(cos(angle), sin(angle));
}

// The visible normals of a GGX surface (Heitz 2018), in the frame of the normal.
static float3 half_vector(float3 v, float a, float2 r) {
    float3 h = normalize(float3(a * v.xy, v.z));
    float len = dot(h.xy, h.xy);
    float3 t1 = len > 0 ? float3(-h.y, h.x, 0) / sqrt(len) : float3(1, 0, 0);
    float3 t2 = cross(h, t1);
    float2 d = disk(r);
    float s = 0.5 * (1 + h.z);
    d.y = (1 - s) * sqrt(max(0.0, 1 - d.x * d.x)) + s * d.y;
    float3 n = d.x * t1 + d.y * t2 + sqrt(max(0.0, 1 - dot(d, d))) * h;
    return normalize(float3(a * n.xy, max(1e-6, n.z)));
}
static float ggx(float nh, float a) { float t = nh * nh * (a * a - 1) + 1; return a * a / (M_PI_F * t * t); }
static float shade(float nv, float a) { return 2 * nv / (nv + sqrt(a * a + (1 - a * a) * nv * nv)); }
static float3 schlick(float3 f0, float c) { return f0 + (1 - f0) * pow(saturate(1 - c), 5); }

// The matt part of a `deep` surface comes from the light inside it (`walks`).
struct Surface { float3 color; float rough, metal; float3 f0; float gloss; bool deep; };

// The light that a surface sends to v from l, times the cosine, and in w how likely `bounce` picks l.
static float4 reflected(thread const Surface &s, float3 v, float3 l) {
    if (l.z <= 0 || v.z <= 0) return 0;
    float a = max(s.rough * s.rough, 1e-3);
    float3 h = normalize(v + l);
    float3 f = schlick(s.f0, dot(v, h));
    float d = ggx(h.z, a), g1 = shade(v.z, a);
    float3 mirror = f * d * g1 * shade(l.z, a) / (4 * v.z);
    float3 matte = s.deep ? float3(0) : (1 - f) * (1 - s.metal) * s.color * l.z / M_PI_F;
    float likely = mix(s.deep ? 0 : l.z / M_PI_F, g1 * d / (4 * v.z), s.gloss);
    return float4(mirror + matte, likely);
}

static float3 sky_light(constant Step &step, float3 d) {
    float3 to = d.y > 0 ? step.sky.rgb : step.ground.rgb;
    return mix(step.horizon.rgb, to, pow(abs(d.y), 0.6));
}

// The distance to a lamp along a ray, or a negative number.
static float lamp_distance(const device Lamp &lamp, float3 from, float3 d) {
    float3 u = lamp.u.xyz, v = lamp.v.xyz, n = cross(u, v);
    float side = dot(d, n);
    if (side >= 0) return -1;
    float t = dot(lamp.center.xyz - from, n) / side;
    float3 at = from + d * t - lamp.center.xyz;
    return abs(dot(at, u)) <= dot(u, u) && abs(dot(at, v)) <= dot(v, v) ? t : -1;
}

static float3 normal_of(const device Shape &shape, const device Solid &solid, uint triangle, float2 bary, thread float3 &flat_normal) {
    const device Corner *c = shape.corners + triangle * 3;
    float3 n = (1 - bary.x - bary.y) * float3(c[0].normal) + bary.x * float3(c[1].normal) + bary.y * float3(c[2].normal);
    float3 g = cross(float3(c[1].at) - float3(c[0].at), float3(c[2].at) - float3(c[0].at));
    // Normals turn with the transpose of the inverse, which the cross products of the rows give.
    float3 r0 = solid.place[0].xyz, r1 = solid.place[1].xyz, r2 = solid.place[2].xyz;
    float3 c0 = cross(r1, r2), c1 = cross(r2, r0), c2 = cross(r0, r1);
    float sign = dot(r0, c0) < 0 ? -1 : 1;
    flat_normal = normalize(sign * float3(dot(c0, g), dot(c1, g), dot(c2, g)));
    return normalize(sign * float3(dot(c0, n), dot(c1, n), dot(c2, n)));
}

// The smooth normals of a curved form can send light into the triangle that it left.
static float3 above(float3 d, float3 flat_normal) {
    float side = dot(d, flat_normal);
    return side > 1e-3 ? d : normalize(d + (2e-3 - 2 * min(side, 0.0)) * flat_normal);
}

typedef intersector<triangle_data, curve_data, instancing> Finder;
static Finder finder() {
    Finder find;
    find.assume_geometry_type(HAS_HAIR ? geometry_type::triangle | geometry_type::curve : geometry_type::triangle);
    find.assume_curve_basis(curve_basis::catmull_rom);
    find.assume_curve_type(curve_type::round);
    find.assume_curve_control_point_count(4);
    return find;
}

// What a ray can meet, in the masks of the solids: those that stop light, those with light inside, and
// those that light goes through.
constant uint STOPS = 1, DEEP = 2, CLEAR = 4;

constant float MAPS = 6;
constexpr sampler map_sampler(filter::linear, address::repeat);

static Map map_at(const device Shape &shape, uint triangle, float2 bary) {
    const device Map *m = shape.maps + triangle * 3;
    float3 part = float3(1 - bary.x - bary.y, bary);
    return Map{part.x * float2(m[0].at) + part.y * float2(m[1].at) + part.z * float2(m[2].at),
               part.x * float4(m[0].color) + part.y * float4(m[1].color) + part.z * float4(m[2].color)};
}

// Whether a solid has holes that its picture makes, such as leaves and hair on cards.
static bool has_holes(const device Solid &solid) { return HAS_FINISH && solid.second.w == MAPS && solid.along.y != 0; }

// How much of the light a place of such a solid stops, 0 to 1.
static float stops(const device Shape &shape, const device Solid &solid, uint triangle, float2 bary) {
    Map map = map_at(shape, triangle, bary);
    float alpha = float4(map.color).a;
    if (solid.second.x > 0) alpha *= shape.picture.sample(map_sampler, float2(map.at), level(0)).a;
    return solid.along.y > 0 ? float(alpha >= solid.along.y) : saturate(-solid.along.y * alpha);
}

// How much light passes from a point to a lamp. Clear solids tint it, and other solids stop it.
static float3 passes(instance_acceleration_structure world, const device Solid *solids, const device Shape *shapes, float3 from, float3 d, float most) {
    Finder any = finder();
    any.accept_any_intersection(true);
    if (any.intersect(ray(from, d, 1e-3, most), world, STOPS).type != intersection_type::none) return 0;
    float3 left = 1;
    Finder find = finder();
    for (int i = 0; i < 24; i++) {
        auto hit = find.intersect(ray(from, d, 1e-3, most), world, CLEAR);
        if (hit.type == intersection_type::none) return left;
        const device Solid &s = solids[hit.instance_id];
        if (has_holes(s)) {
            float part = 1 - stops(shapes[hit.instance_id], s, hit.primitive_id, hit.triangle_barycentric_coord);
            if (part <= 0 && s.clear <= 0) return 0;
            left *= part + (1 - part) * s.clear * mix(float3(1), s.color.rgb, 0.5) * 0.92;
        } else {
            left *= s.clear * mix(float3(1), s.color.rgb, 0.5) * 0.92;
        }
        from += d * hit.distance;
        most -= hit.distance;
        if (most <= 2e-3) return left;
    }
    return 0;
}

// --- Smoke, light inside solids, and hair ---
//
// Ported from Retina (https://github.com/BenGFly/retina), whose licence is in packages/rift-native/README.md.

// Smooth noise from -1 to 1 (Perlin 2002). The eight corners of a cell are worked out four at a time.
static float4 slopes(uint4 h, float4 x, float4 y, float4 z) {
    float4 u = select(y, x, h < 8), v = select(select(z, x, (h & 13) == 12), y, h < 4);
    return select(u, -u, (h & 1) != 0) + select(v, -v, (h & 2) != 0);
}
static float noise(float3 p) {
    float3 cell = floor(p), f = p - cell, w = f * f * f * (f * (f * 6 - 15) + 10);
    uint3 c = uint3(int3(cell)) * uint3(0x8da6b343u, 0xd8163841u, 0xcb1ab31fu);
    uint4 a = c.x + c.y + c.z + uint4(0u, 0x8da6b343u, 0xd8163841u, 0x65bceb84u), b = a + 0xcb1ab31fu;
    a ^= a >> 15; a *= 0x2c1b3c6du; a ^= a >> 12; a *= 0x297a2d39u; a >>= 28;
    b ^= b >> 15; b *= 0x2c1b3c6du; b ^= b >> 12; b *= 0x297a2d39u; b >>= 28;
    float4 x = f.x - float4(0, 1, 0, 1), y = f.y - float4(0, 0, 1, 1);
    float4 n = mix(slopes(a, x, y, float4(f.z)), slopes(b, x, y, float4(f.z - 1)), w.z);
    float2 r = mix(n.xz, n.yw, w.x);
    return 0.982 * mix(r.x, r.y, w.y);
}

// Noise from 0 to 1 with swirls in swirls, which goes from one pattern to the next as `when` grows.
static float swirls(float3 p, float when) {
    const float3 jump = float3(37.27, 91.73, 53.91);
    float sum = 0, part = 1, all = 0;
    for (int i = 0; i < 6; i++) {
        float n = floor(when), f = when - n;
        f = f * f * f * (f * (f * 6 - 15) + 10);
        sum += part * mix(noise(p + n * jump), noise(p + (n + 1) * jump), f);
        all += part;
        part *= 0.6; p *= 2; when *= 2;
    }
    return 0.5 * sum / all + 0.5;
}

static float3 in_smoke(const device Smoke &s, float3 p, float w) {
    float4 at = float4(p, w);
    return float3(dot(s.to[0], at), dot(s.to[1], at), dot(s.to[2], at));
}

// How dense smoke is at a point, 0 to 1. Near its sides only the densest swirls are left, so they make
// its form. `random` is a number from 0 to 1: at most that much is 0, which saves the work of the swirls.
static float dense(const device Smoke &s, float3 p, float random) {
    float edge = 1;
    if (s.soft > 0) {
        float3 at = abs(in_smoke(s, p, 1));
        float3 part = 1 - smoothstep(1 - s.soft, 1.0, s.round > 0 ? float3(length(at), 0, 0) : at);
        edge = part.x * part.y * part.z;
    }
    if (s.center.w <= 0) return edge;
    float most = min(edge * 4, 1.0);
    if (random >= most) return 0;
    float low = 0.2 + 0.4 * s.gaps, there = swirls((p - s.center.xyz - s.drift.xyz) / s.center.w, s.drift.w);
    return most * smoothstep(low, low + 0.2, there - (1 - edge) * 0.4);
}

// The part of a ray that is in the box or the ball of smoke.
static bool crosses(const device Smoke &s, float3 from, float3 d, float most, thread float &start, thread float &end) {
    float3 o = in_smoke(s, from, 1), v = in_smoke(s, d, 0);
    if (s.round > 0) {
        float a = dot(v, v), b = dot(o, v), k = b * b - a * (dot(o, o) - 1);
        if (k <= 0) return false;
        k = sqrt(k);
        start = (-b - k) / a;
        end = (-b + k) / a;
    } else {
        v = select(v, float3(1e-9), abs(v) < 1e-9);
        float3 one = (-1 - o) / v, two = (1 - o) / v, near = min(one, two), far = max(one, two);
        start = max3(near.x, near.y, near.z);
        end = min3(far.x, far.y, far.z);
    }
    start = max(start, 0.0);
    end = min(end, most);
    return start < end;
}

// A ray tests at most this many places in one smoke, so that no smoke holds the GPU.
constant int MOST_TESTS = 2048;

// Where a ray meets the smoke first, or a negative number (Woodcock 1965).
static float meets_smoke(const device Smoke *smokes, uint count, float3 from, float3 d, float most, thread Random &random, thread uint &which) {
    float met = -1;
    for (uint i = 0; i < count; i++) {
        const device Smoke &s = smokes[i];
        float at, end;
        if (!crosses(s, from, d, most, at, end)) continue;
        for (int k = 0; k < MOST_TESTS; k++) {
            at -= log(1 - random.one()) / s.color.w;
            if (at >= end) break;
            float3 p = from + d * at;
            float r = random.one();
            if (r < dense(s, p, r)) {
                most = met = at;
                which = i;
                break;
            }
        }
    }
    return met;
}

// How much light gets through the smoke between two points (Novak 2014).
static float through_smoke(const device Smoke *smokes, uint count, float3 from, float3 d, float most, thread Random &random) {
    float left = 1;
    for (uint i = 0; i < count && left > 0; i++) {
        const device Smoke &s = smokes[i];
        float at, end;
        if (!crosses(s, from, d, most, at, end)) continue;
        if (s.soft <= 0 && s.center.w <= 0) {
            left *= exp(-s.color.w * (end - at));
            continue;
        }
        // In thin smoke a ray meets few places, so it tests more of them, and each keeps less light.
        float more = s.color.w * (end - at) < 4 ? 6 : 1;
        for (int k = 0; k < MOST_TESTS; k++) {
            at -= log(1 - random.one()) / (s.color.w * more);
            if (at >= end) break;
            float3 p = from + d * at;
            left *= 1 - dense(s, p, 0) / more;
            if (left < 0.05) {
                if (random.one() < 0.5) return 0;
                left *= 2;
            }
        }
    }
    return left;
}

// How much light smoke sends on at an angle with this cosine, and an angle (Henyey and Greenstein 1941).
static float phase(float c, float g) {
    float k = 1 + g * g - 2 * g * c;
    return (1 - g * g) / (4 * M_PI_F * k * sqrt(k));
}
static float3 scattered(float3 d, float g, float2 r) {
    float k = (1 - g * g) / (1 - g + 2 * g * r.x);
    float c = abs(g) < 1e-3 ? 1 - 2 * r.x : clamp((1 + g * g - k * k) / (2 * g), -1.0, 1.0), side = sqrt(max(0.0, 1 - c * c));
    return frame_of(d) * float3(side * cos(2 * M_PI_F * r.y), side * sin(2 * M_PI_F * r.y), c);
}

// Light goes in at `p`, where the solid has the colour `seen`, and bounces around until it comes out, at
// a new `p` with new normals. `left` gets its colour on the way. Solids that overlap are one, so the
// light goes from an arm into the body.
static bool walks(instance_acceleration_structure world, const device Solid *solids, const device Shape *shapes, const device Solid &solid,
                  float3 seen, thread Random &random, thread float3 &p, thread float3 &n, thread float3 &flat_normal, thread float3 &left) {
    // How much light each bounce keeps, so that the solid has its colour (the fit of Cycles).
    float3 color = clamp(seen, 0.001, 0.999);
    float3 keeps = min(mix(1.8260523782 * pow(atan(4.98511194385 * color), 1.09686102424),
                           0.496310210422 * pow(atan(4.23190299701 * color), 2.40602999408), sqrt(sqrt(color))), 0.999999);
    float3 stops = 1 / max(solid.deep.rgb, 1e-4), bounces = stops * keeps, weight = 1;
    Finder find;
    find.assume_geometry_type(geometry_type::triangle);
    // It starts under the surface by a small part of the way to a bounce, or a small solid would lose its blue.
    float under = clamp(0.1 / max3(stops.x, stops.y, stops.z), 1e-5, 1e-3);
    float3 from = p - flat_normal * under;
    float2 r = disk(random.two());
    float3 d = frame_of(-n) * float3(r, sqrt(max(0.0, 1 - dot(r, r))));
    if (dot(d, flat_normal) >= 0) d = reflect(d, flat_normal);
    int within = 1;
    for (int k = 0; k < 160; k++) {
        float3 part = weight * left;
        part /= max(part.x + part.y + part.z, 1e-20);
        float pick = random.one();
        int channel = 2;
        if (pick < part.x) channel = 0;
        else if (pick < part.x + part.y) channel = 1;
        float far = -log(1 - random.one()) / stops[channel], gone = 0;
        for (int crossed = 0; crossed < 16; crossed++) {
            auto hit = find.intersect(ray(from + d * gone, d, under * 0.1, far - gone), world, DEEP);
            if (hit.type == intersection_type::none) break;
            gone += hit.distance;
            float3 side, smooth_side = normal_of(shapes[hit.instance_id], solids[hit.instance_id], hit.primitive_id, hit.triangle_barycentric_coord, side);
            within += dot(side, d) > 0 ? -1 : 1;
            if (within > 0) continue;
            float3 passed = exp(-stops * gone);
            left *= weight * passed / max(dot(part, passed), 1e-20);
            p = from + d * gone;
            n = smooth_side;
            flat_normal = side;
            return true;
        }
        float3 passed = exp(-stops * far);
        weight *= bounces * passed / max(dot(part, stops * passed), 1e-20);
        from += d * far;
        float2 at = random.two();
        float z = 1 - 2 * at.x, side = sqrt(max(0.0, 1 - z * z));
        d = float3(side * cos(2 * M_PI_F * at.y), side * sin(2 * M_PI_F * at.y), z);
        if (k > 12) {
            float stay = min(max3(weight.x, weight.y, weight.z), 0.98);
            if (random.one() >= stay) return false;
            weight /= stay;
        }
    }
    return false;
}

// A hair where a ray met it (Chiang 2016). Light bounces off it (x), goes through it (y), bounces once
// inside it (z), or does so more often (w). The first axis goes along the hair.
struct Hair { float3 p; float radius; float3x3 axes; float3 off, through, once, more; float4 parts, sines, cosines, variances; float3 turns; float scale, tail; };

static float clear_bounce(float c, float index) {
    float k = sqrt(max(0.0, index * index - 1 + c * c));
    float rs = (c - k) / (c + k), rp = (index * index * c - k) / (index * index * c + k);
    return 0.5 * (rs * rs + rp * rp);
}

static float3 to_world(const device Solid &solid, float3 p, float w) {
    float4 at = float4(p, w);
    return float3(dot(solid.place[0], at), dot(solid.place[1], at), dot(solid.place[2], at));
}

// `along` is the part of the curve, and `met` the point on the outside of the hair.
static Hair hair_at(const device Shape &shape, const device Solid &solid, uint number, float along, float3 met, float3 v) {
    uint hair = number / shape.pieces;
    const device packed_float4 *c = (const device packed_float4 *)shape.corners + hair * (shape.pieces + 3) + number % shape.pieces;
    float4 a = c[0], b = c[1], e = c[2], g = c[3];
    float t = along;
    float4 at = 0.5 * (2 * b + t * (e - a + t * (2 * a - 5 * b + 4 * e - g + t * (3 * b - a - 3 * e + g))));
    float4 slope = 0.5 * (e - a + t * (2 * (2 * a - 5 * b + 4 * e - g) + 3 * t * (3 * b - a - 3 * e + g)));
    float3 x = to_world(solid, slope.xyz, 0);
    x = dot(x, x) > 1e-20 ? normalize(x) : float3(0, 1, 0);
    Hair h;
    h.p = to_world(solid, at.xyz, 1);
    h.radius = max(length(met - h.p), 1e-7);
    float so = clamp(dot(v, x), -1.0, 1.0), co = sqrt(max(1e-8, 1 - so * so));
    float3 z = normalize(cross(x, v)), y = cross(z, x);
    // How far from the middle the ray met it, -1 to 1.
    float aside = clamp(-dot(met - h.p, z) / h.radius, -0.9999, 0.9999);
    h.axes = float3x3(x, y, z);
    float rough = clamp(solid.color.w, 0.1, 1.0), rough2 = rough * rough, rough4 = rough2 * rough2;
    // The light that a hair keeps from its colour, and how much hairs differ.
    float3 dark = log(clamp(solid.color.rgb, 0.002, 0.99)) /
        (5.969 - 0.215 * rough + 2.532 * rough2 - 10.73 * rough2 * rough + 5.574 * rough4 + 0.245 * rough4 * rough);
    dark *= dark * mix(0.7, 1.4, Random(uint2(hair, 7), 3, 5).one());
    const float index = 1.55;
    float ct = sqrt(1 - so * so / (index * index)), st = aside * co / (index * ct), inner = asin(clamp(st, -1.0, 1.0));
    float bounces = clear_bounce(co * sqrt(1 - aside * aside), index);
    float3 passed = exp(-dark * 2 * sqrt(max(0.0, 1 - st * st)) / ct), again = bounces * passed;
    h.off = bounces;
    h.through = (1 - bounces) * (1 - bounces) * passed;
    h.once = h.through * again;
    h.more = h.once * again / max(1 - again, 1e-6);
    h.parts = float4(bounces, light_of(h.through), light_of(h.once), light_of(h.more));
    h.parts /= dot(h.parts, float4(1));
    // The scales of a hair turn the light by 2 degrees.
    float4 tilt = float4(-2, 1, 4, 0) * 0.035;
    h.sines = clamp(so * cos(tilt) + co * sin(tilt), -1.0, 1.0);
    h.cosines = sqrt(max(1 - h.sines * h.sines, 0.0));
    float wide = 0.726 * rough + 0.812 * rough2 + 3.7 * pow(rough, 20.0);
    h.variances = wide * wide * float4(1, 0.25, 4, 4);
    h.turns = float3(0, 1, 2) * (M_PI_F + 2 * inner) - 2 * asin(aside);
    h.scale = 0.626657069 * (0.265 * rough + 1.194 * rough2 + 5.372 * pow(rough, 22.0));
    float edge = exp(-M_PI_F / h.scale);
    h.tail = edge / (1 + edge);
    return h;
}

// The Bessel function I0(x) times exp(-x).
static float4 bessel(float4 x) {
    float4 a = 0.25 * x * x, sum = 1, r = 1 / max(x, 1e-6);
    for (int k = 11; k >= 1; k--) sum = 1 + sum * a / float(k * k);
    return select(sqrt(0.15915494309 * r) * (1 + r * (0.125 + r * (0.0703125 + r * (0.07324219 + r * 0.1121521)))), exp(-x) * sum, x < 6);
}

// The light that a hair sends on from l, and in w how likely `along_hair` picks l.
static float4 from_hair(thread const Hair &h, float3 l) {
    float3 d = l * h.axes;
    float si = clamp(d.x, -1.0, 1.0), ci = sqrt(max(0.0, 1 - si * si));
    float4 x = si + h.sines, y = ci - h.cosines;
    float4 m = exp(-0.5 * (x * x + y * y) / h.variances) * bessel(ci * h.cosines / h.variances) / (h.variances * (1 - exp(-2 / h.variances)));
    float3 off = (ci > 1e-6 ? atan2(d.z, d.y) : 0) - h.turns;
    off -= 2 * M_PI_F * round(off / (2 * M_PI_F));
    float3 t = exp(-abs(off) / h.scale), n = t / ((1 + t) * (1 + t) * h.scale * (1 - 2 * h.tail));
    float4 p = m * float4(n, 0.5 / M_PI_F);
    return float4(p.x * h.off + p.y * h.through + p.z * h.once + p.w * h.more, dot(p, h.parts));
}
static float3 along_hair(thread const Hair &h, thread Random &random) {
    float pick = random.one();
    int k = 3;
    if (pick < h.parts.x) k = 0;
    else if (pick < h.parts.x + h.parts.y) k = 1;
    else if (pick < 1 - h.parts.w) k = 2;
    float v = h.variances[k], w = random.one();
    float2 r = random.two();
    float c = clamp(1 + v * log(max(1e-20, mix(exp(-2 / v), 1.0, r.x))), -1.0, 1.0);
    float si = -c * h.sines[k] + sqrt(max(0.0, 1 - c * c)) * cos(2 * M_PI_F * r.y) * h.cosines[k], ci = sqrt(max(0.0, 1 - si * si));
    float q = clamp(mix(h.tail, 1 - h.tail, w), 1e-6, 1 - 1e-6);
    float angle = k == 3 ? 2 * M_PI_F * w : h.turns[k] + h.scale * log(q / (1 - q));
    return normalize(h.axes * float3(si, ci * cos(angle), ci * sin(angle)));
}

// Where light that goes to d leaves the hair. Light that goes through is part of `from_hair`.
static float3 out_of_hair(thread const Hair &h, float3 d) {
    float c = dot(d, h.axes[0]);
    return h.p + d * (h.radius * 1.05 / sqrt(max(1 - c * c, 0.04)));
}

// --- Paths ---

// A place on one of the lamps, and how likely it was.
struct Aim { float3 to; float distance, likely; float3 color; };
static bool aims(const device Lamp *lamps, uint count, float3 from, thread Random &random, thread Aim &aim) {
    uint i = min(uint(random.one() * count), count - 1);
    const device Lamp &l = lamps[i];
    float2 r = random.two() * 2 - 1;
    float3 to = l.center.xyz + r.x * l.u.xyz + r.y * l.v.xyz - from;
    aim.distance = length(to);
    aim.to = to / aim.distance;
    float3 ln = cross(l.u.xyz, l.v.xyz);
    float area = 4 * length(ln), facing = -dot(aim.to, normalize(ln));
    aim.likely = aim.distance * aim.distance / (facing * area * count);
    aim.color = l.color.rgb;
    return facing > 0;
}

// The light of a lamp by `f`, the light sent on and how likely a bounce goes there.
static float3 lamp_light(thread const Aim &aim, float4 f) {
    return f.rgb * aim.color * (aim.likely * aim.likely / (aim.likely * aim.likely + f.w * f.w)) / aim.likely;
}

// Whether smoke is so thin along a ray that light from all of it counts.
static bool is_thin(const device Smoke &s, float start, float end) { return s.color.w * (end - start) < 4; }

// The light of the lamps that thin smoke sends back along a ray. More places are close to the lamp, where
// smoke is brightest (Kulla and Fajardo 2012), so fog around a lamp has little noise. `even` is a place
// that the samples of a pixel spread evenly.
static float3 thin_smoke_light(instance_acceleration_structure world, const device Solid *solids, const device Shape *shapes, const device Lamp *lamps, uint lamp_count,
                               const device Smoke *smokes, uint count, float3 from, float3 d, float most, float4 even, thread Random &random) {
    float3 light = 0;
    for (uint i = 0; i < count; i++) {
        const device Smoke &s = smokes[i];
        float start, end;
        if (!crosses(s, from, d, most, start, end) || !is_thin(s, start, end)) continue;
        uint lamp = min(uint(even.x * lamp_count), lamp_count - 1);
        const device Lamp &l = lamps[lamp];
        float2 r = even.yz * 2 - 1;
        float3 at_lamp = l.center.xyz + r.x * l.u.xyz + r.y * l.v.xyz, ln = cross(l.u.xyz, l.v.xyz);
        float middle = dot(at_lamp - from, d), side = max(distance(at_lamp, from + d * middle), 1e-3);
        float low = atan((start - middle) / side), high = atan((end - middle) / side);
        float off = side * tan(mix(low, high, even.w)), at = clamp(middle + off, start, end);
        float3 p = from + d * at, to = at_lamp - p;
        float far = max(length(to), 1e-3);
        to /= far;
        float facing = -dot(to, normalize(ln)), here = facing > 0 ? dense(s, p, 0) * s.color.w : 0;
        if (here <= 0) continue;
        float likely = side / ((high - low) * (side * side + off * off));
        float3 lit = s.color.rgb * l.color.rgb * (here * phase(dot(d, to), s.light.w) * facing * 4 * length(ln) * lamp_count / (far * far * likely));
        light += lit * passes(world, solids, shapes, p, to, far - 2e-3) * through_smoke(smokes, count, from, d, at, random) * through_smoke(smokes, count, p, to, far, random);
    }
    return light;
}

// The clear surfaces that light goes through on top of the bounces of the look.
constant uint MOST_CLEAR = 12;

// Ends most paths that carry little light, after the first bounces, and one in five of the others after
// ten. Those that go on carry the light of those that end.
static bool goes_on(uint bounce, thread Random &random, thread float3 &left) {
    if (bounce <= 2) return true;
    float stay = min(max(left.x, max(left.y, left.z)), bounce < 10 ? 0.95 : 0.8);
    if (random.one() >= stay) return false;
    left /= stay;
    return true;
}

// Where light that left glass meets the layers of the stage, from the place of the pixel, in heights of
// the frame. False when it goes past them. The layers are a little behind what the camera looks at:
// glass that touches them would not bend them.
static bool lands(constant Step &step, constant Look &look, float3 from, float3 d, float2 pixel, thread float2 &to) {
    float ahead = dot(d, step.forward.xyz);
    if (ahead < 0.05) return false;
    float3 at = from - step.eye.xyz;
    at += d * max(step.right.w * 1.1 - dot(at, step.forward.xyz), 0.0) / ahead;
    float2 place = float2(dot(at, step.right.xyz), -dot(at, step.up.xyz)) / (dot(at, step.forward.xyz) * step.up.w * 2);
    float across = look.size.x / look.size.y;
    if (any(abs(place) > float2(across, 1) * 0.5)) return false;
    to = place - (pixel / look.size - 0.5) * float2(across, 1);
    return true;
}

// The colour of a solid for the filter, which works on the light without it.
static float4 paint_of(const device Solid &solid, float3 color) { return float4(solid.clear > 0.5 ? float3(1) : max(color, 0.04), 1); }

// Notes what a path meets first, for the filter: `spreads` has the squares of the distance and of the colour.
static void note_first(thread float4 &guides, thread float4 &paints, thread float4 &spreads, float3 n, float far, float4 paint) {
    float bright = dot(paint.rgb, float3(1));
    guides += float4(n, far);
    paints += paint;
    spreads.xy += float2(far * far, bright * bright);
}

// --- The finish of solids ---

// The patterns, the RF_ numbers of rift_film.h.
constant float WOOD = 1, MARBLE = 2, SPUN = 4, PRINT = 5;

// Noise from about -1 to 1 with finer noise in it.
static float layers(float3 p, int count) {
    float sum = 0, part = 1, all = 0;
    for (int i = 0; i < count; i++) {
        sum += part * noise(p);
        all += part;
        part *= 0.5;
        p = p * 2.03 + 17.3;
    }
    return sum / all;
}

// The colour of a surface at a place, how rough it is, and how much it is a metal. `lines` is the
// direction of the lines of brushed metal in the body, or 0. `slope` is how far the normal leans in the body.
struct Skin { float3 color; float rough, metal; float3 lines, slope, light; };

static Skin plain_skin(const device Solid &solid) { return Skin{solid.color.rgb, solid.color.w, solid.light.w, float3(0), float3(0), solid.light.rgb}; }

// Boards are cut next to the middle of the tree and not quite along it, so the rings make long arches.
static void add_wood(const device Solid &solid, float3 p, thread Skin &skin) {
    float3 axis = normalize(solid.along.xyz);
    axis = normalize(axis + 0.05 * frame_of(axis)[0]);
    float3 q = p * frame_of(axis) / solid.along.w; // z is along the fibres
    float2 across = q.xy + float2(1.7, 5.3) + 0.9 * float2(noise(float3(q.xy * 0.18, q.z * 0.05)), noise(float3(q.xy * 0.18, q.z * 0.05) + 31.7));
    float r = length(across) + 0.12 * noise(float3(q.xy * 0.9, q.z * 0.12) + 5.1);
    // Each ring gets darker to its outside, and the next one starts light. No two are as dark.
    float ring = floor(r), part = r - ring;
    float late = smoothstep(0.25, 0.92, part) * (1 - smoothstep(0.93, 1.0, part));
    late *= 0.65 + 0.35 * noise(float3(ring * 1.37, 0.5, 0.5));
    float fibre = layers(float3(q.xy * 9, q.z * 0.35), 3);
    float pores = smoothstep(0.35, 0.6, noise(float3(q.xy * 24, q.z * 1.1) + 9.2)) * (1 - late);
    float broad = noise(q * float3(0.3, 0.3, 0.04) + 71.0);
    float dark = saturate(0.75 * late + 0.22 * fibre + 0.3 * pores + 0.15 * broad + 0.08);
    skin.color = mix(skin.color, solid.second.rgb, dark);
    skin.rough = saturate(skin.rough + 0.12 * fibre + 0.15 * pores);
}

// Veins are where noise that other noise has moved goes through 0. Few are strong, and thin ones are between them.
static void add_marble(const device Solid &solid, float3 p, thread Skin &skin) {
    float3 q = p / solid.along.w;
    float3 axis = normalize(solid.along.xyz);
    q -= 0.55 * dot(q, axis) * axis; // long along this direction
    float3 moved = q + 0.9 * float3(layers(q * 0.8, 4), layers(q * 0.8 + 23.1, 4), layers(q * 0.8 + 57.7, 4));
    float strong = smoothstep(-0.4, 0.25, noise(q * 0.6 + 40.3)), weak = smoothstep(-0.25, 0.4, noise(q * 1.1 + 88.8));
    float wide = abs(noise(moved * 0.7)), thin = abs(noise(moved * 1.9 + 12.9));
    float vein = strong * (0.7 * exp(-wide * 28) + 0.4 * exp(-wide * 6)) + weak * 0.5 * exp(-thin * 26);
    float cloud = 0.14 * smoothstep(-0.2, 0.7, layers(moved * 0.5 + 3.3, 4));
    skin.color = mix(skin.color, solid.second.rgb, saturate(vein + cloud));
}

// The lines are too thin for the pixels, so each path meets one of them: `trace` tilts the surface across them.
static void add_brushed(const device Solid &solid, float3 p, float3 n, thread Skin &skin) {
    float3 axis = normalize(solid.along.xyz), q;
    if (solid.second.w == SPUN) {
        float high = dot(p, axis);
        float3 out = p - high * axis;
        skin.lines = cross(axis, out);
        // A line goes around the axis, so only the distance from it and the height count, and a little the side.
        q = float3(length(out), high, 0) / solid.along.w;
        q.z = 1.5 * dot(normalize(out + 1e-9), frame_of(axis)[0]);
    } else {
        // At an end of the lines, they go along another side.
        if (abs(dot(axis, n)) > 0.9) axis = frame_of(axis)[0];
        skin.lines = axis;
        q = p * frame_of(axis) / solid.along.w;
        q.z *= 0.02;
    }
    float line = 0.6 * noise(q) + 0.4 * noise(q * float3(2.7, 2.7, 1.9) + 7.7);
    skin.color *= 1 + 0.22 * line;
    skin.rough = saturate(skin.rough * (1 + 0.35 * line));
}

constexpr sampler print_sampler(filter::linear, address::clamp_to_edge);

static float print_light(texture2d<float> picture, float2 uv) { return light_of(picture.sample(print_sampler, uv, level(0)).rgb); }

// The picture goes from -1 to 1 across the body and stands upright, as seen from the front. What is light
// in it is higher, by up to the size of the pattern.
static void add_print(const device Solid &solid, texture2d<float> picture, float3 p, thread Skin &skin) {
    float2 size = float2(picture.get_width(), picture.get_height());
    float high = size.y / size.x;
    if (abs(p.x) > 1 || abs(p.y) > high) return;
    float2 uv = float2(p.x, -p.y / high) * 0.5 + 0.5, pixel = 1 / size;
    float4 ink = picture.sample(print_sampler, uv, level(0));
    skin.color *= ink.rgb + 1 - ink.a;
    float right = print_light(picture, uv + float2(pixel.x, 0)), left = print_light(picture, uv - float2(pixel.x, 0));
    float above = print_light(picture, uv - float2(0, pixel.y)), below = print_light(picture, uv + float2(0, pixel.y));
    // Two pixels are 4 / size.x of the body.
    skin.slope = float3(left - right, below - above, 0) * solid.along.w * size.x * 0.25;
}

// The pictures of a model. Its normals lie along the way in which the picture goes over the triangle.
static void add_maps(const device Solid &solid, const device Shape &shape, uint triangle, float2 bary, float3 n, thread Skin &skin) {
    Map map = map_at(shape, triangle, bary);
    float2 uv = map.at;
    skin.color *= float4(map.color).rgb;
    if (solid.second.x > 0) skin.color *= shape.picture.sample(map_sampler, uv, level(0)).rgb;
    if (solid.second.y > 0) {
        float2 more = shape.rough.sample(map_sampler, uv, level(0)).gb;
        skin.rough = saturate(skin.rough * more.x);
        skin.metal *= more.y;
    }
    if (solid.along.x > 0) skin.light *= shape.glow.sample(map_sampler, uv, level(0)).rgb;
    if (solid.second.z <= 0) return;
    const device Corner *c = shape.corners + triangle * 3;
    const device Map *m = shape.maps + triangle * 3;
    float3 a = float3(c[1].at) - float3(c[0].at), b = float3(c[2].at) - float3(c[0].at);
    float2 s = float2(m[1].at) - float2(m[0].at), t = float2(m[2].at) - float2(m[0].at);
    float turn = s.x * t.y - t.x * s.y;
    if (abs(turn) < 1e-12) return;
    float3 right = (a * t.y - b * s.y) / turn, down = (b * s.x - a * t.x) / turn;
    right -= dot(right, n) * n;
    if (dot(right, right) < 1e-20) return;
    right = normalize(right);
    float3 up = cross(n, right);
    if (dot(up, down) > 0) up = -up;
    float3 lean = shape.normal.sample(map_sampler, uv, level(0)).rgb * 2 - 1;
    skin.slope = (right * lean.x + up * lean.y) * solid.along.z / max(lean.z, 0.05);
}

// How round a triangle is to the outside: 1 / the radius of its form, less than 0 in a corner that goes in.
static float roundness(const device Corner *c) {
    float3 a = float3(c[1].at) - float3(c[0].at), b = float3(c[2].at) - float3(c[0].at);
    float3 u = float3(c[1].normal) - float3(c[0].normal), v = float3(c[2].normal) - float3(c[0].normal);
    float3 n = cross(a, b);
    float area = dot(n, n);
    if (area < 1e-20) return 0;
    // How much the normals go apart over the triangle.
    float apart = dot(cross(u, b) + cross(a, v), n) / area;
    return dot(n, float3(c[0].normal)) < 0 ? -apart : apart;
}

static Skin skin_at(const device Shape &shape, const device Solid &solid, uint triangle, float2 bary) {
    Skin skin = plain_skin(solid);
    const device Corner *c = shape.corners + triangle * 3;
    float3 p = (1 - bary.x - bary.y) * float3(c[0].at) + bary.x * float3(c[1].at) + bary.y * float3(c[2].at);
    float3 n = normalize(float3(c[0].normal) + float3(c[1].normal) + float3(c[2].normal));
    float3 there = p + solid.marks.w * float3(3.137, 5.771, 1.933) * solid.along.w;
    if (solid.second.w == MAPS) {
        float3 smooth = (1 - bary.x - bary.y) * float3(c[0].normal) + bary.x * float3(c[1].normal) + bary.y * float3(c[2].normal);
        add_maps(solid, shape, triangle, bary, normalize(smooth), skin);
    } else if (solid.second.w == PRINT) add_print(solid, shape.picture, p, skin);
    else if (solid.second.w == WOOD) add_wood(solid, there, skin);
    else if (solid.second.w == MARBLE) add_marble(solid, there, skin);
    else if (solid.second.w > MARBLE) add_brushed(solid, p, n, skin);
    float3 q = p / solid.marks.z + solid.marks.w * 4.31;
    if (solid.marks.y > 0) {
        // Where hands were, and where a cloth went over it.
        float hands = smoothstep(-0.2, 0.25, layers(q * 1.3 + 0.8 * noise(q * 2.1), 4));
        float wiped = 0.5 + 0.5 * layers(q * float3(0.8, 9, 5) + 2 * noise(q), 2);
        float grease = solid.marks.y * hands * (0.4 + 0.6 * wiped);
        skin.rough = saturate(skin.rough + 0.4 * grease + 0.08 * solid.marks.y * wiped);
        // Grease on something dark is a little gray.
        skin.color = mix(skin.color, max(skin.color, 0.1), 0.08 * grease * (1 - skin.metal));
    }
    if (solid.marks.x > 0) {
        // Edges wear off first. After them, spots do.
        float edge = smoothstep(0.8, 4.0, roundness(c) * solid.marks.z);
        float rag = layers(q * 5 + 9.1, 5);
        float worn = smoothstep(-0.04, 0.04, edge * 0.6 + rag - 0.9 + solid.marks.x * 0.95);
        skin.color = mix(skin.color, solid.under.rgb * (1 + 0.25 * rag), worn);
        skin.metal = mix(skin.metal, solid.under.w, worn);
        skin.rough = mix(skin.rough, saturate(solid.deep.w + 0.2 * rag), worn);
        if (worn > 0.5) skin.lines = 0;
    }
    return skin;
}

// Whether a tile of the frame shows a solid. The number is FILM_TILE.
static bool is_seen(const device uchar *tiles, uint2 pixel, uint wide) {
    return tiles[pixel.y / 16 * ((wide + 15) / 16) + pixel.x / 16] != 0;
}

kernel void trace(uint2 place [[thread_position_in_grid]], constant Look &look [[buffer(0)]], constant Step &step [[buffer(1)]],
                  constant Pass &pass [[buffer(2)]], const device Solid *solids [[buffer(3)]], const device Shape *shapes [[buffer(4)]],
                  const device Lamp *lamps [[buffer(5)]], instance_acceleration_structure world [[buffer(6)]],
                  const device uchar *tiles [[buffer(7)]], const device Smoke *smokes [[buffer(8)]], texture2d<float, access::read_write> sum [[texture(0)]], texture2d<float, access::read_write> guide [[texture(1)]],
                  texture2d<float, access::read_write> paint [[texture(2)]], texture2d<float, access::read_write> tint [[texture(3)]],
                  texture2d<float, access::read_write> bend [[texture(4)]],
                  texture2d<float, access::read_write> cover [[texture(5), function_constant(HAS_COVER)]],
                  texture2d<float, access::read_write> spread [[texture(6)]]) {
    uint2 pixel = place + uint2(0, pass.top);
    if (any(pixel >= uint2(look.size))) return;
    if (!is_seen(tiles, pixel, uint(look.size.x))) {
        if (pass.number > 0) return;
        sum.write(float4(0), pixel);
        guide.write(float4(0), pixel);
        paint.write(float4(1, 1, 1, 0), pixel);
        spread.write(float4(0), pixel);
        if (pass.glass) {
            tint.write(float4(0), pixel);
            bend.write(float4(0), pixel);
        }
        if (HAS_COVER) cover.write(float4(0), pixel);
        return;
    }
    uint samples = uint(look.samples);
    // White hair and white smoke are white by the light that bounces many times.
    uint most_bounces = uint(look.bounces) * (HAS_COVER ? 4 : 1);
    // Where the samples of the pixel start in thin smoke.
    Random first(pixel, uint(look.seed), 0x5eed);
    float2 first_low = first.two(), first_high = first.two();
    float4 total = 0, guides = 0, paints = 0, bends = 0, spreads = 0;
    float3 tints = 0;
    float covered = 0; // the samples that met smoke first, less those that met hair first
    for (uint s = 0; s < samples; s++) {
        Random random(pixel, uint(look.seed), pass.number * samples + s);
        float2 at = (float2(pixel) + random.two()) / look.size * 2 - 1;
        float3 d = step.forward.xyz + step.up.w * (at.x * look.size.x / look.size.y * step.right.xyz - at.y * step.up.xyz);
        float2 lens = disk(random.two()) * step.eye.w;
        float3 from = step.eye.xyz + lens.x * step.right.xyz + lens.y * step.up.xyz;
        d = normalize(step.eye.xyz + d * step.right.w - from);
        float2 aimed = (at + 1) * 0.5 * look.size, landed;
        // The next of the places that fill a space of four sides evenly (Roberts 2018).
        float4 even = fract(float4(first_low, first_high) + float(pass.number * samples + s) * float4(0.8566748838, 0.7338918566, 0.6287067210, 0.5385972572));
        // Whether the light met only glass so far.
        bool through = pass.glass != 0 && step.forward.w == 0, turned = false;

        float3 light = 0, left = 1;
        float alpha = 1, likely = 0;
        bool sharp = true, seen = false;
        // The lamps already lit the last matt surface, also through glass (`passes`).
        bool counted = false;
        int channel = -1, holes = 0;
        float gone = 0; // through holes, before the first solid
        // A glass of water has six clear surfaces or more on the way through it, so the first of them do not
        // count as bounces, or what is behind it would be black.
        uint clear_ones = 0;
        for (uint bounce = 0; bounce <= most_bounces + clear_ones; bounce++) {
            Finder find = finder();
            auto hit = find.intersect(ray(from, d, 1e-3, INFINITY), world);
            float far = hit.type == intersection_type::none ? INFINITY : hit.distance;
            int lamp = -1;
            for (uint i = 0; i < pass.lamps; i++) {
                if (bounce == 0 && lamps[i].color.w == 0) continue;
                float t = lamp_distance(lamps[i], from, d);
                if (t > 1e-3 && t < far) { far = t; lamp = int(i); }
            }
            if (HAS_SMOKE) {
                if (bounce == 0 && pass.lamps > 0) light += thin_smoke_light(world, solids, shapes, lamps, pass.lamps, smokes, pass.smokes, from, d, far, even, random);
                uint which;
                float t = meets_smoke(smokes, pass.smokes, from, d, far, random, which);
                if (t >= 0) {
                    // The filter keeps the edges of the solid behind the smoke.
                    if (!seen && hit.type == intersection_type::triangle) {
                        const device Solid &solid = solids[hit.instance_id];
                        float3 side, n = normal_of(shapes[hit.instance_id], solid, hit.primitive_id, hit.triangle_barycentric_coord, side);
                        Skin skin = HAS_FINISH ? skin_at(shapes[hit.instance_id], solid, hit.primitive_id, hit.triangle_barycentric_coord) : plain_skin(solid);
                        note_first(guides, paints, spreads, dot(side, d) < 0 ? n : -n, hit.distance, paint_of(solid, skin.color));
                    }
                    seen = true;
                    if (bounce == 0) covered += 1;
                    through = sharp = false;
                    const device Smoke &smoke = smokes[which];
                    float start = 0, end = 0;
                    // The lamps already lit thin smoke that the camera sees.
                    bool lit = bounce == 0 && crosses(smoke, from, d, far, start, end) && is_thin(smoke, start, end);
                    counted = pass.lamps > 0;
                    from += d * t;
                    light += left * smoke.light.rgb;
                    left *= smoke.color.rgb;
                    Aim aim;
                    if (!lit && pass.lamps > 0 && aims(lamps, pass.lamps, from, random, aim)) {
                        float3 more = left * lamp_light(aim, float4(phase(dot(d, aim.to), smoke.light.w)))
                            * passes(world, solids, shapes, from, aim.to, aim.distance - 2e-3) * through_smoke(smokes, pass.smokes, from, aim.to, aim.distance, random);
                        // The few paths that bounce again next to a lamp would show as grain.
                        light += bounce == 0 ? more : more * min(1.0, 2 / max(light_of(more), 1e-6));
                    }
                    float3 next = scattered(d, smoke.light.w, random.two());
                    likely = lit ? 0 : phase(dot(d, next), smoke.light.w);
                    d = next;
                    if (!goes_on(bounce, random, left)) break;
                    continue;
                }
            }
            if (lamp >= 0) {
                const device Lamp &l = lamps[lamp];
                float weight = sharp && counted ? 0 : 1;
                if (!sharp) {
                    float3 n = cross(l.u.xyz, l.v.xyz);
                    float area = 4 * length(n);
                    float by_lamp = far * far / (max(-dot(d, normalize(n)), 1e-6) * area * pass.lamps);
                    weight = likely * likely / (likely * likely + by_lamp * by_lamp);
                }
                light += left * l.color.rgb * weight;
                break;
            }
            if (hit.type == intersection_type::none) {
                if (bounce == 0 && step.forward.w == 0) {
                    alpha = 0;
                } else if (through && lands(step, look, from, d, aimed, landed)) {
                    // The few paths that bounced inside the glass would show as dots. They count only
                    // where there are no others.
                    tints += left;
                    bends += float4(landed, dot(landed, landed), 1) * dot(left, float3(turned ? 1e-4 : 1));
                } else {
                    light += left * sky_light(step, d);
                }
                break;
            }
            const device Solid &solid = solids[hit.instance_id];
            if (HAS_HAIR && hit.type == intersection_type::curve) {
                Hair hair = hair_at(shapes[hit.instance_id], solid, hit.primitive_id, hit.curve_parameter, from + d * hit.distance, -d);
                light += left * solid.light.rgb;
                if (!seen) {
                    seen = true;
                    if (bounce == 0) covered -= 1;
                    // The normals of thin hairs differ too much for the filter, which takes their direction.
                    note_first(guides, paints, spreads, hair.axes[0], hit.distance, paint_of(solid, solid.color.rgb));
                }
                through = sharp = false;
                counted = pass.lamps > 0;
                Aim aim;
                if (pass.lamps > 0 && aims(lamps, pass.lamps, hair.p, random, aim)) {
                    from = out_of_hair(hair, aim.to);
                    float3 lit = lamp_light(aim, from_hair(hair, aim.to)) * passes(world, solids, shapes, from, aim.to, aim.distance - distance(from, hair.p) - 2e-3);
                    if (HAS_SMOKE) lit *= through_smoke(smokes, pass.smokes, from, aim.to, aim.distance, random);
                    light += left * lit;
                }
                d = along_hair(hair, random);
                float4 f = from_hair(hair, d);
                if (f.w <= 0) break;
                left *= f.rgb / f.w;
                likely = f.w;
                from = out_of_hair(hair, d);
                if (!goes_on(bounce, random, left)) break;
                continue;
            }
            if (has_holes(solid) && holes < 64 && random.one() >= stops(shapes[hit.instance_id], solid, hit.primitive_id, hit.triangle_barycentric_coord)) {
                // The light goes on through the hole, which is no bounce.
                from += d * hit.distance;
                if (!seen) gone += hit.distance;
                holes++;
                bounce--;
                continue;
            }
            float3 flat_normal;
            float3 n = normal_of(shapes[hit.instance_id], solid, hit.primitive_id, hit.triangle_barycentric_coord, flat_normal);
            bool enters = dot(flat_normal, d) < 0;
            if (!enters) { flat_normal = -flat_normal; n = -n; }
            if (dot(n, d) > -1e-3) n = normalize(n - (dot(n, d) + 1e-3) * d);
            float3 p = from + d * hit.distance;
            Skin skin = HAS_FINISH ? skin_at(shapes[hit.instance_id], solid, hit.primitive_id, hit.triangle_barycentric_coord) : plain_skin(solid);
            light += left * skin.light;
            if (HAS_FINISH && any(skin.slope != 0)) {
                n = normalize(n + length(skin.slope) * normalize(to_world(solid, skin.slope, 0)));
                if (dot(n, flat_normal) < 0.05) n = normalize(n + (0.05 - dot(n, flat_normal)) * flat_normal);
                if (dot(n, d) > -1e-3) n = normalize(n - (dot(n, d) + 1e-3) * d);
            }
            if (!seen) {
                seen = true;
                note_first(guides, paints, spreads, n, gone + hit.distance, paint_of(solid, skin.color));
            }
            if (HAS_FINISH && any(skin.lines != 0)) {
                // The sides of one of the lines, which spread light across them.
                float3 across = cross(n, to_world(solid, skin.lines, 0));
                float2 tilt = disk(random.two());
                if (dot(across, across) > 0) n = normalize(n + normalize(across) * tilt.x * 2.4 * skin.rough * skin.rough);
                if (dot(n, d) > -1e-3) n = normalize(n - (dot(n, d) + 1e-3) * d);
                skin.rough *= 0.5;
            }
            float3x3 basis = frame_of(n);
            float3 v = -d * basis;
            if (random.one() < solid.clear) {
                // Glass: the light bounces off or goes through.
                float index = solid.index;
                if (solid.spread > 0) {
                    if (channel < 0) {
                        channel = min(int(random.one() * 3), 2);
                        float3 only = 0;
                        only[channel] = 3;
                        left *= only;
                    }
                    index += solid.spread * float(channel - 1);
                }
                float a = max(skin.rough * skin.rough, 1e-3);
                float3 h = half_vector(v, a, random.two());
                float eta = enters ? 1 / index : index;
                float c = dot(v, h), k = 1 - eta * eta * (1 - c * c);
                float bounces = 1;
                if (k > 0) {
                    float ct = sqrt(k);
                    float rs = (eta * c - ct) / (eta * c + ct), rp = (c - eta * ct) / (c + eta * ct);
                    bounces = 0.5 * (rs * rs + rp * rp);
                }
                if (random.one() < bounces) {
                    d = above(basis * reflect(-v, h), flat_normal);
                    from = p + flat_normal * 1e-3;
                    turned = true;
                } else {
                    d = -above(-(basis * normalize(-eta * v + (eta * c - sqrt(k)) * h)), flat_normal);
                    from = p - flat_normal * 1e-3;
                    if (enters) left *= skin.color;
                    clear_ones = min(clear_ones + 1, MOST_CLEAR);
                }
                sharp = true;
            } else {
                through = false;
                Surface surface;
                surface.color = skin.color;
                surface.rough = skin.rough;
                surface.metal = skin.metal;
                surface.f0 = mix(float3(0.04), surface.color, surface.metal);
                surface.deep = HAS_DEEP && any(solid.deep.rgb > 0) && surface.metal < 1;
                float shine = light_of(schlick(surface.f0, v.z)), matte = (1 - surface.metal) * light_of(surface.color);
                surface.gloss = clamp(shine / max(shine + matte, 1e-4), 0.1, 1.0);
                if (surface.metal < 1) surface.gloss = min(surface.gloss, 0.9);
                from = p + flat_normal * 1e-3;
                Aim aim;
                if (pass.lamps > 0 && aims(lamps, pass.lamps, from, random, aim) && dot(aim.to, flat_normal) > 0) {
                    float4 f = reflected(surface, v, aim.to * basis);
                    if (any(f.rgb > 0)) {
                        float3 lit = lamp_light(aim, f) * passes(world, solids, shapes, from, aim.to, aim.distance - 2e-3);
                        if (HAS_SMOKE) lit *= through_smoke(smokes, pass.smokes, from, aim.to, aim.distance, random);
                        light += left * lit;
                    }
                }
                float3 l;
                if (random.one() < surface.gloss) {
                    l = reflect(-v, half_vector(v, max(surface.rough * surface.rough, 1e-3), random.two()));
                } else {
                    if (surface.deep) {
                        left *= (1 - schlick(surface.f0, v.z)) * (1 - surface.metal) / (1 - surface.gloss);
                        if (!walks(world, solids, shapes, solid, skin.color, random, p, n, flat_normal, left)) break;
                        // The light comes out as from white paper.
                        surface = Surface { float3(1), 1, 0, float3(0), 0, false };
                        v = float3(0, 0, 1);
                        basis = frame_of(n);
                        from = p + flat_normal * 1e-3;
                        if (pass.lamps > 0 && aims(lamps, pass.lamps, from, random, aim) && dot(aim.to, flat_normal) > 0) {
                            float3 lit = lamp_light(aim, reflected(surface, v, aim.to * basis)) * passes(world, solids, shapes, from, aim.to, aim.distance - 2e-3);
                            if (HAS_SMOKE) lit *= through_smoke(smokes, pass.smokes, from, aim.to, aim.distance, random);
                            light += left * lit;
                        }
                    }
                    float2 r = disk(random.two());
                    l = float3(r, sqrt(max(0.0, 1 - dot(r, r))));
                }
                float4 f = reflected(surface, v, l);
                if (f.w <= 0) break;
                left *= f.rgb / f.w;
                likely = f.w;
                sharp = false;
                counted = pass.lamps > 0 && surface.rough > 0.15;
                d = above(basis * l, flat_normal);
            }
            if (!goes_on(bounce, random, left)) break;
        }
        light = any(isnan(light)) || any(isinf(light)) ? float3(0) : light;
        // One path of very bright light would show as a dot.
        light *= min(1.0, 24 / max(light_of(light), 1e-6));
        total += float4(light, alpha);
    }
    if (pass.number > 0) {
        total += sum.read(pixel);
        guides += guide.read(pixel);
        paints += paint.read(pixel);
        spreads += spread.read(pixel);
        if (HAS_COVER) covered += cover.read(pixel).x;
    }
    if (HAS_COVER) cover.write(float4(covered), pixel);
    if (pass.number + 1 == pass.count) {
        total /= samples * pass.count;
        // How far the means of the normals, the distances, and the colours are from what more samples would give.
        float met = max(paints.w, 1.0);
        guides /= met;
        float bright = dot(paints.rgb, float3(1)) / met;
        spreads.xy = max(spreads.xy / met - float2(guides.w * guides.w, bright * bright), 0.0);
        spreads = sqrt(float4(spreads.xy, max(1 - dot(guides.xyz, guides.xyz), 0.0), 0) / met);
        paints = paints.w > 0 ? paints / paints.w : float4(1, 1, 1, 0);
        if (HAS_COVER) {
            // What is behind dense smoke does not show, so the filter goes over its edges. Hair is below 0.
            float part = covered / (samples * pass.count), hides = smoothstep(0.9, 1.0, part);
            paints = float4(mix(paints.rgb, float3(1), hides), part < 0 ? part : hides);
        }
        total.rgb *= look.exposure;
        // The filter works on the light, without the colour of the surface.
        total.rgb /= paints.rgb;
    }
    if (pass.glass) {
        if (pass.number > 0) {
            tints += tint.read(pixel).rgb;
            bends += bend.read(pixel);
        }
        if (pass.number + 1 == pass.count) {
            tints /= samples * pass.count;
            bends /= samples * pass.count;
        }
        tint.write(float4(tints, 0), pixel);
        bend.write(bends, pixel);
    }
    sum.write(total, pixel);
    guide.write(guides, pixel);
    paint.write(paints, pixel);
    spread.write(spreads, pixel);
}

// Removes noise with wider and wider steps (Dammertz 2010), but not across edges. Where something moves fast, the normals, the
// distances, and the colours are means with noise of their own, so they may differ by what `spread` says before it is an edge.
// `least` is the noise to expect, as a part of the light. The wide noise of smoke is not in the pixels around.
// `covers` is 1 when the paint has how much smoke or hair hides.
struct Wave { int apart; int last; float strength, least; int covers; };
kernel void smooth_light(uint2 pixel [[thread_position_in_grid]], constant Wave &wave [[buffer(0)]], const device uchar *tiles [[buffer(1)]],
                         texture2d<float> from [[texture(0)]], texture2d<float, access::write> to [[texture(1)]],
                         texture2d<float> guide [[texture(2)]], texture2d<float> paint [[texture(3)]], texture2d<float> spread [[texture(4)]]) {
    int2 size = int2(from.get_width(), from.get_height()), at = int2(pixel);
    if (any(at >= size)) return;
    if (!is_seen(tiles, pixel, uint(size.x))) {
        to.write(float4(0), pixel);
        return;
    }
    float4 here = from.read(pixel), g = guide.read(pixel), p = paint.read(pixel), s = spread.read(pixel);
    float4 mean = here;
    // What differs from hair to hair is detail, so the filter reaches only the hairs next to a pixel.
    bool hair = wave.covers != 0 && p.w < -0.3;
    if (wave.apart > 0 && !(hair && wave.apart > 2)) {
        // The noise in the pixels around says how far a colour may differ.
        float m1 = 0, m2 = 0, most = 0;
        for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++) {
            float l = light_of(from.read(uint2(clamp(at + int2(x, y), 0, size - 1))).rgb);
            m1 += l / 9; m2 += l * l / 9;
            if (x != 0 || y != 0) most = max(most, l);
        }
        // One dot that is brighter than all around it is noise.
        if (wave.apart == 1) here.rgb *= min(1.0, most / max(light_of(here.rgb), 1e-6));
        float noise = sqrt(max(m2 - m1 * m1, 0.0)) * wave.strength + wave.least * light_of(here.rgb) + 1e-3;
        const float kernel_weights[3] = { 0.375, 0.25, 0.0625 };
        float4 sum = 0;
        float weights = 0;
        for (int y = -2; y <= 2; y++) for (int x = -2; x <= 2; x++) {
            int2 q = at + int2(x, y) * wave.apart;
            if (any(q < 0) || any(q >= size)) continue;
            float4 c = x == 0 && y == 0 ? here : from.read(uint2(q)), gq = guide.read(uint2(q)), pq = paint.read(uint2(q));
            float4 may = 2 * (s + spread.read(uint2(q)));
            float w = kernel_weights[abs(x)] * kernel_weights[abs(y)];
            float bent = max(distance(g.xyz, gq.xyz) - may.z, 0.0);
            float same = (g.w == 0) == (gq.w == 0) ? exp(-32 * bent * bent) : 0;
            same *= exp(-max(abs(g.w - gq.w) - may.x, 0.0) / (0.02 * max(g.w, 1e-3) * wave.apart + 1e-4));
            w *= wave.covers != 0 ? mix(same, 1.0, saturate(min(p.w, pq.w))) : same;
            w *= exp(-max(dot(abs(p.rgb - pq.rgb), float3(1)) - may.y, 0.0) * 12);
            w *= exp(-abs(light_of(c.rgb) - light_of(here.rgb)) / noise);
            w *= exp(-abs(c.a - here.a) * 16);
            sum += c * w;
            weights += w;
        }
        mean = weights > 1e-6 ? sum / weights : here;
    }
    if (wave.last) mean.rgb *= p.rgb;
    to.write(mean, pixel);
}

// Removes the noise of rough glass. Pixels count together when their light comes from places that are
// as close as each of them spreads it, so clear glass stays sharp.
kernel void smooth_glass(uint2 pixel [[thread_position_in_grid]], constant Wave &wave [[buffer(0)]], const device uchar *tiles [[buffer(1)]],
                         texture2d<float> tint [[texture(0)]], texture2d<float> bend [[texture(1)]],
                         texture2d<float, access::write> tint_to [[texture(2)]], texture2d<float, access::write> bend_to [[texture(3)]],
                         texture2d<float> guide [[texture(4)]]) {
    int2 size = int2(tint.get_width(), tint.get_height()), at = int2(pixel);
    if (any(at >= size)) return;
    float4 t = tint.read(pixel), b = bend.read(pixel);
    if (is_seen(tiles, pixel, uint(size.x)) && b.w > 0) {
        float4 g = guide.read(pixel);
        float3 here = bend_of(b);
        const float kernel_weights[3] = { 0.375, 0.25, 0.0625 };
        float4 tints = 0, bends = 0;
        float weights = 0;
        for (int y = -2; y <= 2; y++) for (int x = -2; x <= 2; x++) {
            int2 q = at + int2(x, y) * wave.apart;
            if (any(q < 0) || any(q >= size)) continue;
            float4 bq = bend.read(uint2(q)), gq = guide.read(uint2(q));
            if (bq.w <= 0) continue;
            float3 there = bend_of(bq);
            float w = kernel_weights[abs(x)] * kernel_weights[abs(y)];
            w *= pow(saturate(dot(g.xyz, gq.xyz)), 64.0) * exp(-abs(g.w - gq.w) / (0.02 * max(g.w, 1e-3) * wave.apart + 1e-4));
            w *= exp(-dot(there.xy - here.xy, there.xy - here.xy) / (min(here.z, there.z) + 1e-7));
            tints += tint.read(uint2(q)) * w;
            bends += bq * w;
            weights += w;
        }
        if (weights > 1e-6) {
            t = tints / weights;
            b = bends / weights;
        }
    }
    tint_to.write(t, pixel);
    bend_to.write(b, pixel);
}

// --- The film ---

constexpr sampler edge_sampler(filter::linear, address::clamp_to_edge);

kernel void add_step(uint2 pixel [[thread_position_in_grid]], constant Pass &pass [[buffer(0)]],
                     texture2d<float> step [[texture(0)]], texture2d<float, access::read_write> sum [[texture(1)]]) {
    float4 c = step.read(pixel);
    if (pass.number > 0) c += sum.read(pixel);
    if (pass.number + 1 == pass.count) c /= pass.count;
    sum.write(c, pixel);
}

kernel void glow_down(uint2 pixel [[thread_position_in_grid]], constant float &from_light [[buffer(0)]],
                      texture2d<float> from [[texture(0)]], texture2d<float, access::write> to [[texture(1)]]) {
    float2 size = float2(to.get_width(), to.get_height()), uv = (float2(pixel) + 0.5) / size, one = 1 / float2(from.get_width(), from.get_height());
    float3 c = from.sample(edge_sampler, uv).rgb * 0.125;
    for (int y = -1; y <= 1; y += 2) for (int x = -1; x <= 1; x += 2) {
        c += from.sample(edge_sampler, uv + float2(x, y) * one).rgb * 0.125;
        c += from.sample(edge_sampler, uv + float2(x, y) * one * 2).rgb * 0.03125;
    }
    c += (from.sample(edge_sampler, uv + float2(2, 0) * one).rgb + from.sample(edge_sampler, uv - float2(2, 0) * one).rgb +
          from.sample(edge_sampler, uv + float2(0, 2) * one).rgb + from.sample(edge_sampler, uv - float2(0, 2) * one).rgb) * 0.0625;
    if (from_light >= 0) {
        float most = max(c.r, max(c.g, c.b));
        c *= max(most - from_light, 0.0) / max(most, 1e-4);
    }
    to.write(float4(c, 1), pixel);
}

kernel void glow_up(uint2 pixel [[thread_position_in_grid]], texture2d<float> from [[texture(0)]],
                    texture2d<float, access::read_write> to [[texture(1)]]) {
    float2 uv = (float2(pixel) + 0.5) / float2(to.get_width(), to.get_height()), one = 1 / float2(from.get_width(), from.get_height());
    float3 c = 0;
    for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++)
        c += from.sample(edge_sampler, uv + float2(x, y) * one).rgb * float((2 - abs(x)) * (2 - abs(y))) / 16;
    to.write(float4(to.read(pixel).rgb + c * 0.85, 1), pixel);
}

// The colours that a screen can show stay as they are. Brighter light keeps its colour and comes
// close to white.
static float3 shoulder(float3 c) {
    float most = max(c.r, max(c.g, c.b));
    if (most <= 1) return c;
    return mix(c / most, float3(1), 1 - 1 / (1 + 0.18 * (most - 1)));
}

fragment float4 film_fragment(Whole in [[stage_in]], constant Look &look [[buffer(0)]], texture2d<float> frame [[texture(0)]],
                              texture2d<float> glow [[texture(1)]]) {
    float2 off = (in.uv - 0.5) * dot(in.uv - 0.5, in.uv - 0.5) * 4 * look.split / look.size;
    float3 c = float3(frame.sample(edge_sampler, in.uv - off).r, frame.sample(edge_sampler, in.uv).g, frame.sample(edge_sampler, in.uv + off).b);
    c += glow.sample(edge_sampler, in.uv).rgb * look.glow;
    float2 corner = (in.uv - 0.5) * 2;
    c *= 1 - look.vignette * smoothstep(0.3, 2.0, dot(corner, corner));
    c = shoulder(c);
    c = to_screen(c);
    // The noise also hides the steps between dark colours.
    Random random(uint2(in.position.xy), uint(look.seed), 7);
    float noise = random.one() + random.one() - 1;
    float bright = light_of(c);
    c += noise * (1.0 / 255 + look.grain * (0.25 + bright * (1 - bright) * 3));
    return float4(saturate(c), 1);
}
)";
