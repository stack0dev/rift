// A user for tests of a window. A test includes this, calls
// `start_user` from a constructor, and is loaded into the app as a library. It gives the window the events of a
// keyboard and a pointer, so it needs no permission to control the computer.
#import <AppKit/AppKit.h>

static NSString *user_title;

__attribute__((unused)) static void on_main(void (^work)(void)) {
    dispatch_sync(dispatch_get_main_queue(), work);
    usleep(40000);
}

__attribute__((unused)) static NSWindow *app_window(void) {
    for (NSWindow *w in NSApp.windows)
        if (w.visible && [w.title isEqual:user_title]) return w;
    return nil;
}

__attribute__((unused)) static void check(bool ok, const char *what) {
    fprintf(stderr, "%s: %s\n", ok ? "ok" : "failed", what);
    if (!ok) _exit(1);
}

__attribute__((unused)) static void key(unsigned short code, NSString *text, NSEventModifierFlags flags) {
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

__attribute__((unused)) static void type(NSString *text) {
    for (NSUInteger i = 0; i < text.length; i++) key(0, [text substringWithRange:NSMakeRange(i, 1)], 0);
}

// `x` and `y` are from the top left corner of the window. The first click on a window that is not
// active only activates it, so the view under the pointer gets the event directly.
__attribute__((unused)) static void pointer(NSEventType kind, double x, double y, NSInteger clicks) {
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

__attribute__((unused)) static void click(double x, double y, NSInteger clicks) {
    pointer(NSEventTypeLeftMouseDown, x, y, clicks);
    pointer(NSEventTypeLeftMouseUp, x, y, clicks);
}

/// Runs `work` beside the app whose window has the title `title`.
__attribute__((unused)) static void start_user(NSString *title, void (*work)(void)) {
    // Only the app, and not a program that it starts, has a user.
    unsetenv("DYLD_INSERT_LIBRARIES");
    user_title = title;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{ work(); });
}
