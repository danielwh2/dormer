use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{parse_document, parse_fragment, Attribute, LocalName, Namespace, ParseOpts, QualName};
use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::collections::BTreeMap;

pub type NodeId = usize;
const MAX_DOM_NODES: usize = 8192;
const MAX_DOM_DEPTH: usize = 48;

#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    Element {
        tag: String,
        attrs: BTreeMap<String, String>,
        template_contents: Option<NodeId>,
    },
    Text(String),
    Comment(String),
}

#[derive(Debug, Clone)]
pub struct DomNode {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

#[derive(Debug, Clone)]
pub struct DomArena {
    pub nodes: Vec<DomNode>,
    pub doc_id: NodeId,
    pub quirks_mode: bool,
    vacant: Vec<NodeId>,
}

impl Default for DomArena {
    fn default() -> Self {
        Self::new()
    }
}

impl DomArena {
    pub fn new() -> Self {
        Self {
            nodes: vec![DomNode { id: 0, parent: None, children: Vec::new(), kind: NodeKind::Document }],
            doc_id: 0,
            quirks_mode: false,
            vacant: Vec::new(),
        }
    }

    pub fn parse_html(html: &str) -> Self {
        Self::try_parse_html(html).unwrap_or_default()
    }

    pub fn try_parse_html(html: &str) -> Result<Self, &'static str> {
        let sink = ArenaSink { arena: RefCell::new(Self::new()), names: RefCell::new(BTreeMap::new()) };
        Self::parse_bounded(parse_document(sink, ParseOpts::default()), html)
    }

    fn parse_bounded(mut parser: html5ever::Parser<ArenaSink>, mut html: &str) -> Result<Self, &'static str> {
        if html.len() > 8 * 1024 * 1024 {
            return Err("HTML source exceeds scene budget");
        }
        // Stop html5ever before its open-element stack can grow with a deep document.
        let mut checked_nodes = 0;
        while html.len() > 1024 {
            let (part, rest) = html.split_at(html.floor_char_boundary(1024));
            parser.process(part.into());
            let dom = parser.tokenizer.sink.sink.arena.borrow();
            if dom.nodes.len() != checked_nodes {
                dom.check_tree(dom.doc_id, 0)?;
                checked_nodes = dom.nodes.len();
            }
            html = rest;
        }
        let dom = parser.one(html);
        dom.check_tree(dom.doc_id, 0)?;
        Ok(dom)
    }

    // Check before recursive text collection, subtree import, or Taffy layout.
    fn check_tree(&self, root: NodeId, depth: usize) -> Result<usize, &'static str> {
        if self.nodes.len() - self.vacant.len() > MAX_DOM_NODES {
            return Err("DOM node limit exceeded");
        }
        let mut stack = vec![(root, depth)];
        let mut count = 0;
        while let Some((id, depth)) = stack.pop() {
            count += 1;
            if depth > MAX_DOM_DEPTH || count > MAX_DOM_NODES {
                return Err("DOM depth or node limit exceeded");
            }
            stack.extend(self.nodes[id].children.iter().map(|&c| (c, depth + 1)));
        }
        Ok(count)
    }

    fn parse_fragment_html(html: &str, context_tag: &str) -> Result<Self, &'static str> {
        let sink = ArenaSink { arena: RefCell::new(Self::new()), names: RefCell::new(BTreeMap::new()) };
        let qn = QualName::new(None, Namespace::from("http://www.w3.org/1999/xhtml"), LocalName::from(context_tag));
        Self::parse_bounded(parse_fragment(sink, ParseOpts::default(), qn, Vec::new(), false), html)
    }

    fn allocate(&mut self, kind: NodeKind) -> NodeId {
        if let Some(id) = self.vacant.pop() {
            self.nodes[id].kind = kind;
            return id;
        }
        let id = self.nodes.len();
        self.nodes.push(DomNode { id, parent: None, children: Vec::new(), kind });
        id
    }

    pub fn create_element(&mut self, tag: &str, attrs: BTreeMap<String, String>) -> NodeId {
        self.allocate(NodeKind::Element { tag: tag.to_ascii_lowercase(), attrs, template_contents: None })
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.allocate(NodeKind::Text(text.to_string()))
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) {
        self.remove_from_parent(child);
        if parent < self.nodes.len() && child < self.nodes.len() {
            self.nodes[child].parent = Some(parent);
            self.nodes[parent].children.push(child);
        }
    }

    pub fn remove_from_parent(&mut self, target: NodeId) {
        if let Some(parent) = self.nodes.get_mut(target).and_then(|n| n.parent.take()) {
            if let Some(pnode) = self.nodes.get_mut(parent) {
                pnode.children.retain(|&c| c != target);
            }
        }
    }

    fn clear_children(&mut self, parent: NodeId) {
        let mut removed = std::mem::take(&mut self.nodes[parent].children);
        while let Some(id) = removed.pop() {
            let node = &mut self.nodes[id];
            removed.append(&mut node.children);
            if let NodeKind::Element { template_contents: Some(n), .. } = &node.kind {
                removed.push(*n);
            }
            node.kind = NodeKind::Document;
            node.parent = None;
            self.vacant.push(id);
        }
    }

    pub fn replace_children_from_html(&mut self, parent: NodeId, html: &str) -> Result<(), &'static str> {
        let tag = self.tag_name(parent).ok_or("Invalid fragment parent")?;
        let frag = Self::parse_fragment_html(html, tag)?;
        let root = frag.find_first_tag("html").ok_or("Invalid HTML fragment")?;
        let mut depth = 0;
        let mut ancestor = parent;
        while let Some(p) = self.nodes[ancestor].parent {
            depth += 1;
            ancestor = p;
        }
        let added = frag.check_tree(root, depth)?;
        let removed = self.check_tree(parent, depth)?;
        if self.nodes.len() - self.vacant.len() - removed + added > MAX_DOM_NODES {
            return Err("DOM node limit exceeded");
        }
        self.clear_children(parent);
        for &child in &frag.nodes[root].children {
            self.import_subtree(&frag, child, parent);
        }
        Ok(())
    }

    fn import_subtree(&mut self, src: &DomArena, src_id: NodeId, dst_parent: NodeId) {
        let n = &src.nodes[src_id];
        let new_id = match &n.kind {
            NodeKind::Element { tag, attrs, .. } => self.create_element(tag, attrs.clone()),
            NodeKind::Text(t) => self.create_text(t),
            NodeKind::Comment(c) => self.allocate(NodeKind::Comment(c.clone())),
            NodeKind::Document => return,
        };
        self.append_child(dst_parent, new_id);
        for &c in &n.children {
            self.import_subtree(src, c, new_id);
        }
    }

    pub fn tag_name(&self, id: NodeId) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { tag, .. } => Some(tag.as_str()),
            _ => None,
        }
    }

    pub fn attrs(&self, id: NodeId) -> Option<&BTreeMap<String, String>> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { attrs, .. } => Some(attrs),
            _ => None,
        }
    }

    pub fn attr(&self, id: NodeId, key: &str) -> Option<&str> {
        self.attrs(id)?.get(&key.to_ascii_lowercase()).map(|s| s.as_str())
    }

    pub fn set_attr(&mut self, id: NodeId, key: &str, value: &str) {
        if let Some(NodeKind::Element { attrs, .. }) = self.nodes.get_mut(id).map(|n| &mut n.kind) {
            attrs.insert(key.to_ascii_lowercase(), value.to_string());
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, key: &str) {
        if let Some(NodeKind::Element { attrs, .. }) = self.nodes.get_mut(id).map(|n| &mut n.kind) {
            attrs.remove(&key.to_ascii_lowercase());
        }
    }

    pub fn set_style_prop(&mut self, id: NodeId, prop: &str, value: &str) {
        let mut map = BTreeMap::new();
        if let Some(existing) = self.attr(id, "style") {
            for decl in existing.split(';') {
                if let Some((k, v)) = decl.split_once(':') {
                    let kk = k.trim().to_ascii_lowercase();
                    if !kk.is_empty() {
                        map.insert(kk, v.trim().to_string());
                    }
                }
            }
        }
        let pk = prop.trim().to_ascii_lowercase();
        if value.trim().is_empty() {
            map.remove(&pk);
        } else {
            map.insert(pk, value.trim().to_string());
        }
        let joined = map.into_iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(";");
        self.set_attr(id, "style", &joined);
    }

    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        match &mut self.nodes[id].kind {
            NodeKind::Text(t) => *t = text.to_string(),
            NodeKind::Element { .. } => {
                self.clear_children(id);
                if !text.is_empty() {
                    let tid = self.create_text(text);
                    self.append_child(id, tid);
                }
            }
            _ => {}
        }
    }

    pub fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out, false);
        out
    }

    pub fn visible_text(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out, true);
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn collect_text(&self, id: NodeId, out: &mut String, skip_non_visual: bool) {
        match &self.nodes[id].kind {
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Element { tag, .. } => {
                if skip_non_visual && matches!(tag.as_str(), "script" | "style" | "head" | "title" | "meta" | "link" | "template") {
                    return;
                }
                if tag == "br" {
                    out.push('\n');
                    return;
                }
                for &c in &self.nodes[id].children {
                    self.collect_text(c, out, skip_non_visual);
                }
                if skip_non_visual && matches!(tag.as_str(), "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "li" | "article" | "section" | "button") {
                    out.push(' ');
                }
            }
            _ => {
                for &c in &self.nodes[id].children {
                    self.collect_text(c, out, skip_non_visual);
                }
            }
        }
    }

    pub fn find_first_tag(&self, target: &str) -> Option<NodeId> {
        let mut stack = vec![self.doc_id];
        while let Some(id) = stack.pop() {
            if self.tag_name(id) == Some(target) {
                return Some(id);
            }
            for &c in self.nodes[id].children.iter().rev() {
                stack.push(c);
            }
        }
        None
    }

    pub fn collect_tags(&self, target: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![self.doc_id];
        while let Some(id) = stack.pop() {
            if self.tag_name(id) == Some(target) {
                out.push(id);
            }
            for &c in self.nodes[id].children.iter().rev() {
                stack.push(c);
            }
        }
        out
    }

    pub fn title(&self) -> String {
        self.find_first_tag("title").map(|id| self.text_content(id).trim().to_string()).unwrap_or_default()
    }

    pub fn stylesheets(&self) -> Vec<(String, String)> {
        self.collect_tags("style")
            .into_iter()
            .enumerate()
            .map(|(i, id)| (format!("inline-style#{i}"), self.text_content(id)))
            .collect()
    }

    pub fn scripts(&self) -> Vec<(Option<String>, String)> {
        self.collect_tags("script")
            .into_iter()
            .map(|id| (self.attr(id, "src").map(|s| s.to_string()), self.text_content(id)))
            .collect()
    }

    pub fn node_key(&self, id: NodeId) -> String {
        if let Some(el_id) = self.attr(id, "id") {
            if !el_id.is_empty() {
                return format!("#{el_id}");
            }
        }
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(cid) = cur {
            let n = &self.nodes[cid];
            if let NodeKind::Element { tag, .. } = &n.kind {
                let idx = n
                    .parent
                    .map(|p| self.nodes[p].children.iter().filter(|&&s| self.tag_name(s) == Some(tag.as_str())).position(|&s| s == cid).unwrap_or(0))
                    .unwrap_or(0);
                parts.push(format!("{tag}[{idx}]"));
            }
            cur = n.parent;
        }
        parts.reverse();
        parts.join(">")
    }

    pub fn serialize_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write_html(id, &mut out);
        out
    }

    fn write_html(&self, id: NodeId, out: &mut String) {
        match &self.nodes[id].kind {
            NodeKind::Document => {
                for &c in &self.nodes[id].children {
                    self.write_html(c, out);
                }
            }
            NodeKind::Element { tag, attrs, .. } => {
                out.push('<');
                out.push_str(tag);
                for (k, v) in attrs {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    for ch in v.chars() {
                        match ch {
                            '"' => out.push_str("&quot;"),
                            '&' => out.push_str("&amp;"),
                            '<' => out.push_str("&lt;"),
                            _ => out.push(ch),
                        }
                    }
                    out.push('"');
                }
                out.push('>');
                if matches!(tag.as_str(), "br" | "img" | "input" | "meta" | "link" | "hr") {
                    return;
                }
                for &c in &self.nodes[id].children {
                    self.write_html(c, out);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            NodeKind::Text(t) => out.push_str(t),
            NodeKind::Comment(c) => {
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
            }
        }
    }
}

struct ArenaSink {
    arena: RefCell<DomArena>,
    names: RefCell<BTreeMap<NodeId, QualName>>,
}

impl TreeSink for ArenaSink {
    type Handle = NodeId;
    type Output = DomArena;
    type ElemName<'a> = Ref<'a, QualName> where Self: 'a;

    fn finish(self) -> Self::Output {
        self.arena.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        Ref::map(self.names.borrow(), |names| &names[target])
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Self::Handle {
        let mut attr_map = BTreeMap::new();
        for a in attrs {
            attr_map.insert(a.name.local.to_string().to_ascii_lowercase(), a.value.to_string());
        }
        let mut arena = self.arena.borrow_mut();
        let template_contents = if flags.template {
            let tid = arena.nodes.len();
            arena.nodes.push(DomNode { id: tid, parent: None, children: Vec::new(), kind: NodeKind::Document });
            Some(tid)
        } else {
            None
        };
        let id = arena.nodes.len();
        arena.nodes.push(DomNode {
            id,
            parent: None,
            children: Vec::new(),
            kind: NodeKind::Element { tag: name.local.to_string().to_ascii_lowercase(), attrs: attr_map, template_contents },
        });
        drop(arena);
        self.names.borrow_mut().insert(id, name);
        id
    }

    fn create_comment(&self, text: StrTendril) -> Self::Handle {
        let mut arena = self.arena.borrow_mut();
        let id = arena.nodes.len();
        arena.nodes.push(DomNode { id, parent: None, children: Vec::new(), kind: NodeKind::Comment(text.to_string()) });
        id
    }

    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> Self::Handle {
        self.create_comment(data)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        let mut arena = self.arena.borrow_mut();
        match child {
            NodeOrText::AppendNode(id) => arena.append_child(*parent, id),
            NodeOrText::AppendText(text) => {
                if let Some(&last) = arena.nodes[*parent].children.last() {
                    if let NodeKind::Text(existing) = &mut arena.nodes[last].kind {
                        existing.push_str(&text);
                        return;
                    }
                }
                let id = arena.create_text(&text);
                arena.append_child(*parent, id);
            }
        }
    }

    fn append_based_on_parent_node(&self, element: &Self::Handle, prev_element: &Self::Handle, child: NodeOrText<Self::Handle>) {
        let has_parent = self.arena.borrow().nodes[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(&self, _name: StrTendril, _public_id: StrTendril, _system_id: StrTendril) {}

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        match &self.arena.borrow().nodes[*target].kind {
            NodeKind::Element { template_contents: Some(id), .. } => *id,
            _ => panic!("not a template"),
        }
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.arena.borrow_mut().quirks_mode = matches!(mode, QuirksMode::Quirks);
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        let mut arena = self.arena.borrow_mut();
        let Some(parent) = arena.nodes[*sibling].parent else {
            return;
        };
        let pos = arena.nodes[parent].children.iter().position(|&c| c == *sibling).unwrap_or(0);
        match new_node {
            NodeOrText::AppendNode(id) => {
                arena.remove_from_parent(id);
                let pos = arena.nodes[parent].children.iter().position(|&c| c == *sibling).unwrap_or(0);
                arena.nodes[id].parent = Some(parent);
                arena.nodes[parent].children.insert(pos, id);
            }
            NodeOrText::AppendText(text) => {
                if pos > 0 {
                    let prev = arena.nodes[parent].children[pos - 1];
                    if let NodeKind::Text(existing) = &mut arena.nodes[prev].kind {
                        existing.push_str(&text);
                        return;
                    }
                }
                let id = arena.create_text(&text);
                arena.nodes[id].parent = Some(parent);
                arena.nodes[parent].children.insert(pos, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut arena = self.arena.borrow_mut();
        if let NodeKind::Element { attrs: map, .. } = &mut arena.nodes[*target].kind {
            for a in attrs {
                map.entry(a.name.local.to_string().to_ascii_lowercase()).or_insert_with(|| a.value.to_string());
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.arena.borrow_mut().remove_from_parent(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let mut arena = self.arena.borrow_mut();
        let children: Vec<NodeId> = arena.nodes[*node].children.drain(..).collect();
        for c in children {
            arena.nodes[c].parent = Some(*new_parent);
            arena.nodes[*new_parent].children.push(c);
        }
    }
}
