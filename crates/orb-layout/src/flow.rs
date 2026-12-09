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
//! Table layout, `word-break: break-all`, hyphenation and `vertical-align` beyond
//! `baseline`/`top`/`bottom`. Each is marked where it would go. A word too wide for its line does
//! break where `overflow-wrap` says it may, and the cut falls between characters: no cluster table
//! backs it, so a combining mark can be left off the letter it belongs to.
//! Of the replaced boxes a page writes, the formatter reads the picture's own size and
//! nothing else: `width` and `height` attributes are HTML's presentational hints rather
//! than style, and `srcset` and `<picture>` decide *which* picture a box holds, which is
//! a question an attribute-reading pass answers. *How* the picture a box holds fills the
//! box it was measured into is `object-fit`, and that is the painter's to answer.
//! Painting is a separate stage (`orb-paint`) but follows this crate:
//! hit testing and the display list order children by `PaintKey` — `order`, the
//! painting step, then `z-index` — and settle the stacking-context cases a box can
//! answer for on its own. What neither does yet is lift a `z-index` past the parent
//! that carries it, so a descendant cannot escape into a grandparent's sort.

use std::sync::Arc;

use orb_core::dom::{Document, NodeId};
use orb_core::geometry::{Edges, Pt, Rect, Sz};
use orb_core::layout::{BoxKind, LayoutBox, LineBox};
use orb_core::paint::ImageBits;
use orb_core::style::{
    Clear, ComputedStyle, Display, Float as CssFloat, FontSpec, Length, OverflowWrap, Position,
    ResolveCtx, TextAlign, WhiteSpace,
};
use rustc_hash::FxHashMap;

use crate::text::{FragMetrics, TextMeasurer};
use crate::tree::{BoxTree, FlowNode};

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

    /// The top a float dropped in at `y` lands on: below everything it would
    /// collide with, re-tested because sinking past one float can uncover another.
    fn place_y(&self, y: f32, h: f32) -> f32 {
        let mut y = y;
        for _ in 0..self.list.len() + 1 {
            let mut moved = false;
            for f in &self.list {
                if spans(f.rect, y, h) {
                    let below = f.rect.bottom();
                    if below > y {
                        y = below;
                        moved = true;
                    }
                }
            }
            if !moved {
                break;
            }
        }
        y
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

/// One layout pass over one box tree.
///
/// The containing block travels down the recursion in arguments rather than in a
/// stack, so the state here is only what resolving a length needs: the document
/// (for `<br>`), the box tree, the viewport and the root font-size.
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
    /// The interned `src`, looked up once per pass: a document with no `src` anywhere
    /// in it has no image to find, and asking the interner is cheaper than interning.
    attr_src: Option<orb_core::Atom>,
}

/// Lay out the styled document, in layer coordinates.
///
/// The viewport doubles as the initial containing block, so the returned box is
/// positioned exactly where the canvas draws it.
///
/// No picture is in hand: every replaced box on the page sizes itself as though its
/// image had not arrived, which is what [`layout_flow_with_images`] is for once it has.
pub fn layout_flow(doc: &Document, viewport: Sz, text: &mut TextMeasurer) -> (LayoutBox, FlowStats) {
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
        .unwrap_or_else(|| orb_core::style::FontSpec::default().size);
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
        attr_src: doc.lookup("src"),
    };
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
            pending.push(Pending { id, static_pt: Pt::new(icb.x, cursor) });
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
    let root = if roots.len() == 1 {
        roots.pop().unwrap().node
    } else {
        let union = roots
            .iter()
            .map(|p| p.rect)
            .fold(Rect::ZERO, |a, r| if a.is_empty() { r } else { a.union(&r) });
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
    let boxes = root.count();
    let line_boxes = root.count_lines();
    let scroll = Sz::new(root.rect.right().max(far), root.rect.bottom().max(low));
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
    use orb_core::style::BorderStyle as Bs;
    let keep = |w: f32, style: Bs| match style {
        Bs::None | Bs::Hidden => 0.0,
        _ => w,
    };
    let b = st.border_widths;
    Edges {
        top: keep(b.top, st.border_styles[0]),
        right: keep(b.right, st.border_styles[1]),
        bottom: keep(b.bottom, st.border_styles[2]),
        left: keep(b.left, st.border_styles[3]),
    }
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
        n.children
            .iter()
            .copied()
            .rev()
            .find(|&c| {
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
        let own = self.margin_of(&n.style, CB { x: 0.0, y: 0.0, w: cbw, h: None }).top;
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
        let cb = CB { x: 0.0, y: 0.0, w: cbw, h: None };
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
        let cb = CB { x: 0.0, y: 0.0, w: cbw, h: None };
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
    /// place them once its own rect is final.
    fn block_children(
        &mut self,
        text: &mut TextMeasurer,
        container: usize,
        cb: CB,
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
                pending.push(Pending { id, static_pt: Pt::new(cb.x, cursor) });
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
            if !node.is_block_level() {
                // Inline-level content: take the whole run and format it as one
                // anonymous block, whether or not the box tree pre-wrapped it.
                let mut end = i;
                while end < kids.len() {
                    let k = self.tree.node(kids[end]);
                    // An out-of-flow box takes no part in the line and, unlike a
                    // float or a block sibling, does not end it either: the line it
                    // was written into goes on as though it were not there (§9.4).
                    if !k.out_of_flow && (k.floats || k.is_block_level()) {
                        break;
                    }
                    end += 1;
                }
                let run = self.inline_container(
                    text,
                    container,
                    &kids[i..end],
                    cb,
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
            let placed = self.block_box(text, id, cb, UNSOLVED, cursor, floats, pending);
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
        let border = painted_borders(st);
        let padding = self.padding_of(st, cb);
        let margin = self.margin_of(st, cb);
        let border_box = st.box_sizing == orb_core::style::BoxSizing::BorderBox;
        let atomic = node.inline_level || node.floats || node.out_of_flow;
        let (fill_w, fill_h) = (solved.0.is_some(), solved.1.is_some());
        let h_extra = padding.horizontal() + border.horizontal();
        let v_extra = padding.vertical() + border.vertical();
        // Space left for the border box once the margins have taken their share.
        // A solved size has already had the margins and the insets taken out of the
        // containing block up in `place_oof`, so it *is* that space — charging the
        // margins again here would shrink the box a second time.
        let avail = solved.0.unwrap_or_else(|| (cb.w - margin.horizontal()).max(0.0));

        // --- width -----------------------------------------------------------
        let spec_w = st.width.resolve(&ctx);
        // The height belongs to the section below, but the width has to have heard of
        // it first: §CSS21 §10.3.2 gives a replaced box whichever dimension the page
        // left `auto` from the other one, through the picture's ratio — so `{height:
        // 4px}` on a 2:1 picture is an 8px-wide box, not a natural-size one.
        let fixed_h = len_v(&st.height, &ctx)
            .map(|h| if border_box { (h - v_extra).max(0.0) } else { h.max(0.0) });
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
        let content_w = match spec_w {
            Some(w) if border_box => (w - h_extra).max(0.0),
            Some(w) => w.max(0.0),
            // Both edges resolved: the width the caller solved out of them, and
            // its decorations are already inside that figure.
            None if fill_w => (solved.0.unwrap_or(0.0) - h_extra).max(0.0),
            // A box with a picture in hand takes its width from the picture rather than
            // from the line it fills or the content it wraps (§10.3.2) — the figure
            // shrink-to-fit reaches through `content_widths`, arrived at directly
            // because a settled height has to come into it here. Nothing clamps it: an
            // image wider than the block it was written in overflows that block, which
            // is what CSS does with one and what `max-width: 100%` is for.
            None if picture_w.is_some() => picture_w.unwrap_or(0.0),
            // Shrink-to-fit (§10.3.5): floats, atomic inlines and absolutely
            // positioned boxes wrap their content instead of filling the line.
            None if atomic => (self.intrinsic_width(text, id, avail) - h_extra).clamp(0.0, avail),
            // §10.3.3: `width: auto` on a block fills the containing block
            // *after* its own border and padding have taken their share.
            None => (avail - h_extra).max(0.0),
        };
        // `min-width`/`max-width` bracket the same dimension `width` was written
        // against, so under `box-sizing: border-box` they come down to the content
        // box with the decorations too (§10.4).
        let content_w = clamp(
            content_w,
            st.min_width.resolve(&ctx).map(|w| bound(w, h_extra, border_box)),
            st.max_width.resolve(&ctx).map(|w| bound(w, h_extra, border_box)),
        );

        // Used horizontal margins: an `auto` absorbs the leftover, which is how
        // `margin-inline: auto` centres a block.
        let outer = content_w + h_extra;
        let (ml, mr) = self.used_h_margins(id, avail, outer, margin, atomic);
        let x = cb.x + ml;

        // --- height ----------------------------------------------------------
        // `NAN` marks an auto height, settled by the children once they are in.
        let mut content_h = match fixed_h {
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
        };

        let child_cb = CB {
            x: x + border.left + padding.left,
            y: border_y + border.top + padding.top,
            w: content_w,
            h: if content_h.is_nan() { None } else { Some(content_h) },
        };
        // --- children --------------------------------------------------------
        // A flex or grid container keeps its own vocabulary: handed to
        // `crate::taffy`. Until then its children stack as plain blocks, which
        // keeps the rest of the page sane around them.
        // A nested formatting context keeps its floats to itself: they push its
        // own lines aside, but must not reach out and move the lines of an outer
        // context (§9.4.1). A BFC root therefore starts a fresh list, which its
        // own height then goes on to contain.
        let mut nested = Floats::default();
        let inner_floats = if node.bfc_root { &mut nested } else { floats };
        let mut run = self.block_children(text, id, child_cb, inner_floats, pending);
        if !self.propagates_bottom(node) {
            // Nothing lets the last child's margin escape, so it lands inside us.
            run.height += run.last_bottom;
        }
        if content_h.is_nan() {
            content_h = run.height;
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
        // negative (§CSS-Overflow-3 §6.6.1).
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
            baseline: run.baseline.map(|b0| border.top + padding.top + b0 - border_y),
            max_bottom: if st.clips() { rect.bottom() } else { rect.bottom().max(run.max_bottom) },
            max_right: if st.clips() { rect.right() } else { rect.right().max(run.max_right) },
            node: b,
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
    /// wrote: a `src` that is empty, or absent, or not in the store is no picture.
    /// Nothing here reads `width`/`height` attributes — HTML treats those as
    /// presentational hints, and this engine has no attribute-driven style.
    fn picture(&self, id: usize) -> Option<&Arc<ImageBits>> {
        let node = self.tree.node(id);
        if !node.replaced {
            return None;
        }
        let (src, atom) = (node.node?, self.attr_src?);
        let raw = self.doc.attr(src, atom)?.trim();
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
    /// one the box moves the other way. `auto` insets mean no shift.
    fn relative_offsets(&self, id: usize, cb: CB) -> (f32, f32) {
        let st = &self.tree.node(id).style;
        if matches!(st.position, Position::Absolute | Position::Fixed) {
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
        Length::Calc { px, percent } if percent != 0.0 => {
            ctx.containing_h.map(|h| px + percent * h)
        }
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
    /// Text with no break opportunity inside — usually one word, always measured.
    Word {
        owner: usize,
        chain: Vec<usize>,
        s: Arc<String>,
        w: f32,
        asc: f32,
        desc: f32,
    },
    /// A space between words. `hard` ones (`white-space: pre`) never collapse and
    /// never hang off the end of a line.
    Space { w: f32, hard: bool },
    /// A forced break: `<br>`, or a newline the `white-space` value keeps.
    Break,
    /// A box that behaves like a glyph but has its own formatting context:
    /// `inline-block` or a replaced element.
    Atomic { owner: usize, chain: Vec<usize> },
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
            let Some(raw) = node.text.as_ref() else { return };
            self.tokenize(raw, st, id, chain, text, out);
            return;
        }
        if self.is_break(id) {
            // `<br>` generates no box of its own: it simply ends the line it is
            // sitting on, and the line breaker takes it from there.
            out.push(Atom::Break);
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
        } else if !node.is_block_level() {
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
                    out.push(Atom::Break);
                } else if c != '\r' || chars.peek() != Some(&'\n') {
                    // A collapsible run becomes one opportunity, and consecutive
                    // ones are pointless: the line breaker drops a space that has
                    // nothing in front of it.
                    let already = matches!(out.last(), Some(Atom::Space { hard: false, .. }));
                    if !collapses || !already {
                        out.push(Atom::Space {
                            w: text.width(" ", &st.font),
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

    /// Emit the word accumulated so far, measured as one unbreakable run.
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
        let s: Arc<String> = Arc::new(std::mem::take(word));
        let m = text.measure(&s, &st.font);
        out.push(Atom::Word {
            owner,
            chain: chain.to_vec(),
            s,
            w: m.w,
            asc: m.ascent,
            desc: m.descent,
        });
    }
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
}

/// An inline element opened on the current line, collecting its fragments.
struct Frame {
    id: usize,
    rect: Option<Rect>,
    children: Vec<LayoutBox>,
}

impl Frame {
    fn new(id: usize) -> Frame {
        Frame { id, rect: None, children: Vec::new() }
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
        Atom::Space { .. } | Atom::Break | Atom::Float(_) | Atom::Oof(_) => &[],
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
/// (§CSS-TEXT-3 §5.2), and an atom that is not a word has less. The head's metrics come back with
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
    let (owner, chain, s) = match &atoms[at] {
        Atom::Word {
            owner, chain, s, ..
        } => (*owner, chain.clone(), s.clone()),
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
    let piece = |s: Arc<String>, m: FragMetrics, chain: Vec<usize>| Atom::Word {
        owner,
        chain,
        s,
        w: m.w,
        asc: m.ascent,
        desc: m.descent,
    };
    atoms.splice(
        at..at + 1,
        [
            piece(head_s, head_m, chain.clone()),
            piece(tail_s, tail_m, chain),
        ],
    );
    Some((head_m.w, head_m.ascent, head_m.descent))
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
                pending.push(Pending { id: kid, static_pt: Pt::new(cb.x, y) });
                continue;
            }
            self.atomize(text, kid, &mut chain, &mut atoms);
        }

        let st = &self.tree.node(container).style;
        let strut = text.line_metrics(&st.font);
        let align = st.text_align;
        // `text-indent` is already computed to an absolute length.
        let indent = st.text_indent;
        let wraps = st.white_space.wraps();
        // `overflow-wrap`: whether a word too wide for its line may be cut, and at what point.
        let breaks = st.overflow_wrap;

        let mut boxes: Vec<LayoutBox> = Vec::new();
        let mut lines: Vec<LineBox> = Vec::new();
        let mut baseline: Option<f32> = None;
        let mut cursor = y;
        let mut max_right = cb.x;
        let mut max_bottom = cursor;
        let mut i = 0usize;
        let mut line_no = 0usize;

        // A run of nothing but collapsible space leaves nothing behind once the
        // breaker has had it, and an empty line box would be a strut-tall gap with
        // no glyph in it — so no line box is generated at all (§9.4.2). A preserved
        // space, a forced break, an atomic box or a word all make the line real.
        if atoms.iter().all(|a| matches!(a, Atom::Space { hard: false, .. })) {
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
                    Atom::Break => {
                        i += 1;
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
                    Atom::Word { owner, w, asc: a, desc: d, .. } => {
                        let (w, a, d, owner) = (*w, *a, *d, *owner);
                        let too_wide = x + w > line_x + line_w + 0.5;
                        // Which word `overflow-wrap` lets be cut here. `break-word` cuts only a
                        // word no line of this width would hold, so one that merely does not fit
                        // what is left of *this* line still moves whole to the next; `anywhere`
                        // sees a break opportunity between every two characters and so cuts where
                        // the line runs out (§CSS-TEXT-3 §5.2).
                        let may_cut = too_wide
                            && wraps
                            && match breaks {
                                OverflowWrap::Normal => false,
                                OverflowWrap::BreakWord => w > line_w + 0.5,
                                OverflowWrap::Anywhere => true,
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
                                frags.push(Frag {
                                    atom: i,
                                    x,
                                    w: hw,
                                    asc: ha,
                                    desc: hd,
                                    atomic: None,
                                });
                                asc = asc.max(ha);
                                desc = desc.max(hd);
                                x += hw;
                                i += 1;
                                break;
                            }
                        }
                        // Nothing here will cut it: the word rides over the edge of the line,
                        // which is what `overflow-wrap: normal` asks for.
                        frags.push(Frag { atom: i, x, w, asc: a, desc: d, atomic: None });
                        asc = asc.max(a);
                        desc = desc.max(d);
                        x += w;
                        i += 1;
                    }
                    Atom::Atomic { owner, .. } => {
                        let owner = *owner;
                        let (w, h, base) =
                            self.measure_atomic(text, owner, (line_x + line_w - x).max(0.0), pending);
                        let b = base.unwrap_or(h);
                        if x + w > line_x + line_w + 0.5 && wraps && !frags.is_empty() {
                            break;
                        }
                        frags.push(Frag {
                            atom: i,
                            x,
                            w,
                            asc: b,
                            desc: (h - b).max(0.0),
                            atomic: Some((owner, h)),
                        });
                        asc = asc.max(b);
                        desc = desc.max((h - b).max(0.0));
                        x += w;
                        i += 1;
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
                        let fy = if frags.is_empty() { cursor } else { cursor + asc + desc };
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
                        pending.push(Pending { id: *id, static_pt: Pt::new(x, cursor) });
                        i += 1;
                    }
                }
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
                let r = Rect::new(
                    f.x + shift,
                    cursor + asc - f.asc,
                    f.w,
                    (f.asc + f.desc).max(0.0),
                );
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
            line_no += 1;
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

    /// `<br>` is an inline element that generates no box of its own and forces a
    /// break instead.
    fn is_break(&self, id: usize) -> bool {
        let node = self.tree.node(id);
        let Some(&nid) = node.node.as_ref() else { return false };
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
        let cb = CB { x: 0.0, y: 0.0, w, h: None };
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
        let cb = CB { x: target.x, y: target.y, w: target.w, h: None };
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
        let mut p =
            self.block_box(text, id, cb, UNSOLVED, y + m.top, &mut Floats::default(), pending);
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
            let x = if left { cb.x + l + m.left } else { cb.x + cb.w - r - p.rect.w - m.right };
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
        floats.push(if left { CssFloat::Left } else { CssFloat::Right }, claimed);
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
            CB { x: 0.0, y: 0.0, w: cb.w, h: cb.h },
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
        let cb = CB { x: 0.0, y: 0.0, w: avail, h: None };
        let deco =
            self.padding_of(&node.style, cb).horizontal() + painted_borders(&node.style).horizontal();
        ((min_c + deco).max(avail)).min(max_c + deco).max(0.0)
    }

    /// The min-content and max-content widths of a box's *content* box, the pair
    /// shrink-to-fit and `min-content` are built from.
    ///
    /// For a block that is the widest of its children (a block's width does not
    /// depend on its siblings), and for an inline run the sum for max-content
    /// against the widest single atom for min-content — a line break can only
    /// happen between atoms, never inside one, unless `overflow-wrap: anywhere`
    /// says the word itself may be cut, which is the one thing that value does
    /// here that `break-word` does not. A replaced element answers with its
    /// picture's own width, or with nothing at all while the picture is still on the
    /// wire — there is no intrinsic size to know without the image itself.
    fn content_widths(&self, text: &mut TextMeasurer, id: usize, avail: f32) -> (f32, f32) {
        let node = self.tree.node(id);
        let st = &node.style;
        if node.is_text() {
            let raw = node.text.as_ref().map(|s| s.as_str()).unwrap_or("");
            let full = text.measure(raw, &st.font).w;
            // `anywhere` is the value that reaches in here: a run it lets be cut
            // anywhere is only as wide as its widest character, so a box sized to its
            // content may be that narrow. `break-word` keeps the word whole for
            // sizing, and text that is not allowed to wrap offers no cut at all.
            let anywhere = st.overflow_wrap == OverflowWrap::Anywhere && st.white_space.wraps();
            let min = text.min_content_width(raw, &st.font, anywhere);
            return (min.min(full), full);
        }
        let cb = CB { x: 0.0, y: 0.0, w: avail, h: None };
        if let Some(w) = st.width.resolve(&self.ctx(st, cb)) {
            return (w, w);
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
            let extra = self.padding_of(st, cb).horizontal() + painted_borders(st).horizontal();
            let ctx = self.ctx(st, cb);
            let border_box = st.box_sizing == orb_core::style::BoxSizing::BorderBox;
            let w = clamp(
                w,
                st.min_width.resolve(&ctx).map(|v| bound(v, extra, border_box)),
                st.max_width.resolve(&ctx).map(|v| bound(v, extra, border_box)),
            );
            return (w, w);
        }
        let deco = self.padding_of(st, cb).horizontal() + painted_borders(st).horizontal();
        let (mut block_min, mut block_max) = (0.0f32, 0.0f32);
        let (mut inline_min, mut inline_max) = (0.0f32, 0.0f32);
        for i in 0..node.children.len() {
            let c = node.children[i];
            let cn = self.tree.node(c);
            if cn.out_of_flow {
                continue;
            }
            let cst = &cn.style;
            let extra = self.padding_of(cst, cb).horizontal()
                + painted_borders(cst).horizontal()
                + self.margin_of(cst, cb).horizontal();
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
        ((block_min.max(inline_min) + deco).max(0.0), (block_max.max(inline_max) + deco).max(0.0))
    }
}





// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use orb_css::{StyleEngine, Stylesheet};

    /// The reset every test wants: none of the UA sheet's margins or padding in
    /// the way, so the numbers below are the formatting model's doing alone.
    const RESET: &str = "html,body,div,p,span,pre{margin:0;padding:0;border:0}";

    /// Parse, style and lay out `html` in a viewport `w` wide.
    fn layout(html: &str, css: &str, w: f32) -> (Document, LayoutBox, FlowStats) {
        let mut doc = orb_html::parse(html).doc;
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
        out.iter().position(|n| *n == want)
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
        assert_eq!(depth(&root, &doc, "f", 10.0, 10.0), 0, "the float is what is on top");
        assert_eq!(depth(&root, &doc, "box", 10.0, 10.0), 1, "the block is behind it");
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
        assert_eq!(depth(&root, &doc, "rel", 10.0, 10.0), 0, "the positioned box is on top");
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
        assert_eq!(l.rect, f.rect, "the float was pulled up over the inline box");
        assert_eq!(depth(&root, &doc, "l", 10.0, 5.0), 0, "the inline is over the float");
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
        assert_eq!(depth(&root, &doc, "a", 10.0, 10.0), 0, "`#a` wins despite being first");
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
        assert_eq!(depth(&root, &doc, "box", 10.0, 10.0), 0, "the flow is over the negative box");
        assert!(depth(&root, &doc, "neg", 10.0, 10.0) > 0, "`#neg` sits at the back");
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
        assert_eq!(depth(&root, &doc, "box", 10.0, 10.0), 0, "the parent paints over its own negative child");
        assert!(depth(&root, &doc, "neg", 10.0, 10.0) > 1, "`#neg` is behind everything that paints over it");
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
        assert_eq!(depth(&root, &doc, "neg", 10.0, 10.0), 0, "`#neg` is what the click lands on");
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
        assert_eq!(depth(&root, &doc, "box", 10.0, 10.0), 0, "the wrapper takes the click it paints over");
        assert!(depth(&root, &doc, "neg", 10.0, 10.0) > 1, "`#neg` is behind the wrapper it sank under");
    }

    #[test]
    fn the_flex_item_with_the_larger_order_takes_the_click() {
        // Flex items are one sorted run and `order` leads it, so the item the markup
        // wrote first is the one on top where the two overlap. Flex layout itself is
        // still delegated elsewhere, so the overlap here comes from a negative
        // margin — the ordering rule only reads the container's `display`.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;width:60px;height:20px}\
             #a{width:30px;height:20px;order:2}#b{width:30px;height:20px;margin-top:-20px}",
            400.0,
        );
        assert_eq!(
            by_id(&root, &doc, "a").rect,
            by_id(&root, &doc, "b").rect,
            "both items cover the same ground"
        );
        assert_eq!(depth(&root, &doc, "a", 10.0, 10.0), 0, "the larger `order` is on top");
        assert_eq!(depth(&root, &doc, "b", 10.0, 10.0), 1);
    }

    #[test]
    fn a_flex_item_stacks_on_its_z_index_alone() {
        // In block flow a `static` box's `z-index` is ignored; a flex item's is not,
        // so `#a` beats the item written after it without being positioned.
        let (doc, root, _) = layout(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;width:60px;height:20px}\
             #a{width:30px;height:20px;z-index:1}#b{width:30px;height:20px;margin-top:-20px}",
            400.0,
        );
        assert_eq!(depth(&root, &doc, "a", 10.0, 10.0), 0, "`z-index` stacked the static item");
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
        let (doc, root, _) =
            layout("<p id=a></p><p id=b></p>", "#a,#b{height:10px;margin:20px 0}", 400.0);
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
        let (doc, root, _) =
            layout("<div id=a>x</div>", "#a{width:100px;padding:10px;border:5px solid black}", 400.0);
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
            (by_id(&root, &doc, "i").rect.x, by_id(&root, &doc, "i").rect.y),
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
            (by_id(&root, &doc, "i").rect.x, by_id(&root, &doc, "i").rect.y),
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
            assert!(line.rect.w <= 60.0, "line overflows its box: {:?}", line.rect);
        }
        assert_eq!(d.rect.h, 20.0 * d.lines.len() as f32);
        // Each word fragment also carries the line it landed on, so the pass
        // counts more line boxes than the block has.
        assert!(stats.line_boxes >= d.lines.len());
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
        assert_eq!((by_id(&root, &doc, "a").rect.x, by_id(&root, &doc, "a").rect.y), (50.0, 200.0));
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
        assert!(made_up.is_empty(), "generated boxes among {:?}", box_tags(o));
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
        assert_eq!(anon.kind, BoxKind::Anonymous, "generated, not merely unlabelled");
        assert!(!anon.is_element(), "and so nothing to paint, clip or stack of its own");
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
        assert_eq!(wrapper.kind, BoxKind::Anonymous, "generated, not merely unlabelled");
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

    /// How wide `s` is at the font size a page gets when nothing is said about its font — measured
    /// by the same measurer layout measures with, so a test can put a box between two widths
    /// instead of guessing what the font on this machine will make of the word.
    fn width_of(s: &str) -> f32 {
        let mut text = TextMeasurer::new();
        text.width(s, &FontSpec::default())
    }

    /// A word too wide for the line it stands on is the case `overflow-wrap` was written for. Left
    /// at `normal` it rides over the edge of the box; told `break-word` it is cut at the point the
    /// line runs out, and the pieces go down the page instead of across it (§CSS-TEXT-3 §5.2).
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
    /// leaves a piece of it behind (§CSS-TEXT-3 §5.2).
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
    /// box sized to its content has not run out of anything (§CSS-TEXT-3 §5.2).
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
        assert!(word_w > 60.0, "the word must not fit the box it is written in");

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
        assert_eq!(whole_word_lines, 1, "nothing cut in a box as wide as its word");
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
        assert!(one_letter_lines > 1, "the word is cut inside it: {one_letter_lines} lines");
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
        assert_eq!((lines.lines[0].rect.x, lines.lines[0].rect.w), (50.0, 290.0));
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
        assert_eq!((f.rect.x, f.rect.y, f.rect.w, f.rect.h), (0.0, 20.0, 40.0, 30.0));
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
        assert_eq!((a.rect.x, a.rect.y, a.rect.w, a.rect.h), (120.0, 60.0, 30.0, 10.0));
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
        assert!((i.rect.right() - (run[1].x + run[1].w)).abs() < 0.01, "{run:?}");
        assert!(i.rect.w < 60.0, "{:?}", i.rect);
        assert_eq!(line_owner(d).expect("line boxes").lines.len(), 1);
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
        assert_eq!((i.rect.x, i.rect.y, i.rect.w, i.rect.h), (5.0, 5.0, 220.0, 120.0));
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
        let (p, a, b) = (by_id(&root, &doc, "p"), by_id(&root, &doc, "a"), by_id(&root, &doc, "b"));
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
        assert_eq!((lines.lines[0].rect.x, lines.lines[0].rect.w), (75.0, 160.0));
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
    fn calc_mixes_pixels_and_a_vertical_percent() {
        let (doc, root, _) = layout(
            "<div id=o><div id=a></div><div id=b></div></div>",
            "#o{height:200px}#a{height:calc(50% + 10px)}#b{height:10px;min-height:calc(50% - 20px)}",
            400.0,
        );
        assert_eq!(by_id(&root, &doc, "a").rect.h, 110.0);
        assert_eq!(by_id(&root, &doc, "b").rect.h, 80.0);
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
        // and so does reaching past the port's far edge (§CSS-Overflow-3 §6.6.1).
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
        assert!(!clicked(&root, &doc, "w", 10.0, 40.0), "the parent does not reach that far");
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
        assert!(!clicked(&root, &doc, "l", 10.0, 35.0), "hidden past the port");
        assert!(clicked(&root, &doc, "p", 10.0, 35.0), "its border still takes the click");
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
        assert!(!clicked(&root, &doc, "l", 10.0, 30.0), "past the inner port");
        assert!(
            !clicked(&root, &doc, "q", 10.0, 30.0),
            "`#q` ends at 20; only `#p` is painted at 30"
        );
        assert!(clicked(&root, &doc, "p", 10.0, 30.0), "and `#p` is painted there");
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
            let (doc, root, _) =
                layout("<div id=i><div id=f></div></div><div id=n></div>", &css, 400.0);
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
        assert_eq!(f.rect.y, 20.0, "the float did not drop below the line it came from");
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
        let (doc, root, _) =
            layout("<div id=c><span id=s>one</span></div>", "#s{overflow:hidden}", 400.0);
        let s = by_id(&root, &doc, "s");
        assert_eq!(s.kind, BoxKind::Inline);
        assert_eq!(s.scroll_height, 0.0, "a plain inline is not a scroll container");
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
        assert_eq!(by_id(&root, &doc, "w").rect.w, 210.0, "`calc(50% + 10px)` of 400");
        assert_eq!(by_id(&root, &doc, "m").rect.x, 190.0, "`calc(50% - 10px)` of 400");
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
                rgba: Arc::new(vec![0; (w as usize) * (h as usize) * 4]),
                src: "p.png".to_string(),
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
        let mut doc = orb_html::parse(html).doc;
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
        assert!(i.image.is_some(), "and the bits travel with the box that painted them");

        // The same page before the picture arrives: no size to take, and nothing
        // invented for the sake of filling the space.
        let waiting = laid_out("<p><img id=i src=p.png></p>", "", 400.0, &Images::default());
        let i = by_id(&waiting.1, &waiting.0, "i");
        assert_eq!((i.rect.w, i.rect.h), (0.0, 0.0), "a picture on the wire is no size");
        assert!(i.image.is_none());

        // A `src` the store has nothing for — a 404, a typo — is the same empty box.
        let missing = laid_out("<p><img id=i src=gone.png></p>", "", 400.0, &picture(20, 10));
        assert_eq!(by_id(&missing.1, &missing.0, "i").rect.w, 0.0);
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
        assert_eq!((i.rect.w, i.rect.h), (24.0, 14.0), "the picture plus its padding");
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
        assert_eq!((i.rect.w, i.rect.h), (20.0, 10.0), "the picture's size, not the paragraph's");
        assert_eq!(stats.scroll.w, 20.0, "the page grew to what it holds, so it can scroll");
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
        assert_eq!((i.rect.w, i.rect.h), (6.0, 3.0), "the block's width, the picture's 2:1");

        // The other end of the same clamp, so a picture smaller than the room it was
        // written in can be pulled up to it without losing the ratio.
        let (doc, root) = laid_out(
            "<p><img id=i src=p.png style=\"min-width:30px\"></p>",
            "",
            400.0,
            &picture(20, 10),
        );
        let i = by_id(&root, &doc, "i");
        assert_eq!((i.rect.w, i.rect.h), (30.0, 15.0), "the floor the page set, the ratio kept");

        // Both of them on an *inline* picture, which is the usual case and the one the
        // line breaker measures: it asks for the picture's intrinsic width, so the
        // bounds have to be inside that answer or the box is placed past them and
        // clamped only afterwards.
        for (css, want) in [("max-width:100%", (6.0, 3.0)), ("min-width:30px", (30.0, 15.0))] {
            let html = format!("<p><img id=i src=p.png style=\"{css}\"></p>");
            let (doc, root) = laid_out(&html, "", 6.0, &picture(20, 10));
            let i = by_id(&root, &doc, "i");
            assert_eq!((i.rect.w, i.rect.h), want, "the same clamp, on the line: {css}");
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
        assert_eq!(shown_words(&root, &doc, "f"), ["typed", "in"], "the value is written in the field");
        assert_eq!(shown_words(&root, &doc, "b"), ["Go"], "a button says what it is for");
        assert_eq!(shown_words(&root, &doc, "t"), ["a", "note"], "a textarea shows the note it holds");
        for id in ["f", "b", "t"] {
            let b = by_id(&root, &doc, id);
            assert!(b.rect.w > 0.0 && b.rect.h > 0.0, "#{id} is a box the reader can see");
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
        assert!(!words.contains('h') && !words.contains('2'), "never the word itself: {words}");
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
        assert_eq!(shown_words(&root, &doc, "a"), ["one"], "no `type` written is a text field");
        assert_eq!(shown_words(&root, &doc, "b"), ["two"], "an empty `type` is that field again");
        assert_eq!(shown_words(&root, &doc, "c"), ["three"], "`TEXT` is the keyword, not a new name");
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
        assert_eq!(shown(&root, &doc, "c"), "", "a checkbox holds a tick, not the word `on`");
        assert_eq!(shown(&root, &doc, "r"), "", "nor does a radio print which group it is in");
        let c = by_id(&root, &doc, "c");
        assert!(c.rect.w > 0.0 && c.rect.h > 0.0, "and it is still a box the reader can see");
        assert!(
            find(&root, node_of(&doc, "h")).is_none(),
            "a hidden field generates no box for a press or a ring to land on"
        );
    }

    /// Everything inside a table used to reach this engine as nothing at all. The rows of a table are
    /// wrapped in a `<tbody>` the parser writes rather than one the page wrote, and the user-agent sheet
    /// had no rule for it, so it computed the initial `display: inline` — and a block inside an inline is
    /// something no formatting context takes, which cost the subtree under it every word it had. There is
    /// still no table layout: a row group, a row and a cell are each laid out as a block, so the cells of
    /// one row come out under each other. What this holds onto is the part that matters — the words are
    /// on the page, and where they are stacked is a thing a later engine can change.
    #[test]
    fn a_table_lays_its_cells_out_as_the_stack_it_falls_back_to() {
        let (doc, root, _) = layout(
            "<table id=t><tr><td id=a>first</td><td id=b>second</td></tr><tr><td id=c>below</td></tr></table>",
            "",
            200.0,
        );
        assert_eq!(shown(&root, &doc, "a"), "first");
        assert_eq!(shown(&root, &doc, "b"), "second");
        assert_eq!(shown(&root, &doc, "c"), "below");

        let a = by_id(&root, &doc, "a").rect;
        let b = by_id(&root, &doc, "b").rect;
        let c = by_id(&root, &doc, "c").rect;
        assert!(b.y >= a.y + a.h, "the cells of one row stack, nothing having measured the columns: {a:?} {b:?}");
        assert!(c.y >= b.y + b.h, "the next row is under the first: {b:?} {c:?}");
        assert_eq!((a.x, a.w), (0.0, 200.0), "a cell with no column to fit is as wide as the table");
        assert!(
            by_id(&root, &doc, "t").rect.h >= a.h + b.h + c.h,
            "and the table is as tall as the stack it holds"
        );
    }

}
