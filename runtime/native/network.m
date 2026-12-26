#import "tab.h"

BOOL Local(NSURL *url) {
    return [url.scheme isEqual:@"kit"] && [url.host isEqual:@"app"] && !url.port && !url.user && !url.password;
}
BOOL Permitted(NSURL *url, NSURL *origin, BOOL local) {
    if (local) return Local(url);
    if (!origin && [url.absoluteString isEqual:@"about:blank"]) return YES;
    if (!url.host.length || url.user || url.password) return NO;
    if (![@[@"http",@"https"] containsObject:url.scheme]) return NO;
    if (!origin) return YES;
    return [origin.scheme isEqual:url.scheme] && [origin.host.lowercaseString isEqual:url.host.lowercaseString]
        && origin.port.integerValue == url.port.integerValue;
}

@implementation DMRTab (Network)
- (void)webView:(WKWebView *)view decidePolicyForNavigationAction:(WKNavigationAction *)action
        decisionHandler:(void (^)(WKNavigationActionPolicy))decide {
    BOOL safe = Permitted(action.request.URL,self.origin,self.local);
    if (safe && action.shouldPerformDownload && self.downloadDirectory) return decide(WKNavigationActionPolicyDownload);
    if (!action.targetFrame && safe && [action.request.HTTPMethod isEqual:@"GET"]) Popup(self,action.request.URL);
    BOOL allow = action.targetFrame && !action.shouldPerformDownload && safe;
    decide(allow ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}
- (void)webView:(WKWebView *)view decidePolicyForNavigationResponse:(WKNavigationResponse *)response
        decisionHandler:(void (^)(WKNavigationResponsePolicy))decide {
    NSURLResponse *r = response.response;
    NSHTTPURLResponse *http = [r isKindOfClass:NSHTTPURLResponse.class] ? (id)r : nil;
    Append(self.network, @{@"url":r.URL.absoluteString ?: @"", @"status":@(http.statusCode), @"type":@"navigation"});
    BOOL attachment = [[[http valueForHTTPHeaderField:@"Content-Disposition"] lowercaseString] hasPrefix:@"attachment"];
    BOOL safe = Permitted(r.URL,self.origin,self.local);
    if (safe && self.downloadDirectory && (attachment || !response.canShowMIMEType)) return decide(WKNavigationResponsePolicyDownload);
    BOOL allow = response.canShowMIMEType && !attachment && safe;
    decide(allow ? WKNavigationResponsePolicyAllow : WKNavigationResponsePolicyCancel);
}
- (void)navigate:(NSString *)name url:(NSURL *)url timeout:(double)timeout done:(Reply)done {
    if ([name isEqual:@"preview_back"]) self.pending = [self.web goBack];
    else if ([name isEqual:@"preview_forward"]) self.pending = [self.web goForward];
    else if ([name isEqual:@"preview_reload"]) self.pending = [self.web reload];
    else {
        if (!Permitted(url,self.origin,self.local)) return done(Problem(@"policy",@"Navigation denied"));
        self.pending = [self.web loadRequest:[NSURLRequest requestWithURL:url]];
    }
    if (!self.pending) return done(Failure(@"Cannot start navigation"));
    self.navigation = Deadline(timeout, ^(Object result) {
        self.navigation = nil;
        BOOL stop = self.pending != nil;
        self.pending = nil;
        if (stop) [self.web stopLoading];
        done(result);
    });
}
- (void)webView:(WKWebView *)view didFinishNavigation:(WKNavigation *)nav {
    [self event:@"navigation.finished" data:self.status];
    if (!self.pending || self.pending != nav) return;
    self.pending = nil;
    self.navigation(self.status);
}
- (void)webView:(WKWebView *)view didFailNavigation:(WKNavigation *)nav withError:(NSError *)error {
    if (!self.pending || nav != self.pending) return;
    self.pending = nil;
    self.navigation(Problem(@"navigation_failed",error.localizedDescription));
}
- (void)webView:(WKWebView *)view didFailProvisionalNavigation:(WKNavigation *)nav withError:(NSError *)error {
    [self webView:view didFailNavigation:nav withError:error];
}
- (void)webViewWebContentProcessDidTerminate:(WKWebView *)view {
    [self event:@"process.terminated" data:@{}];
    if (self.navigation) self.navigation(Failure(@"Web content process terminated"));
}
- (void)webView:(WKWebView *)web navigationAction:(WKNavigationAction *)action didBecomeDownload:(WKDownload *)download {
    [self acceptDownload:download];
}
- (void)webView:(WKWebView *)web navigationResponse:(WKNavigationResponse *)response didBecomeDownload:(WKDownload *)download {
    [self acceptDownload:download];
}
- (void)cookies:(id)values done:(Reply)done {
    WKHTTPCookieStore *store = self.web.configuration.websiteDataStore.httpCookieStore;
    if (!values) {
        [store getAllCookies:^(NSArray<NSHTTPCookie *> *cookies) {
            NSMutableArray *out = [NSMutableArray array];
            for (NSHTTPCookie *c in cookies) [out addObject:@{@"name":c.name,@"value":c.value,
                @"domain":c.domain,@"path":c.path,@"secure":@(c.secure),@"httpOnly":@(c.HTTPOnly)}];
            done(@{@"cookies":out});
        }];
        return;
    }
    if (self.persistent || ![self.web.URL.host isEqual:@"127.0.0.1"] || ![values isKindOfClass:NSDictionary.class] ||
        ![values count] || [values count] > 32) return done(Problem(@"policy",@"Expected ephemeral loopback fixture preferences"));
    NSMutableArray *batch = [NSMutableArray array];
    for (NSString *name in values) {
        id value = values[name];
        if (![name hasPrefix:@"dormer_test_"] || name.length > 64 || ![value isKindOfClass:NSString.class] || [value length] > 64 ||
            [name rangeOfCharacterFromSet:[NSCharacterSet characterSetWithCharactersInString:@"abcdefghijklmnopqrstuvwxyz0123456789_"].invertedSet].location != NSNotFound ||
            [value rangeOfCharacterFromSet:NSCharacterSet.alphanumericCharacterSet.invertedSet].location != NSNotFound)
            return done(Problem(@"policy",@"Use dormer_test_ keys and short alphanumeric values"));
        NSHTTPCookie *cookie = [NSHTTPCookie cookieWithProperties:@{NSHTTPCookieName:name,NSHTTPCookieValue:value,
            NSHTTPCookieOriginURL:self.web.URL,NSHTTPCookiePath:@"/"}];
        if (!cookie) return done(Failure(@"Invalid preference"));
        [batch addObject:cookie];
    }
    dispatch_group_t group = dispatch_group_create();
    for (NSHTTPCookie *cookie in batch) {
        dispatch_group_enter(group);
        [store setCookie:cookie completionHandler:^{ dispatch_group_leave(group); }];
    }
    dispatch_group_notify(group,dispatch_get_main_queue(),^{ done(@{@"written":@(batch.count)}); });
}
@end
