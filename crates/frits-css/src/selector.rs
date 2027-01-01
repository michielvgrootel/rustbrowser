//! Selectors: the syntax tree, its specificity, and the matcher.
//!
//! Matching runs **right to left** — the right-most compound is the element
//! being tested, and only then are ancestors and siblings walked. That is the
//! direction that matters: the cascade asks "does this rule apply to this
//! element?", so starting at the left would walk the whole document to answer a
//! question that is usually settled by the first compound.
//!
//! [`Selector`]s are plain data: names are lowercase `String`s, compared against
//! the document's interned atoms at match time. That keeps a parsed sheet
//! reusable across documents and avoids leaking the parser's interner into the
//! DOM's.
//!
//! Pseudo-*elements* are parsed (so they cost the right specificity and do not
//! confuse the parser) but never match: `frits-layout` does not generate
//! `::before` boxes yet.

use frits_core::dom::{Document, NodeId, NodeKind, NULL};
use rustc_hash::FxHashSet;

/// How two adjacent compounds are related.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Combinator {
    /// `A B`
    Descendant,
    /// `A > B`
    Child,
    /// `A + B`
    Next,
    /// `A ~ B`
    Subsequent,
}

/// The operator of an attribute selector.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AttrOp {
    /// `[foo]`
    Exists,
    /// `[foo=v]`
    Eq,
    /// `[foo~=v]` — one whitespace-separated word.
    Includes,
    /// `[foo|=v]` — `v` or `v-`prefixed (language ranges).
    Dash,
    /// `[foo^=v]`
    Prefix,
    /// `[foo$=v]`
    Suffix,
    /// `[foo*=v]`
    Substring,
}

/// The `an+b` of the `:nth-*` family.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Nth {
    pub a: i32,
    pub b: i32,
}

impl Nth {
    /// Does the 1-based `index` sit on the `an+b` lattice (`n` = 0, 1, 2, …)?
    pub fn matches(&self, index: i32) -> bool {
        let d = index - self.b;
        if self.a == 0 {
            return d == 0;
        }
        d % self.a == 0 && d / self.a >= 0
    }

    /// `odd`, `even`, `3`, `2n+1`, `-n+3`, `n`.
    pub fn parse(s: &str) -> Option<Nth> {
        let t = s.trim().to_ascii_lowercase().replace(' ', "");
        match t.as_str() {
            "odd" => return Some(Nth { a: 2, b: 1 }),
            "even" => return Some(Nth { a: 2, b: 0 }),
            _ => {}
        }
        if let Some(pos) = t.find('n') {
            let (a_raw, rest) = (&t[..pos], &t[pos + 1..]);
            let a = match a_raw {
                "" => 1,
                "-" => -1,
                "+" => 1,
                other => other.parse::<i32>().ok()?,
            };
            let b = match rest {
                "" => 0,
                _ => rest.parse::<i32>().ok()?,
            };
            Some(Nth { a, b })
        } else {
            Some(Nth {
                a: 0,
                b: t.parse::<i32>().ok()?,
            })
        }
    }
}

/// A pseudo-class, or the subset of one we can answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Pseudo {
    Root,
    Empty,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthChild(Nth),
    NthLastChild(Nth),
    NthOfType(Nth),
    NthLastOfType(Nth),
    /// `:not(…)` — none of these may match.
    Not(Vec<Selector>),
    /// `:is(…)` / `:matches(…)`, specificity of its most specific argument.
    Is(Vec<Selector>),
    /// `:where(…)`, which contributes no specificity.
    Where(Vec<Selector>),
    /// `:has(…)`, optionally scoped by a leading combinator.
    Has(Option<Combinator>, Vec<Selector>),
    // ---- dynamic state, filled in by `frits-engine` through `MatchCtx` ----
    Hover,
    Active,
    Focus,
    FocusWithin,
    Visited,
    Link,
    AnyLink,
    Target,
    // ---- form state ----
    Checked,
    Disabled,
    Enabled,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    /// Anything we do not implement: never matches, still costs specificity.
    Unsupported(&'static str),
}

/// One simple selector inside a compound.
#[derive(Clone, Debug, PartialEq)]
pub enum Simple {
    /// `*`
    Universal,
    /// `div` — lowercase local name.
    Type(String),
    /// `#main`
    Id(String),
    /// `.card`
    Class(String),
    /// `[href^="https"]`
    Attr {
        name: String,
        op: AttrOp,
        value: String,
        insensitive: bool,
    },
    Pseudo(Pseudo),
    /// `::before` — parsed, counted, never matched.
    PseudoElement(String),
}

/// Simple selectors with no combinator between them: `.card.wide`, `a[href]`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    pub simples: Vec<Simple>,
}

impl Compound {
    pub fn matches_any(&self) -> bool {
        self.simples.is_empty() || self.simples.iter().all(|s| matches!(s, Simple::Universal))
    }
}

/// One compound selector plus the compounds it is anchored to.
///
/// `combinators[i]` sits between `parts[i]` and `parts[i + 1]`. A *relative*
/// selector (the argument of `:has(> .x)`) starts with an empty anchor compound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Selector {
    pub parts: Vec<Compound>,
    pub combinators: Vec<Combinator>,
    pub specificity: Specificity,
    /// `true` when a pseudo-element makes this selector unmatchable.
    pub pseudo_element: bool,
}

impl Selector {
    /// Parse one compound-free selector string; `None` when it is malformed.
    pub fn parse(s: &str) -> Option<Selector> {
        let mut p = SelParser {
            c: s.chars().collect(),
            i: 0,
        };
        let sel = p.selector()?;
        p.ws();
        if !p.at_end() && p.peek() != Some(',') {
            return None;
        }
        Some(sel)
    }

    /// A comma-separated selector list; malformed members are dropped, which is
    /// what a browser does with `a, b!!, c { … }`.
    pub fn parse_list(s: &str) -> Vec<Selector> {
        let mut out = Vec::new();
        for part in crate::values::split_top(s, ',') {
            if let Some(sel) = Selector::parse(part) {
                if !sel.parts.is_empty() {
                    out.push(sel);
                }
            }
        }
        out
    }

    /// The leading combinator of a relative selector, if it has one.
    pub fn relative(&self) -> Option<Combinator> {
        if self.parts.first().is_some_and(|c| c.simples.is_empty()) {
            self.combinators.first().copied()
        } else {
            None
        }
    }

    /// The right-most compound — the one the tested element must satisfy.
    pub fn subject(&self) -> Option<&Compound> {
        self.parts.last()
    }
}

/// `(ids, classes, types)` packed into one comparable integer.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Specificity {
    pub ids: u32,
    pub classes: u32,
    pub types: u32,
}

impl Specificity {
    /// Sortable key. Two components may not exceed 1000 in practice, which is
    /// the same cap browsers use before specificity overflows.
    pub fn key(self) -> u64 {
        (self.ids as u64) << 40 | (self.classes as u64) << 20 | self.types as u64
    }

    fn add(&mut self, other: Specificity) {
        self.ids += other.ids;
        self.classes += other.classes;
        self.types += other.types;
    }

    /// Specificity of a selector list, i.e. of its most specific member.
    fn max_of(list: &[Selector]) -> Specificity {
        list.iter()
            .map(|s| s.specificity)
            .max_by_key(|s| s.key())
            .unwrap_or_default()
    }
}

// ------------------------------------------------------------- parsing

struct SelParser {
    c: Vec<char>,
    i: usize,
}

impl SelParser {
    fn ws(&mut self) {
        while self.i < self.c.len() && self.c[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }

    fn peek2(&self) -> Option<char> {
        self.c.get(self.i + 1).copied()
    }

    fn at_end(&self) -> bool {
        self.i >= self.c.len()
    }

    fn combinator(&mut self) -> Option<Combinator> {
        let c = self.peek()?;
        let comb = match c {
            '>' => Combinator::Child,
            '+' => Combinator::Next,
            '~' => Combinator::Subsequent,
            _ => return None,
        };
        self.i += 1;
        Some(comb)
    }

    fn ident_start(c: char) -> bool {
        c.is_alphanumeric() || c == '-' || c == '_' || c == '\\'
    }

    /// An identifier, resolving the `\.` escape that class names like
    /// `.foo\.bar` use.
    fn ident(&mut self) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == '\\' {
                self.i += 1;
                if let Some(e) = self.peek() {
                    out.push(e);
                    self.i += 1;
                }
                continue;
            }
            if c.is_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
                out.push(c);
                self.i += 1;
            } else {
                break;
            }
        }
        out
    }
    /// `A > B .c` — one selector, stopping at `,`, `{` or the end.
    fn selector(&mut self) -> Option<Selector> {
        let mut parts: Vec<Compound> = Vec::new();
        let mut combs: Vec<Combinator> = Vec::new();
        self.ws();
        // A relative selector (`:has(> .x)`) starts with a combinator; the empty
        // first compound is the anchor the caller substitutes.
        if matches!(self.peek(), Some('>') | Some('+') | Some('~')) {
            parts.push(Compound::default());
            combs.push(self.combinator()?);
            self.ws();
        }
        loop {
            let before = self.i;
            let comp = self.compound()?;
            parts.push(comp);
            self.ws();
            match self.peek() {
                None | Some(',') | Some('{') => break,
                _ => match self.combinator() {
                    Some(c) => {
                        self.ws();
                        // A trailing combinator (`a >`) makes the selector
                        // invalid; the caller drops that list member.
                        if self.at_end() || matches!(self.peek(), Some(',') | Some('{')) {
                            return None;
                        }
                        combs.push(c);
                    }
                    None => combs.push(Combinator::Descendant),
                },
            }
            if self.i == before {
                // Nothing was consumed this turn: the character in the way (`!`,
                // a stray BOM, …) is one no compound can read and no combinator
                // accepts, so the loop would start over at the same position and
                // spin forever. The selector is malformed; the caller drops it.
                return None;
            }
        }
        if parts.is_empty() || parts.iter().all(|c| c.simples.is_empty()) {
            return None;
        }
        let mut specificity = Specificity::default();
        let mut pseudo_element = false;
        for (idx, comp) in parts.iter().enumerate() {
            // The empty anchor of a relative selector carries no specificity.
            if idx == 0 && comp.simples.is_empty() {
                continue;
            }
            for s in &comp.simples {
                match s {
                    Simple::Id(_) => specificity.ids += 1,
                    Simple::Class(_) | Simple::Attr { .. } => specificity.classes += 1,
                    Simple::Type(_) => specificity.types += 1,
                    Simple::Pseudo(p) => match p {
                        Pseudo::Where(_) => {}
                        Pseudo::Not(list) | Pseudo::Is(list) | Pseudo::Has(_, list) => {
                            specificity.add(Specificity::max_of(list))
                        }
                        _ => specificity.classes += 1,
                    },
                    Simple::PseudoElement(_) => {
                        specificity.types += 1;
                        pseudo_element = true;
                    }
                    Simple::Universal => {}
                }
            }
        }
        Some(Selector {
            parts,
            combinators: combs,
            specificity,
            pseudo_element,
        })
    }

    fn compound(&mut self) -> Option<Compound> {
        let mut simples = Vec::new();
        loop {
            match self.peek() {
                Some('*') => {
                    self.i += 1;
                    simples.push(Simple::Universal);
                }
                Some('#') => {
                    self.i += 1;
                    let name = self.ident();
                    if name.is_empty() {
                        return None;
                    }
                    simples.push(Simple::Id(name));
                }
                Some('.') => {
                    self.i += 1;
                    let name = self.ident();
                    if name.is_empty() {
                        return None;
                    }
                    simples.push(Simple::Class(name));
                }
                Some('[') => {
                    self.i += 1;
                    simples.push(self.attribute()?);
                }
                Some(':') => {
                    if self.peek2() == Some(':') {
                        self.i += 2;
                        let name = self.ident().to_ascii_lowercase();
                        if name.is_empty() {
                            return None;
                        }
                        self.skip_args();
                        simples.push(Simple::PseudoElement(name));
                    } else {
                        self.i += 1;
                        simples.push(self.pseudo_class()?);
                    }
                }
                Some(c) if Self::ident_start(c) => {
                    let name = self.ident().to_ascii_lowercase();
                    if name.is_empty() {
                        return None;
                    }
                    simples.push(Simple::Type(name));
                }
                _ => break,
            }
        }
        Some(Compound { simples })
    }

    /// Drop `(…)` after a pseudo-element we do not resolve.
    fn skip_args(&mut self) {
        if self.peek() != Some('(') {
            return;
        }
        let mut depth = 0usize;
        while let Some(c) = self.peek() {
            self.i += 1;
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    /// `[href^="https" i]`, from just past the `[` to just past the `]`.
    fn attribute(&mut self) -> Option<Simple> {
        self.ws();
        let name = self.ident().to_ascii_lowercase();
        if name.is_empty() {
            return None;
        }
        self.ws();
        if self.peek() == Some(']') {
            self.i += 1;
            return Some(Simple::Attr {
                name,
                op: AttrOp::Exists,
                value: String::new(),
                insensitive: false,
            });
        }
        // `=` is one character, every other operator two — skipping the wrong
        // width would silently eat the first character of the value.
        let (op, w) = match (self.peek(), self.peek2()) {
            (Some('='), _) => (AttrOp::Eq, 1),
            (Some('~'), Some('=')) => (AttrOp::Includes, 2),
            (Some('|'), Some('=')) => (AttrOp::Dash, 2),
            (Some('^'), Some('=')) => (AttrOp::Prefix, 2),
            (Some('$'), Some('=')) => (AttrOp::Suffix, 2),
            (Some('*'), Some('=')) => (AttrOp::Substring, 2),
            _ => return None,
        };
        self.i += w;
        self.ws();
        let value = match self.peek() {
            Some('"') | Some('\'') => {
                let q = self.c[self.i];
                self.i += 1;
                let mut v = String::new();
                while let Some(c) = self.peek() {
                    self.i += 1;
                    if c == q {
                        break;
                    }
                    v.push(c);
                }
                v
            }
            _ => self.ident(),
        };
        self.ws();
        let mut insensitive = false;
        if matches!(self.peek(), Some('i') | Some('I') | Some('s') | Some('S')) {
            insensitive = matches!(self.peek(), Some('i') | Some('I'));
            self.i += 1;
            self.ws();
        }
        if self.peek() != Some(']') {
            return None;
        }
        self.i += 1;
        Some(Simple::Attr {
            name,
            op,
            value,
            insensitive,
        })
    }

    /// The argument list of a functional pseudo-class, `(` already consumed.
    fn args(&mut self) -> String {
        let mut out = String::new();
        let mut depth = 1usize;
        let mut quote: Option<char> = None;
        while let Some(c) = self.peek() {
            self.i += 1;
            if let Some(q) = quote {
                out.push(c);
                if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '(' => {
                    depth += 1;
                    out.push('(');
                }
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(')');
                }
                '"' | '\'' => {
                    quote = Some(c);
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        out
    }

    fn pseudo_class(&mut self) -> Option<Simple> {
        let name = self.ident().to_ascii_lowercase();
        if name.is_empty() {
            return None;
        }
        let arg = if self.peek() == Some('(') {
            self.i += 1;
            self.args()
        } else {
            String::new()
        };
        let list = |a: &str| Selector::parse_list(a);
        let p = match name.as_str() {
            "root" => Pseudo::Root,
            "empty" => Pseudo::Empty,
            "first-child" => Pseudo::FirstChild,
            "last-child" => Pseudo::LastChild,
            "only-child" => Pseudo::OnlyChild,
            "first-of-type" => Pseudo::FirstOfType,
            "last-of-type" => Pseudo::LastOfType,
            "only-of-type" => Pseudo::OnlyOfType,
            "nth-child" => Pseudo::NthChild(Nth::parse(&arg)?),
            "nth-last-child" => Pseudo::NthLastChild(Nth::parse(&arg)?),
            "nth-of-type" => Pseudo::NthOfType(Nth::parse(&arg)?),
            "nth-last-of-type" => Pseudo::NthLastOfType(Nth::parse(&arg)?),
            "not" => Pseudo::Not(list(&arg)),
            "is" | "matches" | "any" => Pseudo::Is(list(&arg)),
            "where" => Pseudo::Where(list(&arg)),
            "has" => {
                let sels = list(&arg);
                let comb = sels.first().and_then(|s| s.relative());
                Pseudo::Has(comb, sels)
            }
            "hover" => Pseudo::Hover,
            "active" => Pseudo::Active,
            "focus" => Pseudo::Focus,
            "focus-visible" | "focus-ring" => Pseudo::Focus,
            "focus-within" => Pseudo::FocusWithin,
            "visited" => Pseudo::Visited,
            "link" => Pseudo::Link,
            "any-link" => Pseudo::AnyLink,
            "target" => Pseudo::Target,
            "checked" => Pseudo::Checked,
            "disabled" => Pseudo::Disabled,
            "enabled" => Pseudo::Enabled,
            "required" => Pseudo::Required,
            "optional" => Pseudo::Optional,
            "read-only" => Pseudo::ReadOnly,
            "read-write" => Pseudo::ReadWrite,
            // `:before`/`:after`/`:first-line` written with one colon.
            "before" | "after" | "backdrop" | "first-line" | "first-letter" | "selection"
            | "placeholder" => {
                return Some(Simple::PseudoElement(name));
            }
            other => {
                // Vendor-prefixed and unknown pseudo-classes must not match, but
                // must not invalidate the whole rule either.
                Pseudo::Unsupported(static_vendor(other))
            }
        };
        Some(Simple::Pseudo(p))
    }
}

// ------------------------------------------------------------- matching

/// Names of the pseudo-classes we keep as diagnostics without owning a string.
fn static_vendor(name: &str) -> &'static str {
    if name.starts_with("-moz") {
        "-moz-*"
    } else if name.starts_with("-webkit") {
        "-webkit-*"
    } else if name.starts_with("-ms-") || name.starts_with("-o-") {
        "prefixed"
    } else {
        "unknown"
    }
}

/// What a selector may ask about that is not in the tree: the interaction state
/// the engine maintains, plus the document's mode.
///
/// `hover` holds every element under the pointer *including its ancestors*,
/// because hovering a `<span>` hovers its `<a>` too; letting the engine write
/// the chain once keeps the matcher free of upward walks.
#[derive(Default, Debug, Clone)]
pub struct MatchCtx {
    pub hover: FxHashSet<NodeId>,
    pub active: Option<NodeId>,
    pub focus: Option<NodeId>,
    /// `id` of the fragment referrer, for `:target`.
    pub target: Option<String>,
    /// `href`s already visited, for `:visited`.
    pub visited: FxHashSet<String>,
    /// Quirks mode makes attribute-value matching case-insensitive for `id` and
    /// `class`, which is the one quirks behaviour the cascade cares about.
    pub quirks: bool,
}

impl MatchCtx {
    pub fn hover_chain(doc: &Document, node: NodeId) -> FxHashSet<NodeId> {
        let mut set = FxHashSet::default();
        set.insert(node);
        for a in doc.ancestors(node) {
            set.insert(a);
        }
        set
    }
}

/// Does `node` match `sel`?
pub fn matches(doc: &Document, sel: &Selector, node: NodeId, ctx: &MatchCtx) -> bool {
    if sel.pseudo_element || sel.parts.is_empty() {
        return false;
    }
    walk(doc, sel, sel.parts.len() - 1, node, ctx, None)
}

/// Right-to-left walk. `anchor` is the element a relative selector (`:has(…)`)
/// was resolved against: the walk may not escape above it.
fn walk(
    doc: &Document,
    sel: &Selector,
    pi: usize,
    node: NodeId,
    ctx: &MatchCtx,
    anchor: Option<NodeId>,
) -> bool {
    let comp = &sel.parts[pi];
    // The empty first compound of a relative selector *is* the anchor.
    if pi == 0 && comp.matches_any() && sel.relative().is_some() {
        return anchor == Some(node);
    }
    if !compound_matches(doc, comp, node, ctx) {
        return false;
    }
    if pi == 0 {
        return true;
    }
    let comb = sel.combinators[pi - 1];
    let up = |cand: NodeId| walk(doc, sel, pi - 1, cand, ctx, anchor);
    let n = match doc.node(node) {
        Some(n) => n,
        None => return false,
    };
    match comb {
        Combinator::Descendant => {
            let mut p = n.parent;
            while !p.is_null() {
                if up(p) {
                    return true;
                }
                p = match doc.node(p) {
                    Some(x) => x.parent,
                    None => break,
                };
            }
            false
        }
        Combinator::Child => !n.parent.is_null() && up(n.parent),
        // Right to left means `A + B` and `A ~ B` look *backwards* for A.
        Combinator::Next => {
            let p = prev_element(doc, node);
            !p.is_null() && up(p)
        }
        Combinator::Subsequent => {
            let mut p = prev_element(doc, node);
            while !p.is_null() {
                if up(p) {
                    return true;
                }
                p = prev_element(doc, p);
            }
            false
        }
    }
}

/// Previous sibling that is an element (`A + B` skips text nodes).
fn prev_element(doc: &Document, node: NodeId) -> NodeId {
    let mut cur = match doc.node(node) {
        Some(n) => n.prev,
        None => return NULL,
    };
    while !cur.is_null() {
        if doc.node(cur).is_some_and(|n| n.kind == NodeKind::Element) {
            return cur;
        }
        cur = match doc.node(cur) {
            Some(x) => x.prev,
            None => return NULL,
        };
    }
    NULL
}

fn next_element(doc: &Document, node: NodeId) -> NodeId {
    let mut cur = match doc.node(node) {
        Some(n) => n.next,
        None => return NULL,
    };
    while !cur.is_null() {
        if doc.node(cur).is_some_and(|n| n.kind == NodeKind::Element) {
            return cur;
        }
        cur = match doc.node(cur) {
            Some(x) => x.next,
            None => return NULL,
        };
    }
    NULL
}

fn compound_matches(doc: &Document, comp: &Compound, node: NodeId, ctx: &MatchCtx) -> bool {
    doc.node(node).is_some_and(|n| n.kind == NodeKind::Element)
        && comp
            .simples
            .iter()
            .all(|s| simple_matches(doc, s, node, ctx))
}

/// Attribute value by (lowercase) name. HTML lowercases names at parse time, so
/// a plain intern-then-look-up is enough.
pub fn attr<'a>(doc: &'a Document, node: NodeId, name: &str) -> Option<&'a str> {
    let atom = doc.lookup(name)?;
    doc.attr(node, atom)
}

fn class_is(doc: &Document, node: NodeId, want: &str, case_ins: bool) -> bool {
    if case_ins {
        return attr(doc, node, "class").is_some_and(|v| {
            v.split_ascii_whitespace()
                .any(|c| c.eq_ignore_ascii_case(want))
        });
    }
    match doc.lookup(want) {
        // A class nobody in the document uses was never interned.
        Some(a) => doc.has_class(node, a),
        None => false,
    }
}

fn id_is(doc: &Document, node: NodeId, want: &str, case_ins: bool) -> bool {
    if case_ins {
        return attr(doc, node, "id").is_some_and(|v| v.eq_ignore_ascii_case(want));
    }
    match doc.lookup(want) {
        Some(a) => doc.node(node).and_then(|n| n.id_attr) == Some(a),
        None => false,
    }
}

fn simple_matches(doc: &Document, s: &Simple, node: NodeId, ctx: &MatchCtx) -> bool {
    let n = match doc.node(node) {
        Some(n) => n,
        None => return false,
    };
    match s {
        Simple::Universal => true,
        Simple::Type(t) => doc.atom(n.tag) == t.as_str(),
        Simple::Id(id) => id_is(doc, node, id, ctx.quirks),
        Simple::Class(c) => class_is(doc, node, c, ctx.quirks),
        Simple::Attr {
            name,
            op,
            value,
            insensitive,
        } => attr_match(doc, node, name, *op, value, *insensitive || ctx.quirks),
        Simple::Pseudo(p) => pseudo_matches(doc, p, node, ctx),
        Simple::PseudoElement(_) => false,
    }
}

fn attr_match(doc: &Document, node: NodeId, name: &str, op: AttrOp, want: &str, ins: bool) -> bool {
    let Some(v) = attr(doc, node, name) else {
        return false;
    };
    if op == AttrOp::Exists {
        return true;
    }
    let eq = |a: &str, b: &str| a == b || (ins && a.eq_ignore_ascii_case(b));
    match op {
        AttrOp::Exists => true,
        AttrOp::Eq => eq(v, want),
        AttrOp::Includes => !want.is_empty() && v.split_ascii_whitespace().any(|w| eq(w, want)),
        AttrOp::Dash => {
            eq(v, want)
                || (v.len() > want.len()
                    && eq(&v[..want.len()], want)
                    && v.as_bytes()[want.len()] == b'-')
        }
        AttrOp::Prefix => {
            v.starts_with(want)
                || (ins
                    && v.to_ascii_lowercase()
                        .starts_with(&want.to_ascii_lowercase()))
        }
        AttrOp::Suffix => {
            v.ends_with(want)
                || (ins && v.to_ascii_lowercase().ends_with(&want.to_ascii_lowercase()))
        }
        AttrOp::Substring => {
            v.contains(want) || (ins && v.to_ascii_lowercase().contains(&want.to_ascii_lowercase()))
        }
    }
}

fn tag(doc: &Document, node: NodeId) -> &str {
    doc.tag_of(node).map(|a| doc.atom(a)).unwrap_or("")
}

fn has(doc: &Document, node: NodeId, name: &str) -> bool {
    attr(doc, node, name).is_some()
}

fn element_children(doc: &Document, node: NodeId) -> Vec<NodeId> {
    doc.children(node)
        .into_iter()
        .filter(|id| doc.node(*id).is_some_and(|n| n.kind == NodeKind::Element))
        .collect()
}

/// 0-based position among same-tag element siblings, for `:nth-of-type`.
fn index_of_type(doc: &Document, node: NodeId) -> usize {
    let t = tag(doc, node);
    let mut cur = prev_element(doc, node);
    let mut idx = 0;
    while !cur.is_null() {
        if tag(doc, cur) == t {
            idx += 1;
        }
        cur = prev_element(doc, cur);
    }
    idx
}

fn elements_after_type(doc: &Document, node: NodeId) -> usize {
    let t = tag(doc, node);
    let mut cur = next_element(doc, node);
    let mut idx = 0;
    while !cur.is_null() {
        if tag(doc, cur) == t {
            idx += 1;
        }
        cur = next_element(doc, cur);
    }
    idx
}

/// `a[href]`/`area[href]`/`link[href]` — the link-ish elements.
fn link_href(doc: &Document, node: NodeId) -> Option<&str> {
    match tag(doc, node) {
        "a" | "area" | "link" => attr(doc, node, "href"),
        _ => None,
    }
}

fn is_form_field(t: &str) -> bool {
    matches!(t, "input" | "select" | "textarea" | "button")
}

fn is_form_element(t: &str) -> bool {
    matches!(
        t,
        "input" | "select" | "textarea" | "button" | "option" | "optgroup" | "fieldset"
    )
}

fn in_disabled_fieldset(doc: &Document, node: NodeId) -> bool {
    doc.ancestors(node).iter().any(|a| {
        doc.node(*a).is_some_and(|n| n.kind == NodeKind::Element)
            && tag(doc, *a) == "fieldset"
            && has(doc, *a, "disabled")
    })
}

fn is_disabled(doc: &Document, node: NodeId) -> bool {
    let t = tag(doc, node);
    is_form_element(t) && (has(doc, node, "disabled") || in_disabled_fieldset(doc, node))
}

fn is_checked(doc: &Document, node: NodeId) -> bool {
    match tag(doc, node) {
        "input" => has(doc, node, "checked"),
        "option" => has(doc, node, "selected"),
        _ => false,
    }
}

fn is_content_editable(doc: &Document, node: NodeId) -> bool {
    for current in std::iter::once(node).chain(doc.ancestors(node)) {
        if !doc
            .node(current)
            .is_some_and(|n| n.kind == NodeKind::Element)
        {
            break;
        }
        if let Some(value) = attr(doc, current, "contenteditable") {
            if value.is_empty()
                || value.eq_ignore_ascii_case("true")
                || value.eq_ignore_ascii_case("plaintext-only")
            {
                return true;
            }
            if value.eq_ignore_ascii_case("false") {
                return false;
            }
        }
    }
    false
}

fn is_read_write(doc: &Document, node: NodeId) -> bool {
    let tag = tag(doc, node);
    if matches!(tag, "input" | "textarea") {
        return !has(doc, node, "readonly")
            && !is_disabled(doc, node)
            && !attr(doc, node, "type").is_some_and(|value| value.eq_ignore_ascii_case("hidden"));
    }
    is_content_editable(doc, node)
}

fn pseudo_matches(doc: &Document, p: &Pseudo, node: NodeId, ctx: &MatchCtx) -> bool {
    let n = match doc.node(node) {
        Some(n) => n,
        None => return false,
    };
    match p {
        Pseudo::Root => doc
            .node(n.parent)
            .is_some_and(|pa| pa.kind == NodeKind::Document),
        Pseudo::Empty => {
            // Level 4: any element or text child makes it non-empty; comments
            // and doctypes do not.
            let mut c = n.first;
            while !c.is_null() {
                if let Some(ch) = doc.node(c) {
                    if ch.kind == NodeKind::Element || ch.kind == NodeKind::Text {
                        return false;
                    }
                    c = ch.next;
                } else {
                    break;
                }
            }
            true
        }
        Pseudo::FirstChild => prev_element(doc, node).is_null(),
        Pseudo::LastChild => next_element(doc, node).is_null(),
        Pseudo::OnlyChild => prev_element(doc, node).is_null() && next_element(doc, node).is_null(),
        Pseudo::FirstOfType => index_of_type(doc, node) == 0,
        Pseudo::LastOfType => elements_after_type(doc, node) == 0,
        Pseudo::OnlyOfType => index_of_type(doc, node) == 0 && elements_after_type(doc, node) == 0,
        Pseudo::NthChild(k) => k.matches(doc.element_index(node) as i32 + 1),
        Pseudo::NthLastChild(k) => k.matches(doc.elements_after(node) as i32 + 1),
        Pseudo::NthOfType(k) => k.matches(index_of_type(doc, node) as i32 + 1),
        Pseudo::NthLastOfType(k) => k.matches(elements_after_type(doc, node) as i32 + 1),
        Pseudo::Not(list) => !list.iter().any(|s| inner_matches(doc, s, node, ctx)),
        Pseudo::Is(list) | Pseudo::Where(list) => {
            list.iter().any(|s| inner_matches(doc, s, node, ctx))
        }
        Pseudo::Has(comb, list) => has_matches(doc, *comb, list, node, ctx),
        Pseudo::Hover => ctx.hover.contains(&node),
        Pseudo::Active => ctx.active == Some(node),
        Pseudo::Focus => ctx.focus == Some(node),
        Pseudo::FocusWithin => ctx
            .focus
            .is_some_and(|f| f == node || doc.ancestors(f).contains(&node)),
        Pseudo::Link => link_href(doc, node).is_some_and(|h| !ctx.visited.contains(h)),
        Pseudo::Visited => link_href(doc, node).is_some_and(|h| ctx.visited.contains(h)),
        Pseudo::AnyLink => link_href(doc, node).is_some(),
        Pseudo::Target => {
            attr(doc, node, "id").is_some_and(|id| ctx.target.as_deref().is_some_and(|t| t == id))
        }
        Pseudo::Checked => is_checked(doc, node),
        Pseudo::Disabled => is_disabled(doc, node),
        Pseudo::Enabled => is_form_element(tag(doc, node)) && !is_disabled(doc, node),
        Pseudo::Required => is_form_field(tag(doc, node)) && has(doc, node, "required"),
        Pseudo::Optional => is_form_field(tag(doc, node)) && !has(doc, node, "required"),
        Pseudo::ReadOnly => !is_read_write(doc, node),
        Pseudo::ReadWrite => is_read_write(doc, node),
        Pseudo::Unsupported(_) => false,
    }
}

/// `:not()`/`:is()`/`:where()` take a full selector list and test it here.
fn inner_matches(doc: &Document, sel: &Selector, node: NodeId, ctx: &MatchCtx) -> bool {
    if sel.pseudo_element || sel.parts.is_empty() {
        return false;
    }
    walk(doc, sel, sel.parts.len() - 1, node, ctx, Some(node))
}

/// `:has(…)`: the argument selector must match somewhere in the element's
/// future, never above it — hence `anchor`.
fn has_matches(
    doc: &Document,
    comb: Option<Combinator>,
    list: &[Selector],
    node: NodeId,
    ctx: &MatchCtx,
) -> bool {
    if list.is_empty() {
        return false;
    }
    let mut candidates: Vec<NodeId> = Vec::new();
    match comb {
        Some(Combinator::Child) => candidates.extend(element_children(doc, node)),
        Some(Combinator::Next) => {
            let nxt = next_element(doc, node);
            if !nxt.is_null() {
                candidates.push(nxt);
            }
        }
        Some(Combinator::Subsequent) => {
            let mut cur = doc.node(node).map(|n| n.next).unwrap_or(NULL);
            while !cur.is_null() {
                if doc.node(cur).is_some_and(|c| c.kind == NodeKind::Element) {
                    candidates.push(cur);
                }
                cur = doc.node(cur).map(|c| c.next).unwrap_or(NULL);
            }
        }
        // No combinator means "anywhere below".
        _ => candidates.extend(
            doc.descendants(node)
                .into_iter()
                .filter(|d| doc.node(*d).is_some_and(|c| c.kind == NodeKind::Element)),
        ),
    }
    candidates.iter().any(|c| {
        list.iter()
            .any(|s| !s.parts.is_empty() && walk(doc, s, s.parts.len() - 1, *c, ctx, Some(node)))
    })
}

/// The index the cascade buckets a rule under, taken from the subject so that
/// fetching the rules for one element is a hash lookup.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Id(String),
    Class(String),
    Tag(String),
}

/// `None` for selectors that cannot be bucketed (`*`, `:not(.x)`, `:root`) —
/// those live in the universal bucket and are tested against every element.
pub fn key_of(sel: &Selector) -> Option<Key> {
    if sel.pseudo_element {
        return None;
    }
    let subject = sel.subject()?;
    let mut class = None;
    let mut tag = None;
    for s in &subject.simples {
        match s {
            Simple::Id(id) => return Some(Key::Id(id.clone())),
            Simple::Class(c) => class = Some(c.clone()),
            Simple::Type(t) => tag = Some(t.clone()),
            _ => {}
        }
    }
    class.map(Key::Class).or_else(|| tag.map(Key::Tag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_html::parse;

    fn doc(src: &str) -> Document {
        parse(src).doc
    }

    fn sel(s: &str) -> Selector {
        Selector::parse_list(s).remove(0)
    }

    fn first(d: &Document, tag: &str) -> NodeId {
        *d.descendants(NodeId::ROOT)
            .iter()
            .find(|id| d.tag_of(**id).is_some_and(|a| d.atom(a) == tag))
            .unwrap_or_else(|| panic!("<{tag}> not found"))
    }

    fn all(d: &Document, tag: &str) -> Vec<NodeId> {
        d.descendants(NodeId::ROOT)
            .into_iter()
            .filter(|id| d.tag_of(*id).is_some_and(|a| d.atom(a) == tag))
            .collect()
    }

    fn hit(d: &Document, s: &str, node: NodeId) -> bool {
        matches(d, &sel(s), node, &MatchCtx::default())
    }

    const PAGE: &str = "<ul id=nav class=list><li class=first>a<li><b>x</b><li class=last></ul>\
        <p data-kind=home-page>text <span>inner</span></p>\
        <a href=/x>l</a><a href=/y>l</a>\
        <input disabled><input required><input readonly>\
        <fieldset disabled><input id=inside></fieldset>";

    #[test]
    fn specificity_counts_the_right_things() {
        let sp = |s: &str| sel(s).specificity;
        assert_eq!(
            sp("#main"),
            Specificity {
                ids: 1,
                classes: 0,
                types: 0
            }
        );
        assert_eq!(
            sp("ul li.red"),
            Specificity {
                ids: 0,
                classes: 1,
                types: 2
            }
        );
        assert_eq!(
            sp("li:nth-child(2n+1)"),
            Specificity {
                ids: 0,
                classes: 1,
                types: 1
            }
        );
        assert_eq!(
            sp("a[href^=http] > b"),
            Specificity {
                ids: 0,
                classes: 1,
                types: 2
            }
        );
        // `:where()` is free; `:is()` takes the most specific argument.
        assert_eq!(
            sp(":where(.x) #y"),
            Specificity {
                ids: 1,
                classes: 0,
                types: 0
            }
        );
        assert_eq!(
            sp(":is(.a, #b)"),
            Specificity {
                ids: 1,
                classes: 0,
                types: 0
            }
        );
        assert_eq!(
            sp("div::before"),
            Specificity {
                ids: 0,
                classes: 0,
                types: 2
            }
        );
        assert!(sel("div::before").pseudo_element);
        // The packed key orders by component, not by field order.
        assert!(sp("#a").key() > sp(".b.c.d").key());
    }

    #[test]
    fn compounds_and_combinators() {
        let d = doc(PAGE);
        let lis = all(&d, "li");
        let ul = first(&d, "ul");
        let b = first(&d, "b");
        let p = first(&d, "p");
        let span = first(&d, "span");

        assert!(hit(&d, "#nav", ul));
        assert!(hit(&d, "ul.list#nav", ul));
        assert!(hit(&d, "#nav > li", lis[0]));
        assert!(
            !hit(&d, "#nav > b", b),
            "the child combinator may not skip a level"
        );
        assert!(
            hit(&d, "#nav b", b),
            "the descendant combinator walks up through li"
        );
        assert!(
            hit(&d, "li + li", lis[1]),
            "text siblings must not break A + B"
        );
        assert!(!hit(&d, "li + li", lis[0]));
        assert!(hit(&d, "li ~ li", lis[2]));
        assert!(hit(&d, "li.first", lis[0]));
        assert!(!hit(&d, "li.first", lis[1]));
        assert!(hit(&d, "[data-kind|=home]", p));
        assert!(hit(&d, "[data-kind*=page] span", span));
        // `=` is a one-character operator, and a value containing `/` has to be
        // quoted because CSS unquoted attribute values are `<ident>`s.
        let links = all(&d, "a");
        assert!(hit(&d, "a[href=\"/x\"]", links[0]));
        assert!(hit(&d, "[href=\"/y\"]", links[1]));
        assert!(hit(&d, "[href$=\"y\"]", links[1]));
        assert!(!hit(&d, "[href=\"y\"]", links[1]));
        assert!(Selector::parse("[href=/x]").is_none());
        assert!(hit(&d, "[data-kind=HOME-PAGE i]", p));
        assert!(!hit(&d, "[data-kind=HOME-PAGE]", p));
        assert!(hit(&d, "p :is(span, em)", span));
        assert!(hit(&d, "*", p));
        assert!(!hit(&d, "div", p));
    }
    #[test]
    fn structural_pseudo_classes() {
        let d = doc(PAGE);
        let lis = all(&d, "li");
        assert!(hit(&d, "li:first-child", lis[0]));
        assert!(!hit(&d, "li:first-child", lis[1]));
        assert!(hit(&d, "li:last-child", lis[2]));
        assert!(hit(&d, "li:nth-child(2)", lis[1]));
        assert!(hit(&d, "li:nth-child(odd)", lis[2]));
        assert!(!hit(&d, "li:nth-child(even)", lis[0]));
        assert!(hit(&d, "li:nth-last-child(1)", lis[2]));
        assert!(hit(&d, "li:nth-child(-n+2)", lis[1]));
        assert!(!hit(&d, "li:nth-child(-n+2)", lis[2]));
        assert!(!hit(&d, "li:only-child", lis[0]));
        assert!(hit(&d, "b:only-of-type", first(&d, "b")));
        let html = first(&d, "html");
        assert!(hit(&d, ":root", html));
        assert!(!hit(&d, ":root", first(&d, "ul")));
        assert!(hit(&d, "li:empty", lis[2]), "class=last has no children");
        assert!(!hit(&d, "li:empty", lis[0]), "text counts as content");
    }

    #[test]
    fn logical_pseudo_classes_and_has() {
        let d = doc(PAGE);
        let lis = all(&d, "li");
        let ul = first(&d, "ul");
        let p = first(&d, "p");
        assert!(hit(&d, "li:not(.first)", lis[1]));
        assert!(!hit(&d, "li:not(.first)", lis[0]));
        assert!(hit(&d, "li:not([class])", lis[1]));
        assert!(
            hit(&d, "ul:has(b)", ul),
            "an element nested below still counts"
        );
        assert!(hit(&d, "ul:has(> li)", ul));
        assert!(
            !hit(&d, "p:has(> b)", p),
            "the walk may not escape the anchor"
        );
        assert!(!hit(&d, "b:has(> ul)", first(&d, "b")), "nor look upwards");
        assert!(hit(&d, "p:has(> span)", p));
        assert!(hit(&d, "li:has(+ li)", lis[0]));
        assert!(!hit(&d, "li:has(+ li)", lis[2]));
        assert!(hit(&d, "li:is(.first, .last)", lis[2]));
        assert!(hit(&d, "li:where(.first)", lis[0]));
    }

    #[test]
    fn state_pseudo_classes() {
        let d = doc(PAGE);
        let inputs = all(&d, "input");
        let links = all(&d, "a");
        let ctx = MatchCtx {
            hover: MatchCtx::hover_chain(&d, links[0]),
            focus: Some(links[1]),
            target: Some("inside".into()),
            visited: ["/y".to_string()].into_iter().collect(),
            ..MatchCtx::default()
        };
        let m = |s: &str, n: NodeId| matches(&d, &sel(s), n, &ctx);

        assert!(m("a:hover", links[0]));
        assert!(
            m("body:hover", first(&d, "body")),
            "hover propagates to ancestors"
        );
        assert!(
            m("p ~ a:hover", links[0]),
            "the sibling combinator walks backwards"
        );
        assert!(!m("a:hover", links[1]));
        assert!(m("a:focus", links[1]));
        assert!(m("p:has(~ a:focus)", first(&d, "p")));
        assert!(m("body:has(:focus)", first(&d, "body")));
        assert!(m("a:visited", links[1]));
        assert!(m("a:link", links[0]));
        assert!(!m("a:link", links[1]), "a visited link is no longer :link");
        assert!(m("a:any-link", links[1]));
        assert!(m("input:disabled", inputs[0]));
        assert!(m("input:enabled", inputs[1]));
        assert!(m("input:required", inputs[1]));
        assert!(m("input:optional", inputs[0]));
        assert!(m("input:read-only", inputs[2]));
        assert!(m("input:read-write", inputs[1]));
        let inside = inputs[3];
        assert_eq!(d.tag_of(inside).map(|a| d.atom(a)), Some("input"));
        assert!(
            m("input:disabled", inside),
            "a disabled fieldset disables its inputs"
        );
        assert!(m("#inside:target", inside));
    }

    #[test]
    fn content_editable_state_pseudo_classes() {
        let d = doc(
            "<div id=parent contenteditable=true><div id=inherited></div>\
             <div id=off contenteditable=false></div></div>\
             <input id=hidden type=hidden><p id=plain>plain</p>",
        );
        let by_id = |id: &str| {
            d.descendants(NodeId::ROOT)
                .into_iter()
                .find(|node| attr(&d, *node, "id") == Some(id))
                .unwrap_or_else(|| panic!("missing #{id}"))
        };
        let parent = by_id("parent");
        let inherited = by_id("inherited");
        let off = by_id("off");
        let hidden = by_id("hidden");
        let plain = by_id("plain");

        assert!(hit(&d, "#parent:read-write", parent));
        assert!(!hit(&d, "#parent:read-only", parent));
        assert!(hit(&d, "#inherited:read-write", inherited));
        assert!(hit(&d, "#off:read-only", off));
        assert!(!hit(&d, "#off:read-write", off));
        assert!(hit(&d, "#hidden:read-only", hidden));
        assert!(hit(&d, "#plain:read-only", plain));
    }

    #[test]
    fn bucketing_keys_and_unmatchables() {
        assert_eq!(key_of(&sel("#a .b")), Some(Key::Class("b".into())));
        assert_eq!(key_of(&sel("div p")), Some(Key::Tag("p".into())));
        assert_eq!(key_of(&sel("[href] #x")), Some(Key::Id("x".into())));
        assert_eq!(key_of(&sel("*")), None);
        assert_eq!(key_of(&sel(":not(.x)")), None);
        assert_eq!(key_of(&sel("p::first-line")), None);
        let d = doc(PAGE);
        // Pseudo-elements parse and cost specificity but never match an element.
        assert!(!hit(&d, "p::before", first(&d, "p")));
        assert!(!hit(&d, "p:before", first(&d, "p")));
        // An unknown pseudo-class fails the match without breaking the selector.
        let s = sel("p::-moz-selection");
        assert!(!matches(&d, &s, first(&d, "p"), &MatchCtx::default()));
        assert_eq!(
            s.specificity,
            Specificity {
                ids: 0,
                classes: 0,
                types: 2
            }
        );
    }

    #[test]
    fn malformed_selectors_are_dropped_per_item() {
        let list = Selector::parse_list("a, ., b >, c");
        let tags: Vec<String> = list
            .iter()
            .map(|s| match &s.subject().unwrap().simples[0] {
                Simple::Type(t) => t.clone(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(tags, vec!["a", "c"]);
        assert!(Selector::parse("[foo~=").is_none());
        assert!(Selector::parse(":nth-child(nonsense)").is_none());
        assert_eq!(Nth::parse("3").unwrap(), Nth { a: 0, b: 3 });
        assert_eq!(Nth::parse("-n+3").unwrap(), Nth { a: -1, b: 3 });
        assert_eq!(Nth::parse("even").unwrap(), Nth { a: 2, b: 0 });
    }

    #[test]
    fn a_character_no_compound_can_consume_drops_the_selector_instead_of_hanging() {
        // Each of these used to spin forever: the compound consumed nothing, the
        // next character was neither a combinator nor a terminator, and the loop
        // started over at the same position. One stray character must cost its
        // selector, not the sheet — let alone the page. The BOM is the real-world
        // case: a stylesheet saved with one opens with it.
        for bad in ["!b", "a!b", "a@b", "a%b", "a\"b", "\u{feff}.a", "\u{ad}x"] {
            assert!(Selector::parse(bad).is_none(), "{bad:?} must be dropped");
            assert!(
                Selector::parse_list(bad).is_empty(),
                "{bad:?} must be dropped from the list"
            );
        }
        // The guard changes nothing for selectors that do terminate.
        assert!(Selector::parse("a b").is_some());
        assert!(Selector::parse("a > .c::before").is_some());
        assert_eq!(Selector::parse_list("a, !b, c").len(), 2);
    }
}
