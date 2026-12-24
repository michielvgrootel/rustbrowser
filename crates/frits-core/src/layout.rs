//! Layout tree types shared between `frits-layout` (producer), `frits-paint` and
//! `frits-engine` (consumers), plus hit-testing that link clicking needs.

use crate::color::Color;
use crate::dom::NodeId;
use crate::geometry::{Pt, Rect, Sz};
use crate::paint::ImageBits;
use crate::style::{BorderStyle, ComputedStyle, Float, ObjectPosition, Position};
use std::sync::Arc;

/// What kind of box a node became after layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxKind {
    /// Block-level container (block, flow-root, flex/grid container).
    Block,
    /// Anonymous block invented for mixed inline/block content.
    Anonymous,
    /// Inline box group (a line's worth of inline content).
    Inline,
    /// Flex or grid container delegated to taffy.
    FlexOrGrid,
    /// Replaced element (`<img>`, `<video>` poster, `<canvas>`).
    Replaced,
    /// Inline text box.
    Text,
    /// Out-of-flow box (absolute/fixed).
    OutOfFlow,
}

/// One line of inline content: its rectangle plus baseline offset from `rect.y`.
#[derive(Clone, Copy, Debug)]
pub struct LineBox {
    pub rect: Rect,
    pub baseline: f32,
}

/// A laid-out box. `rect` is the border box in *layer* coordinates (i.e. the
/// document's coordinate space, not the viewport), so scrolling is a single
/// translation at paint time.
#[derive(Debug)]
pub struct LayoutBox {
    /// Owning DOM node; `None` for anonymous boxes.
    pub node: Option<NodeId>,
    /// Whether this is the document root. Its overflow port is the viewport, not a clip in the
    /// page's layer coordinates; paint and hit testing use that distinction when scrolling.
    pub document_root: bool,
    pub kind: BoxKind,
    pub rect: Rect,
    /// Resolved margin / border / padding offsets from `rect`.
    pub margin: Rect,
    pub padding: Rect,
    pub border: Rect,
    pub style: Option<Arc<ComputedStyle>>,
    pub children: Vec<LayoutBox>,
    pub lines: Vec<LineBox>,
    /// Text this box directly renders (leaf inline boxes only).
    pub text: Option<Arc<String>>,
    /// The picture a replaced box draws, when the one its `src` named has arrived.
    /// `None` for every other box, and for a replaced box whose image is missing,
    /// still on the wire, or would not decode — which is also why layout hands it
    /// over rather than the display list: the picture decides the box's size, and
    /// the walk that paints has no document to read the `src` out of.
    pub image: Option<Arc<ImageBits>>,
    /// How far the content of a clipping box reaches, measured from the top edge
    /// of its scroll port and never less than the port itself. Zero when the box
    /// lets its overflow through, so `scroll_height - border.h` is the offset a
    /// scroll clamps to and it cannot come out negative (§CSS-OVERFLOW-3 §2.2).
    pub scroll_height: f32,
    /// The horizontal twin of `scroll_height`, from the left edge of the port.
    pub scroll_width: f32,
    /// Everything this subtree paints, clipping ignored: this box, its line
    /// boxes and its descendants unionred. Hit testing descends by this, because
    /// overflow that nothing clips paints outside every rect above it — a link
    /// hanging out of a collapsed parent still has to answer to a click. The
    /// union is in layout's untransformed space: a child that wears a `transform`
    /// paints wherever its plane lands it, so the descent lets such a child
    /// through untested rather than trust this rect about where it is.
    pub painted: Rect,
    /// The border a box of a table laid out by §17.6.2 is painted with, `None` for every box the
    /// borders its own style wrote paint.
    ///
    /// A collapsing table takes each of its boxes' edges away from them and gives them back halves
    /// of the border that won the line between them, and the border that won is often a
    /// neighbour's: the style, colour and width to draw are then that neighbour's, and none of it is
    /// in the style this box was styled with. The layout settles the whole table at once and writes
    /// the answer here, which is the only way a painting pass that sees one box at a time can know
    /// what the box's edge really is.
    pub used_borders: Option<CollapsedBorders>,
}

/// What §17.6.2 leaves on the four edges of one box of a collapsing table, in CSS order (top,
/// right, bottom, left): the width each edge keeps — half of the winner where a box lies on the
/// other side of the line, the whole of it where nobody does — drawn in the style and colour of the
/// border that won it, which is not necessarily the border this box was written with.
///
/// A `hidden` winner leaves its edge at nothing: nothing is drawn and nothing is spaced by it
/// (§17.6.2.1, §17.5.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CollapsedBorders {
    pub widths: [f32; 4],
    pub styles: [BorderStyle; 4],
    pub colors: [Color; 4],
}

/// Where a box paints among the boxes its parent lays out. Ascending: the lowest
/// key is furthest back. The fields are the CSS sort keys in the order CSS weighs
/// them — `order`, the painting step, then `z-index`. Boxes that tie keep tree
/// order, which the stable sort both hit testing and the display list use
/// preserves, and neither consumer ever has to spell that out again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PaintKey {
    /// `order` inside a flex or grid container, `0` everywhere else: CSS only lets
    /// `order` move a box within its flex or grid container.
    pub order: i32,
    /// Which painting step the box falls in — see [`LayoutBox::paint_key`].
    pub step: u8,
    /// The `z-index` of a box that stacks, `0` for one that does not. A negative
    /// value means the box wants to sit behind the in-flow content around it.
    pub z: i32,
}

/// The painting steps [`LayoutBox::paint_key`] sorts siblings by — the table there
/// spells out what falls in each. Kept as one ascending ladder so a generated box
/// can take its step without having to own a stacking context.
const STEP_BELOW: u8 = 0;
const STEP_BLOCK: u8 = 1;
const STEP_FLOAT: u8 = 2;
const STEP_INLINE: u8 = 3;
const STEP_POSITIONED: u8 = 4;
const STEP_ABOVE: u8 = 5;

/// The step a box that generates no box of its own rides: all the sort it takes part
/// in, since `position`, `float` and `z-index` are properties it cannot have — it
/// borrows them from the element whose content it holds (see [`LayoutBox::is_element`]).
fn generated_step(kind: BoxKind) -> u8 {
    match kind {
        BoxKind::Inline | BoxKind::Text => STEP_INLINE,
        _ => STEP_BLOCK,
    }
}

impl LayoutBox {
    pub fn new(kind: BoxKind, rect: Rect) -> Self {
        Self {
            node: None,
            document_root: false,
            kind,
            rect,
            margin: Rect::ZERO,
            padding: rect,
            border: rect,
            style: None,
            children: Vec::new(),
            lines: Vec::new(),
            text: None,
            image: None,
            scroll_height: 0.0,
            scroll_width: 0.0,
            painted: rect,
            used_borders: None,
        }
    }

    /// Convenience for the common "block with a node + style" case.
    pub fn block(node: NodeId, style: Arc<ComputedStyle>, rect: Rect) -> Self {
        let mut b = Self::new(BoxKind::Block, rect);
        b.node = Some(node);
        b.style = Some(style);
        b
    }

    /// Content box (inside border and padding).
    #[inline]
    pub fn content(&self) -> Rect {
        self.padding
    }

    /// The scroll port: the rect a clipping box (`overflow` other than `visible`)
    /// cuts its overflow against, or `None` when the box lets it through to its
    /// ancestors.
    ///
    /// CSS clips at the padding box (§CSS-OVERFLOW-3 §2), which is what the
    /// `border` field holds — `rect` is the border box, `padding` the content box.
    ///
    /// Only an element is a scroll container. A wrapper invented for mixed content
    /// borrows `overflow` along with the rest of the parent's style, but its rect is
    /// just the extent of the content it happens to hold, so clipping to that would
    /// cut on the wrapper's own edge instead of the element's port.
    #[inline]
    pub fn scroll_port(&self) -> Option<Rect> {
        if self.is_element() && self.style.as_ref().is_some_and(|s| s.clips()) {
            Some(self.border)
        } else {
            None
        }
    }

    /// Union of this box and all descendants — the painted extent, clipping
    /// ignored. Layout caches this in `painted` while it builds the tree, so this
    /// costs nothing and there is only one definition of it.
    #[inline]
    pub fn paint_bounds(&self) -> Rect {
        self.painted
    }

    /// Where this box paints among the boxes its `parent` lays out: ascending, the
    /// lower the key the further back. This is CSS 2.1 Appendix E's painting order
    /// cut down to what a box tree can state about one level of children:
    ///
    /// | step | what paints there |
    /// |------|-------------------|
    /// | 0 | positioned boxes with a negative `z-index` |
    /// | 1 | in-flow block-level boxes (their backgrounds, and their subtrees) |
    /// | 2 | floats |
    /// | 3 | inline-level content |
    /// | 4 | positioned boxes with `z-index: auto` or `0` |
    /// | 5 | positioned boxes with a positive `z-index` |
    ///
    /// "Positioned" means a `position` other than `static` — relative, absolute,
    /// sticky and fixed all stack, and they ignore `float` while doing so.
    /// Hit testing walks the key backwards (frontmost first) and the display list
    /// emits items along it, so both agree on what is over what.
    ///
    /// `parent` settles two things. Inside a `display: flex | grid` container the
    /// items are one sorted run of `order` then `z-index`, where `z-index` stacks
    /// even a `static` item and the step no longer separates them; outside one,
    /// `order` does not move a box at all. Pass `None` for a box with no parent.
    ///
    /// A key orders siblings; what makes a box's *subtree* travel with it is
    /// [`LayoutBox::is_stacking_context`], and a descendant whose `z-index` should
    /// escape to a grandparent's sort is still beyond what this states. A generated
    /// box rides the plain flow step whatever the style it borrows says, because the
    /// properties that move a box are not its own (see [`LayoutBox::is_element`]).
    pub fn paint_key(&self, parent: Option<&LayoutBox>) -> PaintKey {
        let gen = || PaintKey {
            order: 0,
            step: generated_step(self.kind),
            z: 0,
        };
        // A generated box — an anonymous wrapper or a run of text — carries its
        // parent's computed style so it can measure the font and honour
        // `white-space`, and that borrow includes `position`, `order` and `z-index`.
        // None of them apply to a box that generates no box of its own (§CSS21 §9.2.1):
        // left to read the borrow, the text inside a `{z-index: -1}` element would
        // sink under that element's own background, and an anonymous wrapper under a
        // `{position: relative}` one would climb over the floats and text beside it.
        if !self.is_element() {
            return gen();
        }
        // A box with no style at all has nothing to order it; it rides the flow.
        let Some(style) = self.style.as_ref() else {
            return gen();
        };
        // Flex and grid items are one sorted run, atomically: `order` first, then
        // `z-index` — which stacks on a static item here, unlike in block flow —
        // and nothing from outside can be ordered between an item and its content.
        let flex_item = parent
            .and_then(|p| p.style.as_ref())
            .is_some_and(|p| p.display.is_flex_or_grid());
        if flex_item {
            return PaintKey {
                order: style.order,
                step: STEP_BLOCK,
                z: style.z_index.unwrap_or(0),
            };
        }
        // Every non-`static` position is "positioned" for stacking, `relative` and
        // `sticky` included: a relatively offset box paints over the floats and
        // text it overlaps even with `z-index: auto`, which is why a `{position:
        // relative}` box is the usual trick to lift something clear of a float.
        if style.position != Position::Static {
            // A positioned box ignores `float` (§9.7), so it is settled here.
            return match style.z_index {
                Some(z) if z < 0 => PaintKey {
                    order: 0,
                    step: STEP_BELOW,
                    z,
                },
                Some(z) if z > 0 => PaintKey {
                    order: 0,
                    step: STEP_ABOVE,
                    z,
                },
                // `auto` and `0` share a step and keep tree order between them.
                _ => PaintKey {
                    order: 0,
                    step: STEP_POSITIONED,
                    z: 0,
                },
            };
        }
        // A float sits over the backgrounds of the blocks it intrudes on and under
        // the text it pushes lines around — the reason a word beside a float stays
        // readable, and readable words are the ones a click has to reach.
        if style.float != Float::None {
            return PaintKey {
                order: 0,
                step: STEP_FLOAT,
                z: 0,
            };
        }
        if matches!(self.kind, BoxKind::Inline | BoxKind::Text) {
            return PaintKey {
                order: 0,
                step: STEP_INLINE,
                z: 0,
            };
        }
        // Replaced and delegated boxes follow their `display`; `list-item` counts
        // as a block here, which `Display::is_inline` would get wrong.
        if style.display.is_inline_level() {
            return PaintKey {
                order: 0,
                step: STEP_INLINE,
                z: 0,
            };
        }
        PaintKey {
            order: 0,
            step: STEP_BLOCK,
            z: 0,
        }
    }

    /// True when the box was generated by an element, rather than wrapping text or
    /// an anonymous run of content.
    ///
    /// A text fragment borrows its parent's computed style to get the font and
    /// white-space rules right, and that borrow carries the paint properties along
    /// with them — the background, the `position`, the `z-index`. An anonymous
    /// wrapper is built from [`ComputedStyle::generated_from`], which keeps only
    /// what CSS inherits and so borrows no paint at all; asking here anyway is what
    /// makes the rule hold for both, and holds even if a generated box is ever
    /// handed a style of its own. Only an element's own box paints and stacks
    /// (§CSS21 §9.2.1).
    pub fn is_element(&self) -> bool {
        self.node.is_some() && !matches!(self.kind, BoxKind::Text | BoxKind::Anonymous)
    }

    /// The matrix this box wears: its `transform` folded against its `transform-origin`
    /// — move the plane to the origin, apply the matrix there, move back, which is
    /// §CSS-TRANSFORM-1 §5's own definition — or `None` for a box that wears no
    /// transform: no style, no transform, or the identity, which is the paint the box
    /// would have had with no transform at all. Only an element's own box wears one;
    /// a generated box borrows a style but generates no paint of its own.
    ///
    /// Two readers, one number. The painter pushes it as
    /// [`crate::paint::PaintItem::PushTransform`] before anything the box paints, and
    /// the hit test walks a click back through it, so the click and the ink read the
    /// same plane and cannot disagree about where the box sits.
    pub fn plane(&self) -> Option<[f32; 6]> {
        if !self.is_element() {
            return None;
        }
        self.style.as_ref().and_then(|s| {
            s.transform
                .filter(|m| !is_identity(*m))
                .map(|m| worn(m, self.rect, &s.transform_origin, s.font.size))
        })
    }

    /// True when this box paints its whole subtree as one unit that nothing may be
    /// ordered between from outside — a stacking context (§CSS21 Appendix E.2).
    ///
    /// - A `position` other than `static` with a resolved `z-index`, and
    ///   `position: fixed` even at `z-index: auto` (§CSS-POSITION-3 §2.2).
    /// - Anything translucent: the subtree has to be composited as a group before
    ///   the rest of the page is put down around it, so a sibling cannot slip in
    ///   between a box and its own children.
    /// - A transformed box: its subtree is drawn into its own plane.
    ///
    /// Flex and grid items are atomic the same way without being contexts — the
    /// sorted run their container gives them covers it (see [`Self::paint_key`]).
    pub fn is_stacking_context(&self) -> bool {
        if !self.is_element() {
            return false;
        }
        let Some(style) = self.style.as_ref() else {
            return false;
        };
        if style.position == Position::Fixed {
            return true;
        }
        if style.position != Position::Static && style.z_index.is_some() {
            return true;
        }
        style.opacity < 1.0 || style.transform.is_some()
    }

    /// True when the box neither paints nor clips anything of its own, so only what
    /// is inside it reaches the screen. Anonymous wrappers are the common case, and
    /// a bare `position: relative` with nothing on it counts too.
    ///
    /// A stacking context never qualifies: it composites what is inside it, which is
    /// exactly the barrier that decides where a `z-index` stops.
    pub fn hides_nothing(&self) -> bool {
        // A context composites what is inside it, which is the barrier here.
        if self.is_stacking_context() || self.scroll_port().is_some() {
            return false;
        }
        if !self.is_element() {
            return true;
        }
        // A replaced box with its picture in hand paints that picture whatever its
        // own style says, so it is not one that shows only what is inside it.
        if self.image.is_some() {
            return false;
        }
        self.style.as_ref().is_none_or(|s| s.paints_nothing())
    }

    /// The descendants that paint behind this box's own background, back to front:
    /// its children with a negative `z-index`, and — reached through boxes that
    /// `hides_nothing` — the negatives buried inside those.
    ///
    /// CSS sends a negative `z-index` below the in-flow content of the stacking
    /// context that encloses it (§CSS21 Appendix E.2, step 3), so it goes under the
    /// background of every ancestor up to that context. This stops at the nearest
    /// box that paints or clips, because that box's port and background are settled
    /// one level down and the display list carries one clip stack: a negative under
    /// a *painted* non-context ancestor sinks behind that ancestor's background, not
    /// all the way to the context.
    ///
    /// Hit testing defers the same list to after this box's own rect, which is what
    /// keeps a click and the pixels over it in agreement. It costs a walk of the
    /// boxes below that hide nothing, so both callers ask once per box.
    pub fn negative_layer(&self) -> Vec<&LayoutBox> {
        let mut out = Vec::new();
        self.collect_negative_layer(&mut out);
        // Back to front: the more negative the further back, and a tie keeps the
        // order the tree has them in.
        out.sort_by_key(|(z, _)| *z);
        out.into_iter().map(|(_, b)| b).collect()
    }

    fn collect_negative_layer<'a>(&'a self, out: &mut Vec<(i32, &'a LayoutBox)>) {
        for c in &self.children {
            let z = c.paint_key(Some(self)).z;
            if z < 0 {
                out.push((z, c));
            } else if c.hides_nothing() {
                c.collect_negative_layer(out);
            }
        }
    }

    /// Count of boxes in this subtree (feeds `EngineStats::layout_boxes`).
    pub fn count(&self) -> usize {
        1 + self.children.iter().map(|c| c.count()).sum::<usize>()
    }

    /// Count of line boxes in this subtree.
    pub fn count_lines(&self) -> usize {
        self.lines.len() + self.children.iter().map(|c| c.count_lines()).sum::<usize>()
    }

    /// Every box covering `(x, y)` in layer coordinates, frontmost first: the
    /// deepest hit is `out[0]`, the page root last. Among siblings "frontmost" is
    /// the CSS painting order ([`LayoutBox::paint_key`]), not tree order.
    pub fn hit_test(&self, x: f32, y: f32, out: &mut Vec<NodeId>) {
        self.hit_test_clipped(x, y, None, out);
    }

    /// `hit_test` with the clips above this box in hand.
    ///
    /// Five things a plain ancestor-rect test gets wrong, and this gets right:
    ///
    /// - Overflow a container hides (`overflow: hidden | auto | scroll | clip`)
    ///   is not painted at those coordinates, so it must not answer to a click
    ///   there either. `clip` is the padding box of the clippers above, and each
    ///   clipper narrows it for its own children.
    /// - Overflow nothing clips paints *outside* the rects above it, so a
    ///   descendant has to be reachable even when every ancestor rect misses the
    ///   point. Descent therefore follows `painted`; a box is still only reported
    ///   when its own rect holds the point, so the chain keeps its meaning.
    /// - Sibling order is paint order, so a click on ground two boxes both cover
    ///   goes to the one that is on top rather than the one written last.
    /// - A negative `z-index` child of a box that does not form a stacking context
    ///   paints behind that box's own background, so it is tested after the box
    ///   rather than as an ordinary descendant — and so is a negative buried in a
    ///   child that paints and clips nothing, since that child has no background to
    ///   hide it behind either. See [`LayoutBox::negative_layer`].
    /// - A `transform` moves a box's ink wherever its plane lands it, so the click
    ///   answers to the plane rather than the rect: the point is walked back through
    ///   the plane the box wears — the same number the painter pushes — into the
    ///   box's own space before any rect is read, the origin folded in and the
    ///   planes of every box above accumulated the way the painter folds them. The
    ///   clips above are read before the walk-back, not after: a plane carries its
    ///   sheet wherever the matrix puts it, so the clips above cut the warped sheet
    ///   where it lands — in the page's coordinates — and not the plane before the
    ///   carry. A box that wears a plane reads them itself and does not pass them
    ///   down; the children below are cut by the clips their own scope opened under,
    ///   which is the port of the box that wears the plane, if it wears one.
    ///
    /// A clipper's own border box is not cut by its own port — clipping binds the
    /// descendants — which is why the port is derived here for the children
    /// rather than applied by the parent to the box itself. What layout cannot
    /// know is a scroll container's own scroll offset, a translation applied at
    /// paint time, so this is exact at offset zero.
    pub fn hit_test_clipped(&self, x: f32, y: f32, clip: Option<Rect>, out: &mut Vec<NodeId>) {
        self.hit_layer(x, y, clip, out, false);
    }

    /// `hit_test_clipped` with a flag saying an ancestor already took this box's
    /// negative layer: the box neither paints nor clips, so the negatives inside it
    /// were collected from further up.
    fn hit_layer(
        &self,
        x: f32,
        y: f32,
        clip: Option<Rect>,
        out: &mut Vec<NodeId>,
        negatives_taken: bool,
    ) {
        // The clips in force where this box's scope opened are the page's clips, not
        // the box's own: a plane carries its sheet to wherever the matrix puts it, so
        // the clips above cut the warped sheet where it lands — in the page's
        // coordinates — and are read against the click before the plane is walked
        // back. Reading them after the walk-back would ask them to bound the plane in
        // its own space, where the sheet never lands, and the click and the ink would
        // disagree about what the clip covers.
        if !clip.is_none_or(|c| c.contains(x, y)) {
            return;
        }
        // The plane this box wears, and the click walked back through it. The painter
        // pushes the same number — [`LayoutBox::plane`] is the one reading of the
        // style's transform that both of them share — before anything the box paints,
        // so the ink lands wherever the plane puts it, origin and matrix included,
        // and the click answers to the same place: the point is walked back through
        // the plane into the box's own space, where the rect below reads it. A box
        // that wears no plane is measured from exactly where layout left it.
        let (x, y) = match self.plane() {
            Some(m) => {
                // A plane with no area — `scale(0)` and its kin — collapses the box
                // to nothing: the painter drops the group, and nothing below paints,
                // so nothing below answers to a click either.
                if det(m) == 0.0 {
                    return;
                }
                walked_back(m, x, y)
            }
            None => (x, y),
        };
        // This box's port is the region its own children paint within. The port is
        // pushed inside this box's own scope, so it cuts the plane in the plane's own
        // space — after the walk-back above — and rides down to the children. The
        // clips above a plane are the other kind: they cut the sheet where it lands,
        // a ground away from the port, and the box that wears the plane has already
        // read them against the click — they do not ride into the plane, where their
        // numbers would measure the wrong space, so the children below a plane are
        // cut by the port alone.
        let port = if self.document_root {
            // The viewport, rather than the root's original layer rectangle, clips the document.
            None
        } else {
            self.scroll_port()
        };
        let inner = if self.plane().is_some() {
            port
        } else {
            match port {
                Some(port) => match clip {
                    // A port disjoint from the clip above paints no content at all.
                    Some(outer) => outer.intersect(&port),
                    None => Some(port),
                },
                None => clip,
            }
        };
        // Frontmost child first, so the deepest and most front-facing box ends up
        // at the head of `out`. Siblings are ordered by `paint_key` (a float sits
        // over the block backgrounds it intrudes on, positioned boxes over
        // everything), and a parent whose children all share one key — most of
        // them — keeps plain tree order and pays nothing for the rule.
        let key = |c: &LayoutBox| c.paint_key(Some(self));
        let n = self.children.len();
        let mixed = self.children.windows(2).any(|c| key(&c[0]) != key(&c[1]));
        let mut front: Vec<usize> = Vec::new();
        if mixed {
            front = (0..n).collect();
            // Stable, so boxes that share a key keep tree order between them.
            front.sort_by_key(|&i| key(&self.children[i]));
        }
        let at = |k: usize| if mixed { front[k] } else { k };
        // The negative layer — this box's negatives and the ones buried in boxes that
        // hide nothing — sits under the box's own background, so a click reaches it
        // after the box. Inside a stacking context the box's own background is the
        // first thing painted instead, which puts the layer in front of the box.
        let context = self.is_stacking_context();
        let below: Vec<&LayoutBox> = if negatives_taken {
            Vec::new()
        } else {
            self.negative_layer()
        };
        let reaches = |c: &LayoutBox| {
            // A child that wears a plane paints wherever the plane lands its subtree,
            // and `painted` says nothing about the landing — such a child is let
            // through, and the box below decides, as it decides for every clip.
            if c.plane().is_some() {
                return true;
            }
            match inner {
                Some(ic) => c.painted.intersect(&ic).is_some_and(|r| r.contains(x, y)),
                None => c.painted.contains(x, y),
            }
        };
        for k in (0..n).rev() {
            let c = &self.children[at(k)];
            // The negatives of this level are settled around the box, not among the
            // children; the ones further down go with whoever collected them.
            if key(c).z < 0 {
                continue;
            }
            if reaches(c) {
                c.hit_layer(x, y, inner, out, c.hides_nothing());
            }
        }
        if context {
            for c in below.iter().rev() {
                if reaches(c) {
                    c.hit_layer(x, y, inner, out, false);
                }
            }
        }
        // This box's own paint lies over the layer that sank behind it and under
        // everything else, which is where its hit lands in the chain.
        if let Some(n) = self.node {
            if self.rect.contains(x, y) {
                out.push(n);
            }
        }
        if !context {
            // The layer is collected back to front, so its last entry is the frontmost.
            for c in below.iter().rev() {
                if reaches(c) {
                    c.hit_layer(x, y, inner, out, false);
                }
            }
        }
    }
}

/// Whether a matrix is the identity — the matrix a box wears with no transform at all, which is
/// the paint the box would have had without one. Compared exactly rather than within an
/// epsilon: a matrix a hair from the identity costs a scope and paints the same picture, which
/// is the cheaper of the two ways to be wrong about it.
fn is_identity(m: [f32; 6]) -> bool {
    m == [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
}

/// The matrix a box whose border box is `rect` wears, measured from the `transform-origin`
/// `origin` holds — the middle of the box a page that never writes the property is measured
/// from, and the point one that does names. CSS's own definition does the folding: move the
/// plane to the origin, apply the matrix there, move back. For a pure translation that is
/// the translation itself; for a scale or a rotation it is the paint a browser shows, the box
/// turning or growing about the point the page named rather than about the page's corner.
/// `font` is the box's own font, which is what an `em` of an origin is measured by — the
/// same late measurement the pictures take, for the same reason: the cascade applied one
/// declaration at a time (§CSS-TRANSFORM-1 §5).
fn worn(m: [f32; 6], rect: Rect, origin: &ObjectPosition, font: f32) -> [f32; 6] {
    let (a, b, c, d, tx, ty) = (m[0], m[1], m[2], m[3], m[4], m[5]);
    let r = rect.norm();
    // Where the origin sits, measured in the way §CSS-TRANSFORM-1 §5 asks of the property:
    // an offset from the top-left corner of the reference box, a percentage a share of
    // the box's own width or height — which is `place` answered with the box's own
    // dimension as the span and nothing drawn inside it, the share of a transform's
    // origin being the whole box rather than the room a picture leaves over.
    let ox = r.x + origin.x.place(0.0, r.w, 0.0, font);
    let oy = r.y + origin.y.place(0.0, r.h, 0.0, font);
    [
        a,
        b,
        c,
        d,
        ox + tx - (a * ox + c * oy),
        oy + ty - (b * ox + d * oy),
    ]
}

/// The area factor of an affine's linear part — its determinant. Zero is a plane with no
/// area: `scale(0)` and its kin collapse the box to nothing, which is why the walk drops
/// such a box rather than walk a point back through a map with no area to walk.
fn det(m: [f32; 6]) -> f32 {
    m[0] * m[3] - m[1] * m[2]
}

/// A point walked back through the plane — the inverse of the map
/// [`crate::paint::PaintItem::PushTransform`] applies, and the same walk the raster's
/// warp takes in reverse: the point less the plane's shift, divided back through the
/// matrix's linear part. Only ever asked of a plane with area, for a plane with none
/// there is no walking back.
fn walked_back(m: [f32; 6], x: f32, y: f32) -> (f32, f32) {
    let (a, b, c, d, tx, ty) = (m[0], m[1], m[2], m[3], m[4], m[5]);
    let det = a * d - b * c;
    let dx = x - tx;
    let dy = y - ty;
    ((d * dx - c * dy) / det, (a * dy - b * dx) / det)
}

/// The result of a layout pass.
#[derive(Debug)]
pub struct LayoutTree {
    pub root: LayoutBox,
    /// Viewport size in CSS pixels.
    pub viewport: Sz,
    /// Total scrollable content size (document element's scroll box).
    pub scroll_extent: Sz,
    /// Current scroll offset.
    pub scroll: Pt,
    pub boxes: usize,
    pub line_boxes: usize,
    /// Microseconds spent in this layout pass.
    pub micro: u64,
}

impl LayoutTree {
    /// Boxes under the point, frontmost first — see [`LayoutBox::hit_test`].
    pub fn hit(&self, x: f32, y: f32) -> Vec<NodeId> {
        let mut out = Vec::new();
        // Translate viewport point into layer space.
        self.root
            .hit_test(x + self.scroll.x, y + self.scroll.y, &mut out);
        out
    }

    /// The `<a href>` (or nearest ancestor with one) at a point. The chain is
    /// frontmost first, so where two links overlap the one on top answers.
    /// `link_of` is supplied by the caller because href lookup needs the DOM.
    pub fn link_at<F>(&self, x: f32, y: f32, mut href_of: F) -> Option<String>
    where
        F: FnMut(NodeId) -> Option<String>,
    {
        for id in self.hit(x, y) {
            if let Some(href) = href_of(id) {
                return Some(href);
            }
        }
        None
    }
}

/// What a layout pass produced, for `EngineStats`.
#[derive(Clone, Copy, Debug, Default)]
pub struct LayoutStats {
    pub boxes: usize,
    pub line_boxes: usize,
    pub micro: u64,
}

impl From<&LayoutTree> for LayoutStats {
    fn from(t: &LayoutTree) -> Self {
        LayoutStats {
            boxes: t.boxes,
            line_boxes: t.line_boxes,
            micro: t.micro,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;
    use crate::style::Overflow;

    fn style(f: impl FnOnce(&mut ComputedStyle)) -> Arc<ComputedStyle> {
        let mut s = ComputedStyle::default();
        f(&mut s);
        Arc::new(s)
    }

    /// An element box that paints, which is what makes it own the negatives below it.
    fn painted(n: u32, f: impl FnOnce(&mut ComputedStyle)) -> LayoutBox {
        let mut b = LayoutBox::block(
            NodeId(n),
            style(|s| {
                s.background_color = Color::rgb(1, 0, 0);
                f(s);
            }),
            Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        b.border = b.rect;
        b.painted = b.rect;
        b
    }

    /// A box the engine invented, holding the element's content. It borrows `from`'s
    /// style — the borrow is the whole trap these tests are about.
    fn wrapper(kind: BoxKind, from: &Arc<ComputedStyle>, kids: Vec<LayoutBox>) -> LayoutBox {
        let mut b = LayoutBox::new(kind, Rect::new(0.0, 0.0, 10.0, 10.0));
        b.style = Some(Arc::clone(from));
        b.children = kids;
        b
    }

    fn ids(list: &[&LayoutBox]) -> Vec<Option<NodeId>> {
        list.iter().map(|b| b.node).collect()
    }

    /// `position: absolute; z-index: -2` — a box that wants to sit behind the content
    /// around it. Made fresh each call because a box belongs to one parent.
    fn sunk(n: u32) -> LayoutBox {
        painted(n, |s| {
            s.position = Position::Absolute;
            s.z_index = Some(-2);
        })
    }

    /// The style `position: absolute; z-index: -1; order: 7` — every property that
    /// moves a box, which is exactly what a generated box must not act on.
    fn moves() -> Arc<ComputedStyle> {
        style(|s| {
            s.position = Position::Absolute;
            s.z_index = Some(-1);
            s.order = 7;
        })
    }

    #[test]
    fn a_generated_box_rides_the_flow_not_the_style_it_borrows() {
        let borrowed = moves();
        let parent = painted(1, |s| {
            s.position = Position::Absolute;
            s.z_index = Some(-1);
            s.order = 7;
        });
        // A text run names the element it belongs to but generates no box of its own;
        // an anonymous wrapper names nothing at all.
        let text = {
            let mut b = LayoutBox::new(BoxKind::Text, Rect::new(0.0, 0.0, 4.0, 4.0));
            b.node = Some(NodeId(1));
            b.style = Some(Arc::clone(&borrowed));
            b
        };
        let anon = wrapper(BoxKind::Anonymous, &borrowed, Vec::new());

        assert_eq!(
            text.paint_key(Some(&parent)),
            PaintKey {
                order: 0,
                step: STEP_INLINE,
                z: 0
            },
            "the words a `z-index: -1` element holds may not sink under its own background"
        );
        assert_eq!(
            anon.paint_key(Some(&parent)),
            PaintKey {
                order: 0,
                step: STEP_BLOCK,
                z: 0
            },
            "a wrapper holds in-flow content whatever the element around it is doing"
        );
        assert_eq!(
            parent.paint_key(None),
            PaintKey {
                order: 0,
                step: STEP_BELOW,
                z: -1
            },
            "the element itself is still moved by the same style"
        );
        assert!(!text.is_element() && !anon.is_element() && parent.is_element());
        assert!(!text.is_stacking_context() && !anon.is_stacking_context());
        assert!(text.hides_nothing() && anon.hides_nothing());
    }

    #[test]
    fn a_negative_walks_up_through_the_wrappers_that_hide_nothing() {
        let plain = style(|_| {});
        let deep = wrapper(
            BoxKind::Anonymous,
            &plain,
            vec![wrapper(BoxKind::Anonymous, &plain, vec![sunk(9)])],
        );
        let mut outer = painted(1, |_| {});
        outer.children = vec![deep];

        assert_eq!(
            ids(&outer.negative_layer()),
            vec![Some(NodeId(9))],
            "two wrappers that paint nothing do not stop the walk to the box that does"
        );
        // The wrapper in the middle collects the same box: it is not what owns it, it
        // just has no background of its own to hide the negative behind.
        let mid = &outer.children[0];
        assert_eq!(ids(&mid.negative_layer()), vec![Some(NodeId(9))]);
    }

    #[test]
    fn a_painted_or_clipped_wrapper_keeps_the_negative_for_itself() {
        let plain = style(|_| {});
        // The middle box is an element with a background of its own — the negative
        // sinks behind that, not all the way up to the ancestor.
        let mut middle = painted(2, |_| {});
        middle.children = vec![wrapper(BoxKind::Anonymous, &plain, vec![sunk(9)])];
        let mut outer = painted(1, |_| {});
        outer.children = vec![middle];

        assert!(
            ids(&outer.negative_layer()).is_empty(),
            "the painted wrapper owns it, not the ancestor"
        );
        assert_eq!(
            ids(&outer.children[0].negative_layer()),
            vec![Some(NodeId(9))]
        );

        // A scroll port is the other barrier: its contents are settled inside the port.
        let mut clipper = painted(3, |s| s.overflow_x = Overflow::Hidden);
        clipper.children = vec![wrapper(BoxKind::Anonymous, &plain, vec![sunk(9)])];
        let mut root = painted(1, |_| {});
        root.children = vec![clipper];

        assert!(
            ids(&root.negative_layer()).is_empty(),
            "the port clips what is inside it"
        );
        assert_eq!(
            ids(&root.children[0].negative_layer()),
            vec![Some(NodeId(9))]
        );
    }
    #[test]
    fn a_transformed_box_answers_to_a_click_where_its_plane_lands_it() {
        // `translate(30px)`: the plane carries the box thirty on, and the click
        // follows the ink rather than the rect layout left behind.
        let moved = painted(1, |s| s.transform = Some([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]));
        let mut out = Vec::new();
        moved.hit_test(35.0, 5.0, &mut out);
        assert_eq!(out, vec![NodeId(1)], "the click lands where the ink is");
        let mut out = Vec::new();
        moved.hit_test(5.0, 5.0, &mut out);
        assert!(
            out.is_empty(),
            "and not where layout left the box, which is now empty air"
        );
    }

    #[test]
    fn a_scale_is_walked_back_from_the_origin_the_page_named() {
        // `scale(2)` from the top-left corner: the box grows to twice its size down
        // and right of that corner, and the click is walked back through the fold.
        let corner = painted(1, |s| {
            s.transform = Some([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
            s.transform_origin = ObjectPosition::CORNER;
        });
        let mut out = Vec::new();
        corner.hit_test(15.0, 15.0, &mut out);
        assert_eq!(out, vec![NodeId(1)], "seven and a half of a doubled box");
        let mut out = Vec::new();
        corner.hit_test(25.0, 25.0, &mut out);
        assert!(out.is_empty(), "past the doubled edge, nothing answers");
        // The same matrix from the default origin — the middle of the box — grows the
        // box in every direction instead, so the far corner is where the two disagree:
        // ten of the doubled box is its own edge, which the half-open rect lets go.
        let middle = painted(1, |s| s.transform = Some([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]));
        let mut out = Vec::new();
        middle.hit_test(15.0, 15.0, &mut out);
        assert!(out.is_empty(), "the edge itself is not inside");
        let mut out = Vec::new();
        middle.hit_test(14.0, 14.0, &mut out);
        assert_eq!(out, vec![NodeId(1)], "nine and a half is inside it");
    }

    #[test]
    fn a_rotation_answers_to_a_click_on_its_turned_box() {
        // `rotate(90deg)` about the top-left corner turns the box out to its left,
        // and the click — through a map with a slant in it — is walked back through
        // the turn, the same inverse the raster's warp reads.
        let turned = painted(1, |s| {
            s.transform = Some([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]);
            s.transform_origin = ObjectPosition::CORNER;
        });
        let mut out = Vec::new();
        turned.hit_test(-5.0, 5.0, &mut out);
        assert_eq!(out, vec![NodeId(1)], "the turned box sits to the left");
        let mut out = Vec::new();
        turned.hit_test(5.0, 5.0, &mut out);
        assert!(
            out.is_empty(),
            "the square it stood in is empty air now, turn and all"
        );
    }

    #[test]
    fn a_plane_with_no_area_answers_to_no_click() {
        // `scale(0)` and its kin collapse the box to nothing: the painter drops the
        // group, and the click drops with it — the box itself and everything below
        // it, for none of it can land anywhere.
        let mut root = painted(1, |s| s.transform = Some([0.0, 0.0, 0.0, 0.0, 0.0, 0.0]));
        let mut kid = painted(2, |_| {});
        kid.painted = kid.rect;
        root.children = vec![kid];
        let mut out = Vec::new();
        root.hit_test(5.0, 5.0, &mut out);
        assert!(
            out.is_empty(),
            "nothing of a box with no area can be clicked, child included"
        );
    }
    #[test]
    fn nested_planes_accumulate_the_way_the_painter_folds_them() {
        // A translated child of a translated box: the painter opens one plane inside
        // the other, and the click walks back through both, the way the warp
        // composites back — thirty on and twenty down at once.
        let mut kid = painted(2, |s| s.transform = Some([1.0, 0.0, 0.0, 1.0, 0.0, 20.0]));
        kid.painted = kid.rect;
        let mut root = painted(1, |s| s.transform = Some([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]));
        root.children = vec![kid];
        let mut out = Vec::new();
        root.hit_test(35.0, 25.0, &mut out);
        assert_eq!(
            out,
            vec![NodeId(2)],
            "the child's ink is the only thing over that point"
        );
        let mut out = Vec::new();
        root.hit_test(5.0, 25.0, &mut out);
        assert!(
            out.is_empty(),
            "where layout left the child answers to nothing any more"
        );
    }

    #[test]
    fn a_child_with_no_plane_of_its_own_rides_its_parents() {
        // The transform is on the parent; the child's ink goes where the parent's
        // plane puts it, and the click — which reads the child's rect in the
        // parent's space — follows it there.
        let mut kid = painted(2, |_| {});
        kid.painted = kid.rect;
        let mut root = painted(1, |s| s.transform = Some([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]));
        root.children = vec![kid];
        let mut out = Vec::new();
        root.hit_test(35.0, 5.0, &mut out);
        assert_eq!(
            out,
            vec![NodeId(2), NodeId(1)],
            "the child over the parent, both carried thirty on"
        );
        let mut out = Vec::new();
        root.hit_test(5.0, 5.0, &mut out);
        assert!(out.is_empty(), "the layout rect is empty air now");
    }

    #[test]
    fn a_clip_travels_with_the_plane_that_wears_it() {
        // A clipping parent transformed along with its content: the port is pushed
        // inside the parent's plane, so it cuts the same ground it always did,
        // carried thirty on — and the click, walked back through the plane, is cut
        // the same way. The child overhangs the port and is cut at its edge.
        let mut kid = LayoutBox::block(
            NodeId(2),
            style(|s| s.background_color = Color::rgb(1, 0, 0)),
            Rect::new(5.0, 5.0, 10.0, 10.0),
        );
        kid.painted = kid.rect;
        let mut root = painted(1, |s| {
            s.overflow_x = Overflow::Hidden;
            s.transform = Some([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]);
        });
        root.children = vec![kid];
        let mut out = Vec::new();
        root.hit_test(38.0, 8.0, &mut out);
        assert_eq!(
            out,
            vec![NodeId(2), NodeId(1)],
            "inside the port that travelled with the plane"
        );
        let mut out = Vec::new();
        root.hit_test(43.0, 8.0, &mut out);
        assert!(
            out.is_empty(),
            "and the part of the child past the port is cut, as the ink is"
        );
    }

    #[test]
    fn a_port_cuts_a_transformed_child_where_the_sheet_lands() {
        // A clipping parent and a child that wears a plane: the child's sheet is drawn
        // in the child's own space and lands carried thirty on, and the port — a clip
        // above the plane — cuts the sheet where it lands, not the plane before the
        // carry. The click reads the same cut: the ground the sheet lands on past the
        // port is dead air, and the clipper's own background is what answers there.
        let mut kid = painted(2, |s| s.transform = Some([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]));
        kid.painted = kid.rect;
        let mut root = painted(1, |s| s.overflow_x = Overflow::Hidden);
        root.children = vec![kid];
        let mut out = Vec::new();
        root.hit_test(35.0, 5.0, &mut out);
        assert!(
            out.is_empty(),
            "the sheet lands past the port and is cut there, as the ink is"
        );
        let mut out = Vec::new();
        root.hit_test(5.0, 5.0, &mut out);
        assert_eq!(
            out,
            vec![NodeId(1)],
            "where the child's sheet no longer reaches is the clipper's own background"
        );
    }

    #[test]
    fn a_transformed_child_answers_only_where_its_sheet_survives_the_port() {
        // The same pair with the plane carrying the child back under the port: the
        // sheet is thirty wide and sits five back, so it straddles the port's edge,
        // and the click follows the ink — the half inside answers, the half past it
        // does not. The clip is read against the click where it comes in, before the
        // plane is walked back: reading it after the walk-back would cut the sheet in
        // the plane's space, where the landing never was.
        let mut kid = painted(2, |s| s.transform = Some([1.0, 0.0, 0.0, 1.0, -5.0, 0.0]));
        kid.rect = Rect::new(0.0, 0.0, 30.0, 10.0);
        kid.border = kid.rect;
        kid.painted = kid.rect;
        let mut root = painted(1, |s| s.overflow_x = Overflow::Hidden);
        root.children = vec![kid];
        let mut out = Vec::new();
        root.hit_test(2.0, 5.0, &mut out);
        assert_eq!(
            out,
            vec![NodeId(2), NodeId(1)],
            "the part of the sheet the port leaves answers"
        );
        let mut out = Vec::new();
        root.hit_test(7.0, 5.0, &mut out);
        assert_eq!(
            out,
            vec![NodeId(2), NodeId(1)],
            "and so does the part the port's edge has not yet reached"
        );
        let mut out = Vec::new();
        root.hit_test(12.0, 5.0, &mut out);
        assert!(
            out.is_empty(),
            "the part of the sheet past the port is cut, as the ink is"
        );
    }
}
