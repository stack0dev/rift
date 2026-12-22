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

@interface RiftHostView : NSView
@property(nonatomic, strong) NSMutableArray<NSString *> *eventQueue;
@property(nonatomic, assign) BOOL closed;
@end

@implementation RiftHostView

- (BOOL)acceptsFirstResponder {
  return YES;
}

- (BOOL)isFlipped {
  return YES;
}

- (void)pushEvent:(NSString *)json {
  if (json) {
    [self.eventQueue addObject:json];
  }
}

- (void)mouseDown:(NSEvent *)event {
  NSPoint pt = [self convertPoint:event.locationInWindow fromView:nil];
  [self pushEvent:[NSString stringWithFormat:@"{\"kind\":\"click\",\"x\":%ld,\"y\":%ld}",
                                             (long)llround(pt.x), (long)llround(pt.y)]];
}

- (void)scrollWheel:(NSEvent *)event {
  long dy = (long)llround(-event.scrollingDeltaY);
  if (dy != 0) {
    [self pushEvent:[NSString stringWithFormat:@"{\"kind\":\"scroll\",\"dy\":%ld}", dy]];
  }
}

- (void)keyDown:(NSEvent *)event {
  unsigned short kc = event.keyCode;
  NSEventModifierFlags mods = event.modifierFlags;
  if (kc == 48) {
    NSString *k = (mods & NSEventModifierFlagShift) ? @"Shift+Tab" : @"Tab";
    [self pushEvent:[NSString stringWithFormat:@"{\"kind\":\"key\",\"key\":\"%@\"}", k]];
    return;
  }
  if (kc == 36 || kc == 76) {
    [self pushEvent:@"{\"kind\":\"key\",\"key\":\"Enter\"}"];
    return;
  }
  if (kc == 53) {
    [self pushEvent:@"{\"kind\":\"key\",\"key\":\"Escape\"}"];
    return;
  }
  if (kc == 51) {
    [self pushEvent:@"{\"kind\":\"key\",\"key\":\"Backspace\"}"];
    return;
  }
  NSString *chars = event.characters;
  if (chars.length > 0) {
    unichar ch = [chars characterAtIndex:0];
    if (ch >= 32 && ch < 127) {
      NSString *esc = (ch == '"' || ch == '\\')
                          ? [NSString stringWithFormat:@"\\%C", ch]
                          : [NSString stringWithFormat:@"%C", ch];
      [self pushEvent:[NSString stringWithFormat:@"{\"kind\":\"text\",\"text\":\"%@\"}", esc]];
    }
  }
}

@end

@interface RiftWindowDelegate : NSObject <NSWindowDelegate>
@property(nonatomic, weak) RiftHostView *hostView;
@end

@implementation RiftWindowDelegate

- (void)windowWillClose:(NSNotification *)notification {
  (void)notification;
  self.hostView.closed = YES;
  [self.hostView pushEvent:@"{\"kind\":\"close\"}"];
}

- (void)windowDidResize:(NSNotification *)notification {
  NSWindow *win = notification.object;
  NSRect frame = [win contentRectForFrameRect:win.frame];
  [self.hostView pushEvent:[NSString stringWithFormat:@"{\"kind\":\"resize\",\"width\":%ld,\"height\":%ld}",
                                                      (long)llround(frame.size.width),
                                                      (long)llround(frame.size.height)]];
}

@end

typedef struct RiftHostContext {
  NSWindow *window;
  RiftHostView *view;
  RiftWindowDelegate *delegate;
  CAMetalLayer *metalLayer;
  id<MTLDevice> device;
  id<MTLCommandQueue> queue;
  id<MTLRenderPipelineState> pipeline;
  id<MTLTexture> texture;
  int64_t texWidth;
  int64_t texHeight;
  uint8_t *rgbaScratch;
  size_t rgbaScratchCap;
  char *lastEventBuf;
} RiftHostContext;

int64_t rift_ui_host_version(void) {
  return 1;
}

bool rift_ui_host_has_metal(void) {
  @autoreleasepool {
    id<MTLDevice> dev = MTLCreateSystemDefaultDevice();
    return dev != nil;
  }
}

int64_t rift_ui_host_create(const char *title, int64_t width, int64_t height) {
  @autoreleasepool {
    if (NSApp == nil) {
      [NSApplication sharedApplication];
      [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
    }
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    if (!device) {
      return 0;
    }
    NSError *err = nil;
    id<MTLLibrary> lib = [device newLibraryWithSource:kQuadShaderSource options:nil error:&err];
    if (!lib) {
      return 0;
    }
    MTLRenderPipelineDescriptor *pdesc = [[MTLRenderPipelineDescriptor alloc] init];
    pdesc.vertexFunction = [lib newFunctionWithName:@"vs_main"];
    pdesc.fragmentFunction = [lib newFunctionWithName:@"fs_main"];
    pdesc.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
    id<MTLRenderPipelineState> pipeline = [device newRenderPipelineStateWithDescriptor:pdesc error:&err];
    if (!pipeline) {
      return 0;
    }

    NSRect rect = NSMakeRect(0, 0, (CGFloat)(width > 100 ? width : 520),
                             (CGFloat)(height > 100 ? height : 360));
    NSWindowStyleMask style = NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                              NSWindowStyleMaskMiniaturizable | NSWindowStyleMaskResizable;
    NSWindow *window = [[NSWindow alloc] initWithContentRect:rect
                                                   styleMask:style
                                                     backing:NSBackingStoreBuffered
                                                       defer:NO];
    [window setTitle:title ? [NSString stringWithUTF8String:title] : @"Rift UI"];
    [window center];

    RiftHostView *view = [[RiftHostView alloc] initWithFrame:rect];
    view.eventQueue = [NSMutableArray array];
    view.wantsLayer = YES;
    CAMetalLayer *metalLayer = [CAMetalLayer layer];
    metalLayer.device = device;
    metalLayer.pixelFormat = MTLPixelFormatBGRA8Unorm;
    metalLayer.framebufferOnly = YES;
    metalLayer.contentsScale = window.backingScaleFactor > 0 ? window.backingScaleFactor : 2.0;
    view.layer = metalLayer;

    RiftWindowDelegate *delegate = [[RiftWindowDelegate alloc] init];
    delegate.hostView = view;
    window.delegate = delegate;
    window.contentView = view;
    [window makeKeyAndOrderFront:nil];
    [window makeFirstResponder:view];
    [NSApp activateIgnoringOtherApps:YES];

    RiftHostContext *ctx = (RiftHostContext *)calloc(1, sizeof(RiftHostContext));
    ctx->window = window;
    ctx->view = view;
    ctx->delegate = delegate;
    ctx->metalLayer = metalLayer;
    ctx->device = device;
    ctx->queue = [device newCommandQueue];
    ctx->pipeline = pipeline;
    return (int64_t)(uintptr_t)ctx;
  }
}

bool rift_ui_host_present_rgb(int64_t handle, const uint8_t *rgb, int64_t width, int64_t height) {
  if (handle == 0 || rgb == NULL || width <= 0 || height <= 0) {
    return false;
  }
  @autoreleasepool {
    RiftHostContext *ctx = (RiftHostContext *)(uintptr_t)handle;
    if (ctx->view.closed) {
      return false;
    }
    size_t pixelCount = (size_t)width * (size_t)height;
    size_t need = pixelCount * 4;
    if (need > ctx->rgbaScratchCap) {
      free(ctx->rgbaScratch);
      ctx->rgbaScratch = (uint8_t *)malloc(need);
      if (!ctx->rgbaScratch) {
        ctx->rgbaScratchCap = 0;
        return false;
      }
      ctx->rgbaScratchCap = need;
    }
    for (size_t i = 0; i < pixelCount; i++) {
      ctx->rgbaScratch[i * 4 + 0] = rgb[i * 3 + 2]; // B
      ctx->rgbaScratch[i * 4 + 1] = rgb[i * 3 + 1]; // G
      ctx->rgbaScratch[i * 4 + 2] = rgb[i * 3 + 0]; // R
      ctx->rgbaScratch[i * 4 + 3] = 255;            // A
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

    MTLRegion region = MTLRegionMake2D(0, 0, (NSUInteger)width, (NSUInteger)height);
    [ctx->texture replaceRegion:region
                    mipmapLevel:0
                      withBytes:ctx->rgbaScratch
                    bytesPerRow:(NSUInteger)(width * 4)];

    ctx->metalLayer.drawableSize = CGSizeMake((CGFloat)width, (CGFloat)height);
    id<CAMetalDrawable> drawable = [ctx->metalLayer nextDrawable];
    if (!drawable) {
      return false;
    }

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

const char *rift_ui_host_poll_event(int64_t handle) {
  if (handle == 0) {
    return NULL;
  }
  @autoreleasepool {
    RiftHostContext *ctx = (RiftHostContext *)(uintptr_t)handle;
    NSEvent *ev = nil;
    while ((ev = [NSApp nextEventMatchingMask:NSEventMaskAny
                                    untilDate:[NSDate distantPast]
                                       inMode:NSDefaultRunLoopMode
                                      dequeue:YES]) != nil) {
      [NSApp sendEvent:ev];
    }
    [NSApp updateWindows];
    if (ctx->view.eventQueue.count == 0) {
      return NULL;
    }
    NSString *first = ctx->view.eventQueue[0];
    [ctx->view.eventQueue removeObjectAtIndex:0];
    const char *utf8 = first.UTF8String;
    free(ctx->lastEventBuf);
    ctx->lastEventBuf = strdup(utf8 ? utf8 : "");
    return ctx->lastEventBuf;
  }
}

void rift_ui_host_destroy(int64_t handle) {
  if (handle == 0) {
    return;
  }
  @autoreleasepool {
    RiftHostContext *ctx = (RiftHostContext *)(uintptr_t)handle;
    [ctx->window close];
    free(ctx->rgbaScratch);
    free(ctx->lastEventBuf);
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
