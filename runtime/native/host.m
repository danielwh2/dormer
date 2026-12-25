#import "host.h"


// Pump events even when the stdio peer has no work. A GUI embedder supplies its own
// outer loop. Native callbacks never call back into the Blood runtime.
void Pump(void) {
    @autoreleasepool {
        for (int n = 0; NSApp && n < 32; n++) {
            NSEvent *event = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:NSDate.distantPast
                                                   inMode:NSDefaultRunLoopMode dequeue:YES];
            if (!event) break;
            [NSApp sendEvent:event];
        }
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.002, true);
    }
}

static BOOL EncodePNG(CGImageRef image, NSMutableData *data, NSDictionary *options) {
    CGImageDestinationRef dest = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)data,
        (__bridge CFStringRef)UTTypePNG.identifier, 1, NULL);
    if (!dest) return NO;
    CGImageDestinationAddImage(dest, image, (__bridge CFDictionaryRef)options);
    BOOL ok = CGImageDestinationFinalize(dest);
    CFRelease(dest);
    return ok;
}

static const NSUInteger inlineLimit = 24 * 1024 * 1024;

static Object DeliverPNG(CGImageRef image, NSData *data, NSString *path, NSString *caption) {
    NSNumber *width = @(CGImageGetWidth(image)), *height = @(CGImageGetHeight(image));
    if (path) {
        NSError *error = nil;
        if (!path.isAbsolutePath || ![data writeToFile:path options:NSDataWritingWithoutOverwriting error:&error])
            return Failure(error.localizedDescription ?: @"Expected an absolute output path");
        return @{@"text":caption, @"screenshotPath":path, @"width":width, @"height":height};
    }
    if (data.length > inlineLimit) return Failure(@"PNG exceeds inline limit, supply output");
    return @{@"text":caption, @"screenshot":@{@"data":[data base64EncodedStringWithOptions:0],
        @"mimeType":@"image/png", @"width":width, @"height":height}};
}

static Object PNG(CGImageRef image, NSString *path, NSString *caption) {
    if (!image) return Failure(@"Missing image");
    NSMutableData *data = [NSMutableData data];
    // Skip the per-row PNG filter search. Deflate still compresses the original pixels.
    NSDictionary *options = @{
        (__bridge NSString *)kCGImagePropertyPNGDictionary: @{
            (__bridge NSString *)kCGImagePropertyPNGCompressionFilter: @(IMAGEIO_PNG_FILTER_NONE)
        }
    };
    if (!EncodePNG(image,data,options) || (!path && data.length > inlineLimit)) {
        // Adaptive filtering can fit photographic content under the inline limit.
        data.length = 0;
        if (!EncodePNG(image,data,nil)) return Failure(@"PNG encoding failed");
    }
    return DeliverPNG(image,data,path,caption);
}

static Object FastPNG(CGImageRef image, NSString *path, NSString *caption, BOOL video) {
    NSData *data = DMRSnapshotPNG(image,video);
    if (!data || (!path && data.length > inlineLimit)) return PNG(image,path,caption);
    return DeliverPNG(image,data,path,caption);
}
Object Snapshot(CGImageRef image, NSString *path, NSString *caption) { return FastPNG(image,path,caption,NO); }
Object VideoImage(CGImageRef image, NSString *path, NSString *caption) { return FastPNG(image,path,caption,YES); }

// Exactly one pending buffer per calling thread. A short read never repeats a command.
static NSString *const Slot = @"dormer.response.v1";
uint64_t Store(NSData *data) {
    NSThread.currentThread.threadDictionary[Slot] = data;
    return data.length;
}
uint64_t dormer_host_save(const void *bytes, size_t length) {
    @autoreleasepool { return Store([NSData dataWithBytes:bytes length:length]); }
}
uint64_t dormer_host_read(void *out, size_t capacity) {
    @autoreleasepool {
        NSMutableDictionary *state = NSThread.currentThread.threadDictionary;
        NSData *data = state[Slot];
        if (capacity >= data.length) {
            [data getBytes:out length:data.length];
            [state removeObjectForKey:Slot];
        }
        return data.length;
    }
}
uint64_t dormer_host_view(const void *tab, size_t length) {
    @autoreleasepool {
        if (!NSThread.isMainThread) return 0;
        return (uintptr_t)(__bridge void *)DMRView(Text(tab, length));
    }
}

NSData *Encoded(Object result) {
    if ([result[@"dormerEncodedReply"] isKindOfClass:NSData.class]) return result[@"dormerEncodedReply"];
    if (!result || ![NSJSONSerialization isValidJSONObject:result]) result = Failure(@"Non-JSON result");
    return [NSJSONSerialization dataWithJSONObject:result options:NSJSONWritingWithoutEscapingSlashes error:nil];
}

static void RunMedia(NSString *name, Object args, Reply done) {
    if (!Streaming()) return done(MediaCall(name,args));
    static dispatch_queue_t worker;
    if (!worker) worker = dispatch_queue_create("dormer.media", DISPATCH_QUEUE_SERIAL);
    dispatch_async(worker, ^{ @autoreleasepool {
        Object result;
        @try { result = MediaCall(name,args); }
        @catch (NSException *e) { result = Failure(e.reason); }
        dispatch_async(dispatch_get_main_queue(), ^{ done(result); });
    }});
}

void Invoke(NSString *domain, NSString *name, Object args, NSString *script, Reply done) {
    @try {
        if ([domain isEqual:@"web"]) return WebCall(name,args,script,done);
        if ([domain isEqual:@"scene"]) return SceneCall(name,args,done);
        if (![domain isEqual:@"media"]) return done(Failure(@"Unknown capability"));
        if (args[@"iosurfaceIds"]) {
            return SceneSubmit(^Object { return PrepareSceneFrames(args); }, ^(Object prepared) {
                if (prepared[@"error"]) return done(prepared);
                RunMedia(name,prepared,done);
            });
        }
        RunMedia(name,args,done);
    } @catch (NSException *e) { done(Failure(e.reason)); }
}

uint64_t dormer_host_perform(const void *cap, size_t capLen, const void *cmd, size_t n,
                             const void *json, size_t length, const void *script, size_t len) {
    @autoreleasepool {
        static BOOL busy;
        if (!NSThread.isMainThread || busy) return Store(Encoded(Failure(@"Call on an idle main thread")));
        NSString *domain = Text(cap,capLen), *name = Text(cmd,n), *body = Text(script,len);
        NSData *data = [NSData dataWithBytes:json length:length];
        Object args = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
        if (![args isKindOfClass:NSDictionary.class]) return Store(Encoded(Failure(@"Expected arguments object")));
        if (Streaming()) {
            DMREnqueue(domain,name,args,body);
            return 0;
        }
        // Only direct calls need a synchronous bridge. Browser tasks own their deadlines.
        busy = YES;
        __block Object result;
        Invoke(domain,name,args,body,^(Object value) { result = value; });
        while (!result) Pump();
        busy = NO;
        return Store(Encoded(result));
    }
}
