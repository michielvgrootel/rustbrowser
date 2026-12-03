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
//! * Atomic inlines (`inline-block`, replaced elements) keep their subtree: they
//!   take part in the parent's inline context as one unbreakable item and lay
//!   their own children out internally.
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

use orb_core::dom::{Document, NodeId, NodeKind};
use orb_core::layout::BoxKind;
use orb_core::style::{ComputedStyle, Display, Float as CssFloat, WhiteSpace};

/// Tags that render as a replaced box: their content comes from outside the
/// document, so the formatter sizes them instead of laying children out.
const REPLACED_TAGS: &[&str] = &[
    "img", "canvas", "video", "audio", "iframe", "embed", "object", "input", "textarea",
    "select", "button", "progress", "meter", "svg",
];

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
        while !cur.is_null() {
            let data = match doc.node(cur) {
                Some(d) => d,
                None => break,
            };
            let next = data.next;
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
        // `Display::is_inline` counts `list-item` as inline, which it is not;
        // inline-level here means exactly the two inline outer displays.
        let inline_level = matches!(style.display, Display::Inline | Display::InlineBlock);
        let delegated = matches!(style.display, Display::Flex | Display::Grid);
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
            // A block formatting context root stops margins escaping it and
            // contains its floats. Of the boxes that stay in the line only
            // `inline-block` qualifies — it is an atomic block box riding on a
            // line (§9.2.2), while `overflow` and friends do not apply to a plain
            // inline. A float or an out-of-flow box qualifies whatever its
            // `display` said: §9.4.1/§9.7 give it a context of its own, and that
            // context is what makes its height wrap its own floats.
            bfc_root: blockified
                || ((style.display == Display::InlineBlock || !inline_level)
                    && style.establishes_bfc()),
            delegated,
            children: Vec::new(),
        });

        // A replaced box has no rendered children in this engine.
        if replaced {
            return idx;
        }

        let kids = self.build_children_of(doc, node, Some(style));
        // A plain inline's children join the parent's inline context directly.
        // Everything else — block containers and atomic inlines alike — is its own
        // block container, and so is allowed anonymous boxes.
        self.arena[idx].children = if style.display == Display::Inline {
            kids
        } else {
            self.wrap_runs(style, kids)
        };
        idx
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
            bfc_root: false,
            delegated: false,
            children: kids,
        });
        out.push(idx);
    }

    /// True when one box is whitespace that `white-space` allows collapsing away,
    /// which is the case for the indentation sitting between two block boxes.
    fn collapsible_space(&self, id: usize) -> bool {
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
        bfc_root: false,
        delegated: false,
        children: Vec::new(),
    }
}
