// The part of the implementation of rift_native.h that macOS and iOS share: Metal, the frames, and
// the event loop on a stack of its own. rift_native_macos.m and rift_native_ios.m each include it
// once, so that nothing but the functions of rift_native.h is visible in the app.
//
// The system keeps control of the main thread: on iOS for as long as the app lives, and on macOS
// while the user resizes the window or has a menu open. So the event loop runs on a stack of its
// own. rn_frame switches to that stack, and the display link switches back when a frame is due,
// also from inside such a loop.
#pragma once
#import <CoreText/CoreText.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <Security/Security.h>
#import <TargetConditionals.h>
#import <os/lock.h>
#import <pthread.h>
#import <stdatomic.h>
#import <sys/mman.h>
#import "rift_native.h"

_Static_assert(sizeof(RNQuad) == 80, "paint.rift and the shader use this layout");
_Static_assert(sizeof(RNScene) == 224, "mesh.rift and the shader use this layout");
_Static_assert(sizeof(RNSolid) == 80, "mesh.rift and the shader use this layout");

enum { FRAMES_IN_FLIGHT = 3, MAX_SAMPLES = 100000 };
static const size_t LOOP_STACK = 8 << 20;
static const int64_t MAX_BYTES = 256 << 20;

// ---- Errors ----

// Tasks on other threads can fail too.
static os_unfair_lock g_error_lock = OS_UNFAIR_LOCK_INIT;
static NSString *g_error = @"";

static bool fail(NSString *reason) {
    os_unfair_lock_lock(&g_error_lock);
    g_error = [reason copy] ?: @"unknown error";
    os_unfair_lock_unlock(&g_error_lock);
    return false;
}

const char *rn_error(void) {
    static _Thread_local char text[4096];
    os_unfair_lock_lock(&g_error_lock);
    NSString *error = g_error;
    os_unfair_lock_unlock(&g_error_lock);
    strlcpy(text, error.UTF8String ?: "", sizeof text);
    return text;
}

static bool on_main_thread(void) {
    return pthread_main_np() || fail(@"rift-native must run on the main thread of the process");
}

// Returns JSON text that stays valid until the next call with the same slot.
static const char *json(id value, NSData *__strong *slot) {
    NSError *error = nil;
    NSData *data = [NSJSONSerialization dataWithJSONObject:value options:0 error:&error];
    if (!data) {
        fail(error.localizedDescription);
        return NULL;
    }
    NSMutableData *text = [data mutableCopy];
    [text appendBytes:"" length:1];
    *slot = text;
    return text.bytes;
}

// ---- Two stacks on one thread ----

// rn_switch(save, to): keeps the registers that a call must keep on this stack, stores its
// sp at `save`, and continues on the stack whose sp is `to`.
void rn_switch(uint64_t *save, uint64_t to);
void rn_loop_start(void);

#if defined(__arm64__)
__asm__(".text\n.p2align 2\n.globl _rn_switch\n_rn_switch:\n"
        "  sub sp, sp, #160\n"
        "  stp x29, x30, [sp]\n  stp x19, x20, [sp, #16]\n  stp x21, x22, [sp, #32]\n"
        "  stp x23, x24, [sp, #48]\n  stp x25, x26, [sp, #64]\n  stp x27, x28, [sp, #80]\n"
        "  stp d8, d9, [sp, #96]\n  stp d10, d11, [sp, #112]\n"
        "  stp d12, d13, [sp, #128]\n  stp d14, d15, [sp, #144]\n"
        "  mov x9, sp\n  str x9, [x0]\n  mov sp, x1\n"
        "  ldp x29, x30, [sp]\n  ldp x19, x20, [sp, #16]\n  ldp x21, x22, [sp, #32]\n"
        "  ldp x23, x24, [sp, #48]\n  ldp x25, x26, [sp, #64]\n  ldp x27, x28, [sp, #80]\n"
        "  ldp d8, d9, [sp, #96]\n  ldp d10, d11, [sp, #112]\n"
        "  ldp d12, d13, [sp, #128]\n  ldp d14, d15, [sp, #144]\n"
        "  add sp, sp, #160\n  ret\n"
        ".globl _rn_loop_start\n_rn_loop_start:\n  mov x29, #0\n  mov x30, #0\n  bl _rn_loop\n  brk #1\n");

static uint64_t first_frame(uint8_t *top) {
    uint64_t *sp = (uint64_t *)(top - 160);
    memset(sp, 0, 160);
    sp[1] = (uint64_t)rn_loop_start;
    return (uint64_t)sp;
}
#elif defined(__x86_64__)
__asm__(".text\n.p2align 4\n.globl _rn_switch\n_rn_switch:\n"
        "  pushq %rbp\n  pushq %rbx\n  pushq %r12\n  pushq %r13\n  pushq %r14\n  pushq %r15\n"
        "  movq %rsp, (%rdi)\n  movq %rsi, %rsp\n"
        "  popq %r15\n  popq %r14\n  popq %r13\n  popq %r12\n  popq %rbx\n  popq %rbp\n  retq\n"
        ".globl _rn_loop_start\n_rn_loop_start:\n  xorl %ebp, %ebp\n  callq _rn_loop\n  ud2\n");

static uint64_t first_frame(uint8_t *top) {
    uint64_t *sp = (uint64_t *)(top - 56);
    memset(sp, 0, 56);
    sp[6] = (uint64_t)rn_loop_start;
    return (uint64_t)sp;
}
#else
#error "rift-native supports arm64 and x86_64"
#endif

static uint64_t g_app_sp, g_loop_sp;
static bool g_in_loop;
static NSString *g_reason = @"frame";

// Ends the wait of rn_frame. Returns when the app asks for its next frame.
static void give_back(NSString *reason) {
    if (!g_in_loop) return;
    g_reason = reason;
    g_in_loop = false;
    rn_switch(&g_loop_sp, g_app_sp);
}

// Runs the event loop of the platform. It does not return.
__attribute__((noreturn)) static void run_event_loop(void);
__attribute__((used, noreturn)) void rn_loop(void) { run_event_loop(); }

static bool start_loop_stack(void) {
    if (g_loop_sp) return true;
    size_t page = (size_t)getpagesize();
    uint8_t *base = mmap(NULL, LOOP_STACK + page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (base == MAP_FAILED) return fail(@"cannot map the stack of the event loop");
    if (mprotect(base, page, PROT_NONE) != 0) {
        munmap(base, LOOP_STACK + page);
        return fail(@"cannot protect the stack of the event loop");
    }
    g_loop_sp = first_frame(base + page + LOOP_STACK);
    return true;
}

// ---- Drawing ----

static NSString *const SHADER = @R"(
#include <metal_stdlib>
using namespace metal;
struct Quad { float4 rect, fill, border, clip; float radius, border_width, blur, kind; };
struct View { float2 size; float scale; float unused; };
struct Vary { float4 position [[position]]; float2 at; uint id [[flat]]; };

constant float GLYPH = 1, LINE = 2, PICTURE = 3, COLORS = 4;

vertex Vary quad_vertex(uint corner [[vertex_id]], uint id [[instance_id]],
                        const device Quad *quads [[buffer(0)]], constant View &view [[buffer(1)]]) {
    const device Quad &q = quads[id];
    float2 low = q.rect.xy, high = q.rect.xy + q.rect.zw;
    float grow = q.blur + 1 / view.scale;
    if (q.kind == GLYPH || q.kind == COLORS) grow = 0;
    if (q.kind == LINE) {
        low = min(q.rect.xy, q.rect.zw);
        high = max(q.rect.xy, q.rect.zw);
        grow += q.radius;
    }
    float2 at = mix(low - grow, high + grow, float2(corner & 1, corner >> 1));
    float2 ndc = at / view.size * 2 - 1;
    return { float4(ndc.x, -ndc.y, 0, 1), at, id };
}

static float box_distance(float2 p, float2 half_size, float radius) {
    float2 d = abs(p) - half_size + radius;
    return length(max(d, 0)) + min(max(d.x, d.y), 0.0) - radius;
}

static float line_distance(float2 p, float2 a, float2 b) {
    float2 ab = b - a, ap = p - a;
    return length(ap - ab * saturate(dot(ap, ab) / max(dot(ab, ab), 1e-6)));
}

fragment float4 quad_fragment(Vary in [[stage_in]], const device Quad *quads [[buffer(0)]],
                              constant View &view [[buffer(1)]], texture2d<float> atlas [[texture(0)]],
                              texture2d<float> picture [[texture(1)]]) {
    const device Quad &q = quads[in.id];
    float2 before = (in.at - q.clip.xy) * view.scale + 0.5;
    float2 after = (q.clip.xy + q.clip.zw - in.at) * view.scale + 0.5;
    float2 inside = saturate(before) * saturate(after);
    float4 fill = float4(q.fill.rgb * q.fill.a, q.fill.a) * inside.x * inside.y;
    if (q.kind == GLYPH) {
        float2 pixel = floor((in.at - q.rect.xy) * view.scale);
        return fill * atlas.read(uint2(q.border.xy + clamp(pixel, 0, q.border.zw - 1))).r;
    }
    if (q.kind == COLORS) {
        float2 pixel = clamp(floor((in.at - q.rect.xy) * view.scale), 0, float2(q.border.z / 4, q.border.w) - 1);
        uint2 first = uint2(q.border.xy + float2(pixel.x * 4, pixel.y));
        float4 color;
        for (uint i = 0; i < 4; i++) color[i] = atlas.read(first + uint2(i, 0)).r;
        return color * fill.a;
    }
    if (q.kind == LINE)
        return fill * saturate(0.5 + (q.radius - line_distance(in.at, q.rect.xy, q.rect.zw)) * view.scale);
    if (q.kind == PICTURE) {
        constexpr sampler smooth(filter::linear, address::clamp_to_edge);
        fill = picture.sample(smooth, (in.at - q.rect.xy) / q.rect.zw) * fill.a;
    }
    float2 half_size = q.rect.zw / 2;
    float radius = min(q.radius, min(half_size.x, half_size.y));
    float d = box_distance(in.at - q.rect.xy - half_size, half_size, radius);
    if (q.blur > 0) {
        float fade = saturate(1 - max(d, 0.0) / q.blur);
        return fill * fade * fade;
    }
    float half_border = q.border_width / 2;
    float ring = q.border_width > 0 ? saturate(0.5 - (abs(d + half_border) - half_border) * view.scale) : 0;
    float4 top = float4(q.border.rgb * q.border.a, q.border.a) * ring * inside.x * inside.y;
    return top + fill * saturate(0.5 - d * view.scale) * (1 - top.a);
}

struct Scene {
    float2 size; float horizon, unused;
    float4 camera[4], eye, sun, ambient, fog, fog_at, sky[4];
};
struct Solid { float4 place[3], color; float mesh, unused[3]; };
struct SolidVary { float4 position [[position]]; float3 color [[flat]]; };

// packages/rift-engine/render3d.rift has the same light. It is the light of the whole triangle,
// so each corner reads the other two.
vertex SolidVary solid_vertex(uint corner [[vertex_id]], uint id [[instance_id]],
                              const device packed_float3 *points [[buffer(0)]],
                              constant Scene &scene [[buffer(1)]], const device Solid *solids [[buffer(2)]]) {
    const device Solid &solid = solids[id];
    float3 p[3];
    float distance = 0;
    for (uint i = 0; i < 3; i++) {
        float4 local = float4(float3(points[corner - corner % 3 + i]), 1);
        p[i] = float3(dot(solid.place[0], local), dot(solid.place[1], local), dot(solid.place[2], local));
        distance += dot(scene.camera[3], float4(p[i], 1)) / 3;
    }
    float3 normal = cross(p[1] - p[0], p[2] - p[0]);
    normal /= max(length(normal), 1e-12);
    float3 to_eye = normalize(scene.eye.xyz - p[0]);
    float light = scene.ambient.x + scene.ambient.y * (normal.y * 0.5 + 0.5) + solid.color.a +
                  scene.sun.w * max(dot(normal, scene.sun.xyz), 0.0);
    float shine = max(dot(normal, normalize(scene.sun.xyz + to_eye)), 0.0);
    shine *= shine;
    shine *= shine;
    shine *= shine;
    float3 color = solid.color.rgb * min(light, scene.ambient.w) + shine * scene.ambient.z;
    float fog = saturate((distance - scene.fog_at.x) / scene.fog_at.y) * scene.fog.a;
    float4 at = float4(p[corner % 3], 1);
    return { float4(dot(scene.camera[0], at), dot(scene.camera[1], at), dot(scene.camera[2], at), dot(scene.camera[3], at)),
             saturate(mix(color, scene.fog.rgb, fog)) };
}

fragment float4 solid_fragment(SolidVary in [[stage_in]]) { return float4(in.color, 1); }

vertex float4 sky_vertex(uint corner [[vertex_id]]) {
    return float4(corner == 1 ? 3 : -1, corner == 2 ? 3 : -1, 1, 1);
}

fragment float4 sky_fragment(float4 position [[position]], constant Scene &scene [[buffer(0)]],
                             constant float &height [[buffer(1)]]) {
    float down = floor(position.y) / max(height - 1, 1.0);
    float3 color = down < scene.horizon
        ? mix(scene.sky[0].rgb, scene.sky[1].rgb, down / scene.horizon)
        : mix(scene.sky[2].rgb, scene.sky[3].rgb, (down - scene.horizon) / max(1 - scene.horizon, 1e-6));
    return float4(color, 1);
}
)";

typedef struct {
    float size[2], scale, unused;
} View;

static id<MTLDevice> g_device;
static id<MTLCommandQueue> g_queue;
static id<MTLRenderPipelineState> g_pipeline;
static bool g_frame_lost; // the last frame was not shown, because the window was hidden
static id<MTLTexture> g_atlas;
static id<MTLBuffer> g_buffers[FRAMES_IN_FLIGHT];
static dispatch_semaphore_t g_free_buffers;
static NSUInteger g_buffer_index;

enum { SCENE_SAMPLES = 4 };
static id<MTLRenderPipelineState> g_solid_pipeline, g_sky_pipeline;
static id<MTLDepthStencilState> g_nearest;
static id<MTLTexture> g_picture;                       // the scene, or one clear pixel before the first
static id<MTLTexture> g_scene_colors, g_scene_depths; // the samples behind g_picture
static NSMutableDictionary<NSNumber *, id<MTLBuffer>> *g_meshes;
static int64_t g_last_mesh;
static bool g_scene_waits; // rn_scene was called after the last frame
static RNScene g_scene;
static NSData *g_solids;
static NSArray<id<MTLBuffer>> *g_solid_meshes; // the mesh of each solid

// Where a texture is that the CPU writes.
static MTLStorageMode cpu_storage(void) {
#if TARGET_OS_OSX
    if (!g_device.hasUnifiedMemory) return MTLStorageModeManaged;
#endif
    return MTLStorageModeShared;
}

static id<MTLRenderPipelineState> scene_pipeline(id<MTLLibrary> library, NSString *vertex, NSString *fragment) {
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:vertex];
    d.fragmentFunction = [library newFunctionWithName:fragment];
    d.rasterSampleCount = SCENE_SAMPLES;
    d.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
    d.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float;
    NSError *error = nil;
    id<MTLRenderPipelineState> made = [g_device newRenderPipelineStateWithDescriptor:d error:&error];
    if (!made) fail(error.localizedDescription);
    return made;
}

static bool start_scenes(id<MTLLibrary> library) {
    g_solid_pipeline = scene_pipeline(library, @"solid_vertex", @"solid_fragment");
    g_sky_pipeline = scene_pipeline(library, @"sky_vertex", @"sky_fragment");
    if (!g_solid_pipeline || !g_sky_pipeline) return false;
    MTLDepthStencilDescriptor *nearest = [MTLDepthStencilDescriptor new];
    nearest.depthCompareFunction = MTLCompareFunctionLess;
    nearest.depthWriteEnabled = YES;
    g_nearest = [g_device newDepthStencilStateWithDescriptor:nearest];
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                                                 width:1
                                                                                height:1
                                                                             mipmapped:NO];
    d.storageMode = cpu_storage();
    g_picture = [g_device newTextureWithDescriptor:d];
    if (!g_nearest || !g_picture) return fail(@"cannot allocate the picture of a scene");
    [g_picture replaceRegion:MTLRegionMake2D(0, 0, 1, 1) mipmapLevel:0 withBytes:(uint8_t[4]){0} bytesPerRow:4];
    g_meshes = [NSMutableDictionary new];
    return true;
}

static bool start_metal(void) {
    if (g_pipeline) return true;
    g_device = MTLCreateSystemDefaultDevice();
    if (!g_device) return fail(@"this device has no Metal");
    g_queue = [g_device newCommandQueue];
    NSError *error = nil;
    id<MTLLibrary> library = [g_device newLibraryWithSource:SHADER options:nil error:&error];
    if (!library) return fail(error.localizedDescription);
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:@"quad_vertex"];
    d.fragmentFunction = [library newFunctionWithName:@"quad_fragment"];
    MTLRenderPipelineColorAttachmentDescriptor *c = d.colorAttachments[0];
    c.pixelFormat = MTLPixelFormatBGRA8Unorm;
    c.blendingEnabled = YES;
    c.sourceRGBBlendFactor = c.sourceAlphaBlendFactor = MTLBlendFactorOne;
    c.destinationRGBBlendFactor = c.destinationAlphaBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
    id<MTLRenderPipelineState> pipeline = [g_device newRenderPipelineStateWithDescriptor:d error:&error];
    if (!pipeline) return fail(error.localizedDescription);
    if (!start_scenes(library)) return false;
    g_pipeline = pipeline;
    g_free_buffers = dispatch_semaphore_create(FRAMES_IN_FLIGHT);
    return g_atlas || rn_atlas_reset(1);
}

bool rn_atlas_reset(int64_t size) {
    @autoreleasepool {
        if (size < 1 || size > 8192) return fail(@"an atlas is 1 to 8192 pixels wide");
        if (!g_pipeline && !start_metal()) return false;
        MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR8Unorm
                                                                                     width:(NSUInteger)size
                                                                                    height:(NSUInteger)size
                                                                                 mipmapped:NO];
        d.storageMode = cpu_storage();
        id<MTLTexture> atlas = [g_device newTextureWithDescriptor:d];
        if (!atlas) return fail(@"cannot allocate the glyph atlas");
        g_atlas = atlas; // a command buffer keeps the atlas it reads
        return true;
    }
}

bool rn_atlas_write(const uint8_t *alpha, int64_t length, int64_t x, int64_t y, int64_t w, int64_t h) {
    @autoreleasepool {
        int64_t size = (int64_t)g_atlas.width;
        if (x < 0 || y < 0 || w < 1 || h < 1 || w > size || h > size || x > size - w || y > size - h)
            return fail(@"the glyph is outside the atlas");
        if (length != w * h) return fail(@"a glyph has one byte for each pixel");
        [g_atlas replaceRegion:MTLRegionMake2D((NSUInteger)x, (NSUInteger)y, (NSUInteger)w, (NSUInteger)h)
                   mipmapLevel:0
                     withBytes:alpha
                   bytesPerRow:(NSUInteger)w];
        return true;
    }
}

static bool check_quads(const uint8_t *quads, int64_t length) {
    if (length < 0 || length > MAX_BYTES || length % (int64_t)sizeof(RNQuad) != 0)
        return fail(@"the length of a frame must be a multiple of 80 bytes, and at most 256 MB");
    return length == 0 || quads || fail(@"the frame has no data");
}

// ---- Scenes ----

int64_t rn_mesh(const uint8_t *points, int64_t length) {
    @autoreleasepool {
        if (length < 36 || length > MAX_BYTES || length % 36 != 0 || !points) {
            fail(@"a mesh has nine numbers for each triangle, and is at most 256 MB");
            return 0;
        }
        if (!start_metal()) return 0;
        id<MTLBuffer> mesh = [g_device newBufferWithBytes:points
                                                   length:(NSUInteger)length
                                                  options:MTLResourceStorageModeShared];
        // A solid holds the number as a float.
        if (!mesh || g_last_mesh == 1 << 24) {
            fail(@"cannot allocate the mesh");
            return 0;
        }
        g_meshes[@(++g_last_mesh)] = mesh;
        return g_last_mesh;
    }
}

bool rn_mesh_free(int64_t mesh) {
    @autoreleasepool {
        if (!g_meshes[@(mesh)]) return fail(@"there is no such mesh");
        [g_meshes removeObjectForKey:@(mesh)]; // a scene keeps the meshes it draws
        return true;
    }
}

bool rn_scene(const uint8_t *scene, int64_t scene_length, const uint8_t *solids, int64_t length) {
    @autoreleasepool {
        if (scene_length != (int64_t)sizeof(RNScene) || !scene) return fail(@"a scene is 224 bytes");
        if (length < 0 || length > MAX_BYTES || length % (int64_t)sizeof(RNSolid) != 0 || (length > 0 && !solids))
            return fail(@"the length of the solids must be a multiple of 80 bytes, and at most 256 MB");
        if (!start_metal()) return false;
        RNScene next;
        memcpy(&next, scene, sizeof next);
        if (!(next.size[0] > 0 && next.size[1] > 0)) return fail(@"the picture of a scene has no size");
        NSUInteger count = (NSUInteger)length / sizeof(RNSolid);
        NSMutableArray<id<MTLBuffer>> *meshes = [NSMutableArray arrayWithCapacity:count];
        for (NSUInteger i = 0; i < count; i++) {
            float number;
            memcpy(&number, solids + i * sizeof(RNSolid) + offsetof(RNSolid, mesh), sizeof number);
            id<MTLBuffer> mesh = g_meshes[@(number)];
            if (!mesh) return fail(@"a solid has a mesh that does not exist");
            [meshes addObject:mesh];
        }
        g_scene = next;
        g_solids = [NSData dataWithBytes:solids length:(NSUInteger)length];
        g_solid_meshes = meshes;
        g_scene_waits = true;
        return true;
    }
}

static id<MTLTexture> scene_texture(MTLPixelFormat format, NSUInteger width, NSUInteger height, bool samples) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
                                                                                 width:width
                                                                                height:height
                                                                             mipmapped:NO];
    d.usage = MTLTextureUsageRenderTarget | (samples ? 0 : MTLTextureUsageShaderRead);
    d.storageMode = MTLStorageModePrivate;
    if (samples) {
        d.textureType = MTLTextureType2DMultisample;
        d.sampleCount = SCENE_SAMPLES;
        // The samples live only during the pass, so a GPU with tile memory gives them no other.
#if !TARGET_OS_SIMULATOR
        if ([g_device supportsFamily:MTLGPUFamilyApple1]) d.storageMode = MTLStorageModeMemoryless;
#endif
    }
    return [g_device newTextureWithDescriptor:d];
}

// The room that the solids of the next picture need in the buffer of the frame, after `quads` bytes.
static NSUInteger solids_at(NSUInteger quads) { return (quads + 255) / 256 * 256; }
static NSUInteger frame_bytes(NSUInteger quads) {
    return g_scene_waits ? solids_at(quads) + g_solids.length : quads;
}

static void fill_frame(id<MTLBuffer> buffer, const uint8_t *quads, NSUInteger length) {
    if (length > 0) memcpy(buffer.contents, quads, length);
    if (g_scene_waits && g_solids.length > 0)
        memcpy((uint8_t *)buffer.contents + solids_at(length), g_solids.bytes, g_solids.length);
}

// Draws the scene to g_picture, if there is a new one.
static bool draw_scene(id<MTLCommandBuffer> commands, id<MTLBuffer> buffer, NSUInteger offset, double scale) {
    if (!g_scene_waits) return true;
    double wide = MAX(1, round(g_scene.size[0] * scale)), high = MAX(1, round(g_scene.size[1] * scale));
    if (wide > 16384 || high > 16384) return fail(@"the picture of a scene is at most 16384 pixels wide and high");
    NSUInteger w = (NSUInteger)wide, h = (NSUInteger)high;
    if (!g_scene_colors || g_scene_colors.width != w || g_scene_colors.height != h) {
        id<MTLTexture> picture = scene_texture(MTLPixelFormatBGRA8Unorm, w, h, false);
        id<MTLTexture> colors = scene_texture(MTLPixelFormatBGRA8Unorm, w, h, true);
        id<MTLTexture> depths = scene_texture(MTLPixelFormatDepth32Float, w, h, true);
        if (!picture || !colors || !depths) return fail(@"cannot allocate the picture of a scene");
        g_picture = picture;
        g_scene_colors = colors;
        g_scene_depths = depths;
    }
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = g_scene_colors;
    pass.colorAttachments[0].resolveTexture = g_picture;
    pass.colorAttachments[0].loadAction = MTLLoadActionDontCare; // the sky covers it
    pass.colorAttachments[0].storeAction = MTLStoreActionMultisampleResolve;
    pass.depthAttachment.texture = g_scene_depths;
    pass.depthAttachment.loadAction = MTLLoadActionClear;
    pass.depthAttachment.clearDepth = 1;
    pass.depthAttachment.storeAction = MTLStoreActionDontCare;
    id<MTLRenderCommandEncoder> e = [commands renderCommandEncoderWithDescriptor:pass];
    float height = (float)h;
    [e setRenderPipelineState:g_sky_pipeline];
    [e setFragmentBytes:&g_scene length:sizeof g_scene atIndex:0];
    [e setFragmentBytes:&height length:sizeof height atIndex:1];
    [e drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [e setRenderPipelineState:g_solid_pipeline];
    [e setDepthStencilState:g_nearest];
    [e setFrontFacingWinding:MTLWindingCounterClockwise];
    [e setCullMode:MTLCullModeBack];
    [e setVertexBytes:&g_scene length:sizeof g_scene atIndex:1];
    if (g_solid_meshes.count > 0) [e setVertexBuffer:buffer offset:offset atIndex:2];
    // Solids next to each other with one mesh are one draw.
    for (NSUInteger first = 0, next; first < g_solid_meshes.count; first = next) {
        id<MTLBuffer> mesh = g_solid_meshes[first];
        for (next = first + 1; next < g_solid_meshes.count && g_solid_meshes[next] == mesh;) next++;
        [e setVertexBuffer:mesh offset:0 atIndex:0];
        [e drawPrimitives:MTLPrimitiveTypeTriangle
              vertexStart:0
              vertexCount:mesh.length / 12
            instanceCount:next - first
             baseInstance:first];
    }
    [e endEncoding];
    g_scene_waits = false;
    g_solids = nil;
    g_solid_meshes = nil;
    return true;
}

// ---- Frames ----

static void encode(id<MTLCommandBuffer> commands, id<MTLTexture> target, id<MTLBuffer> quads,
                   NSUInteger count, View view, MTLClearColor clear) {
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = target;
    pass.colorAttachments[0].loadAction = MTLLoadActionClear;
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    pass.colorAttachments[0].clearColor = clear;
    id<MTLRenderCommandEncoder> e = [commands renderCommandEncoderWithDescriptor:pass];
    if (count > 0) {
        [e setRenderPipelineState:g_pipeline];
        [e setVertexBuffer:quads offset:0 atIndex:0];
        [e setVertexBytes:&view length:sizeof view atIndex:1];
        [e setFragmentBuffer:quads offset:0 atIndex:0];
        [e setFragmentBytes:&view length:sizeof view atIndex:1];
        [e setFragmentTexture:g_atlas atIndex:0];
        [e setFragmentTexture:g_picture atIndex:1];
        [e drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4 instanceCount:count];
    }
    [e endEncoding];
}

// ---- Times ----

static os_unfair_lock g_samples_lock = OS_UNFAIR_LOCK_INIT;
static NSMutableArray<NSNumber *> *g_cpu, *g_wait, *g_gpu, *g_interval;
static double g_frame_start, g_last_shown;

static void reset_samples(void) {
    os_unfair_lock_lock(&g_samples_lock);
    g_cpu = [NSMutableArray new];
    g_wait = [NSMutableArray new];
    g_gpu = [NSMutableArray new];
    g_interval = [NSMutableArray new];
    g_last_shown = 0;
    os_unfair_lock_unlock(&g_samples_lock);
}

// The caller holds g_samples_lock.
static void sample(NSMutableArray<NSNumber *> *list, double seconds) {
    if (list.count < MAX_SAMPLES) [list addObject:@(seconds * 1000)];
}

const char *rn_stats(void) {
    static NSData *text;
    @autoreleasepool {
        os_unfair_lock_lock(&g_samples_lock);
        NSDictionary *all = @{
            @"cpu" : [g_cpu copy] ?: @[],
            @"wait" : [g_wait copy] ?: @[],
            @"gpu" : [g_gpu copy] ?: @[],
            @"interval" : [g_interval copy] ?: @[],
        };
        os_unfair_lock_unlock(&g_samples_lock);
        return json(all, &text);
    }
}

// ---- The window ----

static CAMetalLayer *g_layer; // of the window, or nil when none is open
static NSMutableArray *g_events;
static CADisplayLink *g_link;
static bool g_closed;

// Records an event and makes a frame due.
static void add_event(NSArray *event) {
    [g_events addObject:event];
    g_link.paused = NO;
}

// What each platform has of its own.
static CGSize content_size(void);
// The parts at the top, right, bottom, and left that the system covers.
static NSArray<NSNumber *> *content_insets(void);
// Runs when the app waits for its next frame.
static void before_wait(void);
// Whether the window can show a frame now.
static bool can_draw(void);
// Whether the user resizes the window, so that the content and the size must show together.
static bool resizes(void);

static bool window_is_open(void) { return g_layer || fail(@"no window is open"); }

static void set_up_layer(CAMetalLayer *layer) {
    layer.device = g_device;
    layer.pixelFormat = MTLPixelFormatBGRA8Unorm;
    layer.maximumDrawableCount = FRAMES_IN_FLIGHT;
    CGColorSpaceRef srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    layer.colorspace = srgb;
    CGColorSpaceRelease(srgb);
}

static void fit_layer(double scale) {
    CGSize size = content_size();
    g_layer.contentsScale = scale;
    g_layer.drawableSize = CGSizeMake(MAX(1, round(size.width * scale)), MAX(1, round(size.height * scale)));
    add_event(@[ @"resize" ]);
}

// ---- Text input ----

// What rn_text_input described. Positions here count UTF-16 units, as AppKit and UIKit do.
static bool g_input_on;
static NSString *g_input_text;
static NSRange g_input_selection;
static CGRect g_input_caret;
// The text that an input method composes, and where it starts.
static NSString *g_marked;
static NSUInteger g_marked_at;
static NSRange g_marked_selection;

static NSInteger points_of(NSString *text, NSUInteger units) {
    units = MIN(units, text.length);
    NSInteger points = 0;
    for (NSUInteger i = 0; i < units; points++)
        i += CFStringIsSurrogateHighCharacter([text characterAtIndex:i]) && i + 1 < text.length ? 2 : 1;
    return points;
}

static NSUInteger units_of(NSString *text, int64_t points) {
    NSUInteger i = 0;
    for (int64_t n = 0; n < points && i < text.length; n++)
        i += CFStringIsSurrogateHighCharacter([text characterAtIndex:i]) && i + 1 < text.length ? 2 : 1;
    return i;
}

// An event with the range of the text that it replaces, or -1 for the selection.
static void add_text_event(NSArray *event, NSRange replaced) {
    bool given = replaced.location != NSNotFound && !g_marked;
    NSNumber *from = given ? @(points_of(g_input_text, replaced.location)) : @-1;
    NSNumber *to = given ? @(points_of(g_input_text, NSMaxRange(replaced))) : @-1;
    add_event([event arrayByAddingObjectsFromArray:@[ from, to ]]);
}

// ---- Waiting and showing ----

// The autorelease pools of a thread end in the reverse order of their start, and the event
// loop keeps pools open while the app draws. So no pool may be open here across rn_switch.
static bool begin_wait(bool animate, double timeout_ms, NSTimer *__strong *timer) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (!window_is_open()) return false;
        before_wait();
        if (timeout_ms > 0) {
            *timer = [NSTimer timerWithTimeInterval:timeout_ms / 1000
                                            repeats:NO
                                              block:^(NSTimer *due) {
                                                  (void)due;
                                                  give_back(@"timeout");
                                              }];
            [NSRunLoop.mainRunLoop addTimer:*timer forMode:NSRunLoopCommonModes];
        }
        g_link.paused = !animate && g_events.count == 0;
        return true;
    }
}

static const char *end_wait(NSTimer *timer) {
    static NSData *text;
    @autoreleasepool {
        [timer invalidate];
        if ([g_reason isEqual:@"error"]) return NULL;
        g_frame_start = CACurrentMediaTime();
        NSArray *events = g_events;
        g_events = [NSMutableArray new];
        CGSize size = content_size();
        return json(@{
            @"reason" : g_reason,
            @"time" : @(g_link.targetTimestamp),
            @"width" : @(size.width),
            @"height" : @(size.height),
            @"insets" : content_insets(),
            @"scale" : @(g_layer.contentsScale),
            @"events" : events,
        }, &text);
    }
}

// Whether a wake is on its way to the event loop.
static atomic_bool g_woken;

void rn_wake(void) {
    if (atomic_exchange(&g_woken, true)) return;
    CFRunLoopRef loop = CFRunLoopGetMain();
    CFRunLoopPerformBlock(loop, kCFRunLoopCommonModes, ^{
        atomic_store(&g_woken, false);
        if (!g_layer) return;
        add_event(@[ @"wake" ]);
        // The display link does not run while the window is hidden.
        if (!can_draw()) give_back(@"frame");
    });
    CFRunLoopWakeUp(loop);
}

const char *rn_frame(bool animate, double timeout_ms) {
    NSTimer *timer = nil;
    if (!begin_wait(animate, timeout_ms, &timer)) return NULL;
    g_reason = @"closed";
    if (!g_closed) {
        g_in_loop = true;
        rn_switch(&g_app_sp, g_loop_sp);
    }
    return end_wait(timer);
}

bool rn_submit(const uint8_t *quads, int64_t length, double r, double g, double b) {
    @autoreleasepool {
        if (!on_main_thread() || !check_quads(quads, length)) return false;
        if (!window_is_open()) return false;
        if (!can_draw()) {
            g_frame_lost = true;
            return true;
        }
        double wait_start = CACurrentMediaTime();
        dispatch_semaphore_wait(g_free_buffers, DISPATCH_TIME_FOREVER);
        // With transactions, the new content and the new window size show together.
        g_layer.presentsWithTransaction = resizes();
        id<CAMetalDrawable> drawable = [g_layer nextDrawable];
        double waited = CACurrentMediaTime() - wait_start;
        if (!drawable) { // the window is hidden, or the display is asleep
            dispatch_semaphore_signal(g_free_buffers);
            g_frame_lost = true;
            return true;
        }
        g_frame_lost = false;
        g_buffer_index = (g_buffer_index + 1) % FRAMES_IN_FLIGHT;
        id<MTLBuffer> buffer = g_buffers[g_buffer_index];
        NSUInteger needed = frame_bytes((NSUInteger)length);
        if (buffer.length < needed) {
            NSUInteger room = MAX(needed * 3 / 2, (NSUInteger)1 << 18);
            buffer = [g_device newBufferWithLength:room options:MTLResourceStorageModeShared];
            if (!buffer) {
                dispatch_semaphore_signal(g_free_buffers);
                return fail(@"cannot allocate the buffer of a frame");
            }
            g_buffers[g_buffer_index] = buffer;
        }
        fill_frame(buffer, quads, (NSUInteger)length);

        CGSize size = content_size();
        View view = {{(float)size.width, (float)size.height},
                     (float)g_layer.contentsScale, 0};
        id<MTLCommandBuffer> commands = [g_queue commandBuffer];
        if (!draw_scene(commands, buffer, solids_at((NSUInteger)length), g_layer.contentsScale)) {
            dispatch_semaphore_signal(g_free_buffers);
            return false;
        }
        encode(commands, drawable.texture, buffer, (NSUInteger)length / sizeof(RNQuad), view,
               MTLClearColorMake(r, g, b, 1));
        dispatch_semaphore_t free_buffers = g_free_buffers;
        [commands addCompletedHandler:^(id<MTLCommandBuffer> done) {
            os_unfair_lock_lock(&g_samples_lock);
            sample(g_gpu, done.GPUEndTime - done.GPUStartTime);
            os_unfair_lock_unlock(&g_samples_lock);
            dispatch_semaphore_signal(free_buffers);
        }];
#if !TARGET_OS_SIMULATOR // which does not tell when a frame shows
        [drawable addPresentedHandler:^(id<MTLDrawable> shown) {
            if (shown.presentedTime <= 0) return;
            os_unfair_lock_lock(&g_samples_lock);
            if (g_last_shown > 0) sample(g_interval, shown.presentedTime - g_last_shown);
            g_last_shown = shown.presentedTime;
            os_unfair_lock_unlock(&g_samples_lock);
        }];
#endif
        if (g_layer.presentsWithTransaction) {
            [commands commit];
            [commands waitUntilScheduled];
            [drawable present];
        } else {
            [commands presentDrawable:drawable];
            [commands commit];
        }
        os_unfair_lock_lock(&g_samples_lock);
        sample(g_wait, waited);
        sample(g_cpu, CACurrentMediaTime() - g_frame_start - waited);
        os_unfair_lock_unlock(&g_samples_lock);
        return true;
    }
}

// ---- Text in other fonts of the system ----

static CTLineRef text_line(const char *text, double size, int64_t weight) CF_RETURNS_RETAINED {
    NSString *string = @(text);
    if (!string) {
        fail(@"the text is not UTF-8");
        return NULL;
    }
    CTFontUIFontType type = weight >= 600 ? kCTFontUIFontEmphasizedSystem : kCTFontUIFontSystem;
    CTFontRef font = CTFontCreateUIFontForLanguage(type, size, NULL);
    NSDictionary *look = @{(id)kCTFontAttributeName : (__bridge id)font, (id)kCTForegroundColorFromContextAttributeName : @YES};
    NSAttributedString *styled = [[NSAttributedString alloc] initWithString:string attributes:look];
    CFRelease(font);
    return CTLineCreateWithAttributedString((__bridge CFAttributedStringRef)styled);
}

static bool has_colors(CTLineRef line) {
    for (id run in (__bridge NSArray *)CTLineGetGlyphRuns(line)) {
        CTFontRef font = CFDictionaryGetValue(CTRunGetAttributes((__bridge CTRunRef)run), kCTFontAttributeName);
        if (CTFontGetSymbolicTraits(font) & kCTFontTraitColorGlyphs) return true;
    }
    return false;
}

double rn_text_width(const char *text, int64_t weight) {
    @autoreleasepool {
        CTLineRef line = text_line(text, 100, weight);
        if (!line) return 0;
        double width = CTLineGetTypographicBounds(line, NULL, NULL, NULL);
        CFRelease(line);
        return width / 100;
    }
}

static NSData *g_text;
static int64_t g_text_wide, g_text_high; // in bytes and in rows

const char *rn_draw_text(const char *text, double size, int64_t weight) {
    static NSData *answer;
    @autoreleasepool {
        if (!(size >= 1 && size <= 2048)) {
            fail(@"the size of a text is 1 to 2048 pixels");
            return NULL;
        }
        CTLineRef line = text_line(text, size, weight);
        if (!line) return NULL;
        bool colors = has_colors(line);
        CGRect ink = CGRectUnion(CTLineGetBoundsWithOptions(line, 0), CTLineGetBoundsWithOptions(line, kCTLineBoundsUseGlyphPathBounds));
        ink = CGRectIntegral(CGRectInset(ink, -1, -1));
        double advance = CTLineGetTypographicBounds(line, NULL, NULL, NULL);
        size_t w = (size_t)ink.size.width, h = (size_t)ink.size.height, wide = colors ? w * 4 : w;
        if (!(ink.size.width <= 16384 && ink.size.height <= 16384)) {
            CFRelease(line);
            fail(@"the text is too long");
            return NULL;
        }
        NSMutableData *pixels = [NSMutableData dataWithLength:wide * h];
        CGColorSpaceRef srgb = colors ? CGColorSpaceCreateWithName(kCGColorSpaceSRGB) : NULL;
        CGBitmapInfo layout = (CGBitmapInfo)(colors ? kCGImageAlphaPremultipliedLast : kCGImageAlphaOnly);
        CGContextRef context = CGBitmapContextCreate(pixels.mutableBytes, w, h, 8, wide, srgb, layout);
        CGColorSpaceRelease(srgb);
        if (!context) {
            CFRelease(line);
            fail(@"cannot allocate the picture of a text");
            return NULL;
        }
        CGContextSetTextPosition(context, -ink.origin.x, -ink.origin.y);
        CTLineDraw(line, context);
        CGContextRelease(context);
        CFRelease(line);
        g_text = pixels;
        g_text_wide = (int64_t)wide;
        g_text_high = (int64_t)h;
        return json(@{
            @"x" : @(ink.origin.x),
            @"y" : @(-CGRectGetMaxY(ink)),
            @"width" : @(w),
            @"height" : @(h),
            @"colors" : @(colors),
            @"advance" : @(advance),
        }, &answer);
    }
}

bool rn_atlas_write_text(int64_t x, int64_t y) {
    if (!g_text) return fail(@"no text was drawn");
    return rn_atlas_write(g_text.bytes, (int64_t)g_text.length, x, y, g_text_wide, g_text_high);
}

// ---- Addresses ----

// Other schemes can start a program.
static NSURL *web_address(const char *text) {
    NSString *string = @(text);
    NSURL *url = string ? [NSURL URLWithString:string] : nil;
    if (![@[ @"http", @"https", @"mailto" ] containsObject:url.scheme.lowercaseString ?: @""]) {
        fail(@"only http, https and mailto addresses open");
        return nil;
    }
    return url;
}

// ---- Secrets ----

static NSMutableDictionary *secret_item(const char *service, const char *account) {
    return [@{
        (id)kSecClass : (id)kSecClassGenericPassword,
        (id)kSecAttrService : @(service) ?: @"",
        (id)kSecAttrAccount : @(account) ?: @"",
    } mutableCopy];
}

static bool keychain_done(OSStatus status) {
    if (status == errSecSuccess) return true;
    NSString *reason = CFBridgingRelease(SecCopyErrorMessageString(status, NULL));
    return fail([NSString stringWithFormat:@"the keychain gave the error %d: %@", (int)status, reason]);
}

const char *rn_secret_read(const char *service, const char *account) {
    static NSData *kept;
    @autoreleasepool {
        os_unfair_lock_lock(&g_error_lock);
        g_error = @"";
        os_unfair_lock_unlock(&g_error_lock);
        kept = nil;
        NSMutableDictionary *item = secret_item(service, account);
        item[(id)kSecReturnData] = @YES;
        CFTypeRef found = NULL;
        OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)item, &found);
        if (status == errSecItemNotFound || !keychain_done(status)) return NULL;
        NSMutableData *bytes = [CFBridgingRelease(found) mutableCopy];
        [bytes appendBytes:"" length:1];
        kept = bytes;
        return kept.bytes;
    }
}

bool rn_secret_write(const char *service, const char *account, const char *secret) {
    @autoreleasepool {
        NSData *value = [NSData dataWithBytes:secret length:strlen(secret)];
        NSMutableDictionary *item = secret_item(service, account);
        OSStatus status = SecItemUpdate((__bridge CFDictionaryRef)item, (__bridge CFDictionaryRef)@{(id)kSecValueData : value});
        if (status == errSecItemNotFound) {
            item[(id)kSecValueData] = value;
            // The secret stays on this device, and no backup of it can be read on another one.
            item[(id)kSecAttrAccessible] = (id)kSecAttrAccessibleWhenUnlockedThisDeviceOnly;
            status = SecItemAdd((__bridge CFDictionaryRef)item, NULL);
        }
        return keychain_done(status);
    }
}

bool rn_secret_remove(const char *service, const char *account) {
    @autoreleasepool {
        OSStatus status = SecItemDelete((__bridge CFDictionaryRef)secret_item(service, account));
        return status == errSecItemNotFound || keychain_done(status);
    }
}

// ---- Files ----

bool rn_save(const char *path, const char *text) {
    @autoreleasepool {
        NSError *error = nil;
        NSString *file = @(path);
        if (!file.isAbsolutePath) return fail(@"the path of a saved file must be absolute");
        [NSFileManager.defaultManager createDirectoryAtPath:file.stringByDeletingLastPathComponent
                                withIntermediateDirectories:YES
                                                 attributes:nil
                                                      error:&error];
        NSData *data = [NSData dataWithBytes:text length:strlen(text)];
        if (!error && [data writeToFile:file options:NSDataWritingAtomic error:&error]) return true;
        return fail(error.localizedDescription ?: @"cannot write the file");
    }
}

// ---- Drawing with no window ----

static NSMutableData *g_pixels;
static size_t g_pixels_wide, g_pixels_high;

// Keeps an image of the GPU, whose pixels are b, g, r, a, for rn_pixels.
static void keep_pixels(const void *image, size_t w, size_t h) {
    NSMutableData *pixels = [NSMutableData dataWithBytes:image length:w * h * 4];
    uint8_t *p = pixels.mutableBytes;
    for (size_t i = 0; i < w * h * 4; i += 4) {
        uint8_t blue = p[i];
        p[i] = p[i + 2];
        p[i + 2] = blue;
    }
    g_pixels = pixels;
    g_pixels_wide = w;
    g_pixels_high = h;
}

bool rn_render(const uint8_t *quads, int64_t length, double width, double height, double scale,
               double r, double g, double b) {
    @autoreleasepool {
        if (!check_quads(quads, length) || !start_metal()) return false;
        double wide = round(width * scale), high = round(height * scale);
        if (!(scale > 0 && wide >= 1 && wide <= 16384 && high >= 1 && high <= 16384))
            return fail(@"an image is 1 to 16384 pixels wide and high");
        size_t w = (size_t)wide, h = (size_t)high;
        MTLTextureDescriptor *d =
            [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                               width:w
                                                              height:h
                                                           mipmapped:NO];
        d.usage = MTLTextureUsageRenderTarget;
        d.storageMode = MTLStorageModePrivate;
        id<MTLTexture> target = [g_device newTextureWithDescriptor:d];
        id<MTLBuffer> out = [g_device newBufferWithLength:w * h * 4 options:MTLResourceStorageModeShared];
        id<MTLBuffer> in = [g_device newBufferWithLength:MAX(frame_bytes((NSUInteger)length), 1)
                                                 options:MTLResourceStorageModeShared];
        if (!target || !out || !in) return fail(@"cannot allocate the image");
        fill_frame(in, quads, (NSUInteger)length);
        id<MTLCommandBuffer> commands = [g_queue commandBuffer];
        if (!draw_scene(commands, in, solids_at((NSUInteger)length), scale)) return false;
        encode(commands, target, in, (NSUInteger)length / sizeof(RNQuad),
               (View){{(float)width, (float)height}, (float)scale, 0}, MTLClearColorMake(r, g, b, 1));
        id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
        [blit copyFromTexture:target
                         sourceSlice:0
                         sourceLevel:0
                        sourceOrigin:MTLOriginMake(0, 0, 0)
                          sourceSize:MTLSizeMake(w, h, 1)
                            toBuffer:out
                   destinationOffset:0
              destinationBytesPerRow:w * 4
            destinationBytesPerImage:w * h * 4];
        [blit endEncoding];
        [commands commit];
        [commands waitUntilCompleted];
        if (commands.error) return fail(commands.error.localizedDescription);
        keep_pixels(out.contents, w, h);
        return true;
    }
}

uint64_t rn_pixels(void) { return (uint64_t)g_pixels.bytes; }
int64_t rn_pixels_length(void) { return (int64_t)g_pixels.length; }

bool rn_write_png(const char *path) {
    @autoreleasepool {
        if (!g_pixels) return fail(@"no image was drawn");
        CGColorSpaceRef srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGDataProviderRef data = CGDataProviderCreateWithCFData((__bridge CFDataRef)g_pixels);
        CGImageRef image = CGImageCreate(g_pixels_wide, g_pixels_high, 8, 32, g_pixels_wide * 4, srgb,
                                         (CGBitmapInfo)kCGImageAlphaNoneSkipLast, data, NULL, false,
                                         kCGRenderingIntentDefault);
        NSURL *url = [NSURL fileURLWithPath:@(path)];
        CGImageDestinationRef file =
            CGImageDestinationCreateWithURL((__bridge CFURLRef)url, CFSTR("public.png"), 1, NULL);
        bool ok = false;
        if (file && image) {
            CGImageDestinationAddImage(file, image, NULL);
            ok = CGImageDestinationFinalize(file);
        }
        if (file) CFRelease(file);
        CGImageRelease(image);
        CGDataProviderRelease(data);
        CGColorSpaceRelease(srgb);
        return ok || fail([@"cannot write " stringByAppendingString:@(path)]);
    }
}
