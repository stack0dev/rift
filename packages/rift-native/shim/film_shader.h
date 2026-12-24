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
struct Solid { float4 place[3]; float4 color, light; float clear, index, spread, mesh; };
struct Lamp { float4 center, u, v, color; };
struct Corner { packed_float3 at, normal; };
struct Shape { const device Corner *corners; };
struct Pass { uint number, count, lamps, solids; float2 jitter; uint top, glass; };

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

struct Surface { float3 color; float rough, metal; float3 f0; float gloss; };

// The light that a surface sends to v from l, times the cosine, and in w how likely `bounce` picks l.
static float4 reflected(thread const Surface &s, float3 v, float3 l) {
    if (l.z <= 0 || v.z <= 0) return 0;
    float a = max(s.rough * s.rough, 1e-3);
    float3 h = normalize(v + l);
    float3 f = schlick(s.f0, dot(v, h));
    float d = ggx(h.z, a), g1 = shade(v.z, a);
    float3 mirror = f * d * g1 * shade(l.z, a) / (4 * v.z);
    float3 matte = (1 - f) * (1 - s.metal) * s.color * l.z / M_PI_F;
    float likely = mix(l.z / M_PI_F, g1 * d / (4 * v.z), s.gloss);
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

typedef intersector<triangle_data, instancing> Finder;

// How much light passes from a point to a lamp. Clear solids tint it, and other solids stop it.
static float3 passes(instance_acceleration_structure world, const device Solid *solids, float3 from, float3 d, float most) {
    float3 left = 1;
    Finder find;
    find.assume_geometry_type(geometry_type::triangle);
    for (int i = 0; i < 8; i++) {
        auto hit = find.intersect(ray(from, d, 1e-3, most), world);
        if (hit.type == intersection_type::none) return left;
        const device Solid &s = solids[hit.instance_id];
        if (s.clear <= 0) return 0;
        left *= s.clear * mix(float3(1), s.color.rgb, 0.5) * 0.92;
        from += d * hit.distance;
        most -= hit.distance;
        if (most <= 2e-3) return left;
    }
    return 0;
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

// Whether a tile of the frame shows a solid. The number is FILM_TILE.
static bool is_seen(const device uchar *tiles, uint2 pixel, uint wide) {
    return tiles[pixel.y / 16 * ((wide + 15) / 16) + pixel.x / 16] != 0;
}

kernel void trace(uint2 place [[thread_position_in_grid]], constant Look &look [[buffer(0)]], constant Step &step [[buffer(1)]],
                  constant Pass &pass [[buffer(2)]], const device Solid *solids [[buffer(3)]], const device Shape *shapes [[buffer(4)]],
                  const device Lamp *lamps [[buffer(5)]], instance_acceleration_structure world [[buffer(6)]],
                  const device uchar *tiles [[buffer(7)]], texture2d<float, access::read_write> sum [[texture(0)]], texture2d<float, access::read_write> guide [[texture(1)]],
                  texture2d<float, access::read_write> paint [[texture(2)]], texture2d<float, access::read_write> tint [[texture(3)]],
                  texture2d<float, access::read_write> bend [[texture(4)]]) {
    uint2 pixel = place + uint2(0, pass.top);
    if (any(pixel >= uint2(look.size))) return;
    if (!is_seen(tiles, pixel, uint(look.size.x))) {
        if (pass.number > 0) return;
        sum.write(float4(0), pixel);
        guide.write(float4(0), pixel);
        paint.write(float4(1, 1, 1, 0), pixel);
        if (pass.glass) {
            tint.write(float4(0), pixel);
            bend.write(float4(0), pixel);
        }
        return;
    }
    uint samples = uint(look.samples);
    float4 total = 0, guides = 0, paints = 0, bends = 0;
    float3 tints = 0;
    for (uint s = 0; s < samples; s++) {
        Random random(pixel, uint(look.seed), pass.number * samples + s);
        float2 at = (float2(pixel) + random.two()) / look.size * 2 - 1;
        float3 d = step.forward.xyz + step.up.w * (at.x * look.size.x / look.size.y * step.right.xyz - at.y * step.up.xyz);
        float2 lens = disk(random.two()) * step.eye.w;
        float3 from = step.eye.xyz + lens.x * step.right.xyz + lens.y * step.up.xyz;
        d = normalize(step.eye.xyz + d * step.right.w - from);
        float2 aimed = (at + 1) * 0.5 * look.size, landed;
        // Whether the light met only glass so far.
        bool through = pass.glass != 0 && step.forward.w == 0, turned = false;

        float3 light = 0, left = 1;
        float alpha = 1, likely = 0;
        bool sharp = true, seen = false;
        // The lamps already lit the last matt surface, also through glass (`passes`).
        bool counted = false;
        int channel = -1;
        for (uint bounce = 0; bounce <= uint(look.bounces); bounce++) {
            Finder find;
            find.assume_geometry_type(geometry_type::triangle);
            auto hit = find.intersect(ray(from, d, 1e-3, INFINITY), world);
            float far = hit.type == intersection_type::none ? INFINITY : hit.distance;
            int lamp = -1;
            for (uint i = 0; i < pass.lamps; i++) {
                if (bounce == 0 && lamps[i].color.w == 0) continue;
                float t = lamp_distance(lamps[i], from, d);
                if (t > 1e-3 && t < far) { far = t; lamp = int(i); }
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
            float3 flat_normal;
            float3 n = normal_of(shapes[hit.instance_id], solid, hit.primitive_id, hit.triangle_barycentric_coord, flat_normal);
            bool enters = dot(flat_normal, d) < 0;
            if (!enters) { flat_normal = -flat_normal; n = -n; }
            if (dot(n, d) > -1e-3) n = normalize(n - (dot(n, d) + 1e-3) * d);
            float3 p = from + d * hit.distance;
            light += left * solid.light.rgb;
            if (!seen) {
                seen = true;
                guides += float4(n, hit.distance);
                paints += float4(solid.clear > 0.5 ? float3(1) : max(solid.color.rgb, 0.04), 1);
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
                float a = max(solid.color.w * solid.color.w, 1e-3);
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
                    if (enters) left *= solid.color.rgb;
                }
                sharp = true;
            } else {
                through = false;
                Surface surface;
                surface.color = solid.color.rgb;
                surface.rough = solid.color.w;
                surface.metal = solid.light.w;
                surface.f0 = mix(float3(0.04), surface.color, surface.metal);
                float shine = light_of(schlick(surface.f0, v.z)), matte = (1 - surface.metal) * light_of(surface.color);
                surface.gloss = clamp(shine / max(shine + matte, 1e-4), 0.1, 1.0);
                if (surface.metal < 1) surface.gloss = min(surface.gloss, 0.9);
                from = p + flat_normal * 1e-3;
                if (pass.lamps > 0) {
                    uint i = min(uint(random.one() * pass.lamps), pass.lamps - 1);
                    const device Lamp &l = lamps[i];
                    float2 r = random.two() * 2 - 1;
                    float3 to = l.center.xyz + r.x * l.u.xyz + r.y * l.v.xyz - from;
                    float distance = length(to);
                    to /= distance;
                    float3 ln = cross(l.u.xyz, l.v.xyz);
                    float area = 4 * length(ln), facing = -dot(to, normalize(ln));
                    if (facing > 0 && dot(to, flat_normal) > 0) {
                        float4 f = reflected(surface, v, to * basis);
                        float by_lamp = distance * distance / (facing * area * pass.lamps);
                        if (any(f.rgb > 0)) {
                            float weight = by_lamp * by_lamp / (by_lamp * by_lamp + f.w * f.w);
                            light += left * f.rgb * l.color.rgb * weight / by_lamp * passes(world, solids, from, to, distance - 2e-3);
                        }
                    }
                }
                float3 l;
                if (random.one() < surface.gloss) {
                    l = reflect(-v, half_vector(v, max(surface.rough * surface.rough, 1e-3), random.two()));
                } else {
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
            if (bounce > 2) {
                float stay = min(max(left.x, max(left.y, left.z)), 0.95);
                if (random.one() >= stay) break;
                left /= stay;
            }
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
    }
    if (pass.number + 1 == pass.count) {
        total /= samples * pass.count;
        guides /= max(paints.w, 1.0);
        paints = paints.w > 0 ? paints / paints.w : float4(1, 1, 1, 0);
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
}

// Removes noise with wider and wider steps (Dammertz 2010), but not across edges.
struct Wave { int apart; int last; float strength; };
kernel void smooth_light(uint2 pixel [[thread_position_in_grid]], constant Wave &wave [[buffer(0)]], const device uchar *tiles [[buffer(1)]],
                         texture2d<float> from [[texture(0)]], texture2d<float, access::write> to [[texture(1)]],
                         texture2d<float> guide [[texture(2)]], texture2d<float> paint [[texture(3)]]) {
    int2 size = int2(from.get_width(), from.get_height()), at = int2(pixel);
    if (any(at >= size)) return;
    if (!is_seen(tiles, pixel, uint(size.x))) {
        to.write(float4(0), pixel);
        return;
    }
    float4 here = from.read(pixel), g = guide.read(pixel), p = paint.read(pixel);
    float4 mean = here;
    if (wave.apart > 0) {
        // The noise in the pixels around says how far a colour may differ.
        float m1 = 0, m2 = 0, most = 0;
        for (int y = -1; y <= 1; y++) for (int x = -1; x <= 1; x++) {
            float l = light_of(from.read(uint2(clamp(at + int2(x, y), 0, size - 1))).rgb);
            m1 += l / 9; m2 += l * l / 9;
            if (x != 0 || y != 0) most = max(most, l);
        }
        // One dot that is brighter than all around it is noise.
        if (wave.apart == 1) here.rgb *= min(1.0, most / max(light_of(here.rgb), 1e-6));
        float noise = sqrt(max(m2 - m1 * m1, 0.0)) * wave.strength + 1e-3;
        const float kernel_weights[3] = { 0.375, 0.25, 0.0625 };
        float4 sum = 0;
        float weights = 0;
        for (int y = -2; y <= 2; y++) for (int x = -2; x <= 2; x++) {
            int2 q = at + int2(x, y) * wave.apart;
            if (any(q < 0) || any(q >= size)) continue;
            float4 c = x == 0 && y == 0 ? here : from.read(uint2(q)), gq = guide.read(uint2(q)), pq = paint.read(uint2(q));
            float w = kernel_weights[abs(x)] * kernel_weights[abs(y)];
            w *= pow(saturate(dot(g.xyz, gq.xyz)), 64.0) + (g.w == 0 && gq.w == 0 ? 1 : 0);
            w *= exp(-abs(g.w - gq.w) / (0.02 * max(g.w, 1e-3) * wave.apart + 1e-4));
            w *= exp(-dot(abs(p.rgb - pq.rgb), float3(1)) * 12);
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
