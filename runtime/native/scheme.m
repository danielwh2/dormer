#import "host.h"
#import <WebKit/WebKit.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <unistd.h>

// Pin each component below the granted directory, including across concurrent renames.
static int OpenAsset(int root, NSURL *url) {
    if (![url.host isEqual:@"app"] || url.port || url.user || url.password) return -1;
    NSString *path = url.path;
    if (!path || [path containsString:@"\0"]) return -1;
    if ([path isEqual:@"/"] || !path.length) path = @"/index.html";
    int fd = dup(root);
    for (NSString *part in path.pathComponents) {
        if ([part isEqual:@"/"]) continue;
        if ([part isEqual:@".."] || [part isEqual:@"."] || [part containsString:@"/"]) {
            close(fd);
            return -1;
        }
        int next = openat(fd, part.fileSystemRepresentation, O_RDONLY|O_NOFOLLOW|O_NONBLOCK|O_CLOEXEC);
        close(fd);
        if (next < 0) return -1;
        fd = next;
    }
    return fd;
}

static BOOL Decimal(NSString *s, uint64_t *value) {
    if (!s.length || s.length > 19) return NO;
    *value = 0;
    for (NSUInteger i = 0; i < s.length; i++) {
        unsigned digit = [s characterAtIndex:i] - '0';
        if (digit > 9) return NO;
        *value = *value * 10 + digit;
    }
    return YES;
}

// One RFC 9110 bytes range. The internal end is exclusive.
static BOOL Range(NSString *header, uint64_t size, uint64_t *start, uint64_t *end) {
    if (![header.lowercaseString hasPrefix:@"bytes="] || !size) return NO;
    NSArray<NSString *> *pair = [[header substringFromIndex:6] componentsSeparatedByString:@"-"];
    if (pair.count != 2) return NO;
    uint64_t value;
    if (!pair[0].length) {
        if (!Decimal(pair[1], &value) || !value) return NO;
        *start = size - MIN(size, value);
        return YES;
    }
    if (!Decimal(pair[0], start) || *start >= size) return NO;
    if (pair[1].length) {
        if (!Decimal(pair[1], &value) || value < *start) return NO;
        *end = MIN(size, value + 1);
    }
    return YES;
}

@interface BNKAssets : NSObject <WKURLSchemeHandler>
@property int root;
@property(strong) NSHashTable *active;
@end
@implementation BNKAssets
- (instancetype)initWithDirectory:(NSString *)path {
    if ((self = [super init])) {
        _root = open(path.fileSystemRepresentation, O_RDONLY|O_DIRECTORY|O_CLOEXEC|O_NOFOLLOW);
        if (_root < 0) return nil;
        _active = [NSHashTable hashTableWithOptions:NSPointerFunctionsObjectPointerPersonality];
    }
    return self;
}
- (void)dealloc { if (_root >= 0) close(_root); }
- (void)webView:(WKWebView *)view stopURLSchemeTask:(id<WKURLSchemeTask>)task {
    [_active removeObject:task];
}
- (void)stream:(id<WKURLSchemeTask>)task file:(int)fd offset:(uint64_t)offset end:(uint64_t)end {
    if (![_active containsObject:task]) { close(fd); return; }
    if (offset == end) {
        close(fd);
        [_active removeObject:task];
        [task didFinish];
        return;
    }
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        NSMutableData *chunk = [NSMutableData dataWithLength:MIN(65536, end-offset)];
        ssize_t n = pread(fd, chunk.mutableBytes, chunk.length, offset);
        dispatch_async(dispatch_get_main_queue(), ^{
            if (![self.active containsObject:task]) { close(fd); return; }
            if (n <= 0) {
                close(fd);
                [self.active removeObject:task];
                [task didFailWithError:[NSError errorWithDomain:NSPOSIXErrorDomain code:EIO userInfo:nil]];
                return;
            }
            chunk.length = n;
            [task didReceiveData:chunk];
            [self stream:task file:fd offset:offset+n end:end];
        });
    });
}
- (void)webView:(WKWebView *)view startURLSchemeTask:(id<WKURLSchemeTask>)task {
    NSURLRequest *request = task.request;
    NSURL *url = request.URL;
    BOOL head = [request.HTTPMethod isEqual:@"HEAD"];
    int fd = OpenAsset(_root, url);
    struct stat info;
    BOOL found = fd >= 0 && fstat(fd, &info) == 0 && S_ISREG(info.st_mode);
    uint64_t size = found ? info.st_size : 0, start = 0, end = size;
    NSString *range = [request valueForHTTPHeaderField:@"Range"];
    NSString *ext = url.pathExtension;
    NSString *mime = !ext.length ? @"text/html" : [UTType typeWithFilenameExtension:ext].preferredMIMEType;
    if ([ext isEqual:@"js"] || [ext isEqual:@"mjs"]) mime = @"text/javascript";
    NSMutableDictionary *headers = [@{@"Content-Type":mime ?: @"application/octet-stream",
        @"Accept-Ranges":@"bytes", @"X-Content-Type-Options":@"nosniff", @"Cache-Control":@"no-store"} mutableCopy];
    NSInteger status = 200;
    if (!head && ![request.HTTPMethod isEqual:@"GET"]) status = 405;
    else if (!found) status = 404;
    else if (range) {
        if (Range(range, size, &start, &end)) {
            status = 206;
            headers[@"Content-Range"] = [NSString stringWithFormat:@"bytes %@-%@/%@",@(start),@(end-1),@(size)];
        } else {
            status = 416;
            headers[@"Content-Range"] = [NSString stringWithFormat:@"bytes */%@",@(size)];
        }
    }
    if (status >= 400) start = end = 0;
    headers[@"Content-Length"] = @(end-start).stringValue;
    [_active addObject:task];
    [task didReceiveResponse:[[NSHTTPURLResponse alloc] initWithURL:url statusCode:status HTTPVersion:@"HTTP/1.1" headerFields:headers]];
    [self stream:task file:fd offset:start end:head ? start : end];
}
@end

id<WKURLSchemeHandler> Assets(NSString *path) {
    return [[BNKAssets alloc] initWithDirectory:path];
}
