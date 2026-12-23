// Checks the event loop of the macOS shim. Opens a small window for about two seconds.
#import <AppKit/AppKit.h>
#import "rift_native.h"

static bool g_nested;
static int g_failed;

static void expect(bool ok, const char *claim) {
    printf("%s: %s\n", ok ? "ok" : "FAILED", claim);
    if (!ok) g_failed = 1;
}

static NSDictionary *frame(bool animate, double timeout_ms) {
    const char *text = rn_frame(animate, timeout_ms);
    if (!text) {
        printf("FAILED: rn_frame: %s\n", rn_error());
        exit(1);
    }
    return [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:text length:strlen(text)]
                                           options:0
                                             error:nil];
}

static void later(double seconds, void (^block)(void)) {
    NSTimer *timer = [NSTimer timerWithTimeInterval:seconds repeats:NO block:^(NSTimer *t) {
        (void)t;
        block();
    }];
    [NSRunLoop.mainRunLoop addTimer:timer forMode:NSRunLoopCommonModes];
}

// Runs the loop in the mode that AppKit uses while the user resizes a window.
static void nested_loop(double seconds) {
    g_nested = true;
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    while (end.timeIntervalSinceNow > 0)
        [NSApp nextEventMatchingMask:NSEventMaskLeftMouseUp untilDate:end inMode:NSEventTrackingRunLoopMode dequeue:YES];
    g_nested = false;
}

// The next event of this kind. Other events, such as a move of the pointer, can come first.
static NSArray *event_of(NSString *kind) {
    for (int i = 0; i < 20; i++)
        for (NSArray *event in frame(false, 100)[@"events"])
            if ([event[0] isEqual:kind]) return event;
    return @[];
}

static void check_text_input(void) {
    NSView<NSTextInputClient> *view = NSApp.windows.lastObject.contentView;
    NSRange none = NSMakeRange(NSNotFound, 0);
    for (NSWindow *window in NSApp.windows)
        if ([window.contentView conformsToProtocol:@protocol(NSTextInputClient)] && window.visible)
            view = (NSView<NSTextInputClient> *)window.contentView;

    // The emoji is one code point and two UTF-16 units.
    rn_text_input("a\xF0\x9F\x98\x80" "e", 3, 3, 10, 20, 1, 16, RN_FIELD);
    expect(NSEqualRanges(view.selectedRange, NSMakeRange(4, 0)), "the selection is in UTF-16 units");
    expect([[view attributedSubstringForProposedRange:NSMakeRange(3, 9) actualRange:NULL].string isEqual:@"e"],
           "an input method reads the text");
    [view insertText:@"\u00e9" replacementRange:NSMakeRange(3, 1)];
    expect([event_of(@"text") isEqual:@[ @"text", @"\u00e9", @2, @3 ]], "an accent replaces its letter");
    [view setMarkedText:@"ka" selectedRange:NSMakeRange(2, 0) replacementRange:none];
    expect([event_of(@"compose") isEqual:@[ @"compose", @"ka", @2, @2, @-1, @-1 ]], "composed text gives an event");
    expect(view.hasMarkedText && NSEqualRanges(view.markedRange, NSMakeRange(4, 2)), "composed text is marked");
    [view insertText:@"\u304b" replacementRange:none];
    expect([event_of(@"text") isEqual:@[ @"text", @"\u304b", @-1, @-1 ]] && !view.hasMarkedText, "final text ends the composition");
    NSRect caret = [view firstRectForCharacterRange:NSMakeRange(0, 0) actualRange:NULL];
    NSRect content = [view.window contentRectForFrameRect:view.window.frame];
    expect(fabs(caret.origin.x - content.origin.x - 10) < 1 && fabs(NSMaxY(content) - NSMaxY(caret) - 20) < 1,
           "the input method finds the caret on the screen");

    NSEvent *(^key)(NSString *, unsigned short) = ^(NSString *text, unsigned short code) {
        return [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint modifierFlags:0 timestamp:0
                            windowNumber:view.window.windowNumber context:nil characters:text
             charactersIgnoringModifiers:text isARepeat:NO keyCode:code];
    };
    [view keyDown:key(@"\r", 36)];
    expect([event_of(@"key_down")[1] isEqual:@36], "Return is a key and not text");
    rn_text_input_end();
    [view keyDown:key(@"x", 7)];
    expect([event_of(@"key_down")[2] isEqual:@"x"], "without text input a letter is a key");

    const char *menus = "[{\"title\":\"Edit\",\"items\":[{\"id\":\"redo\",\"title\":\"Redo\","
                        "\"shortcut\":\"Command+Shift+z\",\"enabled\":true,\"checked\":false},{}]}]";
    expect(rn_set_menus(menus) && NSApp.mainMenu.numberOfItems == 3, "the menus are set");
    [[NSApp.mainMenu itemAtIndex:1].submenu performActionForItemAtIndex:0];
    expect([event_of(@"menu") isEqual:@[ @"menu", @"redo" ]], "a menu item gives an event");
    expect(!rn_set_menus("[{\"title\":\"A\",\"items\":[{\"id\":\"b\",\"title\":\"B\",\"shortcut\":\"Hyper+b\"}]}]"),
           "an unknown shortcut is an error");
    expect(rn_cursor(RN_TEXT_CURSOR) && !rn_cursor(99), "a pointer shape is set");
}

static void wake_later(int times) {
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 50 * NSEC_PER_MSEC), dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
        for (int i = 0; i < times; i++) rn_wake();
    });
}

static void check_wake(void) {
    wake_later(1000);
    int woken = 0;
    for (int i = 0; i < 10; i++)
        for (NSArray *event in frame(false, 50)[@"events"]) woken += [event isEqual:@[ @"wake" ]];
    printf("events of 1000 wakes: %d\n", woken);
    expect(woken >= 1 && woken < 100, "another thread makes a frame due");

    rn_wake();
    expect([event_of(@"wake") isEqual:@[ @"wake" ]], "a wake before the wait counts");

    [NSApp.windows.firstObject orderOut:nil];
    while ([frame(false, 300)[@"reason"] isEqual:@"frame"]) {}
    for (int i = 0; i < 5; i++) {
        wake_later(1);
        NSDictionary *hidden = frame(false, 1000);
        double start = CACurrentMediaTime();
        bool drawn = rn_submit(NULL, 0, 1, 1, 1);
        expect([hidden[@"events"] isEqual:@[ @[ @"wake" ] ]] && drawn && CACurrentMediaTime() - start < 0.1,
               "a hidden window gets a wake and does not wait for the display");
    }
    [NSApp.windows.firstObject makeKeyAndOrderFront:nil];
    expect([event_of(@"resize") isEqual:@[ @"resize" ]], "a window that shows again draws the frame that was lost");
}

// The app draws the title bar, so a press there must reach its view.
static void check_title_bar(void) {
    if (!rn_open("rift-native check", 320, 200, RN_FULL_SIZE_CONTENT)) expect(false, rn_error());
    frame(true, 1000);
    NSWindow *window = nil;
    for (NSWindow *each in NSApp.windows)
        if (each.visible && each.styleMask & NSWindowStyleMaskFullSizeContentView) window = each;
    NSView *close = [window standardWindowButton:NSWindowCloseButton];
    NSRect at = [close convertRect:close.bounds toView:nil];
    double top = NSHeight(window.frame);
    expect(fabs(top - NSMidY(at) - RN_TITLE_BAR / 2.0) <= 1, "the window buttons are in the middle of the title bar");
    NSView *frame_view = window.contentView.superview;
    expect([frame_view hitTest:NSMakePoint(200, top - 24)] == window.contentView, "a press on the title bar reaches the app");
    expect([frame_view hitTest:NSMakePoint(NSMidX(at), NSMidY(at))] == close, "the close button works");
    expect(!window.contentView.mouseDownCanMoveWindow, "the app decides what moves the window");
    rn_close();
}

static void check_save(void) {
    NSString *folder = [NSTemporaryDirectory() stringByAppendingPathComponent:NSUUID.UUID.UUIDString];
    NSString *path = [folder stringByAppendingPathComponent:@"a/b.txt"];
    bool ok = rn_save(path.UTF8String, "one") && rn_save(path.UTF8String, "two");
    expect(ok && [[NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:nil] isEqual:@"two"],
           "a file is saved in a new folder and replaced");
    expect(!rn_save("relative.txt", "x") && !rn_save("/dev/null/x", "x"), "a wrong path is an error");
    [NSFileManager.defaultManager removeItemAtPath:folder error:nil];
}

static void open_window(void) {
    if (!rn_open("rift-native check", 320, 200, 0)) {
        printf("FAILED: rn_open: %s\n", rn_error());
        exit(1);
    }
}

int main(void) {
    open_window();
    for (int i = 0; i < 5; i++) {
        frame(true, 1000);
        rn_submit(NULL, 0, 1, 1, 1);
    }

    later(0.01, ^{ nested_loop(0.5); });
    int during = 0;
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:0.8];
    while (end.timeIntervalSinceNow > 0) {
        frame(true, 1000);
        during += g_nested;
        if (!rn_submit(NULL, 0, 1, 1, 1)) expect(false, rn_error());
    }
    printf("frames during a nested loop of 0.5 s: %d\n", during);
    expect(during >= 20, "the app draws while AppKit runs a loop of its own");

    while ([frame(false, 200)[@"reason"] isEqual:@"frame"]) {}
    expect([frame(false, 200)[@"reason"] isEqual:@"timeout"], "an idle app gets no frame");

    check_text_input();
    check_wake();

    later(0.05, ^{ [NSApp.windows.firstObject setContentSize:NSMakeSize(400, 250)]; });
    NSDictionary *resized = frame(false, 1000);
    expect([resized[@"reason"] isEqual:@"frame"] && [resized[@"width"] isEqual:@400] && [resized[@"height"] isEqual:@250],
           "a new size makes a frame due");

    later(0.05, ^{ [NSApp.keyWindow ?: NSApp.windows.firstObject performClose:nil]; });
    NSString *reason = @"";
    for (int i = 0; i < 20 && ![reason isEqual:@"closed"]; i++) reason = frame(false, 1000)[@"reason"];
    expect([reason isEqual:@"closed"], "closing the window ends the wait");
    expect([frame(false, 1000)[@"reason"] isEqual:@"closed"], "a closed window stays closed");

    for (int i = 0; i < 3; i++) {
        rn_close();
        open_window();
        expect([frame(true, 1000)[@"reason"] isEqual:@"frame"], "a window opens again after a close");
    }
    rn_close();
    check_title_bar();
    check_save();
    return g_failed;
}
