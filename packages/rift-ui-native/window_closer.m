// Closes the window of `check_jobs.rift` as its close button does. Any thread can call it.
#import <AppKit/AppKit.h>

void check_close_window(void) {
    CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes, ^{
        for (NSWindow *window in NSApp.windows)
            if (window.visible) [window performClose:nil];
    });
    CFRunLoopWakeUp(CFRunLoopGetMain());
}
