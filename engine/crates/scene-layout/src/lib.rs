pub mod css;
pub mod dom;
pub mod text;
mod transition;
mod values;
pub use transition::TransitionState;

use css::{
    resolve_style, ComputedStyle, DisplayMode, GridTrack, LengthVal, PositionMode, Stylesheet,
    TrackVal, WhiteSpace,
};
use dom::{DomArena, NodeId, NodeKind};
use scene_ir::{
    compute_occlusion, contrast_over_samples, ClockMode, DisplayItem, DisplayList, Rect, Rgba,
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
    white_space: WhiteSpace,
    font_family: String,
    font_size: f32,
    font_weight: u16,
    line_height: f32,
    is_input: bool,
}

pub fn build_scene(input: LayoutInput<'_>) -> SceneFrame {
    build_scene_with_transitions(input, &mut TransitionState::default())
}

pub fn build_scene_with_transitions(
    input: LayoutInput<'_>,
    transitions: &mut TransitionState,
) -> SceneFrame {
    let sheets = [css::document_stylesheet(input.dom, input.extra_css)];

    let vw = input.viewport.width;
    let vh = input.viewport.height;
    let root_id = input.dom.find_first_tag("html").unwrap_or(input.dom.doc_id);
    let mut styles: BTreeMap<NodeId, ComputedStyle> = BTreeMap::new();
    let base = ComputedStyle::default();
    compute_styles_rec(input.dom, root_id, &sheets, &base, vw, vh, &mut styles);
    transitions.sample(&mut styles, input.clock_ms);
    let mut text = text::TextMeasurer::new(&input.dom.fonts);
    for style in styles.values_mut() {
        style.line_height = match style.height_rule {
            css::LineHeight::Normal => {
                text.normal_height(&style.font_family, style.font_size, style.font_weight)
            }
            css::LineHeight::Factor(n) => (n * style.font_size).max(1.0),
            css::LineHeight::Fixed => style.line_height,
        };
    }

    let mut taffy: TaffyTree<MeasureCtx> = TaffyTree::new();
    let mut dom_to_taffy: BTreeMap<NodeId, taffy::NodeId> = BTreeMap::new();

    let body_id = input.dom.find_first_tag("body").unwrap_or(root_id);
    let root_style = styles.get(&body_id).cloned().unwrap_or_default();
    let page_bg = {
        let html_bg = styles
            .get(&root_id)
            .map(|s| s.background_color)
            .unwrap_or(Rgba::TRANSPARENT);
        if root_style.background_color.a == 255
            && root_style.opacity == 1.0
            && root_style.background_gradient.is_none()
        {
            root_style.background_color
        } else {
            html_bg.over(Rgba::WHITE)
        }
    };

    let taffy_root = build_taffy_node(
        input.dom,
        body_id,
        &styles,
        &mut taffy,
        &mut dom_to_taffy,
        vw,
        vh,
    );
    // Body participates in normal block margin collapse inside the initial containing block.
    let canvas = taffy
        .new_with_children(
            Style {
                display: Display::Block,
                ..Style::default()
            },
            &[taffy_root],
        )
        .expect("document block");
    let avail = Size {
        width: AvailableSpace::Definite(vw),
        height: AvailableSpace::Definite(vh),
    };
    let mut measure = |taffy: &mut TaffyTree<MeasureCtx>, node, space| {
        taffy
            .compute_layout_with_measure(node, space, |inputs, _nid, ctx, style| {
                taffy::compute_leaf_layout(
                    inputs,
                    style,
                    |_, _| 0.0,
                    |known, available| {
                        let Some(m) = ctx else { return Size::ZERO };
                        if m.is_input {
                            return Size {
                                // A percentage control does not impose its default width
                                // while its parent is measuring the intrinsic minimum.
                                width: known.width.unwrap_or(
                                    if style.size.width.into_raw().uses_percentage()
                                        && matches!(available.width, AvailableSpace::MinContent)
                                    {
                                        0.0
                                    } else {
                                        140.0
                                    },
                                ),
                                height: known.height.unwrap_or(26.0),
                            };
                        }
                        // Taffy folds a known border-box width, minus padding and border,
                        // into available.width. A zero limit puts each word on its own
                        // line, so min-content is the longest word.
                        let max_w = match available.width {
                            AvailableSpace::Definite(w) => Some(w),
                            AvailableSpace::MinContent => Some(0.0),
                            AvailableSpace::MaxContent => None,
                        };
                        let wrapped = text.wrap_text(
                            &m.text,
                            m.white_space,
                            max_w,
                            &m.font_family,
                            m.font_size,
                            m.font_weight,
                            m.line_height,
                        );
                        Size {
                            // A wrapped fit-content item fills the available line,
                            // even when its longest individual word is shorter.
                            width: known.width.unwrap_or(match available.width {
                                AvailableSpace::Definite(w) if wrapped.soft_wrapped => {
                                    w.max(wrapped.max_line_width)
                                }
                                _ => wrapped.max_line_width,
                            }),
                            height: known.height.unwrap_or(wrapped.total_height),
                        }
                    },
                )
            })
            .expect("valid taffy root")
    };
    if styles.values().any(|s| s.display == DisplayMode::Table) {
        measure(&mut taffy, canvas, avail);
        size_tables(input.dom, &styles, &mut taffy, &dom_to_taffy, &mut measure);
    }
    measure(&mut taffy, canvas, avail);
    // For a non-replaced box with visible overflow, a preferred aspect ratio
    // cannot shrink the automatic minimum height below its content. Taffy
    // treats the transferred height as definite. Keep it as a floor instead.
    let mut remeasure = false;
    for (&id, style) in &styles {
        if style.aspect_ratio.is_none()
            || style.height != LengthVal::Auto
            || style.min_height != LengthVal::Auto
            || style.overflow_hidden
            || input.dom.nodes[id].children.is_empty()
        {
            continue;
        }
        let Some(&tid) = dom_to_taffy.get(&id) else {
            continue;
        };
        let layout = taffy.layout(tid).expect("measured aspect ratio");
        let height = if style.border_box {
            layout.size.height
        } else {
            layout.content_box_height()
        };
        let mut intrinsic = taffy.style(tid).expect("aspect ratio style").clone();
        intrinsic.aspect_ratio = None;
        intrinsic.min_size.height = LengthPercentageAuto::length(height.max(0.0));
        taffy.set_style(tid, intrinsic).expect("adjust auto height");
        remeasure = true;
    }
    if remeasure {
        measure(&mut taffy, canvas, avail);
    }
    if resolve_inline_insets(input.dom, &styles, &mut taffy, &dom_to_taffy) {
        measure(&mut taffy, canvas, avail);
    }

    let mut nodes: Vec<SceneNode> = Vec::new();
    let mut display_items: Vec<DisplayItem> = Vec::new();
    let vp_clip = Rect {
        x: 0.0,
        y: 0.0,
        w: vw,
        h: vh,
    };
    let mut mark_count = 0;
    let flow = Rect {
        x: -input.scroll_x,
        y: -input.scroll_y,
        w: vw,
        h: vh,
    };
    let basis = PositionBasis {
        flow,
        absolute: flow,
        fixed: vp_clip,
    };
    collect_scene_nodes(
        input.dom,
        body_id,
        -1,
        basis,
        vp_clip,
        &[Background {
            raw: page_bg,
            visible: page_bg,
        }],
        1.0,
        &styles,
        &taffy,
        &dom_to_taffy,
        &mut nodes,
        &mut display_items,
        &mut mark_count,
        &mut text,
    );

    compute_occlusion(&mut nodes);
    let display_list = DisplayList {
        viewport: input.viewport,
        background: page_bg,
        items: display_items,
    };
    let content_hash = SceneFrame::compute_hash(&nodes, &display_list);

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
        nodes: nodes.into(),
        display_list: display_list.into(),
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

// Inline wrappers have synthetic sizes in Taffy. Relative percentage insets
// resolve against the enclosing block instead. A second placement pass keeps
// hoisted descendants' static positions in sync without changing flow sizes.
fn resolve_inline_insets(
    dom: &DomArena,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    taffy: &mut TaffyTree<MeasureCtx>,
    ids: &BTreeMap<NodeId, taffy::NodeId>,
) -> bool {
    let mut changed = false;
    for (&id, s) in styles {
        if s.position != PositionMode::Relative
            || ![s.top, s.left, s.right, s.bottom]
                .iter()
                .any(|v| matches!(v, LengthVal::Percent(_)))
        {
            continue;
        }
        let (Some(&child), Some(parent)) = (ids.get(&id), dom.nodes[id].parent) else {
            continue;
        };
        let mut block = parent;
        while styles
            .get(&block)
            .is_some_and(|style| style.display == DisplayMode::Inline)
        {
            let Some(next) = dom.nodes[block].parent else {
                break;
            };
            block = next;
        }
        if block == parent {
            continue;
        }
        let Some(&block_id) = ids.get(&block) else {
            continue;
        };
        let size = taffy
            .layout(block_id)
            .expect("measured block")
            .content_box_size();
        let mut style = taffy.style(child).expect("inline descendant").clone();
        for (val, inset, axis) in [
            (s.top, &mut style.inset.top, size.height),
            (s.bottom, &mut style.inset.bottom, size.height),
            (s.left, &mut style.inset.left, size.width),
            (s.right, &mut style.inset.right, size.width),
        ] {
            if let LengthVal::Percent(p) = val {
                *inset = LengthPercentageAuto::length(axis * p);
            }
        }
        taffy.set_style(child, style).expect("update inline insets");
        changed = true;
    }
    changed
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
        TrackVal::ZeroMinFr(f) => minmax(length(0.0), fr(f)),
        TrackVal::Auto => auto(),
    };
    GridTemplateComponent::Single(sizing)
}

fn to_taffy_style(s: &ComputedStyle, vw: f32, vh: f32) -> Style {
    let mut ts = Style {
        display: match s.display {
            DisplayMode::None => Display::None,
            DisplayMode::Flex => Display::Flex,
            DisplayMode::Grid | DisplayMode::TableRow => Display::Grid,
            // A table keeps the margins of its rows inside itself.
            DisplayMode::Table => Display::FlowRoot,
            _ => Display::Block,
        },
        position: match s.position {
            PositionMode::Static => Position::Static,
            PositionMode::Relative => Position::Relative,
            PositionMode::Absolute => Position::Absolute,
            PositionMode::Fixed => Position::Fixed,
            PositionMode::Sticky => Position::Sticky,
        },
        box_sizing: if s.border_box {
            BoxSizing::BorderBox
        } else {
            BoxSizing::ContentBox
        },
        size: Size {
            width: if s.display == DisplayMode::InlineBlock && s.width == LengthVal::Auto {
                Dimension::fit_content()
            } else {
                to_dimension(s.width, vw, vh)
            },
            height: to_dimension(s.height, vw, vh),
        },
        min_size: Size {
            width: to_lp_auto(s.min_width, vw, vh),
            height: to_lp_auto(s.min_height, vw, vh),
        },
        max_size: Size {
            width: to_lp_auto(s.max_width, vw, vh),
            height: to_lp_auto(s.max_height, vw, vh),
        },
        inset: taffy::Rect {
            top: to_lp_auto(s.top, vw, vh),
            right: to_lp_auto(s.right, vw, vh),
            bottom: to_lp_auto(s.bottom, vw, vh),
            left: to_lp_auto(s.left, vw, vh),
        },
        margin: taffy::Rect {
            top: to_lp_auto(s.margin[0], vw, vh),
            right: to_lp_auto(s.margin[1], vw, vh),
            bottom: to_lp_auto(s.margin[2], vw, vh),
            left: to_lp_auto(s.margin[3], vw, vh),
        },
        padding: taffy::Rect {
            top: LengthPercentage::length(s.padding[0]),
            right: LengthPercentage::length(s.padding[1]),
            bottom: LengthPercentage::length(s.padding[2]),
            left: LengthPercentage::length(s.padding[3]),
        },
        border: taffy::Rect {
            top: LengthPercentage::length(s.border_width[0]),
            right: LengthPercentage::length(s.border_width[1]),
            bottom: LengthPercentage::length(s.border_width[2]),
            left: LengthPercentage::length(s.border_width[3]),
        },
        gap: Size {
            width: LengthPercentage::length(s.gap_col),
            height: LengthPercentage::length(s.gap_row),
        },
        flex_direction: match s.flex_direction.as_str() {
            "column" => FlexDirection::Column,
            "row-reverse" => FlexDirection::RowReverse,
            "column-reverse" => FlexDirection::ColumnReverse,
            _ => FlexDirection::Row,
        },
        flex_wrap: match s.flex_wrap.as_str() {
            "wrap" => FlexWrap::Wrap,
            "wrap-reverse" => FlexWrap::WrapReverse,
            _ => FlexWrap::NoWrap,
        },
        aspect_ratio: s.aspect_ratio,
        align_content: s.align_content,
        justify_content: s.justify_content,
        justify_items: s.justify_items,
        justify_self: s.justify_self,
        align_items: s.align_items,
        align_self: s.align_self,
        flex_grow: s.flex_grow,
        flex_shrink: s.flex_shrink,
        flex_basis: to_dimension(s.flex_basis, vw, vh),
        ..Style::default()
    };
    if !s.grid_cols.is_empty() {
        ts.grid_template_columns = s.grid_cols.iter().map(to_track).collect();
    }
    if !s.grid_rows.is_empty() {
        ts.grid_template_rows = s.grid_rows.iter().map(to_track).collect();
    }
    if s.overflow_hidden {
        ts.overflow = taffy::Point {
            x: Overflow::Hidden,
            y: Overflow::Hidden,
        };
    }
    ts
}

/// Source text as the lines to lay out. Only `<br>` and a line end that the style keeps
/// stay as `\n`. Every other line end or tab in the source is a space.
fn flow_text(source: &str, style: &ComputedStyle) -> String {
    let text = if style.white_space.keeps_lines() {
        let lines = source.replace("\r\n", "\n");
        // A tab stop is eight spaces wide here, wherever the tab falls.
        lines.replace('\r', "\n").replace('\t', "        ")
    } else {
        source.replace(['\n', '\r', '\t', '\x0c'], " ")
    };
    style.text_transform.apply(text)
}

/// What a form control shows, and whether that is only its placeholder.
fn control_text(dom: &DomArena, id: NodeId) -> (String, bool) {
    if dom.tag_name(id) == Some("select") {
        // ponytail: reads the markup. A choice made by script or by the user is not shown.
        let options = || {
            let nested = |c: &NodeId| dom.nodes[*c].children.clone();
            let children = &dom.nodes[id].children;
            let all = children
                .iter()
                .copied()
                .chain(children.iter().flat_map(nested));
            all.filter(|c| dom.tag_name(*c) == Some("option"))
        };
        let chosen = options().find(|c| dom.attr(*c, "selected").is_some());
        let text = chosen
            .or_else(|| options().next())
            .map(|c| dom.text_content(c));
        return (text.unwrap_or_default().trim().to_owned(), false);
    }
    match dom.attr(id, "value").filter(|v| !v.is_empty()) {
        Some(value) if dom.is_password(id) => ("•".repeat(value.chars().count()), false),
        Some(value) => (value.to_owned(), false),
        None => (dom.attr(id, "placeholder").unwrap_or("").to_owned(), true),
    }
}

fn direct_inline_text(dom: &DomArena, id: NodeId, style: &ComputedStyle) -> String {
    let mut out = String::new();
    for &c in &dom.nodes[id].children {
        match &dom.nodes[c].kind {
            NodeKind::Text(t) => out.push_str(&flow_text(t, style)),
            NodeKind::Element { tag, .. } if tag == "br" => out.push('\n'),
            _ => {}
        }
    }
    out
}

fn has_element_children(dom: &DomArena, id: NodeId) -> bool {
    dom.nodes[id]
        .children
        .iter()
        .any(|&c| matches!(&dom.nodes[c].kind, NodeKind::Element { tag, .. } if tag != "br"))
}

#[allow(clippy::too_many_arguments)]
fn build_taffy_node(
    dom: &DomArena,
    id: NodeId,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    taffy: &mut TaffyTree<MeasureCtx>,
    dom_to_taffy: &mut BTreeMap<NodeId, taffy::NodeId>,
    vw: f32,
    vh: f32,
) -> taffy::NodeId {
    let style = styles.get(&id).cloned().unwrap_or_default();
    let mut ts = to_taffy_style(&style, vw, vh);
    let tag = dom.tag_name(id).unwrap_or("");
    let is_input = tag == "input" || tag == "select";
    if tag == "img" {
        if let Some(image) = dom.attr(id, "src").and_then(|src| dom.images.get(src)) {
            if image.width > 0 && image.height > 0 {
                ts.aspect_ratio
                    .get_or_insert(image.width as f32 / image.height as f32);
                if style.width == LengthVal::Auto && style.height == LengthVal::Auto {
                    ts.size.width = Dimension::length(image.width as f32);
                }
            }
        }
    }

    let mut child_nodes = Vec::new();
    if !is_input && has_element_children(dom, id) {
        // Wrap simple inline runs as units. Mixed block flows retain their own layout.
        let inline = ts.display == Display::Block
            && dom.nodes[id]
                .children
                .iter()
                .filter_map(|child| styles.get(child))
                .all(|s| {
                    matches!(
                        s.display,
                        DisplayMode::Inline | DisplayMode::InlineBlock | DisplayMode::None
                    )
                });
        if inline {
            ts.display = Display::Flex;
            ts.flex_wrap = FlexWrap::Wrap;
            ts.align_items = AlignItems::FLEX_START;
            match style.text_align.as_str() {
                "center" => ts.justify_content = JustifyContent::CENTER,
                "right" | "end" => ts.justify_content = JustifyContent::FLEX_END,
                _ => {}
            }
        }
        for &c in &dom.nodes[id].children {
            match &dom.nodes[c].kind {
                NodeKind::Element { tag: ctag, .. } if ctag != "br" => {
                    let cs = styles.get(&c).cloned().unwrap_or_default();
                    if cs.display == DisplayMode::None {
                        continue;
                    }
                    let child = build_taffy_node(dom, c, styles, taffy, dom_to_taffy, vw, vh);
                    // Among block siblings an inline box is still placed by `text-align`.
                    let side = match style.text_align.as_str() {
                        "center" => Some(true),
                        "right" | "end" => Some(false),
                        _ => None,
                    };
                    if let (Some(both), false, Display::Block, true) = (
                        side,
                        inline,
                        ts.display,
                        matches!(cs.display, DisplayMode::Inline | DisplayMode::InlineBlock),
                    ) {
                        let mut placed = taffy.style(child).expect("inline child").clone();
                        let none = LengthPercentageAuto::length(0.0);
                        if placed.margin.left == none {
                            placed.margin.left = LengthPercentageAuto::auto();
                        }
                        if both && placed.margin.right == none {
                            placed.margin.right = LengthPercentageAuto::auto();
                        }
                        taffy.set_style(child, placed).expect("place inline child");
                    }
                    child_nodes.push(child);
                }
                NodeKind::Text(t) if !t.trim().is_empty() => {
                    let mut ls = Style {
                        display: Display::Block,
                        ..Style::default()
                    };
                    if inline {
                        let space = LengthPercentageAuto::length(style.font_size * 0.25);
                        if t.starts_with(char::is_whitespace) {
                            ls.margin.left = space;
                        }
                        if t.ends_with(char::is_whitespace) {
                            ls.margin.right = space;
                        }
                    }
                    let lid = taffy
                        .new_leaf_with_context(
                            ls,
                            MeasureCtx {
                                text: flow_text(t.trim(), &style),
                                white_space: style.white_space,
                                font_family: style.font_family.clone(),
                                font_size: style.font_size,
                                font_weight: style.font_weight,
                                line_height: style.line_height,
                                is_input: false,
                            },
                        )
                        .expect("taffy text leaf");
                    dom_to_taffy.insert(c, lid);
                    child_nodes.push(lid);
                }
                _ => {}
            }
        }
    }

    let tid = if is_input {
        taffy
            .new_leaf_with_context(
                ts,
                MeasureCtx {
                    text: control_text(dom, id).0,
                    white_space: WhiteSpace::NoWrap,
                    font_family: style.font_family.clone(),
                    font_size: style.font_size,
                    font_weight: style.font_weight,
                    line_height: style.line_height,
                    is_input: true,
                },
            )
            .expect("taffy input")
    } else if !child_nodes.is_empty() {
        taffy
            .new_with_children(ts, &child_nodes)
            .expect("taffy container")
    } else {
        let text = direct_inline_text(dom, id, &style);
        if text.trim().is_empty() {
            taffy.new_leaf(ts).expect("taffy empty")
        } else {
            taffy
                .new_leaf_with_context(
                    ts,
                    MeasureCtx {
                        text,
                        white_space: style.white_space,
                        font_family: style.font_family.clone(),
                        font_size: style.font_size,
                        font_weight: style.font_weight,
                        line_height: style.line_height,
                        is_input: false,
                    },
                )
                .expect("taffy leaf")
        }
    };
    dom_to_taffy.insert(id, tid);
    tid
}

/// Lays a table out as one grid per row. Every row gets the same columns: each as wide as
/// its widest cell, growing in proportion, which is how browsers share spare width.
// ponytail: no rowspan, text sits at the top of a taller row, and the table's own border
// does not merge with its cells. A real table algorithm if pages need those.
fn size_tables(
    dom: &DomArena,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    taffy: &mut TaffyTree<MeasureCtx>,
    dom_to_taffy: &BTreeMap<NodeId, taffy::NodeId>,
    measure: &mut impl FnMut(&mut TaffyTree<MeasureCtx>, taffy::NodeId, Size<AvailableSpace>),
) {
    let shown = |id: &NodeId, mode| styles.get(id).is_some_and(|s| s.display == mode);
    let depth = |mut id: NodeId| {
        let mut n = 0;
        while let Some(parent) = dom.nodes[id].parent {
            (id, n) = (parent, n + 1);
        }
        n
    };
    let mut tables: Vec<NodeId> = dom_to_taffy
        .keys()
        .copied()
        .filter(|id| shown(id, DisplayMode::Table))
        .collect();
    // An inner table is sized first, because it sets the width of the cell around it.
    tables.sort_by_key(|&id| (std::cmp::Reverse(depth(id)), id));
    for table in tables {
        let style = &styles[&table];
        let available = taffy
            .unrounded_layout(dom_to_taffy[&table])
            .content_box_width();
        let rows: Vec<NodeId> = dom.nodes[table]
            .children
            .iter()
            .flat_map(|child| {
                if shown(child, DisplayMode::TableRow) {
                    vec![*child]
                } else {
                    dom.nodes[*child].children.clone()
                }
            })
            .filter(|row| shown(row, DisplayMode::TableRow) && dom_to_taffy.contains_key(row))
            .collect();
        let gap = if style.border_collapse { 0.0 } else { 2.0 };
        // (row, column, columns spanned, cell, minimum, preferred)
        let mut cells = Vec::new();
        let mut columns: Vec<f32> = Vec::new();
        let mut minima: Vec<f32> = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            let mut column = 0;
            for cell in &dom.nodes[*row].children {
                // Text a script put straight into a row is not a cell.
                let (Some(&node), true) = (dom_to_taffy.get(cell), styles.contains_key(cell))
                else {
                    continue;
                };
                let span = dom
                    .attr(*cell, "colspan")
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(1)
                    .clamp(1, 1000);
                if column + span > 1000 {
                    break;
                }
                measure(taffy, node, Size::MAX_CONTENT);
                let width = taffy.unrounded_layout(node).size.width;
                if columns.len() < column + span {
                    columns.resize(column + span, 0.0);
                    minima.resize(column + span, 0.0);
                }
                measure(taffy, node, Size::MIN_CONTENT);
                let minimum = taffy.unrounded_layout(node).size.width;
                if span == 1 {
                    columns[column] = columns[column].max(width);
                    minima[column] = minima[column].max(minimum);
                }
                cells.push((r, column, span, *cell, minimum, width));
                column += span;
            }
        }
        for &(_, column, span, _, minimum, width) in &cells {
            if span == 1 {
                continue;
            }
            for (tracks, required) in [(&mut minima, minimum), (&mut columns, width)] {
                let spanned = &mut tracks[column..column + span];
                let used = spanned.iter().sum::<f32>() + gap * (span - 1) as f32;
                let extra = (required - used).max(0.) / span as f32;
                spanned.iter_mut().for_each(|w| *w += extra);
            }
        }
        let edge = |on: bool| LengthPercentageAuto::length(if on { gap } else { 0.0 });
        let mut shared = vec![0.0_f32; rows.len()];
        let mut overlap = vec![0.0_f32; columns.len()];
        for &(r, column, span, cell, ..) in &cells {
            let node = dom_to_taffy[&cell];
            let mut placed = taffy.style(node).expect("cell style").clone();
            placed.grid_column = Line {
                start: line(column as i16 + 1),
                end: GridPlacement::Span(span as u16),
            };
            if style.border_collapse {
                // Neighbours share one border, so each cell sits on top of the one before.
                let border = styles[&cell].border_width;
                let before = |row: usize, col: usize, side: usize| {
                    cells
                        .iter()
                        .filter(|c| c.0 == row && (side == 2 || c.1 + c.2 == col))
                        .map(|c| styles[&c.3].border_width[side])
                        .fold(0.0, f32::max)
                };
                if column > 0 {
                    let over = border[3].min(before(r, column, 1));
                    placed.margin.left = LengthPercentageAuto::length(-over);
                    overlap[column] = overlap[column].max(over);
                }
                if r > 0 {
                    shared[r] = shared[r].max(border[0].min(before(r - 1, 0, 2)));
                }
            }
            taffy.set_style(node, placed).expect("place cell");
        }
        for ((width, minimum), over) in columns.iter_mut().zip(&mut minima).zip(overlap) {
            *minimum = (*minimum - over).max(0.0);
            *width = (*width - over).max(1.0).max(*minimum);
        }
        let spacing = gap * (columns.len() + 1) as f32;
        let min = minima.iter().sum::<f32>() + spacing;
        let max = columns.iter().sum::<f32>() + spacing;
        // Interpolate the same min/max tracks for every row. Independent fr
        // tracks otherwise let each row shrink around different long words.
        if available < max && min < max {
            let ratio = ((available - min) / (max - min)).max(0.0);
            for (width, minimum) in columns.iter_mut().zip(minima) {
                *width = minimum + ratio * (*width - minimum);
            }
        }
        for (r, row) in rows.iter().enumerate() {
            let node = dom_to_taffy[row];
            let mut grid = taffy.style(node).expect("row style").clone();
            grid.grid_template_columns = columns.iter().map(|w| fr(*w)).collect();
            grid.gap.width = LengthPercentage::length(gap);
            grid.margin = taffy::Rect {
                top: LengthPercentageAuto::length(gap - shared[r]),
                left: edge(true),
                right: edge(true),
                bottom: edge(r + 1 == rows.len()),
            };
            taffy.set_style(node, grid).expect("size row");
        }
        if style.min_width == LengthVal::Auto || style.width == LengthVal::Auto {
            // Without a width a table is as wide as its content, or as its container if smaller.
            let around = if style.border_box {
                style.padding[1] + style.padding[3] + style.border_width[1] + style.border_width[3]
            } else {
                0.0
            };
            let node = dom_to_taffy[&table];
            let mut fit = taffy.style(node).expect("table style").clone();
            if style.min_width == LengthVal::Auto {
                fit.min_size.width = LengthPercentageAuto::length(min + around);
            }
            if style.width == LengthVal::Auto {
                fit.max_size.width = LengthPercentageAuto::length((max + around).ceil());
            }
            taffy.set_style(node, fit).expect("size table");
        }
    }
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
        }
        .to_string()
    };
    let tabindex = dom.attr(id, "tabindex").and_then(|v| v.parse::<i32>().ok());
    let interactive = matches!(
        role.as_str(),
        "button" | "link" | "textbox" | "checkbox" | "radio" | "combobox" | "slider"
    ) || dom.attr(id, "onclick").is_some()
        || tabindex.map(|t| t >= 0).unwrap_or(false);
    (
        role,
        interactive,
        interactive || tabindex.map(|t| t >= 0).unwrap_or(false),
    )
}

#[derive(Clone, Copy)]
struct Background {
    raw: Rgba,
    visible: Rgba,
}

impl Background {
    fn paint(self, color: Rgba, alpha: f32) -> Self {
        let raw = color.over(self.raw);
        // Apply group opacity to the change inside the group, once per ancestor.
        let channel = |old: u8, new: u8, visible: u8| {
            (visible as f32 + alpha * (new as f32 - old as f32)).round() as u8
        };
        let visible = Rgba {
            r: channel(self.raw.r, raw.r, self.visible.r),
            g: channel(self.raw.g, raw.g, self.visible.g),
            b: channel(self.raw.b, raw.b, self.visible.b),
            a: 255,
        };
        Self { raw, visible }
    }
}

fn effective_bg_stops(
    style: &ComputedStyle,
    inherited: &[Background],
    alpha: f32,
) -> Vec<Background> {
    if let Some(grad) = &style.background_gradient {
        return grad
            .stops
            .iter()
            .flat_map(|st| {
                inherited
                    .iter()
                    .map(move |base| base.paint(st.color, alpha))
            })
            .take(64)
            .collect();
    }
    inherited
        .iter()
        .map(|base| base.paint(style.background_color, alpha))
        .collect()
}

// Taffy positions hoisted boxes against their containing block. The DOM parent
// can be several levels below it and the viewport does not move with scroll.
#[derive(Clone, Copy)]
struct PositionBasis {
    flow: Rect,
    absolute: Rect,
    fixed: Rect,
}

impl PositionBasis {
    fn place(&self, style: &ComputedStyle, layout: &Layout) -> Rect {
        let origin = match style.position {
            PositionMode::Fixed => self.fixed,
            PositionMode::Absolute => self.absolute,
            _ => self.flow,
        };
        let mut rect = Rect {
            x: origin.x + layout.location.x,
            y: origin.y + layout.location.y,
            w: layout.size.width,
            h: layout.size.height,
        };
        if style.position == PositionMode::Sticky {
            let offset = |length, axis| match length {
                LengthVal::Auto => None,
                LengthVal::Px(p) => Some(p),
                LengthVal::Percent(p) => Some(p * axis),
                LengthVal::Vw(p) => Some(p * self.fixed.w / 100.0),
                LengthVal::Vh(p) => Some(p * self.fixed.h / 100.0),
            };
            if let Some(top) = offset(style.top, self.fixed.h) {
                rect.y = rect.y.max(top).min(self.flow.y + self.flow.h - rect.h);
            } else if let Some(bottom) = offset(style.bottom, self.fixed.h) {
                rect.y = rect.y.min(self.fixed.h - bottom - rect.h).max(self.flow.y);
            }
            if let Some(left) = offset(style.left, self.fixed.w) {
                rect.x = rect.x.max(left).min(self.flow.x + self.flow.w - rect.w);
            } else if let Some(right) = offset(style.right, self.fixed.w) {
                rect.x = rect.x.min(self.fixed.w - right - rect.w).max(self.flow.x);
            }
        }
        rect
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_scene_nodes(
    dom: &DomArena,
    id: NodeId,
    parent_scene_idx: isize,
    basis: PositionBasis,
    clip: Rect,
    bg_stops: &[Background],
    alpha: f32,
    styles: &BTreeMap<NodeId, ComputedStyle>,
    taffy: &TaffyTree<MeasureCtx>,
    dom_to_taffy: &BTreeMap<NodeId, taffy::NodeId>,
    nodes: &mut Vec<SceneNode>,
    items: &mut Vec<DisplayItem>,
    mark_count: &mut usize,
    text: &mut text::TextMeasurer,
) {
    let Some(&tid) = dom_to_taffy.get(&id) else {
        return;
    };
    let Ok(layout) = taffy.layout(tid) else {
        return;
    };
    let Some(style) = styles.get(&id) else { return };
    if style.display == DisplayMode::None || !style.visibility_visible || style.opacity <= 0.0 {
        return;
    }
    let rect = basis.place(style, layout);
    let own_alpha = alpha * style.opacity;
    let eff_bg = effective_bg_stops(style, bg_stops, own_alpha);
    if style.opacity < 1.0 {
        items.push(DisplayItem::PushOpacity {
            alpha: style.opacity,
        });
    }
    let clips = clips_children(dom, id, style);
    let my_idx = emit_node(
        dom,
        id,
        parent_scene_idx,
        rect,
        taffy.unrounded_layout(tid).content_box_width(),
        clip,
        style,
        &eff_bg,
        own_alpha,
        nodes,
        items,
        mark_count,
        text,
    );
    let child_clip = if clips {
        clip.intersection(&rect).unwrap_or(Rect::empty())
    } else {
        clip
    };
    // ponytail: sibling stacking only. Use full stacking contexts for cross-subtree z-index.
    let mut children: Vec<_> = dom.nodes[id]
        .children
        .iter()
        .copied()
        .filter(|c| dom_to_taffy.contains_key(c))
        .collect();
    children.sort_by_key(|c| {
        styles.get(c).map_or((0, false), |s| {
            (s.z_index, s.position != PositionMode::Static)
        })
    });
    let absolute = if style.position != PositionMode::Static {
        rect
    } else {
        basis.absolute
    };
    let child_basis = PositionBasis {
        flow: rect,
        absolute,
        fixed: basis.fixed,
    };
    for c in children {
        if let NodeKind::Text(run) = &dom.nodes[c].kind {
            let leaf = dom_to_taffy[&c];
            let layout = taffy.layout(leaf).expect("measured text leaf");
            let bounds = Rect {
                x: rect.x + layout.location.x,
                y: rect.y + layout.location.y,
                // Wrap at the width layout measured, not the pixel-rounded box.
                w: taffy.unrounded_layout(leaf).size.width.max(1.0),
                h: layout.size.height,
            };
            let run = flow_text(run.trim(), style);
            let wrapped = paint_text(my_idx, &run, bounds, style, items, text);
            // Mixed runs report the last run's lines and any run's clipping.
            let right = rect.x + rect.w - style.padding[1] - style.border_width[1];
            let bottom = rect.y + rect.h - style.padding[2] - style.border_width[2];
            let overflows = bounds.x + wrapped.max_line_width > right + 0.5
                || bounds.y + wrapped.total_height > bottom + 0.5;
            let clipped = nodes[my_idx].text.as_ref().is_some_and(|t| t.clipped)
                || (style.overflow_hidden && overflows);
            nodes[my_idx].text = Some(text_metrics(&wrapped, clipped, style));
            continue;
        }
        collect_scene_nodes(
            dom,
            c,
            my_idx as isize,
            child_basis,
            child_clip,
            &eff_bg,
            own_alpha,
            styles,
            taffy,
            dom_to_taffy,
            nodes,
            items,
            mark_count,
            text,
        );
    }
    if clips {
        items.push(DisplayItem::PopClip);
    }
    if style.opacity < 1.0 {
        items.push(DisplayItem::PopOpacity);
    }
}

// Body overflow propagates to the viewport, which already clips. Push, child
// clip and pop must all use this one condition.
fn clips_children(dom: &DomArena, id: NodeId, style: &ComputedStyle) -> bool {
    style.overflow_hidden && dom.tag_name(id) != Some("body")
}

fn text_metrics(wrapped: &text::WrappedText, clipped: bool, style: &ComputedStyle) -> TextMetrics {
    let last_line = wrapped.lines.last().cloned().unwrap_or_default();
    let last_w = wrapped.widths.last().copied().unwrap_or(0.0);
    let prev_w = if wrapped.widths.len() >= 2 {
        wrapped.widths[wrapped.widths.len() - 2]
    } else {
        0.0
    };
    TextMetrics {
        lines: wrapped.lines.len(),
        last_line_wrapped: wrapped.last_line_wrapped,
        clipped,
        font_family: style.font_family.clone(),
        size_px: style.font_size,
        line_height_px: style.line_height,
        last_line_words: last_line.split_whitespace().count(),
        last_line_width: last_w,
        prev_line_width: prev_w,
    }
}

fn paint_text(
    scene_id: usize,
    run: &str,
    bounds: Rect,
    style: &ComputedStyle,
    items: &mut Vec<DisplayItem>,
    text: &mut text::TextMeasurer,
) -> text::WrappedText {
    let Rect {
        x: content_x,
        y: content_y,
        w: content_w,
        ..
    } = bounds;
    let mut wrap = |limit| {
        text.wrap_text(
            run,
            style.white_space,
            limit,
            &style.font_family,
            style.font_size,
            style.font_weight,
            style.line_height,
        )
    };
    // Text that fitted in layout stays on its lines: rounding the box to whole pixels can
    // take up to a pixel off. Otherwise layout measured this run at the same width, and
    // the tolerance absorbs the float error from subtracting padding again.
    let unwrapped = wrap(None);
    let wrapped = if unwrapped.max_line_width <= content_w + 1.0 {
        unwrapped
    } else {
        wrap(Some(content_w + 0.01))
    };
    // Half-leading centres the glyphs in the line box. Painters add the ascent.
    let normal = text.normal_height(&style.font_family, style.font_size, style.font_weight);
    let lead = (style.line_height - normal) / 2.0;
    for (li, line) in wrapped.lines.iter().enumerate() {
        if line.is_empty() {
            continue;
        }
        let lw = wrapped.widths.get(li).copied().unwrap_or(0.0);
        let lx = match style.text_align.as_str() {
            "center" => content_x + ((content_w - lw) * 0.5).max(0.0),
            "right" | "end" => content_x + (content_w - lw).max(0.0),
            _ => content_x,
        };
        items.push(DisplayItem::TextLine {
            font: text.custom_font(&style.font_family).cloned(),
            node_id: scene_id,
            text: line.clone(),
            x: lx,
            y: content_y + lead + li as f32 * style.line_height,
            max_width: content_w,
            font_family: style.font_family.clone(),
            font_size: style.font_size,
            font_weight: style.font_weight,
            color: style.color,
        });
    }
    wrapped
}

#[allow(clippy::too_many_arguments)]
fn emit_node(
    dom: &DomArena,
    id: NodeId,
    parent_scene_idx: isize,
    rect: Rect,
    content_w: f32,
    clip: Rect,
    style: &ComputedStyle,
    eff_bg: &[Background],
    alpha: f32,
    nodes: &mut Vec<SceneNode>,
    items: &mut Vec<DisplayItem>,
    mark_count: &mut usize,
    text: &mut text::TextMeasurer,
) -> usize {
    let scene_id = nodes.len();
    if let Some(sh) = &style.box_shadow {
        items.push(DisplayItem::ShadowRect {
            node_id: scene_id,
            rect,
            color: sh.color,
            radius: style.border_radius,
            dx: sh.dx,
            dy: sh.dy,
            blur: sh.blur,
        });
    }
    if let Some(grad) = &style.background_gradient {
        items.push(DisplayItem::GradientRect {
            node_id: scene_id,
            rect,
            gradient: grad.clone(),
            radius: style.border_radius,
        });
    } else if style.background_color.a > 0 {
        items.push(DisplayItem::FillRect {
            node_id: scene_id,
            rect,
            color: style.background_color,
            radius: style.border_radius,
        });
    }
    let [top, right, bottom, left] = style.border_width;
    if style.border_color.a == 0 {
    } else if top > 0.0 && [right, bottom, left] == [top; 3] {
        items.push(DisplayItem::StrokeRect {
            node_id: scene_id,
            rect,
            color: style.border_color,
            width: top,
            radius: style.border_radius,
        });
    } else {
        // Sides of different widths are plain strips.
        // ponytail: square corners. A path per side if rounded one-sided borders matter.
        for (x, y, w, h) in [
            (rect.x, rect.y, rect.w, top),
            (rect.x + rect.w - right, rect.y, right, rect.h),
            (rect.x, rect.y + rect.h - bottom, rect.w, bottom),
            (rect.x, rect.y, left, rect.h),
        ] {
            if w > 0.0 && h > 0.0 {
                items.push(DisplayItem::FillRect {
                    node_id: scene_id,
                    rect: Rect { x, y, w, h },
                    color: style.border_color,
                    radius: 0.0,
                });
            }
        }
    }
    if clips_children(dom, id, style) {
        items.push(DisplayItem::PushClip {
            rect,
            radius: style.border_radius,
        });
    }
    let tag = dom.tag_name(id).unwrap_or("div").to_string();
    if tag == "img" {
        if let Some(image) = dom.attr(id, "src").and_then(|src| dom.images.get(src)) {
            let mut content = rect;
            content.x += style.padding[3] + style.border_width[3];
            content.y += style.padding[0] + style.border_width[0];
            content.w =
                (rect.w - (content.x - rect.x) - style.padding[1] - style.border_width[1]).max(0.0);
            content.h =
                (rect.h - (content.y - rect.y) - style.padding[2] - style.border_width[2]).max(0.0);
            let round_clip = style.border_radius > 0.0 && !style.overflow_hidden;
            if round_clip {
                items.push(DisplayItem::PushClip {
                    rect,
                    radius: style.border_radius,
                });
            }
            items.push(DisplayItem::Image {
                node_id: scene_id,
                rect: content,
                image: image.clone(),
            });
            if round_clip {
                items.push(DisplayItem::PopClip);
            }
        }
    }
    let is_input = tag == "input" || tag == "select";
    let (direct_text, placeholder) = if is_input {
        control_text(dom, id)
    } else if !has_element_children(dom, id) {
        (direct_inline_text(dom, id, style), false)
    } else {
        (String::new(), false)
    };
    let mut metrics = None;
    if !direct_text.trim().is_empty() {
        let content_x = rect.x + style.padding[3] + style.border_width[3];
        let content_y = rect.y + style.padding[0] + style.border_width[0];
        // Wrap at the width layout measured, not the pixel-rounded box.
        let content_w = content_w.max(1.0);
        let bounds = Rect {
            x: content_x,
            y: content_y,
            w: content_w,
            h: rect.h,
        };
        let first = items.len();
        let grey;
        let shown = if placeholder {
            let color = Rgba {
                r: 169,
                g: 169,
                b: 169,
                a: 255,
            };
            grey = ComputedStyle {
                color,
                ..style.clone()
            };
            &grey
        } else {
            style
        };
        let wrapped = paint_text(scene_id, &direct_text, bounds, shown, items, text);
        // A button or a field centres its text in the height it was given.
        let spare = rect.h
            - wrapped.total_height
            - style.padding[0]
            - style.padding[2]
            - style.border_width[0]
            - style.border_width[2];
        if spare > 0.0 && (is_input || tag == "button") {
            for item in &mut items[first..] {
                if let DisplayItem::TextLine { y, .. } = item {
                    *y += spare / 2.0;
                }
            }
        }
        let clipped = style.overflow_hidden
            && (wrapped.max_line_width > content_w + 0.5
                || wrapped.total_height
                    + style.padding[0]
                    + style.padding[2]
                    + style.border_width[0]
                    + style.border_width[2]
                    > rect.h + 0.5);
        metrics = Some(text_metrics(&wrapped, clipped, style));
    }
    // Text runs beside element children are painted by collect_scene_nodes.
    let text_child = dom.nodes[id]
        .children
        .iter()
        .any(|&c| matches!(&dom.nodes[c].kind, NodeKind::Text(t) if !t.trim().is_empty()));
    let contrast = (!direct_text.trim().is_empty() || text_child).then(|| {
        contrast_over_samples(
            eff_bg
                .iter()
                .map(|b| (b.paint(style.color, alpha).visible, b.visible)),
        )
    });
    let (role, interactive, focusable) = element_role(dom, id);
    let interactive = interactive && !style.disabled;
    let label = dom
        .accessible_label(id)
        .or_else(|| {
            if !direct_text.trim().is_empty() {
                Some(direct_text.split_whitespace().collect::<Vec<_>>().join(" "))
            } else {
                None
            }
        })
        .unwrap_or_else(|| dom.visible_text(id));
    let opaque = alpha >= 1.0
        && style
            .background_gradient
            .as_ref()
            .map_or(style.background_color.a == 255, |g| {
                g.stops.iter().all(|st| st.color.a == 255)
            });
    let node_key = dom.node_key(id);
    let locator = if interactive {
        Some(format!("scene-node={node_key}"))
    } else {
        None
    };
    let mark = interactive.then(|| {
        *mark_count += 1;
        *mark_count
    });
    nodes.push(SceneNode {
        id: scene_id,
        parent: parent_scene_idx,
        node_key,
        tag,
        role,
        name: label.chars().take(256).collect(),
        box_rect: rect,
        clip,
        paint_order: scene_id,
        occluded_by: None,
        interactive,
        focusable: focusable && !style.disabled,
        pointer_events: style.pointer_events,
        disabled: style.disabled,
        opaque,
        text: metrics,
        contrast,
        style_ref: style.style_ref.clone(),
        style_sources: style.style_sources.clone(),
        locator,
        mark,
    });
    scene_id
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn interaction_uses_pointer_targets_and_inherited_disabled_state() {
        let mut dom = DomArena::parse_html(
            r#"<style>body {margin:0}
            button,.cover{position:absolute;top:0;left:0;width:100px;height:40px;padding:0;border:0}
            .cover{pointer-events:none;background:black;z-index:5}
            #second {left:120px}#label{position:absolute;top:60px}
            </style><button id=target aria-labelledby=label>Click</button>
            <div class=cover id=overlay></div><fieldset disabled><button id=second>Later</button></fieldset>
            <label id=label for=field>Publish</label><input id=field>"#,
        );
        let a = frame_at(&dom, 0.0, &mut TransitionState::default());
        let find = |key| a.nodes.iter().find(|n| n.node_key == key).unwrap();
        let target = find("#target");
        let overlay = find("#overlay");
        assert_eq!(target.occluded_by, Some(overlay.id));
        assert_eq!(a.hit_test(20.0, 20.0).unwrap().id, target.id);
        assert_eq!(a.interaction_blocker(target.id), None);
        assert!(!overlay.pointer_events);
        assert!(find("#second").disabled);
        assert!(!find("#second").focusable);
        assert_eq!(target.name, "Publish");
        assert_eq!(find("#field").name, "Publish");
        let id = dom.find_first_tag("div").unwrap();
        dom.set_style_prop(id, "pointer-events", "auto");
        let b = frame_at(&dom, 1.0, &mut TransitionState::default());
        assert_eq!(b.interaction_blocker(target.id), Some(overlay.id));
        assert_ne!(a.content_hash, b.content_hash);
        let fieldset = dom.find_first_tag("fieldset").unwrap();
        dom.remove_attr(fieldset, "disabled");
        let c = frame_at(&dom, 2.0, &mut TransitionState::default());
        assert_ne!(b.content_hash, c.content_hash);
    }

    fn styled_frame(html: &str, css: &str, width: f32) -> SceneFrame {
        let dom = DomArena::try_parse_html(html).unwrap();
        build_scene(LayoutInput {
            dom: &dom,
            extra_css: &[("utilities.css".into(), css.into())],
            tab_id: "style",
            scene_id: "s",
            frame_seq: 1,
            clock_ms: 0.0,
            clock_mode: ClockMode::Manual,
            viewport: Viewport {
                width,
                height: 450.0,
                dpr: 1.0,
            },
            scroll_x: 0.0,
            scroll_y: 0.0,
        })
    }

    #[test]
    fn hexi_utility_classes_resolve_at_phone_and_desktop_widths() {
        // Geometry from DraftWorkspaceSkeleton and ComposerSurface. Set HEXI_DIST_CSS to
        // exercise the same class lists against the full locally built stylesheet.
        let fixture = r#"
            @layer theme{:root,:host{--spacing:.25rem}}
            @layer base{*,:after,:before,::backdrop{box-sizing:border-box;border:0 solid;margin:0;padding:0}}
            @layer utilities{
                .w-full{width:100%}.flex{display:flex}.flex-col{flex-direction:column}.items-center{align-items:center}
                .justify-center{justify-content:center}.px-6{padding-inline:calc(var(--spacing) * 6)}
                .pb-16{padding-bottom:calc(var(--spacing) * 16)}.gap-3{gap:calc(var(--spacing) * 3)}
                .ms-3{margin-inline-start:calc(var(--spacing) * 3)}.w-28{width:calc(var(--spacing) * 28)}
                .h-2{height:calc(var(--spacing) * 2)}.h-10{height:calc(var(--spacing) * 10)}
                .max-w-\(--hero-composer-max-width\){max-width:var(--hero-composer-max-width)}
                .\[--composer-inset\:7px\]{--composer-inset:7px}.\[--composer-send-size\:28px\]{--composer-send-size:28px}
                .px-\(--composer-inset\){padding-inline:var(--composer-inset)}
                .size-\(--composer-send-size\){width:var(--composer-send-size);height:var(--composer-send-size)}
                @media (width>=40rem){.sm\:\[--composer-inset\:5px\]{--composer-inset:5px}}
                .grid{display:grid}.grid-cols-1{grid-template-columns:repeat(1,minmax(0,1fr))}
                @media (width>=40rem){.line\:grid-cols-\[minmax\(0\,1fr\)_auto\]:where([data-composer-layout=line],[data-composer-layout=line] *){grid-template-columns:minmax(0,1fr) auto}}
            }
            :root{--hero-composer-max-width:640px}
        "#;
        let css = std::env::var_os("HEXI_DIST_CSS")
            .map(|p| std::fs::read_to_string(p).unwrap())
            .unwrap_or_else(|| fixture.into());
        let html = r#"<link rel="stylesheet" href="utilities.css">
            <main id="workspace" style="height:450px" class="flex flex-col items-center justify-center px-6 pb-16">
                <div id="group" class="flex w-full max-w-(--hero-composer-max-width) flex-col gap-3">
                    <div id="pill" class="ms-3 h-2 w-28"></div>
                    <div id="tray" class="h-10 w-full"></div>
                </div>
            </main>
            <section id="composer" data-composer-layout="line" class="grid grid-cols-1 line:grid-cols-[minmax(0,1fr)_auto] [--composer-inset:7px] sm:[--composer-inset:5px] [--composer-send-size:28px] px-(--composer-inset)">
                <div id="prompt" class="h-10"></div><div id="send" class="size-(--composer-send-size)"></div>
            </section>"#;
        for (width, x, w, inset) in [(390.0, 24.0, 342.0, 7.0), (800.0, 80.0, 640.0, 5.0)] {
            let frame = styled_frame(html, &css, width);
            let rect = |key| {
                frame
                    .nodes
                    .iter()
                    .find(|n| n.node_key == key)
                    .unwrap()
                    .box_rect
            };
            assert_eq!(
                rect("#pill"),
                Rect {
                    x: x + 12.0,
                    y: 163.0,
                    w: 112.0,
                    h: 8.0
                }
            );
            assert_eq!(
                rect("#tray"),
                Rect {
                    x,
                    y: 183.0,
                    w,
                    h: 40.0
                }
            );
            let (send_x, send_y) = if width < 640.0 {
                (inset, 490.0)
            } else {
                (width - inset - 28.0, 450.0)
            };
            assert_eq!(
                rect("#send"),
                Rect {
                    x: send_x,
                    y: send_y,
                    w: 28.0,
                    h: 28.0
                }
            );
        }
    }

    #[test]
    fn cascade_respects_document_order_layers_and_conditionals() {
        let html = r#"<style>@layer base, utilities; @layer base{#box{height:2px;width:3px !important}}
            .subject{margin:0}</style><link rel=stylesheet href=utilities.css>
            <style>.subject{margin-left:12px}</style><div id=box class=subject></div>"#;
        let css = r#"@layer utilities{.subject{height:9px;width:20px !important}}
            .subject{margin-left:91px}
            @media screen and (min-width:640px) {
                @supports (display:grid) { @layer utilities{.subject{height:24px}} }
            }
            @media (width < 30rem) { @layer utilities{.subject{height:14px}} }
            @media (pointer:coarse){.subject{height:1px}}"#;
        for (width, height) in [(390.0, 14.0), (500.0, 9.0), (640.0, 24.0)] {
            let frame = styled_frame(html, css, width);
            let b = frame
                .nodes
                .iter()
                .find(|n| n.node_key == "#box")
                .unwrap()
                .box_rect;
            assert_eq!((b.x, b.w, b.h), (20.0, 3.0, height));
        }
    }

    #[test]
    fn escaped_classes_and_functional_selectors_match_with_css_specificity() {
        let dom = DomArena::parse_html(
            r#"<section data-composer-layout=line><button class="w-2.5 sm:w-[4px] item" id="send"></button></section>"#,
        );
        let button = dom.find_first_tag("button").unwrap();
        let sheet = css::parse_stylesheet(
            "bundle",
            r#"
            .w-2\.5{width:10px}.item{height:30px}
            .sm\:w-\[4px\]:where([data-composer-layout=line] *){width:4px}
            :where(#send){height:9px}
            button:is(#none,#send):not([disabled]){padding-left:5px}
            .item{padding-left:1px}
            section:has(> button.item) > .item{margin-top:8px}
            button::after{width:200px}
        "#,
            0,
        );
        let style = resolve_style(
            &dom,
            button,
            &[sheet],
            &ComputedStyle::default(),
            800.0,
            450.0,
        );
        assert_eq!(style.width, LengthVal::Px(4.0));
        assert_eq!(style.height, LengthVal::Px(30.0));
        assert_eq!(style.padding[3], 5.0);
        assert_eq!(style.margin[0], LengthVal::Px(8.0));
    }

    #[test]
    fn nested_vars_resolve_fallbacks_and_reject_cycles() {
        let frame = styled_frame(
            "<div id=box></div>",
            r#"
            :root{--space:.25rem;--scale:3;--a:var(--b);--b:var(--a)}
            #box{width:calc(var(--space) * var(--scale) + 2px);
                height:var(--missing,clamp(2px,calc(2rem / 2),24px));
                margin-left:var(--a,12px);margin-top:max(5px,calc(1vh * 2))}"#,
            800.0,
        );
        assert_eq!(
            frame.nodes[1].box_rect,
            Rect {
                x: 20.0,
                y: 9.0,
                w: 14.0,
                h: 16.0
            }
        );
    }

    #[test]
    fn diff_uses_geometry_declarations_even_when_color_wins_last() {
        let css = ".wide{width:120px}.shift{left:30px}#box{position:absolute;height:20px;top:0;color:red}";
        let a = styled_frame(
            "<div id=box style='width:30px;left:10px'></div>",
            css,
            800.0,
        );
        let b = styled_frame("<div id=box class='wide shift'></div>", css, 800.0);
        let diff = scene_ir::diff_frames(&a, &b, None);
        assert_eq!(diff.moved[0].style_ref.as_ref().unwrap().rule, ".shift");
        assert_eq!(diff.resized[0].style_ref.as_ref().unwrap().rule, ".wide");
        assert_eq!(
            diff.moved[0]
                .style_ref
                .as_ref()
                .unwrap()
                .property
                .as_deref(),
            Some("left")
        );
        assert_eq!(
            diff.resized[0]
                .style_ref
                .as_ref()
                .unwrap()
                .property
                .as_deref(),
            Some("width")
        );
    }

    #[test]
    fn provenance_follows_parent_gap_and_issue_specific_styles() {
        let css = "body{margin:0}main{display:flex;gap:2px}.spaced{gap:10px}
            button{width:50px;height:12px;padding:0;border:0;background:white}
            .faint{color:#aaa}.limited{overflow:hidden}.irrelevant{cursor:default}";
        let a = styled_frame(
            "<main><button>A</button><button id=b>B</button></main>",
            css,
            800.0,
        );
        let b = styled_frame("<main class=spaced><button>A</button><button id=b class='faint limited irrelevant'>B</button></main>",css,800.0);
        let diff = scene_ir::diff_frames(&a, &b, None);
        let movement = diff.moved.iter().find(|v| v.node_key == "#b").unwrap();
        assert_eq!(
            movement.style_ref.as_ref().unwrap().property.as_deref(),
            Some("gap")
        );
        let audit = scene_ir::audit_frame(&b, None, &[], 45.0, 4.5, 24.0);
        for (check, property) in [
            ("contrast", "color"),
            ("hit_target", "height"),
            ("clip", "overflow"),
        ] {
            let issue = audit
                .issues
                .iter()
                .find(|v| v.node_key == "#b" && v.check == check)
                .unwrap();
            assert_eq!(
                issue.style_ref.as_ref().unwrap().property.as_deref(),
                Some(property),
                "{check}"
            );
        }
    }

    #[test]
    fn nested_css_and_invalid_math_cannot_reset_valid_dimensions() {
        let sheet = r#"
            @layer components {
                .outer { width:220px; @media (width >= 640px) {
                    & > .inner { width:calc(2rem + 4px);height:12px }
                } }
            }
            .inner {width:calc(1px / 0);height:calc(1px * 2px)}
        "#;
        let frame = styled_frame(
            "<div class=outer><section class=inner></section></div>",
            sheet,
            800.0,
        );
        assert_eq!(
            (frame.nodes[2].box_rect.w, frame.nodes[2].box_rect.h),
            (36.0, 12.0)
        );
    }

    #[test]
    fn image_pixels_and_dimensions_reach_the_committed_frame() {
        let mut dom = DomArena::parse_html("<style>body{margin:0}</style><img src='a.png' alt='Preview'><img id=scaled src='a.png' style='width:80px'>");
        let bitmap = |v: u8| {
            Arc::new(scene_ir::ImageData {
                width: 4,
                height: 2,
                rgba: vec![v; 32].into(),
            })
        };
        dom.images.insert("a.png".into(), bitmap(255));
        let a = frame_at(&dom, 0.0, &mut TransitionState::default());
        let images: Vec<_> = a
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::Image { rect, image, .. } => Some((*rect, image)),
                _ => None,
            })
            .collect();
        assert_eq!(a.nodes[1].name, "Preview");
        assert_eq!(images.len(), 2);
        assert_eq!(
            images[0].0,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 4.0,
                h: 2.0
            }
        );
        assert_eq!((images[1].0.w, images[1].0.h), (80.0, 40.0));
        assert!(Arc::ptr_eq(images[0].1, images[1].1));
        dom.images.insert("a.png".into(), bitmap(123));
        let b = frame_at(&dom, 0.0, &mut TransitionState::default());
        assert_ne!(a.content_hash, b.content_hash);
        assert_eq!(images[0].1.rgba[0], 255);
    }

    #[test]
    fn text_line_carries_the_document_font_and_hashes_its_bytes() {
        let mut dom = DomArena::parse_html("<div style='font-family:Demo'>Text</div>");
        let face = Arc::new(scene_ir::FontData {
            family: "Demo".into(),
            bytes: Arc::from([1u8, 2, 3]),
        });
        dom.fonts.insert("demo".into(), face.clone());
        let a = frame_at(&dom, 0.0, &mut TransitionState::default());
        assert!(a.display_list.items.iter().any(
            |item| matches!(item, DisplayItem::TextLine {font:Some(f),..} if Arc::ptr_eq(f,&face))
        ));
        dom.fonts.clear();
        let b = frame_at(&dom, 0.0, &mut TransitionState::default());
        assert_ne!(a.content_hash, b.content_hash);
    }

    fn frame_at(dom: &DomArena, clock_ms: f64, state: &mut TransitionState) -> SceneFrame {
        build_scene_with_transitions(
            LayoutInput {
                dom,
                extra_css: &[],
                tab_id: "t",
                scene_id: "s",
                frame_seq: 1,
                clock_ms,
                clock_mode: ClockMode::Manual,
                viewport: Viewport {
                    width: 800.0,
                    height: 450.0,
                    dpr: 2.0,
                },
                scroll_x: 0.0,
                scroll_y: 0.0,
            },
            state,
        )
    }

    #[test]
    fn mixed_inline_runs_keep_parent_text_and_source_order() {
        let dom = DomArena::parse_html("<p>Buy <strong>two</strong> tickets</p>");
        let frame = frame_at(&dom, 0.0, &mut TransitionState::default());
        let runs: Vec<_> = frame
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::TextLine { text, x, y, .. } => Some((text.as_str(), *x, *y)),
                _ => None,
            })
            .collect();
        assert_eq!(
            runs.iter().map(|r| r.0).collect::<Vec<_>>(),
            ["Buy", "two", "tickets"]
        );
        assert!(
            runs.windows(2).all(|p| p[0].1 < p[1].1 && p[0].2 == p[1].2),
            "{runs:?}"
        );
    }

    #[test]
    fn dashboard_fits_both_default_body_margins() {
        let articles = (0..60)
            .map(|i| format!("<article>Sample {i}<br>{}%</article>", i * 31 % 100))
            .collect::<String>();
        let dom = DomArena::parse_html(&format!("<style>body{{font:18px system-ui}}main{{display:grid;grid-template-columns:repeat(5,1fr);gap:12px}}article{{padding:12px}}</style><h1>Runtime metrics</h1><main>{articles}</main>"));
        let frame = frame_at(&dom, 0.0, &mut TransitionState::default());
        let cells: Vec<_> = frame.nodes.iter().filter(|n| n.tag == "article").collect();
        assert_eq!(cells.len(), 60);
        for row in cells.chunks_exact(5) {
            assert_eq!(row[0].box_rect.x, 8.0);
            assert_eq!(row[4].box_rect.x + row[4].box_rect.w, 792.0);
            assert!(row.iter().all(|n| n.text.as_ref().unwrap().lines == 2));
        }
        let audit = scene_ir::audit_frame(
            &frame,
            None,
            &["orphan".into(), "clip".into()],
            0.0,
            1.0,
            0.0,
        );
        assert!(audit.issues.is_empty(), "{:?}", audit.issues.first());
    }

    #[test]
    fn audit_finds_clipped_text_and_low_contrast_after_compositing() {
        let dom = DomArena::parse_html("<div id=cut style='width:8px;height:6px;overflow:hidden'>LongWord</div>
        <div style='background:black;opacity:.2'><div id=faint style='color:white'>Faint text</div></div>");
        let frame = frame_at(&dom, 0.0, &mut TransitionState::default());
        let audit = scene_ir::audit_frame(&frame, None, &[], 45.0, 4.5, 24.0);
        assert!(audit
            .issues
            .iter()
            .any(|i| i.node_key == "#cut" && i.check == "clip"));
        assert!(audit
            .issues
            .iter()
            .any(|i| i.node_key == "#faint" && i.check == "contrast"));
    }

    fn painted_lines(frame: &SceneFrame, id: usize) -> Vec<(f32, f32)> {
        frame
            .display_list
            .items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::TextLine { node_id, x, y, .. } if *node_id == id => Some((*x, *y)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn long_text_wraps_inside_flex_rows_and_inline_runs() {
        let words = "wrap these words ".repeat(20);
        let frame = styled_frame(
            &format!("<div id=row><span id=item>{words}</span></div><p id=para>{words}<a>link</a></p>"),
            "body{margin:0}#row{display:flex;width:200px}#item{padding:0 10px}#para{width:200px;margin:0}",
            800.0,
        );
        for key in ["#item", "#para"] {
            let node = frame.nodes.iter().find(|n| n.node_key == key).unwrap();
            let painted = painted_lines(&frame, node.id);
            let text = node.text.as_ref().unwrap();
            assert!(painted.len() > 1, "{key}: {painted:?}");
            assert_eq!(text.lines, painted.len(), "{key}");
            assert!(node.box_rect.w <= 200.0, "{key}: {:?}", node.box_rect);
            assert!(
                text.lines as f32 * text.line_height_px <= node.box_rect.h + 0.5,
                "{key}: {:?}",
                node.box_rect
            );
        }
        let item = frame.nodes.iter().find(|n| n.node_key == "#item").unwrap();
        assert!(painted_lines(&frame, item.id)
            .iter()
            .all(|line| line.0 >= item.box_rect.x + 10.0));
    }

    #[test]
    fn rounded_boxes_paint_text_on_the_lines_layout_measured() {
        // The border box is C + 0.98 at x 0.5, which rounds to C and leaves less
        // content width than the measured label.
        let frame = styled_frame(
            "<button id=save>Save changes</button>",
            "body{margin:0}button{position:absolute;left:0.5px;top:0;padding:0 0.49px;border:0;font:16px system-ui}",
            800.0,
        );
        let save = frame.nodes.iter().find(|n| n.node_key == "#save").unwrap();
        assert_eq!(painted_lines(&frame, save.id).len(), 1);
        assert_eq!(save.text.as_ref().unwrap().lines, 1);
    }

    #[test]
    fn body_overflow_hidden_clips_to_the_viewport() {
        let frame = styled_frame(
            "<div id=stage></div>",
            "body{margin:0;overflow:hidden}#stage{position:fixed;top:0;left:0;width:800px;height:450px;background:#123}",
            800.0,
        );
        let stage = frame.nodes.iter().find(|n| n.node_key == "#stage").unwrap();
        assert_eq!(
            stage.clip,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 450.0
            }
        );
        assert_eq!(frame.hit_test(10.0, 10.0).unwrap().id, stage.id);
        assert!(!frame
            .display_list
            .items
            .iter()
            .any(|item| matches!(item, DisplayItem::PushClip { .. })));
    }

    #[test]
    fn tall_line_boxes_centre_their_glyphs() {
        let frame = styled_frame(
            "<div id=label>Label</div>",
            "body{margin:0}#label{height:40px;line-height:40px;font-size:16px}",
            800.0,
        );
        let label = frame.nodes.iter().find(|n| n.node_key == "#label").unwrap();
        let (y, family, weight) = frame
            .display_list
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItem::TextLine {
                    node_id,
                    y,
                    font_family,
                    font_weight,
                    ..
                } if *node_id == label.id => Some((*y, font_family.clone(), *font_weight)),
                _ => None,
            })
            .unwrap();
        let fonts = BTreeMap::new();
        let normal = text::TextMeasurer::new(&fonts).normal_height(&family, 16.0, weight);
        assert!(normal < 30.0, "{normal}");
        assert!(
            (y - label.box_rect.y - (40.0 - normal) / 2.0).abs() < 0.01,
            "{y} {normal}"
        );
    }

    #[test]
    fn text_beside_element_children_is_audited() {
        let frame = styled_frame(
            "<button id=save><i></i>Save</button><p id=note>Low contrast <b>x</b></p>",
            "#save{color:#bbb;background:#fff}#note{color:#ccc}",
            800.0,
        );
        let audit = scene_ir::audit_frame(&frame, None, &[], 45.0, 4.5, 24.0);
        for key in ["#save", "#note"] {
            let node = frame.nodes.iter().find(|n| n.node_key == key).unwrap();
            assert_eq!(node.text.as_ref().unwrap().lines, 1, "{key}");
            assert!(
                audit
                    .issues
                    .iter()
                    .any(|i| i.node_key == key && i.check == "contrast"),
                "{key}"
            );
        }
    }

    #[test]
    fn inline_controls_inherit_text_style_and_shrink_to_their_label() {
        for suffix in ["", "<p>Status</p>"] {
            let frame = styled_frame(
                &format!("<section><button>Clicks 0</button>{suffix}</section>"),
                "body{font:13.5px/20px system-ui;color:#234567}button{font:inherit;color:inherit;padding:0;border:0}",
                800.0,
            );
            let button = frame.nodes.iter().find(|n| n.tag == "button").unwrap();
            let text = button.text.as_ref().unwrap();
            assert_eq!(text.size_px, 13.5);
            assert_eq!(button.box_rect.h, 20.0);
            assert!((button.box_rect.w - text.last_line_width).abs() <= 1.0);
        }
    }

    #[test]
    fn ratio_is_preferred_over_empty_space_but_respects_intrinsic_content() {
        let frame = styled_frame(
            "<section id=short><div></div></section>
             <section id=tall><div></div></section>
             <section id=zero><div></div></section>",
            "body{margin:0}section{display:grid;width:180px;max-width:120px;aspect-ratio:3 / 2;align-content:center}
             div{height:120px}#short div{height:30px}#zero{min-height:0}",
            800.0,
        );
        let heights: Vec<_> = frame
            .nodes
            .iter()
            .filter(|n| n.tag == "section")
            .map(|n| n.box_rect.h)
            .collect();
        assert_eq!(heights, [80.0, 120.0, 80.0]);
    }

    #[test]
    fn cross_alignment_and_positioning_respect_the_containing_block() {
        let frame = styled_frame(
            "<main><div id=end></div><div id=center></div><div id=stretch></div></main>
             <section><span><div id=child></div></span></section>
             <div id=fixed></div><div id=absolute></div>",
            "body{margin:12px}main{display:flex;align-items:flex-start;height:80px}
             main div{width:28px;height:20px}#end{align-self:flex-end}
             #center{align-self:center}#stretch{height:auto;align-self:stretch}
             section{height:80px;width:140px}span{position:relative;top:40px;left:70px}
             #child{width:20px;height:20px;position:relative;top:-50%;left:-50%}
             #fixed,#absolute{width:10px;height:10px;top:2px;left:5px}
             #fixed{position:fixed}#absolute{position:absolute}",
            800.0,
        );
        let rect = |key| {
            frame
                .nodes
                .iter()
                .find(|n| n.node_key == key)
                .unwrap()
                .box_rect
        };
        assert_eq!(rect("#end").y, 72.0);
        assert_eq!(rect("#center").y, 42.0);
        assert_eq!(rect("#stretch").h, 80.0);
        assert_eq!((rect("#child").x, rect("#child").y), (12.0, 92.0));
        for key in ["#fixed", "#absolute"] {
            assert_eq!((rect(key).x, rect(key).y), (5.0, 2.0));
        }
    }

    #[test]
    fn fixed_and_sticky_boxes_account_for_scroll_and_containing_blocks() {
        let dom = DomArena::parse_html(
            "<style>body{margin:0}main{height:1000px;margin-left:50px;padding-top:120px}
            #sticky{position:sticky;top:8px;height:30px}
            #fixed{position:fixed;right:12px;bottom:20px;width:100px;height:30px}
            #abs{position:absolute;left:15px;top:200px;width:60px;height:20px}
            </style><main><div id=sticky></div><div id=fixed></div><div id=abs></div></main>",
        );
        let frame = build_scene(LayoutInput {
            dom: &dom,
            extra_css: &[],
            tab_id: "t",
            scene_id: "s",
            frame_seq: 1,
            clock_ms: 0.0,
            clock_mode: ClockMode::Manual,
            viewport: Viewport {
                width: 800.0,
                height: 450.0,
                dpr: 1.0,
            },
            scroll_x: 0.0,
            scroll_y: 160.0,
        });
        let rect = |key| {
            frame
                .nodes
                .iter()
                .find(|n| n.node_key == key)
                .unwrap()
                .box_rect
        };
        assert_eq!(
            rect("#fixed"),
            Rect {
                x: 688.0,
                y: 400.0,
                w: 100.0,
                h: 30.0
            }
        );
        assert_eq!(rect("#sticky").y, 8.0);
        assert_eq!(
            rect("#abs"),
            Rect {
                x: 15.0,
                y: 40.0,
                w: 60.0,
                h: 20.0
            }
        );
    }

    #[test]
    fn transition_uses_manual_elapsed_time_handles_interruption_and_forks() {
        let mut dom = DomArena::parse_html(
            "<div style='width:10px;height:20px;transition:width .2s linear 10ms'></div>",
        );
        let id = dom.find_first_tag("div").unwrap();
        let mut state = TransitionState::default();
        let width = |dom: &DomArena, time, state: &mut TransitionState| {
            frame_at(dom, time, state).nodes[1].box_rect.w
        };
        assert_eq!(width(&dom, 0.0, &mut state), 10.0);
        assert!(!state.is_animating(0.0));
        dom.set_style_prop(id, "width", "210px");
        assert_eq!(width(&dom, 90.0, &mut state), 10.0);
        assert!(state.is_animating(90.0));
        assert_eq!(width(&dom, 100.0, &mut state), 10.0);
        assert_eq!(width(&dom, 200.0, &mut state), 110.0);
        let mut fork = state.clone();
        assert_eq!(width(&dom, 300.0, &mut fork), 210.0);
        assert!(!fork.is_animating(300.0));
        dom.set_style_prop(id, "width", "10px");
        assert_eq!(width(&dom, 200.0, &mut state), 110.0);
        assert_eq!(width(&dom, 310.0, &mut state), 60.0);
        assert_eq!(width(&dom, 410.0, &mut state), 10.0);
    }

    #[test]
    fn midpoint_paints_background_and_opacity_on_element_itself() {
        let mut dom = DomArena::parse_html("<div style='background:black;opacity:1;height:20px;transition:all 100ms linear'></div>");
        let id = dom.find_first_tag("div").unwrap();
        let mut state = TransitionState::default();
        frame_at(&dom, 0.0, &mut state);
        dom.set_style_prop(id, "background", "white");
        dom.set_style_prop(id, "opacity", "0");
        let before = frame_at(&dom, 20.0, &mut state);
        let during = frame_at(&dom, 70.0, &mut state);
        assert!(matches!(
            during.display_list.items.as_slice(),
            [
                DisplayItem::PushOpacity { alpha: 0.5 },
                DisplayItem::FillRect {
                    color: Rgba {
                        r: 128,
                        g: 128,
                        b: 128,
                        a: 255
                    },
                    ..
                },
                DisplayItem::PopOpacity
            ]
        ));
        assert_ne!(before.content_hash, during.content_hash);
        assert_eq!(
            during.content_hash,
            frame_at(&dom, 70.0, &mut state).content_hash
        );
        assert_eq!(frame_at(&dom, 120.0, &mut state).nodes.len(), 1);
    }

    #[test]
    fn replacing_children_reclaims_removed_nodes() {
        let mut dom = DomArena::parse_html("<p>Initial</p>");
        let p = dom.find_first_tag("p").unwrap();
        for i in 0..100 {
            dom.set_text_content(p, &format!("Update {i}"));
            dom.replace_children_from_html(p, "<span id=active>Text</span>")
                .unwrap();
        }
        assert_eq!(dom.text_content(p), "Text");
        assert_eq!(
            dom.nodes
                .iter()
                .filter(|n| dom.attr(n.id, "id") == Some("active"))
                .count(),
            1
        );
        assert!(dom.nodes.len() < 12);
    }

    #[test]
    fn duplicate_html_ids_have_distinct_keys_in_document_order() {
        let mut dom = DomArena::parse_html("<div id=x></div><div id=x></div>");
        let ids = dom.collect_tags("div");
        assert_eq!(dom.node_key(ids[0]), "#x");
        assert_ne!(dom.node_key(ids[0]), dom.node_key(ids[1]));
        dom.remove_attr(ids[0], "id");
        assert_eq!(dom.node_key(ids[1]), "#x");
        dom.set_attr(ids[0], "id", "x");
        assert_ne!(dom.node_key(ids[0]), dom.node_key(ids[1]));
        let mut state = TransitionState::default();
        let a = frame_at(&dom, 0.0, &mut state);
        dom.set_attr(ids[0], "style", "width:51px");
        let b = frame_at(&dom, 1.0, &mut state);
        let diff = scene_ir::diff_frames(&a, &b, None);
        assert_eq!(diff.resized[0].node_key, "#x");
    }

    #[test]
    fn deep_documents_and_fragments_fail_before_layout_without_mutating_the_parent() {
        let deep = "<div>".repeat(10_000);
        assert!(DomArena::try_parse_html(&deep).is_err());
        let mut dom = DomArena::try_parse_html("<p>Keep</p>").unwrap();
        let p = dom.find_first_tag("p").unwrap();
        assert!(dom.replace_children_from_html(p, &deep).is_err());
        assert_eq!(dom.visible_text(p), "Keep");
        assert!(DomArena::try_parse_html(&format!("<template>{deep}</template>")).is_err());
        let mut dom =
            DomArena::try_parse_html(&format!("{}<p>Unchanged</p>", "<div>".repeat(35))).unwrap();
        let p = dom.find_first_tag("p").unwrap();
        assert!(dom
            .replace_children_from_html(p, &"<section>".repeat(20))
            .is_err());
        assert_eq!(dom.text_content(p), "Unchanged");
    }

    #[test]
    fn serializing_dom_mutations_keeps_text_inert_and_css_values_intact() {
        let mut dom = DomArena::parse_html(
            r#"<div style="font-family:'a;b';color:#fff !IMPORTANT">OK</div><script>1<2</script>"#,
        );
        let id = dom.find_first_tag("div").unwrap();
        dom.set_style_prop(id, "opacity", "0.8");
        let style = resolve_style(&dom, id, &[], &ComputedStyle::default(), 400.0, 300.0);
        assert_eq!(style.font_family, "a;b");
        assert_eq!(style.color, Rgba::WHITE);
        dom.set_text_content(id, "One <b> & two");
        let html = dom.serialize_html(dom.doc_id);
        assert!(html.contains("One &lt;b&gt; &amp; two"));
        assert!(html.contains("<script>1<2</script>"));
    }

    #[test]
    fn malformed_html_and_css_have_bounded_output() {
        for html in [
            "<b><p>a<i>b</b>c</i><table>outside<tr><td>inside",
            "<template><svg><foreignObject><div>Hi</div></foreignObject></svg></template>",
            "<div style='width:NaNpx;color:rgb(bad)'><svg><title>Test</title></svg>",
            "<table><b><td>malformed</table></span><!--",
        ] {
            let dom = DomArena::try_parse_html(html).unwrap();
            let frame = frame_at(&dom, 0.0, &mut TransitionState::default());
            assert!(frame.nodes.iter().all(|n| n.box_rect.area().is_finite()));
        }
        let deep = format!(
            "{}div{{width:1px}}{}div{{width:2px}}",
            "@layer{".repeat(1024),
            "}".repeat(1024)
        );
        let sheet = css::parse_stylesheet("deep", &deep, 0);
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.rules[0].declarations[0].value, "2px");
        let tracks = "repeat(64,1fr) ".repeat(512);
        let sheet =
            css::parse_stylesheet("grid", &format!("div{{grid-template-columns:{tracks}}}"), 0);
        let dom = DomArena::parse_html("<div></div>");
        let id = dom.find_first_tag("div").unwrap();
        let style = resolve_style(&dom, id, &[sheet], &ComputedStyle::default(), 400.0, 300.0);
        assert!(style.grid_cols.len() <= 256);
    }

    #[test]
    fn unsupported_selectors_and_nonfinite_values_are_rejected() {
        for selector in [":not()", "button:unknown", "#", "header >", "input[open"] {
            assert!(
                css::parse_selector_list(selector).0.is_empty(),
                "{selector}"
            );
        }
        for invalid in ["NaNpx", "1e100px", "infem", "NaNvh", "NaN%"] {
            assert_eq!(
                css::parse_length(invalid, 16.0, 100.0, 100.0),
                LengthVal::Auto
            );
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
            dom: &dom,
            extra_css: &[],
            tab_id: "t",
            scene_id: "s1",
            frame_seq: 1,
            clock_ms: 0.0,
            clock_mode: ClockMode::Manual,
            viewport: Viewport {
                width: 800.0,
                height: 450.0,
                dpr: 2.0,
            },
            scroll_x: 0.0,
            scroll_y: 0.0,
        });
        let articles: Vec<_> = frame.nodes.iter().filter(|n| n.tag == "article").collect();
        assert_eq!(articles.len(), 2);
        assert_eq!(articles[1].text.as_ref().unwrap().lines, 2);
        assert!(
            articles[1].box_rect.x > articles[0].box_rect.x + articles[0].box_rect.w,
            "grid columns should lay out side by side"
        );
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

    fn lines(frame: &SceneFrame, key: &str) -> Vec<String> {
        let node = frame.nodes.iter().find(|n| n.node_key == key).unwrap();
        let text = |item: &DisplayItem| match item {
            DisplayItem::TextLine { node_id, text, .. } if *node_id == node.id => {
                Some(text.clone())
            }
            _ => None,
        };
        frame.display_list.items.iter().filter_map(text).collect()
    }

    fn size(frame: &SceneFrame, key: &str) -> (f32, f32) {
        let node = frame.nodes.iter().find(|n| n.node_key == key).unwrap();
        (node.box_rect.w, node.box_rect.h)
    }

    fn rect(frame: &SceneFrame, key: &str) -> [f32; 4] {
        let r = frame
            .nodes
            .iter()
            .find(|n| n.node_key == key)
            .unwrap()
            .box_rect;
        [r.x, r.y, r.w, r.h]
    }

    #[test]
    fn a_border_on_one_side_takes_room_and_is_drawn() {
        let frame = styled_frame(
            "<p id=a style=\"border-bottom:1px solid #f00\"></p><p id=b style=\"border-left:4px solid\"></p>\
             <p id=c style=\"border:2px solid #000;border-top:none\"></p><p id=d style=\"border-top:1px red\"></p>\
             <p id=e style=\"border-style:solid;border-width:1px;border-top-width:5px\"></p>\
             <p id=f style=\"border:1px solid #000\"></p><p id=g style=\"border:thick solid\"></p>",
            "body{margin:0} p{margin:0;height:20px;color:#00f}",
            200.0,
        );
        for (key, height) in [("#a", 21.0), ("#b", 20.0), ("#c", 22.0), ("#d", 20.0)] {
            assert_eq!(size(&frame, key).1, height, "{key}");
        }
        for (key, height) in [("#e", 26.0), ("#f", 22.0), ("#g", 30.0)] {
            assert_eq!(size(&frame, key).1, height, "{key}");
        }
        let strips = |key: &str| -> Vec<(Rect, Rgba)> {
            let id = frame.nodes.iter().find(|n| n.node_key == key).unwrap().id;
            let strip = |item: &DisplayItem| match item {
                DisplayItem::FillRect {
                    node_id,
                    rect,
                    color,
                    ..
                } if *node_id == id => Some((*rect, *color)),
                _ => None,
            };
            frame.display_list.items.iter().filter_map(strip).collect()
        };
        let (line, red) = strips("#a")[0];
        assert_eq!([line.x, line.y, line.w, line.h], [0.0, 20.0, 200.0, 1.0]);
        assert_eq!([red.r, red.g, red.b], [255, 0, 0]);
        // Without a colour the border has the text colour.
        let (bar, blue) = strips("#b")[0];
        assert_eq!([bar.x, bar.w, bar.h], [0.0, 4.0, 20.0]);
        assert_eq!([blue.r, blue.g, blue.b], [0, 0, 255]);
        assert_eq!(strips("#c").len(), 3);
        assert!(strips("#d").is_empty());
    }

    #[test]
    fn controls_show_and_centre_their_text() {
        let frame = styled_frame(
            "<p id=a style=\"text-transform:uppercase\">Account <span id=s>name</span></p>\
             <p id=b style=\"text-transform:capitalize\">two words</p>\
             <button id=c style=\"height:40px\">Save</button><input id=d placeholder=Email>\
             <select id=e><option>One</option><option selected>Two</option></select><input id=f value=typed>",
            "body{margin:0} p{margin:0;font:16px/20px system-ui} button,input,select{display:block;font:16px/20px system-ui;border:0;padding:0}",
            400.0,
        );
        assert_eq!(lines(&frame, "#a"), ["ACCOUNT"]);
        assert_eq!(lines(&frame, "#s"), ["NAME"]);
        assert_eq!(lines(&frame, "#b"), ["Two Words"]);
        assert_eq!(lines(&frame, "#e"), ["Two"]);
        let line = |key: &str| {
            let id = frame.nodes.iter().find(|n| n.node_key == key).unwrap().id;
            let found = frame.display_list.items.iter().find_map(|item| match item {
                DisplayItem::TextLine {
                    node_id, y, color, ..
                } if *node_id == id => Some((*y, *color)),
                _ => None,
            });
            found.unwrap()
        };
        let [_, top, _, height] = rect(&frame, "#c");
        let plain = line("#a").0 - rect(&frame, "#a")[1];
        assert_eq!(height, 40.0);
        assert_eq!(line("#c").0 - top, plain + 10.0);
        assert_eq!(line("#d").1.r, 169);
        assert_eq!(line("#f").1.r, 0);
    }

    #[test]
    fn line_heights_keep_their_fractions() {
        let text = "word ".repeat(40);
        let frame = styled_frame(
            &format!("<p id=a>one</p><p id=b>{text}</p><p id=c>after</p>"),
            "body{margin:0} p{margin:0;width:300px;font:17px/1.6 system-ui}",
            400.0,
        );
        let lines = lines(&frame, "#b").len() as f32;
        assert!(lines > 3.0);
        // Ten paragraphs of 27.2px lines must not drift by a pixel each.
        let top = rect(&frame, "#c")[1];
        assert!(
            (top - (lines + 1.0) * 27.2).abs() <= 0.5,
            "{top} after {lines} lines"
        );
    }

    #[test]
    fn text_align_places_inline_boxes() {
        let frame = styled_frame(
            "<div style=\"text-align:center\"><h1>Title</h1><a id=a>Go</a></div>\
             <div style=\"text-align:right\"><p>Text</p><a id=b>Go</a></div>\
             <div style=\"text-align:center\"><a id=c>Go</a></div>\
             <div style=\"text-align:center\"><p>Text</p><section id=d></section></div>\
             <div><p>Text</p><a id=e>Go</a></div>",
            "body{margin:0} div{width:400px} a{display:inline-block;width:100px;height:20px} section{width:100px;height:20px}",
            400.0,
        );
        for (key, x) in [
            ("#a", 150.0),
            ("#b", 300.0),
            ("#c", 150.0),
            ("#d", 0.0),
            ("#e", 0.0),
        ] {
            assert_eq!(rect(&frame, key)[0], x, "{key}");
        }
    }

    #[test]
    fn narrow_columns_share_space_and_wrap_at_hyphens() {
        for span in 2..=5 {
            let cells = "<td>a</td>".repeat(span);
            let f=styled_frame(&format!("<table id=t><tr><td colspan={span}>UnbreakableWord</td></tr><tr>{cells}</tr></table>"),"table{width:24px;border-collapse:collapse}",300.);
            assert!(size(&f, "#t").0 > 80.);
        }
        for width in [212, 240, 288, 311] {
            let frame = styled_frame(
                "<main><div id=a><input></div><div id=b><input></div></main><p id=h>Sign-ups</p>
                 <table><tr><td id=c>INV-1042</td><td>two part customer name</td></tr>
                 <tr><td id=d>1</td><td>other</td></tr></table>",
                "body{margin:0}main{display:flex}main div{flex:1}input,table{width:100%}
                 input{box-sizing:border-box}p{font:16px system-ui;width:46px}td{padding:10px}",
                width as f32,
            );
            assert_eq!(size(&frame, "#a").0 + size(&frame, "#b").0, width as f32);
            assert_eq!(lines(&frame, "#h"), ["Sign-", "ups"]);
            assert_eq!(size(&frame, "#c").0, size(&frame, "#d").0);
        }
    }

    #[test]
    fn flex_and_whitespace_equivalences_hold_at_fractional_widths() {
        for n in 1..=16 {
            let width = 140.0 + n as f32 * 9.25;
            let grow = 1 + n % 4;
            let render = |flex: &str, space: &str| {
                styled_frame(
                &format!("<div><p id=a>wide{space}words{space}wrap</p><p id=b>b</p></div>"),
                &format!("body,p{{margin:0}}div{{display:flex;gap:3px}}p{{min-width:0;flex:1;line-height:17.5px;padding-left:0.4px}}#a{{flex:{flex};border-right:1px solid}}"),width)
            };
            let short = render(&grow.to_string(), "\n  ");
            let long = render(&format!("{grow} 1 0%"), " ");
            for key in ["#a", "#b"] {
                assert_eq!(rect(&short, key), rect(&long, key));
                assert_eq!(lines(&short, key), lines(&long, key));
                let node = short
                    .nodes
                    .iter()
                    .find(|node| node.node_key == key)
                    .unwrap();
                assert_eq!(
                    painted_lines(&short, node.id).len(),
                    node.text.as_ref().unwrap().lines
                );
            }
        }
    }

    #[test]
    fn a_table_lines_its_cells_up_in_columns() {
        let frame = styled_frame(
            "<table id=t><thead id=h><tr id=r0><th id=h0>Name</th><th id=h1>Much longer heading</th></tr></thead>\
             <tbody><tr id=r1><td id=a0>A longer first cell</td><td id=a1>x</td></tr>\
             <tr id=r2><td id=b0>y</td><td id=b1>z</td></tr></tbody></table>\
             <table id=u><tr><td id=u0>one</td><td id=u1>two two</td></tr><tr><td id=u2 colspan=2>both</td></tr></table>\
             <table id=v><tr><td id=v0>one</td><td id=v1>two</td></tr><tr><td id=v2>three</td><td id=v3>four</td></tr></table>",
            "body{margin:0} table{font:16px/20px system-ui} #t{width:600px;border-collapse:collapse}\
             #t td,#t th{padding:10px;border-bottom:1px solid #000}\
             #v{border-collapse:collapse} #v td{border:1px solid #000;padding:0;width:50px}",
            800.0,
        );
        let [x0, y0, w0, h0] = rect(&frame, "#h0");
        let [x1, _, w1, _] = rect(&frame, "#h1");
        assert_eq!([x0, y0, h0], [0.0, 0.0, 41.0]);
        assert_eq!(x1, w0);
        assert_eq!(w0 + w1, 600.0);
        // Spare width is shared in proportion to what each column needs.
        assert!(w0 > 250.0 && w1 > w0, "{w0} {w1}");
        for (row, (left, right)) in [("#a0", "#a1"), ("#b0", "#b1")].iter().enumerate() {
            assert_eq!(rect(&frame, left), [0.0, 41.0 * (row + 1) as f32, w0, 41.0]);
            assert_eq!(rect(&frame, right), [w0, 41.0 * (row + 1) as f32, w1, 41.0]);
        }
        assert_eq!(rect(&frame, "#t"), [0.0, 0.0, 600.0, 123.0]);
        assert_eq!(rect(&frame, "#r2"), [0.0, 82.0, 600.0, 41.0]);
        assert_eq!(rect(&frame, "#h")[3], 41.0);
        // Without a width a table is as wide as its content. Cells are 2px apart.
        let [ux, uy, uw, uh] = rect(&frame, "#u0");
        let [vx, _, vw, _] = rect(&frame, "#u1");
        assert_eq!([ux, uy, uh], [2.0, 125.0, 22.0]);
        assert_eq!(vx, ux + uw + 2.0);
        assert_eq!(rect(&frame, "#u"), [0.0, 123.0, vx + vw + 2.0, 50.0]);
        assert_eq!(rect(&frame, "#u2"), [2.0, 149.0, uw + vw + 2.0, 22.0]);
        // An empty table, a huge span and a row without a table must not break layout.
        styled_frame(
            "<table style=\"border-collapse:collapse\"><tr id=r><td>a</td></tr></table><table></table>\
             <table><tr><td colspan=5000>x</td><td colspan=0>y</td></tr></table><div style=\"display:table-row\">z</div>",
            "td{border:1px solid}",
            400.0,
        );
        // Collapsed borders are shared: 50px of content, one 1px line between cells.
        assert_eq!(rect(&frame, "#v0"), [0.0, 173.0, 52.0, 22.0]);
        assert_eq!(rect(&frame, "#v1"), [51.0, 173.0, 52.0, 22.0]);
        assert_eq!(rect(&frame, "#v3"), [51.0, 194.0, 52.0, 22.0]);
        assert_eq!(rect(&frame, "#v"), [0.0, 173.0, 103.0, 43.0]);
    }

    #[test]
    fn source_newlines_are_spaces_and_only_br_and_pre_break_lines() {
        let frame = styled_frame(
            "<p id=a>\n  one\n  two\n</p><p id=b>one two</p><p id=c>one<br>two</p><p id=d>one<br></p>\
             <pre id=e>\n  one\n    two\n</pre><p id=f style=\"white-space:pre-line\">one\n   two   three</p>\
             <p id=g style=\"white-space:nowrap;width:20px\">one\ntwo three</p>\
             <p id=h style=\"white-space:pre-wrap;width:90px\">one  two\nthree four five</p>\
             <div style=\"white-space:pre\"><p id=i>x\n y</p><p id=j style=\"white-space:normal\">x\n y</p></div>\
             <p id=k>a <span id=s>bold\n  word</span>\n  after</p><textarea id=t>one\ntwo</textarea>",
            "body{margin:0} p,pre,textarea{margin:0;padding:0;border:0;font:16px/18px system-ui}",
            800.0,
        );
        for (key, expected) in [
            ("#a", &["one two"][..]),
            ("#b", &["one two"]),
            ("#c", &["one", "two"]),
            ("#d", &["one"]),
            ("#e", &["  one", "    two"]),
            ("#f", &["one", "two three"]),
            ("#g", &["one two three"]),
            ("#h", &["one  two", "three four", "five"]),
            ("#i", &["x", " y"]),
            ("#j", &["x y"]),
            ("#s", &["bold word"]),
            ("#t", &["one", "two"]),
        ] {
            assert_eq!(lines(&frame, key), expected, "{key}");
            assert_eq!(size(&frame, key).1, 18.0 * expected.len() as f32, "{key}");
        }
        assert_eq!(lines(&frame, "#k"), ["a", "after"]);
        assert_eq!(size(&frame, "#k").1, 18.0);
    }

    #[test]
    fn the_flex_shorthand_sets_grow_shrink_and_basis() {
        let long = "a much longer piece of text that takes far more room than the other one does";
        let frame = styled_frame(
            &format!(
                "<div><p id=a style=\"flex:1\">short</p><p id=b style=\"flex:1\">{long}</p></div>\
                 <div><p id=c style=\"flex:1 1 0%\">short</p><p id=d style=\"flex:1 1 0%\">{long}</p></div>\
                 <div><p id=e style=\"flex:0 0 200px\">x</p><p id=f style=\"flex:1\">y</p></div>\
                 <div><p id=g style=\"flex:3\">x</p><p id=h style=\"flex:1 1 0\">y</p></div>\
                 <div><p id=i style=\"flex:auto\">x</p><p id=j style=\"flex:none;width:100px\">{long}</p></div>\
                 <div><p id=k style=\"flex:1 100px\">x</p><p id=l style=\"flex:0 1 auto;width:50px\">y</p></div>\
                 <div><p id=m style=\"flex-basis:300px\">x</p><p id=n style=\"flex-grow:1\">y</p></div>\
                 <div><p id=o style=\"flex:2 2 10%\">x</p><p id=q style=\"flex:1 500px;flex:initial;width:40px\">y</p></div>\
                 <div><p id=r style=\"flex:0 0 200px;width:50px\">{long}</p><p id=u style=\"flex:1 1 0%;min-width:0\">{long}</p></div>"
            ),
            "body{margin:0} div{display:flex;width:800px} p{margin:0}",
            1000.0,
        );
        for (key, width) in [
            ("#a", 400.0),
            ("#b", 400.0),
            ("#c", 400.0),
            ("#d", 400.0),
            ("#e", 200.0),
            ("#f", 600.0),
            ("#g", 600.0),
            ("#h", 200.0),
            ("#i", 700.0),
            ("#j", 100.0),
            ("#k", 750.0),
            ("#l", 50.0),
            ("#m", 300.0),
            ("#n", 500.0),
            ("#o", 760.0),
            ("#q", 40.0),
            ("#r", 200.0),
            ("#u", 600.0),
        ] {
            assert_eq!(size(&frame, key).0, width, "{key}");
        }
    }

    #[test]
    fn descendant_combinators_try_every_ancestor() {
        let frame = styled_frame(
            "<div class=x><div><div><p id=a>t</p></div><section><b><i id=b>i</i></b></section></div></div>\
             <div class=y><div class=z><div class=y><div><p id=c>t</p></div></div></div></div><p id=d>t</p>",
            "body{margin:0} .x > div p{width:55px} .x > div > div + section i{width:9px;display:block}\
             .y > .z div > p{width:66px} .x p ~ p, .q .y p{width:1px}",
            800.0,
        );
        for (key, width) in [("#a", 55.0), ("#b", 9.0), ("#c", 66.0), ("#d", 800.0)] {
            assert_eq!(size(&frame, key).0, width, "{key}");
        }
    }
}
