pub mod css;
pub mod dom;
pub mod text;

use css::{resolve_style, ComputedStyle, DisplayMode, GridTrack, LengthVal, PositionMode, Stylesheet, TrackVal};
use dom::{DomArena, NodeId, NodeKind};
use scene_ir::{
    compute_occlusion, contrast_over_colors, ClockMode, DisplayItem, DisplayList, Rect, Rgba,
    SceneFrame, SceneNode, TextMetrics, Viewport,
};
use std::collections::BTreeMap;
use taffy::prelude::*;
use taffy::style::Overflow;

pub struct LayoutInput<'a> {
    pub dom: &'a DomArena,
    pub extra_css: &'a [(String, String)],
    pub tab_id: &'a str,
    pub scene_id: &'a str,
    pub frame_seq: u64,
    pub clock_ms: f64,
    pub clock_mode: ClockMode,
    pub viewport: Viewport,
    pub scroll_x: f32,
    pub scroll_y: f32,
}

struct MeasureCtx {
    text: String,
    font_family: String,
    font_size: f32,
    font_weight: u16,
    line_height: f32,
    is_input: bool,
}

pub fn build_scene(input: LayoutInput<'_>) -> SceneFrame {
    let mut sheets: Vec<Stylesheet> = Vec::new();
    let mut order = 0usize;
    for (name, css_text) in input.dom.stylesheets() {
        let s = css::parse_stylesheet(&name, &css_text, order);
        order += s.rules.len();
        sheets.push(s);
    }
    for (name, css_text) in input.extra_css {
        let s = css::parse_stylesheet(name, css_text, order);
        order += s.rules.len();
        sheets.push(s);
    }

    let vw = input.viewport.width;
    let vh = input.viewport.height;
    let root_id = input.dom.find_first_tag("html").unwrap_or(input.dom.doc_id);
    let mut styles: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
    let base = ComputedStyle::default();
    compute_styles_rec(input.dom, root_id, &sheets, &base, vw, vh, &mut styles);

    let mut taffy: TaffyTree<MeasureCtx> = TaffyTree::new();
    let mut dom_to_taffy: BTreeMap<NodeId, taffy::NodeId> = BTreeMap::new();

    let body_id = input.dom.find_first_tag("body").unwrap_or(root_id);
    let root_style = styles.get(&body_id).cloned().unwrap_or_default();
    let page_bg = {
        let html_bg = styles.get(&root_id).map(|s| s.background_color).unwrap_or(Rgba::TRANSPARENT);
        if root_style.background_color.a > 0 {
            root_style.background_color
        } else if html_bg.a > 0 {
            html_bg
        } else {
            Rgba::WHITE
        }
    };

    let taffy_root = build_taffy_node(input.dom, body_id, &styles, &mut taffy, &mut dom_to_taffy, true, vw, vh);
    let avail = Size { width: AvailableSpace::Definite(vw), height: AvailableSpace::Definite(vh) };
    taffy.compute_layout_with_measure(taffy_root, avail, |inputs, _nid, ctx, style| {
      taffy::compute_leaf_layout(inputs, style, |_, _| 0.0, |known, available| {
        let Some(m) = ctx else { return Size::ZERO };
        if m.is_input {
            return Size { width: known.width.unwrap_or(140.0), height: known.height.unwrap_or(26.0) };
        }
        let max_w = known.width.or(match available.width {
            AvailableSpace::Definite(w) => Some(w),
            _ => None,
        });
        let wrapped = text::wrap_text(&m.text, max_w, &m.font_family, m.font_size, m.font_weight, m.line_height);
        Size {
            width: known.width.unwrap_or(wrapped.max_line_width.ceil()),
            height: known.height.unwrap_or(wrapped.total_height.ceil()),
        }
      })
    }).expect("valid taffy root");

    let mut nodes: Vec<SceneNode> = Vec::new();
    let mut display_items: Vec<DisplayItem> = Vec::new();
    let vp_clip = Rect { x: 0.0, y: 0.0, w: vw, h: vh };
    let mut paint_order = 0usize;
    let mut pending_z: Vec<(i32, usize, NodeId, isize, Rect, Rect, Vec<Rgba>, f32)> = Vec::new();

    collect_scene_nodes(
        input.dom, body_id, -1, -input.scroll_x, -input.scroll_y, vp_clip, vec![page_bg], 1.0,
        &styles, &taffy, &dom_to_taffy, &mut nodes, &mut display_items, &mut paint_order, &mut pending_z,
    );

    if !pending_z.is_empty() {
        pending_z.sort_by_key(|item| (item.0, item.1));
        for (_z, _seq, dom_id, parent_idx, origin, clip, bg_stops, alpha) in pending_z {
            paint_positioned_subtree(
                input.dom, dom_id, parent_idx, origin.x, origin.y, clip, bg_stops, alpha,
                &styles, &taffy, &dom_to_taffy, &mut nodes, &mut display_items, &mut paint_order,
            );
        }
    }

    compute_occlusion(&mut nodes);
    let content_hash = SceneFrame::compute_hash(&nodes, input.viewport);

    SceneFrame {
        scene_id: input.scene_id.to_string(),
        tab_id: input.tab_id.to_string(),
        frame_seq: input.frame_seq,
        clock_ms: input.clock_ms,
        clock_mode: input.clock_mode,
        viewport: input.viewport,
        content_hash,
        rasterized: false,
        capability: "scene".to_string(),
        nodes,
        display_list: DisplayList { viewport: input.viewport, background: page_bg, items: display_items },
    }
}

fn compute_styles_rec(
    dom: &DomArena,
    id: NodeId,
    sheets: &[Stylesheet],
    parent: &ComputedStyle,
    vw: f32,
    vh: f32,
    out: &mut BTreeMap<NodeId, ComputedStyle>,
) {
    let style = resolve_style(dom, id, sheets, parent, vw, vh);
    let children = dom.nodes[id].children.clone();
    out.insert(id, style.clone());
    for c in children {
        if dom.tag_name(c).is_some() {
            compute_styles_rec(dom, c, sheets, &style, vw, vh, out);
        }
    }
}

fn to_dimension(l: LengthVal, vw: f32, vh: f32) -> Dimension {
    match l {
        LengthVal::Auto => Dimension::auto(),
        LengthVal::Px(p) => Dimension::length(p),
        LengthVal::Percent(p) => Dimension::percent(p),
        LengthVal::Vw(v) => Dimension::length(vw * v / 100.0),
        LengthVal::Vh(v) => Dimension::length(vh * v / 100.0),
    }
}

fn to_lp_auto(l: LengthVal, vw: f32, vh: f32) -> LengthPercentageAuto {
    match l {
        LengthVal::Auto => LengthPercentageAuto::auto(),
        LengthVal::Px(p) => LengthPercentageAuto::length(p),
        LengthVal::Percent(p) => LengthPercentageAuto::percent(p),
        LengthVal::Vw(v) => LengthPercentageAuto::length(vw * v / 100.0),
        LengthVal::Vh(v) => LengthPercentageAuto::length(vh * v / 100.0),
    }
}

fn to_track(t: &GridTrack) -> GridTemplateComponent<String> {
    let sizing: TrackSizingFunction = match t.value {
        TrackVal::Px(p) => length(p),
        TrackVal::Percent(p) => percent(p),
        TrackVal::Fr(f) => fr(f),
        TrackVal::Auto => auto(),
    };
    GridTemplateComponent::Single(sizing)
}

fn to_taffy_style(s: &ComputedStyle, vw: f32, vh: f32, is_root: bool) -> Style {
    let mut ts = Style::default();
    ts.display = match s.display {
        DisplayMode::None => Display::None,
        DisplayMode::Flex => Display::Flex,
        DisplayMode::Grid => Display::Grid,
        _ => Display::Block,
    };
    ts.position = match s.position {
        PositionMode::Absolute | PositionMode::Fixed => Position::Absolute,
        _ => Position::Relative,
    };
    ts.box_sizing = BoxSizing::BorderBox;
    ts.size = Size {
        width: if is_root && matches!(s.width, LengthVal::Auto) { Dimension::percent(1.0) } else { to_dimension(s.width, vw, vh) },
        height: to_dimension(s.height, vw, vh),
    };
    ts.min_size = Size { width: to_lp_auto(s.min_width, vw, vh), height: to_lp_auto(s.min_height, vw, vh) };
    ts.max_size = Size { width: to_lp_auto(s.max_width, vw, vh), height: to_lp_auto(s.max_height, vw, vh) };
    ts.inset = taffy::Rect {
        top: to_lp_auto(s.top, vw, vh),
        right: to_lp_auto(s.right, vw, vh),
        bottom: to_lp_auto(s.bottom, vw, vh),
        left: to_lp_auto(s.left, vw, vh),
    };
    ts.margin = taffy::Rect {
        top: to_lp_auto(s.margin[0], vw, vh),
        right: to_lp_auto(s.margin[1], vw, vh),
        bottom: to_lp_auto(s.margin[2], vw, vh),
        left: to_lp_auto(s.margin[3], vw, vh),
    };
    ts.padding = taffy::Rect {
        top: LengthPercentage::length(s.padding[0]),
        right: LengthPercentage::length(s.padding[1]),
        bottom: LengthPercentage::length(s.padding[2]),
        left: LengthPercentage::length(s.padding[3]),
    };
    ts.border = taffy::Rect {
        top: LengthPercentage::length(s.border_width[0]),
        right: LengthPercentage::length(s.border_width[1]),
        bottom: LengthPercentage::length(s.border_width[2]),
        left: LengthPercentage::length(s.border_width[3]),
    };
    ts.gap = Size { width: LengthPercentage::length(s.gap_col), height: LengthPercentage::length(s.gap_row) };
    ts.flex_direction = match s.flex_direction.as_str() {
        "column" => FlexDirection::Column,
        "row-reverse" => FlexDirection::RowReverse,
        "column-reverse" => FlexDirection::ColumnReverse,
        _ => FlexDirection::Row,
    };
    ts.flex_wrap = match s.flex_wrap.as_str() {
        "wrap" => FlexWrap::Wrap,
        "wrap-reverse" => FlexWrap::WrapReverse,
        _ => FlexWrap::NoWrap,
    };
    ts.justify_content = match s.justify_content.as_str() {
        "center" => JustifyContent::CENTER,
        "flex-end" | "end" => JustifyContent::FLEX_END,
        "space-between" => JustifyContent::SPACE_BETWEEN,
        "space-around" => JustifyContent::SPACE_AROUND,
        "space-evenly" => JustifyContent::SPACE_EVENLY,
        _ => JustifyContent::FLEX_START,
    };
    ts.align_items = match s.align_items.as_str() {
        "center" => AlignItems::CENTER,
        "flex-start" | "start" => AlignItems::FLEX_START,
        "flex-end" | "end" => AlignItems::FLEX_END,
        _ => AlignItems::STRETCH,
    };
    ts.flex_grow = s.flex_grow;
    ts.flex_shrink = s.flex_shrink;
    if !s.grid_cols.is_empty() {
        ts.grid_template_columns = s.grid_cols.iter().map(to_track).collect();
    }
    if !s.grid_rows.is_empty() {
        ts.grid_template_rows = s.grid_rows.iter().map(to_track).collect();
    }
    if s.overflow_hidden {
        ts.overflow = taffy::Point { x: Overflow::Hidden, y: Overflow::Hidden };
    }
    ts
}

fn direct_inline_text(dom: &DomArena, id: NodeId) -> String {
    let mut out = String::new();
    for &c in &dom.nodes[id].children {
        match &dom.nodes[c].kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element { tag, .. } if tag == "br" => out.push('\n'),
            _ => {}
        }
    }
    out
}

fn has_element_children(dom: &DomArena, id: NodeId) -> bool {
    dom.nodes[id].children.iter().any(|&c| {
        matches!(&dom.nodes[c].kind, NodeKind::Element { tag, .. } if tag != "br")
    })
}

#[allow(clippy::too_many_arguments)]
fn build_taffy_node(
    dom: &DomArena,
    id: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    taffy: &mut TaffyTree<MeasureCtx>,
    dom_to_taffy: &mut BTreeMap<NodeId, taffy::NodeId>,
    is_root: bool,
    vw: f32,
    vh: f32,
) -> taffy::NodeId {
    let style = styles.get(&id).cloned().unwrap_or_default();
    let ts = to_taffy_style(&style, vw, vh, is_root);
    let tag = dom.tag_name(id).unwrap_or("");
    let is_input = tag == "input" || tag == "select";

    let mut child_nodes = Vec::new();
    if !is_input && has_element_children(dom, id) {
        for &c in &dom.nodes[id].children {
            match &dom.nodes[c].kind {
                NodeKind::Element { tag: ctag, .. } if ctag != "br" => {
                    let cs = styles.get(&c).cloned().unwrap_or_default();
                    if cs.display == DisplayMode::None { continue; }
                    child_nodes.push(build_taffy_node(dom, c, styles, taffy, dom_to_taffy, false, vw, vh));
                }
                NodeKind::Text(t) if !t.trim().is_empty() => {
                    let mut ls = Style::default();
                    ls.display = Display::Block;
                    let lid = taffy.new_leaf_with_context(ls, MeasureCtx {
                        text: t.trim().to_string(),
                        font_family: style.font_family.clone(),
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        line_height: style.line_height,
                        is_input: false,
                    }).expect("taffy text leaf");
                    child_nodes.push(lid);
                }
                _ => {}
            }
        }
    }

    let tid = if is_input {
        taffy.new_leaf_with_context(ts, MeasureCtx {
            text: dom.attr(id, "value").or_else(|| dom.attr(id, "placeholder")).unwrap_or("").to_string(),
            font_family: style.font_family.clone(),
            font_size: style.font_size,
            font_weight: style.font_weight,
            line_height: style.line_height,
            is_input: true,
        }).expect("taffy input")
    } else if !child_nodes.is_empty() {
        taffy.new_with_children(ts, &child_nodes).expect("taffy container")
    } else {
        let text = direct_inline_text(dom, id);
        if text.trim().is_empty() {
            taffy.new_leaf(ts).expect("taffy empty")
        } else {
            taffy.new_leaf_with_context(ts, MeasureCtx {
                text,
                font_family: style.font_family.clone(),
                font_size: style.font_size,
                font_weight: style.font_weight,
                line_height: style.line_height,
                is_input: false,
            }).expect("taffy leaf")
        }
    };
    dom_to_taffy.insert(id, tid);
    tid
}

fn element_role(dom: &DomArena, id: NodeId) -> (String, bool, bool) {
    let tag = dom.tag_name(id).unwrap_or("div");
    let role = if let Some(r) = dom.attr(id, "role") {
        r.to_string()
    } else {
        match tag {
            "a" => "link",
            "button" => "button",
            "textarea" => "textbox",
            "select" => "combobox",
            "input" => match dom.attr(id, "type").unwrap_or("text") {
                "checkbox" => "checkbox",
                "radio" => "radio",
                "button" | "submit" => "button",
                "range" => "slider",
                _ => "textbox",
            },
            "img" => "img",
            "nav" => "navigation",
            "main" => "main",
            "article" => "article",
            "li" => "listitem",
            "ul" | "ol" => "list",
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "heading",
            _ => "generic",
        }.to_string()
    };
    let tabindex = dom.attr(id, "tabindex").and_then(|v| v.parse::<i32>().ok());
    let interactive = matches!(role.as_str(), "button" | "link" | "textbox" | "checkbox" | "radio" | "combobox" | "slider")
        || dom.attr(id, "onclick").is_some()
        || tabindex.map(|t| t >= 0).unwrap_or(false);
    (role, interactive, interactive || tabindex.map(|t| t >= 0).unwrap_or(false))
}

fn effective_bg_stops(style: &ComputedStyle, inherited: &[Rgba]) -> Vec<Rgba> {
    if let Some(grad) = &style.background_gradient {
        let base = inherited.first().copied().unwrap_or(Rgba::WHITE);
        return grad.stops.iter().map(|st| st.color.over(base)).collect();
    }
    if style.background_color.a > 0 {
        let base = inherited.first().copied().unwrap_or(Rgba::WHITE);
        return vec![style.background_color.over(base)];
    }
    inherited.to_vec()
}

#[allow(clippy::too_many_arguments)]
fn collect_scene_nodes(
    dom: &DomArena,
    id: NodeId,
    parent_scene_idx: isize,
    ox: f32,
    oy: f32,
    clip: Rect,
    bg_stops: Vec<Rgba>,
    alpha: f32,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    taffy: &TaffyTree<MeasureCtx>,
    dom_to_taffy: &BTreeMap<NodeId, taffy::NodeId>,
    nodes: &mut Vec<SceneNode>,
    items: &mut Vec<DisplayItem>,
    paint_order: &mut usize,
    pending_z: &mut Vec<(i32, usize, NodeId, isize, Rect, Rect, Vec<Rgba>, f32)>,
) {
    let Some(&tid) = dom_to_taffy.get(&id) else { return };
    let Ok(layout) = taffy.layout(tid) else { return };
    let style = styles.get(&id).cloned().unwrap_or_default();
    if style.display == DisplayMode::None || !style.visibility_visible || style.opacity <= 0.0 {
        return;
    }
    let rect = Rect { x: ox + layout.location.x, y: oy + layout.location.y, w: layout.size.width, h: layout.size.height };
    if style.z_index != 0 && parent_scene_idx >= 0 {
        pending_z.push((style.z_index, pending_z.len(), id, parent_scene_idx, Rect { x: ox, y: oy, w: 0.0, h: 0.0 }, clip, bg_stops, alpha));
        return;
    }
    let own_alpha = alpha * style.opacity;
    let eff_bg = effective_bg_stops(&style, &bg_stops);
    let my_idx = emit_node(dom, id, parent_scene_idx, rect, clip, &style, &eff_bg, own_alpha, nodes, items, paint_order);
    let child_clip = if style.overflow_hidden { clip.intersection(&rect).unwrap_or(Rect::empty()) } else { clip };
    if style.overflow_hidden { items.push(DisplayItem::PushClip { rect: child_clip, radius: style.border_radius }); }
    if style.opacity < 1.0 { items.push(DisplayItem::PushOpacity { alpha: style.opacity }); }
    for &c in &dom.nodes[id].children {
        if dom.tag_name(c).is_some() && dom.tag_name(c) != Some("br") {
            collect_scene_nodes(dom, c, my_idx as isize, rect.x, rect.y, child_clip, eff_bg.clone(), own_alpha, styles, taffy, dom_to_taffy, nodes, items, paint_order, pending_z);
        }
    }
    if style.opacity < 1.0 { items.push(DisplayItem::PopOpacity); }
    if style.overflow_hidden { items.push(DisplayItem::PopClip); }
}

#[allow(clippy::too_many_arguments)]
fn paint_positioned_subtree(
    dom: &DomArena,
    id: NodeId,
    parent_scene_idx: isize,
    ox: f32,
    oy: f32,
    clip: Rect,
    bg_stops: Vec<Rgba>,
    alpha: f32,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    taffy: &TaffyTree<MeasureCtx>,
    dom_to_taffy: &BTreeMap<NodeId, taffy::NodeId>,
    nodes: &mut Vec<SceneNode>,
    items: &mut Vec<DisplayItem>,
    paint_order: &mut usize,
) {
    let Some(&tid) = dom_to_taffy.get(&id) else { return };
    let Ok(layout) = taffy.layout(tid) else { return };
    let style = styles.get(&id).cloned().unwrap_or_default();
    let rect = Rect { x: ox + layout.location.x, y: oy + layout.location.y, w: layout.size.width, h: layout.size.height };
    let own_alpha = alpha * style.opacity;
    let eff_bg = effective_bg_stops(&style, &bg_stops);
    let my_idx = emit_node(dom, id, parent_scene_idx, rect, clip, &style, &eff_bg, own_alpha, nodes, items, paint_order);
    let child_clip = if style.overflow_hidden { clip.intersection(&rect).unwrap_or(Rect::empty()) } else { clip };
    if style.overflow_hidden { items.push(DisplayItem::PushClip { rect: child_clip, radius: style.border_radius }); }
    for &c in &dom.nodes[id].children {
        if dom.tag_name(c).is_some() && dom.tag_name(c) != Some("br") {
            paint_positioned_subtree(dom, c, my_idx as isize, rect.x, rect.y, child_clip, eff_bg.clone(), own_alpha, styles, taffy, dom_to_taffy, nodes, items, paint_order);
        }
    }
    if style.overflow_hidden { items.push(DisplayItem::PopClip); }
}

#[allow(clippy::too_many_arguments)]
fn emit_node(
    dom: &DomArena,
    id: NodeId,
    parent_scene_idx: isize,
    rect: Rect,
    clip: Rect,
    style: &ComputedStyle,
    eff_bg: &[Rgba],
    alpha: f32,
    nodes: &mut Vec<SceneNode>,
    items: &mut Vec<DisplayItem>,
    paint_order: &mut usize,
) -> usize {
    let scene_id = nodes.len();
    let order = *paint_order;
    *paint_order += 1;
    if let Some(sh) = &style.box_shadow {
        items.push(DisplayItem::ShadowRect { node_id: scene_id, rect, color: sh.color, radius: style.border_radius, dx: sh.dx, dy: sh.dy, blur: sh.blur });
    }
    if let Some(grad) = &style.background_gradient {
        items.push(DisplayItem::GradientRect { node_id: scene_id, rect, gradient: grad.clone(), radius: style.border_radius });
    } else if style.background_color.a > 0 {
        items.push(DisplayItem::FillRect { node_id: scene_id, rect, color: style.background_color, radius: style.border_radius });
    }
    let bw = style.border_width[0];
    if bw > 0.0 && style.border_color.a > 0 {
        items.push(DisplayItem::StrokeRect { node_id: scene_id, rect, color: style.border_color, width: bw, radius: style.border_radius });
    }
    let tag = dom.tag_name(id).unwrap_or("div").to_string();
    let is_input = tag == "input" || tag == "select";
    let direct_text = if is_input {
        dom.attr(id, "value").or_else(|| dom.attr(id, "placeholder")).unwrap_or("").to_string()
    } else if !has_element_children(dom, id) {
        direct_inline_text(dom, id)
    } else {
        String::new()
    };
    let mut text_metrics = None;
    let mut contrast = None;
    if !direct_text.trim().is_empty() {
        let content_x = rect.x + style.padding[3] + style.border_width[3];
        let content_y = rect.y + style.padding[0] + style.border_width[0];
        let content_w = (rect.w - style.padding[1] - style.padding[3] - style.border_width[1] - style.border_width[3]).max(1.0);
        let wrapped = text::wrap_text(&direct_text, Some(content_w), &style.font_family, style.font_size, style.font_weight, style.line_height);
        for (li, line) in wrapped.lines.iter().enumerate() {
            if line.is_empty() { continue; }
            let lw = wrapped.widths.get(li).copied().unwrap_or(0.0);
            let lx = match style.text_align.as_str() {
                "center" => content_x + ((content_w - lw) * 0.5).max(0.0),
                "right" | "end" => content_x + (content_w - lw).max(0.0),
                _ => content_x,
            };
            items.push(DisplayItem::TextLine {
                node_id: scene_id,
                text: line.clone(),
                x: lx,
                y: content_y + li as f32 * style.line_height,
                max_width: content_w,
                font_family: style.font_family.clone(),
                font_size: style.font_size,
                font_weight: style.font_weight,
                color: style.color,
            });
        }
        let last_line = wrapped.lines.last().cloned().unwrap_or_default();
        let last_w = wrapped.widths.last().copied().unwrap_or(0.0);
        let prev_w = if wrapped.widths.len() >= 2 { wrapped.widths[wrapped.widths.len() - 2] } else { 0.0 };
        text_metrics = Some(TextMetrics {
            lines: wrapped.lines.len(),
            font_family: style.font_family.clone(),
            size_px: style.font_size,
            line_height_px: style.line_height,
            last_line_words: last_line.split_whitespace().count(),
            last_line_width: last_w,
            prev_line_width: prev_w,
        });
        contrast = Some(contrast_over_colors(style.color, eff_bg));
    }
    let (role, interactive, focusable) = element_role(dom, id);
    let label = dom.attr(id, "aria-label").map(|s| s.to_string())
        .or_else(|| if !direct_text.trim().is_empty() { Some(direct_text.split_whitespace().collect::<Vec<_>>().join(" ")) } else { None })
        .unwrap_or_else(|| dom.visible_text(id));
    let opaque = (style.background_color.a == 255 && alpha >= 0.99)
        || style.background_gradient.as_ref().map(|g| g.stops.iter().all(|st| st.color.a == 255)).unwrap_or(false);
    let node_key = dom.node_key(id);
    let locator = if interactive { Some(format!("scene-node={node_key}")) } else { None };
    let mark = if interactive { Some(nodes.iter().filter(|n| n.interactive).count() + 1) } else { None };
    nodes.push(SceneNode {
        id: scene_id, parent: parent_scene_idx, node_key, tag, role,
        name: label.chars().take(256).collect(), box_rect: rect, clip,
        paint_order: order, occluded_by: None, interactive, focusable, opaque,
        text: text_metrics, contrast, style_ref: style.style_ref.clone(), locator, mark,
    });
    scene_id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_children_reclaims_removed_nodes() {
        let mut dom = DomArena::parse_html("<p>Initial</p>");
        let p = dom.find_first_tag("p").unwrap();
        for i in 0..100 {
            dom.set_text_content(p, &format!("Update {i}"));
            dom.replace_children_from_html(p, "<span id=active>Text</span>").unwrap();
        }
        assert_eq!(dom.text_content(p), "Text");
        assert_eq!(dom.nodes.iter().filter(|n| dom.attr(n.id, "id") == Some("active")).count(), 1);
        assert!(dom.nodes.len() < 12);
    }

    #[test]
    fn deep_documents_and_fragments_fail_before_layout_without_mutating_the_parent() {
        let deep = "<div>".repeat(10_000);
        assert!(DomArena::try_parse_html(&deep).is_err());
        let mut dom = DomArena::try_parse_html("<p>Keep</p>").unwrap();
        let p = dom.find_first_tag("p").unwrap();
        assert!(dom.replace_children_from_html(p, &deep).is_err());
        assert_eq!(dom.visible_text(p), "Keep");
    }

    #[test]
    fn unsupported_selectors_and_nonfinite_values_are_rejected() {
        for selector in [":not(.foo)", "button:unknown", "#", "header >", "input[open"] {
            assert!(css::parse_selector_list(selector).0.is_empty(), "{selector}");
        }
        for invalid in ["NaNpx", "1e100px", "infem", "NaNvh", "NaN%"] {
            assert_eq!(css::parse_length(invalid, 16.0, 100.0, 100.0), LengthVal::Auto);
        }
    }

    #[test]
    fn cascade_recovers_after_unknown_blocks_and_respects_important() {
        let css = r#"@import 'ignored'; @media print { div { color: blue } }
            /* } */ div[data-x="{"] { color: red !important; font-family: "a;b"; width: var(--w, 27px) }
            div:hover { height: 4px }"#;
        let sheet = css::parse_stylesheet("test", css, 0);
        let dom = DomArena::parse_html(r#"<div data-x="{" style="color: blue"></div>"#);
        let id = dom.find_first_tag("div").unwrap();
        let style = resolve_style(&dom, id, &[sheet], &ComputedStyle::default(), 800.0, 600.0);
        assert_eq!(style.color.hex(), "#ff0000");
        assert_eq!(style.font_family, "a;b");
        assert_eq!(style.width, LengthVal::Px(27.0));
        assert_eq!(style.height, LengthVal::Auto);
    }

    #[test]
    fn parses_grid_gradient_and_computes_real_contrast_and_occlusion() {
        let html = r#"<!doctype html><title>Dashboard</title>
<style>
body{background:#16263a;color:white;font:18px system-ui;margin:0}
main{display:grid;grid-template-columns:repeat(5,1fr);gap:12px}
article{border-radius:8px;padding:12px;background:linear-gradient(125deg,#4573ac,#25536b)}
#modal{position:absolute;left:0;top:0;width:800px;height:450px;background:#000000;z-index:10}
#cta{position:absolute;left:20px;top:20px;width:16px;height:16px;background:#333;color:#444;z-index:1}
</style>
<h1>Runtime metrics</h1>
<main><article>Sample 0<br>0%</article><article>Sample 1<br>31%</article></main>
<button id="cta">Go</button><div id="modal"></div>"#;
        let dom = DomArena::parse_html(html);
        let frame = build_scene(LayoutInput {
            dom: &dom, extra_css: &[], tab_id: "t", scene_id: "s1", frame_seq: 1,
            clock_ms: 0.0, clock_mode: ClockMode::Manual,
            viewport: Viewport { width: 800.0, height: 450.0, dpr: 2.0 },
            scroll_x: 0.0, scroll_y: 0.0,
        });
        let articles: Vec<_> = frame.nodes.iter().filter(|n| n.tag == "article").collect();
        assert_eq!(articles.len(), 2);
        assert!(articles[1].box_rect.x > articles[0].box_rect.x + articles[0].box_rect.w, "grid columns should lay out side by side");
        assert!(articles[0].contrast.as_ref().unwrap().wcag > 4.0);
        let cta = frame.nodes.iter().find(|n| n.node_key == "#cta").unwrap();
        let modal = frame.nodes.iter().find(|n| n.node_key == "#modal").unwrap();
        assert_eq!(cta.occluded_by, Some(modal.id));
        let audit = scene_ir::audit_frame(&frame, None, &[], 45.0, 4.5, 24.0);
        let checks: Vec<_> = audit.issues.iter().map(|i| i.check.as_str()).collect();
        assert!(checks.contains(&"occluded"));
        assert!(checks.contains(&"hit_target"));
        assert!(checks.contains(&"contrast"));
    }
}
