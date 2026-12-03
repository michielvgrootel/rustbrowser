//! The cascade, and the questions that make it run again.
//!
//! [`orb_css`] already answers "what colour is this element"; what it cannot
//! answer is "did anything change since you last asked", which is the question an
//! engine lives or dies by. [`StyleCache`] owns a [`StyleEngine`] and the two
//! kinds of dirt that feed it: the **sheet set** — which stylesheets the page is
//! asking for, and whether they have arrived — and the **interaction state** —
//! what is hovered, focused, active or visited. Keeping them apart is the point:
//! a hover repaints a couple of boxes, while a stylesheet arrival recomputes the
//! tree. Merged into one "styles are dirty" flag, they would both cost the same,
//! and moving the mouse over a link would restyle the page as often as loading it.
//!
//! Sheets are passed in as text on each call rather than stored here: the page
//! decides which sheets exist and in what order ([`crate::extract`] reads them,
//! [`crate::resource::Resources`] holds them), and that order *is* cascade
//! semantics. This module decides only *when* to hand them over — once per change
//! of the set, not once per restyle.
//!
//! ```text
//!   restyle()  --sheet set changed-->  clear_sheets + add_sheet..  -> rebuild
//!       |                                                            (rules)
//!       +--state changed------------>  set_states ----------------------|
//!                                                                       v
//!                                                            cascade -> doc.computed
//! ```

use orb_core::dom::{Document, NodeId};
use orb_core::geometry::Sz;
use orb_css::{media_matches, MatchCtx, MediaCtx, Origin, StyleEngine, StyleStats, Stylesheet};
use rustc_hash::FxHashSet;

/// One stylesheet the page asked for, already resolved and already fetched.
#[derive(Clone, Copy, Debug)]
pub struct SheetRef<'a> {
    /// Where it came from: recorded on the sheet so `url()` inside it resolves and
    /// so a later change can be spotted.
    pub url: &'a str,
    pub text: &'a str,
}

/// The identity of a sheet, cheap enough to compare on every restyle.
///
/// Text is compared by length, not by value: a sheet's text changes only when a
/// fetch replaces it ([`Resources::put_sheet`](crate::resource::Resources::put_sheet)
/// reports exactly that), and re-hashing a megabyte of CSS on every hover is a poor
/// trade. A sheet edited by hand needs [`StyleCache::invalidate_sheets`].
#[derive(Clone, Debug, PartialEq, Eq)]
struct SheetKey {
    url: String,
    len: usize,
}

/// The engine's cascade: sheet set, interaction state, and the dirt between them.
#[derive(Debug)]
pub struct StyleCache {
    engine: StyleEngine,
    states: MatchCtx,
    media: MediaCtx,
    /// What the engine is currently holding, in document order.
    held: Vec<SheetKey>,
    sheets_dirty: bool,
    states_dirty: bool,
    pub stats: StyleStats,
}

impl StyleCache {
    /// A cache sized to `media`, so the first restyle gets media queries right
    /// instead of styling to a default viewport and correcting itself later.
    pub fn new(media: MediaCtx) -> StyleCache {
        StyleCache {
            engine: StyleEngine::with_media(media),
            states: MatchCtx::default(),
            media,
            held: Vec::new(),
            sheets_dirty: true,
            states_dirty: false,
            stats: StyleStats::default(),
        }
    }

    /// The viewport and preferences a media query will be tested against.
    ///
    /// `fine_pointer` and `hover_possible` are what a mouse-and-keyboard platform
    /// reports; the shells in this workspace all have one, and `orb-cli`'s headless
    /// dumps want the same answer so their output matches the window's.
    pub fn media_of(vp: Sz, dppx: f32, dark: bool, reduced_motion: bool) -> MediaCtx {
        MediaCtx {
            width: vp.w,
            height: vp.h,
            dppx,
            dark,
            reduced_motion,
            fine_pointer: true,
            hover_possible: true,
        }
    }

    pub fn media(&self) -> MediaCtx {
        self.media
    }

    /// Does a `<link media>` attribute apply right now? Empty means "all", as HTML
    /// prescribes, and is the common case by a wide margin.
    pub fn sheet_applies(&self, query: &str) -> bool {
        let q = query.trim();
        q.is_empty() || q.eq_ignore_ascii_case("all") || media_matches(q, &self.media)
    }

    /// A new viewport, zoom or colour scheme. Whether it restyles is decided by what
    /// a media query can see: a one-pixel height change is not worth recomputing a
    /// page that never mentions `height`.
    pub fn set_media(&mut self, media: MediaCtx) -> bool {
        let old = &self.media;
        let seen = media.width != old.width
            || media.height != old.height
            || media.dppx != old.dppx
            || media.dark != old.dark
            || media.reduced_motion != old.reduced_motion
            || media.fine_pointer != old.fine_pointer
            || media.hover_possible != old.hover_possible;
        if !seen {
            return false;
        }
        self.engine.set_media(media);
        self.media = media;
        // `@media` filtering happens while the rule list is built, so a visible
        // change invalidates the compiled rules, not just the computed styles.
        self.sheets_dirty = true;
        true
    }
}

impl StyleCache {
    /// Move the pointer. `node` is the frontmost element under it; the ancestors
    /// come along because hovering a `<span>` hovers the `<a>` wrapped around it.
    pub fn set_hover(&mut self, doc: &Document, node: Option<NodeId>) -> bool {
        let chain = node.map_or_else(FxHashSet::default, |n| MatchCtx::hover_chain(doc, n));
        if chain == self.states.hover {
            return false;
        }
        self.states.hover = chain;
        self.states_dirty = true;
        true
    }

    /// The element the keyboard is on, for `:focus`.
    pub fn set_focus(&mut self, node: Option<NodeId>) -> bool {
        if self.states.focus == node {
            return false;
        }
        self.states.focus = node;
        self.states_dirty = true;
        true
    }

    /// The element holding the mouse button, for `:active`.
    pub fn set_active(&mut self, node: Option<NodeId>) -> bool {
        if self.states.active == node {
            return false;
        }
        self.states.active = node;
        self.states_dirty = true;
        true
    }

    /// The fragment the URL points at, for `:target`.
    pub fn set_target(&mut self, fragment: Option<&str>) -> bool {
        let next = fragment.map(str::to_string);
        if self.states.target == next {
            return false;
        }
        self.states.target = next;
        self.states_dirty = true;
        true
    }

    /// Record an `href` as visited, for `:visited`. Kept for the life of the
    /// engine, the way a real browser's history is.
    pub fn visit(&mut self, href: &str) -> bool {
        self.states.visited.insert(href.to_string())
    }

    /// Forgive a sheet whose text changed by some route other than a fetch — the
    /// devtools "edit this CSS" path.
    pub fn invalidate_sheets(&mut self) {
        self.sheets_dirty = true;
    }

    /// True when neither an interaction state nor the media context is asking for a
    /// restyle. The sheet list is not part of this: `restyle` compares the list it is
    /// handed against the one the engine holds, because a sheet turning up late is
    /// news the caller learns from the network, not from anything in here.
    pub fn is_clean(&self) -> bool {
        !self.sheets_dirty && !self.states_dirty
    }

    pub fn rule_count(&self) -> usize {
        self.engine.rule_count()
    }

    /// Recompute `doc`'s styles. `None` means nothing had changed, and the caller
    /// keeps the boxes, display list and frame it already has.
    ///
    /// The sheet list handed in *is* the news: a sheet that arrived late turns up
    /// here as a longer list, and comparing it against what the engine holds is
    /// what notices — the caller does not have to report it separately. Re-adding
    /// costs a CSS parse, so it happens only when that list or the at-rule filtering
    /// changed. A hover costs a cascade and nothing else.
    pub fn restyle(&mut self, doc: &mut Document, sheets: &[SheetRef]) -> Option<StyleStats> {
        let keys: Vec<SheetKey> = sheets
            .iter()
            .map(|s| SheetKey { url: s.url.to_string(), len: s.text.len() })
            .collect();
        if keys == self.held && self.is_clean() {
            return None;
        }
        if keys != self.held || self.sheets_dirty {
            self.engine.clear_sheets();
            for sheet in sheets {
                // Author origin, tagged with where it came from: `url()` inside the
                // sheet and the inspector's "which file is this rule in" both need
                // the URL, and the origin is what loses to `!important` in the UA sheet.
                self.engine.add_sheet(Stylesheet::with_origin(
                    sheet.text,
                    Origin::Author,
                    Some(sheet.url),
                ));
            }
            self.held = keys;
            self.sheets_dirty = false;
        }
        if self.states_dirty {
            self.engine.set_states(self.states.clone());
            self.states_dirty = false;
        }
        self.stats = self.engine.restyle(doc);
        Some(self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orb_core::Color;

    const CSS: &str = "a { color: rgb(1, 2, 3) } a:hover { color: rgb(4, 5, 6) }";

    fn doc() -> Document {
        orb_html::parse("<p>text <a href=x>link</a></p>").doc
    }

    fn link(doc: &Document) -> NodeId {
        let a = doc.lookup("a").unwrap();
        doc.descendants(NodeId::ROOT).into_iter().find(|id| doc.tag_of(*id) == Some(a)).unwrap()
    }

    fn color(doc: &Document, node: NodeId) -> Color {
        orb_css::computed_style(doc, node).map(|s| s.color).unwrap_or(Color::TRANSPARENT)
    }

    #[test]
    fn a_hover_restyles_without_parsing_the_sheet_again() {
        let mut doc = doc();
        let sheets = [SheetRef { url: "https://o.test/a.css", text: CSS }];
        let mut cache = StyleCache::new(MediaCtx::default());
        assert!(cache.restyle(&mut doc, &sheets).is_some(), "the first pass must run");
        let a = link(&doc);
        assert_eq!(color(&doc, a), Color::rgb(1, 2, 3));

        // Nothing has changed since: the caller is told to keep what it has.
        assert!(cache.restyle(&mut doc, &sheets).is_none());

        assert!(cache.set_hover(&doc, Some(a)));
        assert!(!cache.set_hover(&doc, Some(a)), "hovering the same node changes nothing");
        assert!(cache.restyle(&mut doc, &sheets).is_some());
        assert_eq!(color(&doc, a), Color::rgb(4, 5, 6), ":hover won, as it should");
        assert!(cache.restyle(&mut doc, &sheets).is_none(), "and it settled at once");
    }

    #[test]
    fn a_sheet_that_arrives_late_is_the_only_thing_readded() {
        let mut doc = doc();
        let mut cache = StyleCache::new(MediaCtx::default());
        cache.restyle(&mut doc, &[]);
        let a = link(&doc);
        assert_eq!(
            color(&doc, a),
            Color::rgb(0x00, 0x00, 0xEE),
            "the UA sheet alone: a link is blue because the UA says so"
        );
        let one = [SheetRef { url: "https://o.test/a.css", text: CSS }];
        assert!(cache.restyle(&mut doc, &one).is_some(), "a sheet appeared");
        assert_eq!(color(&doc, a), Color::rgb(1, 2, 3));
        // Same URL and length, different bytes: only an invalidation sees that.
        let same_len = [SheetRef {
            url: "https://o.test/a.css",
            text: "a { color: rgb(7, 8, 9) } a:hover { color: rgb(4, 5, 6) }",
        }];
        assert_eq!(same_len[0].text.len(), CSS.len(), "the test needs equal lengths");
        assert!(cache.restyle(&mut doc, &same_len).is_none(), "nothing was reported dirty");
        cache.invalidate_sheets();
        assert!(cache.restyle(&mut doc, &same_len).is_some());
        assert_eq!(color(&doc, a), Color::rgb(7, 8, 9));
    }

    #[test]
    fn media_that_cannot_be_seen_does_not_restyle() {
        let mut cache = StyleCache::new(MediaCtx::default());
        assert!(!cache.set_media(MediaCtx::default()), "the same viewport changes nothing");
        let mut no_hover = MediaCtx::default();
        no_hover.hover_possible = false;
        assert!(cache.set_media(no_hover), "hover: none is a query a page can test");
        let big = StyleCache::media_of(Sz { w: 1200.0, h: 900.0 }, 2.0, false, false);
        assert!(cache.set_media(big));
        assert!(cache.sheet_applies(""), "no attribute means all media");
        assert!(cache.sheet_applies("  All "), "and is case-insensitive");
        assert!(!cache.sheet_applies("(max-width: 400px)"), "we are at 1200 wide");
        assert!(cache.sheet_applies("(min-width: 800px) and (min-resolution: 2dppx)"));
        assert!(cache.sheet_applies("screen"), "which is what a window is");
        assert!(
            !cache.sheet_applies("print"),
            "a print-only sheet never applies to a screen viewport — the honest \
             reading of a MediaCtx that has no media type because nothing here prints"
        );
    }

    #[test]
    fn state_changes_report_exactly_once_each() {
        let mut doc = doc();
        let mut cache = StyleCache::new(MediaCtx::default());
        cache.restyle(&mut doc, &[]);
        let a = link(&doc);
        assert!(cache.set_focus(Some(a)));
        assert!(!cache.set_focus(Some(a)));
        assert!(cache.set_active(Some(a)));
        assert!(!cache.set_active(Some(a)));
        assert!(cache.set_target(Some("top")));
        assert!(!cache.set_target(Some("top")));
        assert!(cache.visit("x"));
        assert!(!cache.visit("x"), "visited is a set, not a counter");
        assert!(!cache.is_clean(), "all of that is dirt");
        assert!(cache.restyle(&mut doc, &[]).is_some());
        assert!(cache.is_clean(), "and the restyle took it");
        assert!(cache.stats.elements > 1, "the whole subtree got a computed style");
    }
}


