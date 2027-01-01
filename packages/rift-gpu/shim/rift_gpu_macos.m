// The library `librift_gpu` of gpu.rift for a Mac: the calls that a renderer in Rift needs, on Metal. `web/host.mjs` is the
// same library for a web page. Rift describes what it makes as JSON with the names of WebGPU, gets a number for each
// thing, and gives the commands of a frame as numbers.
//
// A group is a buffer with eight bytes for each binding: the address of a buffer, or the id of a texture, a sampler, or an
// acceleration structure. wgsl.rift writes the structs that read it. The queue holds all memory resident, so a pass names
// only what changes: what the GPU itself writes, and what gets new bytes after it was used. Metal then orders the passes and
// the copies that write it and the passes that read it.
//
// Call all functions on the main thread.

#import <AppKit/AppKit.h>
#import <ImageIO/ImageIO.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#include <stdatomic.h>

static const char prelude[] = {
#embed "prelude.metal.h"
    , 0};

enum { PASS = 1, PIPELINE, GROUP, DRAW, END, COMPUTE, DISPATCH, INDEX, DRAW_INDEXED, DRAW_INDIRECT, DRAW_INDEXED_INDIRECT, DISPATCH_INDIRECT, MOVE_SOLIDS, MOVE_SCENE };
enum { MOST_FRAMES = 3, MOST_PASSES = 96, MOST_TRACKED = 256 };

// --- What Rift makes ---

@interface GPThing : NSObject
@property id<MTLBuffer> buffer;
@property id<MTLTexture> texture;
@property id<MTLSamplerState> sampler;
@property id<MTLRenderPipelineState> render;
@property id<MTLComputePipelineState> compute;
@property id<MTLDepthStencilState> depth;
@property id<MTLAccelerationStructure> solid;
@property MTLAccelerationStructureDescriptor *form; // of a solid that moves, or of a scene
@property id<MTLBuffer> room;                       // that the GPU needs to make or move it
@property id<MTLBuffer> places;                     // of the solids of a scene
@property NSDictionary<NSNumber *, NSNumber *> *numbers; // of the solids of a scene
@property NSArray *entries;  // of a layout, or the solids of a scene
@property NSDictionary *how; // of a pass
@property NSString *name;
// What the GPU writes among the things of a group.
@property NSArray<id<MTLResource>> *reads;
@property NSArray<id<MTLResource>> *writes;
@property NSArray *held;
@property BOOL written; // by the GPU
@property BOOL changed; // by copies after it was used: see `changes`
@property BOOL used;    // in commands that the GPU got
@property MTLCullMode cull;
@property MTLPrimitiveType shape;
@property float bias;
@property float slope;
@property MTLSize size;
@end
@implementation GPThing
@end

static id<MTLDevice> device;
static id<MTLCommandQueue> queue;
static id<MTLResidencySet> resident;
static BOOL residency_changed;
static NSMutableDictionary<NSNumber *, GPThing *> *things;
static NSMutableDictionary<NSString *, id<MTLLibrary>> *libraries;
static NSMutableDictionary<NSString *, NSDictionary *> *sizes;
static NSMutableArray *staged; // copies to do before the next commands, added from several threads: see `stage`
static int64_t last;
static char *failed;
static id<MTLTexture> screen;
static dispatch_semaphore_t frames;
static id<MTLCommandBuffer> latest;

// The times of the passes of the last frame that the GPU ended.
static id<MTLCounterSampleBuffer> counters[MOST_FRAMES];
static int64_t frame_number;
static NSArray *times;

static void fail(NSString *text) {
    if (failed) return;
    failed = strdup(text.UTF8String);
}

static const char *kept(NSString *text) {
    static char *all[4];
    static int next;
    next = (next + 1) % 4;
    free(all[next]);
    return all[next] = strdup(text.UTF8String);
}

const char *gp_error(void) { return failed ? failed : ""; }

static NSString *text_of(id value) {
    return [[NSString alloc] initWithData:[NSJSONSerialization dataWithJSONObject:value options:0 error:nil] encoding:NSUTF8StringEncoding];
}

static id json(const char *text) {
    NSError *error = nil;
    id value = [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:text length:strlen(text)] options:0 error:&error];
    if (!value) fail([NSString stringWithFormat:@"The description is not JSON: %s", text]);
    return value;
}

static int64_t keep(GPThing *thing) {
    things[@(++last)] = thing;
    return last;
}

static GPThing *get(int64_t own) {
    GPThing *thing = things[@(own)];
    if (!thing) fail([NSString stringWithFormat:@"There is no thing %lld on the GPU.", own]);
    return thing;
}

static void hold(id<MTLAllocation> thing) {
    [resident addAllocation:thing];
    residency_changed = YES;
}

typedef void (^Copy)(id<MTLBlitCommandEncoder>);

static void stage(Copy copy) {
    @synchronized(staged) { [staged addObject:copy]; }
}

// Encodes the copies that wait, for commands that read what they write.
static void encode_staged(id<MTLCommandBuffer> commands) {
    NSArray *all;
    @synchronized(staged) {
        all = [staged copy];
        [staged removeAllObjects];
    }
    if (all.count == 0) return;
    id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
    for (Copy copy in all) copy(blit);
    [blit endEncoding];
}

static BOOL start(void) {
    if (device) return YES;
    device = MTLCreateSystemDefaultDevice();
    if (!device || ![device supportsFamily:MTLGPUFamilyMetal3]) {
        device = nil;
        fail(@"This computer has no GPU that Metal 3 can use.");
        return NO;
    }
    queue = [device newCommandQueue];
    MTLResidencySetDescriptor *how = [MTLResidencySetDescriptor new];
    how.initialCapacity = 1024;
    NSError *error = nil;
    resident = [device newResidencySetWithDescriptor:how error:&error];
    if (!resident) {
        fail(error.localizedDescription);
        return NO;
    }
    [queue addResidencySet:resident];
    things = [NSMutableDictionary new];
    libraries = [NSMutableDictionary new];
    sizes = [NSMutableDictionary new];
    staged = [NSMutableArray new];
    times = @[];
    frames = dispatch_semaphore_create(MOST_FRAMES);
    if ([device supportsCounterSampling:MTLCounterSamplingPointAtStageBoundary]) {
        for (id<MTLCounterSet> set in device.counterSets) {
            if (![set.name isEqualToString:MTLCommonCounterSetTimestamp]) continue;
            MTLCounterSampleBufferDescriptor *d = [MTLCounterSampleBufferDescriptor new];
            d.counterSet = set;
            d.storageMode = MTLStorageModeShared;
            d.sampleCount = MOST_PASSES * 2;
            for (int i = 0; i < MOST_FRAMES; i++) counters[i] = [device newCounterSampleBufferWithDescriptor:d error:nil];
        }
    }
    return YES;
}

// --- Buffers and textures ---

int64_t gp_room(const char *kind, int64_t length) {
    if (!start()) return 0;
    GPThing *t = [GPThing new];
    t.buffer = [device newBufferWithLength:(NSUInteger)MAX(length, 16) options:MTLResourceStorageModeShared];
    if (!t.buffer) {
        fail([NSString stringWithFormat:@"The GPU has no room for a buffer of %lld bytes.", length]);
        return 0;
    }
    t.written = !strcmp(kind, "shared");
    hold(t.buffer);
    return keep(t);
}

// Says that a thing gets new bytes after the GPU used it, so each pass that reads it names it from now on. The passes before
// did not name it, so the first copy waits until they are done.
static void changes(GPThing *t) {
    if (t.written || t.changed) return;
    t.changed = YES;
    [latest waitUntilCompleted];
}

// Bytes go to a buffer at once while the GPU has not used it, and else with the next commands, after those it has.
void gp_write_at(int64_t own, int64_t at, const uint8_t *bytes, int64_t length) {
    @autoreleasepool {
        GPThing *t = get(own);
        if (!t || length == 0) return;
        if (at < 0 || (NSUInteger)(at + length) > t.buffer.length) return fail(@"The bytes do not fit in the buffer.");
        if (!t.used) {
            memcpy((uint8_t *)t.buffer.contents + at, bytes, (size_t)length);
            return;
        }
        changes(t);
        id<MTLBuffer> from = [device newBufferWithBytes:bytes length:(NSUInteger)length options:MTLResourceStorageModeShared];
        id<MTLBuffer> to = t.buffer;
        stage(^(id<MTLBlitCommandEncoder> blit) {
            [blit copyFromBuffer:from sourceOffset:0 toBuffer:to destinationOffset:(NSUInteger)at size:(NSUInteger)length];
        });
    }
}

void gp_write(int64_t own, const uint8_t *bytes, int64_t length) { gp_write_at(own, 0, bytes, length); }

int64_t gp_buffer(const char *kind, const uint8_t *bytes, int64_t length) {
    int64_t made = gp_room(kind, length);
    if (made) gp_write(made, bytes, length);
    return made;
}

// The first whole numbers in a buffer, as a list in JSON, after the GPU did all that it got.
const char *gp_numbers(int64_t own, int64_t count) {
    @autoreleasepool {
        [latest waitUntilCompleted];
        GPThing *t = get(own);
        NSMutableArray *all = [NSMutableArray new];
        const uint32_t *from = t.buffer.contents;
        for (NSUInteger i = 0; t && i < (NSUInteger)MAX(count, 0) && i < t.buffer.length / 4; i++) [all addObject:@(from[i])];
        return kept(text_of(all));
    }
}

typedef struct {
    MTLPixelFormat format;
    int bytes; // of a pixel, or of a block of 16 pixels
    BOOL blocks;
} Format;

static Format format_of(NSString *name) {
    static NSDictionary<NSString *, NSArray *> *all;
    if (!all)
        all = @{
            @"canvas" : @[ @(MTLPixelFormatBGRA8Unorm), @4 ],
            @"r8unorm" : @[ @(MTLPixelFormatR8Unorm), @1 ],
            @"rg8unorm" : @[ @(MTLPixelFormatRG8Unorm), @2 ],
            @"rgba8unorm" : @[ @(MTLPixelFormatRGBA8Unorm), @4 ],
            @"rgba8unorm-srgb" : @[ @(MTLPixelFormatRGBA8Unorm_sRGB), @4 ],
            @"rgba8snorm" : @[ @(MTLPixelFormatRGBA8Snorm), @4 ],
            @"bgra8unorm" : @[ @(MTLPixelFormatBGRA8Unorm), @4 ],
            @"rgb10a2unorm" : @[ @(MTLPixelFormatRGB10A2Unorm), @4 ],
            @"rg11b10ufloat" : @[ @(MTLPixelFormatRG11B10Float), @4 ],
            @"r16float" : @[ @(MTLPixelFormatR16Float), @2 ],
            @"rg16float" : @[ @(MTLPixelFormatRG16Float), @4 ],
            @"rgba16float" : @[ @(MTLPixelFormatRGBA16Float), @8 ],
            @"r32float" : @[ @(MTLPixelFormatR32Float), @4 ],
            @"rg32float" : @[ @(MTLPixelFormatRG32Float), @8 ],
            @"rgba32float" : @[ @(MTLPixelFormatRGBA32Float), @16 ],
            @"r32uint" : @[ @(MTLPixelFormatR32Uint), @4 ],
            @"rg32uint" : @[ @(MTLPixelFormatRG32Uint), @8 ],
            @"rgba32uint" : @[ @(MTLPixelFormatRGBA32Uint), @16 ],
            @"depth32float" : @[ @(MTLPixelFormatDepth32Float), @4 ],
            @"bc1-rgba-unorm-srgb" : @[ @(MTLPixelFormatBC1_RGBA_sRGB), @8, @YES ],
            @"bc4-r-unorm" : @[ @(MTLPixelFormatBC4_RUnorm), @8, @YES ],
            @"bc5-rg-unorm" : @[ @(MTLPixelFormatBC5_RGUnorm), @16, @YES ],
            @"bc7-rgba-unorm" : @[ @(MTLPixelFormatBC7_RGBAUnorm), @16, @YES ],
            @"bc7-rgba-unorm-srgb" : @[ @(MTLPixelFormatBC7_RGBAUnorm_sRGB), @16, @YES ],
        };
    NSArray *f = all[name];
    if (!f) fail([NSString stringWithFormat:@"There is no format %@.", name]);
    return (Format){[f[0] unsignedIntegerValue], [f[1] intValue], f.count > 2};
}

int64_t gp_texture(const char *text) {
    @autoreleasepool {
        if (!start()) return 0;
        NSDictionary *how = json(text);
        NSArray<NSNumber *> *size = how[@"size"];
        NSArray<NSString *> *usage = how[@"usage"];
        MTLTextureDescriptor *d = [MTLTextureDescriptor new];
        d.pixelFormat = format_of(how[@"format"]).format;
        d.width = size[0].unsignedIntegerValue;
        d.height = size[1].unsignedIntegerValue;
        NSUInteger deep = size.count > 2 ? size[2].unsignedIntegerValue : 1;
        d.mipmapLevelCount = [how[@"mipLevelCount"] unsignedIntegerValue] ?: 1;
        d.sampleCount = [how[@"sampleCount"] unsignedIntegerValue] ?: 1;
        if ([how[@"dimension"] isEqual:@"3d"]) {
            d.textureType = MTLTextureType3D;
            d.depth = deep;
        } else {
            d.arrayLength = deep;
            d.textureType = d.sampleCount > 1 ? MTLTextureType2DMultisample : MTLTextureType2DArray;
        }
        d.usage = 0;
        BOOL written = NO;
        BOOL filled = NO;
        BOOL passing = NO;
        for (NSString *u in usage) {
            if ([u isEqual:@"sample"]) d.usage |= MTLTextureUsageShaderRead;
            if ([u isEqual:@"draw"]) d.usage |= MTLTextureUsageRenderTarget;
            if ([u isEqual:@"store"]) d.usage |= MTLTextureUsageShaderWrite | MTLTextureUsageShaderRead;
            if ([u isEqual:@"write"]) filled = YES;
            if ([u isEqual:@"pass"]) passing = YES;
            written |= [u isEqual:@"draw"] || [u isEqual:@"store"];
        }
        // What only one pass needs takes no memory.
        d.storageMode = filled ? MTLStorageModeShared : passing ? MTLStorageModeMemoryless : MTLStorageModePrivate;
        GPThing *t = [GPThing new];
        t.texture = [device newTextureWithDescriptor:d];
        if (!t.texture) {
            fail([NSString stringWithFormat:@"The GPU cannot make the texture %s.", text]);
            return 0;
        }
        t.written = written;
        t.name = how[@"format"];
        if (!passing) hold(t.texture);
        return keep(t);
    }
}

static void fill(GPThing *t, NSUInteger layer, NSUInteger mip, const void *bytes, NSUInteger row) {
    id<MTLTexture> texture = t.texture;
    Format f = format_of(t.name);
    NSUInteger wide = MAX(texture.width >> mip, 1), high = MAX(texture.height >> mip, 1);
    NSUInteger rows = f.blocks ? (high + 3) / 4 : high;
    if (!t.used) {
        [texture replaceRegion:MTLRegionMake2D(0, 0, wide, high) mipmapLevel:mip slice:layer withBytes:bytes bytesPerRow:row bytesPerImage:row * rows];
        return;
    }
    changes(t);
    id<MTLBuffer> from = [device newBufferWithBytes:bytes length:row * rows options:MTLResourceStorageModeShared];
    stage(^(id<MTLBlitCommandEncoder> blit) {
        [blit copyFromBuffer:from sourceOffset:0 sourceBytesPerRow:row sourceBytesPerImage:row * rows sourceSize:MTLSizeMake(wide, high, 1)
                   toTexture:texture destinationSlice:layer destinationLevel:mip destinationOrigin:MTLOriginMake(0, 0, 0)];
    });
}

void gp_texture_write(int64_t own, const uint8_t *bytes, int64_t length, int64_t mip, int64_t row, int64_t layer) {
    @autoreleasepool {
        GPThing *t = get(own);
        if (!t) return;
        BOOL blocks = format_of(t.name).blocks;
        NSUInteger high = MAX(t.texture.height >> mip, 1);
        if ((int64_t)((blocks ? (high + 3) / 4 : high) * (NSUInteger)row) > length) return fail(@"The texture needs more bytes.");
        fill(t, (NSUInteger)layer, (NSUInteger)mip, bytes, (NSUInteger)row);
    }
}

// --- Pictures from files ---

static float light_of[256];
static uint8_t byte_of[4096];

static void learn_light(void) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        for (int i = 0; i < 256; i++) {
            float v = (float)i / 255;
            light_of[i] = v <= 0.04045f ? v / 12.92f : powf((v + 0.055f) / 1.055f, 2.4f);
        }
        for (int i = 0; i < 4096; i++) {
            float v = (float)i / 4095;
            byte_of[i] = (uint8_t)lroundf(255 * (v <= 0.0031308f ? v * 12.92f : 1.055f * powf(v, 1 / 2.4f) - 0.055f));
        }
    });
}

// The pixels of a file at a size, with no change of their colours. Returns NULL when the file is not a picture.
static uint8_t *pixels_of(NSString *path, NSUInteger wide, NSUInteger high) {
    CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:path], NULL);
    if (!source) return NULL;
    CGImageRef picture = CGImageSourceCreateImageAtIndex(source, 0, NULL);
    CFRelease(source);
    if (!picture) return NULL;
    uint8_t *pixels = calloc(wide * high, 4);
    // The context and the picture have the same space, so nothing changes the numbers.
    CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
    BOOL grey = CGColorSpaceGetModel(CGImageGetColorSpace(picture)) == kCGColorSpaceModelMonochrome;
    if (!grey) {
        CGImageRef plain = CGImageCreateCopyWithColorSpace(picture, space);
        if (plain) {
            CGImageRelease(picture);
            picture = plain;
        }
    }
    CGImageAlphaInfo alpha = CGImageGetAlphaInfo(picture);
    BOOL clear = alpha != kCGImageAlphaNone && alpha != kCGImageAlphaNoneSkipFirst && alpha != kCGImageAlphaNoneSkipLast;
    CGContextRef context = CGBitmapContextCreate(pixels, wide, high, 8, wide * 4, space, (CGBitmapInfo)(clear ? kCGImageAlphaPremultipliedLast : kCGImageAlphaNoneSkipLast));
    CGContextSetInterpolationQuality(context, kCGInterpolationHigh);
    CGContextSetBlendMode(context, kCGBlendModeCopy);
    CGContextDrawImage(context, CGRectMake(0, 0, wide, high), picture);
    CGContextRelease(context);
    CGColorSpaceRelease(space);
    CGImageRelease(picture);
    for (NSUInteger i = 0; i < wide * high; i++) {
        uint8_t *p = pixels + i * 4;
        if (!clear) p[3] = 255;
        else if (p[3] > 0 && p[3] < 255)
            for (int k = 0; k < 3; k++) p[k] = (uint8_t)MIN(255, (p[k] * 255 + p[3] / 2) / p[3]);
    }
    return pixels;
}

// The next smaller size. Colours are added as light, and a pixel counts as much as it covers.
static uint8_t *halved(const uint8_t *from, NSUInteger wide, NSUInteger high, BOOL color) {
    NSUInteger w = MAX(wide / 2, 1), h = MAX(high / 2, 1);
    uint8_t *to = malloc(w * h * 4);
    dispatch_apply(h, DISPATCH_APPLY_AUTO, ^(size_t y) {
        for (NSUInteger x = 0; x < w; x++) {
            float sum[4] = {0}, all = 0;
            for (NSUInteger k = 0; k < 4; k++) {
                const uint8_t *p = from + 4 * (MIN(y * 2 + k / 2, high - 1) * wide + MIN(x * 2 + k % 2, wide - 1));
                float much = color ? (float)p[3] + 0.01f : 1;
                for (int c = 0; c < 3; c++) sum[c] += (color ? light_of[p[c]] : (float)p[c] / 255) * much;
                sum[3] += p[3];
                all += much;
            }
            uint8_t *q = to + 4 * (y * w + x);
            for (int c = 0; c < 3; c++) q[c] = color ? byte_of[(int)(sum[c] / all * 4095 + 0.5f)] : (uint8_t)(sum[c] / all * 255 + 0.5f);
            q[3] = (uint8_t)(sum[3] / 4 + 0.5f);
        }
    });
    return to;
}

// The part of the pixels that a cutout keeps, when the alpha is `more` times as large.
static float covered(const uint8_t *p, NSUInteger count, float more, float edge) {
    NSUInteger kept = 0;
    for (NSUInteger i = 0; i < count; i++) kept += p[i * 4 + 3] * more >= edge * 255;
    return (float)kept / (float)count;
}

// Fills all sizes of a layer, and frees the pixels.
static void fill_all(GPThing *t, NSUInteger layer, uint8_t *pixels, BOOL color, float edge) {
    NSUInteger wide = t.texture.width, high = t.texture.height;
    float whole = edge > 0 ? covered(pixels, wide * high, 1, edge) : 0;
    for (NSUInteger mip = 0; mip < t.texture.mipmapLevelCount; mip++) {
        if (whole > 0 && mip > 0) {
            float low = 0.25f, top = 4;
            for (int i = 0; i < 12; i++) {
                float middle = (low + top) / 2;
                if (covered(pixels, wide * high, middle, edge) < whole) low = middle;
                else top = middle;
            }
            uint8_t *better = malloc(wide * high * 4);
            memcpy(better, pixels, wide * high * 4);
            for (NSUInteger i = 0; i < wide * high; i++) better[i * 4 + 3] = (uint8_t)MIN(255, better[i * 4 + 3] * top);
            fill(t, layer, mip, better, wide * 4);
            free(better);
        } else {
            fill(t, layer, mip, pixels, wide * 4);
        }
        uint8_t *next = halved(pixels, wide, high, color);
        free(pixels);
        pixels = next;
        wide = MAX(wide / 2, 1);
        high = MAX(high / 2, 1);
    }
    free(pixels);
}

// Puts one part of the pixels of a file into a part of others.
static BOOL put_part(uint8_t *pixels, NSString *path, NSUInteger wide, NSUInteger high, int from, int to) {
    uint8_t *other = pixels_of(path, wide, high);
    if (!other) return NO;
    for (NSUInteger i = 0; i < wide * high; i++) pixels[i * 4 + to] = other[i * 4 + from];
    free(other);
    return YES;
}

// The next smaller size of normals in x and y, with a roughness that grows where the normals differ (Toksvig), so that
// small bumps far away do not glitter.
static uint8_t *halved_normals(const uint8_t *from, NSUInteger wide, NSUInteger high) {
    NSUInteger w = MAX(wide / 2, 1), h = MAX(high / 2, 1);
    uint8_t *to = malloc(w * h * 4);
    dispatch_apply(h, DISPATCH_APPLY_AUTO, ^(size_t y) {
        for (NSUInteger x = 0; x < w; x++) {
            float n[3] = {0}, rough = 0, gaps = 0;
            for (NSUInteger k = 0; k < 4; k++) {
                const uint8_t *p = from + 4 * (MIN(y * 2 + k / 2, high - 1) * wide + MIN(x * 2 + k % 2, wide - 1));
                float a = (float)p[0] / 127.5f - 1, b = (float)p[1] / 127.5f - 1;
                n[0] += a / 4;
                n[1] += b / 4;
                n[2] += sqrtf(MAX(1 - a * a - b * b, 0)) / 4;
                rough += powf((float)p[2] / 255, 4) / 4;
                gaps += (float)p[3] / 4;
            }
            float size = MIN(sqrtf(n[0] * n[0] + n[1] * n[1] + n[2] * n[2]), 1);
            float wider = MIN(rough + (1 - size) * 0.5f, 1);
            uint8_t *q = to + 4 * (y * w + x);
            q[0] = (uint8_t)((n[0] / MAX(size, 0.01f) + 1) * 127.5f + 0.5f);
            q[1] = (uint8_t)((n[1] / MAX(size, 0.01f) + 1) * 127.5f + 0.5f);
            q[2] = (uint8_t)(powf(wider, 0.25f) * 255 + 0.5f);
            q[3] = (uint8_t)(gaps + 0.5f);
        }
    });
    return to;
}

static dispatch_group_t loading;
static _Atomic(char *) not_loaded;

// Fills a layer of two textures from the pictures of a scanned material, while the program goes on: `color` with the
// colours and the cover, and `detail` with the normals in x and y, the roughness, and the light in gaps. `text` is a list of
// four paths: the colours, the cover, the normals, and the rest. The second can be an
// empty text, and the last picture has the light in gaps in red and the roughness in green.
void gp_material(int64_t color, int64_t detail, int64_t layer, const char *text) {
    @autoreleasepool {
        GPThing *c = get(color), *d = get(detail);
        NSArray<NSString *> *paths = json(text);
        if (!c || !d || !paths) return;
        learn_light();
        if (!loading) loading = dispatch_group_create();
        static dispatch_queue_t workers;
        if (!workers) workers = dispatch_queue_create("gp_material", dispatch_queue_attr_make_with_autorelease_frequency(DISPATCH_QUEUE_CONCURRENT, DISPATCH_AUTORELEASE_FREQUENCY_WORK_ITEM));
        NSString *alpha = paths[1], *normal = paths[2], *rough = paths[3], *first = paths[0];
        dispatch_group_async(loading, workers, ^{
            NSUInteger wide = c.texture.width, high = c.texture.height;
            uint8_t *pixels = pixels_of(first, wide, high);
            BOOL cutout = alpha.length > 0;
            if (!pixels || (cutout && !put_part(pixels, alpha, wide, high, 0, 3))) {
                atomic_store(&not_loaded, strdup(first.UTF8String));
                free(pixels);
                return;
            }
            fill_all(c, (NSUInteger)layer, pixels, YES, cutout ? 0.5f : 0);
        });
        dispatch_group_async(loading, workers, ^{
            NSUInteger wide = d.texture.width, high = d.texture.height;
            uint8_t *pixels = pixels_of(normal, wide, high);
            if (!pixels || !put_part(pixels, rough, wide, high, 0, 3) || !put_part(pixels, rough, wide, high, 1, 2)) {
                atomic_store(&not_loaded, strdup(normal.UTF8String));
                free(pixels);
                return;
            }
            for (NSUInteger mip = 0; mip < d.texture.mipmapLevelCount; mip++) {
                fill(d, (NSUInteger)layer, mip, pixels, wide * 4);
                uint8_t *next = halved_normals(pixels, wide, high);
                free(pixels);
                pixels = next;
                wide = MAX(wide / 2, 1);
                high = MAX(high / 2, 1);
            }
            free(pixels);
        });
    }
}

// Waits for the materials.
bool gp_loaded(void) {
    if (loading) dispatch_group_wait(loading, DISPATCH_TIME_FOREVER);
    char *path = atomic_exchange(&not_loaded, NULL);
    if (path) fail([NSString stringWithFormat:@"The picture %s or one of its material cannot be read.", path]);
    free(path);
    return !failed;
}

// Fills all sizes of a layer of an `rgba8unorm` or `rgba8unorm-srgb` texture from a file. With `edge` above 0, each
// smaller size keeps the part of the pixels whose alpha is above it, so leaves do not get thin far away.
bool gp_picture(int64_t own, int64_t layer, const char *path, double edge) {
    @autoreleasepool {
        GPThing *t = get(own);
        if (!t) return false;
        learn_light();
        BOOL color = [t.name hasSuffix:@"srgb"];
        NSUInteger wide = t.texture.width, high = t.texture.height;
        uint8_t *pixels = pixels_of(@(path), wide, high);
        if (!pixels) return false;
        fill_all(t, (NSUInteger)layer, pixels, color, (float)edge);
        return true;
    }
}

// --- Samplers, layouts, and groups ---

static MTLCompareFunction compare_of(NSString *name) {
    NSArray *all = @[ @"never", @"less", @"equal", @"less-equal", @"greater", @"not-equal", @"greater-equal", @"always" ];
    NSUInteger i = name ? [all indexOfObject:name] : NSNotFound;
    return i == NSNotFound ? MTLCompareFunctionAlways : (MTLCompareFunction)i;
}

int64_t gp_sampler(const char *text) {
    @autoreleasepool {
        if (!start()) return 0;
        NSDictionary *how = json(text);
        MTLSamplerDescriptor *d = [MTLSamplerDescriptor new];
        MTLSamplerAddressMode (^mode)(NSString *) = ^(NSString *name) {
            if ([name isEqual:@"repeat"]) return MTLSamplerAddressModeRepeat;
            return [name isEqual:@"mirror-repeat"] ? MTLSamplerAddressModeMirrorRepeat : MTLSamplerAddressModeClampToEdge;
        };
        d.sAddressMode = mode(how[@"addressModeU"]);
        d.tAddressMode = mode(how[@"addressModeV"]);
        d.rAddressMode = mode(how[@"addressModeW"]);
        d.magFilter = [how[@"magFilter"] isEqual:@"linear"] ? MTLSamplerMinMagFilterLinear : MTLSamplerMinMagFilterNearest;
        d.minFilter = [how[@"minFilter"] isEqual:@"linear"] ? MTLSamplerMinMagFilterLinear : MTLSamplerMinMagFilterNearest;
        d.mipFilter = [how[@"mipmapFilter"] isEqual:@"linear"] ? MTLSamplerMipFilterLinear : MTLSamplerMipFilterNearest;
        d.maxAnisotropy = [how[@"maxAnisotropy"] unsignedIntegerValue] ?: 1;
        if (how[@"compare"]) d.compareFunction = compare_of(how[@"compare"]);
        d.supportArgumentBuffers = YES;
        GPThing *t = [GPThing new];
        t.sampler = [device newSamplerStateWithDescriptor:d];
        return keep(t);
    }
}

int64_t gp_layout(const char *text) {
    @autoreleasepool {
        if (!start()) return 0;
        GPThing *t = [GPThing new];
        t.entries = json(text);
        return keep(t);
    }
}

static MTLTextureType shape_of(NSString *dimension) {
    if ([dimension isEqual:@"2d-array"]) return MTLTextureType2DArray;
    if ([dimension isEqual:@"3d"]) return MTLTextureType3D;
    if ([dimension isEqual:@"cube"]) return MTLTextureTypeCube;
    return MTLTextureType2D;
}

static id<MTLTexture> view_of(GPThing *t, NSDictionary *how) {
    MTLTextureType shape = shape_of(how[@"dimension"]);
    NSUInteger mip = [how[@"baseMipLevel"] unsignedIntegerValue], layer = [how[@"baseArrayLayer"] unsignedIntegerValue];
    NSUInteger mips = [how[@"mipLevelCount"] unsignedIntegerValue] ?: t.texture.mipmapLevelCount - mip;
    if (shape == MTLTextureType3D && mips == t.texture.mipmapLevelCount) return t.texture;
    NSUInteger layers = shape == MTLTextureType2DArray ? ([how[@"arrayLayerCount"] unsignedIntegerValue] ?: t.texture.arrayLength - layer) : 1;
    return [t.texture newTextureViewWithPixelFormat:t.texture.pixelFormat textureType:shape levels:NSMakeRange(mip, mips) slices:NSMakeRange(layer, layers)];
}

int64_t gp_group(int64_t layout, const char *text) {
    @autoreleasepool {
        GPThing *shape = get(layout);
        NSArray<NSDictionary *> *items = json(text);
        if (!shape || !items) return 0;
        NSUInteger most = 0;
        for (NSDictionary *item in items) most = MAX(most, [item[@"binding"] unsignedIntegerValue]);
        GPThing *t = [GPThing new];
        // A shader can name more bindings than the pipeline of this group uses, and its struct then has room for them.
        t.buffer = [device newBufferWithLength:MAX(most + 1, 64) * 8 options:MTLResourceStorageModeShared];
        uint64_t *places = t.buffer.contents;
        NSMutableArray *reads = [NSMutableArray new], *writes = [NSMutableArray new], *held = [NSMutableArray new];
        NSMutableDictionary *entries = [NSMutableDictionary new];
        for (NSDictionary *e in shape.entries) entries[e[@"binding"]] = e;
        for (NSDictionary *item in items) {
            uint64_t *place = places + [item[@"binding"] unsignedIntegerValue];
            NSDictionary *entry = entries[item[@"binding"]];
            NSDictionary *seen = item[@"texture"];
            GPThing *thing = get([(seen ? seen[@"texture"] : item[@"buffer"] ?: item[@"sampler"] ?: item[@"scene"]) longLongValue]);
            if (!thing) return 0;
            [held addObject:thing];
            BOOL writes_it = entry[@"storageTexture"] || [entry[@"buffer"][@"type"] isEqual:@"storage"];
            if (item[@"buffer"]) {
                *place = thing.buffer.gpuAddress;
                if (thing.written || writes_it) [writes_it ? writes : reads addObject:thing.buffer];
            } else if (seen) {
                id<MTLTexture> view = view_of(thing, seen);
                if (!view) {
                    fail([NSString stringWithFormat:@"The GPU cannot make the view %@.", text_of(seen)]);
                    return 0;
                }
                [held addObject:view];
                *place = view.gpuResourceID._impl;
                if (thing.written) [writes_it ? writes : reads addObject:thing.texture];
            } else if (item[@"sampler"]) {
                *place = thing.sampler.gpuResourceID._impl;
            } else {
                *place = thing.solid.gpuResourceID._impl;
                // Rays wait for the solids that move and for the scene that is made again after them.
                BOOL moves = NO;
                for (GPThing *solid in thing.entries) {
                    if (!solid.written) continue;
                    moves = YES;
                    [reads addObject:solid.solid];
                }
                if (moves) [reads addObject:thing.solid];
            }
        }
        if (reads.count > MOST_TRACKED || writes.count > MOST_TRACKED) {
            fail(@"A group has more things that the GPU writes than a pass can name.");
            return 0;
        }
        t.reads = reads;
        t.writes = writes;
        t.held = held;
        hold(t.buffer);
        return keep(t);
    }
}

// --- Shaders, pipelines, and passes ---

// `text` is what wgsl.rift wrote, and `workgroups` has the size of the workgroup of each compute function.
bool gp_shader(const char *name, const char *text, const char *workgroups) {
    @autoreleasepool {
        if (!start()) return false;
        MTLCompileOptions *how = [MTLCompileOptions new];
        how.languageVersion = MTLLanguageVersion3_1;
        how.mathMode = MTLMathModeFast;
        NSError *error = nil;
        id<MTLLibrary> library = [device newLibraryWithSource:[NSString stringWithFormat:@"%s%s", prelude, text] options:how error:&error];
        if (!library) {
            fail([NSString stringWithFormat:@"%s: %@", name, error.localizedDescription]);
            return false;
        }
        libraries[@(name)] = library;
        sizes[@(name)] = json(workgroups);
        return true;
    }
}

static MTLBlendFactor factor_of(NSString *name) {
    static NSDictionary *all;
    if (!all)
        all = @{
            @"zero" : @(MTLBlendFactorZero),
            @"one" : @(MTLBlendFactorOne),
            @"src-alpha" : @(MTLBlendFactorSourceAlpha),
            @"one-minus-src-alpha" : @(MTLBlendFactorOneMinusSourceAlpha),
            @"dst" : @(MTLBlendFactorDestinationColor),
            @"src" : @(MTLBlendFactorSourceColor),
        };
    return [all[name] unsignedIntegerValue];
}

static id<MTLFunction> function_of(NSString *shader, NSString *name) {
    id<MTLLibrary> library = libraries[shader];
    if (!library) fail([NSString stringWithFormat:@"There is no shader %@.", shader]);
    id<MTLFunction> f = [library newFunctionWithName:name];
    if (library && !f) fail([NSString stringWithFormat:@"The shader %@ has no function %@.", shader, name]);
    return f;
}

int64_t gp_pipeline(const char *text) {
    @autoreleasepool {
        if (!start()) return 0;
        NSDictionary *how = json(text);
        NSString *shader = how[@"shader"];
        GPThing *t = [GPThing new];
        NSError *error = nil;
        if (how[@"compute"]) {
            t.name = how[@"compute"];
            id<MTLFunction> f = function_of(shader, t.name);
            if (!f) return 0;
            NSArray<NSNumber *> *size = sizes[shader][t.name];
            t.size = MTLSizeMake(size[0].unsignedIntegerValue, size[1].unsignedIntegerValue, size[2].unsignedIntegerValue);
            t.compute = [device newComputePipelineStateWithFunction:f error:&error];
            if (!t.compute) {
                fail([NSString stringWithFormat:@"%@: %@", t.name, error.localizedDescription]);
                return 0;
            }
            if (t.compute.maxTotalThreadsPerThreadgroup < t.size.width * t.size.height * t.size.depth) {
                fail([NSString stringWithFormat:@"The workgroup of %@ is too large for the GPU.", t.name]);
                return 0;
            }
            return keep(t);
        }
        t.name = how[@"vertex"];
        MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
        d.label = t.name;
        d.vertexFunction = function_of(shader, t.name);
        if (!d.vertexFunction) return 0;
        if (how[@"fragment"]) {
            d.fragmentFunction = function_of(shader, how[@"fragment"]);
            if (!d.fragmentFunction) return 0;
            NSArray<NSDictionary *> *targets = how[@"targets"];
            for (NSUInteger i = 0; i < targets.count; i++) {
                MTLRenderPipelineColorAttachmentDescriptor *c = d.colorAttachments[i];
                c.pixelFormat = format_of(targets[i][@"format"]).format;
                NSDictionary *blend = targets[i][@"blend"];
                if (!blend) continue;
                c.blendingEnabled = YES;
                c.sourceRGBBlendFactor = factor_of(blend[@"color"][@"srcFactor"]);
                c.destinationRGBBlendFactor = factor_of(blend[@"color"][@"dstFactor"]);
                c.sourceAlphaBlendFactor = factor_of(blend[@"alpha"][@"srcFactor"]);
                c.destinationAlphaBlendFactor = factor_of(blend[@"alpha"][@"dstFactor"]);
            }
        }
        NSDictionary *deep = how[@"depthStencil"];
        MTLDepthStencilDescriptor *z = [MTLDepthStencilDescriptor new];
        if (deep) {
            d.depthAttachmentPixelFormat = format_of(deep[@"format"]).format;
            z.depthCompareFunction = compare_of(deep[@"depthCompare"]);
            z.depthWriteEnabled = [deep[@"depthWriteEnabled"] boolValue];
            t.bias = [deep[@"depthBias"] floatValue];
            t.slope = [deep[@"depthBiasSlopeScale"] floatValue];
        }
        d.rasterSampleCount = [how[@"multisample"][@"count"] unsignedIntegerValue] ?: 1;
        d.alphaToCoverageEnabled = [how[@"multisample"][@"alphaToCoverageEnabled"] boolValue];
        NSString *cull = how[@"primitive"][@"cullMode"], *shape = how[@"primitive"][@"topology"];
        t.cull = [cull isEqual:@"back"] ? MTLCullModeBack : [cull isEqual:@"front"] ? MTLCullModeFront : MTLCullModeNone;
        t.shape = [shape isEqual:@"triangle-strip"] ? MTLPrimitiveTypeTriangleStrip : [shape isEqual:@"line-list"] ? MTLPrimitiveTypeLine : MTLPrimitiveTypeTriangle;
        t.depth = [device newDepthStencilStateWithDescriptor:z];
        t.render = [device newRenderPipelineStateWithDescriptor:d error:&error];
        if (!t.render) {
            fail([NSString stringWithFormat:@"%@: %@", t.name, error.localizedDescription]);
            return 0;
        }
        return keep(t);
    }
}

int64_t gp_pass(const char *text) {
    @autoreleasepool {
        if (!start()) return 0;
        GPThing *t = [GPThing new];
        t.how = json(text);
        return keep(t);
    }
}

void gp_free(int64_t own) {
    @autoreleasepool {
        GPThing *t = get(own);
        if (!t) return;
        id<MTLAllocation> memory = t.buffer ? (id<MTLAllocation>)t.buffer : t.texture ? (id<MTLAllocation>)t.texture : t.solid;
        [things removeObjectForKey:@(own)];
        if (!memory) return;
        // The commands that the GPU still does need it, and the next ones do not. They also need what a group holds: the
        // views of its textures, which the commands do not keep.
        id<MTLCommandBuffer> before = latest;
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY, 0), ^{
            [before waitUntilCompleted];
            (void)t;
            dispatch_async(dispatch_get_main_queue(), ^{
                [resident removeAllocation:memory];
                residency_changed = YES;
            });
        });
    }
}

// --- What rays can hit ---

// Makes a solid from the triangles of a mesh: `points` and `index` are buffers, places are in bytes, and `cutout` says
// that a shader asks for each triangle whether it has a hole. With `moves`, MOVE_SOLIDS follows what the GPU writes to `points`.
int64_t gp_solid(const char *text) {
    @autoreleasepool {
        if (!start()) return 0;
        if (!device.supportsRaytracing) {
            fail(@"The GPU cannot trace rays.");
            return 0;
        }
        NSDictionary *how = json(text);
        NSMutableArray *parts = [NSMutableArray new];
        for (NSDictionary *part in how[@"parts"]) {
            GPThing *points = get([part[@"points"] longLongValue]), *index = get([part[@"index"] longLongValue]);
            if (!points || !index) return 0;
            MTLAccelerationStructureTriangleGeometryDescriptor *g = [MTLAccelerationStructureTriangleGeometryDescriptor descriptor];
            g.vertexBuffer = points.buffer;
            g.vertexBufferOffset = [part[@"pointsAt"] unsignedIntegerValue];
            g.vertexStride = [part[@"stride"] unsignedIntegerValue];
            g.vertexFormat = MTLAttributeFormatFloat3;
            g.indexBuffer = index.buffer;
            g.indexBufferOffset = [part[@"indexAt"] unsignedIntegerValue];
            g.indexType = MTLIndexTypeUInt32;
            g.triangleCount = [part[@"triangles"] unsignedIntegerValue];
            g.opaque = ![part[@"cutout"] boolValue];
            [parts addObject:g];
        }
        MTLPrimitiveAccelerationStructureDescriptor *d = [MTLPrimitiveAccelerationStructureDescriptor descriptor];
        d.geometryDescriptors = parts;
        BOOL moves = [how[@"moves"] boolValue];
        if (moves) d.usage = MTLAccelerationStructureUsageRefit;
        MTLAccelerationStructureSizes size = [device accelerationStructureSizesWithDescriptor:d];
        id<MTLAccelerationStructure> loose = [device newAccelerationStructureWithSize:size.accelerationStructureSize];
        id<MTLBuffer> room = [device newBufferWithLength:MAX(size.buildScratchBufferSize, 16) options:MTLResourceStorageModePrivate];
        id<MTLBuffer> packed = [device newBufferWithLength:8 options:MTLResourceStorageModeShared];
        id<MTLCommandBuffer> commands = [queue commandBuffer];
        encode_staged(commands);
        id<MTLAccelerationStructureCommandEncoder> pass = [commands accelerationStructureCommandEncoder];
        [pass buildAccelerationStructure:loose descriptor:d scratchBuffer:room scratchBufferOffset:0];
        if (!moves) [pass writeCompactedAccelerationStructureSize:loose toBuffer:packed offset:0 sizeDataType:MTLDataTypeULong];
        [pass endEncoding];
        [commands commit];
        [commands waitUntilCompleted];
        GPThing *t = [GPThing new];
        if (moves) {
            t.solid = loose;
            t.form = d;
            t.room = [device newBufferWithLength:MAX(size.refitScratchBufferSize, 16) options:MTLResourceStorageModePrivate];
            t.written = YES;
        } else {
            t.solid = [device newAccelerationStructureWithSize:*(uint64_t *)packed.contents];
            commands = [queue commandBuffer];
            pass = [commands accelerationStructureCommandEncoder];
            [pass copyAndCompactAccelerationStructure:loose toAccelerationStructure:t.solid];
            [pass endEncoding];
            [commands commit];
            [commands waitUntilCompleted];
        }
        if (commands.error) {
            fail(commands.error.localizedDescription);
            return 0;
        }
        hold(t.solid);
        return keep(t);
    }
}

typedef struct {
    float turn[12]; // three rows of four numbers
    uint32_t solid;
    uint32_t own; // the number that a shader gets with a hit
    uint32_t mask;
    uint32_t cutout;
} GPInstance;

static void put_places(MTLAccelerationStructureUserIDInstanceDescriptor *to, const GPInstance *from, NSUInteger count, NSDictionary<NSNumber *, NSNumber *> *numbers) {
    for (NSUInteger i = 0; i < count; i++) {
        for (int column = 0; column < 4; column++)
            to[i].transformationMatrix.columns[column] = MTLPackedFloat3Make(from[i].turn[column], from[i].turn[4 + column], from[i].turn[8 + column]);
        to[i].options = from[i].cutout ? MTLAccelerationStructureInstanceOptionNonOpaque : MTLAccelerationStructureInstanceOptionOpaque;
        to[i].mask = from[i].mask;
        to[i].intersectionFunctionTableOffset = 0;
        to[i].accelerationStructureIndex = numbers[@(from[i].solid)].unsignedIntValue;
        to[i].userID = from[i].own;
    }
}

// Makes a scene from solids in their places. Each has 64 bytes, as in GPInstance.
int64_t gp_scene(const uint8_t *bytes, int64_t length) {
    @autoreleasepool {
        if (!start()) return 0;
        const GPInstance *all = (const GPInstance *)bytes;
        NSUInteger count = (NSUInteger)length / sizeof(GPInstance);
        NSMutableArray *solids = [NSMutableArray new];
        NSMutableDictionary *numbers = [NSMutableDictionary new];
        id<MTLBuffer> places = [device newBufferWithLength:MAX(count, 1) * sizeof(MTLAccelerationStructureUserIDInstanceDescriptor) options:MTLResourceStorageModeShared];
        for (NSUInteger i = 0; i < count; i++) {
            if (numbers[@(all[i].solid)]) continue;
            GPThing *solid = get(all[i].solid);
            if (!solid) return 0;
            numbers[@(all[i].solid)] = @(solids.count);
            [solids addObject:solid];
        }
        put_places(places.contents, all, count, numbers);
        MTLInstanceAccelerationStructureDescriptor *d = [MTLInstanceAccelerationStructureDescriptor descriptor];
        d.instancedAccelerationStructures = [solids valueForKey:@"solid"];
        d.instanceCount = count;
        d.instanceDescriptorBuffer = places;
        d.instanceDescriptorType = MTLAccelerationStructureInstanceDescriptorTypeUserID;
        MTLAccelerationStructureSizes size = [device accelerationStructureSizesWithDescriptor:d];
        GPThing *t = [GPThing new];
        t.solid = [device newAccelerationStructureWithSize:size.accelerationStructureSize];
        t.entries = solids;
        t.form = d;
        t.places = places;
        t.numbers = numbers;
        id<MTLBuffer> room = [device newBufferWithLength:MAX(size.buildScratchBufferSize, 16) options:MTLResourceStorageModePrivate];
        id<MTLCommandBuffer> commands = [queue commandBuffer];
        id<MTLAccelerationStructureCommandEncoder> pass = [commands accelerationStructureCommandEncoder];
        [pass buildAccelerationStructure:t.solid descriptor:d scratchBuffer:room scratchBufferOffset:0];
        [pass endEncoding];
        [commands commit];
        [commands waitUntilCompleted];
        if (commands.error) {
            fail(commands.error.localizedDescription);
            return 0;
        }
        t.room = room;
        hold(t.solid);
        return keep(t);
    }
}

// Gives some solids of a scene new places, from number `first` on. MOVE_SCENE then makes the scene again.
void gp_places(int64_t own, int64_t first, const uint8_t *bytes, int64_t length) {
    @autoreleasepool {
        GPThing *t = get(own);
        NSUInteger count = (NSUInteger)length / sizeof(GPInstance), each = sizeof(MTLAccelerationStructureUserIDInstanceDescriptor);
        if (!t || count == 0) return;
        if (first < 0 || ((NSUInteger)first + count) * each > t.places.length) return fail(@"The scene has no such places.");
        const GPInstance *all = (const GPInstance *)bytes;
        for (NSUInteger i = 0; i < count; i++)
            if (!t.numbers[@(all[i].solid)]) return fail([NSString stringWithFormat:@"The scene was made without the solid %u.", all[i].solid]);
        id<MTLBuffer> from = [device newBufferWithLength:count * each options:MTLResourceStorageModeShared], to = t.places;
        put_places(from.contents, all, count, t.numbers);
        stage(^(id<MTLBlitCommandEncoder> blit) {
            [blit copyFromBuffer:from sourceOffset:0 toBuffer:to destinationOffset:(NSUInteger)first * each size:count * each];
        });
    }
}

// --- The window ---

@interface GPView : NSView
@end
static NSWindow *window;
static CAMetalLayer *layer;
static NSMutableSet<NSNumber *> *keys;
static NSMutableArray<NSNumber *> *pressed;
static double moved_x, moved_y, rolled;
static BOOL held_mouse, wants_mouse, closed;

static void take_mouse(BOOL take) {
    if (held_mouse == take) return;
    held_mouse = take;
    CGAssociateMouseAndMouseCursorPosition(!take);
    if (take) [NSCursor hide];
    else [NSCursor unhide];
}

@implementation GPView
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { (void)event; return YES; }
- (CALayer *)makeBackingLayer { return layer; }
- (void)keyDown:(NSEvent *)event {
    if (event.keyCode == 53) take_mouse(NO);
    if (!event.isARepeat) [pressed addObject:@(event.keyCode)];
    [keys addObject:@(event.keyCode)];
}
- (void)keyUp:(NSEvent *)event { [keys removeObject:@(event.keyCode)]; }
- (void)flagsChanged:(NSEvent *)event {
    // The keys that only change others have no `keyDown`: shift, control, and option.
    int codes[] = {56, 59, 58};
    NSEventModifierFlags flags[] = {NSEventModifierFlagShift, NSEventModifierFlagControl, NSEventModifierFlagOption};
    for (int i = 0; i < 3; i++) {
        if (event.modifierFlags & flags[i]) [keys addObject:@(codes[i])];
        else [keys removeObject:@(codes[i])];
    }
}
- (void)mouseDown:(NSEvent *)event {
    (void)event;
    if (wants_mouse && !held_mouse) take_mouse(YES);
    else [keys addObject:@1000];
}
- (void)mouseUp:(NSEvent *)event { (void)event; [keys removeObject:@1000]; }
- (void)rightMouseDown:(NSEvent *)event { (void)event; [keys addObject:@1001]; }
- (void)rightMouseUp:(NSEvent *)event { (void)event; [keys removeObject:@1001]; }
- (void)move:(NSEvent *)event {
    if (!held_mouse && wants_mouse) return;
    moved_x += event.deltaX;
    moved_y += event.deltaY;
}
- (void)mouseMoved:(NSEvent *)event { [self move:event]; }
- (void)mouseDragged:(NSEvent *)event { [self move:event]; }
- (void)rightMouseDragged:(NSEvent *)event { [self move:event]; }
- (void)scrollWheel:(NSEvent *)event { rolled += event.scrollingDeltaY * (event.hasPreciseScrollingDeltas ? 0.05 : 1); }
@end

@interface GPWindowUser : NSObject <NSWindowDelegate>
@end
@implementation GPWindowUser
- (void)windowWillClose:(NSNotification *)note { (void)note; closed = YES; }
- (void)windowDidResignKey:(NSNotification *)note { (void)note; take_mouse(NO); [keys removeAllObjects]; }
@end

static BOOL make_screen(NSUInteger wide, NSUInteger high) {
    if (screen && screen.width == wide && screen.height == high) return YES;
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm width:wide height:high mipmapped:NO];
    d.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
    d.storageMode = MTLStorageModePrivate;
    screen = [device newTextureWithDescriptor:d];
    return screen != nil;
}

// A picture with no window, of this many pixels.
bool gw_picture(int64_t wide, int64_t high) { return start() && make_screen((NSUInteger)wide, (NSUInteger)high); }

bool gw_open(const char *title, double wide, double high, bool mouse) {
    @autoreleasepool {
        if (!start()) return false;
        static GPWindowUser *user;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
        user = [GPWindowUser new];
        keys = [NSMutableSet new];
        pressed = [NSMutableArray new];
        wants_mouse = mouse;
        closed = NO;
        layer = [CAMetalLayer layer];
        layer.device = device;
        layer.pixelFormat = MTLPixelFormatBGRA8Unorm;
        layer.framebufferOnly = NO;
        layer.maximumDrawableCount = MOST_FRAMES;
        layer.colorspace = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, wide, high)
                                             styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable | NSWindowStyleMaskMiniaturizable
                                               backing:NSBackingStoreBuffered
                                                 defer:NO];
        window.title = @(title);
        window.releasedWhenClosed = NO;
        window.delegate = user;
        window.acceptsMouseMovedEvents = YES;
        window.collectionBehavior = NSWindowCollectionBehaviorFullScreenPrimary;
        GPView *view = [GPView new];
        view.wantsLayer = YES;
        window.contentView = view;
        [window center];
        [window makeKeyAndOrderFront:nil];
        [window makeFirstResponder:view];
        [NSApp finishLaunching];
        [NSApp activate];
        // The system can refuse to activate a program while another one is in use. The window still goes to the front.
        [window orderFrontRegardless];
        return true;
    }
}

// What happened since the last frame, as JSON: `size` in pixels, `keys` that are down (as the numbers of a Mac keyboard, and
// 1000 and 1001 for the buttons of the mouse), `pressed`, `moved` of the mouse, `rolled` of its wheel, and `closed`.
const char *gw_frame(void) {
    @autoreleasepool {
        NSEvent *event;
        while ((event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:nil inMode:NSDefaultRunLoopMode dequeue:YES])) [NSApp sendEvent:event];
        double scale = window.backingScaleFactor;
        NSSize size = window.contentView.bounds.size;
        NSUInteger wide = (NSUInteger)MAX(16, size.width * scale), high = (NSUInteger)MAX(16, size.height * scale);
        layer.contentsScale = scale;
        layer.drawableSize = CGSizeMake(wide, high);
        make_screen(wide, high);
        NSDictionary *all = @{
            @"size" : @[ @(wide), @(high) ],
            @"keys" : keys.allObjects,
            @"pressed" : [pressed copy],
            @"moved" : @[ @(moved_x), @(moved_y) ],
            @"rolled" : @(rolled),
            @"closed" : @(closed),
        };
        [pressed removeAllObjects];
        moved_x = moved_y = rolled = 0;
        return kept(text_of(all));
    }
}

void gw_close(void) {
    take_mouse(NO);
    [window close];
    window = nil;
}

// --- The commands of a frame ---

static MTLLoadAction load_of(NSDictionary *how, NSString *key) {
    return [how[key] isEqual:@"load"] ? MTLLoadActionLoad : MTLLoadActionClear;
}

static MTLRenderPassDescriptor *pass_of(GPThing *pass, BOOL *on_screen) {
    MTLRenderPassDescriptor *d = [MTLRenderPassDescriptor renderPassDescriptor];
    id<MTLTexture> (^texture)(NSDictionary *) = ^id<MTLTexture>(NSDictionary *view) {
        int64_t number = [view[@"texture"] longLongValue];
        if (number == 0) {
            *on_screen = YES;
            return screen;
        }
        GPThing *t = get(number);
        t.used = YES;
        return t.texture;
    };
    NSArray<NSDictionary *> *colors = pass.how[@"colors"];
    for (NSUInteger i = 0; i < colors.count; i++) {
        NSDictionary *c = colors[i], *view = c[@"view"], *resolve = c[@"resolve"];
        MTLRenderPassColorAttachmentDescriptor *a = d.colorAttachments[i];
        a.texture = texture(view);
        a.slice = [view[@"baseArrayLayer"] unsignedIntegerValue];
        a.level = [view[@"baseMipLevel"] unsignedIntegerValue];
        a.loadAction = load_of(c, @"loadOp");
        NSArray<NSNumber *> *clear = c[@"clearValue"];
        if (clear) a.clearColor = MTLClearColorMake(clear[0].doubleValue, clear[1].doubleValue, clear[2].doubleValue, clear[3].doubleValue);
        a.storeAction = MTLStoreActionStore;
        if (resolve) {
            a.resolveTexture = texture(resolve);
            a.resolveSlice = [resolve[@"baseArrayLayer"] unsignedIntegerValue];
            a.resolveLevel = [resolve[@"baseMipLevel"] unsignedIntegerValue];
            a.storeAction = MTLStoreActionMultisampleResolve;
        }
    }
    NSDictionary *deep = pass.how[@"depth"];
    if (deep) {
        NSDictionary *view = deep[@"view"];
        d.depthAttachment.texture = texture(view);
        d.depthAttachment.slice = [view[@"baseArrayLayer"] unsignedIntegerValue];
        d.depthAttachment.level = [view[@"baseMipLevel"] unsignedIntegerValue];
        d.depthAttachment.loadAction = load_of(deep, @"depthLoadOp");
        d.depthAttachment.clearDepth = [deep[@"depthClearValue"] doubleValue];
        d.depthAttachment.storeAction = [deep[@"depthStoreOp"] isEqual:@"store"] ? MTLStoreActionStore : MTLStoreActionDontCare;
    }
    return d;
}

static void set_group(id<MTLCommandEncoder> pass, BOOL draws, NSUInteger slot, GPThing *group) {
    for (GPThing *t in group.held) {
        if (![t isKindOfClass:GPThing.class]) continue;
        t.used = YES;
        if (!t.changed) continue;
        id<MTLResource> resource = t.buffer ? (id<MTLResource>)t.buffer : t.texture;
        if (draws) [(id<MTLRenderCommandEncoder>)pass useResource:resource usage:MTLResourceUsageRead stages:MTLRenderStageVertex | MTLRenderStageFragment];
        else [(id<MTLComputeCommandEncoder>)pass useResource:resource usage:MTLResourceUsageRead];
    }
    id<MTLResource> __unsafe_unretained some[MOST_TRACKED];
    for (int k = 0; k < 2; k++) {
        NSArray *all = k ? group.writes : group.reads;
        if (all.count == 0) continue;
        [all getObjects:some range:NSMakeRange(0, all.count)];
        MTLResourceUsage usage = k ? MTLResourceUsageRead | MTLResourceUsageWrite : MTLResourceUsageRead;
        if (draws) [(id<MTLRenderCommandEncoder>)pass useResources:some count:all.count usage:usage stages:MTLRenderStageVertex | MTLRenderStageFragment];
        else [(id<MTLComputeCommandEncoder>)pass useResources:some count:all.count usage:usage];
    }
    if (draws) {
        [(id<MTLRenderCommandEncoder>)pass setVertexBuffer:group.buffer offset:0 atIndex:slot];
        [(id<MTLRenderCommandEncoder>)pass setFragmentBuffer:group.buffer offset:0 atIndex:slot];
    } else {
        [(id<MTLComputeCommandEncoder>)pass setBuffer:group.buffer offset:0 atIndex:slot];
    }
}

// A buffer that commands read, so that later writes to it wait for them.
static id<MTLBuffer> used_buffer(NSUInteger own) {
    GPThing *t = get((int64_t)own);
    t.used = YES;
    return t.buffer;
}

static id<MTLAccelerationStructureCommandEncoder> moving_pass(id<MTLCommandBuffer> commands, id<MTLCounterSampleBuffer> clock, NSMutableArray *names, NSString *name) {
    MTLAccelerationStructurePassDescriptor *d = [MTLAccelerationStructurePassDescriptor accelerationStructurePassDescriptor];
    if (clock && names.count < MOST_PASSES) {
        d.sampleBufferAttachments[0].sampleBuffer = clock;
        d.sampleBufferAttachments[0].startOfEncoderSampleIndex = names.count * 2;
        d.sampleBufferAttachments[0].endOfEncoderSampleIndex = names.count * 2 + 1;
        [names addObject:name];
    }
    return [commands accelerationStructureCommandEncoderWithDescriptor:d];
}

static BOOL encode(id<MTLCommandBuffer> commands, const float *c, NSUInteger count, id<MTLCounterSampleBuffer> clock, NSMutableArray *names) {
    id<MTLRenderCommandEncoder> draws = nil;
    id<MTLComputeCommandEncoder> works = nil;
    id<MTLBuffer> index = nil;
    GPThing *pipeline = nil;
    BOOL on_screen = NO;
    BOOL unnamed = NO;
    for (NSUInteger i = 0; i < count && !failed;) {
        int what = (int)c[i];
        NSUInteger a = i + 1 < count ? (NSUInteger)c[i + 1] : 0, b = i + 2 < count ? (NSUInteger)c[i + 2] : 0, e = i + 3 < count ? (NSUInteger)c[i + 3] : 0;
        BOOL timed = clock && names.count < MOST_PASSES;
        switch (what) {
        case PASS: {
            GPThing *pass = get((int64_t)a);
            if (!pass) return NO;
            MTLRenderPassDescriptor *d = pass_of(pass, &on_screen);
            if (timed) {
                MTLRenderPassSampleBufferAttachmentDescriptor *s = d.sampleBufferAttachments[0];
                s.sampleBuffer = clock;
                s.startOfVertexSampleIndex = names.count * 2;
                s.endOfVertexSampleIndex = MTLCounterDontSample;
                s.startOfFragmentSampleIndex = MTLCounterDontSample;
                s.endOfFragmentSampleIndex = names.count * 2 + 1;
                [names addObject:@"pass"];
                unnamed = YES;
            }
            draws = [commands renderCommandEncoderWithDescriptor:d];
            [draws setFrontFacingWinding:MTLWindingCounterClockwise];
            i += 2;
            break;
        }
        case COMPUTE: {
            MTLComputePassDescriptor *d = [MTLComputePassDescriptor computePassDescriptor];
            if (timed) {
                d.sampleBufferAttachments[0].sampleBuffer = clock;
                d.sampleBufferAttachments[0].startOfEncoderSampleIndex = names.count * 2;
                d.sampleBufferAttachments[0].endOfEncoderSampleIndex = names.count * 2 + 1;
                [names addObject:@"pass"];
                unnamed = YES;
            }
            works = [commands computeCommandEncoderWithDescriptor:d];
            i += 1;
            break;
        }
        case PIPELINE:
            pipeline = get((int64_t)a);
            if (!pipeline) return NO;
            if (unnamed) names[names.count - 1] = pipeline.name;
            unnamed = NO;
            if (draws) {
                [draws setRenderPipelineState:pipeline.render];
                [draws setDepthStencilState:pipeline.depth];
                [draws setCullMode:pipeline.cull];
                [draws setDepthBias:pipeline.bias slopeScale:pipeline.slope clamp:0];
            } else {
                [works setComputePipelineState:pipeline.compute];
            }
            i += 2;
            break;
        case GROUP: {
            GPThing *group = get((int64_t)b);
            if (!group) return NO;
            set_group(draws ? (id<MTLCommandEncoder>)draws : works, draws != nil, a, group);
            i += 3;
            break;
        }
        case DRAW:
            if (a > 0 && b > 0) [draws drawPrimitives:pipeline.shape vertexStart:0 vertexCount:a instanceCount:b baseInstance:e];
            i += 4;
            break;
        case INDEX:
            index = used_buffer(a);
            i += 2;
            break;
        case DRAW_INDEXED:
            if (a > 0 && b > 0)
                [draws drawIndexedPrimitives:pipeline.shape indexCount:a indexType:MTLIndexTypeUInt32 indexBuffer:index indexBufferOffset:0 instanceCount:b baseVertex:0 baseInstance:e];
            i += 4;
            break;
        case DRAW_INDIRECT:
            [draws drawPrimitives:pipeline.shape indirectBuffer:used_buffer(a) indirectBufferOffset:b];
            i += 3;
            break;
        case DRAW_INDEXED_INDIRECT:
            [draws drawIndexedPrimitives:pipeline.shape indexType:MTLIndexTypeUInt32 indexBuffer:index indexBufferOffset:0 indirectBuffer:used_buffer(a) indirectBufferOffset:b];
            i += 3;
            break;
        case DISPATCH:
            [works dispatchThreadgroups:MTLSizeMake(a, b, e) threadsPerThreadgroup:pipeline.size];
            i += 4;
            break;
        case DISPATCH_INDIRECT:
            [works dispatchThreadgroupsWithIndirectBuffer:used_buffer(a) indirectBufferOffset:b threadsPerThreadgroup:pipeline.size];
            i += 3;
            break;
        case MOVE_SOLIDS: {
            id<MTLAccelerationStructureCommandEncoder> pass = moving_pass(commands, clock, names, @"move_solids");
            for (NSUInteger k = 0; k < a && i + 2 + k < count; k++) {
                GPThing *t = get((int64_t)c[i + 2 + k]);
                if (t && !t.written) fail(@"A solid that was made without `moves` cannot move.");
                if (!failed) [pass refitAccelerationStructure:t.solid descriptor:t.form destination:nil scratchBuffer:t.room scratchBufferOffset:0];
            }
            [pass endEncoding];
            i += 2 + a;
            break;
        }
        case MOVE_SCENE: {
            GPThing *t = get((int64_t)a);
            if (!t) return NO;
            id<MTLAccelerationStructureCommandEncoder> pass = moving_pass(commands, clock, names, @"move_scene");
            [pass buildAccelerationStructure:t.solid descriptor:t.form scratchBuffer:t.room scratchBufferOffset:0];
            [pass endEncoding];
            i += 2;
            break;
        }
        case END:
            [draws endEncoding];
            [works endEncoding];
            draws = nil;
            works = nil;
            i += 1;
            break;
        default:
            fail([NSString stringWithFormat:@"There is no command %d.", what]);
        }
    }
    [draws endEncoding];
    [works endEncoding];
    return on_screen;
}

bool gp_submit(const uint8_t *bytes, int64_t length) {
    @autoreleasepool {
        if (failed || !start()) return false;
        dispatch_semaphore_wait(frames, DISPATCH_TIME_FOREVER);
        if (residency_changed) {
            [resident commit];
            residency_changed = NO;
        }
        id<MTLCommandBuffer> commands = [queue commandBuffer];
        encode_staged(commands);
        NSMutableArray *names = [NSMutableArray new];
        id<MTLCounterSampleBuffer> clock = counters[frame_number++ % MOST_FRAMES];
        BOOL on_screen = encode(commands, (const float *)bytes, (NSUInteger)length / 4, clock, names);
        if (on_screen && window && !failed) {
            id<CAMetalDrawable> drawable = [layer nextDrawable];
            if (drawable && drawable.texture.width == screen.width && drawable.texture.height == screen.height) {
                id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
                [blit copyFromTexture:screen toTexture:drawable.texture];
                [blit endEncoding];
                [commands presentDrawable:drawable];
            }
        }
        dispatch_semaphore_t done = frames;
        [commands addCompletedHandler:^(id<MTLCommandBuffer> c) {
            NSMutableArray *spent = [NSMutableArray new];
            NSData *read = clock && names.count > 0 ? [clock resolveCounterRange:NSMakeRange(0, names.count * 2)] : nil;
            const MTLCounterResultTimestamp *t = read.bytes;
            if (read) for (NSUInteger i = 0; i < names.count; i++) [spent addObject:@[ names[i], @((double)(t[i * 2 + 1].timestamp - t[i * 2].timestamp) / 1e6) ]];
            [spent addObject:@[ @"all", @((c.GPUEndTime - c.GPUStartTime) * 1000) ]];
            NSString *error = c.error.localizedDescription;
            dispatch_semaphore_signal(done);
            CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{
                if (names.count > 0) times = spent;
                if (error) fail(error);
            });
        }];
        [commands commit];
        latest = commands;
        return !failed;
    }
}

// Waits for the GPU and lets what it reported arrive.
bool gp_finish(void) {
    @autoreleasepool {
        [latest waitUntilCompleted];
        if (latest.error) fail(latest.error.localizedDescription);
        while (CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0, true) == kCFRunLoopRunHandledSource) {}
        return !failed;
    }
}

// The milliseconds of each pass of the last frame that ended, as a JSON list of names and numbers.
const char *gp_times(void) {
    @autoreleasepool {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0, false);
        return kept(text_of(times));
    }
}

// Writes the picture of the last frame to a PNG file.
bool gw_shot(const char *path) {
    @autoreleasepool {
        if (!screen || !gp_finish()) return false;
        NSUInteger row = screen.width * 4;
        id<MTLBuffer> to = [device newBufferWithLength:row * screen.height options:MTLResourceStorageModeShared];
        id<MTLCommandBuffer> commands = [queue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
        [blit copyFromTexture:screen sourceSlice:0 sourceLevel:0 sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(screen.width, screen.height, 1)
                     toBuffer:to destinationOffset:0 destinationBytesPerRow:row destinationBytesPerImage:row * screen.height];
        [blit endEncoding];
        [commands commit];
        [commands waitUntilCompleted];
        CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGContextRef context = CGBitmapContextCreate(to.contents, screen.width, screen.height, 8, row, space, (CGBitmapInfo)kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little);
        CGImageRef picture = CGBitmapContextCreateImage(context);
        CGImageDestinationRef file = CGImageDestinationCreateWithURL((__bridge CFURLRef)[NSURL fileURLWithPath:@(path)], CFSTR("public.png"), 1, NULL);
        bool ok = false;
        if (file) {
            CGImageDestinationAddImage(file, picture, NULL);
            ok = CGImageDestinationFinalize(file);
            CFRelease(file);
        }
        CGImageRelease(picture);
        CGContextRelease(context);
        CGColorSpaceRelease(space);
        if (!ok) fail([NSString stringWithFormat:@"The picture cannot be written to %s.", path]);
        return ok;
    }
}
