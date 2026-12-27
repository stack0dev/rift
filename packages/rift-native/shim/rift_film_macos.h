// Implements rift_film.h with Metal and AVFoundation. rift_native_macos.m includes it after
// rift_native_apple.h, whose device, queue, picture, and pixels it uses.
#pragma once
#import <AVFoundation/AVFoundation.h>
#import <Accelerate/Accelerate.h>
#import <CommonCrypto/CommonDigest.h>
#import <CoreVideo/CoreVideo.h>
#import <MetalPerformanceShaders/MetalPerformanceShaders.h>
#import <dlfcn.h>
#import <mach-o/loader.h>
#import "film_shader.h"
#import "rift_film.h"

enum { FILM_MOST_STEPS = 256, FILM_GLOWS = 7, FILM_RATE = 48000, FILM_MOST_GROUPS = 64, FILM_MOST_SPARKS = 1000000, FILM_MOST_DEPTH = 16, FILM_TILE = 16, FILM_MOST_PATHS = 1 << 23, FILM_SHARED = 1 << 22, FILM_MOST_SMOKES = 64 };

typedef struct {
    uint32_t number, count, lamps, solids;
    float jitter[2];
    uint32_t top, glass; // the first row that a part of a pass traces, and whether a solid is of glass
    uint32_t smokes, unused;
} FilmPass;

// The smoke of a step for the GPU: the rows go from the world to the box or the ball.
typedef struct {
    simd_float4 to[3], center, color, light, drift; // center has the size of the swirls too
    float round, gaps, soft, unused;
} FilmSmoke;

@interface FilmShape : NSObject
@property id<MTLBuffer> corners; // small shapes share one
@property NSUInteger offset, length; // of its rows there, in bytes
@property NSUInteger each; // the rows of a hair, or 0 for triangles
@property id<MTLAccelerationStructure> tree; // nil until a solid needs it
@property NSData *content; // a hash of the numbers
@property simd_float3 low, high; // the corners of the box around it, once it has a tree
@property NSUInteger parts, forms, bones; // of a model: its RF_PART_ bits, its forms, and the bones that a pose needs
@property FilmShape *model; // of a pose, whose corners are worked out when a frame draws it
@property NSData *pose;
@end
@implementation FilmShape
@end

// The picture of a time of a video, and the reader that has the ones after it.
@interface FilmView : NSObject
@property id<MTLTexture> texture;
@property AVAssetReader *reader;
@property AVAssetReaderTrackOutput *output;
@property double shown, next_at; // the times of the picture in the texture and of the one after it
@property CMSampleBufferRef next; // owned
@property double used; // the time that the frame asks for, or NAN
@end
@implementation FilmView
- (void)dealloc {
    if (_next) CFRelease(_next);
}
@end

// A picture, which has one view, or a video. A frame can show a video at more than one time.
@interface FilmMedia : NSObject
@property AVURLAsset *video;
@property NSMutableArray<FilmView *> *views;
@property uint32_t turns; // quarter turns to the right
@property NSData *content; // a hash of the file
@end
@implementation FilmMedia
@end

// A frame that waits for rn_film_draw_held.
@interface FilmHeld : NSObject
@property NSData *look;
@property NSMutableArray *steps;
@end
@implementation FilmHeld
@end

// One step that waits for rn_film_end.
@interface FilmStep : NSObject
@property NSData *step, *flats, *solids, *lamps, *smokes;
@end
@implementation FilmStep
@end

static id<MTLRenderPipelineState> g_film_mesh, g_film_box, g_film_world, g_film_glass, g_film_back, g_film_last;
static id<MTLRenderPipelineState> g_film_stroke, g_film_sparks, g_film_group, g_film_none;
static id<MTLDepthStencilState> g_film_free, g_film_once, g_film_again;
static id<MTLLibrary> g_film_library;
static NSMutableDictionary<NSNumber *, id<MTLComputePipelineState>> *g_film_traces; // by what the solids need
static id<MTLComputePipelineState> g_film_smooth, g_film_smooth_glass, g_film_add, g_film_down, g_film_up;
static NSMutableDictionary<NSNumber *, FilmShape *> *g_film_shapes;
static NSMutableDictionary<NSNumber *, FilmMedia *> *g_film_media;
static int64_t g_film_last_id;
static NSMutableArray<FilmShape *> *g_film_posed; // the poses that have their corners now
static CGSize g_film_media_size;
static double g_film_media_seconds, g_film_media_rate;
static RFLook g_film_look;
static NSMutableArray<FilmStep *> *g_film_steps;

// The textures of one frame size.
static NSUInteger g_film_wide, g_film_high;
static id<MTLTexture> g_film_samples, g_film_marks, g_film_step, g_film_sum, g_film_picture;
static id<MTLTexture> g_film_light[2], g_film_guide, g_film_paint, g_film_spread;
// For glass: the part of the light that comes from the layers behind, where that light comes from, and
// a copy of those layers.
static id<MTLTexture> g_film_tint[2], g_film_bend[2], g_film_behind;
static id<MTLTexture> g_film_cover; // how many samples of a pixel met smoke first, less those that met hair
static bool g_film_has_glass; // of the frame
static id<MTLTexture> g_film_glows[FILM_GLOWS];
static NSMutableArray<id<MTLTexture>> *g_film_groups; // one for each group and mask of a step

static NSMutableArray<FilmHeld *> *g_film_held;
static CC_SHA256_CTX g_film_key; // of the held frames

static NSMutableData *g_film_sound;

static NSData *hash_of(NSData *bytes) {
    NSMutableData *out = [NSMutableData dataWithLength:CC_SHA256_DIGEST_LENGTH];
    __block CC_SHA256_CTX state;
    CC_SHA256_Init(&state);
    // A length of CommonCrypto has 32 bits.
    [bytes enumerateByteRangesUsingBlock:^(const void *part, NSRange range, BOOL *stop) {
        (void)stop;
        for (NSUInteger at = 0; at < range.length; at += 1 << 30)
            CC_SHA256_Update(&state, (const uint8_t *)part + at, (CC_LONG)MIN(range.length - at, (NSUInteger)1 << 30));
    }];
    CC_SHA256_Final(out.mutableBytes, &state);
    return out;
}

static id<MTLRenderPipelineState> film_pipeline(id<MTLLibrary> library, NSString *vertex, NSString *fragment, NSUInteger samples,
                                                MTLPixelFormat format, NSError **error) {
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:vertex];
    if (fragment) d.fragmentFunction = [library newFunctionWithName:fragment];
    d.rasterSampleCount = samples;
    MTLRenderPipelineColorAttachmentDescriptor *c = d.colorAttachments[0];
    c.pixelFormat = format;
    c.blendingEnabled = samples > 1;
    if (samples > 1) d.stencilAttachmentPixelFormat = MTLPixelFormatStencil8;
    if (!fragment) c.writeMask = MTLColorWriteMaskNone;
    c.sourceRGBBlendFactor = c.sourceAlphaBlendFactor = MTLBlendFactorOne;
    c.destinationRGBBlendFactor = c.destinationAlphaBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
    return [g_device newRenderPipelineStateWithDescriptor:d error:error];
}

static id<MTLDepthStencilState> film_marks(MTLCompareFunction compare, MTLStencilOperation pass) {
    MTLDepthStencilDescriptor *d = [MTLDepthStencilDescriptor new];
    MTLStencilDescriptor *side = [MTLStencilDescriptor new];
    side.stencilCompareFunction = compare;
    side.depthStencilPassOperation = pass;
    d.frontFaceStencil = d.backFaceStencil = side;
    return [g_device newDepthStencilStateWithDescriptor:d];
}

static bool start_film(void) {
    if (g_film_last) return true;
    if (!start_metal()) return false;
    if (!g_device.supportsRaytracing) return fail(@"this Mac cannot trace rays");
    NSError *error = nil;
    MTLCompileOptions *options = [MTLCompileOptions new];
    options.languageVersion = MTLLanguageVersion3_1;
    id<MTLLibrary> library = [g_device newLibraryWithSource:FILM_SHADER options:options error:&error];
    if (!library) return fail(error.localizedDescription);
    id<MTLComputePipelineState> (^kernel)(NSString *) = ^(NSString *name) {
        NSError *problem = nil;
        id<MTLComputePipelineState> made = [g_device newComputePipelineStateWithFunction:[library newFunctionWithName:name] error:&problem];
        if (!made) fail(problem.localizedDescription);
        return made;
    };
    g_film_mesh = film_pipeline(library, @"mesh_vertex", @"mesh_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_box = film_pipeline(library, @"box_vertex", @"box_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_world = film_pipeline(library, @"whole_vertex", @"world_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_glass = film_pipeline(library, @"whole_vertex", @"glass_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_back = film_pipeline(library, @"whole_vertex", @"back_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_stroke = film_pipeline(library, @"stroke_vertex", @"stroke_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_sparks = film_pipeline(library, @"spark_vertex", @"spark_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_group = film_pipeline(library, @"group_vertex", @"group_fragment", 4, MTLPixelFormatRGBA16Float, &error);
    g_film_none = film_pipeline(library, @"whole_vertex", nil, 4, MTLPixelFormatRGBA16Float, &error);
    // The parts of a stroke lie over each other. Each sample takes its colour once.
    g_film_free = film_marks(MTLCompareFunctionAlways, MTLStencilOperationKeep);
    g_film_once = film_marks(MTLCompareFunctionNotEqual, MTLStencilOperationReplace);
    g_film_again = film_marks(MTLCompareFunctionAlways, MTLStencilOperationZero);
    id<MTLRenderPipelineState> last = film_pipeline(library, @"whole_vertex", @"film_fragment", 1, MTLPixelFormatBGRA8Unorm, &error);
    if (!g_film_mesh || !g_film_box || !g_film_world || !g_film_glass || !g_film_back || !g_film_stroke || !g_film_sparks || !g_film_group || !g_film_none || !last) return fail(error.localizedDescription);
    g_film_library = library;
    g_film_traces = [NSMutableDictionary dictionary];
    g_film_smooth = kernel(@"smooth_light");
    g_film_smooth_glass = kernel(@"smooth_glass");
    g_film_add = kernel(@"add_step");
    g_film_down = kernel(@"glow_down");
    g_film_up = kernel(@"glow_up");
    if (!g_film_smooth || !g_film_smooth_glass || !g_film_add || !g_film_down || !g_film_up) return false;
    g_film_shapes = [NSMutableDictionary dictionary];
    g_film_media = [NSMutableDictionary dictionary];
    g_film_groups = [NSMutableArray array];
    g_film_last = last;
    return true;
}

static id<MTLTexture> film_texture(MTLPixelFormat format, NSUInteger wide, NSUInteger high, NSUInteger samples, MTLTextureUsage usage) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor new];
    d.textureType = samples > 1 ? MTLTextureType2DMultisample : MTLTextureType2D;
    d.pixelFormat = format;
    d.width = wide;
    d.height = high;
    d.sampleCount = samples;
    d.usage = usage;
    d.storageMode = MTLStorageModePrivate;
    return [g_device newTextureWithDescriptor:d];
}

static bool size_film(NSUInteger wide, NSUInteger high) {
    if (g_film_wide == wide && g_film_high == high) return true;
    MTLTextureUsage both = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
    g_film_wide = 0;
    g_film_samples = film_texture(MTLPixelFormatRGBA16Float, wide, high, 4, MTLTextureUsageRenderTarget);
    g_film_marks = film_texture(MTLPixelFormatStencil8, wide, high, 4, MTLTextureUsageRenderTarget);
    [g_film_groups removeAllObjects];
    g_film_behind = g_film_cover = nil;
    g_film_step = film_texture(MTLPixelFormatRGBA16Float, wide, high, 1, MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead);
    g_film_sum = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_picture = film_texture(MTLPixelFormatBGRA8Unorm, wide, high, 1, MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead);
    g_film_light[0] = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_light[1] = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_guide = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_paint = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_spread = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    bool made = g_film_samples && g_film_marks && g_film_step && g_film_sum && g_film_picture && g_film_light[0] && g_film_light[1] && g_film_guide && g_film_paint && g_film_spread;
    for (NSUInteger i = 0; i < FILM_GLOWS; i++) {
        g_film_glows[i] = film_texture(MTLPixelFormatRGBA16Float, MAX(wide >> (i + 1), 1), MAX(high >> (i + 1), 1), 1, both);
        made = made && g_film_glows[i];
    }
    if (!made) return fail(@"cannot allocate the frame of the film");
    g_film_wide = wide;
    g_film_high = high;
    return true;
}

// Makes the textures for glass when the first frame of this size has some.
static bool size_glass(void) {
    if (g_film_behind) return true;
    MTLTextureUsage both = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
    bool made = true;
    for (int i = 0; i < 2; i++) {
        g_film_tint[i] = film_texture(MTLPixelFormatRGBA32Float, g_film_wide, g_film_high, 1, both);
        g_film_bend[i] = film_texture(MTLPixelFormatRGBA32Float, g_film_wide, g_film_high, 1, both);
        made = made && g_film_tint[i] && g_film_bend[i];
    }
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA16Float
                                                                                 width:g_film_wide
                                                                                height:g_film_high
                                                                             mipmapped:YES];
    d.usage = MTLTextureUsageShaderRead;
    d.storageMode = MTLStorageModePrivate;
    id<MTLTexture> behind = [g_device newTextureWithDescriptor:d];
    if (!made || !behind) return fail(@"cannot allocate the textures for glass");
    g_film_behind = behind;
    return true;
}

// --- Shapes and media ---

// Puts the rows of a shape in a buffer. The system takes long to make one, and a film can have hundreds
// of new paths in each frame, so small shapes go into one buffer after the other. A shared buffer goes
// when all of its shapes have gone.
static bool place_shape(FilmShape *shape, const uint8_t *points, NSUInteger length) {
    static id<MTLBuffer> shared;
    static NSUInteger used;
    shape.length = length;
    if (length > FILM_SHARED / 16) {
        shape.corners = [g_device newBufferWithBytes:points length:length options:MTLResourceStorageModeShared];
        return shape.corners != nil;
    }
    if (!shared || used + length > shared.length) {
        shared = [g_device newBufferWithLength:FILM_SHARED options:MTLResourceStorageModeShared];
        used = 0;
    }
    if (!shared) return false;
    memcpy((uint8_t *)shared.contents + used, points, length);
    shape.corners = shared;
    shape.offset = used;
    // The GPU reads a buffer from a multiple of 256 bytes.
    used += (length + 255) / 256 * 256;
    return true;
}

static int64_t keep_shape(const uint8_t *points, int64_t length, NSUInteger each) {
    @autoreleasepool {
        if (!start_film()) return 0;
        FilmShape *shape = [FilmShape new];
        shape.each = each;
        // A layer holds the number as a float.
        if (g_film_last_id == 1 << 24 || !place_shape(shape, points, (NSUInteger)length)) {
            fail(@"cannot allocate the shape");
            return 0;
        }
        shape.content = hash_of([NSData dataWithBytesNoCopy:(void *)points length:(NSUInteger)length freeWhenDone:NO]);
        if (each) {
            NSMutableData *all = [shape.content mutableCopy];
            [all appendBytes:&each length:sizeof each];
            shape.content = hash_of(all);
        }
        g_film_shapes[@(++g_film_last_id)] = shape;
        return g_film_last_id;
    }
}

int64_t rn_film_mesh(const uint8_t *points, int64_t length) {
    if (length < 24 || length > MAX_BYTES || length % 24 != 0 || !points) {
        fail(@"a shape has rows of 6 numbers, and is at most 256 MB");
        return 0;
    }
    return keep_shape(points, length, 0);
}

int64_t rn_film_hairs(const uint8_t *points, int64_t length, int64_t each) {
    if (each < 4 || each > 64 || length < 16 * each || length > MAX_BYTES || length % (16 * each) != 0 || !points) {
        fail(@"a hair has 4 to 64 rows of 4 numbers, and all hairs of a shape at most 256 MB");
        return 0;
    }
    return keep_shape(points, length, (NSUInteger)each);
}

int64_t rn_film_model(const uint8_t *points, int64_t length, int64_t corners, int64_t parts, int64_t forms) {
    int64_t each = 24 + (parts & RF_PART_MAPS ? 24 : 0) + (parts & RF_PART_BONES ? 32 : 0) + 24 * forms;
    if (!points || corners < 3 || corners % 3 != 0 || forms < 0 || forms > 512 || parts < 0 || parts > 3 || length > MAX_BYTES || corners > MAX_BYTES || length != corners * each) {
        fail(@"a model has three corners for each triangle, with all of their parts, and is at most 256 MB");
        return 0;
    }
    float most = -1;
    if (parts & RF_PART_BONES) {
        const float *bone = (const float *)(points + corners * (parts & RF_PART_MAPS ? 48 : 24));
        for (int64_t i = 0; i < corners; i++)
            for (int k = 0; k < 4; k++) {
                float number = bone[i * 8 + k];
                if (!(number >= 0 && number < 65536)) {
                    fail(@"a corner of a model has a bone that does not exist");
                    return 0;
                }
                most = MAX(most, number);
            }
    }
    int64_t id = keep_shape(points, length, 0);
    FilmShape *shape = g_film_shapes[@(id)];
    if (!shape) return 0;
    shape.length = (NSUInteger)corners * 24; // the rows, after which the other parts come
    shape.parts = (NSUInteger)parts;
    shape.forms = (NSUInteger)forms;
    shape.bones = (NSUInteger)(most + 1);
    NSMutableData *all = [shape.content mutableCopy];
    [all appendBytes:&parts length:sizeof parts];
    [all appendBytes:&forms length:sizeof forms];
    shape.content = hash_of(all);
    return id;
}

int64_t rn_film_pose(int64_t model, const uint8_t *numbers, int64_t length) {
    @autoreleasepool {
        FilmShape *shape = g_film_shapes[@(model)];
        NSUInteger forms = shape.forms * 4;
        if (!shape || shape.model || !numbers || length < (int64_t)(shape.bones * 48 + forms) || ((NSUInteger)length - forms) % 48 != 0 || g_film_last_id == 1 << 24) {
            fail(@"a pose has 12 numbers for each bone of its model, and one for each form");
            return 0;
        }
        FilmShape *posed = [FilmShape new];
        posed.model = shape;
        posed.pose = [NSData dataWithBytes:numbers length:(NSUInteger)length];
        posed.length = shape.length;
        NSMutableData *all = [shape.content mutableCopy];
        [all appendData:posed.pose];
        posed.content = hash_of(all);
        g_film_shapes[@(++g_film_last_id)] = posed;
        return g_film_last_id;
    }
}

// The rows, the parts, or the forms of a model.
static const float *model_part(FilmShape *model, NSUInteger parts) {
    NSUInteger each = 24 + (parts > 0 && model.parts & RF_PART_MAPS ? 24 : 0) + (parts > 1 && model.parts & RF_PART_BONES ? 32 : 0);
    return (const float *)((const uint8_t *)model.corners.contents + model.offset + (parts == 0 ? 0 : model.length / 24 * each));
}

// Works out where the corners of a pose are.
static bool pose_shape(FilmShape *shape) {
    FilmShape *model = shape.model;
    NSUInteger corners = model.length / 24, forms = model.forms;
    const float *rows = model_part(model, 0), *bone = model_part(model, 1), *form = model_part(model, 2);
    const float *place = shape.pose.bytes, *much = place + (shape.pose.length / 4 - forms);
    bool has_bones = model.parts & RF_PART_BONES;
    id<MTLBuffer> made = [g_device newBufferWithLength:model.length options:MTLResourceStorageModeShared];
    float *out = made.contents;
    if (!out) return fail(@"cannot allocate a pose");
    const NSUInteger part = 4096;
    dispatch_apply((corners + part - 1) / part, DISPATCH_APPLY_AUTO, ^(size_t number) {
        for (NSUInteger i = number * part; i < MIN(corners, (number + 1) * part); i++) {
            const float *row = rows + i * 6;
            simd_float3 at = simd_make_float3(row[0], row[1], row[2]), normal = simd_make_float3(row[3], row[4], row[5]);
            for (NSUInteger k = 0; k < forms; k++) {
                if (much[k] == 0) continue;
                const float *moved = form + (k * corners + i) * 6;
                at += much[k] * simd_make_float3(moved[0], moved[1], moved[2]);
                normal += much[k] * simd_make_float3(moved[3], moved[4], moved[5]);
            }
            if (has_bones) {
                const float *b = bone + i * 8;
                simd_float4 x = 0, y = 0, z = 0;
                for (int k = 0; k < 4; k++) {
                    if (b[4 + k] == 0) continue;
                    const float *m = place + (NSUInteger)b[k] * 12;
                    x += b[4 + k] * simd_make_float4(m[0], m[1], m[2], m[3]);
                    y += b[4 + k] * simd_make_float4(m[4], m[5], m[6], m[7]);
                    z += b[4 + k] * simd_make_float4(m[8], m[9], m[10], m[11]);
                }
                simd_float4 p = simd_make_float4(at, 1);
                at = simd_make_float3(simd_dot(x, p), simd_dot(y, p), simd_dot(z, p));
                // Normals turn with the transpose of the inverse, which the cross products of the rows give.
                simd_float3 side = simd_cross(y.xyz, z.xyz);
                float sign = simd_dot(x.xyz, side) < 0 ? -1 : 1;
                normal = sign * simd_make_float3(simd_dot(side, normal), simd_dot(simd_cross(z.xyz, x.xyz), normal), simd_dot(simd_cross(x.xyz, y.xyz), normal));
            }
            float length = simd_length(normal);
            if (length > 0) normal /= length;
            float *to = out + i * 6;
            to[0] = at.x, to[1] = at.y, to[2] = at.z, to[3] = normal.x, to[4] = normal.y, to[5] = normal.z;
        }
    });
    shape.corners = made;
    if (!g_film_posed) g_film_posed = [NSMutableArray array];
    [g_film_posed addObject:shape];
    return true;
}

// Lets go of the corners of the poses of a frame. Each step of a frame has another pose.
static void drop_poses(void) {
    for (FilmShape *shape in g_film_posed) {
        shape.corners = nil;
        shape.tree = nil;
    }
    [g_film_posed removeAllObjects];
}

void rn_film_forget(void) {
    if (!g_film_steps && g_film_held.count == 0) [g_film_shapes removeAllObjects];
}

static id<MTLTexture> media_texture(NSUInteger wide, NSUInteger high, bool plain) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:plain ? MTLPixelFormatBGRA8Unorm : MTLPixelFormatBGRA8Unorm_sRGB width:wide height:high mipmapped:YES];
    d.usage = MTLTextureUsageShaderRead;
    d.storageMode = cpu_storage();
    return [g_device newTextureWithDescriptor:d];
}

static bool fill_media(id<MTLTexture> texture, const void *pixels, NSUInteger row) {
    [texture replaceRegion:MTLRegionMake2D(0, 0, texture.width, texture.height) mipmapLevel:0 withBytes:pixels bytesPerRow:row];
    id<MTLCommandBuffer> commands = [g_queue commandBuffer];
    id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
    if (texture.mipmapLevelCount > 1) [blit generateMipmapsForTexture:texture];
    [blit endEncoding];
    [commands commit];
    [commands waitUntilCompleted];
    return !commands.error || fail(commands.error.localizedDescription);
}

// Waits for a call that gives its result later. The films of a program are made on its main thread.
static void wait_for(void (^start)(dispatch_block_t done)) {
    dispatch_semaphore_t ended = dispatch_semaphore_create(0);
    start(^{ dispatch_semaphore_signal(ended); });
    dispatch_semaphore_wait(ended, DISPATCH_TIME_FOREVER);
}

static AVAssetTrack *first_track(AVURLAsset *asset, AVMediaType type) {
    __block AVAssetTrack *track = nil;
    wait_for(^(dispatch_block_t done) {
        [asset loadTracksWithMediaType:type completionHandler:^(NSArray<AVAssetTrack *> *tracks, NSError *error) {
            (void)error;
            track = tracks.firstObject;
            done();
        }];
    });
    return track;
}

static double seconds_of(AVURLAsset *asset) {
    __block double seconds = 0;
    wait_for(^(dispatch_block_t done) {
        [asset loadValuesAsynchronouslyForKeys:@[ @"duration" ] completionHandler:^{
            if ([asset statusOfValueForKey:@"duration" error:nil] == AVKeyValueStatusLoaded) seconds = CMTimeGetSeconds(asset.duration);
            done();
        }];
    });
    return seconds;
}

// Starts to read a video a little before `time`.
static bool seek_view(AVURLAsset *video, FilmView *view, double time) {
    AVAssetTrack *track = first_track(video, AVMediaTypeVideo);
    NSError *error = nil;
    [view.reader cancelReading];
    view.reader = [AVAssetReader assetReaderWithAsset:video error:&error];
    if (!track || !view.reader) return fail(error ? error.localizedDescription : @"the file has no video");
    view.output = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track
                                                              outputSettings:@{(id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA)}];
    view.output.alwaysCopiesSampleData = NO;
    view.reader.timeRange = CMTimeRangeMake(CMTimeMakeWithSeconds(MAX(time - 0.1, 0), 90000), kCMTimePositiveInfinity);
    [view.reader addOutput:view.output];
    if (![view.reader startReading]) return fail(view.reader.error.localizedDescription);
    if (view.next) CFRelease(view.next);
    view.next = [view.output copyNextSampleBuffer];
    view.next_at = view.next ? CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(view.next)) : INFINITY;
    view.shown = -1;
    return true;
}

// Puts the picture of `time` in the texture of a view. After the end it keeps the last one.
static bool show_view(AVURLAsset *video, FilmView *view, double time) {
    if (!view.reader || time < view.shown || (view.next && time > view.next_at + 2)) {
        if (!seek_view(video, view, time)) return false;
    }
    CVPixelBufferRef newest = NULL;
    while (view.next && (view.next_at <= time + 1e-4 || view.shown < 0)) {
        CVPixelBufferRef pixels = CMSampleBufferGetImageBuffer(view.next);
        if (pixels) {
            CVPixelBufferRelease(newest);
            newest = CVPixelBufferRetain(pixels);
            view.shown = MIN(view.next_at, time);
        }
        CFRelease(view.next);
        view.next = [view.output copyNextSampleBuffer];
        view.next_at = view.next ? CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(view.next)) : INFINITY;
    }
    if (view.reader.status == AVAssetReaderStatusFailed) {
        CVPixelBufferRelease(newest);
        return fail(view.reader.error.localizedDescription);
    }
    if (!newest) return true;
    CVPixelBufferLockBaseAddress(newest, kCVPixelBufferLock_ReadOnly);
    bool same = CVPixelBufferGetWidth(newest) == view.texture.width && CVPixelBufferGetHeight(newest) == view.texture.height;
    bool filled = same ? fill_media(view.texture, CVPixelBufferGetBaseAddress(newest), CVPixelBufferGetBytesPerRow(newest))
                       : fail(@"the size of the video changes");
    CVPixelBufferUnlockBaseAddress(newest, kCVPixelBufferLock_ReadOnly);
    CVPixelBufferRelease(newest);
    return filled;
}

// The view that a frame uses for the time that is closest to `time`, or nil.
static FilmView *used_view(FilmMedia *media, double time) {
    if (!media.video) return media.views[0];
    FilmView *best = nil;
    for (FilmView *v in media.views)
        if (!isnan(v.used) && (!best || fabs(v.used - time) < fabs(best.used - time))) best = v;
    return best;
}

// Gets the picture of `time` ready for the frame. The steps of a frame are at nearly the same time
// and share one picture.
static bool use_media(FilmMedia *media, double time) {
    FilmView *used = used_view(media, time);
    if (!media.video || (used && fabs(used.used - time) < 0.05)) return true;
    // The view that has the fewest pictures to go. One that must go back starts again.
    FilmView *best = nil;
    double least = INFINITY;
    for (FilmView *v in media.views) {
        double far = time >= v.shown ? time - v.shown : 1e6 + v.shown - time;
        if (isnan(v.used) && far < least) {
            best = v;
            least = far;
        }
    }
    if (!best) {
        best = [FilmView new];
        best.texture = media_texture(media.views[0].texture.width, media.views[0].texture.height, false);
        if (!best.texture) return fail(@"cannot allocate the picture of a video");
        [media.views addObject:best];
    }
    best.used = time;
    return show_view(media.video, best, time);
}

// The quarter turns that a camera noted in a video.
static uint32_t turns_of(AVURLAsset *asset) {
    AVAssetTrack *track = first_track(asset, AVMediaTypeVideo);
    __block CGAffineTransform t = CGAffineTransformIdentity;
    if (!track) return 0;
    wait_for(^(dispatch_block_t done) {
        [track loadValuesAsynchronouslyForKeys:@[ @"preferredTransform" ] completionHandler:^{
            if ([track statusOfValueForKey:@"preferredTransform" error:nil] == AVKeyValueStatusLoaded) t = track.preferredTransform;
            done();
        }];
    });
    return (uint32_t)((int)lround(atan2(t.b, t.a) / M_PI_2) + 4) % 4;
}

// The frames in a second of a video. It is a mean when the time between them changes.
static double rate_of(AVURLAsset *asset) {
    AVAssetTrack *track = first_track(asset, AVMediaTypeVideo);
    __block double rate = 0;
    if (!track) return 0;
    wait_for(^(dispatch_block_t done) {
        [track loadValuesAsynchronouslyForKeys:@[ @"nominalFrameRate" ] completionHandler:^{
            if ([track statusOfValueForKey:@"nominalFrameRate" error:nil] == AVKeyValueStatusLoaded) rate = track.nominalFrameRate;
            done();
        }];
    });
    return rate;
}

// The first picture of a file, turned as its camera noted it, or NULL.
static CGImageRef image_of(NSURL *url) {
    CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)url, NULL);
    if (!source) return NULL;
    NSDictionary *notes = CFBridgingRelease(CGImageSourceCopyPropertiesAtIndex(source, 0, NULL));
    CGImageRef image = NULL;
    if ([notes[(id)kCGImagePropertyOrientation] intValue] > 1) {
        NSNumber *longest = @(MAX([notes[(id)kCGImagePropertyPixelWidth] intValue], [notes[(id)kCGImagePropertyPixelHeight] intValue]));
        image = CGImageSourceCreateThumbnailAtIndex(source, 0, (__bridge CFDictionaryRef)@{
            (id)kCGImageSourceCreateThumbnailFromImageAlways : @YES, (id)kCGImageSourceCreateThumbnailWithTransform : @YES,
            (id)kCGImageSourceThumbnailMaxPixelSize : longest,
        });
    } else {
        image = CGImageSourceCreateImageAtIndex(source, 0, NULL);
    }
    CFRelease(source);
    return image;
}

// Core Graphics multiplies the colours that a screen gets by the alpha. The GPU needs the light
// multiplied by it, or the edges of a picture get dark.
static void multiply_light(uint8_t *pixels, size_t count) {
    static float light[256];
    if (light[255] == 0)
        for (int i = 0; i < 256; i++) light[i] = i <= 10 ? (float)i / 255 / 12.92f : powf(((float)i / 255 + 0.055f) / 1.055f, 2.4f);
    for (size_t i = 0; i < count; i++) {
        uint8_t *p = pixels + i * 4;
        if (p[3] == 0 || p[3] == 255) continue;
        for (int c = 0; c < 3; c++) {
            float l = light[MIN(((int)p[c] * 255 + p[3] / 2) / p[3], 255)] * (float)p[3] / 255;
            p[c] = (uint8_t)lroundf((l <= 0.0031308f ? l * 12.92f : 1.055f * powf(l, 1 / 2.4f) - 0.055f) * 255);
        }
    }
}

int64_t rn_film_media(const char *path) {
    @autoreleasepool {
        if (!start_film()) return 0;
        NSURL *url = [NSURL fileURLWithPath:@(path)];
        if (![NSFileManager.defaultManager fileExistsAtPath:url.path]) {
            fail([NSString stringWithFormat:@"there is no file %@", url.path]);
            return 0;
        }
        FilmMedia *media = [FilmMedia new];
        g_film_media_seconds = g_film_media_rate = 0;
        NSData *bytes = [NSData dataWithContentsOfURL:url options:NSDataReadingMappedIfSafe error:nil];
        media.content = bytes ? hash_of(bytes) : nil;
        if (!media.content) {
            fail([NSString stringWithFormat:@"cannot read %@", url.path]);
            return 0;
        }
        FilmView *view = [FilmView new];
        view.used = NAN;
        media.views = [NSMutableArray arrayWithObject:view];
        CGImageRef image = image_of(url);
        if (image) {
            size_t wide = CGImageGetWidth(image), high = CGImageGetHeight(image);
            NSMutableData *pixels = [NSMutableData dataWithLength:wide * high * 4];
            CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            CGContextRef context = CGBitmapContextCreate(pixels.mutableBytes, wide, high, 8, wide * 4, space,
                                                         (uint32_t)kCGImageAlphaPremultipliedFirst | (uint32_t)kCGBitmapByteOrder32Little);
            CGColorSpaceRelease(space);
            if (context) CGContextDrawImage(context, CGRectMake(0, 0, wide, high), image);
            CGContextRelease(context);
            CGImageRelease(image);
            view.texture = context && wide <= 16384 && high <= 16384 ? media_texture(wide, high, false) : nil;
            if (!view.texture) {
                fail([NSString stringWithFormat:@"cannot read the picture %@", url.path]);
                return 0;
            }
            multiply_light(pixels.mutableBytes, wide * high);
            if (!fill_media(view.texture, pixels.bytes, wide * 4)) return 0;
        } else {
            media.video = [AVURLAsset URLAssetWithURL:url options:@{AVURLAssetPreferPreciseDurationAndTimingKey : @YES}];
            g_film_media_seconds = seconds_of(media.video);
            g_film_media_rate = rate_of(media.video);
            media.turns = turns_of(media.video);
            if (!seek_view(media.video, view, 0)) return 0;
            CVPixelBufferRef first = view.next ? CMSampleBufferGetImageBuffer(view.next) : NULL;
            view.texture = first ? media_texture(CVPixelBufferGetWidth(first), CVPixelBufferGetHeight(first), false) : nil;
            if (!view.texture) {
                fail([NSString stringWithFormat:@"%@ is not a picture or a video", url.path]);
                return 0;
            }
        }
        CGSize size = CGSizeMake(view.texture.width, view.texture.height);
        g_film_media_size = media.turns & 1 ? CGSizeMake(size.height, size.width) : size;
        g_film_media[@(++g_film_last_id)] = media;
        return g_film_last_id;
    }
}

int64_t rn_film_media_part(const char *path, int64_t from, int64_t length, bool plain) {
    @autoreleasepool {
        if (!start_film()) return 0;
        NSData *file = [NSData dataWithContentsOfFile:@(path) options:NSDataReadingMappedIfSafe error:nil];
        if (file && length == 0 && from >= 0) length = (int64_t)file.length - from;
        if (!file || from < 0 || length < 1 || from > (int64_t)file.length || length > (int64_t)file.length - from) {
            fail([NSString stringWithFormat:@"%s does not have the picture", path]);
            return 0;
        }
        NSData *bytes = [file subdataWithRange:NSMakeRange((NSUInteger)from, (NSUInteger)length)];
        CGImageSourceRef source = CGImageSourceCreateWithData((__bridge CFDataRef)bytes, NULL);
        CGImageRef image = source ? CGImageSourceCreateImageAtIndex(source, 0, NULL) : NULL;
        if (source) CFRelease(source);
        // The numbers of the file as they are: the alpha does not change the colour, and the colour space of the
        // file does not count, by the rules of glTF.
        vImage_CGImageFormat format = {8, 32, NULL, (CGBitmapInfo)kCGImageAlphaFirst | kCGBitmapByteOrder32Little, 0, NULL, kCGRenderingIntentDefault};
        CGColorSpaceRef own = image ? CGImageGetColorSpace(image) : NULL;
        if (own && CGColorSpaceGetModel(own) == kCGColorSpaceModelRGB) format.colorSpace = own;
        vImage_Buffer pixels = {0};
        bool read = image && vImageBuffer_InitWithCGImage(&pixels, &format, NULL, image, kvImageNoFlags) == kvImageNoError;
        CGImageRelease(image);
        FilmMedia *media = [FilmMedia new];
        FilmView *view = [FilmView new];
        view.used = NAN;
        media.views = [NSMutableArray arrayWithObject:view];
        view.texture = read && pixels.width <= 16384 && pixels.height <= 16384 ? media_texture(pixels.width, pixels.height, plain) : nil;
        bool filled = view.texture && fill_media(view.texture, pixels.data, pixels.rowBytes);
        free(pixels.data);
        if (!filled) {
            fail([NSString stringWithFormat:@"%s has a picture that cannot be read", path]);
            return 0;
        }
        NSMutableData *all = [hash_of(bytes) mutableCopy];
        [all appendBytes:&plain length:sizeof plain];
        media.content = hash_of(all);
        g_film_media_seconds = g_film_media_rate = 0;
        g_film_media_size = CGSizeMake(view.texture.width, view.texture.height);
        g_film_media[@(++g_film_last_id)] = media;
        return g_film_last_id;
    }
}

double rn_film_media_width(void) { return g_film_media_size.width; }
double rn_film_media_height(void) { return g_film_media_size.height; }
double rn_film_media_seconds(void) { return g_film_media_seconds; }
double rn_film_media_rate(void) { return g_film_media_rate; }

#include "rift_film_movement.h"

// --- Frames ---

bool rn_film_begin(const uint8_t *look, int64_t length) {
    if (length != (int64_t)sizeof(RFLook) || !look) return fail(@"the look of a frame has the wrong length");
    memcpy(&g_film_look, look, sizeof g_film_look);
    float wide = g_film_look.size[0], high = g_film_look.size[1];
    if (!(wide >= 16 && wide <= 8192 && high >= 16 && high <= 8192)) return fail(@"a frame is 16 to 8192 pixels wide and high");
    if (!(g_film_look.samples >= 1 && g_film_look.samples <= 4096 && g_film_look.bounces >= 0 && g_film_look.bounces <= 64))
        return fail(@"a frame has 1 to 4096 samples, and 0 to 64 bounces");
    g_film_steps = [NSMutableArray array];
    return true;
}

// The place of smoke, and its sides.
static simd_float3x3 smoke_sides(const RFSmoke *s) {
    return simd_matrix(simd_make_float3(s->place[0][0], s->place[1][0], s->place[2][0]),
                       simd_make_float3(s->place[0][1], s->place[1][1], s->place[2][1]),
                       simd_make_float3(s->place[0][2], s->place[1][2], s->place[2][2]));
}

static bool smoke_fits(const RFSmoke *s) {
    const float *numbers = (const float *)s;
    for (size_t i = 0; i < sizeof *s / sizeof *numbers; i++)
        if (!isfinite(numbers[i])) return false;
    return fabsf(simd_determinant(smoke_sides(s))) > 1e-12f && s->color[3] > 0 && s->swirl >= 0 && fabsf(s->light[3]) <= 0.95f;
}

// The smoke of a step as the kernel reads it.
static id<MTLBuffer> smoke_buffer(NSData *smokes) {
    NSUInteger count = smokes.length / sizeof(RFSmoke);
    id<MTLBuffer> buffer = [g_device newBufferWithLength:MAX(count, 1) * sizeof(FilmSmoke) options:MTLResourceStorageModeShared];
    FilmSmoke *out = buffer.contents;
    const RFSmoke *s = smokes.bytes;
    for (NSUInteger k = 0; out && k < count; k++, s++, out++) {
        simd_float3 center = simd_make_float3(s->place[0][3], s->place[1][3], s->place[2][3]);
        simd_float3x3 rows = simd_transpose(simd_inverse(smoke_sides(s)));
        for (int row = 0; row < 3; row++) out->to[row] = simd_make_float4(rows.columns[row], -simd_dot(rows.columns[row], center));
        out->center = simd_make_float4(center, s->swirl);
        out->color = simd_make_float4(s->color[0], s->color[1], s->color[2], s->color[3]);
        out->light = simd_make_float4(s->light[0], s->light[1], s->light[2], s->light[3]);
        out->drift = simd_make_float4(s->drift[0], s->drift[1], s->drift[2], s->drift[3]);
        out->round = s->round;
        out->gaps = s->gaps;
        out->soft = MIN(s->soft, 1);
    }
    return buffer;
}

bool rn_film_step(const uint8_t *step, int64_t length, int64_t flats, int64_t solids, int64_t lamps, int64_t smokes) {
    @autoreleasepool {
        if (!g_film_steps) return fail(@"begin a frame first");
        if (g_film_steps.count == FILM_MOST_STEPS) return fail(@"a frame has at most 256 steps");
        const int64_t most = 1 << 20;
        if (!step || flats < 0 || solids < 0 || lamps < 0 || flats > most || solids > most || lamps > most)
            return fail(@"a step has at most 1048576 layers, solids, or lamps");
        if (smokes < 0 || smokes > FILM_MOST_SMOKES) return fail(@"a step has at most 64 smokes");
        NSUInteger flat_bytes = (NSUInteger)flats * sizeof(RFFlat), solid_bytes = (NSUInteger)solids * sizeof(RFSolid);
        NSUInteger lamp_bytes = (NSUInteger)lamps * sizeof(RFLamp), smoke_bytes = (NSUInteger)smokes * sizeof(RFSmoke);
        if (length != (int64_t)(sizeof(RFStep) + flat_bytes + solid_bytes + lamp_bytes + smoke_bytes)) return fail(@"a step has the wrong length");
        FilmStep *s = [FilmStep new];
        s.step = [NSData dataWithBytes:step length:sizeof(RFStep)];
        s.flats = [NSData dataWithBytes:step + sizeof(RFStep) length:flat_bytes];
        s.solids = [NSData dataWithBytes:step + sizeof(RFStep) + flat_bytes length:solid_bytes];
        s.lamps = [NSData dataWithBytes:step + sizeof(RFStep) + flat_bytes + solid_bytes length:lamp_bytes];
        s.smokes = [NSData dataWithBytes:step + sizeof(RFStep) + flat_bytes + solid_bytes + lamp_bytes length:smoke_bytes];
        const RFSmoke *smoke = s.smokes.bytes;
        for (int64_t k = 0; k < smokes; k++)
            if (!smoke_fits(&smoke[k])) return fail(@"smoke has a size, a density above 0, and -0.95 to 0.95 of the light goes on ahead");
        [g_film_steps addObject:s];
        return true;
    }
}

static void run_kernel(id<MTLComputeCommandEncoder> e, id<MTLComputePipelineState> kernel, NSUInteger wide, NSUInteger high) {
    [e setComputePipelineState:kernel];
    [e dispatchThreads:MTLSizeMake(wide, high, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
}

static id<MTLAccelerationStructure> build_tree(id<MTLCommandBuffer> commands, MTLAccelerationStructureDescriptor *d) {
    MTLAccelerationStructureSizes sizes = [g_device accelerationStructureSizesWithDescriptor:d];
    id<MTLAccelerationStructure> tree = [g_device newAccelerationStructureWithSize:sizes.accelerationStructureSize];
    id<MTLBuffer> scratch = [g_device newBufferWithLength:MAX(sizes.buildScratchBufferSize, 16) options:MTLResourceStorageModePrivate];
    if (!tree || !scratch) return nil;
    id<MTLAccelerationStructureCommandEncoder> e = [commands accelerationStructureCommandEncoder];
    [e buildAccelerationStructure:tree descriptor:d scratchBuffer:scratch scratchBufferOffset:0];
    [e endEncoding];
    return tree;
}

// The parts of the frame that the GPU got before its last one.
static NSMutableArray<id<MTLCommandBuffer>> *g_film_sent;

// Gives the GPU a part of the frame, and starts the next one. The screen of the Mac waits for the part
// that runs, so a part is short, and only two of them wait.
static bool send_part(id<MTLCommandBuffer> __strong *commands) {
    [*commands commit];
    [g_film_sent addObject:*commands];
    *commands = [g_queue commandBuffer];
    if (g_film_sent.count <= 2) return true;
    id<MTLCommandBuffer> first = g_film_sent[0];
    [g_film_sent removeObjectAtIndex:0];
    [first waitUntilCompleted];
    return !first.error || fail(first.error.localizedDescription);
}

// Waits for all parts of a frame.
static bool end_parts(id<MTLCommandBuffer> last) {
    [last commit];
    [g_film_sent addObject:last];
    bool good = true;
    for (id<MTLCommandBuffer> part in g_film_sent) {
        [part waitUntilCompleted];
        if (part.error && good) good = fail(part.error.localizedDescription);
    }
    [g_film_sent removeAllObjects];
    return good;
}

// Finds the box around a mesh.
static void measure_shape(FilmShape *shape) {
    const float *corner = (const float *)((const uint8_t *)shape.corners.contents + shape.offset);
    simd_float3 low = INFINITY, high = -INFINITY;
    if (shape.each) {
        const simd_packed_float4 *rows = (const simd_packed_float4 *)corner;
        for (NSUInteger h = 0; h < shape.length / 16; h += shape.each)
            for (NSUInteger k = h; k + 3 < h + shape.each; k++) {
                // The curve from the second row to the third is inside its Bezier points, and so is its radius.
                simd_float4 a = rows[k], b = rows[k + 1], c = rows[k + 2], d = rows[k + 3];
                const simd_float4 points[4] = {b, b + (c - a) / 6, c - (d - b) / 6, c};
                float thick = MAX(MAX(points[0].w, points[1].w), MAX(points[2].w, points[3].w));
                for (int i = 0; i < 4; i++) {
                    low = simd_min(low, points[i].xyz - thick);
                    high = simd_max(high, points[i].xyz + thick);
                }
            }
    } else {
        for (NSUInteger i = 0; i < shape.length / 24; i++, corner += 6) {
            simd_float3 at = simd_make_float3(corner[0], corner[1], corner[2]);
            low = simd_min(low, at);
            high = simd_max(high, at);
        }
    }
    shape.low = low;
    shape.high = high;
}

// The part of the frame, 0 to 1 from the left and from the top, in which the camera of a step can see
// what is in a box at a place, also out of focus: left, top, right, and bottom. It is the whole frame when the solid
// reaches behind the camera.
static simd_float4 seen_part(const RFStep *step, const float place[3][4], simd_float3 low, simd_float3 top_corner) {
    simd_float3 eye = simd_make_float3(step->eye[0], step->eye[1], step->eye[2]);
    simd_float3 right = simd_make_float3(step->right[0], step->right[1], step->right[2]);
    simd_float3 up = simd_make_float3(step->up[0], step->up[1], step->up[2]);
    simd_float3 forward = simd_make_float3(step->forward[0], step->forward[1], step->forward[2]);
    float lens = step->eye[3], sharp = step->right[3], high = step->up[3], wide = high * (float)g_film_wide / (float)g_film_high;
    const simd_float4 whole = {0, 0, 1, 1};
    simd_float4 part = {1, 1, 0, 0};
    for (int i = 0; i < 8; i++) {
        simd_float3 at = simd_select(low, top_corner, simd_make_int3(i & 1 ? -1 : 0, i & 2 ? -1 : 0, i & 4 ? -1 : 0));
        simd_float3 world;
        for (int row = 0; row < 3; row++)
            world[row] = place[row][0] * at.x + place[row][1] * at.y + place[row][2] * at.z + place[row][3];
        simd_float3 to = world - eye;
        float far = simd_dot(to, forward);
        if (!(far > 1e-2f)) return whole;
        float x = simd_dot(to, right) / far, y = simd_dot(to, up) / far, blur = lens * fabsf(1 / sharp - 1 / far);
        part[0] = MIN(part[0], ((x - blur) / wide + 1) / 2);
        part[1] = MIN(part[1], (1 - (y + blur) / high) / 2);
        part[2] = MAX(part[2], ((x + blur) / wide + 1) / 2);
        part[3] = MAX(part[3], (1 - (y - blur) / high) / 2);
    }
    return part;
}

static void mark_tiles(uint8_t *tiles, NSUInteger across, simd_float4 part) {
    // One pixel more on each side takes care of the rounding.
    float wide = (float)g_film_wide, high = (float)g_film_high;
    NSInteger left = (NSInteger)simd_clamp(part[0] * wide - 1, 0, wide) / FILM_TILE, top = (NSInteger)simd_clamp(part[1] * high - 1, 0, high) / FILM_TILE;
    NSInteger right = (NSInteger)simd_clamp(part[2] * wide + 1, -1, wide - 1), bottom = (NSInteger)simd_clamp(part[3] * high + 1, -1, high - 1);
    if (right < 0 || bottom < 0) return;
    for (NSInteger y = top; y <= bottom / FILM_TILE; y++)
        for (NSInteger x = left; x <= right / FILM_TILE; x++) tiles[(NSUInteger)y * across + (NSUInteger)x] = 1;
}

// Marks the tiles of the frame in which a ray of the camera can meet something in some step.
static id<MTLBuffer> seen_tiles(void) {
    NSUInteger across = (g_film_wide + FILM_TILE - 1) / FILM_TILE, down = (g_film_high + FILM_TILE - 1) / FILM_TILE;
    id<MTLBuffer> buffer = [g_device newBufferWithLength:across * down options:MTLResourceStorageModeShared];
    uint8_t *tiles = buffer.contents;
    for (FilmStep *s in tiles ? g_film_steps : @[]) {
        const RFStep *step = s.step.bytes;
        const RFLamp *lamps = s.lamps.bytes;
        bool all = step->forward[3] != 0;
        for (NSUInteger k = 0; k < s.lamps.length / sizeof(RFLamp); k++) all = all || lamps[k].color[3] != 0;
        if (all) {
            memset(tiles, 1, across * down);
            break;
        }
        const RFSolid *solids = s.solids.bytes;
        for (NSUInteger k = 0; k < s.solids.length / sizeof(RFSolid); k++) {
            FilmShape *shape = g_film_shapes[@(solids[k].mesh)];
            mark_tiles(tiles, across, seen_part(step, solids[k].place, shape.low, shape.high));
        }
        const RFSmoke *smokes = s.smokes.bytes;
        for (NSUInteger k = 0; k < s.smokes.length / sizeof(RFSmoke); k++)
            mark_tiles(tiles, across, seen_part(step, smokes[k].place, -1, 1));
    }
    return buffer;
}

static void swap_textures(id<MTLTexture> __strong pair[2]) {
    id<MTLTexture> first = pair[0];
    pair[0] = pair[1];
    pair[1] = first;
}

// The kernel that traces solids with these parts.
static id<MTLComputePipelineState> trace_kernel(bool smoke, bool deep, bool hair, bool finish) {
    NSNumber *key = @(smoke | deep << 1 | hair << 2 | finish << 3);
    id<MTLComputePipelineState> made = g_film_traces[key];
    if (made) return made;
    MTLFunctionConstantValues *values = [MTLFunctionConstantValues new];
    [values setConstantValue:&smoke type:MTLDataTypeBool atIndex:0];
    [values setConstantValue:&deep type:MTLDataTypeBool atIndex:1];
    [values setConstantValue:&hair type:MTLDataTypeBool atIndex:2];
    [values setConstantValue:&finish type:MTLDataTypeBool atIndex:3];
    NSError *error = nil;
    id<MTLFunction> function = [g_film_library newFunctionWithName:@"trace" constantValues:values error:&error];
    if (function) made = [g_device newComputePipelineStateWithFunction:function error:&error];
    if (!made) {
        fail(error.localizedDescription);
        return nil;
    }
    g_film_traces[key] = made;
    return made;
}

static MTLAccelerationStructureGeometryDescriptor *triangles_of(FilmShape *shape) {
    MTLAccelerationStructureTriangleGeometryDescriptor *g = [MTLAccelerationStructureTriangleGeometryDescriptor descriptor];
    g.vertexBuffer = shape.corners;
    g.vertexStride = 24;
    g.vertexBufferOffset = shape.offset;
    g.triangleCount = shape.length / 72;
    g.opaque = YES;
    return g;
}

// The curves of hairs, each between two rows with one more row on each side.
static MTLAccelerationStructureGeometryDescriptor *curves_of(FilmShape *shape) {
    NSUInteger hairs = shape.length / 16 / shape.each, pieces = shape.each - 3;
    id<MTLBuffer> first = [g_device newBufferWithLength:hairs * pieces * 4 options:MTLResourceStorageModeShared];
    uint32_t *at = first.contents;
    if (!at) return nil;
    for (NSUInteger h = 0; h < hairs; h++)
        for (NSUInteger k = 0; k < pieces; k++) *at++ = (uint32_t)(h * shape.each + k);
    MTLAccelerationStructureCurveGeometryDescriptor *g = [MTLAccelerationStructureCurveGeometryDescriptor descriptor];
    g.controlPointBuffer = g.radiusBuffer = shape.corners;
    g.controlPointBufferOffset = shape.offset;
    g.radiusBufferOffset = shape.offset + 12;
    g.controlPointStride = g.radiusStride = 16;
    g.controlPointCount = hairs * shape.each;
    g.indexBuffer = first;
    g.indexType = MTLIndexTypeUInt32;
    g.segmentCount = hairs * pieces;
    g.segmentControlPointCount = 4;
    g.curveType = MTLCurveTypeRound;
    g.curveBasis = MTLCurveBasisCatmullRom;
    g.curveEndCaps = MTLCurveEndCapsNone;
    g.opaque = YES;
    return g;
}

static bool is_deep(const RFSolid *solid) { return solid->deep[0] > 0 || solid->deep[1] > 0 || solid->deep[2] > 0; }
static bool has_maps(const RFSolid *solid) { return solid->second[3] == RF_MAPS; }

enum { FILM_PICTURES = 4 };

// Where a solid has the number of a picture, or NULL when it cannot have that many. 0 is for none, but
// a solid with RF_PRINT must have its picture.
static float *picture_number(RFSolid *solid, int i) {
    if (solid->second[3] == RF_PRINT) return i == 0 ? &solid->second[0] : NULL;
    if (!has_maps(solid)) return NULL;
    return i < 3 ? &solid->second[i] : i == 3 ? &solid->along[0] : NULL;
}

// Finds the pictures on a solid. It is false when one does not exist, or is a video.
static bool pictures_of(const RFSolid *solid, FilmMedia *__strong found[FILM_PICTURES]) {
    RFSolid copy = *solid;
    for (int i = 0; i < FILM_PICTURES; i++) {
        const float *number = picture_number(&copy, i);
        found[i] = nil;
        if (!number || (*number == 0 && has_maps(solid))) continue;
        found[i] = g_film_media[@(*number)];
        if (!found[i] || found[i].video) return false;
    }
    return true;
}

static bool has_finish(const RFSolid *solid) { return solid->second[3] > 0 || solid->marks[0] > 0 || solid->marks[1] > 0; }

// Where the rows of a shape are, the curves in each of its hairs, its places in pictures or 0, and the pictures on it.
typedef struct {
    uint64_t address;
    uint64_t maps;
    uint32_t pieces, unused;
    MTLResourceID pictures[FILM_PICTURES];
} FilmRows;

// Traces the solids of every step into g_film_light[0], and for glass into g_film_tint[0] and
// g_film_bend[0].
static bool trace_steps(id<MTLCommandBuffer> __strong *commands) {
    NSUInteger count = g_film_steps.count;
    bool smoke = false, dense = false, deep = false, hair = false, finish = false;
    // The shapes must have their boxes before the tiles are marked.
    for (FilmStep *s in g_film_steps) {
        const RFSmoke *smokes = s.smokes.bytes;
        for (NSUInteger k = 0; k < s.smokes.length / sizeof(RFSmoke); k++) {
            smoke = true;
            // Swirls in dense smoke are detail. In thin smoke, what differs a little is noise.
            simd_float3x3 sides = smoke_sides(&smokes[k]);
            float longest = 2 * MAX(simd_length(sides.columns[0]), MAX(simd_length(sides.columns[1]), simd_length(sides.columns[2])));
            dense = dense || smokes[k].color[3] * longest > 4;
        }
        const RFSolid *all = s.solids.bytes;
        for (NSUInteger k = 0; k < s.solids.length / sizeof(RFSolid); k++) {
            FilmShape *shape = g_film_shapes[@(all[k].mesh)];
            if (!shape || (!shape.each && shape.length % 72 != 0)) return fail(@"a solid has a shape that does not exist");
            FilmMedia *pictures[FILM_PICTURES];
            if (!pictures_of(&all[k], pictures)) return fail(@"a solid has a picture that does not exist, or a video");
            if (has_maps(&all[k]) && !((shape.model ?: shape).parts & RF_PART_MAPS)) return fail(@"a solid with the pictures of a model has a shape without places in them");
            if (shape.model && !shape.corners && !pose_shape(shape)) return false;
            hair = hair || shape.each;
            deep = deep || (!shape.each && is_deep(&all[k]));
            finish = finish || (!shape.each && has_finish(&all[k]));
            if (shape.tree) continue;
            MTLAccelerationStructureGeometryDescriptor *g = shape.each ? curves_of(shape) : triangles_of(shape);
            if (!g) return fail(@"cannot allocate the hairs");
            MTLPrimitiveAccelerationStructureDescriptor *d = [MTLPrimitiveAccelerationStructureDescriptor descriptor];
            d.geometryDescriptors = @[ g ];
            shape.tree = build_tree(*commands, d);
            if (!shape.tree) return fail(@"cannot allocate the tree of a shape");
            measure_shape(shape);
        }
    }
    id<MTLComputePipelineState> trace = trace_kernel(smoke, deep, hair, finish);
    if (!trace) return false;
    if ((smoke || hair) && !g_film_cover)
        g_film_cover = film_texture(MTLPixelFormatR32Float, g_film_wide, g_film_high, 1, MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite);
    if ((smoke || hair) && !g_film_cover) return fail(@"cannot allocate the texture for smoke and hair");
    // A path in smoke, in a solid, or in hair takes longer.
    NSUInteger most_paths = smoke || deep || hair ? FILM_MOST_PATHS / 8 : FILM_MOST_PATHS;
    id<MTLBuffer> tiles = seen_tiles();
    if (!tiles) return fail(@"cannot allocate the tiles of the frame");
    for (NSUInteger i = 0; i < count; i++) {
        FilmStep *s = g_film_steps[i];
        NSUInteger solids = s.solids.length / sizeof(RFSolid);
        const RFSolid *all = s.solids.bytes;
        NSMutableArray<id<MTLAccelerationStructure>> *trees = [NSMutableArray array];
        NSMutableArray<id<MTLBuffer>> *corners = [NSMutableArray array];
        NSMutableSet<id<MTLBuffer>> *parts = [NSMutableSet set]; // of the models that the poses are from
        NSMutableSet<id<MTLTexture>> *pictures = [NSMutableSet set];
        NSMutableDictionary<NSNumber *, NSNumber *> *places = [NSMutableDictionary dictionary];
        id<MTLBuffer> instances = [g_device newBufferWithLength:MAX(solids, 1) * sizeof(MTLAccelerationStructureInstanceDescriptor)
                                                        options:MTLResourceStorageModeShared];
        id<MTLBuffer> shapes = [g_device newBufferWithLength:MAX(solids, 1) * sizeof(FilmRows) options:MTLResourceStorageModeShared];
        id<MTLBuffer> solid_buffer = [g_device newBufferWithBytes:solids ? s.solids.bytes : (float[sizeof(RFSolid) / sizeof(float)]){0}
                                                           length:MAX(s.solids.length, sizeof(RFSolid))
                                                          options:MTLResourceStorageModeShared];
        id<MTLBuffer> lamps = [g_device newBufferWithBytes:s.lamps.length ? s.lamps.bytes : (float[16]){0}
                                                    length:MAX(s.lamps.length, sizeof(RFLamp))
                                                   options:MTLResourceStorageModeShared];
        id<MTLBuffer> smokes = smoke_buffer(s.smokes);
        if (!instances || !shapes || !solid_buffer || !lamps || !smokes) return fail(@"cannot allocate the solids");
        MTLAccelerationStructureInstanceDescriptor *instance = instances.contents;
        FilmRows *rows_of = shapes.contents;
        for (NSUInteger k = 0; k < solids; k++) {
            FilmShape *shape = g_film_shapes[@(all[k].mesh)];
            NSNumber *place = places[@(all[k].mesh)];
            if (!place) {
                place = @(trees.count);
                places[@(all[k].mesh)] = place;
                [trees addObject:shape.tree];
                [corners addObject:shape.corners];
            }
            for (int column = 0; column < 4; column++)
                instance[k].transformationMatrix.columns[column] =
                    MTLPackedFloat3Make(all[k].place[0][column], all[k].place[1][column], all[k].place[2][column]);
            instance[k].options = MTLAccelerationStructureInstanceOptionDisableTriangleCulling | MTLAccelerationStructureInstanceOptionOpaque;
            // The bits STOPS, DEEP, and CLEAR of film_shader.h.
            instance[k].mask = ((all[k].clear > 0 || (has_maps(&all[k]) && all[k].along[1] != 0)) && !shape.each ? 4 : 1) | (!shape.each && is_deep(&all[k]) ? 2 : 0);
            instance[k].intersectionFunctionTableOffset = 0;
            instance[k].accelerationStructureIndex = place.unsignedIntValue;
            FilmShape *model = shape.model ?: shape;
            bool maps = model.parts & RF_PART_MAPS;
            if (maps && shape.model) [parts addObject:model.corners];
            rows_of[k] = (FilmRows){shape.corners.gpuAddress + shape.offset, maps ? model.corners.gpuAddress + model.offset + model.length : 0, shape.each ? (uint32_t)shape.each - 3 : 0, 0, {{0}}};
            FilmMedia *on_solid[FILM_PICTURES];
            pictures_of(&all[k], on_solid);
            for (int p = 0; p < FILM_PICTURES; p++) {
                id<MTLTexture> picture = on_solid[p].views[0].texture;
                if (!picture) continue;
                [pictures addObject:picture];
                rows_of[k].pictures[p] = picture.gpuResourceID;
            }
        }
        MTLInstanceAccelerationStructureDescriptor *d = [MTLInstanceAccelerationStructureDescriptor descriptor];
        d.instancedAccelerationStructures = trees;
        d.instanceCount = solids;
        d.instanceDescriptorBuffer = instances;
        id<MTLAccelerationStructure> world = build_tree(*commands, d);
        if (!world) return fail(@"cannot allocate the tree of the solids");
        FilmPass pass = {(uint32_t)i, (uint32_t)count, (uint32_t)(s.lamps.length / sizeof(RFLamp)), (uint32_t)solids, {0, 0}, 0, g_film_has_glass, (uint32_t)(s.smokes.length / sizeof(RFSmoke)), 0};
        NSUInteger rows = MAX(most_paths / (NSUInteger)((float)g_film_wide * g_film_look.samples), 8) / 8 * 8;
        for (; pass.top < g_film_high; pass.top += rows) {
            id<MTLComputeCommandEncoder> e = [*commands computeCommandEncoder];
            [e setBytes:&g_film_look length:sizeof g_film_look atIndex:0];
            [e setBytes:s.step.bytes length:s.step.length atIndex:1];
            [e setBytes:&pass length:sizeof pass atIndex:2];
            [e setBuffer:solid_buffer offset:0 atIndex:3];
            [e setBuffer:shapes offset:0 atIndex:4];
            [e setBuffer:lamps offset:0 atIndex:5];
            [e setAccelerationStructure:world atBufferIndex:6];
            [e setBuffer:tiles offset:0 atIndex:7];
            [e setBuffer:smokes offset:0 atIndex:8];
            for (id<MTLAccelerationStructure> tree in trees) [e useResource:tree usage:MTLResourceUsageRead];
            for (id<MTLBuffer> buffer in corners) [e useResource:buffer usage:MTLResourceUsageRead];
            for (id<MTLBuffer> buffer in parts) [e useResource:buffer usage:MTLResourceUsageRead];
            for (id<MTLTexture> picture in pictures) [e useResource:picture usage:MTLResourceUsageRead];
            [e setTexture:g_film_light[0] atIndex:0];
            [e setTexture:g_film_guide atIndex:1];
            [e setTexture:g_film_paint atIndex:2];
            // Without glass the kernel does not use these two.
            [e setTexture:g_film_has_glass ? g_film_tint[0] : g_film_paint atIndex:3];
            [e setTexture:g_film_has_glass ? g_film_bend[0] : g_film_paint atIndex:4];
            if (smoke || hair) [e setTexture:g_film_cover atIndex:5];
            [e setTexture:g_film_spread atIndex:6];
            run_kernel(e, trace, g_film_wide, MIN(rows, g_film_high - pass.top));
            [e endEncoding];
            if (!send_part(commands)) return false;
        }
    }
    struct { int apart, last; float strength, least; int covers; } wave = {0};
    wave.covers = smoke || hair;
    wave.least = !smoke ? 0 : dense ? 0.02f : 0.1f;
    int waves = g_film_look.smooth > 0 ? 5 : 0;
    for (int i = 0; i <= waves; i++) {
        wave.apart = i < waves ? 1 << i : 0;
        wave.last = i == waves;
        wave.strength = 3.0f / (float)(1 << MIN(i, 3));
        id<MTLComputeCommandEncoder> e = [*commands computeCommandEncoder];
        [e setBytes:&wave length:sizeof wave atIndex:0];
        [e setBuffer:tiles offset:0 atIndex:1];
        [e setTexture:g_film_light[0] atIndex:0];
        [e setTexture:g_film_light[1] atIndex:1];
        [e setTexture:g_film_guide atIndex:2];
        [e setTexture:g_film_paint atIndex:3];
        [e setTexture:g_film_spread atIndex:4];
        run_kernel(e, g_film_smooth, g_film_wide, g_film_high);
        [e endEncoding];
        swap_textures(g_film_light);
    }
    for (int i = 0; i < waves && g_film_has_glass; i++) {
        wave.apart = 1 << i;
        id<MTLComputeCommandEncoder> e = [*commands computeCommandEncoder];
        [e setBytes:&wave length:sizeof wave atIndex:0];
        [e setBuffer:tiles offset:0 atIndex:1];
        [e setTexture:g_film_tint[0] atIndex:0];
        [e setTexture:g_film_bend[0] atIndex:1];
        [e setTexture:g_film_tint[1] atIndex:2];
        [e setTexture:g_film_bend[1] atIndex:3];
        [e setTexture:g_film_guide atIndex:4];
        run_kernel(e, g_film_smooth_glass, g_film_wide, g_film_high);
        [e endEncoding];
        swap_textures(g_film_tint);
        swap_textures(g_film_bend);
    }
    return true;
}

// The place of step i in the pixel, spread evenly (the R2 sequence).
static float spread(NSUInteger i, double by) {
    double t = 0.5 + (double)i * by;
    return (float)(t - floor(t) - 0.5);
}

// The layers of one step.
typedef struct {
    __unsafe_unretained id<MTLCommandBuffer> commands;
    __unsafe_unretained id<MTLBuffer> buffer;
    __unsafe_unretained NSData *step;
    const RFFlat *flats;
    FilmPass pass;
    NSUInteger groups; // the pictures of groups in use
} FilmLayers;

// The number of layers in the mask of a group.
static NSUInteger mask_count(const RFFlat *group) { return group->line == 0 ? 0 : (NSUInteger)fabsf(group->line) - 1; }

// The number of layers in a group, with its mask.
static NSUInteger group_count(const RFFlat *group) { return (NSUInteger)group->mesh + mask_count(group); }

// Whether each group ends inside the one around it.
static bool groups_fit(const RFFlat *flats, NSUInteger from, NSUInteger to, int depth) {
    if (depth > FILM_MOST_DEPTH) return fail(@"at most 16 groups are inside each other");
    for (NSUInteger k = from; k < to; k++) {
        if ((int)flats[k].kind != RF_GROUP) continue;
        if (!(flats[k].mesh >= 0 && flats[k].mesh < 1 << 24 && fabsf(flats[k].line) < 1 << 24) || group_count(&flats[k]) > to - k - 1)
            return fail(@"a group has more layers than there are");
        NSUInteger middle = k + 1 + (NSUInteger)flats[k].mesh, end = middle + mask_count(&flats[k]);
        if (!groups_fit(flats, k + 1, middle, depth + 1) || !groups_fit(flats, middle, end, depth + 1)) return false;
        k = end - 1;
    }
    return true;
}

static id<MTLTexture> draw_group(FilmLayers *all, NSUInteger from, NSUInteger to);

// The next picture for a group, a mask, or a blur.
static id<MTLTexture> group_picture(FilmLayers *all) {
    if (all->groups == FILM_MOST_GROUPS) {
        fail(@"a frame has at most 64 groups, masks, and blurs");
        return nil;
    }
    if (all->groups == g_film_groups.count) {
        id<MTLTexture> made = film_texture(MTLPixelFormatRGBA16Float, g_film_wide, g_film_high, 1,
                                           MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite);
        if (!made) {
            fail(@"cannot allocate the picture of a group");
            return nil;
        }
        [g_film_groups addObject:made];
    }
    return g_film_groups[all->groups++];
}

// The picture of a group with the blur of the group.
static id<MTLTexture> blur_group(FilmLayers *all, const RFFlat *f, id<MTLTexture> picture) {
    const float *stage = ((const RFStep *)all->step.bytes)->stage;
    float unit = hypotf(f->place[0][1], f->place[1][1]) * fabsf(stage[5] / stage[15]) * (float)g_film_high * 0.5f;
    // The blur is two standard deviations, as in design tools.
    float sigma = f->view[0] * unit * 0.5f;
    if (!(sigma >= 0.3f)) return picture;
    id<MTLTexture> out = group_picture(all);
    if (!out) return nil;
    MPSImageGaussianBlur *blur = [[MPSImageGaussianBlur alloc] initWithDevice:g_device sigma:MIN(sigma, 400)];
    blur.edgeMode = MPSImageEdgeModeZero;
    [blur encodeToCommandBuffer:all->commands sourceTexture:picture destinationTexture:out];
    return out;
}

// Starts a pass that draws layers into a picture: over what the samples have, or from nothing.
static id<MTLRenderCommandEncoder> layer_pass(FilmLayers *all, id<MTLTexture> picture, MTLLoadAction load, bool goes_on) {
    MTLRenderPassDescriptor *d = [MTLRenderPassDescriptor renderPassDescriptor];
    d.colorAttachments[0].texture = g_film_samples;
    d.colorAttachments[0].resolveTexture = picture;
    d.colorAttachments[0].loadAction = load;
    d.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0);
    d.colorAttachments[0].storeAction = goes_on ? MTLStoreActionStoreAndMultisampleResolve : MTLStoreActionMultisampleResolve;
    d.stencilAttachment.texture = g_film_marks;
    d.stencilAttachment.loadAction = MTLLoadActionClear;
    d.stencilAttachment.storeAction = MTLStoreActionDontCare;
    id<MTLRenderCommandEncoder> e = [all->commands renderCommandEncoderWithDescriptor:d];
    [e setVertexBuffer:all->buffer offset:0 atIndex:1];
    [e setFragmentBuffer:all->buffer offset:0 atIndex:1];
    [e setVertexBytes:all->step.bytes length:all->step.length atIndex:2];
    [e setFragmentBytes:all->step.bytes length:all->step.length atIndex:2];
    [e setVertexBytes:&all->pass length:sizeof all->pass atIndex:3];
    [e setFragmentBytes:&all->pass length:sizeof all->pass atIndex:3];
    [e setVertexBytes:&g_film_look length:sizeof g_film_look atIndex:4];
    [e setFragmentBytes:&g_film_look length:sizeof g_film_look atIndex:4];
    [e setDepthStencilState:g_film_free];
    return e;
}

// Copies the layers so far for the glass in front of them.
static void copy_behind(id<MTLCommandBuffer> commands, id<MTLTexture> picture) {
    id<MTLBlitCommandEncoder> copy = [commands blitCommandEncoder];
    [copy copyFromTexture:picture sourceSlice:0 sourceLevel:0 toTexture:g_film_behind destinationSlice:0 destinationLevel:0 sliceCount:1 levelCount:1];
    if (g_film_behind.mipmapLevelCount > 1) [copy generateMipmapsForTexture:g_film_behind];
    [copy endEncoding];
}

// Draws layers into a picture. The backdrop is only under those of the whole frame.
static bool draw_layers(FilmLayers *all, NSUInteger from, NSUInteger to, id<MTLTexture> picture, bool back) {
    // The pictures of the groups come first, because a pass draws into one picture.
    NSMutableArray<id<MTLTexture>> *inner = [NSMutableArray array];
    for (NSUInteger k = from; k < to; k++) {
        const RFFlat *f = &all->flats[k];
        if ((int)f->kind != RF_GROUP) continue;
        NSUInteger middle = k + 1 + (NSUInteger)f->mesh, end = middle + mask_count(f);
        id<MTLTexture> shown = draw_group(all, k + 1, middle), mask = shown && f->line != 0 ? draw_group(all, middle, end) : shown;
        if (shown) shown = blur_group(all, f, shown);
        if (!shown || !mask) return false;
        [inner addObject:shown];
        [inner addObject:mask];
        k = end - 1;
    }
    // Glass shows the layers behind it, so a pass ends before each picture of the solids.
    NSUInteger worlds = 0;
    for (NSUInteger k = from; k < to && g_film_has_glass; k++) {
        if ((int)all->flats[k].kind == RF_WORLD) worlds++;
        if ((int)all->flats[k].kind == RF_GROUP) k += group_count(&all->flats[k]);
    }
    id<MTLRenderCommandEncoder> e = layer_pass(all, picture, back ? MTLLoadActionDontCare : MTLLoadActionClear, worlds > 0);
    if (back) {
        [e setRenderPipelineState:g_film_back];
        [e drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    }
    bool good = true;
    NSUInteger group = 0;
    uint32_t mark = 0;
    for (NSUInteger k = from; k < to && good; k++) {
        const RFFlat *f = &all->flats[k];
        if ((int)f->kind == RF_WORLD && g_film_has_glass) {
            [e endEncoding];
            copy_behind(all->commands, picture);
            e = layer_pass(all, picture, MTLLoadActionLoad, --worlds > 0);
            mark = 0;
        }
        [e setVertexBufferOffset:k * sizeof(RFFlat) atIndex:1];
        [e setFragmentBufferOffset:k * sizeof(RFFlat) atIndex:1];
        int kind = (int)f->kind;
        FilmShape *shape = kind == RF_MESH || kind == RF_STROKE || kind == RF_SPARKS ? g_film_shapes[@(f->mesh)] : nil;
        if (shape.each) shape = nil; // hairs are for solids
        if (shape) [e setVertexBuffer:shape.corners offset:shape.offset atIndex:0];
        NSUInteger rows = shape.length / 24;
        switch (kind) {
        case RF_MESH:
            good = (shape && rows % 3 == 0) || fail(@"a layer has a shape that does not exist");
            if (!good) break;
            [e setRenderPipelineState:g_film_mesh];
            [e drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:rows];
            break;
        case RF_STROKE:
            good = shape || fail(@"a layer has a path that does not exist");
            if (!good) break;
            if (mark == 255) {
                [e setRenderPipelineState:g_film_none];
                [e setDepthStencilState:g_film_again];
                [e drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
                mark = 0;
            }
            [e setStencilReferenceValue:++mark];
            [e setDepthStencilState:g_film_once];
            [e setRenderPipelineState:g_film_stroke];
            [e drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4 instanceCount:rows];
            [e setDepthStencilState:g_film_free];
            break;
        case RF_SPARKS:
            good = (shape.length == sizeof(RFSparks) && f->line >= 1 && f->line <= FILM_MOST_SPARKS) ||
                fail(@"a layer has 1 to 1000000 sparks");
            if (!good) break;
            [e setRenderPipelineState:g_film_sparks];
            [e drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4 instanceCount:(NSUInteger)f->line];
            break;
        case RF_WORLD:
            [e setRenderPipelineState:g_film_has_glass ? g_film_glass : g_film_world];
            [e setFragmentTexture:g_film_light[0] atIndex:0];
            if (g_film_has_glass) {
                [e setFragmentTexture:g_film_tint[0] atIndex:1];
                [e setFragmentTexture:g_film_bend[0] atIndex:2];
                [e setFragmentTexture:g_film_behind atIndex:3];
            }
            [e drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
            break;
        case RF_GROUP:
            [e setRenderPipelineState:g_film_group];
            [e setFragmentTexture:inner[group] atIndex:0];
            [e setFragmentTexture:inner[group + 1] atIndex:1];
            [e drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
            group += 2;
            k += group_count(f);
            break;
        default: {
            FilmMedia *media = kind == RF_PICTURE ? g_film_media[@(f->mesh)] : nil;
            uint32_t turns = media.turns;
            good = kind != RF_PICTURE || media || fail(@"a layer has a picture that does not exist");
            if (!good) break;
            [e setRenderPipelineState:g_film_box];
            [e setFragmentBytes:&turns length:sizeof turns atIndex:5];
            [e setFragmentTexture:media ? used_view(media, f->time).texture : g_film_glows[0] atIndex:0];
            [e drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
        }
        }
    }
    [e endEncoding];
    return good;
}

static id<MTLTexture> draw_group(FilmLayers *all, NSUInteger from, NSUInteger to) {
    id<MTLTexture> picture = group_picture(all);
    return picture && draw_layers(all, from, to, picture, false) ? picture : nil;
}

static bool draw_step(id<MTLCommandBuffer> commands, NSUInteger i) {
    FilmStep *s = g_film_steps[i];
    NSUInteger count = s.flats.length / sizeof(RFFlat);
    FilmPass pass = {(uint32_t)i, (uint32_t)g_film_steps.count, 0, 0, {spread(i, 0.7548776662466927), spread(i, 0.5698402909980532)}, 0, 0, 0, 0};
    id<MTLBuffer> buffer = [g_device newBufferWithBytes:count ? s.flats.bytes : &(RFFlat){0}
                                                 length:MAX(s.flats.length, sizeof(RFFlat))
                                                options:MTLResourceStorageModeShared];
    if (!buffer) return fail(@"cannot allocate the layers");
    FilmLayers all = {commands, buffer, s.step, s.flats.bytes, pass, 0};
    if (!groups_fit(all.flats, 0, count, 0) || !draw_layers(&all, 0, count, g_film_step, true)) return false;
    id<MTLComputeCommandEncoder> add = [commands computeCommandEncoder];
    [add setBytes:&pass length:sizeof pass atIndex:0];
    [add setTexture:g_film_step atIndex:0];
    [add setTexture:g_film_sum atIndex:1];
    run_kernel(add, g_film_add, g_film_wide, g_film_high);
    [add endEncoding];
    return true;
}

static void finish_film(id<MTLCommandBuffer> commands) {
    id<MTLComputeCommandEncoder> e = [commands computeCommandEncoder];
    for (NSUInteger i = 0; i < FILM_GLOWS; i++) {
        float from = i == 0 ? g_film_look.glow_from : -1;
        [e setBytes:&from length:sizeof from atIndex:0];
        [e setTexture:i == 0 ? g_film_sum : g_film_glows[i - 1] atIndex:0];
        [e setTexture:g_film_glows[i] atIndex:1];
        run_kernel(e, g_film_down, g_film_glows[i].width, g_film_glows[i].height);
    }
    for (NSUInteger i = FILM_GLOWS - 1; i > 0; i--) {
        [e setTexture:g_film_glows[i] atIndex:0];
        [e setTexture:g_film_glows[i - 1] atIndex:1];
        run_kernel(e, g_film_up, g_film_glows[i - 1].width, g_film_glows[i - 1].height);
    }
    [e endEncoding];
    MTLRenderPassDescriptor *d = [MTLRenderPassDescriptor renderPassDescriptor];
    d.colorAttachments[0].texture = g_film_picture;
    d.colorAttachments[0].loadAction = MTLLoadActionDontCare;
    d.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTLRenderCommandEncoder> last = [commands renderCommandEncoderWithDescriptor:d];
    [last setRenderPipelineState:g_film_last];
    [last setFragmentBytes:&g_film_look length:sizeof g_film_look atIndex:0];
    [last setFragmentTexture:g_film_sum atIndex:0];
    [last setFragmentTexture:g_film_glows[0] atIndex:1];
    [last drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [last endEncoding];
}

bool rn_film_end(void) {
    @autoreleasepool {
        NSArray<FilmStep *> *steps = g_film_steps;
        if (steps.count == 0) return fail(@"a frame has at least one step");
        if (!start_film() || !size_film((NSUInteger)g_film_look.size[0], (NSUInteger)g_film_look.size[1])) return false;
        for (FilmMedia *media in g_film_media.allValues)
            for (FilmView *v in media.views) v.used = NAN;
        bool traced = false;
        g_film_has_glass = false;
        for (FilmStep *s in steps) {
            const RFSolid *solids = s.solids.bytes;
            for (NSUInteger k = 0; k < s.solids.length / sizeof(RFSolid); k++) g_film_has_glass = g_film_has_glass || solids[k].clear > 0;
            const RFFlat *flats = s.flats.bytes;
            for (NSUInteger k = 0; k < s.flats.length / sizeof(RFFlat); k++) {
                traced = traced || (int)flats[k].kind == RF_WORLD;
                FilmMedia *media = (int)flats[k].kind == RF_PICTURE ? g_film_media[@(flats[k].mesh)] : nil;
                if (media && !use_media(media, flats[k].time)) return false;
            }
        }
        g_film_has_glass = g_film_has_glass && traced;
        if (g_film_has_glass && !size_glass()) return false;
        id<MTLCommandBuffer> commands = [g_queue commandBuffer];
        g_film_sent = [NSMutableArray array];
        if (traced && !trace_steps(&commands)) return false;
        for (NSUInteger i = 0; i < steps.count; i++)
            if (!draw_step(commands, i) || !send_part(&commands)) return false;
        finish_film(commands);
        g_film_steps = nil;
        bool drawn = end_parts(commands);
        drop_poses();
        return drawn;
    }
}

// Bytes that change with the code of this library, with the system, and with the GPU.
static NSData *library_hash(void) {
    static NSData *made;
    if (made) return made;
    NSMutableData *all = [NSMutableData data];
    Dl_info info;
    if (dladdr((const void *)&library_hash, &info)) {
        const struct mach_header_64 *header = info.dli_fbase;
        const struct load_command *command = (const void *)(header + 1);
        for (uint32_t i = 0; i < header->ncmds; i++) {
            // The linker makes this number from the content of the library.
            if (command->cmd == LC_UUID) [all appendBytes:((const struct uuid_command *)command)->uuid length:16];
            command = (const void *)((const uint8_t *)command + command->cmdsize);
        }
    }
    if (all.length == 0) return nil;
    NSString *machine = [NSString stringWithFormat:@"%@ %@", NSProcessInfo.processInfo.operatingSystemVersionString, g_device.name];
    [all appendData:[machine dataUsingEncoding:NSUTF8StringEncoding]];
    made = hash_of(all);
    return made;
}

static void add_to_key(const void *bytes, NSUInteger length) {
    uint64_t count = length;
    CC_SHA256_Update(&g_film_key, &count, sizeof count);
    CC_SHA256_Update(&g_film_key, bytes, (CC_LONG)length);
}

void rn_film_drop(void) { [g_film_held removeAllObjects]; }

bool rn_film_hold(void) {
    @autoreleasepool {
        if (g_film_steps.count == 0) return fail(@"a frame has at least one step");
        if (!start_film()) return false;
        if (!library_hash()) return fail(@"the library has no number of its content");
        if (!g_film_held) g_film_held = [NSMutableArray array];
        if (g_film_held.count == 0) {
            CC_SHA256_Init(&g_film_key);
            add_to_key(library_hash().bytes, library_hash().length);
        }
        add_to_key(&g_film_look, sizeof g_film_look);
        for (FilmStep *s in g_film_steps) {
            // The numbers of shapes and media differ from run to run, so their content stands in for them.
            NSMutableData *flats = [s.flats mutableCopy], *solids = [s.solids mutableCopy];
            NSMutableData *content = [NSMutableData data];
            RFFlat *flat = flats.mutableBytes;
            for (NSUInteger k = 0; k < flats.length / sizeof(RFFlat); k++) {
                int kind = (int)flat[k].kind;
                NSNumber *number = @(flat[k].mesh);
                NSData *hash = nil;
                if (kind == RF_PICTURE) {
                    hash = g_film_media[number].content;
                    if (!g_film_media[number].video) flat[k].time = 0;
                } else if (kind == RF_MESH || kind == RF_STROKE || kind == RF_SPARKS) {
                    hash = g_film_shapes[number].content;
                } else {
                    continue;
                }
                if (!hash) return fail(@"a layer has a shape or a picture that does not exist");
                flat[k].mesh = 0;
                [content appendData:hash];
            }
            RFSolid *solid = solids.mutableBytes;
            for (NSUInteger k = 0; k < solids.length / sizeof(RFSolid); k++) {
                NSData *hash = g_film_shapes[@(solid[k].mesh)].content;
                if (!hash) return fail(@"a solid has a shape that does not exist");
                solid[k].mesh = 0;
                [content appendData:hash];
                FilmMedia *pictures[FILM_PICTURES];
                if (!pictures_of(&solid[k], pictures)) return fail(@"a solid has a picture that does not exist, or a video");
                for (int p = 0; p < FILM_PICTURES; p++) {
                    if (!pictures[p]) continue;
                    // 1 stands for a picture, whose content is in the key.
                    *picture_number(&solid[k], p) = 1;
                    [content appendData:pictures[p].content];
                }
            }
            for (NSData *part in @[ s.step, flats, solids, s.lamps, s.smokes, content ]) add_to_key(part.bytes, part.length);
        }
        FilmHeld *held = [FilmHeld new];
        held.look = [NSData dataWithBytes:&g_film_look length:sizeof g_film_look];
        held.steps = g_film_steps;
        [g_film_held addObject:held];
        g_film_steps = nil;
        return true;
    }
}

bool rn_film_draw_held(int64_t number) {
    if (number < 0 || number >= (int64_t)g_film_held.count) return fail(@"there is no such frame");
    FilmHeld *held = g_film_held[(NSUInteger)number];
    [held.look getBytes:&g_film_look length:sizeof g_film_look];
    g_film_steps = held.steps;
    return rn_film_end();
}

bool rn_film_show(void) {
    if (!g_film_picture) return fail(@"there is no frame");
    g_picture = g_film_picture;
    g_scene_waits = false;
    return true;
}

bool rn_film_read(void) {
    @autoreleasepool {
        if (!g_film_picture) return fail(@"there is no frame");
        NSUInteger row = g_film_wide * 4;
        id<MTLBuffer> out = [g_device newBufferWithLength:row * g_film_high options:MTLResourceStorageModeShared];
        if (!out) return fail(@"cannot allocate the image");
        id<MTLCommandBuffer> commands = [g_queue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
        [blit copyFromTexture:g_film_picture sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0)
                   sourceSize:MTLSizeMake(g_film_wide, g_film_high, 1) toBuffer:out destinationOffset:0
       destinationBytesPerRow:row destinationBytesPerImage:row * g_film_high];
        [blit endEncoding];
        [commands commit];
        [commands waitUntilCompleted];
        if (commands.error) return fail(commands.error.localizedDescription);
        keep_pixels(out.contents, g_film_wide, g_film_high);
        return true;
    }
}

bool rn_film_tile(int64_t number, int64_t columns, int64_t rows) {
    static NSMutableData *sheet;
    static size_t wide, high;
    @autoreleasepool {
        if (columns < 1 || columns > 64 || rows < 1 || rows > 64 || number < 0 || number >= columns * rows)
            return fail(@"a sheet has 1 to 64 columns and rows");
        if (!rn_film_read()) return false;
        NSData *tile = g_pixels;
        size_t w = g_pixels_wide, h = g_pixels_high;
        if (number == 0) {
            if (w * (size_t)columns > 16384 || h * (size_t)rows > 16384) return fail(@"a sheet is at most 16384 pixels wide and high");
            wide = w * (size_t)columns;
            high = h * (size_t)rows;
            sheet = [NSMutableData dataWithLength:wide * high * 4];
        }
        if (!sheet || wide != w * (size_t)columns || high != h * (size_t)rows) return fail(@"the frames of a sheet have one size");
        size_t left = (size_t)(number % columns) * w, top = (size_t)(number / columns) * h;
        for (size_t y = 0; y < h; y++)
            memcpy((uint8_t *)sheet.mutableBytes + ((top + y) * wide + left) * 4, (const uint8_t *)tile.bytes + y * w * 4, w * 4);
        g_pixels = sheet;
        g_pixels_wide = wide;
        g_pixels_high = high;
        return true;
    }
}

// --- Sound and the video file ---

static AVAudioFormat *film_sound_format(void) {
    return [[AVAudioFormat alloc] initWithCommonFormat:AVAudioPCMFormatFloat32 sampleRate:FILM_RATE channels:2 interleaved:YES];
}

bool rn_film_sound(const char *path) {
    @autoreleasepool {
        NSError *error = nil;
        AVURLAsset *asset = [AVURLAsset URLAssetWithURL:[NSURL fileURLWithPath:@(path)] options:nil];
        AVAssetTrack *track = first_track(asset, AVMediaTypeAudio);
        if (!track) return fail([NSString stringWithFormat:@"%s has no sound", path]);
        AVAssetReader *reader = [AVAssetReader assetReaderWithAsset:asset error:&error];
        if (!reader) return fail(error.localizedDescription);
        AVAssetReaderTrackOutput *output = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track outputSettings:@{
            AVFormatIDKey : @(kAudioFormatLinearPCM), AVSampleRateKey : @(FILM_RATE), AVNumberOfChannelsKey : @2,
            AVLinearPCMBitDepthKey : @32, AVLinearPCMIsFloatKey : @YES, AVLinearPCMIsNonInterleaved : @NO, AVLinearPCMIsBigEndianKey : @NO,
        }];
        [reader addOutput:output];
        if (![reader startReading]) return fail(reader.error.localizedDescription);
        NSMutableData *sound = [NSMutableData data];
        for (;;) {
            CMSampleBufferRef part = [output copyNextSampleBuffer];
            if (!part) break;
            CMBlockBufferRef block = CMSampleBufferGetDataBuffer(part);
            size_t length = block ? CMBlockBufferGetDataLength(block) : 0, at = sound.length;
            [sound increaseLengthBy:length];
            if (length > 0) CMBlockBufferCopyDataBytes(block, 0, length, (uint8_t *)sound.mutableBytes + at);
            CFRelease(part);
        }
        if (reader.status == AVAssetReaderStatusFailed) return fail(reader.error.localizedDescription);
        g_film_sound = sound;
        return true;
    }
}

uint64_t rn_film_sound_bytes(void) { return (uint64_t)g_film_sound.bytes; }
int64_t rn_film_sound_length(void) { return (int64_t)g_film_sound.length; }

static AVAudioEngine *g_player_engine;
static AVAudioPlayerNode *g_player;
static double g_player_from;

void rn_film_stop(void) {
    [g_player stop];
    [g_player_engine stop];
    g_player = nil;
    g_player_engine = nil;
}

bool rn_film_play(const uint8_t *sound, int64_t length, double from) {
    @autoreleasepool {
        rn_film_stop();
        const int64_t each = 2 * sizeof(float);
        int64_t skip = (int64_t)(from * FILM_RATE);
        if (length % each != 0 || skip < 0) return fail(@"the sound has the wrong length");
        int64_t count = length / each - skip;
        if (count <= 0) return true;
        // A player node takes one buffer for each channel.
        AVAudioFormat *format = [[AVAudioFormat alloc] initStandardFormatWithSampleRate:FILM_RATE channels:2];
        AVAudioPCMBuffer *buffer = [[AVAudioPCMBuffer alloc] initWithPCMFormat:format frameCapacity:(AVAudioFrameCount)count];
        if (!buffer) return fail(@"cannot allocate the sound");
        buffer.frameLength = (AVAudioFrameCount)count;
        for (int64_t i = 0; i < count; i++)
            for (int c = 0; c < 2; c++)
                memcpy(&buffer.floatChannelData[c][i], sound + (skip + i) * each + c * (int)sizeof(float), sizeof(float));
        NSError *error = nil;
        AVAudioEngine *engine = [AVAudioEngine new];
        AVAudioPlayerNode *player = [AVAudioPlayerNode new];
        [engine attachNode:player];
        [engine connect:player to:engine.mainMixerNode format:format];
        if (![engine startAndReturnError:&error]) return fail(error.localizedDescription);
        [player scheduleBuffer:buffer completionHandler:nil];
        [player play];
        g_player_engine = engine;
        g_player = player;
        g_player_from = from;
        return true;
    }
}

double rn_film_played(void) {
    if (!g_player) return -1;
    AVAudioTime *now = g_player.lastRenderTime, *heard = now ? [g_player playerTimeForNodeTime:now] : nil;
    return g_player_from + (heard ? fmax(0, (double)heard.sampleTime / heard.sampleRate) : 0);
}

static AVAssetWriter *g_writer;
static AVAssetWriterInput *g_writer_video, *g_writer_audio;
static AVAssetWriterInputPixelBufferAdaptor *g_writer_frames;
static CVMetalTextureCacheRef g_writer_textures;
static NSData *g_writer_sound;
static NSUInteger g_writer_sound_at; // in bytes
static NSString *g_writer_path;
static NSURL *g_writer_folder;
static int64_t g_writer_rate, g_writer_count, g_writer_bits;
static CMFormatDescriptionRef g_writer_format; // of the pieces of a joined video, owned

static void remove_writer_folder(void) {
    if (g_writer_folder) [NSFileManager.defaultManager removeItemAtURL:g_writer_folder error:nil];
    g_writer_folder = nil;
}

void rn_film_cancel(void) {
    if (!g_writer) return;
    [g_writer cancelWriting];
    remove_writer_folder();
    g_writer = nil;
    g_writer_video = g_writer_audio = nil;
    g_writer_frames = nil;
    g_writer_sound = nil;
}

static bool writer_failed(void) {
    NSString *reason = g_writer.error.localizedDescription ?: @"the video file cannot be written";
    rn_film_cancel();
    return fail(reason);
}

void rn_film_bits(int64_t bits) { g_writer_bits = MAX(bits, 0); }

uint64_t rn_film_held(int64_t rate) {
    static uint8_t key[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256_CTX all = g_film_key;
    int64_t form[2] = {rate, g_writer_bits};
    CC_SHA256_Update(&all, form, sizeof form);
    CC_SHA256_Final(key, &all);
    return (uint64_t)key;
}

int64_t rn_film_count(void) { return g_writer_count; }

// Starts a file with the pictures that `video` takes, and with sound.
static bool open_writer(const char *path, AVAssetWriterInput *video, int64_t rate, const uint8_t *sound, int64_t length) {
    @autoreleasepool {
        if (g_writer) return fail(@"close the other video first");
        if (rate < 1 || rate > 240 || length < 0 || length % 8 != 0) return fail(@"a video has 1 to 240 frames a second");
        g_writer_path = @(path);
        NSError *error = nil;
        // The system makes this folder on the disk of the film. The writer leaves files of its own in it.
        g_writer_folder = [NSFileManager.defaultManager URLForDirectory:NSItemReplacementDirectory inDomain:NSUserDomainMask
            appropriateForURL:[NSURL fileURLWithPath:g_writer_path] create:YES error:&error];
        if (!g_writer_folder) return fail(error.localizedDescription);
        if (access(g_writer_path.stringByDeletingLastPathComponent.length > 0 ? g_writer_path.stringByDeletingLastPathComponent.fileSystemRepresentation : ".", W_OK) != 0) {
            NSString *reason = [NSString stringWithFormat:@"%@: %s", g_writer_path, strerror(errno)];
            remove_writer_folder();
            return fail(reason);
        }
        g_writer = [AVAssetWriter assetWriterWithURL:[g_writer_folder URLByAppendingPathComponent:@"film.mp4"] fileType:AVFileTypeMPEG4 error:&error];
        if (!g_writer) {
            remove_writer_folder();
            return fail(error.localizedDescription);
        }
        g_writer.shouldOptimizeForNetworkUse = YES;
        g_writer_video = video;
        [g_writer addInput:g_writer_video];
        g_writer_audio = nil;
        g_writer_sound = [NSData dataWithBytes:sound length:(NSUInteger)length];
        g_writer_sound_at = 0;
        if (length > 0) {
            g_writer_audio = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeAudio outputSettings:@{
                AVFormatIDKey : @(kAudioFormatMPEG4AAC), AVSampleRateKey : @(FILM_RATE), AVNumberOfChannelsKey : @2, AVEncoderBitRateKey : @256000,
            }];
            [g_writer addInput:g_writer_audio];
        }
        g_writer_rate = rate;
        g_writer_count = 0;
        if (![g_writer startWriting]) return writer_failed();
        [g_writer startSessionAtSourceTime:kCMTimeZero];
        return true;
    }
}

bool rn_film_open(const char *path, int64_t width, int64_t height, int64_t rate, const uint8_t *sound, int64_t length) {
    @autoreleasepool {
        if (!start_film()) return false;
        if (width < 16 || height < 16 || width > 8192 || height > 8192 || width % 2 || height % 2)
            return fail(@"the sides of a video are even, and 16 to 8192 pixels");
        if (!g_writer_textures && CVMetalTextureCacheCreate(NULL, NULL, g_device, NULL, &g_writer_textures) != kCVReturnSuccess)
            return fail(@"cannot allocate the frames of the video");
        AVAssetWriterInput *video = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo outputSettings:@{
            AVVideoCodecKey : AVVideoCodecTypeH264, AVVideoWidthKey : @(width), AVVideoHeightKey : @(height),
            AVVideoColorPropertiesKey : @{
                AVVideoColorPrimariesKey : AVVideoColorPrimaries_ITU_R_709_2,
                AVVideoTransferFunctionKey : AVVideoTransferFunction_ITU_R_709_2,
                AVVideoYCbCrMatrixKey : AVVideoYCbCrMatrix_ITU_R_709_2,
            },
            AVVideoCompressionPropertiesKey : @{
                AVVideoAverageBitRateKey : @(g_writer_bits > 0 ? (double)g_writer_bits : (double)(width * height * rate) * 0.16 + 2e6),
                AVVideoProfileLevelKey : AVVideoProfileLevelH264HighAutoLevel,
                AVVideoExpectedSourceFrameRateKey : @(rate),
                AVVideoMaxKeyFrameIntervalKey : @(rate * 2),
                // Frames in the order of their times let rn_film_add_piece join files.
                AVVideoAllowFrameReorderingKey : @NO,
            },
        }];
        AVAssetWriterInputPixelBufferAdaptor *frames = [AVAssetWriterInputPixelBufferAdaptor assetWriterInputPixelBufferAdaptorWithAssetWriterInput:video
            sourcePixelBufferAttributes:@{
                (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA), (id)kCVPixelBufferWidthKey : @(width),
                (id)kCVPixelBufferHeightKey : @(height), (id)kCVPixelBufferMetalCompatibilityKey : @YES,
                (id)kCVPixelBufferIOSurfacePropertiesKey : @{},
            }];
        if (!open_writer(path, video, rate, sound, length)) return false;
        g_writer_frames = frames;
        return true;
    }
}

// Gives the writer the sound that it takes now. It takes no more sound when it needs video first,
// and the reverse, so it must know at once that there is no more sound.
static bool add_sound(void) {
    while (g_writer_audio && g_writer_sound_at < g_writer_sound.length) {
        if (g_writer.status != AVAssetWriterStatusWriting) return false;
        if (!g_writer_audio.readyForMoreMediaData) return true;
        NSUInteger bytes = MIN(g_writer_sound.length - g_writer_sound_at, 8 * 4800);
        AVAudioFormat *format = film_sound_format();
        CMBlockBufferRef block = NULL;
        CMSampleBufferRef part = NULL;
        bool made = CMBlockBufferCreateWithMemoryBlock(NULL, NULL, bytes, NULL, NULL, 0, bytes, kCMBlockBufferAssureMemoryNowFlag, &block) == noErr &&
            CMBlockBufferReplaceDataBytes((const uint8_t *)g_writer_sound.bytes + g_writer_sound_at, block, 0, bytes) == noErr &&
            CMAudioSampleBufferCreateReadyWithPacketDescriptions(NULL, block, format.formatDescription, (CMItemCount)(bytes / 8),
                CMTimeMake((int64_t)(g_writer_sound_at / 8), FILM_RATE), NULL, &part) == noErr &&
            [g_writer_audio appendSampleBuffer:part];
        if (part) CFRelease(part);
        if (block) CFRelease(block);
        if (!made) return false;
        g_writer_sound_at += bytes;
        if (g_writer_sound_at == g_writer_sound.length) [g_writer_audio markAsFinished];
    }
    return true;
}

// Waits a moment for the writer, and at most some 60 seconds in all for one frame.
static bool writer_waits(int *turns) {
    if (++*turns > 120000) return false;
    usleep(500);
    return true;
}

bool rn_film_add(void) {
    @autoreleasepool {
        if (!g_writer_frames) return fail(@"open a video first");
        if (!g_film_picture) return fail(@"there is no frame");
        int turns = 0;
        if (!add_sound()) return writer_failed();
        while (!g_writer_video.readyForMoreMediaData)
            if (g_writer.status != AVAssetWriterStatusWriting || !writer_waits(&turns) || !add_sound()) return writer_failed();
        CVPixelBufferRef pixels = NULL;
        CVMetalTextureRef held = NULL;
        if (CVPixelBufferPoolCreatePixelBuffer(NULL, g_writer_frames.pixelBufferPool, &pixels) != kCVReturnSuccess) return writer_failed();
        size_t wide = CVPixelBufferGetWidth(pixels), high = CVPixelBufferGetHeight(pixels);
        bool made = false;
        if (wide == g_film_wide && high == g_film_high &&
            CVMetalTextureCacheCreateTextureFromImage(NULL, g_writer_textures, pixels, NULL, MTLPixelFormatBGRA8Unorm, wide, high, 0, &held) == kCVReturnSuccess) {
            id<MTLCommandBuffer> commands = [g_queue commandBuffer];
            id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
            [blit copyFromTexture:g_film_picture toTexture:CVMetalTextureGetTexture(held)];
            [blit endEncoding];
            [commands commit];
            [commands waitUntilCompleted];
            made = !commands.error && [g_writer_frames appendPixelBuffer:pixels withPresentationTime:CMTimeMake(g_writer_count, (int32_t)g_writer_rate)];
        }
        if (held) CFRelease(held);
        CVPixelBufferRelease(pixels);
        if (!made) return writer_failed();
        g_writer_count += 1;
        return true;
    }
}

// The form of the encoded pictures of a file, which the caller owns, or NULL.
static CMFormatDescriptionRef copy_format(AVAssetTrack *track) {
    __block CMFormatDescriptionRef format = NULL;
    if (!track) return NULL;
    wait_for(^(dispatch_block_t done) {
        [track loadValuesAsynchronouslyForKeys:@[ @"formatDescriptions" ] completionHandler:^{
            if ([track statusOfValueForKey:@"formatDescriptions" error:nil] == AVKeyValueStatusLoaded && track.formatDescriptions.count == 1)
                format = (CMFormatDescriptionRef)CFRetain((__bridge CFTypeRef)track.formatDescriptions[0]);
            done();
        }];
    });
    return format;
}

bool rn_film_open_joined(const char *path, const char *first, int64_t rate, const uint8_t *sound, int64_t length) {
    @autoreleasepool {
        AVURLAsset *asset = [AVURLAsset URLAssetWithURL:[NSURL fileURLWithPath:@(first)] options:nil];
        CMFormatDescriptionRef format = copy_format(first_track(asset, AVMediaTypeVideo));
        if (!format) return fail([NSString stringWithFormat:@"%s has no video", first]);
        AVAssetWriterInput *video = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo outputSettings:nil sourceFormatHint:format];
        if (!open_writer(path, video, rate, sound, length)) {
            CFRelease(format);
            return false;
        }
        if (g_writer_format) CFRelease(g_writer_format);
        g_writer_format = format;
        return true;
    }
}

// Gives the writer some frames of a piece, at the times after those that it has.
static bool add_encoded(CMSampleBufferRef part) {
    CMItemCount count = CMSampleBufferGetNumSamples(part);
    if (count == 0) return true;
    int turns = 0;
    if (!add_sound()) return false;
    while (!g_writer_video.readyForMoreMediaData)
        if (g_writer.status != AVAssetWriterStatusWriting || !writer_waits(&turns) || !add_sound()) return false;
    NSMutableData *times = [NSMutableData dataWithLength:(NSUInteger)count * sizeof(CMSampleTimingInfo)];
    CMSampleTimingInfo *time = times.mutableBytes;
    for (CMItemCount i = 0; i < count; i++)
        time[i] = (CMSampleTimingInfo){CMTimeMake(1, (int32_t)g_writer_rate), CMTimeMake(g_writer_count + i, (int32_t)g_writer_rate), kCMTimeInvalid};
    CMSampleBufferRef moved = NULL;
    bool added = CMSampleBufferCreateCopyWithNewTiming(NULL, part, count, time, &moved) == noErr && [g_writer_video appendSampleBuffer:moved];
    if (moved) CFRelease(moved);
    if (added) g_writer_count += count;
    return added;
}

bool rn_film_add_piece(const char *piece) {
    @autoreleasepool {
        if (!g_writer || g_writer_frames) return fail(@"open a joined video first");
        AVURLAsset *asset = [AVURLAsset URLAssetWithURL:[NSURL fileURLWithPath:@(piece)] options:nil];
        AVAssetTrack *track = first_track(asset, AVMediaTypeVideo);
        CMFormatDescriptionRef format = copy_format(track);
        bool same = format && CMFormatDescriptionEqual(format, g_writer_format);
        if (format) CFRelease(format);
        NSError *error = nil;
        AVAssetReader *reader = same ? [AVAssetReader assetReaderWithAsset:asset error:&error] : nil;
        if (!reader) {
            rn_film_cancel();
            return fail(error ? error.localizedDescription : [NSString stringWithFormat:@"%s does not fit the other pieces of the video", piece]);
        }
        AVAssetReaderTrackOutput *output = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track outputSettings:nil];
        output.alwaysCopiesSampleData = NO;
        [reader addOutput:output];
        bool good = [reader startReading];
        for (CMSampleBufferRef part; good && (part = [output copyNextSampleBuffer]);) {
            good = add_encoded(part);
            CFRelease(part);
        }
        if (reader.status == AVAssetReaderStatusFailed) {
            rn_film_cancel();
            return fail(reader.error.localizedDescription);
        }
        return good || writer_failed();
    }
}

bool rn_film_close(void) {
    @autoreleasepool {
        if (!g_writer) return fail(@"open a video first");
        int turns = 0;
        [g_writer_video markAsFinished];
        while (g_writer_audio && g_writer_sound_at < g_writer_sound.length)
            if (!add_sound() || (g_writer_sound_at < g_writer_sound.length && !writer_waits(&turns))) return writer_failed();
        [g_writer endSessionAtSourceTime:CMTimeMake(g_writer_count, (int32_t)g_writer_rate)];
        wait_for(^(dispatch_block_t done) { [g_writer finishWritingWithCompletionHandler:done]; });
        if (g_writer.status != AVAssetWriterStatusCompleted) return writer_failed();
        NSString *made = g_writer.outputURL.path;
        g_writer = nil;
        g_writer_frames = nil;
        bool moved = rename(made.fileSystemRepresentation, g_writer_path.fileSystemRepresentation) == 0;
        NSString *reason = moved ? nil : [NSString stringWithFormat:@"%@: %s", g_writer_path, strerror(errno)];
        remove_writer_folder();
        return moved || fail(reason);
    }
}
