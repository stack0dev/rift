// A player for test_window.sh. The library is loaded into the game and gives its window the events
// of a keyboard, so it needs no permission to control the computer.
#import <AppKit/AppKit.h>

static void on_main(void (^work)(void)) { dispatch_sync(dispatch_get_main_queue(), work); }

static NSWindow *game_window(void) {
    for (NSWindow *w in NSApp.windows)
        if (w.visible && [w.title isEqual:@"Rift Runner 3D"]) return w;
    return nil;
}

static void send_key(NSEventType kind, unsigned short code, NSString *text, NSEventModifierFlags flags) {
    on_main(^{
        [NSApp postEvent:[NSEvent keyEventWithType:kind
                                          location:NSZeroPoint
                                     modifierFlags:flags
                                         timestamp:NSProcessInfo.processInfo.systemUptime
                                      windowNumber:game_window().windowNumber
                                           context:nil
                                        characters:text
                       charactersIgnoringModifiers:text
                                         isARepeat:NO
                                           keyCode:code]
                 atStart:NO];
    });
}

static void play(void) {
    __block NSWindow *window = nil;
    for (int i = 0; i < 100 && !window; i++) {
        usleep(50000);
        on_main(^{ window = game_window(); });
    }
    if (!window) {
        fprintf(stderr, "failed: the window did not open\n");
        _exit(1);
    }
    usleep(500000);
    send_key(NSEventTypeKeyDown, 8, @"c", 0);
    send_key(NSEventTypeKeyUp, 8, @"c", 0);
    // Shift goes down with no other key, then W. Both are still down at the end.
    send_key(NSEventTypeFlagsChanged, 56, @"", NSEventModifierFlagShift);
    send_key(NSEventTypeKeyDown, 13, @"W", NSEventModifierFlagShift);
    usleep(300000);
    send_key(NSEventTypeKeyDown, 53, @"\033", NSEventModifierFlagShift);
}

__attribute__((constructor)) static void start(void) {
    // Only the game, and not a program that it starts, has a player.
    unsetenv("DYLD_INSERT_LIBRARIES");
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{ play(); });
}
