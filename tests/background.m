#import <AppKit/AppKit.h>
#include <assert.h>
#include <unistd.h>

// Independently sample activation, pointer location and on-screen windows.
int main(int argc, char **argv) {
    @autoreleasepool {
        assert(argc == 2 || argc == 3);
        BOOL visible = NO;
        pid_t pid = atoi(argv[1]);
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:pid];
        assert(app && app.activationPolicy != NSApplicationActivationPolicyRegular);
        assert(!app.active && NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier != pid);
        NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionOnScreenOnly,kCGNullWindowID));
        for (NSDictionary *window in windows) {
            if ([window[(id)kCGWindowOwnerPID] intValue] == pid && [window[(id)kCGWindowAlpha] doubleValue] > 0)
                visible = YES;
        }
        assert(visible == (argc == 3));
        NSPoint cursor = NSEvent.mouseLocation;
        printf("%d %.2f %.2f\n",NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier,cursor.x,cursor.y);
    }
}
