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

use frits_core::dom::{Document, NodeId, NodeKind};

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
    /// The same image sources with their element identities, for load/error events and dynamic
    /// insertion. The string view above remains the layout and statistics input.
    pub image_nodes: Vec<(NodeId, String)>,
    /// Tab stops, in document order.
    pub focusable: Vec<NodeId>,
    /// The boxes a reader settles — `<input type=checkbox>` and `<input type=radio>` — in document order,
    /// closed or not, settled or not. Kept because the painter asks which of them stand settled every time
    /// the page is drawn again, and a walk of the whole document to find out is a walk per keystroke.
    pub settles: Vec<NodeId>,
    /// `<a href>` count, for the devtools panel.
    pub links: usize,
    /// `<script>` in document order, interleaving the ones whose text came with the document and
    /// the ones the engine has to go and fetch. Like [`Extracted::css`], this is a list the
    /// engine may not group by kind: a page is entitled to expect its scripts to run in the order
    /// it wrote them, and that order is the only thing `document.write`-free code relies on.
    pub scripts: Vec<Script>,
}

/// One stylesheet the page names, in the place the page put it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Css {
    /// A `<style>` element's text, which came with the document.
    Inline(String),
    /// A `<link rel=stylesheet>`, whose text the engine has to go and fetch.
    External(SheetLink),
}

/// One `<script>` the page names, in the place the page put it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
    /// The element's own text.
    Inline {
        text: String,
        typ: String,
        loading: Loading,
    },
    /// The element's `src`; the engine resolves it against the base URL.
    External {
        src: String,
        typ: String,
        loading: Loading,
    },
}

/// How the page says a `<script>` may be loaded — the difference between a script the document
/// waits for and one it does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loading {
    /// Neither mark: the document waits for this script, and everything written behind it waits
    /// with it. This is what a `<script>` with nothing written on it means.
    Blocking,
    /// `async`: fetched alongside everything else and run the moment it is in hand, in no order
    /// with the rest of the page's scripts.
    Async,
    /// `defer`: fetched alongside everything else and kept until the document's own scripts have
    /// all run, then run in the order the page wrote them — before `DOMContentLoaded`.
    Deferred,
}

/// A script together with the element it came from. This is crate-private metadata for the engine's
/// insertion tracking and reply routing; the public [`Script`] shape stays as it was.
#[derive(Debug)]
pub(crate) struct LocatedScript {
    pub node: NodeId,
    pub script: Script,
}

/// A resource hint written on a `<link>`. Keep this separate from [`Extracted`]: hints are
/// engine work, not part of the document's public extraction shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HintKind {
    DnsPrefetch,
    Prefetch,
    Preload,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LocatedHint {
    pub node: NodeId,
    pub kind: HintKind,
    pub href: String,
    /// The `as` destination of a preload. Empty means the link is malformed and is not fetched.
    pub as_: String,
}

impl Script {
    /// When this script is the engine's to run.
    pub fn loading(&self) -> Loading {
        match self {
            Script::Inline { loading, .. } | Script::External { loading, .. } => *loading,
        }
    }

    /// Whether the page means this as JavaScript it expects to run now.
    ///
    /// HTML says a `type` of nothing at all is JavaScript, and so is a MIME type that names it;
    /// everything else — `application/json`, `importmap` — is data that merely lives in a
    /// `<script>`, and running it would be worse than not running it. A `module` is JavaScript
    /// with a separate grammar and import graph, so [`Script::is_module`] routes it to the module
    /// pipeline rather than the classic-script evaluator.
    pub fn is_javascript(&self) -> bool {
        let typ = match self {
            Script::Inline { typ, .. } | Script::External { typ, .. } => typ,
        };
        let typ = typ.trim();
        typ.is_empty()
            || matches!(
                typ.to_ascii_lowercase().as_str(),
                "text/javascript"
                    | "application/javascript"
                    | "application/x-javascript"
                    | "text/ecmascript"
                    | "application/ecmascript"
                    | "text/jscript"
            )
    }

    /// `<script type=module>` uses the module grammar rather than the classic-script grammar
    /// (`import` is a syntax error in a classic script). The engine uses this bit to route the
    /// element to its module loader instead of trying it as a classic fallback.
    pub fn is_module(&self) -> bool {
        match self {
            Script::Inline { typ, .. } | Script::External { typ, .. } => {
                typ.trim().eq_ignore_ascii_case("module")
            }
        }
    }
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
fn attr(doc: &Document, id: NodeId, name: Option<frits_core::Atom>) -> Option<&str> {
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
    tabindex: Option<frits_core::Atom>,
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
    title: Option<frits_core::Atom>,
    link: Option<frits_core::Atom>,
    style: Option<frits_core::Atom>,
    script: Option<frits_core::Atom>,
    img: Option<frits_core::Atom>,
    svg: Option<frits_core::Atom>,
    base: Option<frits_core::Atom>,
    a: Option<frits_core::Atom>,
    input: Option<frits_core::Atom>,
    button: Option<frits_core::Atom>,
    textarea: Option<frits_core::Atom>,
    select: Option<frits_core::Atom>,
    href: Option<frits_core::Atom>,
    rel: Option<frits_core::Atom>,
    src: Option<frits_core::Atom>,
    media: Option<frits_core::Atom>,
    typ: Option<frits_core::Atom>,
    as_: Option<frits_core::Atom>,
    disabled: Option<frits_core::Atom>,
    tabindex: Option<frits_core::Atom>,
    async_: Option<frits_core::Atom>,
    defer: Option<frits_core::Atom>,
}

impl Names {
    fn new(doc: &Document) -> Names {
        Names {
            title: doc.lookup("title"),
            link: doc.lookup("link"),
            style: doc.lookup("style"),
            script: doc.lookup("script"),
            img: doc.lookup("img"),
            svg: doc.lookup("svg"),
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
            as_: doc.lookup("as"),
            disabled: doc.lookup("disabled"),
            tabindex: doc.lookup("tabindex"),
            async_: doc.lookup("async"),
            defer: doc.lookup("defer"),
        }
    }
}

/// Walk the document. Cheap enough to run on every parse, and run nowhere else.
pub fn extract(doc: &Document) -> Extracted {
    let (mut out, scripts, _) = extract_with_scripts(doc);
    out.scripts = scripts.into_iter().map(|located| located.script).collect();
    out
}

/// The same walk, with script and resource-hint element identities kept separately for the engine.
/// The public [`Extracted::scripts`] view is filled by [`extract`]; the engine uses these views to
/// avoid mistaking parser elements for newly inserted ones on a later DOM walk.
pub(crate) fn extract_with_scripts(
    doc: &Document,
) -> (Extracted, Vec<LocatedScript>, Vec<LocatedHint>) {
    let mut out = Extracted::default();
    let mut scripts = Vec::new();
    let mut hints = Vec::new();
    let n = Names::new(doc);

    for id in doc.descendants(NodeId::ROOT) {
        let Some(node) = doc.node(id) else { continue };
        if node.kind != NodeKind::Element {
            continue;
        }
        let tag = node.tag;
        // Every name we care about was looked up once; `None` means the page never
        // used it, and `Some(tag) == None` is then false for every node, as it must be.
        let is = |name: Option<frits_core::Atom>| name == Some(tag);

        if is(n.title) {
            // The first <title> wins; a page with two is a page not worth arguing with.
            if out.title.is_none() {
                out.title = Some(
                    doc.text_content(id)
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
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
        } else if is(n.script) {
            // `src` and text are not both a thing: HTML reads `src` and ignores the element's
            // contents when it is there, and the walk keeps that choice rather than inventing one.
            let typ = attr(doc, id, n.typ).unwrap_or("").to_string();
            // `async` and `defer` are both about the fetch, so on a script whose text came with
            // the document there is no fetch for either to describe and HTML reads neither: an
            // inline script runs where it is written. Where both are written on an external one,
            // `async` wins and the document stops waiting for it, which is the milder of the two
            // promises and the one HTML gives.
            let marked = |name: Option<frits_core::Atom>| name.is_some_and(|a| doc.has_attr(id, a));
            let src = attr(doc, id, n.src);
            let loading = match src {
                Some(_) if marked(n.async_) => Loading::Async,
                Some(_) if marked(n.defer) => Loading::Deferred,
                _ => Loading::Blocking,
            };
            if let Some(src) = src {
                scripts.push(LocatedScript {
                    node: id,
                    script: Script::External {
                        src: src.to_string(),
                        typ,
                        loading,
                    },
                });
            } else {
                let text = doc.text_content(id);
                if !text.trim().is_empty() {
                    scripts.push(LocatedScript {
                        node: id,
                        script: Script::Inline { text, typ, loading },
                    });
                }
            }
        } else if is(n.link) {
            if let Some(h) = attr(doc, id, n.href) {
                let rel = attr(doc, id, n.rel).unwrap_or("");
                let is_css = rel
                    .split_ascii_whitespace()
                    .any(|w| w.eq_ignore_ascii_case("stylesheet"));
                let type_ok =
                    attr(doc, id, n.typ).is_none_or(|ty| ty.eq_ignore_ascii_case("text/css"));
                if is_css && type_ok {
                    out.css.push(Css::External(SheetLink {
                        href: h.to_string(),
                        media: attr(doc, id, n.media).unwrap_or("").to_string(),
                        disabled: n.disabled.is_some_and(|d| doc.has_attr(id, d)),
                    }));
                }
                for word in rel.split_ascii_whitespace() {
                    let kind = if word.eq_ignore_ascii_case("dns-prefetch") {
                        Some(HintKind::DnsPrefetch)
                    } else if word.eq_ignore_ascii_case("prefetch") {
                        Some(HintKind::Prefetch)
                    } else if word.eq_ignore_ascii_case("preload") {
                        Some(HintKind::Preload)
                    } else {
                        None
                    };
                    if let Some(kind) = kind {
                        if !hints
                            .iter()
                            .any(|hint: &LocatedHint| hint.node == id && hint.kind == kind)
                        {
                            hints.push(LocatedHint {
                                node: id,
                                kind,
                                href: h.to_string(),
                                as_: attr(doc, id, n.as_).unwrap_or("").to_string(),
                            });
                        }
                    }
                }
            }
        } else if is(n.img) || is(n.svg) {
            if let Some(s) = doc.replaced_image_source(id) {
                out.images.push(s.clone());
                out.image_nodes.push((id, s));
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
        // A hidden field is the form's own business: the user-agent sheet gives it no box, and a
        // keyboard that stopped somewhere the reader cannot see — with no ring to show and nothing
        // typed into — would be worse than a keyboard that never mentioned it.
        let hidden =
            is(n.input) && attr(doc, id, n.typ).is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
        if stop && !hidden && !n.disabled.is_some_and(|d| doc.has_attr(id, d)) {
            out.focusable.push(id);
        }
        // The two boxes a reader settles, kept for the painter. A closed one stays on the list: closing a
        // control stops a reader settling it, and says nothing about the tick the page wrote for it.
        if is(n.input)
            && attr(doc, id, n.typ).is_some_and(|t| {
                t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")
            })
        {
            out.settles.push(id);
        }
    }
    (out, scripts, hints)
}

/// A document with the parts a walk looks for, and the noise it must ignore.
#[cfg(test)]
fn page() -> frits_core::dom::Document {
    frits_html::parse(
        r#"<!doctype html><html lang="en"><head>
             <title>  Orbit&#32;   Browser </title>
             <base href="/docs/">
             <link rel=stylesheet href=a.css>
             <link rel="alternate stylesheet" href=alt.css media=print>
             <link rel=stylesheet href=off.css disabled>
             <link rel=icon href=favicon.ico>
             <link href=norel.css>
             <style>p { color: red }</style>
             <script>var first = 1;</script>
             <script src=app.js></script>
             <script type="application/json">{"data": "not code"}</script>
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
        assert_eq!(
            x.title.as_deref(),
            Some("Orbit Browser"),
            "collapsed and entities resolved"
        );
        assert_eq!(x.base.as_deref(), Some("/docs/"), "the first <base> wins");
        assert_eq!(x.inline_css().collect::<Vec<_>>(), ["p { color: red }"]);
        let hrefs: Vec<&str> = x.sheets().map(|s| s.href.as_str()).collect();
        assert_eq!(
            hrefs,
            ["a.css", "alt.css", "off.css"],
            "rel must say stylesheet"
        );
        assert_eq!(x.sheets().nth(1).unwrap().media, "print");
        assert!(
            x.sheets().nth(2).unwrap().disabled,
            "a disabled sheet is still reported, not applied"
        );
        let kinds: Vec<&str> = x
            .css
            .iter()
            .map(|c| match c {
                Css::Inline(_) => "style",
                Css::External(_) => "link",
            })
            .collect();
        assert_eq!(
            kinds,
            ["link", "link", "link", "style"],
            "cascade order is document order"
        );
        assert_eq!(x.images, vec!["i.png", "i.png"], "the count is the stat");
        assert_eq!(x.links, 1, "an <a> with no href is not a link");
        let scripts: Vec<&str> = x
            .scripts
            .iter()
            .map(|s| match s {
                Script::Inline { text, .. } => text.as_str(),
                Script::External { src, .. } => src.as_str(),
            })
            .collect();
        assert_eq!(
            scripts,
            ["var first = 1;", "app.js", "{\"data\": \"not code\"}"],
            "document order, the ones with a body and the ones with a src interleaved"
        );
        assert!(x.scripts[0].is_javascript() && x.scripts[1].is_javascript());
        assert!(
            !x.scripts[2].is_javascript(),
            "a JSON block is data that happens to live in a <script>"
        );
    }

    /// `async` and `defer` are a fact about the tag, and the three queues the engine builds its
    /// script order out of come from nothing else. Where both are written HTML reads `async` alone;
    /// where there is no `src` there is no fetch for either mark to be about.
    #[test]
    fn a_script_carries_the_mark_the_page_put_on_it() {
        let doc = frits_html::parse(
            "<script src=\"plain.js\"></script>\n\
             <script async src=\"fast.js\"></script>\n\
             <script defer src=\"last.js\"></script>\n\
             <script async defer src=\"both.js\"></script>\n\
             <script defer>var inline = 1;</script>",
        )
        .doc;
        let x = extract(&doc);
        let marks: Vec<(&str, Loading)> = x
            .scripts
            .iter()
            .map(|s| match s {
                Script::External { src, .. } => (src.as_str(), s.loading()),
                Script::Inline { text, .. } => (text.as_str(), s.loading()),
            })
            .collect();
        assert_eq!(
            marks,
            [
                ("plain.js", Loading::Blocking),
                ("fast.js", Loading::Async),
                ("last.js", Loading::Deferred),
                // One tag, both marks: `async` is the one HTML reads, because a script to be run
                // whenever its bytes turn up is not also one being kept for the end of the page.
                ("both.js", Loading::Async),
                // Nothing to fetch, so nothing to defer: the mark describes a fetch that is never
                // going to happen and the script runs where it is written.
                ("var inline = 1;", Loading::Blocking),
            ],
            "each script came out with the mark the page wrote on it"
        );
    }

    #[test]
    fn a_script_body_is_code_and_not_markup() {
        // `<` and `</p>` inside a script are the reason raw-text elements exist: were the body
        // tokenised as markup, this page would end at the `</p>` and carry a script cut in half.
        let doc = frits_html::parse("<script>if (a < b) { go('</p>'); }</script><p>after</p>").doc;
        let x = extract(&doc);
        let Some(Script::Inline { text, .. }) = x.scripts.first() else {
            panic!("a script with no src is its own text: {:?}", x.scripts);
        };
        assert_eq!(
            text, "if (a < b) { go('</p>'); }",
            "raw text, entities and all, untokenised"
        );
    }

    #[test]
    fn what_a_script_is_typed_as_decides_whether_it_runs() {
        let doc = frits_html::parse(
            "<script type=' text/javascript '>a()</script>\
             <script type=module>import x from 'y'</script>\
             <script type=importmap>{}</script>",
        )
        .doc;
        let x = extract(&doc);
        assert_eq!(x.scripts.len(), 3);
        assert!(
            x.scripts[0].is_javascript(),
            "a MIME type that means JavaScript, spaced as authored"
        );
        assert!(x.scripts[1].is_module() && !x.scripts[1].is_javascript());
        assert!(!x.scripts[2].is_javascript() && !x.scripts[2].is_module());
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

    /// A hidden field belongs to the form and not to the page: it is given no box, and it is not
    /// somewhere the keyboard can be. `type` is a keyword, so a page writing `HIDDEN` meant the
    /// same field.
    #[test]
    fn a_hidden_field_is_not_a_stop_for_the_keyboard() {
        let doc = frits_html::parse(
            "<input name=a><input type=hidden name=h><input type=HIDDEN name=j>\\\n             <input type=checkbox name=c><input name=b>",
        )
        .doc;
        let x = extract(&doc);
        let name = doc.lookup("name").unwrap();
        let names: Vec<&str> = x
            .focusable
            .iter()
            .map(|id| attr(&doc, *id, Some(name)).unwrap())
            .collect();
        assert_eq!(
            names, ["a", "c", "b"],
            "hidden is out in either case, and a checkbox — which has a box to wear a ring in — is not"
        );
    }

    /// The boxes a reader settles are kept for the painter — closed ones among them, since a disabled box
    /// still wears the tick the page wrote for it — and nothing else is on the list.
    #[test]
    fn the_boxes_a_reader_settles_are_kept_for_the_painter() {
        let doc = frits_html::parse(
            "<input name=a><input type=checkbox name=c><input type=RADIO name=r>\\\n             <input type=checkbox name=d disabled><input type=hidden name=h><button>b</button>",
        )
        .doc;
        let x = extract(&doc);
        let name = doc.lookup("name").unwrap();
        let names: Vec<&str> = x
            .settles
            .iter()
            .map(|id| attr(&doc, *id, Some(name)).unwrap())
            .collect();
        assert_eq!(
            names,
            ["c", "r", "d"],
            "the two kinds of box, either spelling of the type, and a closed one still painted"
        );
    }

    #[test]
    fn a_document_without_a_head_yields_empties_rather_than_panicking() {
        let frag = frits_html::parse("<p>only a paragraph");
        let x = extract(&frag.doc);
        assert_eq!(
            x,
            Extracted::default(),
            "no title, no sheets, no images, no stops"
        );
        let bare = extract(&frits_html::parse("<select></select>").doc);
        assert_eq!(
            bare.focusable.len(),
            1,
            "a form control with no form around it"
        );
    }

    #[test]
    fn resource_hints_keep_their_kind_and_preload_destination() {
        let doc = frits_html::parse(
            "<link rel='dns-prefetch' href='//cdn.example.test/a'>\
             <link rel='prefetch' href='/next.html'>\
             <link rel='preload' href='/app.js' as='script'>\
             <link rel='preconnect' href='https://ignored.example.test'>",
        )
        .doc;
        let (_, _, hints) = extract_with_scripts(&doc);
        let values: Vec<(HintKind, &str, &str)> = hints
            .iter()
            .map(|hint| (hint.kind, hint.href.as_str(), hint.as_.as_str()))
            .collect();
        assert_eq!(
            values,
            [
                (HintKind::DnsPrefetch, "//cdn.example.test/a", ""),
                (HintKind::Prefetch, "/next.html", ""),
                (HintKind::Preload, "/app.js", "script"),
            ]
        );
    }
}
