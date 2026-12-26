#import "tab.h"
#include <fcntl.h>
#include <sys/stat.h>

// Referenced from the lifecycle unit so static consumers pull in the delegate category.
void DMRCancelTransfers(DMRTab *tab) { [tab cancelTransfers]; }

@implementation DMRTab (Files)
- (void)webView:(WKWebView *)view requestMediaCapturePermissionForOrigin:(WKSecurityOrigin *)origin
        initiatedByFrame:(WKFrameInfo *)frame type:(WKMediaCaptureType)type decisionHandler:(void (^)(WKPermissionDecision))decide {
    decide(WKPermissionDecisionDeny);
}
- (void)acceptDownload:(WKDownload *)download {
    download.delegate = self;
}
- (void)download:(WKDownload *)download decideDestinationUsingResponse:(NSURLResponse *)response
        suggestedFilename:(NSString *)filename completionHandler:(void (^)(NSURL *))complete {
    if (!self.downloadDirectory || !Permitted(response.URL,self.origin,self.local)) return complete(nil);
    // Never interpret a server-supplied filename as a destination path.
    NSString *name = [NSUUID.UUID.UUIDString stringByAppendingPathExtension:@"download"];
    NSURL *dest = [NSURL fileURLWithPath:[self.downloadDirectory stringByAppendingPathComponent:name]];
    self.downloads[dest.path] = download;
    [self event:@"download.started" data:@{@"path":dest.path,@"suggestedName":filename ?: @""}];
    complete(dest);
}
- (void)downloadDidFinish:(WKDownload *)download {
    NSString *path = [self.downloads allKeysForObject:download].firstObject;
    if (!path) return;
    [self.downloads removeObjectForKey:path];
    [self event:@"download.finished" data:@{@"path":path}];
}
- (void)download:(WKDownload *)download didFailWithError:(NSError *)error resumeData:(NSData *)data {
    NSString *path = [self.downloads allKeysForObject:download].firstObject;
    if (path) {
        [self.downloads removeObjectForKey:path];
        [NSFileManager.defaultManager removeItemAtPath:path error:nil];
    }
    [self event:@"download.failed" data:Failure(error.localizedDescription)];
}
- (void)cancelTransfers {
    for (NSString *path in self.downloads.allKeys) {
        WKDownload *download = self.downloads[path];
        download.delegate = nil;
        [download cancel:^(NSData *data) { (void)data; [NSFileManager.defaultManager removeItemAtPath:path error:nil]; }];
    }
    [self.downloads removeAllObjects];
    for (NSURL *url in self.uploads) [NSFileManager.defaultManager removeItemAtURL:url error:nil];
}
- (Object)prepareUpload:(NSString *)name {
    if (!self.uploadRoot || !name.length || ![name.lastPathComponent isEqual:name] || [name containsString:@"/"] || self.uploads.count >= 32)
        return Problem(@"policy",@"Choose a single file within uploadRoot");
    int root = open(self.uploadRoot.fileSystemRepresentation,O_DIRECTORY | O_NOFOLLOW | O_RDONLY);
    if (root < 0) return Failure(@"Cannot open upload root");
    int fd = openat(root,name.fileSystemRepresentation,O_NOFOLLOW | O_RDONLY | O_NONBLOCK);
    close(root);
    if (fd < 0) return Failure(@"Cannot open upload file");
    NSFileHandle *file = [[NSFileHandle alloc] initWithFileDescriptor:fd closeOnDealloc:YES];
    struct stat st;
    if (fstat(fd,&st) || !S_ISREG(st.st_mode) || st.st_size > 16777216) return Failure(@"Expected a regular file up to 16 MiB");
    NSData *bytes = [file readDataUpToLength:16777217 error:nil];
    if (!bytes || bytes.length != (NSUInteger)st.st_size) return Failure(@"Cannot read upload file");
    NSURL *dir = [NSURL fileURLWithPath:[NSTemporaryDirectory() stringByAppendingPathComponent:NSUUID.UUID.UUIDString]];
    if (![NSFileManager.defaultManager createDirectoryAtURL:dir withIntermediateDirectories:NO attributes:@{NSFilePosixPermissions:@0700} error:nil])
        return Failure(@"Cannot stage file");
    [self.uploads addObject:dir];
    NSURL *target = [dir URLByAppendingPathComponent:name];
    if (![bytes writeToURL:target options:NSDataWritingWithoutOverwriting error:nil]) return Failure(@"Cannot stage file");
    self.upload = target;
    return nil;
}
- (void)webView:(WKWebView *)view runOpenPanelWithParameters:(WKOpenPanelParameters *)parameters
        initiatedByFrame:(WKFrameInfo *)frame completionHandler:(void (^)(NSArray<NSURL *> *))complete {
    NSURL *file = self.upload;
    Reply reply = self.uploadReply;
    if (!reply || !file || !frame.isMainFrame || parameters.allowsDirectories ||
        !Permitted(frame.request.URL,self.origin,self.local)) return complete(nil);
    self.upload = nil;
    complete(@[file]);
    reply(@{@"value":@YES,@"dispatch":@"responder"});
}
@end
