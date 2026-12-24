use crate::dom::{DomArena, NodeId};
use cssparser::{Delimiter, Parser, Token};
use scene_ir::{GradientStop, LinearGradient, Rgba, StyleRef};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Declaration {
    pub property: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone)]
pub struct StyleRule {
    pub sheet: String,
    pub selector_raw: String,
    pub selector: SelectorList,
    pub declarations: Vec<Declaration>,
    pub order: usize,
}

#[derive(Debug, Clone)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
}

#[derive(Debug, Clone)]
pub struct SelectorList(pub Vec<ComplexSelector>);

#[derive(Debug, Clone)]
pub struct ComplexSelector {
    /// Stored right-to-left: (combinator_to_previous, compound)
    pub parts: Vec<(Combinator, CompoundSelector)>,
    pub specificity: (u16, u16, u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    None,
    Descendant,
    Child,
    AdjacentSibling,
    GeneralSibling,
}

#[derive(Debug, Clone, Default)]
pub struct CompoundSelector {
    pub tag: Option<String>,
    pub universal: bool,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<(String, Option<String>)>,
    pub first_child: bool,
    pub last_child: bool,
}

pub fn parse_stylesheet(sheet: &str, css: &str, order_offset: usize) -> Stylesheet {
    let mut rules = Vec::new();
    let mut parser = Parser::new(css);
    parser.set_nested_block_limit(16);
    let mut order = order_offset;
    parse_rules_block(sheet, &mut parser, &mut rules, &mut order);
    Stylesheet { rules }
}

fn parse_rules_block(sheet: &str, parser: &mut Parser, out: &mut Vec<StyleRule>, order: &mut usize) {
    while !parser.is_exhausted() {
        let start = parser.position();
        let _ = parser.parse_until_before(Delimiter::CurlyBracketBlock | Delimiter::Semicolon, |p| {
            while p.next().is_ok() {}
            Ok::<(), cssparser::ParseError<()>>(())
        });
        let header = strip_comments(parser.slice_from(start));
        let header = header.trim();
        match parser.next() {
            Ok(Token::CurlyBracketBlock) => {}
            Ok(_) => continue,
            Err(_) => break,
        }
        let _ = parser.parse_nested_block(|block| {
            if header.starts_with('@') {
                // Only descend into groups whose condition we can evaluate.
                if matches!(header, "@media all" | "@media screen" | "@layer") || header.starts_with("@layer ") {
                    parse_rules_block(sheet, block, out, order);
                }
            } else {
                let body_start = block.position();
                while block.next().is_ok() {}
                let declarations = parse_declarations(block.slice_from(body_start));
                let selector = parse_selector_list(header);
                if !selector.0.is_empty() && !declarations.is_empty() {
                    out.push(StyleRule {
                        sheet: sheet.to_string(), selector_raw: header.to_string(),
                        selector, declarations, order: *order,
                    });
                    *order += 1;
                }
            }
            Ok::<(), cssparser::ParseError<()>>(())
        });
    }
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if let Some(ch) = s[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub fn parse_declarations(input: &str) -> Vec<Declaration> {
    let cleaned = strip_comments(input);
    let mut decls = Vec::new();
    let mut buf = String::new();
    let mut paren = 0i32;
    let mut quote: Option<char> = None;
    let mut parts = Vec::new();
    for ch in cleaned.chars() {
        if let Some(q) = quote {
            buf.push(ch);
            if ch == q { quote = None; }
            continue;
        }
        match ch {
            '"' | '\'' => { quote = Some(ch); buf.push(ch); }
            '(' => { paren += 1; buf.push(ch); }
            ')' => { paren = (paren - 1).max(0); buf.push(ch); }
            ';' if paren == 0 => {
                parts.push(std::mem::take(&mut buf));
            }
            _ => buf.push(ch),
        }
    }
    if !buf.trim().is_empty() {
        parts.push(buf);
    }
    for part in parts {
        let Some((prop, val)) = part.split_once(':') else { continue };
        let prop = prop.trim().to_ascii_lowercase();
        if prop.is_empty() { continue; }
        let mut val = val.trim().to_string();
        let important = if let Some(stripped) = val.strip_suffix("!important") {
            val = stripped.trim().to_string();
            true
        } else {
            false
        };
        if !val.is_empty() {
            decls.push(Declaration { property: prop, value: val, important });
        }
    }
    decls
}

pub fn parse_selector_list(raw: &str) -> SelectorList {
    let mut list = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() { continue; }
        if let Some(sel) = parse_complex_selector(trimmed) {
            list.push(sel);
        }
    }
    SelectorList(list)
}

fn parse_complex_selector(s: &str) -> Option<ComplexSelector> {
    let mut tokens: Vec<(Combinator, String)> = Vec::new();
    let mut cur = String::new();
    let mut next_comb = Combinator::None;
    let mut bracket = 0i32;
    let mut saw_space = false;
    for ch in s.chars() {
        if ch == '[' { bracket += 1; cur.push(ch); continue; }
        if ch == ']' { bracket = (bracket - 1).max(0); cur.push(ch); continue; }
        if bracket > 0 { cur.push(ch); continue; }
        match ch {
            '>' | '+' | '~' => {
                if !cur.is_empty() {
                    tokens.push((next_comb, std::mem::take(&mut cur)));
                }
                next_comb = match ch {
                    '>' => Combinator::Child,
                    '+' => Combinator::AdjacentSibling,
                    _ => Combinator::GeneralSibling,
                };
                saw_space = false;
            }
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    tokens.push((next_comb, std::mem::take(&mut cur)));
                    next_comb = Combinator::None;
                }
                saw_space = true;
            }
            _ => {
                if saw_space && !tokens.is_empty() && next_comb == Combinator::None {
                    next_comb = Combinator::Descendant;
                }
                saw_space = false;
                cur.push(ch);
            }
        }
    }
    if !cur.is_empty() {
        tokens.push((next_comb, cur));
    }
    if tokens.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    let mut spec = (0u16, 0u16, 0u16);
    for (comb, raw_comp) in tokens.into_iter().rev() {
        let comp = parse_compound(&raw_comp);
        if comp.id.is_some() { spec.0 = spec.0.saturating_add(1); }
        spec.1 = spec.1.saturating_add((comp.classes.len() + comp.attrs.len() + comp.first_child as usize + comp.last_child as usize) as u16);
        if comp.tag.is_some() { spec.2 = spec.2.saturating_add(1); }
        parts.push((comb, comp));
    }
    Some(ComplexSelector { parts, specificity: spec })
}

fn parse_compound(s: &str) -> CompoundSelector {
    let mut comp = CompoundSelector::default();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'*' => { comp.universal = true; i += 1; }
            b'#' => {
                i += 1;
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') { i += 1; }
                comp.id = Some(s[start..i].to_string());
            }
            b'.' => {
                i += 1;
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') { i += 1; }
                comp.classes.push(s[start..i].to_string());
            }
            b'[' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b']' { i += 1; }
                let inside = &s[start..i];
                if let Some((k, v)) = inside.split_once('=') {
                    comp.attrs.push((k.trim().to_ascii_lowercase(), Some(v.trim().trim_matches('"').trim_matches('\'').to_string())));
                } else {
                    comp.attrs.push((inside.trim().to_ascii_lowercase(), None));
                }
                i = (i + 1).min(bytes.len());
            }
            b':' => {
                i += 1;
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') { i += 1; }
                match &s[start..i] {
                    "first-child" => comp.first_child = true,
                    "last-child" => comp.last_child = true,
                    _ => {}
                }
            }
            _ => {
                let start = i;
                while i < bytes.len() && !matches!(bytes[i], b'.' | b'#' | b'[' | b':') { i += 1; }
                let tag = s[start..i].to_ascii_lowercase();
                if !tag.is_empty() {
                    comp.tag = Some(tag);
                }
            }
        }
    }
    comp
}

pub fn matches_selector(dom: &DomArena, id: NodeId, sel: &ComplexSelector) -> bool {
    let Some(first) = sel.parts.first() else { return false };
    if !matches_compound(dom, id, &first.1) {
        return false;
    }
    let mut cur = id;
    let mut pending = first.0;
    for part in sel.parts.iter().skip(1) {
        match pending {
            Combinator::Descendant => {
                let mut found = None;
                let mut p = dom.nodes[cur].parent;
                while let Some(pid) = p {
                    if matches_compound(dom, pid, &part.1) {
                        found = Some(pid);
                        break;
                    }
                    p = dom.nodes[pid].parent;
                }
                let Some(next) = found else { return false };
                cur = next;
            }
            Combinator::Child => {
                let Some(pid) = dom.nodes[cur].parent else { return false };
                if !matches_compound(dom, pid, &part.1) {
                    return false;
                }
                cur = pid;
            }
            Combinator::AdjacentSibling => {
                let Some(pid) = dom.nodes[cur].parent else { return false };
                let sibs: Vec<NodeId> = dom.nodes[pid].children.iter().copied().filter(|&c| dom.tag_name(c).is_some()).collect();
                let Some(pos) = sibs.iter().position(|&c| c == cur) else { return false };
                if pos == 0 || !matches_compound(dom, sibs[pos - 1], &part.1) {
                    return false;
                }
                cur = sibs[pos - 1];
            }
            Combinator::GeneralSibling => {
                let Some(pid) = dom.nodes[cur].parent else { return false };
                let sibs: Vec<NodeId> = dom.nodes[pid].children.iter().copied().filter(|&c| dom.tag_name(c).is_some()).collect();
                let Some(pos) = sibs.iter().position(|&c| c == cur) else { return false };
                let Some(next) = sibs[..pos].iter().rev().copied().find(|&s| matches_compound(dom, s, &part.1)) else {
                    return false;
                };
                cur = next;
            }
            Combinator::None => return false,
        }
        pending = part.0;
    }
    true
}

fn matches_compound(dom: &DomArena, id: NodeId, c: &CompoundSelector) -> bool {
    let Some(tag) = dom.tag_name(id) else { return false };
    if let Some(expected_tag) = &c.tag {
        if tag != expected_tag {
            return false;
        }
    }
    if let Some(expected_id) = &c.id {
        if dom.attr(id, "id") != Some(expected_id.as_str()) {
            return false;
        }
    }
    if !c.classes.is_empty() {
        let cls = dom.attr(id, "class").unwrap_or("");
        for want in &c.classes {
            if !cls.split_whitespace().any(|have| have == want) {
                return false;
            }
        }
    }
    for (k, v) in &c.attrs {
        let Some(actual) = dom.attr(id, k) else { return false };
        if let Some(expect) = v {
            if actual != expect {
                return false;
            }
        }
    }
    if c.first_child || c.last_child {
        let Some(pid) = dom.nodes[id].parent else { return false };
        let sibs: Vec<NodeId> = dom.nodes[pid].children.iter().copied().filter(|&x| dom.tag_name(x).is_some()).collect();
        if c.first_child && sibs.first() != Some(&id) { return false; }
        if c.last_child && sibs.last() != Some(&id) { return false; }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayMode {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionMode {
    Static,
    Relative,
    Absolute,
    Fixed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LengthVal {
    Auto,
    Px(f32),
    Percent(f32),
    Vw(f32),
    Vh(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GridTrack {
    pub value: TrackVal,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrackVal {
    Px(f32),
    Percent(f32),
    Fr(f32),
    Auto,
}

#[derive(Debug, Clone)]
pub struct BoxShadow {
    pub dx: f32,
    pub dy: f32,
    pub blur: f32,
    pub color: Rgba,
}

#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub display: DisplayMode,
    pub position: PositionMode,
    pub visibility_visible: bool,
    pub opacity: f32,
    pub overflow_hidden: bool,
    pub z_index: i32,
    pub color: Rgba,
    pub background_color: Rgba,
    pub background_gradient: Option<LinearGradient>,
    pub font_family: String,
    pub font_size: f32,
    pub font_weight: u16,
    pub line_height: f32,
    pub text_align: String,
    pub width: LengthVal,
    pub height: LengthVal,
    pub min_width: LengthVal,
    pub min_height: LengthVal,
    pub max_width: LengthVal,
    pub max_height: LengthVal,
    pub top: LengthVal,
    pub right: LengthVal,
    pub bottom: LengthVal,
    pub left: LengthVal,
    pub margin: [LengthVal; 4], // top, right, bottom, left
    pub padding: [f32; 4],
    pub border_width: [f32; 4],
    pub border_color: Rgba,
    pub border_radius: f32,
    pub box_shadow: Option<BoxShadow>,
    pub flex_direction: String,
    pub flex_wrap: String,
    pub justify_content: String,
    pub align_items: String,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub gap_row: f32,
    pub gap_col: f32,
    pub grid_cols: Vec<GridTrack>,
    pub grid_rows: Vec<GridTrack>,
    pub custom_vars: BTreeMap<String, String>,
    pub style_ref: Option<StyleRef>,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: DisplayMode::Block,
            position: PositionMode::Static,
            visibility_visible: true,
            opacity: 1.0,
            overflow_hidden: false,
            z_index: 0,
            color: Rgba::BLACK,
            background_color: Rgba::TRANSPARENT,
            background_gradient: None,
            font_family: "system-ui".into(),
            font_size: 16.0,
            font_weight: 400,
            line_height: 20.0,
            text_align: "left".into(),
            width: LengthVal::Auto,
            height: LengthVal::Auto,
            min_width: LengthVal::Auto,
            min_height: LengthVal::Auto,
            max_width: LengthVal::Auto,
            max_height: LengthVal::Auto,
            top: LengthVal::Auto,
            right: LengthVal::Auto,
            bottom: LengthVal::Auto,
            left: LengthVal::Auto,
            margin: [LengthVal::Px(0.0); 4],
            padding: [0.0; 4],
            border_width: [0.0; 4],
            border_color: Rgba::TRANSPARENT,
            border_radius: 0.0,
            box_shadow: None,
            flex_direction: "row".into(),
            flex_wrap: "nowrap".into(),
            justify_content: "flex-start".into(),
            align_items: "stretch".into(),
            flex_grow: 0.0,
            flex_shrink: 1.0,
            gap_row: 0.0,
            gap_col: 0.0,
            grid_cols: Vec::new(),
            grid_rows: Vec::new(),
            custom_vars: BTreeMap::new(),
            style_ref: None,
        }
    }
}

pub fn ua_defaults(tag: &str, style: &mut ComputedStyle) {
    match tag {
        "head" | "script" | "style" | "meta" | "link" | "title" | "template" => {
            style.display = DisplayMode::None;
        }
        "body" => {
            style.margin = [LengthVal::Px(8.0); 4];
        }
        "h1" => { style.font_size = 32.0; style.font_weight = 700; style.line_height = 38.4; style.margin = [LengthVal::Px(21.44), LengthVal::Px(0.0), LengthVal::Px(21.44), LengthVal::Px(0.0)]; }
        "h2" => { style.font_size = 24.0; style.font_weight = 700; style.line_height = 28.8; style.margin = [LengthVal::Px(19.92), LengthVal::Px(0.0), LengthVal::Px(19.92), LengthVal::Px(0.0)]; }
        "h3" => { style.font_size = 18.72; style.font_weight = 700; style.line_height = 22.5; style.margin = [LengthVal::Px(18.72), LengthVal::Px(0.0), LengthVal::Px(18.72), LengthVal::Px(0.0)]; }
        "p" => { style.margin = [LengthVal::Px(16.0), LengthVal::Px(0.0), LengthVal::Px(16.0), LengthVal::Px(0.0)]; }
        "button" => {
            style.display = DisplayMode::InlineBlock;
            style.padding = [6.0, 12.0, 6.0, 12.0];
            style.border_width = [1.0; 4];
            style.border_color = Rgba { r: 160, g: 164, b: 172, a: 255 };
            style.border_radius = 4.0;
            style.background_color = Rgba { r: 239, g: 240, b: 242, a: 255 };
            style.color = Rgba::BLACK;
            style.font_size = 13.0;
            style.line_height = 17.0;
        }
        "input" | "select" => {
            style.display = DisplayMode::InlineBlock;
            style.padding = [4.0, 8.0, 4.0, 8.0];
            style.border_width = [1.0; 4];
            style.border_color = Rgba { r: 160, g: 164, b: 172, a: 255 };
            style.border_radius = 3.0;
            style.background_color = Rgba::WHITE;
            style.color = Rgba::BLACK;
            style.min_width = LengthVal::Px(140.0);
            style.min_height = LengthVal::Px(26.0);
            style.font_size = 13.0;
        }
        "span" | "a" | "strong" | "em" | "code" | "label" => {
            style.display = DisplayMode::Inline;
            if tag == "strong" { style.font_weight = 700; }
            if tag == "a" { style.color = Rgba { r: 29, g: 78, b: 216, a: 255 }; }
        }
        _ => {}
    }
}

pub fn resolve_style(
    dom: &DomArena,
    id: NodeId,
    sheets: &[Stylesheet],
    parent: &ComputedStyle,
    vw: f32,
    vh: f32,
) -> ComputedStyle {
    let mut style = ComputedStyle::default();
    // Inherited properties.
    style.color = parent.color;
    style.font_family = parent.font_family.clone();
    style.font_size = parent.font_size;
    style.font_weight = parent.font_weight;
    style.line_height = parent.line_height;
    style.text_align = parent.text_align.clone();
    style.visibility_visible = parent.visibility_visible;
    style.custom_vars = parent.custom_vars.clone();

    let tag = dom.tag_name(id).unwrap_or("");
    ua_defaults(tag, &mut style);

    let mut matched: Vec<((bool, u16, u16, u16, usize), &Declaration, &StyleRule)> = Vec::new();
    for sheet in sheets {
        for rule in &sheet.rules {
            let mut best: Option<(u16, u16, u16)> = None;
            for complex in &rule.selector.0 {
                if matches_selector(dom, id, complex) {
                    if best.map(|b| complex.specificity > b).unwrap_or(true) {
                        best = Some(complex.specificity);
                    }
                }
            }
            if let Some(spec) = best {
                for decl in &rule.declarations {
                    matched.push(((decl.important, spec.0, spec.1, spec.2, rule.order), decl, rule));
                }
            }
        }
    }
    matched.sort_by_key(|m| m.0);

    let mut winning_ref: Option<StyleRef> = None;
    let mut vars_pass = Vec::new();
    let mut normal_pass = Vec::new();
    for (_, decl, rule) in &matched {
        if decl.property.starts_with("--") {
            vars_pass.push((decl.property.as_str(), decl.value.as_str()));
        } else {
            normal_pass.push((decl.property.as_str(), decl.value.as_str(), rule.sheet.as_str(), rule.selector_raw.as_str()));
        }
    }
    let inline_decls = dom.attr(id, "style").map(parse_declarations).unwrap_or_default();
    for decl in &inline_decls {
        if decl.property.starts_with("--") {
            vars_pass.push((decl.property.as_str(), decl.value.as_str()));
        } else {
            normal_pass.push((decl.property.as_str(), decl.value.as_str(), "inline", "style=\"...\""));
        }
    }
    for (k, v) in vars_pass {
        style.custom_vars.insert(k.to_string(), v.to_string());
    }
    for (prop, raw_val, sheet, rule_name) in normal_pass {
        let val = resolve_vars(raw_val, &style.custom_vars);
        apply_declaration(&mut style, prop, &val, vw, vh, parent.font_size);
        winning_ref = Some(StyleRef { sheet: sheet.to_string(), rule: rule_name.to_string() });
    }
    style.style_ref = winning_ref;
    style
}

fn resolve_vars(raw: &str, vars: &BTreeMap<String, String>) -> String {
    if !raw.contains("var(") {
        return raw.to_string();
    }
    let mut out = raw.to_string();
    for _ in 0..4 {
        let Some(pos) = out.find("var(") else { break };
        let Some(end) = out[pos..].find(')') else { break };
        let inner = &out[pos + 4..pos + end];
        let (name, fallback) = inner.split_once(',').map(|(a, b)| (a.trim(), Some(b.trim()))).unwrap_or((inner.trim(), None));
        let repl = vars.get(name).map(|s| s.as_str()).or(fallback).unwrap_or("").to_owned();
        out.replace_range(pos..pos + end + 1, &repl);
    }
    out
}

fn apply_declaration(s: &mut ComputedStyle, prop: &str, val: &str, vw: f32, vh: f32, parent_fs: f32) {
    let v = val.trim();
    let lower = v.to_ascii_lowercase();
    match prop {
        "display" => {
            s.display = match lower.as_str() {
                "none" => DisplayMode::None,
                "flex" => DisplayMode::Flex,
                "grid" => DisplayMode::Grid,
                "inline" => DisplayMode::Inline,
                "inline-block" => DisplayMode::InlineBlock,
                _ => DisplayMode::Block,
            };
        }
        "position" => {
            s.position = match lower.as_str() {
                "absolute" => PositionMode::Absolute,
                "fixed" => PositionMode::Fixed,
                "relative" => PositionMode::Relative,
                _ => PositionMode::Static,
            };
        }
        "visibility" => s.visibility_visible = lower != "hidden" && lower != "collapse",
        "opacity" => if let Ok(n) = lower.parse::<f32>() { s.opacity = n.clamp(0.0, 1.0); },
        "overflow" | "overflow-x" | "overflow-y" => s.overflow_hidden = matches!(lower.as_str(), "hidden" | "clip" | "scroll" | "auto"),
        "z-index" => if let Ok(n) = lower.parse::<i32>() { s.z_index = n; },
        "color" => if let Some(c) = parse_color(v) { s.color = c; },
        "background-color" => if let Some(c) = parse_color(v) { s.background_color = c; s.background_gradient = None; },
        "background" => {
            if let Some(grad) = parse_linear_gradient(v) {
                s.background_color = grad.midpoint_color();
                s.background_gradient = Some(grad);
            } else if let Some(c) = parse_color(v) {
                s.background_color = c;
                s.background_gradient = None;
            }
        }
        "font" => apply_font_shorthand(s, v, parent_fs),
        "font-size" => if let Some(px) = parse_px(v, parent_fs, vw, vh) {
            s.font_size = px.max(1.0);
            if s.line_height < s.font_size { s.line_height = s.font_size * 1.25; }
        },
        "font-family" => s.font_family = v.split(',').next().unwrap_or("system-ui").trim().trim_matches('"').trim_matches('\'').to_string(),
        "font-weight" => s.font_weight = match lower.as_str() {
            "normal" => 400,
            "bold" => 700,
            _ => lower.parse::<u16>().unwrap_or(400),
        },
        "line-height" => {
            if let Ok(mult) = lower.parse::<f32>() {
                s.line_height = (s.font_size * mult).max(1.0);
            } else if let Some(px) = parse_px(v, s.font_size, vw, vh) {
                s.line_height = px.max(1.0);
            }
        }
        "text-align" => s.text_align = lower,
        "width" => s.width = parse_length(v, s.font_size, vw, vh),
        "height" => s.height = parse_length(v, s.font_size, vw, vh),
        "min-width" => s.min_width = parse_length(v, s.font_size, vw, vh),
        "min-height" => s.min_height = parse_length(v, s.font_size, vw, vh),
        "max-width" => s.max_width = parse_length(v, s.font_size, vw, vh),
        "max-height" => s.max_height = parse_length(v, s.font_size, vw, vh),
        "top" => s.top = parse_length(v, s.font_size, vw, vh),
        "right" => s.right = parse_length(v, s.font_size, vw, vh),
        "bottom" => s.bottom = parse_length(v, s.font_size, vw, vh),
        "left" => s.left = parse_length(v, s.font_size, vw, vh),
        "margin" => s.margin = parse_box_lengths(v, s.font_size, vw, vh),
        "margin-top" => s.margin[0] = parse_length(v, s.font_size, vw, vh),
        "margin-right" => s.margin[1] = parse_length(v, s.font_size, vw, vh),
        "margin-bottom" => s.margin[2] = parse_length(v, s.font_size, vw, vh),
        "margin-left" => s.margin[3] = parse_length(v, s.font_size, vw, vh),
        "padding" => s.padding = parse_box_px(v, s.font_size, vw, vh),
        "padding-top" => if let Some(p) = parse_px(v, s.font_size, vw, vh) { s.padding[0] = p; },
        "padding-right" => if let Some(p) = parse_px(v, s.font_size, vw, vh) { s.padding[1] = p; },
        "padding-bottom" => if let Some(p) = parse_px(v, s.font_size, vw, vh) { s.padding[2] = p; },
        "padding-left" => if let Some(p) = parse_px(v, s.font_size, vw, vh) { s.padding[3] = p; },
        "border" => {
            if lower == "none" || lower == "0" {
                s.border_width = [0.0; 4];
            } else {
                for tok in v.split_whitespace() {
                    if let Some(w) = parse_px(tok, s.font_size, vw, vh) { s.border_width = [w; 4]; }
                    else if let Some(c) = parse_color(tok) { s.border_color = c; }
                }
            }
        }
        "border-width" => s.border_width = parse_box_px(v, s.font_size, vw, vh),
        "border-color" => if let Some(c) = parse_color(v) { s.border_color = c; },
        "border-radius" => if let Some(r) = parse_px(v.split_whitespace().next().unwrap_or("0"), s.font_size, vw, vh) {
            s.border_radius = r.max(0.0);
        },
        "box-shadow" => s.box_shadow = parse_box_shadow(v, s.font_size, vw, vh),
        "flex-direction" => s.flex_direction = lower,
        "flex-wrap" => s.flex_wrap = lower,
        "justify-content" => s.justify_content = lower,
        "align-items" => s.align_items = lower,
        "flex-grow" => if let Ok(n) = lower.parse::<f32>() { s.flex_grow = n.max(0.0); },
        "flex-shrink" => if let Ok(n) = lower.parse::<f32>() { s.flex_shrink = n.max(0.0); },
        "flex" => {
            if let Ok(grow) = lower.parse::<f32>() { s.flex_grow = grow.max(0.0); }
        }
        "gap" => {
            let parts: Vec<f32> = v.split_whitespace().filter_map(|t| parse_px(t, s.font_size, vw, vh)).collect();
            if parts.len() == 1 { s.gap_row = parts[0]; s.gap_col = parts[0]; }
            else if parts.len() >= 2 { s.gap_row = parts[0]; s.gap_col = parts[1]; }
        }
        "row-gap" => if let Some(p) = parse_px(v, s.font_size, vw, vh) { s.gap_row = p; },
        "column-gap" => if let Some(p) = parse_px(v, s.font_size, vw, vh) { s.gap_col = p; },
        "grid-template-columns" => s.grid_cols = parse_grid_tracks(v, s.font_size, vw, vh),
        "grid-template-rows" => s.grid_rows = parse_grid_tracks(v, s.font_size, vw, vh),
        _ => {}
    }
}

fn apply_font_shorthand(s: &mut ComputedStyle, v: &str, parent_fs: f32) {
    let tokens: Vec<&str> = v.split_whitespace().collect();
    let mut size_idx = None;
    for (i, tok) in tokens.iter().enumerate() {
        let base = tok.split('/').next().unwrap_or(tok);
        if base.ends_with("px") || base.ends_with("rem") || base.ends_with("em") {
            if let Some(px) = parse_px(base, parent_fs, 1024.0, 768.0) {
                s.font_size = px.max(1.0);
                if let Some((_, lh)) = tok.split_once('/') {
                    s.line_height = lh.parse::<f32>().map(|m| m * s.font_size).unwrap_or(s.font_size * 1.25);
                } else {
                    s.line_height = s.font_size * 1.25;
                }
                size_idx = Some(i);
                break;
            }
        } else if *tok == "bold" {
            s.font_weight = 700;
        } else if let Ok(w) = tok.parse::<u16>() {
            if (100..=900).contains(&w) { s.font_weight = w; }
        }
    }
    if let Some(i) = size_idx {
        if i + 1 < tokens.len() {
            let fam = tokens[i + 1..].join(" ");
            s.font_family = fam.split(',').next().unwrap_or("system-ui").trim().trim_matches('"').trim_matches('\'').to_string();
        }
    }
}

pub fn parse_length(raw: &str, fs: f32, vw: f32, vh: f32) -> LengthVal {
    let s = raw.trim().to_ascii_lowercase();
    if s == "auto" { return LengthVal::Auto; }
    if s == "0" { return LengthVal::Px(0.0); }
    if let Some(p) = s.strip_suffix('%') { return p.parse().map(|n: f32| LengthVal::Percent(n / 100.0)).unwrap_or(LengthVal::Auto); }
    if let Some(p) = s.strip_suffix("vw") { return p.parse().map(LengthVal::Vw).unwrap_or(LengthVal::Auto); }
    if let Some(p) = s.strip_suffix("vh") { return p.parse().map(LengthVal::Vh).unwrap_or(LengthVal::Auto); }
    parse_px(&s, fs, vw, vh).map(LengthVal::Px).unwrap_or(LengthVal::Auto)
}

pub fn parse_px(raw: &str, fs: f32, vw: f32, vh: f32) -> Option<f32> {
    let s = raw.trim().to_ascii_lowercase();
    if s == "0" { return Some(0.0); }
    if let Some(n) = s.strip_suffix("px") { return n.parse().ok(); }
    if let Some(n) = s.strip_suffix("rem") { return n.parse::<f32>().ok().map(|v| v * 16.0); }
    if let Some(n) = s.strip_suffix("em") { return n.parse::<f32>().ok().map(|v| v * fs); }
    if let Some(n) = s.strip_suffix("vw") { return n.parse::<f32>().ok().map(|v| vw * v / 100.0); }
    if let Some(n) = s.strip_suffix("vh") { return n.parse::<f32>().ok().map(|v| vh * v / 100.0); }
    s.parse().ok()
}

fn parse_box_lengths(raw: &str, fs: f32, vw: f32, vh: f32) -> [LengthVal; 4] {
    let v: Vec<LengthVal> = raw.split_whitespace().map(|t| parse_length(t, fs, vw, vh)).collect();
    match v.len() {
        1 => [v[0]; 4],
        2 => [v[0], v[1], v[0], v[1]],
        3 => [v[0], v[1], v[2], v[1]],
        4.. => [v[0], v[1], v[2], v[3]],
        _ => [LengthVal::Px(0.0); 4],
    }
}

fn parse_box_px(raw: &str, fs: f32, vw: f32, vh: f32) -> [f32; 4] {
    let v: Vec<f32> = raw.split_whitespace().filter_map(|t| parse_px(t, fs, vw, vh)).collect();
    match v.len() {
        1 => [v[0]; 4],
        2 => [v[0], v[1], v[0], v[1]],
        3 => [v[0], v[1], v[2], v[1]],
        4.. => [v[0], v[1], v[2], v[3]],
        _ => [0.0; 4],
    }
}

fn parse_grid_tracks(raw: &str, fs: f32, vw: f32, vh: f32) -> Vec<GridTrack> {
    let mut out = Vec::new();
    let lower = raw.to_ascii_lowercase();
    let mut i = 0;
    let s = lower.as_str();
    while i < s.len() {
        while i < s.len() && s.as_bytes()[i].is_ascii_whitespace() { i += 1; }
        if i >= s.len() { break; }
        if s[i..].starts_with("repeat(") {
            if let Some(end) = s[i..].find(')') {
                let inner = &s[i + 7..i + end];
                if let Some((count_s, track_s)) = inner.split_once(',') {
                    let count = count_s.trim().parse::<usize>().unwrap_or(1).min(64);
                    let tracks = parse_grid_tracks(track_s, fs, vw, vh);
                    for _ in 0..count {
                        out.extend(tracks.iter().cloned());
                    }
                }
                i += end + 1;
                continue;
            }
        }
        let start = i;
        while i < s.len() && !s.as_bytes()[i].is_ascii_whitespace() { i += 1; }
        let tok = &s[start..i];
        let tv = if tok == "auto" {
            TrackVal::Auto
        } else if let Some(fr) = tok.strip_suffix("fr") {
            TrackVal::Fr(fr.parse().unwrap_or(1.0))
        } else if let Some(p) = tok.strip_suffix('%') {
            TrackVal::Percent(p.parse::<f32>().unwrap_or(0.0) / 100.0)
        } else {
            TrackVal::Px(parse_px(tok, fs, vw, vh).unwrap_or(0.0))
        };
        out.push(GridTrack { value: tv });
    }
    out
}

fn parse_box_shadow(raw: &str, fs: f32, vw: f32, vh: f32) -> Option<BoxShadow> {
    if raw.trim().eq_ignore_ascii_case("none") { return None; }
    let mut nums = Vec::new();
    let mut color = Rgba { r: 0, g: 0, b: 0, a: 80 };
    for tok in split_top_level_space(raw) {
        if let Some(c) = parse_color(&tok) { color = c; }
        else if let Some(px) = parse_px(&tok, fs, vw, vh) { nums.push(px); }
    }
    if nums.len() >= 2 {
        Some(BoxShadow { dx: nums[0], dy: nums[1], blur: nums.get(2).copied().unwrap_or(0.0), color })
    } else {
        None
    }
}

pub fn parse_linear_gradient(raw: &str) -> Option<LinearGradient> {
    let trimmed = raw.trim();
    let start = trimmed.to_ascii_lowercase().find("linear-gradient(")?;
    let inner = &trimmed[start + 16..];
    let end = inner.rfind(')')?;
    let body = &inner[..end];
    let parts = split_top_level_comma(body);
    if parts.len() < 2 { return None; }
    let mut angle_deg = 180.0f32;
    let mut start_idx = 0usize;
    let first = parts[0].trim().to_ascii_lowercase();
    if let Some(d) = first.strip_suffix("deg") {
        if let Ok(a) = d.trim().parse::<f32>() { angle_deg = a; start_idx = 1; }
    } else if first.starts_with("to ") {
        angle_deg = match first.as_str() {
            "to top" => 0.0,
            "to right" => 90.0,
            "to bottom" => 180.0,
            "to left" => 270.0,
            "to bottom right" | "to right bottom" => 135.0,
            "to top right" | "to right top" => 45.0,
            _ => 180.0,
        };
        start_idx = 1;
    }
    let stop_parts = &parts[start_idx..];
    if stop_parts.len() < 2 { return None; }
    let mut stops = Vec::new();
    for (i, sp) in stop_parts.iter().enumerate() {
        let toks = split_top_level_space(sp.trim());
        let color = toks.first().and_then(|t| parse_color(t))?;
        let pos = toks
            .get(1)
            .and_then(|p| p.strip_suffix('%'))
            .and_then(|n| n.parse::<f32>().ok())
            .map(|n| (n / 100.0).clamp(0.0, 1.0))
            .unwrap_or(i as f32 / (stop_parts.len() - 1) as f32);
        stops.push(GradientStop { color, position: pos });
    }
    Some(LinearGradient { angle_deg, stops })
}

fn split_top_level_comma(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for ch in s.chars() {
        match ch {
            '(' => { depth += 1; cur.push(ch); }
            ')' => { depth = (depth - 1).max(0); cur.push(ch); }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() { out.push(cur); }
    out
}

fn split_top_level_space(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for ch in s.chars() {
        match ch {
            '(' => { depth += 1; cur.push(ch); }
            ')' => { depth = (depth - 1).max(0); cur.push(ch); }
            c if c.is_whitespace() && depth == 0 => {
                if !cur.is_empty() { out.push(std::mem::take(&mut cur)); }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() { out.push(cur); }
    out
}

pub fn parse_color(raw: &str) -> Option<Rgba> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        let h = hex.as_bytes();
        let val = |b: u8| -> Option<u8> {
            match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                _ => None,
            }
        };
        let pair = |a: u8, b: u8| -> Option<u8> { Some(val(a)? * 16 + val(b)?) };
        return match h.len() {
            3 => Some(Rgba { r: val(h[0])? * 17, g: val(h[1])? * 17, b: val(h[2])? * 17, a: 255 }),
            4 => Some(Rgba { r: val(h[0])? * 17, g: val(h[1])? * 17, b: val(h[2])? * 17, a: val(h[3])? * 17 }),
            6 => Some(Rgba { r: pair(h[0], h[1])?, g: pair(h[2], h[3])?, b: pair(h[4], h[5])?, a: 255 }),
            8 => Some(Rgba { r: pair(h[0], h[1])?, g: pair(h[2], h[3])?, b: pair(h[4], h[5])?, a: pair(h[6], h[7])? }),
            _ => None,
        };
    }
    if let Some(inner) = s.strip_prefix("rgb(").or_else(|| s.strip_prefix("rgba(")).and_then(|t| t.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(|c| c == ',' || c == '/').flat_map(|p| p.split_whitespace()).filter(|p| !p.is_empty()).collect();
        if parts.len() >= 3 {
            let chan = |t: &str| t.parse::<f32>().ok().map(|v| v.clamp(0.0, 255.0).round() as u8);
            let a = parts.get(3).and_then(|t| t.parse::<f32>().ok()).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).unwrap_or(255);
            return Some(Rgba { r: chan(parts[0])?, g: chan(parts[1])?, b: chan(parts[2])?, a });
        }
    }
    match s.as_str() {
        "transparent" => Some(Rgba::TRANSPARENT),
        "black" => Some(Rgba::BLACK),
        "white" => Some(Rgba::WHITE),
        "red" => Some(Rgba { r: 255, g: 0, b: 0, a: 255 }),
        "green" => Some(Rgba { r: 0, g: 128, b: 0, a: 255 }),
        "blue" => Some(Rgba { r: 0, g: 0, b: 255, a: 255 }),
        "gray" | "grey" => Some(Rgba { r: 128, g: 128, b: 128, a: 255 }),
        "silver" => Some(Rgba { r: 192, g: 192, b: 192, a: 255 }),
        "yellow" => Some(Rgba { r: 255, g: 255, b: 0, a: 255 }),
        "orange" => Some(Rgba { r: 255, g: 165, b: 0, a: 255 }),
        "navy" => Some(Rgba { r: 0, g: 0, b: 128, a: 255 }),
        _ => None,
    }
}
