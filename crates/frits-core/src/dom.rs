//! The DOM: a flat arena of nodes wired together with sibling/child links.
//!
//! `frits-html` builds it, `frits-css` styles it, `frits-layout` walks it, `frits-js`
//! mutates it. It is `Send + Sync` (no `Rc`) so `frits-engine` can restyle and
//! reflow subtrees on the rayon pool.

use crate::style::ComputedStyle;
use crate::Atom;
use rustc_hash::FxHashMap;
use slab::Slab;
use std::sync::Arc;

/// Handle into [`Document::nodes`]. `0` is always the document node.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct NodeId(pub u32);

impl NodeId {
    pub const ROOT: NodeId = NodeId(0);
    #[inline]
    pub const fn is_null(self) -> bool {
        self.0 == u32::MAX
    }
}

/// Sentinel for "no node" in the tree links.
pub const NULL: NodeId = NodeId(u32::MAX);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeKind {
    Document,
    Element,
    Text,
    Comment,
    Doctype,
}

/// The kind of change a [`Mutation`] describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationKind {
    ChildList,
    Attributes,
    CharacterData,
}

/// One actual change to a document, recorded when mutation logging is enabled.
///
/// Node ids name the nodes involved at the moment of the change. In particular, `removed_nodes`
/// remain useful after unlinking: the record is a description of what happened, not a live tree
/// query. `NULL` siblings mean that there was no sibling on that side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutation {
    pub kind: MutationKind,
    pub target: NodeId,
    pub added_nodes: Vec<NodeId>,
    pub removed_nodes: Vec<NodeId>,
    pub previous_sibling: NodeId,
    pub next_sibling: NodeId,
    /// Ancestors of `target` at the moment of the change, parent first. Subtree observers must use
    /// this path rather than the tree's final state after a later removal in the same batch.
    pub ancestors: Vec<NodeId>,
    /// Identifies the script write that produced this record, when one was supplied by the realm.
    pub tag: Option<u32>,
    pub attribute_name: Option<Atom>,
    pub old_value: Option<String>,
}

/// Rendering mode the parser chose from the doctype declaration. CSS reads it
/// (`<img>` baseline in limited quirks, percent heights in quirks), so it has
/// to travel with the document rather than stay inside the parser.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Quirks {
    /// Standards mode: a conforming `<!DOCTYPE html>`.
    #[default]
    NoQuirks,
    /// Almost-standards: HTML 4.01 transitional with the loose DTD.
    LimitedQuirks,
    /// Better-than-1998 mode: no doctype, or a legacy one.
    QuirksMode,
}

/// One DOM node. `kind`, the links and `tag` come first so a plain tree walk
/// touches one cache line per node.
#[derive(Debug)]
pub struct NodeData {
    pub kind: NodeKind,
    pub parent: NodeId,
    pub first: NodeId,
    pub last: NodeId,
    pub prev: NodeId,
    pub next: NodeId,
    /// Interned, lowercased tag name for elements.
    pub tag: Atom,
    /// Text/comment payload.
    pub data: String,
    pub attrs: Vec<(Atom, String)>,
    /// `id="…"` (interned), resolved on attribute set for fast lookup.
    pub id_attr: Option<Atom>,
    /// `class="…"` split + interned on attribute set.
    pub classes: Vec<Atom>,
    /// Raw `style="…"` attribute; the cascade parses it last in the chain.
    pub inline_style: Option<String>,
}

impl NodeData {
    fn new(kind: NodeKind, tag: Atom) -> Self {
        Self {
            kind,
            parent: NULL,
            first: NULL,
            last: NULL,
            prev: NULL,
            next: NULL,
            tag,
            data: String::new(),
            attrs: Vec::new(),
            id_attr: None,
            classes: Vec::new(),
            inline_style: None,
        }
    }
}

/// The document: node arena plus the atom interner.
#[derive(Debug)]
pub struct Document {
    pub nodes: Slab<NodeData>,
    pub atoms: Vec<String>,
    intern: FxHashMap<String, Atom>,
    /// Computed style per node, written by `frits-css`' cascade. `Arc` lets a
    /// subtree be read from a worker thread without cloning strings.
    pub computed: Vec<Option<Arc<ComputedStyle>>>,
    /// Elements carrying an `id` attribute (`getElementById`, fragments).
    pub id_index: FxHashMap<Atom, NodeId>,
    /// Running total of elements created — reported in `EngineStats`.
    pub elements_created: usize,
    /// Quirks mode, set once by the parser before anything renders.
    pub quirks: Quirks,
    /// Mutation records are collected only while a script realm can consume them. Parsing a page
    /// therefore pays for no observer bookkeeping, while script and input mutations do not need a
    /// second, parallel description of the tree.
    mutation_logging: bool,
    mutation_tag: Option<u32>,
    mutations: Vec<Mutation>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    pub fn new() -> Self {
        let mut nodes = Slab::with_capacity(1024);
        nodes.insert(NodeData::new(NodeKind::Document, 0));
        let len = nodes.len();
        Self {
            nodes,
            atoms: Vec::with_capacity(256),
            intern: FxHashMap::default(),
            computed: vec![None; len],
            id_index: FxHashMap::default(),
            elements_created: 0,
            quirks: Quirks::default(),
            mutation_logging: false,
            mutation_tag: None,
            mutations: Vec::new(),
        }
    }

    /// Start or stop collecting mutation records. Disabling also drops records from the old
    /// document; a navigation replaces the document and must not deliver its observers into the
    /// next one.
    pub fn set_mutation_logging(&mut self, enabled: bool) {
        self.mutation_logging = enabled;
        if !enabled {
            self.mutations.clear();
        }
    }

    pub fn set_mutation_tag(&mut self, tag: Option<u32>) {
        self.mutation_tag = tag;
    }

    pub fn has_mutations(&self) -> bool {
        !self.mutations.is_empty()
    }

    /// Take the records in mutation order, leaving the document ready for the next batch.
    pub fn take_mutations(&mut self) -> Vec<Mutation> {
        std::mem::take(&mut self.mutations)
    }

    fn record_mutation(&mut self, mut mutation: Mutation) {
        if self.mutation_logging {
            mutation.tag = self.mutation_tag;
            self.mutations.push(mutation);
        }
    }

    fn mutation_ancestors(&self, id: NodeId) -> Vec<NodeId> {
        if !self.mutation_logging {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut current = self.node(id).map(|node| node.parent).unwrap_or(NULL);
        while !current.is_null() {
            out.push(current);
            current = self.node(current).map(|node| node.parent).unwrap_or(NULL);
        }
        out
    }

    /// Intern a string. Callers lowercase first (HTML names are
    /// ASCII-case-insensitive).
    pub fn intern(&mut self, s: &str) -> Atom {
        if let Some(&a) = self.intern.get(s) {
            return a;
        }
        let a = self.atoms.len() as Atom;
        self.atoms.push(s.to_string());
        self.intern.insert(s.to_string(), a);
        a
    }

    #[inline]
    pub fn atom(&self, a: Atom) -> &str {
        self.atoms.get(a as usize).map(|s| s.as_str()).unwrap_or("")
    }

    /// Read-path interning: find an existing atom without `&mut self`.
    pub fn lookup(&self, s: &str) -> Option<Atom> {
        self.intern.get(s).copied()
    }

    #[inline]
    fn sync_len(&mut self) {
        if self.computed.len() < self.nodes.len() {
            self.computed.resize(self.nodes.len(), None);
        }
    }

    pub fn create_element(&mut self, tag: Atom) -> NodeId {
        let tok = self.nodes.insert(NodeData::new(NodeKind::Element, tag));
        self.elements_created += 1;
        self.sync_len();
        NodeId(tok as u32)
    }

    pub fn create_data(&mut self, kind: NodeKind, data: String) -> NodeId {
        let mut n = NodeData::new(kind, 0);
        n.data = data;
        let tok = self.nodes.insert(n);
        self.sync_len();
        NodeId(tok as u32)
    }

    #[inline]
    pub fn create_text(&mut self, data: String) -> NodeId {
        self.create_data(NodeKind::Text, data)
    }

    /// Change a text or comment payload without replacing the node. This is the character-data
    /// counterpart of `textContent` on an element, and is recorded as such when logging is on.
    pub fn set_data(&mut self, id: NodeId, data: String) {
        let Some(node) = self.node(id) else { return };
        if !matches!(node.kind, NodeKind::Text | NodeKind::Comment) {
            return;
        }
        let old = node.data.clone();
        if let Some(node) = self.node_mut(id) {
            node.data = data;
        }
        self.record_mutation(Mutation {
            kind: MutationKind::CharacterData,
            target: id,
            added_nodes: Vec::new(),
            removed_nodes: Vec::new(),
            previous_sibling: NULL,
            next_sibling: NULL,
            ancestors: self.mutation_ancestors(id),
            tag: None,
            attribute_name: None,
            old_value: Some(old),
        });
    }

    #[inline]
    pub fn create_comment(&mut self, data: String) -> NodeId {
        self.create_data(NodeKind::Comment, data)
    }

    #[inline]
    pub fn create_doctype(&mut self, data: String) -> NodeId {
        self.create_data(NodeKind::Doctype, data)
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> Option<&NodeData> {
        self.nodes.get(id.0 as usize)
    }

    #[inline]
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut NodeData> {
        self.nodes.get_mut(id.0 as usize)
    }

    #[inline]
    pub fn tag_of(&self, id: NodeId) -> Option<Atom> {
        self.node(id)
            .filter(|n| n.kind == NodeKind::Element)
            .map(|n| n.tag)
    }

    /// Link `child` as the last child of `parent` (detaching it first).
    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        if child.is_null() || parent.is_null() {
            return;
        }
        self.detach(child);
        let last = self.nodes[parent.0 as usize].last;
        self.nodes[child.0 as usize].parent = parent;
        self.nodes[child.0 as usize].prev = last;
        self.nodes[child.0 as usize].next = NULL;
        if last.is_null() {
            self.nodes[parent.0 as usize].first = child;
        } else {
            self.nodes[last.0 as usize].next = child;
        }
        self.nodes[parent.0 as usize].last = child;
        let (previous_sibling, next_sibling) = {
            let node = &self.nodes[child.0 as usize];
            (node.prev, node.next)
        };
        self.record_mutation(Mutation {
            kind: MutationKind::ChildList,
            target: parent,
            added_nodes: vec![child],
            removed_nodes: Vec::new(),
            previous_sibling,
            next_sibling,
            ancestors: self.mutation_ancestors(parent),
            tag: None,
            attribute_name: None,
            old_value: None,
        });
    }

    /// Unlink a node from its parent, keeping its own subtree intact.
    pub fn detach(&mut self, child: NodeId) {
        if child.is_null() {
            return;
        }
        let (parent, prev, next) = {
            let n = &self.nodes[child.0 as usize];
            (n.parent, n.prev, n.next)
        };
        if parent.is_null() {
            return;
        }
        self.record_mutation(Mutation {
            kind: MutationKind::ChildList,
            target: parent,
            added_nodes: Vec::new(),
            removed_nodes: vec![child],
            previous_sibling: prev,
            next_sibling: next,
            ancestors: self.mutation_ancestors(parent),
            tag: None,
            attribute_name: None,
            old_value: None,
        });
        if prev.is_null() {
            self.nodes[parent.0 as usize].first = next;
        } else {
            self.nodes[prev.0 as usize].next = next;
        }
        if next.is_null() {
            self.nodes[parent.0 as usize].last = prev;
        } else {
            self.nodes[next.0 as usize].prev = prev;
        }
        self.nodes[child.0 as usize].parent = NULL;
        self.nodes[child.0 as usize].prev = NULL;
        self.nodes[child.0 as usize].next = NULL;
    }

    /// Insert `child` before `ref_child`, appending when `ref_child` is `None`.
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, ref_child: Option<NodeId>) {
        let Some(r) = ref_child.filter(|r| !r.is_null()) else {
            self.append(parent, child);
            return;
        };
        let rprev = self.nodes[r.0 as usize].prev;
        self.detach(child);
        self.nodes[child.0 as usize].parent = parent;
        self.nodes[child.0 as usize].prev = rprev;
        self.nodes[child.0 as usize].next = r;
        if rprev.is_null() {
            self.nodes[parent.0 as usize].first = child;
        } else {
            self.nodes[rprev.0 as usize].next = child;
        }
        self.nodes[r.0 as usize].prev = child;
        self.record_mutation(Mutation {
            kind: MutationKind::ChildList,
            target: parent,
            added_nodes: vec![child],
            removed_nodes: Vec::new(),
            previous_sibling: rprev,
            next_sibling: r,
            ancestors: self.mutation_ancestors(parent),
            tag: None,
            attribute_name: None,
            old_value: None,
        });
    }

    /// Set an attribute and keep the derived fast-path fields (`id_attr`,
    /// `classes`, `inline_style`, `id_index`) in sync.
    pub fn set_attr(&mut self, id: NodeId, name: Atom, value: String) {
        let key = self.atom(name).to_string();
        let old = self.attr(id, name).map(str::to_string);
        let exists = self.node(id).is_some();
        if let Some(n) = self.nodes.get_mut(id.0 as usize) {
            match n.attrs.iter_mut().find(|(k, _)| *k == name) {
                Some(slot) => slot.1 = value.clone(),
                None => n.attrs.push((name, value.clone())),
            }
        }
        match key.as_str() {
            "id" => {
                let a = self.intern(&value);
                self.id_index.insert(a, id);
                if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                    n.id_attr = Some(a);
                }
            }
            "class" => {
                let mut cls = Vec::new();
                for c in value.split_ascii_whitespace() {
                    let a = self.intern(c);
                    cls.push(a);
                }
                if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                    n.classes = cls;
                }
            }
            "style" => {
                if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                    n.inline_style = Some(value);
                }
            }
            _ => {}
        }
        if exists {
            self.record_mutation(Mutation {
                kind: MutationKind::Attributes,
                target: id,
                added_nodes: Vec::new(),
                removed_nodes: Vec::new(),
                previous_sibling: NULL,
                next_sibling: NULL,
                ancestors: self.mutation_ancestors(id),
                tag: None,
                attribute_name: Some(name),
                old_value: old,
            });
        }
    }

    /// Take an attribute away, keeping the same derived fast-path fields [`Document::set_attr`] keeps.
    ///
    /// The flag attributes — `checked`, `disabled`, `selected` — mean *present*, so taking one away is
    /// the only way to say the opposite of it, and a `remove` that left the pair of `id_attr` and
    /// `id_index` behind would have `getElementById` answer for an element that no longer has an `id`.
    pub fn remove_attr(&mut self, id: NodeId, name: Atom) {
        let key = self.atom(name).to_string();
        let old = self.attr(id, name).map(str::to_string);
        let kept_id = if let Some(n) = self.nodes.get_mut(id.0 as usize) {
            n.attrs.retain(|(k, _)| *k != name);
            n.id_attr
        } else {
            return;
        };
        match key.as_str() {
            "id" => {
                if let Some(old) = kept_id {
                    // Only this element's own entry: a document that wrote the same `id` twice has the index
                    // standing for whichever was set last, and taking that away would be a removal nobody
                    // asked for.
                    if self.id_index.get(&old) == Some(&id) {
                        self.id_index.remove(&old);
                    }
                }
                if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                    n.id_attr = None;
                }
            }
            "class" => {
                if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                    n.classes.clear();
                }
            }
            "style" => {
                if let Some(n) = self.nodes.get_mut(id.0 as usize) {
                    n.inline_style = None;
                }
            }
            _ => {}
        }
        if old.is_some() {
            self.record_mutation(Mutation {
                kind: MutationKind::Attributes,
                target: id,
                added_nodes: Vec::new(),
                removed_nodes: Vec::new(),
                previous_sibling: NULL,
                next_sibling: NULL,
                ancestors: self.mutation_ancestors(id),
                tag: None,
                attribute_name: Some(name),
                old_value: old,
            });
        }
    }

    #[inline]
    pub fn attr(&self, id: NodeId, name: Atom) -> Option<&str> {
        let n = self.node(id)?;
        n.attrs
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }

    #[inline]
    pub fn has_attr(&self, id: NodeId, name: Atom) -> bool {
        self.node(id)
            .is_some_and(|n| n.attrs.iter().any(|(k, _)| *k == name))
    }

    /// Direct children of `id`, in document order.
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cur = match self.node(id) {
            Some(n) => n.first,
            None => return out,
        };
        while !cur.is_null() {
            out.push(cur);
            cur = self.nodes[cur.0 as usize].next;
        }
        out
    }

    /// The image address a replaced element paints, if it has one.
    ///
    /// HTML images use `src`. An inline SVG icon uses the first `<use>` below it;
    /// its `href` names the SVG resource and, optionally, the symbol fragment.
    /// Keeping this read beside the DOM means extraction and layout cannot
    /// disagree about which resource a replaced box asked for.
    pub fn replaced_image_source(&self, id: NodeId) -> Option<String> {
        let tag = self.tag_of(id).map(|atom| self.atom(atom))?;
        let attribute = |name: &str| {
            self.node(id)?
                .attrs
                .iter()
                .find(|(atom, _)| self.atom(*atom).eq_ignore_ascii_case(name))
                .map(|(_, value)| value.clone())
        };
        if tag == "img" {
            return attribute("src");
        }
        if tag != "svg" {
            return None;
        }
        for descendant in self.descendants(id) {
            if descendant == id
                || self
                    .tag_of(descendant)
                    .is_none_or(|atom| self.atom(atom) != "use")
            {
                continue;
            }
            let node = self.node(descendant)?;
            for (atom, value) in &node.attrs {
                let name = self.atom(*atom);
                if name.eq_ignore_ascii_case("href") || name.eq_ignore_ascii_case("xlink:href") {
                    return Some(value.clone());
                }
            }
        }
        None
    }

    /// Pre-order walk of every node at or below `root`.
    pub fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            out.push(id);
            if let Some(n) = self.node(id) {
                let mut c = n.last;
                while !c.is_null() {
                    stack.push(c);
                    c = self.nodes[c.0 as usize].prev;
                }
            }
        }
        out
    }

    /// Ancestor chain of `id`, parent first, document node last.
    pub fn ancestors(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cur = self.node(id).map(|n| n.parent).unwrap_or(NULL);
        while !cur.is_null() {
            out.push(cur);
            cur = self.nodes[cur.0 as usize].parent;
        }
        out
    }

    /// Concatenated text of a subtree (`textContent`).
    pub fn text_content(&self, id: NodeId) -> String {
        let mut s = String::new();
        for d in self.descendants(id) {
            if let Some(n) = self.node(d) {
                if n.kind == NodeKind::Text {
                    s.push_str(&n.data);
                }
            }
        }
        s
    }

    pub fn element_by_id(&self, key: Atom) -> Option<NodeId> {
        self.id_index.get(&key).copied()
    }

    #[inline]
    pub fn has_class(&self, id: NodeId, class: Atom) -> bool {
        self.node(id).is_some_and(|n| n.classes.contains(&class))
    }

    /// Index among element siblings (for `:nth-child`).
    pub fn element_index(&self, id: NodeId) -> usize {
        let Some(n) = self.node(id) else { return 0 };
        let mut idx = 0;
        let mut cur = n.prev;
        while !cur.is_null() {
            if self.nodes[cur.0 as usize].kind == NodeKind::Element {
                idx += 1;
            }
            cur = self.nodes[cur.0 as usize].prev;
        }
        idx
    }

    /// Count of element siblings after `id` (for `:last-child`).
    pub fn elements_after(&self, id: NodeId) -> usize {
        let Some(n) = self.node(id) else { return 0 };
        let mut idx = 0;
        let mut cur = n.next;
        while !cur.is_null() {
            if self.nodes[cur.0 as usize].kind == NodeKind::Element {
                idx += 1;
            }
            cur = self.nodes[cur.0 as usize].next;
        }
        idx
    }

    /// Live node count — feeds `EngineStats::dom_nodes`.
    pub fn live_nodes(&self) -> usize {
        self.nodes.len()
    }

    /// The `<html>` element: first element child of the document node.
    pub fn html_root(&self) -> Option<NodeId> {
        self.children(NodeId::ROOT)
            .into_iter()
            .find(|id| self.node(*id).is_some_and(|n| n.kind == NodeKind::Element))
    }

    /// Deepest sane `id` used by `frits-js`' `getElementById`.
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_links_stay_consistent() {
        let mut d = Document::new();
        let html = d.intern("html");
        let body = d.intern("body");
        let h = d.create_element(html);
        let b = d.create_element(body);
        let t = d.create_text("hi".into());
        d.append(NodeId::ROOT, h);
        d.append(h, b);
        d.append(b, t);
        assert_eq!(d.children(NodeId::ROOT), vec![h]);
        assert_eq!(d.children(h), vec![b]);
        assert_eq!(d.text_content(b), "hi");
        assert_eq!(d.node(t).unwrap().parent, b);
        assert_eq!(d.descendants(h).len(), 3);
    }

    #[test]
    fn append_reparent_and_insert_before() {
        let mut d = Document::new();
        let p = d.intern("p");
        let a = d.create_element(p);
        let b = d.create_element(p);
        let c = d.create_element(p);
        d.append(NodeId::ROOT, a);
        d.append(NodeId::ROOT, b);
        d.insert_before(NodeId::ROOT, c, Some(b));
        assert_eq!(d.children(NodeId::ROOT), vec![a, c, b]);
        d.append(NodeId::ROOT, a);
        assert_eq!(d.children(NodeId::ROOT), vec![c, b, a]);
        assert_eq!(d.element_index(a), 2);
        assert_eq!(d.elements_after(a), 0);
    }

    #[test]
    fn attributes_index_id_and_classes() {
        let mut d = Document::new();
        let div = d.intern("div");
        let id = d.intern("id");
        let class = d.intern("class");
        let e = d.create_element(div);
        d.set_attr(e, id, "main".into());
        d.set_attr(e, class, " a  b ".into());
        let key = d.intern("main");
        let cls = d.intern("b");
        assert_eq!(d.element_by_id(key), Some(e));
        assert!(d.has_class(e, cls));
        assert_eq!(d.attr(e, class), Some(" a  b "));
        assert_eq!(d.live_nodes(), 2);
    }

    /// Taking an attribute away is the only way to say the opposite of a flag — `checked` means *present* —
    /// and it undoes the derived fields a setting keeps in step: an element left with no `id` is not the
    /// one `getElementById` answers with, and one left with no `class` wears no classes.
    #[test]
    fn removing_an_attribute_undoes_what_setting_it_did() {
        let mut d = Document::new();
        let div = d.intern("div");
        let id = d.intern("id");
        let class = d.intern("class");
        let style = d.intern("style");
        let checked = d.intern("checked");
        let e = d.create_element(div);
        d.set_attr(e, id, "main".into());
        d.set_attr(e, class, "a b".into());
        d.set_attr(e, style, "color: red".into());
        d.set_attr(e, checked, String::new());
        assert!(d.has_attr(e, checked), "a flag is present, empty and all");
        let key = d.intern("main");
        assert_eq!(d.element_by_id(key), Some(e));

        d.remove_attr(e, checked);
        assert!(
            !d.has_attr(e, checked),
            "and taking it away is the only way to say it is not there"
        );
        d.remove_attr(e, style);
        assert_eq!(
            d.node(e).unwrap().inline_style,
            None,
            "an inline style goes with its attribute"
        );
        d.remove_attr(e, class);
        assert!(
            d.node(e).unwrap().classes.is_empty(),
            "and so do the classes it was split out of"
        );
        d.remove_attr(e, id);
        assert_eq!(d.node(e).unwrap().id_attr, None);
        assert_eq!(
            d.element_by_id(key),
            None,
            "and the index lets go of an element with no `id` now"
        );
    }

    #[test]
    fn mutation_log_is_opt_in_and_describes_actual_changes() {
        let mut d = Document::new();
        let div = d.intern("div");
        let class = d.intern("class");
        let parent = d.create_element(div);
        let child = d.create_element(div);
        let text = d.create_text("before".into());
        d.append(parent, child);
        d.append(child, text);
        d.set_mutation_logging(true);

        d.append(parent, text);
        d.set_attr(child, class, "first".into());
        d.set_data(text, "after".into());
        d.detach(child);

        let records = d.take_mutations();
        assert_eq!(records.len(), 5);
        assert_eq!(records[0].kind, MutationKind::ChildList);
        assert_eq!(records[0].target, child);
        assert_eq!(records[0].removed_nodes, vec![text]);
        assert_eq!(records[1].kind, MutationKind::ChildList);
        assert_eq!(records[1].target, parent);
        assert_eq!(records[1].added_nodes, vec![text]);
        assert_eq!(records[2].kind, MutationKind::Attributes);
        assert_eq!(records[2].attribute_name, Some(class));
        assert_eq!(records[2].old_value, None);
        assert_eq!(records[3].kind, MutationKind::CharacterData);
        assert_eq!(records[3].target, text);
        assert_eq!(records[3].old_value.as_deref(), Some("before"));
        assert_eq!(records[4].kind, MutationKind::ChildList);
        assert_eq!(records[4].removed_nodes, vec![child]);
        assert!(!d.has_mutations());

        d.set_mutation_logging(false);
        d.set_attr(child, class, "ignored".into());
        assert!(d.take_mutations().is_empty());
    }
}
