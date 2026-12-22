// A user for test_window.sh. The library is loaded into the app and gives its window the events of
// a keyboard and a pointer, so it needs no permission to control the computer.
#import <AppKit/AppKit.h>

static void on_main(void (^work)(void)) {
    dispatch_sync(dispatch_get_main_queue(), work);
    usleep(40000);
}

static NSWindow *app_window(void) {
    for (NSWindow *w in NSApp.windows)
        if (w.visible && [w.title isEqual:@"Sheets"]) return w;
    return nil;
}

static void check(bool ok, const char *what) {
    fprintf(stderr, "%s: %s\n", ok ? "ok" : "failed", what);
    if (!ok) _exit(1);
}

static void key(unsigned short code, NSString *text, NSEventModifierFlags flags) {
    on_main(^{
        for (int down = 1; down >= 0; down--)
            [NSApp postEvent:[NSEvent keyEventWithType:down ? NSEventTypeKeyDown : NSEventTypeKeyUp
                                              location:NSZeroPoint
                                         modifierFlags:flags
                                             timestamp:NSProcessInfo.processInfo.systemUptime
                                          windowNumber:app_window().windowNumber
                                               context:nil
                                            characters:text
                           charactersIgnoringModifiers:text
                                             isARepeat:NO
                                               keyCode:code]
                     atStart:NO];
    });
}

static void type(NSString *text) {
    for (NSUInteger i = 0; i < text.length; i++) key(0, [text substringWithRange:NSMakeRange(i, 1)], 0);
}

// `x` and `y` are from the top left corner of the window. The first click on a window that is not
// active only activates it, so the view under the pointer gets the event directly.
static void pointer(NSEventType kind, double x, double y, NSInteger clicks) {
    static NSView *pressed;
    on_main(^{
        NSWindow *w = app_window();
        NSPoint at = NSMakePoint(x, w.frame.size.height - y);
        NSEvent *e = [NSEvent mouseEventWithType:kind
                                        location:at
                                   modifierFlags:0
                                       timestamp:NSProcessInfo.processInfo.systemUptime
                                    windowNumber:w.windowNumber
                                         context:nil
                                     eventNumber:0
                                      clickCount:clicks
                                        pressure:1];
        if (kind == NSEventTypeLeftMouseDown) {
            pressed = [w.contentView.superview hitTest:at];
            [pressed mouseDown:e];
        } else if (kind == NSEventTypeLeftMouseDragged) {
            [pressed mouseDragged:e];
        } else {
            [pressed mouseUp:e];
        }
    });
}

static void click(double x, double y, NSInteger clicks) {
    pointer(NSEventTypeLeftMouseDown, x, y, clicks);
    pointer(NSEventTypeLeftMouseUp, x, y, clicks);
}

static void use_the_app(void) {
    NSString *path = @(getenv("SHEETS_FILE"));
    __block NSWindow *window = nil;
    for (int i = 0; i < 100 && !window; i++) on_main(^{ window = app_window(); });
    check(window != nil, "the window opens");
    check(![NSFileManager.defaultManager fileExistsAtPath:path], "nothing is saved before a change");
    key(125, @"\uF701", 0);
    for (int i = 0; i < 10; i++) key(125, @"\uF701", 0);
    type(@"Ski pass");
    key(48, @"\t", 0);
    // The formula gets its references from the pointer: G2, and then a drag to G4.
    type(@"=SUM(");
    double left = 220 + 44 + 700, top = 48 + 36 + 1 + 28;
    pointer(NSEventTypeLeftMouseDown, left, top + 40, 1);
    pointer(NSEventTypeLeftMouseDragged, left, top + 100, 1);
    pointer(NSEventTypeLeftMouseUp, left, top + 100, 1);
    key(36, @"\r", 0);
    // The edge of column A goes 20 points to the right.
    pointer(NSEventTypeLeftMouseDown, 220 + 44 + 180, 48 + 36 + 10, 1);
    pointer(NSEventTypeLeftMouseDragged, 220 + 44 + 200, 48 + 36 + 10, 1);
    pointer(NSEventTypeLeftMouseUp, 220 + 44 + 200, 48 + 36 + 10, 1);
    bool saved = false;
    for (int i = 0; i < 100 && !saved; i++) {
        usleep(50000);
        saved = [NSFileManager.defaultManager fileExistsAtPath:path];
    }
    check(saved, "the app saves while it is open");
    // This change is saved when the window closes.
    click(220 + 44 + 20, top + 28 * 12 + 10, 1);
    type(@"last");
    key(36, @"\r", 0);
    on_main(^{ [app_window() performClose:nil]; });
}

__attribute__((constructor)) static void start(void) {
    // Only the app, and not a program that it starts, has a user.
    unsetenv("DYLD_INSERT_LIBRARIES");
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{ use_the_app(); });
}
