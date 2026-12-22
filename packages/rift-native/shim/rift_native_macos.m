// The macOS implementation of rift_native.h: AppKit, Metal, and CADisplayLink.
//
// AppKit keeps control of the main thread while the user resizes the window or has a menu
// open. So the event loop runs on a stack of its own. rn_frame switches to that stack, and
// the display link switches back when a frame is due, also from inside such a loop.
#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <os/lock.h>
#import <pthread.h>
#import <sys/mman.h>
#import "rift_native.h"

_Static_assert(sizeof(RNQuad) == 80, "paint.rift and the shader use this layout");
_Static_assert(sizeof(RNScene) == 224, "mesh.rift and the shader use this layout");
_Static_assert(sizeof(RNSolid) == 80, "mesh.rift and the shader use this layout");

enum { FRAMES_IN_FLIGHT = 3, MAX_SAMPLES = 100000 };
static const size_t LOOP_STACK = 8 << 20;
static const int64_t MAX_BYTES = 256 << 20;

// ---- Errors ----

static NSString *g_error = @"";

static bool fail(NSString *reason) {
    g_error = reason ?: @"unknown error";
    return false;
}

const char *rn_error(void) { return g_error.UTF8String; }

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
#error "rift-native supports arm64 and x86_64 on macOS"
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

__attribute__((used, noreturn)) void rn_loop(void) {
    for (;;) {
        @autoreleasepool {
            NSString *problem = nil;
            @try {
                NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny
                                                    untilDate:NSDate.distantFuture
                                                       inMode:NSDefaultRunLoopMode
                                                      dequeue:YES];
                if (event) [NSApp sendEvent:event];
            } @catch (NSException *exception) {
                problem = exception.reason ?: exception.name;
            }
            if (problem) {
                fail(problem);
                give_back(@"error");
            }
        }
    }
}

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

constant float GLYPH = 1, LINE = 2, PICTURE = 3;

vertex Vary quad_vertex(uint corner [[vertex_id]], uint id [[instance_id]],
                        const device Quad *quads [[buffer(0)]], constant View &view [[buffer(1)]]) {
    const device Quad &q = quads[id];
    float2 low = q.rect.xy, high = q.rect.xy + q.rect.zw;
    float grow = q.blur + 1 / view.scale;
    if (q.kind == GLYPH) grow = 0;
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
    d.storageMode = g_device.hasUnifiedMemory ? MTLStorageModeShared : MTLStorageModeManaged;
    g_picture = [g_device newTextureWithDescriptor:d];
    if (!g_nearest || !g_picture) return fail(@"cannot allocate the picture of a scene");
    [g_picture replaceRegion:MTLRegionMake2D(0, 0, 1, 1) mipmapLevel:0 withBytes:(uint8_t[4]){0} bytesPerRow:4];
    g_meshes = [NSMutableDictionary new];
    return true;
}

static bool start_metal(void) {
    if (g_pipeline) return true;
    g_device = MTLCreateSystemDefaultDevice();
    if (!g_device) return fail(@"this Mac has no Metal device");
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
        d.storageMode = g_device.hasUnifiedMemory ? MTLStorageModeShared : MTLStorageModeManaged;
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
        if ([g_device supportsFamily:MTLGPUFamilyApple1]) d.storageMode = MTLStorageModeMemoryless;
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

static NSMutableArray *g_events;
static CADisplayLink *g_link;
static bool g_closed;

// Records an event and makes a frame due.
static void add_event(NSArray *event) {
    [g_events addObject:event];
    g_link.paused = NO;
}

@interface RNView : NSView <NSTextInputClient>
@end

@interface RNWindowDelegate : NSObject <NSWindowDelegate>
@end

static NSWindow *g_window;
static RNView *g_view;
static CAMetalLayer *g_layer;
static RNWindowDelegate *g_delegate;

static NSNumber *modifiers(NSEvent *e) {
    NSEventModifierFlags f = e.modifierFlags;
    return @((f & NSEventModifierFlagShift ? 1 : 0) | (f & NSEventModifierFlagControl ? 2 : 0) |
             (f & NSEventModifierFlagOption ? 4 : 0) | (f & NSEventModifierFlagCommand ? 8 : 0));
}

// ---- Text input ----

// What rn_text_input described. Positions here count UTF-16 units, as AppKit does.
static bool g_input_on;
static NSString *g_input_text;
static NSRange g_input_selection;
static NSRect g_input_caret;
// The text that an input method composes, and where it starts.
static NSString *g_marked;
static NSUInteger g_marked_at;
static NSRange g_marked_selection;
static NSEvent *g_key;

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

static NSString *plain(id string) {
    return [string isKindOfClass:NSAttributedString.class] ? [string string] : string;
}

// An event with the range of the text that it replaces, or -1 for the selection.
static void add_text_event(NSArray *event, NSRange replaced) {
    bool given = replaced.location != NSNotFound && !g_marked;
    NSNumber *from = given ? @(points_of(g_input_text, replaced.location)) : @-1;
    NSNumber *to = given ? @(points_of(g_input_text, NSMaxRange(replaced))) : @-1;
    add_event([event arrayByAddingObjectsFromArray:@[ from, to ]]);
}

// ---- The pointer shape ----

static NSCursor *g_cursor;
static NSEvent *g_press; // the last press of the left button
static bool g_full_size;

// With a full size content view, puts the buttons of the window in the middle of the title bar
// that the app draws.
static void place_window_buttons(void) {
    if (!g_full_size) return;
    double x = 19;
    for (NSNumber *kind in @[ @(NSWindowCloseButton), @(NSWindowMiniaturizeButton), @(NSWindowZoomButton) ]) {
        NSButton *button = [g_window standardWindowButton:kind.unsignedIntegerValue];
        NSView *bar = button.superview;
        NSView *container = bar.superview;
        if (!container) return;
        NSRect frame = container.frame;
        frame.origin.y = NSMaxY(frame) - RN_TITLE_BAR;
        frame.size.height = RN_TITLE_BAR;
        if (!NSEqualRects(frame, container.frame)) container.frame = frame;
        [button setFrameOrigin:NSMakePoint(x, (RN_TITLE_BAR - button.frame.size.height) / 2)];
        x += 20;
    }
}

@implementation RNView
- (instancetype)initWithFrame:(NSRect)frame {
    if ((self = [super initWithFrame:frame])) {
        self.wantsLayer = YES;
        self.layerContentsRedrawPolicy = NSViewLayerContentsRedrawNever;
        [self addTrackingArea:[[NSTrackingArea alloc]
                                  initWithRect:NSZeroRect
                                       options:NSTrackingMouseMoved | NSTrackingMouseEnteredAndExited | NSTrackingCursorUpdate |
                                               NSTrackingActiveInKeyWindow | NSTrackingInVisibleRect
                                         owner:self
                                      userInfo:nil]];
    }
    return self;
}
- (CALayer *)makeBackingLayer {
    g_layer = [CAMetalLayer layer];
    g_layer.device = g_device;
    g_layer.pixelFormat = MTLPixelFormatBGRA8Unorm;
    g_layer.maximumDrawableCount = FRAMES_IN_FLIGHT;
    CGColorSpaceRef srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    g_layer.colorspace = srgb;
    CGColorSpaceRelease(srgb);
    return g_layer;
}
- (BOOL)isFlipped { return YES; }
- (BOOL)acceptsFirstResponder { return YES; }
// The app moves the window with rn_drag_window.
- (BOOL)mouseDownCanMoveWindow { return NO; }
- (void)viewDidChangeEffectiveAppearance {
    [super viewDidChangeEffectiveAppearance];
    NSAppearanceName name = [self.effectiveAppearance
        bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]];
    add_event(@[ @"dark", @([name isEqual:NSAppearanceNameDarkAqua]) ]);
}
- (void)fitLayer {
    double scale = self.window.backingScaleFactor ?: 1;
    g_layer.contentsScale = scale;
    g_layer.drawableSize = CGSizeMake(MAX(1, round(self.bounds.size.width * scale)),
                                      MAX(1, round(self.bounds.size.height * scale)));
    add_event(@[ @"resize" ]);
}
- (void)setFrameSize:(NSSize)size {
    [super setFrameSize:size];
    [self fitLayer];
    place_window_buttons();
}
- (void)viewDidChangeBackingProperties {
    [super viewDidChangeBackingProperties];
    [self fitLayer];
}
- (void)tick:(CADisplayLink *)link {
    (void)link;
    give_back(@"frame");
}
- (void)timeout:(NSTimer *)timer {
    (void)timer;
    give_back(@"timeout");
}
- (void)pointer:(NSString *)kind event:(NSEvent *)e {
    NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
    add_event(@[ kind, @(p.x), @(p.y), @(e.buttonNumber), @(e.clickCount), modifiers(e) ]);
}
- (void)moved:(NSEvent *)e {
    NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
    add_event(@[ @"move", @(p.x), @(p.y) ]);
}
- (void)mouseDown:(NSEvent *)e {
    g_press = e;
    [self pointer:@"down" event:e];
}
- (void)mouseUp:(NSEvent *)e { [self pointer:@"up" event:e]; }
- (void)rightMouseDown:(NSEvent *)e { [self pointer:@"down" event:e]; }
- (void)rightMouseUp:(NSEvent *)e { [self pointer:@"up" event:e]; }
- (void)otherMouseDown:(NSEvent *)e { [self pointer:@"down" event:e]; }
- (void)otherMouseUp:(NSEvent *)e { [self pointer:@"up" event:e]; }
- (void)mouseMoved:(NSEvent *)e { [self moved:e]; }
- (void)mouseDragged:(NSEvent *)e { [self moved:e]; }
- (void)rightMouseDragged:(NSEvent *)e { [self moved:e]; }
- (void)otherMouseDragged:(NSEvent *)e { [self moved:e]; }
- (void)mouseEntered:(NSEvent *)e { [self moved:e]; }
- (void)mouseExited:(NSEvent *)e {
    (void)e;
    add_event(@[ @"leave" ]);
}
- (void)scrollWheel:(NSEvent *)e {
    // A wheel with steps reports lines. 16 points is one line.
    double unit = e.hasPreciseScrollingDeltas ? 1 : 16;
    NSPoint p = [self convertPoint:e.locationInWindow fromView:nil];
    add_event(@[ @"scroll", @(p.x), @(p.y), @(e.scrollingDeltaX * unit), @(e.scrollingDeltaY * unit) ]);
}
- (void)key:(NSString *)kind event:(NSEvent *)e repeat:(BOOL)repeat {
    // With Control or Command the key is a shortcut, so its name counts and not what it types.
    bool shortcut = e.modifierFlags & (NSEventModifierFlagControl | NSEventModifierFlagCommand);
    NSString *text = shortcut ? e.charactersIgnoringModifiers : e.characters;
    add_event(@[ kind, @(e.keyCode), text ?: @"", modifiers(e), @(repeat) ]);
}
- (void)keyDown:(NSEvent *)e {
    // An input method gets the key first. It calls insertText, setMarkedText, or, for a key
    // that is not text, doCommandBySelector.
    bool shortcut = e.modifierFlags & (NSEventModifierFlagControl | NSEventModifierFlagCommand);
    if (g_input_on && (!shortcut || g_marked)) {
        g_key = e;
        [self interpretKeyEvents:@[ e ]];
        g_key = nil;
    } else {
        [self key:@"key_down" event:e repeat:e.isARepeat];
    }
}
- (void)doCommandBySelector:(SEL)selector {
    (void)selector;
    if (g_key) [self key:@"key_down" event:g_key repeat:g_key.isARepeat];
    g_key = nil;
}
- (void)insertText:(id)string replacementRange:(NSRange)range {
    if (!g_input_on) return;
    add_text_event(@[ @"text", plain(string) ], range);
    g_marked = nil;
}
- (void)setMarkedText:(id)string selectedRange:(NSRange)selected replacementRange:(NSRange)range {
    if (!g_input_on) return;
    NSString *text = plain(string);
    add_text_event(@[ @"compose", text, @(points_of(text, selected.location)), @(points_of(text, NSMaxRange(selected))) ], range);
    if (!g_marked) g_marked_at = range.location == NSNotFound ? g_input_selection.location : range.location;
    g_marked = text.length ? [text copy] : nil;
    g_marked_selection = selected;
}
- (void)unmarkText {
    if (g_marked) add_text_event(@[ @"text", g_marked ], NSMakeRange(NSNotFound, 0));
    g_marked = nil;
}
- (BOOL)hasMarkedText { return g_marked != nil; }
- (NSRange)markedRange {
    return g_marked ? NSMakeRange(g_marked_at, g_marked.length) : NSMakeRange(NSNotFound, 0);
}
- (NSRange)selectedRange {
    if (!g_input_on) return NSMakeRange(NSNotFound, 0);
    if (!g_marked) return g_input_selection;
    return NSMakeRange(g_marked_at + g_marked_selection.location, g_marked_selection.length);
}
- (NSAttributedString *)attributedSubstringForProposedRange:(NSRange)range actualRange:(NSRangePointer)actual {
    NSRange inside = NSIntersectionRange(range, NSMakeRange(0, g_input_text.length));
    if (!g_input_on || !inside.length) return nil;
    if (actual) *actual = inside;
    return [[NSAttributedString alloc] initWithString:[g_input_text substringWithRange:inside]];
}
- (NSRect)firstRectForCharacterRange:(NSRange)range actualRange:(NSRangePointer)actual {
    if (actual) *actual = range;
    return [self.window convertRectToScreen:[self convertRect:g_input_caret toView:nil]];
}
- (NSUInteger)characterIndexForPoint:(NSPoint)point {
    (void)point;
    return NSNotFound;
}
- (NSArray<NSAttributedStringKey> *)validAttributesForMarkedText { return @[]; }
- (void)cursorUpdate:(NSEvent *)e {
    (void)e;
    [g_cursor ?: NSCursor.arrowCursor set];
}
- (void)menuItemPicked:(NSMenuItem *)item { add_event(@[ @"menu", item.representedObject ]); }
- (void)keyUp:(NSEvent *)e { [self key:@"key_up" event:e repeat:NO]; }
- (void)flagsChanged:(NSEvent *)e { add_event(@[ @"modifiers", modifiers(e) ]); }
@end

@implementation RNWindowDelegate
- (void)windowWillClose:(NSNotification *)n {
    (void)n;
    g_closed = true;
    give_back(@"closed");
}
- (void)windowDidChangeOcclusionState:(NSNotification *)n {
    (void)n;
    if (g_frame_lost && (g_window.occlusionState & NSWindowOcclusionStateVisible)) add_event(@[ @"resize" ]);
}
- (void)windowDidExitFullScreen:(NSNotification *)n {
    (void)n;
    place_window_buttons();
}
- (void)windowDidBecomeKey:(NSNotification *)n {
    (void)n;
    place_window_buttons();
    add_event(@[ @"focus", @YES ]);
}
- (void)windowDidResignKey:(NSNotification *)n {
    (void)n;
    add_event(@[ @"focus", @NO ]);
}
@end

// The menu bar: the menu of the app, the menus of rn_set_menus, and the Window menu.
static NSMenu *menu_bar(NSString *title) {
    NSMenu *bar = [NSMenu new];
    NSMenuItem *item = [bar addItemWithTitle:@"" action:nil keyEquivalent:@""];
    NSMenu *app = [NSMenu new];
    [app addItemWithTitle:[@"Hide " stringByAppendingString:title] action:@selector(hide:) keyEquivalent:@"h"];
    [app addItem:NSMenuItem.separatorItem];
    // Closes the window, so that the app ends in its own order.
    [app addItemWithTitle:[@"Quit " stringByAppendingString:title]
                   action:@selector(performClose:)
            keyEquivalent:@"q"];
    item.submenu = app;
    NSMenu *window = [[NSMenu alloc] initWithTitle:@"Window"];
    [window addItemWithTitle:@"Minimize" action:@selector(performMiniaturize:) keyEquivalent:@"m"];
    [window addItemWithTitle:@"Zoom" action:@selector(performZoom:) keyEquivalent:@""];
    [window addItemWithTitle:@"Enter Full Screen" action:@selector(toggleFullScreen:) keyEquivalent:@"f"]
        .keyEquivalentModifierMask = NSEventModifierFlagCommand | NSEventModifierFlagControl;
    [bar addItemWithTitle:@"Window" action:nil keyEquivalent:@""].submenu = window;
    return bar;
}

// Sets a shortcut such as Command+Shift+z.
static bool set_shortcut(NSMenuItem *item, NSString *shortcut) {
    NSDictionary<NSString *, NSNumber *> *names = @{
        @"Command" : @(NSEventModifierFlagCommand), @"Control" : @(NSEventModifierFlagControl),
        @"Option" : @(NSEventModifierFlagOption), @"Shift" : @(NSEventModifierFlagShift),
    };
    NSArray<NSString *> *parts = [shortcut componentsSeparatedByString:@"+"];
    NSEventModifierFlags flags = 0;
    for (NSUInteger i = 0; i + 1 < parts.count; i++) {
        if (!names[parts[i]]) return false;
        flags |= names[parts[i]].unsignedIntegerValue;
    }
    NSString *key = parts.lastObject;
    if ([key isEqual:@"Backspace"]) key = @"\b";
    if (key.length != 1) return false;
    item.keyEquivalent = key;
    item.keyEquivalentModifierMask = flags;
    return true;
}

static NSMenu *menu_of(NSDictionary *described) {
    NSMenu *menu = [[NSMenu alloc] initWithTitle:described[@"title"]];
    menu.autoenablesItems = NO;
    for (NSDictionary *entry in described[@"items"]) {
        if (!entry[@"id"]) {
            [menu addItem:NSMenuItem.separatorItem];
            continue;
        }
        NSMenuItem *item = [menu addItemWithTitle:entry[@"title"] action:@selector(menuItemPicked:) keyEquivalent:@""];
        item.target = g_view;
        item.representedObject = entry[@"id"];
        item.enabled = [entry[@"enabled"] boolValue];
        item.state = [entry[@"checked"] boolValue] ? NSControlStateValueOn : NSControlStateValueOff;
        NSString *shortcut = entry[@"shortcut"];
        if (shortcut.length && !set_shortcut(item, shortcut)) {
            fail([@"unknown shortcut " stringByAppendingString:shortcut]);
            return nil;
        }
    }
    return menu;
}

bool rn_set_menus(const char *text) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (!g_window) return fail(@"no window is open");
        NSError *error = nil;
        NSArray *menus = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:text length:strlen(text)]
                                                         options:0
                                                           error:&error];
        if (![menus isKindOfClass:NSArray.class]) return fail(@"the menus are not a JSON list");
        NSMenu *bar = menu_bar(g_window.title);
        for (NSDictionary *described in menus) {
            NSMenu *menu = menu_of(described);
            if (!menu) return false;
            NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:menu.title action:nil keyEquivalent:@""];
            item.submenu = menu;
            [bar insertItem:item atIndex:bar.numberOfItems - 1];
        }
        NSApp.mainMenu = bar;
        return true;
    }
}

bool rn_text_input(const char *text, int64_t start, int64_t end, double x, double y, double width, double height) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (!g_window) return fail(@"no window is open");
        g_input_on = true;
        g_input_text = @(text) ?: @"";
        NSUInteger from = units_of(g_input_text, MIN(start, end));
        g_input_selection = NSMakeRange(from, units_of(g_input_text, MAX(start, end)) - from);
        g_input_caret = NSMakeRect(x, y, width, height);
        [g_view.inputContext invalidateCharacterCoordinates];
        return true;
    }
}

bool rn_text_input_end(void) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        g_input_on = false;
        if (g_marked) [g_view.inputContext discardMarkedText];
        g_marked = nil;
        g_input_text = nil;
        return true;
    }
}

const char *rn_clipboard_read(void) {
    static NSData *kept;
    @autoreleasepool {
        if (!on_main_thread()) return NULL;
        NSString *text = [NSPasteboard.generalPasteboard stringForType:NSPasteboardTypeString];
        if (!text) return NULL;
        NSMutableData *bytes = [[text dataUsingEncoding:NSUTF8StringEncoding allowLossyConversion:YES] mutableCopy];
        [bytes appendBytes:"" length:1];
        kept = bytes;
        return kept.bytes;
    }
}

bool rn_clipboard_write(const char *text) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        [board clearContents];
        return [board setString:@(text) ?: @"" forType:NSPasteboardTypeString] || fail(@"cannot write the clipboard");
    }
}

bool rn_drag_window(void) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (!g_window) return fail(@"no window is open");
        if (!g_press) return true;
        // As in other apps, a double click on the title bar zooms.
        if (g_press.clickCount == 2) [g_window performZoom:nil];
        else if (NSEvent.pressedMouseButtons & 1) [g_window performWindowDragWithEvent:g_press];
        return true;
    }
}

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

bool rn_cursor(int64_t shape) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        NSArray<NSCursor *> *shapes = @[
            NSCursor.arrowCursor, NSCursor.IBeamCursor, NSCursor.pointingHandCursor,
            NSCursor.resizeLeftRightCursor, NSCursor.resizeUpDownCursor,
        ];
        if (shape < 0 || shape >= (int64_t)shapes.count) return fail(@"unknown pointer shape");
        g_cursor = shapes[(NSUInteger)shape];
        NSPoint at = [g_view convertPoint:g_window.mouseLocationOutsideOfEventStream fromView:nil];
        if (g_window.isKeyWindow && NSPointInRect(at, g_view.bounds)) [g_cursor set];
        return true;
    }
}

bool rn_open(const char *title, double width, double height, int64_t flags) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (g_window) return fail(@"the window is open already");
        if (!(width >= 1 && width <= 16384 && height >= 1 && height <= 16384))
            return fail(@"the size of a window is 1 to 16384 points");
        if (flags & ~(int64_t)RN_FULL_SIZE_CONTENT) return fail(@"unknown window flag");
        if (!start_metal() || !start_loop_stack()) return false;

        NSString *name = @(title);
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        NSApp.mainMenu = menu_bar(name);
        g_events = [NSMutableArray new];
        g_full_size = flags & RN_FULL_SIZE_CONTENT;
        g_closed = false;
        reset_samples();

        NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                                  NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable;
        if (flags & RN_FULL_SIZE_CONTENT) style |= NSWindowStyleMaskFullSizeContentView;
        g_window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, width, height)
                                               styleMask:style
                                                 backing:NSBackingStoreBuffered
                                                   defer:NO];
        g_window.releasedWhenClosed = NO;
        g_window.title = name;
        if (flags & RN_FULL_SIZE_CONTENT) {
            g_window.titlebarAppearsTransparent = YES;
            g_window.titleVisibility = NSWindowTitleHidden;
        }
        g_delegate = [RNWindowDelegate new];
        g_window.delegate = g_delegate;
        g_view = [[RNView alloc] initWithFrame:NSMakeRect(0, 0, width, height)];
        g_window.contentView = g_view;
        [g_window makeFirstResponder:g_view];
        [g_view fitLayer];
        [g_view viewDidChangeEffectiveAppearance];
        g_link = [g_view displayLinkWithTarget:g_view selector:@selector(tick:)];
        [g_link addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
        [g_window center];
        static bool launched;
        if (!launched) [NSApp finishLaunching];
        launched = true;
        place_window_buttons();
        [g_window makeKeyAndOrderFront:nil];
        [NSApp activate];
        return true;
    }
}

void rn_close(void) {
    @autoreleasepool {
        if (!g_window) return;
        [g_link invalidate];
        g_link = nil;
        g_window.delegate = nil;
        [g_window close];
        g_window = nil;
        g_view = nil;
        g_layer = nil;
        g_delegate = nil;
        g_input_on = false;
        g_input_text = nil;
        g_marked = nil;
        g_cursor = nil;
        g_press = nil;
    }
}

// The autorelease pools of a thread end in the reverse order of their start, and the event
// loop keeps pools open while the app draws. So no pool may be open here across rn_switch.
static bool begin_wait(bool animate, double timeout_ms, NSTimer *__strong *timer) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (!g_window) return fail(@"no window is open");
        if (timeout_ms > 0) {
            *timer = [NSTimer timerWithTimeInterval:timeout_ms / 1000
                                             target:g_view
                                           selector:@selector(timeout:)
                                           userInfo:nil
                                            repeats:NO];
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
        NSSize size = g_view.bounds.size;
        return json(@{
            @"reason" : g_reason,
            @"time" : @(g_link.targetTimestamp),
            @"width" : @(size.width),
            @"height" : @(size.height),
            @"scale" : @(g_layer.contentsScale),
            @"events" : events,
        }, &text);
    }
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
        if (!g_window) return fail(@"no window is open");
        double wait_start = CACurrentMediaTime();
        dispatch_semaphore_wait(g_free_buffers, DISPATCH_TIME_FOREVER);
        // With transactions, the new content and the new window size show together.
        g_layer.presentsWithTransaction = g_view.inLiveResize;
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

        View view = {{(float)g_view.bounds.size.width, (float)g_view.bounds.size.height},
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
        [drawable addPresentedHandler:^(id<MTLDrawable> shown) {
            if (shown.presentedTime <= 0) return;
            os_unfair_lock_lock(&g_samples_lock);
            if (g_last_shown > 0) sample(g_interval, shown.presentedTime - g_last_shown);
            g_last_shown = shown.presentedTime;
            os_unfair_lock_unlock(&g_samples_lock);
        }];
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

// ---- Drawing with no window ----

static NSMutableData *g_pixels;
static size_t g_pixels_wide, g_pixels_high;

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
        NSMutableData *pixels = [NSMutableData dataWithBytes:out.contents length:w * h * 4];
        uint8_t *p = pixels.mutableBytes;
        for (size_t i = 0; i < w * h * 4; i += 4) {
            uint8_t blue = p[i];
            p[i] = p[i + 2];
            p[i + 2] = blue;
        }
        g_pixels = pixels;
        g_pixels_wide = w;
        g_pixels_high = h;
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
