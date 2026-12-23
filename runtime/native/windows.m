#import "tab.h"

void Present(BNKTab *tab, BOOL offscreen) {
    NSRect rect = tab.web.bounds;
    [tab.web removeFromSuperview];
    [tab.window orderOut:nil];
    [tab.window close];
    tab.offscreen = offscreen;
    NSWindowStyleMask style = offscreen ? NSWindowStyleMaskBorderless :
        NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable;
    NSWindow *window = [[NSWindow alloc] initWithContentRect:rect styleMask:style backing:NSBackingStoreBuffered defer:NO];
    tab.window = window;
    window.releasedWhenClosed = NO;
    window.animationBehavior = NSWindowAnimationBehaviorNone;
    window.excludedFromWindowsMenu = YES;
    window.contentView = tab.web;
    if (offscreen) {
        window.alphaValue = 0;
        window.hasShadow = NO;
        window.ignoresMouseEvents = YES;
        window.collectionBehavior = NSWindowCollectionBehaviorTransient | NSWindowCollectionBehaviorIgnoresCycle;
        [window orderBack:nil];
    } else {
        window.title = @"Blood Native Kit";
        [window center];
        [window orderFront:nil];
    }
}

Object Handoff(BNKTab *tab, BOOL show) {
    if (!tab.persistent) return Problem(@"policy",@"Handoff requires a persistent profile");
    if (!tab.window && tab.web.superview) return Failure(@"Detach the embedded view first");
    if (tab.handoff != show || (tab.window.visible && !tab.offscreen) != show) {
        Present(tab,!show);
        tab.handoff = show;
        [tab event:show ? @"handoff.shown" : @"handoff.hidden" data:@{}];
    }
    return tab.status;
}
