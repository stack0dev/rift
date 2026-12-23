// A user of the app for test_window.sh. The server is fake_claude.rift.
#import "../rift-native/shim/window_user.h"

static NSString *saved(void) {
    return [NSString stringWithContentsOfFile:@(getenv("CHATS_FILE")) encoding:NSUTF8StringEncoding error:nil];
}

/// Waits at most ten seconds for a text in the file of the chats.
static void wait_for(NSString *text, const char *what) {
    bool found = false;
    for (int i = 0; i < 200 && !found; i++) {
        usleep(50000);
        found = [saved() containsString:text];
    }
    if (!found) {
        NSString *all = saved();
        NSString *end = all.length > 1000 ? [all substringFromIndex:all.length - 1000] : all;
        fprintf(stderr, "the end of the file is: %s\n", end.UTF8String);
    }
    check(found, what);
}

static void enter(NSEventModifierFlags flags) { key(36, @"\r", flags); }

/// Writes a picture of the window for a person to look at, when the test asks for one.
static void picture(NSString *name) {
    const char *folder = getenv("CHATS_PICTURES");
    if (!folder) return;
    __block NSInteger number = 0;
    // A window that others cover does not draw.
    on_main(^{
        [app_window() orderFrontRegardless];
        number = app_window().windowNumber;
    });
    usleep(300000);
    NSTask *task = [NSTask new];
    task.executableURL = [NSURL fileURLWithPath:@"/usr/sbin/screencapture"];
    task.arguments = @[ @"-x", @"-o", @"-l", @(number).stringValue, [NSString stringWithFormat:@"%s/%@.png", folder, name] ];
    if ([task launchAndReturnError:nil]) [task waitUntilExit];
}

static void use_the_app(void) {
    __block NSWindow *window = nil;
    for (int i = 0; i < 100 && !window; i++) on_main(^{ window = app_window(); });
    check(window != nil, "the window opens");
    // The app looks for its key first.
    usleep(500000);
    type(@"Hello there");
    enter(NSEventModifierFlagShift);
    type(@"friend");
    enter(0);
    wait_for(@"You said: Hello there\\nfriend", "a reply is in the file");
    type(@"long please");
    enter(0);
    usleep(1200000);
    // The window takes text while the reply arrives.
    type(@"endless");
    picture(@"arriving");
    wait_for(@"## Part 40", "a long reply is in the file");
    enter(0);
    usleep(700000);
    picture(@"endless");
    // The button at the lower right corner of the text area stops the reply.
    __block double height = 0;
    on_main(^{ height = app_window().frame.size.height; });
    click(974, height - 40, 1);
    wait_for(@"You stopped the reply.", "a stopped reply is in the file with a note");
    type(@"after");
    enter(0);
    wait_for(@"You said: after", "the chat goes on after a stopped reply");
    picture(@"done");
    on_main(^{ [app_window() performClose:nil]; });
}

__attribute__((constructor)) static void start(void) { start_user(@"Chat", use_the_app); }
