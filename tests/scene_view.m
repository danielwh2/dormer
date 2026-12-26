#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#import <IOSurface/IOSurface.h>
#include <assert.h>
#include "dormer.h"

static void call(const char *name, const char *json) {
    uint8_t out[2048] = {0};
    size_t n = dormer_call((const uint8_t *)name,strlen(name),(const uint8_t *)json,strlen(json),out,sizeof out);
    assert(n && n < sizeof out && !strstr((const char *)out,"\"error\""));
}

static void checkFrame(NSView *view, size_t width, int channel) {
    IOSurfaceRef surface = (__bridge IOSurfaceRef)view.layer.contents;
    assert(surface && CFGetTypeID(surface) == IOSurfaceGetTypeID());
    assert(IOSurfaceGetWidth(surface) == width && IOSurfaceGetHeight(surface) == 240);
    assert(IOSurfaceLock(surface,kIOSurfaceLockReadOnly,NULL)==0);
    uint8_t *bgra = IOSurfaceGetBaseAddress(surface);
    assert(bgra && bgra[channel] == 255 && bgra[2-channel] == 0 && bgra[3] == 255);
    assert(IOSurfaceUnlock(surface,kIOSurfaceLockReadOnly,NULL)==0);
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        assert(blood_thread_enter()==0);
        const uint8_t key[] = "demo";
        assert(!dormer_scene_view(key,4));
        call("preview_open","{\"tabId\":\"demo\",\"backend\":\"scene\",\"clock\":\"manual\",\"url\":\"about:blank\",\"width\":220,\"height\":120}");
        call("preview_evaluate","{\"tabId\":\"demo\",\"expression\":\"document.body.style.background='red';setTimeout(()=>document.body.style.background='blue',40)\"}");
        assert(!dormer_view(key,4));
        NSView *view = (__bridge NSView *)(void *)(uintptr_t)dormer_scene_view(key,4);
        assert(view && view.layer.contentsScale == 2);
        NSWindow *host = [[NSWindow alloc] initWithContentRect:view.frame styleMask:NSWindowStyleMaskBorderless
                                                       backing:NSBackingStoreBuffered defer:NO];
        host.releasedWhenClosed = NO;
        NSView *parent = host.contentView;
        [parent addSubview:view];
        checkFrame(view,440,2);
        id firstFrame = view.layer.contents;
        call("preview_status","{\"tabId\":\"demo\"}");
        assert(view.layer.contents == firstFrame);
        call("clock_step","{\"tabId\":\"demo\",\"mode\":\"manual\",\"deltaMs\":40}");
        checkFrame(view,440,0);
        call("preview_resize","{\"tabId\":\"demo\",\"width\":260,\"height\":120}");
        checkFrame(view,520,0);
        assert(NSEqualSizes(view.frame.size,NSMakeSize(260,120)));
        assert((uintptr_t)(__bridge void *)view == dormer_scene_view(key,4));
        call("preview_evaluate","{\"tabId\":\"demo\",\"expression\":\"document.body.innerHTML='<button id=hit>Tap</button>'\"}");
        call("preview_evaluate","{\"tabId\":\"demo\",\"expression\":\"document.getElementById('hit').addEventListener('click',()=>document.body.style.background='red')\"}");
        [host.contentView displayIfNeeded];
        [CATransaction flush];
        checkFrame(view,520,0);
        NSPoint target = [view convertPoint:NSMakePoint(16,16) toView:nil];
        NSEvent *press = [NSEvent mouseEventWithType:NSEventTypeLeftMouseDown location:target
            modifierFlags:0 timestamp:0 windowNumber:host.windowNumber context:nil eventNumber:1 clickCount:1 pressure:1];
        [view mouseDown:press];
        checkFrame(view,520,2);
        call("preview_close","{\"tabId\":\"demo\"}");
        assert(!view.superview && !view.layer.contents && !dormer_scene_view(key,4));
        [host close];
        blood_thread_leave();
        puts("Native Scene view mount, clock, resize and close passed");
    }
}
