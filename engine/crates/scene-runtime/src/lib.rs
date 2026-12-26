mod assets;
#[cfg(test)]
mod page_tests;
use assets::{Assets, Script};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use scene_gpu::{encode_png, pixel_diff_ratio, render_rgba, render_tab_iosurface};
use scene_ir::{audit_frame, diff_frames, ClockMode, Rect, SceneFrame, Viewport};
use scene_js::{make_engine, JsEngine, JsEvalOutput};
use scene_layout::css::{matches_selector, parse_selector_list};
use scene_layout::dom::{DomArena, NodeId, NodeKind};
use scene_layout::{build_scene_with_transitions, LayoutInput, TransitionState};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{cell::RefCell, rc::Rc};

const MAX_TABS: usize = 32;
const MAX_SCENES: usize = 128;
const MAX_REPLAY_BYTES: usize = 4 * 1024 * 1024;
const MAX_DOCUMENT_BYTES: u64 = 8 * 1024 * 1024;
const MAX_CACHED_PNG: usize = 4 * 1024 * 1024;
const MAX_INLINE_PNG: usize = 24 * 1024 * 1024;

type JsFactory = fn() -> Result<Box<dyn JsEngine>, String>;

#[derive(Clone)]
struct DocumentStart {
    make_js: JsFactory,
    sheets: Arc<[(String, String)]>,
    scripts: Arc<[Script]>,
    dom: Arc<DomArena>,
    frame: Arc<SceneFrame>,
    transitions: TransitionState,
}

#[derive(Clone)]
enum ReplayEntry {
    Eval(String),
    Event(String, &'static str, Value),
    Tick(ClockMode, f64),
    Resize(Viewport),
    Scroll(f32, f32),
}

struct SceneTab {
    tab_id: String,
    url: String,
    visible_url: String,
    local_root: Option<Arc<File>>,
    assets: Rc<RefCell<Assets>>,
    history: Vec<String>,
    history_idx: usize,
    start: DocumentStart,
    sheets: Arc<[(String, String)]>,
    dom: Arc<DomArena>,
    by_key: HashMap<String, NodeId>,
    transitions: TransitionState,
    viewport: Viewport,
    scroll_x: f32,
    scroll_y: f32,
    clock_mode: ClockMode,
    clock_ms: f64,
    last_live_tick: Instant,
    next_timer_ms: Option<f64>,
    frame_seq: u64,
    latest_frame: Arc<SceneFrame>,
    prev_frame: Option<Arc<SceneFrame>>,
    console: Vec<Value>,
    network: Vec<Value>,
    events: Vec<Value>,
    replay_log: Vec<ReplayEntry>,
    replay_bytes: usize,
    replayable: bool,
    needs_reload: bool,
    js: Option<Box<dyn JsEngine>>,
    forked_from: Option<String>,
}

/// Children as text, or [tag, attributes, children].
fn json_children(dom: &DomArena, id: NodeId) -> Value {
    dom.nodes[id]
        .children
        .iter()
        .filter_map(|&child| match &dom.nodes[child].kind {
            NodeKind::Element { tag, attrs, .. } => {
                Some(json!([tag, attrs, json_children(dom, child)]))
            }
            NodeKind::Text(text) => Some(json!(text)),
            _ => None,
        })
        .collect()
}

/// Give `parent` the children a script describes: text, or [tag, attributes, children, node ID].
/// An element the engine already holds is moved rather than rebuilt, so it stays the same node
/// for transitions. Children are a list, unparsed markup, or a number for "as they are now".
fn set_children(
    dom: &mut DomArena,
    parent: NodeId,
    children: &Value,
    depth: usize,
    orphans: &mut Vec<NodeId>,
) -> Result<(), &'static str> {
    const INVALID: &str = "Invalid script tree";
    if depth > 64 {
        return Err("DOM depth or node limit exceeded");
    }
    if let Some(held) = children.as_u64().map(|id| id as usize) {
        if held != parent {
            let text = dom.create_text(&dom.text_content(held));
            dom.append_child(parent, text);
        }
        return Ok(());
    }
    // Old children are freed when the whole commit is in. A later change may still claim them.
    orphans.extend(dom.detach_children(parent));
    if let Some(markup) = children.as_str() {
        let part = DomArena::parse_fragment_html(markup, dom.tag_name(parent).ok_or(INVALID)?)?;
        let root = part.find_first_tag("html").ok_or(INVALID)?;
        for &child in &part.nodes[root].children {
            dom.import_subtree(&part, child, parent);
        }
        return Ok(());
    }
    let mut run = String::new();
    // The empty item flushes the last run. Neighbouring text becomes one node, as parsing does.
    for child in children
        .as_array()
        .ok_or(INVALID)?
        .iter()
        .chain([&Value::Null])
    {
        if let Some(text) = child.as_str() {
            run.push_str(text);
            continue;
        }
        if !run.is_empty() {
            let text = dom.create_text(&std::mem::take(&mut run));
            dom.append_child(parent, text);
        }
        if child.is_null() {
            break;
        }
        let tag = child[0].as_str().ok_or(INVALID)?;
        let attrs = child[1].as_object().ok_or(INVALID)?;
        let attrs = attrs
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        let known = child[3].as_u64().map(|id| id as usize).filter(|&id| {
            let mut above = Some(parent);
            while above.is_some_and(|a| a != id) {
                above = dom.nodes[above.unwrap()].parent;
            }
            dom.tag_name(id) == Some(tag) && above.is_none()
        });
        let id = match known {
            Some(id) => {
                dom.set_attrs(id, attrs);
                id
            }
            None => dom.create_element(tag, attrs),
        };
        dom.append_child(parent, id);
        set_children(dom, id, &child[2], depth + 1, orphans)?;
    }
    Ok(())
}

impl SceneTab {
    fn new(
        tab_id: &str,
        url: &str,
        local_root: Option<Arc<File>>,
        start: DocumentStart,
        assets: Assets,
        scene_id: &str,
    ) -> Result<Self, String> {
        let mut frame = Arc::clone(&start.frame);
        if frame.scene_id != scene_id {
            let fork = Arc::make_mut(&mut frame);
            fork.scene_id = scene_id.into();
            fork.tab_id = tab_id.into();
        }
        let mut tab = Self {
            tab_id: tab_id.into(),
            url: url.into(),
            visible_url: url.into(),
            local_root,
            assets: Rc::new(RefCell::new(assets)),
            history: vec![url.into()],
            history_idx: 0,
            dom: Arc::clone(&start.dom),
            sheets: Arc::clone(&start.sheets),
            by_key: HashMap::new(),
            transitions: start.transitions.clone(),
            viewport: frame.viewport,
            scroll_x: 0.0,
            scroll_y: 0.0,
            clock_mode: frame.clock_mode,
            clock_ms: frame.clock_ms,
            start,
            last_live_tick: Instant::now(),
            next_timer_ms: None,
            frame_seq: 1,
            latest_frame: frame,
            prev_frame: None,
            console: Vec::new(),
            network: Vec::new(),
            events: Vec::new(),
            replay_log: Vec::new(),
            replay_bytes: 0,
            replayable: true,
            needs_reload: false,
            js: None,
            forked_from: None,
        };
        tab.index_dom();
        let began = Instant::now();
        let scripts = Arc::clone(&tab.start.scripts);
        // A page with scripts hears DOMContentLoaded and load once they have all run.
        let event = |done: u8| Script {
            url: url.into(),
            source: format!("__dormerLoad({done})").into(),
            module: false,
        };
        let onload = tab
            .dom
            .find_first_tag("body")
            .and_then(|id| tab.dom.attr(id, "onload"))
            .is_some_and(|code| !code.trim().is_empty());
        let around = (onload || !scripts.is_empty()).then(|| [event(0), event(1)]);
        let (before, after) = (around.iter().map(|a| &a[0]), around.iter().map(|a| &a[1]));
        for script in before.chain(scripts.iter()).chain(after) {
            if began.elapsed() > Duration::from_secs(2) {
                return Err("Script budget exceeded".into());
            }
            let now = tab.clock_ms;
            let out = if script.module {
                tab.js()?.module(&script.url, &script.source, now)
            } else {
                tab.js()?.script(&script.source, now)
            }
            .map_err(|e| format!("{}: {e}", script.url))?;
            tab.next_timer_ms = out.next_timer_ms;
            if tab.apply_js_output(&out)? {
                tab.relayout(scene_id)?;
            }
        }
        Ok(tab)
    }

    fn index_dom(&mut self) {
        self.by_key.clear();
        for n in &self.dom.nodes {
            if self.dom.tag_name(n.id).is_some() {
                self.by_key.entry(self.dom.node_key(n.id)).or_insert(n.id);
            }
        }
    }

    // Static queries and forks need neither a JS heap nor a second layout pass.
    fn js(&mut self) -> Result<&mut dyn JsEngine, String> {
        if self.js.is_none() {
            let mut js = (self.start.make_js)()?;
            js.bind_parser(Box::new(|tag, html| {
                let dom = DomArena::parse_fragment_html(&html, &tag).ok()?;
                Some(json_children(&dom, dom.find_first_tag("html")?).to_string())
            }))?;
            if let Some(root) = self.local_root.clone() {
                let assets = self.assets.clone();
                js.bind_module_loader(Box::new(move |base, name| {
                    assets.borrow_mut().module(&root, base, name)
                }))?;
            }
            self.js = Some(js);
            if let Err(e) = self.seed_js() {
                self.js = None;
                return Err(e);
            }
        }
        Ok(self.js.as_deref_mut().expect("initialized JS"))
    }

    fn seed_js(&mut self) -> Result<(), String> {
        let Some(js) = self.js.as_mut() else {
            return Ok(());
        };
        let mut nodes = Vec::new();
        let boxes: HashMap<_, _> = self
            .latest_frame
            .nodes
            .iter()
            .map(|n| (n.node_key.as_str(), n.box_rect))
            .collect();
        let mut pending = vec![self.dom.doc_id];
        while let Some(id) = pending.pop() {
            pending.extend(self.dom.nodes[id].children.iter().rev());
            let Some(tag) = self.dom.tag_name(id) else {
                continue;
            };
            let key = self.dom.node_key(id);
            let b = boxes.get(key.as_str()).copied().unwrap_or_else(Rect::empty);
            let children: Vec<Value> = self.dom.nodes[id]
                .children
                .iter()
                .filter_map(|&child| match &self.dom.nodes[child].kind {
                    NodeKind::Element { .. } => Some(json!(child)),
                    NodeKind::Text(text) if !matches!(tag, "style" | "script") => Some(json!(text)),
                    _ => None,
                })
                .collect();
            let text_held =
                matches!(tag, "style" | "script") && !self.dom.nodes[id].children.is_empty();
            let mut node = json!({
                "key": key, "domId": id, "parentId": self.dom.nodes[id].parent, "tag": tag, "id": self.dom.attr(id, "id").unwrap_or(""),
                "children":children, "textHeld": text_held, "attrs": self.dom.attrs(id),
                "box": { "x": b.x, "y": b.y, "width": b.w, "height": b.h },
            });
            if tag == "html" {
                node["viewport"] = json!(self.viewport);
                node["modulePreload"] = json!(self.local_root.is_some() && js.supports_modules());
            }
            nodes.push(node);
        }
        // A retained JS callback must not keep replaced DOM arenas alive.
        let weak = Arc::downgrade(&self.dom);
        let texts = weak.clone();
        js.bind_text(Box::new(move |id| Some(texts.upgrade()?.text_content(id))))?;
        js.bind_selector(Box::new(move |selector, pending| {
            let pending = pending.map(|rows| serde_json::from_str(&rows).map(DomArena::from_rows));
            let (dom, first) = match pending {
                Some(dom) => (Arc::new(dom.ok()?), 1),
                None => (weak.upgrade()?, 0),
            };
            let selectors = parse_selector_list(&selector);
            if selectors.0.is_empty() {
                return None;
            }
            Some(
                dom.nodes
                    .iter()
                    .filter(|n| {
                        dom.tag_name(n.id).is_some()
                            && selectors.0.iter().any(|s| matches_selector(&dom, n.id, s))
                    })
                    .map(|n| n.id - first)
                    .collect(),
            )
        }))?;
        js.seed_document(
            &self.url,
            &self.dom.title(),
            &Value::Array(nodes),
            self.clock_ms,
        )
    }

    fn relayout(&mut self, scene_id: &str) -> Result<(), String> {
        self.frame_seq += 1;
        let frame = Arc::new(build_scene_with_transitions(
            LayoutInput {
                dom: &self.dom,
                extra_css: &self.sheets,
                tab_id: &self.tab_id,
                scene_id,
                frame_seq: self.frame_seq,
                clock_ms: self.clock_ms,
                clock_mode: self.clock_mode,
                viewport: self.viewport,
                scroll_x: self.scroll_x,
                scroll_y: self.scroll_y,
            },
            &mut self.transitions,
        ));
        self.prev_frame = Some(std::mem::replace(&mut self.latest_frame, frame));
        self.seed_js()
    }

    fn apply_js_output(&mut self, out: &JsEvalOutput) -> Result<bool, String> {
        for c in &out.console {
            append_bounded(&mut self.console, c.clone());
        }
        if out.ops.is_empty() {
            return Ok(false);
        }
        if out.ops.len() > 4096 {
            return Err("DOM mutation limit exceeded".into());
        }
        let mut orphans = Vec::new();
        for op in &out.ops {
            let kind = op["op"].as_str().unwrap_or("");
            let value = op["value"].as_str().unwrap_or("");
            if kind == "history" {
                if self.local_root.is_none() || !permitted(value, true) {
                    return Err("Same-document history requires the local origin".into());
                }
                self.visible_url = value.to_owned();
                continue;
            }
            // Keys were read before this commit. A node moved by it keeps its ID until the end.
            let Some(&id) = self.by_key.get(op["key"].as_str().unwrap_or("")) else {
                continue;
            };
            let dom = Arc::make_mut(&mut self.dom);
            if dom.tag_name(id).is_none() {
                continue;
            }
            match kind {
                "set_text" => set_children(dom, id, &json!([value]), 0, &mut orphans)?,
                "set_children" => set_children(dom, id, &op["value"], 0, &mut orphans)?,
                "set_style" => dom.set_style_prop(id, op["prop"].as_str().unwrap_or(""), value),
                "remove_attr" => dom.remove_attr(id, op["name"].as_str().unwrap_or("")),
                "set_attr" => dom.set_attr(id, op["name"].as_str().unwrap_or(""), value),
                _ => {}
            }
        }
        let dom = Arc::make_mut(&mut self.dom);
        for id in orphans {
            dom.discard(id);
        }
        dom.check()?;
        if let Some(root) = self.local_root.as_deref() {
            let mut assets = self.assets.borrow_mut();
            assets.images(dom, root, &self.url)?;
            // A link the script added, removed or pointed elsewhere changes the sheets in use.
            if !Assets::sheet_links(dom).eq(self.sheets.iter().map(|sheet| &sheet.0)) {
                self.sheets = assets.styles(dom, root, &self.url)?.into();
            }
        }
        self.index_dom();
        Ok(true)
    }

    // Fork executes exactly the same operations against the original document, without filesystem reads.
    fn apply(&mut self, entry: &ReplayEntry, sid: &str) -> Result<(Value, usize), String> {
        let mut fired = 0;
        let mut tick_end = 0.0;
        if let ReplayEntry::Tick(mode, end) = entry {
            tick_end = *end;
            // Commit timer mutations where they occur. Only the requested sample
            // runs requestAnimationFrame, even across several timer boundaries.
            let start = Instant::now();
            while let Some(due) = self.next_timer_ms.filter(|due| *due <= tick_end) {
                let spent = fired >= 10000 || start.elapsed() > Duration::from_secs(2);
                if spent && *mode == ClockMode::Live && due > self.clock_ms {
                    // A long idle gap is not a page failure. Commit the time reached and skip
                    // the rest. Between two timers, a replay fires exactly the same ones.
                    tick_end = (self.clock_ms + due) / 2.0;
                    break;
                }
                if spent || due < self.clock_ms {
                    return Err("Timer advancement budget exceeded".into());
                }
                let output = self.js()?.tick_timers(due)?;
                if output.timers_fired == 0 {
                    return Err("Timer queue made no progress".into());
                }
                fired += output.timers_fired;
                self.clock_ms = due;
                self.next_timer_ms = output.next_timer_ms;
                if self.apply_js_output(&output)? {
                    self.relayout(sid)?;
                }
            }
        }
        let previous_clock = self.latest_frame.clock_ms;
        let out = match entry {
            ReplayEntry::Eval(code) => self.js()?.eval(code, previous_clock)?,
            ReplayEntry::Event(key, kind, detail) => {
                self.js()?
                    .dispatch_event(key, kind, detail, previous_clock)?
            }
            ReplayEntry::Tick(mode, _) => {
                let out = match self.js.as_mut() {
                    Some(js) => js.tick(tick_end)?,
                    None => scene_js::noop_output(),
                };
                self.clock_mode = *mode;
                self.clock_ms = tick_end;
                self.last_live_tick = Instant::now();
                out
            }
            ReplayEntry::Resize(viewport) => {
                self.viewport = *viewport;
                scene_js::noop_output()
            }
            ReplayEntry::Scroll(x, y) => {
                self.scroll_x = *x;
                self.scroll_y = *y;
                scene_js::noop_output()
            }
        };
        if !matches!(entry, ReplayEntry::Resize(_) | ReplayEntry::Scroll(..)) {
            self.next_timer_ms = out.next_timer_ms;
        }
        let dirty = self.apply_js_output(&out)?;
        if dirty
            || matches!(entry, ReplayEntry::Resize(_) | ReplayEntry::Scroll(..))
            || (matches!(entry, ReplayEntry::Tick(..))
                && self.transitions.is_animating(previous_clock))
        {
            self.relayout(sid)?;
        } else if matches!(entry, ReplayEntry::Tick(..)) {
            self.frame_seq += 1;
            self.prev_frame = Some(Arc::clone(&self.latest_frame));
            let frame = Arc::make_mut(&mut self.latest_frame);
            frame.frame_seq = self.frame_seq;
            frame.scene_id = sid.into();
            frame.clock_ms = self.clock_ms;
            frame.clock_mode = self.clock_mode;
        }
        Ok((out.value, fired + out.timers_fired))
    }

    fn record(&mut self, entry: ReplayEntry, sid: &str) -> Result<(Value, usize), Value> {
        if self.needs_reload {
            return Err(err(
                "reload_required",
                "Reload the tab after a failed scene operation",
            ));
        }
        // Keep the previous commit readable if a DOM patch, asset or JS reseed fails.
        // The VM itself cannot be rolled back, so never run it again in this state.
        let dom = self.dom.clone();
        let frame = self.latest_frame.clone();
        let prev = self.prev_frame.clone();
        let scroll = (self.scroll_x, self.scroll_y);
        let url = self.visible_url.clone();
        let result = self.apply(&entry, sid);
        if result.is_ok() && self.latest_frame.frame_seq != frame.frame_seq {
            self.prev_frame = Some(frame.clone());
        }
        if result.is_err() {
            self.dom = dom;
            self.visible_url = url;
            self.latest_frame = frame;
            self.prev_frame = prev;
            self.frame_seq = self.latest_frame.frame_seq;
            self.viewport = self.latest_frame.viewport;
            self.clock_mode = self.latest_frame.clock_mode;
            self.clock_ms = self.latest_frame.clock_ms;
            (self.scroll_x, self.scroll_y) = scroll;
            self.index_dom();
            self.js = None;
            self.needs_reload = true;
        }
        if self.replayable {
            self.replay_bytes += match &entry {
                ReplayEntry::Eval(code) => code.len(),
                ReplayEntry::Event(key, _, detail) => key.len() + detail.to_string().len(),
                _ => 0,
            };
            // An exception may have changed JS globals. An incomplete log must never produce a fork.
            if result.is_err()
                || self.replay_bytes > MAX_REPLAY_BYTES
                || self.replay_log.len() >= 16384
            {
                self.replayable = false;
                self.replay_log.clear();
            } else {
                self.replay_log.push(match entry {
                    ReplayEntry::Tick(mode, _) => ReplayEntry::Tick(mode, self.clock_ms),
                    entry => entry,
                });
            }
        }
        result.map_err(|e| err("javascript", &e))
    }

    fn status(&self) -> Value {
        let mut out = json!({
            "tabId": self.tab_id,
            "url": self.visible_url,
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
            "reloadRequired": self.needs_reload,
        });
        if let Some(from) = &self.forked_from {
            out.as_object_mut()
                .unwrap()
                .insert("forkedFrom".into(), json!(from));
        }
        out
    }
}

/// Single-owner, forward-only capture. Retain no history in the public frame cache.
pub struct Recording {
    tab: SceneTab,
    start: f64,
    fps: u32,
    index: u32,
}

impl Recording {
    pub fn next_frame(&mut self) -> Result<&SceneFrame, String> {
        if self.index >= 3600 {
            return Err("Recording exceeds 3600 frames".into());
        }
        if self.index > 0 {
            let now = self.start + f64::from(self.index) * 1000.0 / f64::from(self.fps);
            self.tab
                .apply(&ReplayEntry::Tick(ClockMode::Manual, now), "record")?;
        }
        if self.tab.js.as_ref().is_some_and(|js| js.uses_os_random()) {
            return Err("System randomness during deterministic capture".into());
        }
        self.index += 1;
        Ok(&self.tab.latest_frame)
    }
}

struct CachedPng {
    tab_id: String,
    scene_id: String,
    marks: bool,
    width: u32,
    height: u32,
    bytes: Box<[u8]>,
}

pub struct EngineState {
    make_js: JsFactory,
    last_png: Option<CachedPng>,
    tabs: BTreeMap<String, SceneTab>,
    scenes: HashMap<String, Arc<SceneFrame>>,
    scene_order: VecDeque<String>,
    scene_seq: u64,
}

impl Default for EngineState {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineState {
    pub fn new() -> Self {
        Self::with_js(make_engine, 0)
    }

    pub fn with_js(make_js: JsFactory, scene_seq: u64) -> Self {
        Self {
            make_js,
            last_png: None,
            tabs: BTreeMap::new(),
            scenes: HashMap::new(),
            scene_order: VecDeque::new(),
            scene_seq,
        }
    }

    /// Read the committed frame without advancing live time, running script or consuming a handle.
    pub fn current_frame(&self, id: &str) -> Option<&SceneFrame> {
        self.tabs.get(id).map(|tab| tab.latest_frame.as_ref())
    }

    fn next_scene_id(&mut self) -> String {
        self.scene_seq += 1;
        format!("sc_{:06}", self.scene_seq)
    }

    fn remember_scene(&mut self, frame: Arc<SceneFrame>) {
        let id = frame.scene_id.clone();
        self.scenes.insert(id.clone(), frame);
        self.scene_order.retain(|x| x != &id);
        self.scene_order.push_back(id);
        while self.scene_order.len() > MAX_SCENES {
            if let Some(old) = self.scene_order.pop_front() {
                self.scenes.remove(&old);
            }
        }
    }

    // A quiet tab can outlive the shared history window.
    fn frame(&self, id: &str) -> Option<&Arc<SceneFrame>> {
        self.scenes.get(id).or_else(|| {
            self.tabs
                .values()
                .map(|tab| &tab.latest_frame)
                .find(|frame| frame.scene_id == id)
        })
    }

    fn forget_tab_frames(&mut self, id: &str) {
        scene_gpu::discard_surfaces(id);
        self.scenes.retain(|_, f| f.tab_id != id);
        if self.last_png.as_ref().is_some_and(|p| p.tab_id == id) {
            self.last_png = None;
        }
        self.scene_order.retain(|s| self.scenes.contains_key(s));
    }

    pub fn call(&mut self, name: &str, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        if id.is_empty() || id.len() > 128 {
            return err("invalid_arguments", "Invalid tabId");
        }
        if !matches!(
            name,
            "preview_open"
                | "preview_close"
                | "scene_can_open"
                | "scene_has_tab"
                | "scene_diff"
                | "clock_step"
                | "preview_navigate"
                | "preview_back"
                | "preview_forward"
                | "preview_reload"
        ) && args.get("sceneId").is_none()
        {
            if let Some(tab) = self
                .tabs
                .get(id)
                .filter(|t| t.clock_mode == ClockMode::Live && !t.needs_reload)
            {
                let now = tab.clock_ms + tab.last_live_tick.elapsed().as_secs_f64() * 1000.0;
                if let Err(e) = self.mutate(id, ReplayEntry::Tick(ClockMode::Live, now)) {
                    return e;
                }
            }
        }
        match name {
            "scene_can_open" => self.can_open(args),
            "scene_has_tab" => {
                json!({ "present": self.tabs.contains_key(id), "count": self.tabs.len() })
            }
            "preview_open" => self.open(args),
            "preview_status" => self.with_tab(args, |t| Ok(t.status())),
            "preview_close" => {
                if self.tabs.remove(id).is_none() {
                    return err("unknown_tab", "Unknown tab");
                }
                self.forget_tab_frames(id);
                if self.tabs.is_empty() {
                    scene_gpu::shutdown();
                }
                json!({ "closed": id })
            }
            "preview_resize" => self.resize(args),
            "preview_navigate" | "preview_back" | "preview_forward" | "preview_reload" => {
                self.navigate(name, args)
            }
            "preview_evaluate" => {
                let Some(expr) = args.get("expression").and_then(Value::as_str) else {
                    return err("invalid_arguments", "Expected expression");
                };
                if expr.len() > MAX_REPLAY_BYTES {
                    return err("invalid_arguments", "Expression exceeds 4 MiB");
                }
                match self.mutate(id, ReplayEntry::Eval(expr.into())) {
                    Ok((value, _)) => json!({"value":value}),
                    Err(e) => e,
                }
            }
            "preview_act" => self.act(args),
            "preview_snapshot" => self.snapshot(args),
            "preview_capture" => self.capture(args),
            "preview_trace" => self.trace(args),
            "preview_events" => self.with_tab(args, |t| {
                Ok(json!({ "events": std::mem::take(&mut t.events) }))
            }),
            "preview_wait_for" => self.wait_for(args),
            "scene_query" => self.scene_query(args),
            "scene_diff" => self.scene_diff(args),
            "scene_audit" => self.scene_audit(args),
            "tab_fork" => self.tab_fork(args),
            "clock_step" => self.clock_step(args),
            "scene_render" => self.scene_render(args),
            _ => err(
                "unsupported_operation",
                &format!("{name} requires backend='wk'"),
            ),
        }
    }

    fn mutate(&mut self, id: &str, entry: ReplayEntry) -> Result<(Value, usize), Value> {
        let sid = self.next_scene_id();
        let tab = self
            .tabs
            .get_mut(id)
            .ok_or_else(|| err("unknown_tab", "Unknown tab"))?;
        let out = tab.record(entry, &sid)?;
        if tab.latest_frame.scene_id == sid {
            let frame = Arc::clone(&tab.latest_frame);
            self.remember_scene(frame);
        }
        Ok(out)
    }

    fn with_tab<F>(&mut self, args: &Value, f: F) -> Value
    where
        F: FnOnce(&mut SceneTab) -> Result<Value, Value>,
    {
        let id = args
            .get("tabId")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let Some(tab) = self.tabs.get_mut(id) else {
            return err("unknown_tab", "Unknown tab");
        };
        match f(tab) {
            Ok(v) | Err(v) => v,
        }
    }

    fn can_open(&self, args: &Value) -> Value {
        let url = args.get("url").and_then(Value::as_str).unwrap_or("");
        let root = args.get("root").and_then(Value::as_str);
        let detail = if url.starts_with("http://") || url.starts_with("https://") {
            "network_requires_wk"
        } else if !(permitted(url, root.is_some())
            && root.is_none_or(|path| Path::new(path).is_absolute()))
            || (url == "about:blank" && args["lockOrigin"] == true)
        {
            return json!({"ok":false, "reason":"invalid_arguments", "detail":"Expected about:blank or kit://app/ with an absolute root"});
        } else if args.get("profile").is_some() {
            "persistent_profile_requires_wk"
        } else if args["open"] == true {
            "visible_window_requires_wk"
        } else if args["popups"] == true
            || args.get("downloadDirectory").is_some()
            || args.get("uploadRoot").is_some()
            || args["blockAssets"] == true
            || args["safari"] == true
        {
            "wk_host_feature_requested"
        } else {
            return json!({"ok":true});
        };
        json!({"ok":false, "reason":"unsupported_feature", "detail":detail})
    }

    fn open(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        if self.tabs.contains_key(id) || self.tabs.len() >= MAX_TABS {
            return err("operation_failed", "Duplicate tab or tab limit reached");
        }
        let check = self.can_open(args);
        if check["ok"] != true {
            return err(
                check["reason"].as_str().unwrap_or("unsupported_feature"),
                check["detail"]
                    .as_str()
                    .unwrap_or("Unsupported URL or option"),
            );
        }
        let Some(viewport) = viewport(args) else {
            return err("invalid_arguments", "Viewport must be in 1..4096");
        };
        let url = args["url"].as_str().unwrap_or("");
        let root = match args
            .get("root")
            .and_then(Value::as_str)
            .map(open_root)
            .transpose()
        {
            Ok(root) => root.map(Arc::new),
            Err(e) => return err("navigation_failed", &e),
        };
        let mode = if args["clock"] == "manual" {
            ClockMode::Manual
        } else {
            ClockMode::Live
        };
        let now = if mode == ClockMode::Manual {
            0.0
        } else {
            wall_ms()
        };
        self.load(
            id,
            url,
            root,
            viewport,
            mode,
            now,
            None,
            args["backend"] == "auto",
        )
    }

    fn resize(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        let Some(vp) = viewport(args) else {
            return err("invalid_arguments", "Viewport must be in 1..4096");
        };
        match self.mutate(id, ReplayEntry::Resize(vp)) {
            Ok(_) => self.tabs[id].status(),
            Err(e) => e,
        }
    }

    fn navigate(&mut self, op: &str, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        let Some(t) = self.tabs.get(id) else {
            return err("unknown_tab", "Unknown tab");
        };
        let mut idx = t.history_idx;
        let url = match op {
            "preview_back" if idx == 0 => {
                return err("operation_failed", "No previous history entry")
            }
            "preview_back" => {
                idx -= 1;
                t.history[idx].clone()
            }
            "preview_forward" if idx + 1 >= t.history.len() => {
                return err("operation_failed", "No forward history entry")
            }
            "preview_forward" => {
                idx += 1;
                t.history[idx].clone()
            }
            "preview_reload" => t.url.clone(),
            _ => args["url"].as_str().unwrap_or("").to_owned(),
        };
        let root = t.local_root.clone();
        if !permitted(&url, root.is_some()) {
            return err(
                "policy",
                "Scene navigation is restricted to the current local origin",
            );
        }
        let history_idx = if op == "preview_navigate" {
            None
        } else {
            Some(idx)
        };
        self.load(
            id,
            &url,
            root,
            t.viewport,
            t.clock_mode,
            t.clock_ms,
            history_idx,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load(
        &mut self,
        id: &str,
        url: &str,
        root: Option<Arc<File>>,
        viewport: Viewport,
        mode: ClockMode,
        clock_ms: f64,
        history_idx: Option<usize>,
        auto: bool,
    ) -> Value {
        let html = match load_document(url, root.as_deref()) {
            Ok(html) => html,
            Err(e) => return err("navigation_failed", &e),
        };
        let mut dom = match DomArena::try_parse_html(&html) {
            Ok(dom) => dom,
            Err(e) => return err("navigation_failed", e),
        };
        if let Some(api) = detect_unsupported_api(&dom) {
            if auto {
                return json!({"fallback":true, "reason":"missing_api", "detail":api, "origin":"kit://app"});
            }
            return err(
                "unsupported_feature",
                &format!("{api} requires backend='wk'"),
            );
        }
        let mut assets = Assets::default();
        let resources = (|| -> Result<_, String> {
            let scripts = assets.scripts(&dom, root.as_deref(), url)?;
            let sheets = if let Some(root) = root.as_deref() {
                assets.images(&mut dom, root, url)?;
                assets.styles(&mut dom, root, url)?
            } else {
                Vec::new()
            };
            Ok((scripts, sheets))
        })();
        let (scripts, sheets) = match resources {
            Ok(v) => v,
            Err(e) if auto => {
                return json!({"fallback":true,"reason":"unsupported_feature","detail":e})
            }
            Err(e) => return err("navigation_failed", &e),
        };
        let sid = self.next_scene_id();
        let mut transitions = TransitionState::default();
        let frame = build_scene_with_transitions(
            LayoutInput {
                dom: &dom,
                extra_css: &sheets,
                tab_id: id,
                scene_id: &sid,
                frame_seq: 1,
                clock_ms,
                clock_mode: mode,
                viewport,
                scroll_x: 0.0,
                scroll_y: 0.0,
            },
            &mut transitions,
        );
        let start = DocumentStart {
            make_js: self.make_js,
            scripts: scripts.into(),
            sheets: sheets.into(),
            dom: Arc::new(dom),
            frame: Arc::new(frame),
            transitions,
        };
        let mut tab = match SceneTab::new(id, url, root, start, assets, &sid) {
            Ok(tab) => tab,
            Err(e) => return err("javascript", &e),
        };
        // Commit navigation and history only after parse, initial layout and inline scripts succeed.
        if let Some(old) = self.tabs.remove(id) {
            // Old frames can pin decoded documents far beyond the asset budget.
            self.forget_tab_frames(id);
            tab.history = old.history;
            tab.network = old.network;
            tab.events = old.events;
            tab.forked_from = old.forked_from;
            if let Some(idx) = history_idx {
                tab.history_idx = idx;
            } else {
                tab.history.truncate(old.history_idx + 1);
                if tab.history.len() >= 128 {
                    tab.history.remove(0);
                }
                tab.history.push(url.to_owned());
                tab.history_idx = tab.history.len() - 1;
            }
        }
        if tab.local_root.is_some() {
            append_bounded(
                &mut tab.network,
                json!({"url":url,"status":200,"type":"navigation","bytes":html.len()}),
            );
        }
        let status = tab.status();
        append_bounded(
            &mut tab.events,
            json!({"type":"navigation.finished","tabId":id,"v":2,"data":status}),
        );
        self.remember_scene(Arc::clone(&tab.latest_frame));
        self.tabs.insert(id.to_owned(), tab);
        status
    }

    fn act(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        let action = args["action"].as_str().unwrap_or("");
        let Some(tab) = self.tabs.get(id) else {
            return err("unknown_tab", "Unknown tab");
        };
        if args["native"] == true {
            return err(
                "unsupported_operation",
                "Native events require backend='wk'",
            );
        }
        let entry = if action == "scroll" {
            let x = (tab.scroll_x + args["deltaX"].as_f64().unwrap_or(0.0) as f32).max(0.0);
            let y = (tab.scroll_y + args["deltaY"].as_f64().unwrap_or(0.0) as f32).max(0.0);
            if !x.is_finite() || !y.is_finite() {
                return err("invalid_arguments", "Invalid scroll distance");
            }
            ReplayEntry::Scroll(x, y)
        } else {
            let Some(key) = resolve_target_key(&tab.dom, &tab.latest_frame, args) else {
                return err("operation_failed", "Missing or stale target");
            };
            let Some(node) = tab.latest_frame.nodes.iter().find(|n| n.node_key == key) else {
                return err("operation_failed", "Missing or stale target");
            };
            if node.disabled || !node.pointer_events {
                return err(
                    "operation_failed",
                    "Target is disabled or ignores pointer events",
                );
            }
            if node.box_rect.intersection(&node.clip).is_none() {
                return err("operation_failed", "Clipped target");
            }
            if let Some(blocker) = args
                .get("locator")
                .and_then(|_| tab.latest_frame.interaction_blocker(node.id))
            {
                return err(
                    "occluded_target",
                    &format!("Target {key} is occluded by node {blocker}"),
                );
            }
            let Some(&did) = tab.by_key.get(&key) else {
                return err("operation_failed", "Stale target");
            };
            let kind = match action {
                "click" => "click",
                "double_click" => "dblclick",
                "right_click" => "contextmenu",
                "hover" => "mousemove",
                "type" => "input",
                _ => {
                    return err(
                        "unsupported_operation",
                        &format!("Action {action} requires backend='wk'"),
                    )
                }
            };
            let mut detail = json!({"isTrusted":false});
            if action == "type" {
                if !matches!(node.tag.as_str(), "input" | "textarea")
                    || tab.dom.attr(did, "readonly").is_some()
                    || tab
                        .dom
                        .attr(did, "type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("file"))
                {
                    return err("operation_failed", "Expected editable target");
                }
                let Some(text) = args["text"].as_str() else {
                    return err("invalid_arguments", "Missing text");
                };
                let mut value = if args["clear"] == true {
                    String::new()
                } else if node.tag == "textarea" {
                    tab.dom.text_content(did)
                } else {
                    tab.dom.attr(did, "value").unwrap_or("").to_owned()
                };
                value.push_str(text);
                detail["value"] = Value::String(value);
                detail["data"] = json!(text);
            }
            ReplayEntry::Event(key, kind, detail)
        };
        match self.mutate(id, entry) {
            Ok(_) => json!({"value":true,"dispatch":"scene"}),
            Err(e) => e,
        }
    }

    fn snapshot(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(|v| v.as_str())
            .unwrap_or("default")
            .to_string();
        let Some(tab) = self.tabs.get(&id) else {
            return err("unknown_tab", "Unknown tab");
        };
        let frame = Arc::clone(&tab.latest_frame);
        let mut out = tab.status();
        let map = out.as_object_mut().unwrap();
        let body_id = tab.dom.find_first_tag("body").unwrap_or(tab.dom.doc_id);
        map.insert(
            "dom".into(),
            json!(tab
                .dom
                .serialize_html(tab.dom.doc_id)
                .chars()
                .take(64000)
                .collect::<String>()),
        );
        map.insert(
            "visibleText".into(),
            json!(tab
                .dom
                .visible_text(body_id)
                .chars()
                .take(20000)
                .collect::<String>()),
        );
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
        if args
            .get("includeImage")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || args.get("marks").and_then(|v| v.as_bool()).unwrap_or(false)
            || args.get("output").is_some()
        {
            if let Some(obj) = self.render_frame_value(&frame, args).as_object() {
                for (k, v) in obj {
                    map.insert(k.clone(), v.clone());
                }
            }
        }
        out
    }

    fn capture(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let Some(tab) = self.tabs.get(id) else {
            return err("unknown_tab", "Unknown tab");
        };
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

    fn wait_for(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let cond = args["condition"].as_str().unwrap_or("");
        let value = args["value"].as_str().unwrap_or("");
        if !matches!(cond, "text" | "url" | "selector" | "network_idle")
            || (cond != "network_idle" && value.is_empty())
        {
            return err("invalid_arguments", "Expected condition and value");
        }
        let timeout = args["timeoutMs"].as_u64().unwrap_or(15000).min(60000);
        let deadline = Instant::now() + Duration::from_millis(timeout);
        loop {
            let Some(tab) = self.tabs.get(id) else {
                return err("unknown_tab", "Unknown tab");
            };
            let ok = match cond {
                "url" => tab.visible_url.contains(value),
                "text" => tab.dom.visible_text(tab.dom.doc_id).contains(value),
                "selector" => find_dom_node_by_selector(&tab.dom, value).is_some(),
                _ => true,
            };
            if ok {
                return json!({"value":true});
            }
            if tab.clock_mode == ClockMode::Manual {
                return err(
                    "timeout",
                    "Condition not satisfied at manual time. Use clock_step first.",
                );
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return json!({"code":"timeout","error":"Condition not satisfied","clockMode":"live"});
            }
            std::thread::sleep(remaining.min(Duration::from_millis(16)));
            let now = tab.clock_ms + tab.last_live_tick.elapsed().as_secs_f64() * 1000.0;
            if let Err(e) = self.mutate(id, ReplayEntry::Tick(ClockMode::Live, now)) {
                return e;
            }
        }
    }

    fn scene_query(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let Some(tab) = self.tabs.get(id) else {
            return err("unknown_tab", "Unknown tab");
        };
        let frame = Arc::clone(&tab.latest_frame);
        let role_f = args.get("role").and_then(|v| v.as_str());
        let text_f = args.get("text").and_then(|v| v.as_str());
        let sel_f = args
            .get("selector")
            .and_then(Value::as_str)
            .map(parse_selector_list);
        if sel_f.as_ref().is_some_and(|s| s.0.is_empty()) {
            return err("invalid_arguments", "Unsupported selector");
        }
        let interactive_only = args
            .get("interactiveOnly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let max_nodes = args.get("maxNodes").and_then(|v| v.as_u64()).unwrap_or(500) as usize;
        let rect_f = args.get("rect").and_then(|r| {
            Some(Rect {
                x: r.get("x")?.as_f64()? as f32,
                y: r.get("y")?.as_f64()? as f32,
                w: r.get("w")?.as_f64()? as f32,
                h: r.get("h")?.as_f64()? as f32,
            })
        });
        let matched: Vec<_> = frame
            .nodes
            .iter()
            .filter(|n| !interactive_only || n.interactive)
            .filter(|n| role_f.map(|r| n.role == r).unwrap_or(true))
            .filter(|n| text_f.map(|t| n.name.contains(t)).unwrap_or(true))
            .filter(|n| {
                sel_f.as_ref().is_none_or(|selectors| {
                    tab.by_key.get(&n.node_key).is_some_and(|id| {
                        selectors
                            .0
                            .iter()
                            .any(|s| matches_selector(&tab.dom, *id, s))
                    })
                })
            })
            .filter(|n| {
                rect_f
                    .map(|rf| n.box_rect.intersection(&rf).is_some())
                    .unwrap_or(true)
            })
            .take(max_nodes)
            .collect();
        frame.to_wire_json(&matched)
    }

    fn scene_diff(&mut self, args: &Value) -> Value {
        let from_id = args
            .get("fromSceneId")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let to_id = args.get("toSceneId").and_then(|v| v.as_str()).unwrap_or("");
        let include_pixels = args
            .get("includePixels")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let threshold = args
            .get("threshold")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.01) as f32;
        let Some(a) = self.frame(from_id) else {
            return err("unknown_scene", "Unknown fromSceneId");
        };
        let Some(b) = self.frame(to_id) else {
            return err("unknown_scene", "Unknown toSceneId");
        };
        let pixel_ratio = if include_pixels {
            let ba = match render_rgba(&a.display_list, &[]) {
                Ok(f) => f,
                Err(e) => return err("operation_failed", &e),
            };
            let bb = match render_rgba(&b.display_list, &[]) {
                Ok(f) => f,
                Err(e) => return err("operation_failed", &e),
            };
            Some(pixel_diff_ratio(&ba, &bb, threshold))
        } else {
            None
        };
        serde_json::to_value(diff_frames(a, b, pixel_ratio))
            .unwrap_or_else(|_| err("operation_failed", "Failed to serialize diff"))
    }

    fn scene_audit(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let Some(tab) = self.tabs.get(id) else {
            return err("unknown_tab", "Unknown tab");
        };
        let checks: Vec<String> = args
            .get("checks")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let min_apca = args.get("minApca").and_then(|v| v.as_f64()).unwrap_or(45.0) as f32;
        let min_wcag = args.get("minWcag").and_then(|v| v.as_f64()).unwrap_or(4.5) as f32;
        let min_hit = args
            .get("minHitPx")
            .and_then(|v| v.as_f64())
            .unwrap_or(24.0) as f32;
        serde_json::to_value(audit_frame(
            &tab.latest_frame,
            tab.prev_frame.as_deref(),
            &checks,
            min_apca,
            min_wcag,
            min_hit,
        ))
        .unwrap_or_else(|_| err("operation_failed", "Failed to serialize audit"))
    }

    fn tab_fork(&mut self, args: &Value) -> Value {
        let src_id = args
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        let id = args["newTabId"].as_str().unwrap_or("");
        if id.is_empty()
            || id.len() > 128
            || self.tabs.contains_key(id)
            || self.tabs.len() >= MAX_TABS
        {
            return err("invalid_arguments", "Invalid or duplicate newTabId");
        }
        if args.get("cloneJsMode").is_some_and(|m| m != "replay") {
            return err(
                "unsupported_feature",
                "Only cloneJsMode='replay' is supported",
            );
        }
        let sid = self.next_scene_id();
        let fork = match self.replay(src_id, id, &sid) {
            Ok(tab) => tab,
            Err(e) => return e,
        };
        let mut status = fork.status();
        status["sceneId"] = json!(sid);
        status["cloneJsMode"] = json!("replay");
        self.remember_scene(Arc::clone(&fork.latest_frame));
        self.tabs.insert(id.to_owned(), fork);
        status
    }

    fn replay(&self, src_id: &str, id: &str, sid: &str) -> Result<SceneTab, Value> {
        let Some(src) = self.tabs.get(src_id) else {
            return Err(err("unknown_tab", "Unknown tab"));
        };
        if src.js.as_ref().is_some_and(|js| js.uses_os_random()) {
            return Err(err("replay_failed", "System randomness cannot be replayed"));
        }
        if !src.replayable {
            return Err(err(
                "replay_failed",
                "Source has a failed operation or exhausted its replay budget",
            ));
        }
        let mut snapshot = src.assets.borrow().clone();
        snapshot.replaying = true;
        let mut fork = match SceneTab::new(
            id,
            &src.url,
            src.local_root.clone(),
            src.start.clone(),
            snapshot,
            sid,
        ) {
            Ok(tab) => tab,
            Err(e) => return Err(err("replay_failed", &e)),
        };
        let started = Instant::now();
        for entry in &src.replay_log {
            if started.elapsed() > Duration::from_secs(3) {
                return Err(err("timeout", "Replay budget exceeded"));
            }
            if let Err(e) = fork.apply(entry, sid) {
                return Err(err("replay_failed", &e));
            }
        }
        if fork.latest_frame.content_hash != src.latest_frame.content_hash
            || fork.visible_url != src.visible_url
            || fork.frame_seq != src.frame_seq
        {
            return Err(err("replay_failed", "Replay diverged from source frame"));
        }
        if !Arc::ptr_eq(&fork.dom, &src.dom) {
            fork.dom = Arc::clone(&src.dom);
            if let Err(e) = fork.seed_js() {
                return Err(err("replay_failed", &e));
            }
        }
        fork.assets.borrow_mut().replaying = false;
        fork.history = src.history.clone();
        fork.history_idx = src.history_idx;
        fork.prev_frame = src.prev_frame.clone();
        fork.console = src.console.clone();
        fork.network = src.network.clone();
        fork.replay_log = src.replay_log.clone();
        fork.replay_bytes = src.replay_bytes;
        fork.forked_from = Some(src_id.to_owned());
        fork.last_live_tick = Instant::now();
        Ok(fork)
    }

    pub fn recording(&self, id: &str, fps: u32) -> Result<Recording, String> {
        if !(1..=120).contains(&fps)
            || self
                .tabs
                .get(id)
                .is_none_or(|t| t.clock_mode != ClockMode::Manual)
        {
            return Err("Recording requires an open manual Scene tab and 1..120 fps".into());
        }
        let mut tab = self
            .replay(id, id, "record")
            .map_err(|v| v["error"].as_str().unwrap_or("Replay failed").to_owned())?;
        tab.assets.borrow_mut().replaying = true;
        tab.replay_log.clear();
        Ok(Recording {
            start: tab.clock_ms,
            tab,
            fps,
            index: 0,
        })
    }

    fn clock_step(&mut self, args: &Value) -> Value {
        let id = args
            .get("tabId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        let mode = match args["mode"].as_str() {
            Some("manual") => ClockMode::Manual,
            Some("live") => ClockMode::Live,
            _ => return err("invalid_arguments", "Invalid clock mode"),
        };
        let frames = args.get("frames").map_or(Some(0), Value::as_u64);
        let delta = args.get("deltaMs").map_or(Some(0.0), Value::as_f64);
        let (Some(frames), Some(delta)) = (frames, delta) else {
            return err("invalid_arguments", "Invalid step");
        };
        if frames > 3600
            || !(0.0..=600000.0).contains(&delta)
            || (args.get("frames").is_some() && args.get("deltaMs").is_some())
            || (mode == ClockMode::Live
                && (args.get("frames").is_some() || args.get("deltaMs").is_some()))
        {
            return err(
                "invalid_arguments",
                "Choose frames or deltaMs in manual mode",
            );
        }
        let Some(tab) = self.tabs.get(id) else {
            return err("unknown_tab", "Unknown tab");
        };
        let start = tab.clock_ms;
        let began = Instant::now();
        let mut timers_fired = 0;
        for step in 1..=frames.max(1) {
            if began.elapsed() > Duration::from_secs(3) {
                // Earlier frames are committed. Report where the step stopped so it can resume.
                let tab = &self.tabs[id];
                let mut out = err("timeout", "Clock step budget exceeded");
                out["clockMs"] = json!(tab.clock_ms);
                out["frameSeq"] = json!(tab.frame_seq);
                out["completedFrames"] = json!(step - 1);
                return out;
            }
            let now = start
                + if frames > 0 {
                    step as f64 * 1000.0 / 60.0
                } else {
                    delta
                };
            match self.mutate(id, ReplayEntry::Tick(mode, now)) {
                Ok((_, fired)) => timers_fired += fired,
                Err(e) => return e,
            }
        }
        let tab = &self.tabs[id];
        json!({
            "tabId": tab.tab_id, "clockMode": tab.clock_mode, "clockMs": tab.clock_ms,
            "frameSeq": tab.frame_seq, "sceneId": tab.latest_frame.scene_id,
            "timersFired": timers_fired, "capability": "scene",
        })
    }

    fn scene_render(&mut self, args: &Value) -> Value {
        let frame = if let Some(scene_id) = args.get("sceneId").and_then(|v| v.as_str()) {
            let Some(cached) = self.frame(scene_id) else {
                return err("unknown_scene", "Unknown sceneId");
            };
            if args
                .get("tabId")
                .and_then(Value::as_str)
                .is_some_and(|id| id != cached.tab_id)
            {
                return err("unknown_scene", "Scene does not belong to this tab");
            }
            Arc::clone(cached)
        } else {
            let id = args
                .get("tabId")
                .and_then(|v| v.as_str())
                .unwrap_or("default");
            let Some(tab) = self.tabs.get(id) else {
                return err("unknown_tab", "Unknown tab");
            };
            Arc::clone(&tab.latest_frame)
        };
        self.render_frame_value(&frame, args)
    }

    fn render_frame_value(&mut self, frame: &Arc<SceneFrame>, args: &Value) -> Value {
        let marks_on = args.get("marks").and_then(|v| v.as_bool()).unwrap_or(false);
        let mark_nodes = if marks_on {
            frame.nodes.as_slice()
        } else {
            &[]
        };
        if args.get("format").and_then(|v| v.as_str()).unwrap_or("png") == "iosurface" {
            return match render_tab_iosurface(&frame.tab_id, &frame.display_list, mark_nodes) {
                Ok((id, w, h)) => json!({
                    "capability": "scene", "tabId": frame.tab_id, "sceneId": frame.scene_id,
                    "iosurfaceId": id, "width": w, "height": h, "format": "bgra32",
                }),
                Err(e) => err("operation_failed", &e),
            };
        }
        let png = match self
            .last_png
            .take()
            .filter(|p| p.scene_id == frame.scene_id && p.marks == marks_on)
        {
            Some(cached) => cached,
            None => {
                let fb = match render_rgba(&frame.display_list, mark_nodes) {
                    Ok(b) => b,
                    Err(e) => return err("operation_failed", &e),
                };
                let bytes = match encode_png(&fb) {
                    Ok(p) => p,
                    Err(e) => return err("operation_failed", &e),
                };
                CachedPng {
                    scene_id: frame.scene_id.clone(),
                    tab_id: frame.tab_id.clone(),
                    marks: marks_on,
                    width: fb.width,
                    height: fb.height,
                    bytes: bytes.into_boxed_slice(),
                }
            }
        };
        let result = png.deliver(args);
        if png.bytes.len() <= MAX_CACHED_PNG {
            self.last_png = Some(png);
        }
        result
    }
}

impl CachedPng {
    fn deliver(&self, args: &Value) -> Value {
        if let Some(out_path) = args.get("output").and_then(|v| v.as_str()) {
            if !Path::new(out_path).is_absolute() {
                return err("invalid_arguments", "Expected new absolute output path");
            }
            let mut output = match std::fs::File::create_new(out_path) {
                Ok(file) => file,
                Err(e) => return err("operation_failed", &e.to_string()),
            };
            if let Err(e) = output.write_all(&self.bytes) {
                return err("operation_failed", &e.to_string());
            }
            return json!({
                "capability": "scene", "tabId": self.tab_id, "sceneId": self.scene_id,
                "text": self.tab_id, "screenshotPath": out_path, "width": self.width, "height": self.height,
            });
        }
        if self.bytes.len() > MAX_INLINE_PNG {
            return err(
                "operation_failed",
                "PNG exceeds inline limit, supply output",
            );
        }
        json!({
            "capability": "scene", "tabId": self.tab_id, "sceneId": self.scene_id, "text": self.tab_id,
            "screenshot": { "data": B64.encode(&self.bytes), "mimeType": "image/png", "width": self.width, "height": self.height }
        })
    }
}

fn err(code: &str, message: &str) -> Value {
    json!({ "error": message, "code": code })
}

fn wall_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn detect_unsupported_api(dom: &DomArena) -> Option<&'static str> {
    for node in &dom.nodes {
        let Some(tag) = dom.tag_name(node.id) else {
            continue;
        };
        match tag {
            "iframe" => return Some("iframe"),
            "video" | "audio" => return Some("HTMLMediaElement"),
            "canvas" => return Some("HTMLCanvasElement"),
            "script" => {
                let code = dom.text_content(node.id);
                for (needle, name) in [
                    ("attachShadow", "ShadowDOM"),
                    ("WebGL", "WebGL"),
                    ("RTCPeerConnection", "WebRTC"),
                    ("webkit.messageHandlers", "WebKit IPC"),
                ] {
                    if code.contains(needle) {
                        return Some(name);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn append_bounded(log: &mut Vec<Value>, value: Value) {
    if log.len() >= 200 {
        log.remove(0);
    }
    log.push(value);
}

fn viewport(args: &Value) -> Option<Viewport> {
    let width = args.get("width").map_or(Some(1024), Value::as_u64)?;
    let height = args.get("height").map_or(Some(768), Value::as_u64)?;
    if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
        return None;
    }
    Some(Viewport {
        width: width as f32,
        height: height as f32,
        dpr: 2.0,
    })
}

fn permitted(url: &str, local: bool) -> bool {
    if local {
        url.starts_with("kit://app/") && url.len() <= 8192
    } else {
        url == "about:blank"
    }
}

fn load_document(url: &str, root: Option<&File>) -> Result<String, String> {
    if !permitted(url, root.is_some()) {
        return Err("Scene requires a local document".into());
    }
    let Some(root) = root else {
        return Ok("<!doctype html><html><head></head><body></body></html>".into());
    };
    let rel = url
        .strip_prefix("kit://app/")
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let path = if rel.is_empty() { "index.html" } else { rel };
    let bytes = assets::read_file(root, path)?;
    String::from_utf8(bytes).map_err(|_| "Expected UTF-8 HTML".into())
}

fn open_root(root: &str) -> Result<File, String> {
    if !Path::new(root).is_absolute() {
        return Err("Expected an absolute root".into());
    }
    // macOS exposes these system temporary directories through fixed aliases.
    #[cfg(target_os = "macos")]
    let root = if root.starts_with("/tmp/") || root.starts_with("/var/") {
        &format!("/private{root}")
    } else {
        root
    };
    // The worker may read its granted directory but cannot open each ancestor.
    // O_NOFOLLOW_ANY checks the entire path atomically on macOS.
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if root.split('/').any(|p| matches!(p, "." | "..")) {
            return Err("Invalid root path segment".into());
        }
        File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_DIRECTORY)
            .open(root)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    open_beneath(File::open("/").map_err(|e| e.to_string())?, root, true)
}

#[cfg(unix)]
fn open_beneath(mut file: File, path: &str, directory: bool) -> Result<File, String> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    let mut parts = path.split('/').filter(|s| !s.is_empty()).peekable();
    while let Some(part) = parts.next() {
        if part == "."
            || part == ".."
            || (!directory && (part.contains('\\') || part.contains('%')))
        {
            return Err("Invalid asset path segment".into());
        }
        let part = CString::new(part).map_err(|_| "Invalid asset path segment")?;
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        if directory || parts.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // Each path component is resolved from the already-open parent, never by pathname again.
        let fd = unsafe { libc::openat(file.as_raw_fd(), part.as_ptr(), flags) };
        if fd < 0 {
            return Err("Asset not found or symlink rejected".into());
        }
        // openat returns a fresh descriptor owned by this File from here on.
        file = unsafe { File::from_raw_fd(fd) };
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_beneath(_: File, _: &str, _: bool) -> Result<File, String> {
    Err("Rooted assets require Unix descriptor-based traversal".into())
}

fn find_dom_node_by_selector(dom: &DomArena, selector: &str) -> Option<usize> {
    let selectors = parse_selector_list(selector);
    let mut pending = vec![dom.doc_id];
    while let Some(id) = pending.pop() {
        if dom.tag_name(id).is_some() && selectors.0.iter().any(|s| matches_selector(dom, id, s)) {
            return Some(id);
        }
        pending.extend(dom.nodes[id].children.iter().rev());
    }
    None
}

fn resolve_target_key(dom: &DomArena, frame: &SceneFrame, args: &Value) -> Option<String> {
    if let Some(loc) = args.get("locator").and_then(|v| v.as_str()) {
        if let Some(k) = loc
            .strip_prefix("scene-node=")
            .or_else(|| loc.strip_prefix("aria-ref="))
        {
            return Some(k.to_string());
        }
        return find_dom_node_by_selector(dom, loc).map(|did| dom.node_key(did));
    }
    if let (Some(x), Some(y)) = (
        args.get("x").and_then(|v| v.as_f64()),
        args.get("y").and_then(|v| v.as_f64()),
    ) {
        return frame
            .hit_test(x as f32, y as f32)
            .map(|n| n.node_key.clone());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_mutations_start_transitions_at_the_scheduled_time() {
        for steps in [vec![100], vec![50, 50]] {
            let mut e = EngineState::new();
            e.call(
                "preview_open",
                &json!({"url":"about:blank","clock":"manual"}),
            );
            e.call("preview_evaluate",&json!({"expression":r#"document.body.innerHTML='<div id=x style="height:20px;width:20px;transition:width 100ms linear"></div>'"#}));
            e.call("preview_evaluate",&json!({"expression":"globalThis.ticks=0; requestAnimationFrame(()=>ticks++); setTimeout(()=>document.getElementById('x').style.width='120px',50)"}));
            for step in steps {
                let r = e.call("clock_step", &json!({"mode":"manual","deltaMs":step}));
                assert!(r["error"].is_null(), "{r}");
            }
            let q = e.call("scene_query", &json!({"selector":"#x"}));
            assert_eq!(q["nodes"][0]["box"]["w"].as_f64(), Some(70.0));
            assert_eq!(
                e.call("preview_evaluate", &json!({"expression":"ticks"}))["value"],
                1
            );
            assert_eq!(
                e.call("tab_fork", &json!({"newTabId":"branch"}))["forkedFrom"],
                "default"
            );
        }
    }

    #[test]
    fn os_randomness_disables_forks_and_recording_until_reload() {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        let result = e.call(
            "preview_evaluate",
            &json!({"expression":"crypto.getRandomValues(new Uint8Array(4)).length"}),
        );
        assert_eq!(result["value"], 4, "{result}");
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"child"}))["code"],
            "replay_failed"
        );
        assert!(e.recording("default", 30).is_err());
        e.call("preview_reload", &json!({}));
        assert!(e.recording("default", 30).is_ok());
    }

    #[test]
    fn recording_does_not_mutate_or_evict_the_source() {
        let mut engine = EngineState::new();
        engine.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        engine.call("preview_evaluate",&json!({"expression":"setInterval(()=>document.body.textContent=String(Date.now()),10)"}));
        let before = engine.call("scene_query", &json!({}));
        let mut capture = engine.recording("default", 30).unwrap();
        for n in 0..180 {
            let frame = capture.next_frame().unwrap();
            assert_eq!(frame.clock_ms, f64::from(n) * 1000.0 / 30.0);
        }
        assert_eq!(engine.call("scene_query", &json!({})), before);
        assert_eq!(engine.scenes.len(), 1);
    }

    #[test]
    fn waits_respect_live_deadlines_and_never_advance_manual_time() {
        for mode in ["live", "manual"] {
            let mut e = EngineState::new();
            e.call("preview_open", &json!({"url":"about:blank","clock":mode}));
            e.call("preview_evaluate", &json!({"expression":"setTimeout(()=>document.body.innerHTML='<button id=ok>Ready</button>',35)"}));
            let r = e.call(
                "preview_wait_for",
                &json!({"condition":"selector","value":"#ok","timeoutMs":250}),
            );
            if mode == "manual" {
                assert_eq!(
                    e.call("preview_status", &json!({}))["clockMs"].as_f64(),
                    Some(0.0)
                );
                assert_eq!(r["code"], "timeout");
            } else {
                assert_eq!(r["value"], true, "{r}");
            }
        }
    }

    #[test]
    fn live_idle_time_catches_up_or_skips_without_failing_the_tab() {
        let mut e = EngineState::new();
        e.call("preview_open", &json!({"url":"about:blank","clock":"live"}));
        let setup = "globalThis.n = 0; globalThis.late = 0; setInterval(() => n++, 10); setTimeout(() => late = 1, 25000)";
        e.call("preview_evaluate", &json!({"expression":setup}));
        let idle = |e: &mut EngineState, secs| {
            let tab = e.tabs.get_mut("default").unwrap();
            let before = tab.clock_ms;
            tab.last_live_tick = Instant::now()
                .checked_sub(Duration::from_secs(secs))
                .unwrap();
            let status = e.call("preview_status", &json!({}));
            assert!(status["error"].is_null(), "{status}");
            assert_eq!(status["reloadRequired"], false);
            status["clockMs"].as_f64().unwrap() - before
        };
        // An ordinary pause catches up in full.
        assert!(idle(&mut e, 3) >= 3000.0);
        // A pause past the callback budget commits what ran, then skips the rest.
        let advanced = idle(&mut e, 400);
        assert!(advanced > 0.0 && advanced < 101_000.0, "{advanced}");
        assert!(
            e.call("preview_evaluate", &json!({"expression":"n"}))["value"].as_u64() > Some(300)
        );
        // The log holds the time reached, so a fork repeats the same turns.
        let fork = e.call("tab_fork", &json!({"newTabId":"child"}));
        assert_eq!(fork["forkedFrom"], "default", "{fork}");
    }

    #[test]
    fn timed_out_frame_steps_report_the_committed_position() {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        e.call("preview_evaluate", &json!({"expression":"const f = () => { for (let i = 0; i < 2e4; i++); document.body.textContent = Date.now(); requestAnimationFrame(f); }; requestAnimationFrame(f)"}));
        let r = e.call("clock_step", &json!({"mode":"manual","frames":3600}));
        assert_eq!(r["code"], "timeout", "{r}");
        let status = e.call("preview_status", &json!({}));
        assert_eq!(r["clockMs"], status["clockMs"]);
        assert_eq!(r["frameSeq"], status["frameSeq"]);
        let done = r["completedFrames"].as_u64().unwrap();
        assert!(done > 0 && done < 3600, "{r}");
        assert_eq!(
            status["clockMs"].as_f64(),
            Some(done as f64 * 1000.0 / 60.0)
        );
    }

    #[test]
    fn pending_eval_promise_commits_its_turn_and_replays() {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        let code = "document.body.textContent = 'started', new Promise(r => setTimeout(r, 50)).then(() => { document.body.textContent = 'done'; })";
        let r = e.call("preview_evaluate", &json!({"expression":code}));
        let pending: Value = serde_json::from_str(scene_js::PENDING_PROMISE).unwrap();
        assert_eq!(r["value"], pending, "{r}");
        let text = json!({"expression":"document.body.textContent"});
        assert_eq!(e.call("preview_evaluate", &text)["value"], "started");
        let step = e.call("clock_step", &json!({"mode":"manual","deltaMs":50}));
        assert!(step["error"].is_null(), "{step}");
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"child"}))["forkedFrom"],
            "default"
        );
        for tab in ["default", "child"] {
            let r = e.call(
                "preview_evaluate",
                &json!({"tabId":tab,"expression":"document.body.textContent"}),
            );
            assert_eq!(r["value"], "done", "{r}");
        }
    }

    #[test]
    fn nested_dirty_nodes_commit_only_the_outer_markup() {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        let setup = "document.body.innerHTML = '<div id=a></div><div id=c></div>'";
        assert!(e.call("preview_evaluate", &json!({"expression":setup}))["error"].is_null());
        let edit = "const c = document.getElementById('c'); document.body.prepend(document.createElement('p')); c.append('y')";
        assert!(e.call("preview_evaluate", &json!({"expression":edit}))["error"].is_null());
        let texts =
            "[document.getElementById('a').textContent, document.getElementById('c').textContent]";
        assert_eq!(
            e.call("preview_evaluate", &json!({"expression":texts}))["value"],
            json!(["", "y"])
        );
    }

    #[cfg(unix)]
    #[test]
    fn root_stays_pinned_across_navigation_and_fork() {
        use std::{fs, os::unix::fs::symlink};
        let temp =
            std::env::temp_dir().join(format!("dormer-root-{}-{}", std::process::id(), wall_ms()));
        fs::create_dir(&temp).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(temp.clone());
        let root = temp.join("root");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("index.html"), "<title>Original</title><script>setTimeout(() => { document.title = 'Updated' }, 25)</script>").unwrap();
        fs::write(root.join("next.html"), "<title>Next</title>").unwrap();
        fs::File::create(root.join("large.html"))
            .unwrap()
            .set_len(8 * 1024 * 1024 + 1)
            .unwrap();
        symlink("next.html", root.join("link.html")).unwrap();
        symlink(".", root.join("sub")).unwrap();
        symlink("root", temp.join("alias")).unwrap();
        for path in [
            temp.join("alias"),
            temp.join("alias/sub"),
            root.join(".."),
            root.join("index.html"),
        ] {
            assert!(open_root(path.to_str().unwrap()).is_err(), "{path:?}");
        }
        let mut e = EngineState::new();
        let request = json!({"url":"kit://app/features.html","root":root,"backend":"auto"});
        for html in [
            "<IFRAME></IFRAME>",
            "<link rel=stylesheet href='site.css'>",
            "<script src='app.js'></script>",
        ] {
            fs::write(root.join("features.html"), html).unwrap();
            let result = e.call("preview_open", &request);
            assert_eq!(result["fallback"], true, "{html} {result}");
            assert!(e.tabs.is_empty() && e.scenes.is_empty());
        }
        fs::write(root.join("features.html"), "<p>WebGL docs</p>").unwrap();
        assert_eq!(e.call("preview_open", &request)["backend"], "scene");
        e.call("preview_close", &json!({}));
        let opened = e.call(
            "preview_open",
            &json!({"url":"kit://app/", "root":root,"clock":"manual"}),
        );
        assert_eq!(opened["title"], "Original", "{opened}");
        let state=e.call("preview_evaluate",&json!({"expression":"history.pushState({},'', '/detail?i=1'); document.title='Route'; return location.pathname"}));
        assert_eq!(state["value"], "/detail", "{state}");
        assert_eq!(
            e.call("preview_status", &json!({}))["url"],
            "kit://app/detail?i=1"
        );
        assert_eq!(e.call("preview_reload", &json!({}))["title"], "Original");
        let before = e.call("scene_query", &json!({}));
        let failed=e.call("preview_evaluate",&json!({"expression":"document.title='Partial'; document.body.innerHTML='<img src=link.html>'"}));
        assert_eq!(failed["code"], "javascript");
        assert_eq!(e.call("preview_status", &json!({}))["title"], "Original");
        assert_eq!(e.call("scene_query", &json!({})), before);
        assert_eq!(
            e.call("preview_evaluate", &json!({"expression":"1"}))["code"],
            "reload_required"
        );
        assert_eq!(e.call("preview_reload", &json!({}))["title"], "Original");
        fs::rename(&root, temp.join("moved")).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("next.html"), "<title>Replacement</title>").unwrap();
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"child"}))["forkedFrom"],
            "default"
        );
        for id in ["default", "child"] {
            assert_eq!(
                e.call(
                    "preview_navigate",
                    &json!({"url":"kit://app/next.html","tabId":id})
                )["title"],
                "Next"
            );
            for path in [
                "../next.html",
                "%2e%2e/next.html",
                "link.html",
                "sub/next.html",
                "large.html",
            ] {
                let denied = e.call(
                    "preview_navigate",
                    &json!({"tabId":id, "url":format!("kit://app/{path}")}),
                );
                assert!(denied["error"].is_string(), "{path}: {denied}");
            }
            assert_eq!(
                e.call("preview_back", &json!({"tabId":id}))["title"],
                "Original"
            );
            assert_eq!(
                e.call(
                    "clock_step",
                    &json!({"tabId":id,"mode":"manual","deltaMs":25})
                )["timersFired"],
                1
            );
            assert_eq!(
                e.call("preview_status", &json!({"tabId":id}))["title"],
                "Updated"
            );
        }
    }

    #[test]
    fn fork_preserves_in_progress_transition_and_immutable_frame() {
        let mut engine = EngineState::new();
        engine.call(
            "preview_open",
            &json!({"url":"about:blank", "clock":"manual", "width":120, "height":80}),
        );
        for expression in ["document.body.innerHTML = '<div id=box style=\"width:10px;height:10px;transition:width 200ms linear\"></div>'",
                           "document.getElementById('box').style.width = '110px'"] {
            let result = engine.call("preview_evaluate", &json!({"expression":expression}));
            assert!(result["error"].is_null(), "{result}");
        }
        engine.call("clock_step", &json!({"mode":"manual", "deltaMs":100}));
        let a = engine.call("scene_query", &json!({"selector":"#box"}));
        assert_eq!(a["nodes"][0]["box"]["w"].as_f64(), Some(60.0), "{a}");
        let fork = engine.call("tab_fork", &json!({"newTabId":"B"}));
        assert_eq!(fork["forkedFrom"], "default", "{fork}");
        let b = engine.call("scene_query", &json!({"selector":"#box","tabId":"B"}));
        assert_eq!(a["contentHash"], b["contentHash"]);
        let denied = engine.call(
            "scene_render",
            &json!({"sceneId":a["sceneId"], "tabId":"B"}),
        );
        assert_eq!(denied["code"], "unknown_scene");
        engine.call(
            "clock_step",
            &json!({"mode":"manual", "frames":6, "tabId":"B"}),
        );
        let end = engine.call("scene_query", &json!({"selector":"#box", "tabId":"B"}));
        assert_eq!(end["nodes"][0]["box"]["w"].as_f64(), Some(110.0));
        let same = engine.call(
            "scene_diff",
            &json!({"fromSceneId":a["sceneId"], "toSceneId":b["sceneId"]}),
        );
        assert_eq!(same["changed"], false);
    }

    #[test]
    fn static_fork_is_independent_and_idle_ticks_preserve_geometry() {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        let before = e.call("scene_query", &json!({}));
        e.call("tab_fork", &json!({"newTabId":"edit"}));
        e.call(
            "clock_step",
            &json!({"tabId":"edit","mode":"manual","frames":3}),
        );
        let idle = e.call("scene_query", &json!({"tabId":"edit"}));
        let source = &e.tabs["default"].latest_frame;
        let branch = &e.tabs["edit"].latest_frame;
        assert!(
            Arc::ptr_eq(&source.nodes, &branch.nodes),
            "static nodes cloned"
        );
        assert!(
            Arc::ptr_eq(&source.display_list, &branch.display_list),
            "display list cloned"
        );
        assert_eq!(idle["contentHash"], before["contentHash"]);
        assert_eq!(idle["clockMs"].as_f64(), Some(50.0));
        assert_eq!(idle["tabId"], "edit");
        assert_ne!(idle["sceneId"], before["sceneId"]);
        let changed = e.call(
            "preview_evaluate",
            &json!({"tabId":"edit","expression":"document.body.textContent = String(Date.now())"}),
        );
        assert_eq!(changed["value"], "50");
        assert_eq!(
            e.call("preview_snapshot", &json!({"tabId":"edit"}))["visibleText"],
            "50"
        );
        assert_eq!(before, e.call("scene_query", &json!({})));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unclaimed_surfaces_expire_with_their_document_only() {
        extern "C" {
            fn CFRelease(obj: *const std::ffi::c_void);
        }
        let mut engine = EngineState::new();
        let render = |e: &mut EngineState, id: &str| {
            e.call("scene_render", &json!({"tabId":id,"format":"iosurface"}))["iosurfaceId"]
                .as_u64()
                .unwrap() as u32
        };
        for id in ["a", "b"] {
            engine.call(
                "preview_open",
                &json!({"url":"about:blank","tabId":id,"clock":"manual","width":80,"height":40}),
            );
        }
        let a = render(&mut engine, "a");
        let b = render(&mut engine, "b");
        engine.call("preview_reload", &json!({"tabId":"a"}));
        assert!(scene_gpu::take_iosurface_raw(a).is_null());
        let next = render(&mut engine, "a");
        engine.call("preview_close", &json!({"tabId":"a"}));
        assert!(scene_gpu::take_iosurface_raw(next).is_null());
        let other = scene_gpu::take_iosurface_raw(b);
        assert!(!other.is_null());
        // The successful take transfers a single owned surface.
        unsafe { CFRelease(other) };
        engine.call("preview_close", &json!({"tabId":"b"}));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn repeated_png_isolated_from_marks_and_later_scenes() {
        let mut engine = EngineState::new();
        engine.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual","width":140,"height":80}),
        );
        engine.call(
            "preview_evaluate",
            &json!({"expression":"document.body.innerHTML = '<button id=b>Go</button>'"}),
        );
        let plain = engine.call("scene_render", &json!({}));
        assert!(plain["screenshot"]["data"].is_string());
        assert!(engine
            .last_png
            .as_ref()
            .is_some_and(|image| !image.marks && image.bytes.len() <= MAX_CACHED_PNG));
        assert_eq!(plain, engine.call("scene_render", &json!({})));
        let marked = engine.call("scene_render", &json!({"marks":true}));
        assert_ne!(plain["screenshot"]["data"], marked["screenshot"]["data"]);
        assert_eq!(plain, engine.call("scene_render", &json!({})));
        engine.call(
            "preview_evaluate",
            &json!({"expression":"document.getElementById('b').textContent = 'Done'"}),
        );
        let changed = engine.call("scene_render", &json!({}));
        assert_ne!(plain["screenshot"]["data"], changed["screenshot"]["data"]);
        assert_eq!(
            plain,
            engine.call("scene_render", &json!({"sceneId":plain["sceneId"]}))
        );
        engine.call("preview_close", &json!({}));
        assert_eq!(
            engine.call("scene_render", &json!({"sceneId":plain["sceneId"]}))["code"],
            "unknown_scene"
        );
        assert!(engine.last_png.is_none());
    }

    #[test]
    fn local_policy_applies_to_open_and_navigation() {
        let mut engine = EngineState::new();
        let remote = json!({"url":"https://example.invalid/"});
        assert_eq!(engine.call("scene_can_open", &remote)["ok"], false);
        assert_eq!(
            engine.call(
                "preview_open",
                &json!({"url":"about:blank","clock":"manual"})
            )["backend"],
            "scene"
        );
        assert_eq!(engine.call("preview_navigate", &remote)["code"], "policy");
        assert_eq!(
            engine.call("preview_status", &json!({}))["url"],
            "about:blank"
        );
        assert!(
            engine.call("clock_step", &json!({"mode":"manual","frames":3601}))["error"].is_string()
        );
    }

    #[test]
    fn failed_script_disables_replay_until_navigation() {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        let timed_out = e.call(
            "preview_evaluate",
            &json!({"expression":"globalThis.half = 1; while (true) {}"}),
        );
        assert_eq!(timed_out["code"], "javascript");
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"child"}))["code"],
            "replay_failed"
        );
        assert_eq!(
            e.call("scene_has_tab", &json!({"tabId":"child"}))["present"],
            false
        );
        e.call("preview_reload", &json!({}));
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"child"}))["forkedFrom"],
            "default"
        );
    }

    #[test]
    fn fork_replays_actions_in_order_against_original_dom() {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        let setup = "document.body.innerHTML = '<main><input id=q value=a><button id=go>Go</button></main>'";
        assert!(e.call("preview_evaluate", &json!({"expression":setup}))["error"].is_null());
        let code = "globalThis.log = []; const q = document.querySelector('main > input#q'); const b = document.querySelector('main > button#go');
            q.addEventListener('input', () => log.push(q.value));
            b.addEventListener('mousemove', () => log.push('hover'));
            b.addEventListener('click', () => { log.push(b.textContent); b.textContent += '!'; setTimeout(() => log.push(Date.now()), 20); })";
        assert!(e.call("preview_evaluate", &json!({"expression":code}))["error"].is_null());
        for action in [
            json!({"action":"type","locator":"main > input#q","text":"b"}),
            json!({"action":"hover","locator":"#go"}),
            json!({"action":"click","locator":"#go"}),
        ] {
            assert_eq!(e.call("preview_act", &action)["value"], true);
        }
        assert_eq!(
            e.call("clock_step", &json!({"mode":"manual","deltaMs":20}))["timersFired"],
            1
        );
        assert_eq!(
            e.call("tab_fork", &json!({"newTabId":"child"}))["forkedFrom"],
            "default"
        );
        for tab in ["default", "child"] {
            let result = e.call("preview_evaluate", &json!({"tabId":tab, "expression":"[log, document.querySelector('main > input#q').value, document.querySelectorAll('main > button#go')[0].textContent]"}));
            assert_eq!(
                result["value"],
                json!([["ab", "hover", "Go", 20], "ab", "Go!"])
            );
        }
        assert_eq!(
            e.call(
                "preview_act",
                &json!({"tabId":"child","action":"type","locator":"#q","text":"x","clear":true})
            )["value"],
            true
        );
        assert_eq!(
            e.call(
                "preview_evaluate",
                &json!({"expression":"document.getElementById('q').value"})
            )["value"],
            "ab"
        );
    }

    fn page_with(html: &str) -> EngineState {
        let mut e = EngineState::new();
        e.call(
            "preview_open",
            &json!({"url":"about:blank","clock":"manual"}),
        );
        let setup = format!("document.body.innerHTML = {}", json!(html));
        assert!(e.call("preview_evaluate", &json!({"expression":setup}))["error"].is_null());
        e
    }

    #[test]
    fn queries_see_changes_from_the_same_script_turn() {
        // Each script runs in one turn, before anything reaches the committed document.
        for (script, expected) in [
            ("a.className = 'new'; return [q('.old'), q('.new'), q('p.new'), q('p.old')]", json!(["", "a", "a", ""])),
            ("a.id = 'z'; return [q('#a'), q('#z'), q('main > #z'), document.getElementById('a') === null, document.getElementById('z') === a]", json!(["", "z", "z", true, true])),
            ("a.setAttribute('data-on','1'); const on = q('[data-on]'); a.removeAttribute('data-on'); return [on, q('[data-on=\"1\"]')]", json!(["a", ""])),
            ("const n = document.createElement('i'); n.id = 'n'; a.after ? a.after(n) : a.parentNode.insertBefore(n, b); return [q('#a + i'), q('main > i'), document.getElementById('n') === n, document.getElementsByTagName('i').length]", json!(["n", "n", true, 1])),
            ("const n = document.createElement('i'), k = document.createElement('u'); n.appendChild(k); k.id = 'a'; const one = document.getElementById('a') === a; a.parentNode.insertBefore(n, a); const two = document.getElementById('a') === k; n.remove(); return [one, two, document.getElementById('a') === a, document.querySelectorAll('#a').length]", json!([true, true, true, 1])),
            ("b.remove(); return [q('#b'), q('main > p:last-child'), document.getElementById('b') === null, document.getElementsByTagName('p').length]", json!(["", "a", true, 1])),
            ("a.parentNode.insertBefore(b, a); return [q('p'), q('p:first-child'), document.querySelectorAll('main > p').map(n => n.id).join()]", json!(["b", "b", "b,a"])),
            ("a.innerHTML = '<u id=u class=\"x y\">1 &lt; 2</u><style>u > b{color:red}</style>'; const u = document.querySelector('#a > u.y'); u.title = ''; u.setAttribute('data-k','v'); return [q('p > u'), u.textContent, document.getElementById('u') === u]", json!(["u", "1 < 2", true])),
        ] {
            let mut e = page_with("<main><p id=a class=old></p><p id=b></p></main>");
            let code = format!("(() => {{ const a = document.getElementById('a'), b = document.getElementById('b'), q = s => document.querySelector(s)?.id ?? ''; {script} }})()");
            let r = e.call("preview_evaluate", &json!({"expression":code}));
            assert_eq!(r["value"], expected, "{script}: {r}");
        }
        // Nodes parsed for a query keep their identity and edits through the commit.
        let mut e = page_with("<main id=m></main>");
        e.call("preview_evaluate", &json!({"expression":"document.getElementById('m').innerHTML = '<b id=k>x</b><style>#k{width:33px;display:block}</style>'; globalThis.k = document.querySelector('main > b'); k.setAttribute('data-k','v'); k.addEventListener('click', () => { k.textContent = 'hit'; })"}));
        assert_eq!(
            e.call("preview_act", &json!({"action":"click","locator":"#k"}))["value"],
            true
        );
        let r = e.call("preview_evaluate", &json!({"expression":"[k === document.querySelector('[data-k=v]'), k.textContent, k.getBoundingClientRect().width]"}));
        assert_eq!(r["value"], json!([true, "hit", 33]), "{r}");
    }

    /// Run each step as its own turn and return the last value.
    fn turns(e: &mut EngineState, steps: &[&str]) -> Value {
        let mut last = Value::Null;
        for step in steps {
            let code = format!("(() => {{ {step} }})()");
            let r = e.call("preview_evaluate", &json!({"expression":code}));
            assert!(r["error"].is_null(), "{step}: {r}");
            last = r["value"].clone();
        }
        last
    }

    const SIZE: &str = "const b = document.getElementById('w').getBoundingClientRect(); return [b.width, b.height]";

    #[test]
    fn page_changes_keep_existing_style_text() {
        let page = |head: &str| {
            let mut e = page_with("<style>#w{height:33px}</style><p id=w>a</p><i id=x></i>");
            let setup = format!("document.head.innerHTML = {}", json!(head));
            turns(&mut e, &[&setup]);
            e
        };
        let sheet = "<style id=s>#w{width:77px;margin:0}</style>";
        let mut lost = Vec::new();
        for steps in [
            &["const s = document.createElement('style'); s.textContent = 'i{color:red}'; document.head.appendChild(s)"][..],
            &["const s = document.createElement('style'); s.appendChild(document.createTextNode('i{color:red}')); document.head.appendChild(s)"],
            &["document.head.appendChild(document.createElement('meta'))"],
            &["document.body.appendChild(document.createElement('b'))", "document.body.appendChild(document.createElement('b'))"],
            &["document.body.prepend(document.createElement('b'))"],
            &["document.body.insertBefore(document.createElement('b'), document.getElementById('w'))"],
            &["document.getElementById('x').remove()"],
            &["document.body.appendChild(document.getElementById('s'))"],
            &["globalThis.s = document.getElementById('s'); s.remove()", "return 1", "document.head.appendChild(s)"],
            &["globalThis.s = document.getElementById('s'); s.remove(); document.head.appendChild(s)"],
            &["document.documentElement.appendChild(document.createElement('b'))"],
            &["document.getElementById('s').textContent += 'i{color:red}'"],
            &["document.getElementById('s').appendChild(document.createTextNode('i{color:red}'))"],
            &["globalThis.t = document.getElementById('s').firstChild; if (t) t.data += 'i{color:red}'", "if (t) t.data += 'b{color:red}'"],
            &["document.getElementById('s').setAttribute('data-x', '1')", "document.head.appendChild(document.createElement('meta'))"],
        ] {
            let mut e = page(sheet);
            turns(&mut e, steps);
            let size = turns(&mut e, &[SIZE]);
            if size != json!([77, 33]) {
                lost.push(format!("{size} {steps:?}"));
            }
        }
        assert!(lost.is_empty(), "{}", lost.join("\n"));
        // A library that keeps the text node of its own sheet and adds rules to it.
        let mut e = page("");
        let library = [
            "const s = document.createElement('style'); globalThis.t = document.createTextNode(' '); s.appendChild(t); document.head.appendChild(s)",
            "t.data += '#w{width:77px;margin:0}'",
            "document.body.appendChild(document.createElement('b'))",
            "t.data += 'i{color:red}'",
            SIZE,
        ];
        assert_eq!(turns(&mut e, &library), json!([77, 33]));
        // Removing or replacing a sheet still works.
        for (step, width) in [
            ("document.getElementById('s').remove()", None),
            ("document.getElementById('s').textContent = ''", None),
            (
                "document.getElementById('s').textContent = '#w{width:50px}'",
                Some(50),
            ),
            (
                "document.getElementById('s').innerHTML = '#w{width:50px}'",
                Some(50),
            ),
        ] {
            let mut e = page(sheet);
            let size = turns(
                &mut e,
                &[
                    step,
                    "document.head.appendChild(document.createElement('meta'))",
                    SIZE,
                ],
            );
            assert_ne!(size[0], 77, "{step}");
            assert!(width.is_none_or(|w| size[0] == w), "{step}: {size}");
        }
    }

    #[test]
    fn page_changes_keep_what_markup_cannot_carry() {
        let html = r#"<script type="application/json" id=d>{"a":"<b>&amp;"}</script><style id=s>u > b{}</style><pre id=p></pre><p id=q>hi</p><table id=t></table>"#;
        let add = "document.body.appendChild(document.createElement('i'))";
        let read = "const d = document.getElementById('d'); return [d.textContent, d.firstChild?.data, document.getElementById('s').outerHTML]";
        let data = r#"{"a":"<b>&amp;"}"#;
        let kept = json!([data, data, r#"<style id="s">u > b{}</style>"#]);
        let mut e = page_with(html);
        assert_eq!(turns(&mut e, &[read]), kept);
        assert_eq!(turns(&mut e, &[add, add, read]), kept);
        let mut e = page_with(html);
        assert_eq!(turns(&mut e, &[add, read]), kept);
        // Code stays out of the text a person can read.
        assert_eq!(turns(&mut e, &["return document.body.innerText"]), "hi");
        // Trees that a script can build and an HTML parser would rearrange.
        let build = r"const [p, q, t] = ['p','q','t'].map(id => document.getElementById(id)); p.textContent = '\n\nx'; const d = document.createElement('div'); d.id = 'in'; q.appendChild(d); const r = document.createElement('tr'); r.id = 'r'; t.appendChild(r)";
        let shape = "return [document.getElementById('in').parentNode.id, document.getElementById('r').parentNode.id, document.getElementById('p').textContent]";
        assert_eq!(
            turns(&mut e, &[build, add, add, shape]),
            json!(["q", "t", "\n\nx"])
        );
    }

    #[test]
    fn a_page_script_that_adds_elements_keeps_the_page_styles() {
        let root = std::env::temp_dir().join(format!("dormer-styles-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("index.html"), "<style>#w{width:77px;height:33px;margin:0}</style><body><p id=w>a</p><script>const s = document.createElement('style'); s.textContent = 'i{color:red}'; document.head.appendChild(s); document.body.appendChild(document.createElement('i'));</script><script>document.body.appendChild(document.createElement('b'))</script>").unwrap();
        let mut e = EngineState::new();
        let opened = e.call(
            "preview_open",
            &json!({"url":"kit://app/index.html","root":root,"clock":"manual"}),
        );
        assert!(opened["error"].is_null(), "{opened}");
        let size = turns(&mut e, &[SIZE]);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(size, json!([77, 33]));
    }

    #[test]
    fn one_inline_style_change_keeps_the_others() {
        let style = "width:100px;height:30px;background:url(\"data:image/png;base64,AA\");margin:1px 2px !important";
        let html = format!("<p id=a style='{style}'>x</p>");
        let read = "(() => { const a = document.getElementById('a'); return [a.style.width, a.style.height, a.style.color, a.style.margin, a.style.getPropertyValue('background')]; })()";
        let expected = json!([
            "100px",
            "30px",
            "red",
            "1px 2px",
            "url(\"data:image/png;base64,AA\")"
        ]);
        let mut e = page_with(&html);
        // The second statement rewrites the whole body from script, in the same turn.
        let change = "const a = document.getElementById('a'); a.style.color = 'red'; document.body.appendChild(document.createElement('span')); a.getAttribute('style')";
        let r = e.call("preview_evaluate", &json!({"expression":format!("(() => {{ {} }})()", change.replace("a.getAttribute", "return a.getAttribute"))}));
        assert!(r["value"].as_str().unwrap().contains("width:100px"), "{r}");
        assert_eq!(
            e.call("preview_evaluate", &json!({"expression":read}))["value"],
            expected
        );
        let width = "document.getElementById('a').getBoundingClientRect().width";
        assert_eq!(
            e.call("preview_evaluate", &json!({"expression":width}))["value"],
            100
        );
        // Replacing the attribute, removing it, and overriding a longhand all stay in step.
        let r = e.call("preview_evaluate", &json!({"expression":"(() => { const a = document.getElementById('a'); a.setAttribute('style','margin-left:4px;margin:0'); a.style.marginLeft = '9px'; const one = a.getAttribute('style'); a.removeAttribute('style'); return [one, a.style.marginLeft, a.style.removeProperty('width')]; })()"}));
        assert_eq!(
            r["value"],
            json!(["margin:0;margin-left:9px", "", ""]),
            "{r}"
        );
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
        let q1 = engine.call(
            "scene_query",
            &json!({ "tabId": "main", "interactiveOnly": true }),
        );
        let s1 = q1["sceneId"].as_str().unwrap().to_string();
        assert_eq!(q1["capability"], "scene");
        assert_eq!(q1["rasterized"], false);
        let audit = engine.call("scene_audit", &json!({ "tabId": "main", "minHitPx": 24 }));
        let checks: Vec<_> = audit["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["check"].as_str().unwrap())
            .collect();
        assert!(checks.contains(&"hit_target") && checks.contains(&"contrast"));

        let fork = engine.call(
            "tab_fork",
            &json!({ "tabId": "main", "newTabId": "branch" }),
        );
        assert_eq!(fork["forkedFrom"], "main");
        engine.call("preview_evaluate", &json!({
            "tabId": "branch",
            "expression": "setTimeout(() => { document.getElementById('cta').style.width = '120px'; }, 50)"
        }));
        let stepped = engine.call(
            "clock_step",
            &json!({ "tabId": "branch", "mode": "manual", "deltaMs": 50 }),
        );
        assert_eq!(stepped["timersFired"], 1);
        let q2 = engine.call(
            "scene_query",
            &json!({ "tabId": "branch", "selector": "#cta" }),
        );
        let s2 = q2["sceneId"].as_str().unwrap().to_string();
        let diff = engine.call(
            "scene_diff",
            &json!({ "fromSceneId": s1, "toSceneId": s2, "includePixels": true }),
        );
        assert_eq!(diff["changed"], true);
        assert!(diff["pixelDiffRatio"].as_f64().unwrap() > 0.0);
        let shot = engine.call(
            "scene_render",
            &json!({ "tabId": "branch", "format": "png", "marks": true }),
        );
        assert_eq!(shot["screenshot"]["width"].as_u64().unwrap(), 1600);
        #[cfg(target_os = "macos")]
        {
            let surf = engine.call(
                "scene_render",
                &json!({ "tabId": "branch", "format": "iosurface" }),
            );
            assert_eq!(surf["width"], 1600, "{surf}");
            assert!(surf["iosurfaceId"].as_u64().unwrap() > 0);
            let raw = scene_gpu::take_iosurface_raw(surf["iosurfaceId"].as_u64().unwrap() as u32);
            assert!(!raw.is_null());
            extern "C" {
                fn CFRelease(obj: *const std::ffi::c_void);
            }
            // The take API transfers one retained CF reference to the caller.
            unsafe {
                CFRelease(raw);
            }
        }
    }
}
