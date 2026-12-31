//! The cascade: origin, order, specificity, inheritance and custom properties.
//!
//! This is the stage that turns parsed sheets plus a DOM into the
//! [`ComputedStyle`] that `frits-layout` and `frits-paint` read. It owns the three
//! things no other layer can decide:
//!
//! * **Which rules apply** — the selector matcher, plus the `@media` and
//!   `@supports` conditions a rule may sit in, tested against the current
//!   [`MediaCtx`].
//! * **Which declaration wins** — origin, then `!important`, then specificity,
//!   then source order, with the element's `style="…"` attribute being
//!   author-origin-with-the-final-word. [`apply`] then turns the winner into
//!   typed fields; this module never interprets a value's grammar itself.
//! * **What `var()` and inheritance mean here** — both are element-scoped, so
//!   they can only be resolved while walking the tree.
//!
//! The walk is one pre-order pass: an element is styled from a base of *initial
//! values plus the parent's inherited properties*, and its style becomes the
//! parent's for its children. `rem` follows the same order — the root is styled
//! at the initial 16px, and everything below sees the size the root ended up with.
//!
//! Rules are bucketed by their subject ([`key_of`]) so a typical element tests a
//! handful of selectors instead of the whole sheet.

use std::borrow::Cow;
use std::sync::Arc;

use frits_core::dom::{Document, NodeId, NodeKind};
use frits_core::style::ComputedStyle;
use rustc_hash::FxHashMap;

use crate::hints::hints;
use crate::parser::{
    media_matches, parse_declarations, supports, AtRule, CssRule, Declaration, MediaCtx, Origin,
    StyleRule, Stylesheet,
};
use crate::properties::{self, apply, ValueCtx};
use crate::selector::{key_of, matches, Key, MatchCtx, Selector};

/// CSS's initial font size, which is also what `rem` means *on the root*, since
/// the root cannot depend on a size it has not computed yet.
const INITIAL_FONT_SIZE: f32 = 16.0;

/// The engine's own defaults: the origin every author sheet sits on top of. Its
/// version marker is [`frits_core::UA_SHEET_VERSION`], which the page-info panel
/// reports next to the engine's capabilities.
///
/// Only properties this engine models appear here — a UA sheet full of values
/// [`properties`] refuses would be noise. `ComputedStyle`'s defaults already *are*
/// the CSS initial values, so this sheet is mostly the `display` types HTML
/// elements need plus the typographic defaults.
///
/// The `display` list is worth keeping whole, and not for tidiness: an element this sheet says nothing
/// about computes `display: inline`, which is the initial value but almost never what an HTML element
/// wants. A block written inside an inline is nothing the box tree can lay out — no formatting context
/// takes it — so the words of that whole subtree go missing. `<tbody>` was the case that showed it:
/// the parser puts one around the rows of every table it is handed, the sheet had no rule for it, and a
/// table-built page came out an empty rectangle. So every block-level element HTML has is named here,
/// and an element missing from the sheet is a bug in the sheet.
///
/// One rule here says something other than `display` and is not typographic, and it is worth
/// naming because it surprises: the table's `border-spacing: 2px`. The CSS
/// initial value of that property is no gap at all, so the two pixels every HTML table puts between its
/// cells — the reason every reset stylesheet ever written has a `border-spacing: 0` in it — have nowhere
/// to come from but this sheet. They cannot live in the initial value, which is what a `display: table`
/// written onto a `<div>` reads as well, and a table of CSS's own making comes with no gap in a browser.
///
/// The four table rules below it are the same kind of fact, and HTML §15.2-§15.3.8 is where they come
/// from. `padding: 1px` on a cell and `font-weight: bold` on a header are what an HTML table asks for and
/// CSS does not. The row's `vertical-align: middle` is the one that changes the shape of a page: CSS's
/// initial value is `baseline`, which would stand every cell of a row on one line, while HTML puts them
/// in the middle of it — which is why a cell with one word beside a cell of three lines shows that word
/// at half-height in a browser, and why the `valign` attribute exists at all. It is written on the row
/// and its groups rather than on the cell because `vertical-align` is inherited, so a cell takes the
/// middle from its row and can still be told otherwise by [`crate::hints`] or by the page.
pub const UA_SHEET: &str = r#"
html { display: block }
head, style, script, template, link, meta, title, base, basefont, param, source,
track, area, noscript, datalist, [hidden] { display: none }
body { display: block; margin: 8px }
div, address, article, aside, blockquote, center, details, dialog, dd, dl, dt, fieldset,
figcaption, figure, footer, form, header, hgroup, hr, h1, h2, h3, h4, h5, h6, legend,
listing, main, menu, nav, ol, ul, p, pre, section, search, summary { display: block }
li { display: list-item }
table { display: table; border-spacing: 2px }
thead { display: table-header-group }
tbody { display: table-row-group }
tfoot { display: table-footer-group }
tr { display: table-row }
td, th { display: table-cell; padding: 1px }
th { font-weight: bold }
thead, tbody, tfoot, table > tr { vertical-align: middle }
colgroup, col { display: none }
caption { display: block; text-align: center }
h1 { font-size: 2em; margin: 0.67em 0; font-weight: bold }
h2 { font-size: 1.5em; margin: 0.83em 0; font-weight: bold }
h3 { font-size: 1.17em; margin: 1em 0; font-weight: bold }
h4 { margin: 1.33em 0; font-weight: bold }
h5 { font-size: 0.83em; margin: 1.67em 0; font-weight: bold }
h6 { font-size: 0.67em; margin: 2.33em 0; font-weight: bold }
p, blockquote { margin: 1em 0 }
form { margin-top: 0 }
ul, ol, menu { padding-left: 40px }
dd { margin-left: 40px }
blockquote { margin-left: 40px; margin-right: 40px }
hr { margin: 0.5em 0; border-width: 1px; border-style: inset }
fieldset { border: 2px groove gray; padding: 0.35em 0.75em 0.625em }
b, strong { font-weight: bold }
i, em, cite, dfn, var, address { font-style: italic }
code, kbd, samp, pre, tt { font-family: "SFMono-Regular", Menlo, Monaco, Consolas, monospace }
pre { white-space: pre }
textarea { white-space: pre-wrap }
small { font-size: smaller }
big { font-size: larger }
sup, sub { font-size: smaller }
sup { vertical-align: super }
sub { vertical-align: sub }
u, ins { text-decoration: underline }
s, strike, del { text-decoration: line-through }
mark { background-color: #ff0; color: #000 }
rp { display: none }
a:link { color: #00e; text-decoration: underline }
a:visited { color: #551a8b }
a:active { color: #e00 }
center { text-align: center }
input, textarea, select, button { display: inline-block }
math, mspace { display: inline-block }
input, textarea, select, button { border: 1px solid rgb(118, 118, 118); padding: 1px 2px; background: rgb(255, 255, 255) }
input[type=image] { box-sizing: border-box; border: 0; padding: 0; background: none }
input, textarea { overflow: hidden }
button { padding: 1px 6px; background: rgb(239, 239, 239) }
input:not([type=submit]):not([type=button]):not([type=reset]):not([type=checkbox]):not([type=radio]) { width: 18ch }
input[type=checkbox], input[type=radio] { width: 1em; height: 1em; padding: 0 }
input[type=hidden] { display: none }
textarea { width: 30ch; height: 4em }
select { min-width: 6ch }
option, optgroup { display: block; padding: 0 2px }
option[selected] { background: rgb(173, 214, 245) }
button, a, label, summary, select { cursor: pointer }
"#;

/// What a [`StyleEngine::restyle`] pass did — the numbers `EngineStats` shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StyleStats {
    /// Elements that ended up with a computed style.
    pub elements: usize,
    /// Selector matches across the document (one rule matching two elements
    /// counts twice), which is what "matched rules" means in the inspector.
    pub matched_rules: usize,
    /// Declarations the elements had to consider, after `@media` filtering and
    /// selector matching. Not the number that ended up visible: several
    /// declarations can compete for one property, and the loser still counted.
    pub declarations: usize,
}

/// A rule after at-rule filtering: one selector and its declaration list.
///
/// A rule with a selector list becomes one record per selector, which is what
/// lets each record carry its own specificity and bucket.
#[derive(Clone, Debug)]
pub struct RuleRec {
    pub selector: Selector,
    /// Shared between the selectors of one rule.
    pub declarations: Arc<[Declaration]>,
    pub origin: Origin,
    /// Packed specificity, one of the cascade's tie-breakers.
    pub specificity: u64,
    /// Position in the flattened sheet list — the cascade's last tie-breaker.
    pub order: u32,
    /// Where the rule was written, which is what a `url()` inside it is relative to
    /// (§CSS-VALUES-3 §3.4.1). `None` for the UA sheet and for a sheet parsed
    /// without an address, and shared between the rules of one sheet.
    pub base_url: Option<Arc<str>>,
}

/// One declaration as it competes for a property on one element.
struct Match<'a> {
    /// `0` for normal, `1` for `!important`: important beats normal whatever the
    /// selector says.
    group: u8,
    /// Origin rank *within* the group: `UA < User < Author` for normal
    /// declarations and exactly the reverse for important ones.
    origin_rank: u8,
    specificity: u64,
    /// `style="…"` outranks every selector of its origin and group.
    inline: u8,
    order: u32,
    origin: Origin,
    decl: &'a Declaration,
    /// The address of the sheet `decl` was written in, so a `url()` inside it can be
    /// joined to something real. An `Arc` rather than a borrow because the value context
    /// holds one too and is handed to `apply` by reference; one refcount a declaration.
    base_url: Option<Arc<str>>,
}

impl Match<'_> {
    /// The cascade's precedence order, lowest first — applying declarations in
    /// this order leaves the winner applied last.
    ///
    /// `inline` sorts *before* specificity: an inline declaration is not a
    /// selector with a score, it is the element speaking about itself, and it
    /// outranks every rule of its origin and group. Specificity only arbitrates
    /// between rules.
    fn rank(&self) -> (u8, u8, u8, u64, u32) {
        (
            self.group,
            self.origin_rank,
            self.inline,
            self.specificity,
            self.order,
        )
    }
}

/// One element's custom properties, chained to its parent's.
///
/// Inheritance is why this is a chain rather than a copied map: every element
/// would otherwise clone its parent's whole `--*` set, while most declare none at
/// all and can hand the very same `Arc` to their children.
#[derive(Clone, Debug, Default)]
pub struct CustomVars(Arc<CustomScope>);

#[derive(Debug, Default)]
struct CustomScope {
    parent: Option<Arc<CustomScope>>,
    /// In cascade order, so the last matching entry is the winner.
    entries: Vec<(String, String)>,
}

impl CustomVars {
    /// The empty set, which is what the root element starts with.
    pub fn root() -> CustomVars {
        CustomVars::default()
    }

    /// The value of `--name` as this element sees it, still in `var()` form.
    pub fn get(&self, name: &str) -> Option<&str> {
        scope_lookup(&self.0, name)
    }
}

/// The computed style of `node`, once [`StyleEngine::restyle`] has run. Text and
/// other non-element nodes have none; they paint with their parent's style.
pub fn computed(doc: &Document, node: NodeId) -> Option<&ComputedStyle> {
    doc.computed.get(node.0 as usize).and_then(|s| s.as_deref())
}

/// Flatten one sheet into matchable rules, dropping the conditional groups that
/// do not apply — which is why the media test runs per restyle and not per
/// element.
fn flatten_sheet(sheet: &Stylesheet, media: &MediaCtx, out: &mut Vec<RuleRec>) {
    // One `Arc` for the whole sheet: every rule in it was written at the same address.
    let base = sheet.base_url.as_deref().map(Arc::from);
    flatten_rules(&sheet.rules, sheet.origin, base, media, out);
}

fn flatten_rules(
    rules: &[CssRule],
    origin: Origin,
    base: Option<Arc<str>>,
    media: &MediaCtx,
    out: &mut Vec<RuleRec>,
) {
    for rule in rules {
        match rule {
            CssRule::Style(s) => push_rule(s, origin, base.clone(), out),
            CssRule::At(AtRule::Media { query, rules }) => {
                if media_matches(query, media) {
                    flatten_rules(rules, origin, base.clone(), media, out);
                }
            }
            CssRule::At(AtRule::Supports { condition, rules }) => {
                let ok = supports(condition, &|n: &str, v: &str| {
                    properties::supports_declaration(n, v)
                });
                if ok {
                    flatten_rules(rules, origin, base.clone(), media, out);
                }
            }
            // `@keyframes`, `@font-face` and friends do not style elements.
            CssRule::At(_) => {}
        }
    }
}

fn push_rule(rule: &StyleRule, origin: Origin, base: Option<Arc<str>>, out: &mut Vec<RuleRec>) {
    if rule.declarations.is_empty() {
        return;
    }
    let decls: Arc<[Declaration]> = Arc::from(rule.declarations.clone());
    let order = out.len() as u32;
    for sel in &rule.selectors {
        // A pseudo-element selector can never match an element here, so a rule
        // made only of them costs nothing at restyle time.
        if sel.parts.is_empty() || sel.pseudo_element {
            continue;
        }
        out.push(RuleRec {
            selector: sel.clone(),
            declarations: decls.clone(),
            origin,
            specificity: sel.specificity.key(),
            order,
            base_url: base.clone(),
        });
    }
}

/// The styling stage's state: the sheets, the media they are read against, and
/// the interaction state the selector matcher asks about.
#[derive(Debug)]
pub struct StyleEngine {
    /// The UA sheet first, then every user and author sheet in the order they
    /// were added.
    sheets: Vec<Stylesheet>,
    rules: Vec<RuleRec>,
    /// Subject key -> rule indices.
    buckets: FxHashMap<Key, Vec<u32>>,
    /// Rules with no usable subject key, tested against every element.
    universal: Vec<u32>,
    /// Viewport and preferences, for `@media` and the viewport units.
    pub media: MediaCtx,
    /// `:hover` / `:focus` / `:visited` / quirks, refreshed by the engine.
    pub states: MatchCtx,
    root_font_size: f32,
    dirty: bool,
}

impl Default for StyleEngine {
    fn default() -> StyleEngine {
        StyleEngine::new()
    }
}

impl StyleEngine {
    /// An engine carrying nothing but the UA stylesheet.
    pub fn new() -> StyleEngine {
        let ua = Stylesheet::with_origin(UA_SHEET, Origin::UserAgent, None);
        StyleEngine {
            sheets: vec![ua],
            rules: Vec::new(),
            buckets: FxHashMap::default(),
            universal: Vec::new(),
            media: MediaCtx::default(),
            states: MatchCtx::default(),
            root_font_size: INITIAL_FONT_SIZE,
            dirty: true,
        }
    }

    /// An engine already sized to a viewport, so media queries are right before
    /// the first restyle.
    pub fn with_media(media: MediaCtx) -> StyleEngine {
        let mut e = StyleEngine::new();
        e.media = media;
        e
    }

    /// Append a sheet. Its own [`Origin`] decides where it lands in the cascade;
    /// its position decides who wins inside that origin.
    pub fn add_sheet(&mut self, sheet: Stylesheet) {
        self.sheets.push(sheet);
        self.dirty = true;
    }

    /// Drop every sheet but the UA one, e.g. before a navigation.
    pub fn clear_sheets(&mut self) {
        self.sheets.truncate(1);
        self.dirty = true;
    }

    pub fn sheets(&self) -> &[Stylesheet] {
        &self.sheets
    }

    /// Rules the engine can currently match, after `@media` / `@supports`.
    pub fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Set the viewport and preferences. Only a change that media queries can
    /// actually see forces a rebuild of the rule list.
    pub fn set_media(&mut self, media: MediaCtx) {
        let old = &self.media;
        let visible = media.width != old.width
            || media.height != old.height
            || media.dppx != old.dppx
            || media.dark != old.dark
            || media.reduced_motion != old.reduced_motion
            || media.fine_pointer != old.fine_pointer
            || media.hover_possible != old.hover_possible;
        self.media = media;
        self.dirty |= visible;
    }

    /// Pointer / focus / visited state, for `:hover` and friends.
    pub fn set_states(&mut self, states: MatchCtx) {
        self.states = states;
    }

    /// The root's computed size, i.e. what `rem` means below the root.
    /// [`StyleEngine::restyle`] keeps this up to date.
    pub fn root_font_size(&self) -> f32 {
        self.root_font_size
    }

    /// Rebuild the flattened, media-filtered, bucketed rule list.
    /// [`StyleEngine::restyle`] calls this when something has invalidated it.
    pub fn rebuild(&mut self) {
        let mut rules: Vec<RuleRec> = Vec::new();
        let media = self.media;
        for sheet in &self.sheets {
            flatten_sheet(sheet, &media, &mut rules);
        }
        let mut buckets: FxHashMap<Key, Vec<u32>> = FxHashMap::default();
        let mut universal = Vec::new();
        for (i, rec) in rules.iter().enumerate() {
            match key_of(&rec.selector) {
                Some(k) => buckets.entry(k).or_default().push(i as u32),
                None => universal.push(i as u32),
            }
        }
        self.rules = rules;
        self.buckets = buckets;
        self.universal = universal;
        self.dirty = false;
    }

    /// Style every element of `doc`, replacing `Document::computed`.
    ///
    /// ```
    /// use frits_core::color::Color;
    /// use frits_css::{computed_style, StyleEngine, Stylesheet};
    ///
    /// let mut doc = frits_html::parse("<p id=t>Hello</p>").doc;
    /// let mut engine = StyleEngine::new();
    /// engine.add_sheet(Stylesheet::parse("p { color: #ff0000; margin: 0 }"));
    /// engine.restyle(&mut doc);
    ///
    /// let p = doc.element_by_id(doc.lookup("t").unwrap()).unwrap();
    /// let style = computed_style(&doc, p).unwrap();
    /// assert_eq!(style.color, Color::rgb(255, 0, 0), "what the page said");
    /// assert_eq!(style.margin.top, frits_core::style::Length::Zero, "the page's own zero");
    /// assert_eq!(style.font.size, 16.0, "the initial value for what it left alone");
    /// ```
    pub fn restyle(&mut self, doc: &mut Document) -> StyleStats {
        if self.dirty {
            self.rebuild();
        }
        if doc.computed.len() < doc.nodes.len() {
            doc.computed.resize(doc.nodes.len(), None);
        }
        for slot in doc.computed.iter_mut() {
            *slot = None;
        }
        let mut stats = StyleStats::default();
        // The root has no parent, so `rem` means 16px until the root's own size
        // is known — from then on every descendant resolves it against that.
        self.root_font_size = INITIAL_FONT_SIZE;
        let Some(root) = doc.html_root() else {
            return stats;
        };
        let initial = Arc::new(ComputedStyle::default());
        let mut stack: Vec<(NodeId, Arc<ComputedStyle>, CustomVars)> =
            vec![(root, initial, CustomVars::root())];
        while let Some((node, parent, vars)) = stack.pop() {
            let (style, own_vars) = self.compute(doc, node, &parent, &vars, &mut stats);
            if node == root {
                self.root_font_size = style.font.size;
            }
            let style = Arc::new(style);
            if let Some(slot) = doc.computed.get_mut(node.0 as usize) {
                *slot = Some(style.clone());
            }
            stats.elements += 1;
            // Pushed in reverse because the stack pops depth-first
            // left-to-right, and the walk order is what `rem` and inheritance
            // depend on.
            let kids: Vec<NodeId> = doc
                .children(node)
                .into_iter()
                .filter(|c| doc.node(*c).is_some_and(|n| n.kind == NodeKind::Element))
                .collect();
            for k in kids.into_iter().rev() {
                stack.push((k, style.clone(), own_vars.clone()));
            }
        }
        stats
    }

    /// Style one element against an already-computed parent style, returning the
    /// custom properties its children must inherit.
    ///
    /// For a DOM change that touched a single subtree;
    /// [`StyleEngine::restyle`] is the whole-document form.
    pub fn style_element(
        &mut self,
        doc: &Document,
        node: NodeId,
        parent: &ComputedStyle,
        vars: &CustomVars,
    ) -> (ComputedStyle, CustomVars) {
        if self.dirty {
            self.rebuild();
        }
        let mut stats = StyleStats::default();
        self.compute(doc, node, parent, vars, &mut stats)
    }

    /// The rule records matching `node`, in cascade order — the shape a devtools
    /// "matched rules" pane wants. Inline style is not a rule and stays out, and neither do the
    /// presentational hints of [`crate::hints`], which are declarations the markup makes about
    /// itself and have no selector to show.
    pub fn matched_for(&self, doc: &Document, node: NodeId) -> Vec<&RuleRec> {
        let mut cands = self.candidates(doc, node);
        cands.sort_unstable();
        cands.dedup();
        let mut hits: Vec<&RuleRec> = cands
            .iter()
            .filter(|i| matches(doc, &self.rules[**i as usize].selector, node, &self.states))
            .map(|i| &self.rules[*i as usize])
            .collect();
        hits.sort_by_key(|r| (r.origin as u8, r.specificity, r.order));
        hits
    }

    /// The rules an element could possibly match: the universal bucket plus the
    /// buckets its tag, id and classes name.
    ///
    /// Quirks mode compares `#id` and `.class` case-insensitively, which a
    /// case-sensitive hash cannot answer, so in quirks mode every rule stays a
    /// candidate. Correct and slower is the right way round for that.
    fn candidates(&self, doc: &Document, node: NodeId) -> Vec<u32> {
        let mut out = self.universal.clone();
        if self.states.quirks {
            out.extend(0..self.rules.len() as u32);
            return out;
        }
        let Some(n) = doc.node(node) else { return out };
        if let Some(v) = self.buckets.get(&Key::Tag(doc.atom(n.tag).to_string())) {
            out.extend_from_slice(v);
        }
        if let Some(id) = n.id_attr {
            if let Some(v) = self.buckets.get(&Key::Id(doc.atom(id).to_string())) {
                out.extend_from_slice(v);
            }
        }
        for c in &n.classes {
            if let Some(v) = self.buckets.get(&Key::Class(doc.atom(*c).to_string())) {
                out.extend_from_slice(v);
            }
        }
        out
    }

    /// The element-local facts a value needs: the size `em` multiplies, the
    /// root's size for `rem`, the colour `currentColor` points back at.
    fn value_ctx(&self, parent: &ComputedStyle) -> ValueCtx {
        ValueCtx {
            font_size: parent.font.size,
            root_font_size: self.root_font_size,
            parent_font_size: parent.font.size,
            parent_weight: parent.font.weight,
            current_color: parent.color,
            viewport_w: self.media.width,
            viewport_h: self.media.height,
            // Which sheet a declaration came out of is a fact about the declaration, not
            // the element, so it is filled in as each one is applied.
            sheet_url: None,
        }
    }

    /// The cascade for a single element: gather, rank, substitute, apply.
    ///
    /// The small `Vec`s here are per element, which is the honest trade for a
    /// cascade that reads like the spec; the rule buckets are what keeps the
    /// gathering side of it cheap.
    fn compute(
        &mut self,
        doc: &Document,
        node: NodeId,
        parent: &ComputedStyle,
        vars: &CustomVars,
        stats: &mut StyleStats,
    ) -> (ComputedStyle, CustomVars) {
        // Parsed before `matched` so the declarations borrow out of it.
        let inline: Vec<Declaration> = match doc.node(node).and_then(|n| n.inline_style.as_deref())
        {
            Some(raw) => parse_declarations(raw),
            None => Vec::new(),
        };
        // Same for the HTML attributes that mean CSS, which §HTML15.2 puts in the author origin
        // at zero specificity — and, as the pushes below show, *first* among the author's own.
        let hinted: Vec<Declaration> = hints(doc, node);
        let mut matched: Vec<Match> = Vec::new();
        for d in hinted.iter() {
            matched.push(Match {
                group: d.important as u8,
                origin_rank: Origin::Author as u8,
                specificity: 0,
                inline: 0,
                order: 0,
                origin: Origin::Author,
                decl: d,
                // Written on the element, in the document, exactly like `style=""`: a `url()`
                // inside it has no sheet to be relative to.
                base_url: None,
            });
        }
        let mut cands = self.candidates(doc, node);
        // Quirks mode asks for every rule *and* the universal bucket, so an index
        // can arrive twice; matching it twice would count one rule twice.
        if self.states.quirks {
            cands.sort_unstable();
            cands.dedup();
        }
        for i in cands {
            let rec = &self.rules[i as usize];
            if !matches(doc, &rec.selector, node, &self.states) {
                continue;
            }
            stats.matched_rules += 1;
            let rank = rec.origin as u8;
            // One refcount for the rule's declarations rather than one per declaration:
            // they were all written at the same address.
            let base = rec.base_url.clone();
            for d in rec.declarations.iter() {
                matched.push(Match {
                    group: d.important as u8,
                    // `!important` flips the origin order: a UA important
                    // declaration outranks an author important one.
                    origin_rank: if d.important { 2 - rank } else { rank },
                    specificity: rec.specificity,
                    inline: 0,
                    order: rec.order,
                    origin: rec.origin,
                    decl: d,
                    base_url: base.clone(),
                });
            }
        }
        for (i, d) in inline.iter().enumerate() {
            matched.push(Match {
                group: d.important as u8,
                origin_rank: if d.important { 0 } else { 2 },
                // The `inline` flag is what makes an inline declaration beat a
                // rule, so its own specificity has nothing left to say.
                specificity: 0,
                inline: 1,
                order: i as u32,
                origin: Origin::Author,
                decl: d,
                // `style="…"` is written in the document, so a `url()` inside it has no
                // sheet to be relative to and the caller's document base is the answer.
                base_url: None,
            });
        }
        // Stable, so two declarations of one property inside one rule keep the
        // order they were written in — the last tie-breaker CSS has. It is also what places a
        // presentational hint: it ties a zero-specificity rule of the first author sheet on
        // every field of `rank`, and it was pushed first, so the page's rule is applied last
        // and the hint loses — which is the whole of "the hints part at the start of the
        // author cascade".
        matched.sort_by_key(|m| m.rank());

        // Custom properties inherit and are only ever read through `var()`, so an
        // element needs its own list chained onto its parent's — but only when it
        // declares some; the others hand their parent's `Arc` straight on.
        let mut entries: Vec<(String, String)> = Vec::new();
        for m in matched.iter().filter(|m| m.decl.is_custom()) {
            entries.push((m.decl.name.clone(), m.decl.value.clone()));
        }
        let own = if entries.is_empty() {
            vars.clone()
        } else {
            CustomVars(Arc::new(CustomScope {
                parent: Some(vars.0.clone()),
                entries,
            }))
        };

        // Initial values, then what the element inherits, then the declarations in
        // cascade order — so the CSS-wide keywords inside
        // [`properties::apply`] see exactly the two states they can copy from.
        let mut style = ComputedStyle::default();
        style.inherit_from(parent);
        let mut ctx = self.value_ctx(parent);
        let mut sub = Declaration {
            name: String::new(),
            value: String::new(),
            important: false,
        };
        for m in &matched {
            let d = m.decl;
            if d.is_custom() {
                continue;
            }
            stats.declarations += 1;
            let Some(value) = substitute(&d.value, &own) else {
                // A `var()` of an undefined property with no fallback invalidates
                // the declaration, which leaves the inherited or initial value
                // standing — the outcome the spec's "invalid at computed-value
                // time" reaches for anyway.
                continue;
            };
            if is_revert(&value) {
                // `revert` is the one keyword that needs the origin history, and
                // the origin history is exactly what the cascade kept: replay the
                // lower origins and copy the property out of that.
                let lower = origin_style(parent, &matched, m.origin, &own, self.value_ctx(parent));
                let ok = if d.name == "all" {
                    properties::copy_known(&mut style, &lower)
                } else {
                    properties::copy_property(&mut style, &lower, &d.name)
                };
                if ok {
                    // `apply` keeps the em base, weight and `currentColor` in step
                    // with what landed; a reverted property must do the same.
                    ctx.font_size = style.font.size;
                    ctx.parent_weight = style.font.weight;
                    ctx.current_color = style.color;
                }
                continue;
            }
            let decl: &Declaration = if value.as_ref() == d.value.as_str() {
                d
            } else {
                sub.name.clear();
                sub.name.push_str(&d.name);
                sub.value.clear();
                sub.value.push_str(&value);
                sub.important = d.important;
                &sub
            };
            ctx.sheet_url = m.base_url.clone();
            apply(&mut style, parent, decl, &mut ctx);
        }
        (style, own)
    }
}

/// The style a `revert` falls back to: inheritance plus every declaration from a
/// *strictly lower* origin. Within one origin an earlier rule does not count —
/// that is what makes `revert` differ from "the previous declaration" — and with
/// no lower origin left the answer is the inherited or initial value, which is
/// what the base already holds.
///
/// `revert-layer` is answered the same way: this engine has no `@layer`, so there
/// is no layer to roll back to and the origin is the next thing down.
fn origin_style(
    parent: &ComputedStyle,
    matched: &[Match],
    below: Origin,
    vars: &CustomVars,
    mut ctx: ValueCtx,
) -> ComputedStyle {
    let mut style = ComputedStyle::default();
    style.inherit_from(parent);
    let mut sub = Declaration {
        name: String::new(),
        value: String::new(),
        important: false,
    };
    for m in matched.iter().filter(|m| m.origin < below) {
        let d = m.decl;
        if d.is_custom() || is_revert(&d.value) {
            continue;
        }
        let Some(value) = substitute(&d.value, vars) else {
            continue;
        };
        let decl: &Declaration = if value.as_ref() == d.value.as_str() {
            d
        } else {
            sub.name.clear();
            sub.name.push_str(&d.name);
            sub.value.clear();
            sub.value.push_str(&value);
            sub.important = d.important;
            &sub
        };
        ctx.sheet_url = m.base_url.clone();
        apply(&mut style, parent, decl, &mut ctx);
    }
    style
}

/// Does this value ask to roll back to the next lower origin?
fn is_revert(value: &str) -> bool {
    let t = value.trim();
    t.eq_ignore_ascii_case("revert") || t.eq_ignore_ascii_case("revert-layer")
}

// ---------------------------------------------------------------------------
// `var()`
// ---------------------------------------------------------------------------

/// `value` with every `var(…)` spliced in, or `None` when a `var()` names an
/// undefined property with no fallback (or a definition that refers to itself,
/// which has no value to splice).
///
/// Substitution is an element-time operation, never a parse-time one: the same
/// declaration reads a different property on every element, because custom
/// properties inherit.
pub fn substitute<'a>(value: &'a str, vars: &CustomVars) -> Option<Cow<'a, str>> {
    if !contains_var(value) {
        return Some(Cow::Borrowed(value));
    }
    substitute_deep(value, &vars.0, &mut Vec::new()).map(Cow::Owned)
}

/// One pass of substitution. `stack` holds the properties being expanded, so a
/// definition that reaches back to one of them is a cycle and is refused rather
/// than followed.
fn substitute_deep(value: &str, vars: &CustomScope, stack: &mut Vec<String>) -> Option<String> {
    let b = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < b.len() {
        // Quoted text is content — `content: "var(--x)"` says what it says.
        if matches!(b[i], b'"' | b'\'') {
            let quote = b[i];
            let start = i;
            i += 1;
            while i < b.len() && b[i] != quote {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i = (i + 1).min(b.len());
            out.push_str(&value[start..i]);
            continue;
        }
        if !starts_var(b, i) {
            let ch = value[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let open = i + 3;
        let close = matching_paren(b, open)?;
        let (name, fallback) = split_arg(&value[open + 1..close]);
        let name = name.trim();
        if !name.starts_with("--") {
            return None;
        }
        if stack.iter().any(|s| s == name) {
            return None;
        }
        let raw = match scope_lookup(vars, name) {
            Some(v) => v,
            // Undefined, and the fallback is all there is.
            None => fallback?,
        };
        stack.push(name.to_string());
        let resolved = substitute_deep(raw, vars, stack);
        stack.pop();
        out.push_str(&resolved?);
        i = close + 1;
    }
    Some(out)
}

/// Is a `var(` function token (case-insensitive, not the tail of a longer name)
/// starting here?
fn starts_var(b: &[u8], i: usize) -> bool {
    let Some(head) = b.get(i..i + 4) else {
        return false;
    };
    if !head.eq_ignore_ascii_case(b"var(") {
        return false;
    }
    match i.checked_sub(1).map(|p| b[p]) {
        None => true,
        Some(c) => !(c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'\\')),
    }
}

fn contains_var(s: &str) -> bool {
    let b = s.as_bytes();
    (0..b.len()).any(|i| starts_var(b, i))
}

/// Index of the `)` closing the `(` at `open`.
fn matching_paren(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = open;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                b'"' | b'\'' => quote = Some(c),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            },
        }
        i += 1;
    }
    None
}

/// `--name, fallback` — the split is the first comma outside any parenthesis, so
/// `var(--a, rgb(0, 0, 0))` keeps its fallback whole.
fn split_arg(inner: &str) -> (&str, Option<&str>) {
    let b = inner.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    for (j, &c) in b.iter().enumerate() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                b'"' | b'\'' => quote = Some(c),
                b'(' => depth += 1,
                b')' => depth -= 1,
                b',' if depth == 0 => return (&inner[..j], Some(inner[j + 1..].trim())),
                _ => {}
            },
        }
    }
    (inner, None)
}

/// Nearest definition of `--name`, this scope first.
fn scope_lookup<'a>(scope: &'a CustomScope, name: &str) -> Option<&'a str> {
    let mut cur = scope;
    loop {
        if let Some((_, v)) = cur.entries.iter().rev().find(|(k, _)| k == name) {
            return Some(v);
        }
        cur = cur.parent.as_deref()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_core::color::Color;
    use frits_core::style::{
        Align, BorderCollapse, ComputedStyle, Display, GridSizing, GridTrack, Length, LineHeight,
        TextAlign, VerticalAlign, WhiteSpace,
    };

    /// Parse `html`, style it with `sheets` in the order given, hand back the
    /// document with `Document::computed` filled in.
    fn styled(html: &str, sheets: &[(&str, Origin)]) -> Document {
        styled_at(html, sheets, MediaCtx::default())
    }

    fn styled_at(html: &str, sheets: &[(&str, Origin)], media: MediaCtx) -> Document {
        let mut doc = frits_html::parse(html).doc;
        let mut eng = StyleEngine::with_media(media);
        for (src, origin) in sheets {
            eng.add_sheet(Stylesheet::with_origin(src, *origin, None));
        }
        eng.restyle(&mut doc);
        doc
    }

    /// One author sheet, which is the shape almost every test wants.
    fn au(css: &str) -> Vec<(&str, Origin)> {
        vec![(css, Origin::Author)]
    }

    fn style_of(doc: &Document, node: NodeId) -> ComputedStyle {
        computed(doc, node).expect("element was styled").clone()
    }

    /// The computed style of the first `<tag>` in the document.
    fn of(doc: &Document, name: &str) -> ComputedStyle {
        style_of(doc, first(doc, name))
    }

    fn first(doc: &Document, name: &str) -> NodeId {
        *doc.descendants(NodeId::ROOT)
            .iter()
            .find(|id| doc.tag_of(**id).is_some_and(|a| doc.atom(a) == name))
            .unwrap_or_else(|| panic!("<{name}> not found"))
    }

    fn by_id(doc: &Document, id: &str) -> NodeId {
        let a = doc.lookup(id).expect("id was interned while parsing");
        doc.element_by_id(a).expect("element with that id")
    }

    #[test]
    fn ua_sheet_is_the_floor_every_page_starts_from() {
        let doc = styled(
            "<h1>T</h1><p>x</p><ul><li>a</li></ul><a href=/x>l</a><script>1</script><style>p{}</style>",
            &[],
        );
        assert_eq!(of(&doc, "html").display, Display::Block);
        assert_eq!(of(&doc, "head").display, Display::None);
        assert_eq!(of(&doc, "script").display, Display::None);
        assert_eq!(
            of(&doc, "style").display,
            Display::None,
            "a sheet is not content"
        );
        let body = of(&doc, "body");
        assert_eq!(body.margin.top, Length::Px(8.0), "the 8px body margin");
        assert_eq!(
            body.font.size, 16.0,
            "the initial size: the root said nothing"
        );
        let h1 = of(&doc, "h1");
        assert_eq!(h1.font.size, 32.0, "2em of the body's 16px");
        assert_eq!(h1.font.weight, 700);
        assert_eq!(
            of(&doc, "p").margin.top,
            Length::Em(1.0),
            "kept relative for layout"
        );
        assert_eq!(
            of(&doc, "p").margin.left,
            Length::Zero,
            "`1em 0` really is zero"
        );
        assert_eq!(of(&doc, "li").display, Display::ListItem);
        assert_eq!(of(&doc, "ul").padding.left, Length::Px(40.0));
        let link = of(&doc, "a");
        assert_eq!(link.color, Color::rgb(0, 0, 238), "the UA's link blue");
        assert!(link.underlined(), "the UA underlines links, not the page");
    }

    #[test]
    fn specificity_then_source_order() {
        let doc = styled(
            "<div id=i class='a b'>x</div>",
            &au("div { color: #ff0000 } .a { color: #008000 } .b { color: #0000ff } #i { color: #008080 }"),
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "i")).color,
            Color::rgb(0, 128, 128),
            "the id outranks classes and the type"
        );

        let doc = styled(
            "<p>x</p>",
            &au("p { color: #ff0000 } p, .other { color: #0000ff }"),
        );
        assert_eq!(
            of(&doc, "p").color,
            Color::rgb(0, 0, 255),
            "equal specificity: later wins"
        );

        let doc = styled("<p>x</p>", &au("p { color: #ff0000; color: #0000ff }"));
        assert_eq!(
            of(&doc, "p").color,
            Color::rgb(0, 0, 255),
            "and so within one rule"
        );

        // A shorthand and its longhand are one property competing with itself, so
        // the winner is still decided by order.
        let doc = styled("<p>x</p>", &au("p { margin: 10px; margin-top: 1px }"));
        let p = of(&doc, "p");
        assert_eq!(
            (p.margin.top, p.margin.left),
            (Length::Px(1.0), Length::Px(10.0))
        );
        let doc = styled("<p>x</p>", &au("p { margin-top: 1px; margin: 10px }"));
        assert_eq!(of(&doc, "p").margin.top, Length::Px(10.0));
    }

    #[test]
    fn origin_and_important_outrank_any_selector() {
        let sheets = vec![
            (
                "div { color: #ff0000 } p { color: #ff0000 !important }",
                Origin::UserAgent,
            ),
            (
                "div { color: #0000ff } p { color: #0000ff }",
                Origin::Author,
            ),
        ];
        let doc = styled("<div>d</div><p>p</p>", &sheets);
        assert_eq!(
            of(&doc, "div").color,
            Color::rgb(0, 0, 255),
            "author normal beats UA normal"
        );
        assert_eq!(
            of(&doc, "p").color,
            Color::rgb(255, 0, 0),
            "a UA `!important` beats an author normal declaration, whatever the selector"
        );

        let sheets = vec![
            ("div { color: #ff0000 }", Origin::UserAgent),
            ("div { color: #008000 }", Origin::User),
            ("div { color: #0000ff }", Origin::Author),
        ];
        assert_eq!(
            of(&styled("<div>d</div>", &sheets), "div").color,
            Color::rgb(0, 0, 255)
        );

        let sheets = vec![
            ("em { color: #ff0000 !important }", Origin::UserAgent),
            ("em { color: #008000 !important }", Origin::User),
            ("em { color: #0000ff !important }", Origin::Author),
        ];
        assert_eq!(
            of(&styled("<p><em>e</em></p>", &sheets), "em").color,
            Color::rgb(255, 0, 0),
            "`!important` flips the origin order, so the UA level ends up on top"
        );
    }

    #[test]
    fn inline_style_is_author_origin_with_the_last_word() {
        let doc = styled(
            "<p id=x style='color: #ff0000'>t</p>",
            &au("#x { color: #008000 }"),
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "x")).color,
            Color::rgb(255, 0, 0)
        );

        let doc = styled(
            "<p id=x style='color: #ff0000'>t</p>",
            &au("#x { color: #008000 !important }"),
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "x")).color,
            Color::rgb(0, 128, 0),
            "`!important` in a rule outranks a plain inline declaration"
        );

        let doc = styled(
            "<p style='color: #00ff00 !important'>t</p>",
            &au("p { color: #ff0000 !important }"),
        );
        assert_eq!(
            of(&doc, "p").color,
            Color::rgb(0, 255, 0),
            "an important inline declaration outranks an important rule of its own origin"
        );

        // …but the important levels still stack UA over user over author, so a UA
        // `!important` — the browser insisting on something — stays on top of
        // anything the page writes, inline included.
        let sheets = vec![
            ("p { color: #0000ff !important }", Origin::UserAgent),
            ("p { color: #ff0000 !important }", Origin::Author),
        ];
        let doc = styled("<p style='color: #00ff00 !important'>t</p>", &sheets);
        assert_eq!(
            of(&doc, "p").color,
            Color::rgb(0, 0, 255),
            "the UA level keeps the last word"
        );
    }

    #[test]
    fn children_inherit_and_the_wide_keywords_step_back() {
        let doc = styled(
            "<div style='color:#ff0000; font-size:20px'><span class=t>x</span></div>",
            &au(".t { padding: 1em; text-indent: 1em }"),
        );
        let span = of(&doc, "span");
        assert_eq!(span.color, Color::rgb(255, 0, 0), "colour inherits");
        assert_eq!(
            span.font.size, 20.0,
            "and so does the size `em` is measured against"
        );
        assert_eq!(
            span.padding.top,
            Length::Em(1.0),
            "kept relative for layout to fold later"
        );
        assert_eq!(
            span.text_indent,
            Length::Em(1.0),
            "and so does an indent, which the block that wears it weighs off its own font"
        );
        assert_eq!(
            span.margin,
            ComputedStyle::default().margin,
            "margin does not inherit"
        );

        let doc = styled(
            "<div style='color:#ff0000'><p class=a>x</p><b class=b>y</b></div>",
            &au(".a { color: initial } .b { color: unset; display: unset }"),
        );
        assert_eq!(
            of(&doc, "p").color,
            ComputedStyle::default().color,
            "`initial` ignores the parent whatever the property"
        );
        let b = of(&doc, "b");
        assert_eq!(
            b.color,
            Color::rgb(255, 0, 0),
            "`unset` inherits an inherited property"
        );
        assert_eq!(b.display, Display::Inline, "…and resets one that is not");
    }

    #[test]
    fn custom_properties_inherit_and_var_is_resolved_per_element() {
        let doc = styled(
            "<div id=outer><p id=inner>x</p></div><p id=gone>y</p><p id=nest>z</p><p id=cycle>w</p>",
            &au(
                "#outer { --main: #ff0000; color: var(--main) } \
                 #inner { background-color: var(--main); border-color: var(--other, #00ff00) } \
                 #gone { color: var(--nothing) } \
                 #nest { --a: var(--b); --b: #0000ff; color: var(--a) } \
                 #cycle { --x: var(--y); --y: var(--x); color: var(--x) }",
            ),
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "outer")).color,
            Color::rgb(255, 0, 0)
        );
        let inner = style_of(&doc, by_id(&doc, "inner"));
        assert_eq!(
            inner.background_color,
            Color::rgb(255, 0, 0),
            "the property reached the subtree"
        );
        assert_eq!(
            inner.border_colors[0],
            Color::rgb(0, 255, 0),
            "an undefined one takes its fallback"
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "gone")).color,
            ComputedStyle::default().color,
            "no value and no fallback invalidates the declaration, leaving the inherited one"
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "nest")).color,
            Color::rgb(0, 0, 255),
            "a definition written in terms of another expands through it"
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "cycle")).color,
            ComputedStyle::default().color,
            "a cycle has no value to splice, so it is refused instead of followed"
        );
    }

    #[test]
    fn a_relative_url_remembers_the_sheet_it_was_written_in() {
        // Two sheets in two directories saying the same words. Which file `bg.png` is
        // cannot be settled from the value alone, so the pair travels with it and whoever
        // fetches is the one that joins them.
        let mut doc =
            frits_html::parse(r#"<p id=a style="background-image: url(b.png)"></p><p id=b></p>"#)
                .doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::with_origin(
            "#b { background-image: url(bg.png) }",
            Origin::Author,
            Some("https://example.com/css/site.css"),
        ));
        eng.add_sheet(Stylesheet::with_origin(
            "#b { background-image: url(../img/other.png) }",
            Origin::Author,
            Some("https://example.com/themes/dark.css"),
        ));
        eng.restyle(&mut doc);

        let won = computed(&doc, by_id(&doc, "b"))
            .unwrap()
            .background_image
            .clone();
        assert_eq!(
            won.as_ref().and_then(|i| i.url()),
            Some((
                "../img/other.png",
                Some("https://example.com/themes/dark.css")
            )),
            "the sheet that won the cascade is the sheet the address is relative to"
        );
        assert_eq!(
            won.as_ref().and_then(|i| i.key()).as_deref(),
            Some("https://example.com/themes/dark.css\0../img/other.png"),
            "and the pair keeps its halves apart, so the other sheet's `bg.png` cannot \
             be mistaken for this one's"
        );

        // `style="…"` is written in the document and has no sheet to be relative to; the
        // document base is the answer, and it is the caller's to know.
        let inline = computed(&doc, by_id(&doc, "a"))
            .unwrap()
            .background_image
            .clone();
        assert_eq!(inline.as_ref().and_then(|i| i.url()), Some(("b.png", None)));
    }

    #[test]
    fn media_and_supports_are_decided_once_for_the_whole_sheet() {
        let css = "p { color: #ff0000 } \
                   @media (min-width: 1000px) { p { color: #0000ff } } \
                   @supports (display: grid) { p { margin: 4px } } \
                   @supports (display: nonsense-value) { p { padding: 9px } }";
        let small = styled_at(
            "<p>x</p>",
            &au(css),
            MediaCtx {
                width: 800.0,
                ..Default::default()
            },
        );
        let p = of(&small, "p");
        assert_eq!(
            p.color,
            Color::rgb(255, 0, 0),
            "the wide-screen rule was never added"
        );
        assert_eq!(
            p.margin.top,
            Length::Px(4.0),
            "`@supports` asked the engine, not a table"
        );
        assert_eq!(
            p.padding.top,
            Length::Zero,
            "a condition that fails contributes nothing"
        );

        let big = styled_at(
            "<p>x</p>",
            &au(css),
            MediaCtx {
                width: 1200.0,
                ..Default::default()
            },
        );
        assert_eq!(of(&big, "p").color, Color::rgb(0, 0, 255));
    }

    #[test]
    fn rem_follows_the_root_while_em_follows_the_parent() {
        let doc = styled(
            "<div><p>x</p></div>",
            &au("html { font-size: 20px; text-indent: 1rem } div { font-size: 10px } p { text-indent: 1rem }"),
        );
        assert_eq!(
            of(&doc, "html").text_indent,
            Length::Px(16.0),
            "on the root, rem is still the initial size"
        );
        assert_eq!(
            of(&doc, "p").text_indent,
            Length::Px(20.0),
            "below it, rem is the root's own size"
        );
        // `<div>` says nothing about text-indent, so it inherits the root's
        // computed 16 — proof the fold happened at computed-value time and not in
        // layout, which is what makes `rem` stable across the subtree.
        assert_eq!(
            of(&doc, "div").text_indent,
            Length::Px(16.0),
            "an inherited value carries the size it was folded at"
        );
        let doc = styled(
            "<p>x</p>",
            &au("div { font-size: 10px } p { text-indent: 2em }"),
        );
        let p = of(&doc, "p");
        assert_eq!(
            p.text_indent,
            Length::Em(2.0),
            "an `em` is not folded where it stands: the font that weighs it is the block's own, and the \
             cascade is one declaration into writing it"
        );
        assert_eq!(
            p.text_indent.off_font(p.font.size),
            32.0,
            "weighed off that font, it is the parent's 16px twice over, since `div` is not an ancestor"
        );
    }

    /// `letter-spacing` is an inherited property whose computed value is an absolute length (§CSS-TEXT-3
    /// §7.2), so what comes down a tree is the distance the box above measured and not the `em` it
    /// wrote — which a smaller box below would weigh off its own smaller font and space its letters by
    /// a quarter of what was asked.
    #[test]
    fn a_letter_spacing_comes_down_as_the_distance_the_box_above_measured() {
        let doc = styled(
            "<p>x<span>y</span></p>",
            &au("p { font-size: 40px; letter-spacing: .5em } span { font-size: 10px }"),
        );
        assert_eq!(
            of(&doc, "p").font.letter_spacing,
            Length::Em(0.5),
            "the paragraph keeps the term it wrote until its own size is settled"
        );
        let span = of(&doc, "span");
        assert_eq!(
            span.font.letter_spacing,
            Length::Px(20.0),
            "the span is handed 20px, which is what `.5em` computed to above"
        );
        assert_eq!(
            span.font.tracking(),
            20.0,
            "and the shaping asks its own font about a length that has already been weighed"
        );
    }

    /// `word-spacing` is an inherited property whose computed value is "an absolute length and/or a
    /// percentage" (§CSS-TEXT-4 §8.1), so a length comes down as the distance the box above measured
    /// — the rule `letter-spacing` follows — and a share comes down as the share it was, §8.1's note
    /// keeping percentages intact for the used font-size of the element they apply to.
    #[test]
    fn a_word_spacing_comes_down_as_the_distance_and_the_share_the_box_above_wrote() {
        let doc = styled(
            "<p>x<span>y</span></p>",
            &au("p { font-size: 40px; word-spacing: .5em } span { font-size: 10px }"),
        );
        assert_eq!(
            of(&doc, "p").font.word_spacing,
            Length::Em(0.5),
            "the paragraph keeps the term it wrote until its own size is settled"
        );
        let span = of(&doc, "span");
        assert_eq!(
            span.font.word_spacing,
            Length::Px(20.0),
            "the span is handed 20px, which is what `.5em` computed to above"
        );
        assert_eq!(
            span.font.word_gap(),
            20.0,
            "and the breaker weighs that by the font it spaces, which is already the distance"
        );

        // A share travels intact, to be weighed by the font of the box that wears it.
        let share = styled(
            "<p>x<span>y</span></p>",
            &au("p { word-spacing: 50% } span { font-size: 10px }"),
        );
        let span = of(&share, "span");
        assert_eq!(
            span.font.word_spacing,
            Length::Percent(0.5),
            "the share is inherited as the share it was written as"
        );
        assert_eq!(
            span.font.word_gap(),
            5.0,
            "half of the span's own 10px, and not of the paragraph's font"
        );
    }

    /// `text-indent` inherits as well, and §CSS21 §16.1 computes it to an absolute length in the same
    /// breath, so a 10px block under a `2em` of 40px is handed the 80px the block above measured — and
    /// weighing that by its own smaller font, which is what the line breaker does, leaves it at 80px.
    /// A block that writes an indent of its own is the one that goes back to its own font.
    #[test]
    fn a_text_indent_comes_down_as_the_distance_the_box_above_measured() {
        let doc = styled(
            "<div><p>x</p></div>",
            &au("div { font-size: 40px; text-indent: 2em } p { font-size: 10px }"),
        );
        assert_eq!(
            of(&doc, "div").text_indent,
            Length::Em(2.0),
            "the block that wrote the term keeps it until its own font is settled"
        );
        let p = of(&doc, "p");
        assert_eq!(
            p.text_indent,
            Length::Px(80.0),
            "the block below is handed the 80px the one above measured"
        );
        assert_eq!(
            p.text_indent.off_font(p.font.size),
            80.0,
            "and weighing it over again by its own 10px changes nothing, which is the point of the fold"
        );

        let doc = styled(
            "<div><p>x</p></div>",
            &au(
                "div { font-size: 40px; text-indent: 2em } p { font-size: 10px; text-indent: 1em }",
            ),
        );
        let p = of(&doc, "p");
        assert_eq!(
            p.text_indent.off_font(p.font.size),
            10.0,
            "an indent the paragraph writes for itself is weighed off the paragraph's own font"
        );
    }

    /// The CSS-wide keywords hand on a *computed* value, and a computed length is an absolute one.
    /// `inherit`, `unset`, `all:` and `revert` all go through one door, and that door has to make the
    /// same fold inheritance makes — or the same declaration spaces one box by 20px and another, one
    /// keyword away, by 5.
    #[test]
    fn a_wide_keyword_hands_on_the_figure_the_property_computed_to() {
        for tail in [
            "span { font-size: 10px; line-height: inherit; letter-spacing: inherit; text-indent: inherit; text-shadow: inherit }",
            "span { font-size: 10px; line-height: unset; letter-spacing: unset; text-indent: unset; text-shadow: unset }",
            "span { all: inherit; font-size: 10px }",
        ] {
            let css = format!(
                "p {{ font-size: 40px; line-height: 1.5em; letter-spacing: .5em; text-indent: 1.5em; \
                 text-shadow: .1em .2em }} \
                 {tail}"
            );
            let doc = styled("<p>x<span>y</span></p>", &au(&css));
            let span = of(&doc, "span");
            assert_eq!(
                span.font.line_box(),
                60.0,
                "{tail}: the 60px the paragraph's `1.5em` computed to, and not 1.5em of 10px"
            );
            assert_eq!(
                span.font.tracking(),
                20.0,
                "{tail}: the 20px the same box measured its `.5em` at"
            );
            assert_eq!(
                span.text_indent.off_font(span.font.size),
                60.0,
                "{tail}: the 60px of blank space the paragraph measured its own `1.5em` to"
            );
            assert_eq!(
                (
                    span.text_shadow[0].x.off_font(span.font.size),
                    span.text_shadow[0].y.off_font(span.font.size),
                ),
                (4.0, 8.0),
                "{tail}: the 4px and 8px the paragraph cast its own shadow at — three distances \
                 carried inside one entry of a list rather than in a field of their own"
            );
        }

        // A ratio is its own computed value, so it still travels whole through the same door.
        let doc = styled(
            "<p>x<span>y</span></p>",
            &au("p { font-size: 40px; line-height: 2 } span { font-size: 10px; line-height: inherit }"),
        );
        assert_eq!(
            of(&doc, "span").font.line_box(),
            20.0,
            "two lines' worth of the span's own 10px"
        );

        // `initial` steps back to the property's own start, which is where a fold against a default
        // font has to leave it.
        let doc = styled(
            "<p style='font-size:40px; letter-spacing:1em; line-height:2em; text-indent:1em; text-shadow:.1em .1em'><span>y</span></p>",
            &au("span { letter-spacing: initial; line-height: initial; text-indent: initial; text-shadow: initial }"),
        );
        let span = of(&doc, "span");
        assert_eq!(
            span.font.letter_spacing,
            ComputedStyle::default().font.letter_spacing,
            "`initial` lands on the length a style starts with"
        );
        assert_eq!(span.font.line_height, LineHeight::Normal);
        assert_eq!(
            span.text_indent,
            ComputedStyle::default().text_indent,
            "and the same zero it would have arrived at had nothing been written"
        );
        assert!(
            span.text_shadow.is_empty(),
            "a list steps back to the empty one every box starts with"
        );
    }

    /// §16.1's other computed value travels the same door as the share it was written as: a
    /// percentage indent is not made absolute on the way down, because the width it is a share of
    /// belongs to the box that wears it, and the door has no road to it.
    #[test]
    fn a_percentage_indent_hands_on_as_the_share_it_was_written_as() {
        for tail in [
            "span { text-indent: inherit }",
            "span { text-indent: unset }",
            "span { all: inherit; font-size: 10px }",
        ] {
            let css = format!("p {{ text-indent: 10% }} {tail}");
            let doc = styled("<p>x<span>y</span></p>", &au(&css));
            assert_eq!(
                of(&doc, "span").text_indent,
                Length::Percent(0.1),
                "{tail}: the share travels whole, for the span's own containing block to answer"
            );
        }
    }

    /// `box-shadow` is not inherited, and its computed value keeps the terms as they were written,
    /// so the door the CSS-wide keywords go through hands them on raw — there is no computed-value
    /// fold to make at it the way a shadow of letters has one. The box that receives them measures
    /// them off its own font when it casts them, which is a question the door has no business
    /// answering: the span below weighs the paragraph's `2em` to 20px of its own 10px, and a fold
    /// here would have answered 80px for it instead — a change to what the property means rather
    /// than to where it is measured.
    #[test]
    fn a_box_shadow_is_handed_on_as_the_terms_it_was_written_in() {
        let doc = styled(
            "<p>x<span>y</span></p>",
            &au("p { font-size: 40px; box-shadow: 2em 0 } span { font-size: 10px; box-shadow: inherit }"),
        );
        let span = of(&doc, "span");
        assert_eq!(
            span.box_shadow[0].x,
            Length::Em(2.0),
            "the term travels whole: a shadow of a box is not made absolute on the way down"
        );
        assert_eq!(
            span.box_shadow[0].x.off_font(span.font.size),
            20.0,
            "and the span weighs it off its own 10px when it casts it"
        );

        // `initial` steps back to the property's own start, which is the empty list.
        let doc = styled(
            "<p style='font-size:40px;box-shadow:2em 0'><span>y</span></p>",
            &au("span { box-shadow: initial }"),
        );
        assert!(
            of(&doc, "span").box_shadow.is_empty(),
            "a list steps back to the empty one every box starts with"
        );
    }

    #[test]
    fn forms_do_not_inherit_paragraph_margins() {
        let doc = styled("<form></form>", &[]);
        let style = of(&doc, "form");
        for margin in [
            style.margin.top,
            style.margin.right,
            style.margin.bottom,
            style.margin.left,
        ] {
            assert!(
                matches!(margin, Length::Zero | Length::Px(0.0)),
                "form margin is not zero: {margin:?}"
            );
        }
    }

    #[test]
    fn mixed_case_id_and_class_selectors_match_in_standards_mode() {
        let doc = styled(
            "<form id=mainSearch class=keywordSearch><input type=search placeholder=Zoek></form>",
            &au(".keywordSearch { display: flex } #mainSearch { height: 27px }"),
        );
        let form = by_id(&doc, "mainSearch");
        let style = style_of(&doc, form);
        assert_eq!(style.display, Display::Flex);
        assert_eq!(style.height, Length::Px(27.0));
    }

    #[test]
    fn interaction_state_and_quirks_change_what_matches() {
        let mut doc = frits_html::parse("<a href=/x id=l>l</a>").doc;
        let link = by_id(&doc, "l");
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(
            "a:hover { color: #ff0000 } a:visited { color: #00ff00 }",
        ));
        eng.set_states(MatchCtx {
            hover: MatchCtx::hover_chain(&doc, link),
            ..MatchCtx::default()
        });
        eng.restyle(&mut doc);
        assert_eq!(
            of(&doc, "a").color,
            Color::rgb(255, 0, 0),
            "the pointer is over the link's chain"
        );

        // A class is case-sensitive until quirks mode says otherwise — and quirks
        // mode has to stop trusting the case-sensitive rule buckets.
        let mut doc = frits_html::parse("<div class=Box>x</div>").doc;
        let div = first(&doc, "div");
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(".box { color: #ff0000 }"));
        eng.restyle(&mut doc);
        assert_ne!(style_of(&doc, div).color, Color::rgb(255, 0, 0));
        eng.set_states(MatchCtx {
            quirks: true,
            ..MatchCtx::default()
        });
        eng.restyle(&mut doc);
        assert_eq!(
            style_of(&doc, div).color,
            Color::rgb(255, 0, 0),
            "quirks mode ignores case"
        );
    }

    #[test]
    fn revert_walks_back_to_the_next_lower_origin() {
        let sheets = vec![
            ("p { color: #00ff00; margin: 5px }", Origin::UserAgent),
            ("p { color: #ff0000 }", Origin::Author),
            ("p { color: revert }", Origin::Author),
        ];
        let p = of(&styled("<p>x</p>", &sheets), "p");
        assert_eq!(
            p.color,
            Color::rgb(0, 255, 0),
            "the whole author level steps out of the way"
        );
        assert_eq!(
            p.margin.top,
            Length::Px(5.0),
            "the rest of the cascade is untouched"
        );

        // An author `revert` ignores *every* author declaration, its own earlier
        // ones included — that is what makes it different from "the previous rule".
        let doc = styled(
            "<p id=x style='color: #0000ff; color: revert'>t</p>",
            &au("#x { color: #ff0000 }"),
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "x")).color,
            ComputedStyle::default().color,
            "nothing below the author level has an opinion about colour here"
        );

        // `all: revert` steps every property back one origin at once.
        let sheets = vec![
            ("p { color: #00ff00 }", Origin::UserAgent),
            (
                "p { color: #ff0000; margin: 6px; all: revert }",
                Origin::Author,
            ),
        ];
        let p = of(&styled("<p>x</p>", &sheets), "p");
        assert_eq!(
            p.color,
            Color::rgb(0, 255, 0),
            "back to the UA sheet's colour"
        );
        assert_eq!(
            p.margin.top,
            Length::Em(1.0),
            "and to the UA sheet's margin, not to zero"
        );

        // At the UA level there is nothing below, so `revert` is inheritance.
        let doc = styled(
            "<p>x</p>",
            &[(
                "p { color: #ff0000 } p { color: revert }",
                Origin::UserAgent,
            )],
        );
        assert_eq!(of(&doc, "p").color, ComputedStyle::default().color);

        // A shorthand reverts by the name the page wrote it under, and answers
        // for both slots it speaks for at once (§Align §5.2). The author level
        // parts the columns and packs the tracks to the end, and the `revert`
        // steps the pair back to the UA sheet together — not one half of it.
        let sheets = vec![
            (
                "p { place-content: center space-between }",
                Origin::UserAgent,
            ),
            (
                "p { place-content: end start; place-content: revert }",
                Origin::Author,
            ),
        ];
        let p = of(&styled("<p>x</p>", &sheets), "p");
        assert_eq!(
            p.align_content,
            Align::Center,
            "the UA sheet's tracks, packed to the middle"
        );
        assert_eq!(
            p.justify_content,
            Align::SpaceBetween,
            "and the UA sheet's columns, parted to the edges"
        );
    }

    #[test]
    fn grid_auto_tracks_revert_by_their_own_names() {
        let sheets = vec![
            (
                "p { grid-auto-rows: 20px; grid-auto-columns: 30px }",
                Origin::UserAgent,
            ),
            (
                "p { grid-auto-rows: 40px; grid-auto-columns: 50px; grid-auto-rows: revert; grid-auto-columns: revert }",
                Origin::Author,
            ),
        ];
        let p = of(&styled("<p>x</p>", &sheets), "p");
        assert_eq!(
            p.grid_auto_rows,
            vec![GridTrack::One(GridSizing::Length(Length::Px(20.0)))]
        );
        assert_eq!(
            p.grid_auto_columns,
            vec![GridTrack::One(GridSizing::Length(Length::Px(30.0)))]
        );
    }

    /// A [`CustomVars`] built by hand, for the substitution rules themselves.
    fn vars(pairs: &[(&str, &str)]) -> CustomVars {
        CustomVars(Arc::new(CustomScope {
            parent: None,
            entries: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }))
    }

    #[test]
    fn var_substitution_is_textual_but_not_blind() {
        let v = vars(&[
            ("--c", "red"),
            ("--a", "var(--b)"),
            ("--b", "12px"),
            ("--loop", "var(--loop)"),
        ]);
        assert_eq!(
            substitute("1px solid var(--c)", &v).as_deref(),
            Some("1px solid red")
        );
        assert_eq!(
            substitute("var(--a)", &v).as_deref(),
            Some("12px"),
            "expanded through its definition"
        );
        assert_eq!(
            substitute("VAR( --c , blue )", &v).as_deref(),
            Some("red"),
            "case and spaces"
        );
        assert_eq!(
            substitute("var(--nope, rgb(1, 2, 3))", &v).as_deref(),
            Some("rgb(1, 2, 3)"),
            "a fallback keeps its own commas"
        );
        assert_eq!(
            substitute("var(--nope)", &v),
            None,
            "no value and no fallback"
        );
        assert_eq!(
            substitute("var(--loop)", &v),
            None,
            "a cycle is refused, not followed"
        );
        assert_eq!(
            substitute("\"var(--c)\"", &v).as_deref(),
            Some("\"var(--c)\""),
            "quoted text is content"
        );
        assert_eq!(
            substitute("altvar(--c)", &v).as_deref(),
            Some("altvar(--c)"),
            "not a `var(` token"
        );
        assert!(
            matches!(substitute("12px", &v), Some(Cow::Borrowed(_))),
            "nothing to do, nothing allocated"
        );
    }

    #[test]
    fn the_walk_styles_the_tree_and_reports_what_it_did() {
        let mut doc = frits_html::parse("<div id=box><p>a</p><p>b</p></div>").doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(
            "* { color: #ff0000 } #box { color: #008000 } p { color: #0000ff }",
        ));
        let stats = eng.restyle(&mut doc);
        let elements = doc
            .descendants(NodeId::ROOT)
            .into_iter()
            .filter(|n| doc.node(*n).is_some_and(|n| n.kind == NodeKind::Element))
            .count();
        assert_eq!(stats.elements, elements, "every element, and nothing else");
        assert!(stats.matched_rules > 0);
        assert!(
            stats.declarations >= stats.elements,
            "the universal rule reaches them all"
        );

        let p = first(&doc, "p");
        assert_eq!(style_of(&doc, p).color, Color::rgb(0, 0, 255));
        assert_eq!(
            eng.matched_for(&doc, p).len(),
            4,
            "two author rules plus the UA sheet's two for `p`"
        );
        let text = doc
            .children(p)
            .into_iter()
            .next()
            .expect("the <p> holds text");
        assert!(
            computed(&doc, text).is_none(),
            "text paints with its parent's style"
        );
        assert_eq!(
            eng.restyle(&mut doc),
            stats,
            "a second pass replaces rather than accumulates"
        );
    }

    #[test]
    fn one_element_can_be_restyled_without_the_walk() {
        let mut doc = frits_html::parse("<div id=outer><p id=inner>x</p></div>").doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(
            "#outer { --c: #ff0000; color: #008000 } #inner { color: var(--c) }",
        ));
        eng.restyle(&mut doc);

        let (outer, outer_vars) = eng.style_element(
            &doc,
            by_id(&doc, "outer"),
            &ComputedStyle::default(),
            &CustomVars::root(),
        );
        assert_eq!(outer.color, Color::rgb(0, 128, 0));
        assert_eq!(
            outer_vars.get("--c"),
            Some("#ff0000"),
            "custom properties travel down as written"
        );

        let inner = by_id(&doc, "inner");
        let (style, _) = eng.style_element(&doc, inner, &outer, &outer_vars);
        assert_eq!(
            style.color,
            Color::rgb(255, 0, 0),
            "read through the child's `var()`"
        );

        let style_attr = doc.intern("style");
        doc.set_attr(inner, style_attr, "color: #0000ff".into());
        let (changed, _) = eng.style_element(&doc, inner, &outer, &outer_vars);
        assert_eq!(
            changed.color,
            Color::rgb(0, 0, 255),
            "`style=` outranks the rule"
        );
    }

    /// One rule of the sheet says something other than `display`: an HTML `<table>` is
    /// gapped by 2px, which is what every browser shows a table with and what the CSS
    /// initial value of `border-spacing` — no gap — has no part in. A `display: table` of
    /// the page's own making reads that initial value, so its cells stay touching.
    #[test]
    fn the_sheet_gaps_an_html_table_by_two_pixels() {
        let doc = styled(
            "<table><tr><td>c</td></tr></table><div style=display:table>x</div>",
            &[],
        );
        assert_eq!(
            of(&doc, "table").border_spacing_x,
            Length::Px(2.0),
            "the gap an HTML table comes with"
        );
        assert_eq!(
            of(&doc, "table").border_spacing_y,
            Length::Px(2.0),
            "on both axes at once"
        );
        assert_eq!(
            of(&doc, "div").border_spacing_x,
            Length::Zero,
            "a table the page made of a `<div>` keeps its cells touching"
        );

        // The page closes the gap as easily as the browser opens it, which is the one line
        // every reset stylesheet has ever written.
        let doc = styled(
            "<table><tr><td>c</td></tr></table>",
            &au("table{border-spacing:0}"),
        );
        assert_eq!(of(&doc, "table").border_spacing_x, Length::Zero);
    }

    /// The other border model (§CSS21 §17.6.2) is asked for by name rather than given by the
    /// user-agent sheet, so an HTML table starts in the separated one with its 2px gap and stays
    /// there until a page says `border-collapse: collapse`.
    ///
    /// The one thing the sheet could have said here it has no need to: the model is inherited, so
    /// the rule written on the `<table>` reaches the cells whose borders it decides without the UA
    /// having to repeat itself on every table element there is.
    #[test]
    fn the_border_model_is_asked_for_by_name_and_inherited_down() {
        let doc = styled("<table><tr><td id=c>c</td></tr></table>", &[]);
        assert_eq!(
            of(&doc, "table").border_collapse,
            BorderCollapse::Separate,
            "the initial model, and the one the sheet leaves an HTML table in"
        );

        // Asking for the collapsing model leaves the gap alone — §17.6.2 ignores it at layout time
        // rather than at cascade time, so the two properties never speak to each other here.
        let doc = styled(
            "<table><tr><td id=c>c</td></tr></table>",
            &au("table{border-collapse:collapse}"),
        );
        let table = of(&doc, "table");
        assert_eq!(table.border_collapse, BorderCollapse::Collapse);
        assert_eq!(
            table.border_spacing_x,
            Length::Px(2.0),
            "the gap is still what the sheet said, and still ignored"
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "c")).border_collapse,
            BorderCollapse::Collapse,
            "the cell follows its table, nothing being written on it"
        );

        // And a cell may be told otherwise, the model being an ordinary inherited property.
        let doc = styled(
            "<table><tr><td id=c>c</td></tr></table>",
            &au("table{border-collapse:collapse}td{border-collapse:separate}"),
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "c")).border_collapse,
            BorderCollapse::Separate,
            "the cell's own rule outranks what it inherited"
        );
    }

    /// The row group of a table is written by the parser rather than by the page, and an element the
    /// sheet says nothing about computes the initial `display: inline` — under which no formatting
    /// context takes the blocks inside it, so a table used to contribute nothing to a page at all. The
    /// same goes for the handful of elements whose only reason to be named here is the display they are
    /// owed: nothing about them is styled, they simply have to be boxes.
    #[test]
    fn the_sheet_owes_a_display_to_every_element_the_parser_can_write() {
        let doc = styled("<table><colgroup><col><thead><tr><th>h</th></tr></thead><tr><td>c</td></tr><tfoot><tr><td>f</td></tr></tfoot></table><center>x</center><h1>h</h1><search>s</search>", &[]);
        assert_eq!(of(&doc, "table").display, Display::Table);
        assert_eq!(
            of(&doc, "tbody").display,
            Display::TableRowGroup,
            "the row group between a table and its rows, which the page never wrote"
        );
        assert_eq!(of(&doc, "thead").display, Display::TableHeaderGroup);
        assert_eq!(
            of(&doc, "tfoot").display,
            Display::TableFooterGroup,
            "the three groups are three displays: which of them an element is decides where its rows land"
        );
        assert_eq!(of(&doc, "tr").display, Display::TableRow);
        assert_eq!(of(&doc, "th").display, Display::TableCell);
        assert_eq!(of(&doc, "td").display, Display::TableCell);
        assert_eq!(
            of(&doc, "colgroup").display,
            Display::None,
            "a column is a sizing hint, not content"
        );
        assert_eq!(of(&doc, "center").display, Display::Block);
        assert_eq!(of(&doc, "h1").display, Display::Block);
        assert_eq!(of(&doc, "search").display, Display::Block);
    }

    /// What HTML asks of a table and CSS does not: the cell's pixel of padding, the header's
    /// bold, the two pixels between the cells, and the row that centres its cells rather than
    /// standing every one of them on one baseline. That last is written on the row and reaches
    /// the cell by inheritance, which is why a cell can be centred with no rule on it — and why
    /// a `display: table` written onto a `<div>` is none of these things.
    #[test]
    fn a_table_arrives_as_html_leaves_it() {
        let doc = styled("<table><tr><th>h</th><td>d</td></tr></table>", &[]);
        let table = of(&doc, "table");
        assert_eq!(
            table.border_spacing_x,
            Length::Px(2.0),
            "the gap every HTML table has"
        );
        let cell = of(&doc, "td");
        assert_eq!(cell.padding.top, Length::Px(1.0), "§15.3.8's cell padding");
        assert_eq!(
            cell.vertical_align,
            VerticalAlign::Middle,
            "the row's middle, taken by inheritance: CSS's own initial value is `baseline`"
        );
        assert_eq!(of(&doc, "tr").vertical_align, VerticalAlign::Middle);
        assert_eq!(of(&doc, "th").font.weight, 700, "a header is bold");
        let doc = styled("<div class=t>x</div>", &au(".t{display:table}"));
        let div = of(&doc, "div");
        assert_eq!(
            div.border_spacing_x,
            Length::Zero,
            "a table of CSS's own making has no gap"
        );
        assert_eq!(
            div.padding.top,
            Length::Zero,
            "and its cells are not HTML's"
        );
        assert_eq!(div.vertical_align, VerticalAlign::Baseline);
    }

    /// §15.2 puts the hints at *"the author-level zero-specificity presentational hints part of
    /// the CSS cascade"* — a place with three neighbours, and a test for each: above the
    /// user-agent sheet, below every rule the page wrote (including the zero-specificity rule
    /// written first, which is as close as a rule can come to tying a hint), and below
    /// `style=""`, which outranks the rules of its origin whatever else it is.
    #[test]
    fn a_hint_outranks_the_ua_sheet_and_loses_to_the_page() {
        let doc = styled("<table><tr><td valign=top>x</td></tr></table>", &[]);
        assert_eq!(
            of(&doc, "td").vertical_align,
            VerticalAlign::Top,
            "the markup outvotes the engine's own sheet, which had said `middle`"
        );
        let doc = styled(
            "<table><tr><td valign=top>x</td></tr></table>",
            &au("td{vertical-align:bottom}"),
        );
        assert_eq!(
            of(&doc, "td").vertical_align,
            VerticalAlign::Bottom,
            "a page that says so outvotes it, at zero specificity and in its very first rule"
        );
        let doc = styled(
            "<table><tr><td valign=top style='vertical-align:middle'>x</td></tr></table>",
            &au("table td{vertical-align:bottom}"),
        );
        assert_eq!(
            of(&doc, "td").vertical_align,
            VerticalAlign::Middle,
            "and the element speaking for itself outranks them both"
        );
    }

    /// §10.8.1 makes a `<percentage>` a share of the element's own `line-height` — "Percentages:
    /// refer to the 'line-height' of the element itself" — and the cascade is the one place that
    /// cannot answer that: it applies a declaration as it comes to it, and the `line-height` may be
    /// the declaration written next. So a distance with a share in it comes through the way it was
    /// written, whichever order the two were written in and whether the share rides alone or carries
    /// the pixels of a `calc` sum with it. An `em` term of such a sum waits through the same pass,
    /// for the same reason: it is the font of this very box, which the order of two declarations has
    /// more say over than the cascade knows.
    #[test]
    fn a_percentage_of_line_height_is_kept_a_share() {
        for css in [
            "#p{vertical-align:50%;line-height:40px}",
            "#p{line-height:40px;vertical-align:50%}",
        ] {
            let doc = styled("<p id=p>x</p>", &au(css));
            assert_eq!(
                of(&doc, "p").vertical_align,
                VerticalAlign::Length(Length::Percent(0.5)),
                "{css}: the layout folds the share, both properties having settled by then"
            );
        }
        let doc = styled("<p id=p>x</p>", &au("#p{vertical-align:-25%}"));
        assert_eq!(
            of(&doc, "p").vertical_align,
            VerticalAlign::Length(Length::Percent(-0.25)),
            "and a share below the baseline is still a share"
        );
        let doc = styled("<p id=p>x</p>", &au("#p{vertical-align:calc(4px + 50%)}"));
        assert_eq!(
            of(&doc, "p").vertical_align,
            VerticalAlign::Length(Length::Calc {
                px: 4.0,
                em: 0.0,
                percent: 0.5
            }),
            "§10.8.1 has one value for the distance and one reference for the share in it, so the sum \
             is kept whole rather than thrown away for want of a figure to fold it against"
        );
        let doc = styled("<p id=p>x</p>", &au("#p{vertical-align:calc(50% - 2px)}"));
        assert_eq!(
            of(&doc, "p").vertical_align,
            VerticalAlign::Length(Length::Calc {
                px: -2.0,
                em: 0.0,
                percent: 0.5
            }),
            "the share first and the pixels subtracted both come out the same sum"
        );
        let doc = styled("<p id=p>x</p>", &au("#p{vertical-align:6px}"));
        assert_eq!(
            of(&doc, "p").vertical_align,
            VerticalAlign::Length(Length::Px(6.0)),
            "a length with no share in it resolves the same wherever it is folded, and travels as \
             the distance it is"
        );
        let doc = styled(
            "<p id=p>x</p>",
            &au("#p{vertical-align:2em;font-size:30px}"),
        );
        assert_eq!(
            of(&doc, "p").vertical_align,
            VerticalAlign::Length(Length::Em(2.0)),
            "an `em` waits for the same pass, being the font of this very box — which the cascade \
             has only half settled at this point"
        );
        for css in [
            "#p{vertical-align:calc(1em + 50%);font-size:30px}",
            "#p{font-size:30px;vertical-align:calc(1em + 50%)}",
        ] {
            let doc = styled("<p id=p>x</p>", &au(css));
            assert_eq!(
                of(&doc, "p").vertical_align,
                VerticalAlign::Length(Length::Calc {
                    px: 0.0,
                    em: 1.0,
                    percent: 0.5
                }),
                "{css}: an `em` written inside a sum waits for this box's own font exactly as one \
                 written alone does, so the order of the two declarations changes nothing"
            );
        }
        for value in ["auto", "max-content", "fit-content"] {
            let doc = styled(
                "<p id=p>x</p>",
                &au(&format!("#p{{vertical-align:{value}}}")),
            );
            assert_eq!(
                of(&doc, "p").vertical_align,
                VerticalAlign::Baseline,
                "`{value}` is no distance, so the declaration is dropped and the initial value stands"
            );
        }
    }

    /// The table attributes of §15.3.8, each read into the property it is a hint for: the two
    /// ways HTML writes a length, the colours with their `#` left off, and the one attribute
    /// (`cellpadding`) that has to leave the element it was written on to reach the cells.
    #[test]
    fn a_tables_markup_is_its_style() {
        let doc = styled(
            "<table cellspacing=6 cellpadding=8 width=300 height=60 bgcolor='#ff0000'>\
             <tr height=40 align=right bgcolor=00ff00>\
             <td valign=middle align=justify nowrap width='40%' bgcolor=blue>x</td>\
             </tr></table>",
            &[],
        );
        let table = of(&doc, "table");
        assert_eq!(
            table.border_spacing_x,
            Length::Px(6.0),
            "`cellspacing` is §17.6.1's gap"
        );
        assert_eq!(
            table.border_spacing_y,
            Length::Px(6.0),
            "one figure parts the rows as well"
        );
        assert_eq!(table.width, Length::Px(300.0), "a bare number is pixels");
        assert_eq!(table.height, Length::Px(60.0));
        assert_eq!(table.background_color, Color::rgb(255, 0, 0));
        let row = of(&doc, "tr");
        assert_eq!(row.height, Length::Px(40.0));
        assert_eq!(row.text_align, TextAlign::Right);
        assert_eq!(
            row.background_color,
            Color::rgb(0, 255, 0),
            "a legacy colour may leave its `#` behind, the one spelling CSS refuses"
        );
        let cell = of(&doc, "td");
        assert_eq!(cell.vertical_align, VerticalAlign::Middle);
        assert_eq!(cell.text_align, TextAlign::Justify);
        assert_eq!(
            cell.white_space,
            WhiteSpace::Nowrap,
            "`nowrap` is read for being there, not for what it says"
        );
        assert_eq!(cell.width, Length::Percent(0.4), "a percentage stays one");
        assert_eq!(cell.background_color, Color::rgb(0, 0, 255));
        assert_eq!(
            cell.padding.top,
            Length::Px(8.0),
            "`cellpadding` is written on the table and spent on its cells"
        );
    }

    /// What HTML declines to read: a value that fails its parse rule leaves the property to
    /// whatever else had said something, and the widths and heights marked *(ignoring zero)*
    /// treat a `0` as no answer rather than as a width of nothing.
    #[test]
    fn what_html_will_not_read_as_a_number() {
        let doc = styled(
            "<table width=0 cellspacing='4px'><tr><td id=a width=wide height='12 points' \
             valign=whenever>x</td><td id=b width=0 height=0>x</td></tr></table>",
            &au("#a{width:50px;height:50px;vertical-align:top}"),
        );
        let a = style_of(&doc, by_id(&doc, "a"));
        assert_eq!(
            a.width,
            Length::Px(50.0),
            "`wide` is not a dimension, so the page's width is still standing"
        );
        assert_eq!(a.height, Length::Px(50.0), "nor is `12 points`");
        assert_eq!(
            a.vertical_align,
            VerticalAlign::Top,
            "and `whenever` is not a side"
        );
        let b = style_of(&doc, by_id(&doc, "b"));
        assert_eq!(
            b.width,
            Length::Auto,
            "a zero on a cell is *(ignoring zero)*"
        );
        assert_eq!(b.height, Length::Auto);
        let table = of(&doc, "table");
        assert_eq!(table.width, Length::Auto, "so it is on a table's width too");
        assert_eq!(
            table.border_spacing_x,
            Length::Px(2.0),
            "`4px` is not a non-negative integer, so the sheet's 2px survives"
        );
    }

    /// §15.4.3: the size written on an embedded picture is a hint about its box, which is what
    /// keeps the text under an image where it was when the pixels finally arrive. An `input`
    /// joins in only in the Image Button state — a text field with a `width` on it is a text
    /// field with a `width` on it, and the user-agent sheet's `18ch` stays.
    #[test]
    fn an_embedded_picture_is_told_its_size() {
        let doc = styled(
            "<img src=a width=120 height='60px'><iframe src=b width='50%'></iframe>\
             <input id=b type=image src=c width=30><input id=t type=text width=99>",
            &[],
        );
        let img = of(&doc, "img");
        assert_eq!(img.width, Length::Px(120.0));
        assert_eq!(
            img.height,
            Length::Px(60.0),
            "and the unit is allowed but not needed"
        );
        assert_eq!(of(&doc, "iframe").width, Length::Percent(0.5));
        assert_eq!(
            style_of(&doc, by_id(&doc, "b")).width,
            Length::Px(30.0),
            "an image button is an embedded picture"
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "t")).width,
            Length::Ch(18.0),
            "a text field's `width` is not a hint, and outlives nothing"
        );
    }

    #[test]
    fn mathml_space_attributes_are_dimensions() {
        let doc = styled(
            "<math><mspace id=space width=77 height='23px'></mspace></math>",
            &[],
        );
        let space = style_of(&doc, by_id(&doc, "space"));
        assert_eq!(space.display, Display::InlineBlock);
        assert_eq!(space.width, Length::Px(77.0));
        assert_eq!(space.height, Length::Px(23.0));
        assert_eq!(of(&doc, "math").display, Display::InlineBlock);
    }

    /// `cellpadding` belongs to the table it is written on. A cell of a nested table pays that
    /// table and not its ancestor — which is what "any td and th that have corresponding cells
    /// in the table corresponding to the table element" (§15.3.8) comes to once a cell has two
    /// tables above it and has to pick one.
    #[test]
    fn a_cell_pays_the_table_it_is_in() {
        let doc = styled(
            "<table cellpadding=10><tr><td id=outer><table cellpadding=2>\
             <tr><td id=inner>x</td></tr></table></td></tr></table>",
            &[],
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "outer")).padding.top,
            Length::Px(10.0)
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "inner")).padding.top,
            Length::Px(2.0),
            "the inner table said its own"
        );
        let doc = styled(
            "<table cellpadding=10><tr><td><table><tr><td id=free>x</td></tr></table></td></tr></table>",
            &[],
        );
        assert_eq!(
            style_of(&doc, by_id(&doc, "free")).padding.top,
            Length::Px(1.0),
            "and a nested table with nothing to say takes the sheet's pixel, not its ancestor's ten"
        );
    }
}
