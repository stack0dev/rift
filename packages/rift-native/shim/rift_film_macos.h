// Implements rift_film.h with Metal and AVFoundation. rift_native_macos.m includes it after
// rift_native_apple.h, whose device, queue, picture, and pixels it uses.
#pragma once
#import <AVFoundation/AVFoundation.h>
#import <CoreVideo/CoreVideo.h>
#import "film_shader.h"
#import "rift_film.h"

enum { FILM_MOST_STEPS = 256, FILM_GLOWS = 7, FILM_RATE = 48000, FILM_MOST_GROUPS = 64, FILM_MOST_SPARKS = 1000000, FILM_MOST_DEPTH = 16 };

typedef struct {
    uint32_t number, count, lamps, solids;
    float jitter[2];
} FilmPass;

@interface FilmShape : NSObject
@property id<MTLBuffer> corners;
@property id<MTLAccelerationStructure> tree; // nil until a solid needs it
@end
@implementation FilmShape
@end

// A picture, or a video that gives the picture of a time.
@interface FilmMedia : NSObject
@property id<MTLTexture> texture;
@property AVURLAsset *video;
@property AVAssetReader *reader;
@property AVAssetReaderTrackOutput *output;
@property double shown, next_at; // the times of the picture in the texture and of the one after it
@property CMSampleBufferRef next; // owned
@end
@implementation FilmMedia
- (void)dealloc {
    if (_next) CFRelease(_next);
}
@end

// One step that waits for rn_film_end.
@interface FilmStep : NSObject
@property NSData *step, *flats, *solids, *lamps;
@end
@implementation FilmStep
@end

static id<MTLRenderPipelineState> g_film_mesh, g_film_box, g_film_world, g_film_back, g_film_last;
static id<MTLRenderPipelineState> g_film_stroke, g_film_sparks, g_film_group, g_film_none;
static id<MTLDepthStencilState> g_film_free, g_film_once, g_film_again;
static id<MTLComputePipelineState> g_film_trace, g_film_smooth, g_film_add, g_film_down, g_film_up;
static NSMutableDictionary<NSNumber *, FilmShape *> *g_film_shapes;
static NSMutableDictionary<NSNumber *, FilmMedia *> *g_film_media;
static int64_t g_film_last_id;
static CGSize g_film_media_size;
static double g_film_media_seconds;
static RFLook g_film_look;
static NSMutableArray<FilmStep *> *g_film_steps;

// The textures of one frame size.
static NSUInteger g_film_wide, g_film_high;
static id<MTLTexture> g_film_samples, g_film_marks, g_film_step, g_film_sum, g_film_picture;
static id<MTLTexture> g_film_light[2], g_film_guide, g_film_paint;
static id<MTLTexture> g_film_glows[FILM_GLOWS];
static NSMutableArray<id<MTLTexture>> *g_film_groups; // one for each group and mask of a step

static NSMutableData *g_film_sound;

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
    if (!g_film_mesh || !g_film_box || !g_film_world || !g_film_back || !g_film_stroke || !g_film_sparks || !g_film_group || !g_film_none || !last) return fail(error.localizedDescription);
    g_film_trace = kernel(@"trace");
    g_film_smooth = kernel(@"smooth_light");
    g_film_add = kernel(@"add_step");
    g_film_down = kernel(@"glow_down");
    g_film_up = kernel(@"glow_up");
    if (!g_film_trace || !g_film_smooth || !g_film_add || !g_film_down || !g_film_up) return false;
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
    g_film_step = film_texture(MTLPixelFormatRGBA16Float, wide, high, 1, MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead);
    g_film_sum = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_picture = film_texture(MTLPixelFormatBGRA8Unorm, wide, high, 1, MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead);
    g_film_light[0] = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_light[1] = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_guide = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    g_film_paint = film_texture(MTLPixelFormatRGBA32Float, wide, high, 1, both);
    bool made = g_film_samples && g_film_marks && g_film_step && g_film_sum && g_film_picture && g_film_light[0] && g_film_light[1] && g_film_guide && g_film_paint;
    for (NSUInteger i = 0; i < FILM_GLOWS; i++) {
        g_film_glows[i] = film_texture(MTLPixelFormatRGBA16Float, MAX(wide >> (i + 1), 1), MAX(high >> (i + 1), 1), 1, both);
        made = made && g_film_glows[i];
    }
    if (!made) return fail(@"cannot allocate the frame of the film");
    g_film_wide = wide;
    g_film_high = high;
    return true;
}

// --- Shapes and media ---

int64_t rn_film_mesh(const uint8_t *points, int64_t length) {
    @autoreleasepool {
        if (length < 24 || length > MAX_BYTES || length % 24 != 0 || !points) {
            fail(@"a shape has rows of 6 numbers, and is at most 256 MB");
            return 0;
        }
        if (!start_film()) return 0;
        FilmShape *shape = [FilmShape new];
        shape.corners = [g_device newBufferWithBytes:points length:(NSUInteger)length options:MTLResourceStorageModeShared];
        // A layer holds the number as a float.
        if (!shape.corners || g_film_last_id == 1 << 24) {
            fail(@"cannot allocate the shape");
            return 0;
        }
        g_film_shapes[@(++g_film_last_id)] = shape;
        return g_film_last_id;
    }
}

void rn_film_forget(void) {
    if (!g_film_steps) [g_film_shapes removeAllObjects];
}

static id<MTLTexture> media_texture(NSUInteger wide, NSUInteger high) {
    MTLTextureDescriptor *d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm_sRGB width:wide height:high mipmapped:YES];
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
static bool seek_media(FilmMedia *media, double time) {
    AVAssetTrack *track = first_track(media.video, AVMediaTypeVideo);
    NSError *error = nil;
    [media.reader cancelReading];
    media.reader = [AVAssetReader assetReaderWithAsset:media.video error:&error];
    if (!track || !media.reader) return fail(error ? error.localizedDescription : @"the file has no video");
    media.output = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track
                                                              outputSettings:@{(id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA)}];
    media.output.alwaysCopiesSampleData = NO;
    media.reader.timeRange = CMTimeRangeMake(CMTimeMakeWithSeconds(MAX(time - 0.1, 0), 90000), kCMTimePositiveInfinity);
    [media.reader addOutput:media.output];
    if (![media.reader startReading]) return fail(media.reader.error.localizedDescription);
    if (media.next) CFRelease(media.next);
    media.next = [media.output copyNextSampleBuffer];
    media.next_at = media.next ? CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(media.next)) : INFINITY;
    media.shown = -1;
    return true;
}

// Puts the picture of `time` in the texture of a video. After the end it keeps the last one.
static bool show_media(FilmMedia *media, double time) {
    if (!media.video) return true;
    if (!media.reader || time < media.shown || (media.next && time > media.next_at + 2)) {
        if (!seek_media(media, time)) return false;
    }
    CVPixelBufferRef newest = NULL;
    while (media.next && (media.next_at <= time + 1e-4 || media.shown < 0)) {
        CVPixelBufferRef pixels = CMSampleBufferGetImageBuffer(media.next);
        if (pixels) {
            CVPixelBufferRelease(newest);
            newest = CVPixelBufferRetain(pixels);
            media.shown = MIN(media.next_at, time);
        }
        CFRelease(media.next);
        media.next = [media.output copyNextSampleBuffer];
        media.next_at = media.next ? CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(media.next)) : INFINITY;
    }
    if (media.reader.status == AVAssetReaderStatusFailed) {
        CVPixelBufferRelease(newest);
        return fail(media.reader.error.localizedDescription);
    }
    if (!newest) return true;
    CVPixelBufferLockBaseAddress(newest, kCVPixelBufferLock_ReadOnly);
    bool same = CVPixelBufferGetWidth(newest) == media.texture.width && CVPixelBufferGetHeight(newest) == media.texture.height;
    bool filled = same ? fill_media(media.texture, CVPixelBufferGetBaseAddress(newest), CVPixelBufferGetBytesPerRow(newest))
                       : fail(@"the size of the video changes");
    CVPixelBufferUnlockBaseAddress(newest, kCVPixelBufferLock_ReadOnly);
    CVPixelBufferRelease(newest);
    return filled;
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
        g_film_media_seconds = 0;
        CGImageSourceRef source = CGImageSourceCreateWithURL((__bridge CFURLRef)url, NULL);
        CGImageRef image = source ? CGImageSourceCreateImageAtIndex(source, 0, NULL) : NULL;
        if (source) CFRelease(source);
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
            media.texture = context && wide <= 16384 && high <= 16384 ? media_texture(wide, high) : nil;
            if (!media.texture) {
                fail([NSString stringWithFormat:@"cannot read the picture %@", url.path]);
                return 0;
            }
            if (!fill_media(media.texture, pixels.bytes, wide * 4)) return 0;
        } else {
            media.video = [AVURLAsset URLAssetWithURL:url options:@{AVURLAssetPreferPreciseDurationAndTimingKey : @YES}];
            g_film_media_seconds = seconds_of(media.video);
            if (!seek_media(media, 0)) return 0;
            CVPixelBufferRef first = media.next ? CMSampleBufferGetImageBuffer(media.next) : NULL;
            media.texture = first ? media_texture(CVPixelBufferGetWidth(first), CVPixelBufferGetHeight(first)) : nil;
            if (!media.texture) {
                fail([NSString stringWithFormat:@"%@ is not a picture or a video", url.path]);
                return 0;
            }
        }
        g_film_media_size = CGSizeMake(media.texture.width, media.texture.height);
        g_film_media[@(++g_film_last_id)] = media;
        return g_film_last_id;
    }
}

double rn_film_media_width(void) { return g_film_media_size.width; }
double rn_film_media_height(void) { return g_film_media_size.height; }
double rn_film_media_seconds(void) { return g_film_media_seconds; }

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

bool rn_film_step(const uint8_t *step, int64_t length, int64_t flats, int64_t solids, int64_t lamps) {
    @autoreleasepool {
        if (!g_film_steps) return fail(@"begin a frame first");
        if (g_film_steps.count == FILM_MOST_STEPS) return fail(@"a frame has at most 256 steps");
        const int64_t most = 1 << 20;
        if (!step || flats < 0 || solids < 0 || lamps < 0 || flats > most || solids > most || lamps > most)
            return fail(@"a step has at most 1048576 layers, solids, or lamps");
        NSUInteger flat_bytes = (NSUInteger)flats * sizeof(RFFlat), solid_bytes = (NSUInteger)solids * sizeof(RFSolid);
        NSUInteger lamp_bytes = (NSUInteger)lamps * sizeof(RFLamp);
        if (length != (int64_t)(sizeof(RFStep) + flat_bytes + solid_bytes + lamp_bytes)) return fail(@"a step has the wrong length");
        FilmStep *s = [FilmStep new];
        s.step = [NSData dataWithBytes:step length:sizeof(RFStep)];
        s.flats = [NSData dataWithBytes:step + sizeof(RFStep) length:flat_bytes];
        s.solids = [NSData dataWithBytes:step + sizeof(RFStep) + flat_bytes length:solid_bytes];
        s.lamps = [NSData dataWithBytes:step + sizeof(RFStep) + flat_bytes + solid_bytes length:lamp_bytes];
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

// Traces the solids of every step into g_film_light[0].
static bool trace_steps(id<MTLCommandBuffer> commands) {
    NSUInteger count = g_film_steps.count;
    for (NSUInteger i = 0; i < count; i++) {
        FilmStep *s = g_film_steps[i];
        NSUInteger solids = s.solids.length / sizeof(RFSolid);
        const RFSolid *all = s.solids.bytes;
        NSMutableArray<id<MTLAccelerationStructure>> *trees = [NSMutableArray array];
        NSMutableArray<id<MTLBuffer>> *corners = [NSMutableArray array];
        NSMutableDictionary<NSNumber *, NSNumber *> *places = [NSMutableDictionary dictionary];
        id<MTLBuffer> instances = [g_device newBufferWithLength:MAX(solids, 1) * sizeof(MTLAccelerationStructureInstanceDescriptor)
                                                        options:MTLResourceStorageModeShared];
        id<MTLBuffer> shapes = [g_device newBufferWithLength:MAX(solids, 1) * 8 options:MTLResourceStorageModeShared];
        id<MTLBuffer> solid_buffer = [g_device newBufferWithBytes:solids ? s.solids.bytes : (float[24]){0}
                                                           length:MAX(s.solids.length, sizeof(RFSolid))
                                                          options:MTLResourceStorageModeShared];
        id<MTLBuffer> lamps = [g_device newBufferWithBytes:s.lamps.length ? s.lamps.bytes : (float[16]){0}
                                                    length:MAX(s.lamps.length, sizeof(RFLamp))
                                                   options:MTLResourceStorageModeShared];
        if (!instances || !shapes || !solid_buffer || !lamps) return fail(@"cannot allocate the solids");
        MTLAccelerationStructureInstanceDescriptor *instance = instances.contents;
        uint64_t *addresses = shapes.contents;
        for (NSUInteger k = 0; k < solids; k++) {
            FilmShape *shape = g_film_shapes[@(all[k].mesh)];
            if (!shape || shape.corners.length % 72 != 0) return fail(@"a solid has a shape that does not exist");
            if (!shape.tree) {
                MTLAccelerationStructureTriangleGeometryDescriptor *g = [MTLAccelerationStructureTriangleGeometryDescriptor descriptor];
                g.vertexBuffer = shape.corners;
                g.vertexStride = 24;
                g.triangleCount = shape.corners.length / 72;
                g.opaque = YES;
                MTLPrimitiveAccelerationStructureDescriptor *d = [MTLPrimitiveAccelerationStructureDescriptor descriptor];
                d.geometryDescriptors = @[ g ];
                shape.tree = build_tree(commands, d);
                if (!shape.tree) return fail(@"cannot allocate the tree of a shape");
            }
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
            instance[k].mask = 0xff;
            instance[k].intersectionFunctionTableOffset = 0;
            instance[k].accelerationStructureIndex = place.unsignedIntValue;
            addresses[k] = shape.corners.gpuAddress;
        }
        MTLInstanceAccelerationStructureDescriptor *d = [MTLInstanceAccelerationStructureDescriptor descriptor];
        d.instancedAccelerationStructures = trees;
        d.instanceCount = solids;
        d.instanceDescriptorBuffer = instances;
        id<MTLAccelerationStructure> world = build_tree(commands, d);
        if (!world) return fail(@"cannot allocate the tree of the solids");
        FilmPass pass = {(uint32_t)i, (uint32_t)count, (uint32_t)(s.lamps.length / sizeof(RFLamp)), (uint32_t)solids, {0, 0}};
        id<MTLComputeCommandEncoder> e = [commands computeCommandEncoder];
        [e setBytes:&g_film_look length:sizeof g_film_look atIndex:0];
        [e setBytes:s.step.bytes length:s.step.length atIndex:1];
        [e setBytes:&pass length:sizeof pass atIndex:2];
        [e setBuffer:solid_buffer offset:0 atIndex:3];
        [e setBuffer:shapes offset:0 atIndex:4];
        [e setBuffer:lamps offset:0 atIndex:5];
        [e setAccelerationStructure:world atBufferIndex:6];
        for (id<MTLAccelerationStructure> tree in trees) [e useResource:tree usage:MTLResourceUsageRead];
        for (id<MTLBuffer> buffer in corners) [e useResource:buffer usage:MTLResourceUsageRead];
        [e setTexture:g_film_light[0] atIndex:0];
        [e setTexture:g_film_guide atIndex:1];
        [e setTexture:g_film_paint atIndex:2];
        run_kernel(e, g_film_trace, g_film_wide, g_film_high);
        [e endEncoding];
    }
    struct { int apart, last; float strength; } wave;
    int waves = g_film_look.smooth > 0 ? 5 : 0;
    for (int i = 0; i <= waves; i++) {
        wave.apart = i < waves ? 1 << i : 0;
        wave.last = i == waves;
        wave.strength = 3.0f / (float)(1 << MIN(i, 3));
        id<MTLComputeCommandEncoder> e = [commands computeCommandEncoder];
        [e setBytes:&wave length:sizeof wave atIndex:0];
        [e setTexture:g_film_light[0] atIndex:0];
        [e setTexture:g_film_light[1] atIndex:1];
        [e setTexture:g_film_guide atIndex:2];
        [e setTexture:g_film_paint atIndex:3];
        run_kernel(e, g_film_smooth, g_film_wide, g_film_high);
        [e endEncoding];
        id<MTLTexture> swap = g_film_light[0];
        g_film_light[0] = g_film_light[1];
        g_film_light[1] = swap;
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

// Draws layers into a picture. The backdrop is only under those of the whole frame.
static bool draw_layers(FilmLayers *all, NSUInteger from, NSUInteger to, id<MTLTexture> picture, bool back) {
    // The pictures of the groups come first, because a pass draws into one picture.
    NSMutableArray<id<MTLTexture>> *inner = [NSMutableArray array];
    for (NSUInteger k = from; k < to; k++) {
        const RFFlat *f = &all->flats[k];
        if ((int)f->kind != RF_GROUP) continue;
        NSUInteger middle = k + 1 + (NSUInteger)f->mesh, end = middle + mask_count(f);
        id<MTLTexture> shown = draw_group(all, k + 1, middle), mask = shown && f->line != 0 ? draw_group(all, middle, end) : shown;
        if (!shown || !mask) return false;
        [inner addObject:shown];
        [inner addObject:mask];
        k = end - 1;
    }
    MTLRenderPassDescriptor *d = [MTLRenderPassDescriptor renderPassDescriptor];
    d.colorAttachments[0].texture = g_film_samples;
    d.colorAttachments[0].resolveTexture = picture;
    d.colorAttachments[0].loadAction = back ? MTLLoadActionDontCare : MTLLoadActionClear;
    d.colorAttachments[0].clearColor = MTLClearColorMake(0, 0, 0, 0);
    d.colorAttachments[0].storeAction = MTLStoreActionMultisampleResolve;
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
    if (back) {
        [e setRenderPipelineState:g_film_back];
        [e drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    }
    bool good = true;
    NSUInteger group = 0;
    uint32_t mark = 0;
    for (NSUInteger k = from; k < to && good; k++) {
        const RFFlat *f = &all->flats[k];
        [e setVertexBufferOffset:k * sizeof(RFFlat) atIndex:1];
        [e setFragmentBufferOffset:k * sizeof(RFFlat) atIndex:1];
        int kind = (int)f->kind;
        FilmShape *shape = kind == RF_MESH || kind == RF_STROKE || kind == RF_SPARKS ? g_film_shapes[@(f->mesh)] : nil;
        if (shape) [e setVertexBuffer:shape.corners offset:0 atIndex:0];
        NSUInteger rows = shape.corners.length / 24;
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
            good = (shape.corners.length == sizeof(RFSparks) && f->line >= 1 && f->line <= FILM_MOST_SPARKS) ||
                fail(@"a layer has 1 to 1000000 sparks");
            if (!good) break;
            [e setRenderPipelineState:g_film_sparks];
            [e drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4 instanceCount:(NSUInteger)f->line];
            break;
        case RF_WORLD:
            [e setRenderPipelineState:g_film_world];
            [e setFragmentTexture:g_film_light[0] atIndex:0];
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
            good = kind != RF_PICTURE || media || fail(@"a layer has a picture that does not exist");
            if (!good) break;
            [e setRenderPipelineState:g_film_box];
            [e setFragmentTexture:media ? media.texture : g_film_glows[0] atIndex:0];
            [e drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:4];
        }
        }
    }
    [e endEncoding];
    return good;
}

static id<MTLTexture> draw_group(FilmLayers *all, NSUInteger from, NSUInteger to) {
    if (all->groups == FILM_MOST_GROUPS) {
        fail(@"a frame has at most 64 groups and masks");
        return nil;
    }
    if (all->groups == g_film_groups.count) {
        id<MTLTexture> made = film_texture(MTLPixelFormatRGBA16Float, g_film_wide, g_film_high, 1, MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead);
        if (!made) {
            fail(@"cannot allocate the picture of a group");
            return nil;
        }
        [g_film_groups addObject:made];
    }
    id<MTLTexture> picture = g_film_groups[all->groups++];
    return draw_layers(all, from, to, picture, false) ? picture : nil;
}

static bool draw_step(id<MTLCommandBuffer> commands, NSUInteger i) {
    FilmStep *s = g_film_steps[i];
    NSUInteger count = s.flats.length / sizeof(RFFlat);
    FilmPass pass = {(uint32_t)i, (uint32_t)g_film_steps.count, 0, 0, {spread(i, 0.7548776662466927), spread(i, 0.5698402909980532)}};
    id<MTLBuffer> buffer = [g_device newBufferWithBytes:count ? s.flats.bytes : (float[36]){0}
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
        // A video shows one picture for the whole frame: that of the first step.
        bool traced = false;
        NSMutableSet<NSNumber *> *shown = [NSMutableSet set];
        for (FilmStep *s in steps) {
            const RFFlat *flats = s.flats.bytes;
            for (NSUInteger k = 0; k < s.flats.length / sizeof(RFFlat); k++) {
                traced = traced || (int)flats[k].kind == RF_WORLD;
                NSNumber *number = @(flats[k].mesh);
                if ((int)flats[k].kind != RF_PICTURE || [shown containsObject:number]) continue;
                [shown addObject:number];
                if (g_film_media[number] && !show_media(g_film_media[number], flats[k].time)) return false;
            }
        }
        id<MTLCommandBuffer> commands = [g_queue commandBuffer];
        if (traced && !trace_steps(commands)) return false;
        for (NSUInteger i = 0; i < steps.count; i++)
            if (!draw_step(commands, i)) return false;
        finish_film(commands);
        [commands commit];
        [commands waitUntilCompleted];
        g_film_steps = nil;
        return !commands.error || fail(commands.error.localizedDescription);
    }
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

bool rn_film_open(const char *path, int64_t width, int64_t height, int64_t rate, const uint8_t *sound, int64_t length) {
    @autoreleasepool {
        if (!start_film()) return false;
        if (g_writer) return fail(@"close the other video first");
        if (width < 16 || height < 16 || width > 8192 || height > 8192 || width % 2 || height % 2)
            return fail(@"the sides of a video are even, and 16 to 8192 pixels");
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
        g_writer_video = [AVAssetWriterInput assetWriterInputWithMediaType:AVMediaTypeVideo outputSettings:@{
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
            },
        }];
        g_writer_frames = [AVAssetWriterInputPixelBufferAdaptor assetWriterInputPixelBufferAdaptorWithAssetWriterInput:g_writer_video
            sourcePixelBufferAttributes:@{
                (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA), (id)kCVPixelBufferWidthKey : @(width),
                (id)kCVPixelBufferHeightKey : @(height), (id)kCVPixelBufferMetalCompatibilityKey : @YES,
                (id)kCVPixelBufferIOSurfacePropertiesKey : @{},
            }];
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
        if (!g_writer_textures && CVMetalTextureCacheCreate(NULL, NULL, g_device, NULL, &g_writer_textures) != kCVReturnSuccess)
            return writer_failed();
        g_writer_rate = rate;
        g_writer_count = 0;
        if (![g_writer startWriting]) return writer_failed();
        [g_writer startSessionAtSourceTime:kCMTimeZero];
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
        if (!g_writer) return fail(@"open a video first");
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
        bool moved = rename(made.fileSystemRepresentation, g_writer_path.fileSystemRepresentation) == 0;
        NSString *reason = moved ? nil : [NSString stringWithFormat:@"%@: %s", g_writer_path, strerror(errno)];
        remove_writer_folder();
        return moved || fail(reason);
    }
}
