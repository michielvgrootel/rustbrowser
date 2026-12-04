//! The pipeline, wired: one struct that takes a URL and produces a frame.
//!
//! [`Engine`] owns a tab's whole world — the document, its styles, its boxes, the
//! subresources still arriving, the back list, the timers — and speaks nothing to the
//! shell but [`EngineBackend`]. All of it runs on one thread, the shell's, driven by
//! [`EngineBackend::pump`]. The only thing that happens anywhere else is *waiting for
//! bytes*, and that is a worker thread blocking on a socket precisely so that the pump
//! never has to.
//!
//! # A navigation, start to finish
//!
//! ```text
//!   load(req)   resolve -> generation++ -> queue the document request
//!        |                (history waits; a failed load must not be in the back list)
//!        v
//!   worker      Client::fetch_blocking, or std::fs for `file:`
//!        v
//!   pump()      decode_html -> orb_html::parse -> Document
//!               extract: title, <base>, sheets, images, tab stops
//!               plan CSS, resolve it, queue every <link> and <img>
//!        v
//!   each reply  Resources -> StyleCache::restyle -> layout_flow -> DisplayList
//!        v
//!   snapshot()  render_scaled(list, tree.scroll) -> RGBA
//! ```
//!
//! A stylesheet that lands ten seconds late is the normal case rather than an edge
//! case: it is stored, the sheet list grows, [`StyleCache`] notices the longer list and
//! reparses only the author sheets, and the tail of the pipeline runs again. Images
//! arrive the same way and land in [`Resources`], where the budget keeps them bounded.
//!
//! # What the pump promises
//!
//! * **Nothing blocks.** A reply is a message on a channel and `try_recv` does not wait
//!   for one, so a server that never answers costs a spinner and not a frozen window.
//! * **A reply nobody wants is dropped.** Every job carries the generation of the
//!   navigation that spawned it; a new navigation or `stop()` raises the counter, and a
//!   reply bearing an older one is discarded unread. That is the whole of navigation
//!   cancellation — no handles, no aborts, no half-written page.
//! * **Work is proportional to the dirt.** A hover cascades without reparsing CSS, a
//!   subresource that changed nothing stops at [`Resources`], and a scroll only moves
//!   the raster origin. A restyle does relayout: styles decide sizes, and the layout
//!   pass is cheap precisely because [`TextMeasurer`] caches every shaping.
//! * **Nothing pretends.** An `<img>` is fetched, decoded, sized from its own pixels and
//!   painted, and a `background-image: url(…)` is fetched and tiled behind its box — put where
//!   `background-position` puts it and drawn at the size `background-size` asks for; `evaluate`
//!   says so rather than returning an empty string.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use rustc_hash::FxHashMap;

use orb_core::dom::{Document, NodeId};
use orb_core::engine::{
    EngineBackend, EngineCapabilities, EngineError, EngineStats, FrameInfo, FrameTarget,
    InputEvent, InputOutcome, LoadReason, LoadRequest, NavEvent, PageInfo, PixelVec,
    Result as EngineResult,
};
use orb_core::geometry::{Pt, Sz};
use orb_core::layout::{LayoutBox, LayoutTree};
use orb_core::paint::{Backgrounds, DisplayList, ImageBits};
use orb_core::{EngineKind, DEFAULT_USER_AGENT};
use orb_css::StyleStats;
use orb_html::decode_html;
use orb_layout::{layout_flow_with_images, Images, TextMeasurer};
use orb_net::{Client, Destination, Request, Url};
use orb_paint::{display_list_with_glyphs, render_scaled};

use crate::extract::{extract, Css, Extracted};
use crate::history::{Entry, History};
use crate::input::{box_of, hit_test, move_focus, FocusDirection, Hit};
use crate::resource::{decode_image, Resources};
use crate::style::{SheetRef, StyleCache};
use crate::timers::Timers;

/// How many exchanges may be out at once. Six is what a browser per host used to be,
/// and it is enough that a page of images streams without a thread per picture.
const CONCURRENCY: usize = 6;

/// Where the current document is in its life.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// No document yet — a tab that has never been anywhere.
    Empty,
    /// The document request is out.
    Fetching,
    /// The document is in and painting; its subresources may still be arriving.
    Loading,
    /// Every subresource the page named has arrived, failed, or been dropped.
    Complete,
    /// The load died; the string is the reason the shell shows.
    Failed(String),
}

impl LoadState {
    pub fn is_loading(&self) -> bool {
        matches!(self, LoadState::Fetching | LoadState::Loading)
    }
}

/// The document a tab is looking at, and everything derived from it.
#[derive(Debug)]
pub struct Page {
    /// Where it came from, redirects included — the address the location bar ends up
    /// showing.
    pub url: Url,
    /// `<base href>` resolved against `url`. Every other URL on the page resolves
    /// against *this*, which is the entire point of `<base>`.
    pub base: Url,
    pub doc: Document,
    /// What the one walk after the parse found.
    pub extracted: Extracted,
    /// The `<title>`, whitespace collapsed. Empty until the page supplies one, and then
    /// the shell falls back to the host.
    pub title: String,
    /// Boxes, once the styles are in. `None` only between the parse and the first pass.
    pub tree: Option<LayoutTree>,
    /// The viewport offset in CSS pixels, always clamped to `scroll_extent`.
    pub scroll: Pt,
    /// The navigation this document came from. Every job it spawned carries it, which is
    /// how a reply for a page nobody is looking at any more is recognised and dropped.
    pub generation: u64,
    pub state: LoadState,
    // ---- what getting here cost, for the inspector ----
    pub network_ms: f64,
    pub parse_ms: f64,
    pub style_ms: f64,
    pub layout_ms: f64,
    pub paint_ms: f64,
    pub total_ms: f64,
    /// Exchanges this page caused, the document request included.
    pub requests: usize,
    /// Payload bytes: document plus every subresource that came back.
    pub bytes: usize,
    /// Subresources the page named, and how many have settled either way. The pair is
    /// what the progress meter is drawn from.
    pub sub_expected: usize,
    pub sub_done: usize,
    /// What the last cascade did, straight from [`orb_css`]: the devtools panel prints
    /// the element and matched-rule counts from here.
    pub style_stats: Option<StyleStats>,
}

impl Page {
    /// `about:blank`. A tab starts with a real, laid-out, paintable document rather than
    /// an `Option`, so nothing downstream has to wonder whether there is a page yet.
    fn blank() -> Page {
        let url = Url::parse("about:blank").expect("`about:` is opaque, and parses");
        Page {
            base: url.clone(),
            url,
            doc: orb_html::parse("").doc,
            extracted: Extracted::default(),
            title: String::new(),
            tree: None,
            scroll: Pt::ZERO,
            generation: 0,
            state: LoadState::Empty,
            network_ms: 0.0,
            parse_ms: 0.0,
            style_ms: 0.0,
            layout_ms: 0.0,
            paint_ms: 0.0,
            total_ms: 0.0,
            requests: 0,
            bytes: 0,
            sub_expected: 0,
            sub_done: 0,
            style_stats: None,
        }
    }
}

/// The navigation in flight. It is kept apart from [`Page`] because a browser carries
/// on showing the old document until the new one's bytes are in hand: which is why
/// [`EngineBackend::page_info`] reports the address of the page on screen and not of the
/// one being fetched.
#[derive(Debug)]
struct Pending {
    reason: LoadReason,
    /// The offset the history entry being returned to had been left at.
    restore: Option<f32>,
    started: Instant,
}

/// A stylesheet the current page asked for, with its URL already resolved. The plan is
/// built once per document so the restyle path — which runs on every hover — allocates
/// nothing and walks no tree.
#[derive(Clone, Debug)]
enum CssPlan {
    /// A `<style>` block. Its text came with the document, so relative `url()` inside it
    /// resolves against the document, and there is never a reason to refetch it.
    Inline { text: String },
    /// A `<link>`. `key` is the resolved URL, which is also its [`Resources`] key.
    External { key: String, media: String },
}

/// What a fetch was for, which is how a reply knows where to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Document,
    Sheet,
    Image,
}

/// One request plus everything a worker thread needs to run it alone.
struct Job {
    client: Client,
    request: Request,
    what: What,
    /// The navigation that wanted it.
    gen: u64,
    /// The URL as asked for. Sheets and images are stored under this rather than under
    /// the URL a redirect ended on, because it is what the page wrote and what the
    /// restyle path already has in hand.
    url: String,
    to: Sender<Done>,
}

/// A worker's answer.
struct Done {
    gen: u64,
    what: What,
    url: String,
    /// Where the bytes actually came from, which for a document is the address a
    /// redirect moved the tab to.
    fetched: Url,
    ms: f64,
    bytes: usize,
    /// `Err` covers a transport failure and any non-2xx, which is what an error page and
    /// a broken image indicator are both drawn from.
    outcome: Result<Payload, String>,
}

/// The body, already in the shape its consumer wants.
enum Payload {
    /// Decoded with the charset the response declared.
    Text(String),
    /// Decoded to RGBA and refcounted for the map.
    Image(Arc<ImageBits>),
}

/// The bytes, before anyone decides how to read them.
struct Fetched {
    url: Url,
    status: u16,
    body: Vec<u8>,
    /// The `Content-Type` charset, if it named one. `None` leaves the decision to
    /// `<meta charset>` and the encoding sniffer, which is the right order.
    charset: Option<String>,
}

/// The engine's side of the network: the queue it could not start yet, the replies
/// nobody has read yet, and the count of what is out on the wire.
///
/// A job gets a thread of its own, which lives exactly as long as the one exchange it is
/// waiting for. That is deliberately not a pool: there is nothing to size, nothing to
/// drain and nothing to shut down, and [`CONCURRENCY`] is what keeps the thread count
/// honest. The thread blocks in `fetch_blocking` so that [`Engine::pump`] never can.
struct Fetcher {
    tx: Sender<Done>,
    rx: Receiver<Done>,
    /// Requests out on the wire. `stop()` does not clear this — the replies are still
    /// coming and still have to be read and thrown away, which is what the generation
    /// counter is for.
    inflight: usize,
}

impl Fetcher {
    fn new() -> Fetcher {
        let (tx, rx) = channel();
        Fetcher { tx, rx, inflight: 0 }
    }

    fn start(&mut self, job: Job) {
        self.inflight += 1;
        std::thread::spawn(move || {
            let to = job.to.clone();
            let done = run_job(job);
            // The receiver dies with the engine, so a tab closed mid-fetch simply means
            // nobody is left who wants the answer.
            let _ = to.send(done);
        });
    }

    /// Hand back what needed no exchange, and count it as though one were out. This is for
    /// `about:`: a document the engine can write for itself arrives through the same queue as
    /// one that came off a socket, which is what keeps the generation counter, the progress
    /// meter and `stop()` true of every address rather than of most.
    fn deliver(&mut self, done: Done) {
        self.inflight += 1;
        let _ = self.tx.send(done);
    }

    /// Every reply waiting, oldest first. Does not wait for one.
    fn drain(&mut self) -> Vec<Done> {
        let mut out = Vec::new();
        while let Ok(done) = self.rx.try_recv() {
            self.inflight = self.inflight.saturating_sub(1);
            out.push(done);
        }
        out
    }
}

/// Do the exchange and put the body in the shape its consumer wants. This is the worker
/// thread, so everything in here is allowed to block.
fn run_job(job: Job) -> Done {
    let Job { client, request, what, gen, url, .. } = job;
    let asked = request.url.clone();
    let started = Instant::now();
    let mut done =
        Done { gen, what, url, fetched: asked, ms: 0.0, bytes: 0, outcome: Err(String::new()) };
    done.outcome = match exchange(&client, request) {
        Err(e) => Err(e),
        Ok(f) => {
            done.fetched = f.url;
            done.bytes = f.body.len();
            if !(200..300).contains(&f.status) {
                Err(format!("HTTP {}", f.status))
            } else if what == What::Image {
                // Decoded here rather than in the pump: a megabyte of PNG is neither
                // parsed nor measured on the thread that answers the window server.
                decode_image(&f.body, &done.url).map(Payload::Image)
            } else {
                Ok(Payload::Text(decode_html(&f.body, f.charset.as_deref()).text))
            }
        }
    };
    done.ms = elapsed_ms(started);
    done
}

/// One exchange, cache, cookies, redirects and `file:`/`data:` included — `orb_net`
/// owns all of that, and its blocking entry point exists for exactly this: a thread of
/// our own that is not inside a future.
fn exchange(client: &Client, request: Request) -> Result<Fetched, String> {
    let res = client.fetch_blocking(request).map_err(|e| e.to_string())?;
    let ctype = res.content_type();
    Ok(Fetched {
        url: res.url.clone(),
        status: res.status,
        charset: ctype.as_ref().and_then(|c| c.charset()).map(str::to_string),
        body: res.body,
    })
}

/// Milliseconds since `t`, the unit every duration in this crate reports in.
fn elapsed_ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}

/// Microseconds since `t`, which is the unit `NavEvent::Stage` counts in.
fn elapsed_micro(t: Instant) -> u64 {
    (t.elapsed().as_secs_f64() * 1_000_000.0) as u64
}

/// Schemes this engine will start a navigation for. Anything else belongs to the shell: a
/// `mailto:` link opens a mail client, it does not load a page. `about:` is in the list
/// because a blank page is a destination — the URL bar accepts it and a link can point at it
/// — and the engine writes that document itself instead of asking anyone for it.
fn is_loadable(url: &Url) -> bool {
    matches!(url.scheme.as_str(), "http" | "https" | "file" | "data" | "about")
}

/// A title as HTML means one: any run of whitespace, newlines included, stands for a
/// single space, and the ends are trimmed. `<title>` content is written across lines more
/// often than not, and a tab strip is not a paragraph.
fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A scroll axis with nothing impossible in it. A `NaN` from a stray wheel delta would
/// otherwise propagate into the offset and take the document somewhere nobody can scroll
/// back from.
fn clamp_axis(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// One tab's engine: the document, everything derived from it, and the work in flight.
pub struct Engine {
    client: Client,
    fetch: Fetcher,
    /// Jobs that could not start because [`CONCURRENCY`] were already out. They live
    /// here rather than in the fetcher so a new navigation can drop them outright, the
    /// running threads being nobody's to cancel.
    queued: VecDeque<Job>,
    page: Page,
    pending: Option<Pending>,
    history: History,
    timers: Timers,
    resources: Resources,
    style: StyleCache,
    /// One shaper per tab, because finding the system fonts costs more than a layout
    /// pass does, and its measurement cache is the reason a restyle is affordable.
    text: TextMeasurer,
    /// The page's stylesheets, resolved and in cascade order. See [`CssPlan`].
    css: Vec<CssPlan>,
    /// The document URL as text, which is what a `<style>` block's `url()`s resolve
    /// against and what a [`SheetRef`] records as its origin.
    doc_url: String,
    viewport: Sz,
    scale: f32,
    user_agent: String,
    /// Sent as `Referer` on everything this page asks for.
    referrer: Option<String>,
    /// A reload: refetch, and refuse to reuse what this tab already holds.
    no_cache: bool,
    /// What the next pump has to redo. Style dirt is *confirmed* — the setters in
    /// [`StyleCache`] answer whether a state change moved anything — so a pointer
    /// crossing a page it does not change costs no cascade at all.
    need_style: bool,
    need_layout: bool,
    need_list: bool,
    /// The last display list. Kept because scrolling is a raster offset rather than a
    /// relayout, and because building one is most of what `snapshot` would redo.
    list: Option<DisplayList>,
    /// Whatever has happened since the shell last asked.
    events: Vec<NavEvent>,
    focus: Option<NodeId>,
    /// What the last `PointerDown` landed on: a release only becomes a click when it
    /// lands on the same element, which is why dragging off a link does not follow it.
    pressed: Option<NodeId>,
    hover_link: Option<String>,
    /// Raised by every navigation. A reply carrying a lower one belongs to a page
    /// nobody is looking at any more.
    gen: u64,
}

impl Engine {
    /// An engine with a client of the stock settings — the cookies, cache and sockets a
    /// single tab needs.
    pub fn new() -> Engine {
        match Client::default_client() {
            Ok(c) => Engine::with_client(c),
            // No TLS and no DNS means no browser, and there is no smaller failure to
            // report than that.
            Err(e) => panic!("cannot build a network client: {e}"),
        }
    }

    /// An engine sharing `client` — and so its cookie jar and HTTP cache — with the rest
    /// of the profile. Cloning a [`Client`] shares those deliberately: a page and its
    /// subresources are one browsing context.
    pub fn with_client(client: Client) -> Engine {
        let (width, height) = orb_core::DEFAULT_VIEWPORT;
        let viewport = Sz::new(width, height);
        let mut engine = Engine {
            client,
            fetch: Fetcher::new(),
            queued: VecDeque::new(),
            page: Page::blank(),
            pending: None,
            history: History::new(),
            timers: Timers::new(),
            resources: Resources::default(),
            style: StyleCache::new(StyleCache::media_of(viewport, 2.0, false, false)),
            text: TextMeasurer::new(),
            css: Vec::new(),
            doc_url: String::new(),
            viewport,
            scale: 2.0,
            user_agent: DEFAULT_USER_AGENT.to_string(),
            referrer: None,
            no_cache: false,
            need_style: true,
            need_layout: true,
            need_list: true,
            list: None,
            events: Vec::new(),
            focus: None,
            pressed: None,
            hover_link: None,
            gen: 0,
        };
        // `about:blank` gets laid out straight away, so the first frame a shell asks for
        // is a white page rather than an uninitialised black one.
        engine.run_pipeline();
        engine.events.clear();
        engine
    }
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

impl Engine {
    /// Resolve a URL the shell or the page wrote against the page's base — `<base href>`
    /// when the document declares one, the document's own URL when it does not.
    fn resolve(&self, raw: &str) -> Option<Url> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        Url::parse_relative(raw, Some(&self.page.base)).ok()
    }

    fn emit(&mut self, event: NavEvent) {
        self.events.push(event);
    }

    /// How far the page can be scrolled, horizontal first. Content shorter than the
    /// viewport cannot scroll at all, hence the clamp.
    fn scroll_max(&self) -> (f32, f32) {
        self.page.tree.as_ref().map_or((0.0, 0.0), |t| {
            (
                (t.scroll_extent.w - t.viewport.w).max(0.0),
                (t.scroll_extent.h - t.viewport.h).max(0.0),
            )
        })
    }

    /// Pull the scroll offset back inside the page and tell the tree, which is what the
    /// raster and the hit test both read.
    fn clamp_scroll(&mut self) {
        let (max_x, max_y) = self.scroll_max();
        let mut s = self.page.scroll;
        s.x = s.x.clamp(0.0, max_x);
        s.y = s.y.clamp(0.0, max_y);
        self.page.scroll = s;
        if let Some(tree) = self.page.tree.as_mut() {
            tree.scroll = s;
        }
    }

    /// A new window size or zoom level. Whether the *cascade* has to run again is the
    /// media queries' business — [`StyleCache::set_media`] says when they could tell the
    /// difference — but boxes always do: every containing block just changed.
    fn set_viewport(&mut self, width: f32, height: f32, scale: f32) {
        let viewport = Sz::new(width.max(1.0), height.max(1.0));
        let scale = if scale.is_finite() { scale.clamp(0.1, 16.0) } else { 1.0 };
        let media = StyleCache::media_of(viewport, scale, false, false);
        let resized = viewport.w != self.viewport.w || viewport.h != self.viewport.h;
        if self.style.set_media(media) {
            self.need_style = true;
        }
        if resized {
            self.viewport = viewport;
            self.need_layout = true;
        }
        self.scale = scale;
    }

    /// The URL-bar meter. The document is worth the first 60% and everything it names
    /// the rest, so a page of images fills steadily instead of jumping.
    fn progress(&self) -> f32 {
        match self.page.state {
            LoadState::Empty => 0.0,
            LoadState::Fetching => 0.3,
            LoadState::Loading => {
                let want = self.page.sub_expected;
                if want == 0 {
                    return 0.6;
                }
                0.6 + 0.4 * (self.page.sub_done.min(want) as f32 / want as f32)
            }
            LoadState::Complete | LoadState::Failed(_) => 1.0,
        }
    }

    /// Begin a navigation. Everything about it is a counter, a queue and some events, so
    /// the call is back before the first byte has moved.
    ///
    /// The current document keeps showing until its successor's parse completes; the
    /// generation goes up now so that anything the old page still had coming is
    /// recognised as stale on arrival.
    fn navigate(&mut self, url: Url, reason: LoadReason, restore: Option<f32>) {
        self.gen += 1;
        let gen = self.gen;
        self.pending = Some(Pending { reason, restore, started: Instant::now() });
        self.page.state = LoadState::Fetching;
        // Interaction state belongs to the document that earned it.
        self.focus = None;
        self.pressed = None;
        self.hover_link = None;
        if self.style.set_focus(None) {
            self.need_style = true;
        }
        if self.style.set_target(None) {
            self.need_style = true;
        }
        // Half-finished subresources of the old page would otherwise be treated as the
        // new page's complete ones and never asked for again.
        self.resources.forget_pending();
        self.queued.clear();
        self.timers.clear();
        self.emit(NavEvent::Started);
        self.emit(NavEvent::UrlChanged(url.serialize()));
        self.request(url, What::Document, gen);
    }

    /// Queue one exchange, starting it immediately when there is room.
    fn request(&mut self, url: Url, what: What, gen: u64) {
        let dest = match what {
            What::Document => Destination::Document,
            What::Sheet => Destination::Stylesheet,
            What::Image => Destination::Image,
        };
        // The key is what the page wrote, not what a redirect ended on: a stylesheet's
        // relative `url()`s and the restyle plan both speak the original address.
        let key = url.serialize();
        if url.scheme == "about" {
            self.fetch.deliver(Done {
                gen,
                what,
                url: key,
                fetched: url,
                ms: 0.0,
                bytes: 0,
                outcome: if what == What::Image {
                    Err("an image has to be bytes, and about: is an address".into())
                } else {
                    Ok(Payload::Text(String::new()))
                },
            });
            return;
        }
        let mut request = Request::get(url)
            .with_destination(dest)
            .with_header("user-agent", &self.user_agent);
        if let Some(referer) = &self.referrer {
            request.headers.insert("referer", referer);
        }
        if self.no_cache {
            // `orb_net` reads this and skips its own cache for the request.
            request.headers.insert("cache-control", "no-cache");
        }
        let job =
            Job { client: self.client.clone(), request, what, gen, url: key, to: self.fetch.tx.clone() };
        if self.fetch.inflight < CONCURRENCY {
            self.fetch.start(job);
        } else {
            self.queued.push_back(job);
        }
    }

    /// Start whatever now fits, which is what a reply leaving the wire has just made
    /// possible.
    fn start_queued(&mut self) {
        while self.fetch.inflight < CONCURRENCY {
            let Some(job) = self.queued.pop_front() else { break };
            self.fetch.start(job);
        }
    }
}

// ---------------------------------------------------------------------------
// the passes
// ---------------------------------------------------------------------------

impl Engine {
    /// The three passes, each run only when something has asked for it.
    ///
    /// Style, then boxes, then the list. A pass that reports nothing changed stops the chain
    /// there: a hover repaints from the list it already has, a new viewport throws the boxes
    /// away and rebuilds the list, and only a new document replaces the tree.
    fn run_pipeline(&mut self) {
        if self.need_style {
            self.restyle();
        }
        if self.need_layout {
            self.relayout();
        }
        if self.need_list {
            self.relist();
        }
    }

    /// The cascade.
    ///
    /// The plan is handed over as a list and [`StyleCache::restyle`] compares it with what
    /// the cascade holds; that comparison is what notices a stylesheet arriving late, so the
    /// engine has no "sheets changed" flag of its own to keep in step. `None` back means
    /// nothing moved — same list, no state change, same media — and the boxes, the list and
    /// the frame on screen all stay valid.
    fn restyle(&mut self) {
        let started = Instant::now();
        let Engine {
            style,
            css,
            resources,
            doc_url,
            page,
            need_style,
            need_layout,
            events,
            ..
        } = self;
        let mut sheets: Vec<SheetRef> = Vec::with_capacity(css.len());
        for plan in css.iter() {
            match plan {
                // A `<style>` element is its own sheet in document order, addressed by the
                // document's URL, which is also what its selectors' relative URLs would
                // resolve against.
                CssPlan::Inline { text } => {
                    sheets.push(SheetRef { url: doc_url, text })
                }
                CssPlan::External { key, media } => {
                    // `all and print` can never match the screen this paints on, and such a
                    // sheet is not even fetched.
                    if !style.sheet_applies(media) {
                        continue;
                    }
                    match resources.sheet(key) {
                        // Still on the wire. The page renders without it, and this same call
                        // once the reply lands will have it.
                        None => {}
                        Some(text) => sheets.push(SheetRef { url: key, text }),
                    }
                }
            }
        }
        let Some(stats) = style.restyle(&mut page.doc, &sheets) else {
            *need_style = false;
            return;
        };
        page.style_ms = elapsed_ms(started);
        page.style_stats = Some(stats);
        *need_style = false;
        // A recomputed cascade means the boxes are wrong. The cascade reports which
        // *elements* changed rather than which properties, so a colour change and a width
        // change look the same from here — and a missed width change is a wrong page, while
        // an extra layout is only a slow one.
        *need_layout = true;
        events.push(NavEvent::Stage {
            stage: "style",
            micro: elapsed_micro(started),
        });
    }

    /// The pictures layout may size a box from, keyed by the `src` as the page wrote
    /// it.
    ///
    /// Raw rather than resolved because that is the only key the formatter can read: a
    /// `<img>`'s attribute is a string, and resolving it needs the document's base,
    /// which is a networking fact this half of the engine owns. What never arrives —
    /// refused, unresolved, still on the wire — is simply not in the map, which is the
    /// same answer as "no image" and the one a box can be sized from.
    fn page_images(&self) -> Images {
        let mut out = Images::default();
        for raw in self.page.extracted.images.iter() {
            if out.contains_key(raw) {
                continue;
            }
            let Some(url) = self.resolve(raw) else { continue };
            if let Some(bits) = self.resources.image(&url.serialize()) {
                out.insert(raw.clone(), bits);
            }
        }
        out
    }

    /// The pictures the display-list walk will be pointed at, keyed by
    /// [`orb_core::style::BgImage::key`] rather than by address.
    ///
    /// A box's own `src` is a string the page wrote and the formatter can read on its own;
    /// a background's `url()` is a string *plus the sheet that wrote it*, and the walk has
    /// neither — so the pair the style carries is the key, and the address it joins to is
    /// this half's secret. Two sheets that both say `bg.png` therefore hold two rows.
    fn background_pictures(&self) -> Backgrounds {
        let mut out = Backgrounds::default();
        for (key, address) in self.background_needs() {
            if let Some(bits) = self.resources.image(&address) {
                out.insert(key, bits);
            }
        }
        out
    }

    /// Every `background-image: url(…)` the laid-out page paints, as the key its picture is
    /// filed under and the address it has to come from.
    ///
    /// The address is what the sheet wrote joined to the sheet (§CSS-BG-3 §3.10: a relative
    /// URL belongs to the stylesheet that carries it), with the document's own base standing
    /// in for the declarations written in the page — `style="…"`, and any sheet the caller
    /// never gave an address. A box that does not exist because `display: none` never
    /// reaches the layout tree and so asks for nothing; a picture no box paints is a picture
    /// nobody downloads.
    fn background_needs(&self) -> FxHashMap<String, String> {
        fn walk(b: &LayoutBox, doc: &Url, out: &mut FxHashMap<String, String>) {
            // Every layer of a box's background names a picture of its own, and every one of
            // them is painted, so a page that wrote `background: a.png, b.png` is holding two
            // files and not the one it happened to list first (§CSS-BG-3 §3.10).
            if let Some(style) = b.style.as_ref() {
                let pictures = style
                    .background_image
                    .iter()
                    .chain(style.background_over.iter().filter_map(|layer| layer.image.as_ref()));
                for image in pictures {
                    // A gradient carries no address, and one picture named twice is one fetch.
                    if let (Some(key), Some((src, base))) = (image.key(), image.url()) {
                        // The sheet the declaration was written in, and the document for the
                        // ones with no sheet of their own — `style="…"`, the UA sheet.
                        let from = match base.and_then(|b| Url::parse(b).ok()) {
                            Some(sheet) => sheet,
                            None => doc.clone(),
                        };
                        if let Ok(url) = Url::parse_relative(src, Some(&from)) {
                            out.entry(key).or_insert_with(|| url.serialize());
                        }
                    }
                }
            }
            for c in &b.children {
                walk(c, doc, out);
            }
        }
        let mut out = FxHashMap::default();
        if let Some(tree) = self.page.tree.as_ref() {
            let base = self.page.base.clone();
            walk(&tree.root, &base, &mut out);
        }
        out
    }

    /// Put the page's background pictures on the wire, and say how many were not already.
    ///
    /// This cannot ride along with [`Engine::plan_and_queue`], which asks for everything the
    /// document names: a `url()` in a stylesheet is only a picture once the cascade has read
    /// that stylesheet and a box exists to paint it, and both happen after the plan. The
    /// same reason lets a late stylesheet name one after the load looked finished — so the
    /// load reopens rather than pretending, since `Complete` is a promise that nothing more
    /// is expected and something more now is.
    fn queue_backgrounds(&mut self) -> usize {
        let gen = self.page.generation;
        let mut asked = 0;
        for address in self.background_needs().values() {
            if !self.resources.want_image(address) {
                continue;
            }
            let Ok(url) = Url::parse(address) else { continue };
            self.resources.mark_image_pending(address);
            self.request(url, What::Image, gen);
            asked += 1;
        }
        if asked > 0 {
            self.page.sub_expected += asked;
            if self.page.state == LoadState::Complete {
                self.page.state = LoadState::Loading;
            }
            self.emit(NavEvent::Progress(self.progress()));
        }
        asked
    }

    /// Boxes.
    ///
    /// Only ever runs with a styled document: the constructor styles `about:blank` before
    /// anything else can ask for a pass, so the missing-tree case here is a document that has
    /// never been through the cascade, and the pass is skipped rather than guessed at.
    fn relayout(&mut self) {
        let started = Instant::now();
        let viewport = self.viewport;
        let images = self.page_images();
        let (root, stats) =
            layout_flow_with_images(&self.page.doc, viewport, &mut self.text, &images);
        self.page.tree = Some(LayoutTree {
            root,
            viewport,
            scroll_extent: stats.scroll,
            scroll: self.page.scroll,
            boxes: stats.boxes,
            line_boxes: stats.line_boxes,
            micro: elapsed_micro(started),
        });
        self.need_layout = false;
        self.need_list = true;
        self.page.layout_ms = elapsed_ms(started);
        // A page that got shorter while the reader was at the bottom has to move them, and
        // the shell's scrollbar has to hear about it either way.
        let before = self.page.scroll;
        self.clamp_scroll();
        if self.page.scroll != before {
            let y = self.page.scroll.y;
            let max = self.scroll_max().1;
            self.emit(NavEvent::Scroll { y, max });
        }
        self.emit(NavEvent::Stage {
            stage: "layout",
            micro: elapsed_micro(started),
        });
        // Boxes are what turn a `url()` in a stylesheet into a picture somebody should be
        // asking for, so this is the earliest the page's wallpapers can be on the wire.
        self.queue_backgrounds();
    }

    /// The display list.
    ///
    /// Built here and kept, rather than inside `snapshot`: scrolling is a raster origin, so
    /// the frame after a wheel event must cost the raster and nothing else.
    ///
    /// The walk shapes text as it goes, through the measurer's glyph sheet: the first frame of a
    /// page rasterises its alphabet and a scroll after it asks for cells that are already there.
    /// The sheet is the measurer's rather than the list's, which is why a restyle that changes no
    /// font costs no rasterisation at all.
    fn relist(&mut self) {
        let started = Instant::now();
        let Some(tree) = self.page.tree.as_ref() else {
            self.need_list = false;
            return;
        };
        // The page's background pictures are gathered before the glyph session opens, because
        // the session borrows the measurer for the whole walk and nothing else can ask the
        // engine for anything while it is held. A `url()` still on the wire is simply not in
        // the map, and its box paints the colour behind it until the reply lands and this
        // pass runs again.
        let backgrounds = self.background_pictures();
        let mut glyphs = self.text.glyphs();
        let list = display_list_with_glyphs(tree, Some(&mut glyphs), &backgrounds);
        let micro = elapsed_micro(started);
        self.list = Some(list);
        self.page.paint_ms = micro as f64 / 1000.0;
        self.need_list = false;
        self.emit(NavEvent::Stage { stage: "paint", micro });
    }
}

// ---------------------------------------------------------------------------
// the pump
// ---------------------------------------------------------------------------

impl Engine {
    /// One turn of the engine, on the shell's thread: replies, timers, then whichever passes
    /// something has dirtied.
    ///
    /// Nothing in here waits for anything. The replies are whatever the worker threads have
    /// already put in the inbox, and a reply to a document nobody is looking at any more is
    /// dropped on arrival rather than applied and undone.
    fn step(&mut self) {
        let replies = self.fetch.drain();
        // Room on the wire freed up with them.
        self.start_queued();
        for done in replies {
            // The page's own count of what it has asked for: a reply to a page the tab has
            // left, or to a navigation `stop` already closed. Not applied and not counted — a
            // slow ad server that finally answers a page nobody is reading has nowhere to go.
            if done.gen != self.gen {
                continue;
            }
            match done.what {
                What::Document => self.apply_document(done),
                What::Sheet => self.apply_sheet(done),
                What::Image => self.apply_image(done),
            }
        }
        // Timers still fire on the shell's clock so that an interval's deadlines stay honest
        // and a navigation clears the queue, but there is nothing here to run them with:
        // [`Engine::evaluate`] says so, and a script that could arm a timer could not have
        // armed it in the first place.
        if !self.timers.is_empty() {
            let mut due = Vec::new();
            self.timers.due(Instant::now(), &mut due);
            for (_, task) in due {
                task.run();
            }
        }
        self.run_pipeline();
    }

    /// Fold a document's bytes into the engine: parse, extract, resolve, and ask for
    /// everything the new page names.
    ///
    /// This is the moment the old page ends. Up to here the previous document has been on
    /// screen and readable, which is what makes following a link feel like turning a page
    /// rather than losing one.
    fn apply_document(&mut self, done: Done) {
        let now = Instant::now();
        // A reply with no navigation waiting behind it means `stop` has already run, and the
        // generation would have caught it; this arm only exists so no path invents a start.
        let Pending { reason, restore, started } =
            self.pending.take().unwrap_or(Pending {
                reason: LoadReason::Script,
                restore: None,
                started: now,
            });
        let text = match done.outcome {
            Ok(Payload::Text(text)) => text,
            // Bytes that are not a document are not a document: rendering `image/png` as text
            // would show a page of replacement characters instead of the shell's own answer.
            Ok(_) => {
                self.fail_navigation(format!("{}: not a document", done.url));
                return;
            }
            Err(err) => {
                self.fail_navigation(format!("{}: {err}", done.url));
                return;
            }
        };

        let parsed = Instant::now();
        let doc = orb_html::parse(&text).doc;
        let extracted = extract(&doc);
        let parse_ms = elapsed_ms(parsed);

        // Everything the old page was goes here, in four assignments — and with the document go
        // its boxes, its list and its focus, which are all addresses inside it.
        self.page.generation = done.gen;
        self.page.doc = doc;
        self.page.extracted = extracted;
        self.page.url = done.fetched.clone();
        self.doc_url = done.fetched.serialize();
        self.page.base = done.fetched.clone();
        self.page.tree = None;
        self.list = None;
        self.page.scroll = Pt::ZERO;
        self.focus = None;
        self.pressed = None;
        self.hover_link = None;
        self.page.requests = 1;
        self.page.bytes = done.bytes;
        self.page.network_ms = done.ms;
        self.page.parse_ms = parse_ms;
        self.page.state = LoadState::Loading;
        self.page.title =
            collapsed(self.page.extracted.title.as_deref().unwrap_or_default());

        // A reload means the bytes have to come again, and a stylesheet this tab still holds
        // would satisfy `want_sheet` and never be asked for.
        if reason == LoadReason::Reload {
            self.resources.clear();
        }
        // `<base href>` resolves against the document URL; after this, everything else on the
        // page resolves against *it*.
        if let Some(raw) = self.page.extracted.base.clone() {
            if let Some(base) = self.resolve(&raw) {
                self.page.base = base;
            }
        }
        // The address this page lives at now counts as visited, so its own link and every copy
        // of it elsewhere go purple; `:target` belongs to the fragment it was opened with.
        let visited = self.doc_url.clone();
        if self.style.visit(&visited) {
            self.need_style = true;
        }
        let target = self.page.url.fragment.clone();
        if self.style.set_target(target.as_deref()) {
            self.need_style = true;
        }

        self.plan_and_queue();
        // Those headers were for this fetch. The next page gets its cache back.
        self.no_cache = false;
        self.need_style = true;
        self.need_layout = true;
        self.need_list = true;

        // The address is only "where you are" once there is a document to look at, and it is
        // not always the one that was asked for: redirects land here.
        let url = self.doc_url.clone();
        self.emit(NavEvent::UrlChanged(url.clone()));
        self.emit(NavEvent::Progress(self.progress()));
        if !self.page.title.is_empty() {
            let title = self.page.title.clone();
            self.emit(NavEvent::Title(title));
        }
        self.record_history(reason);
        let (can_back, can_forward) = (self.history.can_back(), self.history.can_forward());
        self.emit(NavEvent::History { can_back, can_forward });
        self.emit(NavEvent::Stage { stage: "network", micro: (done.ms * 1000.0) as u64 });
        self.emit(NavEvent::Stage { stage: "parse", micro: (parse_ms * 1000.0) as u64 });

        // The reader's place, or the fragment's. Restoring an offset has to survive the clamp,
        // and the clamp needs boxes — so both happen after the first pass, not before it.
        if let Some(y) = restore {
            self.page.scroll.y = y;
        }
        self.run_pipeline();
        if restore.is_some() {
            self.clamp_scroll();
        } else if let Some(fragment) = self.page.url.fragment.clone() {
            // A fragment names an `id`, not a word in the text; an address that matches no
            // element leaves the reader where the page begins, which is what a browser does.
            if let Some(node) = self.element_by_id(&fragment) {
                self.scroll_into_view(node);
            }
        }
        self.page.total_ms = elapsed_ms(started);
        self.finish_if_done();
    }

    /// A navigation that got no document.
    ///
    /// What is on screen stays there and the history is untouched: the shell owns the error
    /// page and owns its wording, and a failed address is not a place the Back button should
    /// stop at.
    fn fail_navigation(&mut self, msg: String) {
        self.page.state = LoadState::Failed(msg.clone());
        self.emit(NavEvent::Failed(msg));
        self.emit(NavEvent::Progress(1.0));
    }

    /// Turn what the document named into the plan the cascade reads, and ask for the parts of
    /// it this tab does not already have.
    ///
    /// Document order is the whole point: `<link>` before `<style>` and `<style>` before
    /// `<link>` have to come out differently, and nothing downstream gets to decide that.
    fn plan_and_queue(&mut self) {
        let gen = self.page.generation;
        self.css.clear();
        let mut expected = 0;
        for entry in self.page.extracted.css.clone() {
            match entry {
                Css::Inline(text) => self.css.push(CssPlan::Inline { text }),
                Css::External(link) => {
                    // A sheet switched off with `disabled` is neither fetched nor applied, and
                    // leaving it out of the plan says both at once.
                    if link.disabled {
                        continue;
                    }
                    let Some(url) = self.resolve(&link.href) else { continue };
                    let key = url.serialize();
                    // `false` means the text is in hand already or somebody has asked: the
                    // second is what stops a `<link>` written twice in one page asking twice,
                    // the first what keeps a re-render from refetching.
                    if self.resources.want_sheet(&key) {
                        self.resources.mark_sheet_pending(&key);
                        self.request(url, What::Sheet, gen);
                        expected += 1;
                    }
                    self.css.push(CssPlan::External { key, media: link.media });
                }
            }
        }
        // Images are fetched and decoded here, on the reply's thread, so that the picture
        // is in the cache by the time a box needs its size and the display list can blit it
        // without another round trip. Their count is also what the URL-bar meter is made of.
        for raw in self.page.extracted.images.clone() {
            let Some(url) = self.resolve(&raw) else { continue };
            let key = url.serialize();
            if self.resources.want_image(&key) {
                self.resources.mark_image_pending(&key);
                self.request(url, What::Image, gen);
                expected += 1;
            }
        }
        self.page.sub_expected = expected;
        self.page.sub_done = 0;
    }

    /// A stylesheet, filed under the address the page wrote rather than the one a redirect
    /// stopped on: the plan asks for the first, and the sheet's own relative `url()`s resolve
    /// against it too.
    fn apply_sheet(&mut self, done: Done) {
        self.page.requests += 1;
        self.page.sub_done += 1;
        match done.outcome {
            Ok(Payload::Text(text)) => {
                self.page.bytes += done.bytes;
                if self.resources.put_sheet(&done.url, text) {
                    // A sheet that lands after the first frame is the case the plan exists
                    // for: the sheets written before it have to go back into the cascade with
                    // this one, and [`StyleCache::restyle`] is the thing that knows how.
                    self.need_style = true;
                }
            }
            // A 404 stylesheet is a page without that stylesheet, not a failed navigation. It
            // still counts as answered, which is what lets the load finish.
            _ => self.resources.fail_sheet(&done.url),
        }
        self.emit(NavEvent::Progress(self.progress()));
        self.finish_if_done();
    }

    /// An image, decoded on the thread that fetched it.
    fn apply_image(&mut self, done: Done) {
        self.page.requests += 1;
        self.page.sub_done += 1;
        match done.outcome {
            Ok(Payload::Image(bits)) => {
                self.page.bytes += done.bytes;
                // Keyed by the `src` the page wrote, which is the key `mark_image_pending`
                // used and the one `want_image` will answer for later.
                self.resources.put_image(bits);
                // A box whose picture has just landed is a box whose size has just become
                // knowable, so every box below it is now wrong: an `<img>` that was an
                // empty slot is the picture's own width wide, and the lines around it
                // have to be broken again.
                self.need_layout = true;
            }
            // A broken image is a hole in the page, not a failed navigation — and the
            // hole is the same size as the one that was there before it, so nothing
            // below it moves.
            _ => self.resources.fail_image(&done.url),
        }
        self.emit(NavEvent::Progress(self.progress()));
        self.finish_if_done();
    }

    /// The document plus everything it named, answered or given up on.
    ///
    /// This is the `load` event's moment and the only place `Complete` is set. A sheet that
    /// 404s counts exactly as much as one that arrived: waiting on a reply that is never coming
    /// is the difference between a loaded page and a spinner for the rest of the afternoon.
    fn finish_if_done(&mut self) {
        if self.pending.is_some() || self.page.state != LoadState::Loading {
            return;
        }
        if self.page.sub_done < self.page.sub_expected {
            return;
        }
        // Belt and braces. `sub_expected` is counted from the plan, so this should not be
        // reachable — but a page that calls itself complete with a stylesheet still on its way
        // keeps changing under the reader.
        if self.fetch.inflight > 0 || !self.queued.is_empty() {
            return;
        }
        self.page.state = LoadState::Complete;
        self.emit(NavEvent::Progress(1.0));
        self.emit(NavEvent::Finished);
    }

    /// Record where we are.
    ///
    /// The entry appears when a document arrives, not when it was asked for: a failed
    /// navigation must not become a place the Back button stops at.
    fn record_history(&mut self, reason: LoadReason) {
        let mut entry = Entry::new(self.doc_url.clone());
        entry.title = self.page.title.clone();
        match reason {
            // A reload is the same address with new bytes, so the entry is replaced where it
            // stands.
            LoadReason::Reload => self.history.replace(entry),
            LoadReason::Back | LoadReason::Forward => {
                // `back`/`forward` have already moved the cursor onto this entry, so the name
                // the page answers to now has to be written back to it: a tab strip and a Back
                // menu that disagree about what a page is called are both wrong. The
                // `TitleChanged` event is [`Engine::apply_document`]'s to send, so this only
                // repairs the list.
                let title = self.page.title.clone();
                self.history.set_title(&title);
            }
            // A new address, so everything past the cursor goes: forward can never come back to
            // a page the user has navigated away from.
            _ => self.history.push(entry),
        }
    }
}

// ---------------------------------------------------------------------------
// geometry, focus, scroll
// ---------------------------------------------------------------------------

impl Engine {
    /// The page as the pipeline holds it, for the things that have to read a document rather
    /// than paint one: [`orb_engine::extract`], an inspector, a test that wants more than
    /// [`EngineBackend::page_info`] can carry.
    ///
    /// A shell drawing a window should not need it. What a window draws comes out of
    /// [`EngineBackend::snapshot`] and everything a tab reports comes out of
    /// [`EngineBackend::pump`]; reading the DOM is a debugging privilege, not a step on the
    /// paint path, which is why it is a borrow of the page rather than a field of it.
    pub fn page(&self) -> &Page {
        &self.page
    }

    /// The element whose `id` is `id`, in document order — the place a fragment points at.
    fn element_by_id(&self, id: &str) -> Option<NodeId> {
        // The interner belongs to the document, so the attribute name has to be looked up
        // rather than named: a page that never wrote an `id` has no atom for one, and then
        // there is nothing for a fragment to have found.
        let key = self.page.doc.lookup("id")?;
        self.page.doc.descendants(NodeId::ROOT).into_iter().find(|node| {
            self.page.doc.attr(*node, key).is_some_and(|value| value == id)
        })
    }

    /// The box a node ended up with, if the page gave it one.
    fn box_for(&self, node: NodeId) -> Option<&LayoutBox> {
        self.page.tree.as_ref().and_then(|t| box_of(&t.root, node))
    }

    /// What the viewport coordinate `(x, y)` is over, or `None` over bare canvas.
    ///
    /// The coordinates are viewport ones: [`hit_test`] adds the layer's own offset, so this
    /// takes the space a window delivers a pointer event in.
    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let tree = self.page.tree.as_ref()?;
        hit_test(tree, &self.page.doc, x, y)
    }

    /// Give the focus to `node`, or take it away.
    ///
    /// The ring belongs to the focused element, so this is a style change; the element is
    /// also scrolled into view, because a caret the reader cannot see has not been placed.
    fn focus_node(&mut self, node: Option<NodeId>) {
        if node == self.focus {
            return;
        }
        self.focus = node;
        if self.style.set_focus(node) {
            self.need_style = true;
        }
        if let Some(node) = node {
            self.scroll_into_view(node);
        }
    }

    /// Scroll by the least that brings `node`'s box whole into the viewport.
    ///
    /// Downward is the case that matters — `Tab` reaching a control below the fold — and the
    /// scroll stops the moment the box fits. Sideways follows only when the box actually
    /// overflows, since a horizontal jump costs the reader their place for little gain.
    fn scroll_into_view(&mut self, node: NodeId) {
        let Some(rect) = self.box_for(node).map(|b| b.rect) else { return };
        let (width, height) = (self.viewport.w, self.viewport.h);
        let (x, y) = (self.page.scroll.x, self.page.scroll.y);
        let mut target = (x, y);
        if rect.y < y {
            target.1 = rect.y;
        } else if rect.y + rect.h > y + height {
            target.1 = rect.y + rect.h - height;
        }
        if rect.w < width {
            if rect.x < x {
                target.0 = rect.x;
            } else if rect.x + rect.w > x + width {
                target.0 = rect.x + rect.w - width;
            }
        }
        if target != (x, y) {
            self.scroll(target.0, target.1);
        }
    }

    /// Move the document to the layer offset `(x, y)`, clamped, and say so if it moved.
    ///
    /// This is the one interaction that runs no pass at all. The boxes and the display list
    /// describe a layer taller than the window; scrolling changes only where the raster pins
    /// it, which is why a flick across a long page costs a repaint and not a relayout.
    fn scroll(&mut self, x: f32, y: f32) -> bool {
        let (max_x, max_y) = self.scroll_max();
        let (x, y) = (clamp_axis(x).clamp(0.0, max_x), clamp_axis(y).clamp(0.0, max_y));
        if (x - self.page.scroll.x).abs() < 0.5 && (y - self.page.scroll.y).abs() < 0.5 {
            // Already there. A wheel at the top of a page has nowhere to go, and a shell that
            // is told so keeps its gesture instead of spending a frame on nothing.
            return false;
        }
        self.page.scroll = Pt::new(x, y);
        // The tree carries the offset because the hit test reads it from there: a document
        // that scrolls under the cursor without the tree moving is one whose links have
        // stopped being where they look.
        if let Some(tree) = self.page.tree.as_mut() {
            tree.scroll = self.page.scroll;
        }
        // Nothing is marked dirty. The display list describes a layer, and this moved only
        // where the raster pins it — which is why a flick across a long page costs a repaint
        // and not a relayout.
        self.emit(NavEvent::Scroll { y, max: max_y });
        true
    }
}

// ---------------------------------------------------------------------------
// pointer, keyboard
// ---------------------------------------------------------------------------

impl Engine {
    /// Move the pointer.
    ///
    /// Three things can follow, and they are checked cheapest first: the address the status
    /// bar shows, the element `:hover` applies to, and — only if a hover rule actually
    /// changed a computed style — the boxes. A page whose links do not change colour under
    /// the cursor costs one string comparison and no cascade at all.
    fn pointer_move(&mut self, x: f32, y: f32) -> InputOutcome {
        let hit = self.hit(x, y);
        // What goes into the status bubble is an address, not an attribute. `two.html` on its
        // own tells a reader nothing about where they are about to land, and
        // [`NavEvent::LinkHover`] promises the resolved one — the same resolution a click uses,
        // so the bubble and the navigation cannot disagree.
        let link = hit
            .as_ref()
            .and_then(|h| h.href(&self.page.doc))
            .and_then(|raw| self.resolve(raw))
            .map(|url| url.serialize());
        if link != self.hover_link {
            self.hover_link = link;
            let href = self.hover_link.clone();
            self.emit(NavEvent::LinkHover(href));
        }
        let node = hit.map(|h| h.node);
        // The setter answers whether any element's style moved, which is what makes a
        // pointer crossing a page it does not change free.
        let restyled = if self.style.set_hover(&self.page.doc, node) {
            self.need_style = true;
            true
        } else {
            false
        };
        if restyled || self.hover_link.is_some() {
            InputOutcome::Consumed
        } else {
            // A page with no hover rules and nothing under the cursor: the shell may still
            // want the motion for a gesture of its own.
            InputOutcome::Ignored
        }
    }

    /// Press.
    ///
    /// Focus and `:active` are the whole of a press. The navigation, if there is one, waits
    /// for the release, so dragging off a link and letting go means what the reader meant.
    fn pointer_down(&mut self, x: f32, y: f32, primary: bool) -> InputOutcome {
        let Some(hit) = self.hit(x, y) else {
            self.pressed = None;
            // A press on the canvas behind the page takes the focus away from whatever had
            // it — the behaviour expected of the one gesture that means "nothing here".
            self.focus_node(None);
            if self.style.set_active(None) {
                self.need_style = true;
            }
            return InputOutcome::Ignored;
        };
        if !primary {
            // A middle press means "somewhere else". Windows are the shell's, so the resolved
            // address goes out as an `OpenTab` and this document stays where it was.
            if let Some(href) = hit.href(&self.page.doc) {
                if let Some(url) = self.resolve(href) {
                    self.emit(NavEvent::OpenTab(url.serialize()));
                    return InputOutcome::Consumed;
                }
            }
            return InputOutcome::Ignored;
        }
        self.pressed = Some(hit.node);
        if self.style.set_active(Some(hit.node)) {
            self.need_style = true;
        }
        // The control a press lands on is the one the keyboard belongs to from now on —
        // provided the page could have reached it with `Tab`, which is what stops a click on
        // a `<div>` being a focus change.
        let order = self.page.extracted.focusable.clone();
        let target = hit.nearest(&order);
        self.focus_node(target);
        InputOutcome::Consumed
    }

    /// Release: a click is a press and a release on one and the same element.
    fn pointer_up(&mut self, x: f32, y: f32) -> InputOutcome {
        let pressed = self.pressed.take();
        if self.style.set_active(None) {
            self.need_style = true;
        }
        let Some(hit) = self.hit(x, y) else { return InputOutcome::Ignored };
        let Some(node) = pressed else { return InputOutcome::Ignored };
        if hit.node != node {
            // Released somewhere else: the press is withdrawn and nothing follows it.
            return InputOutcome::Consumed;
        }
        let Some(href) = hit.href(&self.page.doc) else { return InputOutcome::Consumed };
        let Some(url) = self.resolve(href) else { return InputOutcome::Consumed };
        if self.targets_this_tab(&hit) {
            self.navigate(url.clone(), LoadReason::Link, None);
            InputOutcome::Navigate(url.serialize())
        } else {
            // `target="_blank"` and its relatives ask for a browsing context this engine does
            // not own. The address is resolved here, where the `<base>` is, and the opening is
            // left to whoever has windows.
            self.emit(NavEvent::OpenTab(url.serialize()));
            InputOutcome::Consumed
        }
    }

    /// Whether a click here stays in this tab.
    ///
    /// Absent, empty, or `_self` means this document. `_parent` and `_top` do not: a tab has
    /// no parent to navigate, and treating one as `_self` would put a page an author wrote for
    /// another window where the reader was reading.
    fn targets_this_tab(&self, hit: &Hit) -> bool {
        // The interner is the document's own, so the name has to be looked up rather than
        // named: a page that never wrote `target` has no atom for it, and such a page is the
        // common case.
        let Some(target) = self.page.doc.lookup("target") else { return true };
        let name = hit
            .chain
            .iter()
            .find_map(|id| self.page.doc.attr(*id, target))
            .unwrap_or("_self");
        matches!(name.trim(), "" | "_self")
    }

    /// A key press.
    fn key(&mut self, key: &str, ctrl: bool, shift: bool) -> InputOutcome {
        if ctrl {
            // The shell owns accelerators — reload, back, every address-bar gesture arrives as
            // a command rather than a key — so passing them through is what keeps them.
            return InputOutcome::Ignored;
        }
        match key {
            "Tab" => {
                let order = self.page.extracted.focusable.clone();
                let dir = if shift { FocusDirection::Backward } else { FocusDirection::Forward };
                self.focus_node(move_focus(&order, self.focus, dir));
                // Nothing is reported: the ring is drawn from the focused element's own
                // `:focus` style, which is why the focus change cost a restyle just now.
                InputOutcome::Consumed
            }
            "Escape" => {
                // There is no dialog to dismiss and no page to un-load, but a control can be
                // handed back the keyboard, which is what Escape means here.
                self.focus_node(None);
                InputOutcome::Consumed
            }
            _ => {
                // Nothing is typed and nothing submits: there is no form layer and no script to
                // run. `Ignored` is the truth — the key reached the engine and the engine had
                // no use for it — where `Consumed` would tell the shell a field had taken it.
                InputOutcome::Ignored
            }
        }
    }
}

// ---------------------------------------------------------------------------
// the backend
// ---------------------------------------------------------------------------

/// What this build does and does not do, in the words a shell prints in its engine menu.
/// [`EngineCapabilities::native`] is the ambition; this is the part that exists.
const NOTES: &[&str] = &[
    "No JavaScript: a `<script>` is ignored and `evaluate` answers `Unimplemented`, so a script-driven page stays blank.",
    "An `<img>` and a `background-image: url(…)` are both fetched, decoded and painted; a \
     background goes where `background-position` puts it, at the size `background-size` asks \
     for, and as far along each axis as `background-repeat` carries it.",
    "Forms take focus and the focus ring; nothing is typed into them and no form submits.",
];

impl EngineBackend for Engine {
    fn kind(&self) -> EngineKind {
        EngineKind::Native
    }

    /// The pipeline minus the parts that are not here. The two a reader notices are named in
    /// [`NOTES`]; a shell that greys out a menu item because `javascript` is false is doing
    /// exactly what this field is for.
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            javascript: false,
            dom_events: false,
            // A picture is fetched, decoded, sized from its own pixels and blitted into
            // its box, `object-fit` and `object-position` and all — what is not here is
            // the *choosing* of a picture (`srcset`, `<picture>`) and the drawing of a
            // CSS `url()`, both of which the first note spells out.
            images: true,
            gpu_raster: false,
            notes: NOTES,
            ..EngineCapabilities::native()
        }
    }

    /// Resolve the address and start the exchange. The document on screen stays where it is
    /// until the new one's bytes are in hand.
    ///
    /// The request's viewport, user agent, referrer and cache hint become this tab's settings
    /// for the navigation and for everything the page then asks for: a stylesheet fetched with
    /// a default user agent is a page that loads differently from the one that was asked for.
    fn load(&mut self, req: &LoadRequest) -> EngineResult<()> {
        self.set_viewport(req.width, req.height, req.scale);
        self.user_agent = req.user_agent.clone();
        self.referrer = req.referrer.clone();
        self.no_cache = req.no_cache;
        let text = req.url.trim();
        let url = Url::parse(text).map_err(|e| EngineError::Unsupported(format!("{text}: {e}")))?;
        if !is_loadable(&url) {
            // `mailto:`, `javascript:` and the rest are the shell's to hand to a mailer or a
            // bookmarklet. Refusing here, rather than navigating and failing, is the
            // difference between an address that was never a page and a blank tab.
            return Err(EngineError::Unsupported(url.scheme.clone()));
        }
        self.navigate(url, req.reason, None);
        Ok(())
    }

    /// Fetch this address again, refusing to reuse what this tab already holds.
    fn reload(&mut self) {
        // A tab that has never loaded anything has nothing to ask for again. This is a question
        // about the page, not about its scheme: `about:blank` is an address this engine can
        // load — it writes the document itself — so an untouched tab is told apart from a
        // loaded one by having never been through the pipeline.
        if matches!(self.page.state, LoadState::Empty) {
            return;
        }
        let url = self.page.url.clone();
        // Where the reader was reading is kept: a reload that jumps to the top loses their
        // place in a page that is about to look exactly the same.
        let y = self.page.scroll.y;
        self.no_cache = true;
        self.navigate(url, LoadReason::Reload, Some(y));
    }

    /// Abandon what is on the wire.
    ///
    /// Raising the generation is the whole of the cancellation. Threads already fetching are
    /// nobody's to interrupt, but every reply they carry belongs to a navigation that no
    /// longer exists and is dropped unread; the jobs still queued are dropped outright.
    fn stop(&mut self) {
        if self.pending.is_none() && !self.page.state.is_loading() {
            return;
        }
        self.gen += 1;
        self.pending = None;
        self.queued.clear();
        // A half-counted subresource would leave the meter short forever; the next document
        // counts its own.
        self.resources.forget_pending();
        // Not `Failed`. The reader stopped this on purpose, and the document on screen is the
        // one they asked to keep. What stops is the meter, not the page.
        self.page.state = LoadState::Complete;
        self.emit(NavEvent::Progress(1.0));
    }

    fn back(&mut self) -> bool {
        self.leave_current_entry();
        let Some(entry) = self.history.back() else { return false };
        self.follow_entry(&entry, LoadReason::Back)
    }

    fn forward(&mut self) -> bool {
        self.leave_current_entry();
        let Some(entry) = self.history.forward() else { return false };
        self.follow_entry(&entry, LoadReason::Forward)
    }

    /// A window resize. The costliest line is the viewport: boxes are written for the viewport
    /// they were laid out in, so every one of them is wrong now. The list goes with them; the
    /// styles stay, because a viewport can move a `@media` rule and [`StyleCache`] re-checks
    /// that itself.
    fn resize(&mut self, width: f32, height: f32, scale: f32) {
        self.set_viewport(width, height, scale);
    }

    /// A wheel notch, a trackpad phase, or a scrollbar drag.
    fn scroll_by(&mut self, dx: f32, dy: f32) {
        self.scroll(self.page.scroll.x + dx, self.page.scroll.y + dy);
    }

    /// A scrollbar taken to an absolute position, or a `scrollTo`.
    fn scroll_to(&mut self, x: f32, y: f32) {
        self.scroll(x, y);
    }

    /// One input event, answered with what the shell should do about it.
    fn handle_input(&mut self, ev: &InputEvent) -> InputOutcome {
        match ev {
            InputEvent::PointerMove { x, y } => self.pointer_move(*x, *y),
            // `0` is the left button in every shell's numbering, and the only one with a
            // meaning here; the middle button's "somewhere else" is answered by the press,
            // which is the moment the button is still known.
            InputEvent::PointerDown { x, y, button, .. } => self.pointer_down(*x, *y, *button == 0),
            InputEvent::PointerUp { x, y, .. } => self.pointer_up(*x, *y),
            InputEvent::Wheel { dx, dy, .. } => {
                if self.scroll(self.page.scroll.x + dx, self.page.scroll.y + dy) {
                    InputOutcome::Consumed
                } else {
                    // The page cannot move and says so; the shell is free to keep the gesture.
                    InputOutcome::Ignored
                }
            }
            // The shell owns its accelerators, so `Meta` travels with `Ctrl`.
            InputEvent::Key { key, mods, .. } => self.key(key, mods.ctrl || mods.meta, mods.shift),
            // Focus and visibility change what is worth painting, not what is true: a hidden
            // page keeps its timers for the same reason it keeps its styles, and nothing here
            // holds a caret that has to be handed back.
            _ => InputOutcome::Ignored,
        }
    }

    /// One turn of the machine: read what has come in, run what has gone dirty, and hand over
    /// everything that happened while nobody was looking.
    fn pump(&mut self) -> Vec<NavEvent> {
        self.step();
        std::mem::take(&mut self.events)
    }

    /// Is there a reason to come back?
    ///
    /// A dirty pass counts: [`Engine::handle_input`] and the scroll methods mark work rather
    /// than running it, and the events the passes produce belong to `pump` — so a shell that
    /// painted here would show a frame and lose the title change that produced it.
    fn has_pending_work(&self) -> bool {
        self.pending.is_some()
            || self.page.state.is_loading()
            || self.fetch.inflight > 0
            || !self.queued.is_empty()
            || self.need_style
            || self.need_layout
            || self.need_list
            || !self.timers.is_empty()
    }

    /// A frame, painted now.
    ///
    /// The display list is a layer, so this is a raster at the current offset and nothing
    /// more: the list is rebuilt only when a pass asked for it, never because the reader
    /// scrolled. The list belongs to the viewport the last `resize` carried, so a target of a
    /// different device size is met with the canvas colour past its edge rather than a
    /// relayout — the shell asks for frames at the size it already told us about.
    fn snapshot(&mut self, target: FrameTarget) -> EngineResult<FrameInfo> {
        let FrameTarget::Cpu(px) = target else {
            // There is no Core Animation layer here to hand a pointer into. `orb-webkit`
            // answers this target; a CPU copy is the other engine's fallback as well.
            return Err(EngineError::Unimplemented("Metal layer target"));
        };
        let (width, height) = (px.width, px.height);
        if width == 0 || height == 0 {
            return Err(EngineError::Init("frame target has no size".into()));
        }
        let scale = if px.scale.is_finite() && px.scale > 0.0 { px.scale } else { 1.0 };
        let started = Instant::now();
        // No list at all is a document that has never been through the pipeline. A blank
        // viewport is the honest answer to that; a black one would be a bug report.
        let empty = DisplayList::new();
        let list = self.list.as_ref().unwrap_or(&empty);
        let frame = render_scaled(list, self.page.scroll, width, height, scale);
        Ok(FrameInfo {
            width,
            height,
            scale,
            micro: elapsed_micro(started),
            pixels: Some(PixelVec { width, height, scale, rgba: frame.rgba }),
        })
    }

    /// The inspector's numbers. Every one is counted here rather than estimated, and the one
    /// that is zero is zero because nothing ran.
    fn stats(&self) -> EngineStats {
        let net = self.client.stats();
        let tree = self.page.tree.as_ref();
        let cascade = self.page.style_stats.as_ref();
        EngineStats {
            engine: EngineKind::Native,
            dom_nodes: self.page.doc.live_nodes(),
            elements: cascade.map_or(0, |s| s.elements),
            css_rules: self.style.rule_count(),
            matched_rules: cascade.map_or(0, |s| s.matched_rules),
            layout_boxes: tree.map_or(0, |t| t.boxes),
            line_boxes: tree.map_or(0, |t| t.line_boxes),
            glyphs: self.list.as_ref().map_or(0, |l| l.glyph_count),
            images: self.resources.image_count(),
            requests: self.page.requests,
            bytes: self.page.bytes,
            // Held apart from `requests` because a reload of a cached page is the interesting
            // case: the second load asks for everything and receives nothing.
            cache_hits: net.cache_hits as usize,
            network_ms: self.page.network_ms,
            parse_ms: self.page.parse_ms,
            style_ms: self.page.style_ms,
            layout_ms: self.page.layout_ms,
            paint_ms: self.page.paint_ms,
            script_ms: 0.0,
            total_ms: self.page.total_ms,
            extra: vec![
                // The client is shared with the rest of the profile, so this count is wider
                // than the page. The label says so rather than the number lying.
                ("cache hits (this client)".into(), net.cache_hits.to_string()),
                ("stylesheets".into(), self.css.len().to_string()),
                ("replies in flight".into(), (self.fetch.inflight + self.queued.len()).to_string()),
                (
                    "subresources".into(),
                    format!("{}/{}", self.page.sub_done, self.page.sub_expected),
                ),
            ],
        }
    }

    /// The toolbar's mirror, from the numbers this tab holds.
    fn page_info(&self) -> PageInfo {
        // The address of the document on screen, not of the one being fetched: while a
        // navigation is out the tab is still about the page the reader is looking at.
        let title = if self.page.title.is_empty() {
            self.page.url.host.clone().unwrap_or_else(|| self.doc_url.clone())
        } else {
            self.page.title.clone()
        };
        let (_, max_y) = self.scroll_max();
        PageInfo {
            url: self.doc_url.clone(),
            title,
            progress: self.progress(),
            loading: self.page.state.is_loading(),
            can_back: self.history.can_back(),
            can_forward: self.history.can_forward(),
            // Nothing here makes a sound, and there is no media element to ask.
            audio_playing: false,
            scroll_y: self.page.scroll.y,
            scroll_max: max_y,
        }
    }

    /// There is no script engine in this build.
    ///
    /// Saying so is the whole of the honesty required here: `Ok(String::new())` would look to
    /// a caller exactly like a page that ran and answered nothing, which is how a missing
    /// integration gets mistaken for a working one. A `<script>` on a page is ignored for the
    /// same reason, and [`EngineBackend::capabilities`] says both.
    fn evaluate(&mut self, _source: &str) -> EngineResult<String> {
        Err(EngineError::Unimplemented("javascript"))
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Engine {
    /// Write where the reader is standing onto the entry they are leaving, so that coming back
    /// here later returns them to the paragraph rather than to the top of the page.
    fn leave_current_entry(&mut self) {
        self.history.set_scroll(self.page.scroll.y);
    }

    /// Go to an entry the history list has already chosen.
    ///
    /// `false` when the entry cannot be reached — an address that no longer parses, or a
    /// scheme this engine cannot fetch. In practice neither happens: only a document that
    /// arrived gets into the list, and only an address that can be fetched arrives.
    fn follow_entry(&mut self, entry: &Entry, reason: LoadReason) -> bool {
        let Ok(url) = Url::parse(&entry.url) else { return false };
        if !is_loadable(&url) {
            return false;
        }
        // The offset the entry kept is restored once the new document has been laid out, and
        // clamped there — the page may well have turned out a different height this time.
        self.navigate(url, reason, Some(entry.scroll_y));
        true
    }
}

#[cfg(test)]
mod tests {
    //! Everything here drives a real [`Engine`]: real files read through `orb_net`'s `file:`
    //! scheme, a real cascade, a real raster. What it does not do is wait on a server or on a
    //! clock — a `file:` reply comes off disk, so the only timing a test depends on is how long
    //! it is prepared to pump.

    use super::*;
    use orb_core::engine::Modifiers;
    use orb_core::paint::PaintItem;
    use orb_core::style::BgRepeat;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Two blocks stacked one under the other, so a click can be aimed at either: `40, 20`
    /// lands on the first however the user-agent sheet has spaced the body, `40, 70` on the
    /// second.
    const FIRST: &str = "\
<!doctype html>
<html>
  <head>
    <title>  First
      page </title>
    <link rel=\"stylesheet\" href=\"sheet.css\">
    <style>a { display: block; width: 240px; height: 40px }</style>
  </head>
  <body>
    <a href=\"two.html\">to the second</a>
    <a href=\"two.html#blank\" target=\"_blank\">in a new tab</a>
  </body>
</html>
";

    const SECOND: &str = "<!doctype html><title>Second page</title><p>the one behind the first</p>";

    const SHEET: &str = "body { background: rgb(10, 20, 30) }\n";

    /// A page forty blocks of a hundred pixels tall, alternating red and blue, for the tests
    /// that need something to scroll, something for a scroll to stop against, and a frame whose
    /// offset can be seen from the pixels.
    fn tall_page() -> String {
        let mut html = String::from(
            "<title>Tall</title><style>\
             div { height: 100px; margin: 0; background: rgb(200, 40, 40) }\n\
             .b { background: rgb(40, 40, 200) }\n\
             </style>",
        );
        for row in 0..40 {
            let block = if row % 2 == 0 { "<div>&nbsp;</div>" } else { "<div class=\"b\">&nbsp;</div>" };
            html.push_str(block);
        }
        html
    }

    /// Write a test's fixtures to a directory of its own and hand back the path.
    ///
    /// `orb_net` reads `file:` straight off the disk, which makes this the smallest honest way
    /// to give an engine a document: no socket, no server, no deadline — and still the real URL
    /// resolution, content sniffing and decoding, because nothing here stands in for the client.
    ///
    /// A name may carry directories (`css/site.css`), because which directory a fixture sits in
    /// is often the thing under test: a stylesheet's `url()`s are relative to *it*.
    fn workspace<B: AsRef<[u8]> + ?Sized>(files: &[(&str, &B)]) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let slot = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("orb-engine-{}-{slot}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("somewhere to write the fixtures");
        for (name, body) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("a directory for the fixture");
            }
            std::fs::write(path, body.as_ref()).expect("a fixture written");
        }
        // On macOS the temp directory is a symlink, and a URL is built from the path it was
        // asked for — canonicalising here means the address a fixture is reached by is the
        // address the engine resolves its links against.
        std::fs::canonicalize(&dir).expect("the fixtures are where they were written")
    }

    /// A solid `w` × `h` PNG, for a fixture that has to survive a real decoder.
    fn png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        use image::ImageEncoder;
        let mut out = Vec::new();
        let pixel = [rgba[0], rgba[1], rgba[2], rgba[3]];
        let pixels = pixel.repeat((w * h) as usize);
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(&pixels, w, h, image::ColorType::Rgba8.into())
            .expect("encoding a buffer this test made");
        out
    }

    fn address(dir: &Path, name: &str) -> String {
        format!("file://{}", dir.join(name).display())
    }

    /// Drive the engine until it reports itself finished, keeping everything it handed out on
    /// the way.
    ///
    /// `has_pending_work` says whether there is a reason to come back, and `pump` is the only
    /// way what happened comes out — so a test that asked one and then stopped would drop the
    /// `Done` of a page that finished between the two. The sleep between pumps lets the client's
    /// runtime thread deliver a reply; it is not a deadline the engine is judged by.
    fn settle(engine: &mut Engine, events: &mut Vec<NavEvent>) {
        for _ in 0..400 {
            events.append(&mut engine.pump());
            if !engine.has_pending_work() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the engine never came to rest");
    }

    /// Open a document and come to rest, with everything the engine said while doing so.
    fn open(url: &str) -> (Engine, Vec<NavEvent>) {
        let mut engine = Engine::new();
        let mut events = Vec::new();
        let request = LoadRequest::new(url, 800.0, 600.0);
        engine.load(&request).expect("a file address is loadable");
        settle(&mut engine, &mut events);
        (engine, events)
    }

    fn saw(events: &[NavEvent], what: impl Fn(&NavEvent) -> bool) -> bool {
        events.iter().any(what)
    }

    /// The address the status bubble was last showing, `None` if the engine never filled it.
    fn hover_of(events: &[NavEvent]) -> Option<String> {
        events.iter().rev().find_map(|event| match event {
            NavEvent::LinkHover(href) => href.clone(),
            _ => None,
        })
    }

    #[test]
    fn a_document_arrives_and_says_what_it_is() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let (engine, events) = open(&address(&dir, "one.html"));
        let info = engine.page_info();
        // Every run of whitespace inside `<title>` — the newline included — stands for one
        // space, and the ends of it are not part of the title.
        assert_eq!(info.title, "First page");
        assert_eq!(info.url, address(&dir, "one.html"));
        assert!(!info.loading, "a tab at rest is not loading");
        assert_eq!(info.progress, 1.0);
        assert!(!info.can_back && !info.can_forward, "one page is not a history");
        assert!(saw(&events, |e| matches!(e, NavEvent::Started)));
        assert!(saw(&events, |e| matches!(e, NavEvent::Title(t) if t == "First page")));
        assert!(saw(&events, |e| matches!(e, NavEvent::Progress(p) if *p >= 0.999)));
        // The document and the sheet it named: two exchanges, counted as two.
        let stats = engine.stats();
        assert_eq!(stats.requests, 2, "the page and the stylesheet it asked for");
        assert!(stats.dom_nodes > 0 && stats.elements > 0, "a parsed page has a tree");
        assert!(stats.css_rules >= 2, "the inline rule and the fetched one");
        assert!(stats.matched_rules > 0, "the cascade found something to apply");
        assert!(stats.layout_boxes > 0, "a body with two links in it has boxes");
        assert_eq!(stats.engine, EngineKind::Native);
        assert_eq!(stats.script_ms, 0.0, "there is no script engine to spend time in");
        // The words of the two links reach the list as glyph quads, which is what the sheet the
        // measurer filled them from is for.
        assert!(stats.glyphs > 0, "a page with sentences in it paints sentences");
        assert_eq!(stats.images, 0, "this page names no image");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_frame_is_the_pixels_of_the_page() {
        let tall = tall_page();
        let dir = workspace(&[("tall.html", tall.as_str())]);
        let (mut engine, _) = open(&address(&dir, "tall.html"));
        let info = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(800, 600, 1.0)))
            .expect("a CPU frame is what this engine can paint");
        assert_eq!((info.width, info.height, info.scale), (800, 600, 1.0));
        assert!(info.micro > 0, "a frame that cost nothing was not painted");
        let frame = info.pixels.expect("the target asked for a CPU buffer");
        assert_eq!(frame.rgba.len(), 800 * 600 * 4, "RGBA8, one run per pixel");
        let canvas = &frame.rgba[0..4];
        assert!(
            frame.rgba.chunks_exact(4).any(|pixel| pixel != canvas),
            "forty blocks in the way of the canvas colour is not one flat colour"
        );
        // The list is a layer and the frame is a window onto it, so what a scroll changes is
        // where the raster pins that layer — pixels move, boxes do not.
        let before = frame.rgba;
        engine.scroll_to(0.0, 100.0);
        let moved = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(800, 600, 1.0)))
            .expect("a second frame")
            .pixels
            .expect("the same kind of buffer")
            .rgba;
        assert_ne!(before, moved, "a page scrolled a hundred pixels does not paint the same frame");
        // A target this engine has no way of filling is refused out loud rather than answered
        // with a blank frame that looks like a page.
        let target = FrameTarget::MetalLayer { layer: 0, width: 800, height: 600, scale: 1.0 };
        let metal = engine.snapshot(target);
        assert!(matches!(metal, Err(EngineError::Unimplemented(_))), "no Core Animation here");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A `url()` in a stylesheet is a picture of *that sheet's* directory, and the engine is
    /// the half that owns both addresses: `../img/wall.png` written in `css/site.css` is the
    /// file beside the page rather than one beside the sheet. Once it has arrived, the picture
    /// has to be findable by the pair the style carries, because that pair is all the
    /// display-list walk has to look a background up by.
    #[test]
    fn a_background_picture_comes_from_where_the_sheet_lives() {
        let page = "<title>Wall</title><link rel=stylesheet href=css/site.css><div id=w></div>";
        let sheet = "#w { width: 20px; height: 20px; background-image: url(../img/wall.png) }";
        let wall = png(2, 2, [200, 40, 40, 255]);
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("css/site.css", sheet.as_bytes()),
            ("img/wall.png", wall.as_slice()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));

        let needs = engine.background_needs();
        assert_eq!(needs.len(), 1, "one box paints one background");
        let (key, asked) = needs.iter().next().expect("the picture the sheet named");
        assert_eq!(asked, &address(&dir, "img/wall.png"), "joined against the sheet, not the page");
        assert!(
            engine.background_pictures().contains_key(key),
            "and what came back is filed under the pair the style carries"
        );
        let list = engine.list.as_ref().expect("the page was listed");
        assert!(
            list.items.iter().any(|it| matches!(it, PaintItem::Tile { .. })),
            "the walk found it there and drew it: {:?}",
            list.stats()
        );
        // The picture was not in the document, so it joined the load late — and the load
        // waited for it rather than calling itself finished without it.
        assert_eq!(engine.page.requests, 3, "document, sheet, picture");
        assert_eq!(engine.page.state, LoadState::Complete, "the load came back for the picture");
        assert!(saw(&events, |e| matches!(e, NavEvent::Finished)), "and said so when it had");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A `background` that lists two layers names two files, and the load waits on both: the walk
    /// paints one over the other rather than only the one it happened to read first, which is what
    /// the page means and the opposite of what a stack with a layer missing from it would look like
    /// (§CSS-BG-3 §3.10).
    #[test]
    fn every_layer_of_a_background_asks_for_its_own_picture() {
        let page = concat!(
            "<title>Stack</title>",
            "<style>#w{width:20px;height:20px;background:",
            "url(top.png) no-repeat right bottom / 6px 6px, url(bottom.png)}</style>",
            "<div id=w></div>",
        );
        let top = png(2, 2, [200, 40, 40, 255]);
        let bottom = png(2, 2, [40, 40, 200, 255]);
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("top.png", top.as_slice()),
            ("bottom.png", bottom.as_slice()),
        ]);
        let (engine, _) = open(&address(&dir, "page.html"));

        let needs = engine.background_needs();
        assert_eq!(needs.len(), 2, "two layers, two files, and one of them is not the whole ask");
        assert!(
            needs.keys().any(|k| k.ends_with("top.png"))
                && needs.keys().any(|k| k.ends_with("bottom.png")),
            "each layer's own address is asked for: {needs:?}"
        );
        let filed = engine.background_pictures();
        assert_eq!(filed.len(), 2, "and both answers are filed under the pair their layer carries");

        let list = engine.list.as_ref().expect("the page was listed");
        let copies: Vec<(f32, f32)> = list
            .items
            .iter()
            .filter_map(|it| match it {
                PaintItem::Tile { size, .. } => Some((size.w, size.h)),
                _ => None,
            })
            .collect();
        assert_eq!(
            copies,
            vec![(2.0, 2.0), (6.0, 6.0)],
            "the layer listed last is painted first, and the one listed first rides over it"
        );
        assert_eq!(engine.page.requests, 3, "the document and the two pictures it stands on");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A position and a size written in a sheet are paint facts by the time the page is listed:
    /// the cascade carries them to the style, the walk answers them against the box's padding box
    /// and the picture's own pixels, and the item that comes out is a copy of the size the sheet
    /// asked for in the corner it asked for. That is the whole chain — a file's `right bottom /
    /// 10px 4px` to a copy in the corner — with nothing but real code between the two ends.
    #[test]
    fn a_sheet_sizes_and_places_the_wallpaper_it_shares_a_rule_with() {
        let page = "<title>Corner</title><link rel=stylesheet href=css/site.css><div id=w></div>";
        let sheet = "#w { width: 20px; height: 20px; \
                     background: url(../img/wall.png) no-repeat right bottom / 10px 4px }";
        let wall = png(2, 2, [200, 40, 40, 255]);
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("css/site.css", sheet.as_bytes()),
            ("img/wall.png", wall.as_slice()),
        ]);
        let (engine, _) = open(&address(&dir, "page.html"));

        let list = engine.list.as_ref().expect("the page was listed");
        let (area, origin, size) = list
            .items
            .iter()
            .find_map(|it| match it {
                PaintItem::Tile { area, origin, size, repeat, .. } => {
                    assert_eq!(*repeat, BgRepeat::NONE, "and `no-repeat` came along with it");
                    Some((*area, *origin, *size))
                }
                _ => None,
            })
            .expect("the sheet's wallpaper was listed");
        assert_eq!(
            (origin.x, origin.y),
            (area.right() - 10.0, area.bottom() - 4.0),
            "a copy of the size the sheet wrote, against the far edges of the padding box"
        );
        assert_eq!(
            (size.w, size.h),
            (10.0, 4.0),
            "and the picture is drawn at that size, not at the 2 × 2 it came as"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A background whose address names nothing is a box without a wallpaper, not a page that
    /// never finishes: the failed reply counts exactly as an arrived one, and a picture that
    /// is not in the store is a box that paints the colour behind it.
    #[test]
    fn a_background_that_is_not_there_leaves_the_page_finished() {
        let page = concat!(
            "<title>No wall</title>",
            "<style>#w{width:20px;height:20px;background:url(gone.png)}</style>",
            "<div id=w></div>",
        );
        let dir = workspace(&[("page.html", page)]);
        let (engine, events) = open(&address(&dir, "page.html"));
        assert_eq!(
            engine.page.state,
            LoadState::Complete,
            "a missing picture is answered, not waited on"
        );
        assert_eq!(engine.background_needs().len(), 1, "the `<style>` block asked for one");
        assert!(engine.background_pictures().is_empty(), "nothing arrived, so nothing is filed");
        let list = engine.list.as_ref().expect("the page was listed");
        assert!(
            !list.items.iter().any(|it| matches!(it, PaintItem::Tile { .. })),
            "and the walk painted no wallpaper"
        );
        assert!(saw(&events, |e| matches!(e, NavEvent::Finished)), "the load still finished");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn scrolling_moves_the_layer_and_nothing_else() {
        let tall = tall_page();
        let dir = workspace(&[("tall.html", tall.as_str())]);
        let (mut engine, mut events) = open(&address(&dir, "tall.html"));
        let boxes_before = engine.stats().layout_boxes;
        let (_, max_y) = engine.scroll_max();
        assert!(max_y > 300.0, "forty blocks should outgrow a window of 600 (max_y {max_y})");
        engine.scroll_to(0.0, 4000.0);
        events.append(&mut engine.pump());
        let info = engine.page_info();
        assert!(
            (info.scroll_y - max_y).abs() < 0.51,
            "a request past the bottom stops at it, not past it: {} vs {max_y}",
            info.scroll_y
        );
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Scroll { y, max } if (y - max).abs() < 0.51)),
            "the shell is told where the page ended up"
        );
        assert_eq!(engine.stats().layout_boxes, boxes_before, "a scroll relayouts nothing");
        engine.scroll_to(0.0, -100.0);
        events.append(&mut engine.pump());
        assert_eq!(engine.page_info().scroll_y, 0.0, "above the top is the top");
        assert!(engine.pump().is_empty(), "everything that happened has been handed over");
        engine.scroll_to(0.0, 0.0);
        assert!(engine.pump().is_empty(), "an offset that did not move is not an event");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_click_on_a_link_moves_the_tab_and_says_where() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        assert!(engine.hit(40.0, 20.0).is_some(), "the first link should be under the pointer");
        let motion = InputEvent::PointerMove { x: 40.0, y: 20.0 };
        assert_eq!(engine.handle_input(&motion), InputOutcome::Consumed);
        let events = engine.pump();
        assert_eq!(
            hover_of(&events).as_deref(),
            Some(address(&dir, "two.html").as_str()),
            "the status bubble is filled from the resolved address"
        );
        let press = InputEvent::PointerDown { x: 40.0, y: 20.0, button: 0, click_count: 1 };
        let release = InputEvent::PointerUp { x: 40.0, y: 20.0, button: 0 };
        assert_eq!(engine.handle_input(&press), InputOutcome::Consumed);
        let outcome = engine.handle_input(&release);
        let InputOutcome::Navigate(href) = outcome else {
            panic!("a click on a link is a navigation, not {outcome:?}");
        };
        assert!(href.ends_with("two.html"), "{href}");
        let mut events = Vec::new();
        settle(&mut engine, &mut events);
        assert!(saw(&events, |e| matches!(e, NavEvent::Title(t) if t == "Second page")));
        assert_eq!(engine.page_info().title, "Second page");
        assert!(engine.page_info().can_back, "a link followed is a place to go back to");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_link_that_wants_another_tab_asks_for_one() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        let motion = InputEvent::PointerMove { x: 40.0, y: 70.0 };
        engine.handle_input(&motion);
        events.append(&mut engine.pump());
        assert_eq!(
            hover_of(&events).as_deref(),
            Some(address(&dir, "two.html#blank").as_str()),
            "the pointer should be over the second of the two links"
        );
        let press = InputEvent::PointerDown { x: 40.0, y: 70.0, button: 0, click_count: 1 };
        let release = InputEvent::PointerUp { x: 40.0, y: 70.0, button: 0 };
        engine.handle_input(&press);
        assert_eq!(
            engine.handle_input(&release),
            InputOutcome::Consumed,
            "a link that wants a new tab leaves this one alone, so there is nothing to obey"
        );
        events.append(&mut engine.pump());
        let asked_for = address(&dir, "two.html#blank");
        let opened = saw(&events, |e| matches!(e, NavEvent::OpenTab(u) if *u == asked_for));
        assert!(opened, "the request for a tab is the shell's to answer, not the engine's");
        assert_eq!(engine.page_info().title, "First page", "this tab kept its document");
        assert!(!engine.page_info().can_back, "and asked for no history");
        // A middle press asks for a tab the same way, and navigates nothing.
        let middle = InputEvent::PointerDown { x: 40.0, y: 70.0, button: 1, click_count: 1 };
        assert_eq!(engine.handle_input(&middle), InputOutcome::Consumed);
        events.append(&mut engine.pump());
        let asked = events.iter().filter(|e| matches!(e, NavEvent::OpenTab(_))).count();
        assert_eq!(asked, 2, "a click and a middle press each ask once");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn input_the_engine_cannot_use_is_handed_back() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let letter = InputEvent::Key {
            key: "a".into(),
            chars: Some("a".into()),
            code: "KeyA".into(),
            mods: Modifiers::default(),
        };
        assert_eq!(engine.handle_input(&letter), InputOutcome::Ignored, "nothing here takes text");
        let tab = InputEvent::Key {
            key: "Tab".into(),
            chars: None,
            code: String::new(),
            mods: Modifiers::default(),
        };
        let ring = engine.handle_input(&tab);
        assert_eq!(ring, InputOutcome::Consumed, "the focus ring is the engine's to move");
        let shortcut = InputEvent::Key {
            key: "r".into(),
            chars: Some("r".into()),
            code: "KeyR".into(),
            mods: Modifiers { ctrl: true, ..Default::default() },
        };
        assert_eq!(
            engine.handle_input(&shortcut),
            InputOutcome::Ignored,
            "an accelerator with the control key on it belongs to the shell"
        );
        // A page no taller than the window has nowhere to scroll to, so the wheel is not the
        // engine's to keep.
        let wheel = InputEvent::Wheel { x: 40.0, y: 40.0, dx: 0.0, dy: 120.0 };
        let held = engine.handle_input(&wheel);
        assert_eq!(held, InputOutcome::Ignored, "there is nothing to scroll");
        assert_eq!(engine.page_info().scroll_y, 0.0);
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
        // A page that is taller keeps it, and moves.
        let tall = tall_page();
        let dir = workspace(&[("tall.html", tall.as_str())]);
        let (mut engine, mut events) = open(&address(&dir, "tall.html"));
        assert_eq!(engine.handle_input(&wheel), InputOutcome::Consumed);
        events.append(&mut engine.pump());
        assert!(engine.page_info().scroll_y > 0.0, "the wheel moved the page");
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Scroll { y, .. } if *y > 0.0)),
            "and the shell was told"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_tab_that_came_to_nothing_still_paints_and_says_so() {
        let mut engine = Engine::new();
        assert_eq!(engine.kind(), EngineKind::Native);
        let caps = engine.capabilities();
        assert!(!caps.javascript && !caps.dom_events, "no script engine in this build");
        assert!(!caps.gpu_raster, "every frame here is a CPU raster");
        assert!(caps.images, "a picture is fetched, decoded, sized and painted");
        assert!(
            matches!(engine.evaluate("document.title"), Err(EngineError::Unimplemented(_))),
            "asking this engine for a value is refused, not answered with nothing"
        );
        assert_eq!(engine.stats().requests, 0, "a tab nobody has typed an address into");
        let info = engine.snapshot(FrameTarget::Cpu(PixelVec::blank(400, 300, 1.0)));
        assert!(info.is_ok(), "an empty tab is still a tab: {:?}", info.err());
        assert!(!engine.page_info().loading, "and it is not waiting for anything");
        // Reloading with nothing loaded is not an exchange with the network.
        engine.reload();
        assert!(engine.pump().is_empty(), "there was nothing to ask for again");
        assert_eq!(engine.stats().requests, 0);
    }

    #[test]
    fn back_and_forward_walk_the_entries_they_were_given() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        // A second address typed over the first, which is the other way a page gets here.
        let request = LoadRequest::new(address(&dir, "two.html"), 800.0, 600.0);
        engine.load(&request).expect("a second file address");
        settle(&mut engine, &mut events);
        assert_eq!(engine.page_info().title, "Second page");
        assert_eq!(engine.page_info().url, address(&dir, "two.html"));
        assert!(engine.page_info().can_back, "the first page is behind this one");
        assert!(!engine.page_info().can_forward, "and nothing ahead of it");
        assert!(engine.back(), "there is somewhere to go back to");
        settle(&mut engine, &mut events);
        assert_eq!(engine.page_info().title, "First page", "the entry was re-read, not remembered");
        assert!(engine.page_info().can_forward, "which makes forward available again");
        assert!(engine.forward());
        settle(&mut engine, &mut events);
        assert_eq!(engine.page_info().title, "Second page");
        assert!(!engine.page_info().can_forward, "forward runs out at the newest entry");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn an_address_with_nothing_behind_it_fails_without_losing_the_page() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        let request = LoadRequest::new(address(&dir, "nowhere.html"), 800.0, 600.0);
        engine.load(&request).expect("the address itself is one to try");
        settle(&mut engine, &mut events);
        assert!(saw(&events, |e| matches!(e, NavEvent::Failed(_))), "a missing file is a failure");
        // What was on the tab stays on the tab, and the address that failed never entered the
        // history — the reader can still go back over the pages they actually read.
        assert_eq!(engine.page_info().title, "First page");
        assert_eq!(engine.page_info().url, address(&dir, "one.html"));
        assert!(!engine.page_info().can_back, "the failed address is not an entry");
        assert_eq!(engine.progress(), 1.0, "a failed page is as finished as a loaded one");
        assert_eq!(engine.stats().requests, 2, "nothing that failed was applied");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_blank_page_is_a_page_like_any_other() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        let request = LoadRequest::new("about:blank", 800.0, 600.0);
        engine.load(&request).expect("the URL bar accepts about:blank");
        settle(&mut engine, &mut events);
        // Nobody was asked for it, and that is not a failure: the blank page is a destination,
        // not the absence of one.
        assert!(!saw(&events, |e| matches!(e, NavEvent::Failed(_))), "about:blank arrived");
        assert_eq!(engine.page_info().url, "about:blank");
        // A page counts its own loads, and this one has exactly one — of nothing at all.
        let stats = engine.stats();
        assert_eq!(stats.requests, 1, "one load, asked of nobody");
        assert_eq!(stats.bytes, 0, "and no bytes to show for it");
        // Subresources reach the devtools panel as a "settled/named" pair, and a blank page
        // has nothing it could name.
        let sub = stats
            .extra
            .iter()
            .find(|(label, _)| label == "subresources")
            .expect("the panel is shown the subresource count")
            .1
            .clone();
        assert_eq!(sub, "0/0", "a blank page names nothing to fetch");
        let info = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(300, 200, 1.0)))
            .expect("a blank page paints");
        let rgba = &info.pixels.expect("a CPU buffer").rgba;
        let canvas = &rgba[0..4];
        assert!(rgba.chunks_exact(4).all(|p| p == canvas), "nothing is on the blank page");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn stopping_a_navigation_leaves_the_tab_where_it_was() {
        let dir = workspace(&[("one.html", FIRST), ("two.html", SECOND), ("sheet.css", SHEET)]);
        let mut engine = Engine::new();
        let request = LoadRequest::new(address(&dir, "one.html"), 800.0, 600.0);
        engine.load(&request).expect("an address to start and call off");
        engine.stop();
        let mut events = Vec::new();
        settle(&mut engine, &mut events);
        // A reply may well still arrive; it belongs to a navigation nobody is waiting for, so
        // it is read, thrown away, and not called a failure.
        assert!(!saw(&events, |e| matches!(e, NavEvent::Failed(_))), "a stop is not a failure");
        let meter = saw(&events, |e| matches!(e, NavEvent::Progress(p) if *p >= 0.999));
        assert!(meter, "the meter came down");
        assert_eq!(engine.stats().requests, 0, "nothing was applied to the tab");
        assert_eq!(engine.page_info().title, "", "there is no document to name");
        assert!(!engine.page_info().loading, "and nothing is being waited for");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }
}






