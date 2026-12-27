//! The cascade, and the questions that make it run again.
//!
//! [`frits_css`] already answers "what colour is this element"; what it cannot
//! answer is "did anything change since you last asked", which is the question an
//! engine lives or dies by. [`StyleCache`] owns a [`StyleEngine`] and the three
//! kinds of dirt that feed it: the **sheet set** — which stylesheets the page is
//! asking for, and whether they have arrived — the **interaction state** — what is
//! hovered, focused, active or visited — and **which document** the cascade last
//! wrote. Keeping them apart is the point: a hover repaints a couple of boxes,
//! while a stylesheet arrival or a new document recomputes the tree. Merged into
//! one "styles are dirty" flag, they would both cost the same, and moving the mouse
//! over a link would restyle the page as often as loading it.
//!
//! The third kind is the one that cannot be inferred from the other two. A new
//! document arrives with an empty table of computed styles and, very often, with the
//! very sheet set the page before it had — the same stylesheet, or none at all twice
//! running. Compared on sheets and states alone that is nothing having changed, and
//! the answer the cache gives is a page that has never been cascaded: no computed
//! styles, no boxes, a blank frame. [`StyleCache::open_document`] is how the engine
//! says otherwise.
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
//!       |                                                               |
//!       +--new document------------->  drop the old page's states --------|
//!                                                                       v
//!                                                            cascade -> doc.computed
//! ```

use frits_core::dom::{Document, NodeId};
use frits_core::geometry::Sz;
use frits_css::{media_matches, MatchCtx, MediaCtx, Origin, StyleEngine, StyleStats, Stylesheet};
use rayon::prelude::*;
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
    /// A document the cascade has not written yet. The sheet set and the states can both be
    /// unchanged across a navigation and the styles still be wrong, because what they describe
    /// is a document that is no longer here — see [`StyleCache::open_document`].
    doc_dirty: bool,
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
            doc_dirty: true,
            stats: StyleStats::default(),
        }
    }

    /// The viewport and preferences a media query will be tested against.
    ///
    /// `fine_pointer` and `hover_possible` are what a mouse-and-keyboard platform
    /// reports; the shells in this workspace all have one, and `frits-cli`'s headless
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

    /// Forgive a document whose attributes moved under the cascade — a box the reader settled, a control
    /// the page closed — when neither the sheet list nor the interaction states have anything to report.
    ///
    /// The cascade answers `:checked` and `:disabled` out of the document, so an attribute changing is a
    /// style change the comparing of sheets cannot see. The whole document is cascaded again rather than
    /// the elements that moved, because the cascade keeps no record of which element matched which rule —
    /// which makes this the same cost as a `:hover`, and a reader settling a box happens about as often.
    pub fn invalidate_document(&mut self) {
        self.doc_dirty = true;
    }

    /// A document the cascade has never seen is in `Document`'s place now.
    ///
    /// This is dirt the other two kinds cannot report. A new page comes with an empty table of
    /// computed styles and can easily come with the sheet set the last page had — the same
    /// stylesheet fetched again, or no stylesheet at all twice running — so comparing sheets and
    /// states alone answers "nothing has changed" about a document that has never been cascaded.
    ///
    /// What the old page earned goes with it. `:hover`, `:active` and `:focus` are node ids, and
    /// the ids of a document that has been replaced are new numbers standing for new elements:
    /// an element that happens to land on the number the pointer was last over would wear
    /// `:hover` it was never given. The pointer has not moved, but what is under it is being
    /// found out again by whoever hit-tests next, and a press belongs to a document that is gone.
    pub fn open_document(&mut self) {
        self.doc_dirty = true;
        let stale = !self.states.hover.is_empty() || self.states.active.is_some();
        self.states.hover.clear();
        self.states.active = None;
        // The cascade keeps its own copy of the states, so dropping them here only reaches it
        // when it is told to read them again.
        if stale {
            self.states_dirty = true;
        }
    }

    /// True when nothing this cache can see is asking for a restyle: no interaction state, no
    /// media change, no document it has not cascaded yet. The sheet list is not part of this:
    /// `restyle` compares the list it is handed against the one the engine holds, because a
    /// sheet turning up late is news the caller learns from the network, not from anything in
    /// here.
    pub fn is_clean(&self) -> bool {
        !self.sheets_dirty && !self.states_dirty && !self.doc_dirty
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
    ///
    /// What the comparison cannot see is a different document wearing the same sheet set, so a
    /// document the cache has not written yet answers on its own terms — see
    /// [`StyleCache::open_document`].
    pub fn restyle(&mut self, doc: &mut Document, sheets: &[SheetRef]) -> Option<StyleStats> {
        let keys: Vec<SheetKey> = sheets
            .iter()
            .map(|s| SheetKey {
                url: s.url.to_string(),
                len: s.text.len(),
            })
            .collect();
        if keys == self.held && self.is_clean() {
            return None;
        }
        if keys != self.held || self.sheets_dirty {
            self.engine.clear_sheets();
            // Author origin, tagged with where it came from: `url()` inside the
            // sheet and the inspector's "which file is this rule in" both need
            // the URL, and the origin is what loses to `!important` in the UA sheet.
            let parse = |sheet: &SheetRef| {
                Stylesheet::with_origin(sheet.text, Origin::Author, Some(sheet.url))
            };
            // Parsing is independent for each sheet. Rayon's indexed `par_iter`
            // collects in input order, so the cascade keeps document order even
            // when a later sheet finishes parsing first. A single sheet stays on
            // this thread rather than paying for a worker-pool dispatch.
            let parsed: Vec<Stylesheet> = if sheets.len() > 1 {
                sheets.par_iter().map(parse).collect()
            } else {
                sheets.iter().map(parse).collect()
            };
            for sheet in parsed {
                self.engine.add_sheet(sheet);
            }
            self.held = keys;
            self.sheets_dirty = false;
        }
        if self.states_dirty {
            self.engine.set_states(self.states.clone());
            self.states_dirty = false;
        }
        self.doc_dirty = false;
        self.stats = self.engine.restyle(doc);
        Some(self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_core::Color;

    const CSS: &str = "a { color: rgb(1, 2, 3) } a:hover { color: rgb(4, 5, 6) }";

    fn doc() -> Document {
        frits_html::parse("<p>text <a href=x>link</a></p>").doc
    }

    fn link(doc: &Document) -> NodeId {
        let a = doc.lookup("a").unwrap();
        doc.descendants(NodeId::ROOT)
            .into_iter()
            .find(|id| doc.tag_of(*id) == Some(a))
            .unwrap()
    }

    fn color(doc: &Document, node: NodeId) -> Color {
        frits_css::computed_style(doc, node)
            .map(|s| s.color)
            .unwrap_or(Color::TRANSPARENT)
    }

    #[test]
    fn a_hover_restyles_without_parsing_the_sheet_again() {
        let mut doc = doc();
        let sheets = [SheetRef {
            url: "https://o.test/a.css",
            text: CSS,
        }];
        let mut cache = StyleCache::new(MediaCtx::default());
        assert!(
            cache.restyle(&mut doc, &sheets).is_some(),
            "the first pass must run"
        );
        let a = link(&doc);
        assert_eq!(color(&doc, a), Color::rgb(1, 2, 3));

        // Nothing has changed since: the caller is told to keep what it has.
        assert!(cache.restyle(&mut doc, &sheets).is_none());

        assert!(cache.set_hover(&doc, Some(a)));
        assert!(
            !cache.set_hover(&doc, Some(a)),
            "hovering the same node changes nothing"
        );
        assert!(cache.restyle(&mut doc, &sheets).is_some());
        assert_eq!(
            color(&doc, a),
            Color::rgb(4, 5, 6),
            ":hover won, as it should"
        );
        assert!(
            cache.restyle(&mut doc, &sheets).is_none(),
            "and it settled at once"
        );
    }

    #[test]
    fn parallel_sheet_parsing_preserves_cascade_order() {
        let mut doc = doc();
        let sheets = [
            SheetRef {
                url: "https://o.test/first.css",
                text: "a { color: rgb(1, 2, 3) }",
            },
            SheetRef {
                url: "https://o.test/second.css",
                text: "a { color: rgb(4, 5, 6) }",
            },
            SheetRef {
                url: "https://o.test/third.css",
                text: "a { color: rgb(7, 8, 9) }",
            },
        ];
        let mut cache = StyleCache::new(MediaCtx::default());
        assert!(cache.restyle(&mut doc, &sheets).is_some());

        assert_eq!(
            color(&doc, link(&doc)),
            Color::rgb(7, 8, 9),
            "the last sheet in document order must win, not the last to parse"
        );
        let held = cache.engine.sheets();
        assert_eq!(held.len(), sheets.len() + 1, "the UA sheet comes first");
        for (sheet, expected) in held.iter().skip(1).zip(&sheets) {
            assert_eq!(sheet.origin, Origin::Author);
            assert_eq!(sheet.base_url.as_deref(), Some(expected.url));
        }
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
        let one = [SheetRef {
            url: "https://o.test/a.css",
            text: CSS,
        }];
        assert!(cache.restyle(&mut doc, &one).is_some(), "a sheet appeared");
        assert_eq!(color(&doc, a), Color::rgb(1, 2, 3));
        // Same URL and length, different bytes: only an invalidation sees that.
        let same_len = [SheetRef {
            url: "https://o.test/a.css",
            text: "a { color: rgb(7, 8, 9) } a:hover { color: rgb(4, 5, 6) }",
        }];
        assert_eq!(
            same_len[0].text.len(),
            CSS.len(),
            "the test needs equal lengths"
        );
        assert!(
            cache.restyle(&mut doc, &same_len).is_none(),
            "nothing was reported dirty"
        );
        cache.invalidate_sheets();
        assert!(cache.restyle(&mut doc, &same_len).is_some());
        assert_eq!(color(&doc, a), Color::rgb(7, 8, 9));
    }

    #[test]
    fn media_that_cannot_be_seen_does_not_restyle() {
        let mut cache = StyleCache::new(MediaCtx::default());
        assert!(
            !cache.set_media(MediaCtx::default()),
            "the same viewport changes nothing"
        );
        let no_hover = MediaCtx {
            hover_possible: false,
            ..MediaCtx::default()
        };
        assert!(
            cache.set_media(no_hover),
            "hover: none is a query a page can test"
        );
        let big = StyleCache::media_of(
            Sz {
                w: 1200.0,
                h: 900.0,
            },
            2.0,
            false,
            false,
        );
        assert!(cache.set_media(big));
        assert!(cache.sheet_applies(""), "no attribute means all media");
        assert!(cache.sheet_applies("  All "), "and is case-insensitive");
        assert!(
            !cache.sheet_applies("(max-width: 400px)"),
            "we are at 1200 wide"
        );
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
        assert!(
            cache.stats.elements > 1,
            "the whole subtree got a computed style"
        );
    }

    /// The dirt a sheet comparison cannot see: a document the cascade has never written, arriving
    /// with the sheet set the page before it had. Twice with no stylesheet is the common case —
    /// every page that ships no CSS, and every navigation from one of those to another — and what
    /// came out of comparing sheets and states alone was "nothing has changed": a document left
    /// with the empty table of computed styles it arrived with, so no boxes, and a blank frame.
    #[test]
    fn a_new_document_is_cascaded_even_with_the_sheets_it_already_saw() {
        let mut first = doc();
        let mut cache = StyleCache::new(MediaCtx::default());
        assert!(
            cache.restyle(&mut first, &[]).is_some(),
            "the document that arrives is written"
        );
        assert!(
            cache.restyle(&mut first, &[]).is_none(),
            "the same document asked again is not"
        );

        // A second document. Nothing is dirty and the sheet list is the one already held, which
        // is exactly the state a navigation lands in.
        let mut second = frits_html::parse("<p>another page <a href=y>link</a></p>").doc;
        cache.open_document();
        assert!(
            !cache.is_clean(),
            "a document the cascade has not written is dirt of its own"
        );
        assert!(
            cache.restyle(&mut second, &[]).is_some(),
            "…and it is not answered with `None`"
        );
        assert_eq!(
            color(&second, link(&second)),
            Color::rgb(0x00, 0x00, 0xEE),
            "the new document got a cascade, not the empty table it came with"
        );
        assert!(
            cache.restyle(&mut second, &[]).is_none(),
            "one cascade per document is enough"
        );
    }

    /// The other half of the same moment: the states are node ids, and a parse reissues them. A
    /// pointer that has not moved since the last page was on screen was over a number, not over
    /// whatever wears that number now.
    #[test]
    fn the_hover_of_one_document_is_not_the_hover_of_the_next() {
        let sheets = [SheetRef {
            url: "https://o.test/a.css",
            text: CSS,
        }];
        let mut cache = StyleCache::new(MediaCtx::default());
        let mut first = doc();
        cache.restyle(&mut first, &sheets);
        let a = link(&first);
        assert!(cache.set_hover(&first, Some(a)));
        assert!(cache.set_active(Some(a)));
        assert!(cache.restyle(&mut first, &sheets).is_some());
        assert_eq!(
            color(&first, a),
            Color::rgb(4, 5, 6),
            "the pointer and the button are on it"
        );

        let mut second = doc();
        cache.open_document();
        assert!(cache.states.hover.is_empty() && cache.states.active.is_none());
        assert!(
            cache.restyle(&mut second, &sheets).is_some(),
            "dropping them is news the cascade has to be told, not just a field cleared"
        );
        assert_eq!(
            color(&second, link(&second)),
            Color::rgb(1, 2, 3),
            "the same number in a new document is an element nobody has touched"
        );
    }
}
