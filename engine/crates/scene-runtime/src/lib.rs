use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use scene_gpu::{encode_png, pixel_diff_ratio, render_iosurface, render_rgba, FrameBuffer};
use scene_ir::{audit_frame, diff_frames, ClockMode, Rect, SceneFrame, SceneNode, Viewport};
use scene_js::{make_engine, JsEngine, JsEvalOutput};
use scene_layout::dom::DomArena;
use scene_layout::{build_scene, LayoutInput};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::CString;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_TABS: usize = 32;
const MAX_SCENES: usize = 128;

#[derive(Clone)]
enum ReplayEntry {
    Eval(String, f64),
    Click(String, bool, f64),
    Tick(f64),
}

struct CachedFrame {
    frame: Arc<SceneFrame>,
    pixels: Option<Arc<FrameBuffer>>,
}

struct SceneTab {
    tab_id: String,
    url: String,
    origin: Option<String>,
    local_root: Option<String>,
    history: Vec<String>,
    history_idx: usize,
    dom: Arc<DomArena>,
    extra_css: Vec<(String, String)>,
    viewport: Viewport,
    scroll_x: f32,
    scroll_y: f32,
    clock_mode: ClockMode,
    clock_ms: f64,
    frame_seq: u64,
    latest_frame: Arc<SceneFrame>,
    prev_frame: Option<Arc<SceneFrame>>,
    console: Vec<Value>,
    network: Vec<Value>,
    events: Vec<Value>,
    messages: Vec<Value>,
    replay_log: Vec<ReplayEntry>,
    js: Box<dyn JsEngine>,
    forked_from: Option<String>,
}

impl SceneTab {
    fn status(&self) -> Value {
        let mut out = json!({
            "tabId": self.tab_id,
            "url": self.url,
            "title": self.dom.title(),
            "loading": false,
            "viewport": { "width": self.viewport.width, "height": self.viewport.height },
            "visible": false,
            "offscreen": true,
            "handoff": false,
            "backend": "scene",
            "clockMode": self.clock_mode,
            "clockMs": self.clock_ms,
            "frameSeq": self.frame_seq,
        });
        if let Some(from) = &self.forked_from {
            out.as_object_mut().unwrap().insert("forkedFrom".into(), json!(from));
        }
        out
    }

    fn js_node_meta(&self) -> Value {
        let mut arr = Vec::new();
        for n in &self.latest_frame.nodes {
            let id = n.node_key.strip_prefix('#').unwrap_or("");
            let mut attrs = serde_json::Map::new();
            if let Some(dom_id) = find_dom_node_by_key(&self.dom, &n.node_key) {
                if let Some(map) = self.dom.attrs(dom_id) {
                    for (k, v) in map {
                        attrs.insert(k.clone(), Value::String(v.clone()));
                    }
                }
            }
            arr.push(json!({
                "key": n.node_key,
                "tag": n.tag,
                "id": id,
                "text": n.name,
                "attrs": attrs,
                "box": { "x": n.box_rect.x, "y": n.box_rect.y, "width": n.box_rect.w, "height": n.box_rect.h },
            }));
        }
        Value::Array(arr)
    }

    fn relayout(&mut self, scene_id: String) -> Arc<SceneFrame> {
        self.frame_seq += 1;
        let frame = Arc::new(build_scene(LayoutInput {
            dom: &self.dom,
            extra_css: &self.extra_css,
            tab_id: &self.tab_id,
            scene_id: &scene_id,
            frame_seq: self.frame_seq,
            clock_ms: self.clock_ms,
            clock_mode: self.clock_mode,
            viewport: self.viewport,
            scroll_x: self.scroll_x,
            scroll_y: self.scroll_y,
        }));
        self.prev_frame = Some(Arc::clone(&self.latest_frame));
        self.latest_frame = Arc::clone(&frame);
        let meta = self.js_node_meta();
        let _ = self.js.seed_document(&self.url, &self.dom.title(), &meta, self.clock_ms);
        frame
    }

    fn apply_js_output(&mut self, out: &JsEvalOutput) -> bool {
        let mut dirty = false;
        for c in &out.console {
            if self.console.len() >= 200 { self.console.remove(0); }
            self.console.push(c.clone());
        }
        if !out.ops.is_empty() {
            let dom = Arc::make_mut(&mut self.dom);
            for op in &out.ops {
                let kind = op.get("op").and_then(|v| v.as_str()).unwrap_or("");
                if kind == "set_title" {
                    let val = op.get("value").and_then(|v| v.as_str()).unwrap_or("");
                    if let Some(tid) = dom.find_first_tag("title") {
                        dom.set_text_content(tid, val);
                        dirty = true;
                    }
                    continue;
                }
                let key = op.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let Some(dom_id) = find_dom_node_by_key(dom, key) else { continue };
                match kind {
                    "set_text" => {
                        dom.set_text_content(dom_id, op.get("value").and_then(|v| v.as_str()).unwrap_or(""));
                        dirty = true;
                    }
                    "set_inner_html" => {
                        dom.replace_children_from_html(dom_id, op.get("value").and_then(|v| v.as_str()).unwrap_or(""));
                        dirty = true;
                    }
                    "set_style" => {
                        let prop = op.get("prop").and_then(|v| v.as_str()).unwrap_or("");
                        let val = op.get("value").and_then(|v| v.as_str()).unwrap_or("");
                        dom.set_style_prop(dom_id, prop, val);
                        dirty = true;
                    }
                    "set_attr" => {
                        let name = op.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let val = op.get("value").and_then(|v| v.as_str()).unwrap_or("");
                        dom.set_attr(dom_id, name, val);
                        dirty = true;
                    }
                    _ => {}
                }
            }
        }
        dirty
    }
}

pub struct EngineState {
    tabs: BTreeMap<String, SceneTab>,
    scenes: HashMap<String, CachedFrame>,
    scene_order: VecDeque<String>,
    scene_seq: u64,
}

impl Default for EngineState {
    fn default() -> Self { Self::new() }
}

impl EngineState {
    pub fn new() -> Self {
        Self { tabs: BTreeMap::new(), scenes: HashMap::new(), scene_order: VecDeque::new(), scene_seq: 0 }
    }

    fn next_scene_id(&mut self) -> String {
        self.scene_seq += 1;
        format!("sc_{:06}", self.scene_seq)
    }

    fn remember_scene(&mut self, frame: Arc<SceneFrame>, pixels: Option<Arc<FrameBuffer>>) {
        let id = frame.scene_id.clone();
        self.scenes.insert(id.clone(), CachedFrame { frame, pixels });
        self.scene_order.retain(|x| x != &id);
        self.scene_order.push_back(id);
        while self.scene_order.len() > MAX_SCENES {
            if let Some(old) = self.scene_order.pop_front() {
                self.scenes.remove(&old);
            }
        }
    }

    pub fn call(&mut self, name: &str, args: &Value) -> Value {
        match name {
            "scene_can_open" => self.can_open(args),
            "scene_has_tab" => {
                let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
                json!({ "present": self.tabs.contains_key(id) })
            }
            "preview_open" => self.open(args),
            "preview_status" => self.with_tab(args, |t| Ok(t.status())),
            "preview_close" => {
                let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
                if self.tabs.remove(id).is_some() { json!({ "closed": id }) } else { err("unknown_tab", "Unknown tab") }
            }
            "preview_resize" => self.resize(args),
            "preview_navigate" | "preview_back" | "preview_forward" | "preview_reload" => self.navigate(name, args),
            "preview_evaluate" => self.evaluate(args),
            "preview_act" => self.act(args),
            "preview_snapshot" => self.snapshot(args),
            "preview_capture" => self.capture(args),
            "preview_trace" => self.trace(args),
            "preview_cookies" => self.with_tab(args, |_| Ok(json!({ "cookies": [] }))),
            "preview_events" => self.with_tab(args, |t| Ok(json!({ "events": std::mem::take(&mut t.events) }))),
            "preview_send" => self.send_local(args),
            "preview_receive" => self.with_tab(args, |t| {
                if t.local_root.is_none() { return Err(err("operation_failed", "IPC requires a local page")); }
                Ok(json!({ "messages": std::mem::take(&mut t.messages) }))
            }),
            "preview_wait_for" => self.wait_for(args),
            "scene_query" => self.scene_query(args),
            "scene_diff" => self.scene_diff(args),
            "scene_audit" => self.scene_audit(args),
            "tab_fork" => self.tab_fork(args),
            "clock_step" => self.clock_step(args),
            "scene_render" => self.scene_render(args),
            _ => err("unsupported_operation", &format!("Unsupported scene operation: {name}")),
        }
    }

    fn with_tab<F>(&mut self, args: &Value, f: F) -> Value
    where F: FnOnce(&mut SceneTab) -> Result<Value, Value> {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
        let Some(tab) = self.tabs.get_mut(id) else { return err("unknown_tab", "Unknown tab"); };
        match f(tab) { Ok(v) | Err(v) => v }
    }

    fn can_open(&self, args: &Value) -> Value {
        let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
        if url.is_empty() || !(url == "about:blank" || url.starts_with("http://") || url.starts_with("https://") || url.starts_with("kit://app/")) {
            return json!({ "ok": false, "error": err("invalid_arguments", "Expected HTTP(S), about:blank or kit://app/") });
        }
        if args.get("profile").is_some() {
            return json!({ "ok": false, "reason": "unsupported_feature", "detail": "persistent_profile_requires_wk" });
        }
        if args.get("open").and_then(|v| v.as_bool()).unwrap_or(false) {
            return json!({ "ok": false, "reason": "unsupported_feature", "detail": "visible_window_requires_wk" });
        }
        if args.get("popups").and_then(|v| v.as_bool()).unwrap_or(false)
            || args.get("downloadDirectory").is_some()
            || args.get("uploadRoot").is_some()
            || args.get("blockAssets").and_then(|v| v.as_bool()).unwrap_or(false)
        {
            return json!({ "ok": false, "reason": "unsupported_feature", "detail": "wk_host_feature_requested" });
        }
        json!({ "ok": true })
    }

    fn open(&mut self, args: &Value) -> Value {
        let tab_id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        if self.tabs.contains_key(&tab_id) || self.tabs.len() >= MAX_TABS {
            return err("operation_failed", "Duplicate tab or tab limit reached");
        }
        let url = args.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let root = args.get("root").and_then(|v| v.as_str()).map(|s| s.to_string());
        let lock_origin = args.get("lockOrigin").and_then(|v| v.as_bool()).unwrap_or(false);
        if lock_origin && url == "about:blank" {
            return err("invalid_arguments", "An origin lock requires a concrete origin");
        }
        let origin = if lock_origin { url_origin(&url) } else { None };
        if lock_origin && origin.is_none() { return err("invalid_arguments", "Cannot derive origin lock"); }
        if root.is_some() && !url.starts_with("kit://app/") { return err("invalid_arguments", "Local root requires kit://app/"); }

        let (html, extra_css, net_entry) = match fetch_url(&url, root.as_deref()) {
            Ok(v) => v,
            Err(e) => return err("navigation_failed", &e),
        };
        let requested_backend = args.get("backend").and_then(|v| v.as_str()).unwrap_or("scene");
        if requested_backend == "auto" {
            if let Some(api) = detect_unsupported_api(&html) {
                return json!({
                    "fallback": true,
                    "reason": "missing_api",
                    "detail": api,
                    "origin": url_origin(&url).unwrap_or_else(|| url.clone()),
                });
            }
        }

        let width = args.get("width").and_then(|v| v.as_f64()).unwrap_or(1024.0) as f32;
        let height = args.get("height").and_then(|v| v.as_f64()).unwrap_or(768.0) as f32;
        let clock_mode = if args.get("clock").and_then(|v| v.as_str()) == Some("manual") { ClockMode::Manual } else { ClockMode::Live };
        let clock_ms = if clock_mode == ClockMode::Manual { 0.0 } else { wall_ms() };
        let viewport = Viewport { width, height, dpr: 2.0 };
        let dom = Arc::new(DomArena::parse_html(&html));
        let js = match make_engine() { Ok(j) => j, Err(e) => return err("operation_failed", &e) };
        let scene_id = self.next_scene_id();
        let initial_frame = Arc::new(build_scene(LayoutInput {
            dom: &dom, extra_css: &extra_css, tab_id: &tab_id, scene_id, frame_seq: 1,
            clock_ms, clock_mode, viewport, scroll_x: 0.0, scroll_y: 0.0,
        }));
        let mut tab = SceneTab {
            tab_id: tab_id.clone(), url: url.clone(), origin, local_root: root,
            history: vec![url], history_idx: 0, dom, extra_css, viewport, scroll_x: 0.0, scroll_y: 0.0,
            clock_mode, clock_ms, frame_seq: 1, latest_frame: Arc::clone(&initial_frame), prev_frame: None,
            console: Vec::new(), network: net_entry.into_iter().collect(), events: Vec::new(),
            messages: Vec::new(), replay_log: Vec::new(), js, forked_from: None,
        };
        let meta = tab.js_node_meta();
        let _ = tab.js.seed_document(&tab.url, &tab.dom.title(), &meta, tab.clock_ms);
        let mut dirty = false;
        for (src, code) in tab.dom.scripts() {
            if src.is_some() || code.trim().is_empty() { continue; }
            if let Ok(out) = tab.js.eval(&code, tab.clock_ms) {
                tab.replay_log.push(ReplayEntry::Eval(code, tab.clock_ms));
                if tab.apply_js_output(&out) { dirty = true; }
            }
        }
        let final_frame = if dirty { let sid = self.next_scene_id(); tab.relayout(sid) } else { initial_frame };
        self.remember_scene(final_frame, None);
        tab.events.push(json!({ "type": "navigation.finished", "tabId": tab_id, "v": 2, "data": tab.status() }));
        let status = tab.status();
        self.tabs.insert(tab_id, tab);
        status
    }

    fn resize(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        let sid = self.next_scene_id();
        let Some(tab) = self.tabs.get_mut(&id) else { return err("unknown_tab", "Unknown tab") };
        tab.viewport.width = args.get("width").and_then(|v| v.as_f64()).unwrap_or(tab.viewport.width as f64) as f32;
        tab.viewport.height = args.get("height").and_then(|v| v.as_f64()).unwrap_or(tab.viewport.height as f64) as f32;
        let frame = tab.relayout(sid);
        let status = tab.status();
        self.remember_scene(frame, None);
        status
    }

    fn navigate(&mut self, op: &str, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        let sid = self.next_scene_id();
        let Some(tab) = self.tabs.get_mut(&id) else { return err("unknown_tab", "Unknown tab") };
        let target_url = match op {
            "preview_back" => {
                if tab.history_idx == 0 { return err("operation_failed", "No previous history entry"); }
                tab.history_idx -= 1;
                tab.history[tab.history_idx].clone()
            }
            "preview_forward" => {
                if tab.history_idx + 1 >= tab.history.len() { return err("operation_failed", "No forward history entry"); }
                tab.history_idx += 1;
                tab.history[tab.history_idx].clone()
            }
            "preview_reload" => tab.url.clone(),
            _ => args.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(),
        };
        if let Some(lock) = &tab.origin {
            if url_origin(&target_url).as_deref() != Some(lock.as_str()) {
                return err("policy", "Navigation denied by origin lock");
            }
        }
        let (html, extra_css, net_entry) = match fetch_url(&target_url, tab.local_root.as_deref()) {
            Ok(v) => v,
            Err(e) => return err("navigation_failed", &e),
        };
        tab.url = target_url.clone();
        if op == "preview_navigate" {
            tab.history.truncate(tab.history_idx + 1);
            tab.history.push(target_url);
            tab.history_idx = tab.history.len() - 1;
        }
        tab.dom = Arc::new(DomArena::parse_html(&html));
        tab.extra_css = extra_css;
        tab.scroll_x = 0.0;
        tab.scroll_y = 0.0;
        if let Some(n) = net_entry { tab.network.push(n); }
        tab.js = match make_engine() { Ok(j) => j, Err(e) => return err("operation_failed", &e) };
        tab.replay_log.clear();
        let frame = tab.relayout(sid);
        let status = tab.status();
        self.remember_scene(frame, None);
        status
    }

    fn evaluate(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        let expr = args.get("expression").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let sid = self.next_scene_id();
        let Some(tab) = self.tabs.get_mut(&id) else { return err("unknown_tab", "Unknown tab") };
        if tab.clock_mode == ClockMode::Live { tab.clock_ms = wall_ms(); }
        let out = match tab.js.eval(&expr, tab.clock_ms) { Ok(o) => o, Err(e) => return err("javascript", &e) };
        tab.replay_log.push(ReplayEntry::Eval(expr, tab.clock_ms));
        let dirty = tab.apply_js_output(&out);
        let maybe_frame = if dirty { Some(tab.relayout(sid)) } else { None };
        let val = out.value;
        if let Some(frame) = maybe_frame { self.remember_scene(frame, None); }
        json!({ "value": val })
    }

    fn act(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
        let sid = self.next_scene_id();
        let Some(tab) = self.tabs.get_mut(&id) else { return err("unknown_tab", "Unknown tab") };
        if action == "scroll" {
            tab.scroll_x = (tab.scroll_x + args.get("deltaX").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32).max(0.0);
            tab.scroll_y = (tab.scroll_y + args.get("deltaY").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32).max(0.0);
            let frame = tab.relayout(sid);
            self.remember_scene(frame, None);
            return json!({ "value": true, "dispatch": "scene" });
        }
        let Some(key) = resolve_target_key(&tab.dom, &tab.latest_frame, args) else {
            return err("operation_failed", "Missing or stale target");
        };
        if let Some(node) = tab.latest_frame.nodes.iter().find(|n| n.node_key == key) {
            if let Some(blocker) = node.occluded_by {
                if action == "click" || action == "double_click" {
                    return err("occluded_target", &format!("Target {key} is occluded by node {blocker}"));
                }
            }
        }
        match action {
            "click" | "double_click" | "right_click" | "hover" => {
                let ev_type = match action {
                    "double_click" => "dblclick",
                    "right_click" => "contextmenu",
                    "hover" => "mousemove",
                    _ => "click",
                };
                let out = match tab.js.dispatch_event(&key, ev_type, &json!({ "isTrusted": true }), tab.clock_ms) {
                    Ok(o) => o,
                    Err(e) => return err("javascript", &e),
                };
                tab.replay_log.push(ReplayEntry::Click(key, true, tab.clock_ms));
                if tab.apply_js_output(&out) {
                    let frame = tab.relayout(sid);
                    self.remember_scene(frame, None);
                }
                json!({ "value": true, "dispatch": "scene" })
            }
            "type" => {
                let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let clear = args.get("clear").and_then(|v| v.as_bool()).unwrap_or(false);
                if let Some(dom_id) = find_dom_node_by_key(&tab.dom, &key) {
                    let dom = Arc::make_mut(&mut tab.dom);
                    let prev = if clear { "" } else { dom.attr(dom_id, "value").unwrap_or("") };
                    dom.set_attr(dom_id, "value", &format!("{prev}{text}"));
                    let frame = tab.relayout(sid);
                    self.remember_scene(frame, None);
                }
                json!({ "value": true, "dispatch": "scene" })
            }
            _ => err("unsupported_operation", &format!("Action {action} requires backend='wk'")),
        }
    }

    fn snapshot(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        let Some(tab) = self.tabs.get(&id) else { return err("unknown_tab", "Unknown tab") };
        let frame = Arc::clone(&tab.latest_frame);
        let mut out = tab.status();
        let map = out.as_object_mut().unwrap();
        let body_id = tab.dom.find_first_tag("body").unwrap_or(tab.dom.doc_id);
        map.insert("dom".into(), json!(tab.dom.serialize_html(tab.dom.doc_id).chars().take(64000).collect::<String>()));
        map.insert("visibleText".into(), json!(tab.dom.visible_text(body_id).chars().take(20000).collect::<String>()));
        let interactive: Vec<Value> = frame.nodes.iter().filter(|n| n.interactive).map(|n| json!({
            "ref": n.node_key, "locator": n.locator.clone().unwrap_or_default(), "mark": n.mark.unwrap_or(0),
            "role": n.role, "name": n.name, "tag": n.tag, "occludedBy": n.occluded_by,
            "box": { "x": n.box_rect.x, "y": n.box_rect.y, "width": n.box_rect.w, "height": n.box_rect.h },
        })).collect();
        let a11y: Vec<Value> = frame.nodes.iter().filter(|n| n.role != "generic" || n.interactive || !n.name.is_empty()).map(|n| json!({
            "ref": n.node_key, "role": n.role, "name": n.name, "tag": n.tag,
            "box": { "x": n.box_rect.x, "y": n.box_rect.y, "width": n.box_rect.w, "height": n.box_rect.h },
        })).collect();
        map.insert("interactiveElements".into(), Value::Array(interactive));
        map.insert("accessibilityTree".into(), Value::Array(a11y));
        map.insert("consoleEntries".into(), Value::Array(tab.console.clone()));
        map.insert("networkEntries".into(), Value::Array(tab.network.clone()));
        map.insert("sceneId".into(), json!(frame.scene_id));
        if args.get("includeImage").and_then(|v| v.as_bool()).unwrap_or(false)
            || args.get("marks").and_then(|v| v.as_bool()).unwrap_or(false)
            || args.get("output").is_some()
        {
            if let Some(obj) = self.render_frame_value(&frame, args).as_object() {
                for (k, v) in obj { map.insert(k.clone(), v.clone()); }
            }
        }
        out
    }

    fn capture(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
        let Some(tab) = self.tabs.get(id) else { return err("unknown_tab", "Unknown tab") };
        let frame = Arc::clone(&tab.latest_frame);
        self.render_frame_value(&frame, args)
    }

    fn trace(&mut self, args: &Value) -> Value {
        self.with_tab(args, |t| {
            let out = json!({ "consoleEntries": t.console, "networkEntries": t.network });
            if args.get("clear").and_then(|v| v.as_bool()).unwrap_or(false) {
                t.console.clear();
                t.network.clear();
            }
            Ok(out)
        })
    }

    fn send_local(&mut self, args: &Value) -> Value {
        self.with_tab(args, |t| {
            if t.local_root.is_none() { return Err(err("operation_failed", "IPC requires a local page")); }
            if let Some(msg) = args.get("message") { t.messages.push(msg.clone()); }
            Ok(json!({ "value": true }))
        })
    }

    fn wait_for(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
        let Some(tab) = self.tabs.get(id) else { return err("unknown_tab", "Unknown tab") };
        let cond = args.get("condition").and_then(|v| v.as_str()).unwrap_or("");
        let val = args.get("value").and_then(|v| v.as_str()).unwrap_or("");
        let ok = match cond {
            "url" => tab.url.contains(val),
            "text" => tab.dom.visible_text(tab.dom.doc_id).contains(val),
            "selector" => find_dom_node_by_selector(&tab.dom, val).is_some(),
            "network_idle" => true,
            _ => false,
        };
        if ok { json!({ "value": true }) } else { err("timeout", "Condition not satisfied") }
    }

    fn scene_query(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
        let Some(tab) = self.tabs.get(id) else { return err("unknown_tab", "Unknown tab") };
        let frame = Arc::clone(&tab.latest_frame);
        let role_f = args.get("role").and_then(|v| v.as_str());
        let text_f = args.get("text").and_then(|v| v.as_str());
        let sel_f = args.get("selector").and_then(|v| v.as_str());
        let interactive_only = args.get("interactiveOnly").and_then(|v| v.as_bool()).unwrap_or(false);
        let max_nodes = args.get("maxNodes").and_then(|v| v.as_u64()).unwrap_or(500) as usize;
        let rect_f = args.get("rect").and_then(|r| {
            Some(Rect { x: r.get("x")?.as_f64()? as f32, y: r.get("y")?.as_f64()? as f32, w: r.get("w")?.as_f64()? as f32, h: r.get("h")?.as_f64()? as f32 })
        });
        let matched: Vec<_> = frame.nodes.iter()
            .filter(|n| !interactive_only || n.interactive)
            .filter(|n| role_f.map(|r| n.role == r).unwrap_or(true))
            .filter(|n| text_f.map(|t| n.name.contains(t)).unwrap_or(true))
            .filter(|n| sel_f.map(|s| node_matches_simple(&tab.dom, n, s)).unwrap_or(true))
            .filter(|n| rect_f.map(|rf| n.box_rect.intersection(&rf).is_some()).unwrap_or(true))
            .take(max_nodes)
            .collect();
        frame.to_wire_json(&matched)
    }

    fn scene_diff(&mut self, args: &Value) -> Value {
        let from_id = args.get("fromSceneId").and_then(|v| v.as_str()).unwrap_or("");
        let to_id = args.get("toSceneId").and_then(|v| v.as_str()).unwrap_or("");
        let include_pixels = args.get("includePixels").and_then(|v| v.as_bool()).unwrap_or(false);
        let threshold = args.get("threshold").and_then(|v| v.as_f64()).unwrap_or(0.01) as f32;
        let Some(a) = self.scenes.get(from_id) else { return err("unknown_scene", "Unknown fromSceneId") };
        let Some(b) = self.scenes.get(to_id) else { return err("unknown_scene", "Unknown toSceneId") };
        let pixel_ratio = if include_pixels {
            let ba = a.pixels.clone().or_else(|| render_rgba(&a.frame.display_list, &[]).ok().map(Arc::new));
            let bb = b.pixels.clone().or_else(|| render_rgba(&b.frame.display_list, &[]).ok().map(Arc::new));
            match (ba, bb) { (Some(pa), Some(pb)) => Some(pixel_diff_ratio(&pa, &pb, threshold)), _ => None }
        } else { None };
        serde_json::to_value(diff_frames(&a.frame, &b.frame, pixel_ratio)).unwrap_or_else(|_| err("operation_failed", "Failed to serialize diff"))
    }

    fn scene_audit(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
        let Some(tab) = self.tabs.get(id) else { return err("unknown_tab", "Unknown tab") };
        let checks: Vec<String> = args.get("checks").and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect()).unwrap_or_default();
        let min_apca = args.get("minApca").and_then(|v| v.as_f64()).unwrap_or(45.0) as f32;
        let min_wcag = args.get("minWcag").and_then(|v| v.as_f64()).unwrap_or(4.5) as f32;
        let min_hit = args.get("minHitPx").and_then(|v| v.as_f64()).unwrap_or(24.0) as f32;
        serde_json::to_value(audit_frame(&tab.latest_frame, tab.prev_frame.as_deref(), &checks, min_apca, min_wcag, min_hit))
            .unwrap_or_else(|_| err("operation_failed", "Failed to serialize audit"))
    }

    fn tab_fork(&mut self, args: &Value) -> Value {
        let src_id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        let new_id = args.get("newTabId").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if new_id.is_empty() || self.tabs.contains_key(&new_id) || self.tabs.len() >= MAX_TABS {
            return err("invalid_arguments", "Invalid or duplicate newTabId");
        }
        let Some(src) = self.tabs.get(&src_id) else { return err("unknown_tab", "Unknown tab") };
        if args.get("cloneJsMode").and_then(|v| v.as_str()).unwrap_or("replay") == "process" {
            return err("unsupported_feature", "Process-level COW fork arrives in Phase 2; use cloneJsMode='replay'");
        }
        let mut js = match make_engine() { Ok(j) => j, Err(e) => return err("operation_failed", &e) };
        let _ = js.seed_document(&src.url, &src.dom.title(), &src.js_node_meta(), src.clock_ms);
        for entry in &src.replay_log {
            match entry {
                ReplayEntry::Eval(code, ms) => { let _ = js.eval(code, *ms); }
                ReplayEntry::Click(key, trusted, ms) => { let _ = js.dispatch_event(key, "click", &json!({ "isTrusted": trusted }), *ms); }
                ReplayEntry::Tick(ms) => { let _ = js.tick(*ms); }
            }
        }
        let scene_id = self.next_scene_id();
        let mut forked_frame = (*src.latest_frame).clone();
        forked_frame.scene_id = scene_id.clone();
        forked_frame.tab_id = new_id.clone();
        let frame_arc = Arc::new(forked_frame);
        let forked = SceneTab {
            tab_id: new_id.clone(), url: src.url.clone(), origin: src.origin.clone(), local_root: src.local_root.clone(),
            history: src.history.clone(), history_idx: src.history_idx, dom: Arc::clone(&src.dom),
            extra_css: src.extra_css.clone(), viewport: src.viewport, scroll_x: src.scroll_x, scroll_y: src.scroll_y,
            clock_mode: src.clock_mode, clock_ms: src.clock_ms, frame_seq: src.frame_seq,
            latest_frame: Arc::clone(&frame_arc), prev_frame: src.prev_frame.clone(), console: src.console.clone(),
            network: src.network.clone(), events: Vec::new(), messages: Vec::new(), replay_log: src.replay_log.clone(),
            js, forked_from: Some(src_id),
        };
        let mut status = forked.status();
        status.as_object_mut().unwrap().insert("sceneId".into(), json!(scene_id));
        status.as_object_mut().unwrap().insert("cloneJsMode".into(), json!("replay"));
        self.remember_scene(frame_arc, None);
        self.tabs.insert(new_id, forked);
        status
    }

    fn clock_step(&mut self, args: &Value) -> Value {
        let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default").to_string();
        let mode_s = args.get("mode").and_then(|v| v.as_str()).unwrap_or("manual");
        let delta_ms = args.get("deltaMs").and_then(|v| v.as_f64());
        let frames = args.get("frames").and_then(|v| v.as_u64()).unwrap_or(0);
        let sid = self.next_scene_id();
        let Some(tab) = self.tabs.get_mut(&id) else { return err("unknown_tab", "Unknown tab") };
        tab.clock_mode = if mode_s == "live" { ClockMode::Live } else { ClockMode::Manual };
        let mut timers_fired = 0usize;
        let mut dirty = false;
        if tab.clock_mode == ClockMode::Manual {
            let steps = if frames > 0 { vec![1000.0 / 60.0; frames as usize] }
                        else if let Some(d) = delta_ms { vec![d] } else { vec![] };
            for dt in steps {
                tab.clock_ms += dt;
                if let Ok(out) = tab.js.tick(tab.clock_ms) {
                    timers_fired += out.timers_fired;
                    tab.replay_log.push(ReplayEntry::Tick(tab.clock_ms));
                    if tab.apply_js_output(&out) { dirty = true; }
                }
            }
        } else {
            tab.clock_ms = wall_ms();
        }
        let frame = if dirty || frames > 0 || delta_ms.is_some() { Some(tab.relayout(sid)) } else { None };
        let status = json!({
            "tabId": tab.tab_id,
            "clockMode": tab.clock_mode,
            "clockMs": tab.clock_ms,
            "frameSeq": tab.frame_seq,
            "sceneId": frame.as_ref().map(|f| f.scene_id.as_str()).unwrap_or(&tab.latest_frame.scene_id),
            "timersFired": timers_fired,
            "capability": "scene",
        });
        if let Some(f) = frame { self.remember_scene(f, None); }
        status
    }

    fn scene_render(&mut self, args: &Value) -> Value {
        let frame = if let Some(scene_id) = args.get("sceneId").and_then(|v| v.as_str()) {
            let Some(cached) = self.scenes.get(scene_id) else { return err("unknown_scene", "Unknown sceneId"); };
            Arc::clone(&cached.frame)
        } else {
            let id = args.get("tabId").and_then(|v| v.as_str()).unwrap_or("default");
            let Some(tab) = self.tabs.get(id) else { return err("unknown_tab", "Unknown tab") };
            Arc::clone(&tab.latest_frame)
        };
        self.render_frame_value(&frame, args)
    }

    fn render_frame_value(&mut self, frame: &Arc<SceneFrame>, args: &Value) -> Value {
        let marks_on = args.get("marks").and_then(|v| v.as_bool()).unwrap_or(false);
        let mark_nodes = if marks_on { frame.nodes.as_slice() } else { &[] };
        if args.get("format").and_then(|v| v.as_str()).unwrap_or("png") == "iosurface" {
            return match render_iosurface(&frame.display_list, mark_nodes) {
                Ok((id, w, h)) => json!({
                    "capability": "scene", "tabId": frame.tab_id, "sceneId": frame.scene_id,
                    "iosurfaceId": id, "width": w, "height": h, "format": "bgra32",
                }),
                Err(e) => err("operation_failed", &e),
            };
        }
        let fb = match render_rgba(&frame.display_list, mark_nodes) { Ok(b) => Arc::new(b), Err(e) => return err("operation_failed", &e) };
        if let Some(entry) = self.scenes.get_mut(&frame.scene_id) { entry.pixels = Some(Arc::clone(&fb)); }
        let png = match encode_png(&fb) { Ok(p) => p, Err(e) => return err("operation_failed", &e) };
        if let Some(out_path) = args.get("output").and_then(|v| v.as_str()) {
            if !Path::new(out_path).is_absolute() || Path::new(out_path).exists() {
                return err("invalid_arguments", "Expected new absolute output path");
            }
            if let Err(e) = std::fs::write(out_path, &png) { return err("operation_failed", &e.to_string()); }
            return json!({
                "capability": "scene", "tabId": frame.tab_id, "sceneId": frame.scene_id,
                "text": frame.tab_id, "screenshotPath": out_path, "width": fb.width, "height": fb.height,
            });
        }
        json!({
            "capability": "scene", "tabId": frame.tab_id, "sceneId": frame.scene_id, "text": frame.tab_id,
            "screenshot": { "data": B64.encode(&png), "mimeType": "image/png", "width": fb.width, "height": fb.height }
        })
    }
}

fn err(code: &str, message: &str) -> Value { json!({ "error": message, "code": code }) }

fn wall_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

fn url_origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host_port = rest.split('/').next()?;
    if host_port.is_empty() || host_port.contains('@') { return None; }
    Some(format!("{}://{}", scheme.to_ascii_lowercase(), host_port.to_ascii_lowercase()))
}

fn detect_unsupported_api(html: &str) -> Option<&'static str> {
    for (needle, name) in [("attachShadow", "ShadowDOM"), ("WebGL", "WebGL"), ("RTCPeerConnection", "WebRTC"), ("<iframe", "iframe"), ("<video", "HTMLVideoElement")] {
        if html.contains(needle) { return Some(name); }
    }
    None
}

fn fetch_url(url: &str, local_root: Option<&str>) -> Result<(String, Vec<(String, String)>, Option<Value>), String> {
    if url == "about:blank" {
        return Ok(("<!doctype html><html><head></head><body></body></html>".into(), Vec::new(), None));
    }
    if url.starts_with("kit://app/") {
        let root = local_root.ok_or_else(|| "Missing local root".to_string())?;
        let rel = url.strip_prefix("kit://app/").unwrap_or("index.html").split('?').next().unwrap_or("");
        let bytes = read_rooted_no_follow(root, if rel.is_empty() { "index.html" } else { rel })?;
        return Ok((String::from_utf8_lossy(&bytes).into_owned(), Vec::new(), Some(json!({ "url": url, "status": 200, "bytes": bytes.len(), "type": "navigation" }))));
    }
    let resp = ureq::get(url).call().map_err(|e| format!("http fetch failed: {e}"))?;
    let status = resp.status().as_u16();
    let body = resp.into_body().read_to_string().map_err(|e| format!("http body: {e}"))?;
    Ok((body, Vec::new(), Some(json!({ "url": url, "status": status, "bytes": 0, "type": "navigation" }))))
}

#[cfg(unix)]
fn read_rooted_no_follow(root: &str, rel_path: &str) -> Result<Vec<u8>, String> {
    let c_root = CString::new(root).map_err(|_| "Invalid root")?;
    let mut fd = unsafe { libc::open(c_root.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW) };
    if fd < 0 { return Err("Cannot open asset root".into()); }
    let parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() { unsafe { libc::close(fd); } return Err("Empty path".into()); }
    for part in parts {
        if part == "." || part == ".." || part.contains('\0') { unsafe { libc::close(fd); } return Err("Path traversal denied".into()); }
        let cp = CString::new(part).map_err(|_| "Invalid path segment")?;
        let next = unsafe { libc::openat(fd, cp.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        unsafe { libc::close(fd); }
        if next < 0 { return Err("Asset not found or symlink rejected".into()); }
        fd = next;
    }
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len()) };
        if n < 0 { unsafe { libc::close(fd); } return Err("Asset read failed".into()); }
        if n == 0 { break; }
        bytes.extend_from_slice(&buf[..n as usize]);
        if bytes.len() > 8 * 1024 * 1024 { unsafe { libc::close(fd); } return Err("Asset exceeds 8 MiB limit".into()); }
    }
    unsafe { libc::close(fd); }
    Ok(bytes)
}

#[cfg(not(unix))]
fn read_rooted_no_follow(root: &str, rel_path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(Path::new(root).join(rel_path)).map_err(|e| e.to_string())
}

fn find_dom_node_by_key(dom: &DomArena, key: &str) -> Option<usize> {
    dom.nodes.iter().find(|n| dom.tag_name(n.id).is_some() && dom.node_key(n.id) == key).map(|n| n.id)
}

fn find_dom_node_by_selector(dom: &DomArena, sel: &str) -> Option<usize> {
    let s = sel.trim();
    dom.nodes.iter().find(|n| {
        let Some(tag) = dom.tag_name(n.id) else { return false };
        if let Some(id) = s.strip_prefix('#') { dom.attr(n.id, "id") == Some(id) }
        else if let Some(cls) = s.strip_prefix('.') { dom.attr(n.id, "class").unwrap_or("").split_whitespace().any(|c| c == cls) }
        else { tag == s.to_ascii_lowercase() }
    }).map(|n| n.id)
}

fn node_matches_simple(dom: &DomArena, node: &SceneNode, sel: &str) -> bool {
    let s = sel.trim();
    if let Some(id) = s.strip_prefix('#') { return node.node_key == format!("#{id}"); }
    if let Some(cls) = s.strip_prefix('.') {
        return find_dom_node_by_key(dom, &node.node_key)
            .map(|did| dom.attr(did, "class").unwrap_or("").split_whitespace().any(|c| c == cls))
            .unwrap_or(false);
    }
    node.tag == s.to_ascii_lowercase()
}

fn resolve_target_key(dom: &DomArena, frame: &SceneFrame, args: &Value) -> Option<String> {
    if let Some(loc) = args.get("locator").and_then(|v| v.as_str()) {
        if let Some(k) = loc.strip_prefix("scene-node=").or_else(|| loc.strip_prefix("aria-ref=")) {
            return Some(k.to_string());
        }
        return find_dom_node_by_selector(dom, loc).map(|did| dom.node_key(did));
    }
    if let (Some(x), Some(y)) = (args.get("x").and_then(|v| v.as_f64()), args.get("y").and_then(|v| v.as_f64())) {
        return frame.hit_test(x as f32, y as f32).map(|n| n.node_key.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_policy_applies_to_open_and_navigation() {
        let mut engine = EngineState::new();
        let remote = json!({"url":"https://example.invalid/"});
        assert_eq!(engine.call("scene_can_open", &remote)["ok"], false);
        assert_eq!(engine.call("preview_open", &json!({"url":"about:blank","clock":"manual"}))["backend"], "scene");
        assert_eq!(engine.call("preview_navigate", &remote)["code"], "policy");
        assert_eq!(engine.call("preview_status", &json!({}))["url"], "about:blank");
        assert!(engine.call("clock_step", &json!({"mode":"manual","frames":3601}))["error"].is_string());
    }

    #[test]
    fn fork_replays_actions_in_order_against_original_dom() {
        let mut e = EngineState::new();
        e.call("preview_open", &json!({"url":"about:blank","clock":"manual"}));
        let setup = "document.body.innerHTML = '<main><input id=q value=a><button id=go>Go</button></main>'";
        assert!(e.call("preview_evaluate", &json!({"expression":setup}))["error"].is_null());
        let code = "globalThis.log = []; const q = document.getElementById('q'); const b = document.getElementById('go');
            q.addEventListener('input', () => log.push(q.value));
            b.addEventListener('mousemove', () => log.push('hover'));
            b.addEventListener('click', () => { log.push(b.textContent); b.textContent += '!'; setTimeout(() => log.push(Date.now()), 20); })";
        assert!(e.call("preview_evaluate", &json!({"expression":code}))["error"].is_null());
        for action in [json!({"action":"type","locator":"main > input#q","text":"b"}),
                       json!({"action":"hover","locator":"#go"}), json!({"action":"click","locator":"#go"})] {
            assert_eq!(e.call("preview_act", &action)["value"], true);
        }
        assert_eq!(e.call("clock_step", &json!({"mode":"manual","deltaMs":20}))["timersFired"], 1);
        assert_eq!(e.call("tab_fork", &json!({"newTabId":"child"}))["forkedFrom"], "default");
        for tab in ["default", "child"] {
            let result = e.call("preview_evaluate", &json!({"tabId":tab, "expression":"[log, document.getElementById('q').value, document.getElementById('go').textContent]"}));
            assert_eq!(result["value"], json!([["ab","hover","Go",20],"ab","Go!"]));
        }
        assert_eq!(e.call("preview_act", &json!({"tabId":"child","action":"type","locator":"#q","text":"x","clear":true}))["value"], true);
        assert_eq!(e.call("preview_evaluate", &json!({"expression":"document.getElementById('q').value"}))["value"], "ab");
    }

    #[test]
    fn end_to_end_fork_clock_audit_diff_and_render() {
        let mut engine = EngineState::new();
        let opened = engine.call("preview_open", &json!({ "tabId": "main", "url": "about:blank", "width": 800, "height": 450, "clock": "manual" }));
        assert_eq!(opened["backend"], "scene");
        assert_eq!(opened["clockMode"], "manual");
        engine.call("preview_evaluate", &json!({
            "tabId": "main",
            "expression": "document.body.innerHTML = '<button id=cta style=\"width:18px;height:18px;background:#333;color:#444\">Go</button>'"
        }));
        let q1 = engine.call("scene_query", &json!({ "tabId": "main", "interactiveOnly": true }));
        let s1 = q1["sceneId"].as_str().unwrap().to_string();
        assert_eq!(q1["capability"], "scene");
        assert_eq!(q1["rasterized"], false);
        let audit = engine.call("scene_audit", &json!({ "tabId": "main", "minHitPx": 24 }));
        let checks: Vec<_> = audit["issues"].as_array().unwrap().iter().map(|i| i["check"].as_str().unwrap()).collect();
        assert!(checks.contains(&"hit_target") && checks.contains(&"contrast"));

        let fork = engine.call("tab_fork", &json!({ "tabId": "main", "newTabId": "branch" }));
        assert_eq!(fork["forkedFrom"], "main");
        engine.call("preview_evaluate", &json!({
            "tabId": "branch",
            "expression": "setTimeout(() => { document.getElementById('cta').style.width = '120px'; }, 50)"
        }));
        let stepped = engine.call("clock_step", &json!({ "tabId": "branch", "mode": "manual", "deltaMs": 50 }));
        assert_eq!(stepped["timersFired"], 1);
        let q2 = engine.call("scene_query", &json!({ "tabId": "branch", "selector": "#cta" }));
        let s2 = q2["sceneId"].as_str().unwrap().to_string();
        let diff = engine.call("scene_diff", &json!({ "fromSceneId": s1, "toSceneId": s2, "includePixels": true }));
        assert_eq!(diff["changed"], true);
        assert!(diff["pixelDiffRatio"].as_f64().unwrap() > 0.0);
        let shot = engine.call("scene_render", &json!({ "tabId": "branch", "format": "png", "marks": true }));
        assert_eq!(shot["screenshot"]["width"].as_u64().unwrap(), 1600);
        let surf = engine.call("scene_render", &json!({ "tabId": "branch", "format": "iosurface" }));
        assert_eq!(surf["width"].as_u64().unwrap(), 1600);
        assert!(surf["iosurfaceId"].as_u64().unwrap() > 0);
        let raw = scene_gpu::take_iosurface_raw(surf["iosurfaceId"].as_u64().unwrap() as u32);
        assert!(!raw.is_null());
        unsafe { libc::CFRelease(raw as *const _); }
    }
}
