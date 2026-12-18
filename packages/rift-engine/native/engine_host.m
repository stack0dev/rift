#import <Cocoa/Cocoa.h>
#import <Metal/Metal.h>
#import <QuartzCore/CAMetalLayer.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

static NSString *const kQuadShaderSource =
    @"#include <metal_stdlib>\n"
     "using namespace metal;\n"
     "struct VOut { float4 pos [[position]]; float2 uv; };\n"
     "vertex VOut vs_main(uint vid [[vertex_id]]) {\n"
     "  const float2 pos[3] = { float2(-1.0, -1.0), float2(3.0, -1.0), float2(-1.0, 3.0) };\n"
     "  const float2 uv[3]  = { float2(0.0, 1.0),   float2(2.0, 1.0),  float2(0.0, -1.0) };\n"
     "  VOut o; o.pos = float4(pos[vid], 0.0, 1.0); o.uv = uv[vid]; return o;\n"
     "}\n"
     "fragment float4 fs_main(VOut in [[stage_in]], texture2d<float> tex [[texture(0)]]) {\n"
     "  constexpr sampler s(mag_filter::linear, min_filter::linear);\n"
     "  return tex.sample(s, in.uv);\n"
     "}\n";

// Bitmask returned by `rift_engine_host_poll_keys` for real-time 60fps game controls:
// bit 0: Left (A / LeftArrow)
// bit 1: Right (D / RightArrow)
// bit 2: Forward (W / UpArrow)
// bit 3: Backward (S / DownArrow)
// bit 4: Jump (Space)
// bit 5: Dash (Shift)
// bit 6: Toggle Colliders (C)
// bit 7: Reset (R)
// bit 8: Closed / Quit (Esc or window close)

@interface RiftEngineView : NSView
@property(nonatomic, assign) int64_t heldMask;
@property(nonatomic, assign) int64_t edgeMask;
@property(nonatomic, assign) BOOL closed;
@end

@implementation RiftEngineView

- (BOOL)acceptsFirstResponder {
  return YES;
}

- (void)setKeyCode:(unsigned short)kc down:(BOOL)down {
  int64_t bit = 0;
  if (kc == 0 || kc == 123) bit = (1LL << 0);       // A / Left
  else if (kc == 2 || kc == 124) bit = (1LL << 1);  // D / Right
  else if (kc == 13 || kc == 126) bit = (1LL << 2); // W / Up
  else if (kc == 1 || kc == 125) bit = (1LL << 3);  // S / Down
  else if (kc == 49) bit = (1LL << 4);              // Space
  else if (kc == 8 && down) self.edgeMask |= (1LL << 6);  // C
  else if (kc == 15 && down) self.edgeMask |= (1LL << 7); // R
  else if (kc == 53 && down) {
    self.closed = YES;
    self.edgeMask |= (1LL << 8);
  }
  if (bit != 0) {
    if (down) self.heldMask |= bit;
    else self.heldMask &= ~bit;
  }
}

- (void)keyDown:(NSEvent *)event {
  [self setKeyCode:event.keyCode down:YES];
}

- (void)keyUp:(NSEvent *)event {
  [self setKeyCode:event.keyCode down:NO];
}

- (void)flagsChanged:(NSEvent *)event {
  if (event.modifierFlags & NSEventModifierFlagShift) {
    self.heldMask |= (1LL << 5);
  } else {
    self.heldMask &= ~(1LL << 5);
  }
}

@end

@interface RiftEngineWinDelegate : NSObject <NSWindowDelegate>
@property(nonatomic, weak) RiftEngineView *view;
@end

@implementation RiftEngineWinDelegate
- (void)windowWillClose:(NSNotification *)notification {
  (void)notification;
  self.view.closed = YES;
  self.view.edgeMask |= (1LL << 8);
}
@end

typedef struct RiftEngineCtx {
  NSWindow *window;
  RiftEngineView *view;
  RiftEngineWinDelegate *delegate;
  CAMetalLayer *metalLayer;
  id<MTLDevice> device;
  id<MTLCommandQueue> queue;
  id<MTLRenderPipelineState> pipeline;
  id<MTLTexture> texture;
  int64_t texWidth;
  int64_t texHeight;
  uint8_t *rgbaScratch;
  size_t rgbaCap;
} RiftEngineCtx;

int64_t rift_engine_host_version(void) {
  return 1;
}

bool rift_engine_host_has_metal(void) {
  @autoreleasepool {
    return MTLCreateSystemDefaultDevice() != nil;
  }
}

int64_t rift_engine_host_create(const char *title, int64_t width, int64_t height) {
  @autoreleasepool {
    if (NSApp == nil) {
      [NSApplication sharedApplication];
      [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    }
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    if (!device) return 0;
    NSError *err = nil;
    id<MTLLibrary> lib = [device newLibraryWithSource:kQuadShaderSource options:nil error:&err];
    if (!lib) return 0;
    MTLRenderPipelineDescriptor *pdesc = [[MTLRenderPipelineDescriptor alloc] init];
    pdesc.vertexFunction = [lib newFunctionWithName:@"vs_main"];
    pdesc.fragmentFunction = [lib newFunctionWithName:@"fs_main"];
    pdesc.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
    id<MTLRenderPipelineState> pipeline = [device newRenderPipelineStateWithDescriptor:pdesc error:&err];
    if (!pipeline) return 0;

    NSRect rect = NSMakeRect(0, 0, (CGFloat)(width > 160 ? width : 640),
                             (CGFloat)(height > 120 ? height : 360));
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                              NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable;
    NSWindow *win = [[NSWindow alloc] initWithContentRect:rect
                                                styleMask:style
                                                  backing:NSBackingStoreBuffered
                                                    defer:NO];
    [win setTitle:title ? [NSString stringWithUTF8String:title] : @"Rift Engine 3D"];
    [win center];

    RiftEngineView *view = [[RiftEngineView alloc] initWithFrame:rect];
    view.wantsLayer = YES;
    CAMetalLayer *layer = [CAMetalLayer layer];
    layer.device = device;
    layer.pixelFormat = MTLPixelFormatBGRA8Unorm;
    layer.framebufferOnly = YES;
    layer.contentsScale = win.backingScaleFactor > 0 ? win.backingScaleFactor : 2.0;
    view.layer = layer;

    RiftEngineWinDelegate *del = [[RiftEngineWinDelegate alloc] init];
    del.view = view;
    win.delegate = del;
    win.contentView = view;
    [win makeKeyAndOrderFront:nil];
    [win makeFirstResponder:view];
    [NSApp activateIgnoringOtherApps:YES];

    RiftEngineCtx *ctx = (RiftEngineCtx *)calloc(1, sizeof(RiftEngineCtx));
    ctx->window = win;
    ctx->view = view;
    ctx->delegate = del;
    ctx->metalLayer = layer;
    ctx->device = device;
    ctx->queue = [device newCommandQueue];
    ctx->pipeline = pipeline;
    return (int64_t)(uintptr_t)ctx;
  }
}

int64_t rift_engine_host_poll_keys(int64_t handle) {
  if (handle == 0) return (1LL << 8);
  @autoreleasepool {
    RiftEngineCtx *ctx = (RiftEngineCtx *)(uintptr_t)handle;
    NSEvent *ev = nil;
    while ((ev = [NSApp nextEventMatchingMask:NSEventMaskAny
                                    untilDate:[NSDate distantPast]
                                       inMode:NSDefaultRunLoopMode
                                      dequeue:YES]) != nil) {
      [NSApp sendEvent:ev];
    }
    [NSApp updateWindows];
    int64_t out = ctx->view.heldMask | ctx->view.edgeMask;
    if (ctx->view.closed) out |= (1LL << 8);
    ctx->view.edgeMask = 0;
    return out;
  }
}

bool rift_engine_host_present_rgb(int64_t handle, const uint8_t *rgb, int64_t width, int64_t height) {
  if (handle == 0 || rgb == NULL || width <= 0 || height <= 0) return false;
  @autoreleasepool {
    RiftEngineCtx *ctx = (RiftEngineCtx *)(uintptr_t)handle;
    if (ctx->view.closed) return false;
    size_t n = (size_t)width * (size_t)height;
    size_t need = n * 4;
    if (need > ctx->rgbaCap) {
      free(ctx->rgbaScratch);
      ctx->rgbaScratch = (uint8_t *)malloc(need);
      if (!ctx->rgbaScratch) {
        ctx->rgbaCap = 0;
        return false;
      }
      ctx->rgbaCap = need;
    }
    for (size_t i = 0; i < n; i++) {
      ctx->rgbaScratch[i * 4 + 0] = rgb[i * 3 + 2];
      ctx->rgbaScratch[i * 4 + 1] = rgb[i * 3 + 1];
      ctx->rgbaScratch[i * 4 + 2] = rgb[i * 3 + 0];
      ctx->rgbaScratch[i * 4 + 3] = 255;
    }
    if (!ctx->texture || ctx->texWidth != width || ctx->texHeight != height) {
      MTLTextureDescriptor *td =
          [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                             width:(NSUInteger)width
                                                            height:(NSUInteger)height
                                                         mipmapped:NO];
      td.usage = MTLTextureUsageShaderRead;
      ctx->texture = [ctx->device newTextureWithDescriptor:td];
      ctx->texWidth = width;
      ctx->texHeight = height;
    }
    [ctx->texture replaceRegion:MTLRegionMake2D(0, 0, (NSUInteger)width, (NSUInteger)height)
                    mipmapLevel:0
                      withBytes:ctx->rgbaScratch
                    bytesPerRow:(NSUInteger)(width * 4)];
    ctx->metalLayer.drawableSize = CGSizeMake((CGFloat)width, (CGFloat)height);
    id<CAMetalDrawable> drawable = [ctx->metalLayer nextDrawable];
    if (!drawable) return false;
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = drawable.texture;
    pass.colorAttachments[0].loadAction = MTLLoadActionDontCare;
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTLCommandBuffer> cmd = [ctx->queue commandBuffer];
    id<MTLRenderCommandEncoder> enc = [cmd renderCommandEncoderWithDescriptor:pass];
    [enc setRenderPipelineState:ctx->pipeline];
    [enc setFragmentTexture:ctx->texture atIndex:0];
    [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [enc endEncoding];
    [cmd presentDrawable:drawable];
    [cmd commit];
    return true;
  }
}

void rift_engine_host_destroy(int64_t handle) {
  if (handle == 0) return;
  @autoreleasepool {
    RiftEngineCtx *ctx = (RiftEngineCtx *)(uintptr_t)handle;
    [ctx->window close];
    free(ctx->rgbaScratch);
    ctx->window = nil;
    ctx->view = nil;
    ctx->delegate = nil;
    ctx->metalLayer = nil;
    ctx->texture = nil;
    ctx->pipeline = nil;
    ctx->queue = nil;
    ctx->device = nil;
    free(ctx);
  }
}
