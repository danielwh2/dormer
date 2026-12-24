#pragma once
#import "host.h"
#import <WebKit/WebKit.h>

extern id<WKURLSchemeHandler> Assets(NSString *path);

@interface DMRTab : NSObject <WKScriptMessageHandler>
@property(strong) WKWebView *web;
@property(strong) NSWindow *window;
@property(strong) NSString *key;
@property(strong) NSURL *origin;
@property BOOL local;
@property(strong) NSMutableArray *console, *messages, *network;
@property(strong) WKNavigation *pending;
@property BOOL persistent, offscreen, handoff, popups;
@property(strong) NSMutableArray *events;
@property(copy) NSString *backend, *clockMode;
@property(copy) Reply navigation, uploadReply;
@property(strong) NSURL *upload;
@property(copy) NSString *uploadRoot, *downloadDirectory;
@property(strong) NSMutableDictionary *downloads;
@property(strong) NSMutableArray *uploads;
- (Object)status;
- (void)dispose;
- (void)event:(NSString *)type data:(Object)data;
- (void)eventV3:(NSString *)type data:(Object)data;
@end
@interface DMRTab (Network) <WKNavigationDelegate>
- (void)cookies:(id)values done:(Reply)done;
- (void)navigate:(NSString *)name url:(NSURL *)url timeout:(double)timeout done:(Reply)done;
@end
@interface DMRTab (Files) <WKUIDelegate,WKDownloadDelegate>
- (void)cancelTransfers;
- (void)acceptDownload:(WKDownload *)download;
- (Object)prepareUpload:(NSString *)name;
@end
void ForgetWKScenes(NSString *key);
Object SceneRustCall(NSString *name, Object args);
void DispatchScene(NSString *name, Object args, Reply done);
DMRTab *DMRTabForKey(NSString *key);
BOOL Local(NSURL *url);
BOOL Permitted(NSURL *url, NSURL *origin, BOOL local);
void Append(NSMutableArray *list, id value);
Reply Deadline(double seconds, Reply done);
void DMRCancelTransfers(DMRTab *tab);
void Present(DMRTab *tab, BOOL offscreen);
Object Handoff(DMRTab *tab, BOOL show);
void PageScript(DMRTab *tab, NSString *body, Object args, BOOL isolated, Reply done);
void Perceive(DMRTab *tab, NSString *name, Object args, NSString *script, Reply done);
void Input(DMRTab *tab, Object args, NSString *script, Reply done);
void Popup(DMRTab *tab, NSURL *url);
