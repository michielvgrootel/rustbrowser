//! Tree construction: tokens in, a DOM out.
//!
//! This is the part of HTML that earns the parser its reputation. Pages are not
//! well-formed XML, so the spec prescribes what to do with every mistake, and
//! the answers are what make two browsers agree: `<p>` closes itself when
//! another block starts, `<td>` outside a table is dropped, `<b>` straddling a
//! `<p>` boundary is *cloned* on both sides (the adoption agency), and the
//! elements that were never opened — `html`, `head`, `body` — are conjured.
//!
//! The insertion modes here are the ones real documents exercise:
//! `initial → before html → before head → in head → after head → in body`,
//! plus the table, select and frameset subtrees. Foreign content (`<svg>`,
//! `<math>`) is parsed as foreign so `<path/>` really is self-closing.
//!
//! Not implemented, and loudly so: the frameset and plaintext insertion modes are
//! minimal, and the `<script>` escaping states inside a raw body (a `<!--` that
//! hides a `</script>`) are not tracked. `<template>` keeps its markup to itself —
//! the content is parsed and stays inside the element — but there is no separate
//! template document for a script to reach into.

use crate::tokenizer::{Attribute, Doctype, Token, Tokenizer};
use frits_core::dom::{Document, NodeId, NodeKind, Quirks};
use frits_core::Atom;

/// Malformed markup the parser recovered from, in source order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Byte offset in the source.
    pub offset: usize,
    /// Short machine-readable code, e.g. `"unexpected-end-tag"`.
    pub msg: &'static str,
}

impl ParseError {
    /// 1-based line and column, for the console panel and for test output.
    pub fn line_col(&self, src: &str) -> (usize, usize) {
        let bytes = &src.as_bytes()[..self.offset.min(src.len())];
        let line = 1 + bytes.iter().filter(|&&b| b == b'\n').count();
        let col = 1 + bytes.len() - bytes.iter().rposition(|&b| b == b'\n').map_or(0, |p| p + 1);
        (line, col)
    }
}

/// Knobs for embedding the parser in an engine.
#[derive(Clone, Debug, Default)]
pub struct ParseOptions {
    /// Override the doctype sniff (tests, and `document.implementation` modes).
    pub quirks: Option<Quirks>,
    /// Refuse to build more than this many nodes; `None` is unbounded. A guard
    /// against pathological input, not a feature.
    pub max_nodes: Option<usize>,
}

/// What a parse produced.
#[derive(Debug)]
pub struct ParseResult {
    pub doc: Document,
    /// Everything the tokenizer and tree builder complained about.
    pub errors: Vec<ParseError>,
}

impl ParseResult {
    /// The `<html>` element (the document's first element child).
    pub fn html(&self) -> Option<NodeId> {
        self.doc.html_root()
    }

    /// The `<body>`, which is where the interesting part of a page starts.
    pub fn body(&self) -> Option<NodeId> {
        let html = self.html()?;
        self.doc
            .children(html)
            .into_iter()
            .find(|id| self.is_body(*id))
    }

    fn is_body(&self, id: NodeId) -> bool {
        self.doc
            .tag_of(id)
            .is_some_and(|a| self.doc.atom(a) == "body")
    }
}

/// Parse a decoded document.
pub fn parse(src: &str) -> ParseResult {
    Parser::new(src).run()
}

/// Parse with engine-supplied options.
pub fn parse_with(src: &str, opt: ParseOptions) -> ParseResult {
    Parser::with_options(src, opt).run()
}

/// The insertion mode — the state machine's state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    AfterHead,
    InBody,
    /// Inside a `<script>`/`<style>`/`<title>` body: everything is text.
    Text,
    InTable,
    InTableText,
    InRow,
    InTableBody,
    InCell,
    /// Inside a `<template>`: its markup is parsed like the body's, but stays put.
    InTemplate,
    InSelect,
    InSelectInTable,
    // The spec has no "before frameset" mode: a `<frameset>` after `</head>`
    // arrives through the body, and `frameset_start` detaches the body it
    // conjured because it holds nothing but whitespace.
    InFrameset,
    AfterFrameset,
    AfterBody,
    AfterAfterBody,
}

/// The "list of active formatting elements", with its `0` markers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Afe {
    Marker,
    El(NodeId),
}

/// Elements `<b>`, `<i>` and friends: the ones the adoption agency clones.
const FORMATTING: &[&str] = &[
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u",
];

/// Elements that cannot have children and never go on the open stack. Shared
/// with the serializer, which must not invent an end tag for them.
pub(crate) const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input",
    "keygen", "link", "meta", "param", "source", "track", "wbr",
];

/// Blocks that end an open `<p>` implicitly.
const CLOSES_P: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "search",
    "section",
    "summary",
    "ul",
];

/// Elements the spec calls "special" — the adoption agency's furthest-block
/// hunt stops at these.
const SPECIAL: &[&str] = &[
    "address",
    "applet",
    "area",
    "article",
    "aside",
    "base",
    "basefont",
    "bgsound",
    "blockquote",
    "body",
    "br",
    "button",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dir",
    "div",
    "dl",
    "dt",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "iframe",
    "img",
    "input",
    "li",
    "link",
    "listing",
    "main",
    "marquee",
    "menu",
    "meta",
    "nav",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "ol",
    "p",
    "param",
    "plaintext",
    "pre",
    "script",
    "search",
    "section",
    "select",
    "source",
    "style",
    "summary",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
    "wbr",
    "xmp",
];

/// The elements that may stay standing when a table's own tags clear the stack:
/// "clear the stack back to a table context" and its two cousins. A `<colgroup>`
/// is *not* part of the table context — `<table><colgroup><tr>` closes it — while
/// a row or cell is exactly where the next-row and next-cell rules stop. A
/// `<template>` is a context of its own: `<template><tr>` builds its rows inside
/// the template instead of clearing the template away.
const TABLE_CONTEXT: &[&str] = &["html", "table", "template"];
const TABLE_BODY_CONTEXT: &[&str] = &["html", "table", "tbody", "tfoot", "thead", "template"];
const TABLE_ROW_CONTEXT: &[&str] = &["html", "tr", "tbody", "tfoot", "thead", "table", "template"];

/// HTML elements that end foreign content.
const FOREIGN_INTEGRATION: &[&str] = &["title", "desc", "foreignobject"];

/// HTML start tags that end foreign content: in the foreign-content insertion
/// mode these pop the subtree they landed in before being inserted as HTML,
/// which is what keeps a `<div>` after an icon out of the icon.
const FOREIGN_BREAKOUT: &[&str] = &[
    "b",
    "big",
    "blockquote",
    "body",
    "br",
    "center",
    "code",
    "dd",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "hr",
    "i",
    "img",
    "li",
    "listing",
    "menu",
    "meta",
    "nobr",
    "ol",
    "p",
    "pre",
    "ruby",
    "s",
    "small",
    "span",
    "strong",
    "strike",
    "sub",
    "sup",
    "table",
    "tt",
    "u",
    "ul",
    "var",
];

/// The tree builder. Owns the tokenizer, the document and the state that makes
/// mis-nested markup come out the way a browser's does.
pub struct Parser<'a> {
    tok: Tokenizer<'a>,
    doc: Document,
    mode: Mode,
    /// Where to go back to when a raw-text element (`<title>`, `<style>`) ends.
    prev_mode: Mode,
    /// Open elements, outermost first; the last is the current node.
    open: Vec<NodeId>,
    /// The active formatting elements, markers included.
    afe: Vec<Afe>,
    quirks: Quirks,
    /// Set by `ParseOptions::quirks`; a forced mode ignores the doctype.
    forced_quirks: bool,
    /// A `<frameset>` may still replace the body until something is inserted.
    frameset_ok: bool,
    /// The open `<form>`, which the spec keeps a pointer to.
    form: Option<NodeId>,
    /// Depth of the `<svg>`/`<math>` subtrees we are inside.
    foreign: usize,
    /// Characters seen inside a table that have not been placed yet.
    table_text: String,
    /// Set while a token that the table cannot hold is inserted: it lands in
    /// front of the table instead of inside it.
    foster: bool,
    errors: Vec<ParseError>,
    max_nodes: Option<usize>,
}

impl<'a> Parser<'a> {
    pub fn new(src: &'a str) -> Parser<'a> {
        Parser::with_options(src, ParseOptions::default())
    }

    pub fn with_options(src: &'a str, opt: ParseOptions) -> Parser<'a> {
        let forced = opt.quirks.is_some();
        Parser {
            tok: Tokenizer::new(src),
            doc: Document::new(),
            mode: Mode::Initial,
            prev_mode: Mode::InBody,
            open: Vec::with_capacity(64),
            afe: Vec::with_capacity(16),
            // Until a doctype says otherwise the document is in quirks: that is
            // what the "no doctype" rule leaves us with.
            quirks: opt.quirks.unwrap_or(Quirks::QuirksMode),
            forced_quirks: forced,
            frameset_ok: true,
            form: None,
            foreign: 0,
            table_text: String::new(),
            foster: false,
            errors: Vec::new(),
            max_nodes: opt.max_nodes,
        }
    }

    /// Consume every token and hand back the document.
    pub fn run(mut self) -> ParseResult {
        loop {
            let tok = self.tok.next();
            let last = matches!(tok, Token::Eof);
            self.process(tok);
            if last {
                break;
            }
            if self.max_nodes.is_some_and(|m| self.doc.live_nodes() > m) {
                self.error(self.tok.position(), "node-budget-exceeded");
                break;
            }
        }
        self.doc.quirks = self.quirks;
        let mut errors = self.errors;
        errors.extend(
            self.tok
                .errors()
                .iter()
                .map(|(off, msg)| ParseError { offset: *off, msg }),
        );
        errors.sort_by_key(|e| e.offset);
        ParseResult {
            doc: self.doc,
            errors,
        }
    }

    fn error(&mut self, offset: usize, msg: &'static str) {
        if self.errors.len() < 256 {
            self.errors.push(ParseError { offset, msg });
        }
    }

    fn process(&mut self, tok: Token) {
        match tok {
            Token::Text(t) => self.on_text(&t),
            Token::Comment(t) => {
                self.flush_table_text();
                self.on_comment(&t);
            }
            Token::Doctype(d) => self.on_doctype(&d),
            Token::StartTag {
                name,
                attrs,
                self_closing,
            } => {
                self.flush_table_text();
                self.on_start(&name, &attrs, self_closing);
            }
            Token::EndTag { name } => {
                self.flush_table_text();
                self.on_end(&name);
            }
            Token::Eof => {
                // The end of the input is a token like any other, so characters
                // held back in a table are placed before we stop: `<table><tr>a`
                // ends with the `a` in front of the table, not lost.
                self.flush_table_text();
                self.on_eof();
            }
        }
    }

    // ---- the tree ------------------------------------------------------

    /// The innermost open element.
    #[inline]
    fn current(&self) -> NodeId {
        self.open.last().copied().unwrap_or(NodeId::ROOT)
    }

    #[inline]
    fn tag_is(&self, id: NodeId, name: &str) -> bool {
        self.doc
            .tag_of(id)
            .is_some_and(|a| self.doc.atom(a) == name)
    }

    #[inline]
    fn current_is(&self, name: &str) -> bool {
        self.tag_is(self.current(), name)
    }

    /// True when `name` is open somewhere in the stack.
    fn is_open(&self, name: &str) -> bool {
        self.open.iter().any(|id| self.tag_is(*id, name))
    }

    fn is_special(&self, id: NodeId) -> bool {
        if self.in_foreign() {
            return true;
        }
        self.doc
            .tag_of(id)
            .is_some_and(|a| SPECIAL.contains(&self.doc.atom(a)))
    }

    #[inline]
    fn in_foreign(&self) -> bool {
        self.foreign > 0
    }

    /// Append `text` to the current node, coalescing with the text node before
    /// it the way a live DOM does.
    fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.append_text_to(self.current(), text);
    }

    fn append_text_to(&mut self, parent: NodeId, text: &str) {
        use frits_core::dom::NULL;
        let last = self.doc.node(parent).map(|n| n.last).unwrap_or(NULL);
        if !last.is_null()
            && self
                .doc
                .node(last)
                .is_some_and(|n| n.kind == NodeKind::Text)
        {
            let data = self
                .doc
                .node(last)
                .map(|n| n.data.clone())
                .unwrap_or_default()
                + text;
            self.doc.set_data(last, data);
            return;
        }
        let t = self.doc.create_text(text.to_string());
        self.doc.append(parent, t);
    }

    /// The place a foster-parented node belongs: just before the innermost open
    /// table, inside that table's parent. Everything a table cannot hold — text
    /// between `<table>` and `<tr>`, a stray `<b>`, a `<div>` — ends up there,
    /// and *before* the table rather than after it.
    fn foster_place(&self) -> Option<(NodeId, NodeId)> {
        let table = self
            .open
            .iter()
            .rev()
            .find(|id| self.tag_is(**id, "table"))
            .copied()?;
        let parent = self.doc.node(table)?.parent;
        if parent.is_null() {
            return None;
        }
        Some((parent, table))
    }

    /// Put an already created node at the foster position, reporting whether
    /// there was one. Only while foster parenting is on — turned on by a token
    /// the table cannot hold, or by the flush of the text held inside one.
    fn insert_foster(&mut self, id: NodeId) -> bool {
        if !self.foster {
            return false;
        }
        let Some((parent, before)) = self.foster_place() else {
            return false;
        };
        self.doc.insert_before(parent, id, Some(before));
        true
    }

    /// Text that a table cannot hold. While the table grid itself is the current
    /// node it goes in front of the table, joining the text node already there —
    /// `<table>a<tr><td>b</table>c` puts the word outside the grid, never inside
    /// a cell. If a formatting element has already been reconstructed out there,
    /// the text belongs in it.
    fn foster_text(&mut self, text: &str) {
        use frits_core::dom::NULL;
        if text.is_empty() {
            return;
        }
        let grid = ["table", "tbody", "tfoot", "thead", "tr"];
        let Some((parent, before)) = self.foster_place() else {
            self.insert_text(text);
            return;
        };
        if !grid.iter().any(|t| self.current_is(t)) {
            self.insert_text(text);
            return;
        }
        let prev = self.doc.node(before).map(|n| n.prev).unwrap_or(NULL);
        if !prev.is_null()
            && self
                .doc
                .node(prev)
                .is_some_and(|n| n.kind == NodeKind::Text)
        {
            let data = self
                .doc
                .node(prev)
                .map(|n| n.data.clone())
                .unwrap_or_default()
                + text;
            self.doc.set_data(prev, data);
            return;
        }
        let t = self.doc.create_text(text.to_string());
        self.doc.insert_before(parent, t, Some(before));
    }

    /// Create an element, put it in the tree and return it (not pushed).
    fn create_element(&mut self, tag: &str, attrs: &[Attribute]) -> NodeId {
        let name = self.doc.intern(tag);
        let id = self.doc.create_element(name);
        for a in attrs {
            let aname = self.doc.intern(&a.name);
            self.doc.set_attr(id, aname, a.value.clone());
        }
        id
    }

    /// Insert an element into the current node and push it open. With foster
    /// parenting on — a tag a table cannot hold — it goes in front of the table
    /// instead, and stays open just the same.
    fn insert_element(&mut self, tag: &str, attrs: &[Attribute]) -> NodeId {
        let id = self.create_element(tag, attrs);
        if !self.insert_foster(id) {
            let parent = self.current();
            self.doc.append(parent, id);
        }
        self.push(id, tag);
        id
    }

    /// Insert a void element: in the tree, never on the stack.
    fn insert_void(&mut self, tag: &str, attrs: &[Attribute]) -> NodeId {
        let id = self.create_element(tag, attrs);
        if !self.insert_foster(id) {
            let parent = self.current();
            self.doc.append(parent, id);
        }
        id
    }

    /// Insert an element as a child of `parent` without touching the stack.
    fn insert_into(&mut self, parent: NodeId, tag: &str, attrs: &[Attribute]) -> NodeId {
        let id = self.create_element(tag, attrs);
        self.doc.append(parent, id);
        id
    }

    /// A copy of an element with the same name and attributes but no children,
    /// not attached to anything yet. The adoption agency builds its replacement
    /// elements this way.
    fn clone_detached(&mut self, src: NodeId) -> NodeId {
        let tag = self
            .doc
            .tag_of(src)
            .map(|a| self.doc.atom(a).to_string())
            .unwrap_or_default();
        let attrs: Vec<(Atom, String)> = self
            .doc
            .node(src)
            .map(|n| n.attrs.clone())
            .unwrap_or_default();
        let id = self.create_element(&tag, &[]);
        for (aname, value) in attrs {
            self.doc.set_attr(id, aname, value);
        }
        id
    }

    /// Push an element onto the stack of open elements.
    fn push(&mut self, id: NodeId, tag: &str) {
        self.open.push(id);
        if tag == "svg" || tag == "math" {
            self.foreign += 1;
        } else if self.in_foreign() && FOREIGN_INTEGRATION.contains(&tag) {
            // `<foreignObject>` holds HTML again.
            self.foreign -= 1;
        }
    }

    /// Pop one element off the stack. This deliberately does *not* touch the
    /// active formatting elements: a `<b>` closed by an implied `</p>` has to
    /// stay in that list, which is what makes `<p><b>one<p>two` bold twice.
    fn pop(&mut self) {
        let Some(id) = self.open.pop() else { return };
        if self.tag_is(id, "svg") || self.tag_is(id, "math") {
            self.foreign = self.foreign.saturating_sub(1);
        } else if self.in_foreign()
            && self
                .doc
                .tag_of(id)
                .is_some_and(|a| FOREIGN_INTEGRATION.contains(&self.doc.atom(a)))
        {
            self.foreign += 1;
        }
    }

    /// Pop until an element with one of these tags has been popped. Does nothing
    /// when none of them is open — the bulk pops in the spec assume the element
    /// is still there, and an earlier step may already have closed it.
    fn pop_until_popped(&mut self, tags: &[&str]) {
        if !self
            .open
            .iter()
            .any(|id| tags.iter().any(|t| self.tag_is(*id, t)))
        {
            return;
        }
        while let Some(id) = self.open.last().copied() {
            self.pop();
            if tags.iter().any(|t| self.tag_is(id, t)) {
                break;
            }
        }
    }

    /// Pop until one of these tags is current, leaving it open.
    fn pop_until(&mut self, tags: &[&str]) {
        while self.open.len() > 1 && !tags.iter().any(|t| self.current_is(t)) {
            self.pop();
        }
    }

    /// The "any other end tag" walk: close the nearest element of this name, but
    /// give up at a scope boundary. That is what makes `</b>` inside a table cell
    /// a no-op — the `<td>` in the way ends the search — while `</div>` in front
    /// of an open `<div>` closes everything piled on top of it.
    fn any_other_end_tag(&mut self, name: &str) {
        let offset = self.tok.position();
        let mut i = self.open.len();
        while i > 0 {
            i -= 1;
            let node = self.open[i];
            if self.tag_is(node, name) {
                self.error(offset, "implied-end-tag");
                self.generate_implied_end_tags(Some(name));
                while self.open.len() > i + 1 {
                    self.pop();
                }
                self.pop();
                return;
            }
            if self.is_html_boundary(node, Scope::Regular) {
                break;
            }
        }
        self.error(offset, "end-tag-without-start");
    }

    fn html(&self) -> NodeId {
        self.open.first().copied().unwrap_or(NodeId::ROOT)
    }

    fn find_child(&self, parent: NodeId, tag: &str) -> Option<NodeId> {
        self.doc
            .children(parent)
            .into_iter()
            .find(|id| self.tag_is(*id, tag))
    }

    // ---- scope ---------------------------------------------------------

    /// Whether `id` stops a search for an ancestor of a given scope.
    fn is_boundary(&self, id: NodeId, scope: Scope) -> bool {
        self.is_html_boundary(id, scope)
            || (self.in_foreign()
                && self
                    .doc
                    .tag_of(id)
                    .is_some_and(|a| !FOREIGN_INTEGRATION.contains(&self.doc.atom(a))))
    }

    /// The scope list alone, without the foreign clause. End tags need this one:
    /// inside a foreign subtree they must walk through it to reach the element
    /// they close, and `</svg>` under an open `<path>` is the everyday case —
    /// treating the foreign nodes as barriers there leaves the icon open and
    /// buries everything after it inside.
    fn is_html_boundary(&self, id: NodeId, scope: Scope) -> bool {
        let list: &[&str] = match scope {
            Scope::Regular => REGULAR_SCOPE,
            Scope::ListItem => LIST_ITEM_SCOPE,
            Scope::Button => BUTTON_SCOPE,
            Scope::Table => TABLE_SCOPE,
        };
        self.doc
            .tag_of(id)
            .is_some_and(|a| list.contains(&self.doc.atom(a)))
    }

    fn has_in_scope(&self, tag: &str, scope: Scope) -> bool {
        for &id in self.open.iter().rev() {
            if self.tag_is(id, tag) {
                return true;
            }
            if self.is_boundary(id, scope) {
                return false;
            }
        }
        false
    }

    /// The innermost element with one of these tags, if none of them is behind
    /// a scope boundary (headings and `<ruby>` annotations use this).
    fn innermost_in_scope(&self, tags: &[&str], scope: Scope) -> Option<NodeId> {
        for &id in self.open.iter().rev() {
            if tags.iter().any(|t| self.tag_is(id, t)) {
                return Some(id);
            }
            if self.is_boundary(id, scope) {
                return None;
            }
        }
        None
    }

    /// Is this specific node still reachable (the adoption agency asks before
    /// adopting)?
    fn node_in_scope(&self, needle: NodeId, scope: Scope) -> bool {
        for &id in self.open.iter().rev() {
            if id == needle {
                return true;
            }
            if self.is_boundary(id, scope) {
                return false;
            }
        }
        false
    }

    // ---- active formatting elements ------------------------------------

    fn afe_marker(&mut self) {
        self.afe.push(Afe::Marker);
    }

    fn afe_push(&mut self, id: NodeId, tag: &str) {
        self.afe.push(Afe::El(id));
        // The "Noah's Ark" clause: nine identical `<font>` tags in a row is a
        // 1998 idiom, and the spec keeps the list bounded at three.
        let start = self
            .afe
            .iter()
            .rposition(|e| matches!(e, Afe::Marker))
            .map_or(0, |i| i + 1);
        let same: Vec<usize> = (start..self.afe.len())
            .filter(|&i| self.afe[i] == Afe::El(id) || self.afe_tag(self.afe[i]) == Some(tag))
            .collect();
        if same.len() > 3 {
            self.afe.remove(same[0]);
        }
    }

    fn afe_tag(&self, entry: Afe) -> Option<&str> {
        match entry {
            Afe::Marker => None,
            Afe::El(id) => self.doc.tag_of(id).map(|a| self.doc.atom(a)),
        }
    }

    fn afe_index_of(&self, id: NodeId) -> Option<usize> {
        self.afe.iter().rposition(|e| *e == Afe::El(id))
    }

    /// The last entry after the final marker that is this tag — the formatting
    /// element the adoption agency will clone. End tags carry no attributes, so
    /// every entry with the name matches, which is what the spec wants.
    fn afe_match(&self, tag: &str) -> Option<usize> {
        let start = self
            .afe
            .iter()
            .rposition(|e| matches!(e, Afe::Marker))
            .map_or(0, |i| i + 1);
        (start..self.afe.len())
            .rev()
            .find(|&i| self.afe_tag(self.afe[i]) == Some(tag))
    }

    fn afe_remove_at(&mut self, idx: usize) {
        if idx < self.afe.len() {
            self.afe.remove(idx);
        }
    }

    /// Drop everything after the last `<b>`-ish marker and the marker itself.
    fn afe_clear_to_marker(&mut self) {
        loop {
            match self.afe.pop() {
                None => break,
                Some(Afe::Marker) => break,
                Some(_) => {}
            }
        }
    }

    /// `<p><b>bold<p>still bold` — the second paragraph is bold because the
    /// formatting elements are re-opened around whatever comes next.
    fn reconstruct(&mut self) {
        if self.afe.is_empty() || matches!(self.afe.last(), Some(Afe::Marker)) {
            return;
        }
        // Walk back to the last entry that is still on the stack of open
        // elements (or a marker). Everything after it has been closed
        // implicitly and has to be recreated; an entry that is still open stops
        // the walk, because cloning it would double the element.
        let mut start = 0;
        let mut i = self.afe.len();
        while i > 0 {
            i -= 1;
            match self.afe[i] {
                Afe::Marker => {
                    start = i + 1;
                    break;
                }
                Afe::El(id) if self.open.contains(&id) => {
                    start = i + 1;
                    break;
                }
                Afe::El(_) => {}
            }
        }
        if start >= self.afe.len() {
            // The last entry is still open: nothing was lost.
            return;
        }
        let mut i = start;
        while let Some(Afe::El(old)) = self.afe.get(i).copied() {
            let tag = self.afe_tag(Afe::El(old)).unwrap_or("").to_string();
            self.afe.remove(i);
            // A formatting element that was foster-parented out of a table is
            // rebuilt in front of that table, not inside it.
            let fresh = self.clone_detached(old);
            if !self.insert_foster(fresh) {
                let parent = self.current();
                self.doc.append(parent, fresh);
            }
            self.afe.insert(i, Afe::El(fresh));
            self.push(fresh, &tag);
            if i + 1 >= self.afe.len() {
                break;
            }
            i += 1;
        }
    }

    /// Close the open `<p>`, `<li>`, `<dd>`, `<option>` … that a new block
    /// implies, except the tag named in `except`.
    fn generate_implied_end_tags(&mut self, except: Option<&str>) {
        const IMPLIED: &[&str] = &[
            "dd", "dt", "li", "optgroup", "option", "p", "rb", "rtc", "rp", "rt",
        ];
        loop {
            let cur = self.current();
            let tag = self.doc.tag_of(cur).map(|a| self.doc.atom(a).to_string());
            let Some(t) = tag else { break };
            if !IMPLIED.contains(&t.as_str()) || except == Some(t.as_str()) {
                break;
            }
            self.pop();
        }
    }

    /// The adoption agency: what runs when a formatting element is closed
    /// without having been opened properly. `<em>a<b>c</em>d</b>` is the case it
    /// exists for — the `<b>` is *cloned* so the emphasis ends at `</em>` and
    /// the bold ends at `</b>`, with the text redistributed to match.
    fn adoption_agency(&mut self, name: &str) {
        let offset = self.tok.position();
        if !self.is_open(name) {
            self.error(offset, "unexpected-end-tag");
            return;
        }
        if self.current_is(name) {
            // Nothing is mis-nested: the element simply ends, and stops being an
            // active formatting element at the same time.
            if let Some(i) = self.afe_match(name) {
                self.afe_remove_at(i);
            }
            self.pop();
            return;
        }
        let Some(fe_afe) = self.afe_match(name) else {
            // No formatting element to adopt after the last marker — the marker is
            // what a table cell puts in the list, so in
            // `<b>1<table><tr><td>2</b>3</table>` the `<b>` sits behind it and the
            // end tag falls back to the ordinary end-tag walk, which stops at the
            // `<td>`. The token is ignored and the cell keeps the text that comes
            // after it.
            self.error(offset, "end-tag-of-open-element");
            self.any_other_end_tag(name);
            return;
        };
        let Some(Afe::El(fe)) = self.afe.get(fe_afe).copied() else {
            return;
        };
        if !self.node_in_scope(fe, Scope::Regular) {
            // Out of reach — a `<b>` opened before a `<table>` and closed inside a
            // cell. The end tag is ignored: it neither closes the element nor ends
            // it as active formatting, so the text that follows keeps flowing into
            // the cell with it. `<b>1<table><tr><td>2</b>3</table>` is one bold
            // table whose cell reads "23".
            self.error(offset, "end-tag-out-of-scope");
            return;
        }
        if !self.current_is(name) {
            self.error(offset, "mis-nested-end-tag");
        }

        // Step 5: the "furthest block" — the first special element at or inside
        // the formatting element. In `<b>1<p>2</b>3</p>` that is the `<p>`.
        let Some(fe_stack) = self.open.iter().position(|id| *id == fe) else {
            self.afe_remove_at(fe_afe);
            return;
        };
        let Some(fb_stack) = (fe_stack..self.open.len()).find(|&i| self.is_special(self.open[i]))
        else {
            // Step 6: nothing special is open inside it, so closing the formatting
            // element closes the inline elements with it. Whichever of them are
            // still active are re-opened by `reconstruct` where the text continues,
            // which is what duplicates the `<b>` in `<em>a<b>c</em>d</b>`.
            self.afe_remove_at(fe_afe);
            while let Some(id) = self.open.last().copied() {
                self.pop();
                if id == fe {
                    break;
                }
            }
            return;
        };
        let furthest = self.open[fb_stack];
        let common = self.open[fe_stack.saturating_sub(1)];
        // Steps 8-10: walk the stack outwards from the furthest block. Elements
        // that are not formatting elements just close; the formatting elements in
        // between are cloned and rebuilt around the block (`<b><i>1<p>2</b>3`
        // ends up with an `<i>` wrapped around the rebuilt paragraph, even though
        // the original `<i>` stays outside it). The walk ends at the formatting
        // element itself, and that is when the rebuilt chain is appended to the
        // common ancestor — the element the formatting element was inside.
        let mut last_node = furthest;
        let mut index = fb_stack;
        let mut moved = false;
        for _ in 0..8 {
            if index == 0 {
                break;
            }
            index -= 1;
            let node = self.open[index];
            let Some(node_afe) = self.afe_index_of(node) else {
                // Not a formatting element: it closes here, and its absence from
                // the list of active formatting elements is not this end tag's
                // business.
                self.open.remove(index);
                continue;
            };
            if node == fe {
                self.doc.detach(last_node);
                self.doc.append(common, last_node);
                moved = true;
                break;
            }
            // Step 9.4: the element is replaced in both lists by a clone, which
            // then adopts everything rebuilt so far.
            let clone = self.clone_detached(node);
            self.afe[node_afe] = Afe::El(clone);
            if let Some(i) = self.open.iter().position(|id| *id == node) {
                self.open[i] = clone;
            }
            self.doc.detach(last_node);
            self.doc.append(clone, last_node);
            last_node = clone;
        }
        if !moved {
            self.doc.detach(last_node);
            self.doc.append(common, last_node);
        }

        // Steps 11-13: a fresh copy of the formatting element takes the block's
        // children and becomes the block's only child.
        let clone = self.clone_detached(fe);
        let kids = self.doc.children(furthest);
        for k in kids {
            self.doc.append(clone, k);
        }
        self.doc.append(furthest, clone);

        // Steps 14-15: the formatting element closes for good. The spec keeps its
        // copy open — an entry in the list of active formatting elements and a
        // place on the stack just inside the block — which would put whatever
        // follows *inside* the copy: `<b>1<p>2</b>3` would come out as
        // `<b>1</b><p><b>23</b></p>`. Chrome and html5lib both produce
        // `<b>1</b><p><b>2</b>3</p>`: the copy keeps the content it adopted and is
        // then forgotten, so `3` lands in the block and nothing re-opens the bold.
        // Here, as in the rest of this parser, the browser is the reference.
        if let Some(i) = self.afe_index_of(fe) {
            self.afe.remove(i);
        }
        if let Some(i) = self.open.iter().position(|id| *id == fe) {
            self.open.remove(i);
        }
    }

    // ---- modes: the top of the document -------------------------------

    fn on_doctype(&mut self, d: &Doctype) {
        let offset = self.tok.position();
        if !matches!(self.mode, Mode::Initial) {
            self.error(offset, "unexpected-doctype");
            return;
        }
        let node = self.doc.create_doctype(d.name.clone());
        self.doc.append(NodeId::ROOT, node);
        if !self.forced_quirks {
            self.quirks = quirks_for(d);
        }
        self.mode = Mode::BeforeHtml;
    }

    fn on_comment(&mut self, data: &str) {
        if matches!(self.mode, Mode::InSelect) {
            return;
        }
        let c = self.doc.create_comment(data.to_string());
        let parent = self.current();
        self.doc.append(parent, c);
    }

    fn on_eof(&mut self) {
        // A document that never got past its prologue still ends up with
        // `html`, `head` and `body`, which is what a browser shows.
        if matches!(
            self.mode,
            Mode::Initial | Mode::BeforeHtml | Mode::BeforeHead | Mode::InHead | Mode::AfterHead
        ) {
            self.ensure_html(&[]);
            self.open_head(&[]);
            self.close_head();
            self.ensure_body(&[]);
        }
        self.mode = Mode::AfterAfterBody;
    }

    /// Create `<html>` unless it already exists. The attributes a prologue
    /// `<html>` token brought belong to the element itself.
    fn ensure_html(&mut self, attrs: &[Attribute]) {
        if self.open.is_empty() {
            let html = self.create_element("html", attrs);
            self.doc.append(NodeId::ROOT, html);
            self.push(html, "html");
        }
    }

    /// Open `<head>` and stay in it: while the insertion mode is `in head` the
    /// head is the current node, which is where `<title>` and `<meta>` belong.
    fn open_head(&mut self, attrs: &[Attribute]) {
        self.ensure_html(&[]);
        if self.is_open("head") {
            return;
        }
        let html = self.html();
        let head = match self.find_child(html, "head") {
            Some(h) => h,
            None => self.insert_into(html, "head", attrs),
        };
        self.push(head, "head");
    }

    /// Close `<head>`, creating the empty one every DOM has if the page never
    /// had any head content at all.
    fn close_head(&mut self) {
        if self.is_open("head") {
            self.pop_until_popped(&["head"]);
            return;
        }
        let html = self.html();
        if self.find_child(html, "head").is_none() {
            self.insert_into(html, "head", &[]);
        }
    }

    /// Open `<body>`, closing the head first. The attributes a prologue
    /// `<body>` token brought belong to the element itself.
    fn ensure_body(&mut self, attrs: &[Attribute]) {
        self.ensure_html(&[]);
        if self.is_open("body") {
            return;
        }
        self.close_head();
        let html = self.html();
        let body = match self.find_child(html, "body") {
            Some(b) => b,
            None => self.insert_into(html, "body", attrs),
        };
        self.push(body, "body");
    }

    /// The "anything else" step shared by the prologue modes: build the missing
    /// structure, then the caller handles the token in the body.
    fn enter_body(&mut self) {
        self.ensure_body(&[]);
        self.mode = Mode::InBody;
    }

    /// A second `<html>` start tag: the prologue modes defer to the "in body"
    /// rule, which is a parse error and copies the attributes the element lacks
    /// onto the one already there.
    fn repeated_html(&mut self, attrs: &[Attribute]) {
        self.error(self.tok.position(), "nested-structural-tag");
        let html = self.html();
        for a in attrs {
            let aname = self.doc.intern(&a.name);
            if !self.doc.has_attr(html, aname) {
                self.doc.set_attr(html, aname, a.value.clone());
            }
        }
    }

    fn on_text(&mut self, text: &str) {
        let ws = text.bytes().all(|b| b.is_ascii_whitespace());
        match self.mode {
            Mode::Initial | Mode::BeforeHtml => {
                if ws {
                    return;
                }
                self.error(self.tok.position(), "text-before-html");
                self.enter_body();
                self.on_text(text);
            }
            Mode::BeforeHead => {
                if ws {
                    return;
                }
                self.error(self.tok.position(), "text-before-head");
                self.mode = Mode::InHead;
                self.on_text(text);
            }
            Mode::InHead => {
                if ws {
                    self.insert_text(text);
                    return;
                }
                self.pop_until_popped(&["head"]);
                self.mode = Mode::AfterHead;
                self.on_text(text);
            }
            Mode::AfterHead => {
                if ws {
                    // Whitespace between `</head>` and `<body>` stays with the
                    // head; it must not become body content or a stray `<p>`.
                    self.insert_text(text);
                    return;
                }
                self.ensure_body(&[]);
                self.mode = Mode::InBody;
                self.on_text(text);
            }
            Mode::Text => self.insert_text(text),
            Mode::AfterFrameset | Mode::AfterBody | Mode::AfterAfterBody => {
                if !ws {
                    self.error(self.tok.position(), "text-outside-body");
                }
            }
            Mode::InTable | Mode::InTableBody | Mode::InRow => {
                // The mode the characters were held back from, so the flush can
                // go straight back to it: text in a `<tr>` is still in a row.
                self.prev_mode = self.mode;
                self.table_text.push_str(text);
                self.mode = Mode::InTableText;
            }
            Mode::InTableText => self.table_text.push_str(text),
            Mode::InCell | Mode::InBody | Mode::InFrameset | Mode::InTemplate => {
                if !ws {
                    self.frameset_ok = false;
                }
                self.reconstruct();
                self.insert_text(text);
            }
            Mode::InSelect | Mode::InSelectInTable => self.insert_text(text),
        }
    }

    /// Characters held back inside a table get placed once we know what comes
    /// next: whitespace stays, real text is foster-parented before the table.
    fn flush_table_text(&mut self) {
        if self.table_text.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.table_text);
        self.mode = match self.mode {
            Mode::InTableText => self.prev_mode,
            m => m,
        };
        if pending.bytes().all(|b| b.is_ascii_whitespace()) {
            self.insert_text(&pending);
            return;
        }
        self.error(self.tok.position(), "text-in-table");
        // The reconstruction that follows has to land in front of the table too,
        // so the whole flush happens under foster parenting.
        self.foster = true;
        self.reconstruct();
        self.foster_text(&pending);
        self.foster = false;
    }

    // ---- start tags ----------------------------------------------------

    fn on_start(&mut self, name: &str, attrs: &[Attribute], self_closing: bool) {
        if self.in_foreign() && FOREIGN_BREAKOUT.contains(&name) {
            // §13.2.6.5: a breakout-list start tag ends foreign content — the
            // subtree it landed in closes before the tag is inserted as HTML.
            while self.in_foreign() {
                self.pop();
            }
        }
        match self.mode {
            Mode::Initial | Mode::BeforeHtml => {
                // An `<html>` start tag *is* the document element: it is created
                // with its attributes and consumed. Anything else conjures the html
                // element first and is handled again in `before head`.
                self.ensure_html(if name == "html" { attrs } else { &[] });
                self.mode = Mode::BeforeHead;
                if name != "html" {
                    self.on_start(name, attrs, self_closing);
                }
                return;
            }
            Mode::BeforeHead => {
                // `<head>` is opened here and consumed; a repeated `<html>` is
                // the "in body" rule's business.
                if name == "head" {
                    self.open_head(attrs);
                    self.mode = Mode::InHead;
                } else if name == "html" {
                    self.repeated_html(attrs);
                } else {
                    self.open_head(&[]);
                    self.mode = Mode::InHead;
                    self.on_start(name, attrs, self_closing);
                }
                return;
            }
            Mode::AfterHead => {
                // `<body>` after `</head>` is consumed whole, attributes included,
                // and sets the frameset-ok flag to "not ok", as the spec has it.
                if name == "body" {
                    self.ensure_body(attrs);
                    self.frameset_ok = false;
                    self.mode = Mode::InBody;
                } else if name == "html" {
                    self.repeated_html(attrs);
                } else {
                    self.ensure_body(&[]);
                    self.mode = Mode::InBody;
                    self.on_start(name, attrs, self_closing);
                }
                return;
            }
            _ => {}
        }
        match self.mode {
            Mode::InHead => self.in_head_start(name, attrs),
            Mode::InTable | Mode::InTableBody | Mode::InRow | Mode::InTableText => {
                self.in_table_start(name, attrs);
            }
            Mode::InCell => self.in_cell_start(name, attrs, self_closing),
            Mode::InTemplate => self.in_template_start(name, attrs, self_closing),
            Mode::InSelect | Mode::InSelectInTable => self.in_select_start(name, attrs),
            Mode::InFrameset => self.in_frameset_start(name, attrs),
            // Text after `</body>` or `</frameset>` belongs somewhere else; the
            // only thing we still honour is `<html>`-level stray markup.
            Mode::AfterBody | Mode::AfterFrameset | Mode::AfterAfterBody => {
                self.error(self.tok.position(), "start-tag-after-close");
                if name == "template" {
                    self.in_body_start(name, attrs, self_closing);
                }
            }
            Mode::Text => {
                // The tokenizer already handed us the element's whole body, so a
                // tag here is content that never got tokenised. Nothing to do.
            }
            _ => self.in_body_start(name, attrs, self_closing),
        }
    }

    fn in_head_start(&mut self, name: &str, attrs: &[Attribute]) {
        match name {
            "base" | "basefont" | "bgsound" | "link" | "meta" => {
                self.insert_element(name, attrs);
                self.pop();
            }
            "title" | "style" | "script" | "noscript" | "noframes" => {
                self.insert_element(name, attrs);
                if matches!(name, "title" | "style" | "script") {
                    self.prev_mode = self.mode;
                    self.mode = Mode::Text;
                }
            }
            "template" => {
                self.open_template(attrs);
            }
            _ => {
                // `<p>` or anything else: the head is over, so close it and let
                // the body handle this tag.
                self.pop_until_popped(&["head"]);
                self.mode = Mode::AfterHead;
                self.on_start(name, attrs, false);
            }
        }
    }

    /// `<p>` is the one element that closes itself constantly: `<p>a<p>b` is two
    /// paragraphs, and CSS grid items depend on it.
    fn close_p_if_open(&mut self) {
        if self.has_in_scope("p", Scope::Button) {
            self.generate_implied_end_tags(None);
            if !self.current_is("p") {
                self.error(self.tok.position(), "implied-p-close");
            }
            self.pop_until_popped(&["p"]);
        }
    }

    /// Insert an ordinary element. This deliberately does *not* reconstruct the
    /// formatting elements: blocks are inserted as written, which is what keeps
    /// `<p><b>one<p>two` bold inside the second paragraph instead of wrapping it.
    fn simple_insert(&mut self, name: &str, attrs: &[Attribute]) -> NodeId {
        let id = self.insert_element(name, attrs);
        if FORMATTING.contains(&name) {
            self.afe_push(id, name);
        }
        id
    }

    /// Insert inline content, re-opening any formatting that was closed under it
    /// first — the rule behind `<p><b>one<p>two`.
    fn formatting_insert(&mut self, name: &str, attrs: &[Attribute]) -> NodeId {
        self.reconstruct();
        self.simple_insert(name, attrs)
    }

    /// A `<select>` changes the insertion mode depending on whether it sits in a
    /// table, because `<option>` has to stay out of `<td>`'s way.
    fn enter_select(&mut self) {
        self.mode = if matches!(self.mode, Mode::InTable | Mode::InTableBody | Mode::InRow) {
            Mode::InSelectInTable
        } else {
            Mode::InSelect
        };
    }

    /// The biggest match statement in the parser, and the reason HTML is HTML:
    /// every tag here has an explicit recovery story.
    fn in_body_start(&mut self, name: &str, attrs: &[Attribute], self_closing: bool) {
        let offset = self.tok.position();
        match name {
            "html" | "head" => {
                self.error(offset, "nested-structural-tag");
                return;
            }
            "body" => {
                self.error(offset, "nested-body");
                self.frameset_ok = false;
                return;
            }
            "frameset" => {
                if !self.frameset_ok {
                    self.error(offset, "unexpected-frameset");
                    return;
                }
                self.frameset_start(name, attrs);
                return;
            }
            _ => {}
        }

        if CLOSES_P.contains(&name) {
            self.close_p_if_open();
            self.simple_insert(name, attrs);
            self.frameset_ok = false;
            return;
        }
        match name {
            "blockquote" | "center" | "details" | "dialog" | "fieldset" | "figure" | "footer"
            | "header" | "main" | "nav" | "section" | "search" | "aside" | "article" => {
                self.close_p_if_open();
                self.simple_insert(name, attrs);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if self
                    .innermost_in_scope(&["h1", "h2", "h3", "h4", "h5", "h6"], Scope::Regular)
                    .is_some()
                {
                    self.error(offset, "nested-heading");
                    self.pop_until_popped(&["h1", "h2", "h3", "h4", "h5", "h6"]);
                }
                self.close_p_if_open();
                self.simple_insert(name, attrs);
            }
            "pre" | "listing" => {
                self.close_p_if_open();
                self.simple_insert(name, attrs);
                self.tok.eat_newline();
                self.frameset_ok = false;
            }
            "form" => {
                if self.form.is_some() {
                    self.error(offset, "nested-form");
                    return;
                }
                self.close_p_if_open();
                let id = self.simple_insert(name, attrs);
                self.form = Some(id);
            }
            "li" => {
                self.close_list_item("li");
                self.simple_insert(name, attrs);
                self.frameset_ok = false;
            }
            "dd" | "dt" => {
                self.close_list_item(name);
                self.simple_insert(name, attrs);
                self.frameset_ok = false;
            }
            "ol" | "ul" | "menu" | "dir" => {
                self.close_p_if_open();
                self.simple_insert(name, attrs);
                self.frameset_ok = false;
            }
            "dl" => {
                self.close_p_if_open();
                self.simple_insert(name, attrs);
            }
            "button" => {
                if self.has_in_scope("button", Scope::Regular) {
                    self.error(offset, "nested-button");
                    self.generate_implied_end_tags(None);
                    self.pop_until_popped(&["button"]);
                }
                self.close_p_if_open();
                self.formatting_insert(name, attrs);
                self.frameset_ok = false;
            }
            "a" => {
                // A second `<a>` before the first is closed: nested links are not
                // a thing and pages do this constantly.
                if self.afe_match("a").is_some() {
                    self.adoption_agency("a");
                    if let Some(i) = self.afe_match("a") {
                        self.afe_remove_at(i);
                    }
                }
                self.formatting_insert(name, attrs);
            }
            "nobr" => {
                if self.has_in_scope("nobr", Scope::Regular) {
                    self.error(offset, "nested-nobr");
                    self.adoption_agency("nobr");
                }
                self.formatting_insert(name, attrs);
            }
            "applet" | "marquee" | "object" => {
                self.formatting_insert(name, attrs);
                self.afe_marker();
                self.frameset_ok = false;
            }
            "table" => {
                if self.quirks != Quirks::QuirksMode {
                    self.close_p_if_open();
                }
                self.reconstruct();
                self.insert_element(name, attrs);
                self.mode = Mode::InTable;
                self.frameset_ok = false;
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" => {
                self.reconstruct();
                self.insert_void(name, attrs);
                self.frameset_ok = false;
            }
            "input" => {
                self.reconstruct();
                self.insert_void(name, attrs);
                // A hidden field is not visible content, so a `<frameset>` may
                // still follow it.
                let hidden = attrs
                    .iter()
                    .any(|a| a.name == "type" && a.value.eq_ignore_ascii_case("hidden"));
                self.frameset_ok &= hidden;
            }
            "param" | "source" | "track" => {
                self.insert_void(name, attrs);
            }
            "hr" => {
                self.close_p_if_open();
                self.reconstruct();
                self.insert_void(name, attrs);
                self.frameset_ok = false;
            }
            "image" => {
                self.error(offset, "image-tag-renamed");
                self.reconstruct();
                self.insert_void("img", attrs);
                self.frameset_ok = false;
            }
            "textarea" | "xmp" => {
                self.close_p_if_open();
                self.reconstruct();
                self.insert_element(name, attrs);
                self.tok.eat_newline();
                self.frameset_ok = false;
            }
            "iframe" | "noembed" | "noscript" => {
                self.reconstruct();
                self.insert_element(name, attrs);
                self.frameset_ok = false;
            }
            "script" | "style" | "title" | "meta" | "link" | "base" | "basefont" | "bgsound"
            | "noframes" => {
                // A head tag in the body stays where the author put it; the
                // `<script>` body already arrived as one text token.
                self.error(offset, "head-tag-in-body");
                self.insert_element(name, attrs);
                if matches!(name, "meta" | "link" | "base" | "basefont" | "bgsound") {
                    self.pop();
                }
            }
            "select" => {
                self.reconstruct();
                self.insert_element(name, attrs);
                self.enter_select();
                self.frameset_ok = false;
            }
            "optgroup" | "option" => {
                if self.current_is("option") || self.current_is("optgroup") {
                    self.pop();
                }
                self.reconstruct();
                self.insert_element(name, attrs);
            }
            "rb" | "rtc" | "rp" | "rt" => {
                self.close_ruby_annotations();
                self.simple_insert(name, attrs);
            }
            "caption" | "col" | "colgroup" | "frame" | "tbody" | "td" | "tfoot" | "th"
            | "thead" | "tr" => {
                self.error(offset, "table-tag-outside-table");
            }
            "math" | "svg" => {
                self.reconstruct();
                self.insert_element(name, attrs);
                if self_closing {
                    self.pop();
                }
                self.frameset_ok = false;
            }
            "template" => {
                self.open_template(attrs);
            }
            _ => {
                // Anything else is inline content: the spec's "anything else" rule
                // reconstructs formatting before inserting.
                self.formatting_insert(name, attrs);
            }
        }
    }

    /// `<li>` and `<dd>`/`<dt>` close the previous one of their kind. Whatever is
    /// open inside it goes first — the spec generates the implied end tags
    /// unconditionally, so an open `<p>` or a block element does not protect the
    /// item: `<ul><li>a<p>b<li>c</ul>` is two items, the second one not inside
    /// the paragraph.
    fn close_list_item(&mut self, tag: &str) {
        // A `<dd>` also ends an open `<dt>`, and the other way round.
        let wanted: &[&str] = if tag == "li" { &["li"] } else { &["dt", "dd"] };
        self.generate_implied_end_tags(None);
        // `<ul>`/`<ol>` bound the search for an `<li>`, so a nested list keeps its
        // own item; `<dd>`/`<dt>` search ordinary scope.
        let scope = if tag == "li" {
            Scope::ListItem
        } else {
            Scope::Regular
        };
        if self.innermost_in_scope(wanted, scope).is_some() {
            self.generate_implied_end_tags(None);
            self.pop_until_popped(wanted);
        }
    }

    /// `<ruby>` annotations close each other: an `<rt>` ends an open `<rp>`.
    fn close_ruby_annotations(&mut self) {
        const ANNOTATIONS: &[&str] = &["rb", "rtc", "rp", "rt"];
        loop {
            let cur = self.current();
            let tag = self.doc.tag_of(cur).map(|a| self.doc.atom(a).to_string());
            match tag {
                Some(t) if ANNOTATIONS.contains(&t.as_str()) => self.pop(),
                _ => break,
            };
        }
    }

    // ---- end tags ------------------------------------------------------

    fn on_end(&mut self, name: &str) {
        match self.mode {
            Mode::Text => {
                // The raw-text element's body arrived whole; this closes it.
                self.pop();
                self.mode = self.prev_mode;
            }
            Mode::InHead => {
                if name == "head" {
                    self.pop_until_popped(&["head"]);
                    self.mode = Mode::AfterHead;
                } else if !matches!(name, "body" | "html" | "br") {
                    self.error(self.tok.position(), "unexpected-end-tag-in-head");
                }
            }
            Mode::BeforeHtml | Mode::BeforeHead | Mode::AfterAfterBody => {}
            Mode::AfterHead => {
                if matches!(name, "body" | "html" | "br") {
                    self.error(self.tok.position(), "end-tag-before-body");
                    self.enter_body();
                    self.on_end(name);
                }
            }
            Mode::InTable | Mode::InTableBody | Mode::InRow | Mode::InTableText => {
                self.in_table_end(name);
            }
            Mode::InCell => self.in_cell_end(name),
            Mode::InTemplate => {
                if name == "template" {
                    self.close_template();
                } else {
                    // `</div>`, `</p>`, `</body>`: nothing that is not the
                    // template's own end tag can close the template.
                    self.error(self.tok.position(), "end-tag-in-template");
                }
            }
            Mode::InSelect | Mode::InSelectInTable => self.in_select_end(name),
            Mode::InFrameset => {
                if name == "frameset" {
                    self.pop();
                    if !self.current_is("html") {
                        self.mode = Mode::AfterFrameset;
                    }
                }
            }
            Mode::AfterFrameset | Mode::AfterBody => {
                if name == "html" {
                    self.mode = Mode::AfterAfterBody;
                } else {
                    self.error(self.tok.position(), "end-tag-after-close");
                }
            }
            _ => self.in_body_end(name),
        }
    }

    fn in_body_end(&mut self, name: &str) {
        let offset = self.tok.position();
        if FORMATTING.contains(&name) {
            self.adoption_agency(name);
            return;
        }
        match name {
            "body" => {
                if self.has_in_scope("body", Scope::Regular) {
                    self.mode = Mode::AfterBody;
                } else {
                    self.error(offset, "body-without-body");
                }
            }
            "html" => {
                if self.has_in_scope("body", Scope::Regular) {
                    self.mode = Mode::AfterBody;
                    self.on_end("body");
                } else {
                    self.error(offset, "html-without-body");
                }
            }
            "p" => {
                if self.has_in_scope("p", Scope::Button) {
                    self.generate_implied_end_tags(None);
                    self.pop_until_popped(&["p"]);
                } else {
                    // `</p>` with no `<p>`: an empty paragraph appears, briefly.
                    self.error(offset, "p-without-p");
                    self.reconstruct();
                    self.insert_element("p", &[]);
                    self.pop();
                }
            }
            "form" => {
                let Some(form) = self.form.take() else { return };
                if !self.open.contains(&form) {
                    self.error(offset, "form-already-closed");
                    return;
                }
                self.generate_implied_end_tags(None);
                while let Some(id) = self.open.last().copied() {
                    self.pop();
                    if id == form {
                        break;
                    }
                }
            }
            "li" => {
                if self.has_in_scope("li", Scope::ListItem) {
                    self.generate_implied_end_tags(Some("li"));
                    self.pop_until_popped(&["li"]);
                } else {
                    self.error(offset, "li-without-li");
                }
            }
            "dd" | "dt" => {
                if self.has_in_scope(name, Scope::Regular) {
                    self.generate_implied_end_tags(Some(name));
                    self.pop_until_popped(&[name]);
                } else {
                    self.error(offset, "dd-without-dd");
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let headings = ["h1", "h2", "h3", "h4", "h5", "h6"];
                if self.innermost_in_scope(&headings, Scope::Regular).is_some() {
                    self.generate_implied_end_tags(None);
                    self.pop_until_popped(&headings);
                } else {
                    self.error(offset, "heading-without-heading");
                }
            }
            "applet" | "marquee" | "object" => {
                if self.has_in_scope(name, Scope::Regular) {
                    self.generate_implied_end_tags(None);
                    self.pop_until_popped(&[name]);
                    self.afe_clear_to_marker();
                }
            }
            "br" => {
                // `</br>` means `<br>`, because in 1997 that is what it meant.
                self.error(offset, "end-tag-br");
                self.reconstruct();
                self.insert_void("br", &[]);
                self.frameset_ok = false;
            }
            "pre" | "listing" | "textarea" | "xmp" => {
                if self.has_in_scope(name, Scope::Regular) {
                    self.generate_implied_end_tags(None);
                    self.pop_until_popped(&[name]);
                    self.afe_clear_to_marker();
                }
            }
            "select" => {
                if self.has_in_scope("select", Scope::Regular) {
                    self.pop_until_popped(&["select"]);
                    self.afe_clear_to_marker();
                    self.reset_mode();
                }
            }
            "optgroup" => {
                if self.current_is("option") {
                    self.pop();
                }
                if self.current_is("optgroup") {
                    self.pop();
                }
            }
            "option" => {
                if self.current_is("option") {
                    self.pop();
                }
            }
            "rb" | "rtc" | "rp" | "rt" => self.close_ruby_annotations(),
            "frameset" => {
                self.pop();
                if !self.current_is("html") {
                    self.mode = Mode::AfterFrameset;
                }
            }
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog"
            | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header"
            | "hgroup" | "main" | "menu" | "nav" | "ol" | "section" | "search" | "summary"
            | "ul" => {
                if self.has_in_scope(name, Scope::Regular) {
                    self.generate_implied_end_tags(None);
                    self.pop_until_popped(&[name]);
                }
            }
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" => {
                // Table-shaped end tags search *table* scope: the cell in the way
                // is not a boundary, so `</table>` inside a `<td>` closes the whole
                // table and the text after it belongs outside.
                if self.has_in_scope(name, Scope::Table) {
                    // The cell this arrives in goes with it, and its `<td>` marker
                    // takes the formatting opened inside the cell along.
                    self.close_cell();
                    self.generate_implied_end_tags(None);
                    self.pop_until_popped(&[name]);
                    self.reset_mode();
                } else {
                    self.error(offset, "end-tag-without-start");
                }
            }
            _ => {
                // An unknown element: close the nearest one of this name, or ignore
                // the tag when a scope boundary is in the way. Browsers do the same.
                self.any_other_end_tag(name);
            }
        }
    }

    /// `<template>` opens a pocket of markup: everything until its end tag is
    /// parsed the way body content is, and the formatting list gets a marker so
    /// that nothing from outside the template reaches into it.
    fn open_template(&mut self, attrs: &[Attribute]) {
        self.insert_element("template", attrs);
        self.afe_marker();
        self.mode = Mode::InTemplate;
        self.frameset_ok = false;
    }

    /// `</template>` closes whatever its content left open, drops the formatting
    /// elements the template started, and hands the mode back to the open elements
    /// — another template, a table, or the body.
    fn close_template(&mut self) {
        self.generate_implied_end_tags(None);
        self.pop_until_popped(&["template"]);
        self.afe_clear_to_marker();
        self.reset_mode();
    }

    /// Inside a `<template>`: head tags keep behaving like head tags, a table-shaped
    /// tag sets up the table modes, and everything else is ordinary body content.
    fn in_template_start(&mut self, name: &str, attrs: &[Attribute], self_closing: bool) {
        match name {
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
            | "template" | "title" => self.in_head_start(name, attrs),
            // Rows and cells have no table of their own yet, so they borrow the
            // table rules, which build the `<tbody>` they need around themselves.
            // A `<table>` itself is just content, and the body rules insert it.
            "caption" | "colgroup" | "col" | "tbody" | "tfoot" | "thead" | "tr" => {
                self.mode = Mode::InTable;
                self.on_start(name, attrs, self_closing);
            }
            _ => self.in_body_start(name, attrs, self_closing),
        }
    }

    /// Pick the insertion mode back from the stack: used after anything
    /// table-shaped or `<select>` closes.
    fn reset_mode(&mut self) {
        for &id in self.open.iter().rev() {
            if self.tag_is(id, "template") {
                self.mode = Mode::InTemplate;
                return;
            }
            if self.tag_is(id, "td") || self.tag_is(id, "th") {
                self.mode = Mode::InCell;
                return;
            }
            if self.tag_is(id, "tr") {
                self.mode = Mode::InRow;
                return;
            }
            if self.tag_is(id, "tbody") || self.tag_is(id, "thead") || self.tag_is(id, "tfoot") {
                self.mode = Mode::InTableBody;
                return;
            }
            if self.tag_is(id, "table") {
                self.mode = Mode::InTable;
                return;
            }
            if self.tag_is(id, "caption") {
                self.mode = Mode::InCell;
                return;
            }
            if self.tag_is(id, "head") {
                self.mode = Mode::InHead;
                return;
            }
            if self.tag_is(id, "frameset") {
                self.mode = Mode::InFrameset;
                return;
            }
            if self.tag_is(id, "body") {
                self.mode = Mode::InBody;
                return;
            }
        }
        self.mode = Mode::InBody;
    }

    // ---- tables --------------------------------------------------------

    fn in_table_start(&mut self, name: &str, attrs: &[Attribute]) {
        // A foster-parented element or an open `<colgroup>` can be sitting on top
        // of the table; the tags that belong to the table itself clear them away.
        // `<col>` is the exception — it belongs *inside* the `<colgroup>`.
        if matches!(self.mode, Mode::InTable | Mode::InTableText)
            && matches!(
                name,
                "caption" | "tbody" | "tfoot" | "thead" | "tr" | "td" | "th"
            )
        {
            self.clear_back_to(TABLE_CONTEXT);
        }
        match self.mode {
            Mode::InTableBody => match name {
                "tr" => {
                    // Closes the open row and anything still in it, but never the
                    // `<tbody>` it belongs to.
                    self.clear_back_to(TABLE_BODY_CONTEXT);
                    self.insert_element("tr", attrs);
                    self.mode = Mode::InRow;
                }
                "tbody" | "tfoot" | "thead" => {
                    self.close_cell();
                    self.clear_back_to(TABLE_CONTEXT);
                    self.insert_element(name, attrs);
                    self.mode = Mode::InTableBody;
                }
                "caption" | "col" | "colgroup" => {
                    self.close_cell();
                    self.clear_back_to(TABLE_CONTEXT);
                    self.mode = Mode::InTable;
                    self.in_table_start(name, attrs);
                }
                "template" => self.open_template(attrs),
                "script" | "style" | "noscript" | "noframes" => {
                    self.insert_element(name, attrs);
                    if matches!(name, "style" | "script") {
                        self.prev_mode = self.mode;
                        self.mode = Mode::Text;
                    }
                }
                _ => {
                    self.error(self.tok.position(), "tag-in-table-body");
                    self.escape_table(name, attrs, false);
                }
            },
            Mode::InRow => match name {
                "td" | "th" => {
                    self.close_cell();
                    self.clear_back_to(TABLE_ROW_CONTEXT);
                    self.insert_element(name, attrs);
                    self.afe_marker();
                    self.mode = Mode::InCell;
                }
                "tr" => {
                    self.clear_back_to(TABLE_BODY_CONTEXT);
                    self.insert_element("tr", attrs);
                }
                // A section tag ends the row *and* the section it sat in:
                // `<table><tfoot><tr><td>a<tbody><tr><td>b` is a foot and a body,
                // not one foot holding both rows.
                "tbody" | "tfoot" | "thead" => {
                    self.close_cell();
                    self.clear_back_to(TABLE_CONTEXT);
                    self.insert_element(name, attrs);
                    self.mode = Mode::InTableBody;
                }
                "caption" | "col" | "colgroup" => {
                    self.close_cell();
                    self.clear_back_to(TABLE_CONTEXT);
                    self.mode = Mode::InTable;
                    self.in_table_start(name, attrs);
                }
                "template" => self.open_template(attrs),
                "script" | "style" | "noscript" | "noframes" => {
                    self.insert_element(name, attrs);
                }
                _ => {
                    self.error(self.tok.position(), "tag-in-table-row");
                    self.escape_table(name, attrs, false);
                }
            },
            _ => match name {
                "caption" => {
                    self.afe_clear_to_marker();
                    self.insert_element(name, attrs);
                    self.afe_marker();
                    self.mode = Mode::InCell;
                }
                "colgroup" => {
                    self.insert_element(name, attrs);
                }
                "col" => {
                    // “In table” treats a bare `<col>` as an implicit
                    // `<colgroup>` start tag, then reprocesses the column. An
                    // explicit colgroup already is the current node.
                    if !self.current_is("colgroup") {
                        self.insert_element("colgroup", &[]);
                    }
                    self.insert_void(name, attrs);
                }
                "tbody" | "tfoot" | "thead" => {
                    self.insert_element(name, attrs);
                    self.mode = Mode::InTableBody;
                }
                // `<tr>` with no `<tbody>`: the browser invents one, and
                // `document.querySelector("tbody")` is why that matters.
                "tr" => {
                    self.insert_element("tbody", &[]);
                    self.mode = Mode::InTableBody;
                    self.in_table_start(name, attrs);
                }
                "td" | "th" => {
                    self.insert_element("tbody", &[]);
                    self.mode = Mode::InTableBody;
                    self.in_table_start("tr", &[]);
                    self.in_table_start(name, attrs);
                }
                "table" => {
                    self.error(self.tok.position(), "nested-table");
                    if self.has_in_scope("table", Scope::Table) {
                        self.pop_until_popped(&["table"]);
                        self.reset_mode();
                        self.on_start(name, attrs, false);
                    }
                }
                "template" => self.open_template(attrs),
                "script" | "style" | "noscript" | "noframes" => {
                    self.insert_element(name, attrs);
                    if matches!(name, "style" | "script") {
                        self.prev_mode = self.mode;
                        self.mode = Mode::Text;
                    }
                }
                "select" => {
                    self.reconstruct();
                    self.insert_element(name, attrs);
                    self.mode = Mode::InSelectInTable;
                }
                "input" => {
                    let hidden = attrs
                        .iter()
                        .any(|a| a.name == "type" && a.value.eq_ignore_ascii_case("hidden"));
                    if hidden {
                        self.insert_void(name, attrs);
                    } else {
                        self.escape_table(name, attrs, false);
                    }
                }
                "form" if self.form.is_none() => {
                    let id = self.insert_element(name, attrs);
                    self.form = Some(id);
                    self.pop();
                }
                "frame" => {
                    self.insert_void(name, attrs);
                }
                _ => {
                    self.error(self.tok.position(), "tag-in-table");
                    self.escape_table(name, attrs, false);
                }
            },
        }
    }

    /// Close the open cell (or caption) and get back to the row.
    fn close_cell(&mut self) {
        self.generate_implied_end_tags(None);
        // Bounded by the innermost table: a cell in a nested table closes a row of
        // *that* table, never the cell the nested table happens to sit in —
        // `<table><tr><td><table><tr><td>x</table></table>` keeps two cells.
        let floor = self
            .open
            .iter()
            .rposition(|id| self.tag_is(*id, "table"))
            .unwrap_or(0);
        let cell = ((floor + 1)..self.open.len()).rev().find(|&i| {
            ["td", "th", "caption"]
                .iter()
                .any(|t| self.tag_is(self.open[i], t))
        });
        if let Some(i) = cell {
            while self.open.len() > i {
                self.pop();
            }
            // Only a cell that really closed takes its formatting elements with it:
            // the `<td>` that opens the first cell of a table would otherwise wipe
            // the `<b>` that was open before the table.
            self.afe_clear_to_marker();
        }
        self.reset_mode();
    }

    /// Pop until one of these tags is current — the spec's "clear the stack back
    /// to a table context" and its two cousins. A formatting element that was
    /// foster-parented in front of the table must not swallow the rows that
    /// follow it (`<table><b><tr><td>a</table>` is an empty `<b>` before the table
    /// and a plain cell after it), and a nested table's own row must not be popped
    /// on behalf of an outer one.
    fn clear_back_to(&mut self, tags: &[&str]) {
        while self.open.len() > 1 {
            let cur = self.current();
            let tag = self
                .doc
                .tag_of(cur)
                .map(|a| self.doc.atom(a).to_string())
                .unwrap_or_default();
            if tags.contains(&tag.as_str()) {
                break;
            }
            self.pop();
        }
    }

    /// Content a table cannot hold does not close it: the tag is inserted at the
    /// foster position — in front of the table — by the in-body rules, which is
    /// how `<table><b>x</table>` keeps its table and puts the bold text in front
    /// of it.
    fn escape_table(&mut self, name: &str, attrs: &[Attribute], self_closing: bool) {
        if !self.has_in_scope("table", Scope::Table) {
            return;
        }
        let saved = self.mode;
        self.foster = true;
        self.mode = Mode::InBody;
        self.on_start(name, attrs, self_closing);
        self.foster = false;
        // The table is still where it was, so unless the tag itself moved us on
        // (a `<select>` does), the table mode is the one to go back to.
        if matches!(self.mode, Mode::InBody) {
            self.mode = saved;
        }
    }

    fn in_table_end(&mut self, name: &str) {
        match name {
            "table" => {
                if self.has_in_scope("table", Scope::Table) {
                    // The cell the tag arrives in dies with the table, and the `<td>`
                    // marker inside it takes the formatting with it: text after
                    // `</table>` in `<table><tr><td><b>a</table>b` is not bold.
                    self.close_cell();
                    self.pop_until_popped(&["table"]);
                    self.reset_mode();
                } else {
                    self.error(self.tok.position(), "table-without-table");
                }
            }
            "tbody" | "tfoot" | "thead" => {
                self.close_cell();
                self.pop_until_popped(&[name]);
                self.mode = Mode::InTable;
            }
            "template" | "body" => self.in_body_end(name),
            "select" => {
                self.pop_until_popped(&["select"]);
                self.reset_mode();
            }
            "caption" | "col" | "colgroup" | "tr" | "td" | "th" => {
                self.error(self.tok.position(), "end-tag-in-table");
            }
            _ => {
                self.error(self.tok.position(), "end-tag-in-table");
                // The table stays where it is; the token goes through the ordinary
                // body rules instead. `</b>` there runs the adoption agency, which
                // in `<table><b>x</b><tr><td>y</table>` simply ends the bold text
                // that was foster-parented in front of the table.
                let saved = self.mode;
                self.mode = Mode::InBody;
                self.on_end(name);
                if matches!(self.mode, Mode::InBody) {
                    self.mode = saved;
                }
            }
        }
    }

    fn in_cell_start(&mut self, name: &str, attrs: &[Attribute], self_closing: bool) {
        if CELL_TAGS.contains(&name) {
            self.close_cell();
            self.on_start(name, attrs, self_closing);
            return;
        }
        self.in_body_start(name, attrs, self_closing);
    }

    fn in_cell_end(&mut self, name: &str) {
        if CELL_TAGS.contains(&name) {
            self.close_cell();
            self.on_end(name);
            return;
        }
        self.in_body_end(name);
    }

    // ---- select --------------------------------------------------------

    fn in_select_start(&mut self, name: &str, attrs: &[Attribute]) {
        match name {
            "optgroup" => {
                if self.current_is("option") {
                    self.pop();
                }
                if self.current_is("optgroup") {
                    self.pop();
                }
                self.insert_element(name, attrs);
            }
            "option" => {
                if self.current_is("option") {
                    self.pop();
                }
                self.insert_element(name, attrs);
            }
            "select" => {
                self.error(self.tok.position(), "nested-select");
                self.pop_until_popped(&["select"]);
                self.reset_mode();
            }
            "script" | "template" => {
                self.insert_element(name, attrs);
            }
            "input" | "button" | "textarea" | "keygen" => {
                // A control inside `<select>` ends the select instead.
                self.error(self.tok.position(), "control-in-select");
                self.pop_until_popped(&["select"]);
                self.reset_mode();
                self.on_start(name, attrs, false);
            }
            _ => {
                self.error(self.tok.position(), "ignored-in-select");
            }
        }
    }

    fn in_select_end(&mut self, name: &str) {
        match name {
            "optgroup" => {
                if self.current_is("option") {
                    self.pop();
                }
                if self.current_is("optgroup") {
                    self.pop();
                }
            }
            "option" => {
                if self.current_is("option") {
                    self.pop();
                }
            }
            "select" => {
                self.pop_until_popped(&["select"]);
                self.reset_mode();
            }
            "template" => {}
            _ => {
                self.error(self.tok.position(), "end-tag-in-select");
            }
        }
    }

    // ---- frames --------------------------------------------------------

    fn frameset_start(&mut self, name: &str, attrs: &[Attribute]) {
        let _ = name;
        self.generate_implied_end_tags(Some("p"));
        // The body leaves the stack as well as the tree: the spec pops back to
        // the root element before inserting, so the frameset lands under
        // `<html>` and not inside the body that is on its way out.
        self.pop_until(&["html", "table", "template", "frameset"]);
        if self.frameset_ok {
            // A body holding nothing but whitespace is replaced outright.
            let html = self.html();
            if let Some(body) = self.find_child(html, "body") {
                if self.only_whitespace(body) {
                    self.doc.detach(body);
                }
            }
        }
        self.ensure_html(&[]);
        self.insert_element("frameset", attrs);
        self.mode = Mode::InFrameset;
    }

    fn only_whitespace(&self, node: NodeId) -> bool {
        self.doc
            .children(node)
            .into_iter()
            .all(|c| match self.doc.node(c) {
                Some(n) if n.kind == NodeKind::Text => {
                    n.data.bytes().all(|b| b.is_ascii_whitespace())
                }
                Some(n) if n.kind == NodeKind::Comment => true,
                _ => false,
            })
    }

    fn in_frameset_start(&mut self, name: &str, attrs: &[Attribute]) {
        match name {
            "frame" => {
                self.insert_element(name, attrs);
                self.pop();
            }
            "frameset" => {
                self.insert_element(name, attrs);
            }
            _ => {
                self.error(self.tok.position(), "unexpected-in-frameset");
            }
        }
    }
}

/// Tags that end a table cell, and so need the cell closed first.
const CELL_TAGS: &[&str] = &[
    "caption", "col", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr",
];

/// How far an end tag may reach when looking for what it closes. The spec
/// knows no select scope: "a select element in scope" is asked with the
/// regular scope, and the `<select>` subtree belongs to the `InSelect` modes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scope {
    Regular,
    ListItem,
    Button,
    Table,
}

/// The regular scope: elements a search cannot pass through.
const REGULAR_SCOPE: &[&str] = &[
    "applet", "caption", "html", "marquee", "object", "table", "td", "template", "th", "svg",
    "math",
];
const LIST_ITEM_SCOPE: &[&str] = &["ol", "ul"];
const BUTTON_SCOPE: &[&str] = &["button"];
const TABLE_SCOPE: &[&str] = &["html", "table", "template"];

/// Public identifiers that mean "this page wants 1998 behaviour".
const QUIRKS_PUBLIC: &[&str] = &[
    "+//IDN python.org//DTD HTML",
    "-//Netscape Comm. Corp.//DTD HTML",
    "-//W3C//DTD HTML 2.0//",
    "-//W3C//DTD XHTML 1.0//",
    "-//W3C//DTD LEVEL1",
    "-//W3C//DTD HTML 3.2//",
    "-//W3C//DTD XHTML 1.0 Strict//EN",
    "-//W3C//DTD HTML 4.01 Frameset//EN",
];

/// "Almost standards": standards mode with one legacy quirk kept — `<img>` on
/// the text baseline instead of the box bottom.
const LIMITED_QUIRKS: &[(&str, &str)] = &[
    (
        "-//W3C//DTD HTML 4.01 Transitional//EN",
        "http://www.w3.org/TR/html4/loose.dtd",
    ),
    (
        "-//W3C//DTD HTML 4.01 Frameset//EN",
        "http://www.w3.org/TR/html4/frameset.dtd",
    ),
    (
        "-//W3C//DTD XHTML 1.0 Transitional//EN",
        "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd",
    ),
    (
        "-//W3C//DTD XHTML 1.0 Frameset//EN",
        "http://www.w3.org/TR/xhtml1/DTD/xhtml1-frameset.dtd",
    ),
];

/// Doctype to rendering mode. The rules that matter in practice: no doctype is
/// quirks, HTML 4.01 transitional with the loose DTD is almost-standards, and
/// everything else written this century is standards.
fn quirks_for(d: &Doctype) -> Quirks {
    if d.force_quirks || d.name != "html" {
        return Quirks::QuirksMode;
    }
    if d.public_id.is_empty() {
        // `<!DOCTYPE html>`, and `SYSTEM`-only declarations, are standards.
        return Quirks::NoQuirks;
    }
    if d.system_id.is_empty() || QUIRKS_PUBLIC.iter().any(|p| d.public_id.starts_with(p)) {
        return Quirks::QuirksMode;
    }
    if LIMITED_QUIRKS
        .iter()
        .any(|(p, s)| d.public_id.starts_with(p) && d.system_id == *s)
    {
        return Quirks::LimitedQuirks;
    }
    Quirks::NoQuirks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serialize::{serialize, serialize_fragment};

    /// Parse and render the body back to markup: the quickest way to see what
    /// the tree builder decided.
    fn body(src: &str) -> String {
        let r = parse(src);
        let b = r.body().expect("a body is always implied");
        serialize_fragment(&r.doc, b)
    }

    /// The whole document, doctype included.
    fn whole(src: &str) -> String {
        let r = parse(src);
        serialize(&r.doc, NodeId::ROOT)
    }

    /// The `<head>`, for what the parser moved out of the body.
    fn head(src: &str) -> String {
        let r = parse(src);
        let html = r.html().expect("html");
        let h = r
            .doc
            .children(html)
            .into_iter()
            .find(|id| r.doc.tag_of(*id).is_some_and(|a| r.doc.atom(a) == "head"));
        h.map(|h| serialize_fragment(&r.doc, h)).unwrap_or_default()
    }

    #[test]
    fn empty_input_still_gets_a_document() {
        // No doctype in the source means no doctype node, but the structure is
        // still implied, exactly as `documentElement` implies it.
        assert_eq!(whole(""), "<html><head></head><body></body></html>");
    }

    #[test]
    fn end_tags_pop_through_an_unclosed_foreign_element() {
        // A `<path>` written without its slash stays open — foreign content does
        // not self-close — and `</svg>` has to reach past it, or everything after
        // the icon ends up inside the icon. A `<figure>` is not on the breakout
        // list, so only the end-tag walk can save this one.
        let s = body("<svg><path d=\"x\"><text>1</text></svg><figure id=\"f\">t</figure>");
        assert!(
            s.contains("</svg><figure id=\"f\">t</figure>"),
            "the figure belongs beside the svg, got {s}"
        );
    }

    #[test]
    fn html_start_tags_end_foreign_content() {
        // §13.2.6.5: a breakout-list start tag pops the foreign subtree it landed
        // in instead of becoming part of it.
        let s = body("<svg><path d=\"x\"></svg><div id=\"d\">t</div>");
        assert!(
            s.contains("</svg><div id=\"d\">t</div>"),
            "the div belongs beside the svg, got {s}"
        );
    }

    #[test]
    fn implied_tags_appear() {
        assert_eq!(
            whole("<!DOCTYPE html><title>T</title><p>hi"),
            "<!DOCTYPE html><html><head><title>T</title></head><body><p>hi</p></body></html>"
        );
    }

    #[test]
    fn text_before_the_doctype_still_works() {
        assert_eq!(
            whole("hello"),
            "<html><head></head><body>hello</body></html>"
        );
    }

    #[test]
    fn p_closes_itself() {
        assert_eq!(body("<p>one<p>two"), "<p>one</p><p>two</p>");
        assert_eq!(body("<p>a<div>d</div>"), "<p>a</p><div>d</div>");
        assert_eq!(body("a</p>b"), "a<p></p>b");
    }

    #[test]
    fn list_items_close_each_other() {
        assert_eq!(body("<ul><li>a<li>b</ul>"), "<ul><li>a</li><li>b</li></ul>");
        // A block between them keeps the outer item open.
        assert_eq!(
            body("<ul><li>a<div>d</div><li>b</ul>"),
            "<ul><li>a<div>d</div></li><li>b</li></ul>"
        );
        assert_eq!(body("<dl><dt>t<dd>d</dl>"), "<dl><dt>t</dt><dd>d</dd></dl>");
    }

    #[test]
    fn headings_close_each_other() {
        assert_eq!(body("<h1>a<h2>b"), "<h1>a</h1><h2>b</h2>");
    }

    #[test]
    fn void_elements_take_no_children() {
        assert_eq!(body("<br><br/>"), "<br><br>");
        assert_eq!(body("<p>a<hr>b"), "<p>a</p><hr>b");
    }

    #[test]
    fn stray_end_tags_are_dropped() {
        assert_eq!(body("</div>text"), "text");
        assert_eq!(body("<p>a</span>b"), "<p>ab</p>");
    }

    #[test]
    fn formatting_reconstructs_across_blocks() {
        // The spec's most visible rule: bold survives a paragraph break.
        assert_eq!(
            body("<p><b>one<p>two"),
            "<p><b>one</b></p><p><b>two</b></p>"
        );
        // A `<div>` does not end the bold, so it ends up *around* the block.
        assert_eq!(body("<b>x<div>y</div>"), "<b>x<div>y</div></b>");
        // ... and text after a closed formatting element re-opens it.
        assert_eq!(body("<p><b>a</b>b"), "<p><b>a</b>b</p>");
    }

    #[test]
    fn adoption_agency_splits_mis_nested_formatting() {
        // The copy of `<b>` adopts what was inside the block and then closes, so
        // the text after the end tag stays in the block: `<b>1</b><p><b>2</b>3</p>`,
        // not one run of bold text. That is what Chrome and html5lib both build;
        // the spec text, read literally, would leave the copy open.
        assert_eq!(body("<b>1<p>2</b>3</p>"), "<b>1</b><p><b>2</b>3</p>");
        assert_eq!(body("<em>a<b>c</em>d</b>"), "<em>a<b>c</b></em><b>d</b>");
        assert_eq!(
            body("<b>1<p>2</b>3<p>4"),
            "<b>1</b><p><b>2</b>3</p><p>4</p>"
        );
        // A formatting element still open outside the end tag is rebuilt *around*
        // the block the adoption agency moves.
        assert_eq!(
            body("<b><i>1<p>2</b>3"),
            "<b><i>1</i></b><i><p><b>2</b>3</p></i>"
        );
    }

    #[test]
    fn table_content_that_doesnt_fit_is_foster_parented() {
        // Text a table cannot hold lands in front of it, and joins the text that
        // is already there rather than the cell below.
        assert_eq!(
            body("<table>oops<tr><td>x</table>"),
            "oops<table><tbody><tr><td>x</td></tr></tbody></table>"
        );
        // A tag the table cannot hold leaves the table but does not destroy it,
        // and the rows after it are not swallowed by it.
        assert_eq!(
            body("<table><b><tr><td>a</table>"),
            "<b></b><table><tbody><tr><td>a</td></tr></tbody></table>"
        );
        // `</table>` reaches out of the cell it sits in, so what follows the end
        // tag is back in the body, inside the still-open `<b>`.
        assert_eq!(
            body("<b>a<table><tr><td>b</table>c"),
            "<b>a<table><tbody><tr><td>b</td></tr></tbody></table>c</b>"
        );
    }

    #[test]
    fn bare_columns_get_an_implicit_group() {
        assert_eq!(
            body("<table><col><col></table>"),
            "<table><colgroup><col><col></colgroup></table>"
        );
        assert_eq!(
            body("<table><colgroup><col></colgroup></table>"),
            "<table><colgroup><col></colgroup></table>"
        );
    }

    #[test]
    fn table_rows_clear_only_what_they_own() {
        // A cell in a nested table closes a row of *that* table — never the cell
        // the nested table is sitting in.
        assert_eq!(
            body("<table><tr><td><table><tr><td>x</table></table>"),
            "<table><tbody><tr><td><table><tbody><tr><td>x</td></tr></tbody></table>\
             </td></tr></tbody></table>"
        );
        // A `<colgroup>` is not part of the table context, so `<tr>` closes it and
        // the rows land in a `<tbody>` of their own.
        assert_eq!(
            body("<table><colgroup><col><col></colgroup><tr><td>x</table>"),
            "<table><colgroup><col><col></colgroup><tbody><tr><td>x</td></tr></tbody></table>"
        );
        // Text held back in a row belongs to the row it was typed in: one `<tbody>`
        // with one row, not an empty row and then the cell.
        assert_eq!(
            body("<table><tr>a<td>b</table>"),
            "a<table><tbody><tr><td>b</td></tr></tbody></table>"
        );
        // Characters held back in a table are still placed when the input stops.
        assert_eq!(body("<div><table></div>x"), "<div>x<table></table></div>");
    }

    #[test]
    fn a_formatting_element_outside_the_table_is_out_of_reach() {
        // The `<td>` puts a marker in the list of active formatting elements, and
        // the `<b>` sits behind it. The end tag falls back to the ordinary end-tag
        // walk, which stops at the `<td>`: the bold stays open and the cell reads
        // "23".
        assert_eq!(
            body("<b>1<table><tr><td>2</b>3</table>"),
            "<b>1<table><tbody><tr><td>23</td></tr></tbody></table></b>"
        );
        // Foster-parented bold in front of the table: `</b>` ends it there, and the
        // table keeps its rows.
        assert_eq!(
            body("<table><b>x</b><tr><td>y</table>"),
            "<b>x</b><table><tbody><tr><td>y</td></tr></tbody></table>"
        );
    }

    #[test]
    fn a_template_keeps_its_markup_to_itself() {
        // A template's content is parsed like body content, and stops with it: the
        // bold it opens never comes back out.
        assert_eq!(
            body("x<template>a<b>c</template>d"),
            "x<template>a<b>c</b></template>d"
        );
        assert_eq!(
            body("x<b>a<template>b</template>c</b>d"),
            "x<b>a<template>b</template>c</b>d"
        );
        // A table inside a template gets its rows inside the template.
        assert_eq!(
            body("x<template>a<table><tr><td>y</table></template>"),
            "x<template>a<table><tbody><tr><td>y</td></tr></tbody></table></template>"
        );
        // A row with no table of its own borrows the table rules, and the `<tbody>`
        // they build lands inside the template rather than around it.
        assert_eq!(
            body("x<template><tr><td>a</template>"),
            "x<template><tbody><tr><td>a</td></tr></tbody></template>"
        );
    }

    #[test]
    fn a_new_list_item_closes_the_open_paragraph() {
        // The implied end tags are generated whatever sits between the items, so the
        // second item is a sibling of the first, not of the paragraph.
        assert_eq!(
            body("<ul><li>a<p>b<li>c</ul>"),
            "<ul><li>a<p>b</p></li><li>c</li></ul>"
        );
        assert_eq!(
            body("<ul><li>a<div>x<li>b</ul>"),
            "<ul><li>a<div>x</div></li><li>b</li></ul>"
        );
        assert_eq!(
            body("<dl><dt>a<dd>b<dt>c</dl>"),
            "<dl><dt>a</dt><dd>b</dd><dt>c</dt></dl>"
        );
    }

    #[test]
    fn nested_links_are_closed_not_nested() {
        assert_eq!(
            body("<a href=1>one<a href=2>two</a>"),
            r#"<a href="1">one</a><a href="2">two</a>"#
        );
    }

    #[test]
    fn script_and_style_bodies_stay_whole() {
        // `<script>` is not a block: it stays inside the open `<p>`, and its body
        // arrives as a single token even though it contains a tag.
        assert_eq!(
            body("<p>x<script>var a = '<p>';</script>"),
            "<p>x<script>var a = '<p>';</script></p>"
        );
        assert_eq!(
            head("<style>a{color:red}</style>"),
            "<style>a{color:red}</style>"
        );
    }

    #[test]
    fn head_only_tags_move_up() {
        assert_eq!(
            head("<title>t</title><meta name=x content=y><link rel=stylesheet>"),
            r#"<title>t</title><meta name="x" content="y"><link rel="stylesheet">"#
        );
        // `<title>` is escapable raw text: a tag inside it is part of the title.
        assert_eq!(
            head("<title>a<meta x=1></title>"),
            "<title>a&lt;meta x=1&gt;</title>"
        );
    }

    #[test]
    fn comments_and_whitespace_are_kept_where_they_belong() {
        // A comment before any element belongs to the Document, not the body.
        assert!(whole("<!--c--><p>x").starts_with("<!--c--><html>"));
        assert_eq!(body("<p>x<!--c-->"), "<p>x<!--c--></p>");
        assert_eq!(
            body("<div>\n  <p>x</p>\n</div>"),
            "<div>\n  <p>x</p>\n</div>"
        );
    }

    #[test]
    fn explicit_prologue_tags_are_consumed() {
        // Every tag written out, as real pages write them: no parse errors, the
        // head stays in the head, and the `<html>` attributes land on the
        // document element.
        let src =
            "<!DOCTYPE html><html lang=en><head><title>t</title></head><body>hi</body></html>";
        let r = parse(src);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        assert_eq!(
            whole(src),
            "<!DOCTYPE html><html lang=\"en\"><head><title>t</title></head><body>hi</body></html>"
        );
        // `<body>` right after `</head>` is consumed too, attributes and all.
        assert_eq!(
            whole("<head></head><body onload=x>hi"),
            "<html><head></head><body onload=\"x\">hi</body></html>"
        );
        // `<head>` with attributes of its own keeps them.
        assert_eq!(
            whole("<html><head id=h><p>hi"),
            "<html><head id=\"h\"></head><body><p>hi</p></body></html>"
        );
        // Consuming `<body>` sets the frameset-ok flag to "not ok", so a
        // `<frameset>` arriving after an explicit body is refused.
        let r = parse("<head></head><body><frameset><frame src=a></frameset>");
        assert!(
            r.errors.iter().any(|e| e.msg == "unexpected-frameset"),
            "{:?}",
            r.errors
        );
        assert_eq!(
            whole("<head></head><body><frameset>"),
            "<html><head></head><body></body></html>"
        );
    }

    #[test]
    fn a_repeated_html_tag_merges_its_attributes() {
        // The second `<html>` is a parse error, and the attributes the element
        // lacks are copied onto the one already there.
        let r = parse("<html lang=en><html dir=rtl><p>hi");
        assert_eq!(r.errors.len(), 1, "{:?}", r.errors);
        assert_eq!(r.errors[0].msg, "nested-structural-tag");
        assert_eq!(
            whole("<html lang=en><html dir=rtl><p>hi"),
            "<html lang=\"en\" dir=\"rtl\"><head></head><body><p>hi</p></body></html>"
        );
        // An attribute the element already has is not overwritten.
        assert_eq!(
            whole("<html lang=en><html lang=fr>"),
            "<html lang=\"en\"><head></head><body></body></html>"
        );
    }

    #[test]
    fn a_select_holds_its_options() {
        assert_eq!(
            body("<select><option>a<option>b</select>"),
            "<select><option>a</option><option>b</option></select>"
        );
    }

    #[test]
    fn a_frameset_replaces_the_body() {
        // `<frameset>` after `</head>` hangs off `<html>` directly: the body the
        // parser conjured on the way is detached again because it holds nothing
        // but whitespace. There is no body in the result.
        assert_eq!(
            whole(
                "<!DOCTYPE html><html><head><title>t</title></head><frameset><frame src=a><frame src=b></frameset>"
            ),
            "<!DOCTYPE html><html><head><title>t</title></head><frameset><frame src=\"a\"><frame src=\"b\"></frameset></html>"
        );
        // The same document written without any of the implied tags.
        assert_eq!(
            whole("<title>t</title><frameset><frame src=a></frameset>"),
            "<html><head><title>t</title></head><frameset><frame src=\"a\"></frameset></html>"
        );
    }

    // ---- append new tests above this line ------------------------------
}
