use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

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
        Self { x: 0.0, y: 0.0, w: 0.0, h: 0.0 }
    }

    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        if x1 > x0 && y1 > y0 {
            Some(Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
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
    pub const TRANSPARENT: Self = Self { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Self = Self { r: 0, g: 0, b: 0, a: 255 };
    pub const WHITE: Self = Self { r: 255, g: 255, b: 255, a: 255 };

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
}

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
    pub opaque: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<TextMetrics>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contrast: Option<ContrastMetrics>,
    #[serde(rename = "styleRef", skip_serializing_if = "Option::is_none")]
    pub style_ref: Option<StyleRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
    #[serde(rename = "mark", skip_serializing_if = "Option::is_none")]
    pub mark: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayList {
    pub viewport: Viewport,
    pub background: Rgba,
    pub items: Vec<DisplayItem>,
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
    TextLine {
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
    pub nodes: Vec<SceneNode>,
    #[serde(skip)]
    pub display_list: DisplayList,
}

impl SceneFrame {
    pub fn compute_hash(nodes: &[SceneNode], viewport: Viewport) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&viewport.width.to_le_bytes());
        hasher.update(&viewport.height.to_le_bytes());
        hasher.update(&viewport.dpr.to_le_bytes());
        for n in nodes {
            hasher.update(n.node_key.as_bytes());
            hasher.update(n.tag.as_bytes());
            hasher.update(n.name.as_bytes());
            hasher.update(&n.box_rect.x.to_le_bytes());
            hasher.update(&n.box_rect.y.to_le_bytes());
            hasher.update(&n.box_rect.w.to_le_bytes());
            hasher.update(&n.box_rect.h.to_le_bytes());
            hasher.update(&[n.interactive as u8, n.opaque as u8]);
            if let Some(occ) = n.occluded_by {
                hasher.update(&(occ as u64).to_le_bytes());
            }
            if let Some(c) = &n.contrast {
                hasher.update(c.fg.as_bytes());
                hasher.update(c.bg.as_bytes());
            }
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
            .filter(|n| n.clip.contains_point(x, y) && n.box_rect.contains_point(x, y))
            .max_by_key(|n| n.paint_order)
    }
}

fn r2(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

impl Default for DisplayList {
    fn default() -> Self {
        Self {
            viewport: Viewport { width: 0.0, height: 0.0, dpr: 1.0 },
            background: Rgba::WHITE,
            items: Vec::new(),
        }
    }
}

/// sRGB relative luminance per WCAG 2.1.
pub fn relative_luminance(c: Rgba) -> f32 {
    let lin = |u: u8| -> f32 {
        let s = u as f32 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG 2.1 contrast ratio in [1, 21].
pub fn wcag_contrast(fg: Rgba, bg: Rgba) -> f32 {
    let l1 = relative_luminance(fg.over(bg));
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 > l2 { (l1, l2) } else { (l2, l1) };
    ((hi + 0.05) / (lo + 0.05) * 100.0).round() / 100.0
}

/// APCA (0.0.98G-4g) absolute Lc value in [0, 108].
pub fn apca_lc(fg: Rgba, bg: Rgba) -> f32 {
    let fg_eff = fg.over(bg);
    let y = |c: Rgba| -> f32 {
        let p = |u: u8| (u as f32 / 255.0).powf(2.4);
        0.2126729 * p(c.r) + 0.7151522 * p(c.g) + 0.0721750 * p(c.b)
    };
    let clamp_blk = |v: f32| if v > 0.022 { v } else { v + (0.022 - v).powf(1.414) };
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
    (lc.abs().min(108.0) * 10.0).round() / 10.0
}

pub fn contrast_over_colors(fg: Rgba, bg_stops: &[Rgba]) -> ContrastMetrics {
    let fallback = Rgba::WHITE;
    let rep = if bg_stops.is_empty() { fallback } else { bg_stops[0] };
    let mut worst_wcag = wcag_contrast(fg, rep);
    let mut min_apca = apca_lc(fg, rep);
    let mut worst_bg = rep;
    for &stop in bg_stops.iter().skip(1) {
        let w = wcag_contrast(fg, stop);
        let a = apca_lc(fg, stop);
        if w < worst_wcag {
            worst_wcag = w;
            worst_bg = stop;
        }
        if a < min_apca {
            min_apca = a;
        }
    }
    let fg_eff = fg.over(worst_bg);
    ContrastMetrics {
        fg: fg_eff.hex(),
        bg: worst_bg.hex(),
        apca: min_apca,
        wcag: wcag_contrast(fg_eff, worst_bg),
        worst_stop_wcag: worst_wcag,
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
        cur = nodes[idx].parent;
        guard += 1;
    }
    false
}

/// Computes `occludedBy` using actual paint order and clip rects.
pub fn compute_occlusion(nodes: &mut [SceneNode]) {
    let snapshot: Vec<(usize, isize, Rect, Rect, usize, bool)> = nodes
        .iter()
        .map(|n| (n.id, n.parent, n.box_rect, n.clip, n.paint_order, n.opaque))
        .collect();

    for i in 0..nodes.len() {
        let (id, _parent, rect, clip, order, _opaque) = snapshot[i];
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
        for j in 0..snapshot.len() {
            if i == j {
                continue;
            }
            let (other_id, _, other_rect, other_clip, other_order, other_opaque) = snapshot[j];
            if !other_opaque || other_order <= order {
                continue;
            }
            if is_descendant(nodes, j, i) {
                continue;
            }
            let Some(other_vis) = other_rect.intersection(&other_clip) else {
                continue;
            };
            if !other_vis.contains_point(cx, cy) {
                continue;
            }
            let overlap = visible.intersection(&other_vis).map(|r| r.area()).unwrap_or(0.0);
            if overlap / visible.area() >= 0.75 || (visible.area() <= 400.0 && other_vis.contains_point(cx, cy)) {
                if blocker.map(|(_, bo)| other_order > bo).unwrap_or(true) {
                    blocker = Some((other_id, other_order));
                }
            }
        }
        let _ = id;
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

pub fn diff_frames(from: &SceneFrame, to: &SceneFrame, pixel_diff_ratio: Option<f32>) -> DiffReport {
    let mut old_map: BTreeMap<&str, &SceneNode> = BTreeMap::new();
    let mut new_map: BTreeMap<&str, &SceneNode> = BTreeMap::new();
    for n in &from.nodes {
        old_map.insert(n.node_key.as_str(), n);
    }
    for n in &to.nodes {
        new_map.insert(n.node_key.as_str(), n);
    }

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut moved = Vec::new();
    let mut resized = Vec::new();
    let mut text_changed = Vec::new();
    let mut occlusion_changed = Vec::new();
    let mut contrast_changed = Vec::new();
    let mut cls = 0.0f32;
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
                    let dist = (dx * dx + dy * dy).sqrt() / vp_max_dim;
                    let impact = (a.box_rect.area().max(b.box_rect.area()) / vp_area).min(1.0);
                    cls += impact * dist;
                    moved.push(MovedEntry {
                        node_key: (*key).to_string(),
                        tag: b.tag.clone(),
                        name: b.name.clone(),
                        dx,
                        dy,
                        style_ref: b.style_ref.clone(),
                    });
                }
                if dw.abs() > 0.5 || dh.abs() > 0.5 {
                    resized.push(ResizedEntry {
                        node_key: (*key).to_string(),
                        tag: b.tag.clone(),
                        name: b.name.clone(),
                        dw,
                        dh,
                        style_ref: b.style_ref.clone(),
                    });
                }
                if a.name != b.name {
                    text_changed.push((*key).to_string());
                }
                if a.occluded_by != b.occluded_by {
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

    let changed = !added.is_empty()
        || !removed.is_empty()
        || !moved.is_empty()
        || !resized.is_empty()
        || !text_changed.is_empty()
        || !occlusion_changed.is_empty()
        || !contrast_changed.is_empty()
        || pixel_diff_ratio.map(|r| r > 0.0).unwrap_or(false);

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
    let wanted: BTreeSet<&str> = if checks.is_empty() {
        ["overlap", "clip", "contrast", "orphan", "hit_target", "cls", "occluded"]
            .into_iter()
            .collect()
    } else {
        checks.iter().map(|s| s.as_str()).collect()
    };

    let mut issues = Vec::new();
    let vp_rect = Rect { x: 0.0, y: 0.0, w: frame.viewport.width, h: frame.viewport.height };

    for i in 0..frame.nodes.len() {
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
                detail: format!("{:.1}x{:.1}px < {:.0}px", n.box_rect.w, n.box_rect.h, min_hit_px),
                box_rect: n.box_rect,
                style_ref: n.style_ref.clone(),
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
                    style_ref: n.style_ref.clone(),
                });
            }
        }
        if wanted.contains("clip") && n.box_rect.area() > 0.0 {
            let outside_vp = n.box_rect.x < -1.0
                || n.box_rect.y < -1.0
                || n.box_rect.x + n.box_rect.w > vp_rect.w + 1.0
                || n.box_rect.y + n.box_rect.h > vp_rect.h + 1.0;
            let outside_clip = n.box_rect.x < n.clip.x - 1.0
                || n.box_rect.y < n.clip.y - 1.0
                || n.box_rect.x + n.box_rect.w > n.clip.x + n.clip.w + 1.0
                || n.box_rect.y + n.box_rect.h > n.clip.y + n.clip.h + 1.0;
            if (outside_vp && n.tag != "html" && n.tag != "body" && n.tag != "main") || outside_clip {
                issues.push(AuditIssue {
                    check: "clip".into(),
                    node_id: n.id,
                    node_key: n.node_key.clone(),
                    other_id: None,
                    detail: if outside_clip { "clipped by ancestor bounds" } else { "extends outside viewport" }.into(),
                    box_rect: n.box_rect,
                    style_ref: n.style_ref.clone(),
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
                        detail: format!("WCAG {:.2} (min {:.1}), APCA {:.1} (min {:.0}) fg={} bg={}", c.worst_stop_wcag, min_wcag, c.apca, min_apca, c.fg, c.bg),
                        box_rect: n.box_rect,
                        style_ref: n.style_ref.clone(),
                    });
                }
            }
        }
        if wanted.contains("orphan") {
            if let Some(t) = &n.text {
                if t.lines >= 2 && t.last_line_words == 1 && t.prev_line_width > 0.0 && t.last_line_width < t.prev_line_width * 0.35 {
                    issues.push(AuditIssue {
                        check: "orphan".into(),
                        node_id: n.id,
                        node_key: n.node_key.clone(),
                        other_id: None,
                        detail: format!("{} lines with 1-word orphan ({:.0}px vs {:.0}px)", t.lines, t.last_line_width, t.prev_line_width),
                        box_rect: n.box_rect,
                        style_ref: n.style_ref.clone(),
                    });
                }
            }
        }
        if wanted.contains("overlap") && n.interactive && n.box_rect.area() > 0.0 {
            for j in (i + 1)..frame.nodes.len() {
                let m = &frame.nodes[j];
                if !m.interactive || m.box_rect.area() == 0.0 {
                    continue;
                }
                if is_descendant(&frame.nodes, i, j) || is_descendant(&frame.nodes, j, i) {
                    continue;
                }
                if let Some(ov) = n.box_rect.intersection(&m.box_rect) {
                    if ov.w > 1.0 && ov.h > 1.0 {
                        issues.push(AuditIssue {
                            check: "overlap".into(),
                            node_id: n.id,
                            node_key: n.node_key.clone(),
                            other_id: Some(m.id),
                            detail: format!("overlaps node {} by {:.1}x{:.1}px", m.id, ov.w, ov.h),
                            box_rect: ov,
                            style_ref: n.style_ref.clone(),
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
                    detail: format!("CLS {:.4} > 0.05 across {} moved nodes", diff.cls, diff.moved.len()),
                    box_rect: vp_rect,
                    style_ref: diff.moved.first().and_then(|m| m.style_ref.clone()),
                });
            }
        }
    }

    AuditReport {
        scene_id: frame.scene_id.clone(),
        tab_id: frame.tab_id.clone(),
        capability: "scene".into(),
        issues,
        skipped_checks: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: usize, parent: isize, key: &str, rect: Rect, order: usize, interactive: bool, opaque: bool) -> SceneNode {
        SceneNode {
            id,
            parent,
            node_key: key.into(),
            tag: if interactive { "button".into() } else { "div".into() },
            role: if interactive { "button".into() } else { "generic".into() },
            name: key.into(),
            box_rect: rect,
            clip: Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 },
            paint_order: order,
            occluded_by: None,
            interactive,
            focusable: interactive,
            opaque,
            text: None,
            contrast: None,
            style_ref: Some(StyleRef { sheet: "inline".into(), rule: key.into() }),
            locator: None,
            mark: None,
        }
    }

    #[test]
    fn wcag_and_apca_distinguish_high_and_low_contrast() {
        let hi = wcag_contrast(Rgba::WHITE, Rgba::BLACK);
        let lo = wcag_contrast(Rgba { r: 120, g: 120, b: 120, a: 255 }, Rgba { r: 100, g: 100, b: 100, a: 255 });
        assert!(hi > 20.0 && lo < 1.5, "hi={hi} lo={lo}");
        assert!(apca_lc(Rgba::WHITE, Rgba::BLACK) > 100.0);
        assert!(apca_lc(Rgba { r: 120, g: 120, b: 120, a: 255 }, Rgba { r: 100, g: 100, b: 100, a: 255 }) < 15.0);
    }

    #[test]
    fn occlusion_and_audit_catch_modal_blocker_overlap_clip_and_contrast() {
        let mut nodes = vec![
            node(0, -1, "btn_behind", Rect { x: 10.0, y: 10.0, w: 16.0, h: 16.0 }, 1, true, true),
            node(1, -1, "modal", Rect { x: 0.0, y: 0.0, w: 200.0, h: 200.0 }, 5, false, true),
            node(2, -1, "clipped", Rect { x: 780.0, y: 10.0, w: 80.0, h: 30.0 }, 6, true, true),
        ];
        nodes[0].contrast = Some(contrast_over_colors(
            Rgba { r: 110, g: 110, b: 110, a: 255 },
            &[Rgba { r: 100, g: 100, b: 100, a: 255 }],
        ));
        nodes[2].text = Some(TextMetrics {
            lines: 2,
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
            viewport: Viewport { width: 800.0, height: 600.0, dpr: 2.0 },
            content_hash: SceneFrame::compute_hash(&nodes, Viewport { width: 800.0, height: 600.0, dpr: 2.0 }),
            rasterized: false,
            capability: "scene".into(),
            nodes,
            display_list: DisplayList::default(),
        };
        let report = audit_frame(&frame, None, &[], 45.0, 4.5, 24.0);
        let checks: BTreeSet<&str> = report.issues.iter().map(|i| i.check.as_str()).collect();
        for expected in ["hit_target", "occluded", "clip", "contrast", "orphan"] {
            assert!(checks.contains(expected), "missing {expected} in {:?}", checks);
        }
        assert!(report.skipped_checks.is_empty());
    }

    #[test]
    fn diff_detects_move_cls_and_style_cause() {
        let vp = Viewport { width: 800.0, height: 600.0, dpr: 2.0 };
        let a = SceneFrame {
            scene_id: "s1".into(), tab_id: "t".into(), frame_seq: 1, clock_ms: 0.0, clock_mode: ClockMode::Manual,
            viewport: vp, content_hash: "a".into(), rasterized: false, capability: "scene".into(),
            nodes: vec![node(0, -1, "#cta", Rect { x: 100.0, y: 100.0, w: 200.0, h: 100.0 }, 1, true, true)],
            display_list: DisplayList::default(),
        };
        let b = SceneFrame {
            scene_id: "s2".into(), tab_id: "t".into(), frame_seq: 2, clock_ms: 16.0, clock_mode: ClockMode::Manual,
            viewport: vp, content_hash: "b".into(), rasterized: false, capability: "scene".into(),
            nodes: vec![node(0, -1, "#cta", Rect { x: 100.0, y: 260.0, w: 200.0, h: 100.0 }, 1, true, true)],
            display_list: DisplayList::default(),
        };
        let diff = diff_frames(&a, &b, None);
        assert!(diff.changed);
        assert_eq!(diff.moved.len(), 1);
        assert_eq!(diff.moved[0].dy, 160.0);
        assert!(diff.cls > 0.0);
        assert_eq!(diff.moved[0].style_ref.as_ref().unwrap().rule, "#cta");
    }
}
