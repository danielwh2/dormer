use crate::dom::{DomArena, NodeId};
use crate::values::{math, resolve_vars, Unit};
use cssparser::{Delimiter, Parser, Token};
use scene_ir::{GradientStop, LinearGradient, Rgba, StyleRef};
use std::collections::BTreeMap;
use std::sync::Arc;
use taffy::prelude::{AlignContent, AlignItems};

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
    layer: Option<usize>,
    media: Vec<Arc<str>>,
}

#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
    index: BTreeMap<String, Vec<usize>>,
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
    never_matches: bool,
    pseudos: Vec<FunctionalPseudo>,
}

#[derive(Debug, Clone)]
enum FunctionalPseudo {
    Any(Vec<ComplexSelector>),
    Not(Vec<ComplexSelector>),
    Has {
        children_only: bool,
        selectors: Vec<ComplexSelector>,
    },
}

pub fn parse_stylesheet(sheet: &str, css: &str, order_offset: usize) -> Stylesheet {
    let mut builder = RuleBuilder {
        order: order_offset,
        ..Default::default()
    };
    builder.append(sheet, css, None);
    builder.sheet
}

pub(crate) fn document_stylesheet(dom: &DomArena, extra_css: &[(String, String)]) -> Stylesheet {
    // Match downloaded sheets back to their link elements, including repeated hrefs.
    let links: BTreeMap<_, _> = extra_css
        .iter()
        .enumerate()
        .map(|(i, (key, _))| (key.as_str(), i))
        .collect();
    let mut seen = vec![false; extra_css.len()];
    let mut stack = vec![dom.doc_id];
    let mut inline = 0;
    let mut builder = RuleBuilder::default();
    while let Some(id) = stack.pop() {
        stack.extend(dom.nodes[id].children.iter().rev());
        let media = dom.attr(id, "media");
        match dom.tag_name(id) {
            Some("style") => {
                builder.append(
                    &format!("inline-style#{inline}"),
                    &dom.text_content(id),
                    media,
                );
                inline += 1;
            }
            Some("link")
                if dom.attr(id, "rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|kind| kind.eq_ignore_ascii_case("stylesheet"))
                }) =>
            {
                let Some(href) = dom.attr(id, "href") else {
                    continue;
                };
                if let Some(&i) = links.get(href) {
                    seen[i] = true;
                    if dom.attr(id, "disabled").is_none() {
                        builder.append(href, &extra_css[i].1, media);
                    }
                }
            }
            _ => {}
        }
    }
    for (name, css) in extra_css {
        if !seen[links[name.as_str()]] {
            builder.append(name, css, None);
        }
    }
    builder.sheet
}

#[derive(Default)]
struct RuleBuilder {
    sheet: Stylesheet,
    order: usize,
    layers: BTreeMap<String, usize>,
    media: Vec<Arc<str>>,
}

impl RuleBuilder {
    fn append(&mut self, name: &str, css: &str, media: Option<&str>) {
        if let Some(query) = media.filter(|m| !m.trim().is_empty()) {
            self.media.push(query.into());
        }
        self.parse_group(name, &mut Parser::new(css), None, None, 16);
        self.media.clear();
    }

    fn layer(&mut self, name: &str) -> usize {
        let index = self.layers.len();
        let name = if name.is_empty() {
            format!("#anonymous{index}")
        } else {
            name.to_owned()
        };
        *self.layers.entry(name).or_insert(index)
    }

    fn add_rule(&mut self, sheet: &str, selector_raw: &str, body: &str, layer: Option<usize>) {
        let selector = parse_selector_list(selector_raw);
        if selector.0.is_empty() {
            return;
        }
        let declarations = parse_declarations(body);
        if declarations.is_empty() {
            return;
        }
        let i = self.sheet.rules.len();
        for part in &selector.0 {
            let c = &part.parts[0].1;
            // Index the rightmost compound. Descendants and combinators still run through the matcher.
            let key = if let Some(id) = &c.id {
                format!("#{id}")
            } else if let Some(class) = c.classes.first() {
                format!(".{class}")
            } else if let Some((attr, _)) = c.attrs.first() {
                format!("[{attr}")
            } else {
                c.tag.clone().unwrap_or_default()
            };
            self.sheet.index.entry(key).or_default().push(i);
        }
        self.sheet.rules.push(StyleRule {
            sheet: sheet.into(),
            selector_raw: selector_raw.into(),
            selector,
            declarations,
            order: self.order,
            layer,
            media: self.media.clone(),
        });
        self.order += 1;
    }

    fn parse_group(
        &mut self,
        sheet: &str,
        parser: &mut Parser,
        layer: Option<usize>,
        parent: Option<&str>,
        depth: usize,
    ) {
        while !parser.is_exhausted() && self.order < 8192 {
            let start = parser.position();
            let _ = parser.parse_until_before(
                Delimiter::CurlyBracketBlock | Delimiter::Semicolon,
                |p| {
                    while p.next().is_ok() {}
                    Ok::<(), cssparser::ParseError<()>>(())
                },
            );
            let header = strip_comments(parser.slice_from(start));
            let header = header.trim();
            if !matches!(parser.next(), Ok(Token::CurlyBracketBlock)) {
                if let Some(names) = header.strip_prefix("@layer ") {
                    for name in names.split(',') {
                        self.layer(name.trim());
                    }
                } else if let Some(selector) = parent {
                    self.add_rule(sheet, selector, header, layer);
                }
                continue;
            }
            let _ = parser.parse_nested_block(|block| {
                if let Some(at) = header.strip_prefix('@') {
                    if depth > 0 {
                        let (keyword, arg) = at.split_once(char::is_whitespace).unwrap_or((at, ""));
                        match keyword {
                            "layer" => {
                                let active = self.layer(arg.trim());
                                self.parse_group(sheet, block, Some(active), parent, depth - 1);
                            }
                            "media" => {
                                self.media.push(arg.trim().into());
                                self.parse_group(sheet, block, layer, parent, depth - 1);
                                self.media.pop();
                            }
                            "supports" if supports(arg.trim()) => {
                                self.parse_group(sheet, block, layer, parent, depth - 1);
                            }
                            _ => {}
                        }
                    }
                } else {
                    let body_start = block.position();
                    while block.next().is_ok() {}
                    let body = block.slice_from(body_start);
                    let nested;
                    let selector = if let Some(parent) = parent {
                        nested = if let Some(rest) = header.strip_prefix('&') {
                            format!("{parent}{rest}")
                        } else {
                            format!("{parent} {header}")
                        };
                        &nested
                    } else {
                        header
                    };
                    if body.contains('{') && depth > 0 && selector.len() <= 2048 {
                        self.parse_group(
                            sheet,
                            &mut Parser::new(body),
                            layer,
                            Some(selector),
                            depth - 1,
                        );
                    } else {
                        self.add_rule(sheet, selector, body, layer);
                    }
                }
                Ok::<(), cssparser::ParseError<()>>(())
            });
        }
    }
}

impl Stylesheet {
    fn candidates(&self, dom: &DomArena, id: NodeId) -> Vec<usize> {
        let mut indices = Vec::new();
        let mut add = |key: &str| {
            if let Some(found) = self.index.get(key) {
                indices.extend_from_slice(found);
            }
        };
        add("");
        if let Some(tag) = dom.tag_name(id) {
            add(tag);
        }
        if let Some(name) = dom.attr(id, "id") {
            add(&format!("#{name}"));
        }
        if let Some(classes) = dom.attr(id, "class") {
            let mut seen = std::collections::BTreeSet::new();
            for c in classes.split_ascii_whitespace() {
                if seen.insert(c) {
                    add(&format!(".{c}"));
                }
            }
        }
        if let Some(attrs) = dom.attrs(id) {
            for key in attrs.keys() {
                add(&format!("[{key}"));
            }
        }
        indices.sort_unstable();
        indices.dedup();
        indices
    }
}

fn supports(condition: &str) -> bool {
    matches!(
        condition.replace(' ', "").as_str(),
        "(display:flex)" | "(display:grid)" | "(position:sticky)" | "(box-sizing:border-box)"
    )
}

// The local surface has a fixed screen environment. Unknown features stay inactive.
fn media_matches(query: &str, vw: f32, vh: f32) -> bool {
    query.split(',').any(|part| {
        let lower = part.trim().to_ascii_lowercase();
        let (invert, query) = lower
            .strip_prefix("not ")
            .map_or((false, lower.as_str()), |q| (true, q));
        let mut ok = true;
        for condition in query.trim_start_matches("only ").split(" and ") {
            let item: String = condition
                .chars()
                .filter(|c| !c.is_ascii_whitespace())
                .collect();
            ok &= match item.as_str() {
                "all"
                | "screen"
                | "(pointer:fine)"
                | "(hover:hover)"
                | "(prefers-reduced-motion:no-preference)"
                | "(prefers-color-scheme:light)" => true,
                "print"
                | "(pointer:coarse)"
                | "(hover:none)"
                | "(prefers-reduced-motion:reduce)"
                | "(prefers-color-scheme:dark)"
                | "(forced-colors:active)" => false,
                "(orientation:landscape)" => vw > vh,
                "(orientation:portrait)" => vw <= vh,
                _ => {
                    let Some(feature) = item.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
                    else {
                        return false;
                    };
                    let axis = if feature.contains("width") {
                        vw
                    } else if feature.contains("height") {
                        vh
                    } else {
                        return false;
                    };
                    let Some((op, value)) = [">=", "<=", ">", "<", ":", "="]
                        .iter()
                        .find_map(|op| feature.split_once(op).map(|(key, v)| ((key, *op), v)))
                    else {
                        return false;
                    };
                    let Some(px) = parse_px(value, 16.0, vw, vh) else {
                        return false;
                    };
                    match op {
                        ("min-width" | "min-height", ":") | ("width" | "height", ">=") => {
                            axis >= px
                        }
                        ("max-width" | "max-height", ":") | ("width" | "height", "<=") => {
                            axis <= px
                        }
                        ("width" | "height", ">") => axis > px,
                        ("width" | "height", "<") => axis < px,
                        ("width" | "height", ":" | "=") => axis == px,
                        _ => return false,
                    }
                }
            };
        }
        ok != invert
    })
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
    let mut parser = Parser::new(input);
    let mut decls = Vec::new();
    while !parser.is_exhausted() && decls.len() < 512 {
        let _ = parser.parse_until_after(Delimiter::Semicolon, |p| {
            let property = p.expect_ident_cloned()?;
            p.expect_colon()?;
            let start = p.position();
            while p.next().is_ok() {}
            let raw = strip_comments(p.slice_from(start));
            let (value, important) = match raw.rsplit_once('!') {
                Some((v, modifier)) if modifier.trim().eq_ignore_ascii_case("important") => {
                    (v.trim(), true)
                }
                _ => (raw.trim(), false),
            };
            if !value.is_empty() && value.len() <= 16384 && property.len() <= 256 {
                let property = if property.starts_with("--") {
                    property.to_string()
                } else {
                    property.to_ascii_lowercase()
                };
                decls.push(Declaration {
                    property,
                    value: value.to_string(),
                    important,
                });
            }
            Ok::<(), cssparser::ParseError<()>>(())
        });
    }
    decls
}

pub fn parse_selector_list(raw: &str) -> SelectorList {
    if raw.len() > 2048 {
        return SelectorList(Vec::new());
    }
    let mut parser = Parser::new(raw);
    parser.set_nested_block_limit(12);
    let selectors = selector_group(&mut parser, false);
    SelectorList(selectors.unwrap_or_default())
}

fn selector_group(
    parser: &mut Parser,
    within_has: bool,
) -> Result<Vec<ComplexSelector>, cssparser::ParseError<()>> {
    parser.parse_comma_separated(|p| {
        parse_complex_selector(p, within_has)
            .ok_or_else(cssparser::ParseError::<()>::unexpected_token)
    })
}

fn parse_complex_selector(parser: &mut Parser, within_has: bool) -> Option<ComplexSelector> {
    let mut parts = Vec::new();
    let mut compound = CompoundSelector::default();
    let mut combinator = Combinator::None;
    let mut spec = (0u16, 0u16, 0u16);
    let mut started = false;
    let mut space = false;
    while let Ok(token) = parser.next_including_whitespace().cloned() {
        if matches!(token, Token::WhiteSpace(_)) {
            space = started;
            continue;
        }
        let explicit = match token {
            Token::Delim('>') => Some(Combinator::Child),
            Token::Delim('+') => Some(Combinator::AdjacentSibling),
            Token::Delim('~') => Some(Combinator::GeneralSibling),
            _ => None,
        };
        if space || explicit.is_some() {
            if !started || parts.len() >= 64 {
                return None;
            }
            parts.push((combinator, std::mem::take(&mut compound)));
            combinator = explicit.unwrap_or(Combinator::Descendant);
            started = false;
            space = false;
            if explicit.is_some() {
                continue;
            }
        }
        match token {
            Token::Ident(name) if !started => {
                compound.tag = Some(name.to_ascii_lowercase());
                spec.2 = spec.2.saturating_add(1);
            }
            Token::Delim('*') if !started => compound.universal = true,
            Token::IDHash(value) if compound.id.is_none() => {
                compound.id = Some(value.to_string());
                spec.0 = spec.0.saturating_add(1);
            }
            Token::Delim('.') => {
                let Token::Ident(name) = parser.next_including_whitespace().ok()? else {
                    return None;
                };
                compound.classes.push(name.to_string());
                spec.1 = spec.1.saturating_add(1);
            }
            Token::SquareBracketBlock => {
                let start = parser.position();
                let attr = parser
                    .parse_nested_block(|block| {
                        let name = block.expect_ident()?.to_ascii_lowercase();
                        let value = if block.is_exhausted() {
                            None
                        } else {
                            block.expect_delim('=')?;
                            Some(block.expect_ident_or_string()?.to_string())
                        };
                        Ok::<_, cssparser::ParseError<()>>((name, value))
                    })
                    .ok()?;
                if !parser.slice_from(start).ends_with(']') {
                    return None;
                }
                compound.attrs.push(attr);
                spec.1 = spec.1.saturating_add(1);
            }
            Token::Colon => {
                match parser.next_including_whitespace().ok()?.clone() {
                    Token::Colon => {
                        parser.expect_ident().ok()?;
                        compound.never_matches = true;
                        spec.2 = spec.2.saturating_add(1);
                    }
                    Token::Ident(pseudo) => {
                        match pseudo.to_ascii_lowercase().as_str() {
                            "first-child" => compound.first_child = true,
                            "last-child" => compound.last_child = true,
                            "root" if compound.tag.as_deref().is_none_or(|tag| tag == "html") => {
                                compound.tag = Some("html".into())
                            }
                            // These valid alternatives must not discard the rest of a selector list.
                            "host" | "before" | "after" | "first-line" | "first-letter" => {
                                compound.never_matches = true
                            }
                            _ => return None,
                        }
                        spec.1 = spec.1.saturating_add(1);
                    }
                    Token::Function(name) => {
                        let name = name.to_ascii_lowercase();
                        let has = name == "has";
                        if (has && within_has)
                            || !matches!(name.as_str(), "is" | "where" | "not" | "has")
                        {
                            return None;
                        }
                        let start = parser.position();
                        let (children_only, selectors) = parser
                            .parse_nested_block(|args| {
                                let children_only =
                                    has && args.try_parse(|p| p.expect_delim('>')).is_ok();
                                let selectors = selector_group(args, within_has || has)?;
                                Ok::<_, cssparser::ParseError<()>>((children_only, selectors))
                            })
                            .ok()?;
                        if !parser.slice_from(start).ends_with(')')
                            || (has && selectors.iter().any(|s| s.parts.len() > 1))
                        {
                            return None;
                        }
                        if name != "where" {
                            let best = selectors.iter().map(|s| s.specificity).max()?;
                            spec.0 = spec.0.saturating_add(best.0);
                            spec.1 = spec.1.saturating_add(best.1);
                            spec.2 = spec.2.saturating_add(best.2);
                        }
                        compound.pseudos.push(match name.as_str() {
                            "has" => FunctionalPseudo::Has {
                                children_only,
                                selectors,
                            },
                            "not" => FunctionalPseudo::Not(selectors),
                            _ => FunctionalPseudo::Any(selectors),
                        });
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
        started = true;
    }
    if !started {
        return None;
    }
    parts.push((combinator, compound));
    parts.reverse();
    Some(ComplexSelector {
        parts,
        specificity: spec,
    })
}

pub fn matches_selector(dom: &DomArena, id: NodeId, sel: &ComplexSelector) -> bool {
    matches_from(dom, id, &sel.parts)
}

/// Match `parts` from the right, starting at `id`. Each part names the step to the next one.
/// A descendant or sibling step tries every candidate, since the first that fits this part
/// may not fit the rest.
fn matches_from(dom: &DomArena, id: NodeId, parts: &[(Combinator, CompoundSelector)]) -> bool {
    let Some(((step, compound), rest)) = parts.split_first() else {
        return true;
    };
    if !matches_compound(dom, id, compound) {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let parent = dom.nodes[id].parent;
    let ancestors = || std::iter::successors(parent, |&p| dom.nodes[p].parent);
    // Element siblings before this one, nearest first.
    let earlier = || {
        let siblings = parent.map_or(&[][..], |p| &dom.nodes[p].children);
        let at = siblings.iter().position(|&c| c == id).unwrap_or(0);
        let elements = siblings[..at].iter().rev().copied();
        elements.filter(|&c| dom.tag_name(c).is_some())
    };
    match step {
        Combinator::Descendant => ancestors().any(|a| matches_from(dom, a, rest)),
        Combinator::Child => parent.is_some_and(|p| matches_from(dom, p, rest)),
        Combinator::AdjacentSibling => earlier().take(1).any(|s| matches_from(dom, s, rest)),
        Combinator::GeneralSibling => earlier().any(|s| matches_from(dom, s, rest)),
        Combinator::None => false,
    }
}

fn matches_compound(dom: &DomArena, id: NodeId, c: &CompoundSelector) -> bool {
    if c.never_matches {
        return false;
    }
    let Some(tag) = dom.tag_name(id) else {
        return false;
    };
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
        let Some(actual) = dom.attr(id, k) else {
            return false;
        };
        if let Some(expect) = v {
            if actual != expect {
                return false;
            }
        }
    }
    for pseudo in &c.pseudos {
        let matches = |node, selectors: &[ComplexSelector]| {
            selectors.iter().any(|s| matches_selector(dom, node, s))
        };
        let matched = match pseudo {
            FunctionalPseudo::Any(list) => matches(id, list),
            FunctionalPseudo::Not(list) => !matches(id, list),
            FunctionalPseudo::Has {
                children_only,
                selectors,
            } => {
                let mut stack = dom.nodes[id].children.clone();
                let mut found = false;
                while let Some(child) = stack.pop() {
                    if matches(child, selectors) {
                        found = true;
                        break;
                    }
                    if !children_only {
                        stack.extend_from_slice(&dom.nodes[child].children);
                    }
                }
                found
            }
        };
        if !matched {
            return false;
        }
    }
    if c.first_child || c.last_child {
        let Some(pid) = dom.nodes[id].parent else {
            return false;
        };
        let sibs: Vec<NodeId> = dom.nodes[pid]
            .children
            .iter()
            .copied()
            .filter(|&x| dom.tag_name(x).is_some())
            .collect();
        if c.first_child && sibs.first() != Some(&id) {
            return false;
        }
        if c.last_child && sibs.last() != Some(&id) {
            return false;
        }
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
    Table,
    TableRow,
    TableCell,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

impl TextTransform {
    pub fn apply(self, text: String) -> String {
        match self {
            Self::None => text,
            Self::Uppercase => text.to_uppercase(),
            Self::Lowercase => text.to_lowercase(),
            Self::Capitalize => {
                let mut start = true;
                let mut out = String::with_capacity(text.len());
                for c in text.chars() {
                    if start && c.is_alphanumeric() {
                        out.extend(c.to_uppercase());
                    } else {
                        out.push(c);
                    }
                    start = c.is_whitespace();
                }
                out
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionMode {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

/// How text treats the spaces and line ends of its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteSpace {
    #[default]
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
}

impl WhiteSpace {
    /// A line end in the source ends the line.
    pub fn keeps_lines(self) -> bool {
        !matches!(self, Self::Normal | Self::NoWrap)
    }
    /// Runs of spaces keep their width.
    pub fn keeps_spaces(self) -> bool {
        matches!(self, Self::Pre | Self::PreWrap)
    }
    pub fn wraps(self) -> bool {
        !matches!(self, Self::NoWrap | Self::Pre)
    }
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
    ZeroMinFr(f32),
    Auto,
}

#[derive(Debug, Clone)]
pub struct BoxShadow {
    pub dx: f32,
    pub dy: f32,
    pub blur: f32,
    pub color: Rgba,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum LineHeight {
    Normal,
    Factor(f32),
    Fixed,
}

#[derive(Debug, Clone)]
pub struct ComputedStyle {
    pub(crate) transitions: Vec<crate::transition::Transition>,
    pub display: DisplayMode,
    pub position: PositionMode,
    pub visibility_visible: bool,
    pub pointer_events: bool,
    pub disabled: bool,
    pub opacity: f32,
    pub overflow_hidden: bool,
    pub border_box: bool,
    pub z_index: i32,
    pub color: Rgba,
    pub background_color: Rgba,
    pub background_gradient: Option<LinearGradient>,
    pub font_family: String,
    pub font_size: f32,
    pub font_weight: u16,
    pub line_height: f32,
    pub(crate) height_rule: LineHeight,
    pub text_align: String,
    pub white_space: WhiteSpace,
    pub text_transform: TextTransform,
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
    /// Inherited. Cells of a table share their borders and have no gaps.
    pub border_collapse: bool,
    pub border_radius: f32,
    pub box_shadow: Option<BoxShadow>,
    pub flex_direction: String,
    pub flex_wrap: String,
    pub aspect_ratio: Option<f32>,
    pub justify_content: AlignContent,
    pub align_content: AlignContent,
    pub align_items: AlignItems,
    pub align_self: Option<AlignItems>,
    pub justify_items: AlignItems,
    pub justify_self: Option<AlignItems>,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: LengthVal,
    pub gap_row: f32,
    pub gap_col: f32,
    pub grid_cols: Vec<GridTrack>,
    pub grid_rows: Vec<GridTrack>,
    pub custom_vars: Arc<BTreeMap<String, String>>,
    pub style_ref: Option<StyleRef>,
    pub(crate) style_sources: Arc<scene_ir::StyleSources>,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: DisplayMode::Block,
            transitions: Vec::new(),
            position: PositionMode::Static,
            visibility_visible: true,
            pointer_events: true,
            disabled: false,
            opacity: 1.0,
            overflow_hidden: false,
            border_box: false,
            z_index: 0,
            color: Rgba::BLACK,
            background_color: Rgba::TRANSPARENT,
            background_gradient: None,
            font_family: "system-ui".into(),
            font_size: 16.0,
            font_weight: 400,
            line_height: 20.0,
            height_rule: LineHeight::Normal,
            text_align: "left".into(),
            white_space: WhiteSpace::Normal,
            text_transform: TextTransform::None,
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
            border_collapse: false,
            border_radius: 0.0,
            box_shadow: None,
            flex_direction: "row".into(),
            flex_wrap: "nowrap".into(),
            aspect_ratio: None,
            justify_content: AlignContent::NORMAL,
            align_content: AlignContent::NORMAL,
            align_items: AlignItems::STRETCH,
            align_self: None,
            justify_items: AlignItems::NORMAL,
            justify_self: None,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: LengthVal::Auto,
            gap_row: 0.0,
            gap_col: 0.0,
            grid_cols: Vec::new(),
            grid_rows: Vec::new(),
            custom_vars: Arc::default(),
            style_ref: None,
            style_sources: Arc::default(),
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
        "h1" | "h2" | "h3" | "p" => {
            let (scale, margin) = match tag {
                "h1" => (2.0, 0.67),
                "h2" => (1.5, 0.83),
                "h3" => (1.17, 1.0),
                _ => (1.0, 1.0),
            };
            style.font_size *= scale;
            if tag != "p" {
                style.font_weight = 700;
            }
            let edge = LengthVal::Px(style.font_size * margin);
            style.margin = [edge, LengthVal::Px(0.0), edge, LengthVal::Px(0.0)];
        }
        "button" => {
            style.border_box = true;
            style.display = DisplayMode::InlineBlock;
            // WebKit macOS defaults. Padding and border set the minimum border box.
            style.padding = [0.0, 6.0, 1.0, 6.0];
            style.border_width = [2.0; 4];
            style.border_color = Rgba {
                r: 160,
                g: 164,
                b: 172,
                a: 255,
            };
            style.border_radius = 4.0;
            style.background_color = Rgba {
                r: 239,
                g: 240,
                b: 242,
                a: 255,
            };
            style.color = Rgba::BLACK;
            style.font_size = 11.0;
            style.height_rule = LineHeight::Normal;
        }
        "input" | "select" => {
            style.border_box = true;
            style.display = DisplayMode::InlineBlock;
            style.padding = [4.0, 8.0, 4.0, 8.0];
            style.border_width = [1.0; 4];
            style.border_color = Rgba {
                r: 160,
                g: 164,
                b: 172,
                a: 255,
            };
            style.border_radius = 3.0;
            style.background_color = Rgba::WHITE;
            style.color = Rgba::BLACK;
            style.min_width = LengthVal::Px(140.0);
            style.min_height = LengthVal::Px(26.0);
            style.font_size = 13.0;
        }
        "table" => {
            style.display = DisplayMode::Table;
            style.border_box = true;
        }
        "tr" => style.display = DisplayMode::TableRow,
        "td" | "th" => {
            style.display = DisplayMode::TableCell;
            style.padding = [1.0; 4];
            if tag == "th" {
                style.font_weight = 700;
                style.text_align = "center".into();
            }
        }
        "col" | "colgroup" => style.display = DisplayMode::None,
        "pre" => style.white_space = WhiteSpace::Pre,
        "textarea" => style.white_space = WhiteSpace::PreWrap,
        "span" | "a" | "strong" | "em" | "code" | "label" => {
            style.display = DisplayMode::Inline;
            if tag == "strong" {
                style.font_weight = 700;
            }
            if tag == "a" {
                style.color = Rgba {
                    r: 29,
                    g: 78,
                    b: 216,
                    a: 255,
                };
            }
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
    let mut style = ComputedStyle {
        color: parent.color,
        font_family: parent.font_family.clone(),
        font_size: parent.font_size,
        font_weight: parent.font_weight,
        line_height: parent.line_height,
        height_rule: parent.height_rule,
        text_align: parent.text_align.clone(),
        white_space: parent.white_space,
        text_transform: parent.text_transform,
        border_collapse: parent.border_collapse,
        visibility_visible: parent.visibility_visible,
        pointer_events: parent.pointer_events,
        disabled: parent.disabled
            || dom.attr(id, "inert").is_some()
            || dom.attr(id, "disabled").is_some()
            || dom
                .attr(id, "aria-disabled")
                .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        custom_vars: parent.custom_vars.clone(),
        ..ComputedStyle::default()
    };
    let tag = dom.tag_name(id).unwrap_or("");
    ua_defaults(tag, &mut style);
    if dom.attr(id, "hidden").is_some()
        || (tag == "input"
            && dom
                .attr(id, "type")
                .is_some_and(|t| t.eq_ignore_ascii_case("hidden")))
    {
        style.display = DisplayMode::None;
    }
    if tag == "img" {
        let attr = |key| {
            dom.attr(id, key)
                .and_then(number)
                .filter(|n| *n >= 0.0)
                .map_or(LengthVal::Auto, LengthVal::Px)
        };
        style.width = attr("width");
        style.height = attr("height");
    }

    let mut matched = Vec::new();
    for sheet in sheets {
        for index in sheet.candidates(dom, id) {
            let rule = &sheet.rules[index];
            if !rule.media.iter().all(|q| media_matches(q, vw, vh)) {
                continue;
            }
            let best = rule
                .selector
                .0
                .iter()
                .filter(|complex| matches_selector(dom, id, complex))
                .map(|complex| complex.specificity)
                .max();
            if let Some(spec) = best {
                for decl in &rule.declarations {
                    let layer = rule.layer.unwrap_or(usize::MAX);
                    let rank = if decl.important {
                        usize::MAX - layer
                    } else {
                        layer
                    };
                    matched.push((
                        (decl.important, false, rank, spec, rule.order),
                        decl,
                        rule.sheet.as_str(),
                        rule.selector_raw.as_str(),
                    ));
                }
            }
        }
    }
    let inline_decls = dom
        .attr(id, "style")
        .map(parse_declarations)
        .unwrap_or_default();
    for decl in &inline_decls {
        matched.push((
            (decl.important, true, 0, (0, 0, 0), 0),
            decl,
            "inline",
            "style=\"...\"",
        ));
    }
    matched.sort_by_key(|m| m.0);
    for (_, decl, _, _) in &matched {
        if decl.property.starts_with("--") {
            Arc::make_mut(&mut style.custom_vars).insert(decl.property.clone(), decl.value.clone());
        }
    }
    for (_, decl, sheet, rule) in matched {
        if decl.property.starts_with("--") {
            continue;
        }
        let Some(val) = resolve_vars(&decl.value, &style.custom_vars) else {
            continue;
        };
        let prop = decl.property.as_str();
        if matches!(
            prop,
            "width"
                | "height"
                | "min-width"
                | "min-height"
                | "max-width"
                | "max-height"
                | "left"
                | "top"
                | "right"
                | "bottom"
        ) && !matches!(val.as_ref(), "auto" | "none")
            && parse_length(&val, style.font_size, vw, vh) == LengthVal::Auto
        {
            continue;
        }
        apply_declaration(&mut style, prop, &val, vw, vh, parent);
        let direct = [prop];
        let keys: &[&str] = match prop {
            "margin" => &["margin-top", "margin-right", "margin-bottom", "margin-left"],
            "padding" => &[
                "padding-top",
                "padding-right",
                "padding-bottom",
                "padding-left",
            ],
            "margin-inline" => &["margin-left", "margin-right"],
            "margin-block" => &["margin-top", "margin-bottom"],
            "padding-inline" => &["padding-left", "padding-right"],
            "padding-block" => &["padding-top", "padding-bottom"],
            "margin-inline-start" => &["margin-left"],
            "margin-inline-end" => &["margin-right"],
            "margin-block-start" => &["margin-top"],
            "margin-block-end" => &["margin-bottom"],
            "padding-inline-start" => &["padding-left"],
            "padding-inline-end" => &["padding-right"],
            "padding-block-start" => &["padding-top"],
            "padding-block-end" => &["padding-bottom"],
            "inset" => &["top", "right", "bottom", "left"],
            "inset-inline" => &["left", "right"],
            "inset-block" => &["top", "bottom"],
            "inset-inline-start" => &["left"],
            "inset-inline-end" => &["right"],
            "inset-block-start" => &["top"],
            "inset-block-end" => &["bottom"],
            "background" => &["background-color"],
            "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
                &["border-width", "border-color"]
            }
            "font" => &["font-size", "font-family", "font-weight", "line-height"],
            "gap" => &["row-gap", "column-gap"],
            "color"
            | "background-color"
            | "opacity"
            | "overflow"
            | "position"
            | "display"
            | "visibility"
            | "box-sizing"
            | "font-size"
            | "font-weight"
            | "font-family"
            | "line-height"
            | "z-index"
            | "width"
            | "height"
            | "max-width"
            | "max-height"
            | "min-width"
            | "min-height"
            | "left"
            | "top"
            | "right"
            | "bottom"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "border-width"
            | "border-color"
            | "grid-template-columns"
            | "grid-template-rows"
            | "row-gap"
            | "column-gap"
            | "flex"
            | "flex-grow"
            | "flex-shrink"
            | "align-items"
            | "align-self"
            | "aspect-ratio"
            | "align-content"
            | "justify-self"
            | "justify-items"
            | "justify-content"
            | "flex-direction" => &direct,
            _ => continue,
        };
        let src = Arc::new(scene_ir::StyleSource {
            origin: StyleRef {
                sheet: sheet.into(),
                rule: rule.into(),
                property: Some(prop.into()),
            },
            resolved: val.into_owned(),
        });
        let sources = Arc::make_mut(&mut style.style_sources);
        for &key in keys {
            sources.insert(key.into(), src.clone());
        }
    }
    if matches!(
        style.display,
        DisplayMode::Inline | DisplayMode::InlineBlock
    ) && (matches!(parent.display, DisplayMode::Flex | DisplayMode::Grid)
        || matches!(style.position, PositionMode::Fixed | PositionMode::Absolute))
    {
        style.display = DisplayMode::Block;
    }
    style.style_ref = [
        "width",
        "height",
        "left",
        "top",
        "color",
        "background-color",
        "display",
        "font-size",
    ]
    .into_iter()
    .find_map(|p| style.style_sources.get(p))
    .or_else(|| style.style_sources.values().next())
    .map(|src| src.origin.clone());
    style
}

fn apply_declaration(
    s: &mut ComputedStyle,
    prop: &str,
    val: &str,
    vw: f32,
    vh: f32,
    parent: &ComputedStyle,
) {
    let v = val.trim();
    let lower = v.to_ascii_lowercase();
    if lower == "inherit" {
        match prop {
            "font" => {
                s.font_size = parent.font_size;
                s.font_weight = parent.font_weight;
                s.font_family.clone_from(&parent.font_family);
                s.line_height = parent.line_height;
                s.height_rule = parent.height_rule;
            }
            "font-size" => s.font_size = parent.font_size,
            "font-weight" => s.font_weight = parent.font_weight,
            "font-family" => s.font_family.clone_from(&parent.font_family),
            "line-height" => {
                s.line_height = parent.line_height;
                s.height_rule = parent.height_rule;
            }
            "color" => s.color = parent.color,
            "text-align" => s.text_align.clone_from(&parent.text_align),
            "white-space" => s.white_space = parent.white_space,
            "text-transform" => s.text_transform = parent.text_transform,
            _ => {}
        }
        return;
    }
    match prop {
        "transition" => {
            s.transitions = split_top_level_comma(&lower)
                .iter()
                .filter_map(|item| crate::transition::Transition::parse(item))
                .collect()
        }
        "display" => {
            s.display = match lower.as_str() {
                "none" => DisplayMode::None,
                "flex" | "inline-flex" => DisplayMode::Flex,
                "grid" | "inline-grid" => DisplayMode::Grid,
                "inline" => DisplayMode::Inline,
                "inline-block" => DisplayMode::InlineBlock,
                "table" | "inline-table" => DisplayMode::Table,
                "table-row" => DisplayMode::TableRow,
                "table-cell" => DisplayMode::TableCell,
                _ => DisplayMode::Block,
            };
        }
        "position" => {
            s.position = match lower.as_str() {
                "absolute" => PositionMode::Absolute,
                "fixed" => PositionMode::Fixed,
                "sticky" => PositionMode::Sticky,
                "relative" => PositionMode::Relative,
                _ => PositionMode::Static,
            };
        }
        "visibility" => s.visibility_visible = lower != "hidden" && lower != "collapse",
        "pointer-events" => match lower.as_str() {
            "none" => s.pointer_events = false,
            "auto" => s.pointer_events = true,
            _ => {}
        },
        "opacity" => {
            if let Some(n) = number(&lower) {
                s.opacity = n.clamp(0.0, 1.0);
            }
        }
        "box-sizing" => match lower.as_str() {
            "border-box" => s.border_box = true,
            "content-box" => s.border_box = false,
            _ => {}
        },
        "overflow" | "overflow-x" | "overflow-y" => {
            s.overflow_hidden = matches!(lower.as_str(), "hidden" | "clip" | "scroll" | "auto")
        }
        "z-index" => {
            if let Ok(n) = lower.parse::<i32>() {
                s.z_index = n;
            }
        }
        "color" => {
            if let Some(c) = parse_color(v) {
                s.color = c;
            }
        }
        "background-color" => {
            if let Some(c) = parse_color(v) {
                s.background_color = c;
                s.background_gradient = None;
            }
        }
        "background" => {
            if let Some(grad) = parse_linear_gradient(v) {
                s.background_color = grad.midpoint_color();
                s.background_gradient = Some(grad);
            } else if let Some(c) = parse_color(v) {
                s.background_color = c;
                s.background_gradient = None;
            }
        }
        "font" => apply_font_shorthand(s, v, parent.font_size, vw, vh),
        "font-size" => {
            if let Some(px) = parse_px(v, parent.font_size, vw, vh) {
                s.font_size = px.max(1.0);
            }
        }
        "font-family" => {
            s.font_family = v
                .split(',')
                .next()
                .unwrap_or("system-ui")
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string()
        }
        "font-weight" => {
            s.font_weight = match lower.as_str() {
                "normal" => 400,
                "bold" => 700,
                _ => lower.parse::<u16>().unwrap_or(400),
            }
        }
        "line-height" => apply_line_height(s, &lower, vw, vh),
        "text-align" => s.text_align = lower,
        "text-transform" => {
            s.text_transform = match lower.as_str() {
                "uppercase" => TextTransform::Uppercase,
                "lowercase" => TextTransform::Lowercase,
                "capitalize" => TextTransform::Capitalize,
                _ => TextTransform::None,
            };
        }
        "white-space" => {
            s.white_space = match lower.as_str() {
                "normal" | "initial" => WhiteSpace::Normal,
                "nowrap" => WhiteSpace::NoWrap,
                "pre" => WhiteSpace::Pre,
                "pre-wrap" | "break-spaces" => WhiteSpace::PreWrap,
                "pre-line" => WhiteSpace::PreLine,
                _ => s.white_space,
            }
        }
        "width" => s.width = parse_length(v, s.font_size, vw, vh),
        "height" => s.height = parse_length(v, s.font_size, vw, vh),
        "min-width" => s.min_width = parse_length(v, s.font_size, vw, vh),
        "min-height" => s.min_height = parse_length(v, s.font_size, vw, vh),
        "max-width" => s.max_width = parse_length(v, s.font_size, vw, vh),
        "max-height" => s.max_height = parse_length(v, s.font_size, vw, vh),
        "top" | "inset-block-start" => s.top = parse_length(v, s.font_size, vw, vh),
        "right" | "inset-inline-end" => s.right = parse_length(v, s.font_size, vw, vh),
        "bottom" | "inset-block-end" => s.bottom = parse_length(v, s.font_size, vw, vh),
        "left" | "inset-inline-start" => s.left = parse_length(v, s.font_size, vw, vh),
        "inset" => [s.top, s.right, s.bottom, s.left] = parse_box_lengths(v, s.font_size, vw, vh),
        "padding-inline" | "padding-block" | "margin-inline" | "margin-block" | "inset-inline"
        | "inset-block" => {
            let pair = split_top_level_space(v);
            if !(1..=2).contains(&pair.len()) {
                return;
            }
            let (a, b) = if prop.ends_with("inline") {
                ("left", "right")
            } else {
                ("top", "bottom")
            };
            let edges = |side: &str| match prop.split('-').next() {
                Some("padding") => format!("padding-{side}"),
                Some("margin") => format!("margin-{side}"),
                _ => side.to_string(),
            };
            apply_declaration(s, &edges(a), &pair[0], vw, vh, parent);
            apply_declaration(s, &edges(b), &pair[pair.len() - 1], vw, vh, parent);
        }
        "margin" => s.margin = parse_box_lengths(v, s.font_size, vw, vh),
        "margin-top" | "margin-block-start" => s.margin[0] = parse_length(v, s.font_size, vw, vh),
        "margin-right" | "margin-inline-end" => s.margin[1] = parse_length(v, s.font_size, vw, vh),
        "margin-bottom" | "margin-block-end" => s.margin[2] = parse_length(v, s.font_size, vw, vh),
        "margin-left" | "margin-inline-start" => s.margin[3] = parse_length(v, s.font_size, vw, vh),
        "padding" => s.padding = parse_box_px(v, s.font_size, vw, vh),
        "padding-top" | "padding-block-start" => {
            if let Some(p) = parse_px(v, s.font_size, vw, vh) {
                s.padding[0] = p;
            }
        }
        "padding-right" | "padding-inline-end" => {
            if let Some(p) = parse_px(v, s.font_size, vw, vh) {
                s.padding[1] = p;
            }
        }
        "padding-bottom" | "padding-block-end" => {
            if let Some(p) = parse_px(v, s.font_size, vw, vh) {
                s.padding[2] = p;
            }
        }
        "padding-left" | "padding-inline-start" => {
            if let Some(p) = parse_px(v, s.font_size, vw, vh) {
                s.padding[3] = p;
            }
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            // A border needs a style. Without a width it is `medium`, and without a colour
            // it takes the text colour.
            // ponytail: one colour for all four sides. Per-side colours if pages need them.
            let (mut width, mut drawn, mut color) = (3.0, false, s.color);
            for tok in split_top_level_space(&lower) {
                if let Some(w) = border_px(&tok, s.font_size, vw, vh) {
                    width = w;
                } else if let Some(c) = parse_color(&tok) {
                    color = c;
                } else {
                    drawn |= !matches!(tok.as_str(), "none" | "hidden");
                }
            }
            for &side in border_sides(prop) {
                s.border_width[side] = if drawn { width } else { 0.0 };
            }
            if drawn {
                s.border_color = color;
            }
        }
        "border-style"
        | "border-top-style"
        | "border-right-style"
        | "border-bottom-style"
        | "border-left-style" => {
            // ponytail: the style is not stored. `none` clears the width and any other
            // style gives a missing width `medium`, so `border:0; border-style:solid` is wrong.
            for &side in border_sides(prop) {
                if matches!(lower.as_str(), "none" | "hidden") {
                    s.border_width[side] = 0.0;
                } else if s.border_width[side] == 0.0 {
                    s.border_width[side] = 3.0;
                    if s.border_color.a == 0 {
                        s.border_color = s.color;
                    }
                }
            }
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            if let Some(w) = border_px(&lower, s.font_size, vw, vh) {
                s.border_width[border_sides(prop)[0]] = w;
            }
        }
        "border-collapse" => s.border_collapse = lower == "collapse",
        "border-width" => s.border_width = parse_box_px(v, s.font_size, vw, vh),
        "border-color" => {
            if let Some(c) = parse_color(v) {
                s.border_color = c;
            }
        }
        "border-radius" => {
            if let Some(r) = parse_px(
                split_top_level_space(v).first().map_or("0", String::as_str),
                s.font_size,
                vw,
                vh,
            ) {
                s.border_radius = r.max(0.0);
            }
        }
        "box-shadow" => s.box_shadow = parse_box_shadow(v, s.font_size, vw, vh),
        "flex-direction" => s.flex_direction = lower,
        "flex-wrap" => s.flex_wrap = lower,
        "aspect-ratio" if lower == "auto" => s.aspect_ratio = None,
        "aspect-ratio" => {
            let (w, h) = v.split_once('/').unwrap_or((v, "1"));
            if let (Some(w), Some(h)) = (number(w.trim()), number(h.trim())) {
                let ratio = w / h;
                if w > 0.0 && h > 0.0 && (0.000001..=1_000_000.0).contains(&ratio) {
                    s.aspect_ratio = Some(ratio);
                }
            }
        }
        "align-content" | "justify-content" => {
            let alignment = match lower.as_str() {
                "normal" => AlignContent::NORMAL,
                "start" => AlignContent::START,
                "end" => AlignContent::END,
                "flex-start" => AlignContent::FLEX_START,
                "flex-end" => AlignContent::FLEX_END,
                "center" => AlignContent::CENTER,
                "stretch" => AlignContent::STRETCH,
                "space-between" => AlignContent::SPACE_BETWEEN,
                "space-around" => AlignContent::SPACE_AROUND,
                "space-evenly" => AlignContent::SPACE_EVENLY,
                _ => return,
            };
            if prop == "align-content" {
                s.align_content = alignment;
            } else {
                s.justify_content = alignment;
            }
        }
        "align-self" if lower == "auto" => s.align_self = None,
        "justify-self" if lower == "auto" => s.justify_self = None,
        "align-items" | "align-self" | "justify-items" | "justify-self" => {
            let alignment = match lower.as_str() {
                "start" => AlignItems::START,
                "end" => AlignItems::END,
                "flex-start" => AlignItems::FLEX_START,
                "flex-end" => AlignItems::FLEX_END,
                "self-start" => AlignItems::SELF_START,
                "self-end" => AlignItems::SELF_END,
                "center" => AlignItems::CENTER,
                "baseline" => AlignItems::BASELINE,
                "normal" => AlignItems::NORMAL,
                "stretch" => AlignItems::STRETCH,
                _ => return,
            };
            match prop {
                "align-self" => s.align_self = Some(alignment),
                "justify-self" => s.justify_self = Some(alignment),
                "justify-items" => s.justify_items = alignment,
                _ => s.align_items = alignment,
            }
        }
        "flex-grow" => {
            if let Some(n) = number(&lower) {
                s.flex_grow = n.max(0.0);
            }
        }
        "flex-shrink" => {
            if let Some(n) = number(&lower) {
                s.flex_shrink = n.max(0.0);
            }
        }
        "flex-basis" => {
            if let Some(basis) = flex_basis(&lower, s.font_size, vw, vh) {
                s.flex_basis = basis;
            }
        }
        "flex-flow" => {
            for word in lower.split_ascii_whitespace() {
                if word.contains("wrap") {
                    s.flex_wrap = word.into();
                } else {
                    s.flex_direction = word.into();
                }
            }
        }
        "flex" => {
            // Up to two numbers, grow then shrink, and a basis. Left out they are 1, 1 and 0.
            let words = match lower.as_str() {
                "none" => "0 0 auto",
                "auto" => "1 1 auto",
                "initial" => "0 1 auto",
                other => other,
            };
            let (mut factors, mut basis) = (Vec::new(), None);
            for word in &split_top_level_space(words) {
                match number(word).filter(|n| *n >= 0.0) {
                    Some(n) if factors.len() < 2 && basis.is_none() => factors.push(n),
                    _ if basis.is_none() => basis = flex_basis(word, s.font_size, vw, vh),
                    _ => return,
                }
                if factors.is_empty() && basis.is_none() {
                    return;
                }
            }
            s.flex_grow = factors.first().copied().unwrap_or(1.0);
            s.flex_shrink = factors.get(1).copied().unwrap_or(1.0);
            s.flex_basis = basis.unwrap_or(LengthVal::Px(0.0));
        }
        "gap" => {
            let parts: Vec<f32> = split_top_level_space(v)
                .iter()
                .filter_map(|t| parse_px(t, s.font_size, vw, vh))
                .collect();
            if parts.len() == 1 {
                s.gap_row = parts[0];
                s.gap_col = parts[0];
            } else if parts.len() >= 2 {
                s.gap_row = parts[0];
                s.gap_col = parts[1];
            }
        }
        "row-gap" => {
            if let Some(p) = parse_px(v, s.font_size, vw, vh) {
                s.gap_row = p;
            }
        }
        "column-gap" => {
            if let Some(p) = parse_px(v, s.font_size, vw, vh) {
                s.gap_col = p;
            }
        }
        "grid-template-columns" => s.grid_cols = parse_grid_tracks(v, s.font_size, vw, vh),
        "grid-template-rows" => s.grid_rows = parse_grid_tracks(v, s.font_size, vw, vh),
        _ => {}
    }
}

fn apply_line_height(s: &mut ComputedStyle, value: &str, vw: f32, vh: f32) {
    if value == "normal" {
        s.height_rule = LineHeight::Normal;
    } else if let Some((factor, Unit::Number | Unit::Percent)) =
        math(value, s.font_size, vw, vh).filter(|(n, _)| *n >= 0.0)
    {
        s.height_rule = LineHeight::Factor(factor);
    } else if let Some(px) = parse_px(value, s.font_size, vw, vh).filter(|n| *n >= 0.0) {
        s.height_rule = LineHeight::Fixed;
        s.line_height = px.max(1.0);
    }
}

fn apply_font_shorthand(s: &mut ComputedStyle, v: &str, parent_fs: f32, vw: f32, vh: f32) {
    let tokens: Vec<&str> = v.split_whitespace().collect();
    let mut size_idx = None;
    for (i, tok) in tokens.iter().enumerate() {
        let base = tok.split('/').next().unwrap_or(tok);
        if base.ends_with("px") || base.ends_with("rem") || base.ends_with("em") {
            if let Some(px) = parse_px(base, parent_fs, vw, vh) {
                s.font_size = px.max(1.0);
                apply_line_height(
                    s,
                    tok.split_once('/').map_or("normal", |(_, lh)| lh),
                    vw,
                    vh,
                );
                size_idx = Some(i);
                break;
            }
        } else if *tok == "bold" {
            s.font_weight = 700;
        } else if let Ok(w) = tok.parse::<u16>() {
            if (100..=900).contains(&w) {
                s.font_weight = w;
            }
        }
    }
    if let Some(i) = size_idx {
        if i + 1 < tokens.len() {
            let fam = tokens[i + 1..].join(" ");
            s.font_family = fam
                .split(',')
                .next()
                .unwrap_or("system-ui")
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
        }
    }
}

/// A flex basis: `auto`, or a length or percentage.
fn flex_basis(word: &str, fs: f32, vw: f32, vh: f32) -> Option<LengthVal> {
    let length = parse_length(word, fs, vw, vh);
    (length != LengthVal::Auto || matches!(word, "auto" | "content")).then_some(length)
}

fn number(input: &str) -> Option<f32> {
    input.parse::<f32>().ok().filter(|v| v.abs() <= 1_000_000.0)
}

pub fn parse_length(raw: &str, fs: f32, vw: f32, vh: f32) -> LengthVal {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains('(') {
        return match math(&s, fs, vw, vh) {
            Some((v, Unit::Px)) => LengthVal::Px(v),
            Some((v, Unit::Percent)) => LengthVal::Percent(v),
            _ => LengthVal::Auto,
        };
    }
    if let Some(p) = s.strip_suffix('%') {
        return number(p)
            .map(|n| LengthVal::Percent(n / 100.0))
            .unwrap_or(LengthVal::Auto);
    }
    if let Some(p) = s.strip_suffix("vw") {
        return number(p).map(LengthVal::Vw).unwrap_or(LengthVal::Auto);
    }
    if let Some(p) = s.strip_suffix("vh") {
        return number(p).map(LengthVal::Vh).unwrap_or(LengthVal::Auto);
    }
    parse_px(&s, fs, vw, vh)
        .map(LengthVal::Px)
        .unwrap_or(LengthVal::Auto)
}

pub fn parse_px(raw: &str, fs: f32, vw: f32, vh: f32) -> Option<f32> {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains('(') {
        return match math(&s, fs, vw, vh) {
            Some((v, Unit::Px)) => Some(v),
            _ => None,
        };
    }
    for (suffix, scale) in [
        ("px", 1.0),
        ("rem", 16.0),
        ("em", fs),
        ("vw", vw / 100.0),
        ("vh", vh / 100.0),
    ] {
        if let Some(raw) = s.strip_suffix(suffix) {
            let px = number(raw)? * scale;
            return (px.abs() <= 1_000_000.0).then_some(px);
        }
    }
    number(&s)
}

fn parse_box_lengths(raw: &str, fs: f32, vw: f32, vh: f32) -> [LengthVal; 4] {
    let v: Vec<LengthVal> = split_top_level_space(raw)
        .iter()
        .map(|t| parse_length(t, fs, vw, vh))
        .collect();
    match v.len() {
        1 => [v[0]; 4],
        2 => [v[0], v[1], v[0], v[1]],
        3 => [v[0], v[1], v[2], v[1]],
        4.. => [v[0], v[1], v[2], v[3]],
        _ => [LengthVal::Px(0.0); 4],
    }
}

/// The sides, in top, right, bottom, left order, that a `border` property names.
fn border_sides(prop: &str) -> &'static [usize] {
    match prop.split('-').nth(1) {
        Some("top") => &[0],
        Some("right") => &[1],
        Some("bottom") => &[2],
        Some("left") => &[3],
        _ => &[0, 1, 2, 3],
    }
}

fn border_px(token: &str, fs: f32, vw: f32, vh: f32) -> Option<f32> {
    match token {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => parse_px(token, fs, vw, vh),
    }
}

fn parse_box_px(raw: &str, fs: f32, vw: f32, vh: f32) -> [f32; 4] {
    let v: Vec<f32> = split_top_level_space(raw)
        .iter()
        .filter_map(|t| parse_px(t, fs, vw, vh))
        .collect();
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
    for token in split_top_level_space(&raw.to_ascii_lowercase()) {
        if out.len() >= 256 {
            return Vec::new();
        }
        if let Some(args) = token
            .strip_prefix("repeat(")
            .and_then(|t| t.strip_suffix(')'))
        {
            let Some((count, tracks)) = args.split_once(',') else {
                return Vec::new();
            };
            let Ok(count) = count.trim().parse::<usize>() else {
                return Vec::new();
            };
            if !(1..=256).contains(&count) || tracks.contains("repeat(") {
                return Vec::new();
            }
            let tracks = parse_grid_tracks(tracks, fs, vw, vh);
            if tracks.is_empty() || out.len() + tracks.len() * count > 256 {
                return Vec::new();
            }
            for _ in 0..count {
                out.extend_from_slice(&tracks);
            }
            continue;
        }
        let value = if token == "auto" {
            TrackVal::Auto
        } else if let Some(args) = token
            .strip_prefix("minmax(")
            .and_then(|t| t.strip_suffix(')'))
        {
            let Some((lo, hi)) = args.split_once(',') else {
                return Vec::new();
            };
            if !matches!(lo.trim(), "0" | "0px") {
                return Vec::new();
            }
            let Some(f) = hi.trim().strip_suffix("fr").and_then(number) else {
                return Vec::new();
            };
            TrackVal::ZeroMinFr(f.max(0.0))
        } else if let Some(f) = token.strip_suffix("fr").and_then(number) {
            TrackVal::Fr(f.max(0.0))
        } else if let Some(n) = token.strip_suffix('%').and_then(number) {
            TrackVal::Percent(n.max(0.0) / 100.0)
        } else if let Some(px) = parse_px(&token, fs, vw, vh) {
            TrackVal::Px(px.max(0.0))
        } else {
            return Vec::new();
        };
        out.push(GridTrack { value });
    }
    out
}

fn parse_box_shadow(raw: &str, fs: f32, vw: f32, vh: f32) -> Option<BoxShadow> {
    if raw.trim().eq_ignore_ascii_case("none") {
        return None;
    }
    let mut nums = Vec::new();
    let mut color = Rgba {
        r: 0,
        g: 0,
        b: 0,
        a: 80,
    };
    for tok in split_top_level_space(raw) {
        if let Some(c) = parse_color(&tok) {
            color = c;
        } else if let Some(px) = parse_px(&tok, fs, vw, vh) {
            nums.push(px);
        }
    }
    if nums.len() >= 2 {
        Some(BoxShadow {
            dx: nums[0],
            dy: nums[1],
            blur: nums.get(2).copied().unwrap_or(0.0),
            color,
        })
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
    if parts.len() < 2 {
        return None;
    }
    let mut angle_deg = 180.0f32;
    let mut start_idx = 0usize;
    let first = parts[0].trim().to_ascii_lowercase();
    if let Some(d) = first.strip_suffix("deg") {
        if let Some(a) = number(d.trim()) {
            angle_deg = a;
            start_idx = 1;
        }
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
    if !(2..=64).contains(&stop_parts.len()) {
        return None;
    }
    let mut stops = Vec::new();
    for (i, sp) in stop_parts.iter().enumerate() {
        let toks = split_top_level_space(sp.trim());
        let color = toks.first().and_then(|t| parse_color(t))?;
        let pos = toks
            .get(1)
            .and_then(|p| p.strip_suffix('%'))
            .and_then(number)
            .map(|n| (n / 100.0).clamp(0.0, 1.0))
            .unwrap_or(i as f32 / (stop_parts.len() - 1) as f32);
        stops.push(GradientStop {
            color,
            position: pos,
        });
    }
    Some(LinearGradient { angle_deg, stops })
}

fn split_top_level_comma(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for ch in s.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = (depth - 1).max(0);
                cur.push(ch);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

fn split_top_level_space(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    for ch in s.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = (depth - 1).max(0);
                cur.push(ch);
            }
            c if c.is_whitespace() && depth == 0 => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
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
            3 => Some(Rgba {
                r: val(h[0])? * 17,
                g: val(h[1])? * 17,
                b: val(h[2])? * 17,
                a: 255,
            }),
            4 => Some(Rgba {
                r: val(h[0])? * 17,
                g: val(h[1])? * 17,
                b: val(h[2])? * 17,
                a: val(h[3])? * 17,
            }),
            6 => Some(Rgba {
                r: pair(h[0], h[1])?,
                g: pair(h[2], h[3])?,
                b: pair(h[4], h[5])?,
                a: 255,
            }),
            8 => Some(Rgba {
                r: pair(h[0], h[1])?,
                g: pair(h[2], h[3])?,
                b: pair(h[4], h[5])?,
                a: pair(h[6], h[7])?,
            }),
            _ => None,
        };
    }
    if let Some(inner) = s
        .strip_prefix("rgb(")
        .or_else(|| s.strip_prefix("rgba("))
        .and_then(|t| t.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner
            .split([',', '/'])
            .flat_map(|p| p.split_whitespace())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() >= 3 {
            let chan = |t: &str| number(t).map(|v| v.clamp(0.0, 255.0).round() as u8);
            let a = parts
                .get(3)
                .and_then(|t| number(t))
                .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
                .unwrap_or(255);
            return Some(Rgba {
                r: chan(parts[0])?,
                g: chan(parts[1])?,
                b: chan(parts[2])?,
                a,
            });
        }
    }
    match s.as_str() {
        "transparent" => Some(Rgba::TRANSPARENT),
        "black" => Some(Rgba::BLACK),
        "white" => Some(Rgba::WHITE),
        "red" => Some(Rgba {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        }),
        "green" => Some(Rgba {
            r: 0,
            g: 128,
            b: 0,
            a: 255,
        }),
        "blue" => Some(Rgba {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        }),
        "gray" | "grey" => Some(Rgba {
            r: 128,
            g: 128,
            b: 128,
            a: 255,
        }),
        "silver" => Some(Rgba {
            r: 192,
            g: 192,
            b: 192,
            a: 255,
        }),
        "yellow" => Some(Rgba {
            r: 255,
            g: 255,
            b: 0,
            a: 255,
        }),
        "orange" => Some(Rgba {
            r: 255,
            g: 165,
            b: 0,
            a: 255,
        }),
        "navy" => Some(Rgba {
            r: 0,
            g: 0,
            b: 128,
            a: 255,
        }),
        _ => None,
    }
}
