//! CSS flow layout: block stacking, inline line breaking, floats, positioning.
//!
//! The box tree in [`crate::tree`] says which boxes exist; this says where they
//! land. It implements the CSS 2.1 visual formatting model for the ordinary
//! cases a document is mostly made of, and leaves the two sublanguages it cannot
//! express (flex, grid) to taffy.
//!
//! * A *block container* stacks its block-level children vertically, each below
//!   the previous one's margin box.
//! * A *block formatting context* (BFC) root contains its floats and stops
//!   margins escaping it. The viewport, floats, atomic inlines, `overflow` other
//!   than `visible`, `display: flow-root` and absolutely positioned boxes are all
//!   BFC roots.
//! * *Adjacent* vertical margins collapse to the larger of the pair; a box with
//!   nothing separating it from its first or last child lets that child's margin
//!   escape through it ([`Flow::collapsed_top`], [`Flow::collapsed_bottom`]) —
//!   which is why two stacked `<p>`s sit one margin apart rather than two, and
//!   why a `<p>`'s margin can push its whole `<body>`.
//! * *Inline* content is laid out by a line breaker that measures with
//!   [`crate::TextMeasurer`] and fills [`LineBox`]es with baselines.
//! * *Floats* leave the block flow but keep shrinking the line boxes beside them,
//!   the one part of CSS that makes inline layout two-dimensional: where a line
//!   ends depends on what was floated above it.
//! * *Positioning* runs after the flow: `relative` shifts a finished subtree,
//!   `absolute`/`fixed` are laid out against their containing block, `sticky`
//!   behaves as `relative` (it would need a scroll offset to do more).
//!
//! ## Box geometry
//!
//! [`LayoutBox`] fields carry boxes rather than offsets, following what
//! [`LayoutBox::content`] already promises:
//!
//! | field     | box                                         |
//! |-----------|---------------------------------------------|
//! | `rect`    | border box, the box layout positions        |
//! | `margin`  | margin box — `rect` outset by the used margins |
//! | `padding` | content box — `rect` inset by border + padding |
//! | `border`  | padding box — `rect` inset by the border widths |
//!
//! ## Not here yet
//!
//! Hyphenation, and the line-breaking rules that would give `word-break: keep-all` something to
//! forbid: `word-break` says where lines may break within a word (§CSS-TEXT-3 §5.1), but the
//! breaker knows a word only as a run between spaces and no break opportunity inside one beyond
//! the cuts `overflow-wrap` and `word-break` make, so a run of characters no space falls in — a
//! CJK sentence, say — rides over the edge of the line it cannot fit, `keep-all`'s answer for it
//! whether the page asked or not. Nothing of `vertical-align` is left unread: `sub`,
//! `super` and `middle` move a box off the baseline its line was given, a `<length>` and a
//! `<percentage>` — a `calc` sum of the two included — move it by just that distance, a share in
//! such a distance being taken of the line-height of the box the value was written on,
//! `text-top` and `text-bottom` line one edge of a box up with the content area of the box it is
//! aligned against,
//! `top` and `bottom` pin a box and everything written inside it to an edge of that line, and the
//! line makes room for whatever has been moved. A table cell reads the values that name an edge or a
//! middle against its *row* rather than its line and is aligned at the baseline for the rest of them,
//! which is what §17.5.3 asks of it. Each remaining gap is marked where it would go. A table's rows
//! and columns are laid out (§17.4-17.5), cells and all, across as many of them as a `colspan` or
//! `rowspan` reaches, and a table's borders are settled by either of §17.6's models: the separated one
//! as each box paints its own, the collapsing one line by line before a box of the table is measured.
//! A word too wide for its line does
//! break where `overflow-wrap` or `word-break` says it may, and the cut falls between characters: no
//! cluster table backs it, so a combining mark can be left off the letter it belongs to.
//! Of the replaced boxes a page writes, the formatter reads the picture's own size and
//! the `width` and `height` the page asked for — and it reads those two only because
//! [`frits_css::hints`] turns them into the properties they are hints for (§HTML15.4.3), so no size
//! here comes off an attribute. `srcset` and `<picture>` decide *which* picture a box holds, which is
//! a question an attribute-reading pass answers. *How* the picture a box holds fills the
//! box it was measured into is `object-fit`, and that is the painter's to answer.
//! Painting is a separate stage (`frits-paint`) but follows this crate:
//! hit testing and the display list order children by `PaintKey` — `order`, the
//! painting step, then `z-index` — and settle the stacking-context cases a box can
//! answer for on its own. What neither does yet is lift a `z-index` past the parent
//! that carries it, so a descendant cannot escape into a grandparent's sort.

use std::sync::Arc;

use frits_core::dom::{Document, NodeId, NodeKind};
use frits_core::geometry::{Edges, Pt, Rect, Sz};
use frits_core::layout::{BoxKind, CollapsedBorders, LayoutBox, LineBox};
use frits_core::paint::ImageBits;
use frits_core::style::{
    BorderCollapse, BorderStyle, Clear, ComputedStyle, Display, FlexDirection, Float as CssFloat,
    FontSpec, GridTemplate, GridTrack, Length, OverflowWrap, Position, ResolveCtx, TableLayout,
    TextAlign, TextWrap, VerticalAlign, Visibility, WhiteSpace, WordBreak,
};
use frits_core::Color;
use rustc_hash::FxHashMap;
// The local `crate::taffy` adapter module shadows the crate name in this file's
// paths, so the delegate's own types are imported through the `::` root.
use ::taffy::{
    tree::NodeId as TNodeId, AvailableSpace, Dimension, LayoutInput, LayoutOutput,
    LengthPercentage, Size as TSize, TaffyTree,
};

use crate::hyphen::{self, HYPHEN};
use crate::linebreak;
use crate::subgrid;
use crate::taffy;
use crate::text::{FragMetrics, TextMeasurer};
use crate::tree::{col_span_of, BoxTree, FlowNode};

/// The pictures the page's replaced boxes asked for, keyed by the `src` exactly as
/// the page wrote it.
///
/// Raw rather than resolved because a URL is a networking fact and this crate has no
/// business knowing one: the engine resolves each `src` against the document's base,
/// looks the answer up in its decoded cache, and hands the pair over. A `src` that is
/// missing from the map is an image that has not arrived — the same thing as one that
/// never existed, as far as a box's size is concerned.
pub type Images = FxHashMap<String, Arc<ImageBits>>;

/// What one flow pass produced, beyond the tree itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FlowStats {
    /// Boxes in the layout tree ([`LayoutBox::count`]).
    pub boxes: usize,
    /// Line boxes in the layout tree ([`LayoutBox::count_lines`]).
    pub line_boxes: usize,
    /// Widest and lowest painted edge: the document's scroll size.
    pub scroll: Sz,
}

/// The content box of a containing block, in layer coordinates.
///
/// `h` is `None` when the height is indefinite, which is what makes a percentage
/// height behave as `auto`.
#[derive(Clone, Copy, Debug)]
struct CB {
    x: f32,
    y: f32,
    w: f32,
    h: Option<f32>,
}

impl CB {
    /// The length-resolution context for a child of this containing block.
    #[inline]
    fn ctx(&self, font_size: f32, root_font: f32, viewport: Sz) -> ResolveCtx {
        ResolveCtx {
            containing_w: self.w,
            containing_h: self.h,
            font_size,
            root_font_size: root_font,
            viewport_w: viewport.w,
            viewport_h: viewport.h,
        }
    }
}

/// A border-box size worked out of a box's opposing insets rather than out of its
/// content — one axis per slot, `None` where the size comes the usual way.
type Size = (Option<f32>, Option<f32>);

/// What every box in normal flow is sized by: nothing but its own content.
const UNSOLVED: Size = (None, None);

/// A laid-out box handed back to whoever asked for it.
struct Placed {
    /// Border box, layer coordinates.
    rect: Rect,
    /// Content box: the containing block for this box's own children and the
    /// anchor for its out-of-flow descendants.
    content: Rect,
    /// Baseline measured from the top of the border box, when there is one —
    /// baseline-aligned inlines need it.
    baseline: Option<f32>,
    /// Lowest and rightmost painted edge inside the box, for `scroll_height` and
    /// the document's scroll size.
    max_bottom: f32,
    max_right: f32,
    /// The finished layout box.
    node: LayoutBox,
}

/// One float registered with the block formatting context that contains it.
#[derive(Clone, Copy, Debug)]
struct FloatRec {
    side: CssFloat,
    rect: Rect,
}

/// The floats of one block formatting context, in placement order.
#[derive(Debug, Default)]
struct Floats {
    list: Vec<FloatRec>,
}

impl Floats {
    fn push(&mut self, side: CssFloat, rect: Rect) {
        self.list.push(FloatRec { side, rect });
    }

    #[inline]
    fn is_left(side: CssFloat) -> bool {
        matches!(side, CssFloat::Left | CssFloat::InlineStart)
    }

    /// How far the left edge of a box spanning `[y, y + h)` must move right to
    /// clear the floats beside it.
    fn left_inset(&self, x: f32, y: f32, h: f32) -> f32 {
        let mut inset = 0.0f32;
        for f in &self.list {
            if Floats::is_left(f.side) && spans(f.rect, y, h) {
                inset = inset.max(f.rect.right() - x);
            }
        }
        inset.max(0.0)
    }

    /// The mirror image of [`Floats::left_inset`], measured from `x_right`.
    fn right_inset(&self, x_right: f32, y: f32, h: f32) -> f32 {
        let mut inset = 0.0f32;
        for f in &self.list {
            if !Floats::is_left(f.side) && spans(f.rect, y, h) {
                inset = inset.max(x_right - f.rect.left());
            }
        }
        inset.max(0.0)
    }

    /// The edge a `clear` value has to descend below, `None` when there is
    /// nothing on that side to clear.
    fn clear_bottom(&self, clear: Clear) -> Option<f32> {
        let mut bottom: Option<f32> = None;
        for f in &self.list {
            let matches = match clear {
                Clear::Left => Floats::is_left(f.side),
                Clear::Right => !Floats::is_left(f.side),
                Clear::Both => true,
                Clear::None => false,
            };
            if matches {
                bottom = Some(bottom.map_or(f.rect.bottom(), |b| b.max(f.rect.bottom())));
            }
        }
        bottom
    }

    /// The nearest bottom of a float overlapping the band at `y`.
    ///
    /// The caller tests the new band again before moving again. Jumping below
    /// every overlapping float would skip a position where this float already
    /// fits beside a tall float on the other side.
    fn place_y(&self, y: f32, h: f32) -> f32 {
        let mut nearest: Option<f32> = None;
        for f in &self.list {
            if spans(f.rect, y, h) {
                let bottom = f.rect.bottom();
                if bottom > y && nearest.is_none_or(|current| bottom < current) {
                    nearest = Some(bottom);
                }
            }
        }
        nearest.unwrap_or(y)
    }
}

/// True when `r` covers any of the vertical span `[y, y + h)`.
#[inline]
fn spans(r: Rect, y: f32, h: f32) -> bool {
    r.bottom() > y && r.top() < y + h
}

/// Collapse two colliding vertical margins: the most positive and the most
/// negative survive, so a positive and a negative margin add up.
#[inline]
fn collapse(a: f32, b: f32) -> f32 {
    a.max(b).max(0.0) + a.min(b).min(0.0)
}

/// A length that can never resolve to anything but zero: `0`, `0px`, or a
/// negative length (padding and margins clamp). A percentage is never
/// zero-ish — it depends on a containing block this call has not resolved.
#[inline]
fn zero_len(l: Length) -> bool {
    match l {
        Length::Zero => true,
        Length::Px(v) => v <= 0.0,
        _ => false,
    }
}

/// An out-of-flow box waiting for the nearest positioned ancestor to lay it out.
///
/// The flow cannot resolve it where it finds it: the containing block's rect is
/// not final until that ancestor's own content is laid out, so the box bubbles up
/// with its static position — where it would have been in flow, which is what
/// `left: auto`/`top: auto` place it at.
#[derive(Clone, Copy, Debug)]
struct Pending {
    id: usize,
    static_pt: Pt,
}

/// Stop delegating nested measurement and placement after this many containers.
/// The direct block fallback avoids recursively measuring and placing atomic
/// inline descendants, which would otherwise repeat the same subtree forever.
const MAX_DELEGATE_DEPTH: usize = 8;

/// One layout pass over one box tree.
///
/// The containing block travels down the recursion in arguments rather than in a
/// stack, so the state here is only what resolving a length needs: the document
/// (for `<br>`), the box tree, the viewport and the root font-size.
#[derive(Clone)]
struct Flow<'a> {
    doc: &'a Document,
    tree: &'a BoxTree,
    viewport: Sz,
    /// The initial containing block: the viewport, and the containing block of
    /// everything no positioned ancestor claims — `position: fixed` included.
    icb: CB,
    /// Root font-size, for `rem`.
    root_font: f32,
    /// The pictures that have arrived, for the replaced boxes that size themselves
    /// from one.
    images: &'a Images,
    /// The border widths §17.6.2 gives every box of every collapsing table of the page, keyed by
    /// box-tree id and worked out before a word is measured ([`collapse_borders`](Self::collapse_
    /// borders)).
    ///
    /// A collapsing table's borders belong to the *table* rather than to the box they are drawn on:
    /// a cell is spaced and painted by half of a line its neighbour fought for, and no cell can
    /// know that on its own. Asking the table again from wherever the answer is needed would be
    /// both the slow way round and a different answer in the two passes that measure a table, so
    /// the whole table is settled once, here, and every box of it reads the same figure.
    collapse: FxHashMap<usize, Lines>,
    /// The subgrid answers of the boxes laid out so far, keyed by box-tree id:
    /// [`subgrid::resolve`] worked them out where the parent's grid placed
    /// each item, and a subgrid wears the tracks, names and gutters its answer
    /// gives it — a subgrid of a subgrid reads its parent's answer from here
    /// the same way a sheet's template would have been read. The map fills as
    /// the walk places items and leaves with the pass, nothing caching across
    /// passes.
    subgrids: FxHashMap<usize, subgrid::Resolved>,
    /// Delegate measurements are pure once the item, its width and height, and
    /// the fallback depth are known: `block_box` gets a fresh containing block.
    /// Subgrid updates clear this cache because they can change a nested item's
    /// size.
    measure_cache: FxHashMap<(usize, u32, u32, usize), TSize<f32>>,
    /// Nested delegated containers, bounded so a deep inline grid cannot
    /// recursively probe itself for ever during either measurement or placement.
    delegate_depth: usize,
    /// The flex item currently being measured. Its own specified width is not
    /// its content-based minimum; descendants still keep their specified widths.
    flex_item_depth: Option<usize>,
}

/// Lay out the styled document, in layer coordinates.
///
/// The viewport doubles as the initial containing block, so the returned box is
/// positioned exactly where the canvas draws it.
///
/// No picture is in hand: every replaced box on the page sizes itself as though its
/// image had not arrived, which is what [`layout_flow_with_images`] is for once it has.
pub fn layout_flow(
    doc: &Document,
    viewport: Sz,
    text: &mut TextMeasurer,
) -> (LayoutBox, FlowStats) {
    layout_flow_with_images(doc, viewport, text, &Images::default())
}

/// Lay out the styled document with the page's decoded pictures in hand.
///
/// `images` is keyed by the `src` as the page wrote it — see [`Images`]. A replaced box
/// whose picture is there takes its intrinsic size from it and carries it down to the
/// display list; one whose picture is not stays as empty as it was.
pub fn layout_flow_with_images(
    doc: &Document,
    viewport: Sz,
    text: &mut TextMeasurer,
    images: &Images,
) -> (LayoutBox, FlowStats) {
    // Walking from the document node makes `<html>` a top-level box; a fragment
    // with no `<html>` (a detached subtree, a test fixture) lays out too.
    let tree = BoxTree::build(doc, NodeId::ROOT);
    let root_font = tree
        .roots
        .first()
        .map(|&id| tree.node(id).style.font.size)
        .unwrap_or_else(|| frits_core::style::FontSpec::default().size);
    let icb = CB {
        x: 0.0,
        y: 0.0,
        w: viewport.w.max(0.0),
        h: Some(viewport.h.max(0.0)),
    };
    let mut flow = Flow {
        doc,
        tree: &tree,
        viewport,
        icb,
        root_font,
        images,
        collapse: FxHashMap::default(),
        subgrids: FxHashMap::default(),
        measure_cache: FxHashMap::default(),
        delegate_depth: 0,
        flex_item_depth: None,
    };
    // Every collapsing table of the page has its lines fought over before any box of it is
    // measured, since the width a cell's own border leaves it is a question about the table
    // (see [`collapse_borders`](Flow::collapse_borders)).
    flow.collect_collapse();
    let mut floats = Floats::default();
    let mut pending: Vec<Pending> = Vec::new();
    let mut roots: Vec<Placed> = Vec::new();
    let mut cursor = icb.y;
    let mut prev_margin = 0.0f32;
    // The viewport is a block formatting context root, but `<body>`'s margin
    // propagating through `<html>` onto the canvas is real behaviour, so the
    // top-level boxes are treated as one collapsing run.
    for i in 0..tree.roots.len() {
        let id = tree.roots[i];
        if tree.node(id).out_of_flow {
            pending.push(Pending {
                id,
                static_pt: Pt::new(icb.x, cursor),
            });
            continue;
        }
        let top = collapse(prev_margin, flow.collapsed_top(id, icb.w));
        prev_margin = flow.collapsed_bottom(id, icb.w);
        cursor += top;
        let placed = flow.block_box(text, id, icb, UNSOLVED, cursor, &mut floats, &mut pending);
        cursor = placed.rect.bottom();
        roots.push(placed);
    }
    // Still pending means no positioned ancestor claimed them, so the viewport
    // owns them; they join the root's children and paint over the flow's output.
    // They travel as `Placed` rather than as bare boxes so the overflow each one
    // reached keeps the extent it was measured at.
    let anchor = Rect::new(icb.x, icb.y, icb.w, icb.h.unwrap_or(0.0));
    let mut extra: Vec<Placed> = Vec::new();
    flow.resolve_pending(text, anchor, &mut extra, &mut pending);
    roots.append(&mut extra);
    finish(doc, viewport, roots)
}

/// Assemble the root of the layout tree out of the top-level boxes.
fn finish(doc: &Document, viewport: Sz, mut roots: Vec<Placed>) -> (LayoutBox, FlowStats) {
    // The page's own scrollable overflow, taken from the placements rather than
    // from a walk of the finished tree: `Placed` has already stopped at every box
    // that clips, and a walk would find the content a scroll container hides and
    // hand the page a scrollbar for it (§10.5 — clipped overflow belongs to the
    // clipper's scroll area alone).
    let (mut low, mut far) = (0.0f32, 0.0f32);
    for p in &roots {
        low = low.max(p.max_bottom);
        far = far.max(p.max_right);
    }
    // One root element (`<html>`) is the normal case and *is* the root box; with
    // several (or none) the initial containing block becomes an anonymous box so
    // the tree still has a single root.
    let mut root = if roots.len() == 1 {
        roots.pop().unwrap().node
    } else {
        let union = roots.iter().map(|p| p.rect).fold(Rect::ZERO, |a, r| {
            if a.is_empty() {
                r
            } else {
                a.union(&r)
            }
        });
        let mut b = LayoutBox::new(
            BoxKind::Block,
            Rect::new(0.0, 0.0, viewport.w.max(0.0), viewport.h.max(0.0)),
        );
        b.node = doc.html_root();
        if union.bottom() > b.rect.bottom() || union.right() > b.rect.right() {
            b.rect = Rect::new(
                0.0,
                0.0,
                viewport.w.max(union.right()),
                viewport.h.max(union.bottom()),
            );
        }
        b.scroll_height = b.rect.h;
        b.scroll_width = b.rect.w;
        b.children = roots.into_iter().map(|p| p.node).collect();
        b.painted = b.children.iter().fold(b.rect, |a, c| a.union(&c.painted));
        b
    };
    root.document_root = true;
    let boxes = root.count();
    let line_boxes = root.count_lines();
    // A clipping root keeps its overflow in its own scroll box even though `Placed::max_bottom`
    // stops at that root's border. Include that scroll box when the root is the document scroller;
    // otherwise a tall page with `overflow` on `<html>` reports a viewport-sized `scrollHeight`
    // while its body and descendants visibly extend much farther.
    let root_right = (root.border.x + root.scroll_width).max(root.rect.right());
    let root_bottom = (root.border.y + root.scroll_height).max(root.rect.bottom());
    let scroll = Sz::new(root_right.max(far), root_bottom.max(low));
    (
        root,
        FlowStats {
            boxes,
            line_boxes,
            scroll,
        },
    )
}

/// The rightmost / lowest edge of a subtree's border boxes.
/// The border widths that actually take up space: `none` and `hidden` borders
/// paint nothing and, per CSS 2.1 §17.2, occupy none either.
fn painted_borders(st: &ComputedStyle) -> Edges {
    use frits_core::style::BorderStyle as Bs;
    let keep = |w: f32, style: Bs| match style {
        Bs::None | Bs::Hidden => 0.0,
        _ => w,
    };
    let b = st.border_widths.at(st.font.size);
    Edges {
        top: keep(b.top, st.border_styles[0]),
        right: keep(b.right, st.border_styles[1]),
        bottom: keep(b.bottom, st.border_styles[2]),
        left: keep(b.left, st.border_styles[3]),
    }
}

/// Whether a grid has an explicit or adopted track list that must exist even
/// when it has no items. Taffy otherwise treats a childless grid root as a leaf.
fn grid_has_explicit_tracks(st: &ComputedStyle, resolved: Option<&subgrid::Resolved>) -> bool {
    resolved.is_some_and(|r| r.columns.is_some() || r.rows.is_some())
        || matches!(&st.grid_template_columns, GridTemplate::Standalone(tracks) if !tracks.is_empty())
        || matches!(&st.grid_template_rows, GridTemplate::Standalone(tracks) if !tracks.is_empty())
        || st.grid_template_areas.is_some()
}

impl Flow<'_> {
    #[inline]
    fn node(&self, id: usize) -> &FlowNode {
        self.tree.node(id)
    }

    /// Resolve lengths for a box of this style inside `cb`.
    #[inline]
    fn ctx(&self, st: &ComputedStyle, cb: CB) -> ResolveCtx {
        cb.ctx(st.font.size, self.root_font, self.viewport)
    }

    /// Used padding of a box, percentages against its containing block's width.
    fn padding_of(&self, st: &ComputedStyle, cb: CB) -> Edges {
        st.padding.resolve(&self.ctx(st, cb))
    }

    /// Used margin of a box. `auto` becomes `0` here; centering and the
    /// over-constrained case are handled where the width is resolved.
    fn margin_of(&self, st: &ComputedStyle, cb: CB) -> Edges {
        st.margin.resolve(&self.ctx(st, cb))
    }

    /// The first in-flow block-level child, whose top margin is the candidate
    /// for collapsing with ours.
    fn first_block_child(&self, n: &FlowNode) -> Option<usize> {
        n.children.iter().copied().find(|&c| {
            let k = self.node(c);
            k.is_block_level() && !k.out_of_flow && !k.floats
        })
    }

    fn last_block_child(&self, n: &FlowNode) -> Option<usize> {
        n.children.iter().copied().rev().find(|&c| {
            let k = self.node(c);
            k.is_block_level() && !k.out_of_flow && !k.floats
        })
    }

    /// A box's margin box top edge is not `own margin-top`: with nothing
    /// separating them, the first child's margin escapes and the two collapse.
    /// `<body>` inside `<html>` is the case that shows — its 8px margin moves the
    /// whole page because it propagates all the way to the viewport.
    fn collapsed_top(&self, id: usize, cbw: f32) -> f32 {
        let n = self.node(id);
        let own = self
            .margin_of(
                &n.style,
                CB {
                    x: 0.0,
                    y: 0.0,
                    w: cbw,
                    h: None,
                },
            )
            .top;
        if !self.propagates_top(n) {
            return own;
        }
        match self.first_block_child(n) {
            Some(first) => collapse(own, self.collapsed_top(first, self.content_w_of(n, cbw))),
            None => own,
        }
    }

    /// The mirror image, for the last child's bottom margin.
    fn collapsed_bottom(&self, id: usize, cbw: f32) -> f32 {
        let n = self.node(id);
        let st = &n.style;
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: cbw,
            h: None,
        };
        let own = st.margin.bottom.resolve(&self.ctx(st, cb)).unwrap_or(0.0);
        if !self.propagates_bottom(n) {
            return own;
        }
        match self.last_block_child(n) {
            Some(last) => collapse(own, self.collapsed_bottom(last, self.content_w_of(n, cbw))),
            None => own,
        }
    }

    /// Whether our first child's top margin escapes through our top edge: no
    /// border, no padding, not a BFC root, and both boxes are block-level.
    fn propagates_top(&self, n: &FlowNode) -> bool {
        let st = &n.style;
        !n.bfc_root
            && !n.out_of_flow
            && !n.floats
            && !n.inline_level
            && !n.replaced
            && !n.delegated
            && st.position == Position::Static
            && painted_borders(st).top == 0.0
            && zero_len(st.padding.top)
    }

    fn propagates_bottom(&self, n: &FlowNode) -> bool {
        let st = &n.style;
        !n.bfc_root
            && !n.out_of_flow
            && !n.floats
            && !n.inline_level
            && !n.replaced
            && !n.delegated
            && st.position == Position::Static
            && st.height.is_auto()
            // Only a `min-height` that can actually hold the box open keeps the
            // last child's margin inside; `auto` and `0` — the initial value — do
            // not, or every plain box would count as bounded.
            && st.min_height.is_no_bound()
            && painted_borders(st).bottom == 0.0
            && zero_len(st.padding.bottom)
    }

    /// A child's content width, needed to resolve the *grandchild's* percentage
    /// margins while collapsing. Approximated by stripping this box's own
    /// horizontal padding, border and margin.
    fn content_w_of(&self, n: &FlowNode, cbw: f32) -> f32 {
        let st = &n.style;
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: cbw,
            h: None,
        };
        let extra = self.padding_of(st, cb).horizontal()
            + painted_borders(st).horizontal()
            + self.margin_of(st, cb).horizontal();
        (cbw - extra).max(0.0)
    }

    /// Whether this box anchors its absolutely positioned descendants.
    #[inline]
    fn is_containing_block(&self, n: &FlowNode) -> bool {
        n.style.position != Position::Static
    }
}

/// What laying out a container's children produced.
struct Run {
    /// Child boxes, in paint order.
    boxes: Vec<LayoutBox>,
    /// Line boxes generated by inline content, for hit-testing and selection.
    lines: Vec<LineBox>,
    /// Content height, *excluding* any margin that escaped through the bottom.
    height: f32,
    /// Margin collapsing out through the top edge, and the margin sitting below
    /// the last child. The caller collapses these with its own and its
    /// siblings'; neither is part of `height`.
    first_top: f32,
    last_bottom: f32,
    /// Baseline of the first line box, measured from the content top — what this
    /// container contributes to a sibling aligned on the baseline.
    baseline: Option<f32>,
    /// Farthest painted edges reached inside, for `scroll_height` and overflow.
    max_bottom: f32,
    max_right: f32,
}

impl Flow<'_> {
    /// Stack a container's in-flow children vertically.
    ///
    /// `floats` are the floats this context has to respect; the ones its children
    /// add to that list are also the ones this box has to contain. `pending`
    /// collects out-of-flow descendants so the nearest positioned ancestor can
    /// place them once its own rect is final. `indent_ref` is the width of this
    /// container's own containing block — one box up from `cb`, which is the
    /// content box its children are placed in — and the width a `text-indent`
    /// percentage is a share of (§CSS21 §16.1).
    fn block_children(
        &mut self,
        text: &mut TextMeasurer,
        container: usize,
        cb: CB,
        indent_ref: f32,
        floats: &mut Floats,
        pending: &mut Vec<Pending>,
    ) -> Run {
        // The children are borrowed out of the arena, which is never mutated
        // during layout — that is what lets `&mut self` and these `&FlowNode`
        // live at the same time.
        let kids = &self.tree.node(container).children;
        let mut boxes: Vec<LayoutBox> = Vec::with_capacity(kids.len());
        let mut lines: Vec<LineBox> = Vec::new();
        let mut cursor = cb.y;
        let mut prev_margin = 0.0f32;
        let mut first_top = 0.0f32;
        let mut last_bottom = 0.0f32;
        let mut baseline: Option<f32> = None;
        let mut max_bottom = cb.y;
        let mut max_right = cb.x + cb.w;
        let mut first = true;
        // Whether a first child's top margin can escape through our own top edge.
        let escapes_top = self.propagates_top(self.tree.node(container));
        // Only a block formatting context root — `flow-root`, an atomic inline, a
        // float, an out-of-flow box, anything that clips — grows to wrap its floats
        // (§10.6.3, §9.4.1). A plain block collapses and the float overflows it,
        // which is the hole a clearfix exists to fill.
        let contains_floats = self.tree.node(container).bfc_root;
        // Floats pushed from here on belong to this context and have to be
        // contained by it; the ones already in the list are an outer concern.
        let float_mark = floats.list.len();

        let mut i = 0;
        while i < kids.len() {
            let id = kids[i];
            let node = self.tree.node(id);
            if node.out_of_flow {
                // Its position only settles once an ancestor's rect does; the
                // static position is where it would have sat here.
                pending.push(Pending {
                    id,
                    static_pt: Pt::new(cb.x, cursor),
                });
                i += 1;
                continue;
            }
            let clear = node.style.clear;
            if clear != Clear::None {
                if let Some(bottom) = floats.clear_bottom(clear) {
                    cursor = cursor.max(bottom);
                    prev_margin = 0.0;
                }
            }
            if node.floats {
                // A float takes no vertical space in the block flow — later
                // blocks overlap it, which is what CSS says — though a BFC root
                // still grows to contain it.
                let placed = self.float_box(text, id, cb, cursor, floats, pending);
                max_bottom = max_bottom.max(placed.max_bottom);
                max_right = max_right.max(placed.max_right);
                boxes.push(placed.node);
                i += 1;
                continue;
            }
            let deep_fallback = self.delegate_depth >= MAX_DELEGATE_DEPTH;
            let deep_inline = deep_fallback && node.inline_level && !node.is_text();
            if !node.is_block_level() && !deep_inline {
                // Inline-level content: take the whole run and format it as one
                // anonymous block, whether or not the box tree pre-wrapped it.
                let mut end = i;
                while end < kids.len() {
                    let k = self.tree.node(kids[end]);
                    let deep_inline = deep_fallback && k.inline_level && !k.is_text();
                    // An out-of-flow box takes no part in the line and, unlike a
                    // float or a block sibling, does not end it either: the line it
                    // was written into goes on as though it were not there (§9.4).
                    // At the delegate limit, element boxes use the direct block
                    // path instead: atomizing one would measure and then lay out
                    // the same subtree again, recursively.
                    if !k.out_of_flow && (k.floats || k.is_block_level() || deep_inline) {
                        break;
                    }
                    end += 1;
                }
                let run = self.inline_container(
                    text,
                    container,
                    &kids[i..end],
                    cb,
                    indent_ref,
                    cursor,
                    floats,
                    pending,
                );
                cursor += run.height;
                if baseline.is_none() {
                    baseline = run.baseline;
                }
                max_bottom = max_bottom.max(run.max_bottom);
                max_right = max_right.max(run.max_right);
                if first {
                    first_top = collapse(first_top, run.first_top);
                    first = false;
                }
                last_bottom = 0.0;
                boxes.extend(run.boxes);
                lines.extend(run.lines);
                i = end;
                continue;
            }

            let top = self.collapsed_top(id, cb.w);
            // A first child's margin only escapes *this* box when this box's own
            // top edge lets it — no border, no padding, not a BFC root. When it
            // does, our caller already folded it into our own collapsed top.
            if first && escapes_top && self.propagates_top(node) {
                // Our top margin and the child's escape together: the caller
                // collapses them with whatever sits above us.
                first_top = collapse(first_top, top);
            } else {
                cursor += collapse(prev_margin, top);
            }
            let solved = if deep_inline {
                // Do not recursively shrink-to-fit a deep inline element: its
                // descendants are laid out directly below, with this width.
                (Some(cb.w), None)
            } else {
                UNSOLVED
            };
            let placed = self.block_box(text, id, cb, solved, cursor, floats, pending);
            cursor = placed.rect.bottom();
            max_bottom = max_bottom.max(placed.max_bottom);
            max_right = max_right.max(placed.max_right);
            if baseline.is_none() {
                baseline = Some(placed.rect.y + placed.baseline.unwrap_or(placed.rect.h) - cb.y);
            }
            last_bottom = self.collapsed_bottom(id, cb.w);
            prev_margin = last_bottom;
            first = false;
            boxes.push(placed.node);
            i += 1;
        }

        // A float only takes up vertical space in a context that has to contain
        // its floats. `max_bottom` cannot stand in for this — it also counts
        // relative shifts and out-of-flow boxes, and neither is allowed to grow the
        // block — but it does go on carrying the float, so collapsing the block
        // never hides it from the scrollable overflow region.
        let mut height = (cursor - cb.y).max(0.0);
        if contains_floats {
            for f in &floats.list[float_mark..] {
                height = height.max(f.rect.bottom() - cb.y);
            }
        }
        let height = height.max(0.0);
        Run {
            boxes,
            lines,
            height,
            first_top,
            last_bottom,
            baseline,
            max_bottom: max_bottom.max(cursor),
            max_right,
        }
    }

    /// Lay out one block-level (or atomic) box whose border box starts at
    /// `border_y`.
    ///
    /// `solved` carries a size the caller worked out of the box's own `left` +
    /// `right` / `top` + `bottom` insets instead of out of its content — only an
    /// out-of-flow box can have one (§10.3.7, §10.6.5). Each is a *border box*
    /// amount already clear of the insets and the margins, and `None` for a box in
    /// the flow. `cb` stays the real containing block either way, so percentages
    /// keep resolving against the box this one sits in rather than against itself.
    ///
    /// This is where CSS 2.1 §10.3 lives: resolve the width, hand the leftover to
    /// the auto margins, size the content box from the children, then hang the
    /// out-of-flow descendants this box anchors.
    #[allow(clippy::too_many_arguments)] // the containing block, the solved size and
                                         // the placement all travel together to every box in the block flow
    fn block_box(
        &mut self,
        text: &mut TextMeasurer,
        id: usize,
        cb: CB,
        solved: Size,
        border_y: f32,
        floats: &mut Floats,
        pending: &mut Vec<Pending>,
    ) -> Placed {
        // Anything pushed after this mark belongs to us or our descendants; the
        // ones we anchor are drained at the end.
        let mark = pending.len();
        let node = self.tree.node(id);
        let st = &node.style;
        let ctx = self.ctx(st, cb);
        // The border and padding the box is framed by. For most boxes these are the ones the sheet
        // wrote; for a box of a collapsing table they are the halves §17.6.2 left it, and for the
        // table of such a page nothing at all where its `padding` stood.
        let border = self.used_borders(id, st);
        let padding = self.used_padding(id, st, cb);
        let margin = self.margin_of(st, cb);
        let border_box = st.box_sizing == frits_core::style::BoxSizing::BorderBox;
        let atomic = node.inline_level || node.floats || node.out_of_flow;
        let (fill_w, fill_h) = (solved.0.is_some(), solved.1.is_some());
        let h_extra = padding.horizontal() + border.horizontal();
        let v_extra = padding.vertical() + border.vertical();
        // Space left for the border box once the margins have taken their share.
        // A solved size has already had the margins and the insets taken out of the
        // containing block up in `place_oof`, so it *is* that space — charging the
        // margins again here would shrink the box a second time.
        let avail = solved
            .0
            .unwrap_or_else(|| (cb.w - margin.horizontal()).max(0.0));

        // --- width -----------------------------------------------------------
        let spec_w = st.width.resolve(&ctx);
        // The height belongs to the section below, but the width has to have heard of
        // it first: §CSS21 §10.3.2 gives a replaced box whichever dimension the page
        // left `auto` from the other one, through the picture's ratio — so `{height:
        // 4px}` on a 2:1 picture is an 8px-wide box, not a natural-size one.
        let fixed_h = len_v(&st.height, &ctx).map(|h| {
            if border_box {
                (h - v_extra).max(0.0)
            } else {
                h.max(0.0)
            }
        });
        // The width the picture implies: its own, or that width scaled to a height the
        // page did fix. `None` says there is no picture to ask, which is the state a
        // box is in until its image arrives — or for the whole life of a box that is
        // not replaced at all.
        let picture_w = match (spec_w, self.picture(id)) {
            (None, Some(p)) if p.width > 0 => Some(match fixed_h {
                Some(h) if p.height > 0 => h * p.width as f32 / p.height as f32,
                _ => p.width as f32,
            }),
            _ => None,
        };
        let content_w = if fill_w {
            // A solved width is the item's used size even when its height is
            // still auto. Intrinsic measurement supplies width without height;
            // flex and grid placement supplies both. In either case a percentage
            // width must not resolve against the whole container and throw the
            // solved result away.
            (solved.0.unwrap_or(0.0) - h_extra).max(0.0)
        } else {
            match spec_w {
                Some(w) if border_box => (w - h_extra).max(0.0),
                Some(w) => w.max(0.0),
                // A box with a picture in hand takes its width from the picture rather than
                // from the line it fills or the content it wraps (§10.3.2) — the figure
                // shrink-to-fit reaches through `content_widths`, arrived at directly
                // because a settled height has to come into it here. Nothing clamps it: an
                // image wider than the block it was written in overflows that block, which
                // is what CSS does with one and what `max-width: 100%` is for.
                None if picture_w.is_some() => picture_w.unwrap_or(0.0),
                // A table whose width the page left `auto` is sized by its columns rather
                // than by the block it was written in: §17.5 asks for the same figure
                // §10.3.5 works out for a float — as wide as its columns want, no wider
                // than the space it has, and never narrower than the words inside it. The
                // measure comes from `content_widths`, which answers for a table, so one
                // column pass covers a table in the flow, in a float, in an atomic inline
                // and inside another table's cell.
                None if self.is_table(id) => {
                    (self.intrinsic_width(text, id, avail) - h_extra).clamp(0.0, avail)
                }
                // Shrink-to-fit (§10.3.5): floats, atomic inlines and absolutely
                // positioned boxes wrap their content instead of filling the line.
                None if atomic => {
                    (self.intrinsic_width(text, id, avail) - h_extra).clamp(0.0, avail)
                }
                // §10.3.3: `width: auto` on a block fills the containing block
                // *after* its own border and padding have taken their share.
                None => (avail - h_extra).max(0.0),
            }
        };
        // `min-width`/`max-width` bracket the same dimension `width` was written
        // against, so under `box-sizing: border-box` they come down to the content
        // box with the decorations too (§10.4).
        let content_w = clamp(
            content_w,
            st.min_width
                .resolve(&ctx)
                .map(|w| bound(w, h_extra, border_box)),
            st.max_width
                .resolve(&ctx)
                .map(|w| bound(w, h_extra, border_box)),
        );

        // Used horizontal margins: an `auto` absorbs the leftover, which is how
        // `margin-inline: auto` centres a block.
        let outer = content_w + h_extra;
        let (ml, mr) = self.used_h_margins(id, avail, outer, margin, atomic);
        let x = cb.x + ml;

        // --- height ----------------------------------------------------------
        // `NAN` marks an auto height, settled by the children once they are in.
        let mut content_h = if fill_w && fill_h {
            (solved.1.unwrap_or(0.0) - v_extra).max(0.0)
        } else {
            match fixed_h {
                Some(h) => h,
                // `top` and `bottom` both resolved with `height: auto`: the caller
                // solved the height out of them, decorations included (§10.6.5).
                None if fill_h => (solved.1.unwrap_or(0.0) - v_extra).max(0.0),
                // Neither dimension the page fixed, or only the width: `aspect_ratio`
                // answers with the declared ratio and, for a replaced box, with the
                // picture's own (§10.3.2) — which is how an `<img>` gets the height its
                // width implies.
                None => match self.aspect_ratio(id) {
                    Some(ratio) if ratio > 0.0 => content_w / ratio,
                    _ => f32::NAN,
                },
            }
        };

        let child_cb = CB {
            x: x + border.left + padding.left,
            y: border_y + border.top + padding.top,
            w: content_w,
            h: if content_h.is_nan() {
                None
            } else {
                Some(content_h)
            },
        };
        // --- children --------------------------------------------------------
        // A flex or grid container keeps its own vocabulary: its children are
        // handed to the delegated algorithm in `flex_children`, which places
        // them and then lays out each item's own box where the algorithm put
        // it.
        // A nested formatting context keeps its floats to itself: they push its
        // own lines aside, but must not reach out and move the lines of an outer
        // context (§9.4.1). A BFC root therefore starts a fresh list, which its
        // own height then goes on to contain.
        let mut run = if self.is_table(id) {
            // A table's children are a grid rather than a stack: the columns are
            // measured over every row before the first cell is placed. Its cells are
            // formatting contexts of their own (§9.4.1), so this list has nothing to
            // hold — see `table_children`.
            self.table_children(text, id, child_cb, pending)
        } else if node.delegated {
            self.flex_children(text, id, child_cb, floats, pending)
        } else {
            let mut nested = Floats::default();
            let inner_floats = if node.bfc_root { &mut nested } else { floats };
            self.block_children(text, id, child_cb, cb.w, inner_floats, pending)
        };
        if !self.propagates_bottom(node) {
            // Nothing lets the last child's margin escape, so it lands inside us.
            run.height += run.last_bottom;
        }
        if content_h.is_nan() {
            content_h = run.height;
        } else if self.is_table(id) {
            // A table's `height` is a minimum rather than a measurement: §17.5.3 — "A value of
            // 'auto' means that the height is the sum of the row heights plus any cell spacing or
            // borders. Any other value is treated as a minimum height." Taller than its rows, the
            // table hands the difference to them (`table_children`); shorter, the rows keep what
            // they asked for and the table reaches down after them rather than leaving its own
            // rows standing out of it. `min` and `max` still have the last word below.
            content_h = content_h.max(run.height);
        }
        content_h = clamp(
            content_h,
            len_v(&st.min_height, &ctx).map(|h| bound(h, v_extra, border_box)),
            len_v(&st.max_height, &ctx).map(|h| bound(h, v_extra, border_box)),
        );

        // --- our own rect ----------------------------------------------------
        let mut content = Rect::new(child_cb.x, child_cb.y, content_w, content_h);
        let mut rect = Rect::new(x, border_y, content_w + h_extra, content_h + v_extra);
        // What the flow sees. `relative` moves the paint and the scrollable
        // overflow region, never the layout, so the cursor downstream of us has
        // to keep using this (§9.4.3).
        let flow_rect = rect;
        let mut boxes = std::mem::take(&mut run.boxes);
        if self.is_containing_block(node) {
            // Out-of-flow descendants anchored here settle now that our own rect
            // is final: their containing block is our *padding* box, not the
            // content box the children got.
            let anchor = Rect::new(
                content.x - padding.left,
                content.y - padding.top,
                content.w + padding.horizontal(),
                content.h + padding.vertical(),
            );
            let mut mine: Vec<Pending> = pending.drain(mark..).collect();
            let mut oof: Vec<Placed> = Vec::new();
            let (oof_bottom, oof_right) = self.resolve_pending(text, anchor, &mut oof, &mut mine);
            run.max_bottom = run.max_bottom.max(oof_bottom);
            run.max_right = run.max_right.max(oof_right);
            boxes.extend(oof.into_iter().map(|p| p.node));
        }
        if !node.floats {
            // Relative offsets shift the finished subtree, margins and contents
            // included. `sticky` rides along as `relative`: it needs a scroll
            // offset to do anything else.
            let (dx, dy) = self.relative_offsets(id, cb);
            if dx != 0.0 || dy != 0.0 {
                rect = rect.translate(dx, dy);
                content = content.translate(dx, dy);
                shift_children(&mut boxes, dx, dy);
            }
        }

        let mut b = LayoutBox::new(box_kind(node), rect);
        b.node = node.node;
        b.style = Some(st.clone());
        // A box of a collapsing table is painted with the border the table settled on, which is
        // rarely the one its own style wrote — see [`LayoutBox::used_borders`].
        b.used_borders = self.used_border_paint(id);
        // The picture travels with the box: the display-list walk has no document to
        // read a `src` out of, and by now the size it had to answer for is settled.
        b.image = self.picture(id).cloned();
        b.margin = Rect::new(
            rect.x - ml,
            rect.y - margin.top,
            rect.w + ml + mr,
            rect.h + margin.top + margin.bottom,
        );
        b.padding = content;
        b.border = Rect::new(
            rect.x + border.left,
            rect.y + border.top,
            (rect.w - border.horizontal()).max(0.0),
            (rect.h - border.vertical()).max(0.0),
        );
        b.lines = std::mem::take(&mut run.lines);
        b.children = boxes;
        // A clipper's scroll area, measured from its scroll port (the padding box,
        // which `border` holds) and floored at the port: the content can fall
        // short of it, and a scroll offset of `scroll - client` must not go
        // negative (§CSS-OVERFLOW-3 §2.2).
        if st.clips() {
            b.scroll_width = (run.max_right - b.border.x).max(b.border.w);
            b.scroll_height = (run.max_bottom - b.border.y).max(b.border.h);
        }
        // What the subtree paints, clipping ignored — see `LayoutBox::painted`.
        b.painted = b.lines.iter().fold(b.rect, |a, l| a.union(&l.rect));
        for c in &b.children {
            b.painted = b.painted.union(&c.painted);
        }
        Placed {
            rect: flow_rect,
            content,
            baseline: run
                .baseline
                .map(|b0| border.top + padding.top + b0 - border_y),
            max_bottom: if st.clips() {
                rect.bottom()
            } else {
                rect.bottom().max(run.max_bottom)
            },
            max_right: if st.clips() {
                rect.right()
            } else {
                rect.right().max(run.max_right)
            },
            node: b,
        }
    }
}

impl Flow<'_> {
    /// Give direct subgrid children the resulting context of this grid. Each
    /// axis is updated independently so a subgrid with one standalone axis
    /// does not lose the other axis's parent reference.
    fn update_subgrid_contexts(
        &mut self,
        items: &[usize],
        ctx: ResolveCtx,
        columns: bool,
        rows: bool,
    ) {
        if !columns && !rows {
            return;
        }
        if !self.subgrids.is_empty() {
            self.measure_cache.clear();
        }
        for &cid in items {
            if let Some(resolved) = self.subgrids.get_mut(&cid) {
                if columns {
                    if let Some(axis) = &mut resolved.columns {
                        axis.ctx = ctx;
                    }
                }
                if rows {
                    if let Some(axis) = &mut resolved.rows {
                        axis.ctx = ctx;
                    }
                }
            }
        }
    }

    /// Measure one leaf for the delegate. The closure in `flex_children` is
    /// recreated between the intrinsic and deferred-resolution passes so this
    /// method can also update subgrid contexts between those passes.
    fn measure_delegate_item(
        &mut self,
        text: &mut TextMeasurer,
        input: LayoutInput,
        ctx: Option<&mut usize>,
    ) -> LayoutOutput {
        // Every item above arrived as a leaf with its own context, so a question with nothing
        // behind it can only be the container coming back as one of its own items. Answering
        // that by laying the container out again would re-enter this closure for ever, so a
        // contextless question is answered with nothing rather than with a box that cannot be
        // measured here.
        let Some(item) = ctx.map(|c| *c) else {
            return LayoutOutput::from_outer_size(TSize {
                width: 0.0,
                height: 0.0,
            });
        };
        // A known dimension is the item's own `width`/`height`, already
        // settled; what is left is the space the delegate offers, and an
        // intrinsic request asks the item's content for its size.
        let frame = {
            let node = self.tree.node(item);
            let cb = CB {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: None,
            };
            let deco = self.used_padding(item, &node.style, cb).horizontal()
                + self.used_borders(item, &node.style).horizontal();
            let specified = node
                .style
                .width
                .resolve(&self.ctx(&node.style, cb))
                .is_some();
            // An auto-sized ordinary box already includes its frame in
            // `content_widths`. Delegated measurement returns a content-box
            // width, while replaced boxes and explicitly sized content-box
            // items need their frame added here too.
            if node.replaced
                || node.delegated
                || (specified && node.style.box_sizing == frits_core::style::BoxSizing::ContentBox)
            {
                deco
            } else {
                0.0
            }
        };
        let cw = match input.known_dimensions.width {
            Some(w) => w,
            None => match input.available_space.width {
                AvailableSpace::Definite(w) => w,
                // An intrinsic query uses a zero containing width so percentages
                // behave as indefinite, as css-sizing §5.3 requires.
                AvailableSpace::MaxContent => self.content_widths(text, item, 0.0).1 + frame,
                AvailableSpace::MinContent => {
                    if self.flex_item_depth == Some(self.delegate_depth) {
                        self.content_widths_inner(text, item, 0.0, true).0 + frame
                    } else {
                        self.content_widths(text, item, 0.0).0 + frame
                    }
                }
            },
        };
        let ch = match input.known_dimensions.height {
            Some(h) => Some(h),
            None => match input.available_space.height {
                AvailableSpace::Definite(h) => Some(h),
                _ => None,
            },
        };
        let key = (
            item,
            cw.to_bits(),
            ch.map(|h| h.to_bits()).unwrap_or(u32::MAX),
            self.delegate_depth,
        );
        if let Some(size) = self.measure_cache.get(&key) {
            return LayoutOutput::from_outer_size(*size);
        }
        let placed = self.block_box(
            text,
            item,
            CB {
                x: 0.0,
                y: 0.0,
                w: cw,
                h: ch,
            },
            (Some(cw), ch),
            0.0,
            &mut Floats::default(),
            &mut Vec::new(),
        );
        let size = TSize {
            width: placed.rect.w,
            height: placed.rect.h,
        };
        self.measure_cache.insert(key, size);
        // `Size::new` only exists on `Size<Option<f32>>`, so the plain
        // size is spelled out as a literal to avoid that trap.
        LayoutOutput::from_outer_size(size)
    }
    /// Measure a delegated container's content width without placing its items in
    /// the real layout tree. Taffy performs the flex/grid intrinsic sizing; the
    /// existing item measurement callback supplies each leaf's contribution. The
    /// returned pair is the content-box min-content and max-content width.
    fn measure_delegated_content_widths(
        &mut self,
        text: &mut TextMeasurer,
        id: usize,
        avail: f32,
    ) -> Option<(f32, f32)> {
        let st = self.tree.node(id).style.clone();
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: avail,
            h: None,
        };
        let ctx = self.ctx(&st, cb);
        let padding = self.used_padding(id, &st, cb);
        let border = self.used_borders(id, &st);
        let h_extra = border.horizontal() + padding.horizontal();
        let child_cb = CB {
            x: 0.0,
            y: 0.0,
            w: (avail - h_extra).max(0.0),
            h: None,
        };

        // The delegate receives the same in-flow item collection as the real
        // pass: positioned children and collapsible whitespace are not items.
        let children = self.tree.node(id).children.clone();
        let mut items = Vec::new();
        for cid in children {
            let kid = self.tree.node(cid);
            if !kid.out_of_flow && !self.tree.collapsible_space(cid) {
                items.push(cid);
            }
        }
        items.sort_by_key(|&cid| self.tree.node(cid).style.order);
        let empty_grid = items.is_empty()
            && st.display == Display::InlineGrid
            && grid_has_explicit_tracks(&st, self.subgrids.get(&id));
        if items.is_empty() && !empty_grid {
            return Some((0.0, 0.0));
        }

        let parent_resolved = self.subgrids.get(&id).cloned();
        let parent_is_grid = st.display.is_grid();
        let mut tree = TaffyTree::<usize>::new();
        tree.disable_rounding();
        let mut nodes = Vec::with_capacity(items.len());
        for cid in items.iter().copied() {
            let node = self.tree.node(cid);
            let cst = node.style.clone();
            let cctx = self.ctx(&cst, child_cb);
            let style = taffy::item_style(
                &cst,
                &cctx,
                self.used_padding(cid, &cst, child_cb),
                self.used_borders(cid, &cst),
                self.aspect_ratio(cid),
                node.replaced,
                self.is_table(cid),
            );
            if parent_is_grid && cst.display.is_grid() {
                if let Some(resolved) = subgrid::resolve(&st, parent_resolved.as_ref(), &cst, ctx) {
                    self.measure_cache.clear();
                    self.subgrids.insert(cid, resolved);
                }
            }
            nodes.push(tree.new_leaf_with_context(style, cid).ok()?);
        }
        if empty_grid {
            // Give Taffy one context-free, zero-sized child so its grid algorithm
            // runs. The measure callback answers that sentinel with zero; it is
            // not part of the real item or placement collections.
            nodes.push(tree.new_leaf(::taffy::Style::default()).ok()?);
        }

        let mut root_style = taffy::container_style(&st, &ctx, padding, border);
        // A subgrid being measured already has its parent's answer in the probe.
        // Wear those adopted tracks just as the real delegate pass does.
        if let Some(resolved) = self.subgrids.get(&id) {
            if let Some(axis) = &resolved.columns {
                root_style.grid_template_columns =
                    taffy::tracks_adopted(&axis.tracks, &axis.ctx, true);
                root_style.grid_template_column_names = axis.names.clone();
            }
            if let Some(axis) = &resolved.rows {
                root_style.grid_template_rows =
                    taffy::tracks_adopted(&axis.tracks, &axis.ctx, false);
                root_style.grid_template_row_names = axis.names.clone();
            }
            if let Some(gap) = resolved.gap.0 {
                root_style.gap.height = LengthPercentage::length(gap);
            }
            if let Some(gap) = resolved.gap.1 {
                root_style.gap.width = LengthPercentage::length(gap);
            }
        }
        let root = tree.new_with_children(root_style, &nodes).ok()?;
        let mut measure = |input: LayoutInput,
                           _node: TNodeId,
                           ctx: Option<&mut usize>,
                           _style: &::taffy::Style|
         -> LayoutOutput { self.measure_delegate_item(text, input, ctx) };
        let mut widths = [0.0, 0.0];
        for (i, space) in [AvailableSpace::MaxContent, AvailableSpace::MinContent]
            .into_iter()
            .enumerate()
        {
            let available = TSize {
                width: space,
                height: AvailableSpace::MaxContent,
            };
            tree.compute_layout_with_measure(root, available, &mut measure)
                .ok()?;
            let layout = tree.layout(root).ok()?;
            widths[i] = (layout.size.width - h_extra).max(0.0);
        }
        // The measurements above are max-content then min-content; callers want
        // the pair in the opposite order.
        Some((widths[1], widths[0]))
    }

    /// §Flexbox / §CSS Grid Layout — place the children of a `display: flex |
    /// grid` box with the delegated algorithm, then lay each item's own box out
    /// where the delegate put it.
    ///
    /// This is the one pass that does not walk the containing block top to
    /// bottom. Every item is measured by re-running [`Flow::block_box`] on a
    /// scratch `Floats` and `pending` — a measure never leaks a positioned
    /// descendant into the real list — the delegate solves the whole container
    /// in one call, and the items are placed with [`Flow::block_box`] at the
    /// size the delegate solved, shifted onto the delegate's x. That shift is
    /// what `justify-content`, auto margins and negative margins amount to
    /// here: `block_box` put the border box at the content edge plus the used
    /// left margin, and the delegate says where it really goes.
    ///
    /// A flex or grid container roots a formatting context (§10.6), so nothing
    /// escapes its edges: the run reports no margin collapsing in or out, and
    /// an item's floats stay in the item's own list, because the tree builder
    /// made every item a root too. Out-of-flow children never became items —
    /// they bubble up as the block path leaves them, against the content box.
    ///
    /// Any delegate failure drops the whole container back to
    /// [`Flow::block_children`], which stacks the items as blocks: the same
    /// fallback the engine ran before the delegate existed, so a failure costs
    /// layout fidelity, never the box tree.
    fn flex_children(
        &mut self,
        text: &mut TextMeasurer,
        container: usize,
        child_cb: CB,
        floats: &mut Floats,
        pending: &mut Vec<Pending>,
    ) -> Run {
        let depth = self.delegate_depth;
        let previous_flex_item_depth = self.flex_item_depth;
        self.delegate_depth = depth + 1;
        if !self.tree.node(container).style.display.is_grid() {
            self.flex_item_depth = Some(self.delegate_depth);
        }
        let run = if depth >= MAX_DELEGATE_DEPTH {
            self.block_children(text, container, child_cb, child_cb.w, floats, pending)
        } else {
            self.flex_children_inner(text, container, child_cb, floats, pending)
        };
        self.delegate_depth = depth;
        self.flex_item_depth = previous_flex_item_depth;
        run
    }

    fn flex_children_inner(
        &mut self,
        text: &mut TextMeasurer,
        container: usize,
        child_cb: CB,
        floats: &mut Floats,
        pending: &mut Vec<Pending>,
    ) -> Run {
        // The arena is read through the reference itself rather than through
        // `self`: the subgrid answers written into `self.subgrids` below are a
        // mutable borrow of the walk, and these borrows must not hold one.
        // (`box_tree`, not `tree` — the delegate's own tree takes that name.)
        let box_tree = self.tree;
        let st = &box_tree.arena[container].style;
        let ctx = self.ctx(st, child_cb);
        let padding = self.used_padding(container, st, child_cb);
        let border = self.used_borders(container, st);
        // The delegate positions children from the container's border-box
        // origin; `cb` is the content box, and the two differ by exactly the
        // used padding and borders.
        let origin_x = child_cb.x - border.left - padding.left;
        let origin_y = child_cb.y - border.top - padding.top;
        let h_extra = border.horizontal() + padding.horizontal();
        let v_extra = border.vertical() + padding.vertical();

        // §Flexbox §4.4: only in-flow children are items, and whitespace the
        // block path would collapse away is not an item either. Text runs have
        // already arrived as anonymous blocks from the tree builder, so every
        // child left here is a box the delegate can place.
        let mut items: Vec<usize> = Vec::new();
        let mut oof: Vec<usize> = Vec::new();
        for &cid in &self.node(container).children {
            let kid = self.node(cid);
            if kid.out_of_flow {
                oof.push(cid);
            } else if !self.tree.collapsible_space(cid) {
                items.push(cid);
            }
        }
        // §Flexbox §8.3: `order` reorders the item collection before the
        // algorithm runs, and the delegate lays items out in the order they
        // arrive — so the collection is sorted here. The sort is stable, which
        // keeps equal `order`s in document order, the way the spec's tree
        // order does.
        items.sort_by_key(|&cid| self.node(cid).style.order);

        // §Grid §9: the container's own subgrid answer, where it wears one —
        // the grid this walk places items in may itself be a subgrid answered
        // for above, and a subgrid of it spans the tracks that answer adopted,
        // not the sheet's. A grid container places its items from the sheet's
        // template the way it always has.
        let parent_resolved = self.subgrids.get(&container).cloned();
        let parent_is_grid = st.display.is_grid();

        // One delegate tree per container: the node context is the box id, so
        // the measure callback can name the item it is being asked about. The
        // engine's own numbers are raw floats all the way to the display list,
        // so the delegate's pixel rounding is switched off to keep the two in
        // the same space.
        let mut tree = TaffyTree::<usize>::new();
        tree.disable_rounding();
        let mut solved = true;
        let mut nodes: Vec<TNodeId> = Vec::with_capacity(items.len());
        for &cid in &items {
            let node = &box_tree.arena[cid];
            let cst = &node.style;
            let cctx = self.ctx(cst, child_cb);
            let style = taffy::item_style(
                cst,
                &cctx,
                self.used_padding(cid, cst, child_cb),
                self.used_borders(cid, cst),
                self.aspect_ratio(cid),
                node.replaced,
                self.is_table(cid),
            );
            // §Grid §9: an item that is itself a grid container and wears the
            // subgrid keyword on an axis adopts the spanned portion of this
            // grid's tracks — answered here, where the parent's template and
            // the item's placement are both in hand, and kept beside the box
            // for the subgrid's own walk to read when it lays the box out. An
            // item that is not a grid container, or a container whose axes wear
            // no keyword, answers for none of this.
            if parent_is_grid && cst.display.is_grid() {
                if let Some(resolved) = subgrid::resolve(st, parent_resolved.as_ref(), cst, ctx) {
                    self.measure_cache.clear();
                    self.subgrids.insert(cid, resolved);
                }
            }
            match tree.new_leaf_with_context(style, cid) {
                Ok(id) => nodes.push(id),
                Err(_) => {
                    solved = false;
                    break;
                }
            }
        }
        let empty_grid = items.is_empty()
            && st.display == Display::InlineGrid
            && grid_has_explicit_tracks(st, self.subgrids.get(&container));
        // A container with nothing in it has nothing to hand the delegate, and the hand-off would
        // be a trap: a root fed no children is a *leaf* to the delegate, and a leaf is measured.
        // The measure function is then asked a question with no context behind it — the container
        // was never given one, being the root — and the only box it could name is the container
        // itself, which would lay this container out as one of its own items and come round here
        // again for ever. The empty answer is the right one in its own terms too: §Flexbox §4
        // makes the items the container's content, so with no items there is no content height.
        // The out-of-flow children are still owed the place the block path would have given them.
        if items.is_empty() && !empty_grid {
            for &id in &oof {
                pending.push(Pending {
                    id,
                    static_pt: Pt::new(child_cb.x, child_cb.y),
                });
            }
            let empty_h = child_cb.h.unwrap_or(0.0);
            return Run {
                boxes: Vec::new(),
                lines: Vec::new(),
                height: empty_h,
                // Nothing is laid out, so nothing escapes through either edge (§10.6): a flex or
                // grid container roots a formatting context and no margin collapses out of it.
                first_top: 0.0,
                last_bottom: 0.0,
                baseline: None,
                max_bottom: (child_cb.y + empty_h).max(child_cb.y),
                max_right: child_cb.x + child_cb.w,
            };
        }
        if empty_grid {
            // See the measurement probe above: a sentinel makes Taffy run the
            // grid algorithm without adding a real item to place afterwards.
            match tree.new_leaf(::taffy::Style::default()) {
                Ok(id) => nodes.push(id),
                Err(_) => solved = false,
            }
        }
        let root = if solved {
            let mut root_style = taffy::container_style(st, &ctx, padding, border);
            // The flow walk above has already settled the container's width
            // (§10.3.3), and the delegate only stretches a `display: block`
            // root out to the available space — a flex or grid root is sized
            // to its content. Hand it the width the engine resolved, or
            // `justify-content`, the auto margins and `align-content` would be
            // handed no free space to distribute and sit everything at the
            // edge. The figure is the content box under the engine's own
            // `box-sizing`, which is how the root is told to read its size, so
            // the padding and borders the delegate already holds bring it back
            // to the same border box the engine drew.
            let border_box = st.box_sizing == frits_core::style::BoxSizing::BorderBox;
            root_style.size.width = Dimension::length(if border_box {
                child_cb.w + h_extra
            } else {
                child_cb.w
            });
            // A settled height travels the same road: `align-items` centres an
            // item inside the line, and the line is only as tall as the
            // container's inner cross size, which the delegate reads off the
            // root's own height. An auto height is left to the delegate, which
            // measures the line its items need.
            if let Some(h) = child_cb.h {
                root_style.size.height =
                    Dimension::length(if border_box { h + v_extra } else { h });
            }
            // §Grid §9: a subgrid answered for above wears the tracks and names
            // it adopted, and the gutters the parent's `normal` answered to —
            // handed to the delegate as though the sheet had written them,
            // which is all a standalone grid's style says. An axis the answer
            // left unanswered keeps the style's own, `none` and all.
            if let Some(r) = self.subgrids.get(&container) {
                if let Some(axis) = &r.columns {
                    root_style.grid_template_columns =
                        taffy::tracks_adopted(&axis.tracks, &axis.ctx, true);
                    root_style.grid_template_column_names = axis.names.clone();
                }
                if let Some(axis) = &r.rows {
                    root_style.grid_template_rows =
                        taffy::tracks_adopted(&axis.tracks, &axis.ctx, false);
                    root_style.grid_template_row_names = axis.names.clone();
                }
                if let Some(g) = r.gap.0 {
                    root_style.gap.height = LengthPercentage::length(g);
                }
                if let Some(g) = r.gap.1 {
                    root_style.gap.width = LengthPercentage::length(g);
                }
            }
            tree.new_with_children(root_style, &nodes).ok()
        } else {
            None
        };
        let Some(root) = root else {
            // The delegate could not even be fed: stack the items as blocks.
            return self.block_children(text, container, child_cb, child_cb.w, floats, pending);
        };
        let mut root_style = match tree.style(root) {
            Ok(style) => style.clone(),
            Err(_) => {
                return self.block_children(text, container, child_cb, child_cb.w, floats, pending);
            }
        };
        // Keep the adopted tracks beside the walk as well as in the delegate
        // style. A mixed calc in an adopted track needs the same second pass
        // as one in the subgrid's own template.
        let adopted_columns = self
            .subgrids
            .get(&container)
            .and_then(|r| r.columns.as_ref())
            .map(|axis| (axis.tracks.clone(), axis.ctx));
        let adopted_rows = self
            .subgrids
            .get(&container)
            .and_then(|r| r.rows.as_ref())
            .map(|axis| (axis.tracks.clone(), axis.ctx));
        let deferred_axis = |template: &GridTemplate, auto: &[GridTrack], columns: bool| {
            let GridTemplate::Standalone(list) = template else {
                // An adopted axis is resolved by its parent, which alone knows
                // the resulting size that governs those percentages.
                return false;
            };
            taffy::has_deferred_fit_content_calc(list, &ctx, columns)
                || taffy::has_deferred_fit_content_calc(auto, &ctx, columns)
        };
        let deferred_columns = st.display.is_grid()
            && deferred_axis(&st.grid_template_columns, &st.grid_auto_columns, true);
        let deferred_rows = st.display.is_grid()
            && deferred_axis(&st.grid_template_rows, &st.grid_auto_rows, false);

        // The delegate's available space is the container's border box: it
        // takes the padding and the borders off itself. An auto height asks
        // for exactly the room the items need.
        let mut available = TSize {
            width: AvailableSpace::Definite((child_cb.w + h_extra).max(0.0)),
            height: match child_cb.h {
                Some(h) => AvailableSpace::Definite((h + v_extra).max(0.0)),
                None => AvailableSpace::MaxContent,
            },
        };
        let mut measure = |input: LayoutInput,
                           _node: TNodeId,
                           ctx: Option<&mut usize>,
                           _style: &::taffy::Style|
         -> LayoutOutput { self.measure_delegate_item(text, input, ctx) };
        if tree
            .compute_layout_with_measure(root, available, &mut measure)
            .is_err()
        {
            return self.block_children(text, container, child_cb, child_cb.w, floats, pending);
        }
        // Release the first closure's borrow of the flow before propagating
        // the resulting context to direct subgrid children.
        drop(measure);

        // Taffy may already have resolved an ordinary percentage internally.
        // Publish the resulting auto-axis size to direct subgrid children even
        // when no mixed-calc second pass is needed.
        if st.display.is_grid() {
            if let Ok(layout) = tree.layout(root) {
                let size = layout.size;
                let mut child_ctx = ctx;
                let mut columns = false;
                let mut rows = false;
                if ctx.containing_w <= 0.0 {
                    child_ctx.containing_w = (size.width - h_extra).max(0.0);
                    columns = true;
                }
                if child_cb.h.is_none() {
                    child_ctx.containing_h = Some((size.height - v_extra).max(0.0));
                    rows = true;
                }
                self.update_subgrid_contexts(&items, child_ctx, columns, rows);
            }
        }

        // A mixed calc with an indefinite percentage cannot be represented by
        // the stock TaffyTree's zero-returning calc resolver. The first pass
        // therefore used an uncapped fit-content ceiling. Now that the grid's
        // intrinsic outer size is known, resolve just those track fields and
        // run the delegate once more with the resulting size definite. This is
        // the same intrinsic-then-layout rule Taffy applies to percentages.
        if deferred_columns || deferred_rows {
            let first_size = match tree.layout(root) {
                Ok(layout) => layout.size,
                Err(_) => {
                    return self
                        .block_children(text, container, child_cb, child_cb.w, floats, pending);
                }
            };
            let mut resolved_ctx = ctx;
            if deferred_columns && ctx.containing_w <= 0.0 {
                resolved_ctx.containing_w = (first_size.width - h_extra).max(0.0);
            }
            if deferred_rows && child_cb.h.is_none() {
                resolved_ctx.containing_h = Some((first_size.height - v_extra).max(0.0));
            }

            // Only the track lists depend on the newly known axis size. Keep
            // the container's other properties on their original context.
            let resolved_style = taffy::container_style(st, &resolved_ctx, padding, border);
            root_style.grid_template_columns = resolved_style.grid_template_columns;
            root_style.grid_template_rows = resolved_style.grid_template_rows;
            root_style.grid_auto_columns = resolved_style.grid_auto_columns;
            root_style.grid_auto_rows = resolved_style.grid_auto_rows;
            if let Some((tracks, track_ctx)) = adopted_columns {
                root_style.grid_template_columns = taffy::tracks_adopted(&tracks, &track_ctx, true);
            }
            if let Some((tracks, track_ctx)) = adopted_rows {
                root_style.grid_template_rows = taffy::tracks_adopted(&tracks, &track_ctx, false);
            }

            // Direct subgrid children inherit this grid's resulting context.
            // Nested subgrids pick it up when their parent is resolved again.
            self.update_subgrid_contexts(&items, resolved_ctx, deferred_columns, deferred_rows);

            // Taffy gets a definite inner size from the root style, not just
            // from available space. Preserve the intrinsic outer size while
            // applying the cap to the tracks inside it.
            let border_box = st.box_sizing == frits_core::style::BoxSizing::BorderBox;
            if deferred_columns && ctx.containing_w <= 0.0 {
                root_style.size.width = Dimension::length(if border_box {
                    first_size.width
                } else {
                    (first_size.width - h_extra).max(0.0)
                });
            }
            if deferred_rows && child_cb.h.is_none() {
                root_style.size.height = Dimension::length(if border_box {
                    first_size.height
                } else {
                    (first_size.height - v_extra).max(0.0)
                });
            }
            if tree.set_style(root, root_style).is_err() {
                return self.block_children(text, container, child_cb, child_cb.w, floats, pending);
            }
            if deferred_columns {
                available.width = AvailableSpace::Definite(first_size.width);
            }
            if deferred_rows {
                available.height = AvailableSpace::Definite(first_size.height);
            }
            let mut measure =
                |input: LayoutInput,
                 _node: TNodeId,
                 ctx: Option<&mut usize>,
                 _style: &::taffy::Style|
                 -> LayoutOutput { self.measure_delegate_item(text, input, ctx) };
            if tree
                .compute_layout_with_measure(root, available, &mut measure)
                .is_err()
            {
                return self.block_children(text, container, child_cb, child_cb.w, floats, pending);
            }
        }

        // Read the whole tree out before placing a single item, so a failure
        // here still costs nothing: the fallback below has seen none of it.
        let mut placements: Vec<(usize, f32, f32, f32, f32)> = Vec::with_capacity(items.len());
        for (i, &cid) in items.iter().enumerate() {
            match tree.layout(nodes[i]) {
                Ok(l) => {
                    placements.push((cid, l.location.x, l.location.y, l.size.width, l.size.height))
                }
                Err(_) => {
                    return self
                        .block_children(text, container, child_cb, child_cb.w, floats, pending);
                }
            }
        }

        // §Flexbox §4: an out-of-flow child of a flex container was never an
        // item; it waits, as the block path leaves it, against the content box.
        for &id in &oof {
            pending.push(Pending {
                id,
                static_pt: Pt::new(child_cb.x, child_cb.y),
            });
        }

        let content_h = match child_cb.h {
            Some(h) => h,
            None => (tree.layout(root).map(|l| l.size.height).unwrap_or(0.0) - v_extra).max(0.0),
        };
        let mut boxes: Vec<LayoutBox> = Vec::with_capacity(placements.len());
        let mut max_bottom = (child_cb.y + content_h).max(child_cb.y);
        let mut max_right = child_cb.x + child_cb.w;
        for (cid, x, y, w, h) in placements {
            let mut placed = self.block_box(
                text,
                cid,
                child_cb,
                (Some(w), Some(h)),
                origin_y + y,
                floats,
                pending,
            );
            // The delegate solved where the item's margin box goes; `block_box`
            // put the border box at the content edge plus the used left
            // margin. The difference — justification, auto margins, negative
            // margins — is this shift.
            let dx = (origin_x + x) - placed.rect.x;
            if dx != 0.0 {
                translate(&mut placed.node, dx, 0.0);
            }
            max_bottom = max_bottom.max(placed.max_bottom);
            max_right = max_right.max(placed.max_right + dx);
            boxes.push(placed.node);
        }
        Run {
            boxes,
            lines: Vec::new(),
            height: content_h,
            // A flex or grid container roots a formatting context (§10.6): no
            // margin collapses in or out of it, so the run reports none.
            first_top: 0.0,
            last_bottom: 0.0,
            // The container's own baseline — the first item's, §Flexbox — is
            // not read out of the delegate yet; nothing aligns on it here.
            baseline: None,
            max_bottom,
            max_right,
        }
    }
}

/// Shift the children of a relatively positioned box, leaving a `position:
/// fixed` subtree alone: it is anchored to the viewport, and only ends up in our
/// children because that is where its containing block put it.
fn shift_children(boxes: &mut [LayoutBox], dx: f32, dy: f32) {
    for b in boxes {
        if b.style
            .as_ref()
            .is_some_and(|s| s.position == Position::Fixed)
        {
            continue;
        }
        translate(b, dx, dy);
    }
}

impl Flow<'_> {
    /// Used left/right margins, CSS 2.1 §10.3.3.
    ///
    /// `auto` is what lets a block centre itself: with both sides `auto` the
    /// leftover splits evenly, with one it takes all of it. An over-constrained
    /// row loses its right margin, which is the left-to-right rule. On an atomic
    /// box — float, atomic inline, absolutely positioned — `auto` is `0`.
    fn used_h_margins(
        &self,
        id: usize,
        avail: f32,
        outer: f32,
        margin: Edges,
        atomic: bool,
    ) -> (f32, f32) {
        let st = &self.tree.node(id).style;
        let auto_l = st.margin.left.is_auto();
        let auto_r = st.margin.right.is_auto();
        let free = (avail - outer).max(0.0);
        if atomic {
            return (
                if auto_l { 0.0 } else { margin.left },
                if auto_r { 0.0 } else { margin.right },
            );
        }
        match (auto_l, auto_r) {
            (true, true) => (free / 2.0, free / 2.0),
            (true, false) => (free, margin.right),
            (false, true) => (margin.left, (free - margin.left).max(0.0)),
            (false, false) => (margin.left, (avail - outer - margin.left).max(0.0)),
        }
    }

    /// The picture a replaced box asked for by `src`, when it has arrived.
    ///
    /// The lookup is the raw attribute, so it answers for exactly the boxes the page
    /// wrote: a `src` that is empty, or absent, or not in the store is no picture. What a
    /// `width` or `height` attribute asks for is not this function's business: HTML §15.4.3
    /// makes those hints, and [`frits_css::hints`] has already turned them into the properties
    /// by the time a box is measured.
    fn picture(&self, id: usize) -> Option<&Arc<ImageBits>> {
        let node = self.tree.node(id);
        if !node.replaced {
            return None;
        }
        let src = node.node?;
        let raw = match self.doc.replaced_image_source(src) {
            Some(raw) => raw,
            None if self
                .doc
                .tag_of(src)
                .is_some_and(|tag| self.doc.atom(tag) == "svg") =>
            {
                format!("inline-svg:{:p}:{}", self.doc, src.0)
            }
            _ => return None,
        };
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        self.images.get(raw)
    }

    /// The box's own `aspect-ratio`, or the ratio of the picture a replaced box is
    /// drawing when the property says nothing.
    ///
    /// CSS derives a replaced box's auto dimension from its image's intrinsic ratio
    /// (§CSS21 §10.3.2); handing that through the same question is what lets the height
    /// below settle from either the declared ratio or the picture without the caller
    /// knowing which.
    fn aspect_ratio(&self, id: usize) -> Option<f32> {
        let node = self.tree.node(id);
        if let Some(r) = node.style.aspect_ratio.filter(|r| *r > 0.0) {
            return Some(r);
        }
        self.picture(id)
            .filter(|p| p.height > 0)
            .map(|p| p.width as f32 / p.height as f32)
    }

    /// The `(dx, dy)` a `relative` box is shifted by — and, for now, a `sticky`
    /// one too, which cannot do more without a scroll offset. §9.4.3 offsets the
    /// box from its static position by the inset *alone*: the margins are already
    /// inside that static position, so they take no further part in the shift.
    /// With both opposing insets set the near one wins (LTR); with only the far
    /// one the box moves the other way. `auto` insets mean no shift. A box that
    /// is not positioned at all — `static` — is shifted by nothing: §9.4.3 gives
    /// its insets no office, and a sheet that wears them beside `position: static`
    /// (as the capture's searchbar wears `top` over its static class) is not moved.
    fn relative_offsets(&self, id: usize, cb: CB) -> (f32, f32) {
        let st = &self.tree.node(id).style;
        if !matches!(st.position, Position::Relative | Position::Sticky) {
            return (0.0, 0.0);
        }
        let ctx = self.ctx(st, cb);
        let left = st.inset.left.resolve(&ctx);
        let right = st.inset.right.resolve(&ctx);
        let top = len_v(&st.inset.top, &ctx);
        let bottom = len_v(&st.inset.bottom, &ctx);
        let dx = match (left, right) {
            (Some(l), _) => l,
            (None, Some(r)) => -r,
            _ => 0.0,
        };
        let dy = match (top, bottom) {
            (Some(t), _) => t,
            (None, Some(b)) => -b,
            _ => 0.0,
        };
        (dx, dy)
    }
}

/// A vertical used length: `height`, `min-height`, `max-height` and the
/// `top`/`bottom` insets.
///
/// [`Length::resolve`] reads a percentage against the containing block's *width*,
/// which is right on the horizontal axis and wrong here: §10.5 resolves these
/// against its height, and a height that is not definite leaves such a percentage
/// indefinite, so it behaves as `auto`. Margins and paddings deliberately do not
/// go through here — their percentages resolve against the width even vertically
/// (§8.4), which is the quirk every browser keeps.
#[inline]
fn len_v(len: &Length, ctx: &ResolveCtx) -> Option<f32> {
    match *len {
        Length::Percent(p) => ctx.containing_h.map(|h| p * h),
        Length::Calc { px, em, percent } if percent != 0.0 => ctx
            .containing_h
            .map(|h| px + em * ctx.font_size + percent * h),
        other => other.resolve(ctx),
    }
}

/// `min` beats `max` and nothing goes negative: CSS's clamp for used lengths.
/// `None` bounds are unbounded.
#[inline]
fn clamp(v: f32, min: Option<f32>, max: Option<f32>) -> f32 {
    let mut v = v;
    if let Some(m) = max {
        v = v.min(m);
    }
    if let Some(m) = min {
        v = v.max(m);
    }
    v.max(0.0)
}

/// A `min-*`/`max-*` bound written against the `box-sizing` dimension, moved down
/// to the content box `block_box` works in: under `box-sizing: border-box` the
/// bound covers the decorations too, exactly as a `width`/`height` value does.
#[inline]
fn bound(v: f32, extra: f32, border_box: bool) -> f32 {
    if border_box {
        (v - extra).max(0.0)
    } else {
        v
    }
}

/// The layout box kind for a flow node.
fn box_kind(n: &FlowNode) -> BoxKind {
    if n.is_text() {
        BoxKind::Text
    } else if n.kind == BoxKind::Anonymous {
        // A generated box says what it is. Nothing downstream has to guess it
        // from the missing node: it is the one box here with no style of its own,
        // and no paint order, clip or containing block should ever be read out of
        // the element it was generated inside of.
        BoxKind::Anonymous
    } else if n.replaced {
        BoxKind::Replaced
    } else if n.delegated {
        // §Flexbox §2 / §Grid §2.2: the box's children are placed by the delegated
        // algorithm, not by the block flow — the kind says so, as the tree
        // builder already said it.
        BoxKind::FlexOrGrid
    } else if n.out_of_flow {
        BoxKind::OutOfFlow
    } else if n.floats {
        // §9.7 blockifies a float: it sits at the edge of its containing block
        // instead of riding a line, so it is a block-level box even when its
        // `display` said `inline`.
        BoxKind::Block
    } else if n.inline_level {
        BoxKind::Inline
    } else {
        BoxKind::Block
    }
}

/// Shift an already-laid-out subtree — what `position: relative` and float
/// repositioning do. Line boxes and nested boxes move with it.
fn translate(b: &mut LayoutBox, dx: f32, dy: f32) {
    b.rect = b.rect.translate(dx, dy);
    b.margin = b.margin.translate(dx, dy);
    b.padding = b.padding.translate(dx, dy);
    b.border = b.border.translate(dx, dy);
    b.painted = b.painted.translate(dx, dy);
    for line in &mut b.lines {
        line.rect = line.rect.translate(dx, dy);
    }
    for c in &mut b.children {
        translate(c, dx, dy);
    }
}

/// One placeable piece of inline content.
///
/// The line breaker works on these rather than on DOM nodes: after `white-space`
/// processing, what matters is which pieces can be pulled apart and which cannot.
enum Atom {
    /// Text — usually one word — measured as one piece. `cuts` says where a line may break
    /// inside it: the places the word's conditional hyphens and the dictionary left it, per
    /// §CSS-TEXT-4 §6.3. Empty for every word this engine will not hyphenate. `lb` says where
    /// the Unicode line breaking algorithm (UAX #14) lets a line break between the word's
    /// characters, per §CSS-TEXT-3 §5.1 — what makes a CJK run, written without spaces, wrap at
    /// all. Empty under `word-break: keep-all`, which forbids those letter-to-letter breaks, and
    /// empty for the words `break-all` cuts at every character of its own accord.
    Word {
        owner: usize,
        chain: Vec<usize>,
        s: Arc<String>,
        w: f32,
        asc: f32,
        desc: f32,
        cuts: Vec<usize>,
        lb: Vec<usize>,
    },
    /// A space between words. `hard` ones (`white-space: pre`) never collapse and
    /// never hang off the end of a line.
    Space { w: f32, hard: bool },
    /// A forced break: `<br>`, or a newline the `white-space` value keeps.
    /// A `<br>` carries its `clear` value so a clearfix can move the following
    /// content below the floats without changing an ordinary line break.
    Break(Clear),
    /// A box that behaves like a glyph but has its own formatting context:
    /// `inline-block`, `inline-flex`, `inline-grid`, or a replaced element.
    Atomic { owner: usize, chain: Vec<usize> },
    /// A block-level box nested in a plain inline. It ends the inline run and
    /// is laid out by the block formatter before the run resumes.
    Block(usize),
    /// A float written inside inline content. §9.7 blockifies it wherever it
    /// appears, so it does not ride the line: the block container that owns this
    /// run places it as soon as the line breaker reaches it.
    Float(usize),
    /// An out-of-flow box inside inline content. It takes no part in the line and
    /// is handed to the positioning pass where it was written (§9.3.1).
    Oof(usize),
}

impl Flow<'_> {
    /// Flatten a container's inline children into placeable atoms.
    ///
    /// `chain` is the open stack of inline elements, which is what lets the line
    /// breaker rebuild one fragment box per element per line — the reason a
    /// `<span>` with a background over two lines gets two backgrounds.
    fn atomize(
        &self,
        text: &mut TextMeasurer,
        id: usize,
        chain: &mut Vec<usize>,
        out: &mut Vec<Atom>,
    ) {
        let node = self.tree.node(id);
        let st = &node.style;
        if node.is_text() {
            let Some(raw) = node.text.as_ref() else {
                return;
            };
            self.tokenize(raw, st, id, chain, text, out);
            return;
        }
        if self.is_break(id) {
            // `<br>` generates no box of its own: it simply ends the line it is
            // sitting on, and the line breaker takes it from there.
            out.push(Atom::Break(st.clear));
            return;
        }
        if node.inline_level
            && st.display == Display::Inline
            // A float is blockified by §9.7 even when its `display` said inline,
            // and an `inline-block` is an atomic box riding on the line: neither
            // may be opened up here (§9.2.2).
            && !node.replaced
            && !node.floats
        {
            // A plain inline element: its children join the same line, and it
            // stays open in the chain so its fragments nest inside it.
            if node.out_of_flow {
                // Not the line's business, but it must still be seen: dropping it
                // here would lose a box nested inside inline content entirely.
                out.push(Atom::Oof(id));
                return;
            }
            chain.push(id);
            for i in 0..node.children.len() {
                let child = node.children[i];
                self.atomize(text, child, chain, out);
            }
            chain.pop();
            return;
        }
        if node.floats {
            // A float is blockified whichever inline box it was written in: it
            // leaves the line, and the block container that owns the run places it
            // in its own float list (§9.7, §9.4.1).
            out.push(Atom::Float(id));
        } else if node.out_of_flow {
            out.push(Atom::Oof(id));
        } else if node.is_block_level() {
            out.push(Atom::Block(id));
        } else {
            out.push(Atom::Atomic {
                owner: id,
                chain: chain.clone(),
            });
        }
    }

    /// Split one text node into atoms under its `white-space` value.
    ///
    /// Collapsing runs (`normal`, `nowrap`, `pre-line`, `break-spaces`) turn each
    /// run of whitespace into a single break opportunity; preserving ones (`pre`,
    /// `pre-wrap`) keep every space and make each one un-collapsible. Newlines
    /// force a break wherever the value keeps them.
    fn tokenize(
        &self,
        raw: &str,
        st: &ComputedStyle,
        owner: usize,
        chain: &[usize],
        text: &mut TextMeasurer,
        out: &mut Vec<Atom>,
    ) {
        let ws = st.white_space;
        let collapses = ws.collapses();
        let keeps_newlines = ws.preserves_newlines() || ws == WhiteSpace::PreLine;
        let mut word = String::new();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            if c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\u{c}' {
                self.flush_word(&mut word, st, owner, chain, text, out);
                let newline = c == '\n' || c == '\r' || c == '\u{c}';
                if newline && keeps_newlines {
                    out.push(Atom::Break(Clear::None));
                } else if c != '\r' || chars.peek() != Some(&'\n') {
                    // A collapsible run becomes one opportunity, and consecutive
                    // ones are pointless: the line breaker drops a space that has
                    // nothing in front of it.
                    let already = matches!(out.last(), Some(Atom::Space { hard: false, .. }));
                    if !collapses || !already {
                        // §CSS-TEXT-4 §8.1: `word-spacing` is extra spacing *in addition to* the
                        // inter-word spacing the font itself gives a space, so the gap the breaker
                        // places is the font's own space weighed plus the distance the box wearing
                        // this text asks for — a negative asking for less, and crowding the words
                        // the way a negative tracking crowds the letters.
                        out.push(Atom::Space {
                            w: text.width(" ", &st.font) + st.font.word_gap(),
                            hard: !collapses,
                        });
                    }
                }
                continue;
            }
            word.push(c);
        }
        self.flush_word(&mut word, st, owner, chain, text, out);
    }

    /// Emit the word accumulated so far, measured as one piece: the hyphenation opportunities
    /// inside it travel with the atom, not as breaks of their own.
    fn flush_word(
        &self,
        word: &mut String,
        st: &ComputedStyle,
        owner: usize,
        chain: &[usize],
        text: &mut TextMeasurer,
        out: &mut Vec<Atom>,
    ) {
        if word.is_empty() {
            return;
        }
        // §CSS-TEXT-4 §6.3: the soft hyphen is a control character for line breaking and
        // never ink, so it is lifted out of the word whatever `hyphens` says; what remains,
        // and the places a line may break there, travel with the atom.
        let taken = std::mem::take(word);
        let (word, cuts) = hyphen::opportunities(&taken, st.hyphens);
        if word.is_empty() {
            return;
        }
        // §CSS-TEXT-3 §5.1: where the line may break between the word's own characters — the
        // UAX #14 opportunities `word-break: normal` leaves and `keep-all` forbids — travels with
        // the atom, as the hyphenation opportunities do, not as breaks of their own.
        let lb = linebreak::opportunities(&word, st.word_break);
        let s: Arc<String> = Arc::new(word);
        let m = text.measure(&s, &st.font);
        out.push(Atom::Word {
            owner,
            chain: chain.to_vec(),
            s,
            w: m.w,
            asc: m.ascent,
            desc: m.descent,
            cuts,
            lb,
        });
    }
}

/// How far `vertical-align: sub` lowers a box and `super` raises it, as a fraction of the font of
/// the box it is aligned against.
///
/// §CSS21 §10.8.1 fixes the rule — "the proper position for subscripts of the parent's box" — and
/// leaves the position to the user agent, which is why a figure has to be chosen here rather than
/// read off a metric. What the section does fix is the reference: a box is aligned against its
/// parent inline, or against the strut of the block it was written in, so the shift is a fraction of
/// *that* font and not of the shifted box's own — which is also why a subscript written at a smaller
/// size still sits where its parent's subscripts sit.
const SUB_SHIFT: f32 = 1.0 / 5.0;
const SUPER_SHIFT: f32 = 1.0 / 3.0;

/// The engine's x-height, as a fraction of the font.
///
/// §CSS21 §10.8.1 measures `middle` from "half the x-height of the parent", and the metrics the
/// measurer hands back are a line box's ascent and descent rather than anything a lowercase `x`
/// reaches, so the figure has to be written down here as it was for the two script positions. Half
/// the em is what a good many text faces answer with, and `middle` takes the half of it: a box's
/// midpoint lands a quarter of the aligned-against font above the baseline it was set on.
const X_HEIGHT: f32 = 1.0 / 2.0;

/// How far the engine's content area of a font reaches above the baseline, as a fraction of the
/// font — the rest of the one em it is tall being below.
///
/// §CSS21 §10.8.1 points `text-top` and `text-bottom` at "the top of the parent's content area" and
/// "the bottom of the parent's content area", §10.6.1 being where a text box's content area is
/// spoken of — and spoken of no further than this: "The height of the content area should be based
/// on the font, but this specification does not specify how. A UA may, e.g., use the em-box or the
/// maximum ascender and descender of the font." The em box is the reading this engine takes, one
/// `font-size` tall, as distinct from the box its `line-height` makes and from the line box the two
/// values that name an edge are aligned with. Where inside that box the baseline stands is the
/// section's own freedom again, and no metric is read off a face here, so the figure is written down
/// as the two script positions and the x-height were. Four fifths of an em above the baseline is the
/// ascent `crate::text` gives a Latin face when a run shapes nothing at all, which keeps the two of
/// them saying the same thing about where a font's baseline stands; the fifth left below it is this
/// box's doing rather than that fallback's, an em box being one em tall end to end.
const CONTENT_ABOVE: f32 = 4.0 / 5.0;

/// Which edge of the line box a box is pinned to.
///
/// `vertical-align: top` and `bottom` are the two values that name an edge rather than a distance
/// off a baseline, and §CSS21 §10.8.1 aligns neither the box that was told nor a fixed offset from
/// the baseline, but the *aligned subtree*: "The aligned subtree of an inline element contains that
/// element and the aligned subtrees of all children inline elements whose computed 'vertical-align'
/// value is not 'top' or 'bottom'. The top of the aligned subtree is the highest of the tops of the
/// boxes in the subtree, and the bottom is analogous." A box told an edge therefore takes the words
/// written inside it along — including whatever those words were separately raised or lowered — and
/// leaves out any child that was told an edge of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Edge {
    Top,
    Bottom,
}

impl Edge {
    /// Which edge of the line box a value of `vertical-align` names, and `None` for the values that
    /// name a distance off a baseline instead.
    fn of(asked: VerticalAlign) -> Option<Edge> {
        match asked {
            VerticalAlign::Top => Some(Edge::Top),
            VerticalAlign::Bottom => Some(Edge::Bottom),
            _ => None,
        }
    }
}

/// What a table cell makes of a value of `vertical-align`.
///
/// §CSS21 §17.5.3 takes several of the values back from a cell — "sub, super, text-top, text-bottom,
/// \<length\>, \<percentage\>: These values do not apply to cells; the cell is aligned at the baseline
/// instead". A cell told one of them is put on the row's baseline — and put there as one of the cells
/// that *set* it, since the row measures that baseline over the cells aligned at the baseline and the
/// section has just aligned this one there, however the page spelled the ask. Every reading of a
/// cell's value therefore asks its question of this.
fn cell_align(asked: VerticalAlign) -> VerticalAlign {
    match asked {
        VerticalAlign::Sub
        | VerticalAlign::Super
        | VerticalAlign::TextTop
        | VerticalAlign::TextBottom
        | VerticalAlign::Length(_) => VerticalAlign::Baseline,
        other => other,
    }
}

/// The room a fragment asks of the line it was placed on: how far above its baseline the box
/// reaches, and how far below.
///
/// A raised box reaches further above the baseline and a lowered one further below, with the rest
/// of the line riding along. A fragment pinned to an edge of the line asks for nothing here — what
/// it needs is the room of the whole aligned subtree it carries, and the line cannot know that
/// until the last fragment has been put on it (§CSS21 §10.8).
fn line_room(f: &Frag) -> (f32, f32) {
    if f.pin.is_some() {
        return (0.0, 0.0);
    }
    (f.asc + f.rise, (f.desc - f.rise).max(0.0))
}

/// A fragment placed on a line, before it becomes a box.
#[derive(Clone, Copy, Debug)]
struct Frag {
    /// Index into the atom list, so the chain and text can be fetched back.
    atom: usize,
    x: f32,
    w: f32,
    /// The fragment's own ascent and descent: the shared baseline puts its inline
    /// box at `line_top + ascent_of_line - asc`.
    asc: f32,
    desc: f32,
    /// For an atomic box, its flow node and height — its baseline is not an
    /// ascent and a descent.
    atomic: Option<(usize, f32)>,
    /// How far the box this fragment belongs to is raised off the baseline the line was given —
    /// negative when `vertical-align` lowers it. [`Flow::align_box`] works the figure out of every
    /// inline box the fragment was written in, and the line is sized around the box where that puts
    /// it rather than around the one where it started (§CSS21 §10.8.1).
    rise: f32,
    /// The edge of the line box this fragment is pinned to, with the box that was told so — set by
    /// `vertical-align: top` and `bottom`, which move a whole aligned subtree rather than a box on
    /// its own and take the place of [`Frag::rise`] where they are set (§CSS21 §10.8.1).
    pin: Option<(usize, Edge)>,
}

/// An inline element opened on the current line, collecting its fragments.
struct Frame {
    id: usize,
    rect: Option<Rect>,
    children: Vec<LayoutBox>,
}

impl Frame {
    fn new(id: usize) -> Frame {
        Frame {
            id,
            rect: None,
            children: Vec::new(),
        }
    }

    fn absorb(&mut self, r: Rect) {
        self.rect = Some(match self.rect {
            Some(old) => old.union(&r),
            None => r,
        });
    }
}

/// The inline-element ancestors a fragment sits inside, outermost first.
fn chain_of(a: &Atom) -> &[usize] {
    match a {
        Atom::Word { chain, .. } | Atom::Atomic { chain, .. } => chain,
        // Neither of these stays on the line, so the inline chain they were
        // written in closes before them.
        Atom::Space { .. } | Atom::Break(_) | Atom::Block(_) | Atom::Float(_) | Atom::Oof(_) => &[],
    }
}

/// Cut the word standing at `at` in `atoms` into the head that ends this line and the tail that
/// opens the next, and leave both where the one word stood. The word, the inline box that owns it
/// and the chain of them it sits in are read back out of the atom, so the breaker only has to say
/// which one to cut and how much room it has.
///
/// The head takes as much of the word as fits and never nothing — a line with one character on it
/// is what a browser gives a word in a box too narrow for any of it, and it is what keeps the
/// breaker moving when a line has no room left at all. `None` means there was nothing to cut and
/// nothing was touched: a single character has no break inside it and CSS offers none
/// (§CSS-TEXT-3 §5.4), and an atom that is not a word has less. The head's metrics come back with
/// it, so the breaker can place it without opening the atom again.
///
/// The cut falls between characters. Grapheme clusters are not respected — the breaker has no
/// cluster table to fall back on — so a combining mark can end up on the line after the letter it
/// belongs to.
fn break_word(
    text: &mut TextMeasurer,
    atoms: &mut Vec<Atom>,
    at: usize,
    font: &FontSpec,
    avail: f32,
) -> Option<(f32, f32, f32)> {
    // The word, taken out of the list so the list can be written back to.
    let (owner, chain, s, hyphen_cuts, lb) = match &atoms[at] {
        Atom::Word {
            owner,
            chain,
            s,
            cuts,
            lb,
            ..
        } => (*owner, chain.clone(), s.clone(), cuts.clone(), lb.clone()),
        _ => return None,
    };
    // Every place the word could be cut, in order: the offset of each character but the first.
    let cuts: Vec<usize> = s.char_indices().skip(1).map(|(cut, _)| cut).collect();
    if cuts.is_empty() {
        return None;
    }
    // A word only grows wider as it goes, so `fits` is true up to some point and false past it,
    // and `partition_point` finds that point in as many measurements as the word has bits — the
    // width cache has seen each of those prefixes by the time a later line asks about one again.
    let fits = cuts.partition_point(|&cut| text.width(&s[..cut], font) <= avail);
    let cut = cuts[fits.saturating_sub(1)];
    let head_s: Arc<String> = Arc::new(s[..cut].to_string());
    let tail_s: Arc<String> = Arc::new(s[cut..].to_string());
    let head_m = text.measure(&head_s, font);
    let tail_m = text.measure(&tail_s, font);
    let piece =
        |s: Arc<String>, m: FragMetrics, cuts: Vec<usize>, lb: Vec<usize>, chain: Vec<usize>| {
            Atom::Word {
                owner,
                chain,
                s,
                w: m.w,
                asc: m.ascent,
                desc: m.descent,
                cuts,
                lb,
            }
        };
    // The opportunities after the cut travel with the tail, rebased to the string the tail now
    // wears; the head is placed on this line, and its places to break are spent.
    let tail_cuts: Vec<usize> = hyphen_cuts
        .iter()
        .copied()
        .filter(|c| *c > cut)
        .map(|c| c - cut)
        .collect();
    let tail_lb: Vec<usize> = lb
        .iter()
        .copied()
        .filter(|c| *c > cut)
        .map(|c| c - cut)
        .collect();
    atoms.splice(
        at..at + 1,
        [
            piece(head_s, head_m, Vec::new(), Vec::new(), chain.clone()),
            piece(tail_s, tail_m, tail_cuts, tail_lb, chain),
        ],
    );
    Some((head_m.w, head_m.ascent, head_m.descent))
}

/// Cut the word standing at `at` in `atoms` at a hyphenation opportunity (§CSS-TEXT-4 §6.3),
/// and leave the head that ends this line and the tail that opens the next where the one word
/// stood.
///
/// The head takes as much of the word as fits, ending at the last opportunity where the head
/// and the hyphen together fit in `avail`; the hyphen is the mark §6.3.2's `auto` leaves to
/// the language's typographic conventions, and the one this engine's dictionary writes.
/// `None` means no opportunity fits and nothing was touched: the word moves whole to the next
/// line, where `overflow-wrap` may yet have its say. A word only grows wider as it goes, so
/// the last opportunity that fits is found in as many measurements as the word has
/// opportunities — the width cache has seen each of those heads by the time a later line asks
/// about one again.
fn break_hyphenated(
    text: &mut TextMeasurer,
    atoms: &mut Vec<Atom>,
    at: usize,
    font: &FontSpec,
    avail: f32,
) -> Option<(f32, f32, f32)> {
    // The word and its opportunities, taken out of the list so the list can be written back to.
    let (owner, chain, s, cuts, lb) = match &atoms[at] {
        Atom::Word {
            owner,
            chain,
            s,
            cuts,
            lb,
            ..
        } => (*owner, chain.clone(), s.clone(), cuts.clone(), lb.clone()),
        _ => return None,
    };
    if cuts.is_empty() {
        return None;
    }
    // The head as it will be drawn — the letters and the hyphen the break was marked with —
    // is what has to fit, so it is the head as it will be drawn that is measured.
    let fits =
        cuts.partition_point(|&cut| text.width(&format!("{}{}", &s[..cut], HYPHEN), font) <= avail);
    if fits == 0 {
        return None;
    }
    let cut = cuts[fits - 1];
    let head_s: Arc<String> = Arc::new(format!("{}{}", &s[..cut], HYPHEN));
    let tail_s: Arc<String> = Arc::new(s[cut..].to_string());
    let head_m = text.measure(&head_s, font);
    let tail_m = text.measure(&tail_s, font);
    // The opportunities after the cut travel with the tail, rebased to the string the tail
    // now wears; the head is placed on this line, and its places to break are spent.
    let tail_cuts: Vec<usize> = cuts
        .iter()
        .copied()
        .filter(|c| *c > cut)
        .map(|c| c - cut)
        .collect();
    let tail_lb: Vec<usize> = lb
        .iter()
        .copied()
        .filter(|c| *c > cut)
        .map(|c| c - cut)
        .collect();
    let piece =
        |s: Arc<String>, m: FragMetrics, cuts: Vec<usize>, lb: Vec<usize>, chain: Vec<usize>| {
            Atom::Word {
                owner,
                chain,
                s,
                w: m.w,
                asc: m.ascent,
                desc: m.descent,
                cuts,
                lb,
            }
        };
    atoms.splice(
        at..at + 1,
        [
            piece(head_s, head_m, Vec::new(), Vec::new(), chain.clone()),
            piece(tail_s, tail_m, tail_cuts, tail_lb, chain),
        ],
    );
    Some((head_m.w, head_m.ascent, head_m.descent))
}

/// Cut the word standing at `at` in `atoms` at a UAX #14 opportunity (§CSS-TEXT-3 §5.1), and
/// leave the head that ends this line and the tail that opens the next where the one word stood.
///
/// This is the break `word-break: normal` allows between a word's own characters — the one that
/// makes a CJK run, written without spaces, wrap at all. The head takes as much of the word as
/// fits, ending at the last opportunity UAX #14 left; unlike [`break_hyphenated`] the break is
/// marked with nothing, for UAX #14 leaves no mark behind it. `None` means no opportunity fits
/// and nothing was touched: the word moves whole to the next line, where `overflow-wrap` may yet
/// have its say. A word only grows wider as it goes, so the last opportunity that fits is found
/// in as many measurements as the word has opportunities — the width cache has seen each of those
/// heads by the time a later line asks about one again.
fn break_uax14(
    text: &mut TextMeasurer,
    atoms: &mut Vec<Atom>,
    at: usize,
    font: &FontSpec,
    avail: f32,
) -> Option<(f32, f32, f32)> {
    // The word and its opportunities, taken out of the list so the list can be written back to.
    let (owner, chain, s, cuts, lb) = match &atoms[at] {
        Atom::Word {
            owner,
            chain,
            s,
            cuts,
            lb,
            ..
        } => (*owner, chain.clone(), s.clone(), cuts.clone(), lb.clone()),
        _ => return None,
    };
    if lb.is_empty() {
        return None;
    }
    // A word only grows wider as it goes, so `fits` is true up to some point and false past it,
    // and `partition_point` finds that point in as many measurements as the word has bits — the
    // width cache has seen each of those heads by the time a later line asks about one again.
    let fits = lb.partition_point(|&cut| text.width(&s[..cut], font) <= avail);
    if fits == 0 {
        return None;
    }
    let cut = lb[fits - 1];
    let head_s: Arc<String> = Arc::new(s[..cut].to_string());
    let tail_s: Arc<String> = Arc::new(s[cut..].to_string());
    let head_m = text.measure(&head_s, font);
    let tail_m = text.measure(&tail_s, font);
    // The opportunities after the cut travel with the tail, rebased to the string the tail now
    // wears; the head is placed on this line, and its places to break are spent.
    let tail_cuts: Vec<usize> = cuts
        .iter()
        .copied()
        .filter(|c| *c > cut)
        .map(|c| c - cut)
        .collect();
    let tail_lb: Vec<usize> = lb
        .iter()
        .copied()
        .filter(|c| *c > cut)
        .map(|c| c - cut)
        .collect();
    let piece =
        |s: Arc<String>, m: FragMetrics, cuts: Vec<usize>, lb: Vec<usize>, chain: Vec<usize>| {
            Atom::Word {
                owner,
                chain,
                s,
                w: m.w,
                asc: m.ascent,
                desc: m.descent,
                cuts,
                lb,
            }
        };
    atoms.splice(
        at..at + 1,
        [
            piece(head_s, head_m, Vec::new(), Vec::new(), chain.clone()),
            piece(tail_s, tail_m, tail_cuts, tail_lb, chain),
        ],
    );
    Some((head_m.w, head_m.ascent, head_m.descent))
}

/// The word gaps `word-spacing` widens in `raw`, counted the way [`Flow::tokenize`] emits them: one
/// per collapsible run, one per preserved space, and neither a forced break nor the `\r` of a `\r\n`
/// pair. The max-content width is the whole run on one line, so every gap the tokenizer would place
/// counts in it; the min-content width takes no share of them, a gap being what a line breaks at
/// and a line broken there holding none.
fn word_gaps(raw: &str, ws: WhiteSpace) -> usize {
    let collapses = ws.collapses();
    let keeps_newlines = ws.preserves_newlines() || ws == WhiteSpace::PreLine;
    let mut gaps = 0usize;
    let mut in_run = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\u{c}' {
            let newline = c == '\n' || c == '\r' || c == '\u{c}';
            if newline && keeps_newlines {
                // A forced break ends the run: the count starts afresh after it.
                in_run = false;
                continue;
            }
            if c == '\r' && chars.peek() == Some(&'\n') {
                // The pair is one break the tokenizer skips, and the run carries on through it.
                continue;
            }
            if !collapses || !in_run {
                gaps += 1;
            }
            in_run = true;
        } else {
            in_run = false;
        }
    }
    gaps
}

impl Flow<'_> {
    /// Lay out a run of inline-level children as line boxes.
    ///
    /// This is the line breaker: greedy, one pass, `white-space`-aware. Each line
    /// asks the floats how much of it they have taken, which is the whole reason
    /// inline layout cannot be done in one top-down sweep. Boxes are then built
    /// per *fragment*: an inline element crossing two lines becomes two boxes with
    /// the same DOM node, which is what a background or underline needs to look
    /// right — and what `getClientRects()` reports.
    ///
    /// A word too wide for the line it stands on is cut by `overflow-wrap` — see [`break_word`] —
    /// and the two halves become two atoms, so the head closes this line and the tail opens the
    /// next with whatever of the word is left.
    #[allow(clippy::too_many_arguments)] // the line breaker needs the whole line context
    fn inline_container(
        &mut self,
        text: &mut TextMeasurer,
        container: usize,
        kids: &[usize],
        cb: CB,
        indent_ref: f32,
        y: f32,
        floats: &mut Floats,
        pending: &mut Vec<Pending>,
    ) -> Run {
        // Out-of-flow children are not the line's business; the positioned pass
        // picks them up. Everything else flattens to atoms first, so the breaker
        // only ever compares widths against widths.
        let mut atoms: Vec<Atom> = Vec::new();
        let mut chain: Vec<usize> = Vec::new();
        for &kid in kids {
            if self.tree.node(kid).out_of_flow {
                pending.push(Pending {
                    id: kid,
                    static_pt: Pt::new(cb.x, y),
                });
                continue;
            }
            self.atomize(text, kid, &mut chain, &mut atoms);
        }

        let st = &self.tree.node(container).style;
        let strut = text.line_metrics(&st.font);
        let align = st.text_align;
        // The indent is weighed here rather than where it was written. §CSS21 §16.1 measures a
        // length in the font of the block that wears it, and this is the first place that font is
        // settled: the length still carries the shape it was written in, and arrives as pixels only
        // when a block above has already measured it and handed the distance down. A percentage is
        // the section's other half, and its reference is one box up — "the width of the containing
        // block", which is `indent_ref`, the width this block was placed in: not the content width
        // `cb` below it, which padding and border have eaten into, and not the font, which has no
        // business with a share at all.
        let indent = match st.text_indent {
            Length::Percent(p) => p * indent_ref,
            l => l.off_font(st.font.size),
        };
        // `white-space: nowrap` is one refusal of the breaker; `text-wrap: nowrap`
        // is the other, and either leaves the run a single line however narrow the box.
        let wraps = st.white_space.wraps() && st.text_wrap == TextWrap::Wrap;
        let line_clamp = st.line_clamp;
        // `overflow-wrap`: whether a word too wide for its line may be cut, and at what point.
        let breaks = st.overflow_wrap;
        // `word-break`: whether lines may break between any two characters whatever the word
        // (§CSS-TEXT-3 §5.1), and the deprecated keyword that acts as `overflow-wrap: anywhere`
        // whatever `breaks` says.
        let word_break = st.word_break;

        let mut boxes: Vec<LayoutBox> = Vec::new();
        let mut lines: Vec<LineBox> = Vec::new();
        let mut baseline: Option<f32> = None;
        let mut cursor = y;
        let mut max_right = cb.x;
        let mut max_bottom = cursor;
        let mut i = 0usize;
        let mut line_no = 0usize;
        let mut clear_next = Clear::None;

        // A run of nothing but collapsible space leaves nothing behind once the
        // breaker has had it, and an empty line box would be a strut-tall gap with
        // no glyph in it — so no line box is generated at all (§9.4.2). A preserved
        // space, a forced break, an atomic box or a word all make the line real.
        if atoms
            .iter()
            .all(|a| matches!(a, Atom::Space { hard: false, .. }))
        {
            return Run {
                boxes,
                lines,
                height: 0.0,
                first_top: 0.0,
                last_bottom: 0.0,
                baseline: None,
                max_bottom: cursor,
                max_right: cb.x,
            };
        }

        while i < atoms.len() {
            let mut placed_block = false;
            // The probe height is the strut's: the line can grow past it, but a
            // float only narrows the span it actually overlaps. `left`/`right` and
            // the line geometry go mutable because a float lifted out of this very
            // line can narrow the line it is sitting on before it holds a glyph.
            let mut left = floats.left_inset(cb.x, cursor, strut.height);
            let mut right = floats.right_inset(cb.x + cb.w, cursor, strut.height);
            let mut line_x = cb.x + left;
            let mut line_w = (cb.w - left - right).max(0.0);
            let mut start = line_x + if line_no == 0 { indent } else { 0.0 };

            let mut x = start;
            let mut frags: Vec<Frag> = Vec::new();
            let mut asc = strut.ascent;
            let mut desc = strut.descent;
            // --- fill the line ------------------------------------------------
            let mut consumed_all = false;
            let mut forced = false;
            while i < atoms.len() {
                match &atoms[i] {
                    Atom::Break(clear) => {
                        i += 1;
                        if *clear != Clear::None {
                            if frags.is_empty() {
                                if let Some(bottom) = floats.clear_bottom(*clear) {
                                    cursor = cursor.max(bottom);
                                    left = floats.left_inset(cb.x, cursor, strut.height);
                                    right = floats.right_inset(cb.x + cb.w, cursor, strut.height);
                                    line_x = cb.x + left;
                                    line_w = (cb.w - left - right).max(0.0);
                                    start = line_x + if line_no == 0 { indent } else { 0.0 };
                                    x = start;
                                }
                            } else {
                                // Finish the text line first; the next line and
                                // every block after this run start below the float.
                                clear_next = *clear;
                            }
                        }
                        forced = true;
                        break;
                    }
                    Atom::Space { w, hard } => {
                        let (w, hard) = (*w, *hard);
                        // A space with nothing in front of it hangs off the start
                        // of the line; a preserved one still has to be drawn.
                        if !(frags.is_empty() && !hard) {
                            x += w;
                        }
                        i += 1;
                    }
                    Atom::Word {
                        owner,
                        w,
                        asc: a,
                        desc: d,
                        ..
                    } => {
                        let (w, a, d, owner) = (*w, *a, *d, *owner);
                        // Where the `vertical-align` of the boxes this word was written in puts it
                        // off the baseline, before the line is sized around it (§CSS21 §10.8.1).
                        let (rise, pin) =
                            self.align_box(container, chain_of(&atoms[i]), None, (a, d));
                        let too_wide = x + w > line_x + line_w + 0.5;
                        // §CSS-TEXT-4 §6.3: a hyphenation opportunity is a soft wrap opportunity
                        // within the word, and it is taken before `overflow-wrap`'s last resort —
                        // the head takes as much of the word as fits, ending at the last
                        // opportunity where head and hyphen together fit, and the tail opens the
                        // next line. A word no opportunity fits moves on whole, where
                        // `overflow-wrap` may yet have its say.
                        let has_cuts =
                            matches!(&atoms[i], Atom::Word { cuts, .. } if !cuts.is_empty());
                        if too_wide && wraps && has_cuts {
                            let room = (line_x + line_w - x).max(0.0);
                            if let Some((hw, ha, hd)) = break_hyphenated(
                                text,
                                &mut atoms,
                                i,
                                &self.tree.node(owner).style.font,
                                room,
                            ) {
                                // Where one atom stood there are now two, as for
                                // `overflow-wrap`'s cut — only this head ends with the hyphen the
                                // break was marked with.
                                let head = Frag {
                                    atom: i,
                                    x,
                                    w: hw,
                                    asc: ha,
                                    desc: hd,
                                    atomic: None,
                                    rise,
                                    pin,
                                };
                                let (up, down) = line_room(&head);
                                asc = asc.max(up);
                                desc = desc.max(down);
                                frags.push(head);
                                i += 1;
                                break;
                            }
                        }
                        // §CSS-TEXT-3 §5.1 / UAX #14: `word-break: normal` lets the line break
                        // between two characters wherever the Unicode line breaking algorithm
                        // allows one. This is what makes CJK wrap: between two ideographs UAX #14
                        // allows a break, so a run written without spaces is not one unbreakable
                        // atom. `keep-all` carries no such opportunities — the tokenizer gave it
                        // none — so its CJK stays whole. Tried after hyphenation and before
                        // `overflow-wrap`, the last resort of §5.4; UAX #14 leaves no mark behind
                        // the break, so the head wears none.
                        if too_wide && wraps {
                            let has_lb =
                                matches!(&atoms[i], Atom::Word { lb, .. } if !lb.is_empty());
                            if has_lb {
                                let room = (line_x + line_w - x).max(0.0);
                                if let Some((hw, ha, hd)) = break_uax14(
                                    text,
                                    &mut atoms,
                                    i,
                                    &self.tree.node(owner).style.font,
                                    room,
                                ) {
                                    // Where one atom stood there are now two: the head this line
                                    // ends with, and the tail the next line starts from.
                                    let head = Frag {
                                        atom: i,
                                        x,
                                        w: hw,
                                        asc: ha,
                                        desc: hd,
                                        atomic: None,
                                        rise,
                                        pin,
                                    };
                                    let (up, down) = line_room(&head);
                                    asc = asc.max(up);
                                    desc = desc.max(down);
                                    frags.push(head);
                                    i += 1;
                                    break;
                                }
                            }
                        }
                        // Which word may be cut here. `word-break` answers first: `break-all`
                        // puts a break opportunity between every two characters whatever the word
                        // (§CSS-TEXT-3 §5.1), and the deprecated `break-word` acts as
                        // `overflow-wrap: anywhere` whatever the sheet says of that property, so
                        // both cut where the line runs out. Otherwise `overflow-wrap` has its
                        // say: `break-word` cuts only a word no line of this width would hold, so
                        // one that merely does not fit what is left of *this* line still moves
                        // whole to the next; `anywhere` sees a break opportunity between every two
                        // characters and so cuts where the line runs out (§CSS-TEXT-3 §5.4).
                        let may_cut = too_wide
                            && wraps
                            && match word_break {
                                WordBreak::BreakAll | WordBreak::BreakWord => true,
                                WordBreak::Normal | WordBreak::KeepAll => match breaks {
                                    OverflowWrap::Normal => false,
                                    OverflowWrap::BreakWord => w > line_w + 0.5,
                                    OverflowWrap::Anywhere => true,
                                },
                            };
                        if too_wide && wraps && !frags.is_empty() && !may_cut {
                            break; // the word starts the next line
                        }
                        if may_cut {
                            let room = (line_x + line_w - x).max(0.0);
                            let cut = break_word(
                                text,
                                &mut atoms,
                                i,
                                &self.tree.node(owner).style.font,
                                room,
                            );
                            if let Some((hw, ha, hd)) = cut {
                                // Where one atom stood there are now two: the head this line ends
                                // with, and the tail the next line starts from.
                                let head = Frag {
                                    atom: i,
                                    x,
                                    w: hw,
                                    asc: ha,
                                    desc: hd,
                                    atomic: None,
                                    rise,
                                    pin,
                                };
                                let (up, down) = line_room(&head);
                                asc = asc.max(up);
                                desc = desc.max(down);
                                frags.push(head);
                                x += hw;
                                i += 1;
                                break;
                            }
                        }
                        // Nothing here will cut it: the word rides over the edge of the line,
                        // which is what `overflow-wrap: normal` asks for.
                        let word = Frag {
                            atom: i,
                            x,
                            w,
                            asc: a,
                            desc: d,
                            atomic: None,
                            rise,
                            pin,
                        };
                        // The line is sized around the box where its `vertical-align` puts it: a
                        // raised one reaches further above the baseline, a lowered one further
                        // below, and the other fragments ride that much further down with it.
                        let (up, down) = line_room(&word);
                        asc = asc.max(up);
                        desc = desc.max(down);
                        frags.push(word);
                        x += w;
                        i += 1;
                    }
                    Atom::Atomic { owner, .. } => {
                        let owner = *owner;
                        let (w, h, base) = self.measure_atomic(
                            text,
                            owner,
                            (line_x + line_w - x).max(0.0),
                            pending,
                        );
                        let b = base.unwrap_or(h);
                        // A picture or an `inline-block` is aligned by the property written on
                        // itself: for a box of this kind §CSS21 §10.8.1 aligns the margin box, which
                        // for the line breaker is the same baseline distance as any other.
                        let (rise, pin) = self.align_box(
                            container,
                            chain_of(&atoms[i]),
                            Some(owner),
                            (b, (h - b).max(0.0)),
                        );
                        if x + w > line_x + line_w + 0.5 && wraps && !frags.is_empty() {
                            break;
                        }
                        let held = Frag {
                            atom: i,
                            x,
                            w,
                            asc: b,
                            desc: (h - b).max(0.0),
                            atomic: Some((owner, h)),
                            rise,
                            pin,
                        };
                        let (up, down) = line_room(&held);
                        asc = asc.max(up);
                        desc = desc.max(down);
                        frags.push(held);
                        x += w;
                        i += 1;
                    }
                    Atom::Block(owner) => {
                        let owner = *owner;
                        if !frags.is_empty() {
                            // Finish this inline run first. The block remains at
                            // the same atom and is placed on the next pass.
                            break;
                        }
                        cursor += self.collapsed_top(owner, cb.w);
                        let placed =
                            self.block_box(text, owner, cb, UNSOLVED, cursor, floats, pending);
                        cursor = placed.rect.bottom() + self.collapsed_bottom(owner, cb.w);
                        max_bottom = max_bottom.max(placed.max_bottom);
                        max_right = max_right.max(placed.max_right);
                        boxes.push(placed.node);
                        i += 1;
                        placed_block = true;
                        break;
                    }
                    Atom::Float(id) => {
                        let id = *id;
                        i += 1;
                        // §9.7: the float leaves the line and the block container
                        // places it. A float claims the edge of the containing
                        // block, so with text already on this line it cannot sit
                        // here without writing over it and drops to the next line;
                        // on a line it has to itself it takes this one and the text
                        // flows around it. Either way it adds no height of its own.
                        let fy = if frags.is_empty() {
                            cursor
                        } else {
                            cursor + asc + desc
                        };
                        let placed = self.float_box(text, id, cb, fy, floats, pending);
                        max_bottom = max_bottom.max(placed.max_bottom);
                        max_right = max_right.max(placed.max_right);
                        boxes.push(placed.node);
                        if frags.is_empty() {
                            // Nothing placed yet, so this line starts beside the
                            // float — the floated image with text around it.
                            left = floats.left_inset(cb.x, cursor, strut.height);
                            right = floats.right_inset(cb.x + cb.w, cursor, strut.height);
                            line_x = cb.x + left;
                            line_w = (cb.w - left - right).max(0.0);
                            start = line_x + if line_no == 0 { indent } else { 0.0 };
                            x = start;
                        } else {
                            // Text is already on this line: it keeps that line, and
                            // the rest of the run flows around the float from the
                            // next line on.
                            break;
                        }
                    }
                    Atom::Oof(id) => {
                        // Not the line's business at all. Its static position is
                        // where the cursor stood when it was reached (§9.3.2).
                        pending.push(Pending {
                            id: *id,
                            static_pt: Pt::new(x, cursor),
                        });
                        i += 1;
                    }
                }
            }
            if placed_block {
                // The block owns the vertical space; do not manufacture an
                // empty strut line around it.
                continue;
            }
            if i >= atoms.len() {
                consumed_all = true;
            }
            if frags.is_empty() && x == start && !forced {
                // A float or an absolutely positioned box lifted out of the run is
                // the block container's business, not the line's: a line box with
                // nothing drawn on it is a zero-height gap, not a strut (§9.4.2).
                // A preserved space draws without placing a fragment, which is why
                // the cursor has to be part of this test, and `<br>` is the one
                // empty line that does take the row it asked for.
                if consumed_all {
                    break;
                }
                continue;
            }
            // --- pin the boxes that name an edge of the line -----------------
            // `top` and `bottom` align a whole aligned subtree with an edge of the line box, so the
            // line cannot be sized off one fragment at a time: every fragment the subtree carries is
            // measured first, each at the distance it reaches above or below the baseline the
            // subtree's own box rides. What the line then makes is the room that subtree needs and
            // not one pixel more — §CSS21 §10.8 asks that a box aligned `top` or `bottom` "must be
            // aligned so as to minimize the line box height" — and the room the line is short of
            // goes on the far side of it: a subtree pinned to the top takes the line downward, one
            // pinned to the bottom takes it upward, and the words left standing on the baseline ride
            // whatever baseline comes of that.
            let mut pins: Vec<(usize, f32, f32)> = Vec::new();
            for f in &frags {
                if let Some((root, _)) = f.pin {
                    let up = f.asc + f.rise;
                    let down = (f.desc - f.rise).max(0.0);
                    match pins.iter_mut().find(|p| p.0 == root) {
                        Some(p) => {
                            p.1 = p.1.max(up);
                            p.2 = p.2.max(down);
                        }
                        None => pins.push((root, up, down)),
                    }
                }
            }
            for f in &frags {
                if let Some((root, edge)) = f.pin {
                    if let Some(p) = pins.iter().find(|p| p.0 == root) {
                        match edge {
                            Edge::Top => desc = desc.max(p.1 + p.2 - asc),
                            Edge::Bottom => asc = asc.max(p.1 + p.2 - desc),
                        }
                    }
                }
            }
            // --- align and build boxes ---------------------------------------
            // The used width ignores the trailing space, which is why
            // right-aligned text does not sit out in the margin.
            let used = (x - start).max(0.0);
            let free = (line_w - used).max(0.0);
            let shift = match align {
                TextAlign::Center => free / 2.0,
                TextAlign::Right | TextAlign::End => free,
                // `justify` needs word spacing redistributed; until then it
                // behaves as `start`.
                _ => 0.0,
            };
            let line_h = asc + desc;
            let mut open: Vec<Frame> = Vec::new();
            for f in frags {
                // Off the baseline by whatever the box's `vertical-align` asked for — unless the
                // value named an edge of the line, in which case the whole subtree the box carries
                // hangs from that edge and the fragment keeps only the offset written inside it.
                let y = match f.pin {
                    None => cursor + asc - f.asc - f.rise,
                    Some((root, edge)) => match pins.iter().find(|p| p.0 == root) {
                        Some(p) if edge == Edge::Top => cursor + p.1 - f.asc - f.rise,
                        Some(p) => cursor + asc + desc - p.2 - f.asc - f.rise,
                        None => cursor + asc - f.asc - f.rise,
                    },
                };
                let r = Rect::new(f.x + shift, y, f.w, (f.asc + f.desc).max(0.0));
                max_right = max_right.max(r.right());
                max_bottom = max_bottom.max(r.bottom());
                let leaf = match f.atomic {
                    Some((owner, _)) => {
                        self.place_atomic(text, owner, r, &mut Floats::default(), pending)
                    }
                    None => self.text_leaf(&atoms[f.atom], r, f.asc),
                };
                let chain_ref = chain_of(&atoms[f.atom]);
                // Reopen the inline ancestors this fragment belongs to, closing
                // any that ended with the previous fragment.
                let common = open
                    .iter()
                    .zip(chain_ref.iter())
                    .take_while(|(o, c)| o.id == **c)
                    .count();
                while open.len() > common {
                    self.close_frame(&mut open, &mut boxes);
                }
                while open.len() < chain_ref.len() {
                    open.push(Frame::new(chain_ref[open.len()]));
                }
                match open.last_mut() {
                    Some(frame) => {
                        frame.absorb(r);
                        frame.children.push(leaf);
                    }
                    None => boxes.push(leaf),
                }
            }
            while !open.is_empty() {
                self.close_frame(&mut open, &mut boxes);
            }

            lines.push(LineBox {
                rect: Rect::new(line_x, cursor, line_w, line_h),
                baseline: asc,
            });
            if baseline.is_none() {
                baseline = Some(asc);
            }
            cursor += line_h;
            if clear_next != Clear::None {
                if let Some(bottom) = floats.clear_bottom(clear_next) {
                    cursor = cursor.max(bottom);
                }
                clear_next = Clear::None;
            }
            line_no += 1;
            if line_clamp.is_some_and(|max| line_no >= max) {
                // The legacy clamp drops the remaining inline atoms, rather
                // than letting them overflow the fixed-height title.
                break;
            }
            if consumed_all {
                break;
            }
        }

        Run {
            boxes,
            lines,
            height: (cursor - y).max(0.0),
            first_top: 0.0,
            last_bottom: 0.0,
            baseline,
            max_bottom: max_bottom.max(cursor),
            max_right,
        }
    }

    /// Where `vertical-align` puts the box an atom belongs to: how far off the baseline its line was
    /// given the box ends up — negative when `vertical-align` lowers the box — and the edge of the
    /// line box it is pinned to instead, together with the box that asked for it. `own` is the box the
    /// fragment makes, its ascent and descent, which the value that asks for a middle measures itself
    /// against (§CSS21 §10.8.1).
    ///
    /// The lifts of the boxes in the chain add up, because a raised box takes the baseline of
    /// everything written inside it along with it: §CSS21 §10.8.1 aligns a `baseline` box with "the
    /// baseline of the parent box", and the parent box of a word inside a `super` span is that span,
    /// not the line. What adds up is one box's *own* ask, which is why each box is compared with the
    /// value already in force: this engine inherits `vertical-align` — that is how `<tr>`'s `middle`
    /// reaches a `<td>`, see the cascade's `a_table_arrives_as_html_leaves_it` — so a box that was
    /// told nothing arrives carrying what it was written into, and CSS sets such a box on its
    /// parent's baseline rather than lifting it a second time. Only a value that differs from the
    /// one above it is a further lift: a `<span>` raised for `super` lifts the `<em>` written inside
    /// it by that much, and an `<em>` inside it set to `sub` comes back down by a fifth of the
    /// span's font on top of the lift it is riding. What counts as in force above the first inline is
    /// the value the line's own box was given, so what a block or a cell was told moves *that* box
    /// and not the words written inside it.
    ///
    /// `top` and `bottom` stop the adding rather than joining in: such a box is aligned with the
    /// line box and with nothing it was written in, which is why §CSS21 §10.8.1 leaves a box told an
    /// edge out of the aligned subtree above it. What the box does take along is what was written
    /// *inside* it, whose raises and lowers stay on as offsets off the subtree's own baseline. A
    /// table cell's reading of the three values that name an edge or a middle is elsewhere — see
    /// `table_children`, where a cell is moved against its whole row. A `<length>` and a
    /// `<percentage>` reach this match the way the page wrote them, `calc` and all, and are folded
    /// here: the cascade applies one declaration as it comes to it, and the `line-height` a share in
    /// such a distance is a share *of* may well be the next declaration written.
    fn align_box(
        &self,
        container: usize,
        chain: &[usize],
        atomic: Option<usize>,
        own: (f32, f32),
    ) -> (f32, Option<(usize, Edge)>) {
        let mut rise = 0.0;
        let mut pin: Option<(usize, Edge)> = None;
        // The box a word is aligned against starts out being the block it was written in, which is
        // not itself aligned by this property: §CSS21 §10.8.1 applies it to inline-level and
        // table-cell boxes, so whatever the block was told holds its own line still. And what the
        // block was told counts as already in force, because this engine inherits the property —
        // that is how a `<td>` comes to carry its row's `middle` — so the first inline written into
        // a block that was told something arrives carrying that value without having asked for it.
        // Reading it as its own ask would move the words inside a cell the row had already moved,
        // and inside a `<div>` the section says nothing moves at all.
        let mut against = container;
        let mut in_force = self.node(container).style.vertical_align;
        for &inline in chain {
            let asked = self.node(inline).style.vertical_align;
            if asked != in_force {
                match Edge::of(asked) {
                    Some(edge) => {
                        // The aligned subtree starts here, and whatever was raised above it is
                        // left behind with the subtree it belonged to.
                        pin = Some((inline, edge));
                        rise = 0.0;
                    }
                    None => rise += self.box_rise(asked, against, inline, own),
                }
                in_force = asked;
            }
            against = inline;
        }
        if let Some(owner) = atomic {
            // An atomic box is its own aligned box, sitting inside the last inline of the chain —
            // or inside the block, when the chain never opened.
            let asked = self.node(owner).style.vertical_align;
            if asked != in_force {
                match Edge::of(asked) {
                    Some(edge) => {
                        pin = Some((owner, edge));
                        rise = 0.0;
                    }
                    None => rise += self.box_rise(asked, against, owner, own),
                }
            }
        }
        (rise, pin)
    }

    /// What one value of `vertical-align` asks of the box a word is aligned against — whose font the
    /// two script positions, `middle` and the two values that name the parent's content area are
    /// measured from — for a box whose own ascent and descent are `own`. `asking` is the box that was
    /// told the value, and that is whose `line-height` a `<percentage>` is a share of: §10.8.1's
    /// "Percentages: refer to the 'line-height' of the element itself" names the box the value was
    /// written on, this engine having collapsed a chain of boxes into the one box its fragment makes.
    /// The distance itself arrives whole, `calc` and all, and [`len_line`] folds it from that one box:
    /// its share of the line-height, its `em` of that box's own font, its pixels added to both — which
    /// is why a box told `vertical-align` *before* it was told a `line-height` or a `font-size` is
    /// still measured by what it ended up with.
    ///
    /// `middle` is the one value that needs the box's own metrics, because it asks for the *middle* of
    /// a box rather than for anywhere off its baseline: the midpoint sits half the box's height away
    /// from the baseline it was standing on, and the distance to travel is that much less the half
    /// x-height it is asked to sit at. A text box, whose ascent is normally the deeper half, is moved
    /// *down* by this value rather than up — which is not what the name suggests, and is what the
    /// section asks for.
    ///
    /// `text-top` and `text-bottom` need them for the same reason: the box that is lined up with the
    /// parent's content area — the font's own box, `CONTENT_ABOVE` of an em above its baseline and
    /// what is left of the em below — is the same box §10.8.1 says to align, whose height is the box's
    /// own `line-height` for a run of text and its margin box for anything else. Either value asks
    /// where the parent's font ends, which a box with more to it than that has to come down to reach.
    fn box_rise(
        &self,
        asked: VerticalAlign,
        against: usize,
        asking: usize,
        own: (f32, f32),
    ) -> f32 {
        match asked {
            VerticalAlign::Sub => -SUB_SHIFT * self.node(against).style.font.size,
            VerticalAlign::Super => SUPER_SHIFT * self.node(against).style.font.size,
            VerticalAlign::Length(len) => self.len_line(&len, asking),
            VerticalAlign::Middle => {
                (own.1 - own.0) / 2.0 + X_HEIGHT * self.node(against).style.font.size / 2.0
            }
            VerticalAlign::TextTop => CONTENT_ABOVE * self.node(against).style.font.size - own.0,
            VerticalAlign::TextBottom => {
                own.1 - (1.0 - CONTENT_ABOVE) * self.node(against).style.font.size
            }
            // `baseline` is where the breaker already puts a box. `top` and `bottom` ask for an edge
            // of the line rather than a distance off its baseline, and [`Edge::of`] takes them up
            // before this match; a table cell's reading of the three is elsewhere.
            _ => 0.0,
        }
    }

    /// The distance of a `vertical-align` — §CSS21 §10.8.1's `<length>` and `<percentage>` travel
    /// together as the one [`Length`] the page wrote, the percentage being "a percentage of the
    /// 'line-height' value" of the box the value stands on.
    ///
    /// [`Length::resolve`] reads a percentage against a containing block, which is right for used
    /// lengths and wrong here: the reference this property names is the box's own line box, and it is
    /// never indefinite the way a percentage height is — `normal` makes one too, the 1.2 em the text
    /// engine measures a run's own line box by. So the percent terms, alone or as the share of a
    /// `calc` sum, are taken of that figure before `resolve` is reached, exactly as [`len_v`] takes
    /// them of the containing block's height for the vertical used lengths; and what is left of the
    /// distance is measured by the box itself — an `em` of the font that box was given, `rem` of the
    /// root's, the viewport units of the viewport — which is the other half of why the distance is
    /// folded here rather than by the cascade: a declaration applied before the `font-size` written
    /// beside it would otherwise be measured by a font the box never ended up wearing.
    ///
    /// What arrives is only what the parser left standing, and the parser leaves the `em` of a sum
    /// whole: [`Length::Calc`] carries a pixel figure, an `em` and a share, so `calc(1em + 50%)` has
    /// its two relative terms taken off their own two figures here — the box's font and its line box —
    /// exactly as a plain `1em` and a plain `50%` would be. A `rem` is the term the cascade still
    /// folds, the root's font being settled before any descendant is styled.
    #[inline]
    fn len_line(&self, len: &Length, asking: usize) -> f32 {
        let st = &self.node(asking).style;
        // The two containing-block fields of the context go unread: every percent term is taken of
        // `line` in the match below before `resolve` is reached, and no other unit reads them.
        let line = st.font.line_box();
        let ctx = ResolveCtx {
            containing_w: 0.0,
            containing_h: None,
            font_size: st.font.size,
            root_font_size: self.root_font,
            viewport_w: self.viewport.w,
            viewport_h: self.viewport.h,
        };
        match *len {
            Length::Percent(p) => p * line,
            Length::Calc { px, em, percent } => px + em * ctx.font_size + percent * line,
            other => other.resolve(&ctx).unwrap_or(0.0),
        }
    }

    /// `<br>` is an inline element that generates no box of its own and forces a
    /// break instead.
    fn is_break(&self, id: usize) -> bool {
        let node = self.tree.node(id);
        let Some(&nid) = node.node.as_ref() else {
            return false;
        };
        match self.doc.tag_of(nid) {
            Some(tag) => self.doc.atom(tag) == "br",
            None => false,
        }
    }

    /// The text fragment box for a word. Its own single line box carries the
    /// baseline the painter needs for an underline or a decoration line.
    fn text_leaf(&self, atom: &Atom, rect: Rect, baseline: f32) -> LayoutBox {
        match atom {
            Atom::Word { owner, s, .. } => {
                let mut b = LayoutBox::new(BoxKind::Text, rect);
                let node = self.tree.node(*owner);
                b.node = node.node;
                b.style = Some(node.style.clone());
                b.text = Some(s.clone());
                b.padding = rect;
                b.border = rect;
                b.margin = rect;
                b.lines = vec![LineBox { rect, baseline }];
                b
            }
            _ => LayoutBox::new(BoxKind::Text, rect),
        }
    }

    /// Close the innermost open inline element, turning it into one fragment box
    /// whose rect is the union of its fragments on this line.
    fn close_frame(&self, open: &mut Vec<Frame>, out: &mut Vec<LayoutBox>) {
        let Some(frame) = open.pop() else { return };
        let rect = frame.rect.unwrap_or(Rect::ZERO);
        let node = self.tree.node(frame.id);
        let mut b = LayoutBox::new(BoxKind::Inline, rect);
        b.node = node.node;
        b.style = Some(node.style.clone());
        b.padding = rect;
        b.border = rect;
        b.margin = rect;
        b.children = frame.children;
        b.painted = b.children.iter().fold(rect, |a, c| a.union(&c.painted));
        match open.last_mut() {
            Some(parent) => {
                parent.absorb(rect);
                parent.children.push(b);
            }
            None => out.push(b),
        }
    }

    /// The shrink-to-fit size of an atomic inline box, measured before the line
    /// breaker decides whether it fits on the current line. The subtree is laid
    /// out once here and thrown away; the text-measurement cache and the fact
    /// that nothing else is memoised make the real pass afterwards cheap.
    fn measure_atomic(
        &mut self,
        text: &mut TextMeasurer,
        id: usize,
        avail_w: f32,
        pending: &mut Vec<Pending>,
    ) -> (f32, f32, Option<f32>) {
        let w = self.intrinsic_width(text, id, avail_w);
        let mut floats = Floats::default();
        let mark = pending.len();
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w,
            h: None,
        };
        let p = self.block_box(text, id, cb, UNSOLVED, 0.0, &mut floats, pending);
        // Out-of-flow descendants resolved inside the copy being thrown away
        // belong to the real pass, not to this measurement.
        pending.truncate(mark);
        (p.rect.w, p.rect.h, p.baseline)
    }

    /// Lay an atomic inline box into the line box the breaker picked for it:
    /// laid out as a block of its own at the measured width, then shifted so the
    /// border box sits where the breaker decided.
    fn place_atomic(
        &mut self,
        text: &mut TextMeasurer,
        id: usize,
        target: Rect,
        floats: &mut Floats,
        pending: &mut Vec<Pending>,
    ) -> LayoutBox {
        let cb = CB {
            x: target.x,
            y: target.y,
            w: target.w,
            h: None,
        };
        let mut p = self.block_box(text, id, cb, UNSOLVED, target.y, floats, pending);
        let (dx, dy) = (target.x - p.rect.x, target.y - p.rect.y);
        if dx != 0.0 || dy != 0.0 {
            translate(&mut p.node, dx, dy);
            p.rect = p.rect.translate(dx, dy);
            p.content = p.content.translate(dx, dy);
        }
        p.node
    }

    /// A float: shrink-to-fit in width, then pushed down this formatting
    /// context's float list until a band beside the earlier floats is wide
    /// enough for it.
    ///
    /// It is laid out as an atomic box — `block_box` already does §10.3.5, and a
    /// float establishes its own block formatting context so the *parent's*
    /// floats must not intrude into it. Its own floats go in a fresh list, which
    /// is then dropped: this is why a float's height has to include its floats,
    /// and why the list the caller passes in only ever sees this box.
    fn float_box(
        &mut self,
        text: &mut TextMeasurer,
        id: usize,
        cb: CB,
        y: f32,
        floats: &mut Floats,
        pending: &mut Vec<Pending>,
    ) -> Placed {
        let st = &self.tree.node(id).style;
        let m = self.margin_of(st, cb);
        // A float's `auto` margins resolve to 0, and `block_box` knows that from
        // `atomic`, so the width and the x it picks are already the ones we
        // want — the walk below only moves the box, never resizes it.
        let mut p = self.block_box(
            text,
            id,
            cb,
            UNSOLVED,
            y + m.top,
            &mut Floats::default(),
            pending,
        );
        let left = !matches!(st.float, CssFloat::Right | CssFloat::InlineEnd);
        let mut top = p.rect.y;
        // What the rest of the context has to keep off is this float's *margin*
        // box, so that is what the fit is measured against and what gets recorded.
        let (mw, mh) = (p.rect.w + m.left + m.right, p.rect.h + m.top + m.bottom);
        // The band the float claims is its margin box in *both* directions, so the
        // collision tests below use the margin box top and height as well: a
        // negative top margin lets a float tuck level with one already placed, and
        // a negative bottom margin lets the next one sit beside it instead of
        // beneath it.
        let hh = mh.max(0.0);
        let mut mb = top - m.top;
        let dx = loop {
            let l = floats.left_inset(cb.x, mb, hh);
            let r = floats.right_inset(cb.x + cb.w, mb, hh);
            let x = if left {
                cb.x + l + m.left
            } else {
                cb.x + cb.w - r - p.rect.w - m.right
            };
            if mw <= cb.w - l - r + 0.5 || x == p.rect.x {
                break x - p.rect.x;
            }
            let next = floats.place_y(mb, hh);
            if next <= mb + 0.5 {
                break x - p.rect.x;
            }
            top = next + m.top;
            mb = next;
        };
        let dy = top - p.rect.y;
        if dx != 0.0 || dy != 0.0 {
            translate(&mut p.node, dx, dy);
            p.rect = p.rect.translate(dx, dy);
            p.content = p.content.translate(dx, dy);
        }
        p.max_bottom = p.rect.bottom() + m.bottom;
        p.max_right = p.rect.right() + m.right;
        // Line boxes break around the margin, a float dropped below lands under it,
        // and `clear` descends below it — all three read the margin box (§9.5).
        let claimed = Rect::new(p.rect.x - m.left, p.rect.y - m.top, mw, mh);
        floats.push(
            if left {
                CssFloat::Left
            } else {
                CssFloat::Right
            },
            claimed,
        );
        p
    }

    /// An out-of-flow box: laid out at its resolved size against `anchor` (the
    /// padding box of the containing-block ancestor that claimed it) and
    /// independent of the cursor it was found next to.
    ///
    /// The offsets follow §10.3.7's one-sided reading — the edge that is given
    /// wins, `auto` falls back to the static position — which is what browsers
    /// do once the opposite edge is not also constrained. `left`+`right` (or
    /// `top`+`bottom`) both resolved with `width: auto` does stretch the box, and
    /// a `right`/`bottom` with no `left`/`top` anchors off the far edge. With both
    /// edges and a definite size given, `auto` margins take whatever space is left
    /// over, which is the only way to centre an absolutely positioned box.
    fn place_oof(
        &mut self,
        text: &mut TextMeasurer,
        id: usize,
        static_pt: Pt,
        anchor: Rect,
        pending: &mut Vec<Pending>,
    ) -> Placed {
        let st = &self.tree.node(id).style;
        // `fixed` skips the ancestor chain: its containing block is the viewport.
        let cb = if st.position == Position::Fixed {
            self.icb
        } else {
            CB {
                x: anchor.x,
                y: anchor.y,
                w: anchor.w,
                h: (anchor.h > 0.0).then_some(anchor.h),
            }
        };
        let ctx = self.ctx(st, cb);
        let (l, r) = (st.inset.left.resolve(&ctx), st.inset.right.resolve(&ctx));
        let (t, b) = (len_v(&st.inset.top, &ctx), len_v(&st.inset.bottom, &ctx));
        let m = self.margin_of(st, cb);
        // Both opposing insets resolved with the matching size `auto`: that size
        // falls out of the equation rather than out of the content, and `block_box`
        // is handed the figure so it does not charge the margins into it a second
        // time (§10.3.7, §10.6.5). Everything else — a definite size, or
        // shrink-to-fit — is settled inside `block_box`, which is also where
        // `min-width`/`max-width` get their say.
        let solved: Size = (
            if st.width.is_auto() && l.is_some() && r.is_some() {
                Some((cb.w - l.unwrap_or(0.0) - r.unwrap_or(0.0) - m.horizontal()).max(0.0))
            } else {
                None
            },
            if st.height.is_auto() && t.is_some() && b.is_some() {
                cb.h.map(|ch| (ch - t.unwrap_or(0.0) - b.unwrap_or(0.0) - m.vertical()).max(0.0))
            } else {
                None
            },
        );
        // Laid out at the origin against the real containing block — its own size is
        // not that box, and a percentage of itself would resolve in a circle — then
        // moved to its resolved position below. `block_box` settles this box's own
        // margins and resolves whatever its subtree leaves pending against its own
        // padding box, so nothing here has to care about nesting.
        let mut p = self.block_box(
            text,
            id,
            CB {
                x: 0.0,
                y: 0.0,
                w: cb.w,
                h: cb.h,
            },
            solved,
            0.0,
            &mut Floats::default(),
            pending,
        );
        // An `auto` margin out of flow absorbs what the insets and the size leave
        // over, which is how `inset: 0; margin: auto` centres a dialog (§10.3.7).
        // With only one inset there is nothing to divide up, and `auto` is 0 —
        // which is what `margin_of` already answered.
        let (auto_l, auto_r) = (st.margin.left.is_auto(), st.margin.right.is_auto());
        let (ml, mr) = match (l, r, auto_l || auto_r) {
            (Some(l), Some(r), true) => {
                let free = (cb.w - l - r - p.rect.w - m.horizontal()).max(0.0);
                match (auto_l, auto_r) {
                    (true, true) => (free / 2.0, free / 2.0),
                    (true, false) => (free, m.right),
                    _ => (m.left, free),
                }
            }
            _ => (m.left, m.right),
        };
        let (auto_t, auto_b) = (st.margin.top.is_auto(), st.margin.bottom.is_auto());
        let (mt, mb) = match (t, b, cb.h, auto_t || auto_b) {
            (Some(t), Some(b), Some(ch), true) => {
                let free = (ch - t - b - p.rect.h - m.vertical()).max(0.0);
                match (auto_t, auto_b) {
                    (true, true) => (free / 2.0, free / 2.0),
                    (true, false) => (free, m.bottom),
                    _ => (m.top, free),
                }
            }
            _ => (m.top, m.bottom),
        };
        let x = match (l, r) {
            (Some(l), _) => cb.x + l + ml,
            (None, Some(r)) => cb.x + cb.w - r - p.rect.w - mr,
            (None, None) => static_pt.x + m.left,
        };
        let y = match (t, b) {
            (Some(t), _) => cb.y + t + mt,
            (None, Some(b)) => cb.y + cb.h.unwrap_or(0.0) - b - p.rect.h - mb,
            (None, None) => static_pt.y + m.top,
        };
        let (dx, dy) = (x - p.rect.x, y - p.rect.y);
        if dx != 0.0 || dy != 0.0 {
            translate(&mut p.node, dx, dy);
            p.rect = p.rect.translate(dx, dy);
            p.content = p.content.translate(dx, dy);
            p.max_bottom += dy;
            p.max_right += dx;
        }
        p
    }

    /// Place the out-of-flow boxes an ancestor just became responsible for. They
    /// come last, which is also their paint order: out-of-flow boxes are painted
    /// after the in-flow content of the same stacking context.
    ///
    /// A box whose subtree leaves something pending (only possible for a box that
    /// is not itself a containing block) is queued and resolved against the same
    /// anchor rather than lost.
    fn resolve_pending(
        &mut self,
        text: &mut TextMeasurer,
        anchor: Rect,
        out: &mut Vec<Placed>,
        mine: &mut Vec<Pending>,
    ) -> (f32, f32) {
        let mut queue = std::mem::take(&mut *mine);
        let mut i = 0;
        let (mut max_bottom, mut max_right) = (f32::MIN, f32::MIN);
        while i < queue.len() {
            let (id, at) = (queue[i].id, queue[i].static_pt);
            i += 1;
            let mut more: Vec<Pending> = Vec::new();
            let p = self.place_oof(text, id, at, anchor, &mut more);
            // Out-of-flow boxes still paint, so they still extend the scrollable
            // overflow region of the box they are anchored to — up to the edge of
            // whichever one of them clips, which keeps its own overflow to itself.
            max_bottom = max_bottom.max(p.max_bottom);
            max_right = max_right.max(p.max_right);
            out.push(p);
            queue.append(&mut more);
        }
        (max_bottom, max_right)
    }

    /// Shrink-to-fit width: `min(max(preferred-minimum, available), preferred)`
    /// (§10.3.5), including this box's own padding and painted borders.
    ///
    /// `intrinsic_width` is what CSS calls it but not what it means here: nothing
    /// queries a box's intrinsic size from the *outside* (only `block_box` for its
    /// own `auto` width, `float_box` and `place_oof` through it, and the line
    /// breaker for one atomic inline), so it is a pass method rather than a free
    /// function, and it needs the text measurer to answer the question.
    fn intrinsic_width(&self, text: &mut TextMeasurer, id: usize, avail: f32) -> f32 {
        let (min_c, max_c) = self.content_widths(text, id, avail);
        let node = self.tree.node(id);
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: avail,
            h: None,
        };
        let deco = self.used_padding(id, &node.style, cb).horizontal()
            + self.used_borders(id, &node.style).horizontal();
        ((min_c + deco).max(avail)).min(max_c + deco).max(0.0)
    }

    /// The min-content and max-content widths of a box's *content* box, the pair
    /// shrink-to-fit and `min-content` are built from.
    ///
    /// For a block that is the widest of its children (a block's width does not
    /// depend on its siblings), and for an inline run the sum for max-content
    /// against the widest single atom for min-content — a line break can only
    /// happen between atoms, never inside one, unless `overflow-wrap: anywhere`
    /// or `word-break: break-all` says the word itself may be cut, which is what
    /// those two values do here that `break-word` does not. A replaced element answers with its
    /// picture's own width, or with nothing at all while the picture is still on the
    /// wire — there is no intrinsic size to know without the image itself.
    fn content_widths(&self, text: &mut TextMeasurer, id: usize, avail: f32) -> (f32, f32) {
        self.content_widths_inner(text, id, avail, false)
    }

    /// Measure content widths, optionally treating only the root item's own
    /// specified width as `auto`. Recursive child measurements use the ordinary
    /// answer, so a fixed-width descendant still contributes that width.
    fn content_widths_inner(
        &self,
        text: &mut TextMeasurer,
        id: usize,
        avail: f32,
        ignore_root_width: bool,
    ) -> (f32, f32) {
        let node = self.tree.node(id);
        let st = &node.style;
        if node.is_text() {
            let raw = node.text.as_ref().map(|s| s.as_str()).unwrap_or("");
            // §CSS-TEXT-4 §6.3: the soft hyphen is never ink, so neither width hears it — the
            // max-content width measures the word without it, and the min-content width weighs
            // the hyphenation opportunities the section says it considers below.
            let plain = hyphen::opportunities(raw, st.hyphens).0;
            // §CSS-TEXT-4 §8.1: the max-content width is the whole run on one line, and every word
            // gap of it carries the distance `word-spacing` asks for — counted the way the tokenizer
            // emits the gaps. The min-content width takes no share of them: a gap is what a line
            // breaks at, and a line broken there holds none.
            let full = text.measure(&plain, &st.font).w
                + st.font.word_gap() * word_gaps(raw, st.white_space) as f32;
            // `anywhere` is the value of `overflow-wrap` that reaches in here: a run it lets
            // be cut anywhere is only as wide as its widest character, so a box sized to its
            // content may be that narrow. `break-word` keeps the word whole for sizing, and text
            // that is not allowed to wrap offers no cut at all. `word-break` reaches in too —
            // §5.1 takes its effects into account when computing intrinsic sizes — and
            // `break-all`, and the deprecated `break-word` that acts as `anywhere`, put a break
            // opportunity between every two characters just as `anywhere` does.
            let anywhere = st.white_space.wraps()
                && (st.overflow_wrap == OverflowWrap::Anywhere
                    || matches!(st.word_break, WordBreak::BreakAll | WordBreak::BreakWord));
            // A run that is not allowed to break offers no cut at all — not between
            // words either — so its min-content width is its max-content width.
            let min = if st.text_wrap == TextWrap::Nowrap {
                full
            } else {
                text.min_content_width(raw, &st.font, anywhere, st.hyphens, st.word_break)
            };
            return (min.min(full), full);
        }
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: avail,
            h: None,
        };
        if !ignore_root_width {
            if let Some(w) = st.width.resolve(&self.ctx(st, cb)) {
                return (w, w);
            }
        }
        if node.replaced {
            // The picture is the intrinsic size, once it has arrived. Before that there
            // is nothing to know, and a box that guessed a size would move the page when
            // the image lands — so an image that has not come in is an empty box.
            //
            // The box's own bounds then clamp that size, because this is the width the
            // line breaker, a float and an out-of-flow box all shrink-to-fit with: a
            // picture's own width is what `max-width: 100%` — the rule that keeps an
            // image inside the column it was written in — has to overrule, and a box
            // measured past its bound would be placed past it and clamped only after.
            let w = self.picture(id).map_or(0.0, |p| p.width as f32);
            let extra =
                self.used_padding(id, st, cb).horizontal() + self.used_borders(id, st).horizontal();
            let ctx = self.ctx(st, cb);
            let border_box = st.box_sizing == frits_core::style::BoxSizing::BorderBox;
            let w = clamp(
                w,
                st.min_width
                    .resolve(&ctx)
                    .map(|v| bound(v, extra, border_box)),
                st.max_width
                    .resolve(&ctx)
                    .map(|v| bound(v, extra, border_box)),
            );
            let percentage = |length: &Length| match *length {
                Length::Percent(_) => true,
                Length::Calc { percent, .. } => percent != 0.0,
                _ => false,
            };
            // An indefinite percentage has no min-content contribution. Keep
            // the picture’s natural size as its max-content contribution so a
            // flex item can shrink to the containing block when the percentage
            // is resolved there.
            let min_w = if percentage(&st.width) || percentage(&st.max_width) {
                0.0
            } else {
                w
            };
            return (min_w, w);
        }
        let deco =
            self.used_padding(id, st, cb).horizontal() + self.used_borders(id, st).horizontal();
        // A table's content is a grid, not a stack, so the pair of widths it asks for
        // is the sum of its columns' (§17.5) rather than the widest of its children.
        // Answering here is what lets a table be measured from the outside — inside a
        // float, an atomic inline, or the cell of another table — by the one question
        // those all ask.
        if st.display == Display::Table {
            let (sx, _) = border_spacing(st);
            // The same grid the placing pass walks: which column a cell asks is settled by the
            // cells above it as much as by its own row, and a table measured for one grid and
            // laid out over another would come out two widths.
            let parts = self.table_parts(id);
            let slots = self.table_slots(&parts);
            let layer = self.table_cols(id, avail);
            let grid = self.table_grid(text, id, avail, &slots, &layer);
            // The gaps a table puts between its cells are part of the width it asks for as
            // much as the columns are: one between every pair and one along each outside
            // edge (§17.6.1), so three columns and a 6px gap want 24px more than the three
            // columns together.
            let gap = grid.gap_x(sx);
            return (
                (grid.min_width() + deco + gap).max(0.0),
                (grid.max_width() + deco + gap).max(0.0),
            );
        }
        if self.delegate_depth < MAX_DELEGATE_DEPTH
            && node.delegated
            && (node.style.display.is_grid()
                || !matches!(
                    node.style.flex_direction,
                    FlexDirection::Column | FlexDirection::ColumnReverse
                ))
        {
            // Row flex and grid children do not stack like ordinary block
            // content. Ask the delegate for their intrinsic contribution. A
            // column flex container already has the right cross-axis answer in
            // the ordinary walk, and delegating it would collapse its width to
            // the widest word instead of the available row width. The probe
            // owns any subgrid answers it writes, so the real walk is untouched.
            let mut probe = (*self).clone();
            probe.delegate_depth += 1;
            if let Some(widths) = probe.measure_delegated_content_widths(text, id, avail) {
                return widths;
            }
        }
        let (mut block_min, mut block_max) = (0.0f32, 0.0f32);
        let (mut inline_min, mut inline_max) = (0.0f32, 0.0f32);
        for i in 0..node.children.len() {
            let c = node.children[i];
            let cn = self.tree.node(c);
            if cn.out_of_flow {
                continue;
            }
            let cst = &cn.style;
            // Text and anonymous boxes borrow a style for metrics, but they do
            // not generate their parent's padding, border or margin. Only a
            // real element contributes its own frame to the child's width.
            let extra = if cn.node.is_some() && !cn.is_text() {
                self.used_padding(c, cst, cb).horizontal()
                    + self.used_borders(c, cst).horizontal()
                    + self.margin_of(cst, cb).horizontal()
            } else {
                0.0
            };
            let (cmin, cmax) = self.content_widths(text, c, avail);
            if cn.is_block_level() {
                block_min = block_min.max(cmin + extra);
                block_max = block_max.max(cmax + extra);
            } else {
                // Min-content is the widest atom (a word or atomic inline cannot
                // be broken); max-content is every atom on one unbroken line.
                inline_min = inline_min.max(cmin + extra);
                inline_max += cmax + extra;
            }
        }
        (
            (block_min.max(inline_min) + deco).max(0.0),
            (block_max.max(inline_max) + deco).max(0.0),
        )
    }
}

// ---------------------------------------------------------------------------
// tables
// ---------------------------------------------------------------------------
//
// A table is the one box in this file whose children are not a stack. CSS 2.1
// §17.4-17.5 lays it out in two passes — measure every column against every cell in
// it, then place the rows down the page and the cells of one row across it — and both
// passes are here, hanging off `block_box` rather than beside it: a table's own width
// comes out of the same column measure (`content_widths` answers for a table), so a
// table inside a float, an atomic inline or another table's cell asks the one question
// every shrink-to-fit box asks.
//
// The parts of a table do stack, even though their rows do not: the rows of a head go above the
// body's and the rows of a foot below them, in whichever order the page wrote the three (§9.2.4).
// That is the only difference between the three grouping displays, and the reason they are three
// displays rather than one.
//
// A table's columns are measured, and sometimes told: §HTML4.9.12.1 reads a table's `<colgroup>`
// and `<col>` elements before it reads a single row, and §17.5.2.2 lets a width written on one of
// them stand as its column's. That reading is [`table_cols`](Flow::table_cols), and it is the one
// place here that walks the element tree rather than the box tree: §17.2 says a column and a column
// group "are not rendered (exactly as if they had 'display: none'), but they are useful, because
// they may have attributes which induce a certain style for the columns they represent", so the one
// box tree here has nothing to read, and `span` — like `colspan` and `rowspan` — is a fact about
// where the grid is rather than about how anything is painted.
//
// What is left out is the stroke rather than the model: a border that won a line is drawn along the
// whole edge of the box that keeps it, so where two lines of unequal widths meet the wider one's
// pattern runs a little past the corner it belongs to. The widths, and so where every box stands, are
// right, and clipping a dash at a corner is a thing to look at rather than to assert a number about.
// Both §17.6 models are here — [`collapse_borders`](Flow::collapse_borders) settles a collapsing
// table's lines before its first box is measured, the six kinds of box the section names (table, row
// group, row, column, column group and cell) each offering what it was given to the lines it bounds,
// the columns among them being read off the elements by the pass that reads their widths, a column
// generating no box for a border to sit on (§17.2). The other two things this list used to carry are
// not gaps at all: `sub`, `super` and a length are §17.5.3 refusing those
// values to cells — "the cell is aligned at the baseline instead" — and the taller row a baseline
// cell cannot reach is what §17.5.3 asks of a row's MIN ("cell box heights and cell box alignment"),
// which a row pays whether it is grown by the pass that places it or by the one that measures a row
// ahead of being placed. A cell of `rowspan` reaching down over such a row is measured against the
// row as it will end up grown, the growth and the run it costs being settled in the same pass.
//
// Both of §17.5.2's column algorithms are here. Every table is laid out by §17.5.2.2's automatic
// one — the two-pass measure of the grid above, which is what the column layer feeds — unless it
// was told `table-layout: fixed` *and* a width, which together hand it to
// [`fixed_grid`](Flow::fixed_grid): the columns come out of the layer, the first row and an equal
// division of what neither reached, and no cell under the first row is even measured. Two of that
// algorithm's edges are read the way the rest of this engine reads the same shape: words that do
// not fit the width a cell was given overflow it rather than being clipped (§17.5.2.1 leaves that
// to `overflow`, which no cell clips by yet), and columns told more than the table's own width
// rides out of the table's box rather than widening it.
//
// Of the two spans a cell may cross, one is read more narrowly than a browser reads it: a cell
// reaching down stops at the last row of the row group it was written in, where §HTML4.9.12.1 stops
// it, rather than growing a row the page never wrote — and a row written straight into the table is
// the group of one it is, so nothing written there reaches into its neighbour. The columns a table
// has, by contrast, are the table's business whole: a `colspan` grows them however far it reaches.
//
// Two of these leave a mark on the page rather than only on the spec. A cell the page
// told a width narrower than its column fills the column, as §17.5.2.1 asks, but keeps
// the line breaks it worked out at the width it was told: the box, its background and
// the pointer reach the next column, the words stop short of it. And a `<caption>` is
// laid out as a block the width of the table above the rows, which is where §17.5.2 puts
// a `table-caption` box, but without `caption-side`, and no such display type reaches
// this engine from the parser: the caption arrives as an inline and is wrapped in a block
// like any stray word written between the tags.

/// The gap a table leaves between its cells, and between its cells and its own border:
/// §17.6.1's separated border model, the one a table keeps unless it was given §17.6.2's collapsing
/// one. The property is one
/// length or two (`border-spacing: 6px 2px`), which the cascade has already folded into
/// the pair — as the lengths the page wrote them in, to be weighed here.
///
/// Both are weighed by the table's own settled font — the size its borders and cells are drawn
/// at — because the cascade that applied the declaration had only a font half settled to go by,
/// and a page may write `font-size` after `border-spacing` as readily as before it. Both are also
/// read as no less than nothing: a negative gap would start a cell behind the one
/// before it, and one whose sign only the font can settle is no gap on a table small enough for
/// it. The initial value
/// is zero, so a `display: table` written onto a `<div>` is gapless until asked; an HTML
/// `<table>` gets its two pixels from the user-agent sheet.
fn border_spacing(st: &ComputedStyle) -> (f32, f32) {
    // §17.6.2: a collapsing table's `border-spacing` "is ignored (treated as '0')". Nothing else
    // here reads the model, so every table that did not ask for it keeps the gap the sheet gave it.
    if st.border_collapse == BorderCollapse::Collapse {
        return (0.0, 0.0);
    }
    (
        st.border_spacing_x.off_font(st.font.size).max(0.0),
        st.border_spacing_y.off_font(st.font.size).max(0.0),
    )
}

/// One line of a collapsing table — the line between two boxes of it, which §17.6.2.1 has those
/// boxes fight over — and what the winner of it looks like.
///
/// What the fight is settled with is kept rather than the answer alone: the winner's *style* both
/// decides a tie between two borders of one width and takes a `hidden` winner's line out of the
/// page whole, width and all (§17.5.5's clipping being the painter's business, and `hidden`
/// nothing to draw); its colour and style are what the two boxes either side of the line then
/// paint, neither of which is the border the losing box was written with.
#[derive(Clone, Copy, Debug)]
struct Collapsed {
    /// The width of the border that won, counted the way §17.6.2.1 counts it — a `none` or
    /// `hidden` border having offered nothing at all.
    width: f32,
    /// The winner's style.
    style: BorderStyle,
    /// The winner's colour.
    color: Color,
}

impl Default for Collapsed {
    fn default() -> Self {
        Self {
            width: 0.0,
            style: BorderStyle::None,
            color: Color::BLACK,
        }
    }
}

/// The four lines of one box of a collapsing table, in CSS order (top, right, bottom, left).
type Lines = [Collapsed; 4];

impl Collapsed {
    /// Offer this line to a border, the way §17.6.2.1 has the boxes of a collapsing table do:
    /// "'hidden' beats all other styles", then the wider border, then the style precedence below.
    ///
    /// A line the same border is offered twice — by the two ends of a `colspan`, say — keeps the
    /// width it was given, the comparison below being a strict one. That is what §17.6.2's fourth
    /// rule asks for among borders nothing separates: "the border with the smallest (x,y) position
    /// wins", and the table is walked from its top-left cell outwards, so whoever offered first is
    /// the top-most and left-most of them.
    fn offer(&mut self, style: BorderStyle, width: f32, color: Color) {
        let next = Self {
            width: offered_width(style, width),
            style,
            color,
        };
        let hidden = |c: &Self| c.style == BorderStyle::Hidden;
        let takes = if hidden(&next) != hidden(self) {
            hidden(&next)
        } else if next.width != self.width {
            next.width > self.width
        } else {
            border_rank(next.style) > border_rank(self.style)
        };
        if takes {
            *self = next;
        }
    }

    /// What each of the two boxes sharing this line keeps of it (§17.6.2.1's half-border model).
    #[inline]
    fn half(&self) -> f32 {
        self.width / 2.0
    }

    /// What this line leaves on the box on one side of it: half of the winner where another box of
    /// the table lies on the other side, the whole of it where nobody does and the line is the
    /// table's outer edge, which §17.6.2 gives to the box that stands there alone.
    #[inline]
    fn kept(&self, shared: bool) -> Self {
        if shared {
            Self {
                width: self.half(),
                ..*self
            }
        } else {
            *self
        }
    }
}

/// The border one edge of a line has settled, kept against the next stretch of the same edge: the
/// wider of the two, because a cell whose top line runs under two columns sees two lines, and the
/// room the box reserves for its edge has to hold the wider half of them.
#[inline]
fn wider(have: Collapsed, next: Collapsed) -> Collapsed {
    if next.width > have.width {
        next
    } else {
        have
    }
}

/// The four lines of a box that shares none of them — a table that stands on its own, every edge of
/// it its own to keep whole (§17.6.2.1).
fn own_lines(st: &ComputedStyle) -> Lines {
    let w = painted_borders(st);
    [
        Collapsed {
            width: w.top,
            style: st.border_styles[0],
            color: st.border_colors[0],
        },
        Collapsed {
            width: w.right,
            style: st.border_styles[1],
            color: st.border_colors[1],
        },
        Collapsed {
            width: w.bottom,
            style: st.border_styles[2],
            color: st.border_colors[2],
        },
        Collapsed {
            width: w.left,
            style: st.border_styles[3],
            color: st.border_colors[3],
        },
    ]
}

/// §17.6.2.1: "A border style of 'none' has a border-width of zero, and is given preference over
/// the usual zero pixel value of border-width" — and `hidden`, which the same paragraph puts above
/// every other style, offers nothing to a line either.
#[inline]
fn offered_width(style: BorderStyle, width: f32) -> f32 {
    match style {
        BorderStyle::None | BorderStyle::Hidden => 0.0,
        _ => width.max(0.0),
    }
}

/// Which of two borders of one width wins the line (§17.6.2.1: "a border with style 'double' wins
/// over 'solid', 'solid' over 'dashed', 'dashed' over 'dotted', and 'dotted' over 'none'").
///
/// The list stops at those five, which leaves the four styles §17.3 grew borders with ranked
/// against nothing but each other; they are put under `dotted`, in the order §17.3 lists them, so
/// that a `groove` and an `inset` of one width tie and the earlier of them takes the line like
/// any other tie.
#[inline]
fn border_rank(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::Hidden => 9,
        BorderStyle::Double => 8,
        BorderStyle::Solid => 7,
        BorderStyle::Dashed => 6,
        BorderStyle::Dotted => 5,
        BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Inset | BorderStyle::Outset => 4,
        BorderStyle::None => 0,
    }
}

/// The parts a table's children sort into, in the order the table lays them out.
///
/// A table's children are not its rows. The parser wraps the rows of every table in a
/// `<tbody>` no page wrote; the page may add a `<thead>` and a `<tfoot>` around them;
/// and a `<caption>`, or a word written in the wrong place, turns up among them. The
/// formatter walks these instead, which is all this engine knows of the difference
/// between the three row groups and the table itself.
///
/// The order is the layout's rather than the document's, the two being different things as soon as a
/// page writes its foot first: see [`stack_row_groups`](Flow::stack_row_groups).
#[derive(Clone)]
enum TablePart {
    /// A row group — `tbody`, `thead` or `tfoot` — and the rows it holds.
    Group { group: usize, rows: Vec<usize> },
    /// A `display: table-row` box written straight into the table.
    Row(usize),
    /// Anything else: a `<caption>`, or words written between the rows. It gets the
    /// whole width as a block of its own, which is where a browser puts a caption and
    /// roughly where nothing at all puts the rest.
    Block(usize),
}

impl TablePart {
    /// The rows this part holds, in the order it holds them — none at all for a caption or a
    /// run of words written between the rows.
    ///
    /// A row written straight into the table answers for itself, which makes it a group of one:
    /// that is how far a `rowspan` written in one reaches (§HTML4.9.12.1 stops a cell at the edge
    /// of the row group it was anchored in).
    fn rows(&self) -> &[usize] {
        match self {
            TablePart::Group { rows, .. } => rows,
            TablePart::Row(row) => std::slice::from_ref(row),
            TablePart::Block(_) => &[],
        }
    }
}

/// Where one cell sits in a table's grid, and how much of that grid it covers.
///
/// The grid is the table model's rather than the box tree's: a cell takes the first slot of its row
/// that no cell above has claimed, and covers as many slots across and down as its `colspan` and
/// `rowspan` say (§HTML4.9.12.1). Two passes have to answer the same question — the one that
/// measures the columns and the one that lays the cells down — and a grid worked out twice is a
/// grid a cell can fall out of, so it is worked out once, by [`table_slots`](Flow::table_slots),
/// and the answer carried to both.
#[derive(Clone, Copy, Debug)]
struct Slot {
    /// The cell this slot belongs to — the cell anchored here, there being one anchor per cell.
    cell: usize,
    /// The first column it covers.
    col: usize,
    /// How many columns it covers: its `colspan`, never less than one.
    w: usize,
    /// How many rows it covers: its `rowspan` counted out, never less than one and never past the
    /// last row of the group the cell was written in.
    h: usize,
}

impl Slot {
    /// Whether this cell stays in the row it was written in. Everything the row pass does to a
    /// cell that reaches below its row it has to do differently: such a cell is as tall as
    /// several rows, and the row under it is not its own to fill.
    fn stays(&self) -> bool {
        self.h == 1
    }
}

/// One row of a table, with the cells the grid put in it.
///
/// The row and its slots travel together: the pass that measures the columns needs only the cells,
/// but the one that lays the row down also has the row box to wrap them in, and a slot list that
/// had lost which row it came from could not do that.
#[derive(Debug)]
struct RowSlots {
    /// The `table-row` box these cells were written in.
    row: usize,
    /// The cells anchored in the row, in the order the grid puts them across it.
    slots: Vec<Slot>,
}

/// What a table's columns ask for, before the table's own width has been settled.
///
/// A row's cells do not decide their own widths: every cell of a column wants a share
/// of the same column, so the widest measure in the column wins, and that measure has
/// to be taken over every row before the first cell is placed. It is the one thing a
/// stack of blocks cannot do, and the whole reason a table needs a pass of its own.
struct TableGrid {
    /// The narrowest each column may come out at: the widest min-content box in it.
    min: Vec<f32>,
    /// The widest each column wants: the widest max-content box in it. Both are the *cell's
    /// box* rather than the words inside it ([`box_widths`]), since the column has to hold the
    /// cell's padding and border along with its content.
    max: Vec<f32>,
    /// Whether the page told a cell of this column how wide to be. Such a column has
    /// already said all it has to say about its width, so the room a wider table has to
    /// spare goes to the columns that were left to their content.
    told: Vec<bool>,
    /// The columns §17.5.5 has collapsed. They are measured exactly as the others are and
    /// given back afterwards ([`collapse_columns`](Self::collapse_columns)), so a column
    /// whose words reached over a neighbour still leaves that neighbour as wide as those
    /// words asked.
    collapsed: Vec<bool>,
    /// The cells that cross more than one column, held aside until every column has heard
    /// what the cells written in it had to say ([`Span`](Span)).
    spans: Vec<Span>,
    /// The narrowest and widest of the parts of the table that are not rows — a
    /// caption, words written between the rows — which stretch across every column
    /// and so set a floor and a ceiling of their own on the table's width.
    stray_min: f32,
    stray_max: f32,
}

/// What one cell that crosses columns asks of them.
///
/// A cell of two columns is not measured against either of them on its own: its words need the two
/// columns *and* the gap CSS leaves between them (§17.6.1), so what it asks for is a constraint on a
/// run of columns rather than on a column. It is therefore set aside while the cells written in
/// single columns have their say, which is also the order §17.5.2.1's own column algorithm works
/// in: a column is widened for a spanning cell only when the columns it crosses are not already
/// enough between them.
struct Span {
    /// The first of the columns the cell crosses.
    col: usize,
    /// How many columns it crosses — its `colspan`, clamped as §HTML4.9.11 asks when the box was
    /// built, and always more than one here, a cell of one column having said its piece directly.
    len: usize,
    /// The narrowest and widest box the cell needs, its own padding and border included: the width
    /// of the *cell*, which is what the run of columns plus the gaps across it has to reach.
    min: f32,
    max: f32,
}

/// The two vertical lines a column or a column group bounds, and what the element was told to draw
/// on each of them (§17.6.2.1).
///
/// A column box has no top and bottom edge for a border to lie along: it reaches from the table's
/// first row to its last, so the horizontal lines of the grid are the rows' and the cells' and never
/// one it bounds. What is left — its left and right edges — is therefore the whole of what
/// §17.6.2.1 has a `<col>` offer, and it is offered to every row's stretch of those two lines at
/// once.
#[derive(Clone, Copy, Default)]
struct ColEdges {
    left: Collapsed,
    right: Collapsed,
}

/// What a table's `<colgroup>` and `<col>` elements say about its columns — §HTML4.9.12.1's column
/// layer, which the HTML algorithm reads before it reads a single row.
///
/// The layer is the reason a table can have a column nothing was ever written in: `<col>` elements
/// grow the table's width in columns, and only then do rows grow it further. It is also where a
/// column gets told how wide to be, §17.3's "the 'width' property gives the minimum width for the
/// column" being the one property §17.3 lets a column's width be told by; §17.6.2 gives a column
/// borders as well, and they come to the same place for want of a box to carry them.
///
/// Nothing of it comes from the box tree, since a column generates no box (§17.2); it is read off
/// the elements, as [`col_span`](crate::tree::col_span_of) is.
#[derive(Default)]
struct ColLayer {
    /// One entry per column the layer declares, in the order it declares them: the width the
    /// `<col>` standing in that column was told, or `None` for a column left to its cells. A
    /// `<col span=3>` stands for three of these, all told the same width, HTML's column being the
    /// width of the `<col>` rather than a share of it.
    widths: Vec<Option<f32>>,
    /// Whether §17.5.5 has collapsed each of those columns — one entry beside every width, so a
    /// column never has a visibility that belongs to another. A `<colgroup>` that declares its
    /// columns through its own `span` speaks for all of them at once; one that holds `<col>`
    /// elements says nothing about them, `visibility` being inherited and each column therefore
    /// having its own say.
    collapsed: Vec<bool>,
    /// The border every column of the layer was told, one entry beside every width: the two lines
    /// the `<col>` standing in that column bounds. A `<col span=3>` stands for three columns, and
    /// each of them is bounded by the same borders the element was given.
    borders: Vec<ColEdges>,
    /// Every `<colgroup>` and the two lines the run of columns it spans is bounded by: its first
    /// column, how many it holds, and the left and right border its own box was told. A group's
    /// borders lie at the ends of its run and on no line inside it, which is what keeps them off the
    /// per-column list above — the same difference a row group's borders have from a row's.
    group_borders: Vec<(usize, usize, ColEdges)>,
    /// Every `<colgroup>` that was told a width: the columns it spans (as HTML works out — its
    /// `<col>` children, or its own `span`) and the width it was told, which is a floor under the
    /// run of them rather than under any one of them (§17.5.2.2).
    groups: Vec<(usize, usize, f32)>,
}

impl ColLayer {
    /// Declare every column up to `end` — what each was told to be, whether §17.5.5 has collapsed
    /// it, and the borders it was given. All three lists are grown here and nowhere else, which is
    /// what keeps a column from coming out with the width of one column, the visibility of the next
    /// and the border of the one after that.
    fn declare(&mut self, end: usize, width: Option<f32>, collapsed: bool, borders: ColEdges) {
        self.widths.resize(end, width);
        self.collapsed.resize(end, collapsed);
        self.borders.resize(end, borders);
    }
}

impl TableGrid {
    /// §17.5's minimum table width: every column at its narrowest at once.
    fn min_width(&self) -> f32 {
        self.min.iter().sum::<f32>().max(self.stray_min)
    }

    /// §17.5's preferred table width: every column as wide as it asked for.
    fn max_width(&self) -> f32 {
        self.max.iter().sum::<f32>().max(self.stray_max)
    }

    /// The width the gaps of the separated border model take up: one between every pair of
    /// columns and one along each outside edge of the table (§17.6.1), so a table is `h`
    /// wider per column than one that only counted the spaces between them. A table with
    /// no columns has no cells to part, and takes no gap at all.
    ///
    /// A column §17.5.5 has collapsed is not down the page to be parted from anything, so it
    /// counts for none of them — the same reading that gives a hidden row no gap at its ends
    /// ([`part_is_collapsed`](Flow::part_is_collapsed)). A table whose every column is collapsed
    /// therefore takes no horizontal gap either, being a table with nothing in it to part.
    fn gap_x(&self, h: f32) -> f32 {
        let laid = self.laid().filter(|l| *l).count();
        if laid == 0 {
            0.0
        } else {
            (laid as f32 + 1.0) * h
        }
    }

    /// For every column of the grid, whether it is still laid down: everything §17.5.5 has not
    /// collapsed ([`collapsed`](Self::collapsed)), in the grid's own order.
    fn laid(&self) -> impl Iterator<Item = bool> + '_ {
        self.collapsed.iter().map(|hid| !*hid)
    }

    /// §17.5.5: "the space normally taken up by the ... column" — and only that — "to be made
    /// available for other content".
    ///
    /// This is the last word on a column, run once every column has heard what its cells, the
    /// spans across them, and the column layer had to say. Measure a column out of the grid first
    /// and the columns its words reached over come out narrower than they were asked to be, which
    /// is the re-layout of "the potential change in column constraints" the section goes on to
    /// argue against; measure it last and the column gives up its own room and nothing else's.
    ///
    /// What giving it up means is that the column asks for nothing — `min_width` and `max_width`
    /// stop counting it, `gap_x` stops parting it, and `distribute` stops growing it — so the table
    /// is narrower by the column and its gap wherever the width is worked out, and the room goes to
    /// whatever stands beside the table rather than to its other columns. A table told how wide to
    /// be is the one exception: the width was promised and the columns left standing are what it
    /// has to divide.
    fn collapse_columns(&mut self) {
        for (i, hid) in self.collapsed.iter().enumerate() {
            if !*hid {
                continue;
            }
            self.min[i] = 0.0;
            self.max[i] = 0.0;
        }
    }

    /// Grow the grid to `n` columns, each new one starting at the width the column layer told it
    /// and at nothing at all where the layer said nothing.
    ///
    /// The layer knows only the columns it declares, so a row that reaches past it — more cells
    /// than the page wrote `<col>` elements for — adds columns as empty as any column is before its
    /// cells have had their say.
    fn grow_to(&mut self, n: usize, layer: &ColLayer) {
        while self.min.len() < n {
            let at = self.min.len();
            let told = layer.widths.get(at).copied().flatten();
            self.min.push(told.unwrap_or(0.0));
            self.max.push(told.unwrap_or(0.0));
            // A column that was told a width has said all it has to say about its width, which is
            // what `told` means: the room a wider table has to spare then goes to the columns left
            // to their content, as a told cell's does. §17.3 calls a column's `width` its
            // *minimum* and §17.5.2.2 raises its ceiling to that figure along with its floor; what
            // neither asks is that the column grow with the table, which is the reading a browser
            // works to as well.
            self.told.push(told.is_some());
            // A column the layer declared collapsed is one the table has whatever its cells say
            // about its width, and nothing else — see [`collapse_columns`](Self::collapse_columns).
            self.collapsed
                .push(layer.collapsed.get(at).copied().unwrap_or(false));
        }
    }

    /// §17.5.2.1: give the columns a spanning cell crosses room enough between them for it.
    ///
    /// A cell of two columns is not measured against either one, so every column can be as wide as
    /// each cell written in it asked and the cell that crosses them both still has no room for its
    /// words. What each crossed column then gets is an equal share of what the run lacks — the
    /// spread §17.5.2.1's own column algorithm asks a user agent to make, and the one a browser
    /// makes with it — the gap between the columns counting towards the room they already have,
    /// since the cell's box reaches across it. A span narrower than the room the columns ask for
    /// between them claims nothing and moves nothing.
    ///
    /// A span's floor is written into a column's ceiling along with its floor. A column may not come
    /// out narrower than its floor whatever else happens, so a ceiling left under the new floor
    /// would be a ceiling `distribute` cannot reach, and its reading of "every column has what it
    /// asked for" would start short.
    ///
    /// The spans are settled in order of how many columns they cross, so a cell of three sees the
    /// room a cell of two already asked for rather than dividing it out again.
    fn widen_spans(&mut self, gap: f32) {
        let mut spans = std::mem::take(&mut self.spans);
        spans.sort_by_key(|s| s.len);
        for s in spans.iter() {
            let Some(end) = s.col.checked_add(s.len) else {
                continue;
            };
            // The grid grew for every cell of every row, so a span always finds its columns here;
            // a grid that does not have them is a grid this pass should not move.
            if end > self.min.len() {
                continue;
            }
            let crossed = gap * (s.len as f32 - 1.0) + self.min[s.col..end].iter().sum::<f32>();
            if s.min > crossed {
                let share = (s.min - crossed) / s.len as f32;
                for w in &mut self.min[s.col..end] {
                    *w += share;
                }
                for w in &mut self.max[s.col..end] {
                    *w += share;
                }
            }
            let crossed = gap * (s.len as f32 - 1.0) + self.max[s.col..end].iter().sum::<f32>();
            if s.max > crossed {
                let share = (s.max - crossed) / s.len as f32;
                for w in &mut self.max[s.col..end] {
                    *w += share;
                }
            }
        }
    }

    /// §17.5.2.2's last rule: a column group told a width is a floor under the *sum* of the columns
    /// it spans, the shortage being spread between them as evenly as a spanning cell's is
    /// ([`widen_spans`]).
    ///
    /// Unlike a spanning cell's claim, a group's is on its columns alone: the spec asks that they
    /// "together ... are at least as wide as the column group's width", the gaps of §17.6.1 being
    /// the table's rather than the group's. A group whose columns already fill it claims nothing,
    /// and one that reaches past the columns the grid has is left alone — which the layer cannot
    /// ask for, since it is what sized those columns, so the guard is only for a grid that did not
    /// grow as far as it was told to.
    ///
    /// Only the floors are raised, a group's width being what §17.5.2.2 asks of a group rather than
    /// the width any one column was told; the ceilings come up with them for the reason
    /// [`widen_spans`](Self::widen_spans) gives, that a floor has to be one `distribute` can reach.
    fn widen_groups(&mut self, groups: &[(usize, usize, f32)]) {
        for &(start, len, w) in groups.iter() {
            let Some(end) = start.checked_add(len) else {
                continue;
            };
            if len == 0 || end > self.min.len() {
                continue;
            }
            let crossed = self.min[start..end].iter().sum::<f32>();
            if w > crossed {
                let share = (w - crossed) / len as f32;
                for x in &mut self.min[start..end] {
                    *x += share;
                }
                for x in &mut self.max[start..end] {
                    *x += share;
                }
            }
        }
    }

    /// The width each column comes out at, for a table whose content box is `target`
    /// wide.
    ///
    /// A column never goes below its min-content: a word is not cut to fit a column,
    /// and a table with no room for its own words overflows the block it was written in
    /// rather than crushing them. Above that floor the room is divided up — a column
    /// gets more in proportion to how much more than its floor it asked for, which is
    /// what keeps a narrow column narrow and leaves a column the page gave a `width` at
    /// the width it was given — and once every column has what it wanted, what is left
    /// of the width goes to the columns that were left to their content, which is how one
    /// `width: 60px` cell and one free cell come out 62 and the rest in a table told to be
    /// 400 wide: the free column takes what the told column, the cells' own padding and the
    /// gaps of §17.6.1 leave, and the told column keeps the 60 it was promised plus the pixel
    /// of padding on each side of it.
    fn distribute(&self, target: f32) -> Vec<f32> {
        let n = self.min.len();
        if n == 0 {
            return Vec::new();
        }
        let (mut sum_min, mut sum_max) = (0.0f32, 0.0f32);
        for w in &self.min {
            sum_min += w;
        }
        for w in &self.max {
            sum_max += w;
        }
        if target <= sum_min {
            return self.min.clone();
        }
        if target >= sum_max {
            let mut out = self.max.clone();
            // A column §17.5.5 has collapsed is not among those the spare room is divided
            // between: it asked for nothing and nothing is what it keeps, whatever a wider table
            // has to spare — and nothing is what the pass that lays the columns down is handed,
            // which takes these widths as they come. The count of columns left standing is the
            // same one `gap_x` parts by, so a table whose every column is collapsed has no column
            // to give the room to and hands none of it out.
            let standing: Vec<bool> = self.laid().collect();
            let left = standing.iter().filter(|stands| **stands).count();
            if left == 0 {
                return out;
            }
            let free = self
                .told
                .iter()
                .zip(standing.iter())
                .filter(|(told, stands)| !**told && **stands)
                .count();
            // Every column left standing being told how wide to be: none of them asked for more
            // than they were told, so the rest of the width is spread over them all.
            let share = (target - sum_max) / if free > 0 { free as f32 } else { left as f32 };
            for ((w, told), stands) in out.iter_mut().zip(self.told.iter()).zip(standing.iter()) {
                if *stands && (free == 0 || !told) {
                    *w += share;
                }
            }
            return out;
        }
        // Between the two: the slack is divided by how much more than its floor each
        // column asked for. A column the page gave a `width` asked for nothing beyond
        // it — its floor and its ceiling are the same figure — so none of the slack is
        // its business.
        let (slack, wanted) = (target - sum_min, (sum_max - sum_min).max(f32::EPSILON));
        self.min
            .iter()
            .zip(self.max.iter())
            .map(|(mn, mx)| mn + slack * (mx - mn) / wanted)
            .collect()
    }
}

/// Where a table's columns came out, for the pass that places its rows.
///
/// The measuring pass has settled both how wide each column is and how far apart the
/// columns and the rows sit, so a row is only told: one entry per column, and the gap its
/// siblings are parted by.
#[derive(Clone, Copy)]
struct TablePlace<'a> {
    /// For each column: where its cells start, and how wide they are.
    columns: &'a [(f32, f32)],
    /// Which of those columns §17.5.5 has collapsed. They are in `columns` as the grid counted
    /// them, at no width, so a cell that reaches across one needs to be told which of the columns
    /// it stands on are not down the page to be parted from their neighbours.
    collapsed: &'a [bool],
    /// The gap between one column of the table and the next (§17.6.1). A cell that crosses columns
    /// is laid out over the gaps between them as well as over the columns, so a row needs the figure
    /// to work out how wide the run it hands a cell is.
    h: f32,
    /// The gap between one row of the table and the next (§17.6.1).
    v: f32,
}

impl TablePlace<'_> {
    /// Whether this column is one §17.5.5 has collapsed — a column the grid has nothing to say
    /// about being one that stands.
    fn is_collapsed(&self, col: usize) -> bool {
        self.collapsed.get(col).copied().unwrap_or(false)
    }
}

/// What one row of a table has been settled to before a single cell of it is placed.
///
/// A row's height is what its tallest cell asks for, and a cell cannot be measured until the
/// columns are settled — which is why the rows used to be measured as they were placed, one after
/// another down the page. A cell that reaches down over more than one row asks the question the
/// other way: what it needs is spread over rows that have not been laid out yet, and by the time
/// the last of them is placed there is no way back up to the first. Their heights are therefore
/// settled together, above the row pass, and handed down as what each row must reach.
struct RowTally {
    /// The height the row must reach whatever its own cells come out at. Nothing for a row that
    /// no cell reaches through, which is how the ordinary case keeps the single pass it had.
    height: f32,
    /// For each slot of the row in turn: the height of the run of rows a cell anchored here
    /// covers, this row's own height for one that stays. Empty when no cell reaches down, the row
    /// then having no run to be told about.
    runs: Vec<f32>,
    /// Whether `height` already carries the room §17.5.3 asks a row to grow by so that one of the
    /// cells riding its baseline can reach it. True of every row this pass measured — a row under a
    /// cell reaching down has to be grown for its baseline before the runs are summed, or the box
    /// written across that row stops short of the bottom it grew to — and of none of the rows the
    /// pass handed straight back, which [`place_row`](Flow::place_row) measures and grows for itself.
    grown: bool,
}

impl Default for RowTally {
    /// A row nothing has been settled for: as tall as its own cells make it, and no cell of it
    /// reaches anywhere but here.
    fn default() -> Self {
        Self {
            height: 0.0,
            runs: Vec::new(),
            grown: false,
        }
    }
}

/// Where a cell standing on `col` and crossing `span` columns starts, and how wide the run of
/// columns and the gaps across it is (§17.6.1).
///
/// The measuring pass and the placing pass both need this figure and have to agree on it: measured
/// against one column, a cell of two breaks its lines as though it had been given half the room it
/// paints in. A cell past the last column the grid has takes no width at all, where a browser would
/// have found a column for it — the grid measured a column for every cell of every row, so none
/// should need one.
///
/// A column §17.5.5 has collapsed is in the run as it was written and not in the room it takes: it
/// lends a cell neither its width (which the grid gave back: [`collapse_columns`]) nor one of the
/// gaps, which is how "contents of spanned rows and columns that intersect the collapsed column or
/// row are clipped" reaches a cell across the table — the box is cut to the columns that are laid
/// down rather than to the columns it was written across. [`run_space`] is the same figure facing
/// down the page.
fn run_of(place: &TablePlace, col: usize, span: usize, fallback_x: f32) -> (f32, f32) {
    match place.columns.get(col) {
        Some((x, w)) => {
            let end = col.saturating_add(span).min(place.columns.len());
            // One gap between each pair of the columns that are actually down, the collapsed ones
            // taking no part and no room beside them.
            let parted = (col..end)
                .filter(|c| !place.is_collapsed(*c))
                .count()
                .saturating_sub(1);
            (
                *x,
                w + place
                    .columns
                    .get(col + 1..end)
                    .map(|run| run.iter().map(|(_, w)| w).sum::<f32>())
                    .unwrap_or(0.0)
                    + place.h * parted as f32,
            )
        }
        None => (fallback_x, 0.0),
    }
}

/// The space a run of `span` rows takes down the page, a cell anchored at `row` having to fill it:
/// each row's height with the decoration of the tallest cell standing in it, and the gap §17.6.1
/// leaves between one row and the next — the figure [`run_of`] gives for the columns a cell crosses,
/// turned to face down the page.
///
/// A row's *box* and not its content, because that is what the group stacks: the row hands its
/// content height out to its cells and each regains its own padding and border on top of it, so a
/// run summed in content leaves every padded cell's decoration out and a reaching cell stops a
/// little short of the last row it covers.
///
/// And the box of each row as that row will *end up*: a row grown for the baseline one of its cells
/// rides (§17.5.3) is grown before a run is summed, a cell written across a row it has no words in
/// having to fill to the bottom that row ends at rather than the one its own cells first made it.
///
/// `hidden` marks the rows §17.5.5 has collapsed, and they are in the run as it was written and not
/// in the room it takes: a row that is laid down nowhere lends a cell neither its height nor a gap,
/// which is how "the contents of spanned rows ... that intersect the collapsed row are clipped"
/// reaches a cell — the box is cut to the rows that are stacked rather than to the rows it was
/// written across.
fn run_space(
    height: &[f32],
    deco: &[f32],
    gap: f32,
    hidden: &[bool],
    row: usize,
    span: usize,
) -> f32 {
    let rows = height.len().min(row.saturating_add(span));
    if rows <= row {
        return 0.0;
    }
    let (mut space, mut stacked) = (0.0, 0usize);
    for r in row..rows {
        if hidden[r] {
            continue;
        }
        if stacked > 0 {
            space += gap;
        }
        stacked += 1;
        space += height[r] + deco[r];
    }
    space
}

impl Flow<'_> {
    /// True for the box a `display: table` generates — the one box here whose children
    /// are laid out by columns rather than stacked.
    fn is_table(&self, id: usize) -> bool {
        let n = self.tree.node(id);
        !n.is_text() && n.style.display == Display::Table
    }

    /// True for a `display: table-row` box. A text box borrows the style of the element
    /// it was written in, which is how a text node inside a row could answer
    /// `table-row` without being one.
    fn is_row(&self, id: usize) -> bool {
        let n = self.tree.node(id);
        !n.is_text() && !n.out_of_flow && n.style.display == Display::TableRow
    }

    /// True for a cell — including the anonymous one the box tree invents around words
    /// written between the cells, which is a cell in every way this asks about (see
    /// `BoxTree::wrap_cells`).
    fn is_cell(&self, id: usize) -> bool {
        let n = self.tree.node(id);
        !n.is_text() && !n.out_of_flow && n.style.display == Display::TableCell
    }

    /// True for a row or a row group §17.5.5 takes out of the display.
    ///
    /// `collapse` is the one value of `visibility` a table has to read for itself. Every other
    /// value, and this value on anything the section does not name, is a painting question that
    /// [`frits-paint`] already answers: the section's list is "row, row group, column, and column
    /// group elements", a cell being notable for its absence from it, so `collapse` written on a
    /// cell, a table or a `<div>` hides its words and costs it no room — which is what `hidden`
    /// already does and what the painter does with any style that is not `visible`.
    ///
    /// What is left for layout is the row's room: the value "causes the entire row or column to be
    /// removed from the display, and the space normally taken up by the row or column to be made
    /// available for other content". Only its own room, and only out of the display — the next
    /// method says what the section refuses to take away along with it.
    fn is_collapsed_row(&self, id: usize) -> bool {
        let n = self.tree.node(id);
        matches!(
            n.style.display,
            Display::TableRow
                | Display::TableRowGroup
                | Display::TableHeaderGroup
                | Display::TableFooterGroup
        ) && n.style.visibility == Visibility::Collapse
    }

    /// Whether this part of a table asks for nothing down the page: every row it holds has been
    /// collapsed, there being at least one of them to collapse ([`is_collapsed_row`]).
    ///
    /// The row group is written into the section's list beside the row, and asks for the same
    /// thing: a `<tbody>` is no more than the rows it holds, so hiding all of them is hiding it.
    /// A group that holds no row at all is not one of them — a `<tbody></tbody>` was written
    /// empty rather than hidden, and keeps the part of the table's box it always kept.
    ///
    /// The grid is not asked. §17.5.5 is deliberate that "the suppression of the row or column,
    /// however, does not otherwise affect the layout of the table", and says why: the value exists
    /// so that rows can be removed "without forcing a re-layout of the table in order to account
    /// for the potential change in column constraints". A collapsed row is therefore measured as
    /// though it stood, its cells telling the columns what they always told them and its `rowspan`
    /// holding the columns it always held; the rows under it stay in the columns the grid gave
    /// them. Only the height it took and the gap §17.6.1 left around it are given back.
    ///
    /// What the section asks for besides is clipping — "contents of spanned rows and columns that
    /// intersect the collapsed column or row are clipped" — and a cell that reaches down through a
    /// row that is no longer there is cut to the rows that are still stacked: [`run_space`] lends it
    /// neither the height of a collapsed row nor the gap that would have stood under it, so its
    /// background and border stop with the last row laid down rather than reaching over the next one
    /// written beneath it. A cell whose words no longer fit the room that leaves it overflows as a
    /// cell too tall for the rows it stands in already does (§17.5.2.1's overflow is read the same
    /// way). The columns half of the section is worked the same way: a collapsed `<col>` is a
    /// column that gives up its own room and no part of the room its words helped the columns beside
    /// it ask for, which is what [`collapse_columns`](TableGrid::collapse_columns) is for.
    fn part_is_collapsed(&self, part: &TablePart) -> bool {
        let rows = part.rows();
        !rows.is_empty() && rows.iter().all(|r| self.is_collapsed_row(*r))
    }

    /// The rows of a table and the groups they were written in, plus the parts of the
    /// table that are not rows, in the order the table lays them out.
    ///
    /// One list, walked by both the measure and the placement — and by the grid before either. The
    /// order in it is the order the rows are stacked in, so a table whose groups were measured in
    /// one order and placed in another cannot happen: which rows a reaching cell covers is decided
    /// once, here ([`stack_row_groups`](Self::stack_row_groups)).
    fn table_parts(&self, id: usize) -> Vec<TablePart> {
        let mut parts: Vec<TablePart> = Vec::new();
        for kid in self.tree.node(id).children.iter().copied() {
            let n = self.tree.node(kid);
            if n.out_of_flow || n.is_text() {
                continue;
            }
            match n.style.display {
                Display::TableRowGroup | Display::TableHeaderGroup | Display::TableFooterGroup => {
                    let rows = n
                        .children
                        .iter()
                        .copied()
                        .filter(|r| self.is_row(*r))
                        .collect();
                    parts.push(TablePart::Group { group: kid, rows });
                }
                Display::TableRow => parts.push(TablePart::Row(kid)),
                _ => parts.push(TablePart::Block(kid)),
            }
        }
        self.stack_row_groups(parts)
    }

    /// Which end of the table each part is laid out at: the head at the top (`0`), the body in the
    /// middle (`1`), the foot at the bottom (`2`).
    ///
    /// `None` is a part that carries no rows — a caption, or a run of words written between them. It
    /// has no end to be sent to and keeps the place the page gave it, so nothing about a caption
    /// moves when a foot does.
    ///
    /// A table has one head and one foot, and §17.2 says which of several is that one: "If a table
    /// contains multiple elements with 'display: table-header-group', only the first is rendered as a
    /// header; the others are treated as if they had 'display: table-row-group'". The section's own
    /// words about a second foot are the same — "only the first is rendered as a footer" — and are
    /// read as written: the foot is the first `table-footer-group` of the table rather than its last,
    /// and any foot after it is an ordinary group of rows standing where the page put it. Which part
    /// of a table is the first of its kind is a question about the table and not about a part, which
    /// is why this walks the list and answers for all of it at once.
    fn part_ends(&self, parts: &[TablePart]) -> Vec<Option<u8>> {
        let mut ends = Vec::with_capacity(parts.len());
        let (mut head, mut foot) = (false, false);
        for part in parts {
            ends.push(match part {
                TablePart::Group { group, .. } => {
                    Some(match self.tree.node(*group).style.display {
                        Display::TableHeaderGroup if !head => {
                            head = true;
                            0
                        }
                        Display::TableFooterGroup if !foot => {
                            foot = true;
                            2
                        }
                        _ => 1,
                    })
                }
                // A row written straight into the table is a row of the body, which is the group of one
                // the parser would have wrapped it in.
                TablePart::Row(_) => Some(1),
                TablePart::Block(_) => None,
            });
        }
        ends
    }

    /// §9.2.4: the rows of a `table-header-group` are laid out above those of the body and a
    /// `table-footer-group`'s below them, whichever order the page wrote the three in.
    ///
    /// A page is allowed to write them in any order at all, and does: a foot written first is a
    /// sheet whose totals arrive before its rows have, which is the order a table long enough to
    /// scroll wants to be sent in. What moves is only ever the parts that carry rows, and only
    /// among themselves; the body keeps the order it was written in — two groups of it, the rows
    /// written straight into the table, and the rows inside any one group all stay where they were
    /// put, a stable sort being what keeps them there. A second head is one of those, §17.2 taking
    /// it out of the head ([`part_ends`](Self::part_ends)).
    fn stack_row_groups(&self, parts: Vec<TablePart>) -> Vec<TablePart> {
        let ends = self.part_ends(&parts);
        // A table with nothing at either end of it — every table the parser was handed without a
        // head or a foot, which is most of them — is already stacked and is handed back as it
        // stands: the reorder works on copies of the row lists, and there is no reason to pay for
        // one to arrive at the order the page already wrote.
        if !ends.iter().any(|end| matches!(end, Some(0) | Some(2))) {
            return parts;
        }
        let mut rows: Vec<(u8, TablePart)> = parts
            .iter()
            .zip(ends.iter())
            .filter_map(|(part, end)| end.map(|end| (end, part.clone())))
            .collect();
        rows.sort_by_key(|(end, _)| *end);
        let mut rows = rows.into_iter().map(|(_, part)| part);
        // The parts that stay where they were written keep their slots, and the rows fill the rest
        // in the order the table will lay them out — the two lists being the same length by
        // construction, so nothing is left over at either end.
        parts
            .into_iter()
            .zip(ends.iter())
            .map(|(part, end)| match end {
                Some(_) => rows.next().unwrap_or(part),
                None => part,
            })
            .collect()
    }

    /// The cells of one row, in order.
    ///
    /// Everything else the row held has already been dealt with by the box tree: a run
    /// of non-cells was wrapped into an anonymous cell, the whitespace between the tags
    /// collapsed away, and what has left the flow belongs to the positioning pass.
    fn table_cells(&self, row: usize) -> Vec<usize> {
        self.tree
            .node(row)
            .children
            .iter()
            .copied()
            .filter(|c| self.is_cell(*c))
            .collect()
    }

    /// The cells of a table, each one where the table model puts it: one entry per row, in the
    /// order the parts of the table hold their rows, and within each row in the order the cells
    /// land in the grid — which is the order they were written, unless a cell reaching down from
    /// above has moved one along.
    ///
    /// A cell takes the first slot of its row that no cell above has claimed and then claims the
    /// slots under and across it for as long as it reaches (§HTML4.9.12.1), which is what makes a
    /// row of two cells and a row of one cell under a `rowspan` meet in the same columns. Without
    /// the claims, the second row would start its own cell one column early and every column of
    /// the table would be measured for the wrong cell.
    ///
    /// A cell reaches no further down than the last row of the group it was written in, where the
    /// table model stops it; and a `rowspan` of zero, which HTML reads as "all the remaining rows
    /// in the row group" (§HTML4.9.11), is counted out here, the only place those rows can be
    /// counted. A row written straight into the table is a group of one, so nothing a cell claims
    /// crosses into its neighbour.
    fn table_slots(&self, parts: &[TablePart]) -> Vec<RowSlots> {
        let mut out: Vec<RowSlots> = Vec::new();
        for part in parts {
            let rows = part.rows();
            // The cells still covering the rows below the one being walked: where each started,
            // how far across it reaches, and how many rows it has left to cover.
            let mut claims: Vec<(usize, usize, usize)> = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                // The rows this cell and its neighbours have left to reach.
                let left = rows.len() - i;
                let mut slots: Vec<Slot> = Vec::new();
                let mut col = 0usize;
                for cell in self.table_cells(*row) {
                    // Whatever a cell from a row above covers is not this row's to take.
                    while claims.iter().any(|(c, w, _)| *c <= col && col < c + w) {
                        col += 1;
                    }
                    let n = self.tree.node(cell);
                    let w = n.col_span.max(1) as usize;
                    let h = if n.row_span == 0 {
                        left
                    } else {
                        (n.row_span as usize).min(left).max(1)
                    };
                    if h > 1 {
                        // The claim is spent at the end of this row, so it is entered with the
                        // whole of its reach and gives one row of it up there.
                        claims.push((col, w, h));
                    }
                    slots.push(Slot { cell, col, w, h });
                    col += w;
                }
                for claim in claims.iter_mut() {
                    claim.2 -= 1;
                }
                claims.retain(|c| c.2 > 0);
                out.push(RowSlots { row: *row, slots });
            }
        }
        out
    }

    /// Whether this box is a table laid out by §17.6.2's collapsing border model.
    ///
    /// The model is asked of the table rather than of any box inside it: the property is inherited,
    /// so every cell of a collapsing table already carries the value its table was given, and asking
    /// the table keeps one box of a table from being collapsed while its neighbour is not.
    #[inline]
    fn is_collapsing_table(&self, id: usize) -> bool {
        self.is_table(id) && self.tree.node(id).style.border_collapse == BorderCollapse::Collapse
    }

    /// The border widths that take up room and get painted: what §17.6.2 settled the line for, for
    /// a box of a collapsing table, and [`painted_borders`] for every other box of the page.
    ///
    /// This is the one door the layout takes through a collapsing table's borders, and the reason
    /// the model costs nothing to a page that never asked for one: the map is empty unless a table
    /// named it, and a box missing from it is laid out exactly as it always was.
    #[inline]
    fn used_borders(&self, id: usize, st: &ComputedStyle) -> Edges {
        match self.collapse.get(&id) {
            Some(lines) => Edges {
                top: lines[0].width,
                right: lines[1].width,
                bottom: lines[2].width,
                left: lines[3].width,
            },
            None => painted_borders(st),
        }
    }

    /// What a box of a collapsing table is *painted* with: the widths [`used_borders`] measured
    /// room for, drawn in the style and colour of the border that won each line — which, the winner
    /// usually being a neighbour's, are not the ones the box's own style holds. `None` for every box
    /// the sheet's own borders paint, the layout having settled nothing for them.
    #[inline]
    fn used_border_paint(&self, id: usize) -> Option<CollapsedBorders> {
        let lines = self.collapse.get(&id)?;
        Some(CollapsedBorders {
            widths: [
                lines[0].width,
                lines[1].width,
                lines[2].width,
                lines[3].width,
            ],
            styles: [
                lines[0].style,
                lines[1].style,
                lines[2].style,
                lines[3].style,
            ],
            colors: [
                lines[0].color,
                lines[1].color,
                lines[2].color,
                lines[3].color,
            ],
        })
    }

    /// The padding a box takes, §17.6.2 having emptied a collapsing table's: "in this model, the
    /// table has no padding of its own". A cell keeps its padding whole — the section takes the
    /// table's and nothing of the cells'.
    #[inline]
    fn used_padding(&self, id: usize, st: &ComputedStyle, cb: CB) -> Edges {
        if self.is_collapsing_table(id) {
            Edges::ZERO
        } else {
            self.padding_of(st, cb)
        }
    }

    /// Settle the lines of every collapsing table on the page before the first box of any of them
    /// is measured.
    ///
    /// The whole tree is walked rather than the tables being reached from inside the layout: a
    /// table's outer border is wanted by whoever measures the table from the *outside* — the block
    /// it sits in, the float beside it — and by then the answer has to be on the table already.
    fn collect_collapse(&mut self) {
        let mut out = FxHashMap::default();
        for &root in self.tree.roots.iter() {
            self.collect_collapse_from(root, &mut out);
        }
        self.collapse = out;
    }

    /// Every collapsing table at or under `id`, the cells and groups of each written into `out`.
    ///
    /// A collapsing table inside a cell of another is walked like anything else and settled for
    /// itself: its lines are its own business, and the cell that holds it is settled by the table
    /// that owns it.
    fn collect_collapse_from(&self, id: usize, out: &mut FxHashMap<usize, Lines>) {
        if self.is_collapsing_table(id) {
            self.collapse_borders(id, out);
        }
        for &kid in self.tree.node(id).children.iter() {
            self.collect_collapse_from(kid, out);
        }
    }

    /// §17.6.2: which border wins every line of a collapsing table, and how much of that line each
    /// of the boxes on either side of it keeps.
    ///
    /// The half-border model the section works to: "each border is drawn half inside one cell and
    /// half in the other", and the same between the table and the cells at its edge. What that makes
    /// of the layout is the part no painting pass can do on its own — a cell whose border lost to
    /// its neighbour's is *spaced* by nothing at all, and one that won by half of what it asked for
    /// — so the widths are settled here and are what the box is measured, laid out, painted and hit
    /// tested by.
    ///
    /// Six kinds of box offer a border to a line, the section's list being the table, the row
    /// groups, the rows, the columns, the column groups and the cells; each is offered in the order
    /// the section's last rule leaves them tying, which settles nothing the winner's width and style
    /// have not settled already (two identical borders tying is invisible whichever of them is said
    /// to have won). A row's border lies along the lines above and below every column it reaches, and
    /// its left and right borders along the outermost vertical lines of its own row, a row box being
    /// as wide as the table.
    ///
    /// The two the box tree has nothing to lay a border on are the two the column layer reads off the
    /// elements instead: a column generates no box (§17.2) and the cascade has styled it all the same,
    /// which is how its width and its visibility are already reached ([`table_cols`](Self::table_cols))
    /// and how its borders come to be here. A column's are offered to every row's stretch of the two
    /// vertical lines it bounds and nothing else, a group's to the two at the ends of the run it holds
    /// — and a column the layer declares that the grid never grew to has no line of the grid to be
    /// offered to, being a column the table has no room for.
    ///
    /// Who a half-line is shared *with* is the other side of it, and the other side is not always
    /// there: a row with fewer cells than its neighbour leaves a hole in the grid, and the border
    /// above that hole has no box to hand its half to. Such a line stays whole on the side that has
    /// a box, which is what a browser draws, and what keeps a cell of a short last row from painting
    /// away half the border the page asked it to.
    #[allow(clippy::needless_range_loop)] // row/column indices are the grid's coordinates
    fn collapse_borders(&self, table: usize, out: &mut FxHashMap<usize, Lines>) {
        let parts = self.table_parts(table);
        let slots = self.table_slots(&parts);
        // A row group's own border is folded into the lines of the cells its first and last rows
        // hold, so the group box takes no room for a border of its own and paints none either.
        for part in parts.iter() {
            if let TablePart::Group { group, .. } = part {
                out.insert(*group, Lines::default());
            }
        }
        // The same for a row, whose borders lie along the lines of every cell it reaches: the row
        // box reserves no room for them and paints none of them itself (§17.6.2.1).
        for row in parts.iter().flat_map(|p| p.rows().iter().copied()) {
            out.insert(row, Lines::default());
        }
        let tst = self.tree.node(table).style.clone();
        let rows = slots.len();
        let cols = slots
            .iter()
            .flat_map(|r| r.slots.iter().map(|s| s.col + s.w))
            .max()
            .unwrap_or(0);
        // A table nothing stands in has no neighbour to share a line with, and keeps the whole of
        // every border it was given.
        if rows == 0 || cols == 0 {
            out.insert(table, own_lines(&tst));
            return;
        }
        // Which rows and columns §17.5.5 has taken out of the display. A collapsed row's own borders
        // are not rendered, and neither is the part of a spanning cell that reaches through one —
        // the same clipping the rows and columns are laid out with (§17.5.5).
        let hid_row: Vec<bool> = slots.iter().map(|r| self.is_collapsed_row(r.row)).collect();
        let layer = self.table_cols(table, 0.0);
        let hid_col = |c: usize| layer.collapsed.get(c).copied().unwrap_or(false);

        // No cell standing in a slot of the grid: the hole a row with fewer cells than its neighbour
        // leaves, whose side of a line nobody has to share.
        const NO_CELL: usize = usize::MAX;
        // Where every cell stands, so the box on the other side of a line can be asked for.
        let mut grid: Vec<Vec<usize>> = vec![vec![NO_CELL; cols]; rows];
        // The lines themselves. `h[x][c]` is the horizontal line above row `x`, of which there is
        // one more than there are rows — the table's own top and bottom edges being two of them.
        // `v[r][c]` is the vertical line to the left of column `c`, one more than there are columns
        // for the same reason.
        let mut h: Vec<Vec<Collapsed>> = vec![vec![Collapsed::default(); cols]; rows + 1];
        let mut v: Vec<Vec<Collapsed>> = vec![vec![Collapsed::default(); cols + 1]; rows];
        for (x, row) in slots.iter().enumerate() {
            for s in row.slots.iter() {
                for r in x..(x + s.h).min(rows) {
                    for c in s.col..(s.col + s.w).min(cols) {
                        grid[r][c] = s.cell;
                    }
                }
            }
        }

        // --- the cells, each border offered to every line its box lies along -----------------
        for (x, row) in slots.iter().enumerate() {
            for s in row.slots.iter() {
                let cst = self.tree.node(s.cell).style.clone();
                let (cw, cs, cc) = (
                    cst.border_widths.at(cst.font.size),
                    cst.border_styles,
                    cst.border_colors,
                );
                let (c0, c1) = (s.col, (s.col + s.w).min(cols));
                let (r0, r1) = (x, (x + s.h).min(rows));
                if !hid_row[x] {
                    for c in c0..c1 {
                        if !hid_col(c) {
                            h[x][c].offer(cs[0], cw.top, cc[0]);
                        }
                    }
                }
                // The line under the cell is the table's own bottom edge once the cell has reached
                // the last row, and nobody's borders are clipped away at the edge of a table.
                if r1 == rows || !hid_row[r1] {
                    for c in c0..c1 {
                        if !hid_col(c) {
                            h[r1][c].offer(cs[2], cw.bottom, cc[2]);
                        }
                    }
                }
                for r in r0..r1 {
                    if hid_row[r] {
                        continue;
                    }
                    if !hid_col(c0) {
                        v[r][c0].offer(cs[3], cw.left, cc[3]);
                    }
                    if !hid_col(c1) {
                        v[r][c1].offer(cs[1], cw.right, cc[1]);
                    }
                }
            }
        }

        // --- the rows, whose box is as wide as the table it stands in -----------------------
        for (x, row) in slots.iter().enumerate() {
            if hid_row[x] {
                continue;
            }
            let rst = self.tree.node(row.row).style.clone();
            let (rw, rs, rc) = (
                rst.border_widths.at(rst.font.size),
                rst.border_styles,
                rst.border_colors,
            );
            for c in 0..cols {
                if !hid_col(c) {
                    h[x][c].offer(rs[0], rw.top, rc[0]);
                    h[x + 1][c].offer(rs[2], rw.bottom, rc[2]);
                }
            }
            v[x][0].offer(rs[3], rw.left, rc[3]);
            v[x][cols].offer(rs[1], rw.right, rc[1]);
        }

        // --- the row groups, each one a run of the rows -------------------------------------
        let mut next = 0usize;
        for part in parts.iter() {
            let TablePart::Group { group, rows: mine } = part else {
                next += part.rows().len();
                continue;
            };
            let (start, end) = (next, next + mine.len());
            next = end;
            // Every row of the group being collapsed collapses the group with it (§17.5.5), and it
            // takes the borders it was given out of the page along with the room it asked for.
            if mine.is_empty() || mine.iter().all(|r| self.is_collapsed_row(*r)) {
                continue;
            }
            let gst = self.tree.node(*group).style.clone();
            let (gw, gs, gc) = (
                gst.border_widths.at(gst.font.size),
                gst.border_styles,
                gst.border_colors,
            );
            let (top, bottom) = (start.min(rows), end.min(rows));
            for c in 0..cols {
                if !hid_col(c) {
                    h[top][c].offer(gs[0], gw.top, gc[0]);
                    h[bottom][c].offer(gs[2], gw.bottom, gc[2]);
                }
            }
            for r in top..bottom {
                if !hid_row[r] {
                    v[r][0].offer(gs[3], gw.left, gc[3]);
                    v[r][cols].offer(gs[1], gw.right, gc[1]);
                }
            }
        }
        // --- the columns and column groups, each box reaching the whole height of the grid ----
        //
        // A column bounds two vertical lines and no horizontal one (§17.2.1): it runs from the
        // table's first row to its last, so its borders are offered to the same line in every row
        // that stands, and the horizontal lines of the grid stay the rows' and the cells' as they
        // were offered above. A column group bounds the two lines at either end of the run of
        // columns it holds, which is all a box as wide as its columns and no wider can bound.
        //
        // Both are offered after the cells, rows and row groups and before the table, that being the
        // place §17.6.2.1's last rule leaves them: a tie goes to whoever offered first, and a `<col>`
        // is written before every row of its table but after the `<colgroup>` it stands in. A cell,
        // a row and a row group therefore each take a line off a column on equal terms, a column
        // takes one off its group, and a group takes one off the table.
        for (c, edges) in layer.borders.iter().enumerate().take(cols) {
            // A column §17.5.5 has collapsed is off the display, borders and all — the reading the
            // rows and row groups above are offered on, and the reason its own 8px border costs the
            // line beside it nothing.
            if hid_col(c) {
                continue;
            }
            for r in 0..rows {
                if hid_row[r] {
                    continue;
                }
                v[r][c].offer(edges.left.style, edges.left.width, edges.left.color);
                v[r][c + 1].offer(edges.right.style, edges.right.width, edges.right.color);
            }
        }
        for &(start, len, edges) in layer.group_borders.iter() {
            let Some(end) = start.checked_add(len) else {
                continue;
            };
            // Whether the line at the end of a run is on the page at all: one of the two columns it
            // parts has to be standing for there to be a line to lay a border on, and a run that
            // reaches past the last column the grid has bounds nothing the table has not bounded
            // already.
            let held =
                |b: usize| (b < cols && !hid_col(b)) || (b > 0 && b - 1 < cols && !hid_col(b - 1));
            let (left, right) = (held(start), held(end));
            if !left && !right {
                continue;
            }
            for r in 0..rows {
                if hid_row[r] {
                    continue;
                }
                if left {
                    v[r][start].offer(edges.left.style, edges.left.width, edges.left.color);
                }
                if right {
                    v[r][end].offer(edges.right.style, edges.right.width, edges.right.color);
                }
            }
        }
        // --- the table, which bounds every line on the outside of the grid ------------------
        let (tw, ts, tc) = (
            tst.border_widths.at(tst.font.size),
            tst.border_styles,
            tst.border_colors,
        );
        for c in 0..cols {
            h[0][c].offer(ts[0], tw.top, tc[0]);
            h[rows][c].offer(ts[2], tw.bottom, tc[2]);
        }
        for r in 0..rows {
            v[r][0].offer(ts[3], tw.left, tc[3]);
            v[r][cols].offer(ts[1], tw.right, tc[1]);
        }

        // --- what each box keeps of the lines it shares -------------------------------------
        // Whether a slot of the grid is filled by a cell that is on the page at all.
        let stood = |r: usize, c: usize| grid[r][c] != NO_CELL && !hid_row[r];

        for (x, row) in slots.iter().enumerate() {
            for s in row.slots.iter() {
                let (c0, c1) = (s.col, (s.col + s.w).min(cols));
                let (r0, r1) = (x, (x + s.h).min(rows));
                let mut e: Lines = Default::default();
                for c in c0..c1 {
                    // A cell's used width may vary along an edge the way §17.6.2.1 says it may ("a
                    // table cell's used border width may vary along the edge length"), which a box
                    // painted as one rectangle cannot follow. The widest of the halves along the
                    // edge is the one taken, so a `colspan` whose two columns were given different
                    // borders is at least as wide as either of them.
                    e[0] = wider(e[0], h[x][c].kept(x == 0 || stood(x - 1, c)));
                    e[2] = wider(e[2], h[r1][c].kept(r1 == rows || stood(r1, c)));
                }
                for r in r0..r1 {
                    e[3] = wider(e[3], v[r][c0].kept(c0 == 0 || stood(r, c0 - 1)));
                    e[1] = wider(e[1], v[r][c1].kept(c1 == cols || stood(r, c1)));
                }
                out.insert(s.cell, e);
            }
        }

        // The table's own edge is the line the outermost cells were fought over, and the halves
        // meet in the middle of it: the box the table sits in gains the table's half, and the cells
        // inside it the other.
        let mut te: Lines = Default::default();
        for c in 0..cols {
            te[0] = wider(te[0], h[0][c].kept(stood(0, c)));
            te[2] = wider(te[2], h[rows][c].kept(stood(rows - 1, c)));
        }
        for r in 0..rows {
            te[3] = wider(te[3], v[r][0].kept(stood(r, 0)));
            te[1] = wider(te[1], v[r][cols].kept(stood(r, cols - 1)));
        }
        out.insert(table, te);
    }

    /// The rows as the pass that lays boxes down sees them: every cell the grid worked out, less
    /// those standing wholly in a column §17.5.5 has collapsed.
    ///
    /// Such a cell is off the display along with its column and takes none of its row's height with
    /// it. A cell that only reaches *across* a collapsed column is quite another matter and stays
    /// where the grid put it, its box cut to the columns that are still laid down by
    /// [`run_of`].
    ///
    /// The grid itself keeps every cell whatever any of them was told to be: the section is
    /// explicit that the columns are measured as though nothing had been taken out of them
    /// ([`part_is_collapsed`](Flow::part_is_collapsed)), so this is a list for the placement pass
    /// and never for the measuring one. The rows all stay here too, one that lost every cell of it
    /// being a row of nothing rather than one the page collapsed — which is also why a collapsed
    /// `<col>` costs a table nothing down the page, the row it stood in being laid out as usual
    /// round the gap the column left.
    fn laid_slots(&self, slots: &[RowSlots], collapsed: &[bool]) -> Vec<RowSlots> {
        slots
            .iter()
            .map(|row| RowSlots {
                row: row.row,
                slots: row
                    .slots
                    .iter()
                    .filter(|s| {
                        let end = s.col.saturating_add(s.w).min(collapsed.len());
                        // A column the grid has nothing to say about is one that stands; of the
                        // ones it does, a cell stays as long as one of them is down.
                        s.col >= end || (s.col..end).any(|c| !collapsed[c])
                    })
                    .copied()
                    .collect(),
            })
            .collect()
    }

    /// The two heights one cell asks for at the width `w` — what its content needs, and the box that
    /// content comes out at once the cell's own padding and border are on it — and what the same cell
    /// asks of its row so that it can ride the row's baseline (§17.5.3). The cell is laid
    /// out and the layout thrown away, the bargain [`measure_atomic`](Self::measure_atomic) strikes for
    /// an atomic inline — the words measured here are cached and measured again cheaply by the real
    /// pass, and anything the discarded layout queued out of flow belongs to that pass and comes
    /// back off the list.
    fn measure_cell(
        &mut self,
        text: &mut TextMeasurer,
        id: usize,
        w: f32,
        pending: &mut Vec<Pending>,
    ) -> (f32, f32, Option<Reach>) {
        let mark = pending.len();
        let mut floats = Floats::default();
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w,
            h: None,
        };
        let p = self.block_box(text, id, cb, UNSOLVED, 0.0, &mut floats, pending);
        pending.truncate(mark);
        let st = self.tree.node(id).style.clone();
        let m = self.margin_of(&st, cb);
        // What the cell carries below its content down to the bottom of the box its row will give it:
        // the same three figures the pass that places a row reads off the box it laid out. The two
        // offsets are from the top of the *row*, `y` having been handed to the cell as the top of the
        // row it stands in — there as here.
        let reach = match (first_baseline(&p.node), content_bottom(&p.node)) {
            (Some(first), Some(ink)) => Some(Reach {
                first,
                ink,
                below: self.used_borders(id, &st).bottom
                    + self.padding_of(&st, cb).bottom
                    + m.bottom,
            }),
            // A cell with no words anywhere in it has no baseline of its own to ride, and so asks
            // for no room to reach one in.
            _ => None,
        };
        // A row hands its cells a *content* height and each cell adds its own padding and border
        // back on to make the box the group stacks, so a row is the taller of the two figures and
        // the figure a cell reaching over several rows is measured against.
        (p.content.h, p.rect.h, reach)
    }

    /// The height a row was told to reach, and nothing for a row whose height the page left
    /// `auto`.
    ///
    /// §17.5.3: "The height of a 'table-row' element's box is calculated once the user agent has
    /// all the cells in the row available: it is the maximum of the row's computed 'height', the
    /// computed 'height' of each cell in the row, and the minimum height (MIN) required by the
    /// cells." The first of those three is the row's own say and the only one a row can add before
    /// its cells have been read; the other two are what the pass that lays the cells out works out
    /// for itself, and this is handed to it as a floor. Like a cell's `height` in this engine it is
    /// a *content* height: the decoration of the tallest cell rides on top of it, as it does on
    /// the row's MIN.
    fn row_floor(&self, row: usize, cb: CB) -> f32 {
        let st = self.tree.node(row).style.clone();
        len_v(&st.height, &self.ctx(&st, cb))
            .unwrap_or(0.0)
            .max(0.0)
    }

    /// Which of the grid's rows will be stacked down the page, in the order the parts hold them.
    ///
    /// A row §17.5.5 has hidden generates no box, and neither does a row inside a part every row
    /// of which is hidden. Neither is anywhere a table's leftover height can be put, which is the
    /// only question this answers: the shares of a taller table are cut up among the rows that
    /// will actually be down to receive one.
    fn rows_that_will_stand(&self, parts: &[TablePart], laid: &[RowSlots]) -> Vec<bool> {
        let mut stood = vec![false; laid.len()];
        let mut next = 0usize;
        for part in parts {
            if self.part_is_collapsed(part) {
                next += part.rows().len();
                continue;
            }
            for row in part.rows() {
                if let Some(stand) = stood.get_mut(next) {
                    *stand = !self.is_collapsed_row(*row);
                }
                next += 1;
            }
        }
        stood
    }

    /// The height each of a run of rows must reach, settled before any one of them is placed.
    ///
    /// A row is as tall as the tallest of the cells standing in it (§17.5.2.2), and that is the
    /// whole of the answer whenever no cell reaches down. A cell that does reach down asks for a
    /// share of every row it crosses, and §17.5.2.1's row algorithm — the one a browser works to —
    /// takes the rows in two steps: the rows are first what the cells standing in them say, and a
    /// cell then crossing several rows finds the rows it crosses less than it needs and leaves the
    /// difference to be made up equally between them. Shorter reaches are settled first, so that a
    /// cell of three rows sees the room a cell of two was already promised rather than dividing the
    /// same shortage out a second time.
    ///
    /// What a cell needs is its content height at the width its column run gives it, and that is
    /// not known until the columns have been settled — so every cell of these rows is laid out
    /// once here and thrown away, as [`measure_cell`](Self::measure_cell) does. Only when a cell
    /// actually reaches down: a table with no `rowspan` in it answers with rows of nothing to
    /// report and is measured by the pass that places it, as it always was.
    ///
    /// A row grown for the baseline its cells ride (§17.5.3) is grown here for the same reason, and
    /// is the reason the pass cannot stop at the rows' own heights: the room is asked for by a row
    /// *under* a cell reaching down, and a run summed before the row under it grew leaves that box
    /// short of the bottom it grew to. A row settled here therefore says so on its
    /// [`RowTally`](RowTally::grown), the pass that places it having no use for a growth the row has
    /// been grown for twice.
    #[allow(clippy::too_many_arguments)] // row measurement needs the table and row context together
    fn tally_rows(
        &mut self,
        text: &mut TextMeasurer,
        place: TablePlace,
        cb: CB,
        floor: &[f32],
        extra: f32,
        rows: &[RowSlots],
        pending: &mut Vec<Pending>,
    ) -> Vec<RowTally> {
        // Two figures per row: the content height the row must reach, which is what it hands its
        // cells to stretch to, and the decoration the tallest of those cells adds to it to make the
        // box the group stacks down the page.
        let mut height = vec![0.0f32; rows.len()];
        let mut deco = vec![0.0f32; rows.len()];
        // Nothing reaches past the bottom of its row, which is every table that has no `rowspan`
        // in it: the rows are as tall as their own cells and the pass that places them is the only
        // measure they need. Without this the ordinary table would be laid out twice over. A row
        // that has only been told how tall to be still answers with that here, it being the one
        // figure the pass that places it has no way of knowing for itself — but a row that has been
        // handed a share of a taller table cannot be answered without measuring it, `extra` being a
        // share of what the row comes to rather than a height to reach.
        if extra == 0.0 && rows.iter().flat_map(|r| r.slots.iter()).all(Slot::stays) {
            return rows
                .iter()
                .enumerate()
                .map(|(r, _)| RowTally {
                    height: floor.get(r).copied().unwrap_or(0.0),
                    runs: Vec::new(),
                    // Nothing was measured here, so nothing was grown for a baseline either: the
                    // pass that lays these rows out works that out for itself.
                    grown: false,
                })
                .collect();
        }
        // Which of these rows §17.5.5 has collapsed. A row that is laid down nowhere lends a cell
        // reaching down neither its height nor the gap that would have parted it from the rows about
        // it, and it takes no share of the height such a cell is short of — the room it would be
        // grown into being room nobody sees.
        let hidden: Vec<bool> = rows.iter().map(|r| self.is_collapsed_row(r.row)).collect();
        // One pass over the cells gathers the rows' own heights, and keeps what each cell reaching
        // down asked for. A row has to have heard what its own cells want before the shortage of a
        // cell crossing it can be worked out, which is what the second pass is for.
        //
        // And what each row's own cells ask of it so that one of them can ride the baseline the row
        // sets — gathered here because it is only the cells, read once, that know. A cell reaching
        // down is not asked (§17.5.3 puts its baseline at the top of the first row it spans and its
        // room in the run under it), and neither is a cell the page gave a height to, which the row
        // is not free to stretch into the room it would have to grow into.
        let mut reaching: Vec<(usize, usize, f32)> = Vec::new();
        let mut asks: Vec<Vec<Reach>> = vec![Vec::new(); rows.len()];
        for (r, row) in rows.iter().enumerate() {
            for slot in row.slots.iter() {
                let (_, w) = run_of(&place, slot.col, slot.w, 0.0);
                let (content, outer, reach) = self.measure_cell(text, slot.cell, w, pending);
                if slot.stays() {
                    // The tallest box in the row is the one that makes it, decoration and all.
                    if outer > height[r] + deco[r] {
                        height[r] = content;
                        deco[r] = (outer - content).max(0.0);
                    }
                    let st = self.tree.node(slot.cell).style.clone();
                    if cell_align(st.vertical_align) == VerticalAlign::Baseline
                        && len_v(&st.height, &self.ctx(&st, cb)).is_none()
                    {
                        if let Some(reach) = reach {
                            asks[r].push(reach);
                        }
                    }
                } else {
                    reaching.push((r, slot.h, outer));
                }
            }
        }
        // A row the page told how tall to be reaches that height whatever its own cells come out at
        // (§17.5.3), and a row a taller table has handed a share of its room to comes out that much
        // taller than the height it would have come to. Both go in before the reaching cells are
        // settled, so that a cell crossing this row counts the room the row has been promised rather
        // than the room its own words asked for, and is not grown a second time into room that was
        // already on its way.
        for (r, have) in height.iter_mut().enumerate() {
            *have = have.max(floor.get(r).copied().unwrap_or(0.0)) + extra;
        }
        reaching.sort_by_key(|(_, len, _)| *len);
        for (row, len, need) in reaching.iter() {
            let have = run_space(&height, &deco, place.v, &hidden, *row, *len);
            if *need <= have {
                continue;
            }
            // An equal share to each row the cell crosses, which is how §17.5.2.1 spreads what a
            // run lacks over the columns it runs over, turned to face down the page. What each row
            // gains is room its cells will be stretched into, so the share goes on the content
            // height and the decoration rides along with it. A collapsed row is passed over, and
            // the share is cut up only among the rows that will be stacked to hold the cell.
            let end = height.len().min(*row + *len);
            let crossed = (*row..end).filter(|r| !hidden[*r]).count();
            if crossed == 0 {
                continue;
            }
            let share = (*need - have) / crossed as f32;
            for r in *row..end {
                if !hidden[r] {
                    height[r] += share;
                }
            }
        }
        // A row is grown for the baseline its cells ride before anything is summed against it
        // (§17.5.3: the row's MIN "depends on cell box heights and cell box alignment"). The room is
        // asked for by a row that a cell reaching down crosses, and a run summed against the row as
        // its own cells first made it leaves that box short of the bottom its row grew to — which is
        // why this cannot be left to the pass that places the row. A row §17.5.5 collapsed is not
        // grown: it is laid down nowhere, and `run_space` passes it by for the same reason.
        for (r, ask) in asks.iter().enumerate() {
            if !hidden[r] {
                height[r] += baseline_growth(height[r] + deco[r], ask);
            }
        }
        // What each cell has to work with down the page: its own row's height for one that stays,
        // the run of rows and the gaps across them for one that reaches.
        rows.iter()
            .enumerate()
            .map(|(r, row)| RowTally {
                height: height[r],
                runs: row
                    .slots
                    .iter()
                    .map(|s| {
                        if s.stays() {
                            height[r]
                        } else {
                            run_space(&height, &deco, place.v, &hidden, r, s.h)
                        }
                    })
                    .collect(),
                grown: true,
            })
            .collect()
    }

    /// The two widths one cell asks its column for, its own padding and border
    /// included, and whether the page told the cell a width at all.
    ///
    /// `content_widths` counts a box's decorations already, so this is the cell's outer
    /// width — which is also exactly the width the cell is handed when its row is
    /// placed, `block_box` taking those decorations back out to get at the content
    /// again. A cell the page gave a `width` answers with that width, which is why a
    /// column asks for as much as its widest cell was told to be.
    fn cell_widths(&self, text: &mut TextMeasurer, id: usize, avail: f32) -> (f32, f32, bool) {
        let (mn, mx) = self.box_widths(text, id, avail);
        let n = self.tree.node(id);
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: avail,
            h: None,
        };
        let m = self.margin_of(&n.style, cb).horizontal();
        let told = n.style.width.resolve(&self.ctx(&n.style, cb)).is_some();
        ((mn + m).max(0.0), (mx + m).max(0.0), told)
    }

    /// The min-content and max-content widths of a box's **border** box — the pair a table
    /// column is measured in, because what a column has to hold is the cell's painted box and
    /// not the words left inside its padding.
    ///
    /// [`content_widths`] answers in the content box, which is what shrink-to-fit wants and
    /// why `intrinsic_width` adds the same frame here; a column measured without it puts its
    /// cells past their own edges, and a table whose cells have any padding at all — which,
    /// since HTML's `td, th { padding: 1px }`, is every HTML table — then adds up wider than
    /// the sum of its columns.
    fn box_widths(&self, text: &mut TextMeasurer, id: usize, avail: f32) -> (f32, f32) {
        let (mn, mx) = self.content_widths(text, id, avail);
        let node = self.tree.node(id);
        let st = &node.style;
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: avail,
            h: None,
        };
        // A replaced box with no width of its own has already folded its padding and border
        // into what `content_widths` answered, so it is not framed a second time.
        if node.replaced && st.width.resolve(&self.ctx(st, cb)).is_none() {
            return (mn, mx);
        }
        let deco =
            self.used_padding(id, st, cb).horizontal() + self.used_borders(id, st).horizontal();
        ((mn + deco).max(0.0), (mx + deco).max(0.0))
    }

    /// The width one `<col>` or `<colgroup>` element was told, in the figure a column is measured
    /// in — the column's own, so a cell's pixel of padding is not added to it the way it is to a
    /// cell's own `width` ([`cell_widths`](Self::cell_widths)): a column of `100px` is a column a
    /// cell fills, padding and all (§17.3, §17.5.2.2).
    ///
    /// The element has no box (§17.2), but the cascade styled it anyway, which is the only reason
    /// this can ask — and `<col width=100>` arrives here as the property §HTML15.3.8's hint made of
    /// it, so the attribute is read in the one place attributes are ever read.
    fn col_width(&self, node: NodeId, avail: f32) -> Option<f32> {
        let st = self.doc.computed.get(node.0 as usize)?.as_ref()?;
        // A percentage is "relative to the table width" (§17.5.2.2), which for a table left to
        // `width: auto` is no figure anyone has yet; the section's own reading of such a percentage
        // is "a constraint on the column's width, which a UA should try to satisfy", and the width
        // the table is being measured against is the nearest thing to it — the same base a cell's
        // percentage is resolved against.
        let cb = CB {
            x: 0.0,
            y: 0.0,
            w: avail,
            h: None,
        };
        st.width.resolve(&self.ctx(st, cb))
    }

    /// §HTML4.9.12.1: read a table's column layer off its `<colgroup>` and `<col>` elements.
    ///
    /// The algorithm walks the table's children looking for column groups *before* it reads a single
    /// row, and stops the moment it reaches one: a `<colgroup>` written below the rows is one the
    /// algorithm never saw, which is the width it gets. Anything else written among them — a
    /// `<caption>`, a word in the wrong place — is walked past on the way, as it is there.
    fn table_cols(&self, table: usize, avail: f32) -> ColLayer {
        let mut layer = ColLayer::default();
        // An anonymous table box has no element to read, and only an element has a `<col>` in it.
        let Some(el) = self.tree.node(table).node else {
            return layer;
        };
        // A name this document never interned is a name no element carries, which answers the same
        // as every element having written no `span`: one column apiece.
        let attr_span = self.doc.lookup("span");
        let Some(el) = self.doc.node(el) else {
            return layer;
        };
        let mut cur = el.first;
        while !cur.is_null() {
            let Some(n) = self.doc.node(cur) else { break };
            let next = n.next;
            if n.kind == NodeKind::Element {
                match self.doc.atom(n.tag) {
                    // The column layer ends where the rows begin.
                    "thead" | "tbody" | "tfoot" | "tr" => break,
                    "colgroup" => self.col_group(cur, attr_span, avail, &mut layer),
                    // A `<col>` written straight into the table declares its columns as much as one
                    // written inside a group: HTML's parser wraps such a column in a `<colgroup>`
                    // that no page wrote, and §17.2.1 calls a column box correctly parented under a
                    // table either way. It is no one's group, so it asks for nothing as a group.
                    "col" => {
                        let (span, w, hid, edges) = self.col_decl(cur, attr_span, avail);
                        let end = layer.widths.len() + span;
                        layer.declare(end, w, hid, edges);
                    }
                    _ => {}
                }
            }
            cur = next;
        }
        layer
    }

    /// The columns one `<colgroup>` declares and what it told them, added to the end of `layer`.
    ///
    /// §HTML4.9.12.1 takes a group's columns from its `<col>` children when it has any and from its
    /// own `span` only when it has none — the two are not added together, so a `<colgroup span=4>`
    /// holding two `<col>` elements declares two columns rather than six. A `<template>` written
    /// among the children holds no column: what is inside one is not a child of the table.
    fn col_group(
        &self,
        group: NodeId,
        attr_span: Option<frits_core::Atom>,
        avail: f32,
        layer: &mut ColLayer,
    ) {
        let start = layer.widths.len();
        let mut cols = 0usize;
        let Some(el) = self.doc.node(group) else {
            return;
        };
        let mut cur = el.first;
        while !cur.is_null() {
            let Some(n) = self.doc.node(cur) else { break };
            let next = n.next;
            if n.kind == NodeKind::Element && self.doc.atom(n.tag) == "col" {
                let (span, w, hid, edges) = self.col_decl(cur, attr_span, avail);
                layer.declare(start + cols + span, w, hid, edges);
                cols += span;
            }
            cur = next;
        }
        if cols == 0 {
            // The group's own `span` speaks for these columns and nothing stands in them to say
            // otherwise, so what the group was told to be is what every one of them is. A group
            // holding `<col>` elements takes no such part: `visibility` is inherited, and each
            // column above has already answered for itself.
            let span = col_span_of(self.col_span_text(group, attr_span)) as usize;
            let hid = self.col_is_collapsed(group);
            layer.declare(start + span, None, hid, ColEdges::default());
            cols = span;
        }
        // A group's own borders belong to the two lines its run of columns is bounded by and to none
        // of the lines inside it, which is what keeps them out of the per-column list above and apart
        // from the width below — §17.6.2.1 counts a column group among the boxes whose borders
        // collapse, and a group box is as wide as the columns it holds and no wider.
        if cols > 0 {
            layer
                .group_borders
                .push((start, cols, self.col_edges(group)));
        }
        // A `<colgroup>` told a width is a floor under the whole run of them rather than under any
        // one of them, which is why it is kept apart from the widths above (§17.5.2.2).
        if let Some(w) = self.col_width(group, avail) {
            layer.groups.push((start, cols, w));
        }
    }

    /// The `span` written on a column element, or nothing at all for a document that never interned
    /// the name — both of which [`col_span_of`] reads as the one column the element stands for.
    fn col_span_text(&self, node: NodeId, attr_span: Option<frits_core::Atom>) -> &str {
        attr_span.and_then(|a| self.doc.attr(node, a)).unwrap_or("")
    }

    /// What one `<col>` declares: the columns it stands for, the width it told every one of them,
    /// whether it asks to be collapsed, and the borders it was given. `<col span=3>` is three columns
    /// each as wide as the element says — the width belongs to the `<col>`, and nothing asks it to
    /// share what it was told between them — and the same goes for its borders, every one of the
    /// three being bounded by them.
    fn col_decl(
        &self,
        col: NodeId,
        attr_span: Option<frits_core::Atom>,
        avail: f32,
    ) -> (usize, Option<f32>, bool, ColEdges) {
        (
            col_span_of(self.col_span_text(col, attr_span)) as usize,
            self.col_width(col, avail),
            self.col_is_collapsed(col),
            self.col_edges(col),
        )
    }

    /// The borders a column element was told to draw on the two vertical lines it bounds
    /// (§17.6.2.1), `Default` for an element the cascade never got round to styling.
    ///
    /// Read off the element and not off a box, exactly as its width is ([`col_width`]) — a column
    /// generates no box (§17.2) and the cascade is the only pass that has anything to say about one.
    /// What it settled is read the way a box's own four edges are ([`own_lines`]) and the two that a
    /// column has kept: the element reaches the whole height of the table, so the widths it wrote on
    /// its top and bottom are nothing a line of the grid is fought over.
    fn col_edges(&self, node: NodeId) -> ColEdges {
        let Some(st) = self
            .doc
            .computed
            .get(node.0 as usize)
            .and_then(|st| st.as_ref())
        else {
            return ColEdges::default();
        };
        let lines = own_lines(st);
        ColEdges {
            left: lines[3],
            right: lines[1],
        }
    }

    /// Whether §17.5.5 has collapsed a column element — a `<col>`, or a `<colgroup>` standing in
    /// for the columns of its own `span`.
    ///
    /// The section's list, "row, row group, column, and column group elements", is the whole of it,
    /// and a column is named in it while a cell is notable for its absence: the value written on
    /// anything else is the `hidden` the painter already works to, which is why this is asked of the
    /// column layer and of nothing outside it. It is read off the element for the same reason the
    /// column's width is ([`col_width`](Self::col_width)) — a column generates no box (§17.2) and
    /// only the cascade has anything to say about one.
    fn col_is_collapsed(&self, node: NodeId) -> bool {
        self.doc
            .computed
            .get(node.0 as usize)
            .and_then(|st| st.as_ref())
            .is_some_and(|st| st.visibility == Visibility::Collapse)
    }

    /// Measure the columns of a table against every cell of every row it holds.
    ///
    /// A row with fewer cells than its neighbour is not padded out: a column exists only
    /// where a cell was written in it, so a short row leaves its columns to the rows
    /// that have them, which is what a table with a short last row looks like.
    ///
    /// The cells are the grid's ([`table_slots`](Self::table_slots)) rather than the rows', since
    /// where a cell sits is settled before what it asks for: a cell under one that reached down
    /// from the row above stands a column further along than its own row's counting would put it,
    /// and would otherwise have its words measured against the wrong column.
    ///
    /// A cell crosses `colspan` columns and the gaps between them (§HTML4.9.11), so the columns it
    /// walks over are the columns after it as much as the one it was written in: the row's cells
    /// take the grid in order from its left edge, and the table is as wide as the widest row came
    /// out, whatever the number of cells that took was. What a spanning cell asks for is kept aside
    /// and settled once every column has been told ([`widen_spans`](TableGrid::widen_spans)), since
    /// it is a claim on a run of columns and not on one.
    ///
    /// The column layer has its say first, and two sayings: §HTML4.9.12.1 counts a table's columns
    /// from its `<col>` elements before it reads a single row, and §17.3 lets a `<col>` tell its
    /// column how wide to be. A declared column is therefore a column the table has even where no
    /// cell stands in it, and a declared width is a floor the cells' own measure is only ever added
    /// to ([`table_cols`](Self::table_cols)).
    fn table_grid(
        &self,
        text: &mut TextMeasurer,
        id: usize,
        avail: f32,
        slots: &[RowSlots],
        layer: &ColLayer,
    ) -> TableGrid {
        let mut grid = TableGrid {
            min: Vec::new(),
            max: Vec::new(),
            told: Vec::new(),
            collapsed: Vec::new(),
            spans: Vec::new(),
            stray_min: 0.0,
            stray_max: 0.0,
        };
        // The parts of a table that are not rows — a caption, or words written between the rows —
        // stretch across every column, and so are a floor and a ceiling on the table's width. The
        // rows themselves were measured by the grid's slots, below.
        for part in self.table_parts(id) {
            let TablePart::Block(block) = part else {
                continue;
            };
            let n = self.tree.node(block);
            let m = self
                .margin_of(
                    &n.style,
                    CB {
                        x: 0.0,
                        y: 0.0,
                        w: avail,
                        h: None,
                    },
                )
                .horizontal();
            let (mn, mx) = self.box_widths(text, block, avail);
            grid.stray_min = grid.stray_min.max(mn + m);
            grid.stray_max = grid.stray_max.max(mx + m);
        }
        // The column layer, read where HTML reads it — before every cell. It tells some columns how
        // wide to be and says how many columns the table has, and the grid grows for both.
        // Every cell of every row, at the column the grid put it — which is not necessarily the one
        // counting the cells from the left of its own row would give it, a cell above having reached
        // down into this row's. A cell that reaches down asks for its width once, from the row it was
        // anchored in: the columns it crosses are those same columns in every row of the table, so
        // asking again from the rows below would only say the same thing a second time.
        for row in slots {
            for slot in row.slots.iter() {
                let (mn, mx, told) = self.cell_widths(text, slot.cell, avail);
                // The grid grows to whatever this cell reaches, each new column starting at the width
                // the layer told it; the cell's own measure then makes of the column what §17.5.2.2
                // asks — the larger of the two, floor and ceiling alike.
                grid.grow_to(slot.col + slot.w, layer);
                if slot.w == 1 {
                    grid.min[slot.col] = grid.min[slot.col].max(mn);
                    grid.max[slot.col] = grid.max[slot.col].max(mx);
                    // One cell in the column being told its width is enough: the column
                    // has been told, whatever the rest of it was left to work out.
                    grid.told[slot.col] |= told;
                } else {
                    // A cell over more than one column is a claim on the run of them, and is
                    // settled against the whole run once every column has heard the cells
                    // written in it. Its `width` is no one column's either, so it marks none of
                    // them as told: the room the run was given is its own business, and what a
                    // wider table has to spare still goes to the columns left to their content.
                    grid.spans.push(Span {
                        col: slot.col,
                        len: slot.w,
                        min: mn,
                        max: mx,
                    });
                }
            }
        }
        // The columns the layer declared and no cell ever reached. §HTML4.9.12.1 has already grown
        // the table's width in columns for the `<col>` elements by the time it reads a row, so they
        // are columns of this table whatever its rows say, and a width written on one of them is
        // room the table has to find with nothing standing in it.
        grid.grow_to(layer.widths.len(), layer);
        // The gaps belong to the room a spanning cell has to work with, since its box reaches
        // across them; they are the table's own §17.6.1 gap, which is what it was measured at.
        grid.widen_spans(border_spacing(&self.tree.node(id).style).0);
        // §17.5.2.2's last step, and deliberately last: a column group told a width fills in only
        // what the cells and the spans written in its columns left short of it.
        grid.widen_groups(&layer.groups);
        // §17.5.5's collapsed columns come last, once every column has been measured as though it
        // stood: what a collapsed column gives back is its own room, not the room its words helped
        // the columns beside it ask for.
        grid.collapse_columns();
        grid
    }

    /// Whether this table is one §CSS21 §17.5.2.1's fixed algorithm lays out.
    ///
    /// §17.5.2 makes it two conditions rather than one: a table is "fixed" when `table-layout`
    /// says `fixed` *and* the table's own `width` is not `auto`. The second is no pedantry — the
    /// algorithm's every step divides *a width* out, and a table whose width its columns decide
    /// has nothing to divide. The section does add that a user agent "may (but does not have
    /// to)" work such a width out for itself and run the fixed algorithm anyway; this engine
    /// leaves that, and measures an `auto` table by §17.5.2.2 like any other.
    fn table_is_fixed(&self, st: &ComputedStyle, cb: CB) -> bool {
        st.table_layout == TableLayout::Fixed && st.width.resolve(&self.ctx(st, cb)).is_some()
    }

    /// §17.5.2.1: the columns of a fixed table, settled before one word of its body has been
    /// measured.
    ///
    /// Three sources, in the order the section works through them, and nothing else. A column
    /// element told a width sets its column. "Otherwise", a cell of the **first row** told a
    /// width sets the column it stands in, "divided over the columns" when it crosses more than
    /// one. What is left of the table's width then goes to the columns nobody spoke for —
    /// "equally divide the remaining horizontal table space", which is what
    /// [`distribute`](TableGrid::distribute) does with a column that asked for nothing — and when
    /// every column *was* told and the table is still wider, the spare is spread over them all,
    /// which is its "the extra space should be distributed over the columns".
    ///
    /// The grid this builds therefore has one shape: a told column's floor and ceiling are the
    /// same figure, and a column nobody told has neither. The automatic algorithm's middle case
    /// — a column that wanted more than it was told and shares the slack for it — has no place in
    /// a table whose columns were settled before its content was read, and no [`Span`] is
    /// collected, a cell crossing columns of such a table being no column's business.
    ///
    /// Of the two things the section leaves open, one is read as it is read in the automatic
    /// algorithm and one is read usefully:
    ///
    /// - A row under the first with more cells than the first row wrote: §17.5.2.1 says such
    ///   columns "may not be rendered" and declines to say how wide they are if they are. These
    ///   are rendered, and take part in the equal division like any column left to `auto`.
    /// - A `<colgroup>` told a width, which this section never mentions. §17.5.2.2's reading
    ///   carries over: a floor under the *sum* of the columns it represents
    ///   ([`widen_groups`](TableGrid::widen_groups)).
    ///
    /// "Cells in subsequent rows do not affect column widths", so no cell below the first row is
    /// even measured here — which is the point of the whole algorithm, and the reason a browser
    /// can begin to paint such a table before it has received the rest of it. A cell whose words
    /// do not fit what it was given overflows it, as they do out of a column the table's own
    /// words made too narrow (§17.5.2.1 hands this to `overflow`, which this engine has for
    /// blocks but does not yet clip here).
    fn fixed_grid(
        &self,
        text: &mut TextMeasurer,
        avail: f32,
        slots: &[RowSlots],
        layer: &ColLayer,
    ) -> TableGrid {
        let mut grid = TableGrid {
            min: Vec::new(),
            max: Vec::new(),
            told: Vec::new(),
            collapsed: Vec::new(),
            spans: Vec::new(),
            stray_min: 0.0,
            stray_max: 0.0,
        };
        // The table's columns are the column layer's and the first row's — and the first row is
        // the first row as the table lays them out, which is a `<thead>`'s when the page wrote
        // one, the head being what comes first.
        let last_edge = |rows: &[RowSlots]| {
            rows.iter()
                .flat_map(|r| r.slots.iter().map(|s| s.col + s.w))
                .max()
                .unwrap_or(0)
        };
        let first = if slots.is_empty() {
            0
        } else {
            last_edge(&slots[..1])
        };
        grid.grow_to(layer.widths.len().max(first), layer);
        for slot in slots.first().into_iter().flat_map(|r| r.slots.iter()) {
            let (_, wide, told) = self.cell_widths(text, slot.cell, avail);
            if !told {
                continue;
            }
            // A cell of more than one column is shared out over them. A column the layer already
            // told keeps that figure: the column element's say comes first, this one being what
            // the section writes as "otherwise".
            let share = wide / slot.w as f32;
            for col in slot.col..(slot.col + slot.w).min(grid.min.len()) {
                if grid.told[col] {
                    continue;
                }
                grid.min[col] = share;
                grid.max[col] = share;
                grid.told[col] = true;
            }
        }
        // The columns nothing above reached, which a lower row has cells in and which §17.5.2.1
        // leaves unwidthed, and the `<col>` elements no cell ever stood in.
        grid.grow_to(layer.widths.len().max(last_edge(slots)), layer);
        grid.widen_groups(&layer.groups);
        // The one figure §17.5.2.1's fixed algorithm shares with §17.5.2.2's: a column the page
        // collapsed takes its width out of the table all the same.
        grid.collapse_columns();
        grid
    }
}

impl Flow<'_> {
    /// Lay a table's children out: the rows down the page, the cells of one row across
    /// it, every column the width the widest cell in it asked for.
    ///
    /// The columns come from [`table_grid`](Self::table_grid), measured over every row
    /// before the first cell is placed, and they are then the containing box of the
    /// cells that ride them: each cell is laid out by `block_box` with its column's
    /// width as the width it was given, which is how a cell comes to hold a paragraph, a
    /// nested table, a float or a line of words without anything here knowing the
    /// difference.
    ///
    /// `cb` is the table's *content* box, which `block_box` has already settled — a
    /// table whose width the page left `auto` gets the width these same columns ask for,
    /// so the measure and the width handed out agree by construction.
    fn table_children(
        &mut self,
        text: &mut TextMeasurer,
        table: usize,
        cb: CB,
        pending: &mut Vec<Pending>,
    ) -> Run {
        let parts = self.table_parts(table);
        // The grid the cells sit in, worked out once: the columns are measured over it and the rows
        // are laid down over the same answer, so no cell can be measured for one column and placed
        // against another.
        let slots = self.table_slots(&parts);
        let (sx, sy) = border_spacing(&self.tree.node(table).style);
        // The column layer, read once for whichever of the two algorithms runs: §17.5.2.1 starts
        // from it, and §17.5.2.2 ends with it.
        let layer = self.table_cols(table, cb.w);
        let grid = if self.table_is_fixed(&self.tree.node(table).style, cb) {
            self.fixed_grid(text, cb.w, &slots, &layer)
        } else {
            self.table_grid(text, table, cb.w, &slots, &layer)
        };
        // The columns and the gaps between them share the table's content box, so it is
        // what the gaps leave that gets divided between the columns (§17.6.1 asks for a
        // gap between every pair of columns and one along each outside edge).
        let cols = grid.distribute((cb.w - grid.gap_x(sx)).max(0.0));
        // Where each column's cells start and how wide they are: what stops the last cell
        // of a table being squeezed into whatever the earlier ones left, and what keeps
        // the outer gap outside the last column rather than inside it.
        //
        // A column §17.5.5 has collapsed comes down at the edge the grid counted it at and takes
        // nothing beyond it: no width, the grid having given it back
        // ([`collapse_columns`](TableGrid::collapse_columns)), and none of the gap that would have
        // parted it from its neighbours. It therefore shares the edge of whichever column follows,
        // which is exactly where a cell reaching across it wants to start. The gap at the table's
        // own ends is already the standing columns' business, `gap_x` having stopped counting the
        // column that is gone.
        let mut columns: Vec<(f32, f32)> = Vec::with_capacity(cols.len());
        let mut edge = cb.x + sx;
        for (w, hid) in cols.iter().zip(grid.collapsed.iter()) {
            // The widths are taken as the grid settled them, a collapsed column having been left
            // at nothing among them ([`distribute`](TableGrid::distribute)); what is not the grid's
            // to say is the gap, which parts the columns that are down and no others.
            columns.push((edge, *w));
            if !*hid {
                edge += w + sx;
            }
        }
        let place = TablePlace {
            columns: &columns,
            collapsed: &grid.collapsed,
            h: sx,
            v: sy,
        };
        // The rows the passes below walk: the grid's own cells, less the ones standing in a column
        // the table has given up. The grid above keeps every cell whatever its visibility, which is
        // what measures a table the way it would have been measured had nothing been hidden.
        let laid = self.laid_slots(&slots, &grid.collapsed);
        // A box out of flow straight out of the table — an absolutely positioned
        // caption — has no part in the grid; it waits for the positioning pass.
        self.table_oof(table, Pt::new(cb.x, cb.y), pending);
        // The height each row is asked to reach before a word of it is read: the row's own, which
        // §17.5.3 makes one of the three a row's height is the maximum of, and — once the table has
        // been stacked and found shorter than it was told to be — its share of the difference.
        let floor: Vec<f32> = laid.iter().map(|row| self.row_floor(row.row, cb)).collect();
        // Which rows will be stacked at all: a row §17.5.5 has hidden, and one inside a part whose
        // every row is hidden, are laid down nowhere and take no share of a table they are not in.
        let stood = self.rows_that_will_stand(&parts, &laid);
        // The height of a table is a minimum (§17.5.3), and the height a row takes is what its
        // cells ask for, which is not known until they are laid. So a table the page told how tall
        // to be is stacked twice when it comes out shorter than it was told: the first stacking is
        // thrown away, and the second goes in with every row holding a share of what the first
        // found missing. A table whose height the page left alone is stacked once, as it was.
        let mark = pending.len();
        let mut stacked = self.stack_parts(text, &parts, &laid, &floor, 0.0, place, cb, pending);
        let spare = cb.h.unwrap_or(0.0) - stacked.1;
        let room = stood.iter().filter(|s| **s).count();
        if spare > 0.0 && room > 0 {
            pending.truncate(mark);
            // An equal share to every row that will be stacked, on top of the height each would
            // have come to. §17.5.3 stops short of saying how the extra is spread — "CSS 2.2 does
            // not define how extra space is distributed when the 'height' property causes the table
            // to be taller than it otherwise would be" — and an equal share is how this engine
            // already splits what a run of rows is short of a cell reaching across them (§17.5.2.1).
            let share = spare / room as f32;
            stacked = self.stack_parts(text, &parts, &laid, &floor, share, place, cb, pending);
        }
        let (boxes, height, max_bottom, max_right) = stacked;
        Run {
            boxes,
            lines: Vec::new(),
            height,
            first_top: 0.0,
            last_bottom: 0.0,
            baseline: None,
            max_bottom,
            max_right,
        }
    }

    /// Lay a table's parts down the page and return the boxes they generated, the height they
    /// took, and how far down and across the page they reached.
    ///
    /// `floor` is one height per row of `laid`, in the same order, and `extra` a height on top of
    /// what each row comes to: together, what the rows were promised before any of them was read
    /// ([`row_floor`](Flow::row_floor)), and why this is a method rather than a turn of the loop
    /// inside `table_children` — a table the page told how tall to be is stacked once to find out
    /// how tall its rows want to be, and again with every standing row grown by its share of what
    /// the first stacking left over.
    #[allow(clippy::too_many_arguments)] // stacking needs the table, row, and placement context together
    fn stack_parts(
        &mut self,
        text: &mut TextMeasurer,
        parts: &[TablePart],
        laid: &[RowSlots],
        floor: &[f32],
        extra: f32,
        place: TablePlace,
        cb: CB,
        pending: &mut Vec<Pending>,
    ) -> (Vec<LayoutBox>, f32, f32, f32) {
        // The parts of a table are parted from each other, and from the table's own top
        // and bottom edge, by the same gap's vertical half (§17.6.1). A table with nothing
        // in it has nothing to part, and takes no gap at all — which is what a table whose every
        // row §17.5.5 has hidden takes too: the gap is what parts *cells*, and rows that are not
        // laid down have none to part.
        let gap_y = if parts.iter().all(|p| self.part_is_collapsed(p)) {
            0.0
        } else {
            place.v
        };
        let (mut cursor, mut max_bottom, mut max_right) = (cb.y + gap_y, cb.y, cb.x);
        let mut boxes: Vec<LayoutBox> = Vec::with_capacity(parts.len());
        // The grid's slots are one entry per row of the table in the order the parts hold them, so
        // each part takes the rows it holds off the front of what is left; a caption takes none.
        let mut next = 0usize;
        for part in parts {
            // Every row of this part has been collapsed (§17.5.5), so the part is not laid down at
            // all: no box for it, none for its cells, no height and none of the gap that would
            // have parted it from its neighbours. Its rows are still in the grid the columns were
            // measured on, so they are walked past rather than left for the next part to read as
            // its own.
            if self.part_is_collapsed(part) {
                next += part.rows().len();
                continue;
            }
            let (node, h, mb, mr) = match part {
                TablePart::Block(id) => {
                    // A caption, or words written between the rows: the whole width of the
                    // table's columns, as a block of its own — inside the outer gaps, which
                    // part the columns from the table's border and not from this.
                    let p = self.block_box(
                        text,
                        *id,
                        CB {
                            x: cb.x + place.h,
                            w: (cb.w - 2.0 * place.h).max(0.0),
                            ..cb
                        },
                        UNSOLVED,
                        cursor,
                        &mut Floats::default(),
                        pending,
                    );
                    (p.node, p.rect.h, p.max_bottom, p.max_right)
                }
                TablePart::Row(_) => {
                    // A row written straight into the table is a group of one: nothing a cell of it
                    // claims crosses into its neighbour, so it is settled and placed on its own.
                    let mine = &laid[next..next + 1];
                    let myfloor = &floor[next..next + 1];
                    next += 1;
                    let mut tally = self.tally_rows(text, place, cb, myfloor, extra, mine, pending);
                    self.place_row(
                        text,
                        &mine[0],
                        place,
                        CB { y: cursor, ..cb },
                        tally.swap_remove(0),
                        pending,
                    )
                }
                TablePart::Group { group, rows } => {
                    let mine = &laid[next..next + rows.len()];
                    let myfloor = &floor[next..next + rows.len()];
                    next += rows.len();
                    self.place_group(
                        text,
                        *group,
                        mine,
                        place,
                        myfloor,
                        extra,
                        CB { y: cursor, ..cb },
                        pending,
                    )
                }
            };
            max_bottom = max_bottom.max(mb);
            max_right = max_right.max(mr);
            cursor += h + gap_y;
            boxes.push(node);
        }
        (
            boxes,
            (cursor - cb.y).max(0.0),
            max_bottom.max(cursor),
            max_right,
        )
    }

    /// Lay the rows of one row group down the page, and wrap them in the box the group
    /// generates.
    ///
    /// A `<tbody>` gets a rectangle of its own even though nothing about one is visible
    /// by default: `tbody { background: … }` is painted, an `overflow` on one clips what
    /// it holds, and a DOM walk over the layout tree expects the element to be somewhere
    /// on the page.
    ///
    /// The rows are settled before any of them is placed, and the group is where that happens: a
    /// cell reaching down takes a share of the height of the rows under it, and by the time those
    /// rows are laid there is no way back up to the row the cell was anchored in. The rows of one
    /// group are settled together because that is as far as a cell may reach (§HTML4.9.12.1).
    ///
    /// `floor` is what each of these rows has been promised before any of them has been read — the
    /// row's own `height`, or its share of a table told to be taller than its rows want to be — and
    /// it is handed to [`tally_rows`](Flow::tally_rows) rather than applied here, since a row grown
    /// out of nothing changes what a cell reaching across it is short of.
    #[allow(clippy::too_many_arguments)] // group placement needs the row and table context together
    fn place_group(
        &mut self,
        text: &mut TextMeasurer,
        group: usize,
        slots: &[RowSlots],
        place: TablePlace,
        floor: &[f32],
        extra: f32,
        cb: CB,
        pending: &mut Vec<Pending>,
    ) -> (LayoutBox, f32, f32, f32) {
        // The table's containing block, with `y` already moved down to the top this
        // group starts at; `h` is the table's, so it is not a group's.
        let y = cb.y;
        let st = self.tree.node(group).style.clone();
        let margin = self.margin_of(&st, cb);
        let padding = self.padding_of(&st, cb);
        // The border a row group keeps under §17.6.2 is nothing: what it was given was folded into
        // the lines of the cells its first and last rows hold (`collapse_borders`).
        let border = self.used_borders(group, &st);
        let top = y + margin.top;
        let mut kids: Vec<LayoutBox> = Vec::with_capacity(slots.len());
        let (mut cursor, mut max_bottom, mut max_right) = (top, top, cb.x);
        let tally = self.tally_rows(text, place, cb, floor, extra, slots, pending);
        // Whether a row of this group has been laid down yet: the gap parts the rows that have, and
        // the first of them takes none at the group's top edge — so a row §17.5.5 hid above the
        // first one left is nothing the row below it pays for.
        let mut parted = false;
        for (i, room) in tally.into_iter().enumerate() {
            // A collapsed row asks for no room and generates no box, and takes the gap that would
            // have stood above it with it. A cell reaching down through one is cut to the rows that
            // are still laid down, which [`tally_rows`] works out through [`run_space`]; what the
            // clipping §17.5.5 asks for leaves outside the box is written up on
            // [`part_is_collapsed`].
            if self.is_collapsed_row(slots[i].row) {
                continue;
            }
            if parted {
                // The rows of a group are parted from each other like the rows of the
                // table itself. The gap at the group's own ends is the table's business,
                // which counts it once — a `<tbody>` takes no room of its own beyond the
                // rows and the gaps between them (§17.6.1).
                cursor += place.v;
            }
            parted = true;
            let (node, h, mb, mr) = self.place_row(
                text,
                &slots[i],
                place,
                CB { y: cursor, ..cb },
                room,
                pending,
            );
            max_bottom = max_bottom.max(mb);
            max_right = max_right.max(mr);
            cursor += h;
            kids.push(node);
        }
        let content_h = (cursor - top).max(0.0);
        let rect = Rect::new(
            cb.x + margin.left + border.left + padding.left,
            top,
            cb.w,
            content_h + padding.vertical() + border.vertical(),
        );
        self.table_oof(group, Pt::new(rect.x, rect.y), pending);
        max_bottom = max_bottom.max(rect.bottom());
        max_right = max_right.max(rect.right());
        let content = Rect::new(
            rect.x + border.left + padding.left,
            rect.y + border.top + padding.top,
            (rect.w - border.horizontal()).max(0.0),
            content_h,
        );
        // Rows take no vertical margin, so what the group occupies is what its rows took.
        let h = (rect.h + margin.bottom - margin.top).max(0.0);
        let node = table_wrapper(
            self.tree.node(group).node,
            st,
            rect,
            content,
            border,
            kids,
            // What the group keeps of the table's lines — nothing, its borders having been folded
            // into the rows it holds — which is also what stops it painting any (§17.6.2).
            self.used_border_paint(group),
        );
        (node, h, max_bottom, max_right)
    }

    /// Lay one row's cells across the columns, and wrap them in the box the row
    /// generates.
    ///
    /// A row is as tall as the tallest box any cell of it makes, decoration and all (§17.5.2.2), so
    /// the row's height is only known once every cell of it has been laid out — the same reason the
    /// columns had to be measured over every row before any cell was placed. Each cell is then
    /// *told* that height: what the tallest box reaches, less the decoration the cell carries itself,
    /// so that every box ends where the row ends, one cell's padding stays its own, and a cell's own
    /// background covers the whole of the row instead of just the words inside it. A row whose cells
    /// ride one baseline is grown past that tallest box when one of them cannot reach it (§17.5.3) —
    /// the row's MIN "depends on cell box heights and cell box alignment" — which is why the height is
    /// settled before a single cell is stretched into it: here for a row the pass above handed back
    /// unmeasured, and up there, with the runs a `rowspan` is measured against, for a row it settled
    /// ([`tally_rows`](Flow::tally_rows)).
    ///
    /// Across, each cell is handed the width of its column and starts where the last one
    /// stopped, the table's gap between them; a cell that came back narrower than the
    /// column — one the page gave a `width` to — is grown to it, the way a cell is grown to
    /// the row's height.
    ///
    /// Down, a cell whose words leave the row taller than they do moves them inside its own
    /// box to wherever its `vertical-align` asks for: the top for `top`, the middle of the
    /// room for `middle`, the bottom for `bottom`, and the row's one baseline for a `baseline`
    /// cell (§17.5.3). CSS writes `baseline` on every cell; HTML's user-agent sheet gives the
    /// row `middle` instead, so a cell of an ordinary page is divided its room unless the page
    /// or a `valign` says otherwise. The box itself stays where the row put it, so the
    /// background, the border and the pointer keep filling it.
    ///
    /// A cell that reaches down over the rows under this one is the exception in every part of
    /// this: it is as tall as the run of rows it covers rather than as tall as this row, its box
    /// hanging over the rows below and reaching the gap between them as a `colspan` reaches the gap
    /// across. It counts as this row's cell where the row is *narrow* — it stands in its columns
    /// and its words are measured at their width — and not as this row's where the row is *tall*,
    /// since the height it takes belongs to several rows and the group would otherwise pay for it
    /// twice.
    ///
    /// Returns the row's box, the height it takes in the table, and how far down and
    /// across its content reached.
    fn place_row(
        &mut self,
        text: &mut TextMeasurer,
        row: &RowSlots,
        place: TablePlace,
        cb: CB,
        tally: RowTally,
        pending: &mut Vec<Pending>,
    ) -> (LayoutBox, f32, f32, f32) {
        // The table's containing block, with `y` moved down to the top this row starts
        // at; `h` is the table's, so it is not a row's.
        let y = cb.y;
        let slots = &row.slots;
        self.table_oof(row.row, Pt::new(cb.x, y), pending);
        let mut boxes: Vec<LayoutBox> = Vec::with_capacity(slots.len());
        let mut contents: Vec<Rect> = Vec::with_capacity(slots.len());
        let mut cols: Vec<f32> = Vec::with_capacity(slots.len());
        let (mut max_bottom, mut max_right) = (y, cb.x);
        // The row's cells take the columns the grid gave them, each across the run of columns it
        // stands on (§HTML4.9.11) — the same walk the grid was measured with, so a cell of two
        // columns sits on the same pair in every row of the table, and a cell under one that
        // reached down from the row above is a column further along than its own row's counting
        // would have put it.
        for slot in slots {
            // A cell is laid out in the run of columns it stands on, gaps included: §17.6.1 parts
            // the columns it crosses by a gap its own box reaches across, which is why a cell of two
            // columns is that gap wider than the two columns added together. Measured against one
            // column instead, a spanning cell would break its lines as though it had been given half
            // the room it paints in.
            let (x, w) = run_of(&place, slot.col, slot.w, cb.x);
            cols.push(w);
            // A cell is a formatting context of its own (§9.4.1), so the floats inside
            // it stay inside it — and the row learns the height one of them asked for.
            let mut outer = Floats::default();
            let p = self.block_box(
                text,
                slot.cell,
                CB { x, y, w, h: None },
                UNSOLVED,
                y,
                &mut outer,
                pending,
            );
            max_bottom = max_bottom.max(p.max_bottom);
            max_right = max_right.max(p.max_right);
            contents.push(p.content);
            boxes.push(p.node);
        }
        // Stretch every cell into the room the grid measured out for it: down to the
        // row's height (§17.5.2.2) and across to its column's width (§17.5.2.1). Neither
        // is a thing `block_box` can do on its own — it honours a `width` or a `height`
        // the page wrote on the cell, and that figure sized the *column* rather than
        // filling it — so the box is grown afterwards. What grows is the box, its
        // background and borders, and the pointer's idea of the cell; the words inside
        // keep the shape they worked out at the width the cell was told, so a cell told
        // to be narrower than its column breaks its lines early and lets its background
        // reach its neighbour all the same.
        // A row is as tall as the tallest of the cells that *stay* in it (§17.5.2.2), decoration and
        // all, and as tall as the tally settled it at whatever its own cells ask for — the two are
        // the same figure unless a cell reached down into this row from the one above. A cell that
        // reached down is not this row's height to give away: the box it paints is the run of rows it
        // was measured against, and each of those rows was already grown by its share.
        //
        // What each cell carries past its content — the padding and border above and below it and the
        // margin under it — is read off the box `block_box` handed back, before any of it is grown.
        let trim: Vec<(f32, f32, f32)> = boxes
            .iter()
            .zip(slots)
            .map(|(b, s)| {
                let m = self.margin_of(&self.tree.node(s.cell).style.clone(), cb);
                (
                    b.padding.y - b.rect.y,
                    b.rect.bottom() - b.padding.bottom(),
                    m.bottom,
                )
            })
            .collect();
        // The tallest box in the row is the one that makes it, and what the row hands each of its
        // cells is that height less the decoration the cell carries itself. Handing every cell the
        // tallest *content* height and letting each add its own padding back — which is what this
        // did — makes a row of differently dressed cells one cell's words plus another cell's
        // padding: a row taller than any box in it, and one whose shorter cells stop short of its
        // own bottom. `tally_rows` pairs a row's content with the decoration of its tallest cell the
        // same way, which is what the run of a `rowspan` cell is summed against, so the two passes
        // now answer for one figure where they answered for two. The margin under that tallest cell
        // is kept apart from the pair: it is part of the room the cells are stretched into, and part
        // of no box, so a baseline cell's room is measured without it — as `tally_rows`, which sees
        // no margins at all, has no choice but to measure it.
        let mut height = 0.0f32;
        let mut deco = 0.0f32;
        let mut tall_margin = 0.0f32;
        for (i, slot) in slots.iter().enumerate() {
            if !slot.stays() {
                continue;
            }
            let own = trim[i].0 + trim[i].1 + trim[i].2;
            if contents[i].h + own > height + deco {
                height = contents[i].h;
                deco = own;
                tall_margin = trim[i].2;
            }
        }
        let height = height.max(tally.height);
        // §17.5.3: "The maximum distance between the top of the cell box and the baseline over all
        // cells that have 'vertical-align: baseline' is used to set the baseline of the row", and a
        // cell brought down to a baseline deeper than its own has to be brought into room that is
        // there — the row's MIN "depends on cell box heights and cell box alignment (much like the
        // calculation of a line box height)". So the row is grown by the reach it cannot give before
        // a single cell is stretched, and every cell is filled to the grown row rather than the cell
        // that asked being left clamped at the bottom of a box too short for it.
        //
        // Only the cells that ride the row's baseline are asked, and only those the row is free to
        // stretch: a cell the page gave a height to keeps the room it was told (below, where its
        // words are divided), and a cell reaching down over the rows under this one is stretched into
        // its run rather than into this row — §17.5.3 sends it to the baseline of the first row it
        // spans, and the room to reach it is already inside the run it was measured across.
        let row_base = slots
            .iter()
            .zip(boxes.iter())
            .filter(|(s, _)| s.stays())
            .filter(|(s, _)| {
                cell_align(self.tree.node(s.cell).style.vertical_align) == VerticalAlign::Baseline
            })
            .filter_map(|(_, cell)| first_baseline(cell))
            .reduce(f32::max);
        // A row whose height `tally_rows` settled was grown for this up there, its runs summed
        // against the row as it would grow — the alternative being a box written across such a row
        // from the row above stopping short of the bottom it grew into. Asking again here would be
        // answered with nothing today, both passes asking one question of one figure; it is the row's
        // own word that keeps the room from ever being paid for twice.
        let mut asks: Vec<Reach> = Vec::new();
        if !tally.grown {
            for (i, cell) in boxes.iter().enumerate() {
                let st = self.tree.node(slots[i].cell).style.clone();
                if !slots[i].stays() || cell_align(st.vertical_align) != VerticalAlign::Baseline {
                    continue;
                }
                if len_v(&st.height, &self.ctx(&st, cb)).is_some() {
                    continue;
                }
                // What the cell asks of the row, measured from the row's top — where the cell's box
                // was laid out, and where `row_base` was measured from too.
                let (first, ink) = match (first_baseline(cell), content_bottom(cell)) {
                    (Some(first), Some(ink)) => (first - y, ink - y),
                    // A cell with no words in it has no baseline of its own to be short of.
                    _ => continue,
                };
                asks.push(Reach {
                    first,
                    ink,
                    below: trim[i].1 + trim[i].2,
                });
            }
        }
        let height = height + baseline_growth(height + deco - tall_margin, &asks);
        let count = boxes.len();
        for (i, b) in boxes.iter_mut().enumerate() {
            let st = self.tree.node(slots[i].cell).style.clone();
            let m = self.margin_of(&st, cb);
            let spare = (cols[i] - m.horizontal()).max(0.0);
            if b.rect.w < spare {
                // `padding` is the content box and `painted` the border box, as
                // everywhere in a laid-out box; each takes the whole of the extra.
                let extra = spare - b.rect.w;
                b.rect.w += extra;
                b.padding.w += extra;
                b.painted.w += extra;
            }
            // The room the cell is grown to. A cell that stays is handed the row's height — the
            // tallest box any cell of it makes — less the decoration it carries itself, so that every
            // box ends where the row ends (§17.5.3: "cell boxes that are smaller than the height of
            // the row receive extra top or bottom padding"); a cell that reaches down is handed the
            // space its run of rows takes, which is reckoned in whole boxes because that is what the
            // group stacks — so what it gives back of that space is its own decoration, and the rest
            // is content room.
            let (top, bottom) = (trim[i].0, trim[i].1);
            let room = match (slots[i].stays(), tally.runs.get(i)) {
                (true, _) | (false, None) => (height + deco - top - bottom - m.bottom).max(0.0),
                (false, Some(space)) => (space - top - bottom - m.bottom).max(0.0),
            };
            if room == 0.0 || (count < 2 && tally.height == 0.0) || b.padding.h >= room {
                continue;
            }
            // A cell the page gave a height keeps the one it was told to have.
            if len_v(&st.height, &self.ctx(&st, cb)).is_some() {
                continue;
            }
            // The box regains at both ends what came off it for the content: only the top end shows
            // in `padding.y - rect.y`, so the bottom end is what the cell's own box had beyond its
            // content, without which every padded cell stops a little short of the row it fills
            // and paints a background with a seam along the bottom of it.
            b.rect.h = room + top + bottom + m.bottom;
        }
        // §17.5.3: the words of a cell that leaves its row taller than they do are where its
        // `vertical-align` puts them. What moves is the content and not the box — a cell's
        // rectangle fills the row, and with it its background, its border and the pointer —
        // which is why `valign=bottom` still paints a background the height of the row.
        //
        // The cells that asked to ride the row's baseline ride the deepest first line of
        // them: a cell is never lifted out of the row it stands in, so the one baseline they
        // share has to sit under every one of them. A cell with no words anywhere
        // in it has no baseline to ride and is not asked, and neither is one that asked for
        // `top`, `middle` or `bottom` instead. A cell reaching down over the rows under this one
        // rides the baseline but does not set one — §17.5.3 puts a spanning cell's baseline at the
        // height of the first row it spans — and the room it divides is its own run of rows rather
        // than this row's, which is why it is left out of the row's figure above.
        for (i, cell) in boxes.iter_mut().enumerate() {
            let st = self.tree.node(slots[i].cell).style.clone();
            // The room the alignment divides is inside the cell's own box, under the words it
            // holds: the row's height for a cell that was stretched to it, and the height it
            // was told to keep for a cell that was not.
            let room = match content_bottom(cell) {
                Some(ink) => (cell.rect.bottom()
                    - self.used_borders(slots[i].cell, &st).bottom
                    - self.padding_of(&st, cb).bottom
                    - ink)
                    .max(0.0),
                // A cell with nothing in it has nothing to move.
                None => 0.0,
            };
            let dy = match cell_align(st.vertical_align) {
                // The cell's box begins at the top of the row, so there is nothing to add. What the
                // line breaker reads for these values is the business of the lines *inside* the cell,
                // and the value written on the cell never reaches them — see `align_box`.
                VerticalAlign::Top => 0.0,
                // Half the room above them and half below. §10.8.1 puts the middle of a box on the
                // baseline plus half its `x-height`, which for a cell stretched over its row is where
                // the middle of the room lands; §17.5.3 asks the cell to be aligned within the row
                // rather than within a line, and this is the row's answer.
                VerticalAlign::Middle => room / 2.0,
                VerticalAlign::Bottom => room,
                // On the row's baseline, the room below it having been grown to reach that far
                // above. What the clamp holds back is therefore the one cell the row is not free to
                // stretch: the one the page gave a height to, whose words stop at the bottom of the
                // box it was told to keep. `sub`, `super`, `text-top`, `text-bottom` and a length ride
                // this same baseline: §17.5.3 says those values "do not apply to cells; the cell is
                // aligned at the baseline instead", and [`cell_align`] is what says it here as well as
                // at the two places above that gather the baseline they are put on.
                _ => row_base.map_or(0.0, |base| {
                    first_baseline(cell).map_or(0.0, |first| (base - first).clamp(0.0, room))
                }),
            };
            if dy > 0.0 {
                shift_content(cell, dy);
            }
        }
        // The row reaches as far down as the cells that stay in it, and no further: a cell that
        // reached down hangs over the rows below, whose heights already carry what it was given —
        // counting its bottom here too would pay for those rows a second time when the group
        // stacks them. A row nothing of its own stands in is still as tall as the tally settled it,
        // being the room a cell from above left between the rows it crosses.
        let bottom = boxes
            .iter()
            .zip(slots)
            .filter(|(_, s)| s.stays())
            .map(|(b, _)| b.rect.bottom())
            .fold(y + height, f32::max);
        let right = boxes.iter().map(|b| b.rect.right()).fold(cb.x, f32::max);
        max_bottom = max_bottom.max(bottom);
        max_right = max_right.max(right);
        let rect = Rect::new(cb.x, y, (right - cb.x).max(0.0), (bottom - y).max(0.0));
        let n = self.tree.node(row.row);
        let node = table_wrapper(
            n.node,
            n.style.clone(),
            rect,
            rect,
            Edges::ZERO,
            boxes,
            // A row of a collapsing table keeps nothing of the lines its border was folded into, and
            // paints nothing of its own (§17.6.2).
            self.used_border_paint(row.row),
        );
        (node, rect.h, max_bottom, max_right)
    }

    /// Hand the boxes that have left the flow — between a table, a row group or a row
    /// and their in-flow siblings — to the positioning pass. What a *cell* holds out of
    /// flow is `block_box`'s business, as it is for any other block.
    fn table_oof(&self, id: usize, at: Pt, pending: &mut Vec<Pending>) {
        for kid in self.tree.node(id).children.iter().copied() {
            if self.tree.node(kid).out_of_flow {
                pending.push(Pending {
                    id: kid,
                    static_pt: at,
                });
            }
        }
    }
}

/// Wrap the rows of a table — a row, or the rows of one group — in the box the element
/// generates.
///
/// Neither takes part much in the CSS box model: the `width` and the vertical `margin` of a row are
/// ignored outright (and a browser agrees), a row's `height` is a floor under the row rather than a
/// height the row keeps to itself (§17.5.3, and [`row_floor`](Flow::row_floor)), and a group adds
/// nothing of its own beyond what its rows took. Both still get a real rectangle,
/// because a `tbody` with a background paints one, and because a walk over the laid-out
/// tree — hit testing, a DOM inspector, a test that asks where the second row landed —
/// expects the element the page wrote to be somewhere on the page.
fn table_wrapper(
    node: Option<NodeId>,
    st: Arc<ComputedStyle>,
    rect: Rect,
    content: Rect,
    border: Edges,
    kids: Vec<LayoutBox>,
    used_borders: Option<CollapsedBorders>,
) -> LayoutBox {
    let mut b = LayoutBox::new(BoxKind::Block, rect);
    b.node = node;
    b.style = Some(st);
    b.used_borders = used_borders;
    // The names are the laid-out box's: `padding` holds the content box, `border` the
    // box inside the border — the padding box (§CSS-OVERFLOW-3 §2 calls it the scroll
    // port, and nothing here clips a row).
    b.padding = content;
    b.border = Rect::new(
        rect.x + border.left,
        rect.y + border.top,
        (rect.w - border.horizontal()).max(0.0),
        (rect.h - border.vertical()).max(0.0),
    );
    b.children = kids;
    for c in &b.children {
        b.painted = b.painted.union(&c.painted);
    }
    b
}

/// Whether a box was placed by the positioning pass rather than by the flow it was written
/// in — the ones a cell's measure, baseline and content extent take no notice of, since they
/// belong to what stands in the row and not to a box drawn over it.
fn out_of_flow(b: &LayoutBox) -> bool {
    matches!(
        b.style.as_ref().map(|s| s.position),
        Some(Position::Absolute | Position::Fixed)
    )
}

/// The line the first of a box's words are written on, in the document's coordinates: the
/// baseline a cell rides when its row is asked to align it on one (§17.5.3). A box with no
/// words anywhere under it answers with nothing at all, having no baseline of its own; the
/// order the content was written in is the order the lines are in, so the first line box
/// met on the way down is the first line.
fn first_baseline(b: &LayoutBox) -> Option<f32> {
    if let Some(line) = b.lines.first() {
        return Some(line.rect.y + line.baseline);
    }
    for c in &b.children {
        if out_of_flow(c) {
            continue;
        }
        if let Some(y) = first_baseline(c) {
            return Some(y);
        }
    }
    None
}

/// How far down the words and boxes a box holds reach, as against how far down the box
/// itself reaches. The difference between the two is the room a cell's `vertical-align`
/// divides, and it is there whenever a box came out taller than what it was written to hold
/// — a cell stretched over its row, or one the page gave a height to.
fn content_bottom(b: &LayoutBox) -> Option<f32> {
    let mut bottom = f32::NEG_INFINITY;
    for line in &b.lines {
        bottom = bottom.max(line.rect.bottom());
    }
    for c in &b.children {
        if out_of_flow(c) {
            continue;
        }
        bottom = bottom.max(c.rect.bottom());
        if let Some(inner) = content_bottom(c) {
            bottom = bottom.max(inner);
        }
    }
    (bottom != f32::NEG_INFINITY).then_some(bottom)
}

/// What one cell asks of the row it stands in so that it can ride the row's baseline (§17.5.3): how
/// far down from the top of the row the cell's first line is set, how far down the cell's content
/// reaches, and what the cell carries below that content down to the bottom of the box its row gives
/// it — the border, the padding and the margin under it.
///
/// Both passes that ask the question measure from the top of the row: the one that places a row lays
/// its cells at the row's own `y` and takes it back off these two figures, and the one that measures
/// them lays the same cell at `0` for nothing to be taken off.
#[derive(Clone, Copy, Debug)]
struct Reach {
    first: f32,
    ink: f32,
    below: f32,
}

/// §17.5.3: "The maximum distance between the top of the cell box and the baseline over all cells
/// that have 'vertical-align: baseline' is used to set the baseline of the row", and a row's MIN
/// "depends on cell box heights and cell box alignment (much like the calculation of a line box
/// height)" — the line box's rule for growing a box once what is aligned in it has asked for more
/// room than it has. So a cell that cannot be brought down to the baseline the row sets is not left
/// clamped at the bottom of a box too short for it: the row is grown by the most any one of
/// `reaches` is short of, `row_box` being how far down the tallest box in the row reaches as the
/// asking pass measures it.
///
/// A row nothing rides — one with no words in it, or one whose every cell was told to stand somewhere
/// else — is grown by nothing.
fn baseline_growth(row_box: f32, reaches: &[Reach]) -> f32 {
    let Some(base) = reaches.iter().map(|r| r.first).reduce(f32::max) else {
        return 0.0;
    };
    reaches
        .iter()
        // How far the cell's words have to come down, less the room the row already has below them:
        // from the bottom of its content to the bottom of the box the row would give it.
        .map(|r| (base - r.first - (row_box - r.below - r.ink)).max(0.0))
        .fold(0.0, f32::max)
}

/// Move what a box holds down inside itself, leaving the box where it stands. The rectangle,
/// the background, the border and the pointer belong to the cell as its row made it, and
/// `vertical-align` moves only the words within that (§17.5.3). A box the positioning pass
/// placed does not ride along, for the same reason [`shift_children`] leaves one alone
/// inside a relatively offset block.
fn shift_content(b: &mut LayoutBox, dy: f32) {
    for line in &mut b.lines {
        line.rect = line.rect.translate(0.0, dy);
    }
    shift_children(&mut b.children, 0.0, dy);
    // What the subtree paints came down with it. `painted` is a bound rather than a fit, so
    // it grows to hold both where the words were and where they now stand.
    let mut painted = b.painted;
    for line in &b.lines {
        painted = painted.union(&line.rect);
    }
    for c in &b.children {
        painted = painted.union(&c.painted);
    }
    b.painted = painted;
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use frits_css::{StyleEngine, Stylesheet};

    /// The reset every test wants: none of the UA sheet's margins or padding in
    /// the way, so the numbers below are the formatting model's doing alone.
    /// What every test in here starts from: the margins, padding and borders the
    /// user-agent sheet owes the common elements, and the 2px gap it owes a `<table>`,
    /// all taken back out. What a test is about is what its own sheet says, and a test
    /// that is about the gap asks for one — or, in the cascade's own tests, reads the
    /// 2px straight off the sheet.
    ///
    /// The cell's `padding: 1px` is deliberately *not* taken back out. A table laid out with
    /// no cell padding at all is a table no page writes, and leaving it in is what caught two
    /// mistakes here: a row that stretched its cells to the row's *content* height and so left
    /// every padded cell a pixel short of the row it painted, and columns measured in the
    /// cells' content box, which let each cell lean 2px past its own edge.
    const RESET: &str =
        "html,body,div,p,span,pre{margin:0;padding:0;border:0}table{border-spacing:0}";

    /// Parse, style and lay out `html` in a viewport `w` wide.
    fn layout(html: &str, css: &str, w: f32) -> (Document, LayoutBox, FlowStats) {
        let mut doc = frits_html::parse(html).doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(&format!("{RESET}{css}")));
        eng.restyle(&mut doc);
        let mut text = TextMeasurer::new();
        let (root, stats) = layout_flow(&doc, Sz { w, h: 800.0 }, &mut text);
        (doc, root, stats)
    }

    fn find(b: &LayoutBox, n: NodeId) -> Option<&LayoutBox> {
        if b.node == Some(n) {
            return Some(b);
        }
        b.children.iter().find_map(|c| find(c, n))
    }

    fn node_of(doc: &Document, id: &str) -> NodeId {
        let atom = doc.lookup(id).expect("id was interned while parsing");
        doc.element_by_id(atom).expect("element with that id")
    }

    /// The box generated by `id="…"` — how a test names the thing it measures.
    fn by_id<'a>(b: &'a LayoutBox, doc: &Document, id: &str) -> &'a LayoutBox {
        find(b, node_of(doc, id)).unwrap_or_else(|| panic!("no box for #{id}"))
    }

    /// Every box generated by `id="…"`, which for an inline crossing a line is
    /// one per fragment.
    fn fragments(b: &LayoutBox, doc: &Document, id: &str, out: &mut Vec<Rect>) {
        let want = node_of(doc, id);
        if b.node == Some(want) {
            out.push(b.rect);
        }
        for c in &b.children {
            fragments(c, doc, id, out);
        }
    }

    fn texts(b: &LayoutBox, out: &mut Vec<Rect>) {
        if b.kind == BoxKind::Text {
            out.push(b.rect);
        }
        for c in &b.children {
            texts(c, out);
        }
    }

    /// The words a box renders, in its own text or in any leaf box under it — what a reader sees
    /// inside the border of the box `id="…"`, run together as one string.
    fn shown(b: &LayoutBox, doc: &Document, id: &str) -> String {
        let mut out = String::new();
        gather(by_id(b, doc, id), &mut out);
        out
    }

    fn gather(b: &LayoutBox, out: &mut String) {
        if let Some(text) = &b.text {
            out.push_str(text);
        }
        for c in &b.children {
            gather(c, out);
        }
    }

    #[test]
    fn closed_details_render_only_the_first_summary() {
        let html = "<details id=d><summary id=first>Summary</summary><div id=body>Body</div><summary id=second>Second</summary></details>";
        let (closed_doc, closed_root, _) = layout(
            html,
            "details,summary,div{margin:0;padding:0;border:0}",
            400.0,
        );
        assert!(find(&closed_root, node_of(&closed_doc, "body")).is_none());
        assert!(find(&closed_root, node_of(&closed_doc, "second")).is_none());
        assert_eq!(shown(&closed_root, &closed_doc, "d"), "Summary");

        let (open_doc, open_root, _) = layout(
            "<details id=d open><summary id=first>Summary</summary><div id=body>Body</div><summary id=second>Second</summary></details>",
            "details,summary,div{margin:0;padding:0;border:0}",
            400.0,
        );
        assert!(find(&open_root, node_of(&open_doc, "body")).is_some());
        assert!(find(&open_root, node_of(&open_doc, "second")).is_some());
        assert!(
            by_id(&open_root, &open_doc, "d").rect.h > by_id(&closed_root, &closed_doc, "d").rect.h,
            "opening details adds the formerly hidden content to its height"
        );
    }

    /// A border's weight is a `<line-width>`, and an `em` of one is weighed by the font of the box
    /// the border is drawn round. The cascade settles that font one declaration at a time, so the
    /// width travels to the layout as a `Length` and is measured there — which is what makes the
    /// order of two declarations nothing to a box's own geometry.
    #[test]
    fn a_border_measures_its_em_by_the_box_it_is_drawn_round() {
        let framed = |decl: &str| {
            let build = |font_first: bool| {
                let css = if font_first {
                    format!("font-size:20px;{decl}")
                } else {
                    format!("{decl};font-size:20px")
                };
                let (doc, root, _) = layout(
                    "<div id=a>word</div>",
                    &format!("#a{{border-style:solid;{css}}}"),
                    400.0,
                );
                by_id(&root, &doc, "a").content()
            };
            let before = build(false);
            assert_eq!(
                build(true),
                before,
                "`{decl}` written on either side of the font it is weighed by"
            );
            before
        };

        // One em of this box's own 20px font stands twenty out on every side, and the page was
        // reset to no margin, so the content box begins one border-width in from the frame.
        let weighed = framed("border-width:1em");
        assert_eq!(weighed.x, 20.0, "twenty of the box's own font");
        assert_eq!(weighed.w, 360.0, "and the same weight off the further side");
        // A sum keeps each term for its own reference, and the pixels beside the em are only ever
        // pixels.
        let summed = framed("border-width:calc(1em + 4px)");
        assert_eq!(summed.x, 24.0);
        assert_eq!(summed.w, 352.0);
        // The three keywords are figures, and stay figures whatever the font says.
        let thick = framed("border-width:thick");
        assert_eq!(thick.x, 5.0, "`thick` is five pixels at any font size");
        // `rem` is the root's, settled before this box's own font was ever written down.
        let rooted = framed("border-width:2rem");
        assert_eq!(rooted.x, 32.0, "two of the root's 16, not of the box's 20");
    }

    /// Whether a click at `(x, y)` reaches the box `id="…"` generated.
    fn clicked(root: &LayoutBox, doc: &Document, id: &str, x: f32, y: f32) -> bool {
        let want = node_of(doc, id);
        let mut out = Vec::new();
        root.hit_test(x, y, &mut out);
        out.contains(&want)
    }

    /// How far toward the front of the hit chain a click found `id="…"` — 0 is
    /// what the click lands on. The chain is in paint order, so this is how a
    /// test says "the float is over the block behind it" without recounting rects.
    fn depth(root: &LayoutBox, doc: &Document, id: &str, x: f32, y: f32) -> usize {
        let want = node_of(doc, id);
        let mut out = Vec::new();
        root.hit_test(x, y, &mut out);
        out.iter()
            .position(|n| *n == want)
            .unwrap_or_else(|| panic!("#{id} took no click at ({x}, {y}): {out:?}"))
    }

    /// What a box holds, for the failure message that has to say which children
    /// turned up rather than how many.
    fn box_tags(b: &LayoutBox) -> Vec<(BoxKind, Rect)> {
        b.children.iter().map(|c| (c.kind, c.rect)).collect()
    }

    #[test]
    fn a_float_takes_the_click_over_the_block_it_intrudes_on() {
        // A float paints over the backgrounds of the blocks it intrudes on, so the
        // click on the ground they share belongs to it — even though `#box`, which
        // merely sits under it, was written second.
        let (doc, root, _) = layout(
            "<div id=f></div><div id=box></div>",
            "#f{float:left;width:40px;height:40px}#box{height:60px}",
            400.0,
        );
        let f = by_id(&root, &doc, "f");
        let box_ = by_id(&root, &doc, "box");
        assert_eq!((f.rect.x, f.rect.w, f.rect.h), (0.0, 40.0, 40.0));
        assert_eq!(box_.rect.y, 0.0, "a float does not push the block down");
        assert_eq!(
            depth(&root, &doc, "f", 10.0, 10.0),
            0,
            "the float is what is on top"
        );
        assert_eq!(
            depth(&root, &doc, "box", 10.0, 10.0),
            1,
            "the block is behind it"
        );
        // Past the float's edge the block is the only thing there.
        assert_eq!(depth(&root, &doc, "box", 300.0, 10.0), 0);
    }

    #[test]
    fn a_relative_box_takes_the_click_over_the_float() {
        // `position: relative` stacks even with `z-index: auto` — that is the usual
        // trick for lifting a box clear of a float it overlaps — so the float that
        // was written first is the one that ends up behind.
        let (doc, root, _) = layout(
            "<div id=f></div><div id=rel></div>",
            "#f{float:left;width:40px;height:40px}#rel{position:relative;height:60px}",
            400.0,
        );
        let (f, rel) = (by_id(&root, &doc, "f"), by_id(&root, &doc, "rel"));
        assert_eq!((f.rect.y, rel.rect.y, rel.rect.h), (0.0, 0.0, 60.0));
        assert_eq!(
            depth(&root, &doc, "rel", 10.0, 10.0),
            0,
            "the positioned box is on top"
        );
        assert_eq!(depth(&root, &doc, "f", 10.0, 10.0), 1);
    }

    #[test]
    fn text_takes_the_click_over_the_float_pulled_up_under_it() {
        // Inline content paints above floats — that is what keeps the words beside
        // one readable — so where the two overlap the click goes to the inline box.
        let (doc, root, _) = layout(
            "<p id=p><a id=l>x</a><span id=f></span></p>",
            "#l{display:inline-block;width:40px;height:20px}\
             #f{float:left;width:40px;height:20px;margin-top:-20px}",
            400.0,
        );
        let l = by_id(&root, &doc, "l");
        let f = by_id(&root, &doc, "f");
        assert_eq!(
            l.rect, f.rect,
            "the float was pulled up over the inline box"
        );
        assert_eq!(
            depth(&root, &doc, "l", 10.0, 5.0),
            0,
            "the inline is over the float"
        );
        assert_eq!(depth(&root, &doc, "f", 10.0, 5.0), 1);
    }

    #[test]
    fn the_higher_z_index_takes_the_click() {
        // Two positioned boxes over the same ground: `z-index` decides which one is
        // on top, not which one the markup wrote last.
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div>",
            "#a,#b{position:absolute;left:0;top:0;width:40px;height:40px}\
             #a{z-index:5}#b{z-index:1}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect, by_id(&root, &doc, "b").rect);
        assert_eq!(
            depth(&root, &doc, "a", 10.0, 10.0),
            0,
            "`#a` wins despite being first"
        );
        assert_eq!(depth(&root, &doc, "b", 10.0, 10.0), 1);
    }

    #[test]
    fn a_negative_z_index_sinks_behind_the_block_flow() {
        // A negative `z-index` puts a positioned box behind the in-flow content of
        // its containing block, so the block takes the click.
        let (doc, root, _) = layout(
            "<div id=box></div><div id=neg></div>",
            "#box{height:60px}#neg{position:absolute;left:0;top:0;width:40px;height:40px;z-index:-1}",
            400.0,
        );
        assert!(
            by_id(&root, &doc, "neg").rect.contains(10.0, 10.0),
            "both boxes cover the point"
        );
        assert_eq!(
            depth(&root, &doc, "box", 10.0, 10.0),
            0,
            "the flow is over the negative box"
        );
        assert!(
            depth(&root, &doc, "neg", 10.0, 10.0) > 0,
            "`#neg` sits at the back"
        );
    }

    #[test]
    fn a_negative_child_loses_the_click_to_the_box_it_sinks_behind() {
        // A negative `z-index` does not just put a box behind its siblings: under a
        // parent that does not form a stacking context it goes behind the parent's
        // own background too, so the parent answers the click it covers.
        let (doc, root, _) = layout(
            "<div id=box><div id=neg></div></div>",
            "#box{position:relative;width:40px;height:40px}\
             #neg{position:absolute;left:5px;top:5px;width:20px;height:20px;z-index:-1}",
            400.0,
        );
        assert!(
            by_id(&root, &doc, "neg").rect.contains(10.0, 10.0),
            "the point is inside the child, not just the parent"
        );
        assert_eq!(
            depth(&root, &doc, "box", 10.0, 10.0),
            0,
            "the parent paints over its own negative child"
        );
        assert!(
            depth(&root, &doc, "neg", 10.0, 10.0) > 1,
            "`#neg` is behind everything that paints over it"
        );
    }

    #[test]
    fn a_stacking_context_keeps_the_click_on_its_negative_child() {
        // Give the parent a resolved `z-index` and it becomes a stacking context:
        // the negative child now paints over the context root's background, so the
        // deepest box wins the click again.
        let (doc, root, _) = layout(
            "<div id=box><div id=neg></div></div>",
            "#box{position:relative;z-index:0;width:40px;height:40px}\
             #neg{position:absolute;left:5px;top:5px;width:20px;height:20px;z-index:-1}",
            400.0,
        );
        assert_eq!(
            depth(&root, &doc, "neg", 10.0, 10.0),
            0,
            "`#neg` is what the click lands on"
        );
        assert_eq!(depth(&root, &doc, "box", 10.0, 10.0), 1);
    }

    #[test]
    fn a_negative_buried_in_an_anonymous_wrapper_loses_the_click_too() {
        // The paint order sends the negative under the background of the element that
        // wraps it, and an anonymous block between them paints nothing — so the click
        // has to reach it last there as well.
        let (doc, root, _) = layout(
            "<div id=box><div id=neg></div><p id=x></p></div>",
            "#box{position:relative;width:40px;height:40px}\
             #neg{position:absolute;left:5px;top:5px;width:20px;height:20px;z-index:-1}#x{height:10px}",
            400.0,
        );
        assert_eq!(
            depth(&root, &doc, "box", 10.0, 10.0),
            0,
            "the wrapper takes the click it paints over"
        );
        assert!(
            depth(&root, &doc, "neg", 10.0, 10.0) > 1,
            "`#neg` is behind the wrapper it sank under"
        );
    }

    #[test]
    fn the_flex_item_with_the_larger_order_takes_the_click() {
        // Flex items are one sorted run and `order` leads it: the delegate
        // collects `#b` (order 0) before `#a` (order 2) and lays the row out in
        // that order, so `#a`'s negative left margin pulls it back over the
        // item the markup wrote first — and the sorted run puts it on top.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;width:60px;height:20px}\
             #a{width:30px;height:20px;order:2;margin-left:-30px}#b{width:30px;height:20px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "b").rect,
            "both items cover the same ground"
        );
        assert_eq!(
            depth(&root, &doc, "a", 10.0, 10.0),
            0,
            "the larger `order` is on top"
        );
        assert_eq!(depth(&root, &doc, "b", 10.0, 10.0), 1);
    }

    #[test]
    fn a_flex_item_stacks_on_its_z_index_alone() {
        // In block flow a `static` box's `z-index` is ignored; a flex item's is
        // not, so `#a` beats the item written after it without being positioned.
        // The overlap comes from `#b`'s negative left margin pulling it back
        // over `#a` in the row.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;width:60px;height:20px}\
             #a{width:30px;height:20px;z-index:1}#b{width:30px;height:20px;margin-left:-30px}",
            400.0,
        );
        assert_eq!(
            depth(&root, &doc, "a", 10.0, 10.0),
            0,
            "`z-index` stacked the static item"
        );
        assert_eq!(depth(&root, &doc, "b", 10.0, 10.0), 1);
    }

    #[test]
    fn block_children_stack_vertically() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div><div id=c></div>",
            "#a{height:30px}#b{height:20px}#c{height:10px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        let c = by_id(&root, &doc, "c");
        assert_eq!((a.rect.y, a.rect.h), (0.0, 30.0));
        assert_eq!((b.rect.y, b.rect.h), (30.0, 20.0));
        assert_eq!((c.rect.y, c.rect.h), (50.0, 10.0));
        // Block-level boxes fill the containing block, minus their own margins.
        assert_eq!((a.rect.x, a.rect.w), (0.0, 400.0));
    }

    #[test]
    fn adjacent_siblings_collapse_their_margins() {
        let (doc, root, _) = layout(
            "<p id=a></p><p id=b></p>",
            "#a,#b{height:10px;margin:20px 0}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        // The first box's own 20px escapes through `<p>`, `<body>` and `<html>`
        // to the viewport edge, so the page starts 20px down …
        assert_eq!(a.rect.y, 20.0);
        // … and between the boxes one 20px survives, not 20 + 20.
        assert_eq!(b.rect.y, 50.0);
        // The last bottom margin escapes the same way, so the root box holds
        // only the 10 + 20 + 10 between the two escaped edges.
        assert_eq!(root.rect.y, 20.0);
        assert_eq!(root.rect.h, 40.0);
    }

    #[test]
    fn negative_margins_pull_the_next_box_up() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div>",
            "#a{height:10px;margin-bottom:30px}#b{height:10px;margin-top:-10px}",
            400.0,
        );
        // max(30, -10) + min(0, 0) = 30: the pair still sits 30 apart.
        // max(30, -10) + min(30, -10) = 20: a negative margin still subtracts.
        assert_eq!(by_id(&root, &doc, "b").rect.y, 30.0);
    }

    #[test]
    fn a_parents_margin_takes_the_escape_of_its_children() {
        // 25px out of `<p>`, meeting the 10px on `<div>`: the larger wins, and
        // the pair moves by 25.
        let (doc, root, _) = layout(
            "<div id=d><p id=p></p></div><div id=next></div>",
            "#d{margin-top:10px}#p{height:20px;margin-top:25px}#next{height:10px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let p = by_id(&root, &doc, "p");
        let next = by_id(&root, &doc, "next");
        assert_eq!(d.rect.y, 25.0);
        assert_eq!(p.rect.y, 25.0);
        // None of the child's margin was added inside the parent.
        assert_eq!(d.rect.h, 20.0);
        assert_eq!(next.rect.y, 45.0);
    }

    #[test]
    fn border_or_padding_stops_the_escape() {
        let (doc, root, _) = layout(
            "<div id=d><p id=p></p></div>",
            "#d{padding-top:5px;border-top:3px solid}#p{height:20px;margin-top:25px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let p = by_id(&root, &doc, "p");
        assert_eq!(d.rect.y, 0.0);
        // 3 of border + 5 of padding + the 25 that now has to land inside us.
        assert_eq!(p.rect.y, 33.0);
        assert_eq!(d.rect.h, 53.0);
    }

    #[test]
    fn a_bfc_keeps_its_children_margins_home() {
        let (doc, root, _) = layout(
            "<div id=d><p id=p></p></div>",
            "#d{overflow:hidden}#p{height:20px;margin-top:25px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let p = by_id(&root, &doc, "p");
        assert_eq!(d.rect.y, 0.0);
        assert_eq!(p.rect.y, 25.0);
        assert_eq!(d.rect.h, 45.0);
    }

    #[test]
    fn display_none_generates_no_box() {
        let (doc, root, stats) = layout(
            "<div id=g></div><div id=b></div>",
            "#g{height:99px;display:none}#b{height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "b").rect.y, 0.0);
        assert!(find(&root, node_of(&doc, "g")).is_none());
        // `html`, `body` and `#b` — nothing for the hidden one.
        assert_eq!(stats.boxes, 3);
    }

    #[test]
    fn display_contents_splices_the_children_up() {
        let (doc, root, stats) = layout(
            "<div id=o><span id=m><div id=a></div><div id=b></div></span></div>",
            "#m{display:contents}#a,#b{height:10px}",
            400.0,
        );
        let o = by_id(&root, &doc, "o");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!((a.rect.y, b.rect.y, o.rect.h), (0.0, 10.0, 20.0));
        assert!(find(&root, node_of(&doc, "m")).is_none());
        // `html`, `body`, `#o` and the two children; the contents box is absent.
        assert_eq!(stats.boxes, 5);
    }

    #[test]
    fn auto_margins_centre_a_fixed_width_block() {
        let (doc, root, _) = layout(
            "<div id=a></div>",
            "#a{width:100px;height:10px;margin-left:auto;margin-right:auto}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.x, 150.0);
    }

    #[test]
    fn a_sized_block_starts_at_the_start_edge() {
        // Margins begin life at `0`, so what a width leaves over falls to the end
        // of the line; centring is something `margin: auto` has to be asked for.
        let (doc, root, _) = layout("<div id=a></div>", "#a{width:100px;height:10px}", 400.0);
        let a = by_id(&root, &doc, "a");
        assert_eq!((a.rect.x, a.rect.w), (0.0, 100.0));
        // The whole 300px of leftover is trailing margin, not split in half.
        assert_eq!(a.margin.w, 400.0);
    }

    #[test]
    fn padding_and_border_grow_the_border_box() {
        let (doc, root, _) = layout(
            "<div id=a>x</div>",
            "#a{width:100px;padding:10px;border:5px solid black}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!((a.rect.x, a.rect.w), (0.0, 130.0));
        // `border` is the box inside the painted edges, `padding` the content box.
        assert_eq!((a.border.x, a.border.w), (5.0, 120.0));
        assert_eq!((a.padding.x, a.padding.w), (15.0, 100.0));
    }

    #[test]
    fn percent_widths_resolve_against_the_containing_block() {
        // `box-sizing: content-box` is the default, so `width` *is* the content
        // box: padding sits outside it and the child's containing block stays 200.
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{width:200px;padding:0 20px}#i{width:50%;height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "i").rect.w, 100.0);
        // An auto width does shrink: 400 less the 2×20 of padding, so 50% is 180.
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{padding:0 20px}#i{width:50%;height:10px}",
            400.0,
        );
        let o = by_id(&root, &doc, "o");
        assert_eq!((o.rect.w, o.padding.w), (400.0, 360.0));
        assert_eq!(by_id(&root, &doc, "i").rect.w, 180.0);
    }

    #[test]
    fn absolute_finds_the_nearest_positioned_ancestor() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;top:5px;right:5px;width:20px;height:10px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // The containing block is `#o`'s padding box — 220 wide, the 200 of
        // content plus the padding that lives inside the border edge.
        assert_eq!((i.rect.x, i.rect.y), (195.0, 5.0));
        // And it is parented to its containing block, not to its DOM parent.
        let o = by_id(&root, &doc, "o");
        assert!(o
            .children
            .iter()
            .any(|c| c.node == Some(node_of(&doc, "i"))));
    }

    #[test]
    fn fixed_goes_to_the_viewport() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;left:100px;top:50px;width:100px;height:50px}\
             #i{position:fixed;top:20px;left:30px;width:20px;height:10px}",
            400.0,
        );
        // `#o` is positioned, and still ignored: the initial containing block is
        // the viewport, which starts at the page origin.
        assert_eq!(
            (
                by_id(&root, &doc, "i").rect.x,
                by_id(&root, &doc, "i").rect.y
            ),
            (30.0, 20.0)
        );
    }

    #[test]
    fn auto_offsets_fall_back_to_the_static_position() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;width:20px;height:10px}",
            400.0,
        );
        // No offsets at all: stay exactly where the flow would have put us.
        assert_eq!(
            (
                by_id(&root, &doc, "i").rect.x,
                by_id(&root, &doc, "i").rect.y
            ),
            (10.0, 10.0)
        );
    }

    #[test]
    fn relative_shifts_the_box_without_moving_the_flow() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div><div id=c></div>",
            "#a,#b,#c{height:10px}#b{position:relative;top:50px;left:30px}",
            400.0,
        );
        let (a, b, c) = (
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
            by_id(&root, &doc, "c"),
        );
        assert_eq!((a.rect.y, c.rect.y), (0.0, 20.0));
        // `#b` moved, and `#c` never noticed.
        assert_eq!((b.rect.x, b.rect.y), (30.0, 60.0));
    }

    #[test]
    fn a_static_box_ignores_its_insets() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div><div id=c></div>",
            "#a,#b,#c{height:10px}#b{position:static;top:50px;left:30px}",
            400.0,
        );
        let (a, b, c) = (
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
            by_id(&root, &doc, "c"),
        );
        // §9.4.3 gives the insets to a relatively positioned box alone: a static
        // one keeps its flow place, and the insets it wears are not applied.
        assert_eq!((a.rect.y, b.rect.y, c.rect.y), (0.0, 10.0, 20.0));
        assert_eq!((b.rect.x, b.rect.y), (0.0, 10.0));
    }

    #[test]
    fn a_relative_offset_is_the_inset_alone() {
        let (doc, root, _) = layout(
            "<div id=o><div id=p></div></div>",
            "#o{width:400px}#p{position:relative;width:50px;height:10px;\
             margin-left:20px;left:10px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        // The margin is already part of the static position (x = 20), and §9.4.3
        // adds the inset to it rather than trading it against the margin.
        assert_eq!(p.rect.x, 30.0);
        // The margin box travels with the paint, it is not left behind.
        assert_eq!(p.margin.x, 10.0);
    }

    #[test]
    fn left_wins_over_right_for_a_relative_box() {
        let (doc, root, _) = layout(
            "<div id=o><div id=p></div></div>",
            "#o{width:400px}#p{position:relative;width:50px;height:10px;\
             left:10px;right:40px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "p").rect.x, 10.0);
    }

    #[test]
    fn right_only_pushes_a_relative_box_left() {
        let (doc, root, _) = layout(
            "<div id=o><div id=p></div></div>",
            "#o{width:400px}#p{position:relative;width:50px;height:10px;right:40px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "p").rect.x, -40.0);
    }

    #[test]
    fn relative_insets_resolve_against_the_containing_block() {
        let (doc, root, _) = layout(
            "<div id=o><div id=p></div></div>",
            "#o{width:400px;height:200px}#p{position:relative;width:50px;height:10px;\
             left:10%;top:25%}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        assert_eq!((p.rect.x, p.rect.y), (40.0, 50.0));
    }

    #[test]
    fn out_of_flow_overflow_extends_the_page() {
        let (doc, root, stats) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;height:20px}\
             #i{position:absolute;top:40px;left:0;width:10px;height:20px}",
            400.0,
        );
        // Out of flow, so it does not make `#o` any taller…
        assert_eq!(by_id(&root, &doc, "o").rect.h, 20.0);
        // …nor the root box: it is the scrollable overflow region that grows.
        assert_eq!(root.rect.h, 20.0);
        assert_eq!(stats.scroll.h, 60.0);
    }

    #[test]
    fn a_clipper_keeps_its_overflow_as_scroll_height() {
        let (doc, root, _) = layout(
            "<div id=d><div id=c></div></div>",
            "#d{height:20px;overflow:hidden}#c{height:100px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        assert_eq!(d.rect.h, 20.0);
        assert_eq!(d.scroll_height, 100.0);
    }

    #[test]
    fn text_wraps_into_line_boxes() {
        let (doc, root, stats) = layout(
            "<div id=d>one two three four five</div>",
            "#d{width:60px;line-height:20px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        assert!(d.lines.len() >= 2, "expected the run to wrap");
        // Every line is one strut tall, and the lines tile downwards from the top.
        for (i, line) in d.lines.iter().enumerate() {
            assert_eq!((line.rect.y, line.rect.h), (20.0 * i as f32, 20.0));
            assert!(
                line.rect.w <= 60.0,
                "line overflows its box: {:?}",
                line.rect
            );
        }
        assert_eq!(d.rect.h, 20.0 * d.lines.len() as f32);
        // Each word fragment also carries the line it landed on, so the pass
        // counts more line boxes than the block has.
        assert!(stats.line_boxes >= d.lines.len());
    }

    /// §CSS-TEXT-4: `text-wrap: nowrap` is the breaker's second refusal — the
    /// first being `white-space: nowrap` — so a narrow box holds the run on one
    /// line and lets it overflow, rather than breaking it at a word gap.
    #[test]
    fn nowrap_leaves_the_run_on_one_line() {
        let (doc, root, _) = layout(
            "<div id=d>one two three four five</div>",
            "#d{width:60px;line-height:20px;text-wrap:nowrap}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        assert_eq!(d.lines.len(), 1, "nowrap leaves the breaker no second line");
        assert_eq!(d.rect.h, 20.0, "the one line is the whole box");
    }

    /// §CSS21 §10.8 keeps a `<number>` line-height the number it is, so every box it reaches
    /// multiplies its *own* size. `line-height: 1.5` is how the property is usually written, and a
    /// nested change of size used to find the box above's pixels waiting for it: a 10px block under
    /// a 40px one of `line-height: 2` was laid out on 80px lines.
    #[test]
    fn a_line_height_number_is_still_a_ratio_wherever_it_lands() {
        let (doc, root, _) = layout(
            "<div id=d><div id=i>text</div></div>",
            "#d{font-size:40px;line-height:2}#i{font-size:10px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "i").rect.h,
            20.0,
            "two lines' worth of the box's own 10px, not the 80px its parent measures"
        );
    }

    /// A length line-height is the other shape and inherits the other way: it has computed to an
    /// absolute length on the box it was written on, so the box below takes that many pixels
    /// instead of weighing the `em` again off its own smaller font. The order of the two
    /// declarations that decide the figure is said to be irrelevant here, and now is.
    #[test]
    fn a_line_height_length_arrives_below_as_the_pixels_it_computed_to() {
        for css in [
            "#d{font-size:40px;line-height:2em}#i{font-size:10px}",
            "#d{line-height:2em;font-size:40px}#i{font-size:10px}",
        ] {
            let (doc, root, _) = layout("<div id=d><div id=i>text</div></div>", css, 400.0);
            assert_eq!(
                by_id(&root, &doc, "i").rect.h,
                80.0,
                "{css}: the 80px the length computed to above, and not 2em of this box's own 10px — \
                 while the two orders of the parent's declarations are now said nothing of"
            );
        }
    }

    /// A tracking is weighed by the font the box ends up wearing, so the order of the two declarations
    /// that decide it cannot be allowed to decide it: `letter-spacing` before `font-size` spaces the
    /// letters by the size the block settles on, exactly as the other order does.
    #[test]
    fn a_letter_spacing_written_before_its_own_size_spaces_as_much_as_after_it() {
        let word = "<div id=d>letters</div>";
        let tracked = |css| {
            let (doc, root, _) = layout(word, css, 400.0);
            let mut rects = Vec::new();
            texts(by_id(&root, &doc, "d"), &mut rects);
            rects[0].w
        };
        let before = tracked("#d{letter-spacing:1em;font-size:30px}");
        let after = tracked("#d{font-size:30px;letter-spacing:1em}");
        assert_eq!(
            before, after,
            "one `em` of the 30px the block settles on, whichever declaration came first"
        );
        assert_eq!(
            before,
            tracked("#d{font-size:30px;letter-spacing:30px}"),
            "and the `em` was weighed by that 30px rather than by the 16px the box started with"
        );
    }

    /// A box below inherits the distance a `letter-spacing` computed to rather than the term it was
    /// written as — §CSS-TEXT-3 §7.2 makes the absolute length the computed value — so a 10px box
    /// under a `.5em` of 40px spaces by 20px, the same as one that wrote the `20px` down itself.
    #[test]
    fn an_inherited_letter_spacing_arrives_as_the_distance_and_not_the_term() {
        let word = "<div id=d><div id=i>letters</div></div>";
        let tracked = |css| {
            let (doc, root, _) = layout(word, css, 400.0);
            let mut rects = Vec::new();
            texts(by_id(&root, &doc, "i"), &mut rects);
            rects[0].w
        };
        let under = tracked("#d{font-size:40px;letter-spacing:.5em}#i{font-size:10px}");
        assert_eq!(
            under,
            tracked("#d{font-size:40px}#i{font-size:10px;letter-spacing:20px}"),
            "the 20px the paragraph measured, not 5px of the small box's own font"
        );
    }

    /// The gap between two words is the font's own space plus the distance `word-spacing` asks for
    /// (§CSS-TEXT-4 §8.1: extra spacing "in addition to the intrinsic inter-word spacing defined by
    /// the font"), so widening the property by twenty pixels widens every gap by twenty pixels and
    /// by nothing else.
    #[test]
    fn a_word_spacing_widens_every_gap_by_just_what_it_asked() {
        let page = "<div id=d>aa bb cc</div>";
        let gaps = |css: &str| {
            let (doc, root, _) = layout(page, css, 400.0);
            let mut rects = Vec::new();
            texts(by_id(&root, &doc, "d"), &mut rects);
            assert_eq!(rects.len(), 3, "the three words of the run");
            (1..rects.len())
                .map(|i| rects[i].x - (rects[i - 1].x + rects[i - 1].w))
                .sum::<f32>()
        };
        let tight = gaps("#d{font-size:16px}");
        let loose = gaps("#d{font-size:16px;word-spacing:20px}");
        assert!(
            (loose - tight - 40.0).abs() < 0.01,
            "two gaps widened by 20px each: {tight} → {loose}"
        );
    }

    /// A gap wide enough that the two words no longer share a line sends the second to the next one:
    /// the breaker compares the widened gap against the room that is left, and §8.1's extra spacing
    /// is part of what the gap carries.
    #[test]
    fn a_word_spacing_wide_enough_sends_the_second_word_to_its_own_line() {
        let page = "<div id=d>aa bb</div>";
        let lines = |css: &str| {
            let (doc, root, _) = layout(page, css, 400.0);
            by_id(&root, &doc, "d").lines.len()
        };
        let tight = lines("#d{width:60px;font-size:16px}");
        let loose = lines("#d{width:60px;font-size:16px;word-spacing:80px}");
        assert_eq!(
            tight, 1,
            "the two words share a line at the font's own spacing"
        );
        assert!(
            loose >= 2,
            "80px of extra spacing does not fit what is left of the line"
        );
    }

    /// A tracking is weighed by the font the box ends up wearing, and so is a word gap: the order of
    /// the two declarations that decide it cannot be allowed to decide it — §CSS-TEXT-4 §8.1 weighs
    /// the length by the used font-size, and the used font-size is the size the block settles on.
    #[test]
    fn a_word_spacing_written_before_its_own_size_spaces_as_much_as_after_it() {
        let page = "<div id=d>aa bb</div>";
        let gap = |css: &str| {
            let (doc, root, _) = layout(page, css, 400.0);
            let mut rects = Vec::new();
            texts(by_id(&root, &doc, "d"), &mut rects);
            rects[1].x - (rects[0].x + rects[0].w)
        };
        let before = gap("#d{word-spacing:1em;font-size:30px}");
        let after = gap("#d{font-size:30px;word-spacing:1em}");
        assert_eq!(
            before, after,
            "one `em` of the 30px the block settles on, whichever declaration came first"
        );
        assert_eq!(
            before,
            gap("#d{font-size:30px;word-spacing:30px}"),
            "and the `em` was weighed by that 30px rather than by the 16px the box started with"
        );
    }

    /// A box below inherits the distance a `word-spacing` computed to rather than the term it was
    /// written as — §CSS-TEXT-4 §8.1 computes it to "an absolute length and/or a percentage" — so a
    /// 10px box under a `.5em` of 40px spaces its words by 20px, the same as one that wrote the
    /// `20px` down itself.
    #[test]
    fn an_inherited_word_spacing_arrives_as_the_distance_and_not_the_term() {
        let page = "<div id=d><div id=i>aa bb</div></div>";
        let gap = |css: &str| {
            let (doc, root, _) = layout(page, css, 400.0);
            let mut rects = Vec::new();
            texts(by_id(&root, &doc, "i"), &mut rects);
            rects[1].x - (rects[0].x + rects[0].w)
        };
        let under = gap("#d{font-size:40px;word-spacing:.5em}#i{font-size:10px}");
        assert_eq!(
            under,
            gap("#d{font-size:40px}#i{font-size:10px;word-spacing:20px}"),
            "the 20px the paragraph measured, not 5px of the small box's own font"
        );
    }

    #[test]
    fn text_align_moves_the_line_without_moving_the_box() {
        let (doc, root, _) = layout("<div id=d>ab</div>", "#d{width:200px}", 400.0);
        let mut left = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut left);
        let w = left[0].w;

        let (doc, root, _) = layout(
            "<div id=d>ab</div>",
            "#d{width:200px;text-align:center}",
            400.0,
        );
        let mut centred = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut centred);
        assert_eq!(centred[0].x, (200.0 - w) / 2.0);

        let (doc, root, _) = layout(
            "<div id=d>ab</div>",
            "#d{width:200px;text-align:right}",
            400.0,
        );
        let mut right = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut right);
        assert_eq!(right[0].x, 200.0 - w);
        // The block itself never moved.
        assert_eq!(by_id(&root, &doc, "d").rect.x, 0.0);
    }

    /// The first box in the subtree that owns line boxes. A run of text beside a
    /// float gets its own anonymous block, so the lines are not on the block the
    /// markup names.
    fn line_owner(b: &'_ LayoutBox) -> Option<&'_ LayoutBox> {
        if !b.lines.is_empty() {
            return Some(b);
        }
        b.children.iter().find_map(line_owner)
    }

    #[test]
    fn a_float_leaves_the_line_to_wrap_around_it() {
        let (doc, root, _) = layout(
            "<div id=b><div id=f></div>one two</div>",
            "#b{width:400px}#f{float:left;width:100px;height:40px}",
            400.0,
        );
        let b = by_id(&root, &doc, "b");
        // The block itself still spans the full width…
        assert_eq!(b.rect.w, 400.0);
        // …only its line boxes start to the right of the float.
        let lines = line_owner(b).expect("a line box");
        assert_eq!(lines.lines.len(), 1);
        assert_eq!(lines.lines[0].rect.x, 100.0);
        let mut run = Vec::new();
        texts(b, &mut run);
        assert_eq!(run[0].x, 100.0);
    }

    #[test]
    fn clear_drops_a_box_below_the_float() {
        let (doc, root, _) = layout(
            "<div id=f></div><div id=c></div>",
            "#f{float:left;width:100px;height:40px}#c{clear:both;height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "c").rect.y, 40.0);
    }

    #[test]
    fn clear_breaks_descend_below_floats_before_the_next_block() {
        let (doc, root, _) = layout(
            "<div id=b><div id=f></div>text<br class=clear><div id=after></div></div>",
            "#b{width:400px;line-height:20px}#f{float:left;width:100px;height:40px}\
             .clear{clear:both}#after{height:10px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "after").rect.y,
            40.0,
            "the break clears the float after finishing the text line"
        );

        let (doc, root, _) = layout(
            "<div id=b><div id=f></div><br class=clear><div id=after></div></div>",
            "#b{width:400px;line-height:20px}#f{float:left;width:100px;height:40px}\
             .clear{clear:both}#after{height:10px}",
            400.0,
        );
        assert!(
            by_id(&root, &doc, "after").rect.y >= 40.0,
            "a standalone clearfix break also descends below the float"
        );
    }

    #[test]
    fn a_floated_span_leaves_the_line_it_sits_in() {
        let (doc, root, _) = layout(
            "<div id=b><span id=f>x</span>one two</div>",
            "#b{width:400px}#f{float:left;width:100px;height:40px}",
            400.0,
        );
        let b = by_id(&root, &doc, "b");
        let f = by_id(&root, &doc, "f");
        // `float` blockifies: the span leaves the line and becomes a floating box
        // (§9.7), so the text beside it starts at its right edge.
        assert_eq!((f.rect.x, f.rect.w, f.rect.h), (0.0, 100.0, 40.0));
        let lines = line_owner(b).expect("a line box");
        assert_eq!(lines.lines[0].rect.x, 100.0);
    }

    #[test]
    fn an_absolute_span_in_a_line_run_leaves_no_hole() {
        let (doc, root, _) = layout(
            "<div id=b>one <span id=a>x</span> two</div>",
            "#b{width:400px;line-height:20px}\
             #a{position:absolute;left:50px;top:200px;width:30px;height:10px}",
            400.0,
        );
        let b = by_id(&root, &doc, "b");
        let a = by_id(&root, &doc, "a");
        // Out of flow and blockified, so the line reads `one  two` with no gap
        // where the span was, and the box sits where its insets put it.
        assert_eq!((a.rect.x, a.rect.y), (50.0, 200.0));
        assert_eq!(b.lines.len(), 1);
        assert_eq!(b.rect.h, 20.0);
    }

    #[test]
    fn whitespace_only_content_makes_no_line() {
        let (doc, root, _) = layout(
            "<div id=d>   </div>",
            "#d{width:400px;line-height:20px}",
            400.0,
        );
        // Nothing survives the collapse, so nothing is rendered — an empty line box
        // here would put a strut-tall gap in every element that holds a space.
        let d = by_id(&root, &doc, "d");
        assert_eq!(d.lines.len(), 0);
        assert_eq!(d.rect.h, 0.0);
    }

    #[test]
    fn an_absolute_block_between_two_lines_of_text_keeps_them_as_one() {
        let (doc, root, _) = layout(
            "<div id=b>one<div id=a>x</div>two</div>",
            "#b{width:400px;line-height:20px}\
             #a{position:absolute;left:50px;top:200px;width:30px;height:10px}",
            400.0,
        );
        let b = by_id(&root, &doc, "b");
        // The absolutely positioned `<div>` is block-level but out of the flow, so
        // it does not force the text around it into two anonymous blocks.
        assert_eq!(b.lines.len(), 1);
        assert_eq!(b.rect.h, 20.0);
        assert_eq!(
            (
                by_id(&root, &doc, "a").rect.x,
                by_id(&root, &doc, "a").rect.y
            ),
            (50.0, 200.0)
        );
    }

    #[test]
    fn an_out_of_flow_box_between_blocks_needs_no_anonymous_block() {
        // The absolutely positioned `<div>` is blockified (§9.7) but takes no part
        // in the flow, so it neither needs a run of its own nor breaks the run it
        // sits in — and the indentation between the three siblings collapses away
        // with it. No anonymous block stands between the box and the container its
        // insets resolve against, and none of them loses or gains height.
        let (doc, root, _) = layout(
            "<div id=o>\n  <div id=a></div>\n  <div id=f></div>\n  <div id=b></div>\n</div>",
            "#o{position:relative;width:300px;padding:20px;border:5px solid #000;margin:30px}\
             #a{position:absolute;left:0;top:0;width:100px;height:60px}\
             #f{float:left;width:80px;height:60px}\
             #b{height:20px}",
            400.0,
        );
        let o = by_id(&root, &doc, "o");
        // A generated box carries no `NodeId`, which is how the layout tree says
        // "nobody styled this one" — `BoxKind` calls it a plain block.
        let made_up: Vec<Rect> = o
            .children
            .iter()
            .filter(|c| c.node.is_none())
            .map(|c| c.rect)
            .collect();
        assert!(
            made_up.is_empty(),
            "generated boxes among {:?}",
            box_tags(o)
        );
        // Anchored to `#o`'s *padding* box: inside its 5px border, one step outside
        // the content box its in-flow children get (§10.3.7).
        let a = by_id(&root, &doc, "a");
        assert_eq!((a.rect.x, a.rect.y), (35.0, 65.0));
        let f = by_id(&root, &doc, "f");
        assert_eq!((f.rect.x, f.rect.y), (55.0, 85.0));
        // The wrapper that used to appear here held a line box of its own, and
        // pushed the float and the block down by a line while it was at it.
        assert_eq!(o.rect.h, 20.0 + 40.0 + 10.0);
    }

    #[test]
    fn an_anonymous_block_borrows_no_box_from_its_parent() {
        // The wrapper that lets a run of text and a `<p>` share a container is not
        // a styled box: it does not indent itself by the parent's margin a second
        // time, and it is measured against the parent's content box rather than
        // grown to its border box (§9.4.2, §10.3.3).
        let (doc, root, _) = layout(
            "<div id=m>text<p id=p>x</p></div>",
            "#m{margin:30px;padding:20px;border:5px solid #000;width:300px}",
            400.0,
        );
        let m = by_id(&root, &doc, "m");
        assert_eq!((m.rect.x, m.rect.y, m.rect.w), (30.0, 60.0, 350.0));
        let anon = m
            .children
            .iter()
            .find(|c| c.node.is_none())
            .expect("an anonymous block for the text run");
        assert_eq!(
            anon.kind,
            BoxKind::Anonymous,
            "generated, not merely unlabelled"
        );
        assert!(
            !anon.is_element(),
            "and so nothing to paint, clip or stack of its own"
        );
        assert_eq!((anon.rect.x, anon.rect.y, anon.rect.w), (55.0, 85.0, 300.0));
        let p = by_id(&root, &doc, "p");
        assert_eq!((p.rect.x, p.rect.w), (55.0, 300.0));
    }

    #[test]
    fn an_anonymous_block_is_not_the_containing_block_it_seems_to_borrow() {
        // An absolutely positioned box written in the middle of a run of inline
        // content rides that run into its anonymous wrapper. The wrapper has no
        // `position` of its own, so it does not become the anchor: the insets
        // measure from the positioned ancestor's padding box, one box further out.
        let (doc, root, _) = layout(
            "<div id=o>text<div id=a></div><p id=p>x</p></div>",
            "#o{position:relative;width:300px;padding:20px;border:5px solid #000;margin:30px}\
             #a{position:absolute;left:10px;top:10px;width:50px;height:20px}",
            400.0,
        );
        let o = by_id(&root, &doc, "o");
        let wrapper = o
            .children
            .iter()
            .find(|c| c.node.is_none())
            .expect("expected the text run to be wrapped");
        assert_eq!(
            wrapper.kind,
            BoxKind::Anonymous,
            "generated, not merely unlabelled"
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!((a.rect.x, a.rect.y), (45.0, 75.0));
    }

    #[test]
    fn a_line_keeps_clear_of_a_floats_margin() {
        let (doc, root, _) = layout(
            "<div id=b><div id=f></div>one two</div>",
            "#b{width:400px}#f{float:left;width:100px;height:40px;margin-right:20px}",
            400.0,
        );
        let b = by_id(&root, &doc, "b");
        // Line boxes avoid the float's *margin* box, which is why the text starts
        // 20 past its right edge rather than on it (§9.5).
        let lines = line_owner(b).expect("a line box");
        assert_eq!(lines.lines[0].rect.x, 120.0);
    }

    #[test]
    fn adjacent_floats_keep_their_margins_apart() {
        let (doc, root, _) = layout(
            "<div id=b><div id=f></div><div id=g></div></div>",
            "#b{width:200px}#f{float:left;width:40px;height:40px;margin-right:10px}\
             #g{float:left;width:40px;height:40px}",
            400.0,
        );
        // The two margin boxes may touch but not overlap, so the gap holds.
        assert_eq!(by_id(&root, &doc, "g").rect.x, 50.0);
    }

    #[test]
    fn clear_lands_below_a_floats_bottom_margin() {
        let (doc, root, _) = layout(
            "<div id=b><div id=f></div><div id=c></div></div>",
            "#b{width:200px}#f{float:left;width:40px;height:40px;margin-bottom:20px}\
             #c{clear:both;width:10px;height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "c").rect.y, 60.0);
    }

    #[test]
    fn an_inline_span_reopens_on_every_line_it_crosses() {
        let (doc, root, _) = layout(
            "<div id=d><span id=s>one two three four five</span></div>",
            "#d{width:60px;line-height:20px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut frags = Vec::new();
        fragments(d, &doc, "s", &mut frags);
        // One fragment per line it touches, stacked downwards, each its own box.
        assert_eq!(frags.len(), d.lines.len());
        assert!(frags.len() >= 2);
        for pair in frags.windows(2) {
            assert!(pair[1].y > pair[0].y, "fragments out of order: {frags:?}");
        }
    }

    #[test]
    fn whitespace_collapses_and_br_breaks() {
        let (doc, root, _) = layout(
            "<div id=d>a   b\n  c<br>d</div>",
            "#d{width:200px;line-height:20px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let lines = line_owner(d).expect("line boxes");
        let mut run = Vec::new();
        texts(d, &mut run);
        // `"a   b\n  c"` collapses into one run of three words, then `<br>`
        // closes the line and `d` opens the next one.
        assert_eq!(lines.lines.len(), 2, "lines: {:?}", lines.lines);
        assert_eq!(run.len(), 4, "fragments: {run:?}");
        assert!(run[..3].iter().all(|r| r.y == 0.0), "{run:?}");
        assert!((run[3].y - 20.0).abs() < 0.01, "{run:?}");
        // Collapsed to `"a b c"`: the same run written with single spaces places
        // the same box.
        let (doc2, root2, _) = layout(
            "<div id=d>a b c<br>d</div>",
            "#d{width:200px;line-height:20px}",
            400.0,
        );
        let mut plain = Vec::new();
        texts(by_id(&root2, &doc2, "d"), &mut plain);
        assert_eq!(run, plain);
    }

    #[test]
    fn text_indent_shifts_only_the_first_line() {
        let (doc, root, _) = layout(
            "<div id=d>one two three four five</div>",
            "#d{width:60px;line-height:20px;text-indent:10px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut run = Vec::new();
        texts(d, &mut run);
        assert!(run.len() >= 3, "fragments: {run:?}");
        assert_eq!(run[0].x, 10.0, "the first line is indented");
        assert_eq!(run[1].x, 0.0, "the second line is not");
        // Indenting the first word eats into the room it has, so the run cannot
        // place more words than the unindented one does.
        let (doc2, root2, _) = layout(
            "<div id=d>one two three four five</div>",
            "#d{width:60px;line-height:20px}",
            400.0,
        );
        let mut plain = Vec::new();
        texts(by_id(&root2, &doc2, "d"), &mut plain);
        assert!(plain[0].x < run[0].x);
    }

    /// The indent is weighed by the font of the block it indents (§CSS21 §16.1), and that font is only
    /// settled once every declaration of the block has been read — so two declarations in one rule
    /// cannot be allowed to disagree about where the first line starts by the order they were written.
    #[test]
    fn an_indent_written_before_its_own_size_indents_as_much_as_after_it() {
        let page = "<div id=d>one two three four five</div>";
        let first_x = |css| {
            let (doc, root, _) = layout(page, css, 400.0);
            let mut run = Vec::new();
            texts(by_id(&root, &doc, "d"), &mut run);
            run[0].x
        };
        let before = first_x("#d{width:60px;line-height:20px;text-indent:1em;font-size:30px}");
        let after = first_x("#d{width:60px;line-height:20px;font-size:30px;text-indent:1em}");
        assert_eq!(
            before, after,
            "one `em` of the size the block settles on, whichever declaration came first"
        );
        assert_eq!(
            before, 30.0,
            "and the `em` was weighed by the 30px the block wears, not the 16px it started with"
        );
    }

    /// A block below inherits the distance the block above measured its term at, so a 10px block under a
    /// `2em` of 40px starts its first line 80px in — the same place as one that wrote the 80px down
    /// itself, and not 20px, which is what an `em` of its own smaller font would have come to.
    #[test]
    fn an_inherited_text_indent_arrives_as_the_distance_and_not_the_term() {
        let page = "<div id=d><div id=i>one two three four five</div></div>";
        let first_x = |css| {
            let (doc, root, _) = layout(page, css, 400.0);
            let mut run = Vec::new();
            texts(by_id(&root, &doc, "i"), &mut run);
            run[0].x
        };
        assert_eq!(
            first_x("#d{font-size:40px;text-indent:2em}#i{font-size:10px}"),
            80.0,
            "the 80px the outer block measured its `2em` at"
        );
        assert_eq!(
            first_x("#d{font-size:40px}#i{font-size:10px;text-indent:80px}"),
            80.0,
            "and the same distance written down as pixels"
        );
    }

    /// §16.1's percentage is a share of the containing block's width — one box up from the block
    /// that wears the indent — and not of the block's own content width, which padding and border
    /// have eaten into, nor of its font, which has no business with a share at all.
    #[test]
    fn a_percentage_indent_is_a_share_of_the_containing_block() {
        // A 400px container, a block with 40px of padding on every side: the indent is 10% of the
        // container's 400 — 40px — landing inside the padding, so the first word starts at 80.
        // Resolved against the block's 320px content width it would start at 72, and against its
        // font's 16px at 41.6.
        let (doc, root, _) = layout(
            "<div id=c><div id=d>one two three</div></div>",
            "#c{width:400px}#d{margin:0;padding:40px;text-indent:10%}",
            800.0,
        );
        let mut run = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut run);
        assert_eq!(
            run[0].x, 80.0,
            "10% of the 400px containing block, inside 40px of padding"
        );
    }

    /// How wide `s` is at the font size a page gets when nothing is said about its font — measured
    /// by the same measurer layout measures with, so a test can put a box between two widths
    /// instead of guessing what the font on this machine will make of the word.
    fn width_of(s: &str) -> f32 {
        let mut text = TextMeasurer::new();
        text.width(s, &FontSpec::default())
    }

    /// A word too wide for the line it stands on is the case `overflow-wrap` was written for. Left
    /// at `normal` it rides over the edge of the box; told `break-word` it is cut at the point the
    /// line runs out, and the pieces go down the page instead of across it (§CSS-TEXT-3 §5.4).
    #[test]
    fn a_word_too_wide_for_its_line_is_cut_when_the_page_asks() {
        let html = "<div id=d>supercalifragilistic</div>";

        let (doc, root, _) = layout(html, "#d{width:40px;line-height:20px}", 400.0);
        let d = by_id(&root, &doc, "d");
        let mut whole = Vec::new();
        texts(d, &mut whole);
        assert_eq!(whole.len(), 1, "one word, one fragment: {whole:?}");
        assert!(
            whole[0].right() > 40.0,
            "and it overflows its box: {:?}",
            whole[0]
        );
        assert_eq!(
            line_owner(d).expect("line boxes").lines.len(),
            1,
            "one line, however wide"
        );

        let (doc, root, _) = layout(
            html,
            "#d{width:40px;line-height:20px;overflow-wrap:break-word}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut pieces = Vec::new();
        texts(d, &mut pieces);
        assert!(pieces.len() > 1, "the word was cut into pieces: {pieces:?}");
        for p in &pieces {
            assert!(p.right() <= 40.5, "no piece escapes the 40px box: {p:?}");
        }
        // The pieces follow one another down the page. At this width a piece is a few letters, so
        // each takes the line to itself — which is what the line boxes have to agree with.
        let mut rows: Vec<f32> = pieces.iter().map(|p| p.y).collect();
        rows.dedup();
        assert_eq!(rows.len(), pieces.len(), "one piece to a line: {pieces:?}");
        let lines = &line_owner(d).expect("line boxes").lines;
        assert_eq!(
            lines.len(),
            pieces.len(),
            "and one line box apiece: {lines:?}"
        );
        assert_eq!(
            d.rect.h,
            20.0 * pieces.len() as f32,
            "the box grew to hold its own letters"
        );
    }

    /// What `break-word` will not do: cut a word a line of its own would have held just because
    /// this line has no room left for it. That word goes whole to the next line, and only
    /// `anywhere` — which sees a break opportunity between every two letters, room or no room —
    /// leaves a piece of it behind (§CSS-TEXT-3 §5.4).
    #[test]
    fn a_word_a_line_would_hold_is_only_cut_by_anywhere() {
        let word = "extraordinarily";
        let slack = 8.0;
        // The box is `slack` wider than the word, and the word arrives behind another one, so the
        // room left on the first line is smaller than the word by more than `slack`.
        assert!(
            width_of("one ") > slack,
            "the fixture needs `one ` to crowd `{word}` out"
        );
        let wide = (width_of(word) + slack).ceil();
        let css = format!("#d{{width:{wide}px;line-height:20px;overflow-wrap:");

        let (doc, root, _) = layout(
            "<div id=d>one extraordinarily</div>",
            &format!("{css}break-word}}"),
            400.0,
        );
        let mut whole = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut whole);
        assert_eq!(whole.len(), 2, "the long word stayed whole: {whole:?}");
        assert!(
            (whole[1].y - 20.0).abs() < 0.01,
            "and went to the line below: {whole:?}"
        );
        assert_eq!(whole[1].x, 0.0, "from the start of it: {whole:?}");

        let (doc, root, _) = layout(
            "<div id=d>one extraordinarily</div>",
            &format!("{css}anywhere}}"),
            400.0,
        );
        let mut cut = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut cut);
        assert!(
            cut.len() > 2,
            "`anywhere` cut the word rather than move it: {cut:?}"
        );
        assert_eq!(
            cut[1].y, 0.0,
            "its head finished the line it was reached on: {cut:?}"
        );
        assert!(cut[1].x > 0.0, "behind the word already there: {cut:?}");
        for p in &cut {
            assert!(p.right() <= wide + 0.5, "no piece escapes the box: {p:?}");
        }
    }

    /// A box that shrink-wraps its text — an `inline-block` riding a line — is only as narrow as
    /// the widest word its content holds, because a word was the smallest thing a line break could
    /// fall inside of. `overflow-wrap: anywhere` puts a break opportunity between every two
    /// characters of the word, so the box may then be as narrow as its widest letter; `break-word`
    /// leaves the word standing as the measure, since it cuts only where a line has run out, and a
    /// box sized to its content has not run out of anything (§CSS-TEXT-3 §5.4).
    #[test]
    fn anywhere_lets_a_box_that_wraps_its_text_shrink_to_one_letter() {
        let word = "supercalifragilistic";
        let wrapped = |v: &str| {
            let (doc, root, _) = layout(
                &format!("<div id=d><span id=i>{word}</span></div>"),
                &format!(
                    "#d{{width:60px;line-height:20px;overflow-wrap:{}}}#i{{display:inline-block}}",
                    v
                ),
                400.0,
            );
            let i = by_id(&root, &doc, "i");
            (i.rect.w, i.lines.len())
        };

        let word_w = width_of(word);
        assert!(
            word_w > 60.0,
            "the word must not fit the box it is written in"
        );

        let (whole_word, whole_word_lines) = wrapped("break-word");
        let (left_alone, left_alone_lines) = wrapped("normal");
        let (one_letter, one_letter_lines) = wrapped("anywhere");

        // Kept whole for sizing, the word is wider than the 60px the block offers, and
        // nothing inside has to be cut. `normal` sizes the same way; the property only
        // changes how narrow the box may get once `anywhere` is on it.
        assert!(
            (whole_word - word_w).abs() < 0.01,
            "break-word sizes to the word: {whole_word} vs {word_w}"
        );
        assert_eq!(
            whole_word_lines, 1,
            "nothing cut in a box as wide as its word"
        );
        assert!(
            (left_alone - whole_word).abs() < 0.01,
            "`normal` sizes to the word too: {left_alone} vs {whole_word}"
        );
        assert_eq!(left_alone_lines, 1, "and cuts nothing either");

        // Told anywhere, the box takes what the line offers instead, and the word is
        // cut to live inside it.
        assert!(
            (one_letter - 60.0).abs() < 0.01,
            "anywhere shrinks the box to the line: {one_letter}"
        );
        assert!(
            one_letter + 0.01 < whole_word,
            "the box shrank: {one_letter} vs {whole_word}"
        );
        assert!(
            one_letter_lines > 1,
            "the word is cut inside it: {one_letter_lines} lines"
        );
    }

    /// A word longer than one line keeps being cut until it runs out: `break-word` is not one
    /// break per word. And a single character has nothing inside it to break, so even the narrowest
    /// box in the world gets that character rather than nothing at all.
    #[test]
    fn a_word_is_cut_as_many_times_as_the_line_needs() {
        let (doc, root, _) = layout(
            "<div id=d>abcdefghijklmnopqrstuvwxyz</div>",
            "#d{width:24px;line-height:20px;overflow-wrap:break-word}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut pieces = Vec::new();
        texts(d, &mut pieces);
        assert!(
            pieces.len() >= 6,
            "a 24px line holds a couple of letters: {pieces:?}"
        );
        for p in &pieces {
            assert!(
                p.w > 0.0,
                "every line the word was cut across carries something: {p:?}"
            );
            assert!(p.right() <= 24.5, "and none of it out of the box: {p:?}");
        }
        // Narrower than one letter and there is nothing left to cut: each line takes the letter it
        // must have, rides over the edge with it, and moves on. Twenty-six letters, twenty-six
        // lines — none dropped, and no breaker stuck on a line it can never fill.
        let (doc, root, _) = layout(
            "<div id=d>abcdefghijklmnopqrstuvwxyz</div>",
            "#d{width:2px;line-height:20px;overflow-wrap:break-word}",
            400.0,
        );
        let mut lone = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut lone);
        assert_eq!(
            lone.len(),
            26,
            "one letter to a line, every letter kept: {lone:?}"
        );
        assert!(
            lone.iter().all(|p| p.w > 0.0),
            "and each line carries its letter: {lone:?}"
        );
    }

    /// What `break-all` does that `overflow-wrap: normal` does not: cut a word that merely does
    /// not fit what is left of *this* line. `word-break` answers before `overflow-wrap` —
    /// `break-all` puts a break opportunity between every two characters (§CSS-TEXT-3 §5.1) — so
    /// the word is cut where the line runs out and its tail goes down, where `normal` would have
    /// moved it whole to the next line. The deprecated `break-word` keyword cuts here too: it has
    /// the same effect as `overflow-wrap: anywhere` whatever the sheet says of that property, so
    /// it is cut even with `overflow-wrap: break-word` written beside it, which alone would have
    /// moved the word whole.
    #[test]
    fn break_all_cuts_a_word_the_line_has_no_room_for() {
        let word = "extraordinarily";
        let slack = 8.0;
        assert!(
            width_of("one ") > slack,
            "the fixture needs `one ` to crowd `{word}` out"
        );
        let wide = (width_of(word) + slack).ceil();

        // `normal` is the breaker's own answer: the word that does not fit what is left of the
        // line moves whole to the next, and no line is the narrower for the cut.
        let (doc, root, _) = layout(
            "<div id=d>one extraordinarily</div>",
            &format!("#d{{width:{wide}px;line-height:20px;word-break:normal}}"),
            400.0,
        );
        let mut whole = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut whole);
        assert_eq!(whole.len(), 2, "the long word stayed whole: {whole:?}");
        assert!(
            (whole[1].y - 20.0).abs() < 0.01,
            "and went to the line below: {whole:?}"
        );

        // Told `break-all`, the word is cut where the line runs out: its head finishes the line
        // it was reached on, and its tail goes down to the next.
        let (doc, root, _) = layout(
            "<div id=d>one extraordinarily</div>",
            &format!("#d{{width:{wide}px;line-height:20px;word-break:break-all}}"),
            400.0,
        );
        let mut cut = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut cut);
        assert!(
            cut.len() > 2,
            "`break-all` cut the word rather than move it: {cut:?}"
        );
        assert_eq!(
            cut[1].y, 0.0,
            "its head finished the line it was reached on: {cut:?}"
        );
        assert!(cut[1].x > 0.0, "behind the word already there: {cut:?}");
        for p in &cut {
            assert!(p.right() <= wide + 0.5, "no piece escapes the box: {p:?}");
        }

        // The deprecated keyword acts as `overflow-wrap: anywhere` whatever the sheet says of
        // that property: cut even with `overflow-wrap: break-word` written beside it, which
        // alone would have moved the word whole to the next line.
        let (doc, root, _) = layout(
            "<div id=d>one extraordinarily</div>",
            &format!("#d{{width:{wide}px;line-height:20px;word-break:break-word;overflow-wrap:break-word}}"),
            400.0,
        );
        let mut cut = Vec::new();
        texts(by_id(&root, &doc, "d"), &mut cut);
        assert!(
            cut.len() > 2,
            "the deprecated keyword cut the word rather than move it: {cut:?}"
        );
    }

    /// §5.1 takes `word-break`'s effects into account when computing intrinsic sizes, and
    /// `break-all`'s effect is a break opportunity between every two characters: a box that
    /// shrink-wraps the text may then be as narrow as its widest letter, exactly as
    /// `overflow-wrap: anywhere` lets one be.
    #[test]
    fn break_all_lets_a_box_that_wraps_its_text_shrink_to_one_letter() {
        let word = "supercalifragilistic";
        let wrapped = |v: &str| {
            let (doc, root, _) = layout(
                &format!("<div id=d><span id=i>{word}</span></div>"),
                &format!(
                    "#d{{width:60px;line-height:20px;word-break:{}}}#i{{display:inline-block}}",
                    v
                ),
                400.0,
            );
            let i = by_id(&root, &doc, "i");
            (i.rect.w, i.lines.len())
        };

        let word_w = width_of(word);
        assert!(
            word_w > 60.0,
            "the word must not fit the box it is written in"
        );

        let (left_alone, left_alone_lines) = wrapped("normal");
        let (one_letter, one_letter_lines) = wrapped("break-all");

        assert!(
            (left_alone - word_w).abs() < 0.01,
            "`normal` sizes to the word: {left_alone} vs {word_w}"
        );
        assert_eq!(left_alone_lines, 1, "and cuts nothing either");
        assert!(
            (one_letter - 60.0).abs() < 0.01,
            "break-all shrinks the box to the line: {one_letter}"
        );
        assert!(
            one_letter + 0.01 < word_w,
            "the box shrank: {one_letter} vs {word_w}"
        );
        assert!(
            one_letter_lines > 1,
            "the word is cut inside it: {one_letter_lines} lines"
        );
    }

    /// §CSS-TEXT-3 §5.1 / UAX #14: a run of CJK written without spaces is one atom to the
    /// tokenizer, but between two ideographs UAX #14 allows a break, so under `word-break: normal`
    /// the line is set from it across several lines rather than riding over the edge of the box.
    /// `keep-all` forbids exactly those letter-to-letter breaks, so the same run stays whole — the
    /// one thing the keyword was written to suppress (§5.1).
    #[test]
    fn a_cjk_run_wraps_under_normal_and_stays_whole_under_keep_all() {
        let run = "中文测试方法"; // six ideographs, no spaces between them
        let one = width_of("中");
        assert!(one > 0.0, "the default font must measure a CJK character");
        // A box two characters wide: the run cannot live on one line, and two are narrower than
        // all six, so `normal` must break the run and `keep-all` must not.
        let wide = (one * 2.0 + 1.0).ceil();
        assert!(
            wide < width_of(run),
            "two characters are narrower than the run"
        );

        // `word-break: normal`, the default: UAX #14 breaks between the ideographs, so the run is
        // set down the page and no line is wider than the box.
        let (doc, root, _) = layout(
            "<div id=d>中文测试方法</div>",
            &format!("#d{{width:{}px;line-height:20px}}", wide),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let lines = line_owner(d).expect("line boxes");
        assert!(
            lines.lines.len() >= 2,
            "the CJK run wrapped: {:?}",
            lines.lines
        );
        for line in &lines.lines {
            assert!(
                line.rect.w <= wide + 0.5,
                "no line escapes the box: {:?}",
                line.rect
            );
        }
        // The box is as tall as the line boxes it holds tile to. A CJK line can be a shade
        // taller than the `line-height` the font's own metrics ask for, so the lines are summed
        // rather than counted at a nominal height.
        let tiled: f32 = lines.lines.iter().map(|l| l.rect.h).sum();
        assert!(
            (d.rect.h - tiled).abs() < 0.5,
            "the box is as tall as its lines: {} vs {tiled}",
            d.rect.h
        );

        // `keep-all` forbids the letter-to-letter breaks, so the same run stays whole and rides
        // over the edge of the box, as an unbreakable Latin word does.
        let (doc, root, _) = layout(
            "<div id=d>中文测试方法</div>",
            &format!(
                "#d{{width:{}px;line-height:20px;word-break:keep-all}}",
                wide
            ),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut whole = Vec::new();
        texts(d, &mut whole);
        assert_eq!(whole.len(), 1, "keep-all kept the run whole: {whole:?}");
        assert!(
            whole[0].right() > wide,
            "and it overflows the box it could not break: {whole:?}"
        );
        assert_eq!(
            line_owner(d).expect("line boxes").lines.len(),
            1,
            "one line, however wide"
        );
    }

    /// `keep-all` forbids breaking within words. For a Latin word this engine's breaker already
    /// kept whole — UAX #14 offers no break between its letters — so the keyword forbids nothing
    /// extra here; what it does forbid, the letter-to-letter breaks inside a CJK run, is tested by
    /// `a_cjk_run_wraps_under_normal_and_stays_whole_under_keep_all` above (§CSS-TEXT-3 §5.1).
    #[test]
    fn keep_all_forbids_nothing_the_breaker_already_kept_whole() {
        let (doc, root, _) = layout(
            "<div id=d>supercalifragilistic</div>",
            "#d{width:40px;line-height:20px;word-break:keep-all}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut whole = Vec::new();
        texts(d, &mut whole);
        assert_eq!(whole.len(), 1, "one word, one fragment: {whole:?}");
        assert!(
            whole[0].right() > 40.0,
            "and it rides over the edge of the box, as `normal` would have it: {whole:?}"
        );
        assert_eq!(
            line_owner(d).expect("line boxes").lines.len(),
            1,
            "one line, however wide"
        );
    }

    /// §CSS-TEXT-4 §6.3.1's `manual`: the conditional hyphen is the word's only opportunity,
    /// and the break it offers is marked with the hyphen §6.3.2's `auto` leaves to the
    /// language — the soft hyphen itself is never ink, whether the break takes it or not.
    #[test]
    fn hyphens_manual_breaks_at_the_conditional_hyphen_and_marks_it() {
        let (doc, root, _) = layout(
            "<div id=d>ex\u{ad}ample</div>",
            "#d{width:40px;line-height:20px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        assert!(
            width_of("example") > 40.0,
            "the word must not fit the box it is written in"
        );
        let mut frags = Vec::new();
        texts(d, &mut frags);
        assert_eq!(
            frags.len(),
            2,
            "the word broke at its soft hyphen: {frags:?}"
        );
        assert!(
            frags[1].y > frags[0].y,
            "the tail opened the next line: {frags:?}"
        );
        assert_eq!(
            shown(d, &doc, "d"),
            "ex\u{2010}ample",
            "the head wears the hyphen the break was marked with"
        );
        assert_eq!(
            line_owner(d).expect("line boxes").lines.len(),
            2,
            "and the tail is on the line below"
        );
    }

    /// §6.3.1's `auto`: the dictionary's opportunities, where the word carries no conditional
    /// hyphen of its own to take their place.
    #[test]
    fn hyphens_auto_breaks_where_the_dictionary_says() {
        let head = width_of("happi\u{2010}");
        let full = width_of("happiness");
        assert!(head < full, "the break must leave room for the tail");
        // A box wide enough for the head but not the word: the break is the only way in.
        let w = (head + full) / 2.0;
        let (doc, root, _) = layout(
            "<div id=d>happiness</div>",
            &format!("#d{{width:{}px;line-height:20px;hyphens:auto}}", w),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        assert_eq!(shown(d, &doc, "d"), "happi\u{2010}ness");
        assert_eq!(
            line_owner(d).expect("line boxes").lines.len(),
            2,
            "the dictionary's opportunity took the break"
        );
    }

    /// §6.3.1's `none`: neither the dictionary nor the conditional hyphen breaks the word, and
    /// the soft hyphen is not ink — the word rides over the edge whole, as `overflow-wrap:
    /// normal` leaves it.
    #[test]
    fn hyphens_none_keeps_the_word_whole_and_hides_the_soft_hyphen() {
        let (doc, root, _) = layout(
            "<div id=d>ex\u{ad}ample</div>",
            "#d{width:40px;line-height:20px;hyphens:none}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut frags = Vec::new();
        texts(d, &mut frags);
        assert_eq!(frags.len(), 1, "one word, one fragment: {frags:?}");
        assert!(
            frags[0].right() > 40.0,
            "and it rides over the edge of the box: {frags:?}"
        );
        assert_eq!(
            shown(d, &doc, "d"),
            "example",
            "the soft hyphen is not ink, however the word is broken"
        );
        assert_eq!(
            line_owner(d).expect("line boxes").lines.len(),
            1,
            "one line, however wide"
        );
    }

    /// §6.3.1's rule for `auto`: a word carrying a conditional hyphen is hyphenated at those
    /// alone — "automatic hyphenation opportunities elsewhere within a word must be ignored
    /// if the word contains a conditional hyphen". The box below fits the conditional
    /// hyphen's head and not the dictionary's, so the break that happens proves which one
    /// the word was hyphenated at.
    #[test]
    fn a_conditional_hyphen_beats_the_dictionary_under_auto() {
        // "exhappiness": the conditional hyphen after "ex", the dictionary's after "exhappi".
        let shy_head = width_of("ex\u{2010}");
        let dict_head = width_of("exhappi\u{2010}");
        assert!(shy_head < dict_head, "the two breaks must differ");
        let w = (shy_head + dict_head) / 2.0;
        let (doc, root, _) = layout(
            "<div id=d>ex\u{ad}happiness</div>",
            &format!("#d{{width:{}px;line-height:20px;hyphens:auto}}", w),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        assert_eq!(
            shown(d, &doc, "d"),
            "ex\u{2010}happiness",
            "the break fell at the conditional hyphen, not the dictionary's"
        );
        assert_eq!(
            line_owner(d).expect("line boxes").lines.len(),
            2,
            "and the tail went down with the word it belongs to"
        );
    }

    /// §6.3's note: hyphenation opportunities are considered when calculating min-content
    /// sizes — a box that shrink-wraps the text may be as narrow as the widest fragment the
    /// dictionary leaves it, hyphen included, where `none` sizes to the whole word. The box
    /// is written narrower than either measure, so shrink-to-fit settles on the minimum: a
    /// wider box would have room for the whole word and would take it.
    #[test]
    fn hyphenation_reaches_the_min_content_width() {
        let word = "happiness";
        let wrapped = |v: &str| {
            let (doc, root, _) = layout(
                &format!("<div id=d><span id=i>{word}</span></div>"),
                &format!("#d{{width:30px;line-height:20px;hyphens:{v}}}#i{{display:inline-block}}"),
                400.0,
            );
            by_id(&root, &doc, "i").rect.w
        };

        let word_w = width_of(word);
        let head_w = width_of("happi\u{2010}");
        assert!(head_w < word_w, "the widest fragment must be narrower");

        let (left_alone, hyphenated) = (wrapped("none"), wrapped("auto"));
        assert!(
            (left_alone - word_w).abs() < 0.01,
            "`none` sizes to the whole word: {left_alone} vs {word_w}"
        );
        assert!(
            (hyphenated - head_w).abs() < 0.5,
            "`auto` sizes to the widest fragment, hyphen included: {hyphenated} vs {head_w}"
        );
        assert!(
            hyphenated + 0.01 < word_w,
            "the box shrank: {hyphenated} vs {word_w}"
        );
    }

    /// §CSS-TEXT-3 §5.1's note that `word-break`'s effects reach into intrinsic sizes: under
    /// `normal` UAX #14 puts a break between the ideographs of a CJK run, so a box that
    /// shrink-wraps the run may be as narrow as one of its characters. `keep-all` forbids those
    /// breaks, so the run is its own measure and the box stays as wide as the whole run.
    #[test]
    fn uax14_reaches_the_min_content_width_of_a_cjk_run() {
        let run = "中文测试方法"; // six ideographs, no spaces between them
        let wrapped = |wb: &str, w: f32| {
            let (doc, root, _) = layout(
                &format!("<div id=d><span id=i>{run}</span></div>"),
                &format!(
                    "#d{{width:{w}px;line-height:20px;word-break:{wb}}}#i{{display:inline-block}}"
                ),
                400.0,
            );
            by_id(&root, &doc, "i").rect.w
        };
        let one = width_of("中");
        let run_w = width_of(run);
        assert!(one > 0.0, "the default font must measure a CJK character");
        assert!(one < run_w, "one character must be narrower than the run");
        // A box narrower than a single character, so shrink-to-fit settles on the minimum.
        let box_w = (one - 1.0).max(0.5);

        let normal = wrapped("normal", box_w);
        let keep_all = wrapped("keep-all", box_w);
        assert!(
            (normal - one).abs() < 0.5,
            "`normal` sizes a CJK run to one character: {normal} vs {one}"
        );
        assert!(
            (keep_all - run_w).abs() < 0.5,
            "`keep-all` sizes to the whole run: {keep_all} vs {run_w}"
        );
        assert!(
            normal + 0.01 < keep_all,
            "the box shrank under `normal`: {normal} vs {keep_all}"
        );
    }

    #[test]
    fn pre_preserves_spaces_and_never_wraps() {
        let (doc, root, _) = layout(
            "<div id=d>a b   c</div>",
            "#d{width:40px;line-height:20px;white-space:pre}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let lines = line_owner(d).expect("line boxes");
        // Nothing collapses and nothing wraps: the run overflows its box.
        assert_eq!(lines.lines.len(), 1, "lines: {:?}", lines.lines);
        let mut run = Vec::new();
        texts(d, &mut run);
        // Three words, and the three preserved spaces show up as advance rather
        // than as boxes: `a` + space + `b` leaves `c` well past where a single
        // collapsed space would have put it, and the run overflows the 40px box.
        assert_eq!(run.len(), 3, "fragments: {run:?}");
        assert!(run[2].x + run[2].w > 40.0, "expected overflow: {run:?}");

        // The collapsed version of the same text starts earlier on the same width,
        // which is what tells the two apart.
        let (doc2, root2, _) = layout(
            "<div id=d>a b c</div>",
            "#d{width:40px;line-height:20px}",
            400.0,
        );
        let mut plain = Vec::new();
        texts(by_id(&root2, &doc2, "d"), &mut plain);
        assert!(plain[2].x < run[2].x);
    }

    #[test]
    fn a_right_float_tries_the_nearest_bottom_before_a_tall_left_float() {
        let (doc, root, _) = layout(
            "<div id=b><div id=submit></div><div id=article></div><div id=side></div></div>",
            "#b{width:980px}#submit{float:right;width:128px;height:30px}\
             #article{float:left;width:656px;height:200px;margin-top:20px}\
             #side{float:right;width:300px;height:100px;margin-left:24px}",
            1000.0,
        );
        let article = by_id(&root, &doc, "article");
        let side = by_id(&root, &doc, "side");
        assert_eq!(
            side.rect.y, 30.0,
            "the sidebar only needs to clear the short submit float, not the tall article: {:?}",
            side.rect
        );
        assert_eq!(
            side.rect.x - 24.0,
            article.rect.right(),
            "the sidebar's margin box fits exactly beside the article"
        );
    }

    #[test]
    fn floats_on_both_sides_squeeze_the_line() {
        let (doc, root, _) = layout(
            "<div id=b><div id=l></div><div id=r></div>one two</div>",
            "#b{width:400px;line-height:20px}#l{float:left;width:50px;height:20px}\
             #r{float:right;width:60px;height:20px}",
            400.0,
        );
        let (l, r) = (by_id(&root, &doc, "l"), by_id(&root, &doc, "r"));
        assert_eq!((l.rect.x, l.rect.y), (0.0, 0.0));
        assert_eq!((r.rect.x, r.rect.y), (340.0, 0.0));
        // The line runs in the gap between them.
        let lines = line_owner(by_id(&root, &doc, "b")).expect("line boxes");
        assert_eq!(
            (lines.lines[0].rect.x, lines.lines[0].rect.w),
            (50.0, 290.0)
        );
    }

    #[test]
    fn clear_both_descends_below_the_taller_float() {
        let (doc, root, _) = layout(
            "<div id=b><div id=l></div><div id=r></div><div id=c></div></div>",
            "#b{width:400px}#l{float:left;width:50px;height:20px}\
             #r{float:right;width:60px;height:70px}#c{clear:both;height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "c").rect.y, 70.0);
    }

    #[test]
    fn a_plain_block_collapses_around_its_float() {
        // A float takes no vertical room in a block that does not root a BFC
        // (§10.6.3): the block collapses, the float overflows it, and the block
        // after it slides up to sit beside the float rather than under it.
        let (doc, root, _) = layout(
            "<div id=o><div id=f></div></div><div id=b></div>",
            "#o{width:200px}#f{float:left;width:50px;height:50px}#b{height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "o").rect.h, 0.0);
        assert_eq!(by_id(&root, &doc, "b").rect.y, 0.0);
        let f = by_id(&root, &doc, "f");
        assert_eq!((f.rect.y, f.rect.h), (0.0, 50.0));
    }

    #[test]
    fn a_collapsed_float_still_reaches_the_scroll_size() {
        // Collapsing the block that holds the float must not lose the float: it is
        // still painted, so it reaches the scrollable overflow of the clipper.
        let (doc, root, _) = layout(
            "<div id=p><div id=o><div id=f></div></div></div>",
            "#p{width:200px;height:40px;overflow:hidden}#o{width:200px}\
             #f{float:left;width:50px;height:60px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "o").rect.h, 0.0);
        // `#p` stays 40 tall and scrolls to the float's 60.
        let p = by_id(&root, &doc, "p");
        assert_eq!((p.rect.h, p.scroll_height), (40.0, 60.0));
    }

    #[test]
    fn a_float_nested_in_inline_content_leaves_the_line() {
        // §9.7 blockifies a float no matter which inline box it was written in: it
        // claims the edge of the containing block rather than riding the line like
        // an atomic inline, and the text after it flows around it.
        let (doc, root, _) = layout(
            "<div id=d><span id=w>one <span id=f>F</span> tail text</span></div>",
            "#d{width:200px;line-height:20px}#f{float:left;width:40px;height:30px}",
            400.0,
        );
        let f = by_id(&root, &doc, "f");
        assert_eq!(
            (f.rect.x, f.rect.y, f.rect.w, f.rect.h),
            (0.0, 20.0, 40.0, 30.0)
        );
        let d = by_id(&root, &doc, "d");
        // "one" keeps the first line to itself; from the second line on the text
        // starts beside the float.
        assert_eq!((d.lines[0].rect.x, d.lines[1].rect.x), (0.0, 40.0));
    }

    #[test]
    fn a_float_with_the_line_to_itself_starts_the_text_beside_it() {
        // The floated image case: nothing has been placed when the float is
        // reached, so it takes this line and the words flow around it.
        let (doc, root, _) = layout(
            "<div id=d><span id=w><span id=f>F</span>tail text that has to wrap</span></div>",
            "#d{width:200px;line-height:20px}#f{float:left;width:40px;height:30px}",
            400.0,
        );
        let f = by_id(&root, &doc, "f");
        assert_eq!((f.rect.x, f.rect.y), (0.0, 0.0));
        let d = by_id(&root, &doc, "d");
        assert_eq!((d.lines[0].rect.x, d.lines[0].rect.w), (40.0, 160.0));
    }

    #[test]
    fn a_float_only_run_leaves_no_line_box() {
        // A float lifted out of the run is not a glyph: a line with nothing drawn
        // on it is a zero-height gap, and a plain block does not contain the float
        // that overflows it (§9.4.2, §10.6.3).
        let (doc, root, _) = layout(
            "<div id=d><span id=w><span id=f>F</span></span></div>",
            "#d{width:200px;line-height:20px}#f{float:left;width:40px;height:30px}",
            400.0,
        );
        // Neither `#d` nor an anonymous block around the run has a line, and the
        // float is the only box the run left behind (§9.4.2).
        let d = by_id(&root, &doc, "d");
        assert!(d.lines.is_empty(), "lines: {:?}", d.lines);
        assert_eq!(d.children.len(), 1, "children: {:?}", box_tags(d));
        assert_eq!(d.rect.h, 0.0);
        assert_eq!(by_id(&root, &doc, "f").rect.h, 30.0);
    }

    #[test]
    fn an_absolute_box_nested_in_inline_content_is_still_placed() {
        // An absolutely positioned box written inside a `<span>` takes no part in
        // the line — and must not be dropped along with it, which is what the
        // flattening used to do (§9.3.1).
        let (doc, root, _) = layout(
            "<div id=d>one <span id=w>two <span id=a>A</span> three</span> four</div>",
            "#d{width:200px;line-height:20px}\
             #a{position:absolute;top:60px;left:120px;width:30px;height:10px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            (a.rect.x, a.rect.y, a.rect.w, a.rect.h),
            (120.0, 60.0, 30.0, 10.0)
        );
        // The run it sat in is untouched: one line, no hole where it was.
        assert_eq!(by_id(&root, &doc, "d").rect.h, 20.0);
    }

    #[test]
    fn a_negative_float_margin_leaves_the_border_box_outside() {
        // Line boxes keep clear of the float's margin box, and a negative left
        // margin drags the border box out past the containing block edge while the
        // margin box still starts at that edge (§9.5).
        let (doc, root, _) = layout(
            "<div id=w><div id=f></div>tail</div>",
            "#w{width:200px;line-height:20px}\
             #f{float:left;width:40px;height:10px;margin-left:-10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "f").rect.x, -10.0);
        // The line resumes at the margin box's right edge, which is 30, not 40.
        let lines = line_owner(by_id(&root, &doc, "w")).expect("a line box");
        assert_eq!(lines.lines[0].rect.x, 30.0);
    }

    #[test]
    fn clear_uses_a_negative_bottom_margin_of_the_float() {
        // `clear` descends below the float's margin box; a negative bottom margin
        // pulls that edge up inside the float's own border box.
        let (doc, root, _) = layout(
            "<div id=f></div><div id=c></div>",
            "#f{float:left;width:40px;height:40px;margin-bottom:-20px}\
             #c{clear:both;height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "f").rect.bottom(), 40.0);
        assert_eq!(by_id(&root, &doc, "c").rect.y, 20.0);
    }

    #[test]
    fn box_sizing_moves_the_width_bounds_with_the_width() {
        // `max-width` brackets the dimension `width` was written against, so under
        // `box-sizing: border-box` the decorations come off it too (§10.4).
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div>",
            "#a{box-sizing:border-box;width:300px;max-width:100px;padding:10px;border:5px solid}\
             #b{width:300px;max-width:100px;padding:10px;border:5px solid}",
            400.0,
        );
        // Border box capped at 100, leaving 70 of content.
        let a = by_id(&root, &doc, "a");
        assert_eq!((a.rect.w, a.padding.w), (100.0, 70.0));
        // Content box capped at 100, so the border box is 130 wide.
        let b = by_id(&root, &doc, "b");
        assert_eq!((b.rect.w, b.padding.w), (130.0, 100.0));
    }

    #[test]
    fn box_sizing_moves_the_height_bounds_with_the_height() {
        let (doc, root, _) = layout(
            "<div id=a>x</div>",
            "#a{box-sizing:border-box;min-height:40px;max-height:30px;padding:10px;\
              line-height:20px}",
            400.0,
        );
        // Both bounds are border boxes now: 20 and 10 of content, and `min` beats
        // `max` the way CSS's clamp does.
        let a = by_id(&root, &doc, "a");
        assert_eq!((a.rect.h, a.padding.h), (40.0, 20.0));
    }

    /// What one line of text leaves a test to measure: the height of the box that holds it, the
    /// baseline of its single line box, and the rects of the words it renders, in the order they
    /// were written.
    fn one_line(b: &LayoutBox, doc: &Document, id: &str) -> (f32, f32, Vec<Rect>) {
        let d = by_id(b, doc, id);
        assert_eq!(d.lines.len(), 1, "expected one line box: {:?}", d.lines);
        let mut run = Vec::new();
        texts(d, &mut run);
        (d.rect.h, d.lines[0].baseline, run)
    }

    /// Where the words under `b` stand, measured by their own baseline rather than by the top of
    /// the box around them: a text leaf keeps the distance from its top down to the baseline it was
    /// placed on, which is the one figure that survives a box being set in a different font.
    fn baselines(b: &LayoutBox, out: &mut Vec<f32>) {
        if b.kind == BoxKind::Text {
            if let Some(l) = b.lines.first() {
                out.push(l.rect.y + l.baseline);
            }
        }
        for c in &b.children {
            baselines(c, out);
        }
    }

    /// §CSS21 §10.8.1: `super` "raise[s] the baseline of the box to the proper position for
    /// superscripts of the parent's box". Which position that is the section leaves to the user
    /// agent — this engine takes a third of the font the box is aligned against — and the line is
    /// then sized around the box where the lift has left it.
    #[test]
    fn a_superscript_is_raised_and_its_line_makes_room() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        let plain = layout(html, base, 400.0);
        let (plain_h, plain_base, _) = one_line(&plain.1, &plain.0, "d");
        let up = layout(html, &format!("{base}#s{{vertical-align:super}}"), 400.0);
        let (h, line_base, words) = one_line(&up.1, &up.0, "d");
        assert_eq!(words.len(), 3, "fragments: {words:?}");
        // "cd" rides five above the two words it was written beside: a third of the 15px it is
        // aligned against, and nothing of its own — the same box raised inside a 30px block would
        // ride ten.
        assert!((words[0].y - words[1].y - 5.0).abs() < 0.01, "{words:?}");
        assert!((words[2].y - words[1].y - 5.0).abs() < 0.01, "{words:?}");
        // The room came out of the line rather than out of the box: the line grew by exactly the
        // lift, and its baseline went down with the growth — which is what leaves the words that
        // asked for nothing still standing on one baseline, a baseline lower than before.
        assert!(
            (h - plain_h - 5.0).abs() < 0.01,
            "box {h} against {plain_h}"
        );
        assert!(
            (line_base - plain_base - 5.0).abs() < 0.01,
            "baseline {line_base} against {plain_base}"
        );
    }

    /// `sub` is `super`'s mirror: the box goes down by a fifth of the font it is aligned against,
    /// and it is the bottom of the line that reaches for it. Nothing above the baseline is asked to
    /// move, so the baseline is the one figure this value leaves alone.
    #[test]
    fn a_subscript_is_lowered_and_its_line_reaches_down_for_it() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        let plain = layout(html, base, 400.0);
        let (plain_h, plain_base, _) = one_line(&plain.1, &plain.0, "d");
        let down = layout(html, &format!("{base}#s{{vertical-align:sub}}"), 400.0);
        let (h, line_base, words) = one_line(&down.1, &down.0, "d");
        // Three, not five: the subscript baseline sits closer than the superscript one, and it is
        // the parent's 15px that both are measured against.
        assert!((words[1].y - words[0].y - 3.0).abs() < 0.01, "{words:?}");
        assert!((words[1].y - words[2].y - 3.0).abs() < 0.01, "{words:?}");
        assert!(
            (h - plain_h - 3.0).abs() < 0.01,
            "box {h} against {plain_h}"
        );
        assert_eq!(line_base, plain_base, "nothing above the baseline moved");
    }

    /// The two script positions are fractions of the font a box is aligned *against*, which §CSS21
    /// §10.8.1 is explicit about ("subscripts of the parent's box"): a span set smaller and raised
    /// still rides the lift its 15px parent asks for, on the shorter box its own font measured.
    #[test]
    fn a_script_position_is_measured_off_the_font_a_box_is_aligned_against() {
        let (doc, root, _) = layout(
            "<div id=d>ab<span id=s>cd</span>ef</div>",
            "#d{width:400px;font-size:15px;line-height:20px}#s{font-size:9px;vertical-align:super}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let mut raised = Vec::new();
        baselines(by_id(&root, &doc, "s"), &mut raised);
        assert_eq!(raised.len(), 1, "{raised:?}");
        // The line's own baseline is where the words that asked for nothing ride, and the small
        // span's sits five above it: a third of the 15px it is aligned against, and not the three
        // a third of its own 9px would have made.
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        assert!(
            (line_base - raised[0] - 5.0).abs() < 0.01,
            "raised to {} against a baseline at {}",
            raised[0],
            line_base
        );
        // And it rode there as the small box its own font measured, not one sized by its parent.
        let mut run = Vec::new();
        texts(d, &mut run);
        assert_eq!(run.len(), 3, "{run:?}");
        assert!(run[1].w < run[0].w, "{run:?}");
    }

    /// The property applies to inline-level and table-cell boxes, so a value written on the block
    /// that holds a line moves nothing written inside it: not the words written straight into the
    /// block, and not the inline child that only inherited the value on its way down. That second
    /// half is the part a line has to get right here, this engine inheriting `vertical-align` so
    /// that a row's `middle` reaches its cells — an inherited copy is the holding box's own reading
    /// of itself, and CSS sets a box that was told nothing on its parent's baseline.
    #[test]
    fn a_value_written_on_the_block_moves_no_word_written_inside_it() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        let plain = layout(html, base, 400.0);
        let want = one_line(&plain.1, &plain.0, "d");
        for rule in [
            "vertical-align:super",
            "vertical-align:sub",
            "vertical-align:top",
            "vertical-align:bottom",
            "vertical-align:12px",
        ] {
            let moved = layout(html, &format!("{base}#d{{{rule}}}"), 400.0);
            let got = one_line(&moved.1, &moved.0, "d");
            assert_eq!(got, want, "{rule} moved a line its block was told about");
        }
        // What the inline itself was told still counts, whichever way it points, and it is measured
        // off the font of the block the word was written into: `sub` a fifth of those 15px.
        let down = layout(
            html,
            &format!("{base}#d{{vertical-align:super}}#s{{vertical-align:sub}}"),
            400.0,
        );
        let (_, _, words) = one_line(&down.1, &down.0, "d");
        assert!(
            (words[1].y - words[0].y - 3.0).abs() < 0.01,
            "the span's own value was not read: {words:?}"
        );
        // And a box told an edge goes to the edge of its line, whatever its block was told to do.
        let up = layout(
            html,
            &format!("{base}#d{{vertical-align:super}}#s{{vertical-align:top}}"),
            400.0,
        );
        let d = by_id(&up.1, &up.0, "d");
        let (_, _, words) = one_line(&up.1, &up.0, "d");
        assert!(
            (words[1].y - d.lines[0].rect.y).abs() < 0.01,
            "{words:?} in {:?}",
            d.lines
        );
    }

    /// A `<length>` is the distance the author measures themselves: "Raise (positive value) or
    /// lower (negative value) the box by this distance", and the line grows on whichever side the
    /// box was sent to. A `<percentage>` is the same move measured off the box the value was written
    /// on rather than off the page — see
    /// [`a_percentage_is_a_share_of_the_line_height_of_the_box_it_was_written_on`].
    #[test]
    fn a_length_moves_the_box_the_distance_it_names() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        let plain = layout(html, base, 400.0);
        let (plain_h, plain_base, plain_words) = one_line(&plain.1, &plain.0, "d");
        for (rule, distance) in [("vertical-align:7px", 7.0), ("vertical-align:-7px", -7.0)] {
            let moved = layout(html, &format!("{base}#s{{{rule}}}"), 400.0);
            let (h, line_base, words) = one_line(&moved.1, &moved.0, "d");
            // The word inside the box is seven off the two outside it, up for one rule and down
            // for the other.
            assert!(
                (words[0].y - words[1].y - distance).abs() < 0.01,
                "{rule}: {words:?}"
            );
            // Either way the line is seven taller, and the box itself is the size its line-height
            // makes it — the property moves a box, it does not stretch one.
            assert!(
                (h - plain_h - 7.0).abs() < 0.01,
                "{rule}: box {h} against {plain_h}"
            );
            assert_eq!(words[1].h, plain_words[1].h, "{rule}");
            // Only a box sent *up* takes room above the baseline; a lowered one leaves it where
            // the strut put it and reaches below instead.
            assert!(
                (line_base - plain_base - distance.max(0.0)).abs() < 0.01,
                "{rule}: baseline {line_base} against {plain_base}"
            );
        }
    }

    /// A `<percentage>` asks for the same move as a `<length>` and measures it off the box the value
    /// was written on: "Raise (positive value) or lower (negative value) the box by this distance (a
    /// percentage of the 'line-height' value)", the property's own table adding "Percentages: refer
    /// to the 'line-height' of the element itself". Four figures hold that to be so, every one of them
    /// the span's own line-height and not the figure its line happens to stand at: half of the 40px the
    /// page gave the span, the same 40px written *after* the alignment (the cascade applies one
    /// declaration at a time, which is why the share is kept a share until the layout folds it), half
    /// of the 20px the span inherited from the block it was written into — a written `line-height` is
    /// inherited as a length, so that figure *is* the element's own — and half of `normal`, the 1.2 em
    /// the text engine makes its line boxes from, which is one of the two readings §10.6.1 leaves a UA.
    /// What the line then makes of the move is what it has made of a raised or a lowered box since
    /// `4`; `a_length_moves_the_box_the_distance_it_names` holds that half.
    #[test]
    fn a_percentage_is_a_share_of_the_line_height_of_the_box_it_was_written_on() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        for (own, rule, distance, growth) in [
            (
                "line-height:40px",
                "line-height:40px;vertical-align:50%",
                20.0,
                Some(10.0),
            ),
            (
                "line-height:40px",
                "vertical-align:-50%;line-height:40px",
                -20.0,
                Some(10.0),
            ),
            // The two that follow move a box the line already had room for. How much more the line
            // asks for then is the font's own ascent and descent, which this engine reads off a face
            // rather than writing down — so the share is what these two measure.
            (
                "font-size:10px",
                "font-size:10px;vertical-align:50%",
                10.0,
                None,
            ),
            (
                "line-height:normal;font-size:10px",
                "line-height:normal;font-size:10px;vertical-align:50%",
                6.0,
                None,
            ),
        ] {
            // The same box standing where the line put it: the share is all that moves here.
            let still = layout(html, &format!("{base}#s{{{own}}}"), 400.0);
            let (still_h, _, _) = one_line(&still.1, &still.0, "d");
            let still_base = {
                let d = by_id(&still.1, &still.0, "d");
                d.lines[0].rect.y + d.lines[0].baseline
            };
            let mut still_raised = Vec::new();
            baselines(by_id(&still.1, &still.0, "s"), &mut still_raised);
            assert_eq!(still_raised.len(), 1, "the span holds one run of words");
            assert!(
                (still_base - still_raised[0]).abs() < 0.01,
                "{own}: the box standing still was not left on its line's baseline: {} against {}",
                still_raised[0],
                still_base
            );
            let moved = layout(html, &format!("{base}#s{{{rule}}}"), 400.0);
            let (h, _, _) = one_line(&moved.1, &moved.0, "d");
            let line_base = {
                let d = by_id(&moved.1, &moved.0, "d");
                d.lines[0].rect.y + d.lines[0].baseline
            };
            let mut raised = Vec::new();
            baselines(by_id(&moved.1, &moved.0, "s"), &mut raised);
            assert_eq!(raised.len(), 1, "the span holds one run of words");
            // The span's own baseline against the line's, which is the move whoever reads the line
            // sees — the line's baseline having moved with the room the line had to make.
            assert!(
                (line_base - raised[0] - distance).abs() < 0.01,
                "{rule}: its baseline at {} against the line's {}",
                raised[0],
                line_base
            );
            if let Some(growth) = growth {
                assert!(
                    (h - still_h - growth).abs() < 0.01,
                    "{rule}: the line being {h} where the box standing still made {still_h}"
                );
            }
            // The share moves the box and does not resize it, whatever room the line had to make.
            assert_eq!(
                by_id(&moved.1, &moved.0, "s").rect.h,
                by_id(&still.1, &still.0, "s").rect.h,
                "{rule}: the box the share was paid with"
            );
        }
    }

    /// The share is a share of the box the value was *written on*, which is not always the box it
    /// ends up moving: "Percentages: refer to the 'line-height' of the element itself", and the
    /// element here is the outer span. The word inside is measured by the 20px its own span gives it,
    /// so a share taken off the box being moved would pay 10 where the box that was told pays 20 —
    /// and pays it once, the inner span having inherited the very same value rather than asking for
    /// a second lift.
    #[test]
    fn a_percentage_is_a_share_of_the_box_it_was_written_on_and_not_of_the_one_it_moves() {
        let (doc, root, _) = layout(
            "<div id=d>ab<span id=o>in<span id=i>x</span>er</span>ef</div>",
            "#d{width:400px;font-size:15px;line-height:20px}#o{line-height:40px;vertical-align:50%}#i{line-height:20px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        let mut raised = Vec::new();
        baselines(by_id(&root, &doc, "i"), &mut raised);
        assert_eq!(raised.len(), 1, "{raised:?}");
        assert!(
            (line_base - raised[0] - 20.0).abs() < 0.01,
            "half of the 40px the outer span was told, and not half of the 20px the word stands on: \
             {} against {}",
            raised[0],
            line_base
        );
    }

    /// `calc()` is no third value of this property: it is the same distance written in pieces, and
    /// §CSS21 §10.8.1 gives each piece its own measure — the pixels it names, a share of the element's
    /// own `line-height`, an `em` of the element's own font, added up into one rise. Distances say
    /// so, every one of them landing a box where the same distance written as a single figure lands it,
    /// and written on either side of the `line-height` or `font-size` it is measured by besides: the
    /// cascade keeps the distance whole precisely so that the figure written *after* it is the one
    /// measured by. An `em` written inside a `calc` travels with the rest, and that is what the sum is
    /// folded for: `calc(1em + 50%)` takes its `em` off the font this very box ended up wearing and its
    /// share off that box's own line box, whichever of the two declarations came first.
    #[test]
    fn a_distance_written_in_pieces_takes_each_piece_where_it_belongs() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        for (own, sum, figure, distance) in [
            ("line-height:40px", "calc(4px + 50%)", "24px", 24.0),
            ("line-height:40px", "calc(50% + 4px)", "24px", 24.0),
            // Pixels the wrong side of a minus sign: the share carries the box down past them.
            ("line-height:40px", "calc(4px - 50%)", "-16px", -16.0),
            // An `em` is the font of the box the value stands on — the span's own 30px, not the 15px
            // it was written into, and the same figure however the two declarations were ordered.
            ("font-size:30px", "2em", "60px", 60.0),
            // The same `em` written inside a sum is the same term: folded here, off the span's own
            // final font, and not folded in the cascade under the 15px still in force there.
            ("font-size:30px", "calc(2em)", "60px", 60.0),
            ("font-size:30px", "calc(1em + 4px)", "34px", 34.0),
            // Two relative terms in one distance, each off its own figure: the 30px font the span
            // ended up wearing and the 40px line box it was given, neither of them the block's.
            (
                "font-size:30px;line-height:40px",
                "calc(1em + 50%)",
                "50px",
                50.0,
            ),
        ] {
            let whole = layout(
                html,
                &format!("{base}#s{{{own};vertical-align:{figure}}}"),
                400.0,
            );
            let whole = one_line(&whole.1, &whole.0, "d");
            for rule in [
                format!("{own};vertical-align:{sum}"),
                format!("vertical-align:{sum};{own}"),
            ] {
                let moved = layout(html, &format!("{base}#s{{{rule}}}"), 400.0);
                let d = by_id(&moved.1, &moved.0, "d");
                let line_base = d.lines[0].rect.y + d.lines[0].baseline;
                let mut raised = Vec::new();
                baselines(by_id(&moved.1, &moved.0, "s"), &mut raised);
                assert_eq!(raised.len(), 1, "{rule}: the span holds one run of words");
                // The span's own baseline against the line's — measured there rather than off the top
                // of a box, since a sum can be written on a box of quite another font and line-height
                // from the line around it. The figure being what the sum names is also what says the
                // declaration was read at all: one thrown away would leave the box standing where the
                // line put it.
                assert!(
                    (line_base - raised[0] - distance).abs() < 0.01,
                    "{rule}: its baseline at {} against the line's {}",
                    raised[0],
                    line_base
                );
                assert_eq!(
                    one_line(&moved.1, &moved.0, "d"),
                    whole,
                    "{rule}: not the line the same distance written as {figure} makes"
                );
            }
        }
    }

    /// A raised box takes the baseline of everything written inside it along with it: §CSS21 §10.8.1
    /// sets a `baseline` box on "the baseline of the parent box", and the parent box of a word inside
    /// a raised span is that span, not the line. The `<em>` here was told nothing — this engine
    /// inherits the property, which is how a row's `middle` reaches a cell — and is carried with the
    /// span once, not once for every box carrying the same value.
    #[test]
    fn a_raised_box_lifts_what_is_written_inside_it() {
        let (doc, root, _) = layout(
            "<div id=d>ab<span id=o>in<span id=i>x</span>er</span>ef</div>",
            "#d{width:400px;font-size:15px;line-height:20px}#o{vertical-align:super}",
            400.0,
        );
        let (h, _, words) = one_line(&root, &doc, "d");
        assert_eq!(words.len(), 5, "fragments: {words:?}");
        // `ab` · `in` · `x` · `er` · `ef`, all set in the same font, so where a box starts says where
        // its baseline is: the three words written inside the raised span ride five, whatever depth
        // they were written at, and the two outside it ride nothing.
        for inner in [1usize, 2, 3] {
            assert!(
                (words[0].y - words[inner].y - 5.0).abs() < 0.01,
                "{words:?}"
            );
        }
        assert_eq!(words[0].y, words[4].y, "{words:?}");
        // And a value three boxes carry makes the line five taller, not fifteen.
        assert!((h - 25.0).abs() < 0.01, "box height {h}");
    }

    /// What does add up is a second value that differs from the one above it: the span goes up a
    /// third of the line's font and the word inside it comes back down a fifth of the span's, which
    /// is neither of the two values on its own.
    #[test]
    fn a_value_written_inside_a_raised_box_adds_to_the_lift_it_is_riding() {
        let (doc, root, _) = layout(
            "<div id=d>ab<span id=o>in<span id=i>x</span>er</span>ef</div>",
            "#d{width:400px;font-size:15px;line-height:20px}#o{vertical-align:super}#i{vertical-align:sub}",
            400.0,
        );
        let (_, _, words) = one_line(&root, &doc, "d");
        assert_eq!(words.len(), 5, "fragments: {words:?}");
        assert!((words[0].y - words[1].y - 5.0).abs() < 0.01, "{words:?}");
        assert!((words[0].y - words[3].y - 5.0).abs() < 0.01, "{words:?}");
        // `x`: up five on the span it stands in, back down three for its own `sub` — a fifth of the
        // span's font, which is the box it is aligned against.
        assert!((words[0].y - words[2].y - 2.0).abs() < 0.01, "{words:?}");
    }

    /// A picture rides the line by the same property, and for a box of that kind it is the margin
    /// box that gets aligned. Raised, a small picture still stands between the top of its line and
    /// the baseline it was given, so the line has no reason to grow; a tall one is pushed past the
    /// top, and the line takes the room for it.
    #[test]
    fn a_raised_picture_rides_the_line_it_was_placed_on() {
        let html = "<div id=d>ab<img id=i>cd</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#i{width:10px;height:10px}";
        let plain = layout(html, base, 400.0);
        let up = layout(html, &format!("{base}#i{{vertical-align:super}}"), 400.0);
        let plain_i = by_id(&plain.1, &plain.0, "i");
        let i = by_id(&up.1, &up.0, "i");
        // Five off the spot the line put it on, standing on a baseline five higher than the one its
        // neighbours ride.
        assert!(
            (plain_i.rect.y - i.rect.y - 5.0).abs() < 0.01,
            "{i:?} against {plain_i:?}"
        );
        assert_eq!(
            by_id(&up.1, &up.0, "d").rect.h,
            by_id(&plain.1, &plain.0, "d").rect.h,
            "ten pixels raised by five still fit the line they were given"
        );
        // A raised box that no longer fits reaches the top of the line — which is the line it made.
        let tall = layout(
            html,
            &format!("{base}#i{{vertical-align:super;height:20px}}"),
            400.0,
        );
        let d = by_id(&tall.1, &tall.0, "d");
        let t = by_id(&tall.1, &tall.0, "i");
        assert!(
            (t.rect.y - d.lines[0].rect.y).abs() < 0.01,
            "{t:?} in {:?}",
            d.lines
        );
    }

    /// The initial value and a zero length both leave a line exactly as the strut made it — §CSS21
    /// §10.8.1 says as much of `0cm`. Worth pinning: a breaker that lifted every box on a line,
    /// property or no property, would still draw text that looks put right.
    #[test]
    fn a_box_that_asks_for_nothing_disturbs_the_line_no_more_than_it_must() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        let plain = layout(html, base, 400.0);
        let want = one_line(&plain.1, &plain.0, "d");
        for rule in [
            "vertical-align:baseline",
            "vertical-align:0px",
            // The bare zero and the zero the section itself writes both come through as a distance
            // of nothing, `0` being the one figure that parses to no unit at all.
            "vertical-align:0",
            "vertical-align:0cm",
        ] {
            let kept = layout(html, &format!("{base}#s{{{rule}}}"), 400.0);
            let got = one_line(&kept.1, &kept.0, "d");
            assert_eq!(got.0, want.0, "{rule} grew the line");
            assert_eq!(got.1, want.1, "{rule} moved the baseline");
            assert_eq!(got.2, want.2, "{rule} moved a word");
        }
    }

    /// §CSS21 §10.8.1: `top` and `bottom` align a box with an edge of the line box rather than with
    /// a distance off its baseline. In a line taller than the box — the line a 60px line-height
    /// beside it made — the box that asked for the top is at the top of it and the box that asked
    /// for the bottom at the bottom, while the words that asked for nothing are left on the baseline
    /// they were given. The line was tall enough for the box already, so it grows by nothing: §10.8
    /// asks that a box aligned to an edge "must be aligned so as to minimize the line box height".
    #[test]
    fn a_box_pinned_to_an_edge_of_its_line_is_put_there() {
        let html = "<div id=d>ab<span id=s>cd</span><span id=b>ef</span></div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}";
        let plain = layout(html, base, 400.0);
        let (plain_h, plain_base, plain_words) = one_line(&plain.1, &plain.0, "d");
        for (rule, to_top) in [
            ("vertical-align:top", true),
            ("vertical-align:bottom", false),
        ] {
            let (doc, root, _) = layout(html, &format!("{base}#s{{{rule}}}"), 400.0);
            let d = by_id(&root, &doc, "d");
            let (h, line_base, words) = one_line(&root, &doc, "d");
            assert_eq!(words.len(), 3, "{rule}: {words:?}");
            // The pinned box reaches the edge it was told, and no further.
            let line = d.lines[0].rect;
            let near = if to_top {
                words[1].y - line.y
            } else {
                line.bottom() - words[1].bottom()
            };
            assert!(near.abs() < 0.01, "{rule}: {words:?} in {line:?}");
            // It was moved, not stretched.
            assert_eq!(words[1].h, plain_words[1].h, "{rule} stretched the box");
            // Nothing else about the line changed. The room was already there for the asking, so a
            // breaker that grew the line for an edge-aligned box would be leaving it more than the
            // box asked for.
            assert_eq!(h, plain_h, "{rule} grew the line: {h} against {plain_h}");
            assert_eq!(
                line_base, plain_base,
                "{rule} moved the baseline of a line that had the room"
            );
            assert_eq!(
                (words[0], words[2]),
                (plain_words[0], plain_words[2]),
                "{rule} moved a word that asked for nothing"
            );
        }
    }

    /// A box no taller line was waiting for still gets its edge, and the line grows to hold it — by
    /// as much as the box needs and not one pixel more, on the side away from the edge it was pinned
    /// to. A box pinned to the top leaves the words of the line where they were and takes the room
    /// below them; a box pinned to the bottom moves them down by all of it, the baseline going with
    /// them. Standing on the baseline, the same 40px box would have made a 50px line.
    #[test]
    fn a_box_pinned_to_an_edge_grows_the_line_the_way_away_from_it() {
        let strut = "#d{width:400px;font-size:15px;line-height:20px}";
        let plain = layout("<div id=d>ab</div>", strut, 400.0);
        let (plain_h, _, plain_words) = one_line(&plain.1, &plain.0, "d");
        assert_eq!(plain_h, 20.0, "the line the block was given");
        let html = "<div id=d>ab<span id=i></span>cd</div>";
        let base = &format!("{strut}#i{{display:inline-block;width:10px;height:40px}}");
        for (rule, down) in [("vertical-align:top", 0.0), ("vertical-align:bottom", 20.0)] {
            let (doc, root, _) = layout(html, &format!("{base}#i{{{rule}}}"), 400.0);
            let d = by_id(&root, &doc, "d");
            let (h, _, words) = one_line(&root, &doc, "d");
            // As tall as the box it had to hold, which is the least a line holding it can be.
            assert_eq!(h, 40.0, "{rule}: the line is {h} tall");
            let i = by_id(&root, &doc, "i");
            let edge = if rule.ends_with("top") {
                i.rect.y - d.lines[0].rect.y
            } else {
                d.lines[0].rect.bottom() - i.rect.bottom()
            };
            assert!(edge.abs() < 0.01, "{rule}: {i:?} in {:?}", d.lines);
            // Forty of line out of the twenty of strut: the room the box asked for went all of one
            // way, and the way is the one away from the edge it was pinned to.
            assert!(
                (words[0].y - plain_words[0].y - down).abs() < 0.01,
                "{rule}: {words:?} against {:?}",
                plain_words[0]
            );
        }
    }

    /// What a box pinned to an edge takes along with it is everything written inside it: §CSS21
    /// §10.8.1 measures the aligned subtree by "the highest of the tops of the boxes in the subtree",
    /// so it is the word inside that was separately raised which reaches the edge of the line, and
    /// the rest of the subtree hangs by the offset that word asked for. The words outside it ride the
    /// baseline the pinning left alone.
    #[test]
    fn an_edge_pin_takes_the_words_written_inside_it_along() {
        let html = "<div id=d>ab<span id=o>cd<span id=i>ef</span></span>gh</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        let (doc, root, _) = layout(
            html,
            &format!("{base}#o{{vertical-align:top}}#i{{vertical-align:super}}"),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let (h, _, words) = one_line(&root, &doc, "d");
        assert_eq!(words.len(), 4, "{words:?}");
        // The subtree is as tall as its tallest box plus the lift of the box that reaches above it:
        // the twenty of line-height and the five the raised word was told, and the line is that
        // tall because it has nothing else to hold.
        assert_eq!(h, 25.0, "the line is {h} tall");
        assert!(
            (words[2].y - d.lines[0].rect.y).abs() < 0.01,
            "the raised word is the one that reaches the top: {words:?} in {:?}",
            d.lines
        );
        assert!(
            (words[1].y - words[2].y - 5.0).abs() < 0.01,
            "the rest of the subtree hangs five below it: {words:?}"
        );
        let plain = layout(html, base, 400.0);
        let (_, _, plain_words) = one_line(&plain.1, &plain.0, "d");
        assert_eq!(
            (words[0], words[3]),
            (plain_words[0], plain_words[3]),
            "a word outside the pinned subtree was moved"
        );
    }

    /// A box that was told an edge is left out of the aligned subtree above it — §10.8.1 counts only
    /// "children inline elements whose computed 'vertical-align' value is not 'top' or 'bottom'" —
    /// so it rides the line box and not the lift its parent was given. The lift goes on undisturbed
    /// for everything else in that parent.
    #[test]
    fn a_box_told_an_edge_is_left_out_of_the_lift_above_it() {
        let html = "<div id=d>ab<span id=s>cd<span id=t>ef</span></span><span id=b>gh</span></div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}";
        let lifted = layout(html, &format!("{base}#s{{vertical-align:super}}"), 400.0);
        let (lift_h, _, lift_words) = one_line(&lifted.1, &lifted.0, "d");
        let (doc, root, _) = layout(
            html,
            &format!("{base}#s{{vertical-align:super}}#t{{vertical-align:top}}"),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let (h, _, words) = one_line(&root, &doc, "d");
        // With nothing written on it, the word inside the raised span rides that lift with the rest.
        assert_eq!(
            (lift_words[1].y, lift_words[1].h),
            (lift_words[2].y, lift_words[2].h),
            "the lift reaches every word in the span"
        );
        // Told `top`, it leaves the lift behind and goes to the top of the line — a top the tall
        // span beside the lift made, rather than the lift.
        assert!(
            (words[2].y - d.lines[0].rect.y).abs() < 0.01,
            "{words:?} in {:?}",
            d.lines
        );
        assert!(
            words[2].y < words[1].y,
            "the pinned word sits above the lifted one: {words:?}"
        );
        // The lift it was left out of stands untouched for the word that stayed inside it, and the
        // pinned box disturbs the line no more than the box it replaced: the tall span beside it had
        // already made the line as tall as both.
        assert_eq!(
            (words[1].y, words[1].h),
            (lift_words[1].y, lift_words[1].h),
            "the span's own word was moved"
        );
        assert_eq!(h, lift_h, "the line is {h} against {lift_h}");
    }

    /// §CSS21 §10.8.1: `middle` sets "the vertical midpoint of the box ... with the baseline of the
    /// parent box plus half the x-height of the parent" — a quarter of the font a box is aligned
    /// against, this engine's x-height being half the em. It is the one value that measures the box it
    /// was written on rather than a distance off a baseline, so the box is put where its middle is and
    /// nothing else about the line moves: the tall span beside it had already made the line roomy
    /// enough for the box to be put anywhere in it.
    #[test]
    fn a_box_told_its_middle_sits_on_the_half_x_height_of_its_parent() {
        let html = "<div id=d>ab<span id=s>cd</span><span id=b>ef</span></div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}";
        let plain = layout(html, base, 400.0);
        let (plain_h, _, plain_words) = one_line(&plain.1, &plain.0, "d");
        let (doc, root, _) = layout(html, &format!("{base}#s{{vertical-align:middle}}"), 400.0);
        let d = by_id(&root, &doc, "d");
        let (h, _, words) = one_line(&root, &doc, "d");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        // Half of the 15px it is aligned against is the x-height this engine knows, and `middle` asks
        // for the half of that: the box's middle sits a quarter of the font above the baseline the
        // line was given.
        let middle = words[1].y + words[1].h / 2.0;
        assert!(
            (line_base - middle - 3.75).abs() < 0.01,
            "middle at {middle}, baseline at {line_base}: {words:?}"
        );
        // The box was moved, not stretched, and the line was already tall enough for wherever the
        // value puts it.
        assert_eq!(words[1].h, plain_words[1].h, "the box was stretched");
        assert_eq!(h, plain_h, "the line is {h} against {plain_h}");
        assert_eq!(
            (words[0], words[2]),
            (plain_words[0], plain_words[2]),
            "a word that asked for nothing was moved"
        );
    }

    /// "Half the x-height of the *parent*": a box set smaller than the line it stands in is lifted a
    /// quarter of the font it is aligned against all the same, which is what keeps it level with the
    /// other boxes set `middle` in the same text. Its own 9px would have asked for 2.25.
    #[test]
    fn a_middle_is_measured_off_the_font_a_box_is_aligned_against() {
        let html = "<div id=d>ab<span id=s>cd</span><span id=b>ef</span></div>";
        let (doc, root, _) = layout(
            html,
            "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}\
             #s{font-size:9px;vertical-align:middle}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let (_, _, words) = one_line(&root, &doc, "d");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        let middle = words[1].y + words[1].h / 2.0;
        assert!(
            (line_base - middle - 3.75).abs() < 0.01,
            "the box's own font was read instead: middle at {middle}, baseline at {line_base}"
        );
        // And it rode there as the small box its own font measured.
        assert!(words[1].w < words[0].w, "{words:?}");
    }

    /// For a picture it is the margin box that `middle` centres, and a box standing on its baseline has
    /// its middle well above that baseline — so the value brings it *down*, by half the box less the
    /// half x-height. A 20px picture aligned against this 15px line comes down by six and a quarter,
    /// where a breaker that read `middle` as a lift would have sent it up by very near the same.
    #[test]
    fn a_box_whose_middle_is_below_its_baseline_is_lowered_by_it() {
        let html = "<div id=d>ab<img id=i>cd<span id=b>ef</span></div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}\
                    #i{width:10px;height:20px}";
        let plain = layout(html, base, 400.0);
        let (doc, root, _) = layout(html, &format!("{base}#i{{vertical-align:middle}}"), 400.0);
        let p = by_id(&plain.1, &plain.0, "i").rect;
        let m = by_id(&root, &doc, "i").rect;
        // Half of the 20px box back down from where its baseline stood, and the 3.75 back up again.
        assert!((m.y - p.y - 6.25).abs() < 0.01, "{m:?} against {p:?}");
        assert_eq!(m.h, p.h, "the box was stretched");
        let d = by_id(&root, &doc, "d");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        assert!(
            (line_base - (m.y + m.h / 2.0) - 3.75).abs() < 0.01,
            "middle at {} against a baseline at {}",
            m.y + m.h / 2.0,
            line_base
        );
    }

    /// The midpoint is set against the box a word was written *in*, so inside a box that was itself
    /// raised it is measured off that box's raised baseline: the five the `super` asked for, and a
    /// quarter of the font over the top of them.
    #[test]
    fn a_middle_inside_a_raised_box_rides_the_lift_it_was_given() {
        let html = "<div id=d>ab<span id=s>cd<span id=t>ef</span></span><span id=b>gh</span></div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}";
        let (doc, root, _) = layout(
            html,
            &format!("{base}#s{{vertical-align:super}}#t{{vertical-align:middle}}"),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let (_, _, words) = one_line(&root, &doc, "d");
        assert_eq!(words.len(), 4, "{words:?}");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        // The span itself rides five above the line's baseline, the font it is aligned against being
        // the block's 15px.
        assert!(
            (words[0].y - words[1].y - 5.0).abs() < 0.01,
            "the lift is not the one expected: {words:?}"
        );
        let middle = words[2].y + words[2].h / 2.0;
        assert!(
            (line_base - middle - 8.75).abs() < 0.01,
            "middle at {middle} against a baseline at {line_base}: {words:?}"
        );
    }

    /// §CSS21 §10.8.1: `text-top` "align[s] the top of the box with the top of the parent's content
    /// area" — not with the top of the line, which is the edge `top` reaches for, and not with
    /// anything the box's own `line-height` makes. This engine's content area is the font's em box,
    /// four fifths of the font above the baseline and the rest of the em below, so a box of
    /// `line-height: 20px` told `text-top` in text set at 15px has its top twelve above the baseline
    /// the line was given and the eight its height leaves hanging below it.
    #[test]
    fn a_box_told_its_text_top_lines_its_top_with_the_font_it_was_aligned_against() {
        let html = "<div id=d>ab<span id=s>cd</span>ef</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}";
        let plain = layout(html, base, 400.0);
        let (_, _, plain_words) = one_line(&plain.1, &plain.0, "d");
        let (doc, root, _) = layout(html, &format!("{base}#s{{vertical-align:text-top}}"), 400.0);
        let d = by_id(&root, &doc, "d");
        let (_, _, words) = one_line(&root, &doc, "d");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        assert!(
            (line_base - words[1].y - 12.0).abs() < 0.01,
            "top at {} against a baseline at {line_base}: {words:?}",
            words[1].y
        );
        // The twelve is where the parent's font ends rather than where the box does: three below the
        // baseline is the em's own fifth, and the five past that is the box's own doing.
        assert!(
            (words[1].bottom() - line_base - 8.0).abs() < 0.01,
            "the box hangs below the area it was lined up with: {words:?}"
        );
        assert_eq!(words[1].h, plain_words[1].h, "the box was stretched");
        assert_eq!(
            words[0].y, words[2].y,
            "the words outside it parted: {words:?}"
        );
    }

    /// The other edge of the same area, read the same way: `text-bottom` "align[s] the bottom of the
    /// box with the bottom of the parent's content area". A box with more below its baseline than the
    /// parent's font has goes *up* until its bottom stands where the font's does — three below the
    /// baseline here — which is the opposite direction from the one the name suggests.
    #[test]
    fn a_box_told_its_text_bottom_lines_its_bottom_with_the_font_it_was_aligned_against() {
        let html = "<div id=d>ab<span id=s>cd</span><span id=b>ef</span></div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}";
        let plain = layout(html, base, 400.0);
        let (plain_h, _, plain_words) = one_line(&plain.1, &plain.0, "d");
        let (doc, root, _) = layout(
            html,
            &format!("{base}#s{{vertical-align:text-bottom}}"),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let (h, _, words) = one_line(&root, &doc, "d");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        assert!(
            (words[1].bottom() - line_base - 3.0).abs() < 0.01,
            "bottom at {} against a baseline at {line_base}: {words:?}",
            words[1].bottom()
        );
        // The line was already as tall as the tall span beside it made it, and a box seventeen above
        // the baseline still stands inside that.
        assert_eq!(h, plain_h, "the line is {h} against {plain_h}");
        assert_eq!(
            (words[0], words[2]),
            (plain_words[0], plain_words[2]),
            "a word that asked for nothing was moved"
        );
    }

    /// For a picture it is the margin box that gets lined up with the parent's content area, as
    /// §CSS21 §10.8.1 says of "all other elements", and a box taller than that area is *lowered* by
    /// either value rather than lifted: a 30px picture told `text-top` brings its top down to twelve
    /// above the baseline and leaves eighteen below, and told `text-bottom` it stands its bottom three
    /// below — twenty-seven above the baseline, where it had been thirty.
    #[test]
    fn a_picture_told_its_text_edge_is_measured_by_its_margin_box() {
        let html = "<div id=d>ab<img id=i>cd</div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#i{width:10px;height:30px}";
        let (doc, root, _) = layout(html, &format!("{base}#i{{vertical-align:text-top}}"), 400.0);
        let d = by_id(&root, &doc, "d");
        let up = by_id(&root, &doc, "i").rect;
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        assert!(
            (line_base - up.y - 12.0).abs() < 0.01,
            "top at {} against a baseline at {line_base}: {up:?}",
            up.y
        );
        assert!(
            (up.bottom() - line_base - 18.0).abs() < 0.01,
            "{up:?} against a baseline at {line_base}"
        );
        assert_eq!(up.h, 30.0, "the box was stretched");
        let (doc, root, _) = layout(
            html,
            &format!("{base}#i{{vertical-align:text-bottom}}"),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let down = by_id(&root, &doc, "i").rect;
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        assert!(
            (down.bottom() - line_base - 3.0).abs() < 0.01,
            "bottom at {} against a baseline at {line_base}: {down:?}",
            down.bottom()
        );
        assert!(
            (line_base - down.y - 27.0).abs() < 0.01,
            "{down:?} against a baseline at {line_base}"
        );
    }

    /// "The parent's content area" is the box a word was written *in*, standing where that box was
    /// put: inside a span raised by `super`, the top to line up with is twelve above the span's own
    /// raised baseline, five above the one the line was given.
    #[test]
    fn a_text_edge_inside_a_raised_box_rides_the_lift_it_was_given() {
        let html = "<div id=d>ab<span id=s>cd<span id=t>ef</span></span><span id=b>gh</span></div>";
        let base = "#d{width:400px;font-size:15px;line-height:20px}#b{line-height:60px}";
        let (doc, root, _) = layout(
            html,
            &format!("{base}#s{{vertical-align:super}}#t{{vertical-align:text-top}}"),
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let (_, _, words) = one_line(&root, &doc, "d");
        assert_eq!(words.len(), 4, "{words:?}");
        let line_base = d.lines[0].rect.y + d.lines[0].baseline;
        // The span rides a third of the block's 15px above the line's baseline…
        assert!(
            (words[0].y - words[1].y - 5.0).abs() < 0.01,
            "the lift is not the one expected: {words:?}"
        );
        // …and the word inside it is lined up with the area of that raised box.
        assert!(
            (line_base - words[2].y - 17.0).abs() < 0.01,
            "top at {} against a baseline at {line_base}: {words:?}",
            words[2].y
        );
    }

    #[test]
    fn an_inline_block_rides_the_line_and_lifts_it() {
        let (doc, root, _) = layout(
            "<div id=d>ab<span id=i></span>cd</div>",
            "#d{width:400px;line-height:20px}#i{display:inline-block;width:30px;height:40px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let i = by_id(&root, &doc, "i");
        assert_eq!((i.rect.w, i.rect.h), (30.0, 40.0));
        // It is part of the line rather than a line of its own, so the text after
        // it continues on the same one, to its right.
        assert_eq!(d.lines.len(), 1, "lines: {:?}", d.lines);
        let mut run = Vec::new();
        texts(d, &mut run);
        assert_eq!(run.len(), 2, "fragments: {run:?}");
        assert!(run[1].x >= i.rect.right(), "{run:?}");
        // A 40px box on a 20px strut makes the line, and the block, that much
        // taller.
        assert!(d.rect.h >= 40.0, "{:?}", d.rect);
    }

    #[test]
    fn an_inline_block_shrink_wraps_instead_of_filling_the_line() {
        let (doc, root, _) = layout(
            "<div id=d><span id=i>one two</span></div>",
            "#d{width:60px;line-height:20px}#i{display:inline-block}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let i = by_id(&root, &doc, "i");
        // Its width is the widest its content can be — both words on one line —
        // not the 60px the block offers.
        let mut run = Vec::new();
        texts(i, &mut run);
        assert_eq!(run.len(), 2, "fragments: {run:?}");
        assert_eq!(run[0].y, run[1].y, "the box is wide enough for both words");
        assert!(
            (i.rect.right() - (run[1].x + run[1].w)).abs() < 0.01,
            "{run:?}"
        );
        assert!(i.rect.w < 60.0, "{:?}", i.rect);
        assert_eq!(line_owner(d).expect("line boxes").lines.len(), 1);
    }

    #[test]
    fn a_block_inside_a_plain_inline_is_not_lost() {
        let (doc, root, _) = layout(
            "<div id=c>before<span id=s>inline<div id=b>block</div>after</span>end</div>",
            "#c{width:400px;line-height:20px}#b{height:40px}",
            400.0,
        );
        let shown = shown(&root, &doc, "c");
        for word in ["before", "inline", "block", "after", "end"] {
            assert!(shown.contains(word), "missing {word} in {shown:?}");
        }
        assert!(by_id(&root, &doc, "b").rect.y >= 20.0);
        assert_eq!(by_id(&root, &doc, "b").rect.h, 40.0);
    }

    #[test]
    fn webkit_line_clamp_limits_the_lines_it_generates() {
        let (doc, root, _) = layout(
            "<div id=c><span id=t>one two three four</span></div>",
            "#c{width:30px;line-height:20px}#t{display:-webkit-box;-webkit-line-clamp:2;overflow:hidden}",
            400.0,
        );
        let title = by_id(&root, &doc, "t");
        assert_eq!(line_owner(title).expect("clamped lines").lines.len(), 2);
        let shown = shown(&root, &doc, "t");
        assert!(
            !shown.contains("four"),
            "text beyond the clamp was laid out: {shown:?}"
        );
    }

    #[test]
    fn inline_flex_is_an_atomic_inline_flex_container() {
        let (doc, root, _) = layout(
            "<div id=d>ab<span id=i><div id=a></div><div id=b></div></span>cd</div>",
            "#d{width:400px;line-height:20px}#i{display:inline-flex}\
             #a,#b{width:30px;height:40px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let i = by_id(&root, &doc, "i");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!((i.rect.w, i.rect.h), (60.0, 40.0), "{i:?}");
        assert!(
            (b.rect.x - a.rect.x - 30.0).abs() < 0.01,
            "the flex row was not delegated"
        );
        assert_eq!(d.lines.len(), 1, "lines: {:?}", d.lines);
        let mut run = Vec::new();
        texts(d, &mut run);
        assert_eq!(run.len(), 2, "fragments: {run:?}");
        assert!(
            run[1].x >= i.rect.right(),
            "the following text left the line"
        );
    }

    #[test]
    fn inline_grid_is_an_atomic_inline_grid_container() {
        let (doc, root, _) = layout(
            "<div id=d>ab<span id=i><div id=a></div><div id=b></div></span>cd</div>",
            "#d{width:400px;line-height:20px}#i{display:inline-grid;\
             grid-template-columns:30px 30px;grid-template-rows:40px}\
             #a,#b{width:30px;height:40px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let i = by_id(&root, &doc, "i");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!((i.rect.w, i.rect.h), (60.0, 40.0), "{i:?}");
        assert!(
            (b.rect.x - a.rect.x - 30.0).abs() < 0.01,
            "the grid tracks were not delegated"
        );
        assert_eq!(d.lines.len(), 1, "lines: {:?}", d.lines);
        let mut run = Vec::new();
        texts(d, &mut run);
        assert_eq!(run.len(), 2, "fragments: {run:?}");
        assert!(
            run[1].x >= i.rect.right(),
            "the following text left the line"
        );
    }

    #[test]
    fn inline_flex_intrinsic_size_includes_its_frame_once() {
        let (doc, root, _) = layout(
            "<div id=d><span id=i><div id=a></div></span></div>",
            "#d{width:400px}#i{display:inline-flex;padding:10px;border:2px solid}\
             #a{width:30px;height:40px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        assert_eq!(
            (i.rect.w, i.rect.h),
            (54.0, 64.0),
            "padding and border belong to the intrinsic border box once: {i:?}"
        );
    }

    #[test]
    fn empty_inline_grid_keeps_its_explicit_tracks() {
        let (doc, root, _) = layout(
            "<div id=d><span id=i></span></div>",
            "#d{width:400px}#i{display:inline-grid;grid-template-columns:30px 30px;grid-template-rows:40px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        assert_eq!((i.rect.w, i.rect.h), (60.0, 40.0), "{i:?}");
    }

    #[test]
    fn deep_inline_delegates_preserve_content_without_recurse_for_ever() {
        for display in ["inline-flex", "inline-grid"] {
            for wrapped in [false, true] {
                let mut html = String::from("<div id=outer>outer");
                for _ in 0..24 {
                    if wrapped {
                        html.push_str("<span><div>");
                    } else {
                        html.push_str("<div>");
                    }
                }
                html.push_str("inner");
                if wrapped {
                    html.push_str(&"</div></span>".repeat(24));
                    html.push_str("</div>");
                } else {
                    html.push_str(&"</div>".repeat(25));
                }
                let tracks = if display.ends_with("grid") {
                    "grid-template-columns:1fr;"
                } else {
                    ""
                };
                let css = format!("div{{display:{display};{tracks}}}");
                let (doc, root, _) = layout(&html, &css, 400.0);
                let outer = by_id(&root, &doc, "outer");
                assert!(
                    outer.rect.w.is_finite() && outer.rect.h.is_finite(),
                    "{display}, wrapped={wrapped}: {outer:?}"
                );
                let shown = shown(&root, &doc, "outer");
                assert!(
                    shown.contains("outer") && shown.contains("inner"),
                    "{display}, wrapped={wrapped}: lost content: {shown:?}"
                );
            }
        }
    }

    #[test]
    fn whitespace_between_blocks_generates_no_box() {
        let (doc, root, _) = layout(
            "<div id=p>\n  <div id=a>x</div>\n  <div id=b>y</div>\n</div>",
            "#p{width:200px;line-height:20px}#a,#b{height:10px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        // The two 10px blocks and nothing else: the indentation and newlines
        // between them collapse away, and the anonymous box left with nothing in
        // it is not rendered (§9.4.2).
        assert_eq!(p.children.len(), 2, "children: {:?}", box_tags(p));
        assert_eq!((p.rect.h, by_id(&root, &doc, "b").rect.y), (20.0, 10.0));
    }

    #[test]
    fn preserved_whitespace_between_blocks_is_content() {
        let (doc, root, _) = layout(
            "<div id=p>\n  <div id=a>x</div>\n</div>",
            "#p{width:200px;line-height:20px;white-space:pre}#a{height:10px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        // `pre` keeps those newlines, so the runs either side of `#a` are line boxes
        // of their own rather than markup noise: "\n  " is two lines, "\n" one.
        assert_eq!(p.children.len(), 3, "children: {:?}", box_tags(p));
        assert_eq!(p.rect.h, 40.0 + 10.0 + 20.0);
    }

    #[test]
    fn min_and_max_width_bracket_the_used_width() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div>",
            "#a{max-width:100px}#b{width:20px;min-width:80px;max-width:50px}",
            400.0,
        );
        // An auto width takes the whole line until `max-width` stops it…
        assert_eq!(by_id(&root, &doc, "a").rect.w, 100.0);
        // …and `min-width` wins over `max-width`, which wins over `width` (§10.4).
        assert_eq!(by_id(&root, &doc, "b").rect.w, 80.0);
    }

    #[test]
    fn a_percent_height_needs_a_definite_parent() {
        let (doc, root, _) = layout(
            "<div id=o><div id=c></div></div>",
            "#o{width:200px;height:200px}#c{height:50%}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "c").rect.h, 100.0);
        // With nothing definite to take a percentage of, it behaves as `auto`.
        let (doc2, root2, _) = layout(
            "<div id=o><div id=c></div></div>",
            "#o{width:200px}#c{height:50%}",
            400.0,
        );
        assert_eq!(by_id(&root2, &doc2, "c").rect.h, 0.0);
    }

    #[test]
    fn a_relative_shift_does_not_grow_its_parent() {
        // Offsets move the paint only: the space the box occupies is the space it
        // would have taken as `static`, so the block around it stays put (§9.4.3).
        let (doc, root, _) = layout(
            "<div id=o><div id=a></div><div id=b></div></div>",
            "#o{overflow:hidden}#a,#b{height:10px}#b{position:relative;top:60px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "o").rect.h, 20.0);
        assert_eq!(by_id(&root, &doc, "b").rect.y, 70.0);
    }

    #[test]
    fn a_bfc_wraps_its_own_floats() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i><div id=f></div></div></div>",
            "#o{width:400px}#i{overflow:hidden;width:200px}#f{float:left;width:50px;height:50px}",
            400.0,
        );
        // The float is contained twice over: by the BFC root that holds it, and by
        // the plain block above that has `#i` in flow.
        assert_eq!(by_id(&root, &doc, "i").rect.h, 50.0);
        assert_eq!(by_id(&root, &doc, "o").rect.h, 50.0);
    }

    #[test]
    fn an_inline_block_keeps_its_floats_to_itself() {
        let (doc, root, _) = layout(
            "<div id=d>ab <span id=i><div id=f></div></span>cd</div>",
            "#d{width:400px;line-height:20px}#i{display:inline-block;width:60px}\
             #f{float:left;width:100px;height:40px}",
            400.0,
        );
        let d = by_id(&root, &doc, "d");
        let i = by_id(&root, &doc, "i");
        assert_eq!(i.rect.w, 60.0);
        // The float overflows the 60px box but belongs to its formatting context,
        // and the box grows to wrap it vertically.
        assert_eq!(i.rect.h, 40.0);
        assert!(by_id(&root, &doc, "f").rect.right() > i.rect.right());
        // The line therefore resumes at the inline-block's own edge, not at the
        // float's, which the outside world never sees.
        let mut run = Vec::new();
        texts(d, &mut run);
        let last = run.last().copied().expect("text after the box");
        assert!(
            last.x - i.rect.right() < 1.0,
            "leaked float pushed the line to {}: {}",
            last.x,
            i.rect.right()
        );
    }

    #[test]
    fn absolute_anchors_to_the_far_edges() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;right:20px;bottom:10px;width:30px;height:10px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // The anchor is `#o`'s padding box, 220 × 120.
        assert_eq!((i.rect.x, i.rect.y), (170.0, 100.0));
    }

    #[test]
    fn absolute_stretches_between_both_edges() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;left:10px;right:20px;top:0;height:10px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // `width: auto` between two resolved edges is solved for, not shrink-wrapped.
        assert_eq!((i.rect.x, i.rect.w), (10.0, 190.0));
    }

    #[test]
    fn absolute_stretches_between_top_and_bottom() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;top:10px;bottom:20px;left:0;width:10px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // The height is solved out of the edges: 120 less the 10 and 20 insets.
        assert_eq!((i.rect.y, i.rect.h), (10.0, 90.0));
    }

    #[test]
    fn the_inset_shorthand_still_anchors_to_the_padding_box() {
        // The four offsets written as one declaration, which is how most overlays
        // are written. Lost in the cascade, the box falls back to its static
        // position and shrink-wraps to its content — a dialog in the middle of the
        // page instead of one covering it.
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px;border:5px solid #000}\
             #i{position:absolute;inset:0}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // `inset: 0` is the padding box, border excluded, with both sizes solved
        // out of the edges since neither `width` nor `height` was given.
        assert_eq!(
            (i.rect.x, i.rect.y, i.rect.w, i.rect.h),
            (5.0, 5.0, 220.0, 120.0)
        );
    }

    #[test]
    fn absolute_percentage_sizes_use_the_anchor_not_themselves() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;left:0;top:0;width:50%;height:50%}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // Half the anchor's 220 × 120. Half of itself would be a circle, and used
        // to come out a quarter of the anchor.
        assert_eq!((i.rect.w, i.rect.h), (110.0, 60.0));
    }

    #[test]
    fn a_stretched_absolute_box_fits_between_its_insets() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;left:10px;right:20px;top:0;bottom:10px;\
                 margin:5px;padding:20px 30px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // The insets bound the *margin* box, so 180 × 100 of border box is left
        // between them and the padding eats into that rather than the box growing
        // past the edges. Every one of these was charged twice before.
        assert_eq!((i.rect.x, i.rect.w), (15.0, 180.0));
        assert_eq!((i.rect.y, i.rect.h), (5.0, 100.0));
        assert_eq!((i.padding.x, i.padding.w), (45.0, 120.0));
        assert_eq!((i.padding.y, i.padding.h), (25.0, 60.0));
    }

    #[test]
    fn max_width_caps_a_stretched_absolute_box() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:400px;height:100px}\
             #i{position:absolute;left:0;right:0;top:0;max-width:100px}",
            600.0,
        );
        let i = by_id(&root, &doc, "i");
        // Stretched between the edges, then pulled back by `max-width` — the box
        // keeps the edge it was positioned from and leaves the other one short.
        assert_eq!((i.rect.x, i.rect.w), (0.0, 100.0));
    }

    #[test]
    fn auto_margins_centre_an_absolute_box() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;left:0;right:0;top:0;bottom:0;width:100px;height:40px;\
                 margin-left:auto;margin-right:auto;margin-top:auto;margin-bottom:auto}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // The 120 × 80 the insets and the size leave over splits evenly, which is
        // the only way to centre an absolutely positioned box (§10.3.7).
        assert_eq!((i.rect.x, i.rect.y), (60.0, 40.0));
    }

    #[test]
    fn one_auto_margin_takes_the_whole_leftover_out_of_flow() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;left:10px;right:0;top:0;width:100px;margin-left:auto}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // One side `auto` with both edges given: it takes the 110 that is left.
        assert_eq!(i.rect.x, 120.0);
    }

    #[test]
    fn a_fixed_box_is_pinned_to_the_viewport() {
        let (doc, root, _) = layout(
            "<div id=p><div id=i></div></div>",
            "#p{width:200px;height:1000px}#i{position:fixed;left:10px;bottom:5px;width:20px;height:10px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // `fixed` ignores `#p` entirely: the initial containing block is the
        // viewport, which the tests lay out 800 tall.
        assert_eq!((i.rect.x, i.rect.y), (10.0, 785.0));
    }

    #[test]
    fn an_absolute_box_inside_an_absolute_box_anchors_to_the_inner_one() {
        let (doc, root, _) = layout(
            "<div id=a><div id=b></div></div>",
            "#a{position:absolute;left:100px;top:50px;width:200px;height:100px}\
             #b{position:absolute;right:0;bottom:0;width:20px;height:10px}",
            400.0,
        );
        let b = by_id(&root, &doc, "b");
        assert_eq!((b.rect.x, b.rect.y), (280.0, 140.0));
    }

    #[test]
    fn max_width_clamps_a_float() {
        let (doc, root, _) = layout(
            "<div id=p><div id=f>x</div><div id=b></div></div>",
            "#p{width:200px}#f{float:left;width:400px;max-width:120px;height:10px}#b{height:10px}",
            400.0,
        );
        let f = by_id(&root, &doc, "f");
        assert_eq!(f.rect.w, 120.0);
        // And the block beside it is squeezed by the clamped width, not the 400.
        assert_eq!(by_id(&root, &doc, "b").rect.x, 0.0);
    }

    #[test]
    fn a_negative_margin_collapses_with_a_positive_one() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div>",
            "#a{height:10px;margin-bottom:-10px}#b{height:10px;margin-top:20px}",
            400.0,
        );
        // §10.4.3: the collapsed margin is the largest positive plus the most
        // negative one, so 20 − 10 rather than either margin alone.
        assert_eq!(by_id(&root, &doc, "b").rect.y, 20.0);
    }

    #[test]
    fn two_negative_margins_collapse_to_the_most_negative() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div>",
            "#a{height:10px;margin-bottom:-30px}#b{height:10px;margin-top:-10px}",
            400.0,
        );
        // No positive margin to keep them apart, and the pair pulls the boxes
        // over each other by the larger of the two (§10.4.3).
        assert_eq!(by_id(&root, &doc, "b").rect.y, -20.0);
    }

    #[test]
    fn margins_escape_through_an_empty_block() {
        let (doc, root, _) = layout(
            "<div id=z></div><div id=p><div id=q><div id=a></div></div></div><div id=b></div>",
            "#z{height:5px}#a{height:10px;margin-top:20px;margin-bottom:15px}#b{height:10px}",
            400.0,
        );
        let (p, a, b) = (
            by_id(&root, &doc, "p"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        // Neither `#p` nor `#q` has a border, padding or a BFC to stop them, so
        // `#a`'s margins escape two levels up: `#p` is only as tall as its child,
        // and the gaps appear outside it.
        assert_eq!((p.rect.y, p.rect.h), (25.0, 10.0));
        assert_eq!(a.rect.y, 25.0);
        assert_eq!(b.rect.y, 50.0);
    }

    #[test]
    fn absolute_percent_insets_use_the_anchor_box() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px;padding:10px}\
             #i{position:absolute;left:50%;top:25%;width:10px;height:10px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // 50% of the 220 padding-box width, 25% of its 120 height (§10.5).
        assert_eq!((i.rect.x, i.rect.y), (110.0, 30.0));
    }

    #[test]
    fn absolute_falls_back_to_the_viewport() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{width:200px;height:100px}#i{position:absolute;top:40px;left:20px;\
             width:10px;height:10px}",
            400.0,
        );
        // Nothing positioned above it, so the initial containing block — the
        // viewport — takes over, and `#o` never sees it in its flow.
        let i = by_id(&root, &doc, "i");
        assert_eq!((i.rect.x, i.rect.y), (20.0, 40.0));
        assert_eq!(by_id(&root, &doc, "o").rect.h, 100.0);
    }

    #[test]
    fn a_left_and_a_right_float_squeeze_the_line_between_them() {
        let (doc, root, _) = layout(
            "<div id=d><div id=l></div><div id=r></div>one two three four five six seven</div>",
            "#d{width:300px;line-height:20px}#l{float:left;width:60px;height:20px;margin-right:15px}\
             #r{float:right;width:50px;height:40px;margin-left:15px}",
            300.0,
        );
        let d = by_id(&root, &doc, "d");
        let (l, r) = (by_id(&root, &doc, "l"), by_id(&root, &doc, "r"));
        assert_eq!((l.rect.x, l.rect.w), (0.0, 60.0));
        assert_eq!((r.rect.x, r.rect.w), (250.0, 50.0));
        // The line runs between the two *margin* boxes: 75 to 235.
        let lines = line_owner(d).expect("line boxes");
        assert_eq!(
            (lines.lines[0].rect.x, lines.lines[0].rect.w),
            (75.0, 160.0)
        );
        let mut run = Vec::new();
        texts(d, &mut run);
        assert!(
            run.iter().all(|t| t.right() <= 235.0 + 0.01),
            "text over the right float: {run:?}"
        );
    }

    #[test]
    fn min_width_overrules_the_stretch_of_an_absolute_box() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px}\
             #i{position:absolute;left:10px;right:20px;min-width:180px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // The two insets ask for 170; `min-width` overrules the stretch and, `left`
        // winning the over-constrained equation, the box runs over `right` rather
        // than shifting to keep it (§10.3.7, §10.4).
        assert_eq!((i.rect.x, i.rect.w), (10.0, 180.0));
    }

    #[test]
    fn box_sizing_moves_the_stretch_and_the_bounds_of_an_absolute_box() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px}\
             #i{position:absolute;left:10px;right:20px;padding:10%;border:5px solid;\
                 box-sizing:border-box;max-width:80px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // Stretched to 170 *including* the 50px of padding (10% of the anchor's 200
        // on each side, §8.4) and border it asked for, then capped at a border-box
        // `max-width` of 80 — which leaves 30 of content, not 80.
        assert_eq!((i.rect.x, i.rect.w), (10.0, 80.0));
        assert_eq!((i.padding.x, i.padding.w), (35.0, 30.0));
        // The empty box is nothing but its own decorations: 20 + 20 of percentage
        // padding and 5 + 5 of border.
        assert_eq!(i.rect.h, 50.0);
    }

    #[test]
    fn an_auto_margin_takes_what_a_one_sided_inset_leaves() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px}\
             #i{position:absolute;right:0;bottom:0;width:30px;height:20px;\
                 margin-left:auto;margin-right:20px}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // Only the far edges are given, so each `auto` margin on that axis absorbs
        // the leftover: 200 − 30 − 20 across, and the 20px `bottom` inset down.
        assert_eq!((i.rect.x, i.rect.y), (150.0, 80.0));
    }

    #[test]
    fn min_height_beats_max_height_on_a_stretched_absolute_box() {
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:relative;width:200px;height:100px}\
             #i{position:absolute;top:25%;bottom:12.5%;left:0;width:40px;\
                 min-height:50%;max-height:25%}",
            400.0,
        );
        let i = by_id(&root, &doc, "i");
        // Both insets resolve against the anchor's 100 (§10.5), so the stretch asks
        // for 62.5; `max-height` takes it to 25 and `min-height`, which always
        // wins, puts it back to 50.
        assert_eq!((i.rect.y, i.rect.h), (25.0, 50.0));
    }

    #[test]
    fn a_vertical_percent_needs_a_definite_containing_block() {
        let (doc, root, _) = layout(
            "<div id=a></div><div id=b></div>",
            "#a{height:50%}#b{height:400px;max-height:50%}",
            400.0,
        );
        // `<body>`'s height is not definite, so neither percentage can resolve:
        // `height` falls back to `auto` and `max-height` has no effect at all
        // (§10.5, §10.7).
        assert_eq!(by_id(&root, &doc, "a").rect.h, 0.0);
        assert_eq!(by_id(&root, &doc, "b").rect.h, 400.0);
    }

    #[test]
    fn a_vertical_percent_of_a_definite_height_resolves() {
        let (doc, root, _) = layout(
            "<div id=o><div id=a></div><div id=b></div></div>",
            "#o{height:200px}#a{height:50%}#b{height:10px;min-height:25%;max-height:12.5%}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 100.0);
        // Half of 200 beats an eighth of it: `min-height` wins as it always does.
        assert_eq!(by_id(&root, &doc, "b").rect.h, 50.0);
    }

    #[test]
    fn calc_mixes_pixels_an_em_and_a_vertical_percent() {
        let (doc, root, _) = layout(
            "<div id=o><div id=a></div><div id=b></div></div>",
            "#o{height:200px}#a{height:calc(50% + 10px)}#b{height:10px;min-height:calc(50% - 20px)}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 110.0);
        assert_eq!(by_id(&root, &doc, "b").rect.h, 80.0);
        // An `em` term joins the sum and keeps its own reference with it: the font of the box the
        // height was written on, measured here where that font has long since settled.
        let (doc, root, _) = layout(
            "<div id=o><div id=a></div></div>",
            "#o{height:200px}#a{height:calc(50% + 2em);font-size:30px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "a").rect.h,
            160.0,
            "half the 200px block it stands in, and two of this box's own 30px font"
        );
    }

    #[test]
    fn clipped_overflow_does_not_grow_the_page() {
        // What a scroll container hides is that container's own business: the page
        // gets no scrollbar for it (§10.5).
        let (doc, root, stats) = layout(
            "<div id=p><div id=c></div></div>",
            "#p{width:200px;height:30px;overflow:hidden}#c{width:600px;height:60px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        assert_eq!((p.rect.h, p.scroll_height), (30.0, 60.0));
        assert_eq!((stats.scroll.w, stats.scroll.h), (400.0, 30.0));
    }

    #[test]
    fn a_clipping_document_root_keeps_its_scroll_area() {
        let (_doc, root, stats) = layout(
            "<div id=c></div>",
            "html{overflow:hidden}#c{height:1000px}",
            400.0,
        );
        assert_eq!(root.scroll_height, 1000.0);
        assert_eq!(
            stats.scroll.h, 1000.0,
            "the root's own scroll box is the document's scrollable extent"
        );
    }

    #[test]
    fn overflow_that_nothing_clips_does_grow_the_page() {
        // The same content with no clipper on the way, and the page scrolls to it.
        let (_doc, _root, stats) = layout(
            "<div id=p><div id=c></div></div>",
            "#p{width:200px;height:30px}#c{width:600px;height:60px}",
            400.0,
        );
        assert_eq!((stats.scroll.w, stats.scroll.h), (600.0, 60.0));
    }

    #[test]
    fn a_collapsed_float_reaches_only_the_nearest_clipper() {
        // Two clippers with a plain block between them: the float escapes the
        // block that collapses, the nearest clipper takes it as scroll area, and
        // neither the outer clipper nor the page hears about it.
        let (doc, root, stats) = layout(
            "<div id=p><div id=q><div id=o><div id=f></div></div></div></div>",
            "#p{width:200px;height:30px;overflow:hidden}\
             #q{width:200px;height:20px;overflow:auto}#o{width:200px}\
             #f{float:left;width:50px;height:60px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "o").rect.h, 0.0);
        assert_eq!(by_id(&root, &doc, "q").scroll_height, 60.0);
        // `#p` hears none of it — `#q` hid the float — so all `#p` scrolls to is
        // its own 30-tall scroll port. A scroll area is never smaller than the
        // area it shows, which is what keeps a clamped offset from going negative.
        assert_eq!(by_id(&root, &doc, "p").scroll_height, 30.0);
        assert_eq!(stats.scroll.h, 30.0);
    }

    #[test]
    fn a_scroll_container_reports_its_horizontal_scroll_area() {
        // Sideways overflow is a scroll container's own business exactly as the
        // vertical kind is: the container reports it, the page gets no scrollbar.
        let (doc, root, stats) = layout(
            "<div id=p><div id=c></div></div>",
            "#p{width:100px;height:40px;overflow:auto}#c{width:300px;height:10px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        assert_eq!((p.scroll_width, p.scroll_height), (300.0, 40.0));
        assert_eq!((stats.scroll.w, stats.scroll.h), (400.0, 40.0));
    }

    #[test]
    fn a_scroll_area_is_measured_from_the_scroll_port() {
        // The port is the padding box, so border and padding are part of the area
        // that scrolls: the 15px the content sits in from the border box counts,
        // and so does reaching past the port's far edge (§CSS-OVERFLOW-3 §2.2).
        let (doc, root, _) = layout(
            "<div id=p><div id=c></div></div>",
            "#p{width:100px;height:40px;padding:10px;border:5px solid #000;overflow:auto}#c{width:200px;height:150px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        // Scroll port 120 x 60 at an 15px offset; content reaches 215 x 165.
        assert_eq!((p.border.w, p.border.h), (120.0, 60.0));
        assert_eq!((p.scroll_width, p.scroll_height), (210.0, 160.0));
    }

    #[test]
    fn a_link_in_visible_overflow_still_answers_to_a_click() {
        // `#l` paints below a parent 20px tall and nothing clips it, so a click
        // down there has to reach it. Descending only through ancestor rects loses
        // it, and a link nothing can click is worse than no link at all.
        let (doc, root, _) = layout(
            "<div id=w><a id=l>go</a></div>",
            "#w{width:200px;height:20px}#l{display:block;height:60px}",
            400.0,
        );
        assert!(clicked(&root, &doc, "l", 10.0, 40.0));
        assert!(clicked(&root, &doc, "l", 10.0, 10.0));
        assert!(
            !clicked(&root, &doc, "w", 10.0, 40.0),
            "the parent does not reach that far"
        );
    }

    #[test]
    fn a_link_a_scroll_port_hides_is_not_clickable() {
        // Below the port the link is not painted, so it must not answer to a click
        // either. The 10px border is the part of `#p` that still paints past its
        // own port, which is what makes the two regions differ here.
        let (doc, root, _) = layout(
            "<div id=p><a id=l>go</a></div>",
            "#p{width:200px;height:20px;border:10px solid #000;overflow:hidden}#l{display:block;height:60px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        assert_eq!((p.rect.h, p.border.h), (40.0, 20.0));
        assert!(clicked(&root, &doc, "l", 10.0, 15.0), "inside the port");
        assert!(
            !clicked(&root, &doc, "l", 10.0, 35.0),
            "hidden past the port"
        );
        assert!(
            clicked(&root, &doc, "p", 10.0, 35.0),
            "its border still takes the click"
        );
    }

    #[test]
    fn nested_scroll_ports_narrow_what_a_click_can_reach() {
        // `#q` clips its own overflow and sits inside `#p`, which clips `#q`. Both
        // ports bind the link, and the outer one still lets `#p` answer where the
        // inner content is long gone.
        let (doc, root, _) = layout(
            "<div id=p><div id=q><a id=l>go</a></div></div>",
            "#p{width:200px;height:100px;overflow:hidden}#q{width:200px;height:20px;overflow:hidden}#l{display:block;height:40px}",
            400.0,
        );
        assert!(clicked(&root, &doc, "l", 10.0, 10.0), "inside both ports");
        assert!(
            !clicked(&root, &doc, "l", 10.0, 30.0),
            "past the inner port"
        );
        assert!(
            !clicked(&root, &doc, "q", 10.0, 30.0),
            "`#q` ends at 20; only `#p` is painted at 30"
        );
        assert!(
            clicked(&root, &doc, "p", 10.0, 30.0),
            "and `#p` is painted there"
        );
    }

    #[test]
    fn the_overflow_of_an_absolute_box_reaches_its_anchor() {
        let css = "#o{position:relative;width:200px;height:20px}\
                   #i{position:absolute;top:0;left:0;width:40px;height:10px}\
                   #c{height:60px}";
        let (doc, root, stats) = layout(
            "<div id=o><div id=i><div id=c></div></div></div>",
            css,
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "i").rect.h, 10.0);
        // The abspos box is out of flow so `#o` never grows, but what sticks out
        // of the box still paints and so still extends the page.
        assert_eq!(by_id(&root, &doc, "o").rect.h, 20.0);
        assert_eq!(stats.scroll.h, 60.0);
        // …unless the box itself clips it.
        let (_doc, _root, stats) = layout(
            "<div id=o><div id=i><div id=c></div></div></div>",
            &format!("{css}#i{{overflow:hidden}}"),
            400.0,
        );
        assert_eq!(stats.scroll.h, 20.0);
    }

    #[test]
    fn every_clipping_overflow_wraps_its_floats() {
        for overflow in ["auto", "scroll", "clip"] {
            let css = format!(
                "#i{{width:200px;overflow:{overflow}}}#f{{float:left;width:50px;height:50px}}\
                 #n{{height:10px}}"
            );
            let (doc, root, _) = layout(
                "<div id=i><div id=f></div></div><div id=n></div>",
                &css,
                400.0,
            );
            let i = by_id(&root, &doc, "i");
            assert_eq!(i.rect.h, 50.0, "`overflow: {overflow}` must wrap its float");
            assert_eq!(
                by_id(&root, &doc, "n").rect.y,
                50.0,
                "`overflow: {overflow}` must keep the float out of the next box"
            );
        }
    }

    #[test]
    fn a_flow_root_wraps_its_floats_without_clipping() {
        let (doc, root, _) = layout(
            "<div id=i><div id=f></div></div><div id=n></div>",
            "#i{width:200px;display:flow-root}#f{float:left;width:50px;height:50px}\
             #n{height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "i").rect.h, 50.0);
        assert_eq!(by_id(&root, &doc, "n").rect.y, 50.0);
        // Containment is not clipping: nothing overflows, so there is no scroll
        // area to report.
        assert_eq!(by_id(&root, &doc, "i").scroll_height, 0.0);
    }

    #[test]
    fn a_relative_box_leaves_its_float_with_the_ancestor() {
        // §9.4: `relative` makes a containing block but not a formatting context,
        // so the float still collapses out of the box and down the tree.
        let (doc, root, _) = layout(
            "<div id=i><div id=f></div></div><div id=n></div>",
            "#i{width:200px;position:relative}#f{float:left;width:50px;height:50px}\
             #n{height:10px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "i").rect.h, 0.0);
        assert_eq!(by_id(&root, &doc, "n").rect.y, 0.0);
    }

    #[test]
    fn only_the_nearest_formatting_context_sees_a_float() {
        // The inner BFC takes the float, so the outer context only ever sees the
        // 60 × 30 box it holds — never the 200 × 90 float inside it.
        let (doc, root, _) = layout(
            "<div id=o><div id=i><div id=f></div></div>ab</div>",
            "#o{width:400px;line-height:20px}#i{width:60px;height:30px;overflow:hidden}\
             #f{float:left;width:200px;height:90px}",
            400.0,
        );
        let o = by_id(&root, &doc, "o");
        let i = by_id(&root, &doc, "i");
        assert_eq!((i.rect.w, i.rect.h), (60.0, 30.0));
        assert_eq!(o.rect.h, 50.0, "the float stayed inside `#i`");
        let mut run = Vec::new();
        texts(o, &mut run);
        let last = run.last().copied().expect("the text after the box");
        // The line starts at the container's own edge, just below the 30px box: the
        // float inside it never reached this formatting context.
        assert_eq!(last.x, 0.0, "a leaked float moved the line aside");
        assert!(
            (last.y - 30.0).abs() < 0.01,
            "the line did not land below the box: {last:?}"
        );
    }

    #[test]
    fn a_float_blockifies_the_inline_it_was_written_in() {
        // §9.7 blockifies a float, so a `<span>` that floats joins the tree as a
        // block-level box instead of a group of line content, and it is placed like
        // any other float: the line it was written in has already taken the band
        // above it, so it comes down at the containing block's edge below that line.
        let (doc, root, _) = layout(
            "<div id=c>text <span id=f>fl</span> after</div>",
            "#c{width:200px;line-height:20px}#f{float:left;width:60px;height:20px}",
            400.0,
        );
        let f = by_id(&root, &doc, "f");
        assert_eq!(f.kind, BoxKind::Block, "the floated span stayed inline");
        assert_eq!((f.rect.x, f.rect.w, f.rect.h), (0.0, 60.0, 20.0));
        assert_eq!(
            f.rect.y, 20.0,
            "the float did not drop below the line it came from"
        );
    }

    #[test]
    fn a_float_wraps_the_floats_inside_it_whatever_its_display_said() {
        // §9.4.1 and §9.7 give every float a block formatting context of its own,
        // even one whose `display` said `inline` — and that context is what makes
        // the box's height wrap the float inside it rather than leave a 0-high box
        // with content hanging out of it.
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{float:left;display:inline;width:100px}#i{float:left;width:50px;height:40px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "o").rect.h, 40.0);
    }

    #[test]
    fn an_out_of_flow_box_wraps_the_float_inside_it() {
        // The same reading for `position`: an absolutely positioned box roots a
        // formatting context too, so declaring it `inline` does not shrink it to
        // nothing around the float it holds.
        let (doc, root, _) = layout(
            "<div id=o><div id=i></div></div>",
            "#o{position:absolute;display:inline;top:0;left:0;width:100px}\
             #i{float:left;width:50px;height:40px}",
            400.0,
        );
        let o = by_id(&root, &doc, "o");
        assert_eq!((o.rect.h, o.kind), (40.0, BoxKind::OutOfFlow));
    }

    #[test]
    fn a_plain_inline_is_not_blockified_by_its_overflow() {
        // Blockification belongs to `float` and the out-of-flow positions alone. A
        // plain inline stays an inline box, and `overflow` — which §11.1.1 does not
        // apply to a non-replaced inline — neither makes it a scroll container nor
        // lets it wrap anything.
        let (doc, root, _) = layout(
            "<div id=c><span id=s>one</span></div>",
            "#s{overflow:hidden}",
            400.0,
        );
        let s = by_id(&root, &doc, "s");
        assert_eq!(s.kind, BoxKind::Inline);
        assert_eq!(
            s.scroll_height, 0.0,
            "a plain inline is not a scroll container"
        );
    }

    #[test]
    fn a_padding_percentage_measures_the_containing_blocks_width() {
        // §8.3 and §10.2: a percentage padding takes the containing block's *width*
        // on every edge, the top and bottom included — the quirk that makes a
        // percentage padding scale with the column, not the row — and `calc()`
        // mixes into the same reference. 5 % of 400 plus 5 px is 25 on each edge, so
        // a 100 × 0 box becomes 150 × 50 outside.
        let (doc, root, _) = layout(
            "<div id=o><div id=p></div></div>",
            "#o{width:400px}#p{width:100px;height:0;padding:calc(5% + 5px)}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        assert_eq!((p.rect.w, p.rect.h), (150.0, 50.0));
        assert_eq!((p.padding.x, p.padding.w), (25.0, 100.0), "the content box");
    }

    #[test]
    fn calc_mixes_pixels_and_a_horizontal_percent_everywhere() {
        // Width, margins and the insets of an out-of-flow box all take the
        // containing block's width as the percentage's reference; the vertical inset
        // takes its height instead, which is what makes the two sides differ
        // (§10.2, §10.3.7).
        let (doc, root, _) = layout(
            "<div id=w></div><div id=m></div><div id=h><div id=a></div></div>",
            "#w{width:calc(50% + 10px);height:5px}#m{width:20px;margin-left:calc(50% - 10px);height:5px}\
             #h{height:200px;position:relative}#a{position:absolute;left:calc(25%);top:calc(50% - 5px);width:10px;height:10px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "w").rect.w,
            210.0,
            "`calc(50% + 10px)` of 400"
        );
        assert_eq!(
            by_id(&root, &doc, "m").rect.x,
            190.0,
            "`calc(50% - 10px)` of 400"
        );
        // `#h` holds the two 5px boxes above it, so its padding box starts at 10.
        let a = by_id(&root, &doc, "a");
        assert_eq!((a.rect.x, a.rect.y), (100.0, 105.0));
    }

    // ---- replaced boxes and their pictures -----------------------------------

    /// A decoded picture `w` × `h` of nothing in particular, in the store an
    /// `<img src="p.png">` would look it up in.
    fn picture(w: u32, h: u32) -> Images {
        let mut images = Images::default();
        images.insert(
            "p.png".to_string(),
            Arc::new(ImageBits {
                width: w,
                height: h,
                raster_scale: 1,
                rgba: Arc::new(vec![0; (w as usize) * (h as usize) * 4]),
                src: "p.png".to_string(),
                current_color: None,
            }),
        );
        images
    }

    /// As [`layout`], with the page's decoded pictures in hand.
    fn laid_out(html: &str, css: &str, w: f32, images: &Images) -> (Document, LayoutBox) {
        let (doc, root, _) = laid_out_tall(html, css, w, images);
        (doc, root)
    }

    fn laid_out_tall(
        html: &str,
        css: &str,
        w: f32,
        images: &Images,
    ) -> (Document, LayoutBox, FlowStats) {
        let mut doc = frits_html::parse(html).doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(&format!("{RESET}{css}")));
        eng.restyle(&mut doc);
        let mut text = TextMeasurer::new();
        let (root, stats) = layout_flow_with_images(&doc, Sz { w, h: 800.0 }, &mut text, images);
        (doc, root, stats)
    }

    #[test]
    fn an_image_takes_the_size_of_the_picture_it_wears() {
        let with = laid_out("<p><img id=i src=p.png></p>", "", 400.0, &picture(20, 10));
        let i = by_id(&with.1, &with.0, "i");
        assert_eq!((i.rect.w, i.rect.h), (20.0, 10.0), "the picture's own size");
        assert_eq!(i.kind, BoxKind::Replaced);
        assert!(
            i.image.is_some(),
            "and the bits travel with the box that painted them"
        );

        // The same page before the picture arrives: no size to take, and nothing
        // invented for the sake of filling the space.
        let waiting = laid_out("<p><img id=i src=p.png></p>", "", 400.0, &Images::default());
        let i = by_id(&waiting.1, &waiting.0, "i");
        assert_eq!(
            (i.rect.w, i.rect.h),
            (0.0, 0.0),
            "a picture on the wire is no size"
        );
        assert!(i.image.is_none());

        // A `src` the store has nothing for — a 404, a typo — is the same empty box.
        let missing = laid_out(
            "<p><img id=i src=gone.png></p>",
            "",
            400.0,
            &picture(20, 10),
        );
        assert_eq!(by_id(&missing.1, &missing.0, "i").rect.w, 0.0);
    }

    #[test]
    fn mathml_space_uses_its_presentational_dimensions() {
        let (doc, root) = laid_out(
            "<div><math><mspace id=space width='77px' height='23px'></mspace></math></div>",
            "",
            400.0,
            &Images::default(),
        );
        let space = by_id(&root, &doc, "space");
        assert_eq!((space.rect.w, space.rect.h), (77.0, 23.0));
    }

    #[test]
    fn a_fixed_height_scales_the_picture_through_its_own_ratio() {
        // §CSS21 §10.3.2: one dimension settled, the other follows the picture. A
        // 20×10 picture four pixels tall is eight wide, and the box wraps nothing to
        // find out.
        let (doc, root) = laid_out(
            "<p><img id=i src=p.png style=\"height:4px\"></p>",
            "",
            400.0,
            &picture(20, 10),
        );
        let i = by_id(&root, &doc, "i");
        assert_eq!((i.rect.w, i.rect.h), (8.0, 4.0));

        // Padding sits outside the picture, which is what makes the picture's size the
        // *content* box's rather than the border box's.
        let (doc, root) = laid_out(
            "<p><img id=i src=p.png style=\"padding:2px\"></p>",
            "",
            400.0,
            &picture(20, 10),
        );
        let i = by_id(&root, &doc, "i");
        assert_eq!(
            (i.rect.w, i.rect.h),
            (24.0, 14.0),
            "the picture plus its padding"
        );
        assert_eq!((i.content().w, i.content().h), (20.0, 10.0), "the picture");
    }

    #[test]
    fn a_picture_wider_than_its_block_overflows_it() {
        // Nothing squeezes a picture into the block it was written in: a 20×10 picture
        // on a page six wide is a 20×10 box, and the page is as wide as the picture.
        // CSS answers the same way and hands the reader `max-width: 100%` for the case
        // where a picture was meant to fit — a property, so a page asks for it rather
        // than the formatter guessing.
        let (doc, root, stats) =
            laid_out_tall("<p><img id=i src=p.png></p>", "", 6.0, &picture(20, 10));
        let i = by_id(&root, &doc, "i");
        assert_eq!(
            (i.rect.w, i.rect.h),
            (20.0, 10.0),
            "the picture's size, not the paragraph's"
        );
        assert_eq!(
            stats.scroll.w, 20.0,
            "the page grew to what it holds, so it can scroll"
        );
    }

    #[test]
    fn a_percentage_picture_can_shrink_inside_a_flex_item() {
        let (doc, root) = laid_out(
            "<div id=outer><figure id=inner><img id=image src=p.png></figure></div>",
            "#outer{display:flex;width:484px;overflow:hidden}#inner{display:flex;flex-direction:column}#image{width:100%;height:auto}",
            500.0,
            &picture(704, 220),
        );
        assert_eq!(
            by_id(&root, &doc, "inner").rect.w,
            484.0,
            "the flex item must shrink to its container instead of keeping the picture’s natural width"
        );
        assert_eq!(
            by_id(&root, &doc, "image").rect.w,
            484.0,
            "the percentage width resolves against that shrunken container"
        );
    }

    #[test]
    fn a_bound_brackets_a_picture_as_it_brackets_any_box() {
        // A picture's own size is a suggestion the bounds still overrule, which is what
        // `img { max-width: 100% }` has always meant: the picture lends the box its
        // ratio, the block lends it its width, and the height is what the two make
        // together.
        let (doc, root) = laid_out(
            "<p><img id=i src=p.png style=\"max-width:100%\"></p>",
            "",
            6.0,
            &picture(20, 10),
        );
        let i = by_id(&root, &doc, "i");
        assert_eq!(
            (i.rect.w, i.rect.h),
            (6.0, 3.0),
            "the block's width, the picture's 2:1"
        );

        // The other end of the same clamp, so a picture smaller than the room it was
        // written in can be pulled up to it without losing the ratio.
        let (doc, root) = laid_out(
            "<p><img id=i src=p.png style=\"min-width:30px\"></p>",
            "",
            400.0,
            &picture(20, 10),
        );
        let i = by_id(&root, &doc, "i");
        assert_eq!(
            (i.rect.w, i.rect.h),
            (30.0, 15.0),
            "the floor the page set, the ratio kept"
        );

        // Both of them on an *inline* picture, which is the usual case and the one the
        // line breaker measures: it asks for the picture's intrinsic width, so the
        // bounds have to be inside that answer or the box is placed past them and
        // clamped only afterwards.
        for (css, want) in [
            ("max-width:100%", (6.0, 3.0)),
            ("min-width:30px", (30.0, 15.0)),
        ] {
            let html = format!("<p><img id=i src=p.png style=\"{css}\"></p>");
            let (doc, root) = laid_out(&html, "", 6.0, &picture(20, 10));
            let i = by_id(&root, &doc, "i");
            assert_eq!(
                (i.rect.w, i.rect.h),
                want,
                "the same clamp, on the line: {css}"
            );
        }
    }

    // ---- what a form control shows ------------------------------------------

    /// The words a box shows, in the order a reader meets them, whitespace and all. A line's
    /// fragments do not carry the spaces between them — the gap between two words *is* the space,
    /// not a glyph — so asking a box what it says has to be asked one word at a time.
    fn shown_words(b: &LayoutBox, doc: &Document, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        gather_words(by_id(b, doc, id), &mut out);
        out
    }

    fn gather_words(b: &LayoutBox, out: &mut Vec<String>) {
        if let Some(text) = &b.text {
            out.extend(text.split_whitespace().map(str::to_string));
        }
        for c in &b.children {
            gather_words(c, out);
        }
    }

    /// A control is a box with words in it. An `<input>` is a void tag, so the value it shows has
    /// no child to come from and the text box is generated from the attribute; a `<button>` and a
    /// `<textarea>` keep their words where every other element keeps them, as their own content —
    /// which a box that refused children, on the grounds that its content came from outside the
    /// document, would never have shown.
    #[test]
    fn a_control_shows_what_it_holds() {
        let (doc, root, _) = layout(
            "<p><input id=f value=\"typed in\"><button id=b>Go</button>\\\n             <textarea id=t>a note</textarea>",
            "",
            600.0,
        );
        assert_eq!(
            shown_words(&root, &doc, "f"),
            ["typed", "in"],
            "the value is written in the field"
        );
        assert_eq!(
            shown_words(&root, &doc, "b"),
            ["Go"],
            "a button says what it is for"
        );
        assert_eq!(
            shown_words(&root, &doc, "t"),
            ["a", "note"],
            "a textarea shows the note it holds"
        );
        for id in ["f", "b", "t"] {
            let b = by_id(&root, &doc, id);
            assert!(
                b.rect.w > 0.0 && b.rect.h > 0.0,
                "#{id} is a box the reader can see"
            );
        }
    }

    /// What a field holds and what it shows are two questions, and for a password only one of them
    /// is answered with the characters: the document keeps those, and what reaches the letters
    /// shaped for the frame is a bullet apiece. Length is the one thing that comes through, which
    /// is what a bullet is for — and it is from these same bullets that a caret is later measured.
    #[test]
    fn a_password_shows_one_bullet_for_every_character() {
        let (doc, root, _) = layout("<input id=p type=password value=hunter2>", "", 400.0);
        let words = shown(&root, &doc, "p");
        assert_eq!(words.chars().count(), 7, "as many bullets as characters");
        assert!(
            !words.contains('h') && !words.contains('2'),
            "never the word itself: {words}"
        );
    }

    /// A `type` is a keyword rather than a name: written in any case it means the same control, and
    /// an `<input>` with no `type` written on it at all — the commonest field on the web — is a
    /// text field, which is why the empty name is in the table and not an unknown one that would
    /// leave the field showing nothing however much was typed into it.
    #[test]
    fn the_type_is_a_keyword_and_no_type_means_text() {
        let (doc, root, _) = layout(
            "<p><input id=a value=one><input id=b type='' value=two><input id=c type=TEXT value=three>",
            "",
            600.0,
        );
        assert_eq!(
            shown_words(&root, &doc, "a"),
            ["one"],
            "no `type` written is a text field"
        );
        assert_eq!(
            shown_words(&root, &doc, "b"),
            ["two"],
            "an empty `type` is that field again"
        );
        assert_eq!(
            shown_words(&root, &doc, "c"),
            ["three"],
            "`TEXT` is the keyword, not a new name"
        );
    }

    /// The values a form carries to a server are not words for the page: a checkbox's `value` is
    /// `on`, and printing it would set a word down where the reader looks for a tick. A hidden
    /// field is not on the page at all — no box, so nothing for a click or a focus ring to land on.
    #[test]
    fn a_value_written_for_the_form_is_not_shown_to_the_reader() {
        let (doc, root, _) = layout(
            "<p><input id=c type=checkbox value=on><input id=r type=radio value=r1>\\\n             <input id=h type=hidden value=gone>",
            "",
            600.0,
        );
        assert_eq!(
            shown(&root, &doc, "c"),
            "",
            "a checkbox holds a tick, not the word `on`"
        );
        assert_eq!(
            shown(&root, &doc, "r"),
            "",
            "nor does a radio print which group it is in"
        );
        let c = by_id(&root, &doc, "c");
        assert!(
            c.rect.w > 0.0 && c.rect.h > 0.0,
            "and it is still a box the reader can see"
        );
        assert!(
            find(&root, node_of(&doc, "h")).is_none(),
            "a hidden field generates no box for a press or a ring to land on"
        );
    }

    // --- tables ---------------------------------------------------------------

    /// The cells of a row ride across the page rather than down it: the second begins
    /// where the first ends, at the same height, and an auto-width table comes out as
    /// wide as its two columns together and no wider. Every word is on the page, which
    /// is the part a table used to lose — the implied `<tbody>` the parser writes
    /// swallowed the rows whole until the display types reached the layout tree.
    #[test]
    fn a_row_lays_its_cells_across_rather_than_down() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>first</td><td id=b>second</td></tr><tr><td id=c>below</td></tr></table>",
            "",
            400.0,
        );
        assert_eq!(shown(&root, &doc, "a"), "first");
        assert_eq!(shown(&root, &doc, "b"), "second");
        assert_eq!(shown(&root, &doc, "c"), "below");

        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        assert_eq!(a.y, b.y, "one row, one line of cells: {a:?} {b:?}");
        assert_eq!(
            b.x,
            a.x + a.w,
            "the second cell begins where the first ends: {a:?} {b:?}"
        );
        assert!(
            b.w > a.w,
            "`second` is the longer word, and its column knows it: {a:?} {b:?}"
        );
        assert!(
            c.y >= a.y + a.h,
            "the next row is under the first: {a:?} {c:?}"
        );
        assert_eq!(c.x, a.x, "and back at the first column");
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(
            t.w,
            a.w + b.w,
            "an auto table is as wide as its columns: {t:?} {a:?} {b:?}"
        );
        assert!(
            t.w < 400.0,
            "and no wider — a table fills nothing until it is asked"
        );
    }

    /// §17.5.2.2: the tallest box of a row gives the row its height, and every other
    /// cell is told that height too, so the background of a one-word cell covers the
    /// whole of a row a paragraph made tall. What stays the cell's own is its content —
    /// the short cell's words stay on their one line at the top of the room.
    #[test]
    fn a_row_is_as_tall_as_its_tallest_cell() {
        let (doc, root, _) = layout(
            "<table><tr><td id=a>one<br>two<br>three</td><td id=b>short</td></tr></table>",
            "#a,#b{width:60px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert!(a.rect.h > 40.0, "three lines tall: {:?}", a.rect);
        assert_eq!(
            b.rect.h, a.rect.h,
            "the short cell was given the row's height: {:?} {:?}",
            a.rect, b.rect
        );
        assert!(
            b.padding.h < a.padding.h,
            "and its own words stayed on one line"
        );
        assert_eq!(
            b.padding.y, a.padding.y,
            "at the top of the room it was given"
        );
    }

    /// The measure of a column is taken over every row before the first cell is placed,
    /// so a wide phrase in the *second* row widens the cell in the first one. Nothing
    /// about a stack of blocks can do this, which is the whole reason a table needs a
    /// pass of its own.
    #[test]
    fn a_column_is_as_wide_as_its_widest_cell_in_any_row() {
        let (doc, root, _) = layout(
            "<table><tr><td id=a1>no</td><td id=b1>x</td></tr>\
             <tr><td id=a2>a phrase wide enough to matter</td><td id=b2>y</td></tr></table>",
            "",
            900.0,
        );
        let a1 = by_id(&root, &doc, "a1").rect;
        let a2 = by_id(&root, &doc, "a2").rect;
        let b1 = by_id(&root, &doc, "b1").rect;
        let b2 = by_id(&root, &doc, "b2").rect;
        assert_eq!(
            a1.w, a2.w,
            "one column, one width, whatever either row says: {a1:?} {a2:?}"
        );
        assert!(
            a2.w > 100.0,
            "the first row's cell grew for the second's words: {a2:?}"
        );
        assert_eq!(
            b1.x, b2.x,
            "the second column starts in the same place in both rows"
        );
        assert_eq!(b1.x, a1.x + a1.w);
    }

    /// A table the page told a width shares the room its columns did not ask for with
    /// the columns that were left to work it out: the cell told `60px` keeps it, and the
    /// one nobody spoke for takes the rest.
    #[test]
    fn a_told_table_width_goes_to_the_columns_that_were_asked() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>narrow</td><td id=b>wide</td></tr></table>",
            "#t{width:400px}#a{width:60px}",
            900.0,
        );
        assert_eq!(by_id(&root, &doc, "t").rect.w, 400.0);
        // The cell was told 60 of *content*; its box is that plus HTML's pixel of padding at
        // each end, and the box is what a column is measured in.
        assert_eq!(
            by_id(&root, &doc, "a").rect.w,
            62.0,
            "a told column keeps what it was told"
        );
        assert_eq!(
            by_id(&root, &doc, "b").rect.w,
            338.0,
            "the rest goes where it was not"
        );
    }

    /// §17.5.2.1: a cell's used width is its column's, whatever width the cell itself
    /// was told. Where a later row makes the column wider than the cell above it asked
    /// to be, that cell's box — its background, its borders and the pointer's idea of it
    /// — reaches across the gap to its neighbour.
    #[test]
    fn a_cell_fills_the_column_another_row_made_wider() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr><tr><td id=c>a cell much wider than sixty</td><td id=d>four</td></tr></table>",
            "#a{width:60px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        assert!(c.w > 60.0, "the column grew for the second row: {c:?}");
        assert_eq!(
            a.w, c.w,
            "and the told cell fills it instead of leaving the rest empty: {a:?} {c:?}"
        );
        assert_eq!(
            b.x,
            a.x + a.w,
            "with nothing left to one side of the next column"
        );
    }

    /// Less room than its words need does not cut them up: the columns keep their
    /// min-content and the table overflows the block it was written in, which is what a
    /// wide table inside a narrow column looks like.
    #[test]
    fn a_narrow_table_overflows_rather_than_cutting_its_words() {
        let (doc, root, _) = layout(
            "<div id=w><table><tr><td id=a>unbreakableword</td><td id=b>anotherlongword</td></tr></table></div>",
            "#w{width:80px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            a.w + b.w > 80.0,
            "two whole words have no room in 80px: {a:?} {b:?}"
        );
        assert_eq!(b.x, a.x + a.w, "and they still ride out beside each other");
    }

    /// A caption is a part of the table that is not a row, and the table is written
    /// around it: it takes the table's width rather than a column's, and the rows start
    /// below where it ends.
    #[test]
    fn a_caption_takes_the_table_width_above_the_rows() {
        let (doc, root, _) = layout(
            "<table><caption id=c>a caption of some length</caption><tr><td id=a>x</td><td id=b>y</td></tr></table>",
            "",
            400.0,
        );
        assert_eq!(
            shown_words(&root, &doc, "c").join(" "),
            "a caption of some length"
        );
        let c = by_id(&root, &doc, "c").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            c.y + c.h <= a.y + 0.01,
            "the rows start under the caption: {c:?} {a:?}"
        );
        assert_eq!((a.y, b.y), (c.y + c.h, c.y + c.h), "and side by side");
        assert!(
            c.w >= a.w + b.w,
            "a caption spans every column: {c:?} {a:?} {b:?}"
        );
    }

    /// A row group is not just a way of spelling a row: a `<tbody>` is a box of its own,
    /// and a page that gives it a background, a border or a place to click expects a box
    /// that covers the rows it holds rather than nothing at all.
    #[test]
    fn a_row_group_is_a_box_over_the_rows_it_holds() {
        let (doc, root, _) = layout(
            "<table><tbody id=g><tr><td id=a>one</td><td id=b>two</td></tr><tr><td id=c>three</td></tr></tbody></table>",
            "#g{background:#eee}",
            400.0,
        );
        let g = by_id(&root, &doc, "g").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        assert_eq!(
            (g.x, g.y),
            (a.x, a.y),
            "a group starts where its first row does"
        );
        assert!(
            g.y + g.h >= c.y + c.h,
            "and reaches past its last: {g:?} {c:?}"
        );
        assert_eq!(g.w, a.w + b.w, "across every column");
    }

    /// A cell the page gave a height is not told the row's: §17.5.2.2 stretches the
    /// cells that were left to themselves, and a cell that knows its own height keeps
    /// it. The row is still as tall as the tallest of them.
    #[test]
    fn a_cell_told_its_height_keeps_it() {
        let (doc, root, _) = layout(
            "<table><tr><td id=a>one<br>two<br>three</td><td id=b>short</td></tr></table>",
            "#a,#b{width:60px}#b{height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        // The height a page writes on a cell is the height of the room its words get; the box
        // around that room is HTML's two pixels of cell padding wider (§15.3.8).
        assert_eq!(
            b.h, 22.0,
            "the height the page asked for, inside its padding"
        );
        assert!(a.h > b.h, "in a row a taller cell set: {a:?} {b:?}");
        assert_eq!(a.y, b.y, "both from the top of the row");
    }

    /// §17.5.3: the words of a cell that leaves its row taller than they do are not held to
    /// the top of it. `vertical-align` moves them *inside* the cell's box, which the row has
    /// already filled — so the background, the border and the pointer keep the row's height
    /// while the words go to the top of it, the middle of it or the bottom.
    ///
    /// `#quiet` is asked for nothing, which is its own test: HTML §15.3.8 gives a table row
    /// `vertical-align: middle` where CSS's initial value is `baseline`, so a cell left alone
    /// belongs with the cell that was told `middle` and not with the one told `top`.
    #[test]
    fn a_cell_puts_its_words_where_it_asks_in_its_row() {
        let (doc, root, _) = layout(
            "<table><tr><td id=tall>one<br>two<br>three</td><td id=top>top</td>\
             <td id=mid>mid</td><td id=low>low</td><td id=quiet>quiet</td></tr></table>",
            "#tall,#top,#mid,#low,#quiet{width:60px}\
             #top{vertical-align:top}#mid{vertical-align:middle}#low{vertical-align:bottom}",
            400.0,
        );
        // Where the highest of a cell's words came out.
        let first_word = |id: &str| {
            let mut words = Vec::new();
            texts(by_id(&root, &doc, id), &mut words);
            words.into_iter().map(|r| r.y).fold(f32::MAX, f32::min)
        };
        let (tall, top) = (first_word("tall"), first_word("top"));
        let (mid, low) = (first_word("mid"), first_word("low"));
        let quiet = first_word("quiet");
        assert!(
            (top - tall).abs() < 0.01,
            "a cell told `top` keeps the top of the row: {top} {tall}"
        );
        assert!(
            (quiet - mid).abs() < 0.01,
            "a cell told nothing takes its row's middle, which is HTML's default and not CSS's: \
             {quiet} {mid}"
        );
        assert!(
            low > mid && mid > top,
            "the middle of the three sits between the other two: {top} {mid} {low}"
        );
        assert!(
            ((low - mid) - (mid - top)).abs() < 0.01,
            "and in the middle of the room the row left, not of the words: {top} {mid} {low}"
        );
        let row = by_id(&root, &doc, "tall").rect;
        for id in ["top", "mid", "low", "quiet"] {
            let c = by_id(&root, &doc, id).rect;
            assert!(
                (c.y - row.y).abs() < 0.01 && (c.bottom() - row.bottom()).abs() < 0.01,
                "the box of #{id} fills the row whose words it moved: {c:?} {row:?}"
            );
        }
    }

    /// The value CSS writes on a cell is `baseline` and HTML overwrites it with `middle`, so
    /// this row asks for the baseline back — and then means it: the words of its cells are
    /// written on one line, so the smaller of two sizes sits lower in the row than the top of
    /// the row would have left it. The row is told rather than each cell, because
    /// `vertical-align` is inherited and a cell takes the row's answer.
    #[test]
    fn a_row_writes_its_cells_on_one_baseline() {
        let (doc, root, _) = layout(
            "<table><tr><td id=big>big</td><td id=small>small</td></tr></table>",
            "tr{vertical-align:baseline}#big{font-size:32px}#small{font-size:12px}",
            400.0,
        );
        let line = |id: &str| {
            by_id(&root, &doc, id)
                .lines
                .first()
                .copied()
                .expect("a cell of one word has a line of its own")
        };
        let (big, small) = (line("big"), line("small"));
        assert!(
            ((big.rect.y + big.baseline) - (small.rect.y + small.baseline)).abs() < 0.01,
            "both cells ride the row's one baseline: {big:?} {small:?}"
        );
        assert!(
            small.rect.y > big.rect.y,
            "which is how the smaller words came to be brought down: {big:?} {small:?}"
        );
    }

    /// The room a cell's `vertical-align` divides is the room inside the cell's *own* box,
    /// which for a cell the page gave a height to is that height rather than the row's
    /// (`a_cell_told_its_height_keeps_it`): its words go to the bottom of the height it was
    /// told to be, and stop there.
    #[test]
    fn a_cell_told_its_height_aligns_its_words_within_it() {
        let (doc, root, _) = layout(
            "<table><tr><td id=tall>one<br>two<br>three</td><td id=low>low</td></tr></table>",
            "#tall,#low{width:60px}#low{height:40px;vertical-align:bottom}",
            400.0,
        );
        let low = by_id(&root, &doc, "low");
        let mut words = Vec::new();
        texts(low, &mut words);
        let ink = words.iter().map(|r| r.bottom()).fold(0.0f32, f32::max);
        assert_eq!(
            low.rect.h, 42.0,
            "the height the page asked the cell to keep, inside its padding"
        );
        assert!(
            (low.rect.bottom() - ink - 1.0).abs() < 0.01,
            "and the words brought down to the bottom of it, one pixel of cell padding between: \
             {low:?} {words:?}"
        );
        assert!(
            low.rect.bottom() < by_id(&root, &doc, "tall").rect.bottom(),
            "which is above the bottom of the taller row it stands in"
        );
    }

    /// §17.5.3 sets a row's baseline at the deepest of the baselines of the cells that ride it, and
    /// makes the row's MIN "depend on cell box heights and cell box alignment (much like the
    /// calculation of a line box height)". A cell brought down to a baseline deeper than the row has
    /// room for is therefore not left clamped at the bottom of its own box: the row is grown until
    /// the cell reaches, and every cell of it is filled to the grown row with it.
    ///
    /// One line standing on 40px of its own padding against five lines that have none: the deep
    /// cell's baseline sits 39px under the other's first line (its 40px of padding less the 1px of
    /// cell padding that cell stands on), and the row of five lines — 98 tall, the tallest box in it
    /// — has to be grown that far to write its first line where the deep cell wrote its own.
    #[test]
    fn a_cell_that_cannot_reach_the_rows_baseline_grows_the_row() {
        let (doc, root, _) = layout(
            "<table id=t><tr id=r><td id=deep>deep</td><td id=many>one<br>two<br>three<br>four<br>five</td></tr></table>",
            "tr{vertical-align:baseline}#deep{padding-top:40px}#deep,#many{width:60px}",
            400.0,
        );
        let baseline = |id: &str| {
            let line = by_id(&root, &doc, id)
                .lines
                .first()
                .expect("a cell of words has a line of its own");
            line.rect.y + line.baseline
        };
        let (row, deep, many) = (
            by_id(&root, &doc, "r").rect,
            by_id(&root, &doc, "deep").rect,
            by_id(&root, &doc, "many").rect,
        );
        assert!(
            (baseline("deep") - baseline("many")).abs() < 0.01,
            "the five lines came down to the one line's baseline rather than being held short of it: \
             {} against {}",
            baseline("deep"),
            baseline("many")
        );
        assert!(
            (row.h - 137.0).abs() < 0.01,
            "the row being the tall cell's own 98 plus the 39 it had to be brought down: {row:?}"
        );
        assert!(
            (deep.h - row.h).abs() < 0.01,
            "and every cell of it filled to the row it grew into: {deep:?} in {row:?}"
        );
        assert!(
            (many.h - row.h).abs() < 0.01,
            "the cell that asked for the growing included, its background reaching the row's bottom: \
             {many:?} in {row:?}"
        );
    }

    /// The other half of a row's MIN being grown for a baseline: the row that is grown is the second
    /// one down the page, not only the first. A cell's baseline is a depth *inside* its own row,
    /// while the box a cell is laid out in is placed in the page — so the room a row has below a
    /// cell's words is counted from the top of that row, and a row standing under another is grown by
    /// the same reach the first is. Counted from the top of the page instead, every row under the
    /// first would be grown by all the height above it as well.
    #[test]
    fn a_row_is_grown_for_its_baseline_as_far_down_the_page_as_at_the_top() {
        let (doc, root, _) = layout(
            "<table id=t><tr id=r0><td id=deep0>deep</td><td id=many0>one<br>two<br>three<br>four<br>five</td></tr><tr id=r><td id=deep>deep</td><td id=many>one<br>two<br>three<br>four<br>five</td></tr></table>",
            "tr{vertical-align:baseline}#deep0,#deep{padding-top:40px}#deep,#many,#deep0,#many0{width:60px}",
            400.0,
        );
        let baseline = |id: &str| {
            let line = by_id(&root, &doc, id)
                .lines
                .first()
                .expect("a cell of words has a line of its own");
            line.rect.y + line.baseline
        };
        let (first, second) = (by_id(&root, &doc, "r0").rect, by_id(&root, &doc, "r").rect);
        assert!(
            (first.h - 137.0).abs() < 0.01,
            "the first row grown the 39px its deep cell's baseline reaches: {first:?}"
        );
        assert!(
            (second.h - first.h).abs() < 0.01,
            "the row under it grown by the same reach rather than by that and the height of the row \
             above it as well: {second:?} against {first:?}"
        );
        assert!(
            (second.y - first.bottom()).abs() < 0.01,
            "the two rows stacked with nothing between them but what the table asks for: {second:?} \
             under {first:?}"
        );
        assert!(
            (by_id(&root, &doc, "many").rect.h - second.h).abs() < 0.01,
            "and the cells of the lower row filled to it like the upper row's: {:?} in {second:?}",
            by_id(&root, &doc, "many").rect
        );
        assert!(
            (baseline("deep") - baseline("many")).abs() < 0.01,
            "the lower row's cells riding that row's own baseline: {} against {}",
            baseline("deep"),
            baseline("many")
        );
    }

    /// The other half of the same figure: a row is as tall as the tallest *box* any cell of it
    /// makes, and not as one cell's words plus another cell's padding. Nothing here asks to ride a
    /// baseline — the padded cell was told `top`, and a row with one baseline cell takes that cell's
    /// own — so the row stays what the five lines ask for, the padded cell's 40px riding inside it
    /// rather than standing the row up 39px taller than any box in it.
    ///
    /// The short cell still fills that row. §17.5.3: "cell boxes that are smaller than the height of
    /// the row receive extra top or bottom padding", which is what hands its `vertical-align` the
    /// room it divides and its background the bottom it paints to.
    #[test]
    fn a_row_is_as_tall_as_its_tallest_box_and_not_two_cells_added_up() {
        let (doc, root, _) = layout(
            "<table id=t><tr id=r><td id=deep>deep</td><td id=many>one<br>two<br>three<br>four<br>five</td></tr></table>",
            "#deep{vertical-align:top;padding-top:40px}#many{vertical-align:baseline}#deep,#many{width:60px}",
            400.0,
        );
        let (row, deep_box) = (by_id(&root, &doc, "r").rect, by_id(&root, &doc, "deep"));
        let (deep, many) = (deep_box.rect, by_id(&root, &doc, "many").rect);
        assert!(
            (row.h - 98.0).abs() < 0.01,
            "five lines, their cell's own padding, and the other cell's padding adding nothing: {row:?}"
        );
        assert!(
            (deep.h - row.h).abs() < 0.01 && (many.h - row.h).abs() < 0.01,
            "both boxes reaching the bottom of the row they share: {deep:?} {many:?} in {row:?}"
        );
        assert!(
            (deep_box.lines.first().expect("one line").rect.y - 40.0).abs() < 0.01,
            "and the words of the top-aligned cell where `top` left them, at the bottom of its own padding"
        );
    }

    /// A cell the page gave a height to keeps the room it was told to have, and so is not the reason
    /// a row grows: the row has no room to give it that it has refused to take. Its words stop at the
    /// bottom of the box it kept while the row grows around it for the cells that were free to be
    /// stretched — which is the one place the clamp on a baseline still holds something back.
    #[test]
    fn a_cell_told_its_height_is_not_grown_into_the_row_it_cannot_reach() {
        let (doc, root, _) = layout(
            "<table id=t><tr id=r><td id=deep>deep</td><td id=told>told</td><td id=many>one<br>two<br>three<br>four<br>five</td></tr></table>",
            "tr{vertical-align:baseline}#deep{padding-top:40px}#told{height:20px}#deep,#told,#many{width:60px}",
            400.0,
        );
        let baseline = |id: &str| {
            let line = by_id(&root, &doc, id)
                .lines
                .first()
                .expect("a cell of words has a line of its own");
            line.rect.y + line.baseline
        };
        let (row, told) = (by_id(&root, &doc, "r").rect, by_id(&root, &doc, "told"));
        assert!(
            (row.h - 137.0).abs() < 0.01,
            "the row grown all the same, for the cell it was free to stretch: {row:?}"
        );
        assert!(
            (told.rect.h - 22.0).abs() < 0.01,
            "the told cell keeping the height it was told and none of the row's growing: {told:?}"
        );
        let mut words = Vec::new();
        texts(told, &mut words);
        let ink = words.iter().map(|r| r.bottom()).fold(0.0f32, f32::max);
        assert!(
            ink <= told.rect.bottom() + 0.01,
            "its words stopping at the bottom of the box it kept rather than being brought down to a \
             baseline its own box has no room for: {ink} out of {:?}",
            told.rect.bottom()
        );
        assert!(
            baseline("told") < baseline("deep") - 1.0,
            "which makes it the one cell of the row not riding its baseline: {} against {}",
            baseline("told"),
            baseline("deep")
        );
    }

    /// The other edge of a cell the page sized: told a height *shorter* than its words, it keeps the
    /// height and lets its words run past the bottom of its box
    /// (`a_cell_told_its_height_keeps_it`), and neither the overflow nor the baseline it therefore
    /// misses grows the row. Room a row grows into is room a cell is stretched into to be of any
    /// use, and a told cell is not stretched — the row stays what the cells it is free to fill ask
    /// for, and the words that spilled are the page's doing, as they are in a plain block.
    #[test]
    fn a_cell_told_less_than_its_words_ask_for_does_not_grow_the_row_it_cannot_reach() {
        let (doc, root, _) = layout(
            "<table id=t><tr id=r><td id=deep>deep</td><td id=told>one<br>two<br>three<br>four<br>five</td></tr></table>",
            "tr{vertical-align:baseline}#deep{padding-top:40px}#told{height:20px}#deep,#told{width:60px}",
            400.0,
        );
        let (row, told) = (
            by_id(&root, &doc, "r").rect,
            by_id(&root, &doc, "told").rect,
        );
        assert!(
            (row.h - 60.2).abs() < 0.01,
            "the row what the deep cell's own box asks for, the 39px of reach a cell it will not \
             stretch cannot spend: {row:?}"
        );
        assert!(
            (told.h - 22.0).abs() < 0.01,
            "the told cell keeping the height it was told while its five lines run past it: {told:?}"
        );
    }

    /// §17.5.3 ends its list of `vertical-align` values by withdrawing several of them: `sub`,
    /// `super`, `text-top`, `text-bottom`, a length and a percentage "do not apply to cells; the cell
    /// is aligned at the baseline instead". Every one of them therefore lands its cell on the row's one
    /// baseline, which is what `cell_align` answers before any of the four readings of a cell's value —
    /// the section's own answer rather than a value nobody read past. A `calc` sum of a length and a
    /// share is one of them too, the section having drawn the line at the distance rather than at how
    /// the page wrote it.
    ///
    /// None of them grows the row: each of these cells is one line tall beside a cell of one line
    /// twice over, and the room to reach the taller baseline was there before the row was asked for
    /// anything.
    #[test]
    fn a_value_a_cell_may_not_use_puts_it_on_the_row_baseline() {
        let (doc, root, _) = layout(
            "<table id=t><tr id=r><td id=big>big</td><td id=sub>s</td><td id=sup>s</td><td id=off>s</td><td id=tt>s</td><td id=tb>s</td><td id=pc>s</td></tr></table>",
            "tr{vertical-align:baseline}#big{font-size:32px}#sub{vertical-align:sub}#sup{vertical-align:super}#off{vertical-align:6px}#tt{vertical-align:text-top}#tb{vertical-align:text-bottom}#pc{vertical-align:50%}",
            400.0,
        );
        let baseline = |id: &str| {
            let line = by_id(&root, &doc, id)
                .lines
                .first()
                .expect("a cell of one word has a line of its own");
            line.rect.y + line.baseline
        };
        for id in ["sub", "sup", "off", "tt", "tb", "pc"] {
            assert!(
                (baseline(id) - baseline("big")).abs() < 0.01,
                "#{id} written on the same baseline as the cell beside it, the value it was given \
                 having no say in a cell: {} against {}",
                baseline(id),
                baseline("big")
            );
        }
        let (row, big) = (by_id(&root, &doc, "r").rect, by_id(&root, &doc, "big").rect);
        assert!(
            (row.h - big.h).abs() < 0.01,
            "and the row no taller than the tallest of them, the room having been there already: \
             {row:?} {big:?}"
        );
    }

    /// The other half of the same sentence: a cell the section has just aligned at the baseline is one
    /// of the cells the row measures *that* over — §17.5.3 sets a row's baseline at the deepest of the
    /// baselines of the cells riding it, and this cell is now one of them however the page spelled the
    /// ask. That is only worth writing down now the value reaching the layout is the one the page
    /// spelled rather than `baseline`: a cell told `text-top` at 32px is still the deepest thing in its
    /// row and still sets the baseline the 12px cell beside it is brought down to ride. Read as its own
    /// value instead, it would be left out of the gathering, the row's baseline would be the shallow
    /// one, and the deep cell — never allowed to reach *up* — would be the one written too high.
    #[test]
    fn a_refused_value_still_puts_its_cell_among_those_that_set_the_baseline() {
        for value in [
            "sub",
            "super",
            "6px",
            "text-top",
            "text-bottom",
            "50%",
            "calc(6px + 50%)",
        ] {
            let (doc, root, _) = layout(
                "<table id=t><tr id=r><td id=big>big</td><td id=small>small</td></tr></table>",
                &format!(
                    "tr{{vertical-align:baseline}}#big{{font-size:32px;vertical-align:{value}}}#small{{font-size:12px}}"
                ),
                400.0,
            );
            let line = |id: &str| {
                by_id(&root, &doc, id)
                    .lines
                    .first()
                    .copied()
                    .expect("a cell of one word has a line of its own")
            };
            let (big, small) = (line("big"), line("small"));
            assert!(
                ((big.rect.y + big.baseline) - (small.rect.y + small.baseline)).abs() < 0.01,
                "#{value} written on the deep cell, and the shallow one came down to its baseline \
                 rather than the deep cell being left above it: {big:?} {small:?}"
            );
            assert!(
                small.rect.y > big.rect.y,
                "which is how the shallow cell came to be brought down, and so which of the two \
                 the row took its baseline from: {value} {big:?} {small:?}"
            );
        }
    }

    /// And a cell the section has aligned at the baseline is still one of the cells the row *grows*
    /// for: §17.5.3 makes the row's MIN depend on "cell box heights and cell box alignment", and this
    /// cell's alignment is now the baseline however the page spelled the ask, so its deep first line
    /// asks the row for the same 39px the `baseline` cell of
    /// `a_cell_that_cannot_reach_the_rows_baseline_grows_the_row` asks for. Read as its own value it
    /// would be left out of both halves of that question — the row measured ahead of itself and the row
    /// as it is laid out — and the five lines would be clamped at the bottom of a row too short for
    /// them, as they were before that commit.
    #[test]
    fn a_refused_value_still_asks_the_row_to_grow_for_its_baseline() {
        for value in [
            "sub",
            "super",
            "6px",
            "text-top",
            "text-bottom",
            "50%",
            "calc(6px + 50%)",
        ] {
            let (doc, root, _) = layout(
                "<table id=t><tr id=r><td id=deep>deep</td><td id=many>one<br>two<br>three<br>four<br>five</td></tr></table>",
                &format!(
                    "tr{{vertical-align:baseline}}#deep{{padding-top:40px;vertical-align:{value}}}#deep,#many{{width:60px}}"
                ),
                400.0,
            );
            let baseline = |id: &str| {
                let line = by_id(&root, &doc, id)
                    .lines
                    .first()
                    .expect("a cell of words has a line of its own");
                line.rect.y + line.baseline
            };
            let (row, deep, many) = (
                by_id(&root, &doc, "r").rect,
                by_id(&root, &doc, "deep").rect,
                by_id(&root, &doc, "many").rect,
            );
            assert!(
                (baseline("deep") - baseline("many")).abs() < 0.01,
                "#{value} on the deep cell, and the five lines were held short of its baseline: {} \
                 against {}",
                baseline("deep"),
                baseline("many")
            );
            assert!(
                (row.h - 137.0).abs() < 0.01,
                "the row grown by the 39 the refused value still asks for: {value} {row:?}"
            );
            assert!(
                (deep.h - row.h).abs() < 0.01 && (many.h - row.h).abs() < 0.01,
                "and both cells filled to it: {deep:?} {many:?} in {row:?}"
            );
        }
    }

    /// A row grown for the baseline its cells ride is grown *before* the run of rows a cell reaching
    /// down over it is summed, so that the box written across the pair is stretched to the bottom the
    /// row grew to and not to the bottom it started at. Both have to be settled above the row pass:
    /// a row's height is only known once its cells have been laid out, and by the time the row under
    /// a `rowspan` is laid there is no way back up to the box hanging over it. So
    /// [`tally_rows`](Flow::tally_rows) asks the rows it measures the same question
    /// ([`baseline_growth`]) the pass that lays them out asks, and grows them where the runs are
    /// counted — and a row it grew says so, rather than being grown a second time below.
    ///
    /// The second row is the 137 one of its cells' baseline reaches, as it is in a table with no
    /// `rowspan` in it (`a_cell_that_cannot_reach_the_rows_baseline_grows_the_row`); the cell written
    /// across the two of them ends at that row's bottom rather than 39px above it. A third cell of
    /// that row was told `bottom` and so neither rides the row's baseline nor asks it to grow, deep
    /// lines and all — the same exclusion the pass that places a row keeps.
    #[test]
    fn a_row_grown_for_a_baseline_carries_the_cell_measured_across_it() {
        let (doc, root, _) = layout(
            "<table id=t><tbody id=g><tr id=r0><td id=span rowspan=2>one<br>two<br>three<br>four<br>five</td><td id=short>short</td><td id=hold></td></tr><tr id=r><td id=deep>deep</td><td id=many>one<br>two<br>three<br>four<br>five</td><td id=btm>one<br>two<br>three<br>four<br>five</td></tr></tbody></table>",
            "tr{vertical-align:baseline}#deep{padding-top:40px}#short{padding-top:40px}#btm{vertical-align:bottom}#span,#short,#deep,#many,#btm{width:60px}",
            400.0,
        );
        let (above, row, span_box) = (
            by_id(&root, &doc, "r0").rect,
            by_id(&root, &doc, "r").rect,
            by_id(&root, &doc, "span"),
        );
        let span = span_box.rect;
        assert!(
            (row.h - 137.0).abs() < 0.01,
            "the second row grown to the baseline one of its cells asked for — the same 137 it is in \
             a table no cell reaches down over, and not a row grown for that baseline twice: {row:?}"
        );
        assert!(
            (above.h - 60.2).abs() < 0.01,
            "the row above it grown nothing for the cell reaching down from it, whose five lines sit \
             39px above the baseline that row settled on — §17.5.3 sends a spanning cell to the \
             baseline of the row it starts in rather than letting the cell set one, and the room it \
             is stretched into is its run rather than this row's: {above:?}"
        );
        assert!(
            (span_box.lines.first().expect("one line").rect.y - 40.0).abs() < 0.01,
            "the words of that cell brought down to the baseline of the first row it spans, which is \
             what §17.5.3 asks of a spanning cell — the row's own cells settled that baseline, and the \
             room it costs the cell is found inside the run it was stretched to rather than by the \
             row under it: {span_box:?}"
        );
        assert!(
            span.bottom() > above.bottom(),
            "the cell written across both rows still reaching into the row under the one it was \
             written in: {span:?} {above:?}"
        );
        assert!(
            (row.bottom() - span.bottom()).abs() < 0.01,
            "and ending at the bottom of the row it reaches down into, grown as that row was for a \
             baseline before the run across it was ever counted: {span:?} under {row:?}"
        );
        assert!(
            (by_id(&root, &doc, "t").rect.h - row.bottom()).abs() < 0.01,
            "the table paying for the row's growing once: {row:?} of {}",
            by_id(&root, &doc, "t").rect.h
        );
        let btm = by_id(&root, &doc, "btm");
        assert!(
            (btm.rect.h - row.h).abs() < 0.01,
            "the cell told `bottom` filled to the row like its neighbours, its own deep lines \
             neither setting the baseline the row rides nor asking it to grow past what the \
             baseline cell reached: {:?} in {row:?}",
            btm.rect
        );
    }

    /// §17.5.3 sets a row's baseline over the cells that "have 'vertical-align: baseline'" — the row
    /// is grown for those and for no others. A cell told `bottom` (or `top`, or `middle`) is aligned
    /// within the room its row comes to anyway, so however deep its content runs it is not a reach
    /// the row has to be grown to give: the row stays what the tallest box asks for, and the cells
    /// that do ride the baseline are brought to one another inside that room.
    ///
    /// The same row written under a `rowspan`, where [`tally_rows`](Flow::tally_rows) settles its
    /// height ahead of being laid out, and written on its own, where [`place_row`](Flow::place_row)
    /// settles it, come out the same height: both passes ask
    /// [`baseline_growth`](baseline_growth) the one question.
    #[test]
    fn a_cell_told_somewhere_else_asks_its_row_for_no_room_to_reach_it() {
        let cells = "<tr id=r><td id=deep>deep</td><td id=btm>one<br>two<br>three<br>four<br>five</td><td id=one>one</td></tr>";
        let css = "tr{vertical-align:baseline}#deep{padding-top:40px}#btm{vertical-align:bottom}#deep,#btm,#one{width:60px}";
        let (doc, root, _) = layout(&format!("<table id=t>{cells}</table>"), css, 400.0);
        let baseline = |id: &str| {
            let line = by_id(&root, &doc, id)
                .lines
                .first()
                .expect("a cell of words has a line of its own");
            line.rect.y + line.baseline
        };
        let (row, btm) = (by_id(&root, &doc, "r").rect, by_id(&root, &doc, "btm"));
        assert!(
            (row.h - 98.0).abs() < 0.01,
            "the row what the five lines' own box asks for, the cell that wrote them having been \
             told somewhere else to stand: {row:?}"
        );
        assert!(
            (baseline("deep") - baseline("one")).abs() < 0.01,
            "the two cells that ride the row's baseline brought to it within the row as tall as its \
             tallest box: {} against {}",
            baseline("deep"),
            baseline("one")
        );
        assert!(
            (btm.rect.h - row.h).abs() < 0.01,
            "the cell told `bottom` filled the row it asked nothing of, its five lines standing at \
             the bottom of a room the row was that tall anyway: {:?} in {row:?}",
            btm.rect
        );
        let (doc2, root2, _) = layout(
            &format!(
                "<table id=t><tbody><tr><td id=span rowspan=2>one</td><td id=pad></td><td id=pad2></td></tr>{cells}</tbody></table>"
            ),
            css,
            400.0,
        );
        let measured = by_id(&root2, &doc2, "r").rect;
        assert!(
            (measured.h - row.h).abs() < 0.01,
            "the same row settled ahead of being laid out, under a cell reaching down over it, comes \
             to the same height and no more: {measured:?} against {row:?}"
        );
    }

    /// The exclusion the pass that settles a row ahead of laying it out has to keep hold of: a cell
    /// the page gave a height to is one the row is not free to stretch, so the words that run past
    /// the bottom of the box it was told to keep ask that row for nothing. `tally_rows` asks each
    /// cell it measures the question the pass that places it would ask, and a row grown for a cell it
    /// will refuse to fill hands that cell room its own box has no use for — while the run of a
    /// `rowspan` crossing the row is summed against a height no box of the row reaches.
    ///
    /// Ten lines written in a cell told to be 20px tall, beside the one line whose baseline the row is
    /// grown for: the row is the 137 that baseline reaches, exactly what the same row comes to with
    /// the told cell left out of the table.
    /// ([`a_cell_told_its_height_is_not_grown_into_the_row_it_cannot_reach`] has the same cell in a
    /// row that is measured as it is laid out.)
    #[test]
    fn a_cell_told_its_height_asks_nothing_of_a_row_measured_ahead() {
        let (doc, root, _) = layout(
            "<table id=t><tbody id=g><tr id=r0><td id=span rowspan=2>one</td><td id=top>top</td><td id=pad></td></tr><tr id=r><td id=deep>deep</td><td id=told>one<br>two<br>three<br>four<br>five<br>six<br>seven<br>eight<br>nine<br>ten</td><td id=many>one<br>two<br>three<br>four<br>five</td></tr></tbody></table>",
            "tr{vertical-align:baseline}#deep{padding-top:40px}#told{height:20px}#deep,#told,#many,#top{width:60px}",
            400.0,
        );
        let (row, told) = (by_id(&root, &doc, "r").rect, by_id(&root, &doc, "told"));
        let (doc2, root2, _) = layout(
            "<table id=t><tbody id=g><tr id=r0><td id=span rowspan=2>one</td><td id=top>top</td><td id=pad></td></tr><tr id=r><td id=deep>deep</td><td id=many>one<br>two<br>three<br>four<br>five</td></tr></tbody></table>",
            "tr{vertical-align:baseline}#deep{padding-top:40px}#deep,#many,#top{width:60px}",
            400.0,
        );
        let bare = by_id(&root2, &doc2, "r").rect;
        assert!(
            (row.h - 137.0).abs() < 0.01,
            "the row grown for the one cell it was free to stretch, the ten lines the told cell \
             spilled over its own box asking it for nothing: {row:?}"
        );
        assert!(
            (row.h - bare.h).abs() < 0.01,
            "which is exactly the height the same row reaches with that cell out of the table \
             altogether: {row:?} against {bare:?}"
        );
        assert!(
            (told.rect.h - 22.0).abs() < 0.01,
            "the told cell keeping the height it was told and none of the row's growing: {told:?}"
        );
    }

    /// A row built out of `<div>`s by way of the display types gets what the markup
    /// would have given it: words written loose in the row, where a cell ought to be,
    /// are wrapped in a cell of their own and join the columns, rather than being laid
    /// out across the row's whole width as if the row were a plain block.
    #[test]
    fn words_loose_in_a_row_become_a_cell_of_their_own() {
        let (doc, root, _) = layout(
            "<div id=t><div id=r><div id=a>first</div><div id=b>second</div>and a stray word</div></div>",
            "#t{display:table}#r{display:table-row}#a,#b{display:table-cell}",
            400.0,
        );
        assert_eq!(shown_words(&root, &doc, "a").join(" "), "first");
        assert_eq!(shown_words(&root, &doc, "b").join(" "), "second");
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert_eq!(a.y, b.y, "a row of divs is a row: {a:?} {b:?}");
        assert_eq!(b.x, a.x + a.w, "and its cells ride across it");

        let mut words = Vec::new();
        texts(by_id(&root, &doc, "t"), &mut words);
        let stray = words
            .iter()
            .filter(|r| (r.y - a.y).abs() < 0.01 && r.x >= b.x + b.w - 0.01)
            .count();
        assert!(
            stray >= 2,
            "the words outside any cell were given one to live in: {words:?}"
        );
    }

    /// A table inside another table's cell is measured by the same question a float, an
    /// atomic inline or a shrink-to-fit block asks — `content_widths` — which is what
    /// lets the inner table come out as wide as its own columns and no wider, and lets
    /// the outer cell grow to hold it.
    #[test]
    fn a_table_inside_a_cell_is_measured_by_its_own_columns() {
        let (doc, root, _) = layout(
            "<table><tr><td id=out><table id=in><tr><td id=a>one</td><td id=b>two</td></tr></table></td>\
             <td id=side>side</td></tr></table>",
            "",
            900.0,
        );
        let inner = by_id(&root, &doc, "in").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert_eq!(a.y, b.y, "the inner table kept its own row: {a:?} {b:?}");
        assert_eq!(
            inner.w,
            a.w + b.w,
            "and took the width of its columns: {inner:?} {a:?} {b:?}"
        );
        assert!(
            inner.w < 900.0,
            "the outer table's width is not its business"
        );
        let out = by_id(&root, &doc, "out").rect;
        assert!(
            out.w >= inner.w,
            "the cell that holds a table grows to it: {out:?} {inner:?}"
        );
    }

    /// The commonest width a page writes on a table is `100%`: the columns take what
    /// they asked for, and what the table has left over is shared out between them, so
    /// two cells of one row divide the page up without either of them being told to.
    #[test]
    fn a_table_told_to_fill_its_block_divides_between_its_columns() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>one</td><td id=b>a longer word</td></tr></table>",
            "#t{width:100%}",
            400.0,
        );
        let t = by_id(&root, &doc, "t").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            t.w > 300.0,
            "the table took the block it was written in: {t:?}"
        );
        assert_eq!(
            a.w + b.w,
            t.w,
            "and its columns between them: {t:?} {a:?} {b:?}"
        );
        assert!(
            b.w > a.w,
            "`a longer word` asked for more before the sharing: {a:?} {b:?}"
        );
    }

    /// §17.6.1: the separated border model — the only one this engine has — parts
    /// neighbouring cells by `border-spacing`, and parts the outermost ones from the
    /// table's own border by the same figure. A table of two columns and a 6px gap is
    /// therefore three gaps wider than the columns it holds, and its first cell starts
    /// 6px in from the table's edge rather than on it.
    #[test]
    fn a_table_gaps_its_cells_and_its_own_edges() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#t{border-spacing:6px}",
            400.0,
        );
        let t = by_id(&root, &doc, "t").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            (a.x - 6.0).abs() < 0.01,
            "the gap along the table's own edge comes first: {a:?}"
        );
        assert!(
            (b.x - (a.x + a.w + 6.0)).abs() < 0.01,
            "and the same gap lies between the cells: {a:?} {b:?}"
        );
        let columns = a.w + b.w + 3.0 * 6.0;
        assert!(
            (t.w - columns).abs() < 0.01,
            "the gaps of a two-column table are part of the width it asks for: {t:?} {columns}"
        );
    }

    /// §17.6.1's gap is weighed by the table's own settled font, not by the font the cascade
    /// happened to have written when the declaration was applied: `border-spacing: 1em` above
    /// `font-size: 30px` and below it part a table's cells by the same 30px. A page may write
    /// either order as readily as the other, and both mean the distance it asked for.
    #[test]
    fn a_table_written_before_its_own_size_parts_its_cells_as_much_as_after_it() {
        for css in [
            "#t{border-spacing:1em;font-size:30px}",
            "#t{font-size:30px;border-spacing:1em}",
        ] {
            let (doc, root, _) = layout(
                "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr></table>",
                css,
                400.0,
            );
            let a = by_id(&root, &doc, "a").rect;
            let b = by_id(&root, &doc, "b").rect;
            assert!(
                (a.x - 30.0).abs() < 0.01 && (b.x - (a.x + a.w + 30.0)).abs() < 0.01,
                "1em of the table's 30px parts its cells by 30px either way: {css}"
            );
        }
    }

    /// The other half of the same property, asked for separately (`border-spacing: h v`):
    /// rows are parted from each other — here across the boundary between the row group
    /// the page wrote and the `<tbody>` the parser wrote — and from the table's own top
    /// and bottom edge, so a two-row table stands three gaps taller than its rows.
    #[test]
    fn a_table_parts_its_rows_by_its_vertical_spacing() {
        let (doc, root, _) = layout(
            "<table id=t><thead><tr id=r1><td>a</td></tr></thead>\
             <tr id=r2><td>b</td></tr></table>",
            "#t{border-spacing:4px 10px}",
            400.0,
        );
        let t = by_id(&root, &doc, "t").rect;
        let r1 = by_id(&root, &doc, "r1").rect;
        let r2 = by_id(&root, &doc, "r2").rect;
        assert!(
            (r1.y - t.y - 10.0).abs() < 0.01,
            "the gap above the first row: {t:?} {r1:?}"
        );
        assert!(
            (r2.y - (r1.y + r1.h) - 10.0).abs() < 0.01,
            "and the gap across the group boundary: {r1:?} {r2:?}"
        );
        let rows = r1.h + r2.h + 3.0 * 10.0;
        assert!(
            (t.h - rows).abs() < 0.01,
            "the gaps of a two-row table are part of its height: {t:?} {rows}"
        );
    }

    // --- colspan --------------------------------------------------------------

    /// §HTML4.9.11: a cell of `colspan=2` is laid out over two columns and the gap between them, so
    /// its box begins with the first column it crosses and ends with the last however many cells the
    /// rows around it were written with. What it asks of those columns is a claim on the run rather
    /// than on either one, which is why the words of a spanning cell are not squeezed into the first
    /// column they stand on and break their line as though they had been.
    #[test]
    fn a_cell_that_spans_two_columns_takes_both_of_them() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=s colspan=2>spanning both columns</td></tr>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "",
            600.0,
        );
        assert_eq!(
            shown_words(&root, &doc, "s"),
            ["spanning", "both", "columns"],
            "every word of the spanning cell is on the page"
        );
        let s = by_id(&root, &doc, "s").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        // The gap of the table's own separated border model, read off the row that shows it rather
        // than supposed: the harness takes the two pixels the user-agent sheet owes a `<table>` back
        // out, so there is nothing between these columns, and a page that asked for a gap would
        // have its own counted here instead.
        let gap = b.x - (a.x + a.w);
        assert_eq!(
            s.x, a.x,
            "a span begins at the first column it crosses: {s:?} {a:?}"
        );
        assert!(
            (s.right() - b.right()).abs() < 0.01,
            "and ends with the last one: {s:?} {b:?}"
        );
        assert!(
            (s.w - (a.w + b.w + gap)).abs() < 0.01,
            "its width is both columns and the gap between them: {s:?} {a:?} {b:?} {gap}"
        );
        assert_eq!(
            s.h, b.h,
            "and its words stood on one line, as the two cells below them did: {s:?} {b:?}"
        );
    }

    /// A spanning cell is not measured against either of the columns it crosses, so both can be as
    /// wide as every cell written in them asked and the spanner still has no room for its words.
    /// §17.5.2.1 gives the run what it lacks as an equal share to each column it crosses — here two
    /// columns holding the same word apiece, which therefore start alike and come out the same width
    /// whatever the phrase written across them asked for.
    #[test]
    fn a_spanning_cell_widens_the_columns_it_crosses() {
        let (doc, root, _) = layout(
            "<table><tr><td id=a>word</td><td id=b>word</td></tr>\
             <tr><td id=s colspan=2>a phrase too wide for either column alone</td></tr></table>",
            "",
            600.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let gap = b.x - (a.x + a.w);
        assert!(
            (s.w - (a.w + b.w + gap)).abs() < 0.01,
            "the spanner fills the run it was written over: {s:?} {a:?} {b:?}"
        );
        assert_eq!(
            s.h, a.h,
            "which took its words on one line rather than several: {s:?} {a:?}"
        );
        assert!(
            a.w > 20.0,
            "a column of one word grew for the phrase across it: {a:?}"
        );
        assert_eq!(
            a.w, b.w,
            "and grew by the same share as its neighbour, which is how the run was divided: {a:?} {b:?}"
        );
    }

    /// The gap of §17.6.1 stands between the columns rather than inside them, but a spanning cell's
    /// box reaches over the ones that fall inside the run it crosses: a cell of two in a table with
    /// room between its columns is those two columns *and* the room between them, which is that much
    /// less than the same table written gapless asks of the columns themselves — and the reason the
    /// spread of §17.5.2.1 is worked out against the run rather than against the columns alone.
    #[test]
    fn a_spanning_cell_reaches_over_the_gap_between_its_columns() {
        let (doc, root, _) = layout(
            "<table><tr><td id=a>word</td><td id=b>word</td></tr>\
             <tr><td id=s colspan=2>a phrase too wide for either column alone</td></tr></table>",
            "table{border-spacing:10px}",
            600.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            (b.x - (a.x + a.w) - 10.0).abs() < 0.01,
            "the table's own gap stands between its two columns: {a:?} {b:?}"
        );
        assert_eq!(
            s.x, a.x,
            "the span begins with the first column it crosses: {s:?} {a:?}"
        );
        assert!(
            (s.w - (a.w + b.w + 10.0)).abs() < 0.01,
            "and is the two columns and the gap between them: {s:?} {a:?} {b:?}"
        );
        assert_eq!(
            s.h, a.h,
            "room enough for its words on one line: {s:?} {a:?}"
        );
    }

    /// What a spanning cell is told its width is a claim on the run of columns rather than a promise
    /// about the table: the two columns it crosses are grown between them to hold the width written
    /// across them, and a table with room to spare still spreads that room over the same two columns,
    /// because a `width` written on a cell of two is no one column's width to keep.
    #[test]
    fn a_spanning_cell_told_its_width_is_told_across_its_columns() {
        let page = "<table><tr><td id=a>word</td><td id=b>word</td></tr>\
                    <tr><td id=s colspan=2>eight</td></tr></table>";
        let (doc, root, _) = layout(page, "#s{width:300px}", 600.0);
        let s = by_id(&root, &doc, "s").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let gap = b.x - (a.x + a.w);
        assert!(
            s.w > 290.0,
            "the run of two columns was grown to the width written across it: {s:?}"
        );
        assert_eq!(
            a.w, b.w,
            "each crossed column took half of it, the two being written the same: {a:?} {b:?}"
        );
        assert!(
            (s.w - (a.w + b.w + gap)).abs() < 0.01,
            "and the cell is the run it stands on: {s:?} {a:?} {b:?}"
        );

        // The same table with a width of its own: the room over what the span asked for is divided
        // between the columns all the same, so the told cell is not the two columns' ceiling.
        let (doc, roomy, _) = layout(page, "table{width:600px}#s{width:300px}", 800.0);
        let s = by_id(&roomy, &doc, "s").rect;
        let a = by_id(&roomy, &doc, "a").rect;
        let b = by_id(&roomy, &doc, "b").rect;
        assert!(
            a.w > 150.0 && b.w > 150.0,
            "the table's spare room went over the span's columns too: {a:?} {b:?}"
        );
        assert!(
            s.w > 590.0,
            "which the spanning cell fills, its own width being no ceiling on them: {s:?}"
        );
    }

    /// HTML stops counting `colspan` at a thousand columns, and a page cannot tell the clamp from the
    /// number it wrote: the columns a span crosses are grown between them to the width of the phrase
    /// over them, whether that is divided between two columns or a thousand, so the table comes out
    /// the width of its words and not of the columns counted.
    #[test]
    fn a_colspan_past_the_thousandth_column_stops_counting_there() {
        let page = |span: &str| {
            format!(
                "<table id=t><tr><td id=s colspan={span}>across a very many columns</td></tr>\
                 <tr><td id=a>one</td><td id=b>two</td></tr></table>"
            )
        };
        let (doc, written, _) = layout(&page("9000"), "", 600.0);
        let (doc2, honest, _) = layout(&page("2"), "", 600.0);
        for (root, doc, cell) in [(&written, &doc, "written"), (&honest, &doc2, "honest")] {
            let t = by_id(root, doc, "t").rect;
            let s = by_id(root, doc, "s").rect;
            let a = by_id(root, doc, "a").rect;
            assert_eq!(s.x, a.x, "the {cell} span starts in the first column");
            assert!(
                (s.right() - t.right()).abs() < 0.01,
                "the span crosses every column the table has, {cell}: {s:?} {t:?}"
            );
            assert_eq!(
                s.h, a.h,
                "and its words stood on one line, {cell}: {s:?} {a:?}"
            );
        }
        assert!(
            (by_id(&written, &doc, "t").rect.w - by_id(&honest, &doc2, "t").rect.w).abs() < 0.05,
            "nine thousand columns and two come out the same table width, the columns of the row of \
             two cells having grown to half the phrase either way"
        );
    }

    /// A cell crosses columns rather than taking the next one after it, so the cells written on
    /// either side of a spanner stand in the columns they were written in: the fourth cell of a row
    /// of four columns rides the fourth column whether it was reached by three cells or by one cell
    /// and a span of two.
    #[test]
    fn a_spanning_cell_leaves_the_cells_written_after_it_in_their_columns() {
        let (doc, root, _) = layout(
            "<table><tr><td id=a>one</td><td id=s colspan=2>two and three</td>\
             <td id=d>four</td></tr>\
             <tr><td id=a2>1</td><td id=b2>2</td><td id=c2>3</td><td id=d2>4</td></tr></table>",
            "",
            600.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let s = by_id(&root, &doc, "s").rect;
        let d = by_id(&root, &doc, "d").rect;
        let a2 = by_id(&root, &doc, "a2").rect;
        let b2 = by_id(&root, &doc, "b2").rect;
        let c2 = by_id(&root, &doc, "c2").rect;
        let d2 = by_id(&root, &doc, "d2").rect;
        let gap = b2.x - (a2.x + a2.w);
        assert_eq!(
            a.x, a2.x,
            "the row of four cells and the row with a span in it share their first column"
        );
        assert_eq!(
            s.x, b2.x,
            "and a span begins where the cell it stands in would have: {s:?} {b2:?}"
        );
        assert!(
            (s.w - (b2.w + c2.w + gap)).abs() < 0.01,
            "over both the columns it crosses and the gap between them: {s:?} {b2:?} {c2:?}"
        );
        assert!(
            (d.x - d2.x).abs() < 0.01,
            "the cell written after the spanner is in the fourth column, not the third: {d:?} {d2:?}"
        );
        assert!(
            (d.right() - d2.right()).abs() < 0.01,
            "and fills it, as the row of four cells fills it: {d:?} {d2:?}"
        );
    }

    /// A `colspan` that is not a number of ASCII digits is no number at all, and §HTML4.9.11 leaves
    /// such a cell the one column it was written in — `colspan=0` included, which asks for one column
    /// here rather than reaching to the last of them. A page whose table is full of them therefore
    /// still lays out as the grid of columns its cells were written into.
    #[test]
    fn a_colspan_that_is_not_a_number_spans_one_column() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a colspan=0>one</td><td id=b>two</td></tr>\
             <tr><td id=c colspan=two>three</td><td id=d>four</td></tr>\
             <tr><td id=e colspan=-1>five</td><td id=f>six</td></tr>\
             <tr><td id=g>seven</td><td id=h colspan=2>eight</td></tr></table>",
            "",
            600.0,
        );
        for (cell, column) in [("c", "a"), ("e", "a")] {
            assert_eq!(
                by_id(&root, &doc, cell).rect.x,
                by_id(&root, &doc, column).rect.x,
                "`{cell}` is a column to itself, not a span"
            );
        }
        for (cell, column) in [("b", "d"), ("d", "f")] {
            assert_eq!(
                by_id(&root, &doc, cell).rect.x,
                by_id(&root, &doc, column).rect.x,
                "and the cell written after it holds the second column, in every row"
            );
        }
        // The one real span of the last row is the row of three columns: nothing written above it
        // widened the table, and the cell that crosses two starts in the second of them and reaches
        // the third, one gap short of the table's own edge.
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        let g = by_id(&root, &doc, "g").rect;
        let e = by_id(&root, &doc, "e").rect;
        let h = by_id(&root, &doc, "h").rect;
        let gap = b.x - (a.x + a.w);
        assert_eq!(g.x, e.x, "the last row starts in the first column");
        assert!(
            (h.x - (g.x + g.w + gap)).abs() < 0.01,
            "and its spanner is in the second, not the first: {g:?} {h:?}"
        );
        assert!(
            (t.right() - (h.right() + gap)).abs() < 0.01,
            "and fills the last of the three columns it crosses: {h:?} {t:?}"
        );
    }

    /// The columns a span crosses are counted rather than assumed: a row of nothing but a cell of
    /// four makes a table of four columns, which the row of two cells written after it takes the
    /// first two of and leaves the rest to a spanner it has no cell to reach.
    #[test]
    fn a_row_of_spanning_cells_makes_the_columns_it_needs() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=s colspan=4>across the whole of it</td></tr>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "",
            600.0,
        );
        assert_eq!(
            shown_words(&root, &doc, "s"),
            ["across", "the", "whole", "of", "it"],
            "every word of the spanning cell is on the page"
        );
        let s = by_id(&root, &doc, "s").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(s.x, a.x, "the span and the short row start together");
        assert!(
            b.right() < s.right(),
            "and the short row stops short of it, having no cell for the columns beyond: {s:?} {b:?}"
        );
        assert!(
            (s.right() - t.right()).abs() < 0.01,
            "the span crosses every column the table has, and fills the last of them: {s:?} {t:?}"
        );
        assert!(
            t.right() - b.right() > 20.0,
            "the two columns written above it took their share of its width: {s:?} {b:?} {t:?}"
        );
    }

    // --- rowspan --------------------------------------------------------------

    /// §HTML4.9.11 and §HTML4.9.12.1: a cell of `rowspan=2` is laid out over two rows and the gap
    /// between them, and it takes the slots of the row under it with it — which is what makes that
    /// row's own cell begin in the second column rather than the first. What it borrows from the row
    /// below is the row's height and never its neighbour's width: the reaching cell stands in the one
    /// column it was written in.
    #[test]
    fn a_cell_that_reaches_two_rows_takes_both_of_them() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=s rowspan=2>across two rows</td><td id=b>one</td></tr>\
             <tr><td id=c>two</td></tr></table>",
            "",
            600.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        // The gap the table's border model leaves between one row and the next, read off the rows
        // that show it rather than supposed.
        let gap = c.y - (b.y + b.h);
        assert_eq!(
            s.y, b.y,
            "a reaching cell begins with the row it was written in: {s:?} {b:?}"
        );
        assert!(
            (s.bottom() - c.bottom()).abs() < 0.01,
            "and ends with the last row it reaches: {s:?} {c:?}"
        );
        assert!(
            (s.h - (b.h + gap + c.h)).abs() < 0.01,
            "its box is the two rows and the gap its box reaches across: {s:?} {b:?} {c:?} {gap}"
        );
        assert_eq!(
            c.x, b.x,
            "the row below starts in the second column, the first being claimed: {c:?} {b:?}"
        );
        assert!(
            s.x < c.x,
            "while the reaching cell keeps the column it was written in: {s:?} {c:?}"
        );
    }

    /// The columns under a reaching cell are claimed for as long as it reaches, so the rows below
    /// take their cells from where the grid left room rather than from their own left edge: two
    /// rows' cells meet in the same three columns, the second row having no cell for the first.
    #[test]
    fn the_rows_under_a_reaching_cell_start_where_the_columns_are() {
        let (doc, root, _) = layout(
            "<table><tr><td id=a rowspan=2>skipped</td><td id=b>one</td><td id=c>two</td></tr>\
             <tr><td id=d>three</td><td id=e>four</td></tr></table>",
            "",
            600.0,
        );
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        let d = by_id(&root, &doc, "d").rect;
        let e = by_id(&root, &doc, "e").rect;
        assert_eq!(
            d.x, b.x,
            "the second row's first cell stands in the second column: {d:?} {b:?}"
        );
        assert_eq!(e.x, c.x, "and its second in the third: {e:?} {c:?}");
        assert_eq!(
            d.y, e.y,
            "which are the one row, as they were written: {d:?} {e:?}"
        );
        assert!(
            d.y > b.y,
            "and the row below the one that reached down: {d:?} {b:?}"
        );
    }

    /// §17.5.2.1's row algorithm: the rows are first what the cells standing in them say, and a
    /// cell then crossing several rows finds the rows it crosses shorter than its words need and
    /// leaves the difference to be made up equally between them. The reaching cell here holds a
    /// paragraph and the rows it crosses hold a letter apiece, so both rows grow — and grow alike,
    /// which is the "equally" of it: neither row is the one the cell was written in's to keep. A
    /// third row that nothing reaches through stands as the untouched measure of one line.
    #[test]
    fn a_reaching_cell_grows_the_rows_it_crosses() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=s rowspan=2>\
                 one two three four five six seven eight nine ten eleven twelve thirteen\
             </td><td id=b>x</td></tr>\
             <tr><td id=c>y</td></tr>\
             <tr><td id=z>z</td></tr></table>",
            "table{width:200px}",
            200.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        let z = by_id(&root, &doc, "z").rect;
        let gap = c.y - (b.y + b.h);
        assert!(
            s.h > 2.0 * z.h + gap,
            "the reaching cell's words took more room than its two rows asked for: {s:?} {z:?}"
        );
        assert!(
            (b.h - c.h).abs() < 0.01,
            "and left it to be made up equally between them: {b:?} {c:?}"
        );
        assert!(
            b.h > z.h,
            "each row grown past the row nothing reaches through: {b:?} {z:?}"
        );
        assert!(
            (s.bottom() - c.bottom()).abs() < 0.01,
            "the cell ends where the last of its rows does: {s:?} {c:?}"
        );
        assert!(
            (s.h - (b.h + gap + c.h)).abs() < 0.01,
            "which is to say it was given those two rows and no more: {s:?} {b:?} {c:?} {gap}"
        );
    }

    /// §HTML4.9.11: a `rowspan` of zero is not the mistake a `colspan` of zero is. It "means that
    /// the cell is to span all the remaining rows in the row group", so the cell reaches to the last
    /// row of the group it was written in, and every row under it starts its own cells a column
    /// further along.
    #[test]
    fn a_rowspan_of_zero_reaches_the_end_of_its_row_group() {
        let (doc, root, _) = layout(
            "<table id=t><tbody><tr><td id=s rowspan=0>to the end of the group</td>\
             <td id=b>one</td></tr>\
             <tr><td id=c>two</td></tr>\
             <tr><td id=d>three</td></tr></tbody></table>",
            "",
            600.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let c = by_id(&root, &doc, "c").rect;
        let d = by_id(&root, &doc, "d").rect;
        assert!(
            (s.bottom() - d.bottom()).abs() < 0.01,
            "a cell of `rowspan=0` reaches the last row of its group: {s:?} {d:?}"
        );
        assert!(
            s.bottom() > c.bottom(),
            "past the row it was written in and the one under that: {s:?} {c:?}"
        );
        for (cell, column) in [("c", "b"), ("d", "b")] {
            assert_eq!(
                by_id(&root, &doc, cell).rect.x,
                by_id(&root, &doc, column).rect.x,
                "`{cell}` stands in the second column, the first being held to the end"
            );
        }
    }

    /// A reach longer than the rows there are stops at the last of them, which is what a page is
    /// left with when it has counted its rows wrong: §HTML4.9.12.1 makes the grid no deeper than the
    /// rows it was given, and a cell that would have gone past them stops at the last. A `rowspan`
    /// of nine and a `rowspan` of three are therefore the same cell in a table of three rows, down
    /// to the height of the table that holds them — which is what distinguishes HTML's reading from
    /// a clamp nobody asked for.
    #[test]
    fn a_rowspan_past_the_last_row_of_its_group_stops_there() {
        let page = |span: usize| {
            layout(
                &format!(
                    "<table id=t><tbody><tr><td id=s rowspan={span}>four rows is more</td>\
                     <td id=b>one</td></tr>\
                     <tr><td id=c>two</td></tr>\
                     <tr><td id=d>three</td></tr></tbody></table>"
                ),
                "",
                600.0,
            )
        };
        let (doc, root, _) = page(9);
        let (doc3, root3, _) = page(3);
        let s = by_id(&root, &doc, "s").rect;
        let d = by_id(&root, &doc, "d").rect;
        assert!(
            (s.bottom() - d.bottom()).abs() < 0.01,
            "a reach of nine is cut off at the last row of the group: {s:?} {d:?}"
        );
        assert!(
            (by_id(&root, &doc, "t").rect.h - by_id(&root3, &doc3, "t").rect.h).abs() < 0.01,
            "and is indistinguishable from the reach it was cut down to"
        );
    }

    /// The row group is as far down as a cell reaches (§HTML4.9.12.1): each group is a section of
    /// rows of its own, so a cell that would have gone past the bottom of the one it was anchored in
    /// leaves the next group's rows to start over from the first column. The columns, which are the
    /// table's business, stay put between the two.
    #[test]
    fn a_reaching_cell_does_not_cross_into_the_next_row_group() {
        let (doc, root, _) = layout(
            "<table><tbody><tr><td id=s rowspan=4>one group only</td><td id=b>one</td></tr>\
             <tr><td id=c>two</td></tr></tbody>\
             <tbody><tr><td id=d>a second group</td></tr></tbody></table>",
            "",
            600.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        let d = by_id(&root, &doc, "d").rect;
        assert!(
            (s.bottom() - c.bottom()).abs() < 0.01,
            "the reach ends with the group it was written in: {s:?} {c:?}"
        );
        assert!(
            s.bottom() <= d.y,
            "and does not hang into the rows of the group after it: {s:?} {d:?}"
        );
        assert_eq!(
            d.x, s.x,
            "the second group starts its cells from the first column again: {d:?} {s:?}"
        );
        assert_eq!(
            c.x, b.x,
            "as the first group's second row did not: {c:?} {b:?}"
        );
    }

    /// A cell may reach down and across at once, and the two runs are settled one after the other:
    /// its words against the columns it crosses and its height against the rows, which is the one
    /// place both passes have to agree on where the cell sits. The rows below take their cells from
    /// the columns the reach leaves, in both directions.
    #[test]
    fn a_cell_can_reach_down_and_across_at_once() {
        let (doc, root, _) = layout(
            "<table><tr><td id=s rowspan=2 colspan=2>both ways</td><td id=c>three</td></tr>\
             <tr><td id=d>six</td></tr></table>",
            "",
            600.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let c = by_id(&root, &doc, "c").rect;
        let d = by_id(&root, &doc, "d").rect;
        assert_eq!(
            d.x, c.x,
            "the row below has only the third column left to it: {d:?} {c:?}"
        );
        assert!(
            (d.bottom() - s.bottom()).abs() < 0.01,
            "and the reaching cell holds the two rows it was written over: {d:?} {s:?}"
        );
        assert!(
            s.right() <= c.x + 0.01,
            "while across it stays inside the two columns it crosses: {s:?} {c:?}"
        );
        assert!(
            s.w > 1.5 * d.w,
            "which is more than the one column its reach left below: {s:?} {d:?}"
        );
    }

    /// §9.2.4: the three grouping displays have exactly one difference between them — a head's rows
    /// are laid out above the body's and a foot's below them. The page may write the three in any
    /// order at all, and does: a foot written first is a sheet whose totals arrive before its rows
    /// have, which is the order a long table wants to be sent in. Six orders in, one table out.
    #[test]
    fn a_table_stacks_its_head_and_foot_whatever_order_they_were_written_in() {
        let sheet = |order: [&str; 3]| {
            let part = |kind: &str| match kind {
                "head" => "<thead><tr><td id=h>the head</td></tr></thead>",
                "foot" => "<tfoot><tr><td id=f>the foot</td></tr></tfoot>",
                _ => "<tbody><tr><td id=b>the body</td></tr></tbody>",
            };
            layout(
                &format!(
                    "<table id=t>{}{}{}</table>",
                    part(order[0]),
                    part(order[1]),
                    part(order[2])
                ),
                "",
                600.0,
            )
        };
        let written = [
            ["head", "body", "foot"],
            ["head", "foot", "body"],
            ["body", "head", "foot"],
            ["body", "foot", "head"],
            ["foot", "head", "body"],
            ["foot", "body", "head"],
        ];
        let mut height = None;
        for order in written {
            let (doc, root, _) = sheet(order);
            let h = by_id(&root, &doc, "h").rect;
            let b = by_id(&root, &doc, "b").rect;
            let f = by_id(&root, &doc, "f").rect;
            assert!(
                h.y < b.y && b.y < f.y,
                "written {:?}, read head-body-foot: {h:?} {b:?} {f:?}",
                order
            );
            assert!(
                h.bottom() <= b.y + 0.01 && b.bottom() <= f.y + 0.01,
                "and one row under the next, nothing left over between them: {h:?} {b:?} {f:?}"
            );
            assert_eq!(
                h.x, b.x,
                "the three still stand in the same column: {h:?} {b:?}"
            );
            let tall = by_id(&root, &doc, "t").rect.h;
            match height {
                None => height = Some(tall),
                Some(was) => assert!(
                    (was - tall).abs() < 0.01,
                    "written {order:?}, a table {tall} tall where the first order stood {was} tall"
                ),
            }
        }
    }

    /// What the stack moves is the two ends of the sheet, never what sits at them: the groups of the
    /// body keep the order the page wrote them in, as do the rows written straight into the table, and
    /// the rows inside a group are nobody else's to reorder.
    #[test]
    fn the_groups_of_the_body_keep_the_order_they_were_written_in() {
        let (doc, root, _) = layout(
            "<table><tfoot><tr><td id=f>the foot</td></tr></tfoot>\
             <tbody><tr><td id=b2>a second body</td></tr></tbody>\
             <tr><td id=r>a row written straight in</td></tr>\
             <tbody><tr><td id=b1>the body</td></tr></tbody>\
             <thead><tr><td id=h>the head</td></tr></thead></table>",
            "",
            600.0,
        );
        let down = ["h", "b2", "r", "b1", "f"];
        let ys: Vec<f32> = down
            .iter()
            .map(|id| by_id(&root, &doc, id).rect.y)
            .collect();
        assert!(
            ys.windows(2).all(|pair| pair[0] < pair[1]),
            "{down:?} were expected in that order down the page and came out at {ys:?}"
        );
    }

    /// §17.2: "If a table contains multiple elements with 'display: table-header-group', only the
    /// first is rendered as a header; the others are treated as if they had
    /// 'display: table-row-group'". A second head is therefore a group of the body and goes nowhere —
    /// it stays where the page wrote it, which is what a sheet whose second head was written under the
    /// rows asks for and the reason the rule is worth the reading.
    #[test]
    fn only_the_first_header_group_of_a_table_is_its_header() {
        let head = "<thead><tr><td id={id}>{what}</td></tr></thead>";
        let sheet = |second: &str| {
            layout(
                &format!(
                    "<table><thead><tr><td id=h1>the head</td></tr></thead>\
                     <tbody><tr><td id=b>the body</td></tr></tbody>{}</table>",
                    second
                        .replace("{id}", "h2")
                        .replace("{what}", "a second head")
                ),
                "",
                600.0,
            )
        };
        let (doc, root, _) = sheet(head);
        let h1 = by_id(&root, &doc, "h1").rect;
        let b = by_id(&root, &doc, "b").rect;
        let h2 = by_id(&root, &doc, "h2").rect;
        assert!(
            h1.y < b.y && b.y < h2.y,
            "the head written first rode to the top and the second stayed under the body it was \
             written after: {h1:?} {b:?} {h2:?}"
        );

        // "Treated as if they had 'display: table-row-group'" is the same table written with a
        // `<tbody>` in its place, down to the pixel.
        let (was, root2, _) = sheet(&head.replace("thead", "tbody"));
        for id in ["h1", "b", "h2"] {
            let now = by_id(&root2, &was, id).rect;
            let then = by_id(&root, &doc, id).rect;
            assert_eq!(
                now, then,
                "the second head laid out where the same rows written as a body would be: {id} \
                 stood {then:?} and {now:?}"
            );
        }
    }

    /// §17.2 says of a second foot what it says of a second head — "only the first is rendered as a
    /// footer" — and the reading is taken literally: the foot of a table is the first
    /// `table-footer-group` written in it, not the last, and the ones after it are groups of the body
    /// that keep their places. HTML only ever hands a table one `<tfoot>`, so what reaches more than
    /// one is a stylesheet, which is why the second of the two below is told rather than written.
    #[test]
    fn only_the_first_footer_group_of_a_table_is_its_foot() {
        let (doc, root, _) = layout(
            "<table><tbody><tr><td id=b>the body</td></tr></tbody>\
             <tfoot id=f1><tr><td id=f1c>the foot</td></tr></tfoot>\
             <tbody id=f2><tr><td id=f2c>a second foot</td></tr></tbody></table>",
            "#f1, #f2 { display: table-footer-group }",
            600.0,
        );
        let b = by_id(&root, &doc, "b").rect;
        let first = by_id(&root, &doc, "f1c").rect;
        let second = by_id(&root, &doc, "f2c").rect;
        assert!(
            b.y < second.y && second.y < first.y,
            "the first foot written rode to the bottom of the table and the second went on with the \
             body: {b:?} {second:?} {first:?}"
        );
    }

    /// Which group is the first of its kind is a question about the display the cascade arrived at and
    /// not about the letter it was written as: two `<tbody>` told to be heads give one header and one
    /// group of rows, the first written of the two being the head.
    #[test]
    fn the_first_group_so_told_is_the_head_whatever_it_was_written_as() {
        let (doc, root, _) = layout(
            "<table><tbody><tr><td id=b>the body</td></tr></tbody>\
             <tbody id=h1><tr><td id=h1c>a head by stylesheet</td></tr></tbody>\
             <tbody id=h2><tr><td id=h2c>another head by stylesheet</td></tr></tbody></table>",
            "#h1, #h2 { display: table-header-group }",
            600.0,
        );
        let b = by_id(&root, &doc, "b").rect;
        let first = by_id(&root, &doc, "h1c").rect;
        let second = by_id(&root, &doc, "h2c").rect;
        assert!(
            first.y < b.y && b.y < second.y,
            "the first of the two so told is the table's head and the second is a body written under \
             the rows: {first:?} {b:?} {second:?}"
        );
    }

    /// A part with no rows to move keeps the place the page gave it, so stacking a foot never drags
    /// the rest of a table's boxes along with it: the caption written between two groups is laid out
    /// between them still, whichever of the two ended up where.
    #[test]
    fn a_caption_written_between_two_row_groups_keeps_its_place() {
        let (doc, root, _) = layout(
            "<table><tfoot><tr><td id=f>the foot</td></tr></tfoot>\
             <caption id=c>weekly totals</caption>\
             <tbody><tr><td id=b>the body</td></tr></tbody></table>",
            "",
            600.0,
        );
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        let f = by_id(&root, &doc, "f").rect;
        assert!(
            b.y < c.y && c.y < f.y,
            "the foot went to the bottom and the caption stayed where it was written: {b:?} {c:?} {f:?}"
        );
    }

    /// The grid is worked out over the rows in the order the table lays them out, which is the one
    /// place the measure and the placement can disagree: the reach of a cell is measured against the
    /// rows the table puts under it, and the group that was moved out of the way still starts its own
    /// cells from the first column.
    #[test]
    fn a_reaching_cell_reaches_the_rows_the_table_lays_under_it() {
        let (doc, root, _) = layout(
            "<table><tfoot><tr><td id=f>the foot</td><td id=g>of it</td></tr></tfoot>\
             <tbody><tr><td id=s rowspan=2>over both rows</td><td id=b>the body</td></tr>\
             <tr><td id=c>a second row</td></tr></tbody></table>",
            "",
            600.0,
        );
        let s = by_id(&root, &doc, "s").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        let f = by_id(&root, &doc, "f").rect;
        assert!(
            (s.bottom() - c.bottom()).abs() < 0.01,
            "the reach holds the two rows of its own group, the foot having moved out from under \
             them: {s:?} {c:?}"
        );
        assert!(s.bottom() <= f.y + 0.01, "and stops there: {s:?} {f:?}");
        assert_eq!(
            c.x, b.x,
            "the second body row has the second column left to it: {c:?} {b:?}"
        );
        assert_eq!(
            f.x, s.x,
            "the foot, laid out last of all, still starts from the first column: {f:?} {s:?}"
        );
    }

    /// Which end of the table a group belongs to is the display's doing and not the letter it was
    /// written as: a `<tfoot>` told to be an ordinary row group keeps the place it was written in,
    /// and a `<tbody>` told to be a foot is laid out under the rows it was written above.
    #[test]
    fn it_is_the_display_and_not_the_tag_that_stacks_a_group() {
        let (doc, root, _) = layout(
            "<table><tfoot id=f><tr><td>the foot</td></tr></tfoot>\
             <tbody><tr><td id=b>the body</td></tr></tbody></table>",
            "tfoot { display: table-row-group }",
            600.0,
        );
        let f = by_id(&root, &doc, "f").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            f.y < b.y,
            "a foot that has been told otherwise is just another group of rows: {f:?} {b:?}"
        );

        let (doc, root, _) = layout(
            "<table><tbody id=f><tr><td>the body</td></tr></tbody>\
             <tbody><tr><td id=b>the other body</td></tr></tbody></table>",
            "#f { display: table-footer-group }",
            600.0,
        );
        let f = by_id(&root, &doc, "f").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            b.y < f.y,
            "and a body so told rides to the bottom of the table: {b:?} {f:?}"
        );
    }

    // --- the column layer: <col> and <colgroup> ---------------------------------

    /// §HTML4.9.12.1 reads a table's column layer before its rows, and §17.3 lets a `<col>` tell its
    /// column how wide to be. A column so told is that wide whatever its words would have made of it
    /// — the table is wider than its content because a page asked it to be, which is the whole reason
    /// the element exists.
    #[test]
    fn a_col_tells_its_column_the_width_it_was_given() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#c{width:120px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(
            a.w, 120.0,
            "the column is as wide as the `<col>` said: {a:?}"
        );
        assert_eq!(
            b.x,
            a.x + a.w,
            "and the next column begins where it was told to"
        );
        assert!(
            (t.w - (a.w + b.w)).abs() < 0.01,
            "the table is its columns, the told one included: {t:?} {a:?} {b:?}"
        );
        assert!(
            t.w > 140.0,
            "wider than its two short words need, because a page said so: {t:?}"
        );
    }

    /// The layer counts columns rather than cells: the `<col>` written second is the width of the
    /// column written second, whatever the number or order of the cells has to say about it.
    #[test]
    fn the_col_it_is_written_on_is_the_column_it_tells() {
        let (doc, root, _) = layout(
            "<table><colgroup><col><col id=c></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#c{width:120px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert!(
            a.w < 60.0,
            "the column nothing was told is still its words' own: {a:?}"
        );
        assert_eq!(b.w, 120.0, "and the one that was keeps it: {b:?}");
    }

    /// §17.5.2.2: a column's width is the larger of what it was told and what its cells need, so a
    /// column told ten pixels of a phrase it cannot fit is as wide as the phrase and not a pixel
    /// narrower. A width written on a column is a floor and never a pair of scissors.
    #[test]
    fn a_col_narrower_than_its_words_leaves_them_whole() {
        let (doc, root, _) = layout(
            "<table><colgroup><col id=c></colgroup>\
             <tr><td id=a>a phrase of several words</td></tr></table>",
            "#c{width:10px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            shown_words(&root, &doc, "a"),
            ["a", "phrase", "of", "several", "words"],
            "every word of the too-narrow column is on the page"
        );
        assert_eq!(
            a.lines.len(),
            1,
            "on the one line the column's width allowed"
        );
    }

    /// §HTML4.9.12.1: `<col span=3>` is three columns, and the table has them whether or not a row was
    /// ever written with three cells in it, HTML having counted the columns before it read a row. The
    /// third of them is empty and takes its fifty pixels all the same.
    #[test]
    fn a_col_span_declares_the_columns_it_stands_for() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c span=3></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#c{width:50px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(a.w, 50.0, "one `<col>`, three columns, each as wide: {a:?}");
        assert_eq!(b.w, 50.0, "the second as much as the first: {b:?}");
        assert_eq!(t.w, 150.0, "and the table has the third of them too: {t:?}");
        assert!(
            (t.right() - b.right() - 50.0).abs() < 0.01,
            "the empty column standing at the end of the row: {t:?} {b:?}"
        );
    }

    /// What HTML's counting of `span` refuses to do is add: a group that holds `<col>` elements takes
    /// its columns from them, and a `span` of four written beside them says nothing.
    #[test]
    fn the_cols_a_colgroup_holds_outweigh_its_own_span() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup id=g span=4><col><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#g{width:300px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert!(
            (t.w - 300.0).abs() < 0.01,
            "two columns sharing the group's three hundred: {t:?}"
        );
        assert!(a.w > 100.0, "rather than four of seventy-five: {a:?}");
    }

    /// §17.5.2.2's last rule: a column group told a width is a floor under the *sum* of the columns it
    /// spans, the shortage spread between them as evenly as a spanning cell's. Each column ends up at
    /// what it asked for plus the same share of what the group lacked, so the two differ by no more
    /// than they differed by before anything was told.
    #[test]
    fn a_colgroup_told_a_width_fills_its_columns_together() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup id=g><col><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#g{width:300px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert!(
            (t.w - 300.0).abs() < 0.01,
            "the group's three hundred is the table's width: {t:?}"
        );
        assert!(
            a.w > 100.0 && b.w > 100.0,
            "neither column left to its one word: {a:?} {b:?}"
        );
        assert!(
            (a.w - b.w).abs() < 1.0,
            "each one an equal share of what the group lacked: {a:?} {b:?}"
        );
    }

    /// A `<colgroup>` that holds nothing declares its columns by its own `span` instead and is told a
    /// width the same way — the shape of the one-liner `<colgroup span=2 width=…>` that pages have
    /// been writing since HTML had attributes for widths.
    #[test]
    fn a_colgroup_span_without_cols_declares_the_columns_it_tells() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup id=g span=2></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#g{width:300px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert!(
            (t.w - 300.0).abs() < 0.01,
            "two columns declared by the group alone: {t:?}"
        );
        assert!(
            (a.w + b.w - t.w).abs() < 0.01,
            "and both of them filled to it: {a:?} {b:?} {t:?}"
        );
    }

    /// A column that has been told how wide to be has said all it has to say about its width: the room
    /// a wider table has to spare goes to the columns left to their content, which is how a told cell
    /// already behaves and what §17.3's "minimum width" leaves the spare to be divided over.
    #[test]
    fn a_col_told_its_width_keeps_it_in_a_wider_table() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#t{width:400px}#c{width:80px}",
            900.0,
        );
        assert_eq!(by_id(&root, &doc, "t").rect.w, 400.0);
        assert_eq!(
            by_id(&root, &doc, "a").rect.w,
            80.0,
            "the told column keeps what it was told"
        );
        assert_eq!(
            by_id(&root, &doc, "b").rect.w,
            320.0,
            "and the rest goes where nothing was said"
        );
    }

    /// A percentage on a column is "relative to the table width" (§17.5.2.2), which is a figure the
    /// table has whenever the page told it one.
    #[test]
    fn a_col_told_a_share_of_the_table() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#t{width:400px}#c{width:25%}",
            900.0,
        );
        assert_eq!(
            by_id(&root, &doc, "a").rect.w,
            100.0,
            "a quarter of a table of four hundred"
        );
        assert_eq!(by_id(&root, &doc, "b").rect.w, 300.0);
    }

    /// The column layer is what HTML's algorithm reads before it reads a row, and stops reading when
    /// it reaches one: a `<colgroup>` written under the rows — which the parser leaves exactly where
    /// the page wrote it — declares nothing, and the table comes out the width of its words.
    #[test]
    fn a_colgroup_written_below_the_rows_is_never_read() {
        let (doc, root, _) = layout(
            "<table id=t><tbody><tr><td id=a>one</td><td id=b>two</td></tr></tbody>\
             <colgroup><col id=c></colgroup></table>",
            "#c{width:300px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert!(a.w < 60.0, "the column was never told anything: {a:?}");
        assert!(t.w < 100.0, "and the table is its words' width: {t:?}");
    }

    /// `span` is written the way `colspan` is — a run of digits, and one column for anything else —
    /// because §HTML4.9.12.1 gives the two attributes the same rules and the same thousand-column stop,
    /// and this engine reads them both in the one place.
    #[test]
    fn a_col_span_that_is_not_a_number_stands_for_one_column() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c span=two></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#c{width:50px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(a.w, 50.0, "one column, and it was told: {a:?}");
        assert!(
            (t.w - (a.w + b.w)).abs() < 0.01,
            "and no second column written by a word: {t:?} {a:?} {b:?}"
        );
    }

    // ---- §17.5.2.1: fixed table layout ----------------------------------------------------
    //
    // The other of §17.5.2's two algorithms, and the one whose whole point is that it never asks:
    // the columns are settled from the column layer and the first row, and a row under the first
    // has no say left in them whatever it holds.

    /// "Cells in subsequent rows do not affect column widths" — the rule the automatic algorithm
    /// exists to avoid. A cell below the first row that needs three times its column gets the
    /// column it was given.
    #[test]
    fn a_fixed_table_never_asks_the_rows_below_the_first() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr>\
             <tr><td id=c>a cell much wider than a hundred</td><td id=d>four</td></tr></table>",
            "#t{table-layout:fixed;width:400px}#a{width:100px}",
            900.0,
        );
        assert_eq!(by_id(&root, &doc, "t").rect.w, 400.0);
        // The cell was told 100 of *content*; the box — which is what a column is measured in —
        // is that plus HTML's pixel of padding at each end.
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        let d = by_id(&root, &doc, "d").rect;
        assert_eq!(a.w, 102.0, "the told column, in its own box");
        assert_eq!(b.w, 298.0, "and the rest to the column nothing was told");
        assert_eq!(
            c.w, a.w,
            "the second row keeps the column, not its words: {c:?}"
        );
        assert_eq!(d.w, b.w);
        assert_eq!((c.x, d.x), (a.x, b.x), "and rides in the same columns");
    }

    /// §17.5.2.1's own order: a column element told a width sets that column, and only *otherwise*
    /// does a cell of the first row get to. The layer spoke first, so the column keeps the 80 it
    /// was told and the cell's promise of 200 is nothing the column heeds. The cell itself keeps
    /// the box it was told — the same reading that lets a cell told more than its words need hold
    /// the width it asked for — and so reaches over the column beside it.
    #[test]
    fn a_fixed_tables_column_layer_speaks_before_its_first_row() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr>\
             <tr><td id=e>x</td><td id=f>y</td></tr></table>",
            "#t{table-layout:fixed;width:400px}#c{width:80px}#a{width:200px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let e = by_id(&root, &doc, "e").rect;
        assert_eq!(
            b.x - a.x,
            80.0,
            "the column kept what its `<col>` was told, not what its cell was"
        );
        assert_eq!(e.w, 80.0, "and every cell under it rides that column");
        assert_eq!(b.w, 320.0, "the rest went where nothing was said");
        assert_eq!(
            a.w, 202.0,
            "the cell keeps the width it was told, over the column it was not"
        );
    }

    /// "Any remaining columns equally divide the remaining horizontal table space": a fixed table
    /// told nothing at all about its columns still knows their widths, which is what a table of
    /// four columns and one width looks like before a word of it has been measured.
    #[test]
    fn a_fixed_table_divides_itself_equally_when_told_nothing() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>one</td><td id=b>two</td><td id=c>three</td>\
             <td id=d>four</td></tr>\
             <tr><td id=e>a much longer word</td><td id=f>x</td><td id=g>three</td>\
             <td id=h>four</td></tr></table>",
            "#t{table-layout:fixed;width:400px}",
            900.0,
        );
        for id in ["a", "b", "c", "d", "e", "f", "g", "h"] {
            assert_eq!(
                by_id(&root, &doc, id).rect.w,
                100.0,
                "#{id} takes its quarter of a fixed table"
            );
        }
    }

    /// "If the cell spans more than one column, the width is divided over the columns" — a first
    /// row of one cell crossing two still tells both of them how wide to be, which is what the
    /// second row's two cells come out at.
    #[test]
    fn a_fixed_table_divides_a_spanning_cell_over_the_columns_it_crosses() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a colspan=2>head</td></tr>\
             <tr><td id=b>one</td><td id=c>two</td></tr></table>",
            "#t{table-layout:fixed;width:202px}#a{width:200px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        assert_eq!(a.w, 202.0, "the spanning cell fills both columns");
        assert_eq!(b.w, 101.0, "and each column was told half of it: {b:?}");
        assert_eq!(c.w, 101.0);
        assert_eq!(c.x, b.x + b.w);
    }

    /// The row whose cells are asked is the first row *as the table lays them out*, which §17.2
    /// puts the head's rows at: a width written on the head is what the body's cells ride.
    #[test]
    fn a_fixed_tables_first_row_is_its_head_whatever_the_body_says() {
        let (doc, root, _) = layout(
            "<table id=t><thead><tr><td id=h>head</td><td id=h2>two</td></tr></thead>\
             <tbody><tr><td id=a>one</td><td id=b>two</td></tr></tbody></table>",
            "#t{table-layout:fixed;width:400px}#h{width:298px}",
            900.0,
        );
        let h = by_id(&root, &doc, "h").rect;
        let a = by_id(&root, &doc, "a").rect;
        assert_eq!(h.w, 300.0, "the head's cell was told, box and all");
        assert_eq!(a.w, 300.0, "and the body rides the column it set: {a:?}");
        assert_eq!(a.x, h.x);
    }

    /// §17.5.2 makes the fixed algorithm a table's only when its `width` is not `auto` as well —
    /// the algorithm divides a width out, and a table whose columns decide its width has none to
    /// divide. Such a table is measured by §17.5.2.2 like any other.
    #[test]
    fn a_fixed_table_needs_a_width_to_be_fixed() {
        let html = "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr>\
                    <tr><td id=c>a cell much wider than a hundred</td><td id=d>four</td></tr></table>";
        let (doc, root, _) = layout(html, "#t{table-layout:fixed}", 900.0);
        let (doc2, root2, _) = layout(html, "", 900.0);
        assert_eq!(
            by_id(&root, &doc, "t").rect.w,
            by_id(&root2, &doc2, "t").rect.w,
            "an auto width leaves the automatic algorithm in charge"
        );
        assert_eq!(
            by_id(&root, &doc, "c").rect.w,
            by_id(&root2, &doc2, "c").rect.w
        );
    }

    /// A cell that does not fit the width it was given keeps that width and lets its words reach
    /// past it: §17.5.2.1 hands the overflow to the `overflow` property, and until this engine
    /// clips a cell the words simply carry on over the next column — the same reading a narrow
    /// automatic table already works to, and one the cell's own box does not join in.
    #[test]
    fn a_fixed_cell_too_narrow_for_its_words_gives_them_the_run() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>anunbreakablewordthatisaverylongoneindeed</td>\
             <td id=b>two</td></tr></table>",
            "#t{table-layout:fixed;width:200px}#a{width:60px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert_eq!(a.w, 62.0, "the column it was told, whatever it holds");
        assert_eq!(b.x, a.x + a.w, "and the next column where it was put");
        let mut run = Vec::new();
        texts(by_id(&root, &doc, "a"), &mut run);
        let right = run.iter().map(|r| r.right()).fold(0.0f32, f32::max);
        assert!(
            right > a.x + a.w,
            "the word is not cut to the column: {right} past {a:?}"
        );
    }

    /// "The width of the table is then the greater of the value of the 'width' property for the
    /// table element and the sum of the column widths". Here the columns are the wider pair, and
    /// they ride out of the box rather than the box growing to them — which is how a table whose
    /// words are too much for its width already behaves, the table's own background and the gaps
    /// of §17.6.1 being the table's and no column's.
    #[test]
    fn a_fixed_table_whose_columns_outgrow_its_width_overflows_it() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c><col id=d></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#t{table-layout:fixed;width:200px}#c{width:150px}#d{width:150px}",
            900.0,
        );
        let t = by_id(&root, &doc, "t").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert_eq!(a.w, 150.0);
        assert_eq!(b.w, 150.0, "no column is shortened to the table: {b:?}");
        assert_eq!(t.w, 200.0, "the table keeps the width it was told");
        assert!(
            b.x + b.w > t.x + t.w,
            "and the columns reach past it: {b:?} {t:?}"
        );
    }

    /// A row under the first with a cell more than the first row wrote: §17.5.2.1 says such
    /// columns "may not be rendered" and refuses to say how wide they are if they are. These are
    /// rendered, and take their share of what is left like any column nobody told — which is the
    /// reading that leaves the page readable, and the one the section's own warning ("authors
    /// should not omit columns from the first row") is written to keep anyone from testing.
    #[test]
    fn a_fixed_table_shares_what_a_later_row_adds_to_its_columns() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>one</td></tr>\
             <tr><td id=b>one</td><td id=c>two</td></tr></table>",
            "#t{table-layout:fixed;width:300px}#a{width:100px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        assert_eq!(a.w, 102.0, "the column the first row told");
        assert_eq!(b.w, 102.0, "and the cell under it rides the same column");
        assert_eq!(c.w, 198.0, "the column nothing told takes the rest: {c:?}");
    }

    /// A `<colgroup>` told a width is the one figure §17.5.2.1 does not mention, so it keeps the
    /// reading §17.5.2.2 gives it: a floor under the *sum* of the columns it represents, which the
    /// equal division may raise but never come down through.
    #[test]
    fn a_fixed_tables_column_group_is_a_floor_under_its_columns() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup id=g><col><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#t{table-layout:fixed;width:100px}#g{width:120px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(a.w, 60.0, "half the group's width to each of its columns");
        assert_eq!(b.w, 60.0);
        assert!(
            a.w + b.w > t.w,
            "and the floor holds past the table's width: {a:?} {b:?} {t:?}"
        );
    }

    //
    // §17.5.5 — "Dynamic row and column effects", the one place `visibility` reaches into the table
    // model instead of leaving for the painter. The value is written for the script that hides a row
    // of a sheet of figures, and it asks for two things at once: the row and the room it took both
    // go, and the table is not measured again on the strength of it.

    /// "This value causes the entire row ... to be removed from the display, and the space normally
    /// taken up by the row ... to be made available for other content": no box for the row, none for
    /// a cell of it, and the row under it riding up against the one above.
    ///
    /// The other half is what a simple hiding gets wrong. "The suppression of the row or column,
    /// however, does not otherwise affect the layout of the table", the value existing so that rows
    /// may go "without forcing a re-layout of the table in order to account for the potential change
    /// in column constraints" — and the widest words of this table are in the row that went. Every
    /// column of it keeps the width those words asked for, which is what taking the same row out of
    /// the box tree instead refuses to do.
    #[test]
    fn a_collapsed_row_leaves_its_room_and_keeps_its_columns() {
        let html = "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr>\
             <tr id=r><td id=c>a word much wider than the rest</td><td id=d>three</td></tr>\
             <tr><td id=e>five</td><td id=f>six</td></tr></table>";
        let (doc, root, _) = layout(html, "#r{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(html, "", 900.0);
        assert!(
            find(&root, node_of(&doc, "r")).is_none(),
            "the row is off the page"
        );
        assert!(
            find(&root, node_of(&doc, "c")).is_none(),
            "and so is everything written in it"
        );
        let a = by_id(&root, &doc, "a").rect;
        let e = by_id(&root, &doc, "e").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(
            e.y,
            a.bottom(),
            "the rows below close up over the room that was given back"
        );
        assert_eq!(
            t.h,
            e.bottom() - t.y,
            "and the table is two rows tall and not three"
        );
        assert_eq!(
            a.w,
            by_id(&root2, &doc2, "a").rect.w,
            "the column keeps the width the hidden cell asked for"
        );
        assert_eq!(
            t.w,
            by_id(&root2, &doc2, "t").rect.w,
            "and the table is no narrower for the row being gone"
        );
        // The comparison the section's wording is written against: the same row taken out of the
        // grid as well as out of the display leaves its column to the cells left standing in it.
        let (doc3, root3, _) = layout(html, "#r{display:none}", 900.0);
        assert!(
            by_id(&root3, &doc3, "a").rect.w < a.w,
            "a row that is no part of the table gives its column back: {:?}",
            by_id(&root3, &doc3, "a").rect
        );
    }

    /// The room handed back is the whole of the row's, §17.6.1's gap included: that gap is what
    /// parts a table's *cells*, and a row that is never laid down has none to part. Such a table
    /// comes out the height of one the row was never written in at all.
    #[test]
    fn a_collapsed_row_costs_its_border_spacing_too() {
        let html = "<table id=t><tr><td id=a>one</td></tr>\
             <tr id=r><td id=b>two</td></tr>\
             <tr><td id=c>three</td></tr></table>";
        let (doc, root, _) = layout(html, "#t{border-spacing:6px}#r{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(
            "<table id=t><tr><td id=a>one</td></tr><tr><td id=c>three</td></tr></table>",
            "#t{border-spacing:6px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        let c = by_id(&root, &doc, "c").rect;
        assert!(
            (c.y - a.bottom() - 6.0).abs() < 0.01,
            "one gap between the two rows that are, and none for the one between them: {a:?} {c:?}"
        );
        assert_eq!(
            by_id(&root, &doc, "t").rect.h,
            by_id(&root2, &doc2, "t").rect.h,
            "and the table pays no gap at its ends for the row that is not there"
        );
    }

    /// "does not otherwise affect the layout of the table", taken at its word down the grid as well
    /// as across it: the hidden row's cell reached into the row below, and the column it claimed is
    /// claimed still. The cell that survives keeps the second column rather than sliding into the
    /// empty first one, at the width the pair of them were measured at.
    #[test]
    fn a_collapsed_row_leaves_the_columns_its_cells_claimed() {
        let html = "<table id=t><tr id=r><td id=a rowspan=2>wide</td><td id=b>one</td></tr>\
             <tr><td id=c>two</td></tr></table>";
        let (doc, root, _) = layout(html, "#r{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(html, "", 900.0);
        assert_eq!(
            by_id(&root, &doc, "c").rect.x,
            by_id(&root2, &doc2, "c").rect.x,
            "the row under it keeps the column the grid gave it"
        );
        assert_eq!(
            by_id(&root, &doc, "c").rect.x,
            by_id(&root2, &doc2, "b").rect.x,
            "which is the one the hidden row's second cell stood in"
        );
        assert_eq!(
            by_id(&root, &doc, "c").rect.w,
            by_id(&root2, &doc2, "c").rect.w,
            "and not a column's width the table no longer has to find"
        );
    }

    /// A cell of several rows is measured against the run of rows it was written across
    /// (§17.5.2.1), but only the rows that are laid down make that run: the row §17.5.5 has hidden
    /// is not down the page to be reached into, and a cell grown to it would paint over the row
    /// written under it. The section's word for this is clipping; here the box comes back to the
    /// size of the rows left.
    #[test]
    fn a_collapsed_row_stops_a_cell_reaching_down_with_it() {
        let html = "<table id=t><tr><td id=a rowspan=2>one</td><td id=b>two</td></tr>\
             <tr id=r><td id=c>three</td></tr> \
             <tr><td id=d>four</td></tr></table>";
        let (doc, root, _) = layout(html, "", 900.0);
        // Left standing, the cell fills both of the rows it was written across.
        assert_eq!(
            by_id(&root, &doc, "a").rect.bottom(),
            by_id(&root, &doc, "c").rect.bottom(),
            "a cell of two rows fills the row under its own"
        );
        let (doc2, root2, _) = layout(html, "#r{visibility:collapse}", 900.0);
        assert!(
            find(&root2, node_of(&doc2, "c")).is_none(),
            "the row it reached through generates no box at all"
        );
        let (cell, row, under) = (
            by_id(&root2, &doc2, "a").rect,
            by_id(&root2, &doc2, "b").rect,
            by_id(&root2, &doc2, "d").rect,
        );
        assert_eq!(
            cell.bottom(),
            row.bottom(),
            "the cell is cut to the row of its own, the hidden one lending it nothing: {cell:?} {row:?}"
        );
        assert_eq!(
            cell.bottom(),
            under.y,
            "and the row under the hidden one takes the room the hidden one gave back: {cell:?} {under:?}"
        );
    }

    /// What a reaching cell is short of its rows is shared out among them (§17.5.2.1) — among the
    /// rows that will be stacked, that is. A collapsed row takes no share, the room it would be
    /// grown into being room nobody sees, and the cell's box stops with the last row left standing
    /// on.
    #[test]
    fn a_tall_cell_shares_its_height_with_the_rows_left_of_its_run() {
        let html = "<table id=t><tr><td id=a rowspan=3>words enough that this cell wants several lines to be laid out in</td></tr> \
             <tr id=r><td id=b>one</td></tr> \
             <tr><td id=c>two</td></tr></table>";
        let (doc, root, _) = layout(html, "", 900.0);
        assert!(
            find(&root, node_of(&doc, "b")).is_some(),
            "the row in the middle of the cell's run is there for the cell to reach into"
        );
        let (doc2, root2, _) = layout(html, "#r{visibility:collapse}td{width:60px}", 900.0);
        assert!(
            find(&root2, node_of(&doc2, "b")).is_none(),
            "and it is gone, box and all, once it is collapsed"
        );
        let (cell, last, table) = (
            by_id(&root2, &doc2, "a").rect,
            by_id(&root2, &doc2, "c").rect,
            by_id(&root2, &doc2, "t").rect,
        );
        assert!(
            cell.h > last.h,
            "the cell outgrows the row it stands at the top of: {cell:?} over {last:?}"
        );
        assert!(
            (cell.bottom() - last.bottom()).abs() < 0.01,
            "and stops with the last row stacked under it rather than past it: {cell:?} over {last:?}"
        );
        assert!(
            (table.bottom() - cell.bottom()).abs() < 0.01,
            "the table closing with the cell, the hidden row having left no room under it: {table:?}"
        );
    }

    /// The row group stands in the section's list beside the row, and a `<tbody>` is no more than
    /// the rows it holds: hide every one of them and the group's box goes with them, leaving the
    /// head the whole of the table — with the hidden body's wider words still what its column is
    /// measured in.
    #[test]
    fn a_collapsed_row_group_goes_with_its_rows() {
        let html = "<table id=t><thead><tr><td id=a>head</td></tr></thead>\
             <tbody id=b><tr><td id=c>a word much wider than head</td></tr>\
             <tr><td id=d>more</td></tr></tbody></table>";
        let (doc, root, _) = layout(html, "#b{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(html, "", 900.0);
        assert!(
            find(&root, node_of(&doc, "b")).is_none(),
            "the group is gone along with its rows"
        );
        assert!(find(&root, node_of(&doc, "d")).is_none());
        let a = by_id(&root, &doc, "a").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert!(
            (t.h - a.h).abs() < 0.01,
            "the head is all the table has left: {t:?} {a:?}"
        );
        assert_eq!(
            a.w,
            by_id(&root2, &doc2, "a").rect.w,
            "and the hidden body still owns the column"
        );
    }

    /// "row, row group, column, and column group elements": a cell is notable for being absent from
    /// the list, so the value written on one asks nothing of the table. It is the `hidden` the
    /// painter already obeys, and the row keeps the room it had.
    #[test]
    fn a_collapsed_cell_is_only_a_hidden_one() {
        let html = "<table id=t><tr><td id=a>one</td></tr><tr><td id=b>two</td></tr></table>";
        let (doc, root, _) = layout(html, "#a{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(html, "", 900.0);
        assert!(
            find(&root, node_of(&doc, "a")).is_some(),
            "the cell is still laid out"
        );
        assert_eq!(
            by_id(&root, &doc, "b").rect.y,
            by_id(&root2, &doc2, "b").rect.y,
            "and its row is as tall as it ever was"
        );
    }

    /// And on an element §17.5.5 has no part for, the value costs a box no room whatever: the row's
    /// privilege stops at the edge of the table model.
    #[test]
    fn collapsed_is_only_hidden_outside_a_table() {
        let (doc, root, _) = layout(
            "<div id=a>x</div><div id=b>below it</div>",
            "#a{visibility:collapse;height:30px}",
            900.0,
        );
        let a = by_id(&root, &doc, "a").rect;
        assert_eq!(a.h, 30.0, "the box keeps the height it was told");
        assert_eq!(
            by_id(&root, &doc, "b").rect.y,
            a.bottom(),
            "and the box under it is exactly where it was"
        );
    }

    /// The seams a row group is parted from the rest of the table with are rooms of the same lease:
    /// the group goes, and its part of every gap goes with it. The head and the foot keep the one
    /// seam §17.6.1 parts cells with, rather than the two a group standing between them would have
    /// had to part.
    #[test]
    fn a_collapsed_group_goes_out_of_the_seams_as_well_as_the_rows() {
        let html = "<table id=t><thead><tr><td id=h>head</td></tr></thead>\
             <tbody id=b><tr><td>a word much wider than either</td></tr></tbody>\
             <tfoot><tr><td id=f>foot</td></tr></tfoot></table>";
        let (doc, root, _) = layout(html, "#t{border-spacing:6px}#b{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(
            "<table id=t><thead><tr><td id=h>head</td></tr></thead>\
             <tfoot><tr><td id=f>foot</td></tr></tfoot></table>",
            "#t{border-spacing:6px}",
            900.0,
        );
        let h = by_id(&root, &doc, "h").rect;
        let f = by_id(&root, &doc, "f").rect;
        assert!(
            (f.y - h.bottom() - 6.0).abs() < 0.01,
            "one seam between the parts that are, and not the two the part that is not had: {h:?} {f:?}"
        );
        assert_eq!(
            by_id(&root, &doc, "t").rect.h,
            by_id(&root2, &doc2, "t").rect.h,
            "and the table is the height of one the group was never written in"
        );
        assert!(
            by_id(&root, &doc, "h").rect.w > by_id(&root2, &doc2, "h").rect.w,
            "while the gone group's wider word is still what the column was measured in: {:?}",
            by_id(&root, &doc, "h").rect
        );
    }

    /// The value inherits, which is why it is the row that is asked rather than the group the page
    /// wrote it on: a `<tbody>` collapsed by the page asks every row of itself, and a row that
    /// answers `visible` back is laid down with the rest. A group is only gone when every row of it
    /// has gone.
    #[test]
    fn a_row_that_asks_to_be_seen_is_seen_inside_a_collapsed_group() {
        let html = "<table id=t><tbody id=b><tr><td id=a>one</td></tr>\
             <tr id=r><td id=c>two</td></tr><tr><td id=d>three</td></tr></tbody></table>";
        let (doc, root, _) = layout(html, "#b{visibility:collapse}#r{visibility:visible}", 900.0);
        assert!(
            find(&root, node_of(&doc, "b")).is_some(),
            "the group stands while a row of it stands"
        );
        assert!(
            find(&root, node_of(&doc, "a")).is_none() && find(&root, node_of(&doc, "d")).is_none(),
            "the rows that only inherited the value are off the page"
        );
        let c = by_id(&root, &doc, "c").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert!(
            (t.h - c.h).abs() < 0.01,
            "and the one row left to it is the whole of the table: {t:?} {c:?}"
        );
    }

    /// The parts of a table are not laid down in the order the page wrote them — the head rides to
    /// the top and the foot to the bottom — and each part reads its rows out of the grid at the
    /// offset the parts before it left. A part §17.5.5 has hidden is walked past on the way, so
    /// this checks the walk is the right distance: what is left stands exactly where it would have
    /// stood had the part never been written, whichever end of the table the author put it at.
    #[test]
    fn a_collapsed_part_written_out_of_order_leaves_no_row_behind() {
        let twin = "<table id=t><tbody><tr><td id=a>one</td></tr>\
             <tr><td id=b>two</td></tr></tbody></table>";
        let (doct, roott, _) = layout(twin, "#t{border-spacing:6px}", 900.0);

        // The foot written above the body, and collapsed: it would have ridden to the bottom.
        let (doc, root, _) = layout(
            "<table id=t><tfoot id=f><tr><td id=x>foot</td></tr></tfoot>\
             <tbody><tr><td id=a>one</td></tr><tr><td id=b>two</td></tr></tbody></table>",
            "#t{border-spacing:6px}#f{visibility:collapse}",
            900.0,
        );
        assert!(
            find(&root, node_of(&doc, "x")).is_none(),
            "the gone foot's cell is not down the page at all"
        );
        for id in ["a", "b"] {
            assert_eq!(
                by_id(&root, &doc, id).rect.y,
                by_id(&roott, &doct, id).rect.y,
                "the body stands where it stands with no foot written: {id}"
            );
        }
        assert_eq!(
            by_id(&root, &doc, "t").rect.h,
            by_id(&roott, &doct, "t").rect.h,
            "and the table is no taller for a part it has lost"
        );

        // The head written below the body, and collapsed: it rides to the top and vanishes from
        // there, and the rows it would have preceded keep the places the grid gave them.
        let (doc2, root2, _) = layout(
            "<table id=t><tbody><tr><td id=a>one</td></tr>\
             <tr><td id=b>two</td></tr></tbody>\
             <thead id=h><tr><td id=y>head</td></tr></thead></table>",
            "#t{border-spacing:6px}#h{visibility:collapse}",
            900.0,
        );
        assert!(
            find(&root2, node_of(&doc2, "y")).is_none(),
            "the gone head's cell is not down the page either"
        );
        for id in ["a", "b"] {
            assert_eq!(
                by_id(&root2, &doc2, id).rect.y,
                by_id(&roott, &doct, id).rect.y,
                "the body does not shift for a head that arrived before it and left: {id}"
            );
        }
        assert_eq!(
            by_id(&root2, &doc2, "t").rect.h,
            by_id(&roott, &doct, "t").rect.h,
            "and the table is of the rows that are, and not of the rows it was written with"
        );
    }

    /// A table on `table-layout: fixed` settles its columns before it reads a word of its body, so
    /// a hidden row had none of them to shape — and it has none of the rows to shape either: what
    /// is left comes up into its place as it does in a table measured the other way round.
    #[test]
    fn a_hidden_row_is_left_out_of_a_fixed_table_too() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr>\
             <tr id=r><td id=c>gone</td><td id=d>gone</td></tr>\
             <tr><td id=e>three</td><td id=f>four</td></tr></table>",
            "#t{table-layout:fixed;width:200px}#r{visibility:collapse}",
            900.0,
        );
        let (doc2, root2, _) = layout(
            "<table id=t><tr><td id=a>one</td><td id=b>two</td></tr>\
             <tr><td id=e>three</td><td id=f>four</td></tr></table>",
            "#t{table-layout:fixed;width:200px}",
            900.0,
        );
        for id in ["a", "b", "e", "f"] {
            assert_eq!(
                by_id(&root, &doc, id).rect,
                by_id(&root2, &doc2, id).rect,
                "every cell left stands in the column and row it stands in with no hidden row: {id}"
            );
        }
        assert!(
            find(&root, node_of(&doc, "c")).is_none() && find(&root, node_of(&doc, "d")).is_none(),
            "and the hidden row's cells are in neither table"
        );
    }
    // --- §17.5.5: the column half ------------------------------------------------
    //
    // The section gives a collapsed column the same bargain it gives a collapsed row: the whole of
    // it goes off the display and the room it took is handed back, while "the suppression of the
    // row or column ... does not otherwise affect the layout of the table" so that nobody has to
    // re-measure the columns on the strength of it. The columns therefore keep the widths they were
    // measured with and give up only their own — which is what these tests are about, and what
    // [`collapse_columns`](TableGrid::collapse_columns) is the last word on.

    /// "This value causes the entire ... column to be removed from the display, and the space
    /// normally taken up by the ... column to be made available for other content": the cell that
    /// stood in the column is off the page along with it, the table is narrower by exactly that
    /// column, and the room goes to whatever stands beside the table rather than to the columns
    /// that stayed.
    ///
    /// A collapsed column is not a column told to be narrow, which is the other half of the test.
    /// §17.5.2.2 makes a told width a floor under the column rather than a pair of scissors over it,
    /// so `width: 0` on a `<col>` leaves the column as wide as its words and takes no room back at
    /// all; `visibility: collapse` is what asks for the room.
    #[test]
    fn a_collapsed_column_gives_its_width_back() {
        let html = "<table id=t><colgroup><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>";
        let (doc, root, _) = layout(html, "", 900.0);
        let (docc, rootc, _) = layout(html, "#c{visibility:collapse}", 900.0);
        let (docw, rootw, _) = layout(html, "#c{width:0px}", 900.0);
        assert!(
            find(&rootc, node_of(&docc, "a")).is_none(),
            "the column is off the page, and so is the cell standing in it"
        );
        let wide = by_id(&root, &doc, "t").rect;
        let t = by_id(&rootc, &docc, "t").rect;
        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&rootc, &docc, "b").rect;
        assert!(
            (t.w - (wide.w - a.w)).abs() < 0.01,
            "the table is narrower by exactly the column it gave up: {t:?} from {wide:?} less {a:?}"
        );
        assert_eq!(
            b.x, t.x,
            "the cell that stayed rides up against the table's edge, the column being no part of it"
        );
        assert_eq!(
            b.w,
            by_id(&root, &doc, "b").rect.w,
            "and the column it stands in is no wider for the room that came back"
        );
        assert_eq!(
            by_id(&rootw, &docw, "a").rect,
            by_id(&root, &doc, "a").rect,
            "a column told to be nothing is still a column its words fill: a width is a floor"
        );
        assert_eq!(
            by_id(&rootw, &docw, "t").rect.w,
            wide.w,
            "and gives nothing of the table's width back"
        );
    }

    /// The half a simple hiding gets wrong, and the reason §17.5.5 spends its second half on it: the
    /// columns are measured as though nothing had been taken out of them, the value existing so that
    /// columns may go "without forcing a re-layout of the table in order to account for the potential
    /// change in column constraints". The widest words in this table are in a cell that reaches out
    /// of the column being collapsed and into the one left standing — and that column keeps the
    /// width those words asked it for, at the table's own width and at the spanning cell's.
    #[test]
    fn a_collapsed_column_leaves_the_columns_its_words_claimed() {
        let html = "<table id=t><colgroup><col id=c><col></colgroup>\
             <tr><td id=a colspan=2>a word much wider than the rest</td></tr>\
             <tr><td id=b>one</td><td id=d>two</td></tr></table>";
        let (doc, root, _) = layout(html, "", 900.0);
        let (docc, rootc, _) = layout(html, "#c{visibility:collapse}", 900.0);
        assert!(
            find(&rootc, node_of(&docc, "b")).is_none(),
            "the cell written in the collapsed column is off the page"
        );
        assert_eq!(
            by_id(&rootc, &docc, "d").rect.w,
            by_id(&root, &doc, "d").rect.w,
            "the column left standing keeps the width the gone cell's words asked it for"
        );
        let a = by_id(&rootc, &docc, "a").rect;
        let d = by_id(&rootc, &docc, "d").rect;
        assert_eq!(
            a.w, d.w,
            "the cell of two columns is cut to the one that is laid down, §17.5.5's clipping: \
             {a:?} {d:?}"
        );
        assert_eq!(
            by_id(&rootc, &docc, "t").rect.w,
            d.w,
            "and the table is that one column wide, no less"
        );
    }

    /// The room handed back is the column's own and its gap's: §17.6.1's gap is what parts a
    /// table's *cells*, and a column that is never laid down has none to part. Such a table comes
    /// out as wide as one the column was never written in at all.
    #[test]
    fn a_collapsed_column_costs_its_border_spacing_too() {
        let html = "<table id=t><colgroup><col><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td><td id=d>three</td></tr></table>";
        let (doc, root, _) = layout(html, "#t{border-spacing:6px}#c{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(
            "<table id=t><colgroup><col><col></colgroup>\
             <tr><td id=a>one</td><td id=d>three</td></tr></table>",
            "#t{border-spacing:6px}",
            900.0,
        );
        assert!(
            find(&root, node_of(&doc, "b")).is_none(),
            "the middle column's cell is off the page"
        );
        assert_eq!(
            by_id(&root, &doc, "d").rect.x,
            by_id(&root2, &doc2, "d").rect.x,
            "the column after it takes the place the pair of them had"
        );
        assert_eq!(
            by_id(&root, &doc, "t").rect.w,
            by_id(&root2, &doc2, "t").rect.w,
            "and the table pays no gap at its ends for the column that is not there"
        );
    }

    /// "Contents of spanned rows and columns that intersect the collapsed column or row are
    /// clipped", across the table: a cell written over three columns whose middle one has been
    /// collapsed reaches the two that are laid down and the one gap between them. It is not the gap
    /// it was written over that it misses out on, but the two that belonged to the column gone — and
    /// its words are broken at that width, the measuring pass and the placing pass having been told
    /// the same figure.
    #[test]
    fn a_collapsed_column_stops_a_cell_reaching_across_with_it() {
        let html = "<table id=t><colgroup><col><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td><td id=d>three</td></tr>\
             <tr><td id=e colspan=3>four</td></tr></table>";
        let (doc, root, _) = layout(html, "#t{border-spacing:6px}#c{visibility:collapse}", 900.0);
        let a = by_id(&root, &doc, "a").rect;
        let d = by_id(&root, &doc, "d").rect;
        let e = by_id(&root, &doc, "e").rect;
        assert_eq!(
            e.x, a.x,
            "the cell of three columns starts where the first of them still is"
        );
        assert!(
            (e.w - (a.w + d.w + 6.0)).abs() < 0.01,
            "it reaches the two columns and the one gap between them, and no gap for the column \
             that is gone: {e:?} {a:?} {d:?}"
        );
    }

    /// A table told how wide to be keeps the width it was promised, and what divides it is the
    /// columns still laid down — a collapsed column asks for no part of what a wider table has to
    /// spare, the same refusal §17.5.2.2 writes of a column the page told how wide to be. This is
    /// the one place the room a column gives up does not leave the table: the width was promised,
    /// and only the table's own columns are there to hold it.
    #[test]
    fn a_collapsed_column_gives_up_its_share_of_a_wider_table() {
        let html = "<table id=t><colgroup><col id=c><col></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>";
        let (doc, root, _) = layout(html, "#t{width:300px}#c{visibility:collapse}", 900.0);
        let (doc2, root2, _) = layout(html, "#t{width:300px}", 900.0);
        assert!(
            find(&root, node_of(&doc, "a")).is_none(),
            "the column is gone whatever the table was told to be"
        );
        let t = by_id(&root, &doc, "t").rect;
        let b = by_id(&root, &doc, "b").rect;
        assert_eq!(t.w, 300.0, "the width the page promised stands");
        assert!(
            (b.w - t.w).abs() < 0.01,
            "and the one column left standing divides the whole of it, the gone column none: {b:?} {t:?}"
        );
        assert!(
            (by_id(&root2, &doc2, "b").rect.w - t.w / 2.0).abs() < 1.0,
            "the same table with nothing collapsed parts the width between its two columns"
        );
    }

    /// The one place a collapsed column's width is still asked for: a cell that *begins* in it, the
    /// run of columns it is handed starting at the column's edge. That run is the standing columns
    /// and the gaps between them, and it stays that way when the table has been stretched wider than
    /// its columns asked — the room a wider table has to spare being the standing columns' and no
    /// part of it the gone column's. Were its share still in the run, this cell would reach past the
    /// edge of the table it was written in.
    #[test]
    fn a_cell_beginning_in_a_collapsed_column_stays_within_the_table() {
        let html = "<table id=t><colgroup><col id=c><col><col></colgroup>\
             <tr><td id=a colspan=3>one</td></tr>\
             <tr><td id=b>two</td><td id=d>three</td><td id=e>four</td></tr></table>";
        let (doc, root, _) = layout(html, "#t{width:300px}#c{visibility:collapse}", 900.0);
        assert!(
            find(&root, node_of(&doc, "b")).is_none(),
            "the cell written in the collapsed column is off the page"
        );
        let t = by_id(&root, &doc, "t").rect;
        let a = by_id(&root, &doc, "a").rect;
        assert!(
            (a.x - t.x).abs() < 0.01,
            "the cell of three columns starts at the edge the gone column stood at: {a:?} {t:?}"
        );
        assert!(
            (a.w - t.w).abs() < 0.01,
            "and reaches exactly the two columns left, the table's spare room included in them: \
             {a:?} {t:?}"
        );
        let d = by_id(&root, &doc, "d").rect;
        let e = by_id(&root, &doc, "e").rect;
        assert!(
            (d.x - t.x).abs() < 0.01 && (e.x - d.right()).abs() < 0.01,
            "the two columns that are down divide the table between them: {d:?} {e:?}"
        );
    }

    /// A `<colgroup>` with no `<col>` in it stands for the columns of its own `span` and speaks for
    /// every one of them: hiding the group hides them all, and a table whose every column is gone
    /// has no cells left to part — no width, and none of the gap §17.6.1 leaves at its ends either.
    ///
    /// The parts of a table that are not columns do not go with them. A caption stretches over every
    /// column there is, and the width it needs is a floor under the table on its own (§17.5.2.2), so
    /// the table with nothing left to lay down is still as wide as its caption.
    #[test]
    fn a_collapsed_colgroup_collapses_the_columns_of_its_span() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup id=g span=2></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#t{border-spacing:6px}#g{visibility:collapse}",
            900.0,
        );
        assert!(
            find(&root, node_of(&doc, "a")).is_none() && find(&root, node_of(&doc, "b")).is_none(),
            "both columns of the group are off the page"
        );
        assert_eq!(
            by_id(&root, &doc, "t").rect.w,
            0.0,
            "and the table has no column left to find room for, gap included"
        );
        let (doc, root, _) = layout(
            "<table id=t><caption id=cp>a caption wider than anything else here</caption>\
             <colgroup id=g span=2></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#g{visibility:collapse}",
            900.0,
        );
        let cp = by_id(&root, &doc, "cp").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert!(
            find(&root, node_of(&doc, "a")).is_none(),
            "the columns are gone with the group above them"
        );
        assert_eq!(
            t.w, cp.w,
            "while the caption, which spans the columns whatever they are, keeps its width: \
             {t:?} {cp:?}"
        );
    }

    /// `visibility` is inherited, so a collapsed `<colgroup>` collapses the `<col>` elements under
    /// it as surely as the columns of a `span`. It does not silence them: a column that asks to be
    /// seen is seen, which is the same way out a row written `visible` inside a collapsed group has
    /// ([`part_is_collapsed`](Flow::part_is_collapsed)).
    #[test]
    fn a_column_that_asks_to_be_seen_is_seen_inside_a_collapsed_group() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup id=g><col id=c><col id=v></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#g{visibility:collapse}#v{visibility:visible}",
            900.0,
        );
        assert!(
            find(&root, node_of(&doc, "a")).is_none(),
            "the column that inherited the collapse is gone"
        );
        let b = by_id(&root, &doc, "b").rect;
        let t = by_id(&root, &doc, "t").rect;
        assert_eq!(
            b.x, t.x,
            "and the one that refused it stands at the table's edge"
        );
        assert_eq!(t.w, b.w, "with the table no wider than the column left");
    }

    /// `<col span=3>` is three columns and one element, so it is three columns the element takes
    /// out — the same reach §HTML4.9.12.1 gives the width written on it, every column it stands for
    /// being as wide as the element says, and none of them a share.
    #[test]
    fn a_collapsed_col_reaches_every_column_it_stands_for() {
        let (doc, root, _) = layout(
            "<table id=t><colgroup><col id=c span=2></colgroup>\
             <tr><td id=a>one</td><td id=b>two</td></tr></table>",
            "#c{visibility:collapse}",
            900.0,
        );
        assert!(
            find(&root, node_of(&doc, "a")).is_none() && find(&root, node_of(&doc, "b")).is_none(),
            "the `<col>` stands for both columns and takes both of them out"
        );
        assert_eq!(
            by_id(&root, &doc, "t").rect.w,
            0.0,
            "and leaves nothing of the table behind"
        );
    }

    // --- §17.5.3: the height a table or a row is told ------------------------------------------
    //
    // The section gives three answers and withdraws a fourth. A row's height "is the maximum of the
    // row's computed 'height', the computed 'height' of each cell in the row, and the minimum height
    // (MIN) required by the cells", so a row's own height is a floor under it and nothing more —
    // [`row_floor`](Flow::row_floor) hands it to the pass that measures the cells. A table's height
    // is "treated as a minimum height" and the section stops there: "CSS 2.2 does not define how
    // extra space is distributed when the 'height' property causes the table to be taller than it
    // otherwise would be." That is an invitation rather than a gap, and this engine takes it up by
    // handing an equal share to every row it will lay down — the same split §17.5.2.1 makes when a
    // cell reaching over a run of rows finds the run short of it. A cell's own height already had
    // its answer in the pass that stretches cells to the row. And a row group's has none at all:
    // "CSS 2.2 does not define the meaning of 'height' on row groups", so a `<tbody>` told how tall
    // to be is left to the rows it holds — which the last test here holds open as a decision rather
    // than an oversight.

    /// A row told how tall to be reaches it, the cells of it are stretched into it, and the rows
    /// under it move down to make room rather than being squeezed by it.
    #[test]
    fn a_row_told_its_height_reaches_it_and_its_cells_are_stretched_to_it() {
        let html =
            "<table id=t><tr id=r><td id=a>one</td></tr><tr id=u><td id=b>two</td></tr></table>";
        let (doc, root, _) = layout(html, "#r{height:100px}", 900.0);
        let (doct, roott, _) = layout(html, "", 900.0);
        let (row, under, cell, table) = (
            by_id(&root, &doc, "r").rect,
            by_id(&root, &doc, "u").rect,
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "t").rect,
        );
        assert_eq!(
            row.h, 102.0,
            "the row's height is a content height, as a cell's is, and the padding of the tallest \
             cell in it rides on top of it: {row:?}"
        );
        assert_eq!(
            cell.h, row.h,
            "the cell is stretched into the room its row was told to take: {cell:?} in {row:?}"
        );
        assert_eq!(
            under.y,
            row.bottom(),
            "the row under it starts where the told row leaves off: {row:?} {under:?}"
        );
        assert!(
            (under.h - by_id(&roott, &doct, "u").rect.h).abs() < 0.01,
            "and is no taller for its neighbour having been told: {under:?}"
        );
        assert_eq!(
            table.h,
            row.h + under.h,
            "the table being the rows it has, told and untold alike: {table:?}"
        );
    }

    /// The other two of §17.5.3's three figures: a height the page wrote on a row is a floor under
    /// the row, never a ceiling over the words inside it.
    #[test]
    fn a_row_that_wants_more_than_it_was_told_keeps_what_its_words_ask_for() {
        let html = "<table id=t><tr id=r><td id=a>one</td></tr></table>";
        let (doc, root, _) = layout(html, "#r{height:5px}#a{font-size:40px}", 900.0);
        let (doct, roott, _) = layout(html, "#a{font-size:40px}", 900.0);
        assert_eq!(
            by_id(&root, &doc, "r").rect,
            by_id(&roott, &doct, "r").rect,
            "a row told to be five tall and asked to hold a forty-point word is forty points tall"
        );
        assert_eq!(
            by_id(&root, &doc, "t").rect,
            by_id(&roott, &doct, "t").rect,
            "and the table it stands in never heard the difference"
        );
    }
    /// The table half, and the half the section leaves to the user agent: the height is a minimum,
    /// and what it leaves over is shared out. Three rows of one short word each in a table told to
    /// be two hundred tall, which being three identical rows come out at exactly a third apiece —
    /// the equal share the engine already pays a cell reaching down over a run of rows.
    #[test]
    fn a_taller_table_spreads_what_is_left_over_over_the_rows_it_holds() {
        let html = "<table id=t><tr><td id=a>one</td></tr><tr><td id=b>two</td></tr><tr><td id=c>three</td></tr></table>";
        let (doc, root, _) = layout(html, "table{height:200px}", 900.0);
        let (doct, roott, _) = layout(html, "", 900.0);
        let ids = ["a", "b", "c"];
        let rows: Vec<Rect> = ids.iter().map(|id| by_id(&root, &doc, id).rect).collect();
        let table = by_id(&root, &doc, "t").rect;
        assert_eq!(
            table.h, 200.0,
            "the table reaching the height it was told: {table:?}"
        );
        for (i, row) in rows.iter().enumerate() {
            assert!(
                (row.h - 200.0 / 3.0).abs() < 0.01,
                "and every row taking an equal third of it: {i}: {row:?}"
            );
            assert!(
                row.h > by_id(&roott, &doct, ids[i]).rect.h,
                "which is more than its own short word asked for: {i}: {row:?}"
            );
        }
        assert_eq!(
            (rows[1].y, rows[2].y),
            (rows[0].bottom(), rows[1].bottom()),
            "the rows still standing end to end, the room having gone into them and not between them"
        );
        assert!(
            (rows[2].bottom() - table.bottom()).abs() < 0.01,
            "and the last of them closing the table rather than leaving the room under it: {rows:?}"
        );
    }

    /// The minimum is a minimum: a table told to be shorter than its rows does not take a cut out
    /// of them, which is the bargain §17.5.2.2 already strikes with a column told too narrow.
    #[test]
    fn a_table_told_less_than_its_rows_ask_for_asks_for_nothing_back() {
        let html = "<table id=t><tr><td id=a>one</td></tr><tr><td id=b>two</td></tr></table>";
        let (doc, root, _) = layout(html, "table{height:10px}", 900.0);
        let (doct, roott, _) = layout(html, "", 900.0);
        for id in ["t", "a", "b"] {
            assert_eq!(
                by_id(&root, &doc, id).rect,
                by_id(&roott, &doct, id).rect,
                "a table told to be ten tall is the table its words asked for: {id}"
            );
        }
    }

    /// Where §17.5.5 and §17.5.3 meet. The room a collapsed row gives back is room the table has,
    /// and a table told how tall to be hands its leftover to the rows it lays down — so the rows
    /// left standing divide the whole of a told height between them, the gone row having nothing to
    /// receive a share and no box for a share to sit in.
    #[test]
    fn a_collapsed_row_takes_no_share_of_a_table_taller_than_its_rows() {
        let html = "<table id=t><tr><td id=a>one</td></tr><tr id=r><td id=b>two</td></tr><tr><td id=c>three</td></tr></table>";
        let (doc, root, _) = layout(html, "table{height:200px}#r{visibility:collapse}", 900.0);
        assert!(
            find(&root, node_of(&doc, "b")).is_none(),
            "the collapsed row generating no box to share anything out to"
        );
        let (first, last, table) = (
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "c").rect,
            by_id(&root, &doc, "t").rect,
        );
        assert_eq!(
            table.h, 200.0,
            "the table reaching its told height: {table:?}"
        );
        for (id, row) in [("a", first), ("c", last)] {
            assert!(
                (row.h - 100.0).abs() < 0.01,
                "the height cut up between the two rows that will be down rather than the three \
                 that were written: {id}: {row:?}"
            );
        }
        assert_eq!(
            last.y,
            first.bottom(),
            "and the room the gone row left taken out of the way, not left between: {first:?} {last:?}"
        );
    }

    /// A cell reaching down is as tall as the run of rows it was written across (§17.5.2.1), and
    /// those rows have just been grown by the table. The cell grows with them, the run being
    /// reckoned over the rows as the tally left them rather than as the cells first asked for them.
    #[test]
    fn a_reaching_cell_is_grown_with_the_rows_a_taller_table_has_made_them() {
        let html = "<table id=t><tr><td id=a rowspan=2>one</td><td id=b>two</td></tr><tr><td id=c>three</td></tr></table>";
        let (doc, root, _) = layout(html, "table{height:200px}", 900.0);
        let (cell, under, table) = (
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "c").rect,
            by_id(&root, &doc, "t").rect,
        );
        assert_eq!(
            table.h, 200.0,
            "the table reaching its told height: {table:?}"
        );
        assert!(
            (under.h - 100.0).abs() < 0.01,
            "the row the cell reaches into taking half of it: {under:?}"
        );
        assert!(
            (cell.h - 200.0).abs() < 0.01,
            "and the cell reaching through it reaching the bottom of the table those rows fill: \
             {cell:?} over {under:?}"
        );
    }

    /// What the rows share out is what the table has left once everything that is not a row has
    /// taken its own room: a caption is as tall as its words here as anywhere, and the rows divide
    /// what it leaves rather than the whole of the told height.
    #[test]
    fn a_caption_takes_its_room_before_the_rows_share_the_rest() {
        let html = "<table id=t><caption id=k>a caption</caption><tr><td id=a>one</td></tr><tr><td id=b>two</td></tr></table>";
        let (doc, root, _) = layout(html, "table{height:200px}", 900.0);
        let (doct, roott, _) = layout(html, "", 900.0);
        let (cap, first, last, table) = (
            by_id(&root, &doc, "k").rect,
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "b").rect,
            by_id(&root, &doc, "t").rect,
        );
        assert_eq!(
            cap,
            by_id(&roott, &doct, "k").rect,
            "the caption as tall as its words, the table being told or not"
        );
        assert_eq!(
            table.h, 200.0,
            "the table reaching its told height: {table:?}"
        );
        assert!(
            (first.h - last.h).abs() < 0.01,
            "the two rows sharing what is left equally: {first:?} {last:?}"
        );
        assert!(
            (first.h + last.h - (200.0 - cap.h)).abs() < 0.01,
            "that being what the caption left them and no more: {first:?} {cap:?}"
        );
        assert!(
            (first.y - by_id(&roott, &doct, "a").rect.y).abs() < 0.01,
            "the room gone into the rows rather than standing between them and the caption: {first:?}"
        );
    }

    /// §17.5.2.1's other algorithm gets the same height: a fixed table settles its columns before
    /// it reads a word of its body and grows its rows afterwards, the stacking being code the two
    /// algorithms share.
    #[test]
    fn a_fixed_table_told_its_height_grows_its_rows_too() {
        let html = "<table id=t><tr><td id=a>one</td></tr><tr><td id=b>two</td></tr></table>";
        let (doc, root, _) = layout(
            html,
            "#t{table-layout:fixed;width:200px;height:200px}",
            900.0,
        );
        let (first, last, table) = (
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "b").rect,
            by_id(&root, &doc, "t").rect,
        );
        assert_eq!(table.w, 200.0, "the width the page told it: {table:?}");
        assert_eq!(table.h, 200.0, "and the height the page told it: {table:?}");
        for (id, row) in [("a", first), ("b", last)] {
            assert!(
                (row.h - 100.0).abs() < 0.01,
                "shared out over the rows the same way: {id}: {row:?}"
            );
            assert_eq!(
                row.w, 200.0,
                "the columns as the first row told them: {id}: {row:?}"
            );
        }
    }

    /// "CSS 2.2 does not define the meaning of 'height' on row groups", so a `<tbody>` told how
    /// tall to be is asked nothing of its rows: the table comes out the table its cells asked for,
    /// height written on its group or not. Held here so that the answer is a decision the engine
    /// knows it made rather than a rule it never read.
    #[test]
    fn a_row_group_told_a_height_leaves_its_rows_to_their_own() {
        let html = "<table id=t><tbody id=g><tr><td id=a>one</td></tr><tr><td id=b>two</td></tr></tbody></table>";
        let (doc, root, _) = layout(html, "#g{height:200px}", 900.0);
        let (doct, roott, _) = layout(html, "", 900.0);
        for id in ["t", "g", "a", "b"] {
            assert_eq!(
                by_id(&root, &doc, id).rect,
                by_id(&roott, &doct, id).rect,
                "a height on a row group is left where §17.5.3 leaves it: {id}"
            );
        }
    }

    /// §17.5.2.1 settles a fixed table's columns from the column layer and its first row before it
    /// reads the rows under it, and the layer is one the collapse pass runs over whichever
    /// algorithm built it: a hidden column leaves a fixed table by the same door as any other, and
    /// without its width having to be asked for again. The `<col>` layer speaks before the first
    /// row in a fixed table, so these columns are the sixty the page told them, and the two that
    /// stay divide the table and the gone column's share of it between them.
    #[test]
    fn a_hidden_column_is_left_out_of_a_fixed_table_too() {
        let (doc, root, _) = layout(
            "<table id=t><col id=k><col id=m><col id=n><tr><td id=a>gone</td><td id=b>one</td><td id=c>two</td></tr></table>",
            "#t{table-layout:fixed;width:260px}col{width:60px}#k{visibility:collapse}",
            900.0,
        );
        let (doct, roott, _) = layout(
            "<table id=t><col id=m><col id=n><tr><td id=b>one</td><td id=c>two</td></tr></table>",
            "#t{table-layout:fixed;width:260px}col{width:60px}",
            900.0,
        );
        assert!(
            find(&root, node_of(&doc, "a")).is_none(),
            "the cell standing in the hidden column is off the page along with it"
        );
        for id in ["b", "c"] {
            assert_eq!(
                by_id(&root, &doc, id).rect,
                by_id(&roott, &doct, id).rect,
                "every cell left stands in the column it stands in with no hidden column: {id}"
            );
        }
        assert_eq!(
            by_id(&root, &doc, "t").rect.w,
            by_id(&roott, &doct, "t").rect.w,
            "the table none the wider or narrower for the column it gave up"
        );
    }
    /// The floor and a reaching cell together, which is the half of `tally_rows` that the rows of
    /// an ordinary told table never walk: with a `rowspan` in the table every row is measured before
    /// any is placed, and it is there that a told height has to be folded in — ahead of the reaching
    /// cell working out what its run of rows is short of, so that the room the row was promised is
    /// room the cell finds already laid rather than a shortage to be made up a second time.
    #[test]
    fn a_reaching_cell_counts_the_height_a_row_was_told() {
        let html = "<table id=t><tr id=r><td id=a rowspan=2>one</td><td id=b>two</td></tr><tr><td id=c>three</td></tr></table>";
        let (doc, root, _) = layout(html, "#r{height:200px}", 900.0);
        let (row, under, cell, table) = (
            by_id(&root, &doc, "r").rect,
            by_id(&root, &doc, "c").rect,
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "t").rect,
        );
        assert!(
            (row.h - 202.0).abs() < 0.01,
            "the row reaching the height it was told, its cell's padding riding on top: {row:?}"
        );
        assert!(
            (under.h - 21.2).abs() < 0.01,
            "the row under it left as its own words ask: {under:?}"
        );
        assert!(
            (cell.h - (row.h + under.h)).abs() < 0.01,
            "and the reaching cell as tall as the run of rows it was written across, the told one \
             included: {cell:?} over {row:?} {under:?}"
        );
        assert!(
            (table.h - (row.h + under.h)).abs() < 0.01,
            "the table reaching with it: {table:?}"
        );
    }
    /// The note the row work left — "ink clipping for words that overflow a spanning cell whose box
    /// was shortened" — measured rather than written. Nothing clips them and nothing asks to: the
    /// grid measures a cell's words over every column it stands on, gone ones included (§17.5.5
    /// refusing a re-layout on the strength of the value), and it is afterwards that the cell is
    /// laid into the box the standing columns make. A word longer than that box therefore rides over
    /// its edge — the same answer the engine gives a box the line breaker had to leave too wide for
    /// (`a_word_cut_in_two_paints_its_pieces_where_the_line_ends`, which holds the riding for
    /// `overflow-wrap: normal`) — and the box's `painted` extent carries the ink that has left it, so
    /// a click and the scroll size reach it all the same. What §17.5.3 does ask to be cut, the border
    /// and background of a cell reaching into a gone row or column, is drawn from the box, and the
    /// box is already the shortened one.
    #[test]
    fn a_cell_shortened_by_a_collapsed_column_keeps_the_words_it_was_broken_for() {
        let words = "internationalization overspilling";
        let html = format!(
            "<table id=t><col id=k><tr><td id=a colspan=3>{words}</td></tr>\
             <tr><td id=b>one</td><td id=c>two</td><td id=d>three</td></tr></table>"
        );
        let ink = |root: &LayoutBox, doc: &Document| {
            let mut out: Vec<Rect> = Vec::new();
            texts(by_id(root, doc, "a"), &mut out);
            out
        };
        let (doc, root, _) = layout(&html, "#k{visibility:collapse}td{width:60px}", 900.0);
        let (doct, roott, _) = layout(&html, "td{width:60px}", 900.0);
        let (cell, twin) = (by_id(&root, &doc, "a").rect, by_id(&roott, &doct, "a").rect);
        assert!(
            cell.w < twin.w,
            "the gone column took its room out of the spanning cell: {cell:?} against {twin:?}"
        );
        assert_eq!(
            ink(&root, &doc),
            ink(&roott, &doct),
            "and the words in it are the ones it was broken into while the column still stood, \
             moved none of"
        );
        let over = ink(&root, &doc)
            .iter()
            .fold(0.0f32, |m, r| m.max(r.right() - cell.right()));
        assert!(
            over > 0.0,
            "which leaves a word longer than the shortened box riding over its edge, {over} past \
             {cell:?}"
        );
        assert!(
            by_id(&root, &doc, "a").painted.right() >= cell.right() + over - 0.01,
            "the box knowing how far its ink got to, a click and the scroll size having to reach it"
        );
    }

    // --- §17.6.2: border-collapse: collapse ------------------------------------------------
    //
    // What these tests read is `LayoutBox::used_borders` — the border the layout settled for a box
    // of a collapsing table, which is what the box is spaced by and painted with — rather than the
    // rects alone, because a half-border moves a box by a fraction of a pixel and says nothing
    // about which of the two neighbours won. Where a rect is checked, it is checked against its
    // neighbour's edge and not against a number the text measurer has to agree with.

    /// The widths §17.6.2 left a box, in CSS order (top, right, bottom, left).
    fn kept(b: &LayoutBox) -> [f32; 4] {
        b.used_borders
            .unwrap_or_else(|| {
                panic!("the layout settled no border for a box of a collapsing table")
            })
            .widths
    }

    /// The style and colour every edge of that box is drawn with, the winner's being what §17.6.2
    /// paints regardless of which box the winning border was written on.
    fn drawn(b: &LayoutBox) -> ([BorderStyle; 4], [Color; 4]) {
        let used = b.used_borders.unwrap_or_else(|| {
            panic!("the layout settled no border for a box of a collapsing table")
        });
        (used.styles, used.colors)
    }

    #[test]
    fn a_collapsing_table_takes_no_spacing_and_no_padding_of_its_own() {
        // §17.6.2: "the table's `border-spacing` property is ignored (treated as '0')" and "in this
        // model, the table has no padding of its own". Both are asked for here in numbers a page
        // could hardly be plainer about, and the same page without the model is laid out beside it
        // to show that the model and nothing else is what took them out.
        let html = "<table id=t><tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let sheet = |model: &str| {
            format!(
                "table#t{{border-collapse:{model};border-spacing:20px;padding:9px}}\
                 td{{padding:0;border:0}}"
            )
        };
        let (doc, root, _) = layout(html, &sheet("collapse"), 400.0);
        let (tbl, a, b) = (
            by_id(&root, &doc, "t"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        assert_eq!(
            kept(tbl),
            [0.0; 4],
            "a table whose cells border nothing borders nothing itself"
        );
        assert_eq!(
            tbl.padding.x, tbl.rect.x,
            "the 9px of padding went nowhere, the content box starting at the edge of the box"
        );
        assert_eq!(tbl.padding.w, tbl.rect.w, "and off neither side of it");
        assert_eq!(
            b.rect.x,
            a.rect.right(),
            "the two cells standing on one line with nothing between them"
        );

        let (doc, root, _) = layout(html, &sheet("separate"), 400.0);
        let (tbl, a, b) = (
            by_id(&root, &doc, "t"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        assert!(
            tbl.used_borders.is_none(),
            "a separated table being left to the borders its own style wrote"
        );
        assert_eq!(
            tbl.padding.x,
            tbl.rect.x + 9.0,
            "the same 9px of table padding being room the separated model does give it"
        );
        assert_eq!(
            b.rect.x,
            a.rect.right() + 20.0,
            "and the same 20px of gap standing between two cells that model keeps"
        );
    }

    #[test]
    fn a_line_shared_by_two_cells_is_halved_between_them() {
        // §17.6.2.1: "each border is drawn half inside one cell and half in the other". Four edges
        // of two neighbours meeting in one table: the line down the middle is the one they share,
        // and the three that bound the table are shared with the table — which has no border of its
        // own here and so leaves the cell the line to fight for alone, then keeps the outer half.
        let html = "<table id=t><tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0;border:2px solid}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (tbl, a, b) = (
            by_id(&root, &doc, "t"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        assert_eq!(
            kept(a),
            [1.0; 4],
            "half of every 2px line, the line down the middle and the three at the edge alike"
        );
        assert_eq!(
            kept(b),
            [1.0; 4],
            "the other half of each going to its neighbour"
        );
        assert_eq!(
            kept(tbl),
            [1.0; 4],
            "the table taking the outer half of its own edge, which is what makes the line 2px \
             and not 4"
        );
        assert_eq!(
            b.rect.x,
            a.rect.right(),
            "the halves meeting, neither cell reserving room the other has already taken"
        );
    }

    /// A red that no user-agent sheet writes, so a test can tell the border the page asked for from
    /// the one the cascade settled on.
    const RED: Color = Color {
        r: 255,
        g: 0,
        b: 0,
        a: 255,
    };
    const BLUE: Color = Color {
        r: 0,
        g: 0,
        b: 255,
        a: 255,
    };

    #[test]
    fn the_wider_border_takes_the_line_and_its_neighbour_paints_like_it() {
        // §17.6.2.1's second rule, "a border with a larger width value wins", and what gets drawn is
        // then the *winner's* border on both sides of the line. `#a` asked for 2px of dashed blue on
        // every edge and `#b` for 6px of solid red, so `#a` stands on the edge it faces `#b` with 3px
        // of solid red — while the edges that face nobody but the table keep its own 2px dashed blue,
        // halved.
        let html = "<table id=t><tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0}#a{border:2px dashed blue}\
                   #b{border:6px solid red}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (a, b) = (by_id(&root, &doc, "a"), by_id(&root, &doc, "b"));
        assert_eq!(
            kept(a),
            [1.0, 3.0, 1.0, 1.0],
            "the shared line going 3px each way to the 6px border that won it, the three edges it \
             won for itself staying at half of 2px"
        );
        assert_eq!(
            kept(b),
            [3.0; 4],
            "every line #b stands on having a 6px border on it, its own winning each"
        );
        let (styles, colors) = drawn(a);
        assert_eq!(
            (styles[1], colors[1]),
            (BorderStyle::Solid, RED),
            "the edge #a shares with #b drawing the solid red that won it, not the dashed blue #a \
             was written with"
        );
        assert_eq!(
            (styles[3], colors[3]),
            (BorderStyle::Dashed, BLUE),
            "the edge nobody else offered a border to staying #a's own"
        );
    }

    #[test]
    fn a_hidden_border_takes_the_whole_line_out_of_the_page() {
        // §17.6.2.1: "'hidden' beats all other styles", and a hidden border is not rendered — which
        // under this model takes the line off the page for *both* boxes, the wide solid border on the
        // other side of it included, and takes the room it would have stood in out of the layout with
        // it.
        let html = "<table id=t><tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0;border:5px solid}\
                   #b{border-left-style:hidden}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (a, b) = (by_id(&root, &doc, "a"), by_id(&root, &doc, "b"));
        assert_eq!(
            kept(a),
            [2.5, 0.0, 2.5, 2.5],
            "the 5px solid border #a offered the shared line being beaten by nothing at all"
        );
        assert_eq!(
            kept(b)[3],
            0.0,
            "and #a's neighbour standing on the same vanished line"
        );
        assert_eq!(
            b.rect.x,
            a.rect.right(),
            "the two cells meeting where a 5px border was asked for on either side of them"
        );
    }

    #[test]
    fn a_row_lays_its_border_on_every_line_it_reaches() {
        // §17.6.2.1 counts a row among the boxes whose borders collapse, and a row box is as wide as
        // its table: its top and bottom borders therefore lie along *every* horizontal line of the
        // row, and its left and right ones on the outermost vertical ones. The row box itself keeps
        // none of it — the 4px is paid for twice over, half by the table's box and half by the cells
        // on the inside — so what it is left with to paint is nothing.
        let html = "<table id=t><tr id=r><td id=a>A</td><td id=b>B</td></tr></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0;border:0}#r{border:4px solid}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (tbl, row, a, b) = (
            by_id(&root, &doc, "t"),
            by_id(&root, &doc, "r"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        assert_eq!(
            kept(a),
            [2.0, 0.0, 2.0, 2.0],
            "the row's top, bottom and left borders reaching the cell that stands under them, and \
             the line down the middle of the row having nothing offered to it"
        );
        assert_eq!(
            kept(b),
            [2.0, 2.0, 2.0, 0.0],
            "the same from the other cell"
        );
        assert_eq!(
            kept(row),
            [0.0; 4],
            "the row itself neither spaced by nor painting the border it handed out"
        );
        assert_eq!(
            kept(tbl),
            [2.0; 4],
            "the table's box carrying the outer half of the row's border, so the edge of the page \
             is 4px of border and not 8"
        );
    }

    #[test]
    fn a_row_group_folds_its_border_into_the_lines_it_bounds() {
        // A row group's border lies on the lines its first and last rows stand on, and the group box
        // takes no room and no paint for it. Here the group is the only thing on the page with a
        // border at all, so its 8px should be found half in the table's box and half in the cell's,
        // and nowhere else.
        let html = "<table id=t><tbody id=g><tr id=r><td id=a>A</td></tr></tbody></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0;border:0}#g{border:8px solid}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (tbl, group, a) = (
            by_id(&root, &doc, "t"),
            by_id(&root, &doc, "g"),
            by_id(&root, &doc, "a"),
        );
        assert_eq!(
            kept(a),
            [4.0; 4],
            "the cell standing on half of every line the group bounds"
        );
        assert_eq!(
            kept(group),
            [0.0; 4],
            "the group keeping none of it for itself"
        );
        assert_eq!(kept(tbl), [4.0; 4], "and the table the other half");
        assert_eq!(
            group.rect.x,
            tbl.rect.x + 4.0,
            "the group box starting inside the table's own half of the border it handed out, it \
             reserving nothing for a border of its own"
        );
        assert_eq!(
            a.rect.x, group.rect.x,
            "the cell's border box beginning where the group's does — the border lies inside the \
             box it belongs to"
        );
        assert_eq!(
            a.padding.x,
            a.rect.x + 4.0,
            "and the cell's own half of it taken off the inside, the two halves together making the \
             8px the page asked for"
        );
    }

    #[test]
    fn a_line_nobody_shares_stays_whole_on_the_side_that_has_it() {
        // The half-border model splits a line between the two boxes on either side of it, and a row
        // with fewer cells than its neighbour leaves a hole for the line to be split into. The cell
        // above the hole has nobody to hand a half to, so it keeps the line whole — which is what
        // stops a short last row from painting away half the border the page asked the row above it
        // to carry.
        let html = "<table id=t><tr><td id=a>A</td><td id=b>B</td></tr>\
                    <tr><td id=c>C</td></tr></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0;border:2px solid}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (a, b, c) = (
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
            by_id(&root, &doc, "c"),
        );
        assert_eq!(
            kept(a),
            [1.0; 4],
            "the cell with a neighbour on all four of its lines keeping a half of each"
        );
        assert_eq!(
            kept(b),
            [1.0, 1.0, 2.0, 1.0],
            "the cell over the hole keeping the line under it to itself"
        );
        assert_eq!(
            kept(c),
            [1.0, 2.0, 1.0, 1.0],
            "and the same on the vertical line the missing cell would have stood against"
        );
    }

    #[test]
    fn a_spanning_cell_keeps_the_widest_of_the_halves_along_its_edge() {
        // §17.6.2.1: "a table cell's used border width may vary along the edge length". A box drawn
        // as a rectangle has one width per edge and can only take the widest of them — here the cell
        // that spans both columns, whose bottom line runs over a 6px border on one side and a 2px one
        // on the other, and is shared with both.
        let html = "<table id=t><tr><td id=a colspan=2>A</td></tr>\
                    <tr><td id=b>B</td><td id=c>C</td></tr></table>";
        let css =
            "table#t{border-collapse:collapse}td{padding:0;border:2px solid}#b{border:6px solid}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (a, b) = (by_id(&root, &doc, "a"), by_id(&root, &doc, "b"));
        assert_eq!(
            kept(a),
            [1.0, 1.0, 3.0, 1.0],
            "half of the 6px `#b` offered the line the span stands on beating half of the 2px the \
             other column offered it"
        );
        assert_eq!(
            kept(b),
            [3.0; 4],
            "the wide cell itself standing on four lines its own border wins"
        );
    }

    #[test]
    fn a_table_fights_its_own_border_with_the_cell_at_its_edge() {
        // The table is one of the four kinds of box whose borders collapse, and on the outermost
        // lines it is the only one there to be fought with — but the cell at the edge offers its own
        // border to that same line, and the winner is shared out as it is anywhere else in the grid:
        // half inside the table's box, half inside the cell's. Six pixels were asked for on the edge
        // of the page, so six stand there, and not the eight a model that let both boxes keep their
        // own border would have made of them.
        let html = "<table id=t><tr><td id=a>A</td></tr></table>";
        let (doc, root, _) = layout(
            html,
            "table#t{border-collapse:collapse;border:6px solid red}\
             td{padding:0;border:2px dashed blue}",
            400.0,
        );
        let (tbl, a) = (by_id(&root, &doc, "t"), by_id(&root, &doc, "a"));
        assert_eq!(
            kept(tbl),
            [3.0; 4],
            "the table's own border winning every line it bounds and handing the inner half in"
        );
        assert_eq!(
            kept(a),
            [3.0; 4],
            "the cell standing on the outer half of the same four lines, its own 2px border having \
             lost all of them"
        );
        let (styles, colors) = drawn(a);
        assert_eq!(
            (styles, colors),
            ([BorderStyle::Solid; 4], [RED; 4]),
            "and the cell drawing the border that won, not the one its own style wrote"
        );
        assert_eq!(
            a.padding.x,
            tbl.rect.x + 6.0,
            "the cell's content lying six in from the table's edge, which is what the page asked \
             for and not the eight two boxes keeping their own borders would stand there"
        );

        // And the table may hide its own edge, which takes the line out for the cell inside it as
        // surely as a neighbour's `hidden` takes out an interior one.
        let (doc, root, _) = layout(
            html,
            "table#t{border-collapse:collapse;border:6px solid red;border-top-style:hidden}\
             td{padding:0;border:2px dashed blue}",
            400.0,
        );
        let (tbl, a) = (by_id(&root, &doc, "t"), by_id(&root, &doc, "a"));
        assert_eq!(
            (kept(tbl)[0], kept(a)[0]),
            (0.0, 0.0),
            "neither box on the table's hidden top edge keeping a width, or the room one"
        );
        assert_eq!(
            (kept(tbl)[3], kept(a)[3]),
            (3.0, 3.0),
            "the edges the hidden one says nothing about being fought over as usual"
        );
    }

    #[test]
    fn a_table_inside_a_collapsing_one_collapses_its_own_borders_too() {
        // The model is inherited, and that reaches past the cells to the tables: a table standing in a
        // cell of a collapsing one has nothing written on it and collapses anyway. Its lines are
        // fought over among its own boxes alone, the outer table having no border to offer to a line
        // the inner one bounds, and the cell holding it being a box of the outer grid rather than a
        // neighbour of the inner one.
        let html = "<table id=o><tr><td id=c><table id=i><tr><td id=a>A</td><td id=b>B</td></tr>\
                    </table></td></tr></table>";
        let (doc, root, _) = layout(
            html,
            "#o{border-collapse:collapse}td{padding:0}#a,#b{border:2px solid}",
            400.0,
        );
        let (inner, outer, a, b) = (
            by_id(&root, &doc, "i"),
            by_id(&root, &doc, "c"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        assert_eq!(
            (kept(a), kept(b)),
            ([1.0; 4], [1.0; 4]),
            "each cell of the inner table standing on a half of every line it shares, the borders of \
             the table round it having nothing to add to them"
        );
        assert_eq!(
            kept(inner),
            [1.0; 4],
            "the inner table's own box the other half of the four lines it bounds"
        );
        assert_eq!(
            kept(outer),
            [0.0; 4],
            "the cell the whole table stands in bordering nothing, its lines being the outer grid's"
        );
        assert_eq!(
            b.rect.x,
            a.rect.right(),
            "the two cells of a table nobody said a word to meeting on their shared line, the model \
             having handed down from the outer table to this one with nothing written on it"
        );

        // And the inheritance stops where a rule is written: the inner table may be given the
        // separated model back, the outer one collapsing round it regardless. The gap is asked for by
        // name, the harness having zeroed the one the user-agent sheet gives a table.
        let (doc, root, _) = layout(
            html,
            "#o{border-collapse:collapse}#i{border-collapse:separate;border-spacing:8px}\
             td{padding:0}#a,#b{border:2px solid}",
            400.0,
        );
        let (outer, a, b) = (
            by_id(&root, &doc, "c"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        assert!(
            a.used_borders.is_none() && b.used_borders.is_none(),
            "the inner table's cells being left the borders their own style wrote"
        );
        assert!(
            outer.used_borders.is_some(),
            "the outer table still collapsing round it"
        );
        assert_eq!(
            b.rect.x,
            a.rect.right() + 8.0,
            "the gap coming back under the one table that was told, and only under it"
        );
    }

    #[test]
    fn the_border_on_a_col_fights_the_line_it_bounds() {
        // §17.6.2.1 counts a column among the boxes whose borders collapse, boxless though it is
        // (§17.2): the cascade styled the element all the same, and the layout reaches it the way it
        // reaches the column's width. Eight pixels of solid red on the right edge of the first `<col>`
        // lie on the one line the two cells share, so they beat the 2px each of them offered that
        // line, and each cell keeps half of a border it never asked for. The four lines that bound the
        // table know nothing of the column — a column bounds no horizontal line, and no line outside
        // the columns it stands between.
        let html = "<table id=t><colgroup><col id=x><col></colgroup>\
                    <tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0;border:2px solid}\
                   #x{border-right:8px solid red}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (a, b) = (by_id(&root, &doc, "a"), by_id(&root, &doc, "b"));
        assert_eq!(
            kept(a),
            [1.0, 4.0, 1.0, 1.0],
            "the line to the right of #a being won by the column's 8px, the three #a won for itself \
             staying at half of their 2px"
        );
        assert_eq!(
            kept(b),
            [1.0, 1.0, 1.0, 4.0],
            "the cell on the other side of that line keeping the other half of the same border"
        );
        let (styles, colors) = drawn(a);
        assert_eq!(
            (styles[1], colors[1]),
            (BorderStyle::Solid, RED),
            "the edge drawn with the border that won the line rather than the one #a was written with"
        );
        assert_eq!(
            b.rect.x,
            a.rect.right(),
            "the two halves meeting, the middle of the line belonging to a column with no box to \
             stand in it"
        );
    }

    #[test]
    fn a_colgroups_border_lies_at_the_ends_of_its_run() {
        // A column-group box is as wide as the columns it holds and no wider (§17.2.1), so the two
        // borders it was told lie on the lines at either end of its run and on no line inside it —
        // which is what tells a column group apart from a row group, whose borders go along every row
        // it bounds. This group holds both columns of the table and was told 4px on its left and 4px
        // on its right; the line between the two columns it spans was offered nothing at all, the two
        // cells themselves bordering nothing.
        let html = "<table id=t><colgroup id=g span=2></colgroup>\
                    <tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let css = "table#t{border-collapse:collapse}td{padding:0;border:0}\
                   #g{border-left:4px solid red;border-right:4px solid blue}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (tbl, a, b) = (
            by_id(&root, &doc, "t"),
            by_id(&root, &doc, "a"),
            by_id(&root, &doc, "b"),
        );
        assert_eq!(
            kept(a),
            [0.0, 0.0, 0.0, 2.0],
            "half the group's left border lying inside the first cell of its run, and nothing at all \
             on the line the run's two columns share"
        );
        assert_eq!(
            kept(b),
            [0.0, 2.0, 0.0, 0.0],
            "and half the right one inside the last, the middle line being empty from that side too"
        );
        assert_eq!(
            kept(tbl),
            [0.0, 2.0, 0.0, 2.0],
            "the table keeping the outer half of both, its top and bottom edges having had nothing \
             offered to them"
        );
        assert_eq!(
            (drawn(a).0[3], drawn(a).1[3]),
            (BorderStyle::Solid, RED),
            "the group's red being what the cell on its edge is drawn with"
        );
        assert_eq!(
            (drawn(b).0[1], drawn(b).1[1]),
            (BorderStyle::Solid, BLUE),
            "and its blue the other side of the run"
        );
    }

    #[test]
    fn a_columns_border_yields_to_the_cell_written_after_it() {
        // Two borders nothing separates but the element each was written on: §17.6.2.1's last rule
        // gives the tie to whichever comes later in the document, and a `<col>` is written above every
        // row of its table. The cells' 3px therefore hold the line against the column's equal 3px, and
        // the cell's blue is what both sides of that line draw. Widen the column's border by two
        // pixels and the same line is the column's instead — which is the whole of what the order
        // decides: a tie, and nothing else.
        let html = "<table id=t><colgroup><col id=x><col></colgroup>\
                    <tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let (doc, root, _) = layout(
            html,
            "table#t{border-collapse:collapse}td{padding:0;border:3px solid blue}\
             #x{border-right:3px solid red}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            kept(a),
            [1.5; 4],
            "the tied line staying the cell's own 3px, half of which it keeps"
        );
        assert_eq!(
            drawn(a).1[1],
            BLUE,
            "the colour of the border the tie went to, and not the column's red"
        );

        let (doc, root, _) = layout(
            html,
            "table#t{border-collapse:collapse}td{padding:0;border:3px solid blue}\
             #x{border-right:5px solid red}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            kept(a)[1],
            2.5,
            "the wider border taking the line as it does anywhere else in the grid"
        );
        assert_eq!(
            drawn(a).1[1],
            RED,
            "and the cell drawing the column's border from then on"
        );
    }

    #[test]
    fn a_cols_hidden_border_takes_the_table_edge_off_the_page() {
        // "'hidden' beats all other styles" reaches a column's borders as far as a cell's, and a
        // hidden border is not rendered — which under this model takes the line out of the page for the
        // box on the other side of it too. The column's hidden left edge bounds the table's own left
        // line, so the 6px the table was given there go out of the layout along with the cells' 2px:
        // neither the table's box nor the cell inside it reserves room for a line that is nothing.
        let html = "<table id=t><colgroup><col id=x><col></colgroup>\
                    <tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let css = "table#t{border-collapse:collapse;border:6px solid red}\
                   td{padding:0;border:2px dashed blue}#x{border-left-style:hidden}";
        let (doc, root, _) = layout(html, css, 400.0);
        let (tbl, a) = (by_id(&root, &doc, "t"), by_id(&root, &doc, "a"));
        assert_eq!(
            (kept(tbl)[3], kept(a)[3]),
            (0.0, 0.0),
            "the table's 6px and the cell's 2px both beaten by a border with no width in it"
        );
        assert_eq!(
            kept(tbl),
            [3.0, 3.0, 3.0, 0.0],
            "the three edges the hidden one says nothing about being fought over as usual"
        );
        assert_eq!(
            kept(a),
            [3.0, 1.0, 3.0, 0.0],
            "the cell inside them keeping the inner half of each, and the line the column hid costing \
             it nothing at all"
        );
    }

    #[test]
    fn a_collapsed_column_takes_its_borders_with_it() {
        // §17.5.5 gives a collapsed column's room back and takes it out of the display, borders
        // included — the reading a collapsed row is already offered on. Eight pixels on the left edge
        // of the second `<col>` have the line down the middle of the table to themselves, half of each
        // cell's box; `visibility: collapse` on that same element takes the 8px out along with the
        // column, so the cells meet on an empty line.
        let html = "<table id=t><colgroup><col><col id=x></colgroup>\
                    <tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let base =
            "table#t{border-collapse:collapse}td{padding:0;border:0}#x{border-left:8px solid}";
        let (doc, root, _) = layout(html, base, 400.0);
        let (a, b) = (by_id(&root, &doc, "a"), by_id(&root, &doc, "b"));
        assert_eq!(
            (kept(a)[1], kept(b)[3]),
            (4.0, 4.0),
            "the column's border winning the line between the cells and handing a half to either side"
        );

        // The cell that stood in the collapsed column is off the display with it (§17.5.5), so only
        // the one left standing is asked what it kept.
        let (doc, root, _) = layout(html, &format!("{base} #x{{visibility:collapse}}"), 400.0);
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            kept(a),
            [0.0; 4],
            "the collapsed column having offered nothing to any line, its own border included"
        );
    }

    #[test]
    fn a_group_edge_the_run_was_collapsed_away_from_bounds_no_line() {
        // A column group's border lies at the end of its run of columns — but a run ending in a column
        // §17.5.5 has collapsed does not reach that far. This group's right border would otherwise
        // have the table's own right line to itself: eight pixels shared out between the table and the
        // cell standing at the edge. Collapse the column the group ends at and the line is not on the
        // page — the cell beside it is off the display, and the group's border goes with the column it
        // was bounded by, leaving the table's edge to whoever else is standing there.
        let html = "<table id=t><colgroup id=g><col><col id=x></colgroup>\
                    <tr><td id=a>A</td><td id=b>B</td></tr></table>";
        let base =
            "table#t{border-collapse:collapse}td{padding:0;border:0}#g{border-right:8px solid}";
        let (doc, root, _) = layout(html, base, 400.0);
        let (tbl, b) = (by_id(&root, &doc, "t"), by_id(&root, &doc, "b"));
        assert_eq!(
            (kept(tbl)[1], kept(b)[1]),
            (4.0, 4.0),
            "the group's border winning the table's own right edge and being paid for half by the \
             table and half by the cell inside it"
        );

        let (doc, root, _) = layout(html, &format!("{base} #x{{visibility:collapse}}"), 400.0);
        let tbl = by_id(&root, &doc, "t");
        assert_eq!(
            kept(tbl)[1],
            0.0,
            "the same edge with nothing standing at it, the collapsed column having taken the \
             group's border out of the page along with its own room"
        );
    }

    #[test]
    fn a_flex_row_lays_its_items_out_in_a_line() {
        // §Flexbox §8.1: the row packs its items along the main axis, each one's
        // margin box after the last, and an auto-height container roots the
        // result (§10.6) — its height is the tallest item's, nothing collapsing
        // through it.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex}#a{width:50px;height:20px}#b{width:70px;height:30px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(
            b.rect,
            Rect::new(50.0, 0.0, 70.0, 30.0),
            "after `#a`'s margin box"
        );
        assert_eq!(
            c.rect.h, 30.0,
            "the taller item sets the container's height"
        );
    }
    #[test]
    fn a_grid_places_its_items_in_the_tracks_the_template_declares() {
        // §Grid §7.2 / §8.1: a template names the columns, and the items are placed
        // into them in order — the first track across, then the next. Before the
        // template reached the delegate a grid had no tracks to place into and
        // stacked its items in one implicit column.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px}#a{height:20px}#b{height:30px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 20.0), "the first column");
        assert_eq!(
            b.rect,
            Rect::new(60.0, 0.0, 90.0, 30.0),
            "the second column, after the first track"
        );
        assert_eq!(
            c.rect.h, 30.0,
            "the taller item sets the row's height, and the container's"
        );
    }

    #[test]
    fn fr_shares_split_a_grid_containers_leftover_space() {
        // §Grid §11.7: an `fr` track takes a share of the free space. `1fr` and
        // `3fr` in a 400px container are a quarter and three quarters of it —
        // the shares are weighed against each other and not against the content,
        // which is what makes this a grid rather than a stack of blocks.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;width:400px;grid-template-columns:1fr 3fr}#a{height:20px}#b{height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect.w, 100.0, "one share in four");
        assert_eq!(b.rect.w, 300.0, "three shares in four");
        assert_eq!(b.rect.x, 100.0, "after the first track");
    }

    #[test]
    fn minmax_floors_and_caps_one_track_of_a_grid() {
        // §Grid §7.2.1: `minmax(50px, 1fr)` is a floor and a ceiling on the one
        // track. The share takes what is left over the definite track.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;width:400px;grid-template-columns:minmax(50px,1fr) 100px}#a{height:20px}#b{height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(
            a.rect.w, 300.0,
            "the share takes what the definite 100px track leaves"
        );
        assert_eq!(b.rect.w, 100.0);
        assert_eq!(b.rect.x, 300.0);
    }

    #[test]
    fn justify_content_centers_a_flex_row() {
        // §Flexbox §8.2: the leftover space is distributed before the items are
        // placed, so the whole run shifts — the items' own margins are not what
        // moves them.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:flex;justify-content:center}#a{width:50px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(a.rect.x, 175.0, "half of what is left over");
        assert_eq!(a.rect.w, 50.0, "the item keeps its own width");
    }

    #[test]
    fn align_items_centers_an_item_across_the_row() {
        // §Flexbox §8.3: `align-items` places the item on the cross axis inside
        // the line, which here is as tall as the container.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:flex;align-items:center;height:60px}#a{width:50px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(a.rect.y, 20.0, "centred in the 60px line");
        assert_eq!(a.rect.x, 0.0);
    }

    #[test]
    fn a_flex_column_stacks_its_items_down() {
        // §Flexbox §8.1 with the main axis turned: items stack on the y axis and
        // the auto height is the sum of their main sizes.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;flex-direction:column}#a{width:50px;height:20px}#b{width:70px;height:30px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(b.rect, Rect::new(0.0, 20.0, 70.0, 30.0));
        assert_eq!(
            c.rect.h, 50.0,
            "20 + 30, with no margin between to collapse"
        );
    }

    #[test]
    fn gap_spaces_the_flex_items() {
        // §Flexbox §7.1: the gap is spacing between items only — nothing before
        // the first or after the last.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;gap:10px}#a{width:50px;height:20px}#b{width:70px;height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect.x, 0.0, "no gap before the first item");
        assert_eq!(b.rect.x, 60.0, "50 of item, 10 of gap");
    }

    #[test]
    fn a_wrapping_flex_row_breaks_onto_a_second_line() {
        // §Flexbox §9.1: an item that no longer fits the line goes to the next
        // one, and an auto-height container grows over the lines it holds.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;flex-wrap:wrap;width:100px}#a{width:60px;height:20px}#b{width:60px;height:20px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 20.0));
        assert_eq!(
            b.rect,
            Rect::new(0.0, 20.0, 60.0, 20.0),
            "60 + 60 will not fit 100"
        );
        assert_eq!(c.rect.h, 40.0, "two lines of 20");
    }

    #[test]
    fn a_text_run_is_a_flex_item_too() {
        // §Flexbox §4: every in-flow child is an item, and the tree builder gave
        // the text run its anonymous block — so the run takes a slice of the row
        // and the element after it starts past that slice.
        let (doc, root, _) = layout(
            "<div id=c>hi<div id=a></div></div>",
            "#c{display:flex}#a{width:50px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert!(
            a.rect.x > 0.0,
            "the text run was placed before `#a`, at {}",
            a.rect.x
        );
        assert_eq!(shown(&root, &doc, "c"), "hi", "the words are still there");
    }

    #[test]
    fn a_flex_item_runs_its_own_block_flow_inside() {
        // §Flexbox §4: an item is a formatting context of its own, but inside it
        // the ordinary rules hold — its children stack, and its auto height is
        // what they add up to.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=g></div></div></div>",
            "#c{display:flex}#a{width:100px}#g{width:40px;height:15px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let g = by_id(&root, &doc, "g");
        assert_eq!(
            a.rect,
            Rect::new(0.0, 0.0, 100.0, 15.0),
            "sized by its content"
        );
        assert_eq!(
            g.rect,
            Rect::new(0.0, 0.0, 40.0, 15.0),
            "inside `#a`'s content box"
        );
    }

    #[test]
    fn an_absolute_child_of_a_flex_container_waits_at_its_content_box() {
        // §Flexbox §4: an out-of-flow child was never an item — the delegate
        // never saw it. It stays positioned against the container, as the block
        // path would have left it.
        let (doc, root, _) = layout(
            "<div id=c><div id=p></div><div id=abs></div></div>",
            "#c{display:flex;position:relative}#p{width:50px;height:20px}\
             #abs{position:absolute;left:10px;top:5px;width:20px;height:20px}",
            400.0,
        );
        let p = by_id(&root, &doc, "p");
        let abs = by_id(&root, &doc, "abs");
        assert_eq!(
            p.rect,
            Rect::new(0.0, 0.0, 50.0, 20.0),
            "the in-flow item is placed"
        );
        assert_eq!(
            abs.rect,
            Rect::new(10.0, 5.0, 20.0, 20.0),
            "the absolute child kept its place"
        );
    }

    #[test]
    fn an_empty_flex_container_is_nothing_rather_than_its_own_item() {
        // §Flexbox §4: the items are the container's content, so a container with no
        // items has no content height. The hand-off is refused for it all the same: a
        // root fed no children is a *leaf* to the delegate, and a leaf is measured —
        // which would ask the measure function a question with no box behind it, the
        // container itself being the only one left to name, and lay this container out
        // as one of its own items for ever.
        let (doc, root, _) = layout(
            "<div id=c></div><div id=after>below</div>",
            "#c{display:flex}#after{height:10px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let after = by_id(&root, &doc, "after");
        assert_eq!(c.rect.h, 0.0, "nothing in it, so nothing to be tall by");
        assert_eq!(
            after.rect.y, 0.0,
            "and the box below it is not held down by a height that was never there"
        );
    }

    #[test]
    fn an_empty_grid_container_is_measured_as_nothing_rather_than_as_itself() {
        // The same hand-off on the other axis' vocabulary: a grid with no items has no
        // rows, however many tracks the template declares — §Grid §7.2's tracks are
        // where items go, and with no items going anywhere there is nothing to measure.
        let (doc, root, _) = layout(
            "<div id=c></div>",
            "#c{display:grid;grid-template-columns:60px 90px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        assert_eq!(
            c.rect.h, 0.0,
            "no items, so no rows filled and no height asked for"
        );
    }

    #[test]
    fn an_absolute_child_of_an_empty_flex_container_still_waits_at_its_content_box() {
        // Refusing the hand-off must not cost the out-of-flow child the place the
        // block path would have given it: §Flexbox §4 says it was never an item, so
        // there was never an item to be missing.
        let (doc, root, _) = layout(
            "<div id=c><div id=abs></div></div>",
            "#c{display:flex;position:relative}#abs{position:absolute;left:10px;top:5px;width:20px;height:20px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let abs = by_id(&root, &doc, "abs");
        assert_eq!(c.rect.h, 0.0, "the container is still empty of items");
        assert_eq!(
            abs.rect,
            Rect::new(10.0, 5.0, 20.0, 20.0),
            "and the absolute child kept its place against the content box"
        );
    }

    #[test]
    fn grid_template_rows_sets_the_height_of_a_track() {
        // §Grid §7.2: the row template is the column template turned. One column
        // with two named row heights stacks its items down two tracks of exactly
        // those heights, rather than at the height their content asks for.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:60px;grid-template-rows:20px 40px}#a{width:10px}#b{width:10px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 10.0, 20.0), "the first row");
        assert_eq!(
            b.rect,
            Rect::new(0.0, 20.0, 10.0, 40.0),
            "the second row, after the first track"
        );
        assert_eq!(c.rect.h, 60.0, "the two named rows and nothing else");
    }

    #[test]
    fn a_repeated_template_counts_its_tracks_out() {
        // §Grid §7.2.3: `repeat(2, 60px 90px)` names the list `60px 90px` twice —
        // four tracks, the second copy after the first, and the items stand in
        // them in that order. The count is the sheet's own number, so the parser
        // can answer for it without asking the grid anything.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div><div id=d></div></div>",
            "#c{display:grid;grid-template-columns:repeat(2,60px 90px)}#a{height:10px}#b{height:10px}#d{height:10px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        let d = by_id(&root, &doc, "d");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 10.0));
        assert_eq!(b.rect, Rect::new(60.0, 0.0, 90.0, 10.0), "the second term");
        assert_eq!(
            d.rect,
            Rect::new(150.0, 0.0, 60.0, 10.0),
            "the first term of the second copy"
        );
    }

    #[test]
    fn a_repeated_share_answers_for_the_leftover_space() {
        // §Grid §7.2.3 / §7.2.1: a share inside a repetition stays a share — the
        // expansion counts tracks out, it does not fold the fractions. Two `1fr`
        // tracks split the container's width in half, as `1fr 1fr` would.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;width:400px;grid-template-columns:repeat(2,1fr)}#a{height:20px}#b{height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 200.0, 20.0), "one half in two");
        assert_eq!(
            b.rect,
            Rect::new(200.0, 0.0, 200.0, 30.0),
            "after the first track"
        );
    }

    #[test]
    fn a_grid_wraps_its_items_into_implicit_rows() {
        // §Grid §8.5 / §7.5: a template of two columns is full after two items,
        // and the third goes to a row the template never named — an implicit
        // track, auto-sized, under the ones that were.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div><div id=d></div></div>",
            "#c{display:grid;grid-template-columns:60px 60px}#a{height:10px}#b{height:10px}#d{height:10px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        let d = by_id(&root, &doc, "d");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 10.0));
        assert_eq!(
            b.rect,
            Rect::new(60.0, 0.0, 60.0, 10.0),
            "the second column"
        );
        assert_eq!(
            d.rect,
            Rect::new(0.0, 10.0, 60.0, 10.0),
            "the first column of the row the template did not name"
        );
    }

    #[test]
    fn grid_auto_rows_size_and_cycle_the_implicit_rows() {
        // §Grid §7.5: the third item needs a row beyond the two in the list, so
        // the list cycles and the third row is 20px rather than auto-sized.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div><div id=d></div></div>",
            "#c{display:grid;grid-template-columns:60px;grid-auto-rows:20px 40px}",
            400.0,
        );
        let c = by_id(&root, &doc, "c");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        let d = by_id(&root, &doc, "d");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 20.0));
        assert_eq!(b.rect, Rect::new(0.0, 20.0, 60.0, 40.0));
        assert_eq!(d.rect, Rect::new(0.0, 60.0, 60.0, 20.0));
        assert_eq!(c.rect.h, 80.0);
    }

    #[test]
    fn grid_auto_columns_size_and_cycle_the_implicit_columns() {
        // With column flow and one explicit row, each item opens another
        // implicit column. The third column cycles back to the list's 30px.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div><div id=d></div></div>",
            "#c{display:grid;grid-template-rows:20px;grid-auto-flow:column;grid-auto-columns:30px 50px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        let d = by_id(&root, &doc, "d");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 30.0, 20.0));
        assert_eq!(b.rect, Rect::new(30.0, 0.0, 50.0, 20.0));
        assert_eq!(d.rect, Rect::new(80.0, 0.0, 30.0, 20.0));
    }

    #[test]
    fn fit_content_tracks_cap_content_on_both_axes() {
        // An overflow-hidden item has no content-based automatic minimum to
        // push the track past the limit. Its child still measures 100px, so
        // the 50px fit-content ceiling is observable on the item's own box.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;height:200px;grid-template-columns:50px;grid-auto-rows:fit-content(50px)}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(a.rect.h, 50.0, "the implicit row is capped");

        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;height:200px;grid-template-rows:20px;grid-auto-flow:column;grid-auto-columns:fit-content(50px)}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(a.rect.w, 50.0, "the implicit column is capped");
    }

    #[test]
    fn fit_content_limits_use_the_track_axis() {
        // The explicit template takes the same fit-content conversion as an
        // implicit list. A quarter of the 200px inline size is 50px.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;height:300px;grid-template-columns:fit-content(25%)}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.w, 50.0);

        // A row percentage uses the 300px block size, not the 200px inline
        // size; the child's 100px max-content contribution is above the cap.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;height:300px;grid-template-columns:50px;grid-auto-rows:fit-content(25%)}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 75.0);

        // A mixed calc is resolved against the same axis reference. The row
        // limit is 25px + 25% of 300px = 100px, not 75px from the width.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;height:300px;grid-template-columns:50px;grid-template-rows:fit-content(calc(25px + 25%))}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 100.0);

        // The inline-axis counterpart is 25px + 25% of 200px = 75px.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;height:300px;grid-template-columns:fit-content(calc(25px + 25%))}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.w, 75.0);
    }

    #[test]
    fn indefinite_fit_content_calc_resolves_after_the_intrinsic_pass() {
        // With no declared height, the 100px content first gives the grid its
        // intrinsic 100px content size (130px with its decorations). The
        // resulting 25% reference is therefore 25px, and the mixed limit is
        // 25px + 25px = 50px. The container keeps its intrinsic outer size
        // while the item is laid out at 50px.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;padding:10px;border:5px solid;grid-template-columns:50px;grid-template-rows:fit-content(calc(25px + 25%))}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 50.0);
        assert_eq!(by_id(&root, &doc, "c").rect.h, 130.0);

        // The implicit-list conversion takes the same second pass: 25px + 25%
        // of the intrinsic 100px row is 50px here too.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div></div>",
            "#c{display:grid;width:200px;grid-template-columns:50px;grid-auto-rows:fit-content(calc(25px + 25%))}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 50.0);
        assert_eq!(by_id(&root, &doc, "c").rect.h, 100.0);

        // A counted repetition is expanded into the same track list. Two 100px
        // intrinsic rows make the reference 50px, so each limit is 75px.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=content></div></div><div id=b><div id=content></div></div></div>",
            "#c{display:grid;width:200px;grid-template-columns:50px;grid-template-rows:repeat(2,fit-content(calc(25px + 25%)))}#a,#b{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 75.0);
        assert_eq!(by_id(&root, &doc, "b").rect.h, 75.0);
        assert_eq!(by_id(&root, &doc, "c").rect.h, 200.0);
    }

    #[test]
    fn a_grid_parting_its_tracks_leaves_the_gap_between_them() {
        // §Grid §10.1: `gap` parts the tracks rather than the items, so the space
        // belongs to the grid and each item keeps the width of its own track.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:60px 60px;column-gap:20px}#a{height:20px}#b{height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 20.0));
        assert_eq!(
            b.rect.x, 80.0,
            "the first track, then the gap, then the second"
        );
        assert_eq!(b.rect.w, 60.0, "the item keeps its own track's width");
    }

    #[test]
    fn a_grid_packs_its_tracks_by_the_align_content_it_wears() {
        // §Grid §10.5: `align-content` answers for the tracks, not for the items
        // inside them. A 20px row in a container 100px tall leaves 80px to divide,
        // and `center` puts half of it above the track — the item rides the track
        // down with it, and is no more centred in the container than the track is.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-rows:20px;height:100px;align-content:center}#a{width:60px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(a.rect, Rect::new(0.0, 40.0, 60.0, 20.0));
    }

    #[test]
    fn a_grid_spreading_its_tracks_leaves_the_space_between_them() {
        // §Align §4.3 with §Grid §10.5: `space-between` distributes the leftover
        // space rather than taking a position for anything. The first track keeps
        // the edge it was already at, and the whole of the 50px that is left goes
        // between the two rows.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-rows:20px 30px;height:100px;align-content:space-between}#a{width:60px;height:20px}#b{width:60px;height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 20.0));
        assert_eq!(b.rect, Rect::new(0.0, 70.0, 60.0, 30.0));
    }

    #[test]
    fn a_grid_item_takes_the_place_its_own_justify_self_gives_it() {
        // §Grid §10.3: `justify-self` is the item's own word and answers for the
        // item alone. A 60px item in a 200px area stands at 70px, and where the
        // areas are — and where the item beside it stands — is not this item's to
        // move.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:200px 200px}#a{width:60px;height:20px;justify-self:center}#b{width:60px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(70.0, 0.0, 60.0, 20.0));
        assert_eq!(
            b.rect.x, 200.0,
            "the neighbour that wears no word keeps its area's own start"
        );
    }

    #[test]
    fn a_grid_parts_its_items_from_the_edges_of_its_tracks_by_justify_items() {
        // §Grid §10.3: `justify-items` is the container's word for the items that
        // write no `justify-self` of their own. Each stands at the end of *its
        // own* track — 60px into the first, 170px into the second — and the tracks
        // themselves do not move to make room.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:100px 100px;justify-items:end}#a{width:40px;height:20px}#b{width:30px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(60.0, 0.0, 40.0, 20.0));
        assert_eq!(b.rect, Rect::new(170.0, 0.0, 30.0, 20.0));
    }

    #[test]
    fn a_wrapping_flex_container_packs_its_lines_by_its_align_content() {
        // §Flexbox §8.4 with §Grid §10.5: on a flex container `align-content`
        // answers for the lines, and only when there is more than one of them. Two
        // lines of 20px and 30px in a container 100px tall leave 50px, and
        // `center` puts half of it above the first — the lines keep their own
        // heights, which `stretch` would have spent on them instead.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;flex-wrap:wrap;width:400px;height:100px;align-content:center}#a{width:400px;height:20px}#b{width:400px;height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 25.0, 400.0, 20.0));
        assert_eq!(b.rect, Rect::new(0.0, 45.0, 400.0, 30.0));
    }

    #[test]
    fn a_grid_centres_its_items_in_both_axes_by_the_place_items_it_wears() {
        // §Align §7.3: `place-items` writes `align-items` and `justify-items` in
        // one declaration, so the item is centred in its area on both axes at
        // once — the block-axis half putting it 40px down the 100px row, and the
        // inline-axis half 70px into the 200px column.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:200px 200px;grid-template-rows:100px;place-items:center}#a{width:60px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(a.rect, Rect::new(70.0, 40.0, 60.0, 20.0));
    }

    #[test]
    fn a_grid_item_takes_the_place_the_place_self_gives_it_in_each_axis() {
        // §Align §6.3: the block-axis component is read first, so
        // `place-self: center end` centres the item down its 100px row and puts
        // it at the end of its 200px column — 40px down and 140px in. Read the
        // two components the other way round it would have been the other way
        // about, which is what makes this a test of the order and not only of
        // the two slots.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:200px 200px;grid-template-rows:100px}#a{width:60px;height:20px;place-self:center end}#b{width:60px;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(140.0, 40.0, 60.0, 20.0));
        assert_eq!(
            b.rect.x, 200.0,
            "the neighbour that wears no word keeps its area's own start"
        );
    }

    #[test]
    fn a_grid_packs_its_tracks_and_its_columns_by_the_place_content_it_wears() {
        // §Align §5.2 with §Grid §10.5: on a grid the two components answer for
        // the two axes of the tracks themselves and not for the items inside
        // them. `center` packs the two 20px rows to the middle of the 100px
        // container, and `space-between` parts the two 100px columns to the
        // edges of the container's width. The two items sit on the diagonal so
        // that each axis has something of its own to show: read the components
        // the other way round and `a` would be parting sideways while `b` was
        // being packed down.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:100px 100px;grid-template-rows:20px 20px;height:100px;place-content:center space-between}#a{width:60px;height:20px}#b{width:60px;height:20px;grid-column-start:2;grid-row-start:2}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 30.0, 60.0, 20.0));
        assert_eq!(b.rect, Rect::new(300.0, 50.0, 60.0, 20.0));
    }

    #[test]
    fn a_flex_container_ignores_a_grid_template() {
        // §Grid §7.2: the template is a grid container's. A flex container that
        // carries one is laid out by §Flexbox, and the tracks must not reach into
        // it — a template on a flex row would otherwise be a second authority on
        // the same axis as the flex algorithm.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;grid-template-columns:200px 200px}#a{width:50px;height:20px}#b{width:70px;height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(
            b.rect.x, 50.0,
            "packed after `#a` as a flex row packs, not at a 200px track"
        );
    }

    #[test]
    fn a_flex_container_ignores_grid_auto_tracks() {
        // §Grid §7.5's properties are the grid container's alone. Carrying them
        // on a flex row must not turn its items into implicit grid tracks.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;grid-auto-columns:200px;grid-auto-rows:100px}#a{width:50px;height:20px}#b{width:70px;height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 50.0, 20.0));
        assert_eq!(b.rect, Rect::new(50.0, 0.0, 70.0, 30.0));
    }

    #[test]
    fn a_flex_item_counts_its_padding_once() {
        let (doc, root, _) = layout(
            "<div id=c><div id=a>Voorpagina</div></div>",
            "*{box-sizing:border-box}#c{display:flex;width:400px}#a{padding:12px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert!(
            (a.rect.w - a.padding.w - 24.0).abs() < 0.01,
            "the border box contains one 12px padding on each side: {:?}",
            a.rect
        );
    }

    #[test]
    fn a_flex_item_takes_its_basis_as_its_main_size() {
        // §Flexbox §7.1 / §8.3: the basis is the item's main size before any free
        // space is distributed, so with `grow: 0` a basis wider than the content
        // keeps that width, and the content's own figure does not reach the box.
        let (doc, root, _) = layout(
            "<div id=c><div id=a>text</div><div id=b></div></div>",
            "#c{display:flex;width:400px}#a{flex-basis:100px;height:20px}#b{height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect.w, 100.0,
            "the basis, not the content, is the main size"
        );
    }

    #[test]
    fn a_flex_container_of_auto_width_still_hands_its_items_their_basis() {
        // The menu bar's width answers to its fixed bar, not to a declaration: an
        // auto-width flex container measures its content, and the measure must
        // read the same basis the final line layout does.
        let (doc, root, _) = layout(
            "<div id=c><div id=a>text</div><div id=b></div></div>",
            "#c{display:flex}#a{flex-basis:100px;height:20px}#b{height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect.w, 100.0,
            "the basis, not the content, is the main size"
        );
    }

    #[test]
    fn a_custom_element_flex_container_hands_its_items_their_basis() {
        // The capture's menu bar wears its flex on a custom element; the item's
        // basis must reach the delegate whichever tag the container carries.
        let (doc, root, _) = layout(
            "<twk-site-menu id=c><div id=a>text</div><div id=b></div></twk-site-menu>",
            "#c{display:flex;width:400px}#a{flex-basis:100px;height:20px}#b{height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect.w, 100.0,
            "the basis, not the content, is the main size"
        );
    }

    #[test]
    fn editorial_grid_shrinks_its_percentage_minimum_heading() {
        let (doc, root, _) = layout(
            "<div id=row><div id=container><div id=item><a id=link></a><div id=info><a id=heading>NSA maakt bekend welke encryptiestandaarden door AI onveilig zijn</a></div></div></div></div>",
            "#row{display:flex;width:300px}#container{display:flex;width:320px}\
             #item{display:grid;grid-auto-flow:column;grid-template-rows:106px;width:100%;height:125px}\
             #link{display:flex;min-width:84px}#info{display:flex;flex-direction:column;overflow:hidden}\
             #heading{display:block;min-width:100%;overflow:hidden}",
            400.0,
        );
        assert_eq!(
            (
                by_id(&root, &doc, "container").rect.w,
                by_id(&root, &doc, "link").rect.w,
                by_id(&root, &doc, "info").rect.w,
            ),
            (300.0, 84.0, 216.0)
        );
    }

    #[test]
    fn a_fixed_width_flex_item_shrinks_to_its_container() {
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:flex;width:300px}#a{width:320px;height:20px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "a").rect.w,
            300.0,
            "the default flex shrink must fit the item to the container"
        );
    }

    #[test]
    fn a_percentage_inside_a_flex_item_does_not_grow_it_past_its_basis() {
        // §css-sizing §5.3: a percentage inside an intrinsic measurement reads as
        // `auto`, so a `width: 100%` grandchild contributes its content, not the
        // container's width, and the item's basis survives as the flex algorithm
        // settled it. Before this the item's min-content answer carried the
        // container's whole width and clamped the item past the basis.
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div></div></div><div id=b></div></div>",
            "#c{display:flex;width:400px}#a{flex-basis:100px;height:20px}#a div{width:100%;height:10px}#b{height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect.w, 100.0,
            "the basis survives the percentage's claim on the container"
        );
    }

    #[test]
    fn a_column_flex_item_uses_the_available_row_width() {
        let (doc, root, _) = layout(
            "<div id=c><div id=p><div id=t><span>one two three four five six one two three four five six one two three four five six</span></div></div></div>",
            "#c{display:flex;width:400px}#p{display:flex;width:300px}#t{display:flex;flex-direction:column;min-width:0}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "t").rect.w,
            300.0,
            "a column item must not shrink to its widest word"
        );
    }

    #[test]
    fn delegated_grid_keeps_min_and_max_content_contributions_in_order() {
        let (doc, root, stats) = layout(
            "<div id=grid><div id=item><div></div><div id=title><a id=name>a very long forum topic title that cannot fit into a narrow column</a></div><div></div></div></div>",
            "#grid{display:grid;width:500px}#item{display:grid;grid-template-columns:2.5rem 1fr 2rem}#title{display:flex;flex-direction:column;min-width:0}#name{overflow:hidden;white-space:nowrap}",
            500.0,
        );
        assert_eq!(
            by_id(&root, &doc, "item").rect.w,
            500.0,
            "the nested grid must use the available track instead of its max-content width"
        );
        assert_eq!(
            by_id(&root, &doc, "title").rect.w,
            428.0,
            "the flexible title track gets the space left by the fixed tracks"
        );
        assert_eq!(
            stats.scroll.w, 500.0,
            "a clipped nowrap title must not enlarge the document"
        );
    }

    #[test]
    fn a_padded_grid_item_keeps_its_intrinsic_frame() {
        let (doc, root, _) = layout(
            "<div id=c><div id=n><div id=i></div></div></div>",
            "#c{display:grid;grid-template-columns:auto 1fr}#n{display:flex;width:fit-content;padding:8px}#i{width:26px;height:26px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "n").rect.w,
            42.0,
            "the intrinsic content and its padding must both survive measurement"
        );
    }

    #[test]
    fn a_block_flex_container_measures_its_row_for_an_auto_width_parent() {
        let (doc, root, _) = layout(
            "<div id=c><div id=n><div id=u><div id=a></div><div id=b></div></div></div></div>",
            "#c{display:flex;width:400px}#u{display:flex;flex-wrap:wrap}#a,#b{width:100px;height:20px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "n").rect.w,
            200.0,
            "the auto-width flex item must see both items on its row"
        );
    }

    #[test]
    fn a_flex_item_keeps_the_delegate_size_when_it_has_percentage_width() {
        let (doc, root, _) = layout(
            "<div id=c><div id=a><div id=child></div></div><div id=b></div></div>",
            "#c{display:flex;width:400px}#a{flex-grow:0;flex-shrink:0;flex-basis:100px;width:100%;height:20px}#child{width:100%;height:10px}#b{height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let child = by_id(&root, &doc, "child");
        assert_eq!(a.rect.w, 100.0, "the flex basis remains the used width");
        assert_eq!(
            child.rect.w, 100.0,
            "a percentage child resolves against the item, not the whole flex container"
        );
    }

    #[test]
    fn a_nested_flex_item_keeps_its_definite_percentage_height() {
        let (doc, root, _) = layout(
            "<div id=c><div id=f><div id=k><input id=i placeholder='Zoek in de site'></div></div></div>",
            "#c{display:flex;width:400px}#f{display:flex;flex:1;height:36px;line-height:36px}#k{display:flex;flex:1;height:100%}#i{box-sizing:border-box;flex:1;width:100%;height:100%;padding:4px 10px;border:0}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "f").rect.h, 36.0);
        assert_eq!(by_id(&root, &doc, "k").rect.h, 36.0);
        assert_eq!(
            by_id(&root, &doc, "i").rect.h,
            36.0,
            "the delegate's definite height must survive its intrinsic measurement"
        );
    }

    #[test]
    fn a_grid_item_placed_on_a_line_stands_where_the_line_puts_it() {
        // §Grid §8.3: `grid-row: 2` places the item's grid area at the second
        // row line, and the auto-placement algorithm gives it the first column
        // of that row. Before the placement reached the delegate every item
        // stood where the document order put it, whatever line it named.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px;grid-template-rows:20px 30px}#a{grid-row:2}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(0.0, 20.0, 60.0, 30.0),
            "the second row, the first column, stretched over both"
        );
    }

    #[test]
    fn a_grid_item_placed_out_of_order_keeps_its_place() {
        // §Grid §8.4/§8.5: `grid-area: 1 / 2` resolves row-start, column-start
        // and puts the item in the second column of the first row, while the
        // item after it — placed by neither — takes the first empty cell, the
        // first column of the first row. The explicit placement wins over the
        // document order for the item that wears it.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px}#a{grid-area:1 / 2;height:20px}#b{height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(
            a.rect,
            Rect::new(60.0, 0.0, 90.0, 20.0),
            "the second column"
        );
        assert_eq!(
            b.rect,
            Rect::new(0.0, 0.0, 60.0, 30.0),
            "the first empty cell the auto-placement leaves"
        );
    }

    #[test]
    fn a_grid_item_spanning_two_tracks_covers_both() {
        // §Grid §8.3: `grid-column: span 2` sets the start line to a span — the
        // item covers two tracks from wherever the algorithm puts it, which is
        // the first column here, so its grid area is the width of both.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px}#a{grid-column:span 2;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(0.0, 0.0, 150.0, 20.0),
            "60 + 90 of tracks"
        );
    }

    #[test]
    fn a_negative_grid_line_counts_back_from_the_end() {
        // §Grid §8.3: a negative line counts from the end edge of the explicit
        // grid. Two columns give three lines, counted from the end `-1`, `-2`,
        // `-3` — so `-2` is the line the last column starts at, and the item
        // stands in it rather than in the first.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px}#a{grid-column:-2;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(a.rect, Rect::new(60.0, 0.0, 90.0, 20.0), "the last column");
    }

    #[test]
    fn a_grid_item_named_a_line_stands_on_it() {
        // §Grid §7.2/§8.3: `[middle]` names the line between the two tracks,
        // and `grid-column-start: middle` places the item's start edge on it —
        // the second column, where the document order would have left it in
        // the first. The name reaches the delegate as a name, and the delegate
        // counts the lines wearing it at placement time.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:[first] 60px [middle] 90px [last]}#a{grid-column-start:middle;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(60.0, 0.0, 90.0, 20.0),
            "the line `middle` names, one track wide"
        );
    }

    #[test]
    fn a_grid_item_spanning_between_named_lines_covers_the_tracks_between() {
        // §Grid §8.3/§8.4: `grid-column: first / last` stands the item's area
        // on the two named edges — both tracks between them, the seam the
        // middle line wears no more a wall than it is in a grid that names
        // nothing.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:[first] 60px [middle] 90px [last]}#a{grid-column:first / last;height:20px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(0.0, 0.0, 150.0, 20.0),
            "60 + 90 of tracks, between the two names"
        );
    }

    #[test]
    fn a_grid_item_placed_in_a_named_area_sits_on_it() {
        // §Grid §7.3: `grid-area: main` is the name of the area the template
        // gives `main` — a lone name the delegate reads as the area's four
        // edges — so the item stands on the template's second row and second
        // column, stretched to the area, rather than where document order
        // would have left it in the first cell.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px;grid-template-rows:20px 40px;grid-template-areas:\"head head\" \"nav main\"}#a{grid-area:main}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(60.0, 20.0, 90.0, 40.0),
            "the area `main` wears: the second column's width and the second row's height"
        );
    }
    #[test]
    fn adjacent_grid_area_strings_keep_their_rows_without_whitespace() {
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px;grid-template-rows:20px 40px;grid-template-areas:\"head head\"\"nav main\"}#a{grid-area:main}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(60.0, 20.0, 90.0, 40.0),
            "the second row's second column, despite the minified strings"
        );
    }

    #[test]
    fn camel_case_grid_areas_place_each_item() {
        let (doc, root, _) = layout(
            "<div id=c><div id=spotlight></div><div id=leftContent></div><div id=rightContent></div></div>",
            "#c{display:grid;width:400px;grid-template-columns:minmax(0,1fr) 100px;grid-template-rows:20px 30px;grid-template-areas:\"spotlight rightContent\"\"leftContent rightContent\";gap:10px}#spotlight{grid-area:spotlight;height:20px}#leftContent{grid-area:leftContent;height:30px}#rightContent{grid-area:rightContent;height:40px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "spotlight").rect,
            Rect::new(0.0, 0.0, 290.0, 20.0)
        );
        assert_eq!(
            by_id(&root, &doc, "leftContent").rect,
            Rect::new(0.0, 30.0, 290.0, 30.0)
        );
        assert_eq!(
            by_id(&root, &doc, "rightContent").rect,
            Rect::new(300.0, 0.0, 100.0, 40.0)
        );
    }

    #[test]
    fn the_grid_template_shorthand_places_an_item_in_its_inline_area() {
        // §Grid §7.4: `grid-template` sets the rows, the columns and the areas in
        // one declaration — the area strings on the rows side, the tracks beside
        // them — so an item placed by a bare area name stands on the area the
        // shorthand wrote, exactly as the three longhands would have placed it.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template:'head head' 20px 'nav main' 40px / 60px 90px}#a{grid-area:main}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(60.0, 20.0, 90.0, 40.0),
            "the area `main` the shorthand wrote inline: the second column's width, the second row's height"
        );
    }

    #[test]
    fn an_area_wears_start_and_end_line_names_on_its_edges() {
        // §Grid §7.3.2: the area `main` wears the lines `main-start` and
        // `main-end` implicitly, on each of its edges — names that behave like
        // any other line name — so a placement written with them stands the
        // item on the area's own edges, one axis at a time or both together.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div></div>",
            "#c{display:grid;grid-template-columns:60px 90px;grid-template-rows:20px 40px;grid-template-areas:\"head head\" \"nav main\"}#a{grid-row:main-start / main-end;grid-column:main-start / main-end;width:10px;height:10px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            a.rect,
            Rect::new(60.0, 20.0, 10.0, 10.0),
            "the area's own four edges, named"
        );
    }

    #[test]
    fn auto_fill_counts_the_repetitions_the_container_fits() {
        // §Grid §7.2.3.2: `auto-fill` counts as many repetitions as fit the
        // container's own size without overflowing it — three 100px tracks in
        // 350px, a fourth needing 400. The count is the container's own, so it
        // is settled here, at layout, and not at parse. The items stretch to
        // their tracks, and the one placed in the third column stands at 200px
        // and 100px wide: the third repetition is counted and kept, empty as
        // it is — had the count come out two, that item would sit in an
        // implicit track as wide as its empty content.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;width:350px;grid-template-columns:repeat(auto-fill,100px)}#a{grid-column:1}#b{grid-column:3}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect.x, 0.0, "the first of the three tracks");
        assert_eq!(a.rect.w, 100.0, "stretched to its track");
        assert_eq!(b.rect.x, 200.0, "after two tracks");
        assert_eq!(
            b.rect.w, 100.0,
            "the third repetition, kept — an empty one among them"
        );
    }

    #[test]
    fn auto_fit_collapses_the_repetitions_no_item_lands_in() {
        // §Grid §7.2.3.2: `auto-fit` counts like `auto-fill` — three 100px
        // repetitions in 350px — but after placement the repetitions no item
        // lands in collapse to nothing, gutters and all: the second holds no
        // item, so the third's item stands where the collapsed track leaves
        // it, at 100px and not at the 200px its column number would put it.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;width:350px;grid-template-columns:repeat(auto-fit,100px)}#a{grid-column:1}#b{grid-column:3}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect.x, 0.0, "the first track, which holds an item");
        assert_eq!(
            b.rect.x, 100.0,
            "after the collapsed second track, not after two"
        );
        assert_eq!(b.rect.w, 100.0, "the third track, which holds an item");
    }

    #[test]
    fn auto_fill_counts_rows_the_container_fits() {
        // §Grid §7.2.3.2 on the block axis: the same counting against the
        // container's own height — three 50px rows in 150px. The items stretch
        // to their rows, and the one placed in the third stands as tall as a
        // counted row: had the count come out two, it would sit in an implicit
        // row as tall as its empty content.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:grid;height:150px;grid-template-rows:repeat(auto-fill,50px)}#a{grid-row:1}#b{grid-row:3}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(a.rect.y, 0.0, "the first row");
        assert_eq!(a.rect.h, 50.0, "stretched to its row");
        assert_eq!(b.rect.y, 100.0, "after two rows");
        assert_eq!(
            b.rect.h, 50.0,
            "the third repetition, counted from the height"
        );
    }

    #[test]
    fn fit_content_subgrid_uses_the_parent_axis_reference() {
        // The parent's 300px block size makes its fit-content limit 75px. The
        // subgrid spans that 75px row; it must not resolve the parent's 25%
        // against its own 75px height and shrink the track to 18.75px.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a><div id=content></div></div></div></div>",
            "#c{display:grid;width:200px;height:300px;grid-template-columns:100px;grid-template-rows:fit-content(25%)}#s{display:grid;grid-row:1;grid-template-rows:subgrid;overflow:hidden}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "s").rect.h, 75.0);
        assert_eq!(by_id(&root, &doc, "a").rect.h, 75.0);

        // With an auto-height parent, the intrinsic 100px content first makes
        // the reference 100px. The mixed limit is therefore 50px in both the
        // parent and the adopted track.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a><div id=content></div></div></div></div>",
            "#c{display:grid;width:200px;grid-template-columns:100px;grid-template-rows:fit-content(calc(25px + 25%))}#s{display:grid;grid-row:1;grid-template-rows:subgrid;overflow:hidden}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "s").rect.h, 50.0);
        assert_eq!(by_id(&root, &doc, "a").rect.h, 50.0);
        assert_eq!(by_id(&root, &doc, "c").rect.h, 100.0);

        // Ordinary percentages use the same parent context after Taffy's own
        // intrinsic percentage pass: 25% of 100px is a 25px adopted row.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a><div id=content></div></div></div></div>",
            "#c{display:grid;width:200px;grid-template-columns:100px;grid-template-rows:fit-content(25%)}#s{display:grid;grid-row:1;grid-template-rows:subgrid;overflow:hidden}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "s").rect.h, 25.0);
        assert_eq!(by_id(&root, &doc, "a").rect.h, 25.0);
        assert_eq!(by_id(&root, &doc, "c").rect.h, 100.0);
    }

    #[test]
    fn zero_percentage_fit_content_subgrid_defers_its_intrinsic_cap() {
        // A zero percentage is still a percentage for grid track sizing. While
        // the parent's block size depends on its tracks it is treated as auto,
        // so the 100px content gives the parent its intrinsic height first;
        // only the final layout applies the zero-pixel ceiling.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a><div id=content></div></div></div></div>",
            "#c{display:grid;width:200px;grid-template-columns:100px;grid-template-rows:fit-content(0%)}#s{display:grid;grid-row:1;grid-template-rows:subgrid;overflow:hidden}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 0.0);
        assert_eq!(by_id(&root, &doc, "s").rect.h, 0.0);
        assert_eq!(
            by_id(&root, &doc, "c").rect.h,
            100.0,
            "the intrinsic pass must not cap the adopted track to zero"
        );
    }

    #[test]
    fn zero_percentage_adopted_track_defers_its_intrinsic_cap() {
        // The same intrinsic-then-layout rule applies to an ordinary adopted
        // percentage track, not only to fit-content()'s limit.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a><div id=content></div></div></div></div>",
            "#c{display:grid;width:200px;grid-template-columns:100px;grid-template-rows:0%}#s{display:grid;grid-row:1;grid-template-rows:subgrid;overflow:hidden}#a{overflow:hidden}#content{width:100px;height:100px}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 0.0);
        assert_eq!(by_id(&root, &doc, "s").rect.h, 0.0);
        assert_eq!(
            by_id(&root, &doc, "c").rect.h,
            100.0,
            "the ordinary percentage must also remain auto during the intrinsic pass"
        );
    }

    #[test]
    fn a_subgrid_adopts_the_tracks_it_spans() {
        // §Grid §9: the subgrid's tracks are the parent's tracks over the span
        // it covers — "its track sizes are governed by the parent grid" — so
        // the two 100px tracks the item spans in the parent are the two the
        // subgrid's own items stand in, at 100px each, and the subgrid itself
        // is as wide as the two tracks it covers.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a></div><div id=b></div></div></div>",
            "#c{display:grid;grid-template-columns:100px 100px 100px}#s{display:grid;grid-column:1 / span 2;grid-template-columns:subgrid}#a{grid-column:1;height:20px}#b{grid-column:2;height:30px}",
            400.0,
        );
        let s = by_id(&root, &doc, "s");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(
            s.rect,
            Rect::new(0.0, 0.0, 200.0, 30.0),
            "the two tracks it spans, and the taller of its items"
        );
        assert_eq!(
            a.rect,
            Rect::new(0.0, 0.0, 100.0, 20.0),
            "the first adopted track"
        );
        assert_eq!(
            b.rect,
            Rect::new(100.0, 0.0, 100.0, 30.0),
            "the second, after the first"
        );
    }

    #[test]
    fn a_subgrid_wears_the_names_its_parent_wears() {
        // §Grid §9: the subgrid's lines automatically receive the line names
        // the parent's lines wear, and §7.2's `<line-name-list>` names its own
        // lines into the bargain — so a placement written with a name the
        // parent's template wore stands the subgrid's item on the line the
        // name stands on inside the subgrid, counting the subgrid's own lines
        // from its first (§9: numeric indices count starting from the first
        // line of the subgrid).
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a></div></div></div>",
            "#c{display:grid;grid-template-columns:[a] 100px [b] 100px [c]}#s{display:grid;grid-column:a / c;grid-template-columns:subgrid [x]}#a{grid-column:b;height:20px}",
            400.0,
        );
        let s = by_id(&root, &doc, "s");
        let a = by_id(&root, &doc, "a");
        assert_eq!(
            s.rect,
            Rect::new(0.0, 0.0, 200.0, 20.0),
            "the span the two named edges cover"
        );
        assert_eq!(
            a.rect,
            Rect::new(100.0, 0.0, 100.0, 20.0),
            "the line `b` names — the parent's second line, the subgrid's own second"
        );
    }

    #[test]
    fn a_subgrid_wears_the_gutters_its_parent_parts_its_tracks_by() {
        // §Grid §9: `normal` is the initial value of a gutter, and on a subgrid
        // the word is the parent grid's own gutters — the subgrid that writes
        // none parts its tracks by the parent's 20px, and its items sit where
        // the parent's tracks put them.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a></div><div id=b></div></div></div>",
            "#c{display:grid;grid-template-columns:100px 100px;column-gap:20px}#s{display:grid;grid-column:1 / span 2;grid-template-columns:subgrid}#a{grid-column:1;height:20px}#b{grid-column:2;height:20px}",
            400.0,
        );
        let s = by_id(&root, &doc, "s");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(s.rect.w, 220.0, "the parent's two tracks and its gutter");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 100.0, 20.0));
        assert_eq!(
            b.rect,
            Rect::new(120.0, 0.0, 100.0, 20.0),
            "after the first track and the gutter the subgrid wears"
        );
    }

    #[test]
    fn a_subgrid_that_writes_its_own_gutters_wears_them_as_written() {
        // §Grid §9 wears the gutters a subgrid writes as its own — the
        // centering the section asks of a subgrid whose gutters differ from
        // the parent's is the difference-as-margin arithmetic that keeps its
        // waiting, so the subgrid below parts its adopted tracks by its own
        // zero gutter and its second item stands at 100px inside the subgrid,
        // not at the 120px the parent's gutter would have put it — the drift
        // the margin arithmetic would have absorbed, written down here as the
        // boundary it is.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a></div><div id=b></div></div></div>",
            "#c{display:grid;grid-template-columns:100px 100px;column-gap:20px}#s{display:grid;grid-column:1 / span 2;grid-template-columns:subgrid;column-gap:0}#a{grid-column:1;height:20px}#b{grid-column:2;height:20px}",
            400.0,
        );
        let s = by_id(&root, &doc, "s");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(
            s.rect.w, 220.0,
            "the subgrid still covers the parent's span"
        );
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 100.0, 20.0));
        assert_eq!(
            b.rect,
            Rect::new(100.0, 0.0, 100.0, 20.0),
            "after the first track and the subgrid's own zero gutter"
        );
    }

    #[test]
    fn a_subgrid_without_a_parent_grid_keeps_the_initial_value() {
        // §Grid §7.2: where there is no parent grid, the used value is the
        // initial value — `none` — and the grid container is not a subgrid:
        // the box below wears the keyword under a block parent, answers for no
        // tracks, and lays out as the standalone grid it is left to be, its
        // items stacked in the implicit tracks auto-placement finds for them.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a></div><div id=b></div></div></div>",
            "#c{width:400px}#s{display:grid;grid-template-columns:subgrid;width:300px}#a{width:50px;height:20px}#b{width:70px;height:30px}",
            400.0,
        );
        let s = by_id(&root, &doc, "s");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(s.rect.w, 300.0, "the box's own width, a standalone grid's");
        assert_eq!(
            a.rect,
            Rect::new(0.0, 0.0, 50.0, 20.0),
            "the first of the implicit tracks"
        );
        assert_eq!(
            b.rect,
            Rect::new(0.0, 20.0, 70.0, 30.0),
            "below it, in the column auto-placement leaves"
        );
    }

    #[test]
    fn a_subgrid_turns_its_rows_too() {
        // §3.4: a subgrid can be subgridded in either axis or in both — the
        // rows below adopt the parent's two named rows, 30px and 50px, while
        // the columns answer for none of it and the items stand in the one
        // column the parent's template gives.
        let (doc, root, _) = layout(
            "<div id=c><div id=s><div id=a></div><div id=b></div></div></div>",
            "#c{display:grid;grid-template-columns:100px;grid-template-rows:30px 50px}#s{display:grid;grid-row:1 / span 2;grid-template-rows:subgrid}#a{grid-row:1;width:40px}#b{grid-row:2;width:60px}",
            400.0,
        );
        let s = by_id(&root, &doc, "s");
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(
            s.rect,
            Rect::new(0.0, 0.0, 100.0, 80.0),
            "the two adopted rows"
        );
        assert_eq!(
            a.rect,
            Rect::new(0.0, 0.0, 40.0, 30.0),
            "the first adopted row"
        );
        assert_eq!(
            b.rect,
            Rect::new(0.0, 30.0, 60.0, 50.0),
            "the second, after the first"
        );
    }

    #[test]
    fn a_subgrid_of_a_subgrid_adopts_the_tracks_its_parent_adopted() {
        // §9's chain runs as far as the placements reach: the middle box
        // adopts the parent's first two tracks, and the inner box — placed in
        // the middle box's second track — adopts the track the middle box
        // adopted, not the sheet's, which is a keyword and no list at all by
        // the time the inner box is answered for.
        let (doc, root, _) = layout(
            "<div id=c><div id=m><div id=n><div id=k></div></div></div></div>",
            "#c{display:grid;grid-template-columns:100px 100px 100px}#m{display:grid;grid-column:1 / span 2;grid-template-columns:subgrid}#n{display:grid;grid-column:2;grid-template-columns:subgrid;height:20px}#k{height:10px}",
            400.0,
        );
        let m = by_id(&root, &doc, "m");
        let n = by_id(&root, &doc, "n");
        let k = by_id(&root, &doc, "k");
        assert_eq!(
            m.rect,
            Rect::new(0.0, 0.0, 200.0, 20.0),
            "the two tracks it spans"
        );
        assert_eq!(
            n.rect,
            Rect::new(100.0, 0.0, 100.0, 20.0),
            "the middle box's second adopted track"
        );
        assert_eq!(
            k.rect,
            Rect::new(100.0, 0.0, 100.0, 10.0),
            "the one track the inner box adopted, stretched"
        );
    }

    #[test]
    fn grid_auto_flow_column_fills_columns_in_turn() {
        // §Grid §7.7: `grid-auto-flow: column` turns the auto-placement axis —
        // items fill each column in turn rather than each row. Two named rows
        // hold the first column, and the third item goes to the second.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div><div id=d></div></div>",
            "#c{display:grid;grid-template-columns:60px 60px;grid-template-rows:10px 10px;grid-auto-flow:column}#a{height:10px}#b{height:10px}#d{height:10px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        let d = by_id(&root, &doc, "d");
        assert_eq!(a.rect, Rect::new(0.0, 0.0, 60.0, 10.0), "the first column");
        assert_eq!(b.rect, Rect::new(0.0, 10.0, 60.0, 10.0), "below it");
        assert_eq!(
            d.rect,
            Rect::new(60.0, 0.0, 60.0, 10.0),
            "the second column, not a third row"
        );
    }

    #[test]
    fn a_flex_item_ignores_a_grid_placement() {
        // §Grid §8.3: the placement edges are a grid item's. A flex item that
        // carries one is laid out by §Flexbox in document order, the lines
        // reaching nowhere — a second authority on the same axis as the flex
        // algorithm, as a template on a flex row would be.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex}#a{grid-column:2;width:50px;height:20px}#b{width:70px;height:30px}",
            400.0,
        );
        let a = by_id(&root, &doc, "a");
        let b = by_id(&root, &doc, "b");
        assert_eq!(
            a.rect,
            Rect::new(0.0, 0.0, 50.0, 20.0),
            "still the first item"
        );
        assert_eq!(b.rect.x, 50.0, "packed after it as a flex row packs");
    }
}
