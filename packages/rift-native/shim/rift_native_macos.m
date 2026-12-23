// The macOS implementation of rift_native.h: AppKit and the shared part.
#import <AppKit/AppKit.h>
#import <Carbon/Carbon.h>
#import "rift_native_apple.h"
#import "rift_film_macos.h"

// ---- The window ----

@interface RNView : NSView <NSTextInputClient>
@end

@interface RNWindowDelegate : NSObject <NSWindowDelegate>
@end

static NSWindow *g_window;
static RNView *g_view;
static RNWindowDelegate *g_delegate;

// While the user types a secret, no other program reads the keys, and input methods are off.
static bool g_secret, g_secure;

static void keep_keys_secret(void) {
    bool wanted = g_secret && g_window.isKeyWindow;
    if (wanted == g_secure) return;
    g_secure = wanted;
    if (wanted) EnableSecureEventInput();
    else DisableSecureEventInput();
}

static CGSize content_size(void) { return g_view.bounds.size; }
static NSArray<NSNumber *> *content_insets(void) { return @[ @0, @0, @0, @0 ]; }
static NSString *plain(id string) {
    return [string isKindOfClass:NSAttributedString.class] ? [string string] : string;
}
static void before_wait(void) {}
static bool can_draw(void) { return g_window.occlusionState & NSWindowOcclusionStateVisible; }
static bool resizes(void) { return g_view.inLiveResize; }

static void run_event_loop(void) {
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

static NSNumber *modifiers(NSEvent *e) {
    NSEventModifierFlags f = e.modifierFlags;
    return @((f & NSEventModifierFlagShift ? 1 : 0) | (f & NSEventModifierFlagControl ? 2 : 0) |
             (f & NSEventModifierFlagOption ? 4 : 0) | (f & NSEventModifierFlagCommand ? 8 : 0));
}

// ---- Text input ----

static NSEvent *g_key;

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
    set_up_layer(g_layer);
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
- (void)fitLayer { fit_layer(self.window.backingScaleFactor ?: 1); }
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
    keep_keys_secret();
    add_event(@[ @"focus", @YES ]);
}
- (void)windowDidResignKey:(NSNotification *)n {
    (void)n;
    keep_keys_secret();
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
        if (!window_is_open()) return false;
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

bool rn_text_input(const char *text, int64_t start, int64_t end, double x, double y, double width, double height,
                   int64_t kind) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (!window_is_open()) return false;
        if (kind < RN_KEYS || kind > RN_LINES) return fail(@"unknown kind of text input");
        g_input_on = true;
        g_secret = kind == RN_SECRET;
        keep_keys_secret();
        g_view.inputContext.allowedInputSourceLocales = g_secret ? @[ NSAllRomanInputSourcesLocaleIdentifier ] : nil;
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
        g_input_on = g_secret = false;
        keep_keys_secret();
        g_view.inputContext.allowedInputSourceLocales = nil;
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

// SFNS.ttf and the others are files that each app can read.
uint64_t rn_system_font(int64_t style) {
    (void)style;
    return 0;
}
int64_t rn_system_font_length(void) { return 0; }

bool rn_open_url(const char *url) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        NSURL *address = web_address(url);
        return address && ([NSWorkspace.sharedWorkspace openURL:address] || fail(@"no app opens this address"));
    }
}

bool rn_drag_window(void) {
    @autoreleasepool {
        if (!on_main_thread()) return false;
        if (!window_is_open()) return false;
        if (!g_press) return true;
        // As in other apps, a double click on the title bar zooms.
        if (g_press.clickCount == 2) [g_window performZoom:nil];
        else if (NSEvent.pressedMouseButtons & 1) [g_window performWindowDragWithEvent:g_press];
        return true;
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
        g_secret = false;
        keep_keys_secret();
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
