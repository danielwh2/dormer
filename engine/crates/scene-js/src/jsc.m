#import <JavaScriptCore/JavaScriptCore.h>

// The context owns the block. Only synchronous evaluations borrow the Rust callbacks.
extern CFStringRef dormer_jsc_call(const void *, CFStringRef) CF_RETURNS_RETAINED;

static _Thread_local const void *bindings;

void *dormer_jsc_new(void) {
    @autoreleasepool {
        JSContext *context = [JSContext new];
        context[@"__dormerHost"] = ^NSString *(NSString *request) {
            if (!bindings || !request) return nil;
            return CFBridgingRelease(dormer_jsc_call(bindings, (__bridge CFStringRef)request));
        };
        return (__bridge_retained void *)context;
    }
}

void dormer_jsc_free(void *handle) {
    @autoreleasepool {
        (void)CFBridgingRelease(handle);
    }
}

CFStringRef dormer_jsc_eval(void *handle, const void *host, CFStringRef source, bool *failed) {
    @autoreleasepool {
        JSContext *context = (__bridge JSContext *)handle;
        bindings = host;
        @try {
            context.exception = nil;
            JSValue *value = [context evaluateScript:(__bridge NSString *)source];
            *failed = context.exception != nil;
            NSString *text = [(context.exception ?: value) toString];
            context.exception = nil;
            if (*failed && text.length > 256) {
                NSUInteger end = CFStringIsSurrogateHighCharacter([text characterAtIndex:255]) ? 255 : 256;
                text = [text substringToIndex:end];
            }
            return CFBridgingRetain(text ?: @"");
        } @catch (NSException *exception) {
            *failed = true;
            return CFBridgingRetain(exception.reason ?: @"JavaScriptCore exception");
        } @finally {
            bindings = NULL;
        }
    }
}
