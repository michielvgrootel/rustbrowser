//! Box-tree construction: DOM + computed style -> the boxes a formatter lays
//! out.
//!
//! This is the part of CSS that decides *which* boxes exist, before anything is
//! measured:
//!
//! * `display: none` generates no box, and neither does an element the cascade
//!   never styled.
//! * `display: contents` generates no box of its own but keeps its children's.
//! * A block container cannot hold inline-level and block-level children
//!   together, so each run of inline content gets wrapped in an anonymous block
//!   box ([`BoxKind::Anonymous`]). That is what keeps `<div>text<p>…</p></div>`
//!   from putting an inline box next to a block box in the same line. The
//!   anonymous box is a box the cascade never styled, so it borrows only what CSS
//!   inherits — the font and `white-space` that make bare text readable — and none
//!   of the margin, padding, position or `overflow` its parent was given
//!   ([`ComputedStyle::generated_from`]).
//! * A row's children are cells, so each run of a row's children that is not one is
//!   wrapped in an anonymous *cell* instead of an anonymous block
//!   ([`BoxTree::wrap_cells`]): a formatter that reads cells out of a row has nowhere
//!   else to put a word written between them.
//! * Atomic inlines (`inline-block`, `inline-flex`, `inline-grid`, replaced
//!   elements) keep their subtree: they take part in the parent's inline context
//!   as one unbreakable item and lay their own children out internally.
//! * Out-of-flow boxes (`absolute`/`fixed`) stay in the tree, flagged so the
//!   flow skips them and the positioned pass picks them up. Painting and
//!   hit-testing keep document order either way.
//! * A float and an out-of-flow box are *blockified* (§9.4.1, §9.7): an `inline`
//!   `display` computes to `block` and the box roots a block formatting context
//!   of its own, so `<span style="float:left">` contains its floats the way any
//!   other float does.
//!
//! Boxes live in a flat arena addressed by index. The formatter has to point at
//! a node from several places at once — a line's items, the positioned-ancestor
//! stack, the map of accumulating rects — which nested `Vec`s cannot express
//! without fighting the borrow checker.

use std::sync::Arc;

use frits_core::dom::{Document, NodeId, NodeKind};
use frits_core::layout::BoxKind;
use frits_core::style::{ComputedStyle, Display, Float as CssFloat, WhiteSpace};

/// Tags that render as a replaced box: their content comes from outside the
/// document, so the formatter sizes them instead of laying children out.
///
/// Form controls are deliberately not in this list. A field's words are not content from
/// outside: they are the document's own, held in the element's text, in its `value`, or — for an
/// empty input — in its `placeholder`, and a box that refused children would show a `<button>` with
/// no label on it and a field with nothing in it however much the reader has typed. A `<select>`
/// belongs with them for the same reason: its
/// answers are `<option>` elements the page wrote, and a select that refused children would have
/// nothing to choose from.
const REPLACED_TAGS: &[&str] = &[
    "img", "canvas", "video", "audio", "iframe", "embed", "object", "progress", "meter", "svg",
];

/// The `<input>` types whose `value` is words the reader sees: the fields a person writes into.
///
/// An `<input>` is a void tag, so unlike a `<textarea>` or a `<button>` it has no child to hold
/// its text, and the words have to come out of the attribute. Not every type has words: a
/// checkbox's `value` is what the form carries to the server, not what the page shows beside the
/// box, and printing it would put a word where the reader expects a tick. A `type` the page leaves
/// off is `text`, which is what the empty name in this list stands for.
const TEXTUAL_TYPES: &[&str] = &[
    "", "text", "search", "email", "tel", "url", "password", "number",
];

/// The controls that are a button written as an `<input>`: their `value` is the label on them.
const BUTTON_TYPES: &[&str] = &["submit", "button", "reset"];

/// What an `<input>` shows the reader, or `None` when it shows nothing.
///
/// A value outranks the placeholder. An empty textual field shows its `placeholder`, while a
/// password with a value shows one bullet per character instead. The placeholder is display only:
/// [`control_of`] keeps it out of the editable text and therefore out of caret and selection offset
/// calculations.
pub fn control_text(doc: &Document, node: NodeId) -> Option<String> {
    if doc.tag_of(node).map(|a| doc.atom(a)) != Some("input") {
        return None;
    }
    // A name this document never mentions is a name no element carries, which answers the same as
    // the attribute being absent: an `<input>` with no `type` written on it is a text field.
    let named = |what: &str| {
        doc.lookup(what)
            .and_then(|a| doc.attr(node, a))
            .unwrap_or("")
    };
    let typ = named("type").trim();
    let value = named("value");
    let textual = TEXTUAL_TYPES
        .iter()
        .any(|name| name.eq_ignore_ascii_case(typ));
    let button = BUTTON_TYPES
        .iter()
        .any(|name| name.eq_ignore_ascii_case(typ));
    if !textual && !button {
        return None;
    }
    input_value_text(typ, value).or_else(|| {
        textual
            .then(|| named("placeholder").to_string())
            .filter(|text| !text.is_empty())
    })
}

/// What an input displays for its value, before the placeholder fallback. Passwords alone change
/// the characters: one bullet stands for each character held, so the caret still measures exactly
/// what is painted.
fn input_value_text(typ: &str, value: &str) -> Option<String> {
    if typ.eq_ignore_ascii_case("password") {
        Some("•".repeat(value.chars().count())).filter(|text| !text.is_empty())
    } else {
        Some(value.to_string()).filter(|text| !text.is_empty())
    }
}

/// The furthest across a table a single cell may reach: §HTML4.9.11 stops counting `colspan` at a
/// thousand columns, however big the number a page wrote is.
const MAX_COL_SPAN: u32 = 1000;

/// How many columns a cell crosses — its `colspan` attribute (§HTML4.9.11).
///
/// This is the one fact the table formatter needs that does not come out of the cascade, and the
/// reason is that there is nothing for it to come out of: `colspan` says where a cell sits in a
/// grid rather than how it is painted, so it is not a presentational hint standing in for a
/// property — no property is standing in for it. The box tree therefore reads it the way it reads
/// the tag a box came from and the `value` an `<input>` shows, and the formatter asks the box.
///
/// What HTML says about the value is kept: it is a run of ASCII digits after any leading
/// whitespace, so `colspan=two`, a written sign and no attribute at all all answer the one column
/// the element was written in. So does `colspan=0`, which is what §HTML4.9.11 asks for ("a value
/// less than 1 ... spans 1 column") rather than the "across to the last column" a page writing it
/// may have meant; and a thousand columns is where it stops, because that is where HTML stops.
fn col_span(doc: &Document, node: NodeId) -> u32 {
    // A name this document never mentions is a name no element carries, which answers the same as
    // the attribute being absent.
    let Some(name) = doc.lookup("colspan") else {
        return 1;
    };
    col_span_of(doc.attr(node, name).unwrap_or(""))
}

/// The number a written `colspan` says, which is what [`col_span`] reads off the element and HTML's
/// own reading of the value is kept in.
///
/// The same reading is what `<col>`'s and `<colgroup>`'s `span` asks for: §HTML4.9.12.1 parses that
/// attribute by the rules for non-negative integers, makes an error or a zero one column, and stops
/// counting at the same thousand. The table formatter therefore asks for this rather than writing
/// the rules out a second time.
pub(crate) fn col_span_of(value: &str) -> u32 {
    value
        .trim_start_matches(|c: char| c.is_ascii_whitespace())
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .fold(0u32, |n, d| {
            n.saturating_mul(10).saturating_add((d - b'0') as u32)
        })
        .clamp(1, MAX_COL_SPAN)
}

/// The furthest down a table a single cell may reach: §HTML4.9.11 stops counting `rowspan` at sixty
/// five thousand five hundred and thirty-four rows, however many digits a page wrote.
const MAX_ROW_SPAN: u32 = 65_534;

/// How many rows a cell crosses — its `rowspan` attribute (§HTML4.9.11).
///
/// Read off the element rather than out of the cascade, for the reason [`col_span`] gives: it says
/// where a cell sits in a grid, not how the cell is painted, and no property stands in for it. The
/// digits are read the same way too, so `rowspan=two` and a written sign are the one row the cell
/// was written in.
///
/// The one place the two attributes part company is zero, and it is worth the separate reader for:
/// §HTML4.9.11 says of `rowspan` that "the value zero means that the cell is to span all the
/// remaining rows in the row group", where a `colspan` of zero is simply no number. The grid is
/// what knows how many rows a group has left, so zero is left standing here for it to count, and
/// every other value is at least the row the cell was written in.
fn row_span(doc: &Document, node: NodeId) -> u32 {
    let Some(name) = doc.lookup("rowspan") else {
        return 1;
    };
    row_span_of(doc.attr(node, name).unwrap_or(""))
}

/// The number a written `rowspan` says, which is what [`row_span`] reads off the element — zero
/// included, and see [`row_span`] for why that one is not a mistake.
fn row_span_of(value: &str) -> u32 {
    let mut written = false;
    let n = value
        .trim_start_matches(|c: char| c.is_ascii_whitespace())
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .fold(0u32, |n, d| {
            written = true;
            n.saturating_mul(10).saturating_add((d - b'0') as u32)
        });
    // Nothing counted is nothing written: `rowspan=`, `rowspan=two` and `-1` are a value that
    // failed to parse, which §HTML4.9.12.1 makes one row rather than none.
    if written {
        n.min(MAX_ROW_SPAN)
    } else {
        1
    }
}

/// One box of the arena.
#[derive(Debug)]
pub struct FlowNode {
    /// DOM node this box came from; `None` for anonymous boxes.
    pub node: Option<NodeId>,
    pub kind: BoxKind,
    pub style: Arc<ComputedStyle>,
    /// Payload of a leaf text box.
    pub text: Option<Arc<String>>,
    /// Takes part in the parent's inline formatting context.
    pub inline_level: bool,
    /// Removed from normal flow (`position: absolute|fixed`).
    pub out_of_flow: bool,
    /// Floats leave the block flow but still shove line boxes aside.
    pub floats: bool,
    /// Content comes from outside the document, so it is sized, not laid out.
    pub replaced: bool,
    /// How many columns a cell of a table crosses: its `colspan` attribute (§HTML4.9.11), which is
    /// the one fact a table's formatter needs that no style carries. 1 for every box that is not a
    /// cell, for the anonymous cell built around words written between them, and for a cell the
    /// page left alone.
    pub col_span: u32,
    /// How many rows a cell of a table crosses: its `rowspan` attribute (§HTML4.9.11), the vertical
    /// companion of [`col_span`](FlowNode::col_span) and read off the element for the same reason.
    /// 0 is HTML's "all the remaining rows of the row group", which only the grid can turn into a
    /// number; 1 for every box that is not a cell.
    pub row_span: u32,
    /// Laying its children out builds a new block formatting context.
    pub bfc_root: bool,
    /// Delegated to taffy.
    pub delegated: bool,
    pub children: Vec<usize>,
}

impl FlowNode {
    /// True when the box generates a principal block-level box.
    #[inline]
    pub fn is_block_level(&self) -> bool {
        !self.inline_level
    }

    /// True for the leaf text boxes an inline context is built from.
    #[inline]
    pub fn is_text(&self) -> bool {
        self.kind == BoxKind::Text
    }
}

/// The arena and its roots — normally just the `<html>` box.
#[derive(Debug, Default)]
pub struct BoxTree {
    pub arena: Vec<FlowNode>,
    pub roots: Vec<usize>,
}

impl BoxTree {
    /// Build the box tree for `root`'s subtree. `root` is normally the document
    /// node, whose only boxed child is `<html>`.
    pub fn build(doc: &Document, root: NodeId) -> BoxTree {
        let mut t = BoxTree::default();
        t.roots = t.build_children_of(doc, root, None);
        t
    }

    #[inline]
    pub fn node(&self, id: usize) -> &FlowNode {
        &self.arena[id]
    }

    #[inline]
    pub fn style(&self, id: usize) -> &ComputedStyle {
        &self.arena[id].style
    }

    fn push(&mut self, n: FlowNode) -> usize {
        self.arena.push(n);
        self.arena.len() - 1
    }

    /// Boxes for every child of `node`, spliced for `display: contents`.
    ///
    /// `inherited` is the computed style of the nearest ancestor element. The
    /// cascade styles elements only, so a text box borrows it: that is precisely
    /// how CSS inheritance means a bare text run to be styled. The borrow carries
    /// the paint properties along with the text ones, which is why every painting
    /// and stacking rule asks `LayoutBox::is_element` before it reads one.
    fn build_children_of(
        &mut self,
        doc: &Document,
        node: NodeId,
        inherited: Option<&Arc<ComputedStyle>>,
    ) -> Vec<usize> {
        let mut out = Vec::new();
        let mut cur = match doc.node(node) {
            Some(n) => n.first,
            None => return out,
        };
        // A closed details element renders its first direct summary and nothing else. This is a
        // box-tree rule rather than a CSS `display` override: the other children do not generate
        // boxes at all, including when a page has styled them as blocks.
        let closed_details = doc
            .tag_of(node)
            .is_some_and(|tag| doc.atom(tag) == "details")
            && doc
                .lookup("open")
                .is_none_or(|open| !doc.has_attr(node, open));
        let mut summary_seen = false;
        while !cur.is_null() {
            let data = match doc.node(cur) {
                Some(d) => d,
                None => break,
            };
            let next = data.next;
            if closed_details {
                let is_summary = data.kind == NodeKind::Element
                    && doc
                        .tag_of(cur)
                        .is_some_and(|tag| doc.atom(tag) == "summary");
                if !is_summary || summary_seen {
                    cur = next;
                    continue;
                }
                summary_seen = true;
            }
            match data.kind {
                NodeKind::Text => {
                    let idx = self.push(text_node(doc, cur, inherited));
                    out.push(idx);
                }
                NodeKind::Element => {
                    let style = match doc.computed.get(cur.0 as usize) {
                        Some(Some(s)) => s.clone(),
                        // Unstyled element: generates nothing, the promise the
                        // cascade makes about a node it skipped.
                        _ => {
                            cur = next;
                            continue;
                        }
                    };
                    if style.display == Display::None {
                        // Nothing below it boxes either.
                    } else if style.display == Display::Contents {
                        out.extend(self.build_children_of(doc, cur, Some(&style)));
                    } else {
                        let idx = self.build_element(doc, cur, &style);
                        out.push(idx);
                    }
                }
                // Comments, doctype and the document node itself are not boxes.
                _ => {}
            }
            cur = next;
        }
        out
    }

    /// The box for one element, with its subtree attached.
    fn build_element(&mut self, doc: &Document, node: NodeId, style: &Arc<ComputedStyle>) -> usize {
        let tag = doc.node(node).map(|n| doc.atom(n.tag)).unwrap_or("");
        let replaced = REPLACED_TAGS.contains(&tag);
        // How many columns and rows a cell crosses is a fact about the element rather than its
        // style — see [`col_span`] and [`row_span`]. Only a cell is asked, so the attribute of a
        // `<div>` is never looked for.
        let crosses = style.display == Display::TableCell;
        let col_span = if crosses { col_span(doc, node) } else { 1 };
        let row_span = if crosses { row_span(doc, node) } else { 1 };
        // `Display::is_inline` counts `list-item` as inline, which it is not;
        // inline-level here means exactly the inline outer displays.
        let inline_level = style.display.is_inline_level();
        let delegated = style.display.is_flex_or_grid();
        // §9.4.1 and §9.7 blockify a float and an out-of-flow box: its `inline`
        // display computes to `block` and it roots a block formatting context of
        // its own. `inline_level` deliberately keeps answering a different
        // question — where the box was *written* — because a float declared in the
        // middle of a run of text still leaves the line from inside that run
        // instead of becoming a block sibling of it.
        let blockified = style.float != CssFloat::None || style.position.is_out_of_flow();

        let kind = if replaced {
            BoxKind::Replaced
        } else if delegated {
            BoxKind::FlexOrGrid
        } else if blockified || !inline_level {
            BoxKind::Block
        } else {
            BoxKind::Inline
        };

        let idx = self.push(FlowNode {
            node: Some(node),
            kind,
            style: style.clone(),
            text: None,
            inline_level,
            out_of_flow: style.position.is_out_of_flow(),
            floats: style.float != CssFloat::None,
            replaced,
            col_span,
            row_span,
            // A block formatting context root stops margins escaping it and
            // contains its floats. Of the boxes that stay in the line only
            // `inline-block` qualifies — it is an atomic block box riding on a
            // line (§9.2.2), while `overflow` and friends do not apply to a plain
            // inline. A float or an out-of-flow box qualifies whatever its
            // `display` said: §9.4.1/§9.7 give it a context of its own, and that
            // context is what makes its height wrap its own floats.
            bfc_root: blockified
                || ((style.display.is_atomic_inline() || !inline_level) && style.establishes_bfc()),
            delegated,
            children: Vec::new(),
        });

        // A replaced box has no rendered children in this engine.
        if replaced {
            return idx;
        }

        // An `<input>` has no children to walk — it is a void tag — so the words it shows are made
        // here, in the same kind of leaf box a run of text anywhere else on the page makes. They
        // are the field's own style and the field's own node, so the value or placeholder is written
        // in the field's font and a press that lands on the words has landed on the field.
        let kids = match control_text(doc, node) {
            Some(text) => vec![self.push(control_box(node, style, text))],
            None => self.build_children_of(doc, node, Some(style)),
        };
        // A plain inline's children join the parent's inline context directly.
        // Everything else — block containers and atomic inlines alike — is its own
        // block container, and so is allowed anonymous boxes.
        let delegated = style.display.is_flex_or_grid();
        self.arena[idx].children = if style.display == Display::Inline {
            kids
        } else if style.display == Display::TableRow {
            // A row's children are all one kind already — cells — and anything that
            // is not one becomes a cell rather than an anonymous block.
            self.wrap_cells(style, kids)
        } else if delegated {
            self.wrap_flex_runs(style, kids)
        } else {
            self.wrap_runs(style, kids)
        };
        if delegated {
            // §Flexbox §2.1 / §Grid §6.1: a flex or grid item establishes an
            // independent formatting context of its own — its floats stay inside
            // it and its margins do not collapse through it — whatever `display`
            // it was written in. The container is already a root (§10.6 counts
            // `flex` and `grid` among the displays that root one); each item is
            // now one too, so an inline-level item that carries a float contains
            // it exactly as a block item would.
            // The children are borrowed out of the arena first: the loop below
            // writes through the same arena, and one borrow cannot do both.
            let kids = self.arena[idx].children.clone();
            for k in kids {
                self.arena[k].bfc_root = true;
            }
        }
        idx
    }

    /// Wrap everything a row holds that is not a cell in an anonymous cell of its own
    /// (§17.5.2.2).
    ///
    /// This is the row's version of [`wrap_runs`](Self::wrap_runs), and it exists for
    /// the same reason: a table formatter reads *cells* out of a row, so a word written
    /// between them — `<tr><td>one</td>and then<td>two</td></tr>`, or the `<div>` a page
    /// forgot to wrap — has to be given a cell to be laid out in, or it drops off the
    /// page. The box is a cell in every way the formatter asks about, and an anonymous
    /// one in every way the cascade is: it borrows what CSS inherits and nothing the row
    /// was styled with. Whitespace between two tags collapses away as it does anywhere
    /// else, which is what keeps the indentation of a hand-written table from becoming a
    /// column.
    fn wrap_cells(&mut self, parent_style: &Arc<ComputedStyle>, kids: Vec<usize>) -> Vec<usize> {
        let mut gen = ComputedStyle::generated_from(parent_style);
        gen.display = Display::TableCell;
        let style = Arc::new(gen);
        let mut out: Vec<usize> = Vec::with_capacity(kids.len());
        let mut run: Vec<usize> = Vec::new();
        for k in kids {
            // A cell ends the run of whatever came before it. An out-of-flow box is
            // blockified, but it is not *in* the flow: it neither starts a cell of its
            // own nor breaks the one it sits in.
            if self.arena[k].out_of_flow || !self.is_cell_box(k) {
                run.push(k);
            } else {
                self.flush_run(&style, &mut out, &mut run);
                out.push(k);
            }
        }
        self.flush_run(&style, &mut out, &mut run);
        out
    }

    /// True for the box a `display: table-cell` generates. A text box borrows the style
    /// of the element it was written in, so a text node inside a row answers `table-row`
    /// rather than being one; an anonymous cell has no node and says `table-cell`.
    fn is_cell_box(&self, id: usize) -> bool {
        let n = &self.arena[id];
        !n.is_text() && n.style.display == Display::TableCell
    }

    /// Wrap each run of inline-level siblings in an anonymous block box, the rule
    /// that keeps a block container's children all one kind. A container holding
    /// nothing but inline content needs no wrapper: that is one ordinary inline
    /// formatting context. A run is left unwrapped when it holds nothing that a
    /// line would ever format: whitespace that collapses away, out-of-flow boxes
    /// that take no part in the flow, or the two together. The boxes among them stay
    /// children of the container that holds them, which is also the box their
    /// out-of-flow insets resolve against.
    fn wrap_runs(&mut self, parent_style: &Arc<ComputedStyle>, kids: Vec<usize>) -> Vec<usize> {
        let mixed = kids
            .iter()
            .any(|k| !self.arena[*k].out_of_flow && self.arena[*k].is_block_level());
        if !mixed {
            return kids;
        }
        // Every anonymous box generated for this container is generated the same
        // way, so they share the one style built from their parent: the inherited
        // properties, and nothing the parent had specified for itself.
        let style = Arc::new(ComputedStyle::generated_from(parent_style));
        let mut out: Vec<usize> = Vec::with_capacity(kids.len());
        let mut run: Vec<usize> = Vec::new();
        for k in kids {
            // An out-of-flow box is blockified, but it is not *in* the flow: it
            // neither needs a run of its own nor breaks the one it sits in.
            let split = !self.arena[k].out_of_flow && self.arena[k].is_block_level();
            if split {
                self.flush_run(&style, &mut out, &mut run);
                out.push(k);
            } else {
                run.push(k);
            }
        }
        self.flush_run(&style, &mut out, &mut run);
        out
    }

    /// §Flexbox §4: the text runs of a flex or grid container are items too, and
    /// the delegate places *boxes* — so each contiguous run of text is given the
    /// anonymous block item the block path would have wrapped it in. A run that
    /// collapses away is not an item (§Flexbox §4.4), and [`flush_run`] drops it,
    /// exactly as it does anywhere else. Inline-level elements are items of their
    /// own — §Flexbox §2.10 blockifies them — and need no wrapper; block-level
    /// kids are items already.
    fn wrap_flex_runs(
        &mut self,
        parent_style: &Arc<ComputedStyle>,
        kids: Vec<usize>,
    ) -> Vec<usize> {
        // Every anonymous box generated for this container is generated the same
        // way, so they share the one style built from their parent.
        let style = Arc::new(ComputedStyle::generated_from(parent_style));
        let mut out: Vec<usize> = Vec::with_capacity(kids.len());
        let mut run: Vec<usize> = Vec::new();
        for k in kids {
            // Out-of-flow text is not a text run at all — it is a positioned box
            // in waiting, and the delegate never sees it.
            let is_text = self.arena[k].is_text() && !self.arena[k].out_of_flow;
            if !is_text {
                self.flush_run(&style, &mut out, &mut run);
                out.push(k);
            } else {
                run.push(k);
            }
        }
        self.flush_run(&style, &mut out, &mut run);
        out
    }

    fn flush_run(
        &mut self,
        style: &Arc<ComputedStyle>,
        out: &mut Vec<usize>,
        run: &mut Vec<usize>,
    ) {
        if run.is_empty() {
            return;
        }
        if run
            .iter()
            .all(|k| self.arena[*k].out_of_flow || self.collapsible_space(*k))
        {
            // Nothing in this run would be formatted as a line: the whitespace
            // collapses away and the out-of-flow boxes take no part in the flow, so
            // an anonymous box around them would hold no rendered content at all
            // (§9.4.2) and would only stand between those boxes and the containing
            // block their insets resolve against. Keep the boxes, drop the space.
            run.retain(|k| self.arena[*k].out_of_flow);
            out.append(run);
            return;
        }
        let kids = std::mem::take(run);
        let idx = self.push(FlowNode {
            node: None,
            kind: BoxKind::Anonymous,
            style: style.clone(),
            text: None,
            inline_level: false,
            out_of_flow: false,
            floats: false,
            replaced: false,
            // Neither a control's words, a run of text nor an anonymous wrapper crosses a column.
            col_span: 1,
            row_span: 1,
            bfc_root: false,
            delegated: false,
            children: kids,
        });
        out.push(idx);
    }

    /// True when one box is whitespace that `white-space` allows collapsing away,
    /// which is the case for the indentation sitting between two block boxes.
    ///
    /// `pub(crate)` because the flex path asks the same question of a child before
    /// making it an item: the indentation between two flex items is not an item
    /// (§Flexbox §4.4 — only *in-flow* children are), and a run of whitespace that
    /// the block path collapses away is the same run here.
    pub(crate) fn collapsible_space(&self, id: usize) -> bool {
        let node = &self.arena[id];
        let Some(text) = node.text.as_ref() else {
            return false;
        };
        if !text.bytes().all(|b| b.is_ascii_whitespace()) {
            return false;
        }
        let ws = node.style.white_space;
        if ws.preserves_newlines() {
            // A newline in the run is content; a run of plain spaces in the
            // space-preserving values is content too.
            !text.contains('\n') && !matches!(ws, WhiteSpace::Pre | WhiteSpace::PreWrap)
        } else {
            !matches!(ws, WhiteSpace::BreakSpaces)
        }
    }
}

/// The leaf text box of a control that keeps its words in an attribute rather than in a child —
/// see [`control_text`]. It is an ordinary text box in every other respect: measured, broken
/// across lines and painted by the same code as the words of a paragraph.
fn control_box(node: NodeId, style: &Arc<ComputedStyle>, text: String) -> FlowNode {
    FlowNode {
        node: Some(node),
        kind: BoxKind::Text,
        style: style.clone(),
        text: Some(Arc::new(text)),
        inline_level: true,
        out_of_flow: false,
        floats: false,
        replaced: false,
        col_span: 1,
        row_span: 1,
        bfc_root: false,
        delegated: false,
        children: Vec::new(),
    }
}

/// A control the reader writes into, and what it shows while they do.
///
/// `control_text` also includes an empty field's placeholder. This answers the editable question:
/// the value a field holds and what an edit changes, together with whether the page asked for it
/// not to change. The placeholder stays out of that value and of the offsets an edit uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    /// The characters the reader is writing — an `<input>`'s `value`, the text a `<textarea>`
    /// holds. This is what an edit changes.
    pub value: String,
    /// What the page shows for those characters: the same words, except that a password shows one
    /// bullet for each. A caret is measured against this, because this is what is on the page. An
    /// empty field's placeholder is not included: it is not one of the reader's characters.
    pub shown: String,
    /// Written `readonly` or `disabled`: the caret moves through the words and nothing changes them.
    pub fixed: bool,
    /// A `<textarea>` takes a newline from `Enter` and wraps the words across lines; a one-line field
    /// does neither, and `Home` and `End` mean its whole value rather than the line the caret is on.
    pub multiline: bool,
}

/// The control `node` is, when it is one the reader writes into — a text-like `<input>` or a
/// `<textarea>`. `None` for everything else, because a `<button>`'s label and a checkbox's `value`
/// are words the page chose rather than words the reader is writing, and `None` is what tells the
/// engine to leave the key alone.
pub fn control_of(doc: &Document, node: NodeId) -> Option<Control> {
    let tag = doc.tag_of(node).map(|a| doc.atom(a))?;
    // A name this document never mentions is a name no element carries, which answers the same as
    // the attribute being absent. `readonly` and `disabled` are flags: present is what means set,
    // whatever they were written as.
    let named = |what: &str| {
        doc.lookup(what)
            .and_then(|a| doc.attr(node, a))
            .unwrap_or("")
    };
    let flagged = |what: &str| doc.lookup(what).is_some_and(|a| doc.has_attr(node, a));
    let fixed = flagged("readonly") || flagged("disabled");
    match tag {
        // A `<textarea>` keeps its words where every element keeps text, as its own content, so
        // that is both what it holds and what it shows.
        "textarea" => {
            let value = doc.text_content(node);
            Some(Control {
                shown: value.clone(),
                value,
                fixed,
                multiline: true,
            })
        }
        "input" => {
            let typ = named("type").trim();
            if !TEXTUAL_TYPES
                .iter()
                .any(|name| name.eq_ignore_ascii_case(typ))
            {
                return None;
            }
            let value = named("value").to_string();
            Some(Control {
                shown: input_value_text(typ, &value).unwrap_or_default(),
                value,
                fixed,
                multiline: false,
            })
        }
        _ => None,
    }
}

/// A leaf text box. Whitespace collapsing happens in the formatter, the only
/// place that knows what preceded the run.
fn text_node(doc: &Document, node: NodeId, inherited: Option<&Arc<ComputedStyle>>) -> FlowNode {
    let text = Arc::new(doc.node(node).map(|n| n.data.clone()).unwrap_or_default());
    FlowNode {
        node: Some(node),
        kind: BoxKind::Text,
        style: match inherited {
            Some(s) => s.clone(),
            None => Arc::new(ComputedStyle::default()),
        },
        text: Some(text),
        inline_level: true,
        out_of_flow: false,
        floats: false,
        replaced: false,
        col_span: 1,
        row_span: 1,
        bfc_root: false,
        delegated: false,
        children: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::{col_span_of, control_of, control_text, row_span_of};
    use frits_core::dom::{Document, NodeId};

    fn by_id(doc: &Document, id: &str) -> NodeId {
        let name = doc.lookup("id").expect("this page uses `id`");
        doc.descendants(NodeId::ROOT)
            .into_iter()
            .find(|node| doc.attr(*node, name) == Some(id))
            .unwrap_or_else(|| panic!("no element of this page is called `{id}`"))
    }

    #[test]
    fn an_empty_textual_input_displays_placeholder_without_editing_it() {
        let doc = frits_html::parse(
            r#"<input id=q type=search placeholder="Zoek in de site">
               <input id=filled value=typed placeholder="Zoek in de site">
               <input id=button type=submit placeholder="Not a field label">"#,
        )
        .doc;
        let empty = by_id(&doc, "q");
        assert_eq!(
            control_text(&doc, empty).as_deref(),
            Some("Zoek in de site")
        );
        let field = control_of(&doc, empty).expect("a textual input can be edited");
        assert_eq!(field.value, "", "the placeholder is not a value");
        assert_eq!(field.shown, "", "the caret has no placeholder characters");

        let filled = by_id(&doc, "filled");
        assert_eq!(control_text(&doc, filled).as_deref(), Some("typed"));
        assert_eq!(control_of(&doc, filled).unwrap().shown, "typed");
        assert_eq!(
            control_text(&doc, by_id(&doc, "button")),
            None,
            "a button's placeholder is not its label"
        );
    }

    #[test]
    fn password_values_keep_their_bullets_and_empty_ones_keep_their_placeholder() {
        let doc = frits_html::parse(
            r#"<input id=empty type=password placeholder="Wachtwoord">
               <input id=filled type=password value=abc placeholder="Wachtwoord">"#,
        )
        .doc;
        let empty = by_id(&doc, "empty");
        assert_eq!(control_text(&doc, empty).as_deref(), Some("Wachtwoord"));
        assert_eq!(control_of(&doc, empty).unwrap().shown, "");

        let filled = by_id(&doc, "filled");
        assert_eq!(control_text(&doc, filled).as_deref(), Some("•••"));
        assert_eq!(control_of(&doc, filled).unwrap().shown, "•••");
    }

    /// `colspan` is a run of ASCII digits, and everything else about it is what HTML does with a
    /// value that is not one: a page writing `colspan=0` is answered with the one column §HTML4.9.11
    /// gives a value below one, not with the "across to the last column" it may have meant, and a
    /// thousand columns is where the counting stops however many digits were written.
    #[test]
    fn a_colspan_says_its_number_in_ascii_digits() {
        for (written, spans) in [
            ("2", 2),
            (" 3 ", 3),
            ("7x", 7),
            ("", 1),
            ("0", 1),
            ("-2", 1),
            ("+4", 1),
            ("two", 1),
            ("1000", 1000),
            ("1001", 1000),
            ("2000", 1000),
            ("99999999999999999999999", 1000),
        ] {
            assert_eq!(col_span_of(written), spans, "colspan={written:?}");
        }
    }

    /// `rowspan` follows the same rule of digits, with the one difference HTML gives it: zero is a
    /// value here rather than a mistake, meaning "all the remaining rows in the row group"
    /// (§HTML4.9.11). How many those remaining are is the grid's business and not the attribute's, so
    /// the zero is what comes back; sixty-five thousand five hundred and thirty-four rows is where
    /// the counting stops, a thousand rows short of where `colspan` stops.
    #[test]
    fn a_rowspan_says_its_number_and_leaves_zero_standing() {
        for (written, spans) in [
            ("2", 2),
            (" 3 ", 3),
            ("7x", 7),
            ("0", 0),
            ("00", 0),
            ("65534", 65_534),
            ("65535", 65_534),
            ("99999999999999999999999", 65_534),
            ("", 1),
            ("-2", 1),
            ("+4", 1),
            ("two", 1),
        ] {
            assert_eq!(row_span_of(written), spans, "rowspan={written:?}");
        }
    }
}
