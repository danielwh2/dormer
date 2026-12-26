#import "tab.h"

extern CFDataRef DMRScenePNG(const uint8_t *, size_t, size_t);
extern void dormer_scene_set_png_encoder(CFDataRef (*encode)(const uint8_t *, size_t, size_t));
extern uint32_t dormer_scene_abi_version(void);
extern uint64_t dormer_scene_call(const uint8_t *name, size_t name_len,
                                  const uint8_t *args, size_t args_len,
                                  uint8_t *out, size_t cap);
extern uint64_t dormer_scene_read(uint8_t *out, size_t cap);

extern void dormer_scene_last_error(uint8_t *out, size_t cap, size_t *out_len);

// A serial GCD queue can migrate between threads. Keep the QuickJS heap,
// native response slots and unclaimed IOSurfaces on one thread per session.
@interface DMRSceneThread : NSThread
- (void)execute:(dispatch_block_t)operation;
@end

@implementation DMRSceneThread
- (void)main {
    @autoreleasepool {
        NSRunLoop *loop = NSRunLoop.currentRunLoop;
        [loop addPort:NSPort.port forMode:NSDefaultRunLoopMode];
        while (!self.cancelled) @autoreleasepool {
            [loop runMode:NSDefaultRunLoopMode beforeDate:NSDate.distantFuture];
        }
    }
}
- (void)execute:(dispatch_block_t)operation { operation(); }
@end

static DMRSceneThread *worker;

void SceneSubmit(Object (^operation)(void), Reply done) {
    if (!Streaming()) return done(operation());
    if (!worker) {
        worker = [DMRSceneThread new];
        worker.name = @"dormer.scene";
        worker.stackSize = 4 * 1024 * 1024;
        worker.qualityOfService = NSQualityOfServiceUserInitiated;
        [worker start];
    }
    dispatch_block_t job = ^{
        Object result;
        @try { result = operation(); }
        @catch (NSException *e) { result = Failure(e.reason); }
        dispatch_async(dispatch_get_main_queue(), ^{ done(result); });
    };
    [worker performSelector:@selector(execute:) onThread:worker withObject:job waitUntilDone:NO];
}

void SceneShutdown(void) {
    if (!worker) return;
    [worker performSelector:@selector(cancel) onThread:worker withObject:nil waitUntilDone:YES];
    worker = nil;
}

Object SceneRustCall(NSString *name, Object args) {
    if (dormer_scene_abi_version() != 1) return Failure(@"Incompatible Scene ABI");
    static dispatch_once_t once;
    dispatch_once(&once, ^{ dormer_scene_set_png_encoder(DMRScenePNG); });
    // Match WebKit: save without output writes a fresh temporary PNG.
    if ([name isEqual:@"preview_snapshot"] && [args[@"save"] boolValue] && !args[@"output"]) {
        NSMutableDictionary *saved = [args mutableCopy];
        saved[@"output"] = [NSTemporaryDirectory() stringByAppendingPathComponent:
            [NSUUID.UUID.UUIDString stringByAppendingPathExtension:@"png"]];
        args = saved;
    }
    NSData *nameData = [name dataUsingEncoding:NSUTF8StringEncoding];
    NSData *argData = [NSJSONSerialization dataWithJSONObject:args ?: @{} options:0 error:NULL];
    if (!nameData || !argData) return Failure(@"Failed to encode scene arguments");
    NSMutableData *buf = [NSMutableData dataWithLength:65536];
    uint64_t needed = dormer_scene_call(nameData.bytes, nameData.length, argData.bytes, argData.length,
                                        buf.mutableBytes, buf.length);
    if (!needed) {
        size_t length = 0;
        dormer_scene_last_error(buf.mutableBytes, buf.length, &length);
        NSString *reason = length ? Text(buf.bytes, MIN(length,buf.length)) : @"Scene FFI call failed";
        if ([reason hasPrefix:@"Scene worker lost:"]) return Problem(@"worker_lost", reason);
        return Failure(reason);
    }
    if (needed > buf.length) {
        buf.length = (NSUInteger)needed;
        if (dormer_scene_read(buf.mutableBytes, buf.length) != needed)
            return Failure(@"Scene FFI read failed");
    } else {
        buf.length = (NSUInteger)needed;
    }
    // Only routing and tab ownership require native inspection. Pass all other
    // Rust JSON through once, including node arrays and base64 screenshots.
    if (![name isEqual:@"preview_wait_for"] && ![name isEqual:@"scene_can_open"] && ![name isEqual:@"preview_open"] &&
        ![name isEqual:@"tab_fork"] && ![name isEqual:@"preview_close"])
        return @{@"dormerEncodedReply":buf};
    id decoded = [NSJSONSerialization JSONObjectWithData:buf options:0 error:NULL];
    return [decoded isKindOfClass:NSDictionary.class] ? decoded : Failure(@"Invalid JSON from scene kernel");
}

static NSMutableDictionary<NSString *, Object> *wkScenes;
static NSMutableArray<NSString *> *wkSceneOrder;
static NSUInteger wkFrameSeq;

void ForgetWKScenes(NSString *key) {
    for (NSString *sceneId in wkSceneOrder.copy) {
        if (![wkScenes[sceneId][@"tabId"] isEqual:key]) continue;
        [wkScenes removeObjectForKey:sceneId];
        [wkSceneOrder removeObject:sceneId];
    }
}

static void RememberScene(Object frame) {
    NSString *sceneId = frame[@"sceneId"];
    if (!sceneId) return;
    if (!wkScenes) {
        wkScenes = [NSMutableDictionary dictionary];
        wkSceneOrder = [NSMutableArray array];
    }
    wkScenes[sceneId] = frame;
    [wkSceneOrder addObject:sceneId];
    while (wkSceneOrder.count > 64) {
        [wkScenes removeObjectForKey:wkSceneOrder.firstObject];
        [wkSceneOrder removeObjectAtIndex:0];
    }
}

static NSString *const WKSceneScript = @
    "const {role, selector, text, rect, interactiveOnly, maxNodes = 500} = options;"
    "const roles = {a:'link',button:'button',textarea:'textbox',select:'combobox',"
    "  img:'img',nav:'navigation',main:'main',li:'listitem',ul:'list',ol:'list',"
    "  h1:'heading',h2:'heading',h3:'heading',h4:'heading',h5:'heading',h6:'heading'};"
    "const inputRoles = {checkbox:'checkbox',radio:'radio',button:'button',submit:'button',range:'slider'};"
    "const nodes = [];"
    "const ids = new WeakMap();"
    "const keys = globalThis.__dormerSceneKeys ||= {map:new WeakMap(), prefix:crypto.getRandomValues(new Uint32Array(4)).join('-'), next:0};"
    "const walker = document.createTreeWalker(document, 1);"
    "let paintOrder = 0, budget = 20000;"
    "const vw = innerWidth, vh = innerHeight;"
    "for (let el; budget-- > 0 && nodes.length < maxNodes && (el = walker.nextNode());) {"
    "  const r = el.getBoundingClientRect();"
    "  if (!r.width && !r.height) continue;"
    "  if (el.closest('[aria-hidden=true], [inert]')) continue;"
    "  const cs = getComputedStyle(el);"
    "  if (cs.visibility !== 'visible' || cs.display === 'none' || Number(cs.opacity) === 0) continue;"
    "  const tag = el.localName;"
    "  const elRole = el.getAttribute('role') || (tag==='input' ? inputRoles[el.type]||'textbox' : roles[tag]) || 'generic';"
    "  const interactive = el.tabIndex >= 0 || el.isContentEditable || el.hasAttribute('onclick') ||"
    "    ['button','link','textbox','radio','checkbox','combobox','slider'].includes(elRole);"
    "  if (interactiveOnly && !interactive) continue;"
    "  if (role && elRole !== role) continue;"
    "  if (selector) { try { if (!el.matches(selector)) continue; } catch { return {error:'Invalid selector'}; } }"
    "  const name = (el.getAttribute('aria-label') || el.labels?.[0]?.innerText || el.alt || el.innerText || el.placeholder || el.title || '').trim().slice(0,256);"
    "  if (text && !name.includes(text)) continue;"
    "  const box = {x:r.x,y:r.y,w:r.width,h:r.height};"
    "  if (rect && (box.x+box.w < rect.x || box.x > rect.x+rect.w || box.y+box.h < rect.y || box.y > rect.y+rect.h)) continue;"
    "  const id = nodes.length;"
    "  ids.set(el, id);"
    "  const parent = el.parentElement && ids.has(el.parentElement) ? ids.get(el.parentElement) : -1;"
    "  if (!keys.map.has(el)) keys.map.set(el, 'wk:' + keys.prefix + ':' + keys.next++);"
    "  nodes.push({id, nodeKey:keys.map.get(el), parent, tag, role:elRole, name, box, clip:{x:0,y:0,w:vw,h:vh},"
    "    paintOrder:paintOrder++, occludedBy:null, interactive, focusable:el.tabIndex>=0});"
    "}"
    "return {viewport:{width:vw,height:vh,dpr:devicePixelRatio||1}, nodes, truncated:!!walker.nextNode()};";

static BOOL Intersects(Object a, Object b) {
    double ax = [a[@"x"] doubleValue], ay = [a[@"y"] doubleValue], aw = [a[@"w"] doubleValue], ah = [a[@"h"] doubleValue];
    double bx = [b[@"x"] doubleValue], by = [b[@"y"] doubleValue], bw = [b[@"w"] doubleValue], bh = [b[@"h"] doubleValue];
    double ix = MAX(0.0, MIN(ax + aw, bx + bw) - MAX(ax, bx));
    double iy = MAX(0.0, MIN(ay + ah, by + bh) - MAX(ay, by));
    return ix > 1.0 && iy > 1.0;
}

static Object DiffFrames(Object from, Object to) {
    NSArray *oldNodes = from[@"nodes"] ?: @[], *newNodes = to[@"nodes"] ?: @[];
    NSMutableDictionary *oldMap = [NSMutableDictionary dictionary];
    NSMutableDictionary *newMap = [NSMutableDictionary dictionary];
    for (Object n in oldNodes) oldMap[n[@"nodeKey"]] = n;
    for (Object n in newNodes) newMap[n[@"nodeKey"]] = n;
    NSMutableArray *textChanged = [NSMutableArray array];
    NSMutableArray *added = [NSMutableArray array], *removed = [NSMutableArray array];
    NSMutableArray *moved = [NSMutableArray array], *resized = [NSMutableArray array];
    for (Object b in newNodes) {
        Object a = oldMap[b[@"nodeKey"]];
        if (!a) { [added addObject:b]; continue; }
        if (![a[@"name"] isEqual:b[@"name"]]) [textChanged addObject:b[@"nodeKey"]];
        Object ab = a[@"box"], bb = b[@"box"];
        double dx = [bb[@"x"] doubleValue] - [ab[@"x"] doubleValue];
        double dy = [bb[@"y"] doubleValue] - [ab[@"y"] doubleValue];
        double dw = [bb[@"w"] doubleValue] - [ab[@"w"] doubleValue];
        double dh = [bb[@"h"] doubleValue] - [ab[@"h"] doubleValue];
        if (fabs(dx) > 0.5 || fabs(dy) > 0.5) [moved addObject:@{@"node":b, @"dx":@(dx), @"dy":@(dy)}];
        if (fabs(dw) > 0.5 || fabs(dh) > 0.5) [resized addObject:@{@"node":b, @"dw":@(dw), @"dh":@(dh)}];
    }
    for (Object a in oldNodes) if (!newMap[a[@"nodeKey"]]) [removed addObject:a];
    return @{@"fromSceneId":from[@"sceneId"], @"toSceneId":to[@"sceneId"],
             @"capability":from[@"capability"] ?: @"wk_approx",
             @"added":added, @"removed":removed, @"moved":moved, @"resized":resized,
             @"textChanged":textChanged, @"changed":@((BOOL)(textChanged.count || added.count || removed.count || moved.count || resized.count))};
}

static Object AuditFrame(Object frame, Object args, BOOL walkTruncated) {
    // Like Scene, omitted checks mean all seven, so unsupported ones reach skippedChecks.
    NSArray *checks = [args[@"checks"] count] ? args[@"checks"]
        : @[@"overlap", @"clip", @"hit_target", @"contrast", @"orphan", @"occluded", @"cls"];
    NSSet *wanted = [NSSet setWithArray:checks];
    double minHit = args[@"minHitPx"] ? [args[@"minHitPx"] doubleValue] : 24.0;
    Object vp = frame[@"viewport"];
    double vw = [vp[@"width"] doubleValue], vh = [vp[@"height"] doubleValue];
    NSArray *nodes = frame[@"nodes"] ?: @[];
    NSMutableArray *issues = [NSMutableArray array];
    NSMutableArray *skipped = [NSMutableArray array];
    for (NSString *c in @[@"contrast", @"orphan", @"occluded", @"cls"]) {
        if ([wanted containsObject:c]) [skipped addObject:c];
    }
    for (NSUInteger i = 0; i < nodes.count && issues.count <= 512; i++) {
        Object n = nodes[i];
        Object b = n[@"box"];
        BOOL interactive = [n[@"interactive"] boolValue];
        if ([wanted containsObject:@"hit_target"] && interactive) {
            if ([b[@"w"] doubleValue] < minHit || [b[@"h"] doubleValue] < minHit) {
                [issues addObject:@{@"check":@"hit_target", @"nodeId":n[@"id"], @"name":n[@"name"], @"box":b}];
            }
        }
        if ([wanted containsObject:@"clip"] && ([b[@"x"] doubleValue] < -1 || [b[@"y"] doubleValue] < -1 ||
            [b[@"x"] doubleValue] + [b[@"w"] doubleValue] > vw + 1 ||
            [b[@"y"] doubleValue] + [b[@"h"] doubleValue] > vh + 1)) {
            [issues addObject:@{@"check":@"clip", @"nodeId":n[@"id"], @"name":n[@"name"], @"box":b}];
        }
        if ([wanted containsObject:@"overlap"] && interactive) {
            for (NSUInteger j = i + 1; j < nodes.count && issues.count <= 512; j++) {
                Object m = nodes[j];
                if (![m[@"interactive"] boolValue]) continue;
                if ([m[@"parent"] integerValue] == [n[@"id"] integerValue] ||
                    [n[@"parent"] integerValue] == [m[@"id"] integerValue]) continue;
                if (Intersects(b, m[@"box"])) {
                    [issues addObject:@{@"check":@"overlap", @"nodeId":n[@"id"], @"otherId":m[@"id"], @"box":b}];
                }
            }
        }
    }
    BOOL truncated = issues.count > 512;
    if (truncated) [issues removeObjectsInRange:NSMakeRange(512,issues.count-512)];
    return @{@"sceneId":frame[@"sceneId"], @"tabId":frame[@"tabId"], @"truncated":@((BOOL)(truncated || walkTruncated)),
             @"capability":@"wk_approx", @"issues":issues, @"skippedChecks":skipped};
}

static void QueryWK(DMRTab *tab, Object args, BOOL audit, Reply done) {
    PageScript(tab, WKSceneScript, args, YES, ^(Object res) {
        if (res[@"error"]) return done(res);
        if (DMRTabForKey(tab.key) != tab) return done(Problem(@"unknown_tab", @"Closed WebKit tab"));
        Object value = res[@"value"];
        if (value[@"error"]) return done(Failure(value[@"error"]));
        NSString *sceneId = [NSString stringWithFormat:@"wk_%lu", (unsigned long)++wkFrameSeq];
        Object frame = @{
            @"sceneId": sceneId,
            @"tabId": tab.key,
            @"frameSeq": @(wkFrameSeq),
            @"clockMs": @(NSProcessInfo.processInfo.systemUptime * 1000.0),
            @"clockMode": @"live",
            @"viewport": value[@"viewport"],
            @"rasterized": @NO,
            @"capability": @"wk_approx",
            @"nodes": value[@"nodes"],
        };
        RememberScene(frame);
        done(audit ? AuditFrame(frame, args, [value[@"truncated"] boolValue]) : frame);
    });
}

void SceneCall(NSString *name, Object args, Reply done) {
    if ([name isEqual:@"scene_diff"]) {
        BOOL fromWK = [args[@"fromSceneId"] hasPrefix:@"wk_"];
        BOOL toWK = [args[@"toSceneId"] hasPrefix:@"wk_"];
        if (fromWK != toWK) return done(Problem(@"unsupported_backend", @"Cannot diff across backends"));
        if (!fromWK) return DispatchScene(name, args, done);
        if ([args[@"includePixels"] boolValue]) return done(Problem(@"unsupported_backend", @"Pixel diffs require Scene"));
        Object from = wkScenes[args[@"fromSceneId"]], to = wkScenes[args[@"toSceneId"]];
        if (!from || !to) return done(Problem(@"unknown_scene", @"Unknown sceneId"));
        return done(DiffFrames(from, to));
    }
    if (args[@"sceneId"]) {
        if ([args[@"sceneId"] hasPrefix:@"wk_"])
            return done(Problem(@"unsupported_backend", @"WebKit can only render its current viewport"));
        return DispatchScene(name, args, done);
    }
    NSString *key = args[@"tabId"] ?: @"default";
    DMRTab *tab = DMRTabForKey(key);
    if (!tab) {
        return DispatchScene(name, args, done);
    }
    if ([name isEqual:@"tab_fork"] || [name isEqual:@"clock_step"]) {
        return done(Problem(@"unsupported_backend", [NSString stringWithFormat:@"%@ requires backend='scene'", name]));
    }
    done = Deadline(15,done);
    if ([name isEqual:@"scene_query"]) return QueryWK(tab, args, NO, done);
    if ([name isEqual:@"scene_audit"]) return QueryWK(tab, args, YES, done);
    if ([name isEqual:@"scene_render"]) {
        if ([args[@"format"] isEqual:@"iosurface"]) {
            return done(Problem(@"unsupported_backend", @"IOSurface output requires backend='scene'"));
        }
        if ([args[@"marks"] boolValue])
            return done(Problem(@"unsupported_backend", @"Use preview_snapshot for WebKit marks"));
        return Perceive(tab, @"preview_capture", args, @"", ^(Object shot) {
            if (shot[@"error"]) return done(shot);
            NSMutableDictionary *out = [shot mutableCopy];
            out[@"capability"] = @"wk_approx";
            out[@"tabId"] = tab.key;
            done(out);
        });
    }
    done(Failure(@"Unsupported scene operation"));
}
