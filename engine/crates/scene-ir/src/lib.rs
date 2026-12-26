use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[cfg(any(not(target_os = "macos"), feature = "portable-text"))]
pub mod portable_text;

#[cfg(target_os = "macos")]
pub fn resolve_macos_font_name(family: &str, weight: u16) -> String {
    let fam = family.trim().to_ascii_lowercase();
    let bold = weight >= 600;
    match fam.as_str() {
        "system-ui" | "-apple-system" | "sf pro" | "sf pro text" | "" => {
            let face = match weight {
                0..=149 => "UltraLight",
                150..=249 => "Thin",
                250..=349 => "Light",
                350..=449 => "",
                450..=549 => "Medium",
                550..=649 => "Demi",
                650..=749 => "Bold",
                750..=849 => "Heavy",
                _ => "Black",
            };
            format!(".AppleSystemUIFont{face}")
        }
        "monospace" | "ui-monospace" | "jetbrains mono" | "sf mono" => {
            if bold {
                "Menlo-Bold".into()
            } else {
                "Menlo-Regular".into()
            }
        }
        "serif" => {
            if bold {
                "Times-Bold".into()
            } else {
                "Times-Roman".into()
            }
        }
        _ => family.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClockMode {
    Live,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub dpr: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn empty() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        }
    }

    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        if x1 > x0 && y1 > y0 {
            Some(Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            })
        } else {
            None
        }
    }

    pub fn contains_point(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }

    pub fn area(&self) -> f32 {
        (self.w.max(0.0)) * (self.h.max(0.0))
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };

    pub fn hex(&self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }

    /// Porter-Duff source-over composite of `self` on top of opaque/translucent `bg`.
    pub fn over(self, bg: Rgba) -> Rgba {
        let sa = self.a as f32 / 255.0;
        let da = bg.a as f32 / 255.0;
        let oa = sa + da * (1.0 - sa);
        if oa <= 1e-6 {
            return Rgba::TRANSPARENT;
        }
        let blend = |s: u8, d: u8| -> u8 {
            let v = ((s as f32 / 255.0) * sa + (d as f32 / 255.0) * da * (1.0 - sa)) / oa;
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        Rgba {
            r: blend(self.r, bg.r),
            g: blend(self.g, bg.g),
            b: blend(self.b, bg.b),
            a: (oa.clamp(0.0, 1.0) * 255.0).round() as u8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradientStop {
    pub color: Rgba,
    pub position: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinearGradient {
    pub angle_deg: f32,
    pub stops: Vec<GradientStop>,
}

impl LinearGradient {
    pub fn midpoint_color(&self) -> Rgba {
        if self.stops.is_empty() {
            return Rgba::TRANSPARENT;
        }
        if self.stops.len() == 1 {
            return self.stops[0].color;
        }
        let a = &self.stops[0].color;
        let b = &self.stops[self.stops.len() - 1].color;
        Rgba {
            r: ((a.r as u16 + b.r as u16) / 2) as u8,
            g: ((a.g as u16 + b.g as u16) / 2) as u8,
            b: ((a.b as u16 + b.b as u16) / 2) as u8,
            a: ((a.a as u16 + b.a as u16) / 2) as u8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextMetrics {
    pub lines: usize,
    #[serde(default)]
    pub clipped: bool,
    #[serde(default, rename = "lastLineWrapped")]
    pub last_line_wrapped: bool,
    #[serde(rename = "fontFamily")]
    pub font_family: String,
    #[serde(rename = "sizePx")]
    pub size_px: f32,
    #[serde(rename = "lineHeightPx")]
    pub line_height_px: f32,
    #[serde(rename = "lastLineWords")]
    pub last_line_words: usize,
    #[serde(rename = "lastLineWidth")]
    pub last_line_width: f32,
    #[serde(rename = "prevLineWidth")]
    pub prev_line_width: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContrastMetrics {
    pub fg: String,
    pub bg: String,
    pub apca: f32,
    pub wcag: f32,
    #[serde(rename = "worstStopWcag")]
    pub worst_stop_wcag: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StyleRef {
    pub sheet: String,
    pub rule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StyleSource {
    pub origin: StyleRef,
    pub resolved: String,
}

pub type StyleSources = BTreeMap<String, Arc<StyleSource>>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneNode {
    pub id: usize,
    pub parent: isize,
    #[serde(rename = "nodeKey")]
    pub node_key: String,
    pub tag: String,
    pub role: String,
    pub name: String,
    pub box_rect: Rect,
    pub clip: Rect,
    #[serde(rename = "paintOrder")]
    pub paint_order: usize,
    #[serde(rename = "occludedBy")]
    pub occluded_by: Option<usize>,
    pub interactive: bool,
    pub focusable: bool,
    #[serde(rename = "pointerEvents", default = "pointer_default")]
    pub pointer_events: bool,
    #[serde(default)]
    pub disabled: bool,
    pub opaque: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextMetrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contrast: Option<ContrastMetrics>,
    #[serde(rename = "styleRef", skip_serializing_if = "Option::is_none")]
    pub style_ref: Option<StyleRef>,
    #[serde(skip)]
    pub style_sources: Arc<StyleSources>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
    #[serde(rename = "mark", skip_serializing_if = "Option::is_none")]
    pub mark: Option<usize>,
}

fn pointer_default() -> bool {
    true
}

impl SceneNode {
    fn source_for(&self, props: &[&str]) -> Option<StyleRef> {
        props
            .iter()
            .find_map(|&p| self.style_sources.get(p).map(|v| v.origin.clone()))
            .or_else(|| {
                if self.style_sources.is_empty() {
                    self.style_ref.clone()
                } else {
                    None
                }
            })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayList {
    pub viewport: Viewport,
    pub background: Rgba,
    pub items: Vec<DisplayItem>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ImageData {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

impl AsRef<[u8]> for ImageData {
    fn as_ref(&self) -> &[u8] {
        &self.rgba
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontData {
    pub bytes: Arc<[u8]>,
    pub family: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DisplayItem {
    PushClip {
        rect: Rect,
        radius: f32,
    },
    PopClip,
    PushOpacity {
        alpha: f32,
    },
    PopOpacity,
    FillRect {
        node_id: usize,
        rect: Rect,
        color: Rgba,
        radius: f32,
    },
    GradientRect {
        node_id: usize,
        rect: Rect,
        gradient: LinearGradient,
        radius: f32,
    },
    StrokeRect {
        node_id: usize,
        rect: Rect,
        color: Rgba,
        width: f32,
        radius: f32,
    },
    ShadowRect {
        node_id: usize,
        rect: Rect,
        color: Rgba,
        radius: f32,
        dx: f32,
        dy: f32,
        blur: f32,
    },
    Image {
        node_id: usize,
        rect: Rect,
        #[serde(skip)]
        image: Arc<ImageData>,
    },
    TextLine {
        #[serde(skip)]
        font: Option<Arc<FontData>>,
        node_id: usize,
        text: String,
        x: f32,
        y: f32,
        max_width: f32,
        font_family: String,
        font_size: f32,
        font_weight: u16,
        color: Rgba,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneFrame {
    #[serde(rename = "sceneId")]
    pub scene_id: String,
    #[serde(rename = "tabId")]
    pub tab_id: String,
    #[serde(rename = "frameSeq")]
    pub frame_seq: u64,
    #[serde(rename = "clockMs")]
    pub clock_ms: f64,
    #[serde(rename = "clockMode")]
    pub clock_mode: ClockMode,
    pub viewport: Viewport,
    #[serde(rename = "contentHash")]
    pub content_hash: String,
    pub rasterized: bool,
    pub capability: String,
    pub nodes: Arc<Vec<SceneNode>>,
    #[serde(skip)]
    pub display_list: Arc<DisplayList>,
}

impl SceneFrame {
    pub fn compute_hash(nodes: &[SceneNode], display: &DisplayList) -> String {
        let mut hasher = blake3::Hasher::new();
        // Include paint-only changes, such as a gradient, even when no text or box moved.
        serde_json::to_writer(&mut hasher, &(nodes, display)).expect("serialize scene content");
        // Resource bytes stay out of JSON. Hash each distinct backing buffer once per frame.
        let mut digests = BTreeMap::new();
        for (index, item) in display.items.iter().enumerate() {
            let bytes = match item {
                DisplayItem::Image { image, .. } => {
                    hasher.update(&image.width.to_le_bytes());
                    hasher.update(&image.height.to_le_bytes());
                    &image.rgba
                }
                DisplayItem::TextLine {
                    font: Some(font), ..
                } => &font.bytes,
                _ => continue,
            };
            let hash = digests
                .entry((bytes.as_ptr(), bytes.len()))
                .or_insert_with(|| blake3::hash(bytes));
            hasher.update(&(index as u64).to_le_bytes());
            hasher.update(hash.as_bytes());
        }
        format!("blake3:{}", hasher.finalize().to_hex())
    }

    /// JSON representation matching Protocol v3 (`box` field name for each node).
    pub fn to_wire_json(&self, nodes: &[&SceneNode]) -> serde_json::Value {
        let wire_nodes: Vec<serde_json::Value> = nodes
            .iter()
            .map(|n| {
                let mut obj = serde_json::json!({
                    "id": n.id,
                    "parent": n.parent,
                    "nodeKey": n.node_key,
                    "tag": n.tag,
                    "role": n.role,
                    "name": n.name,
                    "box": { "x": r2(n.box_rect.x), "y": r2(n.box_rect.y), "w": r2(n.box_rect.w), "h": r2(n.box_rect.h) },
                    "clip": { "x": r2(n.clip.x), "y": r2(n.clip.y), "w": r2(n.clip.w), "h": r2(n.clip.h) },
                    "paintOrder": n.paint_order,
                    "occludedBy": n.occluded_by,
                    "interactive": n.interactive,
                    "focusable": n.focusable,
                    "pointerEvents": n.pointer_events,
                    "disabled": n.disabled,
                });
                let map = obj.as_object_mut().expect("object");
                if let Some(t) = &n.text {
                    map.insert("text".into(), serde_json::to_value(t).unwrap_or(serde_json::Value::Null));
                }
                if let Some(c) = &n.contrast {
                    map.insert("contrast".into(), serde_json::to_value(c).unwrap_or(serde_json::Value::Null));
                }
                if let Some(s) = &n.style_ref {
                    map.insert("styleRef".into(), serde_json::to_value(s).unwrap_or(serde_json::Value::Null));
                }
                if let Some(l) = &n.locator {
                    map.insert("locator".into(), serde_json::Value::String(l.clone()));
                }
                if let Some(m) = n.mark {
                    map.insert("mark".into(), serde_json::Value::Number(m.into()));
                }
                obj
            })
            .collect();

        serde_json::json!({
            "sceneId": self.scene_id,
            "tabId": self.tab_id,
            "frameSeq": self.frame_seq,
            "clockMs": self.clock_ms,
            "clockMode": self.clock_mode,
            "viewport": self.viewport,
            "contentHash": self.content_hash,
            "rasterized": self.rasterized,
            "capability": self.capability,
            "nodes": wire_nodes,
        })
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<&SceneNode> {
        self.nodes
            .iter()
            .filter(|n| {
                n.pointer_events && n.clip.contains_point(x, y) && n.box_rect.contains_point(x, y)
            })
            .max_by_key(|n| n.paint_order)
    }

    /// The pointer target at the visible center can differ from the visual occluder.
    pub fn interaction_blocker(&self, id: usize) -> Option<usize> {
        let target = self.nodes.get(id)?;
        let (x, y) = target.box_rect.intersection(&target.clip)?.center();
        let hit = self.hit_test(x, y)?;
        if hit.id == id || hit.id >= self.nodes.len() || is_descendant(&self.nodes, hit.id, id) {
            return None;
        }
        Some(hit.id)
    }
}

fn r2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

impl Default for DisplayList {
    fn default() -> Self {
        Self {
            viewport: Viewport {
                width: 0.0,
                height: 0.0,
                dpr: 1.0,
            },
            background: Rgba::WHITE,
            items: Vec::new(),
        }
    }
}

/// sRGB relative luminance per WCAG 2.1.
pub fn relative_luminance(c: Rgba) -> f32 {
    let lin = |u: u8| -> f32 {
        let s = u as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG 2.1 contrast ratio in [1, 21].
pub fn wcag_contrast(fg: Rgba, bg: Rgba) -> f32 {
    let l1 = relative_luminance(fg.over(bg));
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// APCA (0.0.98G-4g) absolute Lc value in [0, 108].
pub fn apca_lc(fg: Rgba, bg: Rgba) -> f32 {
    let fg_eff = fg.over(bg);
    let y = |c: Rgba| -> f32 {
        let p = |u: u8| (u as f32 / 255.0).powf(2.4);
        0.2126729 * p(c.r) + 0.7151522 * p(c.g) + 0.0721750 * p(c.b)
    };
    let clamp_blk = |v: f32| {
        if v > 0.022 {
            v
        } else {
            v + (0.022 - v).powf(1.414)
        }
    };
    let txt_y = clamp_blk(y(fg_eff));
    let bg_y = clamp_blk(y(bg));
    if (bg_y - txt_y).abs() < 0.0005 {
        return 0.0;
    }
    let sapc = if bg_y > txt_y {
        (bg_y.powf(0.56) - txt_y.powf(0.57)) * 1.14
    } else {
        (bg_y.powf(0.65) - txt_y.powf(0.62)) * 1.14
    };
    let lc = if sapc.abs() < 0.1 {
        0.0
    } else if sapc > 0.0 {
        (sapc - 0.027) * 100.0
    } else {
        (sapc + 0.027) * 100.0
    };
    lc.abs().min(108.0)
}

pub fn contrast_over_colors(fg: Rgba, bg_stops: &[Rgba]) -> ContrastMetrics {
    let stops = if bg_stops.is_empty() {
        &[Rgba::WHITE][..]
    } else {
        bg_stops
    };
    contrast_over_samples(stops.iter().map(|&bg| (fg.over(bg), bg)))
}

/// Each pair is the visible text and background after compositing all layers.
pub fn contrast_over_samples(samples: impl Iterator<Item = (Rgba, Rgba)>) -> ContrastMetrics {
    let (mut worst_fg, mut worst_bg) = (Rgba::WHITE, Rgba::WHITE);
    let (mut min_wcag, mut min_apca) = (f32::INFINITY, f32::INFINITY);
    for (fg, bg) in samples {
        let wcag = wcag_contrast(fg, bg);
        if wcag < min_wcag {
            worst_fg = fg;
            worst_bg = bg;
            min_wcag = wcag;
        }
        min_apca = min_apca.min(apca_lc(fg, bg));
    }
    ContrastMetrics {
        fg: worst_fg.hex(),
        bg: worst_bg.hex(),
        apca: if min_apca.is_finite() { min_apca } else { 0.0 },
        wcag: if min_wcag.is_finite() { min_wcag } else { 1.0 },
        worst_stop_wcag: if min_wcag.is_finite() { min_wcag } else { 1.0 },
    }
}

fn is_descendant(nodes: &[SceneNode], maybe_child: usize, maybe_ancestor: usize) -> bool {
    let mut cur = nodes[maybe_child].parent;
    let mut guard = 0usize;
    while cur >= 0 && guard < nodes.len() {
        let idx = cur as usize;
        if idx == maybe_ancestor {
            return true;
        }
        let Some(ancestor) = nodes.get(idx) else {
            return false;
        };
        cur = ancestor.parent;
        guard += 1;
    }
    false
}

/// Computes `occludedBy` using actual paint order and clip rects.
pub fn compute_occlusion(nodes: &mut [SceneNode]) {
    for i in 0..nodes.len() {
        let SceneNode {
            box_rect: rect,
            clip,
            paint_order: order,
            ..
        } = nodes[i];
        let Some(visible) = rect.intersection(&clip) else {
            nodes[i].occluded_by = None;
            continue;
        };
        if visible.area() < 1.0 {
            nodes[i].occluded_by = None;
            continue;
        }
        let (cx, cy) = visible.center();
        let mut blocker: Option<(usize, usize)> = None;
        for (j, other) in nodes.iter().enumerate() {
            if !other.opaque || other.paint_order <= order {
                continue;
            }
            if is_descendant(nodes, j, i) {
                continue;
            }
            let Some(other_vis) = other.box_rect.intersection(&other.clip) else {
                continue;
            };
            if !other_vis.contains_point(cx, cy) {
                continue;
            }
            let overlap = visible
                .intersection(&other_vis)
                .map(|r| r.area())
                .unwrap_or(0.0);
            if (overlap / visible.area() >= 0.75 || visible.area() <= 400.0)
                && blocker.is_none_or(|(_, order)| other.paint_order > order)
            {
                blocker = Some((other.id, other.paint_order));
            }
        }
        nodes[i].occluded_by = blocker.map(|(bid, _)| bid);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MovedEntry {
    #[serde(rename = "nodeKey")]
    pub node_key: String,
    pub tag: String,
    pub name: String,
    pub dx: f32,
    pub dy: f32,
    #[serde(rename = "styleRef", skip_serializing_if = "Option::is_none")]
    pub style_ref: Option<StyleRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResizedEntry {
    #[serde(rename = "nodeKey")]
    pub node_key: String,
    pub tag: String,
    pub name: String,
    pub dw: f32,
    pub dh: f32,
    #[serde(rename = "styleRef", skip_serializing_if = "Option::is_none")]
    pub style_ref: Option<StyleRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    #[serde(rename = "fromSceneId")]
    pub from_scene_id: String,
    #[serde(rename = "toSceneId")]
    pub to_scene_id: String,
    pub capability: String,
    pub changed: bool,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub moved: Vec<MovedEntry>,
    pub resized: Vec<ResizedEntry>,
    #[serde(rename = "textChanged")]
    pub text_changed: Vec<String>,
    #[serde(rename = "occlusionChanged")]
    pub occlusion_changed: Vec<String>,
    #[serde(rename = "contrastChanged")]
    pub contrast_changed: Vec<String>,
    pub cls: f32,
    #[serde(rename = "pixelDiffRatio", skip_serializing_if = "Option::is_none")]
    pub pixel_diff_ratio: Option<f32>,
}

// Sweep the visible impact rectangles. A moved parent and child may cover the same pixels.
fn union_area(rects: &[Rect]) -> f32 {
    if rects.is_empty() {
        return 0.0;
    }
    let mut edges = Vec::with_capacity(2 * rects.len());
    let mut ys = Vec::with_capacity(2 * rects.len());
    for r in rects {
        ys.extend([r.y, r.y + r.h]);
        edges.push((r.x, r.y, r.y + r.h, 1));
        edges.push((r.x + r.w, r.y, r.y + r.h, -1));
    }
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    ys.sort_by(f32::total_cmp);
    ys.dedup();
    let mut coverage = vec![0i32; ys.len()];
    let (mut area, mut height, mut previous_x) = (0.0, 0.0, edges[0].0);
    for (x, y0, y1, delta) in edges {
        area += (x - previous_x) * height;
        previous_x = x;
        let first = ys.partition_point(|&y| y < y0);
        let end = ys.partition_point(|&y| y < y1);
        for i in first..end {
            coverage[i] += delta;
            if coverage[i] == 0 {
                height -= ys[i + 1] - ys[i];
            } else if coverage[i] == 1 && delta == 1 {
                height += ys[i + 1] - ys[i];
            }
        }
    }
    area
}

fn changed_rule(a: &SceneNode, b: &SceneNode, props: &[&str]) -> Option<StyleRef> {
    props.iter().find_map(|&prop| {
        let before = a.style_sources.get(prop);
        let after = b.style_sources.get(prop);
        if before.map(|v| &v.resolved) == after.map(|v| &v.resolved) {
            return None;
        }
        after.or(before).map(|v| v.origin.clone())
    })
}

// A changed declaration is evidence, not proof of causation. Do not blame an unrelated
// paint rule for a geometry change caused by a sibling, scrolling, or viewport size.
fn geometry_rule(
    from: &SceneFrame,
    to: &SceneFrame,
    a: &SceneNode,
    b: &SceneNode,
    props: &[&str],
) -> Option<StyleRef> {
    if let Some(src) = changed_rule(a, b, props) {
        return Some(src);
    }
    let mut old = a.parent;
    let mut new = b.parent;
    while old >= 0 && new >= 0 {
        let prev = from.nodes.get(old as usize)?;
        let next = to.nodes.get(new as usize)?;
        if prev.node_key != next.node_key {
            break;
        }
        if let Some(src) = changed_rule(
            prev,
            next,
            &[
                "column-gap",
                "row-gap",
                "grid-template-columns",
                "grid-template-rows",
                "flex-direction",
                "justify-content",
                "align-content",
                "justify-self",
                "justify-items",
                "align-items",
                "align-self",
                "aspect-ratio",
                "padding-left",
                "padding-top",
                "padding-right",
                "padding-bottom",
                "width",
                "height",
                "left",
                "top",
                "display",
                "font-size",
                "line-height",
            ],
        ) {
            return Some(src);
        }
        if prev.parent >= old || next.parent >= new {
            break;
        }
        old = prev.parent;
        new = next.parent;
    }
    if b.style_sources.is_empty() {
        return b.style_ref.clone();
    }
    None
}

pub fn diff_frames(
    from: &SceneFrame,
    to: &SceneFrame,
    pixel_diff_ratio: Option<f32>,
) -> DiffReport {
    let mut old_map: BTreeMap<&str, &SceneNode> = BTreeMap::new();
    let mut new_map: BTreeMap<&str, &SceneNode> = BTreeMap::new();
    for n in from.nodes.iter() {
        old_map.insert(n.node_key.as_str(), n);
    }
    for n in to.nodes.iter() {
        new_map.insert(n.node_key.as_str(), n);
    }

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut moved = Vec::new();
    let mut resized = Vec::new();
    let mut text_changed = Vec::new();
    let mut occlusion_changed = Vec::new();
    let mut contrast_changed = Vec::new();
    let mut impacts = Vec::new();
    let mut distance = 0.0f32;
    let viewport = Rect {
        x: 0.0,
        y: 0.0,
        w: to.viewport.width,
        h: to.viewport.height,
    };
    let vp_area = (to.viewport.width * to.viewport.height).max(1.0);
    let vp_max_dim = to.viewport.width.max(to.viewport.height).max(1.0);

    for (key, b) in &new_map {
        match old_map.get(key) {
            None => added.push((*key).to_string()),
            Some(a) => {
                let dx = r2(b.box_rect.x - a.box_rect.x);
                let dy = r2(b.box_rect.y - a.box_rect.y);
                let dw = r2(b.box_rect.w - a.box_rect.w);
                let dh = r2(b.box_rect.h - a.box_rect.h);
                if dx.abs() > 0.5 || dy.abs() > 0.5 {
                    for node in [*a, *b] {
                        if let Some(visible) = node
                            .box_rect
                            .intersection(&node.clip)
                            .and_then(|r| r.intersection(&viewport))
                        {
                            impacts.push(visible);
                            distance = distance.max(dx.abs()).max(dy.abs());
                        }
                    }
                    moved.push(MovedEntry {
                        node_key: (*key).to_string(),
                        tag: b.tag.clone(),
                        name: b.name.clone(),
                        dx,
                        dy,
                        style_ref: geometry_rule(
                            from,
                            to,
                            a,
                            b,
                            if dx.abs() >= dy.abs() {
                                &[
                                    "left",
                                    "right",
                                    "margin-left",
                                    "margin-right",
                                    "justify-self",
                                    "align-self",
                                    "position",
                                    "width",
                                ]
                            } else {
                                &[
                                    "top",
                                    "bottom",
                                    "margin-top",
                                    "margin-bottom",
                                    "align-self",
                                    "position",
                                    "height",
                                ]
                            },
                        ),
                    });
                }
                if dw.abs() > 0.5 || dh.abs() > 0.5 {
                    resized.push(ResizedEntry {
                        node_key: (*key).to_string(),
                        tag: b.tag.clone(),
                        name: b.name.clone(),
                        dw,
                        dh,
                        style_ref: geometry_rule(
                            from,
                            to,
                            a,
                            b,
                            if dw.abs() >= dh.abs() {
                                &[
                                    "width",
                                    "max-width",
                                    "min-width",
                                    "padding-left",
                                    "padding-right",
                                    "border-width",
                                    "box-sizing",
                                    "flex",
                                    "flex-grow",
                                    "flex-shrink",
                                    "align-self",
                                    "justify-self",
                                    "aspect-ratio",
                                    "font-size",
                                ]
                            } else {
                                &[
                                    "height",
                                    "max-height",
                                    "min-height",
                                    "padding-top",
                                    "padding-bottom",
                                    "align-self",
                                    "aspect-ratio",
                                    "border-width",
                                    "box-sizing",
                                    "line-height",
                                    "font-size",
                                    "width",
                                ]
                            },
                        ),
                    });
                }
                if a.name != b.name {
                    text_changed.push((*key).to_string());
                }
                let old_blocker = a
                    .occluded_by
                    .and_then(|id| from.nodes.get(id))
                    .map(|n| &n.node_key);
                let new_blocker = b
                    .occluded_by
                    .and_then(|id| to.nodes.get(id))
                    .map(|n| &n.node_key);
                if old_blocker != new_blocker {
                    occlusion_changed.push((*key).to_string());
                }
                if a.contrast != b.contrast {
                    contrast_changed.push((*key).to_string());
                }
            }
        }
    }
    for key in old_map.keys() {
        if !new_map.contains_key(key) {
            removed.push((*key).to_string());
        }
    }

    let changed = from.content_hash != to.content_hash
        || !added.is_empty()
        || !removed.is_empty()
        || !moved.is_empty()
        || !resized.is_empty()
        || !text_changed.is_empty()
        || !occlusion_changed.is_empty()
        || !contrast_changed.is_empty()
        || pixel_diff_ratio.map(|r| r > 0.0).unwrap_or(false);

    // One frame-to-frame shift score. Session windows require a longer observation history.
    let cls = (union_area(&impacts) / vp_area).clamp(0.0, 1.0) * (distance / vp_max_dim).min(1.0);
    DiffReport {
        from_scene_id: from.scene_id.clone(),
        to_scene_id: to.scene_id.clone(),
        capability: "scene".to_string(),
        changed,
        added,
        removed,
        moved,
        resized,
        text_changed,
        occlusion_changed,
        contrast_changed,
        cls: (cls * 10000.0).round() / 10000.0,
        pixel_diff_ratio,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditIssue {
    pub check: String,
    #[serde(rename = "nodeId")]
    pub node_id: usize,
    #[serde(rename = "nodeKey")]
    pub node_key: String,
    #[serde(rename = "otherId", skip_serializing_if = "Option::is_none")]
    pub other_id: Option<usize>,
    pub detail: String,
    #[serde(rename = "box")]
    pub box_rect: Rect,
    #[serde(rename = "styleRef", skip_serializing_if = "Option::is_none")]
    pub style_ref: Option<StyleRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditReport {
    #[serde(rename = "sceneId")]
    pub scene_id: String,
    #[serde(rename = "tabId")]
    pub tab_id: String,
    pub capability: String,
    pub issues: Vec<AuditIssue>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(rename = "skippedChecks")]
    pub skipped_checks: Vec<String>,
}

pub fn audit_frame(
    frame: &SceneFrame,
    prev: Option<&SceneFrame>,
    checks: &[String],
    min_apca: f32,
    min_wcag: f32,
    min_hit_px: f32,
) -> AuditReport {
    const MAX_ISSUES: usize = 512;
    let supported = [
        "overlap",
        "clip",
        "contrast",
        "orphan",
        "hit_target",
        "cls",
        "occluded",
    ];
    let wanted: BTreeSet<&str> = if checks.is_empty() {
        supported.into_iter().collect()
    } else {
        checks.iter().map(|s| s.as_str()).collect()
    };

    let mut issues = Vec::new();
    let vp_rect = Rect {
        x: 0.0,
        y: 0.0,
        w: frame.viewport.width,
        h: frame.viewport.height,
    };

    'nodes: for i in 0..frame.nodes.len() {
        if issues.len() > MAX_ISSUES {
            break;
        }
        let n = &frame.nodes[i];
        if wanted.contains("hit_target")
            && n.interactive
            && (n.box_rect.w < min_hit_px || n.box_rect.h < min_hit_px)
        {
            issues.push(AuditIssue {
                check: "hit_target".into(),
                node_id: n.id,
                node_key: n.node_key.clone(),
                other_id: None,
                detail: format!(
                    "{:.1}x{:.1}px < {:.0}px",
                    n.box_rect.w, n.box_rect.h, min_hit_px
                ),
                box_rect: n.box_rect,
                style_ref: n.source_for(if n.box_rect.h < n.box_rect.w {
                    &["height", "min-height", "max-height", "padding-top"]
                } else {
                    &["width", "min-width", "max-width", "padding-left"]
                }),
            });
        }
        if wanted.contains("occluded") && n.interactive {
            if let Some(blocker) = n.occluded_by {
                issues.push(AuditIssue {
                    check: "occluded".into(),
                    node_id: n.id,
                    node_key: n.node_key.clone(),
                    other_id: Some(blocker),
                    detail: format!("occluded by node {blocker}"),
                    box_rect: n.box_rect,
                    style_ref: n.source_for(&["z-index", "position"]),
                });
            }
        }
        if wanted.contains("clip") && n.box_rect.area() > 0.0 {
            // Ordinary vertical document scrolling does not clip the content itself.
            let outside_vp = n.box_rect.x < -1.0 || n.box_rect.x + n.box_rect.w > vp_rect.w + 1.0;
            let outside_clip = n.clip != vp_rect
                && (n.box_rect.x < n.clip.x - 1.0
                    || n.box_rect.y < n.clip.y - 1.0
                    || n.box_rect.x + n.box_rect.w > n.clip.x + n.clip.w + 1.0
                    || n.box_rect.y + n.box_rect.h > n.clip.y + n.clip.h + 1.0);
            let clipped_text = n.text.as_ref().is_some_and(|t| t.clipped);
            if outside_vp || outside_clip || clipped_text {
                issues.push(AuditIssue {
                    check: "clip".into(),
                    node_id: n.id,
                    node_key: n.node_key.clone(),
                    other_id: None,
                    detail: if clipped_text {
                        "text clipped by overflow"
                    } else if outside_clip {
                        "clipped by ancestor bounds"
                    } else {
                        "extends outside viewport"
                    }
                    .into(),
                    box_rect: n.box_rect,
                    style_ref: n.source_for(&[
                        "overflow",
                        "height",
                        "width",
                        "max-height",
                        "max-width",
                    ]),
                });
            }
        }
        if wanted.contains("contrast") && !n.name.is_empty() {
            if let Some(c) = &n.contrast {
                if c.worst_stop_wcag < min_wcag || c.apca < min_apca {
                    issues.push(AuditIssue {
                        check: "contrast".into(),
                        node_id: n.id,
                        node_key: n.node_key.clone(),
                        other_id: None,
                        detail: format!(
                            "WCAG {:.2} (min {:.1}), APCA {:.1} (min {:.0}) fg={} bg={}",
                            c.worst_stop_wcag, min_wcag, c.apca, min_apca, c.fg, c.bg
                        ),
                        box_rect: n.box_rect,
                        style_ref: n.source_for(&["color", "background-color", "opacity"]),
                    });
                }
            }
        }
        if wanted.contains("orphan") {
            if let Some(t) = &n.text {
                if t.last_line_wrapped
                    && t.lines >= 2
                    && t.last_line_words == 1
                    && t.prev_line_width > 0.0
                    && t.last_line_width < t.prev_line_width * 0.35
                {
                    issues.push(AuditIssue {
                        check: "orphan".into(),
                        node_id: n.id,
                        node_key: n.node_key.clone(),
                        other_id: None,
                        detail: format!(
                            "{} lines with 1-word orphan ({:.0}px vs {:.0}px)",
                            t.lines, t.last_line_width, t.prev_line_width
                        ),
                        box_rect: n.box_rect,
                        style_ref: n.source_for(&[
                            "width",
                            "max-width",
                            "font-size",
                            "font-family",
                        ]),
                    });
                }
            }
        }
        if wanted.contains("overlap") && n.interactive {
            let Some(visible) = n.box_rect.intersection(&n.clip) else {
                continue;
            };
            for j in (i + 1)..frame.nodes.len() {
                if issues.len() > MAX_ISSUES {
                    break 'nodes;
                }
                let m = &frame.nodes[j];
                if !m.interactive {
                    continue;
                }
                if let Some(ov) = visible
                    .intersection(&m.box_rect)
                    .and_then(|r| r.intersection(&m.clip))
                {
                    if ov.w > 1.0
                        && ov.h > 1.0
                        && !is_descendant(&frame.nodes, i, j)
                        && !is_descendant(&frame.nodes, j, i)
                    {
                        issues.push(AuditIssue {
                            check: "overlap".into(),
                            node_id: n.id,
                            node_key: n.node_key.clone(),
                            other_id: Some(m.id),
                            detail: format!("overlaps node {} by {:.1}x{:.1}px", m.id, ov.w, ov.h),
                            box_rect: ov,
                            style_ref: n
                                .source_for(&["left", "top", "position", "width", "height"]),
                        });
                    }
                }
            }
        }
    }

    if wanted.contains("cls") {
        if let Some(previous) = prev {
            let diff = diff_frames(previous, frame, None);
            if diff.cls > 0.05 {
                issues.push(AuditIssue {
                    check: "cls".into(),
                    node_id: 0,
                    node_key: "document".into(),
                    other_id: None,
                    detail: format!(
                        "CLS {:.4} > 0.05 across {} moved nodes",
                        diff.cls,
                        diff.moved.len()
                    ),
                    box_rect: vp_rect,
                    style_ref: diff.moved.first().and_then(|m| m.style_ref.clone()),
                });
            }
        }
    }

    let truncated = issues.len() > MAX_ISSUES;
    issues.truncate(MAX_ISSUES);
    let skipped_checks = wanted
        .into_iter()
        .filter(|check| !supported.contains(check) || (*check == "cls" && prev.is_none()))
        .map(str::to_owned)
        .collect();
    AuditReport {
        scene_id: frame.scene_id.clone(),
        tab_id: frame.tab_id.clone(),
        capability: "scene".into(),
        issues,
        truncated,
        skipped_checks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(
        id: usize,
        parent: isize,
        key: &str,
        rect: Rect,
        order: usize,
        interactive: bool,
        opaque: bool,
    ) -> SceneNode {
        SceneNode {
            id,
            parent,
            node_key: key.into(),
            tag: if interactive {
                "button".into()
            } else {
                "div".into()
            },
            role: if interactive {
                "button".into()
            } else {
                "generic".into()
            },
            name: key.into(),
            box_rect: rect,
            clip: Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            },
            paint_order: order,
            occluded_by: None,
            interactive,
            focusable: interactive,
            pointer_events: true,
            disabled: false,
            opaque,
            text: None,
            contrast: None,
            style_ref: Some(StyleRef {
                sheet: "inline".into(),
                rule: key.into(),
                property: None,
            }),
            style_sources: Arc::default(),
            locator: None,
            mark: None,
        }
    }

    #[test]
    fn sweep_equals_cell_count_for_every_pair_on_a_three_by_three_grid() {
        let mut cases = vec![];
        for x in 0..=3 {
            for y in 0..=3 {
                for right in x..=3 {
                    for bottom in y..=3 {
                        let r = Rect {
                            x: x as f32,
                            y: y as f32,
                            w: (right - x) as f32,
                            h: (bottom - y) as f32,
                        };
                        let mut bits = 0u16;
                        for i in x..right {
                            for j in y..bottom {
                                bits |= 1 << (3 * i + j);
                            }
                        }
                        cases.push((r, bits));
                    }
                }
            }
        }
        for &(a, mask) in &cases {
            for &(b, other) in &cases {
                assert_eq!(union_area(&[a, b]), (mask | other).count_ones() as f32);
                assert_eq!(a.intersection(&b), b.intersection(&a));
                assert_eq!(a.intersection(&b).is_some(), mask & other != 0);
            }
        }
    }

    #[test]
    fn wcag_and_apca_distinguish_high_and_low_contrast() {
        let hi = wcag_contrast(Rgba::WHITE, Rgba::BLACK);
        let lo = wcag_contrast(
            Rgba {
                r: 120,
                g: 120,
                b: 120,
                a: 255,
            },
            Rgba {
                r: 100,
                g: 100,
                b: 100,
                a: 255,
            },
        );
        assert!(hi > 20.0 && lo < 1.5, "hi={hi} lo={lo}");
        assert!(apca_lc(Rgba::WHITE, Rgba::BLACK) > 100.0);
        assert!(
            apca_lc(
                Rgba {
                    r: 120,
                    g: 120,
                    b: 120,
                    a: 255
                },
                Rgba {
                    r: 100,
                    g: 100,
                    b: 100,
                    a: 255
                }
            ) < 15.0
        );
    }

    #[test]
    fn occlusion_and_audit_catch_modal_blocker_overlap_clip_and_contrast() {
        let mut nodes = vec![
            node(
                0,
                -1,
                "btn_behind",
                Rect {
                    x: 10.0,
                    y: 10.0,
                    w: 16.0,
                    h: 16.0,
                },
                1,
                true,
                true,
            ),
            node(
                1,
                -1,
                "modal",
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 200.0,
                    h: 200.0,
                },
                5,
                false,
                true,
            ),
            node(
                2,
                -1,
                "clipped",
                Rect {
                    x: 780.0,
                    y: 10.0,
                    w: 80.0,
                    h: 30.0,
                },
                6,
                true,
                true,
            ),
        ];
        nodes[0].contrast = Some(contrast_over_colors(
            Rgba {
                r: 110,
                g: 110,
                b: 110,
                a: 255,
            },
            &[Rgba {
                r: 100,
                g: 100,
                b: 100,
                a: 255,
            }],
        ));
        nodes[2].text = Some(TextMetrics {
            lines: 2,
            last_line_wrapped: true,
            clipped: false,
            font_family: "Inter".into(),
            size_px: 14.0,
            line_height_px: 20.0,
            last_line_words: 1,
            last_line_width: 24.0,
            prev_line_width: 200.0,
        });
        compute_occlusion(&mut nodes);
        assert_eq!(nodes[0].occluded_by, Some(1));
        assert_eq!(nodes[1].occluded_by, None);
        let frame = SceneFrame {
            scene_id: "s1".into(),
            tab_id: "t1".into(),
            frame_seq: 1,
            clock_ms: 0.0,
            clock_mode: ClockMode::Manual,
            viewport: Viewport {
                width: 800.0,
                height: 600.0,
                dpr: 2.0,
            },
            content_hash: SceneFrame::compute_hash(&nodes, &DisplayList::default()),
            rasterized: false,
            capability: "scene".into(),
            nodes: Arc::new(nodes),
            display_list: Arc::default(),
        };
        let report = audit_frame(&frame, None, &[], 45.0, 4.5, 24.0);
        let checks: BTreeSet<&str> = report.issues.iter().map(|i| i.check.as_str()).collect();
        for expected in ["hit_target", "occluded", "clip", "contrast", "orphan"] {
            assert!(
                checks.contains(expected),
                "missing {expected} in {:?}",
                checks
            );
        }
        assert_eq!(report.skipped_checks, ["cls"]);
    }

    #[test]
    fn overlap_uses_visible_boxes_and_caps_reports() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 30.0,
        };
        let mut frame = SceneFrame {
            scene_id: "s".into(),
            tab_id: "t".into(),
            frame_seq: 1,
            clock_ms: 0.0,
            clock_mode: ClockMode::Manual,
            viewport: Viewport {
                width: 800.0,
                height: 600.0,
                dpr: 1.0,
            },
            content_hash: "".into(),
            rasterized: false,
            capability: "scene".into(),
            nodes: Arc::new(
                (0..50)
                    .map(|i| node(i, -1, &i.to_string(), rect, i, true, true))
                    .collect(),
            ),
            display_list: Arc::default(),
        };
        let check = |frame: &SceneFrame| {
            audit_frame(
                frame,
                None,
                &["overlap".into(), "unknown".into()],
                0.0,
                1.0,
                0.0,
            )
        };
        let report = check(&frame);
        assert_eq!(report.issues.len(), 512);
        assert_eq!(serde_json::to_value(&report).unwrap()["truncated"], true);
        assert_eq!(report.skipped_checks, ["unknown"]);
        let nodes = Arc::make_mut(&mut frame.nodes);
        nodes.truncate(2);
        nodes[0].clip.w = 50.0;
        nodes[1].clip.x = 50.0;
        assert!(check(&frame).issues.is_empty());
    }

    #[test]
    fn diff_detects_move_cls_and_style_cause() {
        let vp = Viewport {
            width: 800.0,
            height: 600.0,
            dpr: 2.0,
        };
        let a = SceneFrame {
            scene_id: "s1".into(),
            tab_id: "t".into(),
            frame_seq: 1,
            clock_ms: 0.0,
            clock_mode: ClockMode::Manual,
            viewport: vp,
            content_hash: "a".into(),
            rasterized: false,
            capability: "scene".into(),
            nodes: Arc::new(vec![node(
                0,
                -1,
                "#cta",
                Rect {
                    x: 100.0,
                    y: 100.0,
                    w: 200.0,
                    h: 100.0,
                },
                1,
                true,
                true,
            )]),
            display_list: Arc::default(),
        };
        let b = SceneFrame {
            scene_id: "s2".into(),
            tab_id: "t".into(),
            frame_seq: 2,
            clock_ms: 16.0,
            clock_mode: ClockMode::Manual,
            viewport: vp,
            content_hash: "b".into(),
            rasterized: false,
            capability: "scene".into(),
            nodes: Arc::new(vec![node(
                0,
                -1,
                "#cta",
                Rect {
                    x: 100.0,
                    y: 260.0,
                    w: 200.0,
                    h: 100.0,
                },
                1,
                true,
                true,
            )]),
            display_list: Arc::default(),
        };
        let diff = diff_frames(&a, &b, None);
        assert!(diff.changed);
        assert_eq!(diff.moved.len(), 1);
        assert_eq!(diff.moved[0].dy, 160.0);
        assert_eq!(diff.cls, 0.0167);
        assert_eq!(diff.moved[0].style_ref.as_ref().unwrap().rule, "#cta");

        let mut a = a;
        let mut b = b;
        for frame in [&mut a, &mut b] {
            let mut second = frame.nodes[0].clone();
            second.node_key = "#same-box".into();
            second.id = 1;
            Arc::make_mut(&mut frame.nodes).push(second);
        }
        assert_eq!(
            diff_frames(&a, &b, None).cls,
            0.0167,
            "double-counted impact"
        );
        for frame in [&mut a, &mut b] {
            for n in Arc::make_mut(&mut frame.nodes) {
                n.box_rect.x = 850.0;
            }
        }
        assert_eq!(diff_frames(&a, &b, None).cls, 0.0, "offscreen impact");
    }
}
