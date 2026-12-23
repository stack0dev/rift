// A user of the app for test_window.sh.
#import "../rift-native/shim/window_user.h"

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

__attribute__((constructor)) static void start(void) { start_user(@"Sheets", use_the_app); }
