//! What a point lands on, and where Tab goes.
//!
//! Layout already answers "which box is under this point" — [`LayoutBox::hit_test`]
//! walks in paint order, honours clips and finds the negative layer. Two things are
//! still missing before a pointer event becomes a navigation or a focus change: the
//! node layout reports has to be resolved to the element a click can act on, and the
//! keyboard needs an order to move along. Both live here, so `engine` has one place
//! that says what the user touching something means.
//!
//! [`LayoutBox::hit_test`]: frits_core::layout::LayoutBox::hit_test

use frits_core::dom::{Document, NodeId};
use frits_core::layout::{LayoutBox, LayoutTree};

/// What a pointer event landed on.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    /// The frontmost **element** under the pointer. Layout reports a text box's text
    /// node, which is nobody's event target: `:hover`, `cursor` and the click belong
    /// to the element holding the text, so the walk up happens once here instead of
    /// in every caller that wants one.
    pub node: NodeId,
    /// `node` and every element it sits inside, frontmost first, outermost last.
    /// This is what a click looks along: the pointer is on the text of a link, and
    /// the link is the third thing in the chain.
    pub chain: Vec<NodeId>,
    /// The pointer, in viewport coordinates — what a page's `clientX` and `clientY`
    /// report, so an event reaches script without further arithmetic.
    pub x: f32,
    pub y: f32,
}

impl Hit {
    /// The `href` a click here follows: the frontmost element in the chain with one.
    ///
    /// The attribute is looked for rather than the `<a>` tag. Of the elements that
    /// carry `href`, only `<a>` and `<area>` reach a layout box at all — `<link>` and
    /// `<base>` live in `<head>` and paint nothing — and the two that do want exactly
    /// the same treatment, so asking the question HTML asks is less code and no
    /// worse an answer.
    pub fn href<'a>(&self, doc: &'a Document) -> Option<&'a str> {
        let href = doc.lookup("href")?;
        self.chain
            .iter()
            .find_map(|id| doc.attr(*id, href).map(str::trim).filter(|v| !v.is_empty()))
    }

    /// The frontmost node of the chain that appears in `order`, the tab stops.
    ///
    /// This is the click-focus question: the pointer landed somewhere inside a
    /// control, and what gets focus is the nearest enclosing thing the keyboard could
    /// have reached the same way. A `<p>` answers `None`, and the engine takes that
    /// as "focus leaves".
    pub fn nearest(&self, order: &[NodeId]) -> Option<NodeId> {
        self.chain.iter().find(|id| order.contains(id)).copied()
    }
}

/// What the pointer at viewport `(x, y)` is over; `None` over empty canvas.
///
/// Scroll is already accounted for — [`LayoutTree::hit`] adds the tree's offset to
/// get into layer space — so a caller holding viewport coordinates, which is every
/// pointer event a window delivers, passes them straight in.
pub fn hit_test(tree: &LayoutTree, doc: &Document, x: f32, y: f32) -> Option<Hit> {
    let hits = tree.hit(x, y);
    let mut chain: Vec<NodeId> = Vec::with_capacity(hits.len());
    for hit in hits {
        // A text node is not an element, so climb to the element that owns it.
        // Everything layout reports is either an element or text inside one, which
        // makes one climb per hit the whole of this walk.
        let mut id = hit;
        while doc.tag_of(id).is_none() {
            id = doc
                .ancestors(id)
                .into_iter()
                .find(|a| doc.tag_of(*a).is_some())?;
        }
        if chain.last() != Some(&id) {
            chain.push(id);
        }
    }
    let node = *chain.first()?;
    Some(Hit { node, chain, x, y })
}

/// The box `node` paints in, depth-first.
///
/// The first match, which for one element is nearly always the only one: layout
/// gives an element one box, and the cases where it does not — a block split by a
/// float, an inline broken across lines — have no single right answer to hand back
/// anyway. This serves scrolling a focus change into view, where any of its boxes
/// will do.
pub fn box_of<'a>(root: &'a LayoutBox, node: NodeId) -> Option<&'a LayoutBox> {
    if root.node == Some(node) {
        return Some(root);
    }
    root.children.iter().find_map(|c| box_of(c, node))
}

/// Which way the keyboard is moving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusDirection {
    /// Tab.
    Forward,
    /// Shift-Tab.
    Backward,
}

/// The element to focus after one step along `order`, the tab stops in document
/// order.
///
/// The list wraps: Tab on the last control lands on the first. That wrapping is also
/// what makes a page with no focus usable — Tab out of the browser's own chrome
/// arrives with nothing focused and has to land somewhere, and the two ends are the
/// two places it should. A `from` not in the list means the same thing: the element
/// that held focus has been removed or was never a stop, so there is nothing to step
/// away from and the walk starts at whichever end `dir` came from.
///
/// Positive `tabindex` values are not hoisted to the front the way HTML says they
/// should be. Pages almost never use them, and getting document order right for the
/// other 99% is worth more than quietly getting the rare case wrong.
pub fn move_focus(order: &[NodeId], from: Option<NodeId>, dir: FocusDirection) -> Option<NodeId> {
    // One guard for both directions: an empty list has no end to start from.
    let last = order.len().checked_sub(1)?;
    let edge = match dir {
        FocusDirection::Forward => 0,
        FocusDirection::Backward => last,
    };
    let current = from.and_then(|n| order.iter().position(|id| *id == n));
    let step = match current {
        // Nothing to step away from: start at the end this key walks in from.
        None => edge,
        Some(current) => match dir {
            FocusDirection::Forward => (current + 1) % order.len(),
            FocusDirection::Backward => (current + last) % order.len(),
        },
    };
    Some(order[step])
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_core::geometry::{Pt, Sz};
    use frits_css::{Origin, StyleEngine, Stylesheet};
    use frits_layout::{layout_flow, TextMeasurer};

    /// The pipeline as far as layout, which is as far as hit-testing reaches.
    fn laid_out(html: &str, css: &str, w: f32) -> (Document, LayoutTree) {
        let mut doc = frits_html::parse(html).doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::with_origin(
            &format!("* {{ margin: 0; padding: 0 }} {css}"),
            Origin::Author,
            None,
        ));
        eng.restyle(&mut doc);
        let viewport = Sz { w, h: 400.0 };
        let (root, stats) = layout_flow(&doc, viewport, &mut TextMeasurer::new());
        let tree = LayoutTree {
            root,
            viewport,
            scroll_extent: stats.scroll,
            scroll: Pt::ZERO,
            boxes: stats.boxes,
            line_boxes: stats.line_boxes,
            micro: 0,
        };
        (doc, tree)
    }

    fn tag(doc: &Document, name: &str) -> NodeId {
        let name = doc.lookup(name).unwrap();
        doc.descendants(NodeId::ROOT)
            .into_iter()
            .find(|id| doc.tag_of(*id) == Some(name))
            .unwrap()
    }

    const PAGE: &str = "<p>plain words</p><p><a href=\"/next\"><b>the link</b></a></p>";

    #[test]
    fn a_point_on_a_links_text_hits_the_link() {
        let (doc, tree) = laid_out(PAGE, "b { color: rgb(0, 0, 238) }", 300.0);
        let a = tag(&doc, "a");
        // Where the link actually ended up, rather than a guessed coordinate.
        let rect = box_of(&tree.root, a).expect("the <a> got a box").rect;
        let hit =
            hit_test(&tree, &doc, rect.x + 2.0, rect.y + 2.0).expect("paintable, so hittable");
        assert!(
            doc.tag_of(hit.node).is_some(),
            "the head of the chain is an element, never text"
        );
        assert!(
            hit.chain.contains(&a),
            "the <a> is in the chain the click looks along"
        );
        assert_eq!(
            hit.href(&doc),
            Some("/next"),
            "and the click knows where to go"
        );

        let plain = hit_test(&tree, &doc, rect.x + 2.0, rect.y - 10.0).unwrap();
        assert_ne!(plain.node, a);
        assert_eq!(
            plain.href(&doc),
            None,
            "a click on a paragraph goes nowhere"
        );
    }

    #[test]
    fn a_transformed_link_answers_to_the_click_where_its_plane_lands_it() {
        let (doc, tree) = laid_out(
            "<p><a href=\"/next\">the link</a></p>",
            "a { transform: translate(40px, 10px) }",
            300.0,
        );
        let a = tag(&doc, "a");
        let rect = box_of(&tree.root, a).expect("the <a> got a box").rect;
        // The plane carries the link forty on and ten down, and the click follows the
        // ink rather than the rect layout left behind.
        let moved = hit_test(&tree, &doc, rect.x + 42.0, rect.y + 12.0)
            .expect("the plane lands the link somewhere a click can reach");
        assert_eq!(
            moved.href(&doc),
            Some("/next"),
            "the click goes where the link went"
        );
        // Where layout left the link is empty air now: the click there falls to the
        // paragraph under it, and goes nowhere.
        let plain = hit_test(&tree, &doc, rect.x + 2.0, rect.y + 2.0).unwrap();
        assert_ne!(plain.node, a, "the link is no longer where its rect says");
        assert_eq!(
            plain.href(&doc),
            None,
            "and the click that lands on the paragraph goes nowhere"
        );
    }

    #[test]
    fn empty_canvas_hits_nothing() {
        let (doc, tree) = laid_out(PAGE, "", 300.0);
        assert!(hit_test(&tree, &doc, 10_000.0, 10_000.0).is_none());
    }

    #[test]
    fn tab_walks_the_page_and_wraps_at_both_ends() {
        let (doc, _) = laid_out(
            "<a href=1>one</a><a href=2>two</a><input><button>b</button>",
            "",
            300.0,
        );
        let order = crate::extract::extract(&doc).focusable;
        assert_eq!(order.len(), 4, "two links, an input and a button");

        // Nothing focused yet: the first Tab out of the browser's own chrome.
        assert_eq!(
            move_focus(&order, None, FocusDirection::Forward),
            order.first().copied()
        );
        assert_eq!(
            move_focus(&order, None, FocusDirection::Backward),
            order.last().copied()
        );

        let mut at = move_focus(&order, None, FocusDirection::Forward);
        for expected in &order[1..] {
            at = move_focus(&order, at, FocusDirection::Forward);
            assert_eq!(at, Some(*expected));
        }
        assert_eq!(
            move_focus(&order, at, FocusDirection::Forward),
            order.first().copied()
        );
        assert_eq!(
            move_focus(&order, at, FocusDirection::Backward),
            order.get(2).copied()
        );
        assert_eq!(
            move_focus(&order, Some(order[0]), FocusDirection::Backward),
            order.last().copied()
        );
        assert_eq!(
            move_focus(&[], None, FocusDirection::Forward),
            None,
            "a page with no controls"
        );
        assert_eq!(
            move_focus(&[], Some(order[0]), FocusDirection::Backward),
            None
        );
    }

    #[test]
    fn a_removed_focused_element_does_not_strand_the_keyboard() {
        let (doc, _) = laid_out("<a href=1>one</a><a href=2>two</a>", "", 300.0);
        let order = crate::extract::extract(&doc).focusable;
        let gone = NodeId(u32::MAX - 1);
        assert_eq!(
            move_focus(&order, Some(gone), FocusDirection::Forward),
            order.first().copied()
        );
        assert_eq!(
            move_focus(&order, Some(gone), FocusDirection::Backward),
            order.last().copied()
        );
    }

    #[test]
    fn a_click_focuses_the_control_it_touched() {
        let (doc, tree) = laid_out("<p>read <a href=x>me</a></p>", "", 300.0);
        let order = crate::extract::extract(&doc).focusable;
        let a = tag(&doc, "a");
        let rect = box_of(&tree.root, a).unwrap().rect;
        let hit = hit_test(&tree, &doc, rect.x + 1.0, rect.y + 1.0).unwrap();
        assert_eq!(
            hit.nearest(&order),
            Some(a),
            "clicking the text focuses the link"
        );
        let para = hit_test(&tree, &doc, rect.x - 10.0, rect.y + 1.0).unwrap();
        assert_eq!(
            para.nearest(&order),
            None,
            "clicking the paragraph takes focus away"
        );
    }
}
