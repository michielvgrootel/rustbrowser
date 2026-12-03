//! The DOM read for what the engine must go and fetch, and what the user can
//! click.
//!
//! One pre-order walk collects everything the pipeline needs beyond the document
//! itself: the `<title>` for the tab, the `<base href>` every other URL resolves
//! against, the stylesheets to restyle with when they land, the images to paint,
//! and the elements Tab can stop on. Walking once per parse keeps this O(nodes)
//! whatever the page, and keeps the questions the engine asks later — "what does
//! Tab do here?", "how many links on this page?" — answered out of a small
//! already-computed list instead of another tree walk per keypress.
//!
//! URLs stay **raw** here. Resolution needs the document's base URL, which is a
//! networking fact rather than a DOM one, and `<base>` can be authored *after*
//! the links it rewrites — so the engine resolves after this walk, in document
//! order, against the base this walk found.
//!
//! Names are looked up with [`Document::lookup`] rather than interned: the parser
//! has already interned every tag and attribute a page actually uses, and a name
//! that is absent from the interner is, by definition, absent from the document.

use orb_core::dom::{Document, NodeId, NodeKind};

/// A `<link rel=stylesheet>`, as authored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetLink {
    /// The `href`; the engine resolves it against the base URL.
    pub href: String,
    /// The raw `media` attribute; empty means "all".
    pub media: String,
    /// `disabled`, which in HTML means "do not apply this sheet".
    pub disabled: bool,
}

/// Everything one document walk turns up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extracted {
    pub title: Option<String>,
    /// `<base href>`, as authored. The first one wins, as HTML prescribes.
    pub base: Option<String>,
    /// The page's stylesheets in the order the page wrote them, `<style>` blocks and
    /// `<link>`s interleaved. That order *is* their precedence, so this is not a list
    /// the engine may group by kind; [`Extracted::inline_css`] and
    /// [`Extracted::sheets`] are the views for callers that only want one kind.
    pub css: Vec<Css>,
    /// `<img src>` in document order; duplicates kept, because the count is a stat.
    pub images: Vec<String>,
    /// Tab stops, in document order.
    pub focusable: Vec<NodeId>,
    /// `<a href>` count, for the devtools panel.
    pub links: usize,
}

/// One stylesheet the page names, in the place the page put it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Css {
    /// A `<style>` element's text, which came with the document.
    Inline(String),
    /// A `<link rel=stylesheet>`, whose text the engine has to go and fetch.
    External(SheetLink),
}

impl Extracted {
    /// The `<style>` bodies, in document order.
    pub fn inline_css(&self) -> impl Iterator<Item = &str> {
        self.css.iter().filter_map(|c| match c {
            Css::Inline(text) => Some(text.as_str()),
            Css::External(_) => None,
        })
    }

    /// The `<link rel=stylesheet>`s, in document order.
    pub fn sheets(&self) -> impl Iterator<Item = &SheetLink> {
        self.css.iter().filter_map(|c| match c {
            Css::External(link) => Some(link),
            Css::Inline(_) => None,
        })
    }
}

/// `attr` of `id`, through a name that may never have been interned.
fn attr<'a>(doc: &'a Document, id: NodeId, name: Option<orb_core::Atom>) -> Option<&'a str> {
    doc.attr(id, name?).map(str::trim).filter(|v| !v.is_empty())
}

/// Is `id` a keyboard tab stop?
///
/// A `tabindex` decides for itself and outranks everything else: `tabindex="-1"`
/// puts even a `<button>` out of Tab's reach (script-focusable only), which is a
/// thing pages genuinely do to their close buttons. With no attribute, what HTML
/// calls interactive is a stop — form controls, and an `<a>` only if it has an
/// `href`, since one without goes nowhere.
fn in_tab_order(
    doc: &Document,
    id: NodeId,
    tabindex: Option<orb_core::Atom>,
    interactive: bool,
) -> bool {
    match attr(doc, id, tabindex) {
        // `tabindex=""` is a parse error in HTML and browsers read it as 0, so a
        // value we cannot parse keeps the element in the order.
        Some(v) => v.parse::<i32>().map_or(true, |n| n >= 0),
        None => interactive,
    }
}

/// The names a walk needs, looked up once per document instead of per node.
#[derive(Clone, Copy)]
struct Names {
    title: Option<orb_core::Atom>,
    link: Option<orb_core::Atom>,
    style: Option<orb_core::Atom>,
    img: Option<orb_core::Atom>,
    base: Option<orb_core::Atom>,
    a: Option<orb_core::Atom>,
    input: Option<orb_core::Atom>,
    button: Option<orb_core::Atom>,
    textarea: Option<orb_core::Atom>,
    select: Option<orb_core::Atom>,
    href: Option<orb_core::Atom>,
    rel: Option<orb_core::Atom>,
    src: Option<orb_core::Atom>,
    media: Option<orb_core::Atom>,
    typ: Option<orb_core::Atom>,
    disabled: Option<orb_core::Atom>,
    tabindex: Option<orb_core::Atom>,
}

impl Names {
    fn new(doc: &Document) -> Names {
        Names {
            title: doc.lookup("title"),
            link: doc.lookup("link"),
            style: doc.lookup("style"),
            img: doc.lookup("img"),
            base: doc.lookup("base"),
            a: doc.lookup("a"),
            input: doc.lookup("input"),
            button: doc.lookup("button"),
            textarea: doc.lookup("textarea"),
            select: doc.lookup("select"),
            href: doc.lookup("href"),
            rel: doc.lookup("rel"),
            src: doc.lookup("src"),
            media: doc.lookup("media"),
            typ: doc.lookup("type"),
            disabled: doc.lookup("disabled"),
            tabindex: doc.lookup("tabindex"),
        }
    }
}

/// Walk the document. Cheap enough to run on every parse, and run nowhere else.
pub fn extract(doc: &Document) -> Extracted {
    let mut out = Extracted::default();
    let n = Names::new(doc);

    for id in doc.descendants(NodeId::ROOT) {
        let Some(node) = doc.node(id) else { continue };
        if node.kind != NodeKind::Element {
            continue;
        }
        let tag = node.tag;
        // Every name we care about was looked up once; `None` means the page never
        // used it, and `Some(tag) == None` is then false for every node, as it must be.
        let is = |name: Option<orb_core::Atom>| name == Some(tag);

        if is(n.title) {
            // The first <title> wins; a page with two is a page not worth arguing with.
            if out.title.is_none() {
                out.title = Some(
                    doc.text_content(id).split_whitespace().collect::<Vec<_>>().join(" "),
                );
            }
        } else if is(n.base) {
            if out.base.is_none() {
                out.base = attr(doc, id, n.href).map(str::to_string);
            }
        } else if is(n.style) {
            let css = doc.text_content(id);
            if !css.trim().is_empty() {
                out.css.push(Css::Inline(css));
            }
        } else if is(n.link) {
            if let Some(h) = attr(doc, id, n.href) {
                let is_css = attr(doc, id, n.rel).is_some_and(|r| {
                    r.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case("stylesheet"))
                });
                let type_ok =
                    attr(doc, id, n.typ).is_none_or(|ty| ty.eq_ignore_ascii_case("text/css"));
                if is_css && type_ok {
                    out.css.push(Css::External(SheetLink {
                        href: h.to_string(),
                        media: attr(doc, id, n.media).unwrap_or("").to_string(),
                        disabled: n.disabled.is_some_and(|d| doc.has_attr(id, d)),
                    }));
                }
            }
        } else if is(n.img) {
            if let Some(s) = attr(doc, id, n.src) {
                out.images.push(s.to_string());
            }
        }

        // Links and tab stops are not exclusive with the above: an <a> is both.
        let has_href = attr(doc, id, n.href).is_some();
        if is(n.a) && has_href {
            out.links += 1;
        }
        let interactive =
            is(n.input) || is(n.button) || is(n.textarea) || is(n.select) || (is(n.a) && has_href);
        let stop = in_tab_order(doc, id, n.tabindex, interactive);
        if stop && !n.disabled.is_some_and(|d| doc.has_attr(id, d)) {
            out.focusable.push(id);
        }
    }
    out
}

/// A document with the parts a walk looks for, and the noise it must ignore.
#[cfg(test)]
fn page() -> orb_core::dom::Document {
    orb_html::parse(
        r#"<!doctype html><html lang="en"><head>
             <title>  Orbit&#32;   Browser </title>
             <base href="/docs/">
             <link rel=stylesheet href=a.css>
             <link rel="alternate stylesheet" href=alt.css media=print>
             <link rel=stylesheet href=off.css disabled>
             <link rel=icon href=favicon.ico>
             <link href=norel.css>
             <style>p { color: red }</style>
           </head><body>
             <p>Text with <a href="x.html">a link</a> and <a name="anchor">no href</a>.</p>
             <img src=i.png><img src=i.png alt="twice">
             <form><input name=q><input disabled name=d><button tabindex=0>Go</button>
               <textarea tabindex=-1>not a tab stop</textarea></form>
             <div tabindex=2>tabindex</div><div tabindex=-1>neither</div>
           </body></html>"#,
    )
    .doc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_head_is_read_as_the_browser_reads_it() {
        let x = extract(&page());
        assert_eq!(x.title.as_deref(), Some("Orbit Browser"), "collapsed and entities resolved");
        assert_eq!(x.base.as_deref(), Some("/docs/"), "the first <base> wins");
        assert_eq!(x.inline_css().collect::<Vec<_>>(), ["p { color: red }"]);
        let hrefs: Vec<&str> = x.sheets().map(|s| s.href.as_str()).collect();
        assert_eq!(hrefs, ["a.css", "alt.css", "off.css"], "rel must say stylesheet");
        assert_eq!(x.sheets().nth(1).unwrap().media, "print");
        assert!(x.sheets().nth(2).unwrap().disabled, "a disabled sheet is still reported, not applied");
        let kinds: Vec<&str> = x
            .css
            .iter()
            .map(|c| match c {
                Css::Inline(_) => "style",
                Css::External(_) => "link",
            })
            .collect();
        assert_eq!(kinds, ["link", "link", "link", "style"], "cascade order is document order");
        assert_eq!(x.images, vec!["i.png", "i.png"], "the count is the stat");
        assert_eq!(x.links, 1, "an <a> with no href is not a link");
    }

    #[test]
    fn tab_stops_are_in_document_order_and_skippable() {
        let doc = &page();
        let x = extract(doc);
        let names: Vec<String> = x
            .focusable
            .iter()
            .map(|id| {
                let mut s = doc.atom(doc.node(*id).unwrap().tag).to_string();
                if let Some(n) = attr(doc, *id, doc.lookup("name")) {
                    s.push(':');
                    s.push_str(n);
                }
                s
            })
            .collect();
        assert_eq!(
            names,
            ["a", "input:q", "button", "div"],
            "in document order: the disabled input never counts, and `tabindex=-1` \
             puts even the <textarea> and the <div> out of the keyboard's reach"
        );
    }

    #[test]
    fn a_document_without_a_head_yields_empties_rather_than_panicking() {
        let frag = orb_html::parse("<p>only a paragraph");
        let x = extract(&frag.doc);
        assert_eq!(x, Extracted::default(), "no title, no sheets, no images, no stops");
        let bare = extract(&orb_html::parse("<select></select>").doc);
        assert_eq!(bare.focusable.len(), 1, "a form control with no form around it");
    }
}

