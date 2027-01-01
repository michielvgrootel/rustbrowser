//! The pipeline, wired: one struct that takes a URL and produces a frame.
//!
//! [`Engine`] owns a tab's whole world — the document, its styles, its boxes, the
//! subresources still arriving, the back list, the timers, and a realm for its scripts —
//! and speaks nothing to the shell but [`EngineBackend`]. It is `Send` and is
//! driven by [`EngineBackend::pump`] on whichever thread owns it: directly in the
//! CLI, or on a dedicated worker in the browser window. Two things happen elsewhere: *waiting
//! for bytes*, which is a worker thread blocking on a socket precisely so that the pump
//! never has to, and *running a script*, which [`frits_js`] does on a thread of its own
//! because a garbage collector is not something a tab may be moved between. The realm
//! answers with data — [`Effect`](frits_js::Effect)s — and each one is then performed here,
//! in the engine's own terms. Nothing a page asks for is acted on inside the realm.
//!
//! # A navigation, start to finish
//!
//! ```text
//!   load(req)   resolve -> generation++ -> queue the document request
//!        |                (history waits; a failed load must not be in the back list)
//!        v
//!   worker      Client::fetch_blocking, or std::fs for `file:`
//!        v
//!   pump()      decode_html -> frits_html::parse -> Document
//!               extract: title, <base>, sheets, scripts, images, tab stops
//!               plan CSS, resolve it, queue every <link>, <script src> and <img>
//!               run the document's scripts: console lines, cookies, titles and timers
//!        v
//!   each reply  Resources -> StyleCache::restyle -> layout_flow -> DisplayList
//!        v
//!   snapshot()  GPU Metal frame, or render_scaled(list, tree.scroll) -> RGBA
//! ```
//!
//! A stylesheet that lands ten seconds late is the normal case rather than an edge
//! case: it is stored, the sheet list grows, [`StyleCache`] notices the longer list and
//! reparses only the author sheets, and the tail of the pipeline runs again. Images
//! arrive the same way and land in [`Resources`], where the budget keeps them bounded.
//!
//! # What the pump promises
//!
//! * **Nothing blocks on the network.** A reply is a message on a channel and `try_recv`
//!   does not wait for one, so a server that never answers costs a spinner and not a
//!   frozen window. The one round trip that does wait is a script's, and what bounds it is
//!   the page's own code: a script that never returns holds the tab, which is precisely
//!   what a hung tab is.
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
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustc_hash::{FxHashMap, FxHashSet};

use frits_core::color::Color;
use frits_core::dom::{
    Document, Mutation as DocumentMutation, MutationKind as DocumentMutationKind, NodeId, NodeKind,
    NULL,
};
use frits_core::engine::{
    ConsoleLevel, EngineBackend, EngineCapabilities, EngineError, EngineStats, FrameInfo,
    FrameTarget, InputEvent, InputOutcome, LoadReason, LoadRequest, Modifiers, NavEvent, PageInfo,
    PixelVec, Result as EngineResult,
};
use frits_core::geometry::{Pt, Rect, Sz};
use frits_core::layout::{LayoutBox, LayoutTree};
use frits_core::paint::{Backgrounds, DisplayList, ImageBits, PaintItem};
use frits_core::style::{Corners, DecoStyle};
use frits_core::{EngineKind, DEFAULT_USER_AGENT};
use frits_css::StyleStats;
use frits_html::decode_html;
use frits_js::{
    Effect, Element as JsElement, Event as JsEvent, HttpCredentials, ImageState as JsImageState,
    ModuleRequest, ModuleSource, Mutation as JsMutation, MutationKind as JsMutationKind,
    Outcome as JsOutcome, Page as JsPage, Runtime as JsRuntime, SocketData, StorageArea,
    XhrResponse, NO_NODE,
};
use frits_layout::{layout_flow_with_images, Images, TextMeasurer};
use frits_net::{decode_body, Client, Credentials, Destination, Method, Request, Url, WebStorage};
use frits_paint::{display_list_with_glyphs, gpu::GpuError, render_device, render_scaled};

use crate::extract::{
    extract_with_scripts, Css, Extracted, HintKind, Loading, LocatedHint, LocatedScript, Script,
};
use crate::form;
use crate::gpu_worker::GpuRendererWorker;
use crate::history::{Entry, History};
use crate::input::{box_of, hit_test, move_focus, FocusDirection, Hit};
use crate::resource::{decode_image, Resources};
use crate::style::{SheetRef, StyleCache};
use crate::timers::{Task, Timers};
use crate::websocket::WebSocketState;

type JsRectRow = (u32, [f64; 4]);
type JsScrollRow = (u32, [f64; 2]);
type JsGeometry = (Vec<JsRectRow>, Vec<JsRectRow>, Vec<JsScrollRow>);

/// How many exchanges may be out at once. Keep the queue bounded: independent
/// stylesheets and images should be able to overlap without creating a thread per
/// resource on a page that names hundreds of them.
const CONCURRENCY: usize = 16;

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
    /// Everything spent inside the realm: the document's scripts, its timer callbacks, the events
    /// it was told about, and whatever the shell asked `evaluate` to run. Counted as one because
    /// a page that hangs does it in all three.
    pub script_ms: f64,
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
    /// What the last cascade did, straight from [`frits_css`]: the devtools panel prints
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
            doc: frits_html::parse("").doc,
            extracted: Extracted::default(),
            title: String::new(),
            tree: None,
            scroll: Pt::ZERO,
            generation: 0,
            state: LoadState::Empty,
            network_ms: 0.0,
            parse_ms: 0.0,
            script_ms: 0.0,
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
    /// A `<script src>`. Its body goes to the realm rather than to the box tree, which is
    /// the only reason it is a variant of its own: a script's text must not be run through
    /// the document's encoding sniffing, and a reply for one must not be mistaken for a
    /// stylesheet that arrived late.
    Script,
    /// A source fetch for one import in a module graph. The id links the reply to every raw
    /// request waiting for that URL; it is not a script element event.
    Module(u32),
    Image,
    /// An asynchronous `XMLHttpRequest` or `fetch`, identified by the realm's request id.
    Xhr(u32),
    /// A classic dedicated Worker script, identified by the creator realm's Worker id.
    Worker(u32),
    /// A DNS-only resource hint. No HTTP exchange is made for this variant.
    DnsPrefetch,
    /// A prefetch or preload. The destination is retained for its fetch metadata.
    ResourceHint(HintKind, Destination),
}

/// One request plus everything a worker thread needs to run it alone.
struct Job {
    client: Client,
    request: Request,
    what: What,
    /// The script element this request belongs to, when it is a script fetch.
    node: Option<NodeId>,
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
    /// The script element this reply belongs to, when it is a script reply.
    node: Option<NodeId>,
    url: String,
    /// Where the bytes actually came from, which for a document is the address a
    /// redirect moved the tab to.
    fetched: Url,
    ms: f64,
    bytes: usize,
    /// HTTP metadata is retained for XHR even when the status is not 2xx.
    status: u16,
    headers: String,
    /// The host was sinkholed by the network policy, rather than merely unreachable.
    blocked: bool,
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
    headers: String,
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
        Fetcher {
            tx,
            rx,
            inflight: 0,
        }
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

/// One command sent to a dedicated worker's coordinator thread. Messages wait in this channel while
/// the worker's own script is running; the realm thread itself never has to be interrupted.
enum WorkerCommand {
    Message(String),
    Terminate,
}

/// The engine's non-blocking end of one worker coordinator.
struct WorkerThread {
    to: Sender<WorkerCommand>,
    from: Receiver<JsOutcome>,
}

impl WorkerThread {
    fn start(source: String, page: Arc<JsPage>) -> WorkerThread {
        let (to_tx, to_rx) = channel();
        let (from_tx, from_rx) = channel();
        let _worker = std::thread::Builder::new()
            .name("frits-worker".to_string())
            .spawn(move || {
                let mut runtime = JsRuntime::new();
                let outcome = runtime.open_worker_shared(&source, &page);
                if from_tx.send(outcome).is_err() {
                    return;
                }
                while let Ok(command) = to_rx.recv() {
                    let outcome = match command {
                        WorkerCommand::Message(data) => {
                            runtime.receive_worker_message_shared(&data, &page)
                        }
                        WorkerCommand::Terminate => break,
                    };
                    if from_tx.send(outcome).is_err() {
                        return;
                    }
                }
            })
            .expect("a thread to run a dedicated worker");
        WorkerThread {
            to: to_tx,
            from: from_rx,
        }
    }

    fn post(&self, data: String) -> bool {
        self.to.send(WorkerCommand::Message(data)).is_ok()
    }
}

impl Drop for WorkerThread {
    fn drop(&mut self) {
        // Do not join: a worker stuck in page code must not hold up tab or engine destruction.
        let _ = self.to.send(WorkerCommand::Terminate);
    }
}

/// A Worker id can be loading its script or running commands. `busy` counts real outstanding work:
/// one script load or startup, plus one for each queued or running message.
struct WorkerSlot {
    thread: Option<WorkerThread>,
    pending: VecDeque<String>,
    busy: usize,
}

#[derive(Default)]
struct Workers {
    slots: FxHashMap<u32, WorkerSlot>,
}

impl Workers {
    fn busy(&self) -> bool {
        self.slots.values().any(|slot| slot.busy > 0)
    }

    /// Take every reply already available without waiting for a worker's page code.
    fn drain(&mut self) -> Vec<(u32, Result<JsOutcome, String>)> {
        let mut out = Vec::new();
        for (id, slot) in &mut self.slots {
            let WorkerSlot { thread, busy, .. } = slot;
            let Some(thread) = thread.as_ref() else {
                continue;
            };
            loop {
                match thread.from.try_recv() {
                    Ok(outcome) => {
                        *busy = busy.saturating_sub(1);
                        out.push((*id, Ok(outcome)));
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        *busy = 0;
                        out.push((*id, Err("the dedicated worker thread stopped".to_string())));
                        break;
                    }
                }
            }
        }
        out
    }

    fn terminate(&mut self, id: u32) -> bool {
        self.slots.remove(&id).is_some()
    }
}

/// Whether DNS has been deliberately sinkholed to an unspecified address. This is different
/// from an ordinary connection failure: there is no usable origin to fetch, and a script error
/// event is more useful than repeating the same console error on every load.
fn sinkholed_script(url: &Url) -> bool {
    use std::net::ToSocketAddrs;

    if !matches!(url.scheme.as_str(), "http" | "https") || url.host_str().is_empty() {
        return false;
    }
    let Ok(addresses) = (url.host_str(), url.effective_port()).to_socket_addrs() else {
        // A resolver failure is left to reqwest so its ordinary network error remains visible.
        return false;
    };
    let mut any = false;
    for address in addresses {
        any = true;
        if !address.ip().is_unspecified() {
            return false;
        }
    }
    any
}

/// Resolve a resource hint's host without sending an HTTP request. The operating system resolver
/// is the same one a subsequent connection would use, and its result is allowed to benefit from
/// the resolver's own cache.
fn dns_prefetch(url: &Url) -> Result<Payload, String> {
    use std::net::ToSocketAddrs;

    if !matches!(url.scheme.as_str(), "http" | "https") || url.host_str().is_empty() {
        return Err("DNS prefetch needs an HTTP(S) host".into());
    }
    let host = url.host_str();
    let addresses = (host, url.effective_port())
        .to_socket_addrs()
        .map_err(|error| format!("could not resolve {host}: {error}"))?;
    if addresses.into_iter().next().is_none() {
        return Err(format!("could not resolve {host}: no addresses"));
    }
    Ok(Payload::Text(String::new()))
}

fn hint_key(what: What, url: &str) -> String {
    match what {
        What::DnsPrefetch => format!("dns-prefetch:{url}"),
        What::ResourceHint(kind, destination) => {
            format!("{kind:?}/{destination:?}:{url}")
        }
        _ => String::new(),
    }
}

fn hint_signature(hint: &LocatedHint) -> (HintKind, String, String) {
    (hint.kind, hint.href.clone(), hint.as_.clone())
}

fn hint_signatures(hints: &[LocatedHint]) -> FxHashMap<NodeId, Vec<(HintKind, String, String)>> {
    let mut out = FxHashMap::default();
    for hint in hints {
        out.entry(hint.node)
            .or_insert_with(Vec::new)
            .push(hint_signature(hint));
    }
    out
}

fn preload_destination(as_: &str) -> Option<Destination> {
    match as_.trim().to_ascii_lowercase().as_str() {
        "script" => Some(Destination::Script),
        "style" => Some(Destination::Stylesheet),
        "image" => Some(Destination::Image),
        "font" => Some(Destination::Font),
        "audio" | "video" | "track" => Some(Destination::Media),
        "document" | "iframe" | "frame" => Some(Destination::Document),
        "worker" | "serviceworker" | "sharedworker" => Some(Destination::Script),
        "fetch" | "empty" => Some(Destination::Other),
        _ => None,
    }
}

/// Do the exchange and put the body in the shape its consumer wants. This is the worker
/// thread, so everything in here is allowed to block.
fn run_job(job: Job) -> Done {
    let Job {
        client,
        request,
        what,
        node,
        gen,
        url,
        ..
    } = job;
    let asked = request.url.clone();
    let started = Instant::now();
    let mut done = Done {
        gen,
        what,
        node,
        url,
        fetched: asked,
        ms: 0.0,
        bytes: 0,
        status: 0,
        headers: String::new(),
        blocked: false,
        outcome: Err(String::new()),
    };
    if what == What::DnsPrefetch {
        done.outcome = dns_prefetch(&request.url);
    } else if matches!(what, What::Script | What::Module(_) | What::Worker(_))
        && sinkholed_script(&request.url)
    {
        done.blocked = true;
        done.outcome = Err("blocked by network policy: sinkholed DNS".into());
    } else {
        done.outcome = match exchange(&client, request) {
            Err(e) => Err(e),
            Ok(f) => {
                done.fetched = f.url;
                done.status = f.status;
                done.headers = f.headers.clone();
                done.bytes = f.body.len();
                if matches!(what, What::Xhr(_)) {
                    // XHR exposes HTTP error statuses as responses, not as transport failures.
                    Ok(Payload::Text(decode_body(&f.body, f.charset.as_deref())))
                } else if !(200..300).contains(&f.status) {
                    Err(format!("HTTP {}", f.status))
                } else if what == What::Image {
                    // Decoded here rather than in the pump: a megabyte of PNG is neither
                    // parsed nor measured on the thread that answers the window server.
                    decode_image(&f.body, &done.url).map(Payload::Image)
                } else if matches!(what, What::ResourceHint(..)) {
                    // The HTTP cache owns the response bytes. A hint does not need to decode them
                    // into a document or an image merely to warm that cache.
                    Ok(Payload::Text(String::new()))
                } else if matches!(what, What::Script | What::Module(_) | What::Worker(_)) {
                    // Not the document's sniffer: a script's bytes are UTF-8 by the rules, and
                    // guessing a Windows-1252 window for one only turns a single stray byte into a
                    // syntax error the page never had. The body is not parsed here for the same
                    // reason it is not parsed for a stylesheet: it is not the engine's grammar.
                    Ok(Payload::Text(String::from_utf8_lossy(&f.body).into_owned()))
                } else {
                    Ok(Payload::Text(
                        decode_html(&f.body, f.charset.as_deref()).text,
                    ))
                }
            }
        };
    }
    done.ms = elapsed_ms(started);
    done
}

/// One exchange, cache, cookies, redirects and `file:`/`data:` included — `frits_net`
/// owns all of that, and its blocking entry point exists for exactly this: a thread of
/// our own that is not inside a future.
fn exchange(client: &Client, request: Request) -> Result<Fetched, String> {
    let res = client.fetch_blocking(request).map_err(|e| e.to_string())?;
    let ctype = res.content_type();
    let headers = res
        .headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    Ok(Fetched {
        url: res.url.clone(),
        status: res.status,
        headers,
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
    matches!(
        url.scheme.as_str(),
        "http" | "https" | "file" | "data" | "about"
    )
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
    /// `sessionStorage`, partitioned by origin and kept for this tab across documents. Unlike the
    /// client's `localStorage`, this is deliberately not shared with another tab.
    session_storage: WebStorage,
    fetch: Fetcher,
    /// Classic dedicated Workers belonging to this document and its script realm.
    workers: Workers,
    /// WebSocket transports belonging to this document's script realm.
    sockets: WebSocketState,
    /// Jobs that could not start because [`CONCURRENCY`] were already out. They live
    /// here rather than in the fetcher so a new navigation can drop them outright, the
    /// running threads being nobody's to cancel.
    queued: VecDeque<Job>,
    page: Page,
    pending: Option<Pending>,
    history: History,
    timers: Timers,
    /// The page's script realm — a handle on a thread, never a garbage collector, because
    /// a Boa realm is not `Send` and an engine is allowed to be.
    js: JsRuntime,
    /// True once a document has had a script to run. A page of text and pictures never
    /// builds a realm at all, and `ready`, `load` and every event are worth nothing until one
    /// exists: a listener can only have been written by a script, and a page that never ran one
    /// has nobody waiting to be told that its link was clicked.
    js_open: bool,
    /// The page's timer ids to the clock's. The realm counts its own and [`Timers`] counts
    /// its own, and `clearTimeout` arrives speaking the realm's.
    js_timers: FxHashMap<u32, u32>,
    /// The scripts this document wrote that have not run yet, in the order it wrote them — the
    /// ones the document waits for. A classic `<script src>` holds up everything behind it, inline
    /// included, so this is a queue and not a list of what is left: the front is the only thing
    /// allowed to run.
    js_scripts: VecDeque<JsScript>,
    /// `<script async>`: fetched alongside everything else and run the moment its bytes are in
    /// hand, which may be before a script written ahead of it. Nothing waits for these — not the
    /// scripts behind them, and not `DOMContentLoaded`.
    js_async: VecDeque<JsScript>,
    /// `<script defer>`: fetched alongside everything else, then run in the order the page wrote
    /// them once the document's own scripts have all run — still before `DOMContentLoaded`, which
    /// is the whole reason a page marks a script `defer` instead of `async`.
    js_defer: VecDeque<JsScript>,
    /// Module source answers, redirects, and dependency jobs for this document.
    modules: ModuleState,
    /// Script elements already handed to the queue. A later DOM walk sees the parser's scripts
    /// again; node identity, rather than URL or text, is what keeps those from running twice.
    js_seen_scripts: FxHashSet<NodeId>,
    /// The hint signatures currently present on link elements. A later DOM walk can therefore
    /// distinguish new or changed hints from the ones already handed to the fetcher.
    js_hint_signatures: FxHashMap<NodeId, Vec<(HintKind, String, String)>>,
    /// Whether the script queues are already being pumped. DOM writes from a script queue more
    /// work for the outer pump instead of recursively running it in the middle of its effects.
    js_pumping: bool,
    /// True while an observer callback batch is being applied. Nested script pumps must leave the
    /// new records for the outer loop instead of recursively delivering them.
    js_flushing: bool,
    /// The realm write tag applying to the next DOM effect.
    js_mutation_tag: Option<u32>,
    /// Whether the realm currently has at least one intersection or resize target. The existing
    /// native effect name is retained, but the tick updates both observer kinds.
    js_intersection_active: bool,
    /// Whether geometry can have changed since the last observer tick. An idle pump must not
    /// rebuild the complete JavaScript page snapshot just to discover that nothing moved.
    js_geometry_dirty: bool,
    js_script_dirty: bool,
    /// Whether `DOMContentLoaded` has been said for this document — where the document has got to,
    /// rather than what a realm has been told. Said once, from the moment the two queues the page
    /// waits for have both run dry, which may be several pumps after the document arrived.
    js_ready: bool,
    /// Whether the page has refused what the event it was just handed was heading for — an
    /// `event.preventDefault()`, read off the dispatch's effects the moment it comes back and cleared
    /// before the next one. Set and read inside one call; nothing here waits on an event.
    js_prevented: bool,
    /// The numbers the realm invented for the elements a page has made, to the nodes they became.
    ///
    /// A page can make an element before anything has put it anywhere, and until it is put somewhere
    /// the realm has only a description and a number of its own. This is where that number meets the
    /// document's: the realm speaks in the numbers it invented, and every effect is answered through
    /// here, so a script can write to an element it made three lines ago without ever learning what
    /// the document called it.
    ///
    /// Kept for the life of the document rather than cleared after each script, because a page holds
    /// on to the elements it made and writes to them long after the script that made them returned.
    js_made: FxHashMap<u32, NodeId>,
    /// What [`Engine::js_made`] has learned since the realm was last told. Taken, not kept, by
    /// [`Engine::js_page`] — the answer travels once and then it is told.
    js_adopted: Vec<(u32, u32)>,
    /// A script that moved the address bar, with the reason it gave. Taken as a navigation at
    /// the end of the pump rather than where it was written: `location.href` in the middle of
    /// installing a document would otherwise be answered by a page not on screen yet.
    js_nav: Option<(Url, LoadReason)>,
    /// A history traversal requested by script, deferred until the script has returned just like
    /// an ordinary navigation so the old document is not torn down from inside its own callback.
    js_history_nav: Option<isize>,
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
    list: Option<Arc<DisplayList>>,
    /// GPU raster is initialized lazily on a dedicated thread. A failed adapter or
    /// a stuck driver is remembered so a machine without usable GPU support does
    /// not pay initialization cost on every frame. This field precedes the
    /// keepalive so engine destruction reaches the worker first.
    gpu: Option<GpuRendererWorker>,
    /// AppKit objects which must remain alive until the GPU worker's renderer is
    /// destroyed. They are opaque here; the browser owns their actual type.
    gpu_keepalive: Option<Box<dyn Send>>,
    gpu_unavailable: bool,
    /// Whatever has happened since the shell last asked.
    events: Vec<NavEvent>,
    focus: Option<NodeId>,
    /// Where the caret stands in the field that has the keyboard, counted in characters of what the
    /// field *shows* — which is what a caret is measured against, and what a password shows as bullets.
    /// Kept apart from [`Engine::focus`] on purpose: the keyboard sits on plenty of elements one cannot
    /// write into, and a caret of its own would be a lie about those. `None` is that case, and the
    /// reader entering a field is answered from the field's own length where the caret is read.
    ///
    /// A choice is this caret and [`Engine::anchor`] together, the caret being the end that moves:
    /// which of the two is the lower is not known, and is not needed until the words are painted or
    /// written over.
    caret: Option<usize>,
    /// The end a choice was measured from — where the reader's place stood when they began pressing
    /// shift or the pointer. `None` is the ordinary case of nobody choosing anything, and it is also
    /// what a choice that has been narrowed to a single place comes back to, since an anchor standing
    /// on the caret is a choice of nothing.
    anchor: Option<usize>,
    /// What the last `PointerDown` landed on: a release only becomes a click when it
    /// lands on the same element, which is why dragging off a link does not follow it.
    pressed: Option<NodeId>,
    /// The field a press put the reader's place in, for as long as the button is held: motion after it is
    /// a reader dragging a choice out rather than a pointer moving about the page. Only a press the page
    /// left alone sets it, which is what keeps a page running a widget of its own from finding the
    /// engine choosing words inside it mid-gesture.
    dragging: Option<NodeId>,
    hover_link: Option<String>,
    /// Raised by every navigation. A reply carrying a lower one belongs to a page
    /// nobody is looking at any more.
    gen: u64,
}

impl Engine {
    /// Whether work remains that a caller waiting until `deadline` should keep pumping for.
    ///
    /// Navigation, fetches and pipeline passes always count. A one-shot timer counts
    /// while its deadline is inside the caller's wait, or once it is due; a distant one-shot is
    /// left for a later shell. A repeating timer always counts, because the page never comes to
    /// rest. The shell's [`EngineBackend::has_pending_work`] deliberately asks the broader question
    /// and includes every timer.
    pub fn has_pending_work_until(&self, deadline: Instant) -> bool {
        let now = Instant::now();
        self.has_pending_load()
            || self.workers.busy()
            || self.sockets.busy()
            || self.timers.has_interval()
            || self
                .timers
                .next_deadline()
                .is_some_and(|next| next <= deadline || next <= now)
    }

    /// The document, its fetches and its pipeline, without the page's own clock.
    fn has_pending_load(&self) -> bool {
        self.pending.is_some()
            || self.page.state.is_loading()
            || self.fetch.inflight > 0
            || !self.queued.is_empty()
            || self.need_style
            || self.need_layout
            || self.need_list
            || self.page.doc.has_mutations()
            || (self.js_intersection_active && self.js_geometry_dirty)
    }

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

    /// The tab's browsing context: the cookie jar and HTTP cache every exchange this page makes shares
    /// with every other one.
    ///
    /// Nothing in the pipeline asks for it — the fetcher reaches the jar itself, and a page reaches it
    /// through `document.cookie`. A shell does, at the two moments that are outside a load: planting the
    /// cookies a profile already holds before an address is first asked for, and writing the persistent
    /// ones back out when the tab is done. [`Engine::with_client`] is the same door from the other side,
    /// for a shell that owns one client for several tabs at once.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// An engine sharing `client` — and so its cookie jar and HTTP cache — with the rest
    /// of the profile. Cloning a [`Client`] shares those deliberately: a page and its
    /// subresources are one browsing context.
    pub fn with_client(client: Client) -> Engine {
        let (width, height) = frits_core::DEFAULT_VIEWPORT;
        let viewport = Sz::new(width, height);
        let mut engine = Engine {
            client,
            session_storage: WebStorage::default(),
            fetch: Fetcher::new(),
            workers: Workers::default(),
            sockets: WebSocketState::default(),
            queued: VecDeque::new(),
            page: Page::blank(),
            pending: None,
            history: History::new(),
            timers: Timers::new(),
            js: JsRuntime::new(),
            js_open: false,
            js_timers: FxHashMap::default(),
            js_scripts: VecDeque::new(),
            js_async: VecDeque::new(),
            js_defer: VecDeque::new(),
            modules: ModuleState::default(),
            js_seen_scripts: FxHashSet::default(),
            js_hint_signatures: FxHashMap::default(),
            js_pumping: false,
            js_flushing: false,
            js_mutation_tag: None,
            js_intersection_active: false,
            js_geometry_dirty: false,
            js_script_dirty: false,
            js_ready: false,
            js_prevented: false,
            js_made: FxHashMap::default(),
            js_adopted: Vec::new(),
            js_nav: None,
            js_history_nav: None,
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
            gpu: None,
            gpu_keepalive: None,
            gpu_unavailable: false,
            events: Vec::new(),
            focus: None,
            caret: None,
            anchor: None,
            pressed: None,
            dragging: None,
            hover_link: None,
            gen: 0,
        };
        // `about:blank` gets laid out straight away, so the first frame a shell asks for
        // is a white page rather than an uninitialised black one.
        engine.run_pipeline();
        engine.events.clear();
        engine
    }

    /// Keep opaque native objects alive for the GPU worker.
    ///
    /// A native shell uses this for the `CAMetalLayer` delegate and layer pair.
    /// The objects are type-erased deliberately: `frits-engine` must not depend
    /// on AppKit, and no `NSWindow` or `NSScreen` is sent to the GPU thread.
    /// Call this before the first Metal snapshot; lazy initialization transfers
    /// the owner to the GPU worker.
    pub fn set_gpu_keepalive<T>(&mut self, keepalive: T)
    where
        T: Send + 'static,
    {
        self.gpu_keepalive = Some(Box::new(keepalive));
    }

    /// Paint a device-resolution pixel buffer for a native view.
    ///
    /// `EngineBackend::snapshot` deliberately returns CSS-sized pixels for the
    /// CLI and other snapshot callers. AppKit instead needs the device grid:
    /// giving it an already-downsampled image makes a Retina view enlarge that
    /// image again. This native-only entry point keeps the two contracts apart.
    pub fn snapshot_device(
        &mut self,
        width: u32,
        height: u32,
        scale: f32,
    ) -> EngineResult<FrameInfo> {
        if width == 0 || height == 0 {
            return Err(EngineError::Init("frame target has no size".into()));
        }
        let scale = if scale.is_finite() {
            scale.clamp(0.01, 16.0)
        } else {
            1.0
        };
        let started = Instant::now();
        let list = self
            .list
            .clone()
            .unwrap_or_else(|| Arc::new(DisplayList::new()));
        if !self.gpu_unavailable {
            if let Some(renderer) = self.gpu.as_mut() {
                match renderer.render_device(
                    Arc::clone(&list),
                    self.page.scroll,
                    width,
                    height,
                    scale,
                ) {
                    Ok(frame) => return Ok(Self::device_frame_info(frame, started)),
                    Err(GpuError::Unsupported(_)) => {}
                    Err(_) => self.gpu_unavailable = true,
                }
            }
        }
        let frame = render_device(&list, self.page.scroll, width, height, scale);
        Ok(Self::device_frame_info(frame, started))
    }

    fn device_frame_info(frame: frits_paint::Frame, started: Instant) -> FrameInfo {
        let width = frame.width;
        let height = frame.height;
        FrameInfo {
            width,
            height,
            // The buffer is already on the device grid; the caller separately
            // retains the CSS size for AppKit's logical image representation.
            scale: 1.0,
            micro: elapsed_micro(started),
            pixels: Some(PixelVec {
                width,
                height,
                scale: 1.0,
                rgba: frame.rgba,
            }),
        }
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

    /// Inline modules need a distinct cache identity even though their relative imports use the
    /// document as their base. A fragment supplies that identity without another network fetch.
    fn inline_module_url(&self, node: NodeId) -> String {
        let mut url = self.page.url.clone();
        url.fragment = Some(format!("frits-module-{}", node.0));
        url.serialize()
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
        let scale = if scale.is_finite() {
            scale.clamp(0.1, 16.0)
        } else {
            1.0
        };
        let media = StyleCache::media_of(viewport, scale, false, false);
        let resized = viewport.w != self.viewport.w || viewport.h != self.viewport.h;
        let media_changed = self.style.set_media(media);
        if media_changed {
            self.need_style = true;
        }
        if resized {
            self.viewport = viewport;
            self.need_layout = true;
        }
        if resized || media_changed || scale != self.scale {
            self.js_geometry_dirty = true;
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
        // Workers and sockets belong to the document being left. Dropping their slots queues
        // termination without joining a thread that may be stuck in page or network code.
        self.workers.slots.clear();
        self.sockets.clear();
        let gen = self.gen;
        self.pending = Some(Pending {
            reason,
            restore,
            started: Instant::now(),
        });
        self.page.state = LoadState::Fetching;
        // Interaction state belongs to the document that earned it — and the document losing it is told
        // nothing of the keyboard going, because the element that had it belongs to a page on its way out.
        // A `blur` there would be news about an element the moment afterwards has no name for.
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
        // The old page's timers, listeners and closures die with it, and so does the queue of
        // its scripts that had not run yet. The realm itself is rebuilt by the first script of
        // the new document rather than here, so a navigation to a page with no scripts in it
        // costs no realm at all.
        self.js_timers.clear();
        self.js_scripts.clear();
        self.js_async.clear();
        self.js_defer.clear();
        self.modules = ModuleState::default();
        self.js_seen_scripts.clear();
        self.js_hint_signatures.clear();
        self.js_pumping = false;
        self.js_flushing = false;
        self.js_mutation_tag = None;
        self.js_intersection_active = false;
        self.js_geometry_dirty = false;
        self.page.doc.set_mutation_logging(false);
        self.js_script_dirty = false;
        self.js_ready = false;
        self.js_open = false;
        self.js_prevented = false;
        // The elements the old page made belong to it. A number the realm invented says nothing
        // about the new document, and carrying the old ones across would have the new page's first
        // script writing into nodes that no longer exist.
        self.js_made.clear();
        self.js_adopted.clear();
        self.js_nav = None;
        self.js_history_nav = None;
        self.emit(NavEvent::Started);
        self.emit(NavEvent::UrlChanged(url.serialize()));
        self.request(url, What::Document, gen);
    }

    /// Queue one exchange, starting it immediately when there is room.
    fn request(&mut self, url: Url, what: What, gen: u64) {
        self.request_node(url, what, gen, None);
    }

    /// Queue a script fetch tied to the element that will receive its load or error event.
    fn request_script(&mut self, url: Url, node: NodeId) {
        self.request_node(url, What::Script, self.page.generation, Some(node));
    }

    /// Resolve one raw import against its importing module, then either reuse an answer, join an
    /// existing job, or start the bounded fetch that will answer it.
    fn request_module(&mut self, request: ModuleRequest) {
        let base = Url::parse(&request.referrer).ok();
        let resolved = Url::parse_relative(request.specifier.trim(), base.as_ref());
        let mut url = match resolved {
            Ok(url) => url,
            Err(error) => {
                let key = request.specifier.clone();
                let error = format!("unusable module address `{}`: {error}", request.specifier);
                self.modules.answers.insert(key.clone(), Err(error.clone()));
                self.queue_module_answer(key, Err(error), request);
                return;
            }
        };
        url.fragment = None;
        let key = url.serialize();
        let canonical = self
            .modules
            .canonical
            .get(&key)
            .cloned()
            .unwrap_or_else(|| key.clone());
        let answer = self
            .modules
            .answers
            .get(&key)
            .cloned()
            .or_else(|| self.modules.answers.get(&canonical).cloned());
        if let Some(answer) = answer {
            self.queue_module_answer(canonical, answer, request);
            return;
        }
        if let Some(id) = self.modules.inflight.get(&key).copied() {
            self.modules.pending.entry(id).or_default().push(request);
            return;
        }
        let id = self.modules.next_id;
        self.modules.next_id = self.modules.next_id.wrapping_add(1);
        self.modules.inflight.insert(key, id);
        self.modules.pending.insert(id, vec![request]);
        self.page.sub_expected += 1;
        self.request_node(url, What::Module(id), self.page.generation, None);
    }

    fn queue_module_answer(
        &mut self,
        url: String,
        answer: Result<String, String>,
        request: ModuleRequest,
    ) {
        let source = match answer {
            Ok(text) => ModuleSource::new(url, text, Some(request)),
            Err(error) => ModuleSource::failure(url, error, Some(request)),
        };
        self.modules.updates.push(source);
        self.modules.retry = true;
    }

    fn request_node(&mut self, url: Url, what: What, gen: u64, node: Option<NodeId>) {
        let dest = match what {
            What::Document => Destination::Document,
            What::Sheet => Destination::Stylesheet,
            What::Script | What::Module(_) | What::Worker(_) => Destination::Script,
            What::Image => Destination::Image,
            What::Xhr(_) => Destination::Xhr,
            What::DnsPrefetch => Destination::Other,
            What::ResourceHint(_, destination) => destination,
        };
        // The key is what the page wrote, not what a redirect ended on: a stylesheet's
        // relative `url()`s and the restyle plan both speak the original address.
        let key = url.serialize();
        let mut request = Request::get(url.clone())
            .with_destination(dest)
            .with_header("user-agent", &self.user_agent);
        if matches!(what, What::Xhr(_)) {
            request.is_xmlhttp = true;
            request.initiator = Some(self.page.url.clone());
        }
        if let Some(referer) = &self.referrer {
            request.headers.insert("referer", referer);
        }
        if self.no_cache {
            // `frits_net` reads this and skips its own cache for the request.
            request.headers.insert("cache-control", "no-cache");
        }
        self.start_request(request, what, gen, node, key, url);
    }

    /// Queue one resource hint. A preload without a usable `as` destination is ignored, just as
    /// a browser ignores the malformed link rather than guessing what to fetch.
    fn queue_hint(&mut self, hint: &LocatedHint) -> bool {
        let node = hint.node;
        let kind = hint.kind;
        let destination = match kind {
            HintKind::DnsPrefetch => Destination::Other,
            HintKind::Prefetch => Destination::Other,
            HintKind::Preload => {
                let Some(destination) = preload_destination(&hint.as_) else {
                    return false;
                };
                destination
            }
        };
        let Some(url) = self.resolve(&hint.href) else {
            return false;
        };
        if kind == HintKind::DnsPrefetch
            && (!matches!(url.scheme.as_str(), "http" | "https") || url.host_str().is_empty())
        {
            return false;
        }
        let what = match kind {
            HintKind::DnsPrefetch => What::DnsPrefetch,
            _ => What::ResourceHint(kind, destination),
        };
        let key = hint_key(what, &url.serialize());
        if !self.resources.want_hint(&key) {
            return false;
        }
        self.resources.mark_hint_pending(&key);
        self.request_node(url, what, self.page.generation, Some(node));
        if kind == HintKind::Preload {
            self.page.sub_expected += 1;
            if self.page.state == LoadState::Complete {
                self.page.state = LoadState::Loading;
            }
            self.emit(NavEvent::Progress(self.progress()));
        }
        true
    }

    fn queue_initial_hints(&mut self, hints: &[LocatedHint]) {
        self.js_hint_signatures = hint_signatures(hints);
        for hint in hints {
            self.queue_hint(hint);
        }
    }

    /// A DOM walk sees old links again. Only a newly inserted or changed signature is queued;
    /// removing a link also removes its signature, so reinserting it is new work again.
    fn queue_changed_hints(&mut self, hints: &[LocatedHint]) {
        let previous = std::mem::take(&mut self.js_hint_signatures);
        let current = hint_signatures(hints);
        let fresh: Vec<LocatedHint> = hints
            .iter()
            .filter(|hint| {
                let signature = hint_signature(hint);
                previous
                    .get(&hint.node)
                    .is_none_or(|old| !old.contains(&signature))
            })
            .cloned()
            .collect();
        self.js_hint_signatures = current;
        for hint in &fresh {
            self.queue_hint(hint);
        }
    }

    /// Start a classic dedicated Worker. The slot exists before the fetch so an immediate post or
    /// terminate from the creating script is queued or cancelled in the right order.
    fn start_worker(&mut self, id: u32, raw_url: &str) {
        self.workers.slots.insert(
            id,
            WorkerSlot {
                thread: None,
                pending: VecDeque::new(),
                busy: 1,
            },
        );
        let Some(url) = self.resolve(raw_url) else {
            self.deliver_worker_error(id, raw_url, format!("unusable address: {raw_url}"));
            return;
        };
        if !matches!(url.scheme.as_str(), "http" | "https" | "file") {
            self.deliver_worker_error(
                id,
                raw_url,
                format!("Worker scheme is not supported: {}", url.scheme),
            );
            return;
        }
        let same_file = url.scheme == "file" && self.page.url.scheme == "file";
        if !same_file && url.origin() != self.page.url.origin() {
            self.deliver_worker_error(
                id,
                raw_url,
                "Worker scripts must have the same origin".to_string(),
            );
            return;
        }
        self.request_node(url, What::Worker(id), self.page.generation, None);
    }

    fn deliver_worker_error(&mut self, id: u32, raw_url: &str, error: String) {
        self.fetch.deliver(Done {
            gen: self.page.generation,
            what: What::Worker(id),
            node: None,
            url: raw_url.to_string(),
            fetched: self.page.url.clone(),
            ms: 0.0,
            bytes: 0,
            status: 0,
            headers: String::new(),
            blocked: false,
            outcome: Err(error),
        });
    }

    fn start_web_socket(&mut self, id: u32, raw_url: &str, protocols: &[String]) {
        let cookie = self.socket_cookies();
        let origin = if self.page.url.scheme == "file" {
            "null".to_string()
        } else {
            self.page.url.origin()
        };
        match self.resolve(raw_url) {
            Some(url) if matches!(url.scheme.as_str(), "ws" | "wss") => {
                self.sockets
                    .start(id, url, protocols.to_vec(), cookie, origin);
            }
            Some(url) => self
                .sockets
                .start_failed(id, format!("unsupported WebSocket scheme: {}", url.scheme)),
            None => self
                .sockets
                .start_failed(id, format!("unusable WebSocket address: {raw_url}")),
        }
    }

    fn send_web_socket(&mut self, id: u32, data: &SocketData) {
        // The effect list is borrowed; the transport command owns its payload.
        self.sockets.send(id, data.clone());
    }

    fn close_web_socket(&mut self, id: u32, code: u16, reason: &str) {
        self.sockets.close(id, code, reason.to_string());
    }

    fn post_worker(&mut self, id: u32, data: &str) {
        let Some(slot) = self.workers.slots.get_mut(&id) else {
            return;
        };
        slot.busy += 1;
        // The effect list is borrowed, while a channel message needs exclusive ownership.
        let data = data.to_string();
        if let Some(thread) = slot.thread.as_ref() {
            if !thread.post(data) {
                self.workers.terminate(id);
                self.console(
                    ConsoleLevel::Error,
                    "could not deliver a message to the stopped worker".to_string(),
                );
            }
        } else {
            slot.pending.push_back(data);
        }
    }

    fn terminate_worker(&mut self, id: u32) {
        self.workers.terminate(id);
    }

    /// Submit an asynchronous XHR or Fetch through the same bounded queue as other subresources.
    fn request_xhr(
        &mut self,
        id: u32,
        method: &str,
        raw_url: &str,
        body: &str,
        headers: &[(String, String)],
        credentials: HttpCredentials,
    ) {
        let Some(url) = self.resolve(raw_url) else {
            self.fail_xhr(id, raw_url, format!("unusable address: {raw_url}"));
            return;
        };
        let Some(method) = Method::parse(method) else {
            self.fail_xhr(id, raw_url, format!("unsupported HTTP method: {method}"));
            return;
        };
        let key = url.serialize();
        let mut request = Request::get(url.clone())
            .with_destination(Destination::Xhr)
            .with_header("user-agent", &self.user_agent);
        request.credentials = match credentials {
            HttpCredentials::Include => Credentials::Include,
            HttpCredentials::SameOrigin => Credentials::SameOrigin,
            HttpCredentials::Omit => Credentials::Omit,
        };
        request.method = method;
        request.body = body.as_bytes().to_vec();
        request.is_xmlhttp = true;
        request.initiator = Some(self.page.url.clone());
        for (name, value) in headers {
            request.headers.insert(name, value);
        }
        if let Some(referer) = &self.referrer {
            request.headers.insert("referer", referer);
        }
        if self.no_cache {
            request.headers.insert("cache-control", "no-cache");
        }
        self.start_request(request, What::Xhr(id), self.page.generation, None, key, url);
    }

    /// A malformed XHR request is an answer too, delivered through the normal reply path rather
    /// than re-entering the realm from the middle of applying its effects.
    fn fail_xhr(&mut self, id: u32, raw_url: &str, error: String) {
        self.fetch.deliver(Done {
            gen: self.page.generation,
            what: What::Xhr(id),
            node: None,
            url: raw_url.to_string(),
            fetched: self.page.url.clone(),
            ms: 0.0,
            bytes: 0,
            status: 0,
            headers: String::new(),
            blocked: false,
            outcome: Err(error),
        });
    }

    fn start_request(
        &mut self,
        request: Request,
        what: What,
        gen: u64,
        node: Option<NodeId>,
        key: String,
        url: Url,
    ) {
        if url.scheme == "about" {
            self.fetch.deliver(Done {
                gen,
                what,
                node,
                url: key,
                fetched: url,
                ms: 0.0,
                bytes: 0,
                status: 0,
                headers: String::new(),
                blocked: false,
                outcome: if what == What::Image {
                    Err("an image has to be bytes, and about: is an address".into())
                } else if matches!(what, What::Xhr(_)) {
                    Err("XHR does not support about: addresses".into())
                } else {
                    Ok(Payload::Text(String::new()))
                },
            });
            return;
        }
        let job = Job {
            client: self.client.clone(),
            request,
            what,
            node,
            gen,
            url: key,
            to: self.fetch.tx.clone(),
        };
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
            let Some(job) = self.queued.pop_front() else {
                break;
            };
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
                CssPlan::Inline { text } => sheets.push(SheetRef { url: doc_url, text }),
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
    fn page_images(&mut self) -> Images {
        let mut out = Images::default();
        for raw in self.page.extracted.images.iter() {
            if out.contains_key(raw) {
                continue;
            }
            let Some(url) = self.resolve(raw) else {
                continue;
            };
            if let Some(bits) = self.resources.image(&url.serialize()) {
                out.insert(raw.clone(), bits);
            }
        }
        // A direct inline SVG has no `src` or `<use>` for extraction to fetch.
        // Serialize and decode it once, under the same node key the formatter
        // uses, so icons made of paths participate in layout and paint too.
        let inline = self
            .page
            .doc
            .descendants(NodeId::ROOT)
            .into_iter()
            .filter_map(|id| {
                let is_svg = self
                    .page
                    .doc
                    .tag_of(id)
                    .is_some_and(|tag| self.page.doc.atom(tag) == "svg");
                (is_svg && self.page.doc.replaced_image_source(id).is_none())
                    .then(|| (id, frits_html::serialize(&self.page.doc, id)))
            })
            .collect::<Vec<_>>();
        for (id, source) in inline {
            // The document pointer keeps a cached icon from being reused by a
            // later document whose node numbers happen to match.
            let key = format!("inline-svg:{:p}:{}", &self.page.doc, id.0);
            if self.resources.image_failed(&key) {
                continue;
            }
            if let Some(bits) = self.resources.image(&key) {
                out.insert(key, bits);
                continue;
            }
            match crate::svg::decode(source.as_bytes(), &key) {
                Ok(bits) => {
                    self.resources.put_image(bits.clone());
                    out.insert(key, bits);
                }
                Err(_) => self.resources.fail_image(&key),
            }
        }
        out
    }

    /// The pictures the display-list walk will be pointed at, keyed by
    /// [`frits_core::style::BgImage::key`] rather than by address.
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
    /// The address is what the sheet wrote joined to the sheet, since a relative URL belongs
    /// to the stylesheet that carries it. The document's own base stands in for the
    /// declarations written in the page — `style="…"`, and any sheet the caller never gave
    /// an address. A box that does not exist because `display: none` never
    /// reaches the layout tree and so asks for nothing; a picture no box paints is a picture
    /// nobody downloads.
    fn background_needs(&self) -> FxHashMap<String, String> {
        fn walk(b: &LayoutBox, doc: &Url, out: &mut FxHashMap<String, String>) {
            // Every layer of a box's background names a picture of its own, and every one of
            // them is painted, so a page that wrote `background: a.png, b.png` is holding two
            // files and not the one it happened to list first (§CSS-BG-3 §2.1).
            if let Some(style) = b.style.as_ref() {
                let pictures = style.background_image.iter().chain(
                    style
                        .background_over
                        .iter()
                        .filter_map(|layer| layer.image.as_ref()),
                );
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

    /// Ask for the current `src` of one image node. The node id is retained even when the node is
    /// detached: `new Image()` is allowed to load without ever being appended to the document.
    fn queue_image_for_node(&mut self, node: NodeId) -> bool {
        let doc = &self.page.doc;
        let is_image = doc.node(node).is_some_and(|n| {
            n.kind == NodeKind::Element && matches!(doc.atom(n.tag), "img" | "svg")
        });
        if !is_image {
            return false;
        }
        let raw = doc
            .replaced_image_source(node)
            .unwrap_or_default()
            .trim()
            .to_string();
        let Some(url) = self.resolve(&raw) else {
            return false;
        };
        let key = url.serialize();
        if !self.resources.want_image(&key) {
            return false;
        }
        self.resources.mark_image_pending(&key);
        self.request_node(url, What::Image, self.page.generation, Some(node));
        true
    }

    /// Queue every image in the current extraction, returning how many new requests were made.
    fn queue_extracted_images(&mut self) -> usize {
        let nodes = self.page.extracted.image_nodes.clone();
        let mut asked = 0;
        for (node, _) in nodes {
            if self.queue_image_for_node(node) {
                asked += 1;
            }
        }
        asked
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
            let Ok(url) = Url::parse(address) else {
                continue;
            };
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
        self.js_geometry_dirty = true;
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
        // Where the reader is writing is worked out first, while the engine can still be asked
        // questions: the walk below borrows the tree and then holds the measurer for the whole of the
        // list, and the caret needs a width out of that measurer.
        let caret = self.caret_item();
        // The chosen words are measured in the same breath, while the measurer can still be asked. Where
        // they go is decided afterwards, once the walk has said where the field's own letters are — a
        // highlight lies behind words rather than over them, which is the one thing the walk has no way
        // of knowing.
        let choice = self.selection_fills();
        // A tick needs no measuring either — only the settled box's own rect and the colour the cascade
        // gave it — so it is gathered in the same breath, while the engine can still be asked.
        let marks = self.marks();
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
        let mut list = display_list_with_glyphs(tree, Some(&mut glyphs), &backgrounds);
        for mark in marks {
            // Over the box they belong to, which the walk has already drawn with its border and its
            // background: the reader's choice is the last word on the box it was written on.
            list.push(mark);
        }
        if let Some(caret) = caret {
            // Last in the list, because it stands over the words it is written between — and because
            // the engine is the one that knows where the reader is, which the walk has no way of asking
            // and no business guessing.
            list.push(caret);
        }
        if let Some(choice) = choice {
            under_the_words(&mut list.items, choice.area, choice.fills);
        }
        let micro = elapsed_micro(started);
        self.list = Some(Arc::new(list));
        self.page.paint_ms = micro as f64 / 1000.0;
        self.need_list = false;
        self.emit(NavEvent::Stage {
            stage: "paint",
            micro,
        });
    }

    /// The caret as the painter needs it: a rule one CSS pixel wide, standing where the reader is
    /// writing, in the field's own text colour. `None` whenever the keyboard is not in something one
    /// writes into, or that thing has no box to stand in.
    ///
    /// It stands still rather than blinking. A blink is the engine waking on a timer to repaint for no
    /// other reason — a frame every half second on a page doing nothing — and the field's own `:focus`
    /// ring already says where the keyboard is.
    ///
    /// The offset is measured against the field's editable value, with a password's bullets substituted
    /// for its letters so the rule stands after what is painted. An empty field's placeholder is not
    /// measured: it is a hint, not one of the reader's characters for the caret to stand after.
    fn caret_item(&mut self) -> Option<PaintItem> {
        let node = self.focus?;
        let field = frits_layout::control_of(&self.page.doc, node)?;
        let held = field.shown.chars().count();
        let at = self.caret.unwrap_or(held).min(held);
        // What the box knows is taken out before the measurer is asked, because the box is borrowed from
        // the engine and measuring is a mutable call on it.
        let field_box = self.box_for(node)?;
        let content = field_box.content();
        let style = field_box.style.clone()?;
        let heights: Vec<f32> = field_box.lines.iter().map(|line| line.rect.h).collect();
        let prefix: String = field.shown.chars().take(at).collect();
        let line = prefix.matches('\n').count();
        let tail = prefix.rsplit('\n').next().unwrap_or("");
        let width = self.text.measure(tail, &style.font).w;
        let height = line_height(&heights, style.font.size, line);
        // A field does not scroll its words yet, so a value longer than the box runs on past it and is
        // cut there. The caret stops at the cut instead of standing in whatever element is next door.
        let right = content.x + content.w;
        let x = (content.x + width).clamp(content.x, right.max(content.x));
        Some(PaintItem::Fill {
            rect: Rect::new(
                x,
                content.y + line_top(&heights, style.font.size, line),
                1.0,
                height,
            ),
            color: style.color,
            radii: Corners::default(),
        })
    }

    /// What a reader has chosen as the painter needs it: one rule as wide as the chosen letters on each
    /// line they touch, and the box of the field those letters were measured in. `None` when nothing is
    /// chosen, or when the field holding the choice has no box to paint in.
    ///
    /// Measured the way the caret is — the same shown words, the same lines, the same measurement — so
    /// the highlight cannot end where the words the reader was looking at do not. Each line is measured
    /// out to both of the ends the choice has on it, which for a line at either end of a choice is where
    /// the choice stops and for any line between them is the whole of the line. A newline is nobody's
    /// character and gets no rule of its own, the same as the caret refuses to stand after one.
    fn selection_fills(&mut self) -> Option<Choice> {
        let node = self.focus?;
        let field = frits_layout::control_of(&self.page.doc, node)?;
        let shown: Vec<char> = field.shown.chars().collect();
        let (lo, hi) = self.chosen(shown.len())?;
        let field_box = self.box_for(node)?;
        let content = field_box.content();
        let style = field_box.style.clone()?;
        let heights: Vec<f32> = field_box.lines.iter().map(|line| line.rect.h).collect();
        // Words a field cannot show run on past its box and are cut there, so a highlight that measured
        // further than the cut would be a bar laid across whatever the field is standing next to.
        let cut = content.x + content.w;

        let mut fills = Vec::new();
        for line in line_of(&shown, lo)..=line_of(&shown, hi - 1) {
            let (start, end) = line_span(&shown, line);
            let (from, to) = (lo.max(start), hi.min(end));
            if to <= from {
                continue;
            }
            let run = |engine: &mut Engine, n: usize| {
                let words: String = shown[start..start + n].iter().collect();
                engine.text.measure(&words, &style.font).w
            };
            let left = (content.x + run(self, from - start)).clamp(content.x, cut);
            let right = (content.x + run(self, to - start)).clamp(content.x, cut);
            if right <= left {
                continue;
            }
            fills.push(PaintItem::Fill {
                rect: Rect::new(
                    left,
                    content.y + line_top(&heights, style.font.size, line),
                    right - left,
                    line_height(&heights, style.font.size, line),
                ),
                color: HIGHLIGHT,
                radii: Corners::default(),
            });
        }
        (!fills.is_empty()).then_some(Choice {
            area: content,
            fills,
        })
    }

    /// The marks of the boxes a reader settles — a tick across a checkbox, a dot in the middle of a radio —
    /// one box's worth per settled box, in the order the page wrote them.
    ///
    /// Both are drawn inside the box the layout gave the control and in the colour the cascade gave it,
    /// which is how a page writing `color: rgb(200, 0, 0)` gets a red tick the same way it gets red letters
    /// and why nothing here has to say anything about a control's own colours. A tick is the two straight
    /// rules a list of rectangles can make — a short one going down, a long one coming up, which is a check
    /// mark the way a stamped one is — and a dot is a square with its corners rounded out until it is a
    /// circle.
    ///
    /// The boxes asked about are the ones the walk already found ([`Extracted::settles`]) rather than every
    /// element on the page, because a keystroke brings the list through here and a whole document is not
    /// worth walking to find the two kinds of box on it. A box the page closed is asked about like any
    /// other: it wears the mark the page wrote for it.
    fn marks(&self) -> Vec<PaintItem> {
        let mut out = Vec::new();
        for node in self.page.extracted.settles.iter().copied() {
            if !form::is_settled(&self.page.doc, node) {
                continue;
            }
            // What the box knows is taken out before the engine is asked anything else, the pair of hands
            // being the same one the caret borrows.
            let Some(box_) = self.box_for(node) else {
                continue;
            };
            let content = box_.content();
            let Some(style) = box_.style.clone() else {
                continue;
            };
            let (w, h) = (content.w, content.h);
            if w <= 0.0 || h <= 0.0 {
                continue;
            }
            let color = style.color;
            if form::is_radio(&self.page.doc, node) {
                let dot = (w.min(h) * 0.5).max(1.0);
                let radius = dot / 2.0;
                out.push(PaintItem::Fill {
                    rect: Rect::new(
                        content.x + (w - dot) / 2.0,
                        content.y + (h - dot) / 2.0,
                        dot,
                        dot,
                    ),
                    color,
                    radii: Corners {
                        tl: radius,
                        tr: radius,
                        br: radius,
                        bl: radius,
                    },
                });
            } else {
                let (x, y) = (content.x, content.y);
                let stroke = (w.min(h) * 0.16).max(1.0);
                let bend = (x + w * 0.42, y + h * 0.72);
                for (from, to) in [
                    ((x + w * 0.18, y + h * 0.5), bend),
                    (bend, (x + w * 0.84, y + h * 0.24)),
                ] {
                    out.push(PaintItem::Line {
                        from,
                        to,
                        width: stroke,
                        color,
                        style: DecoStyle::Solid,
                    });
                }
            }
        }
        out
    }

    /// Where a pointer standing at the window's `(x, y)` puts the caret inside a field: the character
    /// of the field's editable value whose rule the pointer came nearest, on the line it is standing
    /// over. A placeholder is not a value to edit, so an empty field has one place for the click: its
    /// start. A field's words are the one part of a page a reader points at to work on, and a click
    /// that put the caret at the end of them instead would send every correction through the arrow
    /// keys.
    ///
    /// This is [`Self::caret_item`] run backwards, and deliberately on the same arithmetic: the same
    /// shown text, the same line heights, the same measurement. The two ends of it agreeing is the
    /// whole of what makes a click trustworthy — a reader clicking the second time to fix a typo is
    /// pointing at where the caret is drawn, not at a number. Half-way along a character is what
    /// decides, so a click in the right-hand half of a letter means that letter, and a click past the
    /// end of a line means the end of the line rather than nowhere at all.
    ///
    /// Drawing and hit testing use the same editable text. A placeholder may add glyphs to the box,
    /// but it adds no characters here, so it cannot become an editing offset.
    ///
    /// `extend` is the difference between a press and a drag: a press decides where the reader is and
    /// leaves nothing chosen, and a drag holds the end it started from while the pointer walks away
    /// from it.
    fn place_caret(&mut self, node: NodeId, x: f32, y: f32, extend: bool) -> bool {
        let Some(field) = frits_layout::control_of(&self.page.doc, node) else {
            return false;
        };
        // What the box knows is taken out before the measurer is asked, the same pair of hands being
        // borrowed from the engine for both.
        let Some(field_box) = self.box_for(node) else {
            return false;
        };
        let content = field_box.content();
        let Some(style) = field_box.style.clone() else {
            return false;
        };
        let heights: Vec<f32> = field_box.lines.iter().map(|line| line.rect.h).collect();
        // A pointer arrives in the window's space and the boxes are in the layer's, which differ by
        // the scroll; both are then told of the field's own content box, where its words begin.
        let x = (x + self.page.scroll.x - content.x).max(0.0);
        let y = y + self.page.scroll.y - content.y;

        let shown: Vec<char> = field.shown.chars().collect();
        let line = line_at(&heights, style.font.size, y);
        let (start, end) = line_span(&shown, line);
        let room = end - start;
        // How wide the first `n` characters of this line are — the very number a caret standing after
        // them is drawn from, and one that only grows as characters are added. So the character the
        // pointer is nearest is found by cutting the line in half, rather than by walking it a letter
        // at a time and measuring each of its prefixes.
        let width = |engine: &mut Engine, n: usize| {
            let run: String = shown[start..start + n].iter().collect();
            engine.text.measure(&run, &style.font).w
        };
        let mut low = 0;
        let mut high = room;
        while low < high {
            let mid = low + (high - low + 1).div_ceil(2);
            if width(self, mid) <= x {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        // `low` is the last rule at or to the left of the pointer. The next one is worth asking about
        // because a reader clicking in the right half of a letter means the letter, not the gap
        // before it — and because a caret is drawn *after* the character it follows.
        if low < room {
            let here = width(self, low);
            let further = width(self, low + 1);
            if x - here > further - x {
                low += 1;
            }
        }
        let at = start + low;
        if extend {
            // Where the pointer had already been is the end being held: a drag that began with a press
            // has that press's place to measure from, and a drag that began at the end of the words has
            // the end of the words.
            let from = self.caret.map_or(shown.len(), |here| here.min(shown.len()));
            self.extend_to(at, from);
        } else {
            self.collapse_to(at);
        }
        // Nothing about the words moved, so only where the rule stands needs saying again.
        self.need_list = true;
        true
    }

    /// The node a press in the field holding the keyboard chooses, and how: a second press in one place
    /// takes the word it stands in rather than the place itself.
    ///
    /// The word is found from the same measurement a single press makes of where the pointer stands, so a
    /// reader who double-clicks near the start of a word and one who double-clicks near its end choose the
    /// same word. The reader's place then goes to the end of it, which is where a letter typed next
    /// belongs and where `shift`-arrows carry on from; the anchor takes the start.
    ///
    /// A press with nothing but punctuation around it — a run of dashes, the space at the start of a line
    /// before its first word is reached — chooses nothing and leaves the caret where the place of it said,
    /// which is the answer a single press would have given.
    fn choose_word(&mut self, node: NodeId, x: f32, y: f32) -> bool {
        let Some(field) = frits_layout::control_of(&self.page.doc, node) else {
            return false;
        };
        let shown: Vec<char> = field.shown.chars().collect();
        if !self.place_caret(node, x, y, false) {
            return false;
        }
        let at = self.caret.unwrap_or_default().min(shown.len());
        let Some((lo, hi)) = word_span(&shown, at) else {
            return true;
        };
        self.caret = Some(hi);
        self.anchor = Some(lo);
        self.need_list = true;
        true
    }

    /// What a reader has chosen in the field that has the keyboard, out of a field `held` characters
    /// long: the caret and its anchor in the order they stand in the words rather than the order they
    /// were made, and each brought back inside what the field holds — a page may have written it
    /// shorter since either end was placed, and a caret left standing past the end of the words would
    /// reach a range the words cannot fill.
    ///
    /// `None` covers both the ordinary case of nobody having chosen anything and the choice that has
    /// been narrowed until its two ends stand on one place, there being nothing between them to show
    /// or to write over. Counted, like both ends, in characters of the field's editable value.
    fn chosen(&self, held: usize) -> Option<(usize, usize)> {
        let anchor = self.anchor?.min(held);
        let here = self.caret.unwrap_or(held).min(held);
        let (lo, hi) = (anchor.min(here), anchor.max(here));
        (lo < hi).then_some((lo, hi))
    }

    /// Move the reader's place and leave nothing chosen. A caret that goes anywhere on its own — a
    /// letter typed, a press somewhere else, an arrow with nothing held — is the reader having decided
    /// where they are, which is an end to any choice they had.
    fn collapse_to(&mut self, at: usize) {
        self.caret = Some(at);
        self.anchor = None;
    }

    /// …and move it with the far end held where it was. The first extension of a gesture takes the
    /// place the caret stood in as that far end, and every extension after it moves one end only —
    /// which is what lets a drag across a sentence, or a shift held down, keep reaching letters rather
    /// than choosing the same two over again.
    fn extend_to(&mut self, at: usize, from: usize) {
        self.caret = Some(at);
        self.anchor = Some(self.anchor.unwrap_or(from));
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
                What::Script => self.apply_script(done),
                What::Module(_) => self.apply_module(done),
                What::Image => self.apply_image(done),
                What::Xhr(_) => self.apply_xhr(done),
                What::Worker(_) => self.apply_worker(done),
                What::DnsPrefetch | What::ResourceHint(..) => self.apply_hint(done),
            }
        }
        for (id, reply) in self.workers.drain() {
            match reply {
                Ok(outcome) => self.apply_worker_outcome(id, outcome),
                Err(error) => self.fail_worker(id, error),
            }
        }
        for (id, event) in self.sockets.drain() {
            let _ = self.with_realm(|js, page| js.web_socket_event_shared(id, event, page));
        }
        // Timers fire on the shell's clock, so an interval's deadlines stay honest and a
        // navigation clears the queue. A `Rust` task is the engine's own business; a `Js` one
        // is the page's, and what it runs is the realm's expression for a callback that never
        // left the realm.
        if !self.timers.is_empty() {
            let mut due = Vec::new();
            self.timers.due(Instant::now(), &mut due);
            for (_, task) in due {
                match task {
                    Task::Js(source) => self.run_script(&source),
                    Task::Rust(_) => task.run(),
                }
            }
        }
        // A script that left the page leaves here, once every reply of this turn has been
        // applied and the timers have had their turn. `navigate` rewrites half the engine's
        // state, so it cannot be answered from the middle of a document being installed.
        if let Some(delta) = self.js_history_nav.take() {
            if !self.history_go(delta) && self.js_nav.is_none() {
                // A zero or out-of-range traversal is a no-op, not a reason to leave the document
                // in its loading state forever.
                self.finish_if_done();
            }
        }
        if let Some((url, reason)) = self.js_nav.take() {
            self.navigate(url, reason, None);
        }
        self.run_pipeline();
        // Input and form code can change the document without producing a script effect batch.
        // Give those changes the same observer delivery as script writes.
        self.flush_mutations();
        if self.js_open && self.js_intersection_active && self.js_geometry_dirty {
            // Clear first: an observer callback may itself change the DOM or scroll the page,
            // and that change must cause another tick on the next pump.
            self.js_geometry_dirty = false;
            self.run_script("__fritsTick()");
        }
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
        let Pending {
            reason,
            restore,
            started,
        } = self.pending.take().unwrap_or(Pending {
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
        let mut doc = frits_html::parse(&text).doc;
        // A `<select>`'s starting answer is its first option wherever the page did not say otherwise, and
        // this engine keeps where a select stands in the attribute a page would have written — so the rule
        // is said once, here, before anything reads the document, rather than three ways over by the
        // painter, the form and a page that asks. See [`form::mark_default_options`].
        form::mark_default_options(&mut doc);
        let (extracted, scripts, hints) = extract_with_scripts(&doc);
        let parse_ms = elapsed_ms(parsed);

        // Everything the old page was goes here, in four assignments — and with the document go
        // its boxes, its list and its focus, which are all addresses inside it. The keyboard goes
        // unheard: the node ids its listeners are hung on belong to the document being replaced, while
        // the table the realm reads them back from by now describes the one replacing it.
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
        self.caret = None;
        self.anchor = None;
        self.pressed = None;
        self.dragging = None;
        self.hover_link = None;
        // The cascade's states are node ids too, and this document's ids are new numbers standing
        // for new elements, so what the old page earned goes here — along with the answer that
        // nothing has changed. A page that writes no CSS arrives wearing the same sheet set as the
        // last page that wrote none, and without this the cache would report that as nothing to do
        // and leave the new document with no computed styles, no boxes, and nothing in the frame.
        self.style.open_document();
        self.page.requests = 1;
        self.page.bytes = done.bytes;
        self.page.network_ms = done.ms;
        self.page.parse_ms = parse_ms;
        // Time in the realm belongs to the document that wrote the scripts, so the page this
        // one replaces stops being measured here. Unlike `parse_ms` this one goes on growing
        // after the page is on screen: a timer that fires a minute later is still this page's.
        self.page.script_ms = 0.0;
        self.page.state = LoadState::Loading;
        self.page.title = collapsed(self.page.extracted.title.as_deref().unwrap_or_default());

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
        self.queue_initial_hints(&hints);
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
        // Record the document before running its scripts. Inline scripts can drain from the queue
        // below immediately, and a pushState in one must extend this entry rather than be followed
        // by a second ordinary entry for the same document.
        self.record_history(reason);
        let (can_back, can_forward) = (self.history.can_back(), self.history.can_forward());
        self.emit(NavEvent::History {
            can_back,
            can_forward,
        });
        // Scripts are queued last among the things the document decides for itself, because a
        // `<script src>` has to be added to a subresource total that is otherwise final. The
        // queue this fills may drain in this same pump — a page whose scripts are all inline is
        // finished with them before the function returns, and says `DOMContentLoaded` from
        // here; one with a `<script src>` on the wire leaves the queue waiting, and the ready
        // event waits with it.
        self.queue_scripts(scripts);
        self.emit(NavEvent::Stage {
            stage: "network",
            micro: (done.ms * 1000.0) as u64,
        });
        self.emit(NavEvent::Stage {
            stage: "parse",
            micro: (parse_ms * 1000.0) as u64,
        });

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
                    let Some(url) = self.resolve(&link.href) else {
                        continue;
                    };
                    let key = url.serialize();
                    // `false` means the text is in hand already or somebody has asked: the
                    // second is what stops a `<link>` written twice in one page asking twice,
                    // the first what keeps a re-render from refetching.
                    if self.resources.want_sheet(&key) {
                        self.resources.mark_sheet_pending(&key);
                        self.request(url, What::Sheet, gen);
                        expected += 1;
                    }
                    self.css.push(CssPlan::External {
                        key,
                        media: link.media,
                    });
                }
            }
        }
        // Images are fetched and decoded here, on the reply's thread, so that the picture
        // is in the cache by the time a box needs its size and the display list can blit it
        // without another round trip. Their count is also what the URL-bar meter is made of.
        expected += self.queue_extracted_images();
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

    /// Every image element currently naming the address that just answered. Several elements can
    /// share one request; each one gets its own event, including a detached `new Image()` node.
    fn image_event_targets(&self, url: &str, fallback: Option<NodeId>) -> Vec<NodeId> {
        let doc = &self.page.doc;
        let mut targets = Vec::new();
        for (index, node) in doc.nodes.iter() {
            if node.kind != NodeKind::Element || !matches!(doc.atom(node.tag), "img" | "svg") {
                continue;
            }
            let id = NodeId(index as u32);
            let raw = doc.replaced_image_source(id).unwrap_or_default();
            let raw = raw.trim();
            if self.resolve(raw).map(|u| u.serialize()).as_deref() == Some(url) {
                targets.push(id);
            }
        }
        if targets.is_empty() {
            if let Some(id) = fallback {
                let current = doc.replaced_image_source(id).unwrap_or_default();
                if self
                    .resolve(current.trim())
                    .map(|u| u.serialize())
                    .as_deref()
                    == Some(url)
                {
                    targets.push(id);
                }
            }
        }
        targets
    }

    /// An image, decoded on the thread that fetched it.
    fn apply_image(&mut self, done: Done) {
        self.page.requests += 1;
        self.page.sub_done += 1;
        let loaded = matches!(&done.outcome, Ok(Payload::Image(_)));
        let url = done.url.clone();
        let fallback = done.node;
        let targets = self.image_event_targets(&url, fallback);
        // Explicitly eager or high-priority pictures are the ones a first
        // frame cannot afford to lose to lazy images arriving later.
        let preserve = targets.iter().any(|id| {
            let doc = &self.page.doc;
            let attr = |name| doc.lookup(name).and_then(|a| doc.attr(*id, a));
            attr("loading").is_some_and(|v| v.eq_ignore_ascii_case("eager"))
                || attr("fetchpriority").is_some_and(|v| v.eq_ignore_ascii_case("high"))
        });
        match done.outcome {
            Ok(Payload::Image(bits)) => {
                self.page.bytes += done.bytes;
                // Keyed by the `src` the page wrote, which is the key `mark_image_pending`
                // used and the one `want_image` will answer for later.
                self.resources.put_image_with_priority(bits, preserve);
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
        for target in targets {
            let event = if loaded {
                JsEvent::ImageLoad { target: target.0 }
            } else {
                JsEvent::ImageError { target: target.0 }
            };
            self.dispatch_event(event);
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
        // A script that has already sent the tab elsewhere leaves nothing to finish: the page
        // the handler would be told about is on its way out, and calling it `complete` would
        // have the shell redraw a document that is about to be replaced.
        if self.js_nav.is_some() || self.js_history_nav.is_some() {
            return;
        }
        self.page.state = LoadState::Complete;
        self.emit(NavEvent::Progress(1.0));
        self.emit(NavEvent::Finished);
        // And the page's own `load` listeners are told last, once the document is complete by
        // the time a handler can ask what the state is. A page with no scripts has no realm and
        // nobody to tell: `load` happened, and nothing was listening.
        if self.js_open {
            self.run_script(LOAD);
        }
    }

    /// Apply a same-document History API write. Unlike `location.assign`, this changes the
    /// current entry and address without starting a document request; the document and its realm
    /// stay alive for the router that wrote it.
    fn history_navigate(&mut self, raw: &str, state: &str, replace: bool) {
        let Some(url) = self.resolve(raw) else {
            self.console(ConsoleLevel::Warn, format!("unusable address: {raw}"));
            return;
        };
        if url.origin() != self.page.url.origin() {
            self.console(
                ConsoleLevel::Warn,
                "history state cannot cross origins".to_string(),
            );
            return;
        }
        let old_url = self.page.url.clone();
        let serialized = url.serialize();
        let mut entry = Entry::new(serialized.clone());
        entry.title = self.page.title.clone();
        entry.scroll_y = self.page.scroll.y;
        entry.state = if state.is_empty() {
            "null".into()
        } else {
            state.into()
        };
        if replace {
            self.history.replace(entry);
        } else {
            self.history.push(entry);
        }
        self.doc_url = serialized.clone();
        self.page.url = url.clone();
        // An explicit <base> is independent of the document address. Otherwise relative URLs
        // follow the new same-document address, just as they do after a normal navigation.
        if self.page.base == old_url {
            self.page.base = url.clone();
        }
        let target = url.fragment.clone();
        if self.style.set_target(target.as_deref()) {
            self.need_style = true;
        }
        self.emit(NavEvent::UrlChanged(serialized));
        let (can_back, can_forward) = (self.history.can_back(), self.history.can_forward());
        self.emit(NavEvent::History {
            can_back,
            can_forward,
        });
    }

    /// Record where we are.
    ///
    /// The entry appears when a document arrives, not when it was asked for: a failed
    /// navigation must not become a place the Back button stops at.
    fn record_history(&mut self, reason: LoadReason) {
        let mut entry = Entry::new(self.doc_url.clone());
        entry.title = self.page.title.clone();
        if reason == LoadReason::Reload {
            // Reloading replaces the document, not the script state attached to its history entry.
            entry.state = self
                .history
                .current()
                .map(|current| current.state.clone())
                .unwrap_or_else(|| "null".into());
        }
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
// scripts
// ---------------------------------------------------------------------------

/// What the realm is told to run once the document's own scripts have all been run, and once
/// again when the document has all of it. Both are defined by the realm's own prelude and both
/// do nothing unless the page put a listener behind them — which is only possible for a page
/// that had a script, and a page that had one is exactly who is worth asking.
const READY: &str = "__fritsReady()";
const LOAD: &str = "__fritsLoad()";

/// Which of the two script queues that keep document order is being run. Which queue a script lands
/// in is the page's choice, written as `defer`; that both of them keep the order the page wrote its
/// scripts in is not.
#[derive(Clone, Copy)]
enum Ordered {
    Document,
    Deferred,
}

/// Source answers and imports waiting in the current document's module graphs.
#[derive(Default)]
struct ModuleState {
    /// Successful and failed answers by requested and final URL.
    answers: FxHashMap<String, Result<String, String>>,
    /// Requested URL to the address after a redirect, when they differ.
    canonical: FxHashMap<String, String>,
    /// One network job to all raw import requests waiting for its answer.
    pending: FxHashMap<u32, Vec<ModuleRequest>>,
    inflight: FxHashMap<String, u32>,
    /// Answers not yet delivered to the realm.
    updates: Vec<ModuleSource>,
    /// Whether a queued module should retry its loading phase.
    retry: bool,
    next_id: u32,
}

/// The result of one module root's loading/evaluation attempt.
enum ModuleRun {
    Loaded,
    Pending,
    Failed,
}

/// One `<script>` the document wrote that has not run yet.
#[derive(Debug)]
struct JsScript {
    /// The address a `<script src>` was asked for, which is how its reply finds its place in the
    /// queue again. Empty for an inline script, whose text arrived with the document.
    key: String,
    /// The element this script came from, used both to match replies and to target its events.
    node: Option<NodeId>,
    /// Whether this is an external script. Inline scripts do not get element load/error events.
    external: bool,
    /// The body, once there is one. `None` means the reply has not come in yet, or that it failed.
    text: Option<String>,
    /// Whether a reply is still owed. A script that comes back as a 404 is still an answer, and
    /// has to be treated as one: a page whose ad script is missing otherwise waits for a reply
    /// that is never coming, and takes the `load` event with it.
    expected: bool,
    /// Whether this entry is an ECMAScript module rather than a classic script.
    module: bool,
    /// The root module's final address. Classic entries leave this empty.
    module_url: String,
    /// Whether a dependency is still being fetched; the entry must not run or be popped yet.
    module_pending: bool,
}

impl Engine {
    /// Put the document's scripts into the queue each one was marked for, and run what can run.
    ///
    /// Document order is the rule for the scripts a page waits for, and a queue is how it is kept:
    /// a classic `<script src>` holds up everything written behind it, inline included, so that
    /// queue runs from the front and stops at whatever is still on the wire. Running them as they
    /// arrive instead would make a page's order depend on which of its servers answers first, which
    /// is how a page that works on a fast connection breaks on a slow one. `async` is the page
    /// saying that risk is fine, and `defer` saying it is fine for the fetch but not for the
    /// running; both are sorted out here, and run by [`Self::pump_scripts`].
    ///
    /// The asks all go out here, at the moment the document lands, rather than one by one as the
    /// queues are worked through — the same choice a `<link>` makes, in an engine that has the
    /// finished document in hand rather than a parser at the point where the tag appears. That is
    /// also the whole gift `async` and `defer` have to give an engine like this one: nothing about
    /// *when the bytes are asked for* changes, only whose turn it is to run.
    fn queue_scripts(&mut self, scripts: Vec<LocatedScript>) {
        // A later walk sees these elements again. Remember their identities before any script can
        // change the tree, so only a genuinely new insertion is queued by `js_reextract`.
        for located in &scripts {
            self.js_seen_scripts.insert(located.node);
        }
        self.queue_extracted_scripts(scripts);
        self.pump_scripts();
    }

    /// Put a batch of extracted scripts into the appropriate queues. This is used both for the
    /// document that arrived and for scripts found by a later DOM walk; the caller decides when
    /// the queues are pumped, so a batch of DOM effects is never interrupted halfway through.
    fn queue_extracted_scripts(&mut self, scripts: Vec<LocatedScript>) {
        for located in scripts {
            let node = located.node;
            let script = located.script;
            let is_module = script.is_module();
            if !script.is_javascript() && !is_module {
                // JSON, import maps, and other data blocks are not JavaScript to execute.
                continue;
            }
            // Modules are deferred by default, just like external `defer` scripts. An explicit
            // `async` remains the one mark that lets them run as soon as their graph is ready.
            let loading = script.loading();
            let loading = if is_module && loading != Loading::Async {
                Loading::Deferred
            } else {
                loading
            };
            let entry = match script {
                Script::Inline { text, .. } => {
                    let module_url = if is_module {
                        self.inline_module_url(node)
                    } else {
                        String::new()
                    };
                    if is_module {
                        self.modules
                            .answers
                            .insert(module_url.clone(), Ok(text.clone()));
                    }
                    JsScript {
                        key: module_url.clone(),
                        node: Some(node),
                        external: false,
                        text: Some(text),
                        expected: false,
                        module: is_module,
                        module_url,
                        module_pending: false,
                    }
                }
                Script::External { src, .. } => match self.resolve(&src) {
                    Some(url) => {
                        // The serialized address is what a reply comes back speaking, so it is what
                        // this entry has to be recognised by. The node is carried separately because
                        // two elements may legitimately name the same address.
                        let key = url.serialize();
                        let module_url = if is_module {
                            key.clone()
                        } else {
                            String::new()
                        };
                        // Part of the page's household of requests now: the meter counts it and
                        // `complete` waits for it, so a page with a script still on the wire is not
                        // finished with. `async` asks for the bytes early, not for fewer of them.
                        self.page.sub_expected += 1;
                        self.request_script(url, node);
                        JsScript {
                            key,
                            node: Some(node),
                            external: true,
                            text: None,
                            expected: true,
                            module: is_module,
                            module_url,
                            module_pending: false,
                        }
                    }
                    None => {
                        self.console(ConsoleLevel::Error, format!("script has no address: {src}"));
                        // Keep a failed entry so the element still receives its error event and the
                        // queue does not mistake it for a reply that is still outstanding.
                        let module_url = if is_module {
                            src.clone()
                        } else {
                            String::new()
                        };
                        JsScript {
                            key: src,
                            node: Some(node),
                            external: true,
                            text: None,
                            expected: false,
                            module: is_module,
                            module_url,
                            module_pending: false,
                        }
                    }
                },
            };
            match loading {
                Loading::Blocking => self.js_scripts.push_back(entry),
                Loading::Async => self.js_async.push_back(entry),
                Loading::Deferred => self.js_defer.push_back(entry),
            }
        }
    }

    /// Run what is runnable, in the three orders a page is allowed to ask for. Called from the
    /// document arriving and from every script reply, so the queues empty themselves as their
    /// pieces land.
    fn pump_scripts(&mut self) {
        if self.js_pumping {
            // A script or event handler just changed the DOM while this pump is running. The outer
            // loop will pick up the new entries after the current effect batch has been applied.
            self.js_script_dirty = true;
            return;
        }
        self.js_pumping = true;
        loop {
            if self.modules.retry {
                for queue in [&mut self.js_scripts, &mut self.js_async, &mut self.js_defer] {
                    for script in queue.iter_mut().filter(|script| script.module) {
                        script.module_pending = false;
                    }
                }
                self.modules.retry = false;
            }
            self.js_script_dirty = false;
            // The document's own scripts first and in document order: these are the ones the page
            // waits for, and nothing written behind one gets to go early.
            self.run_ordered(Ordered::Document);
            // Then whatever marked `async` has landed. It goes ahead of the deferred scripts because
            // these have been waiting for nothing but their own bytes; a real browser races the two
            // and a page that depends on which wins has already lost, so neither waits on the other.
            self.run_async();
            // `defer` cannot begin until the document queue has run dry. `run_ordered` stops at a
            // script still owed a reply, which is exactly the state that holds deferred scripts back.
            if self.js_scripts.is_empty() {
                self.run_ordered(Ordered::Deferred);
            }
            // Everything the document wrote — its own and its deferred — has now run, which is the
            // whole of what `DOMContentLoaded` means here. An async script still on the wire does not
            // hold this moment back; that is exactly what the mark is for.
            if !self.js_ready && self.js_scripts.is_empty() && self.js_defer.is_empty() {
                self.js_ready = true;
                if self.js_open {
                    self.run_script(READY);
                }
            }
            // DOM writes made by any of the scripts above may have queued another batch. Run that
            // batch before leaving, without recursing into the middle of an effect list.
            if !self.js_script_dirty && !self.modules.retry {
                break;
            }
        }
        self.js_pumping = false;
    }

    /// Run from the front of one of the two ordered queues and stop there: nothing behind a script
    /// that is still on the wire gets to go first.
    fn run_ordered(&mut self, which: Ordered) {
        loop {
            // What stops the queue is a reply that is *owed*, which is not the same question as
            // one whose body is missing: a `<script src>` that came back as a 404 has no text for
            // the same reason an empty `<script></script>` has none, and treating that as a script
            // still out would leave every script written behind it — and the page's `load` event —
            // waiting on a reply that has already arrived. A module with an unfinished graph stays
            // here for the same reason, until a source answer wakes it.
            let done_for_now = self.ordered(which).front().is_none_or(|front| {
                (front.expected && front.text.is_none()) || front.module_pending
            });
            if done_for_now {
                return;
            }
            // Checked in the line above, so this cannot fail.
            let script = self
                .ordered(which)
                .pop_front()
                .expect("a front was just checked");
            if script.module {
                if script.text.as_deref().is_none_or(|text| text.is_empty()) {
                    let loaded = script.text.is_some();
                    self.script_event(&script, loaded);
                    continue;
                }
                match self.run_module(&script) {
                    ModuleRun::Loaded => self.script_event(&script, true),
                    ModuleRun::Failed => self.script_event(&script, false),
                    ModuleRun::Pending => {
                        let mut script = script;
                        script.module_pending = true;
                        self.ordered(which).push_front(script);
                        return;
                    }
                }
                continue;
            }
            // An empty body is a successful answer; a missing body with no reply owed is a failed
            // fetch. In both cases the element gets its event, but only a non-empty body is run.
            let loaded = match script.text.as_deref() {
                Some(text) => {
                    if !text.is_empty() {
                        self.run_script(text);
                    }
                    true
                }
                None => false,
            };
            self.script_event(&script, loaded);
        }
    }

    /// Run every `async` script whose bytes are in hand, and leave the rest on the wire for the
    /// reply that will bring it.
    fn run_async(&mut self) {
        if self.js_async.is_empty() {
            return;
        }
        let mut ready: Vec<JsScript> = Vec::new();
        let mut pending = VecDeque::new();
        for script in std::mem::take(&mut self.js_async) {
            if !script.module_pending && (script.text.is_some() || !script.expected) {
                // A failed reply (`expected == false`, `text == None`) is ready to report an error;
                // only a reply still owed stays on the wire.
                ready.push(script);
            } else {
                pending.push_back(script);
            }
        }
        // Filed back before one of them runs, rather than after: running a script is where a page
        // can decide to leave, and what is still on the wire belongs to the document being left.
        self.js_async = pending;
        for script in ready {
            if script.module {
                if script.text.as_deref().is_none_or(|text| text.is_empty()) {
                    let loaded = script.text.is_some();
                    self.script_event(&script, loaded);
                    continue;
                }
                match self.run_module(&script) {
                    ModuleRun::Loaded => self.script_event(&script, true),
                    ModuleRun::Failed => self.script_event(&script, false),
                    ModuleRun::Pending => {
                        let mut script = script;
                        script.module_pending = true;
                        self.js_async.push_back(script);
                    }
                }
                continue;
            }
            let loaded = match script.text.as_deref() {
                Some(text) => {
                    if !text.is_empty() {
                        self.run_script(text);
                    }
                    true
                }
                None => false,
            };
            self.script_event(&script, loaded);
        }
    }

    /// Tell a script element that its external fetch succeeded or failed. The event is sent after
    /// the body has run, and is deliberately separate from the window's document-level `load`.
    fn script_event(&mut self, script: &JsScript, loaded: bool) {
        if !script.external {
            return;
        }
        let Some(node) = script.node else { return };
        let event = if loaded {
            JsEvent::ScriptLoad { target: node.0 }
        } else {
            JsEvent::ScriptError { target: node.0 }
        };
        self.dispatch_event(event);
    }

    /// One of the two queues whose scripts keep the order the page wrote them in. Which of them a
    /// script lands in is the page's `defer` attribute; that they keep document order is not.
    fn ordered(&mut self, which: Ordered) -> &mut VecDeque<JsScript> {
        match which {
            Ordered::Document => &mut self.js_scripts,
            Ordered::Deferred => &mut self.js_defer,
        }
    }

    /// A classic Worker source answer starts its own realm. Messages posted while the script was
    /// loading stay queued until that initial evaluation has returned.
    fn apply_worker(&mut self, done: Done) {
        let What::Worker(id) = done.what else {
            return;
        };
        self.page.requests += 1;
        let source = match done.outcome {
            Ok(Payload::Text(text)) => {
                self.page.bytes += done.bytes;
                Ok(text)
            }
            Ok(Payload::Image(_)) => Err("a Worker script returned an image payload".to_string()),
            Err(error) => Err(format!("could not load worker {}: {error}", done.url)),
        };
        if !self.workers.slots.contains_key(&id) {
            self.finish_if_done();
            return;
        }
        match source {
            Ok(source) => {
                let pending = self
                    .workers
                    .slots
                    .get_mut(&id)
                    .map(|slot| std::mem::take(&mut slot.pending))
                    .unwrap_or_default();
                let mut page = self.js_page();
                page.url = done.fetched.serialize();
                let thread = WorkerThread::start(source, Arc::new(page));
                let Some(slot) = self.workers.slots.get_mut(&id) else {
                    return;
                };
                slot.thread = Some(thread);
                for data in pending {
                    if let Some(thread) = slot.thread.as_ref() {
                        let _ = thread.post(data);
                    }
                }
                self.finish_if_done();
            }
            Err(error) => {
                self.fail_worker(id, error);
                self.finish_if_done();
            }
        }
    }

    /// Route one completed worker evaluation or message back to the creator. Only console and
    /// messaging effects are valid here; a window-only effect is an engine bug, not a capability to
    /// silently perform on the creator's behalf.
    fn apply_worker_outcome(&mut self, id: u32, outcome: JsOutcome) {
        if !self.workers.slots.contains_key(&id) {
            return;
        }
        let JsOutcome { effects, error, .. } = outcome;
        if let Some(error) = error {
            self.fail_worker(id, error);
            return;
        }
        for effect in effects {
            if !self.workers.slots.contains_key(&id) {
                break;
            }
            match effect {
                Effect::Console { level, text } => self.console(level, text),
                Effect::WorkerPost { data, .. } => {
                    let _ = self.with_realm(|js, page| js.worker_message_shared(id, &data, page));
                }
                _ => self.console(
                    ConsoleLevel::Error,
                    "a dedicated worker requested an unsupported window effect".to_string(),
                ),
            }
        }
    }

    fn fail_worker(&mut self, id: u32, error: String) {
        self.workers.terminate(id);
        if self.js_open {
            let _ = self.with_realm(|js, page| js.worker_error_shared(id, &error, page));
        } else {
            self.console(ConsoleLevel::Error, error);
        }
    }

    /// Deliver an XHR reply to the realm that asked for it. HTTP statuses, including 404 and 500,
    /// arrive as responses; only a transport/URL failure populates `error`.
    fn apply_xhr(&mut self, done: Done) {
        let What::Xhr(id) = done.what else {
            return;
        };
        let (body, error) = match done.outcome {
            Ok(Payload::Text(text)) => (text, None),
            Ok(Payload::Image(_)) => (String::new(), Some("XHR returned image payload".into())),
            Err(error) => (String::new(), Some(error)),
        };
        let response = XhrResponse {
            status: done.status,
            body,
            headers: done.headers,
            error,
        };
        let _ = self.with_realm(move |js, page| js.xhr_complete(id, response, page));
        self.finish_if_done();
    }

    /// A resource hint is settled without turning a prefetch or DNS lookup into a load-blocking
    /// subresource. Preloads do count, because the page explicitly asked for their bytes before
    /// the document's load event.
    fn apply_hint(&mut self, done: Done) {
        let kind = match done.what {
            What::DnsPrefetch => HintKind::DnsPrefetch,
            What::ResourceHint(kind, _) => kind,
            _ => return,
        };
        let key = hint_key(done.what, &done.url);
        if done.outcome.is_ok() {
            self.resources.finish_hint(&key);
        } else {
            self.resources.fail_hint(&key);
        }
        if kind != HintKind::DnsPrefetch {
            self.page.requests += 1;
            self.page.bytes += done.bytes;
        }
        if kind == HintKind::Preload {
            self.page.sub_done += 1;
        }
        self.finish_if_done();
    }

    /// A module source reply. Join every raw import waiting for this URL, remember the answer for
    /// later aliases (including redirects), and let the realm retry only its loading phase.
    fn apply_module(&mut self, done: Done) {
        let What::Module(id) = done.what else {
            return;
        };
        let requested = done.url.clone();
        let fetched = done.fetched.serialize();
        let blocked = done.blocked;
        let result = match done.outcome {
            Ok(Payload::Text(text)) => {
                self.page.bytes += done.bytes;
                Ok(text)
            }
            Ok(Payload::Image(_)) => Err("module returned an image payload".into()),
            Err(error) => {
                if !blocked {
                    self.console(
                        ConsoleLevel::Error,
                        format!("could not load module {requested}: {error}"),
                    );
                }
                Err(error)
            }
        };
        self.page.requests += 1;
        self.page.sub_done += 1;
        self.modules.inflight.remove(&requested);
        let requests = self.modules.pending.remove(&id).unwrap_or_default();
        self.modules
            .canonical
            .insert(requested.clone(), fetched.clone());
        self.modules.answers.insert(requested, result.clone());
        self.modules.answers.insert(fetched.clone(), result.clone());
        for request in requests {
            self.queue_module_answer(fetched.clone(), result.clone(), request);
        }
        self.pump_scripts();
        self.finish_if_done();
    }

    /// A `<script src>` that has come back, filed in its place in the queue rather than run on
    /// the spot: the script written before it may still be out on the wire.
    fn apply_script(&mut self, done: Done) {
        let key = done.url.clone();
        let fetched = done.fetched.serialize();
        let node = done.node;
        let blocked = done.blocked;
        let module_error = match &done.outcome {
            Err(error) => Some(error.clone()),
            _ => None,
        };
        // Counted like any other subresource, whatever it came back as: a page is not finished
        // while one of its scripts is still out.
        self.page.requests += 1;
        self.page.sub_done += 1;
        let text = match done.outcome {
            Ok(Payload::Text(text)) => {
                self.page.bytes += done.bytes;
                Some(text)
            }
            // A script that is not there is a page missing that script, not a navigation that
            // failed. The reader stays where they are and the console says what is missing.
            Err(err) => {
                if !blocked {
                    self.console(
                        ConsoleLevel::Error,
                        format!("could not load script {key}: {err}"),
                    );
                }
                None
            }
            Ok(Payload::Image(_)) => None,
        };
        // Whichever of the three queues the page wrote this script into, the reply only knows the
        // address it was asked for, so it has to be looked for in all of them.
        let mut found = false;
        for queue in [&mut self.js_scripts, &mut self.js_async, &mut self.js_defer] {
            if let Some(slot) = queue.iter_mut().find(|s| {
                s.expected && s.key == key && (node.is_none() || s.node.is_none() || s.node == node)
            }) {
                if slot.module {
                    let module_url = if text.is_some() {
                        fetched.clone()
                    } else {
                        key.clone()
                    };
                    slot.module_url = module_url.clone();
                    let answer = match text.as_ref() {
                        Some(text) => Ok(text.clone()),
                        None => Err(module_error
                            .clone()
                            .unwrap_or_else(|| "script could not be loaded".into())),
                    };
                    self.modules
                        .canonical
                        .insert(key.clone(), module_url.clone());
                    self.modules.answers.insert(key.clone(), answer.clone());
                    self.modules.answers.insert(module_url, answer);
                }
                slot.text = text;
                slot.expected = false;
                found = true;
                break;
            }
        }
        if !found {
            // The document moved on while this was out. A navigation clears the queues, and the
            // generation normally drops the reply before it is ever applied.
            return;
        }
        self.emit(NavEvent::Progress(self.progress()));
        self.pump_scripts();
        self.finish_if_done();
    }

    /// Ask the realm to load one module root, then turn any missing imports into bounded fetches.
    /// A pending outcome never reaches the ordinary uncaught-error path.
    fn run_module(&mut self, script: &JsScript) -> ModuleRun {
        let root = ModuleSource::new(
            script.module_url.clone(),
            script.text.clone().unwrap_or_default(),
            None,
        );
        let updates = std::mem::take(&mut self.modules.updates);
        let outcome = self.with_realm(move |js, page| js.run_module_shared(root, updates, page));
        if outcome.error.is_some() {
            return ModuleRun::Failed;
        }
        if outcome.module_pending {
            if outcome.module_requests.is_empty() {
                self.console(
                    ConsoleLevel::Error,
                    "module loading remained pending without a fetch".into(),
                );
                return ModuleRun::Failed;
            }
            for request in outcome.module_requests {
                self.request_module(request);
            }
            return ModuleRun::Pending;
        }
        ModuleRun::Loaded
    }

    /// Run `source` for the page and do what it asks. Every script the document wrote, both
    /// readiness moments and every timer that comes due come through here, which is the point:
    /// one path, so a callback cannot behave differently from the script that armed it.
    fn run_script(&mut self, source: &str) {
        self.ask_realm(source, false);
    }

    /// Run `source` and keep what it came to, for the shell's console and for a test that wants the
    /// value rather than only the effects.
    fn ask_realm(&mut self, source: &str, keep_value: bool) -> JsOutcome {
        self.with_realm(move |js, page| {
            if keep_value {
                js.evaluate_shared(source, page)
            } else {
                js.run_shared(source, page)
            }
        })
    }

    /// The one place the engine waits on another thread.
    ///
    /// What it waits for is the page's own code rather than a server, which is the difference
    /// that makes it tolerable on the thread that answers the window server: a script that never
    /// returns holds its tab, which is the same failure a real tab has, and `stop()` and closing
    /// the tab are the same answer. Everything that comes back is data — a value, one error and
    /// the effects — because a Boa value cannot leave the thread that made it.
    ///
    /// Every question the realm is asked comes through here, a `<script>` and a dispatched event
    /// alike, so that a page's click handler cannot quietly cost less or more than the script that
    /// wrote it: same realm, same accounting, same effects applied in the order the page asked.
    fn with_realm(
        &mut self,
        what: impl FnOnce(&mut JsRuntime, &Arc<JsPage>) -> JsOutcome,
    ) -> JsOutcome {
        let page = Arc::new(self.js_page());
        if !self.js_open {
            // The document's first script. Built here rather than when the document arrived, so
            // that a page of text and pictures costs nothing; and `open` is also what throws away
            // the page before, since an engine that rebuilt its boxes but kept the last page's
            // `window` would be the worst of both.
            self.js_open = true;
            self.page.doc.set_mutation_logging(true);
            let opened = self.js.open_shared(&page);
            self.apply_effects(&opened);
            self.flush_mutations();
        }
        let started = Instant::now();
        let outcome = what(&mut self.js, &page);
        self.page.script_ms += elapsed_ms(started);
        self.apply_effects(&outcome);
        self.flush_mutations();
        outcome
    }

    /// Hand what just happened to the page, and answer whether the page refuses to let the engine do
    /// what the event was heading for.
    ///
    /// A page that never ran a script is not asked. Nothing in it can have hung a listener on anything
    /// — an `onclick` attribute is not read here — so a press, a release or a click on a page of text and
    /// pictures costs nothing at all, which is the same economy that leaves such a page with no realm to ask.
    ///
    /// What follows the answer is the engine's own doing and happens after the wait: a press the page
    /// refused leaves the keyboard with whoever had it, a link the page refused a click on is not
    /// navigated, and a `Tab` it refused leaves the focus ring where it was. The wait itself
    /// is on the thread that answers the window, and a handler that never returns holds its tab — which
    /// is what a page's own click handler does to a browser too.
    fn dispatch_event(&mut self, event: JsEvent) -> bool {
        if !self.js_open {
            return false;
        }
        // Resource completion events are not cancelable. If nobody registered
        // a listener for the kind, avoid building a full page snapshot and
        // walking the event path just to discover that there is nobody to tell.
        if matches!(event.kind(), "load" | "error") {
            let mut path = Vec::new();
            let mut at = NodeId(event.target());
            while !at.is_null() {
                path.push(at.0);
                at = self.page.doc.node(at).map_or(NULL, |node| node.parent);
            }
            path.reverse();
            let heard = self.js.has_listeners(&event, &path);
            if !heard {
                self.flush_mutations();
                return false;
            }
        }
        self.js_prevented = false;
        self.with_realm(move |js, page| js.dispatch_shared(&event, page));
        self.js_prevented
    }

    /// Web Storage exists only for origins with an authority. Opaque `about:`, `data:` and similar
    /// documents refuse it rather than sharing one global bucket.
    fn storage_origin(&self) -> Option<String> {
        if matches!(self.page.url.scheme.as_str(), "http" | "https")
            && self.page.url.has_authority()
        {
            Some(self.page.url.origin())
        } else {
            None
        }
    }

    /// The page as the realm is told about it: where it is, what it is called, what it calls
    /// itself, and what the jar and storage will let a script see. Read at the moment of the call
    /// rather than kept, because a script that set a cookie or storage value on the line before is
    /// entitled to read it back.
    fn js_page(&mut self) -> JsPage {
        let origin = self.storage_origin();
        let storage_available = origin.is_some();
        let (local_storage, session_storage) = if let Some(origin) = origin {
            (
                self.client.storage().entries(&origin),
                self.session_storage.entries(&origin),
            )
        } else {
            (
                std::collections::BTreeMap::new(),
                std::collections::BTreeMap::new(),
            )
        };
        let (rects, content_rects, scroll_sizes) = self.js_geometry();
        let text = self.js_text_content();
        JsPage {
            url: self.doc_url.clone(),
            cookie: self.document_cookies(),
            storage_available,
            local_storage,
            session_storage,
            user_agent: self.user_agent.clone(),
            title: self.page.title.clone(),
            quirks: self.page.doc.quirks,
            history_state: self
                .history
                .current()
                .map(|entry| entry.state.clone())
                .unwrap_or_else(|| "null".into()),
            history_length: self.history.len(),
            media: self.style.media(),
            viewport: [
                self.viewport.w as f64,
                self.viewport.h as f64,
                self.page.scroll.x as f64,
                self.page.scroll.y as f64,
            ],
            rects,
            content_rects,
            scroll_sizes,
            image_states: self.js_image_states(),
            elements: self.js_elements(&text),
            node_rows: self.js_node_rows(&text),
            // Taken rather than copied: the realm is told once what the elements it made became,
            // and telling it twice would have it moving handles it has already moved.
            adopted: std::mem::take(&mut self.js_adopted),
        }
    }

    /// Text content for every node, computed once as a shared subtree table.
    ///
    /// Asking `Document::text_content` separately for every row walks each subtree again. On a
    /// document with thousands of elements that makes snapshot construction quadratic in the
    /// number of nodes, and the same table is needed by both script views below. An explicit stack
    /// keeps deep documents off the call stack; the visiting set also handles a malformed cycle.
    fn js_text_content(&self) -> Vec<String> {
        struct Frame {
            id: NodeId,
            next: NodeId,
            value: String,
        }

        fn frame(doc: &Document, id: NodeId) -> Frame {
            let node = doc.node(id);
            let value = match node {
                Some(node) if node.kind == NodeKind::Text => node.data.clone(),
                _ => String::new(),
            };
            Frame {
                id,
                next: node.map_or(NULL, |node| node.first),
                value,
            }
        }

        let doc = &self.page.doc;
        let mut text: Vec<Option<String>> = vec![None; doc.nodes.len()];
        let mut visiting = vec![false; doc.nodes.len()];
        let mut stack = Vec::new();
        for index in 0..doc.nodes.len() {
            if text[index].is_some() {
                continue;
            }
            let id = NodeId(index as u32);
            visiting[index] = true;
            stack.push(frame(doc, id));
            while let Some(mut current) = stack.pop() {
                if !current.next.is_null() {
                    let child = current.next;
                    current.next = doc.node(child).map_or(NULL, |node| node.next);
                    if let Some(child_text) = &text[child.0 as usize] {
                        current.value.push_str(child_text);
                        stack.push(current);
                        continue;
                    }
                    if visiting[child.0 as usize] {
                        stack.push(current);
                        continue;
                    }
                    visiting[child.0 as usize] = true;
                    stack.push(current);
                    stack.push(frame(doc, child));
                    continue;
                }
                visiting[current.id.0 as usize] = false;
                if let Some(parent) = stack.last_mut() {
                    parent.value.push_str(&current.value);
                }
                text[current.id.0 as usize] = Some(current.value);
            }
        }
        text.into_iter().map(Option::unwrap_or_default).collect()
    }

    /// The document as a script reads it: one row per element, in document order, carrying the
    /// handful of facts about an element that a script is allowed to ask for.
    ///
    /// Rebuilt for every script rather than kept next to the document, which is affordable because
    /// the tree cannot change while a script holds it — nothing in the realm writes to it — and
    /// because the alternative is a realm that asks the engine a question mid-script, which the
    /// one-request-one-answer channel cannot carry: the engine is the one waiting on the script.
    ///
    /// Note what this gives a page that a browser does not: the whole document, including the
    /// elements written *behind* the running script. This engine parses a document and only then
    /// runs its scripts, so there is no half-parsed moment for a script to look around in.
    fn js_elements(&self, text: &[String]) -> Vec<JsElement> {
        let place = self.js_place();
        self.page
            .doc
            .descendants(NodeId::ROOT)
            .into_iter()
            .filter(|id| {
                self.page
                    .doc
                    .node(*id)
                    .is_some_and(|node| node.kind == NodeKind::Element)
            })
            .filter_map(|id| self.js_row(id, place, &text[id.0 as usize]))
            .collect()
    }

    /// Every node, including text and nodes no longer attached to the document. Detached nodes in
    /// `removedNodes` still have a real row while ordinary selector reads remain limited to the
    /// live element snapshot.
    fn js_node_rows(&self, text: &[String]) -> Vec<JsElement> {
        let place = self.js_place();
        self.page
            .doc
            .nodes
            .iter()
            .filter_map(|(index, _)| self.js_row(NodeId(index as u32), place, &text[index]))
            .collect()
    }

    fn js_place(&self) -> Option<[u32; 2]> {
        let doc = &self.page.doc;
        let focused = self.focus?;
        let held = frits_layout::control_of(doc, focused)?
            .shown
            .chars()
            .count();
        let at = self.caret.map_or(held, |at| at.min(held));
        let anchor = self.anchor.map_or(at, |anchor| anchor.min(held));
        Some([at.min(anchor) as u32, at.max(anchor) as u32])
    }

    fn js_row(&self, id: NodeId, place: Option<[u32; 2]>, text: &str) -> Option<JsElement> {
        let doc = &self.page.doc;
        let node = doc.node(id)?;
        let mut child_nodes = Vec::new();
        let mut children = Vec::new();
        let mut child = node.first;
        while !child.is_null() {
            child_nodes.push(child.0);
            if doc
                .node(child)
                .is_some_and(|node| node.kind == NodeKind::Element)
            {
                children.push(child.0);
            }
            child = doc.node(child).map_or(NULL, |node| node.next);
        }
        let kind = match node.kind {
            NodeKind::Document => 9,
            NodeKind::Element => 1,
            NodeKind::Text => 3,
            NodeKind::Comment => 8,
            NodeKind::Doctype => 10,
        };
        Some(JsElement {
            node: id.0,
            tag: doc.atom(node.tag).to_string(),
            parent: node.parent.0,
            children,
            child_nodes,
            kind,
            id: node
                .id_attr
                .map_or_else(String::new, |a| doc.atom(a).to_string()),
            classes: node
                .classes
                .iter()
                .map(|c| doc.atom(*c).to_string())
                .collect(),
            attrs: node
                .attrs
                .iter()
                .map(|(k, v)| (doc.atom(*k).to_string(), v.clone()))
                .collect(),
            text: match node.kind {
                NodeKind::Text | NodeKind::Comment => node.data.clone(),
                _ => text.to_string(),
            },
            selection: if self.focus == Some(id) { place } else { None },
        })
    }

    /// The current request and decoded dimensions of every image node, including detached nodes
    /// made by a script. The source comparison in the realm also handles a write made earlier in
    /// the same script, before this snapshot can be refreshed.
    fn js_image_states(&self) -> Vec<(u32, JsImageState)> {
        let doc = &self.page.doc;
        let image_tag = doc.lookup("img");
        let src_name = doc.lookup("src");
        doc.nodes
            .iter()
            .filter_map(|(index, node)| {
                if node.kind != NodeKind::Element || Some(node.tag) != image_tag {
                    return None;
                }
                let id = NodeId(index as u32);
                let raw = src_name
                    .and_then(|name| doc.attr(id, name))
                    .unwrap_or("")
                    .trim();
                let resolved = self.resolve(raw);
                let src = resolved
                    .as_ref()
                    .map(Url::serialize)
                    .unwrap_or_else(|| raw.to_string());
                let (natural_width, natural_height, complete) =
                    if raw.is_empty() || resolved.is_none() {
                        (0, 0, true)
                    } else if let Some(bits) = self.resources.image(&src) {
                        (bits.width, bits.height, true)
                    } else if self.resources.image_failed(&src) {
                        (0, 0, true)
                    } else {
                        (0, 0, false)
                    };
                Some((
                    id.0,
                    JsImageState {
                        src,
                        natural_width,
                        natural_height,
                        complete,
                    },
                ))
            })
            .collect()
    }

    /// Border boxes, content boxes, and scroll extents in layer coordinates, unioned across every
    /// box belonging to an element. The realm subtracts the viewport scroll when it answers
    /// `getBoundingClientRect` or computes an intersection, so all three views use the same layout
    /// as painting and hit testing. One walk supplies all of them to each realm snapshot.
    fn js_geometry(&self) -> JsGeometry {
        fn union(out: &mut FxHashMap<NodeId, Rect>, id: NodeId, rect: Rect) {
            out.entry(id)
                .and_modify(|bounds| {
                    let left = bounds.x.min(rect.x);
                    let top = bounds.y.min(rect.y);
                    let right = (bounds.x + bounds.w).max(rect.x + rect.w);
                    let bottom = (bounds.y + bounds.h).max(rect.y + rect.h);
                    *bounds = Rect::from_ltrb(left, top, right, bottom);
                })
                .or_insert(rect);
        }
        fn collect(
            bx: &LayoutBox,
            borders: &mut FxHashMap<NodeId, Rect>,
            contents: &mut FxHashMap<NodeId, Rect>,
            scrolls: &mut FxHashMap<NodeId, (f32, f32)>,
        ) {
            if let Some(id) = bx.node {
                union(borders, id, bx.rect);
                union(contents, id, bx.padding);
                // Clipping boxes already carry their measured scroll area. For visible overflow,
                // the painted union is the corresponding extent; never let it shrink below the
                // box's own scroll port.
                let scroll_width = if bx.scroll_width > 0.0 {
                    bx.scroll_width
                } else {
                    (bx.painted.right() - bx.border.x).max(bx.border.w).max(0.0)
                };
                let scroll_height = if bx.scroll_height > 0.0 {
                    bx.scroll_height
                } else {
                    (bx.painted.bottom() - bx.border.y)
                        .max(bx.border.h)
                        .max(0.0)
                };
                scrolls
                    .entry(id)
                    .and_modify(|size| {
                        size.0 = size.0.max(scroll_width);
                        size.1 = size.1.max(scroll_height);
                    })
                    .or_insert((scroll_width, scroll_height));
            }
            for child in &bx.children {
                collect(child, borders, contents, scrolls);
            }
        }
        let Some(tree) = self.page.tree.as_ref() else {
            return (Vec::new(), Vec::new(), Vec::new());
        };
        let mut borders = FxHashMap::default();
        let mut contents = FxHashMap::default();
        let mut scrolls = FxHashMap::default();
        collect(&tree.root, &mut borders, &mut contents, &mut scrolls);

        // The document element's scroll box is the layout's total extent, not merely the body's
        // own border box. Body and root reads use the larger of that extent and their own painted
        // overflow, as they do in a browser's root scroller.
        let doc = &self.page.doc;
        let html = doc.lookup("html");
        let body = doc.lookup("body");
        for id in doc.descendants(NodeId::ROOT) {
            if doc.node(id).is_some_and(|node| {
                node.kind == NodeKind::Element && (Some(node.tag) == html || Some(node.tag) == body)
            }) {
                let measured = scrolls.get(&id).copied().unwrap_or((0.0, 0.0));
                scrolls.insert(
                    id,
                    (
                        measured.0.max(tree.scroll_extent.w),
                        measured.1.max(tree.scroll_extent.h),
                    ),
                );
            }
        }

        let mut border_rows = Vec::new();
        let mut content_rows = Vec::new();
        let mut scroll_rows = Vec::new();
        for id in doc.descendants(NodeId::ROOT) {
            if !doc
                .node(id)
                .is_some_and(|node| node.kind == NodeKind::Element)
            {
                continue;
            }
            if let Some(bounds) = borders.get(&id).copied() {
                border_rows.push((
                    id.0,
                    [
                        bounds.x as f64,
                        bounds.y as f64,
                        bounds.w as f64,
                        bounds.h as f64,
                    ],
                ));
            }
            if let Some(bounds) = contents.get(&id).copied() {
                content_rows.push((
                    id.0,
                    [
                        bounds.x as f64,
                        bounds.y as f64,
                        bounds.w as f64,
                        bounds.h as f64,
                    ],
                ));
            }
            if let Some((width, height)) = scrolls.get(&id).copied() {
                scroll_rows.push((id.0, [width as f64, height as f64]));
            }
        }
        (border_rows, content_rows, scroll_rows)
    }

    /// The jar's pairs for the address on screen, with the `HttpOnly` ones left out — those exist
    /// precisely so that a script cannot read them, and a script that asks is handed the cookie
    /// string without them rather than an error about it.
    fn document_cookies(&self) -> String {
        let now = now_secs();
        self.client
            .jar()
            .iter()
            .filter(|c| !c.http_only && c.matches(&self.page.url, now))
            .map(|c| c.header_pair())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Cookies for a network-created connection. Unlike `document.cookie`, this includes
    /// `HttpOnly` pairs: the handshake is performed by the engine, not by script.
    fn socket_cookies(&self) -> String {
        let now = now_secs();
        self.client
            .jar()
            .iter()
            .filter(|cookie| cookie.matches(&self.page.url, now))
            .map(|cookie| cookie.header_pair())
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// A line for the tab's console. What a page logs and what the engine has to complain about
    /// share the channel, because both are what a person reads to find out why a page is not what
    /// they expected.
    fn console(&mut self, level: ConsoleLevel, text: String) {
        self.emit(NavEvent::Console { level, text });
    }

    /// Do what the page asked, in the order it asked for it. A script that logs, sets a cookie
    /// and then moves the address bar has to be heard, remembered and then moved; an effect list
    /// applied in any other order is a page doing things in an order it never wrote.
    fn apply_effects(&mut self, outcome: &JsOutcome) {
        if let Some(error) = &outcome.error {
            // A page's mistake is a line in its console, not a fault in the engine. This is also
            // where a realm that died taking its thread with it gets reported: once, on the next
            // page, rather than in a log nobody reads.
            self.console(ConsoleLevel::Error, format!("uncaught: {error}"));
        }
        let mut changed = false;
        let mut pump_scripts = false;
        for effect in &outcome.effects {
            if let Effect::MutationTag(tag) = effect {
                self.js_mutation_tag = Some(*tag);
                continue;
            }
            let tag = self.js_mutation_tag.take();
            self.page.doc.set_mutation_tag(tag);
            match effect {
                Effect::Console { level, text } => self.console(*level, text.clone()),
                Effect::HttpRequest {
                    id,
                    method,
                    url,
                    body,
                    headers,
                    credentials,
                } => self.request_xhr(*id, method, url, body, headers, *credentials),
                Effect::WorkerStart { id, url } => self.start_worker(*id, url),
                Effect::WorkerPost { id, data } => self.post_worker(*id, data),
                Effect::WorkerTerminate(id) => self.terminate_worker(*id),
                Effect::WebSocketStart { id, url, protocols } => {
                    self.start_web_socket(*id, url, protocols);
                }
                Effect::WebSocketSend { id, data } => self.send_web_socket(*id, data),
                Effect::WebSocketClose { id, code, reason } => {
                    self.close_web_socket(*id, *code, reason);
                }
                Effect::Cookie(raw) => {
                    // The `false` is the difference between this and a `Set-Cookie` header: the jar
                    // will not let a script overwrite or read back an `HttpOnly` cookie, and
                    // refusing is the only way that rule means anything in an engine with one jar.
                    let url = self.page.url.clone();
                    self.client
                        .jar()
                        .set_from_response(&url, raw, false, now_secs());
                }
                Effect::StorageSet { area, key, value } => {
                    if let Some(origin) = self.storage_origin() {
                        match area {
                            StorageArea::Local => {
                                self.client
                                    .storage()
                                    .set(&origin, key.clone(), value.clone())
                            }
                            StorageArea::Session => {
                                self.session_storage
                                    .set(&origin, key.clone(), value.clone())
                            }
                        }
                    }
                }
                Effect::StorageRemove { area, key } => {
                    if let Some(origin) = self.storage_origin() {
                        match area {
                            StorageArea::Local => {
                                let _ = self.client.storage().remove(&origin, key);
                            }
                            StorageArea::Session => {
                                let _ = self.session_storage.remove(&origin, key);
                            }
                        }
                    }
                }
                Effect::StorageClear { area } => {
                    if let Some(origin) = self.storage_origin() {
                        match area {
                            StorageArea::Local => self.client.storage().clear_origin(&origin),
                            StorageArea::Session => self.session_storage.clear_origin(&origin),
                        }
                    }
                }
                Effect::Navigate(raw) => match self.resolve(raw) {
                    Some(url) if is_loadable(&url) => {
                        self.js_nav = Some((url, LoadReason::Script));
                    }
                    // A page can name an address this engine will not fetch. `mailto:` is the one
                    // it writes most, and handing it to whatever does answer for it is the shell's
                    // job; from inside a tab, saying so is all that can be done.
                    Some(url) => self.console(
                        ConsoleLevel::Warn,
                        format!("this engine will not go to {}", url.serialize()),
                    ),
                    None => self.console(ConsoleLevel::Warn, format!("unusable address: {raw}")),
                },
                Effect::HistoryNavigate {
                    url,
                    state,
                    replace,
                } => self.history_navigate(url, state, *replace),
                Effect::HistoryGo(delta) => self.js_history_nav = Some(*delta),
                Effect::Reload => self.js_nav = Some((self.page.url.clone(), LoadReason::Reload)),
                Effect::Title(title) => {
                    // The same shape as a `<title>`: folded onto one line, and only worth an event
                    // when the tab's name has really changed.
                    let title = collapsed(title);
                    if title != self.page.title {
                        self.page.title = title.clone();
                        self.emit(NavEvent::Title(title));
                    }
                }
                Effect::MutationTag(_) => unreachable!("tags are handled before the effect match"),
                Effect::IntersectionWatch(active) => {
                    self.js_intersection_active = *active;
                    if *active {
                        self.js_geometry_dirty = true;
                    }
                }
                Effect::ScrollIntoView {
                    node,
                    block,
                    inline,
                } => {
                    if changed {
                        // A script can insert the target earlier in this same effect batch. Re-extract
                        // and lay out now so the scroll reads that target's real box; script queues
                        // still wait until every effect has been applied.
                        self.js_reextract();
                        self.run_pipeline();
                        changed = false;
                        pump_scripts = true;
                    }
                    if let Some(node) = self.js_node(*node) {
                        self.scroll_into_view_with(node, block, inline);
                    }
                }
                Effect::Arm {
                    id,
                    delay_ms,
                    every,
                    source,
                } => {
                    // The clock is the engine's, because that is the clock a navigation and
                    // `stop()` can empty and the one the shell's cadence drives. `source` is the
                    // realm's own expression for a callback that never left the realm, so this is
                    // the whole of what has to be remembered about it.
                    let at = Instant::now();
                    let delay = Duration::from_millis(*delay_ms);
                    let task = Task::Js(source.clone());
                    let timer = if *every {
                        self.timers.interval(at, delay, task)
                    } else {
                        self.timers.timeout(at, delay, task)
                    };
                    self.js_timers.insert(*id, timer);
                }
                Effect::Cancel(id) => {
                    // The page's numbers and the clock's are separate counters, and this is the
                    // only place they meet. A number the page never armed is a number to forget.
                    if let Some(timer) = self.js_timers.remove(id) {
                        self.timers.cancel(timer);
                    }
                }
                Effect::Create {
                    temp,
                    tag,
                    words,
                    comment,
                    text,
                } => {
                    // An element the page has made is going somewhere, so the document is told what
                    // it is. Built detached and linked by the effect that follows, because where a
                    // node goes is the next decision's and folding the two together would be one
                    // effect answering two questions.
                    let node = if *comment {
                        self.page.doc.create_comment(text.clone())
                    } else if *words {
                        self.page.doc.create_text(text.clone())
                    } else {
                        let atom = self.page.doc.intern(tag);
                        let made = self.page.doc.create_element(atom);
                        // Words written before the element went anywhere go in with it rather than
                        // arriving as a second effect: a page that writes `el.textContent` and then
                        // appends `el` has written one element holding those words.
                        if !text.is_empty() {
                            let run = self.page.doc.create_text(text.clone());
                            self.page.doc.append(made, run);
                        }
                        made
                    };
                    self.js_made.insert(*temp, node);
                    self.js_adopted.push((*temp, node.0));
                }
                Effect::ScriptSeen(node) => {
                    if let Some(node) = self.js_node(*node) {
                        self.js_seen_scripts.insert(node);
                    }
                }
                Effect::Put {
                    parent,
                    child,
                    before,
                } => {
                    if let (Some(p), Some(c)) = (self.js_node(*parent), self.js_node(*child)) {
                        let anchor = before.and_then(|b| self.js_node(b));
                        if anchor.is_some() {
                            self.page.doc.insert_before(p, c, anchor);
                        } else {
                            self.page.doc.append(p, c);
                        }
                        changed = true;
                    }
                }
                Effect::Take { parent: _, child } => {
                    if let Some(c) = self.js_node(*child) {
                        // The parent is named but not needed: unlinking a node is a fact about the
                        // node, and asking who it stood under is a question the tree already answers.
                        self.page.doc.detach(c);
                        changed = true;
                    }
                }
                Effect::Html { node, html } => {
                    if let Some(at) = self.js_node(*node) {
                        self.replace_html(at, html);
                        changed = true;
                    }
                }
                Effect::Text { node, text } => {
                    if let Some(at) = self.js_node(*node) {
                        let character_data = self.page.doc.node(at).is_some_and(|node| {
                            matches!(node.kind, NodeKind::Text | NodeKind::Comment)
                        });
                        if character_data {
                            self.page.doc.set_data(at, text.clone());
                        } else {
                            // Every child goes and one run of words takes their place, which is what
                            // `textContent` means and what makes writing the empty string a way to empty
                            // an element rather than a way to give it an invisible child.
                            for child in self.page.doc.children(at) {
                                self.page.doc.detach(child);
                            }
                            if !text.is_empty() {
                                let run = self.page.doc.create_text(text.clone());
                                self.page.doc.append(at, run);
                            }
                        }
                        changed = true;
                    }
                }
                Effect::SetAttr { node, name, value } => {
                    if let Some(at) = self.js_node(*node) {
                        let atom = self.page.doc.intern(name);
                        self.page.doc.set_attr(at, atom, value.clone());
                        changed = true;
                        if matches!(name.as_str(), "src" | "href" | "xlink:href")
                            && self.queue_image_for_node(at)
                        {
                            self.page.sub_expected += 1;
                            if self.page.state == LoadState::Complete {
                                self.page.state = LoadState::Loading;
                            }
                            self.emit(NavEvent::Progress(self.progress()));
                        }
                    }
                }
                Effect::RemoveAttr { node, name } => {
                    if let Some(at) = self.js_node(*node) {
                        let atom = self.page.doc.intern(name);
                        self.page.doc.remove_attr(at, atom);
                        changed = true;
                    }
                }
                Effect::PreventDefault => {
                    // The page will do what this event was heading for instead of the engine doing it.
                    // Only a dispatch can produce one — there is no default action to refuse at any
                    // other moment — and only the dispatch that is still in progress reads it.
                    self.js_prevented = true;
                }
            }
            self.page.doc.set_mutation_tag(None);
        }
        if changed {
            // The document moved, and everything that reads it rather than paints it is now a moment
            // behind: the links, the forms, the order `Tab` walks and the boxes a reader settles.
            // One walk puts them right, and it is one walk for the whole batch rather than one per
            // effect — a page building a list of a hundred rows changes the document a hundred times
            // and means it once. New script elements are queued by that walk; pumping happens only
            // after the whole effect batch, so their execution cannot overtake later effects.
            self.js_reextract();
        }
        if changed || pump_scripts {
            self.pump_scripts();
        }
    }

    /// Deliver records after the engine has applied them. Callback effects go through the ordinary
    /// effect path; if they change the document again, the loop takes that next batch rather than
    /// recursively entering the realm while its previous answer is still being applied.
    fn flush_mutations(&mut self) {
        if !self.js_open || self.js_flushing {
            return;
        }
        self.js_flushing = true;
        while self.page.doc.has_mutations() || !self.js_adopted.is_empty() {
            // With no observer, and no local journal entry awaiting acknowledgement, there is
            // nobody to receive this batch. Ask without building a snapshot; a failed query keeps
            // the conservative delivery path below. Pending adoptions are different: the realm
            // must still see them so listeners on a newly made node follow its real node id.
            if self.js_adopted.is_empty() && !self.js.has_mutation_observers() {
                self.page.doc.take_mutations();
                continue;
            }
            // Build this before taking the log: `js_page` includes the all-node snapshot, which is
            // what makes removed nodes wrappable in the realm.
            let page = Arc::new(self.js_page());
            let recorded = self.page.doc.take_mutations();
            let mutations = self.js_mutations(recorded);
            let started = Instant::now();
            let outcome = self.js.mutate_shared(&mutations, &page);
            self.page.script_ms += elapsed_ms(started);
            self.apply_effects(&outcome);
        }
        self.js_flushing = false;
    }

    fn js_mutations(&self, recorded: Vec<DocumentMutation>) -> Vec<JsMutation> {
        recorded
            .into_iter()
            .map(|mutation| {
                let attribute_name = mutation
                    .attribute_name
                    .map(|name| self.page.doc.atom(name).to_string());
                JsMutation {
                    kind: match mutation.kind {
                        DocumentMutationKind::ChildList => JsMutationKind::ChildList,
                        DocumentMutationKind::Attributes => JsMutationKind::Attributes,
                        DocumentMutationKind::CharacterData => JsMutationKind::CharacterData,
                    },
                    target: mutation.target.0,
                    added_nodes: mutation
                        .added_nodes
                        .into_iter()
                        .map(|node| node.0)
                        .collect(),
                    removed_nodes: mutation
                        .removed_nodes
                        .into_iter()
                        .map(|node| node.0)
                        .collect(),
                    previous_sibling: (mutation.previous_sibling != NULL)
                        .then_some(mutation.previous_sibling.0),
                    next_sibling: (mutation.next_sibling != NULL)
                        .then_some(mutation.next_sibling.0),
                    ancestors: mutation.ancestors.into_iter().map(|node| node.0).collect(),
                    tag: mutation.tag,
                    attribute_name,
                    old_value: mutation.old_value,
                }
            })
            .collect()
    }

    /// A node the realm named, as the document knows it.
    ///
    /// A number the realm invented is answered from what has been built; anything else is already a
    /// node id. `None` is a number that names nothing — an element the realm described and the
    /// document never got round to building, or one that was never a node at all — and every caller
    /// here treats it as the page asking for something impossible rather than as a fault of the
    /// engine's: a page writing to an element it made and threw away has made a mistake, and is owed
    /// the change not happening rather than a tab that stops.
    fn js_node(&self, node: u32) -> Option<NodeId> {
        if let Some(made) = self.js_made.get(&node) {
            return Some(*made);
        }
        if node == NO_NODE {
            return None;
        }
        Some(NodeId(node)).filter(|id| self.page.doc.node(*id).is_some())
    }

    /// Replace an element's children with a parsed HTML fragment.
    fn replace_html(&mut self, at: NodeId, html: &str) {
        for child in self.page.doc.children(at) {
            self.page.doc.detach(child);
        }
        let parsed = frits_html::parse(html);
        let Some(body) = parsed.body() else {
            return;
        };
        let source = &parsed.doc;
        for child in source.children(body) {
            self.clone_html_node(source, child, at);
        }
    }

    /// Copy one parsed fragment node into the live document arena. Node ids and
    /// interned atoms belong to their document, so they cannot be moved directly.
    fn clone_html_node(&mut self, source: &frits_core::dom::Document, id: NodeId, parent: NodeId) {
        let Some(node) = source.node(id) else {
            return;
        };
        match node.kind {
            NodeKind::Element => {
                let tag = self.page.doc.intern(source.atom(node.tag));
                let copy = self.page.doc.create_element(tag);
                if self.page.doc.atom(tag) == "script" {
                    // Fragment parsing marks script elements as already started. They must not be
                    // queued again when the fragment is inserted into the live document.
                    self.js_seen_scripts.insert(copy);
                }
                let attrs: Vec<(String, String)> = node
                    .attrs
                    .iter()
                    .map(|(name, value)| (source.atom(*name).to_string(), value.clone()))
                    .collect();
                for (name, value) in attrs {
                    let name = self.page.doc.intern(&name);
                    self.page.doc.set_attr(copy, name, value);
                }
                self.page.doc.append(parent, copy);
                for child in source.children(id) {
                    self.clone_html_node(source, child, copy);
                }
            }
            NodeKind::Text | NodeKind::Comment => {
                let copy = self.page.doc.create_data(node.kind, node.data.clone());
                self.page.doc.append(parent, copy);
            }
            _ => {}
        }
    }

    /// What the document looks like to everything that reads it rather than paints it.
    ///
    /// Redone after a page changes the tree, because the walk that produced it ran once when the
    /// document arrived and a page that has since added a link, a field or a checkbox has moved on
    /// from what that walk found. The scripts are the one thing kept rather than redone: they were
    /// queued when the document arrived, and running them again would be a page doing its own
    /// initialisation twice, which no page means by changing a paragraph.
    fn js_reextract(&mut self) {
        let (extracted, scripts, hints) = extract_with_scripts(&self.page.doc);
        // Remember the last walk before replacing its extraction. Only a newly inserted image or
        // an image whose source changed is new work. An unchanged image may have been evicted from
        // the decoded-pixel budget; an unrelated DOM write must not turn that cache miss into a
        // fresh load and refetch every old picture.
        let previous_images: FxHashMap<NodeId, String> = self
            .page
            .extracted
            .image_nodes
            .iter()
            .map(|(node, src)| (*node, src.clone()))
            .collect();
        self.page.extracted = extracted;
        self.queue_changed_hints(&hints);
        let fresh: Vec<NodeId> = self
            .page
            .extracted
            .image_nodes
            .iter()
            .filter(|(node, src)| previous_images.get(node) != Some(src))
            .map(|(node, _)| *node)
            .collect();
        // The ordinary document plan uses the same helper, so parser and script insertion cannot
        // diverge. Explicit `src` writes may already have queued this node; the resource's pending
        // state makes that second look a no-op rather than a duplicate request.
        let mut asked = 0;
        for node in fresh {
            if self.queue_image_for_node(node) {
                asked += 1;
            }
        }
        if asked > 0 {
            self.page.sub_expected += asked;
            if self.page.state == LoadState::Complete {
                self.page.state = LoadState::Loading;
            }
            self.emit(NavEvent::Progress(self.progress()));
        }
        // The walk sees every script in the document, including the parser's original ones. Only
        // an identity not already handed to the queue is new; moving or editing an existing element
        // must not initialize the page a second time.
        let mut fresh = Vec::new();
        for located in scripts {
            if self.js_seen_scripts.insert(located.node) {
                fresh.push(located);
            }
        }
        if !fresh.is_empty() {
            self.js_script_dirty = true;
            self.queue_extracted_scripts(fresh);
        }
        // Style, then boxes, then the list: a new element has no computed style and no box, and the
        // frame is drawn from the boxes. Attribute writes (notably `style`) are document changes too;
        // without invalidating the cache's document state, an unchanged stylesheet list would make
        // the next restyle a no-op and leave the old computed style in place.
        self.style.invalidate_document();
        self.need_style = true;
        self.need_layout = true;
        self.need_list = true;
        self.js_geometry_dirty = true;
    }
}

/// Whole seconds since the epoch, which is the unit the cookie jar counts expiry in. `frits_net`
/// brings its own clock when it is the one answering a `Set-Cookie` header; here the engine reads
/// the jar's contents by hand and so has to bring one to the comparison.
fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

// ---------------------------------------------------------------------------
// geometry, focus, scroll
// ---------------------------------------------------------------------------

impl Engine {
    /// The page as the pipeline holds it, for the things that have to read a document rather
    /// than paint one: [`frits_engine::extract`], an inspector, a test that wants more than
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
        self.page
            .doc
            .descendants(NodeId::ROOT)
            .into_iter()
            .find(|node| {
                self.page
                    .doc
                    .attr(*node, key)
                    .is_some_and(|value| value == id)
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
    ///
    /// The page is told afterwards, in the DOM's two names for the one movement: `blur` to the element that
    /// gave the keyboard up and `focus` to the one that has it now. Afterwards rather than beforehand,
    /// because the move is not the thing being asked about — every caller here is a press or a key the page
    /// was put to a moment ago and either refused or let through, and asking a second time about the move
    /// the first answer decided would be asking the page to approve something the engine can no longer
    /// undo. What a page is owed is the news, which is what a field's validation and a tooltip's dismissal
    /// are written against.
    fn focus_node(&mut self, node: Option<NodeId>) {
        if node == self.focus {
            return;
        }
        let out = self.focus;
        self.focus = node;
        if self.style.set_focus(node) {
            self.need_style = true;
        }
        if let Some(node) = node {
            self.scroll_into_view(node);
        }
        // Lost before gained, the order the DOM has them in, and each names the other as the element on
        // the far side of the move. `NO_NODE` on either side is the honest answer for a keyboard that came
        // from or went to nowhere: an element dismissed with `Escape` leaves the ring on nobody, and the
        // `<body>` is not invented as its successor — an element with no ring, no `:focus` style and no
        // keys of its own is not a thing this engine could point at and call the focused one.
        let gone = out.map_or(NO_NODE, |node| node.0);
        let arrived = node.map_or(NO_NODE, |node| node.0);
        // The caret goes with the element that had the keyboard rather than being carried across: a
        // reader who comes back to a field starts at the end of what it holds now, which may not be what
        // it held when they left it — a script may have written it, or the page may have navigated and
        // given the same number to a different element. A choice goes with it for the same reason, and
        // because words highlighted in one field and typed into another would be written into the wrong
        // ones.
        self.caret = None;
        self.anchor = None;
        // A drag that was in progress belongs to the keyboard that has just changed hands: the pointer
        // may still be moving, but what it is moving over is another element now.
        self.dragging = None;
        if let Some(out) = out {
            self.dispatch_event(JsEvent::Blur {
                target: out.0,
                related: arrived,
            });
        }
        if let Some(node) = node {
            self.dispatch_event(JsEvent::Focus {
                target: node.0,
                related: gone,
            });
        }
    }

    /// Scroll by the least that brings `node`'s box whole into the viewport.
    ///
    /// Downward is the case that matters — `Tab` reaching a control below the fold — and the
    /// scroll stops the moment the box fits. Sideways follows only when the box actually
    /// overflows, since a horizontal jump costs the reader their place for little gain.
    fn scroll_into_view(&mut self, node: NodeId) {
        let Some(rect) = self.box_for(node).map(|b| b.rect) else {
            return;
        };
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

    /// Align a script-requested element in the document scroller. The effect carries the normalized
    /// CSS `start`/`center`/`end`/`nearest` keywords; unknown values take the nearest behavior rather
    /// than inventing an offset.
    fn scroll_into_view_with(&mut self, node: NodeId, block: &str, inline: &str) {
        let Some(rect) = self.box_for(node).map(|b| b.rect) else {
            return;
        };
        let align = |current: f32, start: f32, size: f32, viewport: f32, mode: &str| match mode {
            "start" => start,
            "center" => start + size / 2.0 - viewport / 2.0,
            "end" => start + size - viewport,
            _ if start < current => start,
            _ if start + size > current + viewport => start + size - viewport,
            _ => current,
        };
        let x = align(self.page.scroll.x, rect.x, rect.w, self.viewport.w, inline);
        let y = align(self.page.scroll.y, rect.y, rect.h, self.viewport.h, block);
        self.scroll(x, y);
    }

    /// Move the document to the layer offset `(x, y)`, clamped, and say so if it moved.
    ///
    /// This is the one interaction that runs no pass at all. The boxes and the display list
    /// describe a layer taller than the window; scrolling changes only where the raster pins
    /// it, which is why a flick across a long page costs a repaint and not a relayout.
    fn scroll(&mut self, x: f32, y: f32) -> bool {
        let (max_x, max_y) = self.scroll_max();
        let (x, y) = (
            clamp_axis(x).clamp(0.0, max_x),
            clamp_axis(y).clamp(0.0, max_y),
        );
        if (x - self.page.scroll.x).abs() < 0.5 && (y - self.page.scroll.y).abs() < 0.5 {
            // Already there. A wheel at the top of a page has nowhere to go, and a shell that
            // is told so keeps its gesture instead of spending a frame on nothing.
            return false;
        }
        self.page.scroll = Pt::new(x, y);
        self.js_geometry_dirty = true;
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

/// What a form did when the reader asked it to send, which is three answers rather than two because a
/// page taking the submission is neither the reader going somewhere nor the request having come to
/// nothing: it is the page having taken the whole of what the reader asked for, which claims the key or
/// the click just as surely as the navigation does.
enum Sent {
    /// The reader is on their way here.
    Going(Url),
    /// The page refused, meaning it is doing something of its own with the words.
    Taken,
    /// Nothing to send — a `post` body this engine cannot carry, or an `action` that is no address at
    /// all. The reader stays where they were, and the press that asked becomes only the plain click or
    /// key it was before a form was asked about.
    Nothing,
}

impl Engine {
    /// Move the pointer.
    ///
    /// Four things can follow, and the three that belong to *looking* are checked cheapest first: the
    /// address the status bar shows, the element `:hover` applies to, and — only if a hover rule actually
    /// changed a computed style — the boxes. A page whose links do not change colour under the cursor costs
    /// one string comparison and no cascade at all. The fourth belongs to the pointer only while a press is
    /// still open, and is [`Engine::dragged`].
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
        // Asked before the answer is weighed rather than inside it: a drag is a drag whether or not the
        // pointer also crossed something worth restyling on the way, and `||` would rather not ask.
        let choosing = self.dragged(x, y);
        if restyled || choosing || self.hover_link.is_some() {
            InputOutcome::Consumed
        } else {
            // A page with no hover rules and nothing under the cursor: the shell may still
            // want the motion for a gesture of its own.
            InputOutcome::Ignored
        }
    }

    /// Motion with the button still held: a reader dragging a choice out rather than moving a pointer
    /// about the page. The place the press left the caret at is held and this place is where the choice
    /// now reaches, so the whole of a sentence is one press and one pull of the pointer.
    ///
    /// Asked of the field the press put the reader's place in, which is not necessarily the field the
    /// pointer is over — a reader who means to choose half of a note and pulls the pointer off the edge of
    /// the window is answered at the edge the pointer went out of, the words on that side being chosen,
    /// rather than the choice letting go of them. `false` for a move that is not a drag, which is nearly
    /// every move there is: the field a press leaves behind is `None` almost all the time, and asking
    /// costs nothing.
    fn dragged(&mut self, x: f32, y: f32) -> bool {
        match self.dragging {
            Some(field) => self.place_caret(field, x, y, true),
            None => false,
        }
    }

    /// Press.
    ///
    /// The page hears the press before the engine does anything a press ordinarily does, and `:active` and
    /// the keyboard are what follow it. The navigation, if there is one, waits for the release, so dragging
    /// off a link and letting go means what the reader meant.
    ///
    /// `clicks` is how many presses in nearly the same spot this one is, which the shell counts: one puts
    /// the reader's place among the words under the pointer, and two take the whole word they stand in.
    fn pointer_down(&mut self, x: f32, y: f32, primary: bool, clicks: u8) -> InputOutcome {
        let Some(hit) = self.hit(x, y) else {
            self.pressed = None;
            // A press on the canvas behind the page takes the focus away from whatever had
            // it — the behaviour expected of the one gesture that means "nothing here". There is no
            // element under the pointer to report the press at, so the document is the one told.
            let refused = self.dispatch_event(JsEvent::MouseDown {
                target: NO_NODE,
                x: x as f64,
                y: y as f64,
                button: 0,
            });
            if !refused {
                self.focus_node(None);
            }
            if self.style.set_active(None) {
                self.need_style = true;
            }
            return if refused {
                // A page that refused the press took the gesture, which is as much an answer as a
                // control taking a click; one that said nothing has left the shell free to use it.
                InputOutcome::Consumed
            } else {
                InputOutcome::Ignored
            };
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
        // The page is asked before the keyboard changes hands, because changing hands is the ordinary
        // thing a press does and a page that has taken the press — running a drag of its own, managing
        // the keyboard of its own widget — does not want the engine moving it mid-gesture. What the page
        // cannot take back is the press itself: the element still wears `:active`, and a release here is
        // still a click, a link waiting on the release rather than on this. A handler that navigates
        // takes the press with the document it left, `pressed` being one of the things a new page clears.
        let refused = self.dispatch_event(JsEvent::MouseDown {
            target: hit.node.0,
            x: hit.x as f64,
            y: hit.y as f64,
            button: 0,
        });
        // The control a press lands on is the one the keyboard belongs to from now on —
        // provided the page could have reached it with `Tab`, which is what stops a click on
        // a `<div>` being a focus change, and provided the page did not take the press.
        if !refused {
            let order = self.page.extracted.focusable.clone();
            let target = hit.nearest(&order);
            self.focus_node(target);
            // The words a press lands inside are the words the reader means. A click in a field puts
            // the caret under the pointer rather than at the end of what the field holds, which is
            // what a person fixing a typo in the middle of a word is asking for — and it is one
            // gesture for both jobs, since the press has just handed the field the keyboard.
            //
            // After the focus, because moving the keyboard is what clears the caret: placing it first
            // would place it against the state the focus has just thrown away. A page that took the
            // press keeps its own caret where it had it, the same way it keeps the keyboard where it
            // had that.
            if let Some(node) = self.focus {
                let placed = if clicks >= 2 {
                    self.choose_word(node, hit.x, hit.y)
                } else {
                    self.place_caret(node, hit.x, hit.y, false)
                };
                // And the motion after this press belongs to the engine to read as a choice — of the
                // field whose words it just placed the caret among. A press that landed on something with
                // no words to choose, or a press the page took, leaves nothing behind.
                self.dragging = placed.then_some(node);
            }
        }
        InputOutcome::Consumed
    }

    /// Release: the page hears it wherever it happened, and a click is a press and a release on one and
    /// the same element.
    fn pointer_up(&mut self, x: f32, y: f32) -> InputOutcome {
        let pressed = self.pressed.take();
        // Whatever the pointer was choosing is chosen now: the button is off, and the next move is a
        // pointer moving about the page rather than a reader choosing as they go.
        self.dragging = None;
        if self.style.set_active(None) {
            self.need_style = true;
        }
        let Some(hit) = self.hit(x, y) else {
            return InputOutcome::Ignored;
        };
        // The release is told wherever the pointer was when the reader let go, whether or not the press
        // began in the same place, and before the click that may follow it. What the page can refuse here
        // is nothing: a release carries no action of the engine's — the navigating belongs to the click —
        // so a handler that refuses one is watching the pointer rather than stopping anything, and gets
        // the click it refused nothing.
        self.dispatch_event(JsEvent::MouseUp {
            target: hit.node.0,
            x: hit.x as f64,
            y: hit.y as f64,
            button: 0,
        });
        let Some(node) = pressed else {
            return InputOutcome::Ignored;
        };
        if hit.node != node {
            // Released somewhere else: the press is withdrawn and nothing follows it.
            return InputOutcome::Consumed;
        }
        // The page hears the click before the engine acts on it, and what it says back can be that the
        // navigating is its own business. Everything the handler asks for — a cookie, a title, another
        // page — has already been applied by the time this returns, so a page that navigates from a
        // click handler is answered in the order it wrote things, exactly as a script is.
        let refused = self.dispatch_event(JsEvent::Click {
            target: node.0,
            x: hit.x as f64,
            y: hit.y as f64,
            button: 0,
        });
        if refused {
            // The reader asked for the page's own answer and the page gave one: the link stays where it
            // is, and a `target="_blank"` goes unopened. The click is still the engine's to have taken.
            return InputOutcome::Consumed;
        }
        // A press of a box the reader settles is the settling of it: a checkbox takes its tick or loses it,
        // and a radio takes it off every other button written with its name. This is the control's own
        // happening rather than the form's, so a box loose on a page ticks just the same and only the
        // sending is missing — and so a box inside a form is settled by this press and sent by a later one.
        if let Some(box_) = form::settler_in(&self.page.doc, &hit.chain) {
            self.settle_box(box_);
            return InputOutcome::Consumed;
        }
        // A press of one of a `<select>`'s options is the choosing of it: the option takes the mark off
        // the others written with it, and the select takes the keyboard along so the arrows reach it from
        // wherever the reader's pointer left them. The press landed on an option rather than on the
        // select, which is why the select is asked for rather than the node.
        if let Some(option) = form::option_in(&self.page.doc, &hit.chain) {
            self.choose_option(option);
            return InputOutcome::Consumed;
        }
        // A press of the control that sends a form is that: the words the reader wrote go to the address
        // the form names. The chain is asked rather than the node, frontmost first, because a reader
        // presses a button and not the letter inside it — and a submit control standing outside every
        // form is a page's own button, which this engine has nothing to do with.
        if let Some(button) = form::submitter_in(&self.page.doc, &hit.chain) {
            if let Some(form) = form::form_of(&self.page.doc, button) {
                match self.submit_form(form, Some(button)) {
                    Sent::Going(url) => return InputOutcome::Navigate(url.serialize()),
                    // The page took the submission — its own validation, or a request of its own — which
                    // is as complete an answer to the reader's press as the navigation would have been.
                    Sent::Taken => return InputOutcome::Consumed,
                    // Nothing to send, so the press is still only a click on whatever the button is.
                    Sent::Nothing => {}
                }
            }
        }
        let Some(href) = hit.href(&self.page.doc) else {
            return InputOutcome::Consumed;
        };
        let Some(url) = self.resolve(href) else {
            return InputOutcome::Consumed;
        };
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
        let Some(target) = self.page.doc.lookup("target") else {
            return true;
        };
        let name = hit
            .chain
            .iter()
            .find_map(|id| self.page.doc.attr(*id, target))
            .unwrap_or("_self");
        matches!(name.trim(), "" | "_self")
    }

    /// A key press.
    ///
    /// The page hears it before the engine gives its own answer, and a page that refuses the key gets
    /// whatever the engine would have done left undone: the ring where it was, and the field's words as
    /// they were. What a key does next is small but real: `Tab` moves the ring, `Escape` hands the
    /// keyboard back, and a key that produced a character writes it into the field that has the keyboard
    /// — or, if the keyboard is nowhere one writes into, nothing at all happens and the key goes back to
    /// the window. The release that follows is the page's to hear as well, and is told by
    /// [`Self::key_up`].
    fn key(
        &mut self,
        key: &str,
        chars: Option<&str>,
        code: &str,
        mods: &Modifiers,
    ) -> InputOutcome {
        if mods.ctrl || mods.meta {
            // The shell owns accelerators — reload, back, every address-bar gesture arrives as
            // a command rather than a key — so passing them through is what keeps them. The page is
            // not told either: a shortcut the shell is about to act on is not the page's key to keep.
            return InputOutcome::Ignored;
        }
        // The keyboard belongs to the focused element, or to the document when nothing has it — which
        // is what [`NO_NODE`] says to the realm.
        let target = self.focus.map_or(NO_NODE, |node| node.0);
        let refused = self.dispatch_event(JsEvent::KeyDown {
            target,
            key: key.to_string(),
            code: code.to_string(),
            mods: *mods,
        });
        match key {
            "Tab" => {
                if refused {
                    // The page took the key for its own focus management. Moving the ring anyway would
                    // be the engine disagreeing with the page in front of the reader.
                    return InputOutcome::Consumed;
                }
                let order = self.page.extracted.focusable.clone();
                let dir = if mods.shift {
                    FocusDirection::Backward
                } else {
                    FocusDirection::Forward
                };
                self.focus_node(move_focus(&order, self.focus, dir));
                // The page hears the movement from inside `focus_node`, once the ring has actually moved;
                // the ring itself is drawn from the focused element's own `:focus` style, which is why the
                // change cost a restyle just now.
                InputOutcome::Consumed
            }
            "Escape" => {
                // There is no dialog to dismiss and no page to un-load, but a control can be
                // handed back the keyboard, which is what Escape means here — unless the page has
                // taken the key, which is what a page that closes its own menu with Escape does.
                if !refused {
                    self.focus_node(None);
                }
                InputOutcome::Consumed
            }
            _ => {
                // A box the reader settles has one key rather than a field's worth of them: `Space` settles
                // it, which is the same answer a press gets, and nothing else is a box's key — a checkbox
                // has no caret to move and no words to take. The space belongs to the box whether or not
                // anything moves (a radio already settled has nowhere further to go, and a window that
                // answers with a scroll has eaten a keystroke the reader aimed at the box), and a page that
                // took the key leaves the box where it stands.
                let box_ = self
                    .focus
                    .filter(|node| form::settles(&self.page.doc, *node));
                if let Some(node) = box_ {
                    if key != " " {
                        return InputOutcome::Ignored;
                    }
                    if !refused {
                        self.settle_box(node);
                    }
                    return InputOutcome::Consumed;
                }
                // A `<select>` with the keyboard answers the arrows and `Home`/`End` by moving the option it
                // stands at, which is the whole of what a select does with a key: it has no caret to move
                // and no words to take. The keys it owns are taken off the window whether or not the choice
                // moved — a reader at the end of a list who presses on again has aimed the key at the
                // select, and a window that answered by scrolling would have moved the page out from under
                // the list they were reading.
                let picker = self
                    .focus
                    .filter(|node| form::is_select(&self.page.doc, *node));
                if let Some(node) = picker {
                    let hop = match key {
                        "ArrowDown" | "ArrowRight" => Some(form::Hop::Onward),
                        "ArrowUp" | "ArrowLeft" => Some(form::Hop::Backward),
                        "Home" => Some(form::Hop::First),
                        "End" => Some(form::Hop::Last),
                        _ => None,
                    };
                    let Some(hop) = hop else {
                        // Nothing else is a select's key, and the page is no worse off for the try: the
                        // select holds no words for a character to enter themselves into.
                        return InputOutcome::Ignored;
                    };
                    if !refused {
                        self.move_choice(node, hop);
                    }
                    return InputOutcome::Consumed;
                }
                // Text, and the caret that moves through it — unless the page took the key, which is
                // what a page running a widget of its own does, and then the character stays out of the
                // field. Where the keyboard is nowhere one writes into the answer is still `Ignored`:
                // the key reached the engine and the engine had no use for it, and `Consumed` would tell
                // the shell a field had taken a key that no field was listening for.
                let written = !refused && self.edit_field(key, chars, mods.shift);
                if written || refused {
                    InputOutcome::Consumed
                } else {
                    InputOutcome::Ignored
                }
            }
        }
    }

    /// A key let go.
    ///
    /// The release is told after the press it belongs to, and the press is what decided anything: a release
    /// carries no action of the engine's — there is no caret to move and nothing to submit, and the ring
    /// moved when the key went down, not when it comes up. So a page that refuses one is not holding off
    /// part of the page's own behaviour; it is saying the gesture ended somewhere it had use for, and the
    /// one thing the engine can keep from the window on that word is the release itself.
    fn key_up(&mut self, key: &str, code: &str, mods: &Modifiers) -> InputOutcome {
        if mods.ctrl || mods.meta {
            // The shell's accelerators again. The page was never told the key went down, and a release
            // announced for a press that never was would leave a page counting presses against releases
            // with one it cannot account for — worse than not being told at all.
            return InputOutcome::Ignored;
        }
        // The keyboard has not changed hands between the press and this release unless a listener or a
        // scroll did it, so the release is told to whoever holds it now rather than to whoever had the key.
        let target = self.focus.map_or(NO_NODE, |node| node.0);
        let refused = self.dispatch_event(JsEvent::KeyUp {
            target,
            key: key.to_string(),
            code: code.to_string(),
            mods: *mods,
        });
        // Nothing moved and nothing was restyled, so the answer the shell gets is only about the release
        // being taken: `Ignored` leaves it to the window, which is what a release of a key the page said
        // nothing about always did.
        if refused {
            InputOutcome::Consumed
        } else {
            InputOutcome::Ignored
        }
    }

    /// What a key does to the field holding the keyboard: the characters a reader writes, and the
    /// caret they move while writing them. `false` when the key is not the engine's to use — the
    /// keyboard is nowhere one writes into, or the key is one a field has no answer for — which is what
    /// leaves it to the window, as it always did.
    ///
    /// `extend` is shift being held: the caret keys then take the far end of any choice with them, which
    /// is how a reader chooses words without a pointer, and a plain key does the opposite — a letter
    /// written over a choice replaces it, and an arrow that goes somewhere on its own ends it.
    ///
    /// A key reaches here only after the page was asked about it, so `preventDefault()` is what keeps a
    /// character out of the field: the page took the key, and the engine has no text to write.
    ///
    /// The edit is written into the document and only then told to the page, because `input` says "look
    /// at what the field holds now", and a page that looked would otherwise find what it wrote last time.
    fn edit_field(&mut self, key: &str, chars: Option<&str>, extend: bool) -> bool {
        let Some(node) = self.focus else { return false };
        let Some(field) = frits_layout::control_of(&self.page.doc, node) else {
            return false;
        };
        let mut text: Vec<char> = field.value.chars().collect();
        // A reader entering a field from the keyboard is nearly always adding to what it holds, so the
        // caret starts at the end rather than in front of the word they meant to finish. Counted in
        // characters, which is what the field's shown text is counted in too — one bullet for one
        // character — so the caret that is drawn and the one the edit moves cannot disagree.
        let end = text.len();
        let at = self.caret.unwrap_or(end).min(end);
        // And whatever the reader chose, if they chose anything: the caret is one end of a choice and the
        // anchor the other, and which of them came first is only asked now, when something has to be
        // taken out or painted. Counted in the characters the field *shows*, which for a password is one
        // mark apiece for the letters behind them — the same length as the words the choice picks out.
        let (from, to) = self.chosen(end).unwrap_or((at, at));

        // The caret keys first: they move the reader's place and change nothing, and a `readonly` field
        // lets them through as gladly as an editable one — looking is not writing.
        let moved = match key {
            "ArrowLeft" => Some(at.saturating_sub(1)),
            "ArrowRight" => Some((at + 1).min(end)),
            // Up and down between lines, keeping how far along the line the caret was — the column a
            // reader aiming at the line above is aiming at, and the one a two-line note would lose if
            // the arrows only ever went to line starts. A field with one line has one line, so the
            // arrow runs off the end of it, which is where Home and End would put a reader anyway.
            "ArrowUp" => Some(if field.multiline {
                up_a_line(&text, at)
            } else {
                0
            }),
            "ArrowDown" => Some(if field.multiline {
                down_a_line(&text, at)
            } else {
                end
            }),
            "Home" => Some(if field.multiline {
                line_start(&text, at)
            } else {
                0
            }),
            "End" => Some(if field.multiline {
                line_end(&text, at)
            } else {
                end
            }),
            _ => None,
        };
        if let Some(next) = moved {
            // Shift keeps the end the reader started from, so a key held down walks the choice further
            // and further rather than choosing the same letter twice; let go, and the next arrow is the
            // reader saying where they are, which ends the choice.
            if extend {
                self.extend_to(next, at);
            } else {
                self.collapse_to(next);
            }
            // The boxes are still right; only where the caret stands is not.
            self.need_list = true;
            return true;
        }

        // `Enter` in a field with one line is no character to write: it is the reader asking that what
        // they wrote go somewhere. A note takes the newline instead and asks nothing of the form around
        // it, a newline being exactly what a reader means at the end of a line of a note — and a note has
        // more lines to write before they are done. A field standing outside every form, and a form whose
        // two boxes have left the page not saying which one is meant, leave the key as unanswered as it
        // has always been.
        if key == "Enter" && !field.multiline {
            let Some(form) = form::form_of(&self.page.doc, node) else {
                return false;
            };
            if !form::enters(&self.page.doc, form) {
                return false;
            }
            let button = form::default_button(&self.page.doc, form);
            return !matches!(self.submit_form(form, button), Sent::Nothing);
        }

        // Everything else is asked of the words, and asked in one shape: what to take out, what to put
        // in, and where the caret ends up afterwards. A choice is taken out whole, whichever of the two
        // deletion keys asked for it — the difference between them is only what a lone caret does — and
        // what is written goes where the choice began, over the top of it.
        let edit = match key {
            "Backspace" | "Delete" if from < to => Some((from, to, Vec::new(), from)),
            "Backspace" if at > 0 => Some((at - 1, at, Vec::new(), at - 1)),
            "Delete" if at < end => Some((at, at + 1, Vec::new(), at)),
            "Enter" if field.multiline => Some((from, to, vec!['\n'], from + 1)),
            _ => typed_char(key, chars).map(|c| (from, to, vec![c], from + 1)),
        };
        let Some((from, to, insert, after)) = edit else {
            return false;
        };
        if field.fixed {
            // `readonly` is the page saying the words are not the reader's to change. The key is still
            // the field's — the window has no use for a character a focused field swallowed — but the
            // words, and the caret that belongs to them, stay where they were.
            return true;
        }
        text.splice(from..to, insert);
        let words: String = text.into_iter().collect();
        self.set_field_words(node, &words);
        // Whatever was chosen has been written over, and the reader's place is now after what they wrote.
        self.collapse_to(after);
        // The field's words are what sizes it and what is painted, so everything downstream of the
        // document has to be done again.
        self.need_layout = true;
        self.need_list = true;
        self.dispatch_event(JsEvent::Input { target: node.0 });
        true
    }

    /// Write a field's words back where the document keeps them, so that the box the reader sees, what
    /// a script reads of the element, and the next keystroke's starting point are all the same words.
    ///
    /// An `<input>` is a void tag and keeps them in its `value`; a `<textarea>` keeps them as its own
    /// text, the way every element keeps text — which is where the page wrote them in the first place.
    /// The attribute name is interned when the page never used it, because a field typed into for the
    /// first time is often the first `value` anywhere on the page.
    fn set_field_words(&mut self, node: NodeId, words: &str) {
        let doc = &mut self.page.doc;
        match doc.tag_of(node).map(|a| doc.atom(a)) {
            Some("input") => {
                let name = match doc.lookup("value") {
                    Some(atom) => atom,
                    None => doc.intern("value"),
                };
                doc.set_attr(node, name, words.to_string());
            }
            Some("textarea") => {
                // All of it goes into one text node and any others go: two runs of text in a field would
                // be two runs of letters measured against a single caret.
                let mut kept = None;
                for kid in doc.children(node) {
                    if !doc.node(kid).is_some_and(|n| n.kind == NodeKind::Text) {
                        continue;
                    }
                    match kept {
                        None => kept = Some(kid),
                        Some(_) => doc.detach(kid),
                    }
                }
                match kept {
                    Some(text) => {
                        doc.set_data(text, words.to_string());
                    }
                    None => {
                        let text = doc.create_text(words.to_string());
                        doc.append(node, text);
                    }
                }
            }
            // Nothing else is written into, and nothing else arrives here.
            _ => {}
        }
    }

    /// Settle a box — tick it, or choose it over the others written with its name — and tell the page what
    /// moved. `false` is the box having already stood where the reader pressed it, which is the radio
    /// pressed again and nothing else.
    ///
    /// The document is written first, for the reason a typed character is: `input` and `change` both mean
    /// "look at what the box stands at now", and a box keeps its state in the document exactly as a field
    /// keeps its words. Keeping it there is also what puts the tick where the painter looks and `:checked`
    /// where the cascade answers from, so the mark on the page, the style a page wrote for a ticked box and
    /// the words a form sends are four readings of one answer rather than four answers to keep in step.
    ///
    /// The cascade is told the document moved because it has no other way of finding out: it compares
    /// sheets and pointer states, and neither mentions an attribute. That is a hover's cost spent on a
    /// click, which is roughly how often each happens.
    ///
    /// The box takes the keyboard along with its mark. Pressed on the box the keyboard is already there and
    /// this says nothing; pressed on the word beside it — a `<label>`, which settles the box it was written
    /// for — nothing brought the keyboard here, and a reader who ticks a box and reaches for the space bar
    /// expects the box to answer it.
    fn settle_box(&mut self, node: NodeId) -> bool {
        if !form::settle(&mut self.page.doc, node) {
            return false;
        }
        self.focus_node(Some(node));
        self.style.invalidate_document();
        self.need_style = true;
        self.need_list = true;
        self.dispatch_event(JsEvent::Input { target: node.0 });
        self.dispatch_event(JsEvent::Change { target: node.0 });
        true
    }

    /// Choose one option of a `<select>` over the others written with it, and tell the page what moved.
    /// `false` is the option having already stood where the reader pressed it — the first option of a page
    /// that marked nothing, or any option pressed twice.
    ///
    /// The document is written first, for the reason a typed character is: the page's `input` and `change`
    /// both mean "look at where the select stands now", and where it stands is an attribute on one of its
    /// options by the time either is said. The mark belongs to the option and the telling belongs to the
    /// select, which are not the same element: a page listens on the control it wrote, the way it listens
    /// on a field rather than on the letters lying inside it.
    ///
    /// The select takes the keyboard along with the choice, as a box does. Pressed on an option the press
    /// has generally brought the keyboard here already, an option being inside the select and the select
    /// being the thing `Tab` stops at; said again here, it is just as true of a choice made any other way.
    fn choose_option(&mut self, option: NodeId) -> bool {
        let Some(select) = form::select_of(&self.page.doc, option) else {
            return false;
        };
        self.focus_node(Some(select));
        if !form::choose(&mut self.page.doc, option) {
            return false;
        }
        self.style.invalidate_document();
        self.need_style = true;
        self.need_list = true;
        self.dispatch_event(JsEvent::Input { target: select.0 });
        self.dispatch_event(JsEvent::Change { target: select.0 });
        true
    }

    /// Move a `<select>`'s choice with the keyboard and tell the page what moved. `false` is the choice
    /// having already been against the wall, which the caller has taken off the window either way — the key
    /// belonged to the select the moment the select had the keyboard.
    fn move_choice(&mut self, select: NodeId, hop: form::Hop) -> bool {
        if !form::hop(&mut self.page.doc, select, hop) {
            return false;
        }
        self.style.invalidate_document();
        self.need_style = true;
        self.need_list = true;
        self.dispatch_event(JsEvent::Input { target: select.0 });
        self.dispatch_event(JsEvent::Change { target: select.0 });
        true
    }

    /// Send a form's words to the address it names, and go there.
    ///
    /// `submitter` is the control whose name and value go with the words: the one the reader pressed, or
    /// for `Enter` the form's own first submit button where it has one — which is how a page telling its
    /// three buttons apart by their names is told them though the reader only pressed a key.
    ///
    /// `Going` is where the reader went, which a press hands back to the shell the way a link's does;
    /// `Taken` is the page having refused, and so having taken the whole of what the reader asked for;
    /// `Nothing` is the engine having nothing to send, which leaves the key or the click as unclaimed as
    /// it was before the form was asked about.
    fn submit_form(&mut self, form: NodeId, submitter: Option<NodeId>) -> Sent {
        // A `post` form would have to send its words as a body, and that body would have to travel with
        // the load, the history entry and the cache — all three built on an address being enough to ask
        // for the same document again. Declining is the honest half of this: a page that arrives with
        // none of its words and no reason given is worse than one that stays where it was.
        if form::posts(&self.page.doc, form) {
            return Sent::Nothing;
        }
        // The page is asked before the address changes, which makes this the one telling whose answer the
        // engine waits on: refusing a submission is a page saying the words are its own to do something
        // with — validate them, fetch with them, put them somewhere of its own — and the navigation is
        // the whole of what the reader asked for, so taking it is a complete answer rather than half one.
        if self.dispatch_event(JsEvent::Submit { target: form.0 }) {
            return Sent::Taken;
        }
        let entries = form::entries(&self.page.doc, form, submitter);
        // An `action` is an address the way a link's is: the base is what makes a relative one into a
        // destination, and one the engine cannot reach leaves the reader where they were. With none
        // written at all, a form sends to this document's own address, which is what a page means by
        // leaving it off — the same page again, out of the words as they now stand.
        let raw = form::action(&self.page.doc, form).map(str::to_string);
        let target = match raw.as_deref() {
            Some(raw) => match self.resolve(raw) {
                Some(url) => url,
                // An action that is no address at all is the reader staying where they are, which is what
                // a link to nowhere already answers.
                None => return Sent::Nothing,
            },
            None => self.page.url.clone(),
        };
        // The words *are* the query now, over the top of whatever the address carried: a form does not
        // amend an address, it writes a new one.
        let url = target.with_query(&entries);
        self.navigate(url.clone(), LoadReason::Form, None);
        Sent::Going(url)
    }
}

/// The character a key press wrote, when it wrote one.
///
/// A typed key arrives named by the character it produced — the shell names every other key a word —
/// and `chars` is the same text from the shell's side, so either answers and the first one that does
/// wins. Control characters are not text: a key that reports `\u{8}` rather than `Backspace` is the
/// same key by another road, and writing it into a field would set a control code down among the
/// reader's words.
fn typed_char(key: &str, chars: Option<&str>) -> Option<char> {
    let one = |text: &str| {
        let mut letters = text.chars();
        let c = letters.next()?;
        (letters.next().is_none() && !c.is_control()).then_some(c)
    };
    chars.and_then(one).or_else(|| one(key))
}

/// The colour a chosen word is written on.
///
/// Real browsers take this from the operating system, and CSS has a `::selection` pseudo-element for a
/// page to pick it; neither is here, so it is the one colour for every field — chosen because a field's
/// own dark words stay readable over it, which taking the field's own colour would not have managed.
const HIGHLIGHT: Color = Color::rgb(180, 213, 255);

/// What a reader has chosen, ready for the painter: the highlight's rules, and the box of the field they
/// were measured in, which is what says whose words they are to lie behind.
struct Choice {
    /// That field's content box, in the same layer coordinates the list is written in.
    area: Rect,
    fills: Vec<PaintItem>,
}

/// Put a reader's chosen words *behind* the words themselves.
///
/// A highlight is not like the caret, which stands over the letters and so belongs at the end of the
/// list: drawn there it would cover the very words it is meant to mark out. So it goes in where the walk
/// put the field's own background — before the first run of that field's glyphs, which the list is asked
/// for rather than known: the walk paints a field's background before its words, and nothing else's
/// letters are lying inside a field's content box. Coming in there also sets the rules under the clip
/// the field paints its words through, which is what keeps a value longer than its box from carrying the
/// highlight out into the page.
///
/// A field whose letters are nowhere on the list gets no highlight, which is the same answer the choice
/// itself gives: a field with no words has none chosen.
fn under_the_words(list: &mut Vec<PaintItem>, area: Rect, fills: Vec<PaintItem>) {
    let Some(first) = list.iter().position(|item| match item {
        PaintItem::Text(run) => run.quads.first().is_some_and(|quad| {
            // The middle of the first letter, rather than its corner: a glyph's box is where its ink
            // sits, which starts a little inside the line the letters were laid out on.
            area.contains(quad.dst.x + quad.dst.w / 2.0, quad.dst.y + quad.dst.h / 2.0)
        }),
        _ => false,
    }) else {
        return;
    };
    list.splice(first..first, fills);
}

/// The word standing around `at` in a field's shown words, for a second press that means the word it
/// landed on: the run of letters, numbers and underscores the place is inside, or failing that the one
/// beginning just after it. A reader who stops at the end of a word is standing inside it rather than in
/// front of the next, so the word behind the pointer is the one taken, and the word after it only when
/// there is nothing but a break behind — which is what a press at the very start of a line does. A place
/// with nothing but punctuation either side has no word to take and answers `None`, which leaves the caret
/// where the press alone would have left it.
///
/// A newline is not a word's company, so a word never reaches across a line of a note the way a
/// reader's eye does not either.
fn word_span(shown: &[char], at: usize) -> Option<(usize, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let at = at.min(shown.len());
    let inside = if at > 0 && word(shown[at - 1]) {
        at - 1
    } else if at < shown.len() && word(shown[at]) {
        at
    } else {
        return None;
    };
    let lo = shown[..=inside]
        .iter()
        .rposition(|c| !word(*c))
        .map_or(0, |i| i + 1);
    let hi = shown[inside..]
        .iter()
        .position(|c| !word(*c))
        .map_or(shown.len(), |i| inside + i);
    Some((lo, hi))
}

/// How tall one line of a field's words is, out of the lines its box was laid out with.
///
/// A field whose words have been laid out has one line apiece. One that has not been laid out, or
/// whose words run past the lines its box reports, is answered with the height of the first line and
/// then with the font's own size: a caret has to be drawn at some height, and `0` is not one.
fn line_height(heights: &[f32], font_size: f32, line: usize) -> f32 {
    heights
        .get(line)
        .or_else(|| heights.first())
        .copied()
        .filter(|h| *h > 0.0)
        .unwrap_or_else(|| font_size.max(8.0))
}

/// How far below the top of a field's content box its given line begins, the lines stacked one under
/// the other in the order the box reports them. One answer for both the rule that is drawn and the
/// click that has to find it again.
fn line_top(heights: &[f32], font_size: f32, line: usize) -> f32 {
    (0..line).map(|i| line_height(heights, font_size, i)).sum()
}

/// Which line of a field the pointer standing `y` below the top of its content box is over.
///
/// Above the words is their first line and below them is their last: a reader clicking in the empty
/// part of a note means the words nearest where they clicked, and a field with no lines laid out yet
/// has one line for the click to mean. A pointer that is not a number at all — which a stray event
/// can be — is answered as the top line is, rather than wandering.
fn line_at(heights: &[f32], font_size: f32, y: f32) -> usize {
    let mut line = 0;
    let mut top = 0.0;
    while y >= top + line_height(heights, font_size, line) {
        top += line_height(heights, font_size, line);
        line += 1;
    }
    line
}

/// Which line of a field's shown words its character at `at` is on — one for each newline before it,
/// which is how the caret counts the line it stands on and how a choice counts the two lines it may
/// stretch between.
fn line_of(shown: &[char], at: usize) -> usize {
    shown[..at.min(shown.len())]
        .iter()
        .filter(|c| **c == '\n')
        .count()
}

/// The characters of the given line of a field's shown text, counted the way the caret is drawn: a
/// newline ends the line before it and is nobody's character, and past the last line there is nothing
/// to stand between, which answers as the end of the text.
fn line_span(shown: &[char], line: usize) -> (usize, usize) {
    let mut start = 0;
    for _ in 0..line {
        match shown[start..].iter().position(|c| *c == '\n') {
            Some(where_) => start += where_ + 1,
            None => return (shown.len(), shown.len()),
        }
    }
    let rest = shown.len() - start;
    (
        start,
        start
            + shown[start..]
                .iter()
                .position(|c| *c == '\n')
                .unwrap_or(rest),
    )
}

/// Where the line the caret stands on begins, counted in characters.
fn line_start(text: &[char], at: usize) -> usize {
    text[..at.min(text.len())]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |i| i + 1)
}

/// Where the line the caret stands on ends — at the newline rather than past it, which is where a
/// reader expects `End` to leave them and what keeps a following `Backspace` eating the line break
/// instead of the last letter of the line.
fn line_end(text: &[char], at: usize) -> usize {
    let at = at.min(text.len());
    text[at..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(text.len(), |i| at + i)
}

/// The caret's column on its own line, which is the one thing worth carrying from a line to the one
/// above or below it.
fn column(text: &[char], at: usize) -> usize {
    at - line_start(text, at)
}

/// Where a caret standing on `text[line][column]` lands when it goes up one line — the line above's
/// own length standing in for a line too short to hold the column, so the caret goes to its end
/// rather than to its start.
fn up_a_line(text: &[char], at: usize) -> usize {
    let start = line_start(text, at);
    if start == 0 {
        return 0;
    }
    let line = line_start(text, start - 1);
    line + column(text, at).min(line_end(text, line) - line)
}

/// …and the same going down, off the bottom of the last line leaving the caret where it was rather
/// than jumping to the end of the text a paragraph on.
fn down_a_line(text: &[char], at: usize) -> usize {
    let end = line_end(text, at);
    if end >= text.len() {
        return end;
    }
    let line = end + 1;
    line + column(text, at).min(line_end(text, line) - line)
}

// ---------------------------------------------------------------------------
// the backend
// ---------------------------------------------------------------------------

/// What this build does and does not do, in the words a shell prints in its engine menu.
/// [`EngineCapabilities::native`] is the ambition; this is the part that exists.
const NOTES: &[&str] = &[
    "Scripts run — `console`, `document.cookie`, `location`, `setTimeout` and `setInterval` all reach \
     the engine, and `URL` and `URLSearchParams` take an address apart and build one without reaching it \
     at all — a script can read its own document, and a page is told when something \
     happens to it: a press, a release, and the click when the two land on one element reach the \
     element they landed on and travel out to the document, a key press and the release after it \
     reach whatever has the keyboard, and the keyboard changing hands is told to the element that \
     gave it up and the one that took it. `preventDefault()` holds off the navigation, the settling \
     of a box, the focus change or the focus move that would have followed, though not that last move \
     once made. A script can write its own document as well as read it: `createElement` and \
     `createTextNode`, `appendChild` and `insertBefore` and `removeChild` and `replaceChild`, \
     `textContent`, `setAttribute` and `removeAttribute`, `className`, `id` and `classList` all reach \
     the document, and a page that builds a list out of nothing lays it out and paints it exactly as \
     though it had been written into the page. Fragment writes through `innerHTML` and \
     custom-element callbacks are supported too; there is no shadow DOM and no handler written into \
     a tag as an `onclick`. \
     Nor is everything reported: no `mousemove`; the two tellings of the keyboard \
     do not bubble, and `focusin`, `focusout` and the window's own focus have no dispatch here.",
    "An `<img>` and a `background-image: url(…)` are both fetched, decoded and painted; a \
     background goes where `background-position` puts it, at the size `background-size` asks \
     for, and as far along each axis as `background-repeat` carries it.",
    "Forms take focus and the focus ring; a field shows what it holds and takes what the reader types \
     — the characters, `Backspace` and `Delete`, and the arrows, `Home` and `End` that move the caret \
     about inside it, a newline included for a `<textarea>` — and the page is told with an `input` \
     event whose target already holds the new words. A click in a field takes the keyboard in the same \
     press and puts that caret under the pointer, on the line of the words it stood over, and a click \
     past the end of them means the end. Words are chosen the way a reader chooses them: `shift` with the \
     arrows, `Home` or `End` reaches a choice out from where the caret stood, the pointer pulled across \
     the words chooses as it goes, and a second press in one place takes the whole word it landed on. What \
     is chosen is painted — under the letters rather than over them, in one colour, since `::selection` is \
     not here — and a letter written, `Backspace` or `Delete` takes the whole of it rather than one letter \
     beside the caret. Where the reader stands among those words, and which of them they mean, come to a \
     page as well: `selectionStart` and `selectionEnd` on the field that has the keyboard are the two ends \
     of it, counted in characters of the very words that field's `value` answers, and equal when the reader \
     is standing somewhere choosing nothing — which is likewise the answer of a field nobody has written in, \
     whose place stands at the end of its words because that is where the engine puts a reader entering it. \
     A place is read and not written: there is no `setSelectionRange` here for a page to put a reader \
     anywhere. A form sends: `Enter` in a field with one line, or a press of a submit button, \
     gathers the named controls of the form, writes them as the whole query of the address its `action` \
     names, and goes there — the old query replaced rather than amended, the fragment dropped, `Enter` \
     standing for the form's own first button so a page telling buttons apart by name is told them, and a \
     page that refuses the `submit` event keeps the reader where it was. The two controls a reader settles \
     rather than writes — a checkbox and a radio — take a press or the space bar, keep their state in the \
     document the way a field keeps its words, show a tick or a dot, obey `:checked`, take the choice off \
     the rest of a radio's group when one of it is chosen, and go with the form's words as `name=value`, \
     or `name=on` where the page wrote no value; a box nobody settled is not sent as anything, and the page \
     is told with an `input` and then a `change`, both of them said once the mark has been written into the \
     document — so a page reading the box out of either, as its `checked`, reads the mark the reader left \
     rather than the one the page was written with. The word written beside a box — its `<label>`, whether it \
     names the box with a `for` or holds it — is the same press aimed at the box, and carries the keyboard \
     to it with the mark. A `<select>` shows the options the page wrote as a list on the page — there is \
     nothing to open, this engine painting no overlay for one to open on — and stands at one of them: the \
     last option written `selected`, or the first where the page marked none. A press of an option, or the \
     arrows, `Home` and `End` while the select holds the keyboard, moves which one it stands at; the mark \
     moves with it, the select takes the keyboard a press brings, an `input` and a `change` follow, and what \
     it stands at goes with the form's words as that option's `value`, or as its own words where the page \
     wrote none — those same words being what a page reads back as the select's `value`, or as an option's \
     when it asks one. A page that wants the list rather than the answer is given the list: `options` the \
     options as the page wrote them, `length` how many, `selectedIndex` where the select stands among them, \
     and `selected` on the one it stands at — one mark, told four ways, and never two ways at once. An \
     option the page closed is not one a reader can choose and a closed select sends \
     nothing, and `multiple` asks for nothing extra: a select here has one answer, the one it stands at. \
     A control belongs to the form it stands in, or to the one its `form=` names from wherever in the page \
     it stands, \
     and a form's words are gathered in the order the document holds them, whichever side of the `<form>` \
     tag each control was written on. What is not here is the rest of a \
     form: a `post` is declined rather than sent with its words left behind, a button's `formaction` sends \
     nowhere of its own, and past choosing there is nothing to copy, cut or paste — a page can read the \
     words a reader chose but not take them anywhere — and no scrolling a long value to keep the caret in \
     sight.",
];

impl EngineBackend for Engine {
    fn kind(&self) -> EngineKind {
        EngineKind::Native
    }

    /// The pipeline minus the parts that are not here. What a reader notices is named in
    /// [`NOTES`], and what is worth saying about the first of them is that the two boxes it leans on are
    /// both true: scripts run, so `javascript` is set, and a press, a release and a click reach a page's
    /// listeners while `preventDefault()` is obeyed, so `dom_events` is. What is missing from that pair —
    /// `mousemove`, `focusin`, a handler written into a tag — is a page's problem rather than a
    /// checkbox's, and the note says which of them. A shell that greys out a menu item because one of
    /// these is false is doing exactly what the field is for.
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            javascript: true,
            dom_events: true,
            // A picture is fetched, decoded, sized from its own pixels and blitted into
            // its box, `object-fit` and `object-position` and all — what is not here is
            // the *choosing* of a picture (`srcset`, `<picture>`) and the drawing of a
            // CSS `url()`, both of which the first note spells out.
            images: true,
            // A control takes the keyboard, holds what the reader writes and chooses words in it; a checkbox
            // and a radio take a press or the space bar — or a press of the `<label>` written beside them —
            // and go with the words they were settled to, the mark itself being what a page reads back as
            // the box's `checked`. A `<select>` lists the options the page wrote and
            // sends the one it stands at, which a press or the arrows move — that same standing being what a
            // page reads back as the select's `value` and `selectedIndex`, and down the list as an option's
            // `selected`. Where a reader stands in a field, and which of its words they made a choice of, a
            // page reads as `selectionStart` and `selectionEnd`. The form a control belongs to is
            // the one it stands in or the one its `form=` names, and that form sends its words as the query
            // of the address its `action` names. What is not here — a `post` body, a `formaction`, a
            // clipboard, a place a page could move a reader to — is spelled out by the third of [`NOTES`],
            // which is also why a page that needs them is left where it was rather than sent off with its
            // words missing.
            forms: true,
            // Metal targets use direct GPU raster; unsupported effects and
            // machines without an adapter retain the CPU fallback.
            gpu_raster: true,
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
        if self.pending.is_none()
            && !self.page.state.is_loading()
            && self.fetch.inflight == 0
            && self.queued.is_empty()
        {
            return;
        }
        self.gen += 1;
        // The document stays visible after a stop, so requests it starts next belong to this
        // new generation. Replies already on the wire keep the old one and are discarded.
        self.page.generation = self.gen;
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
        let Some(entry) = self.history.back() else {
            return false;
        };
        self.follow_entry(&entry, LoadReason::Back)
    }

    fn forward(&mut self) -> bool {
        self.leave_current_entry();
        let Some(entry) = self.history.forward() else {
            return false;
        };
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
            // which is the moment the button is still known. How many presses in one place this
            // is travels with it, because the second of them means the word rather than the spot.
            InputEvent::PointerDown {
                x,
                y,
                button,
                click_count,
            } => self.pointer_down(*x, *y, *button == 0, *click_count),
            InputEvent::PointerUp { x, y, .. } => self.pointer_up(*x, *y),
            InputEvent::Wheel { dx, dy, .. } => {
                if self.scroll(self.page.scroll.x + dx, self.page.scroll.y + dy) {
                    InputOutcome::Consumed
                } else {
                    // The page cannot move and says so; the shell is free to keep the gesture.
                    InputOutcome::Ignored
                }
            }
            // The shell owns its accelerators, so `Meta` travels with `Ctrl`. The key's `chars` are
            // what a text field would have been given, and there is no text field to give them to;
            // `code` is the physical key, which a page listening for `W` on any layout asked for.
            InputEvent::Key {
                key,
                chars,
                code,
                mods,
            } => self.key(key, chars.as_deref(), code, mods),
            // The release of that press, told the same way and answering with less: nothing of the
            // engine's moves on a key coming up, so a `Consumed` here can only be the page having taken
            // the release rather than the engine having used it.
            InputEvent::KeyUp { key, code, mods } => self.key_up(key, code, mods),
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
        self.has_pending_load()
            || self.workers.busy()
            || self.sockets.busy()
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
        let (width, height, scale, metal_layer) = match target {
            FrameTarget::Cpu(px) => (
                px.width,
                px.height,
                if px.scale.is_finite() && px.scale > 0.0 {
                    px.scale
                } else {
                    1.0
                },
                None,
            ),
            FrameTarget::MetalLayer {
                layer,
                width,
                height,
                scale,
            } => (
                width,
                height,
                if scale.is_finite() && scale > 0.0 {
                    scale
                } else {
                    1.0
                },
                Some(layer),
            ),
        };
        if width == 0 || height == 0 {
            return Err(EngineError::Init("frame target has no size".into()));
        }
        let started = Instant::now();
        // No list at all is a document that has never been through the pipeline. A blank
        // viewport is the honest answer to that; a black one would be a bug report.
        let list = self
            .list
            .clone()
            .unwrap_or_else(|| Arc::new(DisplayList::new()));
        if let Some(layer) = metal_layer {
            if layer == 0 {
                return Err(EngineError::Init("invalid Metal frame target".into()));
            }
            if self.gpu_unavailable {
                return Err(EngineError::Unimplemented("GPU raster unavailable"));
            }
            if self.gpu.is_none() {
                match GpuRendererWorker::new(self.gpu_keepalive.take()) {
                    Ok(worker) => self.gpu = Some(worker),
                    Err(_) => {
                        self.gpu_unavailable = true;
                        return Err(EngineError::Unimplemented("GPU raster unavailable"));
                    }
                }
            }
            let Some(renderer) = self.gpu.as_mut() else {
                return Err(EngineError::Unimplemented("GPU raster unavailable"));
            };
            return match renderer.render_metal(
                Arc::clone(&list),
                self.page.scroll,
                width,
                height,
                scale,
                layer,
            ) {
                Ok(()) => Ok(FrameInfo {
                    width,
                    height,
                    scale,
                    micro: elapsed_micro(started),
                    pixels: None,
                }),
                Err(error @ GpuError::Unsupported(_)) => {
                    // Unsupported paint semantics and temporary surface
                    // unavailability are not permanent device failures. The
                    // shell uses CPU for this frame and can retry GPU later.
                    Err(EngineError::Init(error.to_string()))
                }
                Err(error) => {
                    // A timed-out or panicked worker may still own GPU objects.
                    // Never issue another call on it; the shell uses CPU raster.
                    self.gpu_unavailable = true;
                    Err(EngineError::Init(error.to_string()))
                }
            };
        }
        // Once Metal has initialized the tab's renderer, screenshots use its
        // readback path too. Before that point (and after any GPU failure) the
        // reference CPU rasterizer remains the fallback.
        if !self.gpu_unavailable {
            if let Some(renderer) = self.gpu.as_mut() {
                match renderer.render(Arc::clone(&list), self.page.scroll, width, height, scale) {
                    Ok(frame) => {
                        return Ok(FrameInfo {
                            width,
                            height,
                            scale,
                            micro: elapsed_micro(started),
                            pixels: Some(PixelVec {
                                width,
                                height,
                                scale,
                                rgba: frame.rgba,
                            }),
                        });
                    }
                    Err(GpuError::Unsupported(_)) => {}
                    Err(_) => self.gpu_unavailable = true,
                }
            }
        }
        let frame = render_scaled(&list, self.page.scroll, width, height, scale);
        Ok(FrameInfo {
            width,
            height,
            scale,
            micro: elapsed_micro(started),
            pixels: Some(PixelVec {
                width,
                height,
                scale,
                rgba: frame.rgba,
            }),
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
            script_ms: self.page.script_ms,
            total_ms: self.page.total_ms,
            extra: vec![
                // The client is shared with the rest of the profile, so this count is wider
                // than the page. The label says so rather than the number lying.
                (
                    "cache hits (this client)".into(),
                    net.cache_hits.to_string(),
                ),
                ("stylesheets".into(), self.css.len().to_string()),
                (
                    "replies in flight".into(),
                    (self.fetch.inflight + self.queued.len()).to_string(),
                ),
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
            self.page
                .url
                .host
                .clone()
                .unwrap_or_else(|| self.doc_url.clone())
        } else {
            self.page.title.clone()
        };
        let (max_x, max_y) = self.scroll_max();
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
            scroll_x: self.page.scroll.x,
            scroll_max_x: max_x,
        }
    }

    /// Run `source` in the page's realm and hand back what it came to.
    ///
    /// A page with no scripts in it has no realm, and asking it a question builds one on the
    /// spot: the question is the same one a script would have asked and deserves the same answer.
    /// An error stays an error — a page that throws is reported as throwing rather than answered
    /// with an empty string, which is how a broken integration gets mistaken for a working one.
    /// The same mistake also reaches the console, because that is where a person looking at the
    /// page would find it.
    fn evaluate(&mut self, source: &str) -> EngineResult<String> {
        let outcome = self.ask_realm(source, true);
        match outcome.error {
            Some(error) => Err(EngineError::Js(error)),
            None => Ok(outcome.value),
        }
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

    /// A script requested `history.go(delta)`. Validate the whole destination before moving the
    /// cursor, then use the same document-loading path as the shell's Back and Forward buttons.
    fn history_go(&mut self, delta: isize) -> bool {
        if delta == 0 {
            return false;
        }
        self.leave_current_entry();
        let Some(entry) = self.history.go(delta) else {
            return false;
        };
        let reason = if delta < 0 {
            LoadReason::Back
        } else {
            LoadReason::Forward
        };
        self.follow_entry(&entry, reason)
    }

    /// Go to an entry the history list has already chosen.
    ///
    /// `false` when the entry cannot be reached — an address that no longer parses, or a
    /// scheme this engine cannot fetch. In practice neither happens: only a document that
    /// arrived gets into the list, and only an address that can be fetched arrives.
    fn follow_entry(&mut self, entry: &Entry, reason: LoadReason) -> bool {
        let Ok(url) = Url::parse(&entry.url) else {
            return false;
        };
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
    //! Everything here drives a real [`Engine`]: real files read through `frits_net`'s `file:`
    //! scheme, a real cascade, a real raster. What it does not do is wait on a server or on a
    //! clock — a `file:` reply comes off disk, so the only timing a test depends on is how long
    //! it is prepared to pump.

    use super::*;
    use frits_core::engine::Modifiers;
    use frits_core::paint::PaintItem;
    use frits_core::style::BgRepeat;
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
            let block = if row % 2 == 0 {
                "<div>&nbsp;</div>"
            } else {
                "<div class=\"b\">&nbsp;</div>"
            };
            html.push_str(block);
        }
        html
    }

    /// Write a test's fixtures to a directory of its own and hand back the path.
    ///
    /// `frits_net` reads `file:` straight off the disk, which makes this the smallest honest way
    /// to give an engine a document: no socket, no server, no deadline — and still the real URL
    /// resolution, content sniffing and decoding, because nothing here stands in for the client.
    ///
    /// A name may carry directories (`css/site.css`), because which directory a fixture sits in
    /// is often the thing under test: a stylesheet's `url()`s are relative to *it*.
    fn workspace<B: AsRef<[u8]> + ?Sized>(files: &[(&str, &B)]) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let slot = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frits-engine-{}-{slot}", std::process::id());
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

    /// An engine whose current document is an HTTP(S) origin, for storage tests that do not need
    /// to fetch bytes. Evaluation still goes through the realm and applies its effects for real.
    fn engine_at(client: Client, url: &str) -> Engine {
        let mut engine = Engine::with_client(client);
        at_url(&mut engine, url);
        engine
    }

    fn at_url(engine: &mut Engine, url: &str) {
        let parsed = Url::parse(url).expect("a storage test origin parses");
        engine.page.url = parsed.clone();
        engine.doc_url = parsed.serialize();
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
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (engine, events) = open(&address(&dir, "one.html"));
        let info = engine.page_info();
        // Every run of whitespace inside `<title>` — the newline included — stands for one
        // space, and the ends of it are not part of the title.
        assert_eq!(info.title, "First page");
        assert_eq!(info.url, address(&dir, "one.html"));
        assert!(!info.loading, "a tab at rest is not loading");
        assert_eq!(info.progress, 1.0);
        assert!(
            !info.can_back && !info.can_forward,
            "one page is not a history"
        );
        assert!(saw(&events, |e| matches!(e, NavEvent::Started)));
        assert!(saw(
            &events,
            |e| matches!(e, NavEvent::Title(t) if t == "First page")
        ));
        assert!(saw(
            &events,
            |e| matches!(e, NavEvent::Progress(p) if *p >= 0.999)
        ));
        // The document and the sheet it named: two exchanges, counted as two.
        let stats = engine.stats();
        assert_eq!(
            stats.requests, 2,
            "the page and the stylesheet it asked for"
        );
        assert!(
            stats.dom_nodes > 0 && stats.elements > 0,
            "a parsed page has a tree"
        );
        assert!(stats.css_rules >= 2, "the inline rule and the fetched one");
        assert!(
            stats.matched_rules > 0,
            "the cascade found something to apply"
        );
        assert!(
            stats.layout_boxes > 0,
            "a body with two links in it has boxes"
        );
        assert_eq!(stats.engine, EngineKind::Native);
        assert_eq!(
            stats.script_ms, 0.0,
            "this page writes no scripts, so no realm was built"
        );
        // The words of the two links reach the list as glyph quads, which is what the sheet the
        // measurer filled them from is for.
        assert!(
            stats.glyphs > 0,
            "a page with sentences in it paints sentences"
        );
        assert_eq!(stats.images, 0, "this page names no image");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A page that ships no CSS of its own is still a page: the user-agent sheet is a stylesheet,
    /// and the cascade has to run whatever the page itself brought. What made this invisible for so
    /// long is that such a page looks, to a cache that compares sheet sets and interaction states,
    /// exactly like the page before it — the same empty list of sheets — so the answer came back
    /// "nothing has changed", the document kept the empty table of computed styles it arrived
    /// with, and the frame was the canvas colour from edge to edge.
    #[test]
    fn a_page_that_writes_no_css_is_still_a_page() {
        let bare = String::from(
            "<!doctype html><title>Bare</title>\\\n        <h1>Heading</h1>\\\n        \
             <p>a paragraph that has to reach the picture as ink</p>\\\n        \
             <ul><li>first</li><li>second</li></ul>",
        );
        let dir = workspace(&[("bare.html", bare.as_str()), ("again.html", bare.as_str())]);
        let (mut engine, _) = open(&address(&dir, "bare.html"));

        let stats = engine.stats();
        assert!(
            stats.matched_rules > 0,
            "the user-agent sheet matched, and it is a sheet"
        );
        assert!(
            stats.layout_boxes > 0,
            "a heading, a paragraph and a list are boxes"
        );
        assert!(
            stats.glyphs > 0,
            "and the words in them are letters, not nothing"
        );
        let frame = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(800, 600, 1.0)))
            .expect("a frame")
            .pixels
            .expect("a CPU buffer")
            .rgba;
        let canvas = &frame[0..4];
        assert!(
            frame.as_chunks::<4>().0.iter().any(|pixel| pixel != canvas),
            "a page of text is not a blank rectangle"
        );

        // And once more, this time arriving after a document that *was* cascaded — the case the
        // sheet comparison read as nothing having happened, since neither page brought a sheet.
        let again = Url::parse(&address(&dir, "again.html")).expect("a file address");
        engine.navigate(again, LoadReason::UrlBar, None);
        settle(&mut engine, &mut Vec::new());
        let stats = engine.stats();
        assert!(
            stats.matched_rules > 0 && stats.glyphs > 0,
            "the second page is cascaded too"
        );
        let moved = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(800, 600, 1.0)))
            .expect("a second frame")
            .pixels
            .expect("a CPU buffer")
            .rgba;
        assert!(
            moved.as_chunks::<4>().0.iter().any(|pixel| pixel != canvas),
            "and it paints"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The same moment with a stylesheet in it, which is what browsing a site actually looks
    /// like: every page links the same `screen.css`, so the second page arrives with a sheet set
    /// the cache already holds — the bytes are even still in hand, so nothing about the sheets
    /// changed at all — and the new document was told there was nothing to do.
    #[test]
    fn a_second_page_sharing_the_stylesheet_is_cascaded_too() {
        const ONE: &str =
            "<!doctype html><title>One</title><link rel=stylesheet href=sheet.css><p>first page</p>";
        const TWO: &str =
            "<!doctype html><title>Two</title><link rel=stylesheet href=sheet.css><p>second page</p>";
        const SHEET_BG: &str = "body { background: rgb(10, 20, 30) }\n";
        let dir = workspace(&[
            ("one.html", ONE),
            ("two.html", TWO),
            ("sheet.css", SHEET_BG),
        ]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let next = Url::parse(&address(&dir, "two.html")).expect("a file address");
        engine.navigate(next, LoadReason::Link, None);
        settle(&mut engine, &mut Vec::new());

        assert!(
            engine.stats().glyphs > 0,
            "the second page has letters on it"
        );
        let frame = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(800, 600, 1.0)))
            .expect("a frame")
            .pixels
            .expect("a CPU buffer")
            .rgba;
        assert!(
            frame.as_chunks::<4>().0.contains(&[10, 20, 30, 255]),
            "the sheet the two pages share was applied to the one that just arrived"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// What a field holds reaches the picture. A form control was a replaced box — content from
    /// outside the document, so nothing to lay out — which for a field and a button meant a box
    /// with no content at all: no label on the `<button>`, nothing in the field whether the page
    /// had written a `value` or a reader had typed one, and a page whose only words lived inside
    /// its controls came out as empty rectangles.
    #[test]
    fn a_field_shows_what_it_holds_on_the_page() {
        const FORM: &str = "<!doctype html><title>Field</title>\\\n        \
                            <p><input id=q value=search><button id=b>Go</button>\\\n        \
                            <input id=h type=hidden value=away>";
        let dir = workspace(&[("form.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "form.html"));

        let (field, hidden, button) = {
            let doc = &engine.page.doc;
            let of = |name: &str| -> Vec<NodeId> {
                let tag = doc
                    .lookup(name)
                    .expect("the tag was interned while parsing");
                doc.descendants(NodeId::ROOT)
                    .into_iter()
                    .filter(|id| doc.tag_of(*id) == Some(tag))
                    .collect()
            };
            let inputs = of("input");
            (inputs[0], inputs[1], of("button")[0])
        };

        assert!(
            engine.stats().glyphs > 0,
            "the value and the label are shaped into letters"
        );
        let field_box = engine.box_for(field).expect("a field has a box");
        assert!(
            field_box.rect.w > 40.0 && field_box.rect.h > 10.0,
            "and it is a box a reader can see, not a collapsed one: {:?}",
            field_box.rect
        );
        assert!(
            !engine
                .box_for(button)
                .expect("a button has a box")
                .children
                .is_empty(),
            "the button holds the label the page wrote on it"
        );
        assert!(
            engine.box_for(hidden).is_none(),
            "a hidden field is nowhere on the page"
        );

        let frame = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(800, 600, 1.0)))
            .expect("a frame")
            .pixels
            .expect("a CPU buffer")
            .rgba;
        let inked = frame
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] < 60 && p[1] < 60 && p[2] < 60)
            .count();
        assert!(
            inked > 20,
            "the words inside the controls are inked, not merely in the tree"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    // -- typing ------------------------------------------------------------------------------
    //
    // A field is the one part of a page a reader writes into, and the one part that writes back:
    // these drive a real engine with real key events and ask what the document, the picture and the
    // page's own listeners each ended up with.

    /// A character key, sent the way a shell sends one: named by the character it wrote, with the
    /// same text in `chars` as well. A key with a name of its own — `Tab`, `Backspace` — comes through
    /// [`key_press`] instead, which is how a shell whose keys are named rather than written reports one.
    fn key_char(engine: &mut Engine, ch: char) -> InputOutcome {
        let text = ch.to_string();
        engine.handle_input(&InputEvent::Key {
            key: text.clone(),
            chars: Some(text),
            code: String::new(),
            mods: Modifiers::default(),
        })
    }

    /// The words a field holds, read out of the document — which is where the painter, the layout and
    /// the realm all read them from, so a test that reads them here reads what they read.
    fn words_of(engine: &Engine, node: NodeId) -> String {
        frits_layout::control_of(&engine.page.doc, node)
            .map(|field| field.value)
            .unwrap_or_default()
    }

    /// The caret as the painter was told about it: the rule a pixel wide at the end of the list, and
    /// nothing at all when the keyboard is nowhere one writes into.
    fn caret_of(engine: &mut Engine) -> Option<Rect> {
        engine.pump();
        let item = engine.list.as_ref()?.items.last()?;
        match item {
            PaintItem::Fill { rect, .. } if rect.w <= 1.0 && rect.h > 4.0 => Some(*rect),
            _ => None,
        }
    }

    /// What a reader types goes into the field, and the page is told *after* it is in — which is the
    /// whole of what an `input` event is for: a page counting characters or completing a word looks at
    /// the field to find out what it holds now, and would be told a lie by the words before the key.
    #[test]
    fn what_a_reader_types_lands_in_the_field_and_the_page_hears_it() {
        const FORM: &str = "\
            <title>Typed</title>\n\
            <style>input { width: 200px }</style>\n\
            <input id=\"q\">\n\
            <script>\n\
              var q = document.getElementById('q');\n\
              q.addEventListener('input', function (e) {\n\
                console.log('typed ' + e.target.value + ' read ' + q.value);\n\
              });\n\
            </script>";
        let dir = workspace(&[("form.html", FORM)]);
        let (mut engine, mut events) = open(&address(&dir, "form.html"));
        events.clear();
        let field = engine
            .element_by_id("q")
            .expect("the page's one field is in its document");
        assert_eq!(
            engine.stats().glyphs,
            0,
            "an empty field has no letters to paint"
        );

        assert_eq!(
            key_press(&mut engine, "Tab"),
            InputOutcome::Consumed,
            "the field is a tab stop"
        );
        assert_eq!(engine.focus, Some(field), "and it took the keyboard");
        assert_eq!(
            engine.caret, None,
            "a field nobody has written in has nothing to stand after"
        );

        for ch in ['s', 'i'] {
            assert_eq!(
                key_char(&mut engine, ch),
                InputOutcome::Consumed,
                "a field takes a letter"
            );
        }
        assert_eq!(
            words_of(&engine, field),
            "si",
            "the letters are in the field"
        );
        assert_eq!(engine.caret, Some(2), "and the reader stands after them");

        assert_eq!(
            key_press(&mut engine, "ArrowLeft"),
            InputOutcome::Consumed,
            "and moves before them"
        );
        assert_eq!(engine.caret, Some(1));
        assert_eq!(
            words_of(&engine, field),
            "si",
            "moving a caret writes nothing"
        );

        key_char(&mut engine, 'x');
        assert_eq!(
            words_of(&engine, field),
            "sxi",
            "a letter lands where the caret stands, not at the end"
        );
        assert_eq!(engine.caret, Some(2));
        key_press(&mut engine, "Delete");
        assert_eq!(
            words_of(&engine, field),
            "sx",
            "`Delete` eats forwards and leaves the caret where it was"
        );
        assert_eq!(engine.caret, Some(2));
        key_press(&mut engine, "End");
        assert_eq!(
            engine.caret,
            Some(2),
            "on a one-line field `End` is the end of the text, where it stands"
        );
        key_press(&mut engine, "Backspace");
        assert_eq!(
            words_of(&engine, field),
            "s",
            "and `Backspace` eats the letter before the caret"
        );
        assert_eq!(engine.caret, Some(1));
        assert_eq!(key_press(&mut engine, "Home"), InputOutcome::Consumed);
        assert_eq!(engine.caret, Some(0), "and `Home` the start of it");
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Ignored,
            "a field with one line has nowhere to put a newline, and hands the key back"
        );
        assert_eq!(
            words_of(&engine, field),
            "s",
            "which is not the same as writing one"
        );

        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec![
                "Log: typed s read s".to_string(),
                "Log: typed si read si".to_string(),
                "Log: typed sxi read sxi".to_string(),
                "Log: typed sx read sx".to_string(),
                "Log: typed s read s".to_string(),
            ],
            "one `input` per keystroke that wrote something, each finding the words as they now are — \
             whether it asks the event or looks the field out again: {:?}",
            console_of(&events)
        );
        assert_eq!(
            engine
                .evaluate("document.getElementById('q').value")
                .ok()
                .as_deref(),
            Some("s"),
            "and the field still holds them once the page has finished looking"
        );
        assert!(
            engine.stats().glyphs > 0,
            "the letter a field holds reaches the picture"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// An empty field's placeholder is painted, but it is not the value. Typing into the field
    /// replaces that hint with the reader's own first character, and clearing the value brings the
    /// hint back without changing where the caret belongs.
    #[test]
    fn an_empty_field_shows_a_placeholder_but_types_into_its_own_value() {
        const FORM: &str = "\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" type=search placeholder=\"Zoek in de site\">";
        let dir = workspace(&[("form.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "form.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's one field is in its document");

        fn displayed_text(engine: &Engine, node: NodeId) -> Option<String> {
            let field = engine.box_for(node)?;
            let mut words = field
                .text
                .iter()
                .map(|text| text.as_ref().clone())
                .collect::<Vec<_>>();
            let mut pending = std::collections::VecDeque::from_iter(field.children.iter());
            while let Some(box_) = pending.pop_front() {
                if let Some(text) = &box_.text {
                    words.push(text.as_ref().clone());
                }
                pending.extend(box_.children.iter());
            }
            (!words.is_empty()).then(|| words.join(" "))
        }

        assert!(
            engine.stats().glyphs > 0,
            "the placeholder alone is shaped into glyphs"
        );
        assert_eq!(
            frits_layout::control_text(&engine.page.doc, field).as_deref(),
            Some("Zoek in de site")
        );
        assert_eq!(
            displayed_text(&engine, field).as_deref(),
            Some("Zoek in de site"),
            "the hint is in the laid-out field, not merely in the attribute"
        );
        assert_eq!(
            frits_layout::control_of(&engine.page.doc, field)
                .unwrap()
                .shown,
            ""
        );
        let content = engine.box_for(field).expect("a field has a box").content();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(engine.focus, Some(field));
        let before = caret_of(&mut engine).expect("an empty focused field has a start caret");
        assert!(
            (before.x - content.x).abs() < 0.01,
            "the caret starts at the value's beginning, not after the placeholder: {before:?} in {content:?}"
        );

        assert_eq!(key_char(&mut engine, 's'), InputOutcome::Consumed);
        assert_eq!(words_of(&engine, field), "s");
        assert_eq!(engine.caret, Some(1));
        assert_eq!(
            frits_layout::control_text(&engine.page.doc, field).as_deref(),
            Some("s"),
            "the actual value outranks the placeholder"
        );
        let after = caret_of(&mut engine).expect("the caret follows the typed letter");
        assert!(after.x > before.x, "it stands after one actual character");
        assert_eq!(displayed_text(&engine, field).as_deref(), Some("s"));
        assert_eq!(
            engine
                .evaluate("document.getElementById('q').value")
                .ok()
                .as_deref(),
            Some("s")
        );

        assert_eq!(key_press(&mut engine, "Backspace"), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "",
            "clearing leaves an empty value"
        );
        assert_eq!(engine.caret, Some(0));
        assert_eq!(
            frits_layout::control_text(&engine.page.doc, field).as_deref(),
            Some("Zoek in de site"),
            "the placeholder returns as soon as the value is empty"
        );
        let restored = caret_of(&mut engine).expect("the cleared field still has a caret");
        assert!(
            (restored.x - content.x).abs() < 0.01,
            "the restored placeholder does not push the caret along"
        );
        assert_eq!(
            displayed_text(&engine, field).as_deref(),
            Some("Zoek in de site")
        );

        // Clicking over the visible hint still addresses the empty value, not an offset into the hint.
        engine.handle_input(&InputEvent::PointerDown {
            x: content.x + content.w * 0.8,
            y: content.y + content.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(engine.focus, Some(field));
        assert_eq!(engine.caret, Some(0));
        let clicked = caret_of(&mut engine).expect("the clicked empty field has a caret");
        assert!((clicked.x - content.x).abs() < 0.01);
        assert_eq!(words_of(&engine, field), "");
        assert_eq!(
            engine
                .evaluate("document.getElementById('q').value")
                .ok()
                .as_deref(),
            Some("")
        );

        // The hint is an attribute too: changing it changes the painted words, never the value.
        engine
            .evaluate("document.getElementById('q').setAttribute('placeholder', '')")
            .expect("the page can clear its placeholder");
        engine.pump();
        assert_eq!(frits_layout::control_text(&engine.page.doc, field), None);
        assert_eq!(displayed_text(&engine, field), None);
        engine
            .evaluate("document.getElementById('q').setAttribute('placeholder', 'Zoek in de site')")
            .expect("the page can restore its placeholder");
        engine.pump();
        assert_eq!(
            displayed_text(&engine, field).as_deref(),
            Some("Zoek in de site")
        );
        assert_eq!(words_of(&engine, field), "");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// `readonly` is the page saying the words are not the reader's to change. The caret still walks
    /// the field — looking is not writing — and the key is still the field's to swallow, the window
    /// having no more use for a character a focused field ate than for one it wrote. A `disabled`
    /// field is never asked: it is no tab stop, so the keyboard never arrives to be refused.
    #[test]
    fn a_field_the_page_has_closed_to_writing_still_lets_the_reader_look() {
        const FORM: &str = "\
            <title>Closed</title>\n\
            <input id=\"carved\" value=\"engraved\" readonly>\n\
            <input id=\"gone\" value=\"held\" disabled>\n\
            <input id=\"open\">";
        let dir = workspace(&[("form.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "form.html"));
        let carved = engine
            .element_by_id("carved")
            .expect("the field written `readonly`");
        let open_field = engine
            .element_by_id("open")
            .expect("and the ordinary one below it");

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(
            engine.focus,
            Some(carved),
            "a closed field still takes the keyboard"
        );
        assert_eq!(
            key_char(&mut engine, 'z'),
            InputOutcome::Consumed,
            "and still takes the letter off the window's hands"
        );
        assert_eq!(words_of(&engine, carved), "engraved", "without writing it");
        assert_eq!(
            engine.caret, None,
            "nor moving the caret that letter would have pushed along"
        );
        assert_eq!(
            key_press(&mut engine, "ArrowLeft"),
            InputOutcome::Consumed,
            "but the caret itself moves"
        );
        assert_eq!(
            engine.caret,
            Some(7),
            "one character back from the end of the eight the page wrote"
        );
        assert_eq!(
            words_of(&engine, carved),
            "engraved",
            "and the words are as the page left them"
        );

        key_press(&mut engine, "Escape");
        assert_eq!(
            engine.focus, None,
            "which the reader hands back like any other field"
        );
        // Two stops, where the page wrote three fields: the disabled one is not one of them, so the
        // keyboard walks past it and a reader never lands somewhere that answers nothing at all.
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(
            engine.focus,
            Some(carved),
            "the first stop is the closed field again"
        );
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(
            engine.focus,
            Some(open_field),
            "the next is the ordinary one, the disabled field walked past"
        );
        assert_eq!(key_char(&mut engine, 'z'), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, open_field),
            "z",
            "which takes what the closed field refused"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A `<textarea>` is the field that takes a newline, and the one whose arrows walk between lines
    /// keeping the column the reader was aiming at — which is the only reason two lines of a note are
    /// worth arrowing between rather than walking back over a whole paragraph to get to the next.
    #[test]
    fn a_note_takes_new_lines_and_its_arrows_walk_between_them() {
        const FORM: &str = "<title>Note</title><textarea id=\"note\">one</textarea>";
        let dir = workspace(&[("form.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "form.html"));
        let note = engine
            .element_by_id("note")
            .expect("the page's one note is in its document");
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(engine.focus, Some(note));

        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Consumed,
            "a note has room for a newline"
        );
        assert_eq!(
            words_of(&engine, note),
            "one\n",
            "and keeps it among the words"
        );
        assert_eq!(engine.caret, Some(4));
        for ch in ['a', 'b'] {
            key_char(&mut engine, ch);
        }
        assert_eq!(words_of(&engine, note), "one\nab");
        assert_eq!(engine.caret, Some(6));

        assert_eq!(key_press(&mut engine, "Home"), InputOutcome::Consumed);
        assert_eq!(
            engine.caret,
            Some(4),
            "`Home` is the start of the line the reader is on, not of the note"
        );
        key_press(&mut engine, "ArrowRight");
        assert_eq!(engine.caret, Some(5), "one letter along it");
        assert_eq!(key_press(&mut engine, "ArrowUp"), InputOutcome::Consumed);
        assert_eq!(engine.caret, Some(1), "the same column, on the line above");
        assert_eq!(key_press(&mut engine, "ArrowDown"), InputOutcome::Consumed);
        assert_eq!(
            engine.caret,
            Some(5),
            "and the same column coming back down"
        );
        assert_eq!(key_press(&mut engine, "End"), InputOutcome::Consumed);
        assert_eq!(
            engine.caret,
            Some(6),
            "`End` stops at the end of its own line, not of the note"
        );

        key_press(&mut engine, "Home");
        assert_eq!(
            engine.caret,
            Some(4),
            "and `Home` brings it back to the start of that same line"
        );
        key_char(&mut engine, 'X');
        assert_eq!(
            words_of(&engine, note),
            "one\nXab",
            "a letter written at a line start lands there"
        );
        assert_eq!(engine.caret, Some(5));

        // Where the reader is shown being shown is the one thing about a two-line field that the words
        // alone cannot say: the caret has to stand on the line being written, not at the top of the box.
        let content = engine.box_for(note).expect("a note has a box").content();
        let second = caret_of(&mut engine).expect("a note being written in has a caret");
        assert!(
            second.x > content.x,
            "standing after the letter just written on its line"
        );
        key_press(&mut engine, "ArrowUp");
        let first = caret_of(&mut engine).expect("and one on the line above as well");
        assert!(
            first.y < second.y,
            "the caret goes up a line with the reader rather than along it: {first:?} against {second:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A password keeps the characters the reader wrote and shows marks instead: what a page reads is
    /// the word, and what the page paints is not. The caret is measured against the marks, because
    /// the marks are what is on the page to be stood after.
    #[test]
    fn a_password_keeps_its_letters_and_shows_marks() {
        const FORM: &str = "<title>Password</title><input id=\"pw\" type=password value=ab>";
        let dir = workspace(&[("form.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "form.html"));
        let pw = engine
            .element_by_id("pw")
            .expect("the page's one field is in its document");
        assert_eq!(
            words_of(&engine, pw),
            "ab",
            "what the field holds is the word, not the marks"
        );
        assert_eq!(
            frits_layout::control_text(&engine.page.doc, pw).as_deref(),
            Some("••"),
            "what the field shows is the marks, not the word"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementById('pw').value")
                .ok()
                .as_deref(),
            Some("ab"),
            "and a page that asks is given the word rather than the marks it could nothing with"
        );

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(engine.focus, Some(pw));
        let content = engine.box_for(pw).expect("a field has a box").content();
        let before = caret_of(&mut engine).expect("a focused password has a caret");
        assert!(
            before.x > content.x,
            "standing after the two marks the field shows"
        );

        assert_eq!(key_char(&mut engine, 'c'), InputOutcome::Consumed);
        assert_eq!(words_of(&engine, pw), "abc", "the letter joined the word…");
        assert_eq!(
            frits_layout::control_text(&engine.page.doc, pw).as_deref(),
            Some("•••"),
            "…and one mark joins what the page paints, no more and no fewer"
        );
        let after = caret_of(&mut engine).expect("the caret is still there after the letter");
        assert!(
            after.x > before.x,
            "and it stands after the third mark, not where two of them ended"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementById('pw').value")
                .ok()
                .as_deref(),
            Some("abc"),
            "the page still reads the whole word back"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A caret belongs to the keyboard: it is where a reader writing into a field stands, and it goes
    /// when the keyboard does. Left behind it would stand in a page nobody is typing into, over
    /// whatever took the keyboard next — the kind of thing a reader assumes is their own doing rather
    /// than the engine's, which is what makes it worth a test of its own.
    #[test]
    fn a_caret_is_drawn_only_while_the_keyboard_is_somewhere_it_can_write() {
        const FORM: &str = "\
            <title>Caret</title>\n\
            <style>a, input { display: block; width: 240px; height: 40px }</style>\n\
            <input id=\"q\" value=\"one\">\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>";
        let dir = workspace(&[("one.html", FORM), ("two.html", SECOND)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        let link = engine
            .element_by_id("onward")
            .expect("the link under it is in it too");

        assert!(
            caret_of(&mut engine).is_none(),
            "nothing is focused, so nobody is writing"
        );
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        let at_end = caret_of(&mut engine).expect("a focused field is given a caret");
        let content = engine
            .box_for(field)
            .expect("the field has a box")
            .content();
        assert!(
            at_end.x > content.x && at_end.x < content.x + content.w,
            "standing inside the field, after the word the page wrote: {at_end:?} in {content:?}"
        );

        key_press(&mut engine, "ArrowLeft");
        let moved = caret_of(&mut engine).expect("the caret follows the reader back");
        assert!(
            moved.x < at_end.x,
            "one character earlier is one character further left"
        );

        assert_eq!(key_press(&mut engine, "Escape"), InputOutcome::Consumed);
        assert!(engine.focus.is_none());
        assert!(
            caret_of(&mut engine).is_none(),
            "the keyboard went nowhere and the caret went with it"
        );

        // A link takes the keyboard and gives nothing to write into, so the caret stays away.
        let rect = engine.box_for(link).expect("the link was given a box").rect;
        engine.handle_input(&InputEvent::PointerDown {
            x: rect.x + rect.w / 2.0,
            y: rect.y + rect.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(engine.focus, Some(link), "the link has the keyboard now");
        assert!(
            caret_of(&mut engine).is_none(),
            "and there is still no caret on the page"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    // -- clicking ----------------------------------------------------------------------------
    //
    // A reader who has written a word and wants the middle of it fixed reaches for the mouse. Each of
    // these takes the place to click from where the keyboard had already drawn the caret, which is the
    // round trip worth testing: the engine measures a field's words forwards to draw a rule and
    // backwards to place one, and a reader clicking cannot tell those two agreeing apart from the
    // engine having two answers.

    /// A click inside a field means the words at that spot, not the end of them — and it takes the
    /// keyboard in the same gesture, which is what a reader arriving at a field from somewhere else
    /// expects of one press.
    #[test]
    fn a_click_inside_a_field_puts_the_caret_where_the_pointer_stands() {
        const FORM: &str = "\
            <title>Click</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" value=\"hello\">";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        let content = engine.box_for(field).expect("a field has a box").content();

        // Where the keyboard's own arrows had left the caret: two letters into the word, and the rule
        // the painter drew there is the place worth clicking at.
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        for _ in 0..3 {
            key_press(&mut engine, "ArrowLeft");
        }
        assert_eq!(engine.caret, Some(2));
        let after_two = caret_of(&mut engine)
            .expect("the keyboard has drawn a caret")
            .x;

        assert_eq!(key_press(&mut engine, "Escape"), InputOutcome::Consumed);
        assert!(
            caret_of(&mut engine).is_none(),
            "the caret left with the keyboard"
        );

        engine.handle_input(&InputEvent::PointerDown {
            x: after_two + 0.5,
            y: content.y + content.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(
            engine.focus,
            Some(field),
            "one press both took the keyboard and placed the caret in it"
        );
        assert_eq!(
            engine.caret,
            Some(2),
            "and put the caret back where the arrow keys had left it"
        );
        let back = caret_of(&mut engine).expect("the click drew a caret of its own");
        assert!(
            (back.x - after_two).abs() <= 1.5,
            "the rule is drawn under the pointer that asked for it: {back:?} against {after_two}"
        );
        assert_eq!(key_char(&mut engine, 'X'), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "heXllo",
            "the letter went into the middle of the word"
        );

        // Past the last letter of the line, where a reader reaching beyond the word they can see means
        // the end of it rather than nowhere at all.
        engine.handle_input(&InputEvent::PointerDown {
            x: content.x + content.w - 1.0,
            y: content.y + content.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(
            engine.caret,
            Some(6),
            "clicking past the words lands at the end of them"
        );
        key_char(&mut engine, '!');
        assert_eq!(words_of(&engine, field), "heXllo!");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A note has more than one line to click in, and the pointer is what says which of them. The y of
    /// the click is the y the caret was drawn at on that line, so the line the reader pointed at is the
    /// line the engine is being asked to prove it found.
    #[test]
    fn a_click_in_a_note_lands_on_the_line_the_pointer_is_over() {
        const FORM: &str = "\
            <title>Note</title>\n\
            <style>textarea { display: block; width: 240px; height: 90px }</style>\n\
            <textarea id=\"n\">one\ntwo\nthree</textarea>";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let note = engine
            .element_by_id("n")
            .expect("the page's note is in its document");

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        let end = caret_of(&mut engine).expect("a focused note is given a caret at the end of it");
        key_press(&mut engine, "ArrowUp");
        assert_eq!(engine.caret, Some(7), "the same column, a line up");
        let second = caret_of(&mut engine).expect("a caret on the second line");
        assert!(
            second.y < end.y,
            "one line above the note's last: {second:?} against {end:?}"
        );
        key_press(&mut engine, "ArrowUp");
        let first = caret_of(&mut engine).expect("…and one on the first");
        assert!(
            first.y < second.y,
            "the two lines are drawn a line apart: {first:?} {second:?}"
        );

        assert_eq!(key_press(&mut engine, "Escape"), InputOutcome::Consumed);
        engine.handle_input(&InputEvent::PointerDown {
            x: second.x - 1.0,
            y: second.y + 1.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(
            engine.focus,
            Some(note),
            "the press handed the note the keyboard"
        );
        assert_eq!(
            engine.caret,
            Some(7),
            "and put the caret on the line the pointer stood over, not at the note's end"
        );
        let back = caret_of(&mut engine).expect("the click drew a caret");
        assert!(
            (back.y - second.y).abs() <= 1.0,
            "standing on that line rather than at the top of the box: {back:?} against {second:?}"
        );
        key_char(&mut engine, 'X');
        assert_eq!(
            words_of(&engine, note),
            "one\ntwoX\nthree",
            "the letter joined the line that was clicked and left the others alone"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A password is the field whose shown words are not the words it holds, so it is where measuring
    /// a click against the wrong string would show: a click between two marks has to land between the
    /// two letters those marks stand for.
    #[test]
    fn a_click_in_a_password_counts_the_letters_behind_the_marks() {
        const FORM: &str = "\
            <title>Password</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"pw\" type=\"password\" value=\"abc\">";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let pw = engine
            .element_by_id("pw")
            .expect("the page's password is in its document");
        let content = engine.box_for(pw).expect("a field has a box").content();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "ArrowLeft");
        assert_eq!(engine.caret, Some(2));
        let after_two = caret_of(&mut engine).expect("a caret after two marks").x;
        assert_eq!(key_press(&mut engine, "Escape"), InputOutcome::Consumed);

        engine.handle_input(&InputEvent::PointerDown {
            x: after_two + 0.5,
            y: content.y + content.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(
            engine.caret,
            Some(2),
            "the marks were what got counted, and a mark is one apiece for the letters"
        );
        assert_eq!(key_char(&mut engine, 'X'), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, pw),
            "abXc",
            "the letter went between the two it was clicked"
        );
        assert_eq!(
            frits_layout::control_text(&engine.page.doc, pw).as_deref(),
            Some("••••"),
            "and the page still shows marks rather than the word"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementById('pw').value")
                .ok()
                .as_deref(),
            Some("abXc"),
            "while a page reading the field is still given the letters"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// `readonly` closes a field to writing and not to looking, which is what a click is: the reader
    /// may want to know which of the words they are pointing at, and the caret says. What the field
    /// keeps doing is refusing the letters, however carefully the caret was placed among them.
    #[test]
    fn a_click_on_a_readonly_field_moves_the_caret_and_refuses_the_letters() {
        const FORM: &str = "\
            <title>Readonly</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"r\" value=\"hello\" readonly>";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("r")
            .expect("the page's closed field is in its document");
        let content = engine.box_for(field).expect("a field has a box").content();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "ArrowLeft");
        key_press(&mut engine, "ArrowLeft");
        let at_three = caret_of(&mut engine)
            .expect("the arrows walk about inside it")
            .x;
        assert_eq!(key_press(&mut engine, "Escape"), InputOutcome::Consumed);

        engine.handle_input(&InputEvent::PointerDown {
            x: at_three + 0.5,
            y: content.y + content.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(
            engine.focus,
            Some(field),
            "a closed field takes the keyboard like any other"
        );
        assert_eq!(
            engine.caret,
            Some(3),
            "and takes a caret placed among its words"
        );
        assert_eq!(
            key_char(&mut engine, 'X'),
            InputOutcome::Consumed,
            "the key is still its own"
        );
        assert_eq!(
            words_of(&engine, field),
            "hello",
            "and the words are still the page's"
        );
        assert_eq!(
            engine.caret,
            Some(3),
            "which leaves the caret where the click put it"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A disabled field is nowhere the keyboard can reach, by key or by pointer both: a click that
    /// handed it the keyboard would make a page's `disabled` mean one thing to `Tab` and another to
    /// the mouse.
    #[test]
    fn a_click_on_a_disabled_field_takes_neither_the_keyboard_nor_the_caret() {
        const FORM: &str = "\
            <title>Disabled</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"d\" value=\"hello\" disabled>";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("d")
            .expect("the page's disabled field is in its document");
        let rect = engine
            .box_for(field)
            .expect("a disabled field is still on the page")
            .rect;

        engine.handle_input(&InputEvent::PointerDown {
            x: rect.x + rect.w / 2.0,
            y: rect.y + rect.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(
            engine.focus, None,
            "the press found no keyboard to hand over"
        );
        assert!(caret_of(&mut engine).is_none(), "and so no caret to draw");
        assert_eq!(
            key_char(&mut engine, 'X'),
            InputOutcome::Ignored,
            "and nothing to type into"
        );
        assert_eq!(
            words_of(&engine, field),
            "hello",
            "the words the page wrote are as they were"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A page that takes the press — running a drag of its own, or keeping a pointer off a field it
    /// manages — keeps the caret where it had it as well. Moving the reader's place inside a field the
    /// page has just refused is the engine disagreeing with the page in front of the reader, which is
    /// the same reason a refused press moves no keyboard.
    #[test]
    fn a_page_that_takes_the_press_keeps_the_caret_where_it_was() {
        let page = "\
            <title>Refused</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" value=\"hello\">\n\
            <script>\n\
              document.getElementById('q').addEventListener('mousedown', function (e) {\n\
                e.preventDefault();\n\
                console.log('kept the press');\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        let content = engine.box_for(field).expect("a field has a box").content();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        for _ in 0..3 {
            key_press(&mut engine, "ArrowLeft");
        }
        assert_eq!(engine.caret, Some(2));

        // A press at the end of the field, which is where a click the page let through would have moved
        // the caret to.
        engine.handle_input(&InputEvent::PointerDown {
            x: content.x + content.w - 1.0,
            y: content.y + content.h / 2.0,
            button: 0,
            click_count: 1,
        });
        events.append(&mut engine.pump());
        assert_eq!(
            engine.focus,
            Some(field),
            "the field had the keyboard before and keeps it"
        );
        assert_eq!(
            engine.caret,
            Some(2),
            "and the page kept the caret where it had left it"
        );
        assert!(
            console_of(&events).contains(&"Log: kept the press".to_string()),
            "and said so: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    // -- choosing ----------------------------------------------------------------------------
    //
    // A caret says where a reader is; a choice says which of the words they mean. The two ends of one are
    // the engine's to keep and the painter's to lay behind the letters, and these take the pair through
    // the three ways a reader makes a choice: shift held down, the pointer pulled across the words, and
    // the same place pressed twice.

    /// A key with shift held — how a reader chooses words without reaching for the pointer. A capital
    /// letter arrives the same way from a real shell and is a letter rather than a choice, the engine
    /// telling them apart by whether the key wrote anything; these are the named keys, where shift does
    /// the engine's work.
    fn shift_press(engine: &mut Engine, key: &str) -> InputOutcome {
        engine.handle_input(&InputEvent::Key {
            key: key.to_string(),
            chars: None,
            code: String::new(),
            mods: Modifiers {
                shift: true,
                ..Default::default()
            },
        })
    }

    /// A press, written out in full often enough in this file to be worth a name. `clicks` is the count a
    /// shell keeps of presses in one place, the second of them meaning the word rather than the spot.
    fn press(engine: &mut Engine, x: f32, y: f32, clicks: u8) {
        engine.handle_input(&InputEvent::PointerDown {
            x,
            y,
            button: 0,
            click_count: clicks,
        });
    }

    /// …and the button coming back up, which is where a choice stops growing.
    fn release(engine: &mut Engine, x: f32, y: f32) {
        engine.handle_input(&InputEvent::PointerUp { x, y, button: 0 });
    }

    /// The pointer moving. Whether a button is held is not in the event — the shell sends the same motion
    /// either way — and is the engine's own business, which is what these tests are partly about.
    fn move_to(engine: &mut Engine, x: f32, y: f32) {
        engine.handle_input(&InputEvent::PointerMove { x, y });
    }

    /// What the painter was told to highlight, each with the place it holds in the list, in the order it
    /// will be painted: the rules in the chosen colour, and nothing when nothing is chosen.
    fn highlight_of(engine: &mut Engine) -> Vec<(usize, Rect)> {
        engine.pump();
        engine
            .list
            .as_ref()
            .map(|list| {
                list.items
                    .iter()
                    .enumerate()
                    .filter_map(|(at, item)| match item {
                        PaintItem::Fill { rect, color, .. } if *color == HIGHLIGHT => {
                            Some((at, *rect))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Where a field's letters begin in the list — the place a highlight has to come before, and found
    /// the way the painter finds it: the first run of glyphs standing inside the field's own content box.
    fn first_ink_of(engine: &Engine, area: Rect) -> Option<usize> {
        engine
            .list
            .as_ref()?
            .items
            .iter()
            .position(|item| match item {
                PaintItem::Text(run) => run.quads.first().is_some_and(|quad| {
                    area.contains(quad.dst.x + quad.dst.w / 2.0, quad.dst.y + quad.dst.h / 2.0)
                }),
                _ => false,
            })
    }

    /// Shift and the arrows choose words, and the highlight they leave behind is painted *under* the
    /// letters it marks out — the one thing about a choice a caret has no counterpart for, a rule drawn at
    /// the end of the list covering the very words it was asked to point at.
    #[test]
    fn holding_shift_while_the_arrows_walk_leaves_words_chosen() {
        const FORM: &str = "\
            <title>Chosen</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" value=\"hello\">";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        let content = engine.box_for(field).expect("a field has a box").content();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "Home");
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(0), None),
            "at the start of the word and choosing nothing"
        );

        assert_eq!(
            shift_press(&mut engine, "ArrowRight"),
            InputOutcome::Consumed
        );
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(1), Some(0)),
            "one letter chosen, its beginning held"
        );
        shift_press(&mut engine, "ArrowRight");
        assert_eq!(engine.anchor, Some(0), "held through the next step as well");
        assert_eq!(engine.caret, Some(2), "while the caret walks on");

        let marks = highlight_of(&mut engine);
        assert_eq!(marks.len(), 1, "one line of words is one rule of highlight");
        let (at, mark) = marks[0];
        assert!(
            mark.w > 0.0 && mark.h > 4.0,
            "a rule with letters to stand on: {mark:?}"
        );
        assert!(
            (mark.x - content.x).abs() <= 1.0,
            "beginning where the word begins: {mark:?} against {content:?}"
        );
        let ink = first_ink_of(&engine, content).expect("the field's letters are on the list");
        assert!(
            at < ink,
            "and behind them rather than over them: {at} against {ink}"
        );
        assert!(
            caret_of(&mut engine).is_some(),
            "the caret stands at the end of the choice"
        );

        // And in the pixels of a frame, since a list is not a picture: the highlight colour, in a patch
        // big enough to be the letters it was asked to lie under rather than one antialiased edge.
        let frame = engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(800, 600, 1.0)))
            .expect("a frame")
            .pixels
            .expect("a CPU buffer")
            .rgba;
        let lit = frame
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] == HIGHLIGHT.r && p[1] == HIGHLIGHT.g && p[2] == HIGHLIGHT.b)
            .count();
        assert!(
            lit > 100,
            "the chosen letters stand on highlight: {lit} pixels of it"
        );

        // Further still, with the far end not moving at all — which is what a key held down is for, and
        // what an engine that moved both ends of a choice never manages.
        shift_press(&mut engine, "End");
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(5), Some(0)),
            "the whole of the word"
        );
        let whole = highlight_of(&mut engine);
        assert_eq!(whole.len(), 1);
        assert!(
            whole[0].1.w > mark.w,
            "a wider rule for more words: {:?} against {mark:?}",
            whole[0].1
        );

        // And a plain arrow is the reader saying where they are, which is an end to the choosing.
        key_press(&mut engine, "ArrowLeft");
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(4), None),
            "the caret moved and the choice went with it"
        );
        assert!(
            highlight_of(&mut engine).is_empty(),
            "and the page has stopped showing it"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// What a choice is for: a key works on the whole of it rather than on one letter beside a caret. Both
    /// deletion keys take all of the chosen words, which is the one place the two agree, and a letter
    /// written goes over the top of them.
    #[test]
    fn a_key_works_on_the_whole_of_a_choice() {
        const FORM: &str = "\
            <title>Over</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" value=\"hello\">";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "Home");
        for _ in 0..2 {
            shift_press(&mut engine, "ArrowRight");
        }
        assert_eq!(
            engine.chosen(5),
            Some((0, 2)),
            "the first two letters of the word"
        );
        assert_eq!(key_char(&mut engine, 'X'), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "Xllo",
            "the two that were chosen, gone"
        );
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(1), None),
            "the reader standing after what they wrote"
        );

        key_press(&mut engine, "Home");
        for _ in 0..2 {
            shift_press(&mut engine, "ArrowRight");
        }
        assert_eq!(key_press(&mut engine, "Backspace"), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "lo",
            "the whole choice, not the letter before the caret"
        );
        assert_eq!(
            engine.caret,
            Some(0),
            "and the caret at the place the choice began"
        );

        for _ in 0..3 {
            shift_press(&mut engine, "ArrowRight");
        }
        assert_eq!(
            engine.chosen(2),
            Some((0, 2)),
            "the whole of what the field holds now, and no further than it holds"
        );
        assert_eq!(
            key_press(&mut engine, "Delete"),
            InputOutcome::Consumed,
            "which `Delete` takes as gladly as `Backspace`"
        );
        assert_eq!(words_of(&engine, field), "", "the field emptied of it");
        assert_eq!((engine.caret, engine.anchor), (Some(0), None));

        // With nothing chosen the keys are still the ordinary ones, one letter at a time.
        for ch in ['a', 'b', 'c'] {
            key_char(&mut engine, ch);
        }
        assert_eq!(words_of(&engine, field), "abc");
        assert_eq!(engine.caret, Some(3));
        assert_eq!(key_press(&mut engine, "Backspace"), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "ab",
            "one letter, as it always was"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A press and a pull of the pointer is how most readers choose words: the place the press left the
    /// caret at is the end that holds, so the words between it and wherever the pointer got to are chosen.
    /// Letting go ends the choosing, and a move after that is a pointer moving about the page.
    #[test]
    fn a_drag_across_the_words_takes_them() {
        const FORM: &str = "\
            <title>Dragged</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" value=\"hello world\">";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        let content = engine.box_for(field).expect("a field has a box").content();
        let middle = content.y + content.h / 2.0;

        // Six letters in, taken from where the keyboard's own caret was drawn there. The engine measures a
        // pointer against the same words it measures a caret from, and a drag aimed at a coordinate the
        // caret itself was drawn at is the test that the two agree.
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "Home");
        for _ in 0..6 {
            shift_press(&mut engine, "ArrowRight");
        }
        assert_eq!(
            engine.chosen(11),
            Some((0, 6)),
            "the word and the space after it"
        );
        let six = caret_of(&mut engine).expect("a caret six letters in").x;
        assert_eq!(key_press(&mut engine, "Escape"), InputOutcome::Consumed);

        press(&mut engine, content.x + 0.5, middle, 1);
        assert_eq!(
            engine.focus,
            Some(field),
            "the press handed the field the keyboard"
        );
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(0), None),
            "and put the reader at the start of the words"
        );
        move_to(&mut engine, six - 0.5, middle);
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(6), Some(0)),
            "the pointer walked on and the start stayed"
        );
        let marks = highlight_of(&mut engine);
        assert_eq!(marks.len(), 1, "one rule, the length of the choice");
        assert!(
            marks[0].1.w > 20.0,
            "wide enough to be the word and its space: {:?}",
            marks[0].1
        );

        release(&mut engine, six - 0.5, middle);
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(6), Some(0)),
            "letting go keeps what was chosen"
        );
        move_to(&mut engine, content.x + content.w - 1.0, middle);
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(6), Some(0)),
            "and a pointer moving afterwards chooses nothing further"
        );
        assert_eq!(key_char(&mut engine, 'X'), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "Xworld",
            "the chosen words written over"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A second press in one place means the word rather than the place, which is what a reader who means
    /// a whole word retyped does rather than holding shift through ten letters. The reader's place ends at
    /// the end of the word, where a letter typed next belongs.
    #[test]
    fn a_second_press_in_one_place_takes_the_word() {
        const FORM: &str = "\
            <title>Twice</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" value=\"hello world\">";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        let content = engine.box_for(field).expect("a field has a box").content();
        let middle = content.y + content.h / 2.0;

        // Both words aimed at by the places the engine's own caret was drawn at the ends of them, which is
        // the same round trip a click makes: the word the reader gets is the word the letters were.
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "Home");
        for _ in 0..5 {
            shift_press(&mut engine, "ArrowRight");
        }
        let end_of_first = caret_of(&mut engine)
            .expect("a caret at the end of the first word")
            .x;
        shift_press(&mut engine, "ArrowRight");
        let start_of_second = caret_of(&mut engine)
            .expect("…and at the start of the second")
            .x;

        // Once is the place, twice is the word — which is the only difference the shell's count makes, and
        // worth proving before the word is written over.
        press(&mut engine, start_of_second + 1.0, middle, 1);
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(6), None),
            "one press stands between two letters and chooses nothing"
        );

        press(&mut engine, start_of_second + 1.0, middle, 2);
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(11), Some(6)),
            "the second word, its start held and the reader past its end"
        );
        let marks = highlight_of(&mut engine);
        assert_eq!(marks.len(), 1, "one word is one rule");
        assert_eq!(key_char(&mut engine, 'X'), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "hello X",
            "the word written over, the space left standing"
        );

        // A press at the end of the first word is inside it, which is the word the pointer came out of.
        press(&mut engine, end_of_first - 0.5, middle, 2);
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(5), Some(0)),
            "the first word, whole"
        );
        assert_eq!(key_char(&mut engine, 'Y'), InputOutcome::Consumed);
        assert_eq!(
            words_of(&engine, field),
            "Y X",
            "and this one gone the same way"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A note has more than one line for a choice to lie across, and what gets painted is one rule per line
    /// the choice touches rather than one bar down the side of the note — the lines being counted and
    /// measured the way the caret counts and measures its own.
    #[test]
    fn a_choice_across_a_note_lies_on_every_line_it_touches() {
        const FORM: &str = "\
            <title>Note</title>\n\
            <style>textarea { display: block; width: 240px; height: 90px }</style>\n\
            <textarea id=\"n\">one\ntwo\nthree</textarea>";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let note = engine
            .element_by_id("n")
            .expect("the page's note is in its document");
        let content = engine.box_for(note).expect("a note has a box").content();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        // Three keys to the top of the note: `Home` on a note is its line's beginning, and the keyboard
        // starts a reader at the end of what the note holds.
        key_press(&mut engine, "Home");
        key_press(&mut engine, "ArrowUp");
        key_press(&mut engine, "ArrowUp");
        assert_eq!(engine.caret, Some(0), "the first letter of the first line");

        assert_eq!(
            shift_press(&mut engine, "ArrowDown"),
            InputOutcome::Consumed
        );
        shift_press(&mut engine, "ArrowDown");
        assert_eq!(
            engine.chosen(13),
            Some((0, 8)),
            "two whole lines and the breaks that end them"
        );

        let marks = highlight_of(&mut engine);
        assert_eq!(
            marks.len(),
            2,
            "a rule on each of the two lines, and none for a break"
        );
        let (first, second) = (marks[0].1, marks[1].1);
        assert!(
            second.y > first.y,
            "one under the other: {first:?} against {second:?}"
        );
        assert!(
            (first.x - content.x).abs() <= 1.0 && (second.x - content.x).abs() <= 1.0,
            "both beginning at the left of the note: {first:?} {second:?}"
        );
        assert!(
            first.w > 0.0 && second.w > 0.0,
            "and each as wide as the line it stands on"
        );
        let ink = first_ink_of(&engine, content).expect("the note's letters are on the list");
        assert!(
            marks.iter().all(|(at, _)| *at < ink),
            "every rule behind the words it marks"
        );

        shift_press(&mut engine, "ArrowRight");
        assert_eq!(
            engine.chosen(13),
            Some((0, 9)),
            "the third line touched by a single letter"
        );
        assert_eq!(
            highlight_of(&mut engine).len(),
            3,
            "…and a third rule to show for it"
        );

        key_press(&mut engine, "ArrowUp");
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(5), None),
            "and one arrow with nothing held leaves the reader somewhere and chooses nothing"
        );
        assert!(
            highlight_of(&mut engine).is_empty(),
            "which is what the page shows"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A page that takes the press keeps the choosing with the caret: a page running a widget of its own,
    /// or running a drag of its own, does not want the engine choosing words inside it mid-gesture. The
    /// pointer moves the same either way, so this is the one place the engine's refusal has to be
    /// remembered — until the press it belongs to is over.
    #[test]
    fn a_page_that_takes_the_press_refuses_the_drag_with_it() {
        let page = "\
            <title>Refused</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"q\" value=\"hello\">\n\
            <script>\n\
              document.getElementById('q').addEventListener('mousedown', function (e) {\n\
                e.preventDefault();\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        let content = engine.box_for(field).expect("a field has a box").content();
        let middle = content.y + content.h / 2.0;

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "Home");
        assert_eq!(engine.caret, Some(0), "the reader at the start of the word");

        press(&mut engine, content.x + content.w - 1.0, middle, 1);
        move_to(&mut engine, content.x + 20.0, middle);
        move_to(&mut engine, content.x + 1.0, middle);
        assert_eq!(
            engine.caret,
            Some(0),
            "the refused press moved nothing, and the moves after it move nothing"
        );
        assert_eq!(engine.anchor, None, "and choose nothing either");
        assert!(
            highlight_of(&mut engine).is_empty(),
            "so there is nothing for the page to show"
        );

        // Letting go ends the refusal — but the refusal was of the press, not of the keyboard: shift and an
        // arrow choose the same as they do in a field nobody wrote a handler for.
        release(&mut engine, content.x + 1.0, middle);
        assert_eq!(
            shift_press(&mut engine, "ArrowRight"),
            InputOutcome::Consumed
        );
        assert_eq!(
            (engine.caret, engine.anchor),
            (Some(1), Some(0)),
            "one letter chosen, from the keyboard rather than the pointer"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// `readonly` closes a field to writing and not to choosing, which follows from what the attribute
    /// says: the words are not the reader's to change, and a choice changes nothing.
    #[test]
    fn a_choice_in_a_closed_field_is_shown_and_not_written() {
        const FORM: &str = "\
            <title>Closed</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <input id=\"r\" value=\"hello\" readonly>";
        let dir = workspace(&[("one.html", FORM)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let field = engine
            .element_by_id("r")
            .expect("the page's closed field is in its document");

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        key_press(&mut engine, "Home");
        for _ in 0..3 {
            shift_press(&mut engine, "ArrowRight");
        }
        assert_eq!(
            engine.chosen(5),
            Some((0, 3)),
            "three letters chosen in a field that cannot be written"
        );
        let marks = highlight_of(&mut engine);
        assert_eq!(
            marks.len(),
            1,
            "and shown as chosen, the same as in an open field"
        );

        assert_eq!(
            key_press(&mut engine, "Backspace"),
            InputOutcome::Consumed,
            "the key is still the field's"
        );
        assert_eq!(
            words_of(&engine, field),
            "hello",
            "and the words are still the page's"
        );
        assert_eq!(
            engine.chosen(5),
            Some((0, 3)),
            "which leaves the choice standing where it was, still worth showing"
        );
        assert!(
            !highlight_of(&mut engine).is_empty(),
            "and the page still shows it"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    // -- sending a form ---------------------------------------------------------------------------
    //
    // A field's words are the reader's, and a form is what sends them somewhere. These drive the two ways
    // a reader says "now" — `Enter` in a box, a press of the button — through a real navigation, because
    // the interesting half of a submission is not the gathering of the words but the address they end up
    // written into, and the page that answers it.

    /// `Enter` in a box with one line is the end of the reader's question and the start of the page's
    /// answer: the words go to the address the form names, written into its query.
    #[test]
    fn entering_a_box_sends_its_form_and_the_words_go_as_the_query() {
        const ASK: &str = "\
            <title>Ask</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <form action=\"results.html\"><input id=\"q\" name=\"q\"></form>";
        const ANSWER: &str = "<title>Results</title><p>nothing on it yet</p>";
        let dir = workspace(&[("one.html", ASK), ("results.html", ANSWER)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        for ch in ['r', 'e', 'd', ' ', 'c', 'a', 'r'] {
            key_char(&mut engine, ch);
        }
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Consumed,
            "a box inside a form has an answer for `Enter`, unlike a box loose on a page"
        );
        settle(&mut engine, &mut events);

        let gone = engine.page.url.serialize();
        assert!(
            gone.ends_with("results.html?q=red+car"),
            "the words went as the query, spaces and all: {gone}"
        );
        assert_eq!(
            engine.page_info().title,
            "Results",
            "and the page named is the one that answered"
        );
        assert!(
            saw(
                &events,
                |e| matches!(e, NavEvent::UrlChanged(u) if u.ends_with("q=red+car"))
            ),
            "and the address bar was told where the reader now is: {events:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A pressed button goes with the words it was pressed with: its name and value are added after the
    /// fields, which is how a page with three buttons under one box tells which one the reader meant.
    #[test]
    fn a_pressed_button_goes_with_the_words_it_was_pressed_with() {
        const ASK: &str = "\
            <title>Choose</title>\n\
            <style>input, button { display: block; width: 240px; height: 32px }</style>\n\
            <form>\
              <input id=\"q\" name=\"q\" value=\"cat\">\
              <button id=\"go\" name=\"go\" value=\"search\">Go on</button>\
            </form>";
        let dir = workspace(&[("one.html", ASK)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let button = engine
            .element_by_id("go")
            .expect("the page's button is in its document");
        let rect = engine.box_for(button).expect("a button has a box").rect;
        let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);

        press(&mut engine, x, y, 1);
        assert_eq!(
            engine.focus,
            Some(button),
            "the press handed the button the keyboard as it always does"
        );
        let outcome = engine.handle_input(&InputEvent::PointerUp { x, y, button: 0 });
        let InputOutcome::Navigate(gone) = outcome else {
            panic!("a press of the button that sends a form is a navigation, not {outcome:?}");
        };
        // No `action` was written, which is the page saying "here again" — the same address, out of the
        // words as they stand now.
        assert!(gone.ends_with("one.html?q=cat&go=search"), "{gone}");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Refusing a `submit` is a page taking the whole of what the reader asked for — its own validation,
    /// or a request of its own — and the reader stays exactly where they were, which is the point of the
    /// engine asking before it navigates rather than after.
    #[test]
    fn a_page_that_refuses_the_submission_keeps_the_reader_put() {
        let page = "\
            <title>Held</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <form id=\"f\" action=\"results.html\"><input id=\"q\" name=\"q\" value=\"cat\"></form>\n\
            <script>\n\
              document.getElementById('f').addEventListener('submit', function (e) {\n\
                e.preventDefault();\n\
                console.log('held the words back');\n\
              });\n\
            </script>";
        let dir = workspace(&[
            ("one.html", page),
            ("results.html", "<title>Results</title>"),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Consumed,
            "the key is still the field's, refusal and all"
        );
        settle(&mut engine, &mut events);

        assert!(
            engine.page.url.serialize().ends_with("one.html"),
            "the reader did not go anywhere: {}",
            engine.page.url.serialize()
        );
        assert_eq!(
            engine.page_info().title,
            "Held",
            "the page they were on is still the page they are on"
        );
        assert!(
            console_of(&events).contains(&"Log: held the words back".to_string()),
            "and the page is the one that said so: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A `post` form has no answer here, and the honest version of that is the reader staying where they
    /// were with the key handed back: a page that arrived at the action with none of its words on it
    /// would look like a broken form rather than an unfinished engine.
    #[test]
    fn a_form_that_posts_is_left_alone() {
        const ASK: &str = "\
            <title>Posting</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <form action=\"results.html\" method=\"post\"><input id=\"q\" name=\"q\" value=\"cat\"></form>";
        let dir = workspace(&[
            ("one.html", ASK),
            ("results.html", "<title>Results</title>"),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Ignored,
            "the engine has no way to carry the words and says so by handing the key back"
        );
        settle(&mut engine, &mut events);
        assert!(
            engine.page.url.serialize().ends_with("one.html"),
            "the reader stayed put"
        );
        assert_eq!(engine.page_info().title, "Posting");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Two boxes and no button is the page not having said which of its answers the reader meant to send,
    /// so `Enter` in either of them stays the dead key it has always been. HTML's rule, and the reason a
    /// search page with a lone box behaves differently from a settings page with six.
    #[test]
    fn two_boxes_and_no_button_leave_enter_unanswered() {
        const ASK: &str = "\
            <title>Two</title>\n\
            <style>input { display: block; width: 240px; height: 32px }</style>\n\
            <form action=\"results.html\">\
              <input id=\"a\" name=\"a\" value=\"one\">\
              <input id=\"b\" name=\"b\" value=\"two\">\
            </form>";
        let dir = workspace(&[
            ("one.html", ASK),
            ("results.html", "<title>Results</title>"),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();

        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Ignored,
            "the first box"
        );
        assert_eq!(key_press(&mut engine, "Tab"), InputOutcome::Consumed);
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Ignored,
            "and the second box alike"
        );
        settle(&mut engine, &mut events);
        assert!(
            engine.page.url.serialize().ends_with("one.html"),
            "nothing was guessed at"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A `<button>` with no form around it is a page's own control — a thing a page's script listens for
    /// and acts on itself — and a press of one is a click and nothing more.
    #[test]
    fn a_button_outside_every_form_is_only_a_button() {
        const ASK: &str = "\
            <title>Loose</title>\n\
            <style>button { display: block; width: 240px; height: 32px }</style>\n\
            <button id=\"go\" name=\"go\" value=\"search\">Go on</button>";
        let dir = workspace(&[("one.html", ASK)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let button = engine
            .element_by_id("go")
            .expect("the page's button is in its document");
        let rect = engine.box_for(button).expect("a button has a box").rect;
        let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);

        press(&mut engine, x, y, 1);
        let outcome = engine.handle_input(&InputEvent::PointerUp { x, y, button: 0 });
        assert!(
            !matches!(outcome, InputOutcome::Navigate(_)),
            "no form, no address: {outcome:?}"
        );
        settle(&mut engine, &mut events);
        assert_eq!(
            engine.page_info().title,
            "Loose",
            "and the reader is still on the page they pressed on"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The other half of that: a `<button>` written outside the `<form>` it names sends that form all the
    /// same, which is how a page with its box up in a header and its submit at the foot of the card still
    /// has one answer to send. What goes is the form's controls in the order the document holds them,
    /// whichever side of the `<form>` tag each was written on — and nothing at all for a control whose name
    /// matched no form, which belongs to none.
    #[test]
    fn a_button_written_outside_a_form_sends_it_by_name() {
        const ASK: &str = "\
            <title>Card</title>\n\
            <style>input, button { display: block; width: 240px; height: 32px }</style>\n\
            <form id=\"card\" action=\"results.html\">\
              <input id=\"q\" name=\"q\" value=\"cat\">\
              <input id=\"stray\" name=\"stray\" value=\"nowhere\" form=\"nope\">\
            </form>\n\
            <input id=\"extra\" name=\"extra\" value=\"3\" form=\"card\">\n\
            <footer><button id=\"go\" name=\"go\" value=\"Send\" form=\"card\">Send the card</button></footer>";
        const ANSWER: &str = "<title>Results</title><p>here is what was asked</p>";
        let dir = workspace(&[("one.html", ASK), ("results.html", ANSWER)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let button = engine
            .element_by_id("go")
            .expect("the button outside the form is in its document");

        let outcome = click_at(&mut engine, button);
        let InputOutcome::Navigate(gone) = outcome else {
            panic!("a press of the button that names a form is a navigation, not {outcome:?}");
        };
        assert!(
            gone.ends_with("results.html?q=cat&extra=3&go=Send"),
            "the field inside, the one that joined by name, then the button; nothing for the stray: {gone}"
        );
        settle(&mut engine, &mut events);
        assert_eq!(
            engine.page_info().title,
            "Results",
            "and the page named is the one that answered"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// `Enter` in a box stands for the form's first button wherever the page wrote it, so a form whose
    /// submit stands outside its own tag is still sent from a box inside it, button and all.
    #[test]
    fn entering_a_box_means_the_button_written_outside_the_form() {
        const ASK: &str = "\
            <title>Card</title>\n\
            <style>input, button { display: block; width: 240px; height: 32px }</style>\n\
            <form id=\"card\" action=\"results.html\"><input id=\"q\" name=\"q\"></form>\n\
            <button id=\"go\" name=\"go\" value=\"Send\" form=\"card\">Send</button>";
        const ANSWER: &str = "<title>Results</title><p>here is what was asked</p>";
        let dir = workspace(&[("one.html", ASK), ("results.html", ANSWER)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();

        assert_eq!(
            key_press(&mut engine, "Tab"),
            InputOutcome::Consumed,
            "the keyboard reaches the box"
        );
        for ch in ['m', 'a', 'r', 's'] {
            key_char(&mut engine, ch);
        }
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Consumed,
            "the box sends, though the button it means is not inside the form"
        );
        settle(&mut engine, &mut events);
        let gone = engine.page.url.serialize();
        assert!(
            gone.ends_with("results.html?q=mars&go=Send"),
            "the button's words went with it: {gone}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Whether a box stands settled, read out of the document — the one place the painter, the cascade and
    /// the form all read it from, so a test that reads it here reads what they read.
    fn settled(engine: &Engine, node: NodeId) -> bool {
        form::is_settled(&engine.page.doc, node)
    }

    /// The page as pixels, with whatever the last press did to it already run through the passes.
    fn frame_of(engine: &mut Engine) -> Vec<u8> {
        engine.pump();
        engine
            .snapshot(FrameTarget::Cpu(PixelVec::blank(200, 120, 1.0)))
            .expect("a CPU frame is what this engine can paint")
            .pixels
            .expect("the buffer this target asks for")
            .rgba
    }

    /// A box a reader settles is an answer the page gets: the ticked box goes with the words of its form,
    /// and the one nobody touched is not on the address at all — not `off`, not empty, just not asked about.
    #[test]
    fn a_ticked_box_goes_with_the_words_of_the_form() {
        const ASK: &str = "\
            <title>Choose</title>\n\
            <style>input, button { display: block; height: 24px }</style>\n\
            <form action=\"results.html\">\
              <input id=\"q\" name=\"q\" value=\"cat\">\
              <input id=\"a\" type=\"checkbox\" name=\"a\">\
              <input id=\"b\" type=\"checkbox\" name=\"b\">\
              <button id=\"go\">Go on</button>\
            </form>";
        let dir = workspace(&[
            ("one.html", ASK),
            ("results.html", "<title>Results</title>"),
        ]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let agree = engine
            .element_by_id("a")
            .expect("the page's first box is in its document");
        let button = engine.element_by_id("go").expect("and so is its button");

        assert_eq!(
            click_at(&mut engine, agree),
            InputOutcome::Consumed,
            "the press settled the box"
        );
        assert!(settled(&engine, agree), "and the document knows it");
        let outcome = click_at(&mut engine, button);
        let InputOutcome::Navigate(gone) = outcome else {
            panic!("a button under a ticked box still sends its form, not {outcome:?}");
        };
        assert!(
            gone.ends_with("results.html?q=cat&a=on"),
            "the words the page wrote, then the box the reader ticked, and nothing for the one they \
             passed by: {gone}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The tick is drawn, which is the whole of what a reader has to go by: a box that settles without
    /// changing its face is a box nobody can check before sending. The two frames compared are both wearing
    /// the ring the press left on the box, so what is between them is the mark and nothing else.
    #[test]
    fn a_settled_box_looks_settled() {
        const PAGE: &str = "\
            <title>Box</title>\n\
            <style>input { display: block; width: 24px; height: 24px }</style>\n\
            <input id=\"c\" type=\"checkbox\" name=\"c\">";
        let dir = workspace(&[("one.html", PAGE)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let box_ = engine
            .element_by_id("c")
            .expect("the page's one box is in its document");

        click_at(&mut engine, box_);
        let ticked = frame_of(&mut engine);
        click_at(&mut engine, box_);
        let empty = frame_of(&mut engine);
        assert_ne!(
            ticked, empty,
            "a ticked box is not the same picture as an empty one"
        );
        click_at(&mut engine, box_);
        assert_eq!(
            ticked,
            frame_of(&mut engine),
            "and the tick that comes back is the same tick"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A radio group is one question rather than three, and the sending says so: whichever button the
    /// reader settled last is the one the page is told about, the others having lost their marks when it
    /// took its own.
    #[test]
    fn one_radio_of_a_group_is_sent_and_the_rest_are_not() {
        const ASK: &str = "\
            <title>Size</title>\n\
            <style>input, button { display: block; height: 24px }</style>\n\
            <form action=\"results.html\">\
              <input id=\"s\" type=\"radio\" name=\"size\" value=\"s\">\
              <input id=\"m\" type=\"radio\" name=\"size\" value=\"m\" checked>\
              <button id=\"go\">Go on</button>\
            </form>";
        let dir = workspace(&[
            ("one.html", ASK),
            ("results.html", "<title>Results</title>"),
        ]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let small = engine
            .element_by_id("s")
            .expect("the page's first answer is in its document");
        let middle = engine
            .element_by_id("m")
            .expect("and so is the one the page chose");
        let button = engine.element_by_id("go").expect("and so is its button");

        assert!(
            settled(&engine, middle),
            "the page came with an answer already chosen"
        );
        assert_eq!(click_at(&mut engine, small), InputOutcome::Consumed);
        assert!(settled(&engine, small), "the reader chose another");
        assert!(
            !settled(&engine, middle),
            "and the first choice went away with it"
        );
        let outcome = click_at(&mut engine, button);
        let InputOutcome::Navigate(gone) = outcome else {
            panic!("the group is still a form's control, not {outcome:?}");
        };
        assert!(
            gone.ends_with("results.html?size=s"),
            "one answer to one question: {gone}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A box tells the page twice, in HTML's own order: `input` that the state moved, then `change` that
    /// the reader has done moving it. A page validating on the one and a page sending itself on the other
    /// are the same page's work, and both have to be told.
    #[test]
    fn a_settled_box_is_told_twice_and_in_order() {
        let page = "\
            <title>Told</title>\n\
            <style>input { display: block; height: 24px }</style>\n\
            <script>\n\
              var box_ = document.querySelector('input');\n\
              box_.addEventListener('input', function () { console.log('input'); });\n\
              box_.addEventListener('change', function () { console.log('change'); });\n\
            </script>\n\
            <input id=\"c\" type=\"checkbox\" name=\"c\">";
        let dir = workspace(&[("one.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let box_ = engine
            .element_by_id("c")
            .expect("the page's one box is in its document");

        click_at(&mut engine, box_);
        settle(&mut engine, &mut events);
        let lines = console_of(&events);
        let at = lines
            .iter()
            .position(|line| line == "Log: input")
            .unwrap_or_else(|| panic!("the page was not told the box moved: {lines:?}"));
        assert_eq!(
            lines.get(at + 1),
            Some(&"Log: change".to_string()),
            "and then told the reader had finished: {lines:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// What a page reads of a box is the mark the document holds, and it holds it before the page is told:
    /// both of the tellings a settling has find the tick already on the element the event names, and a
    /// second look finds the same. A box that went on answering as the page was written would tell a page
    /// its reader had settled nothing — and a radio group shows what writing first buys, one press moving
    /// the mark of two boxes the page is told about once.
    #[test]
    fn a_page_reads_the_mark_its_box_now_wears() {
        const PAGE: &str = "\
            <title>Mark</title>\n\
            <style>input { display: block; height: 24px }</style>\n\
            <input id=\"box\" type=\"checkbox\" name=\"box\">\n\
            <input id=\"s\" type=\"radio\" name=\"size\" value=\"s\" checked>\n\
            <input id=\"m\" type=\"radio\" name=\"size\" value=\"m\">\n\
            <p id=\"plain\">not a box</p>\n\
            <script>\n\
              document.getElementById('box').addEventListener('input', function (e) {\n\
                console.log('input ' + e.target.checked);\n\
              });\n\
              document.getElementById('box').addEventListener('change', function (e) {\n\
                console.log('change ' + e.target.checked\n\
                          + ' read ' + document.getElementById('box').checked);\n\
              });\n\
              document.getElementById('m').addEventListener('change', function (e) {\n\
                console.log('stands ' + e.target.checked\n\
                          + ' left behind ' + document.getElementById('s').checked);\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", PAGE)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let box_ = engine
            .element_by_id("box")
            .expect("the page's box is in its document");
        let middle = engine
            .element_by_id("m")
            .expect("and so is the answer nobody chose");
        let reads = |engine: &mut Engine| {
            engine
                .evaluate(
                    "[document.getElementById('box').checked, \
                     document.getElementById('s').checked, \
                     document.getElementById('m').checked].join('|')",
                )
                .ok()
                .as_deref()
                .unwrap_or_default()
                .to_string()
        };

        // Before a reader has touched anything, the marks are the ones the page was written with, and a
        // paragraph beside the boxes has no such thing to answer.
        assert_eq!(
            reads(&mut engine),
            "false|true|false",
            "the tick the page wrote and nothing else"
        );
        assert_eq!(
            engine
                .evaluate("String(document.getElementById('plain').checked)")
                .ok()
                .as_deref(),
            Some("undefined"),
            "a paragraph has nothing to settle and answers nothing"
        );

        // The reader ticks the box. Both tellings come with the mark already written, the `input` reading
        // it off the event and the `change` reading it out of the document again.
        click_at(&mut engine, box_);
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec![
                "Log: input true".to_string(),
                "Log: change true read true".to_string()
            ],
            "a page listening for either settling reads the box as the reader left it"
        );
        assert_eq!(
            reads(&mut engine),
            "true|true|false",
            "and it is still what the page reads once the telling is over"
        );

        // The same box pressed again: the mark comes off, and the answer comes off with it rather than
        // staying as the first telling left it.
        events.clear();
        click_at(&mut engine, box_);
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec![
                "Log: input false".to_string(),
                "Log: change false read false".to_string()
            ],
            "an unticking is told with an unticked box"
        );

        // One radio taking the group's mark is two boxes moving and one telling: the box the reader pressed
        // answers true and the one the page wrote settled answers false, both heard in the same breath.
        events.clear();
        click_at(&mut engine, middle);
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec!["Log: stands true left behind false".to_string()],
            "one radio is told of its own mark and of the one that moved away from it, the group being one \
             question the document holds the answer to"
        );
        assert_eq!(
            reads(&mut engine),
            "false|false|true",
            "and the group stands where the reader left it"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A page that takes the press keeps the box exactly as it was: refusing a click is refusing what the
    /// engine was about to do about that click, and settling the box is precisely that.
    #[test]
    fn a_page_that_refuses_the_press_keeps_the_box_as_it_was() {
        let page = "\
            <title>Held</title>\n\
            <style>input { display: block; height: 24px }</style>\n\
            <script>\n\
              document.querySelector('input').addEventListener('click', function (e) {\n\
                e.preventDefault();\n\
                console.log('the page will settle this itself');\n\
              });\n\
            </script>\n\
            <input id=\"c\" type=\"checkbox\" name=\"c\">";
        let dir = workspace(&[("one.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let box_ = engine
            .element_by_id("c")
            .expect("the page's one box is in its document");

        assert_eq!(
            click_at(&mut engine, box_),
            InputOutcome::Consumed,
            "the page took the press"
        );
        settle(&mut engine, &mut events);
        assert!(
            !settled(&engine, box_),
            "and the box is where the page left it"
        );
        assert!(
            console_of(&events).contains(&"Log: the page will settle this itself".to_string()),
            "so it is the page that has to say so: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// `Tab` to a box and `Space` on it is how a reader with no pointer settles one — the single key a box
    /// takes, a checkbox having no words to write and no caret to move.
    #[test]
    fn the_keyboard_settles_the_box_it_is_on() {
        const PAGE: &str = "\
            <title>Keyboard</title>\n\
            <style>input { display: block; height: 24px }</style>\n\
            <input id=\"c\" type=\"checkbox\" name=\"c\">";
        let dir = workspace(&[("one.html", PAGE)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let box_ = engine
            .element_by_id("c")
            .expect("the page's one box is in its document");

        assert_eq!(
            key_press(&mut engine, "Tab"),
            InputOutcome::Consumed,
            "the ring comes to the box"
        );
        assert_eq!(
            key_press(&mut engine, " "),
            InputOutcome::Consumed,
            "the space is the box's"
        );
        assert!(settled(&engine, box_), "and it settled the box");
        assert_eq!(
            key_press(&mut engine, " "),
            InputOutcome::Consumed,
            "so is the next space"
        );
        assert!(!settled(&engine, box_), "which un-ticked it");
        assert_eq!(
            key_press(&mut engine, "x"),
            InputOutcome::Ignored,
            "a box takes no characters"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The word beside a box is a second way of settling it: a press of a `<label>` settles the box its
    /// `for` names, a press of the words a label holds settles the box written inside it, and the tellings go
    /// to the box — the control the page wrote its listeners on — with the marks reaching the address the
    /// form sends to.
    #[test]
    fn the_word_beside_a_box_ticks_it() {
        let page = "\
            <title>Agree</title>\n\
            <style>#a, button { display: block; height: 24px }\n\
                    label { display: block; width: 220px }</style>\n\
            <form action=\"results.html\">\
              <label id=\"word\" for=\"a\">I agree to every term of this page, all of them</label>\
              <input id=\"a\" type=\"checkbox\" name=\"a\">\
              <label id=\"inside\">Red is the colour I like best of the ones offered here \
                <input id=\"b\" type=\"radio\" name=\"b\" value=\"red\"></label>\
              <button id=\"go\">Go on</button>\
            </form>\
            <script>\n\
              document.getElementById('a').addEventListener('change', function () {\n\
                console.log('the reader agreed');\n\
              });\n\
            </script>";
        let dir = workspace(&[
            ("one.html", page),
            ("results.html", "<title>Results</title>"),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let word = engine
            .element_by_id("word")
            .expect("the page's word is in its document");
        let agree = engine
            .element_by_id("a")
            .expect("and so is the box it names");
        let inside = engine
            .element_by_id("inside")
            .expect("and the word that holds a box");
        let red = engine
            .element_by_id("b")
            .expect("and the box held inside it");
        let button = engine
            .element_by_id("go")
            .expect("and so is the form's button");

        assert_eq!(
            click_at(&mut engine, word),
            InputOutcome::Consumed,
            "a press of the word is a press of the box it was written for"
        );
        settle(&mut engine, &mut events);
        assert!(
            settled(&engine, agree),
            "and the mark is on the box, not on the word"
        );
        assert!(
            console_of(&events).contains(&"Log: the reader agreed".to_string()),
            "the box is what the page is told about: {:?}",
            console_of(&events)
        );
        assert_eq!(
            engine.focus,
            Some(agree),
            "and the box a word settled has the keyboard now"
        );

        // The premise of the press that follows: the pointer is among the words, and not on the little box
        // the label holds — a press landing on the box would settle it by the box's own route and prove
        // nothing about the word beside it.
        let words = engine
            .box_for(inside)
            .expect("the word was given a box")
            .rect;
        let held = engine
            .box_for(red)
            .expect("and so was the box held among it")
            .rect;
        assert!(
            !held.contains(words.x + words.w / 2.0, words.y + words.h / 2.0),
            "the press that follows lands among the words, not on the box written among them"
        );

        click_at(&mut engine, inside);
        assert!(
            settled(&engine, red),
            "a label holding a box is the same press on the box inside it"
        );

        let outcome = click_at(&mut engine, button);
        let InputOutcome::Navigate(gone) = outcome else {
            panic!("a form whose boxes were settled by their words still sends, not {outcome:?}");
        };
        assert!(
            gone.ends_with("results.html?a=on&b=red"),
            "both answers are on the address: {gone}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A box written inside the label that speaks for it answers for itself when it is the thing the pointer
    /// landed on — the chain carries the box and the label around it, and the settling is one settling. Two
    /// would be a box that refuses to be ticked, the second settling taking back the first.
    #[test]
    fn a_box_pressed_inside_its_label_is_settled_once() {
        let page = "\
            <title>Once</title>\n\
            <style>label { display: block } input { width: 24px; height: 24px }</style>\
            <label id=\"l\"><input id=\"c\" type=\"checkbox\" name=\"c\"> and I said so</label>\
            <script>\n\
              document.getElementById('c').addEventListener('change', function () {\n\
                console.log('told');\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let box_ = engine
            .element_by_id("c")
            .expect("the page's one box is in its document");

        assert_eq!(
            click_at(&mut engine, box_),
            InputOutcome::Consumed,
            "the box is what was pressed"
        );
        settle(&mut engine, &mut events);
        assert!(
            settled(&engine, box_),
            "and it stands ticked, not ticked and un-ticked again"
        );
        let told = console_of(&events)
            .iter()
            .filter(|line| *line == "Log: told")
            .count();
        assert_eq!(
            told,
            1,
            "one settling is told once: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A tick is a change to the document and not only a mark on it: the cascade answers `:checked` out of
    /// the document, and a page that wrote a rule for a ticked box has to find it wearing that style the
    /// moment the reader ticks it — which happens only because settling a box tells the cascade that the
    /// document it compares has moved.
    #[test]
    fn a_page_that_styled_a_ticked_box_finds_it_ticked() {
        let page = "\
            <title>Styled</title>\n\
            <style>input { display: block; width: 24px; height: 24px }\n\
                    input:checked { background-color: rgb(200, 0, 0) }</style>\n\
            <input id=\"c\" type=\"checkbox\" name=\"c\">";
        let dir = workspace(&[("one.html", page)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let box_ = engine
            .element_by_id("c")
            .expect("the page's one box is in its document");
        let ground = |engine: &mut Engine| {
            engine.pump();
            engine
                .box_for(box_)
                .and_then(|b| b.style.clone())
                .map(|s| s.background_color)
        };

        assert_ne!(
            ground(&mut engine),
            Some(Color::rgb(200, 0, 0)),
            "untouched, the page's own rule is not answering"
        );
        click_at(&mut engine, box_);
        assert_eq!(
            ground(&mut engine),
            Some(Color::rgb(200, 0, 0)),
            "ticked, it is"
        );
        click_at(&mut engine, box_);
        assert_ne!(
            ground(&mut engine),
            Some(Color::rgb(200, 0, 0)),
            "and un-ticked, it stops answering"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Where a `<select>` stands, read out of the document — the one place the cascade, the painter and the
    /// form all read it from, so a test that reads it here reads what they read.
    fn stands_at(engine: &Engine, select: NodeId) -> Option<NodeId> {
        form::chosen(&engine.page.doc, select)
    }

    /// A `<select>` is a list on the page, and a press of one of its options is the choosing of it: the
    /// option takes the mark the others wore, the select takes the keyboard, and the value of the option it
    /// stands at is what the form sends.
    #[test]
    fn a_press_of_an_option_chooses_it_and_sends_it() {
        const ASK: &str = "\
            <title>Choose</title>\n\
            <style>select, button { display: block }\n\
                    option { height: 20px }</style>\n\
            <form action=\"results.html\">\
              <select id=\"size\" name=\"size\">\
                <option id=\"s\" value=\"s\">Small</option>\
                <option id=\"m\" value=\"m\">Medium</option>\
              </select>\
              <button id=\"go\">Go on</button>\
            </form>";
        let dir = workspace(&[
            ("one.html", ASK),
            ("results.html", "<title>Results</title>"),
        ]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let select = engine
            .element_by_id("size")
            .expect("the page's select is in its document");
        let first = engine
            .element_by_id("s")
            .expect("the page's first option is in its document");
        let middle = engine.element_by_id("m").expect("and so is its second");
        let button = engine.element_by_id("go").expect("and so is its button");

        assert_eq!(
            stands_at(&engine, select),
            Some(first),
            "nothing written `selected`, so the select came standing at its first option"
        );
        assert_eq!(
            click_at(&mut engine, middle),
            InputOutcome::Consumed,
            "the press chose the option"
        );
        assert_eq!(
            stands_at(&engine, select),
            Some(middle),
            "and the select stands there now"
        );
        assert_eq!(
            engine.focus,
            Some(select),
            "the keyboard came with the choice"
        );
        let outcome = click_at(&mut engine, button);
        let InputOutcome::Navigate(gone) = outcome else {
            panic!("a select with an answer in it sends its form, not {outcome:?}");
        };
        assert!(
            gone.ends_with("results.html?size=m"),
            "the option's value, not its word: {gone}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A select with the keyboard answers the arrows and `Home`/`End` by moving the option it stands at —
    /// stepping over the options the page closed, stopping at the ends of the list, and taking the key off
    /// the window even where it cannot move. What it does is told to the select, the control the page wrote
    /// its listener on, and not to the option that wore the mark.
    #[test]
    fn the_keyboard_walks_a_select_that_has_it() {
        let page = "\
            <title>Keyboard</title>\n\
            <style>select { display: block }\n\
                    option { height: 20px }</style>\n\
            <select id=\"n\" name=\"n\">\
              <option id=\"a\" value=\"a\">One</option>\
              <option id=\"b\" value=\"b\" disabled>Two</option>\
              <option id=\"c\" value=\"c\">Three</option>\
            </select>\n\
            <script>\n\
              document.getElementById('n').addEventListener('change', function () {\n\
                console.log('the reader chose');\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let select = engine
            .element_by_id("n")
            .expect("the page's select is in its document");
        let first = engine
            .element_by_id("a")
            .expect("the page's first option is in its document");
        let shut = engine
            .element_by_id("b")
            .expect("and the one the page closed");
        let last = engine.element_by_id("c").expect("and its last");

        assert_eq!(
            key_press(&mut engine, "Tab"),
            InputOutcome::Consumed,
            "the ring comes to the select"
        );
        assert_eq!(
            key_press(&mut engine, "ArrowDown"),
            InputOutcome::Consumed,
            "the arrow is the select's"
        );
        assert_eq!(
            stands_at(&engine, select),
            Some(last),
            "the closed option was stepped over"
        );
        assert_eq!(
            key_press(&mut engine, "ArrowDown"),
            InputOutcome::Consumed,
            "pressing on at the end of the list is still the select's key, not the window's scroll"
        );
        assert_eq!(
            stands_at(&engine, select),
            Some(last),
            "the end of a list is a wall, not a loop"
        );
        assert_ne!(
            stands_at(&engine, select),
            Some(shut),
            "an option the page closed is not on offer"
        );
        assert_eq!(key_press(&mut engine, "Home"), InputOutcome::Consumed);
        assert_eq!(
            stands_at(&engine, select),
            Some(first),
            "`Home` is the beginning of the list"
        );
        assert_eq!(
            key_press(&mut engine, "x"),
            InputOutcome::Ignored,
            "a select takes no characters"
        );
        events.append(&mut engine.pump());
        let told = console_of(&events);
        assert_eq!(
            told.iter()
                .filter(|line| line.as_str() == "Log: the reader chose")
                .count(),
            2,
            "twice the choice moved and twice the select was told: {told:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The option a select stands at is drawn as the one it stands at: the user-agent sheet marks it, and a
    /// press moves the mark along with the choice and leaves nothing behind. Where the list stands is the
    /// reader's own check before they send it, and a list that shows nothing has nothing to check.
    #[test]
    fn the_option_a_select_stands_at_is_the_one_that_wears_the_mark() {
        const PAGE: &str = "\
            <title>Mark</title>\n\
            <style>select { display: block }\n\
                    option { height: 20px }</style>\n\
            <select id=\"n\" name=\"n\">\
              <option id=\"a\" value=\"a\">One</option>\
              <option id=\"b\" value=\"b\">Two</option>\
            </select>";
        let dir = workspace(&[("one.html", PAGE)]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let first = engine
            .element_by_id("a")
            .expect("the page's first option is in its document");
        let second = engine.element_by_id("b").expect("and so is its second");
        let chosen = Color::rgb(173, 214, 245);

        let wears_it = |engine: &mut Engine, option: NodeId| {
            engine.pump();
            let row = engine
                .box_for(option)
                .expect("the option was given a box")
                .content();
            engine
                .list
                .as_ref()
                .expect("the page was listed")
                .items
                .iter()
                .any(|it| {
                    matches!(it, PaintItem::Fill { rect, color, .. }
                    if *color == chosen && rect.intersect(&row).is_some())
                })
        };

        assert!(
            wears_it(&mut engine, first),
            "the select came standing at its first option"
        );
        assert!(
            !wears_it(&mut engine, second),
            "and its other option wears nothing"
        );
        click_at(&mut engine, second);
        assert!(
            wears_it(&mut engine, second),
            "a press carries the mark along with the choice"
        );
        assert!(
            !wears_it(&mut engine, first),
            "and takes it off the option it was left on"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// What a page reads of a `<select>` is the answer the form would send, and it is read after the reader
    /// has moved it rather than as the page was written: the `change` finds the new option's words on the
    /// element the event names, and a second look finds the same. A select that kept answering with the
    /// option the page was written with would tell a page its reader had chosen nothing.
    #[test]
    fn a_page_reads_the_option_its_select_now_stands_at() {
        const PAGE: &str = "\
            <title>Read</title>\n\
            <style>select { display: block }\n\
                    option { height: 20px }</style>\n\
            <select id=\"size\" name=\"size\">\
              <option id=\"s\" value=\"s\">Small</option>\
              <option id=\"m\" value=\"m\">Medium</option>\
            </select>\n\
            <script>\n\
              document.getElementById('size').addEventListener('change', function (e) {\n\
                var s = document.getElementById('size');\n\
                console.log('stands at ' + e.target.value + ' read ' + s.value);\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", PAGE)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let middle = engine
            .element_by_id("m")
            .expect("the page's second option is in its document");

        assert_eq!(
            engine
                .evaluate("document.getElementById('size').value")
                .ok()
                .as_deref(),
            Some("s"),
            "before the reader touches it, a select answers with the option it came standing at"
        );
        click_at(&mut engine, middle);
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec!["Log: stands at m read m".to_string()],
            "the handler written on the select finds the choice the document holds by then, both through \
             the event and through the element it looks out again"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementById('size').value")
                .ok()
                .as_deref(),
            Some("m"),
            "and it is still what the page reads once the telling is over"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The list a select offers a page is the list the engine paints and steps the keyboard down, and in a
    /// real document the engine has already written where the select stands before a page asks: a page that
    /// marks none of its options still finds its first one standing there, marked. A press then moves the
    /// place, the answer and the mark together, which is what a page counting or walking the list needs —
    /// three tellings of one choice, and no way for a page to be told two different ones.
    #[test]
    fn a_page_reads_the_list_its_select_stands_in() {
        const PAGE: &str = "\
            <title>List</title>\n\
            <style>select { display: block }\n\
                    option { height: 20px }</style>\n\
            <select id=\"size\" name=\"size\">\
              <option id=\"s\">Small</option>\
              <optgroup label=\"big\">\
                <option id=\"m\" value=\"m\">Medium</option>\
                <option id=\"l\" value=\"l\">Large</option>\
              </optgroup>\
            </select>\n\
            <script>\n\
              document.getElementById('size').addEventListener('change', function (e) {\n\
                var s = e.target;\n\
                console.log('at ' + s.selectedIndex + ' of ' + s.options.length\n\
                          + ' named ' + s.options[s.selectedIndex].textContent);\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", PAGE)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let list = "document.getElementById('size')";
        // One line of script per question, every expression of the same select, joined into one answer the
        // assertion can read whole.
        let asks = |what: &[&str]| {
            let each: Vec<String> = what.iter().map(|one| format!("{list}.{one}")).collect();
            format!("[{}].join('|')", each.join(", "))
        };

        assert_eq!(
            engine
                .evaluate(&asks(&[
                    "options.length",
                    "selectedIndex",
                    "options[0].selected",
                    "options[1].selected",
                    "value",
                ]))
                .ok()
                .as_deref(),
            Some("3|0|true|false|Small"),
            "the group's options are the select's own so a page counts three, and the select came standing \
             at its first option — the engine wrote that mark in when the document arrived, so asking the \
             select and asking its first option answer the same question the same way"
        );

        let large = engine
            .element_by_id("l")
            .expect("the page's last option is in its document");
        click_at(&mut engine, large);
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec!["Log: at 2 of 3 named Large".to_string()],
            "the handler written on the select finds the choice the document holds by then, in the list as \
             well as in the answer"
        );
        assert_eq!(
            engine
                .evaluate(&asks(&[
                    "selectedIndex",
                    "value",
                    "options[0].selected",
                    "options[2].selected",
                ]))
                .ok()
                .as_deref(),
            Some("2|l|false|true"),
            "and afterwards the place has moved to the option the reader pressed, the answer is that \
             option's, and the mark has come off the one it was on and on to this one"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A field keeps more than the words it holds: a reader stands somewhere among them, and with shift held
    /// or the pointer dragged they mean a stretch of them. The engine has known both of those all along — it
    /// draws the caret and lays the choice behind the letters — but a page could read the words and no more
    /// than that, so a search box could not tell a whole word from three letters of one. The two ends of the
    /// reader's place now cross with the words, and a page watching a field sees what they are pointing at.
    #[test]
    fn a_page_reads_where_the_reader_stands_and_what_they_chose() {
        const PAGE: &str = "\
            <title>Fields</title>\n\
            <style>input, textarea { display: block; width: 300px }</style>\n\
            <input id=\"q\" name=\"q\" value=\"search terms\">\n\
            <textarea id=\"note\" name=\"note\">a note</textarea>\n\
            <input id=\"box\" name=\"box\" type=\"checkbox\" value=\"on\">\n\
            <p id=\"plain\">not a field</p>\n\
            <script>\n\
              document.getElementById('q').addEventListener('input', function (e) {\n\
                var t = e.target;\n\
                console.log('at ' + t.selectionStart + '-' + t.selectionEnd + ' ['\n\
                          + t.value.slice(t.selectionStart, t.selectionEnd) + ']');\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", PAGE)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        // The two ends as a page reads them, joined into one string an assertion can read whole.
        let place = |id: &str| {
            format!(
                "[String(document.getElementById('{id}').selectionStart), \
                 String(document.getElementById('{id}').selectionEnd)].join('|')"
            )
        };

        // Nobody has entered either field, so the engine holds no place in either — and the answer for that
        // is the engine's own: the place at the end of what the field holds, which is where a reader is put
        // the moment they click into it.
        assert_eq!(
            engine.evaluate(&place("q")).ok().as_deref(),
            Some("12|12"),
            "a field nobody has written in has the reader's place at the end of its words, and nothing \
             chosen"
        );
        assert_eq!(
            engine.evaluate(&place("note")).ok().as_deref(),
            Some("6|6"),
            "a `<textarea>` has it at the end of the text written inside it, that text being its words"
        );
        // Two things with no words a reader is writing have no place among them either — the same nothing
        // they answer for `value`, rather than a place at the end of nothing.
        assert_eq!(
            engine
                .evaluate(
                    "[String(document.getElementById('box').selectionStart), \
                     String(document.getElementById('plain').selectionEnd)].join('|')"
                )
                .ok()
                .as_deref(),
            Some("undefined|undefined"),
            "a checkbox is settled rather than written into, and a paragraph is nothing a reader writes"
        );

        // The keyboard comes into the field and the reader goes to the start of its words.
        let q = engine
            .element_by_id("q")
            .expect("the page's field is in its document");
        click_at(&mut engine, q);
        events.append(&mut engine.pump());
        assert_eq!(key_press(&mut engine, "Home"), InputOutcome::Consumed);
        assert_eq!(
            engine.evaluate(&place("q")).ok().as_deref(),
            Some("0|0"),
            "standing at the start of the words, and standing is not choosing"
        );

        // Shift held from there reaches a choice out, which is the engine's pair rather than one number.
        for _ in 0..3 {
            shift_press(&mut engine, "ArrowRight");
        }
        assert_eq!(
            engine
                .evaluate(
                    "var q = document.getElementById('q');\n\
                     [q.selectionStart, q.selectionEnd,\n\
                      q.value.slice(q.selectionStart, q.selectionEnd)].join('|')"
                )
                .ok()
                .as_deref(),
            Some("0|3|sea"),
            "the first three of them, and the words themselves come back by running the two ends through \
             `slice` — the pair is counted out of the very words a page reads as `value`"
        );

        // A letter written over a choice takes the whole of it, and the page is told afterwards: what an
        // `input` handler reads is where the reader got to rather than where they left off.
        key_char(&mut engine, 'x');
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec!["Log: at 1-1 []".to_string()],
            "the chosen words are gone, the field holds what the reader wrote instead, and the place \
             stands alone after the letter"
        );

        // The place goes with the keyboard rather than being carried: the field that gave it up is answered
        // from its own words again, and the one that took the keyboard has a place of its own from here.
        let note = engine
            .element_by_id("note")
            .expect("the page's note is in its document");
        click_at(&mut engine, note);
        events.append(&mut engine.pump());
        assert_eq!(
            engine.evaluate(&place("q")).ok().as_deref(),
            Some("10|10"),
            "the field that gave the keyboard up has the reader's place at the end of what it holds now"
        );
        key_press(&mut engine, "Home");
        shift_press(&mut engine, "End");
        assert_eq!(
            engine.evaluate(&place("note")).ok().as_deref(),
            Some("0|6"),
            "and the pair moved to the field that has the keyboard, choosing the whole of its one line"
        );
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
            frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel != canvas),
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
        assert_ne!(
            before, moved,
            "a page scrolled a hundred pixels does not paint the same frame"
        );
        // A null layer is refused out loud rather than answered with a blank frame
        // that looks like a page. A real layer uses the direct GPU path.
        let target = FrameTarget::MetalLayer {
            layer: 0,
            width: 800,
            height: 600,
            scale: 1.0,
        };
        let metal = engine.snapshot(target);
        assert!(metal.is_err(), "a null Metal layer must be refused");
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
        assert_eq!(
            asked,
            &address(&dir, "img/wall.png"),
            "joined against the sheet, not the page"
        );
        assert!(
            engine.background_pictures().contains_key(key),
            "and what came back is filed under the pair the style carries"
        );
        let list = engine.list.as_ref().expect("the page was listed");
        assert!(
            list.items
                .iter()
                .any(|it| matches!(it, PaintItem::Tile { .. })),
            "the walk found it there and drew it: {:?}",
            list.stats()
        );
        // The picture was not in the document, so it joined the load late — and the load
        // waited for it rather than calling itself finished without it.
        assert_eq!(engine.page.requests, 3, "document, sheet, picture");
        assert_eq!(
            engine.page.state,
            LoadState::Complete,
            "the load came back for the picture"
        );
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Finished)),
            "and said so when it had"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A `background` that lists two layers names two files, and the load waits on both: the walk
    /// paints one over the other rather than only the one it happened to read first, which is what
    /// the page means and the opposite of what a stack with a layer missing from it would look like
    /// (§CSS-BG-3 §2.1).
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
        assert_eq!(
            needs.len(),
            2,
            "two layers, two files, and one of them is not the whole ask"
        );
        assert!(
            needs.keys().any(|k| k.ends_with("top.png"))
                && needs.keys().any(|k| k.ends_with("bottom.png")),
            "each layer's own address is asked for: {needs:?}"
        );
        let filed = engine.background_pictures();
        assert_eq!(
            filed.len(),
            2,
            "and both answers are filed under the pair their layer carries"
        );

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
        assert_eq!(
            engine.page.requests, 3,
            "the document and the two pictures it stands on"
        );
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
                PaintItem::Tile {
                    area,
                    origin,
                    size,
                    repeat,
                    ..
                } => {
                    assert_eq!(
                        *repeat,
                        BgRepeat::NONE,
                        "and `no-repeat` came along with it"
                    );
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
        assert_eq!(
            engine.background_needs().len(),
            1,
            "the `<style>` block asked for one"
        );
        assert!(
            engine.background_pictures().is_empty(),
            "nothing arrived, so nothing is filed"
        );
        let list = engine.list.as_ref().expect("the page was listed");
        assert!(
            !list
                .items
                .iter()
                .any(|it| matches!(it, PaintItem::Tile { .. })),
            "and the walk painted no wallpaper"
        );
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Finished)),
            "the load still finished"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn scrolling_moves_the_layer_and_nothing_else() {
        let tall = tall_page();
        let dir = workspace(&[("tall.html", tall.as_str())]);
        let (mut engine, mut events) = open(&address(&dir, "tall.html"));
        let boxes_before = engine.stats().layout_boxes;
        let (_, max_y) = engine.scroll_max();
        assert!(
            max_y > 300.0,
            "forty blocks should outgrow a window of 600 (max_y {max_y})"
        );
        engine.scroll_to(0.0, 4000.0);
        events.append(&mut engine.pump());
        let info = engine.page_info();
        assert!(
            (info.scroll_y - max_y).abs() < 0.51,
            "a request past the bottom stops at it, not past it: {} vs {max_y}",
            info.scroll_y
        );
        assert!(
            saw(
                &events,
                |e| matches!(e, NavEvent::Scroll { y, max } if (y - max).abs() < 0.51)
            ),
            "the shell is told where the page ended up"
        );
        assert_eq!(
            engine.stats().layout_boxes,
            boxes_before,
            "a scroll relayouts nothing"
        );
        engine.scroll_to(0.0, -100.0);
        events.append(&mut engine.pump());
        assert_eq!(engine.page_info().scroll_y, 0.0, "above the top is the top");
        assert!(
            engine.pump().is_empty(),
            "everything that happened has been handed over"
        );
        engine.scroll_to(0.0, 0.0);
        assert!(
            engine.pump().is_empty(),
            "an offset that did not move is not an event"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_clipping_root_does_not_hide_scrolled_content_from_hits() {
        let page = "<style>html,body{margin:0}html{overflow:hidden}#spacer{height:900px}#link{display:block;height:40px;background:red}</style>\
                    <div id=spacer></div><a id=link href=two.html>go</a>";
        let dir = workspace(&[("page.html", page), ("two.html", SECOND)]);
        let (mut engine, _) = open(&address(&dir, "page.html"));
        engine.scroll_to(0.0, 350.0);
        let link = engine.element_by_id("link").expect("the link has a box");
        let hit = engine
            .hit(10.0, 570.0)
            .expect("the link is visible after the root-clipped scroll");
        assert_eq!(
            hit.node, link,
            "paint and hit testing use the same viewport"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_click_on_a_link_moves_the_tab_and_says_where() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        assert!(
            engine.hit(40.0, 20.0).is_some(),
            "the first link should be under the pointer"
        );
        let motion = InputEvent::PointerMove { x: 40.0, y: 20.0 };
        assert_eq!(engine.handle_input(&motion), InputOutcome::Consumed);
        let events = engine.pump();
        assert_eq!(
            hover_of(&events).as_deref(),
            Some(address(&dir, "two.html").as_str()),
            "the status bubble is filled from the resolved address"
        );
        let press = InputEvent::PointerDown {
            x: 40.0,
            y: 20.0,
            button: 0,
            click_count: 1,
        };
        let release = InputEvent::PointerUp {
            x: 40.0,
            y: 20.0,
            button: 0,
        };
        assert_eq!(engine.handle_input(&press), InputOutcome::Consumed);
        let outcome = engine.handle_input(&release);
        let InputOutcome::Navigate(href) = outcome else {
            panic!("a click on a link is a navigation, not {outcome:?}");
        };
        assert!(href.ends_with("two.html"), "{href}");
        let mut events = Vec::new();
        settle(&mut engine, &mut events);
        assert!(saw(
            &events,
            |e| matches!(e, NavEvent::Title(t) if t == "Second page")
        ));
        assert_eq!(engine.page_info().title, "Second page");
        assert!(
            engine.page_info().can_back,
            "a link followed is a place to go back to"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_link_that_wants_another_tab_asks_for_one() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        let motion = InputEvent::PointerMove { x: 40.0, y: 70.0 };
        engine.handle_input(&motion);
        events.append(&mut engine.pump());
        assert_eq!(
            hover_of(&events).as_deref(),
            Some(address(&dir, "two.html#blank").as_str()),
            "the pointer should be over the second of the two links"
        );
        let press = InputEvent::PointerDown {
            x: 40.0,
            y: 70.0,
            button: 0,
            click_count: 1,
        };
        let release = InputEvent::PointerUp {
            x: 40.0,
            y: 70.0,
            button: 0,
        };
        engine.handle_input(&press);
        assert_eq!(
            engine.handle_input(&release),
            InputOutcome::Consumed,
            "a link that wants a new tab leaves this one alone, so there is nothing to obey"
        );
        events.append(&mut engine.pump());
        let asked_for = address(&dir, "two.html#blank");
        let opened = saw(
            &events,
            |e| matches!(e, NavEvent::OpenTab(u) if *u == asked_for),
        );
        assert!(
            opened,
            "the request for a tab is the shell's to answer, not the engine's"
        );
        assert_eq!(
            engine.page_info().title,
            "First page",
            "this tab kept its document"
        );
        assert!(!engine.page_info().can_back, "and asked for no history");
        // A middle press asks for a tab the same way, and navigates nothing.
        let middle = InputEvent::PointerDown {
            x: 40.0,
            y: 70.0,
            button: 1,
            click_count: 1,
        };
        assert_eq!(engine.handle_input(&middle), InputOutcome::Consumed);
        events.append(&mut engine.pump());
        let asked = events
            .iter()
            .filter(|e| matches!(e, NavEvent::OpenTab(_)))
            .count();
        assert_eq!(asked, 2, "a click and a middle press each ask once");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn input_the_engine_cannot_use_is_handed_back() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let letter = InputEvent::Key {
            key: "a".into(),
            chars: Some("a".into()),
            code: "KeyA".into(),
            mods: Modifiers::default(),
        };
        assert_eq!(
            engine.handle_input(&letter),
            InputOutcome::Ignored,
            "nothing here takes text"
        );
        let tab = InputEvent::Key {
            key: "Tab".into(),
            chars: None,
            code: String::new(),
            mods: Modifiers::default(),
        };
        let ring = engine.handle_input(&tab);
        assert_eq!(
            ring,
            InputOutcome::Consumed,
            "the focus ring is the engine's to move"
        );
        let shortcut = InputEvent::Key {
            key: "r".into(),
            chars: Some("r".into()),
            code: "KeyR".into(),
            mods: Modifiers {
                ctrl: true,
                ..Default::default()
            },
        };
        assert_eq!(
            engine.handle_input(&shortcut),
            InputOutcome::Ignored,
            "an accelerator with the control key on it belongs to the shell"
        );
        // And so does the letting go of it. The page was never told that key went down, and a release
        // announced for a press that never was would be half a gesture out of nowhere.
        let shortcut_release = InputEvent::KeyUp {
            key: "r".into(),
            code: "KeyR".into(),
            mods: Modifiers {
                ctrl: true,
                ..Default::default()
            },
        };
        assert_eq!(
            engine.handle_input(&shortcut_release),
            InputOutcome::Ignored
        );
        // A page no taller than the window has nowhere to scroll to, so the wheel is not the
        // engine's to keep.
        let wheel = InputEvent::Wheel {
            x: 40.0,
            y: 40.0,
            dx: 0.0,
            dy: 120.0,
        };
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
        assert!(
            engine.page_info().scroll_y > 0.0,
            "the wheel moved the page"
        );
        assert!(
            saw(
                &events,
                |e| matches!(e, NavEvent::Scroll { y, .. } if *y > 0.0)
            ),
            "and the shell was told"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_tab_that_came_to_nothing_still_paints_and_says_so() {
        let mut engine = Engine::new();
        assert_eq!(engine.kind(), EngineKind::Native);
        let caps = engine.capabilities();
        assert!(caps.javascript, "a `<script>` reaches the realm");
        assert!(
            caps.dom_events,
            "and what happens to the page reaches the page"
        );
        assert!(caps.gpu_raster, "native has GPU raster with a CPU fallback");
        assert!(
            caps.images,
            "a picture is fetched, decoded, sized and painted"
        );
        // An empty tab has no realm until it is asked a question, and then answers it like any
        // other page would: `about:blank` is a document, and its title is nothing.
        assert_eq!(
            engine.evaluate("1 + 1").ok().as_deref(),
            Some("2"),
            "the realm answers"
        );
        assert_eq!(
            engine.evaluate("document.title").ok().as_deref(),
            Some(""),
            "a blank has no title"
        );
        assert!(
            matches!(engine.evaluate("nope("), Err(EngineError::Js(_))),
            "a page that does not compile is reported as not compiling, not as answering nothing"
        );
        assert_eq!(
            engine.stats().requests,
            0,
            "a tab nobody has typed an address into"
        );
        // What the realm complained about comes out as console events, the same channel a page's
        // `console.error` uses — the uncompiled expression above is one of them. Drained here so
        // that the reload below is measured on its own rather than against a queue this test
        // filled.
        let console = engine.pump();
        assert!(
            saw(&console, |e| matches!(
                e,
                NavEvent::Console {
                    level: ConsoleLevel::Error,
                    ..
                }
            )),
            "a page that does not compile says so, in the console like any other mistake"
        );
        let info = engine.snapshot(FrameTarget::Cpu(PixelVec::blank(400, 300, 1.0)));
        assert!(
            info.is_ok(),
            "an empty tab is still a tab: {:?}",
            info.err()
        );
        assert!(
            !engine.page_info().loading,
            "and it is not waiting for anything"
        );
        // Reloading with nothing loaded is not an exchange with the network.
        engine.reload();
        assert!(
            engine.pump().is_empty(),
            "there was nothing to ask for again"
        );
        assert_eq!(engine.stats().requests, 0);
    }

    #[test]
    fn back_and_forward_walk_the_entries_they_were_given() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        // A second address typed over the first, which is the other way a page gets here.
        let request = LoadRequest::new(address(&dir, "two.html"), 800.0, 600.0);
        engine.load(&request).expect("a second file address");
        settle(&mut engine, &mut events);
        assert_eq!(engine.page_info().title, "Second page");
        assert_eq!(engine.page_info().url, address(&dir, "two.html"));
        assert!(
            engine.page_info().can_back,
            "the first page is behind this one"
        );
        assert!(!engine.page_info().can_forward, "and nothing ahead of it");
        assert!(engine.back(), "there is somewhere to go back to");
        settle(&mut engine, &mut events);
        assert_eq!(
            engine.page_info().title,
            "First page",
            "the entry was re-read, not remembered"
        );
        assert!(
            engine.page_info().can_forward,
            "which makes forward available again"
        );
        assert!(engine.forward());
        settle(&mut engine, &mut events);
        assert_eq!(engine.page_info().title, "Second page");
        assert!(
            !engine.page_info().can_forward,
            "forward runs out at the newest entry"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn script_history_writes_do_not_refetch_and_keep_their_state() {
        let history_page = r#"<!doctype html><title>History</title><script>
            if (history.length === 1) history.pushState({ page: 2 }, '', 'two.html');
        </script>"#;
        let dir = workspace(&[
            ("one.html", history_page),
            ("two.html", "<!doctype html><title>Second page</title>"),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        assert_eq!(engine.page_info().url, address(&dir, "two.html"));
        assert_eq!(
            engine.stats().requests,
            1,
            "pushState did not fetch two.html"
        );
        let state = engine.evaluate("history.state.page");
        assert!(
            matches!(state.as_ref(), Ok(value) if value.as_str() == "2"),
            "{state:?}"
        );
        assert_eq!(engine.evaluate("history.length").ok().as_deref(), Some("2"));
        assert!(engine.page_info().can_back);
        assert!(saw(&events, |event| matches!(
            event,
            NavEvent::UrlChanged(url) if url == &address(&dir, "two.html")
        )));

        engine
            .evaluate("history.go(0)")
            .expect("zero delta is a no-op");
        settle(&mut engine, &mut events);
        assert!(!engine.page_info().loading);
        engine
            .evaluate("history.go(99)")
            .expect("invalid delta is a no-op");
        settle(&mut engine, &mut events);
        assert!(!engine.page_info().loading);
        assert_eq!(engine.page_info().url, address(&dir, "two.html"));

        assert!(engine.back());
        settle(&mut engine, &mut events);
        assert_eq!(engine.page_info().url, address(&dir, "one.html"));
        assert_eq!(
            engine.evaluate("history.state === null").ok().as_deref(),
            Some("true")
        );

        assert!(engine.forward());
        settle(&mut engine, &mut events);
        assert_eq!(engine.page_info().url, address(&dir, "two.html"));
        assert_eq!(
            engine.evaluate("history.state.page").ok().as_deref(),
            Some("2")
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn an_address_with_nothing_behind_it_fails_without_losing_the_page() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        let request = LoadRequest::new(address(&dir, "nowhere.html"), 800.0, 600.0);
        engine
            .load(&request)
            .expect("the address itself is one to try");
        settle(&mut engine, &mut events);
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Failed(_))),
            "a missing file is a failure"
        );
        // What was on the tab stays on the tab, and the address that failed never entered the
        // history — the reader can still go back over the pages they actually read.
        assert_eq!(engine.page_info().title, "First page");
        assert_eq!(engine.page_info().url, address(&dir, "one.html"));
        assert!(
            !engine.page_info().can_back,
            "the failed address is not an entry"
        );
        assert_eq!(
            engine.progress(),
            1.0,
            "a failed page is as finished as a loaded one"
        );
        assert_eq!(
            engine.stats().requests,
            2,
            "nothing that failed was applied"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_blank_page_is_a_page_like_any_other() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        let request = LoadRequest::new("about:blank", 800.0, 600.0);
        engine
            .load(&request)
            .expect("the URL bar accepts about:blank");
        settle(&mut engine, &mut events);
        // Nobody was asked for it, and that is not a failure: the blank page is a destination,
        // not the absence of one.
        assert!(
            !saw(&events, |e| matches!(e, NavEvent::Failed(_))),
            "about:blank arrived"
        );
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
        assert!(
            rgba.as_chunks::<4>().0.iter().all(|p| p == canvas),
            "nothing is on the blank page"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn stopping_a_navigation_leaves_the_tab_where_it_was() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let mut engine = Engine::new();
        let request = LoadRequest::new(address(&dir, "one.html"), 800.0, 600.0);
        engine
            .load(&request)
            .expect("an address to start and call off");
        engine.stop();
        let mut events = Vec::new();
        settle(&mut engine, &mut events);
        // A reply may well still arrive; it belongs to a navigation nobody is waiting for, so
        // it is read, thrown away, and not called a failure.
        assert!(
            !saw(&events, |e| matches!(e, NavEvent::Failed(_))),
            "a stop is not a failure"
        );
        let meter = saw(
            &events,
            |e| matches!(e, NavEvent::Progress(p) if *p >= 0.999),
        );
        assert!(meter, "the meter came down");
        assert_eq!(engine.stats().requests, 0, "nothing was applied to the tab");
        assert_eq!(engine.page_info().title, "", "there is no document to name");
        assert!(
            !engine.page_info().loading,
            "and nothing is being waited for"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_new_xhr_after_stop_belongs_to_the_visible_page() {
        let page = scripted(
            r#"window.events = [];
               window.oldXhr = new XMLHttpRequest();
               window.newXhr = new XMLHttpRequest();
               oldXhr.onload = function () { events.push('old:' + this.responseText); };
               newXhr.onload = function () { events.push('new:' + this.responseText); };"#,
        );
        let dir = workspace(&[
            ("page.html", page.as_str()),
            ("old.txt", "stopped"),
            ("new.txt", "replacement"),
        ]);
        let (mut engine, mut events) = open(&address(&dir, "page.html"));
        engine
            .evaluate("oldXhr.open('GET', 'old.txt', true); oldXhr.send();")
            .expect("start the request that stop will cancel");
        engine.stop();
        engine
            .evaluate("newXhr.open('GET', 'new.txt', true); newXhr.send();")
            .expect("start a new request on the document that remains visible");
        settle(&mut engine, &mut events);

        assert_eq!(
            engine
                .evaluate("events.join('|')")
                .expect("read XHR events"),
            "new:replacement",
            "stop cancels the old reply without rejecting later requests on this page"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    // -- scripts ------------------------------------------------------------------------------
    //
    // These are the tests the realm was wired in for: a page writes a sentence, and something the
    // shell can see changes. Every one of them runs the real Boa integration, so what breaks here
    // is the seam rather than a mock of it.

    /// The console lines a run was told about, each with the level it arrived at in front of it.
    /// A page that logs at three levels should be able to tell them apart afterwards, and a list
    /// of strings says so in the assertion's own output rather than in a match arm per line.
    fn console_of(events: &[NavEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                NavEvent::Console { level, text } => Some(format!("{level:?}: {text}")),
                _ => None,
            })
            .collect()
    }

    /// A page whose whole content is one script, so the fixture is about what that script says.
    fn scripted(body: &str) -> String {
        format!("<title>Scripted</title><script>{body}</script>")
    }

    #[test]
    fn a_scripts_words_come_out_of_the_console() {
        let page = scripted(
            r#"console.log("hello", 1 + 1, true, null, undefined);
               console.warn("careful");
               console.error("broken");
               console.log("no trailing newline");"#,
        );
        let dir = workspace(&[("page.html", page.as_str())]);
        let (_, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        // `1 + 1` and `true` and `null` are all strings by the time they reach the shell —
        // `undefined` included, which is the argument most likely to be quietly dropped.
        for expected in [
            "Log: hello 2 true null undefined",
            "Warn: careful",
            "Error: broken",
            "Log: no trailing newline",
        ] {
            assert!(
                lines.iter().any(|line| line == expected),
                "{lines:?} has no {expected:?}"
            );
        }
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_script_reads_the_viewport_the_engine_is_using() {
        let page = scripted(
            r#"console.log([innerWidth, innerHeight, devicePixelRatio,
               matchMedia('(min-width: 700px)').matches,
               matchMedia('(max-width: 500px)').matches].join('|'));"#,
        );
        let dir = workspace(&[("page.html", page.as_str())]);
        let (mut engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            lines.iter().any(|line| line == "Log: 800|600|2|true|false"),
            "the realm did not receive the load's media state: {lines:?}"
        );

        // The same realm is asked again after a resize. The value must come from the new
        // `MediaCtx`, not from a constant captured when the document first opened.
        engine.resize(400.0, 600.0, 1.0);
        assert_eq!(
            engine
                .evaluate(
                    "[innerWidth, devicePixelRatio, matchMedia('(max-width: 500px)').matches].join('|')",
                )
                .ok()
                .as_deref(),
            Some("400|1|true")
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_script_reads_the_documents_scroll_extent() {
        let page = "<style>body{margin:0}#box{width:1000px;height:1200px;padding:10px;border:5px solid #000}</style>\
                    <div id=box></div>";
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, _) = open(&address(&dir, "page.html"));
        assert_eq!(
            engine
                .evaluate(
                    "[\n                      document.body.scrollWidth >= 1000,\n                      document.body.scrollHeight >= 1200,\n                      document.documentElement.scrollWidth === document.body.scrollWidth,\n                      document.documentElement.scrollHeight === document.body.scrollHeight,\n                      document.getElementById('box').scrollWidth >= 1000,\n                      document.getElementById('box').scrollHeight >= 1200\n                    ].join('|')",
                )
                .expect("read scroll dimensions"),
            "true|true|true|true|true|true"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn script_scroll_into_view_uses_layout_and_clamps() {
        let page = "<style>body{margin:0}</style><div style='height:400px'></div><div id=target style='height:100px'></div><div style='height:1000px'></div>";
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, _) = open(&address(&dir, "page.html"));
        engine
            .evaluate("document.getElementById('target').scrollIntoView({block:'center'})")
            .expect("center the target");
        assert_eq!(engine.page.scroll.y, 150.0);
        engine
            .evaluate("document.getElementById('target').scrollIntoView({block:'end'})")
            .expect("align the target end");
        assert_eq!(engine.page.scroll.y, 0.0, "the offset clamps at the top");
        engine
            .evaluate("document.getElementById('target').scrollIntoView({block:'start'})")
            .expect("align the target start");
        assert_eq!(engine.page.scroll.y, 400.0);
        assert!(engine
            .events
            .iter()
            .any(|event| matches!(event, NavEvent::Scroll { .. })));
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn script_scroll_into_view_lays_out_a_new_target_first() {
        let dir = workspace(&[("page.html", "<style>body{margin:0}</style>")]);
        let (mut engine, _) = open(&address(&dir, "page.html"));
        engine
            .evaluate(
                "var late = document.createElement('div');\n\
                 late.id = 'late'; late.style.cssText = 'height:100px;margin-top:400px';\n\
                 document.body.appendChild(late);\n\
                 var after = document.createElement('div'); after.style.height = '1000px';\n\
                 document.body.appendChild(after);\n\
                 late.scrollIntoView({block:'start'});",
            )
            .expect("insert and scroll to a new target");
        let late = engine.element_by_id("late").expect("the new target exists");
        assert!(
            engine.box_for(late).is_some(),
            "the target has a layout box"
        );
        assert_eq!(engine.page.scroll.y, 400.0);
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn resize_observer_follows_layout_and_can_be_disconnected() {
        let page = r#"<!doctype html><html><head><style>
             body { margin: 0 }
             #target { width: 50%; height: 50px; padding: 10px; border: 5px solid #000 }
           </style></head><body><div id="target"></div><script>
             window.resizeEvents = [];
             var target = document.getElementById('target');
             var observer = new ResizeObserver(function (entries) {
               for (var i = 0; i < entries.length; i++) {
                 var r = entries[i];
                 window.resizeEvents.push([
                   r.target.id, r.contentRect.width, r.contentRect.height,
                   r.borderBoxSize.length, r.contentBoxSize.length,
                   r.devicePixelContentBoxSize[0].inlineSize
                 ].join(':'));
               }
             });
             observer.observe(target);
           </script></body></html>"#;
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "page.html"));
        let initial = engine
            .evaluate("window.resizeEvents.join('|')")
            .expect("read initial resize entries");
        assert!(
            initial.contains("target:400:50:1:1:800"),
            "the initial entry has content, border/content box lists, and device pixels: {initial}"
        );

        engine.resize(800.0, 600.0, 1.0);
        settle(&mut engine, &mut events);
        let zoomed = engine
            .evaluate("window.resizeEvents.join('|')")
            .expect("read entries after a pixel-ratio change");
        assert!(
            zoomed.contains("target:400:50:1:1:400"),
            "a zoom-only change updates the device-pixel entry: {zoomed}"
        );

        engine.resize(400.0, 600.0, 1.0);
        settle(&mut engine, &mut events);
        let resized = engine
            .evaluate("window.resizeEvents.join('|')")
            .expect("read resize entries after viewport change");
        assert!(
            resized.contains("target:200:50:1:1:200"),
            "the target's new content and device-pixel sizes are delivered: {resized}"
        );

        engine
            .evaluate("target.setAttribute('style', 'width:75%;height:80px;padding:0;border:0')")
            .expect("change the target's layout");
        settle(&mut engine, &mut events);
        let restyled = engine
            .evaluate("window.resizeEvents.join('|')")
            .expect("read entries after a DOM-driven relayout");
        assert!(
            restyled.contains("target:300:80:1:1:300"),
            "a script-driven style change produces a new content size: {restyled}"
        );

        engine
            .evaluate("observer.disconnect()")
            .expect("disconnect");
        let before = engine
            .evaluate("window.resizeEvents.join('|')")
            .expect("read entries before disconnect");
        engine.resize(800.0, 600.0, 2.0);
        settle(&mut engine, &mut events);
        assert_eq!(
            engine
                .evaluate("window.resizeEvents.join('|')")
                .expect("read entries after disconnect"),
            before,
            "a disconnected observer receives no more geometry"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn geometry_observers_do_not_rebuild_the_page_on_idle_pumps() {
        let page = r#"<!doctype html><html><head><style>
                         body { margin: 0 } #target { height: 2000px }
                     </style></head><body><div id="target"></div><script>
                       var observer = new IntersectionObserver(function () {});
                       observer.observe(document.getElementById('target'));
                     </script></body></html>"#;
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "page.html"));
        settle(&mut engine, &mut events);
        assert!(engine.js_intersection_active);

        // `script_ms` advances only when the realm is entered. Once the observer's initial
        // notification has settled, an unchanged page must not pay for a full js_page snapshot
        // on every pump just to run __fritsTick again.
        let script_ms = engine.page.script_ms;
        for _ in 0..3 {
            let _ = engine.pump();
        }
        assert_eq!(
            engine.page.script_ms, script_ms,
            "unchanged geometry must not repeatedly rebuild the JavaScript page"
        );

        // A scroll is the other pending-work case: it must remain visible to a shell that checks
        // before pumping, and the tick must clear it once the new geometry has been delivered.
        engine.scroll_to(0.0, 100.0);
        assert!(engine.has_pending_work());
        let _ = engine.pump();
        assert!(!engine.js_geometry_dirty);
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_script_can_rename_the_tab() {
        let page = scripted("document.title = 'Written by the page';");
        let dir = workspace(&[("page.html", page.as_str())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        assert_eq!(
            engine.page_info().title,
            "Written by the page",
            "the tab says what the page said"
        );
        assert!(
            saw(
                &events,
                |e| matches!(e, NavEvent::Title(t) if t == "Written by the page")
            ),
            "and the shell was told, rather than only the engine knowing"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The document a script reads is the document the page was written with. This is the test for
    /// the engine's half of that — the element table it hands the realm — since the realm's own
    /// tests can only say what it does with the table it is given.
    #[test]
    fn a_script_reads_the_document_it_was_written_into() {
        // The script is written *first*, ahead of everything it reads. A browser would hand it an
        // empty page here — the parser there runs the script the moment it finishes the tag, with the
        // rest of the document still to come. This engine parses the document and then runs its
        // scripts, so the whole tree is there, and a page written for the other order still finds
        // what it was looking for.
        let page = "<title>Read</title>\n\
                    <script>\n\
                      console.log(document.getElementById('headline').textContent);\n\
                      console.log(document.querySelectorAll('.list .item').length);\n\
                      console.log(document.querySelector('a').getAttribute('href'));\n\
                      console.log(document.documentElement.contains(document.querySelector('li')));\n\
                      console.log(document.querySelector('li').parentElement.className);\n\
                      document.getElementById('headline').textContent = 'Rewritten';\n\
                    </script>\n\
                    <h1 id=\"headline\">Hello <em>world</em></h1>\n\
                    <ul class=\"list\"><li class=\"item\">one</li><li class=\"item sel\">two</li></ul>\n\
                    <p>Two <a href=\"two.html\">links</a> and <a href=\"three.html\">one</a> more.</p>";
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        for expected in [
            "Log: Hello world",
            "Log: 2",
            "Log: two.html",
            "Log: true",
            "Log: list",
        ] {
            assert!(
                lines.iter().any(|line| line == expected),
                "{lines:?} has no {expected:?}"
            );
        }
        // `textContent` is a thing a page writes, and the document takes it: the write is an effect
        // like any other, the engine carries it out, and the document the next script is handed is
        // the one the page rewrote rather than the one it was served.
        assert!(
            !lines.iter().any(|line| line.starts_with("Error")),
            "nothing went wrong writing to the document: {lines:?}"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementById('headline').textContent")
                .ok()
                .as_deref(),
            Some("Rewritten"),
            "the write reached the document, and a later script reads it back"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A page a script builds is the same page as one written by hand.
    ///
    /// Two documents, the same eight rows, and the only difference is that one of them has its rows
    /// in the bytes and the other has a script that makes them. If a page's writing reaches
    /// anything more than the realm's own idea of what it wrote, the two have to come out the same
    /// — the same count of elements, the same boxes, and the same picture — and this is the test
    /// that says so.
    #[test]
    fn a_page_built_by_script_is_indistinguishable_from_one_written_by_hand() {
        const STYLE: &str =
            "<style>div { height: 40px; margin: 0; background: rgb(200, 40, 40) }</style>";
        let mut built = String::from("<title>Same</title>");
        built.push_str(STYLE);
        built.push_str(
            "<script>for (var i = 0; i < 8; i++) { \
               var row = document.createElement('div'); \
               row.textContent = 'row ' + i; \
               document.body.appendChild(row); }</script>",
        );
        let mut written = String::from("<title>Same</title>");
        written.push_str(STYLE);
        for row in 0..8 {
            written.push_str(&format!("<div>row {row}</div>"));
        }
        let dir = workspace(&[
            ("built.html", built.as_str()),
            ("written.html", written.as_str()),
        ]);
        let (mut one, _) = open(&address(&dir, "built.html"));
        let (mut two, _) = open(&address(&dir, "written.html"));

        let a = one.stats();
        let b = two.stats();
        assert_eq!(
            a.elements,
            b.elements + 1,
            "the built page carries one element more than the written one, and it is the \
             `<script>` that had to be in the page to do the building"
        );
        assert_eq!(
            a.layout_boxes, b.layout_boxes,
            "and as many boxes, which is to say the cascade and the layout took them the same way"
        );
        assert_eq!(
            a.glyphs, b.glyphs,
            "and the same letters, so the words the script wrote are shaped like the ones the \
             parser found"
        );

        let frame_of = |engine: &mut Engine| {
            engine
                .snapshot(FrameTarget::Cpu(PixelVec::blank(400, 400, 1.0)))
                .expect("a frame")
                .pixels
                .expect("a CPU buffer")
                .rgba
                .clone()
        };
        let painted = frame_of(&mut one);
        assert_eq!(
            painted,
            frame_of(&mut two),
            "and the two pictures are the same picture, pixel for pixel"
        );
        // The colour the sheet gives a row, which is nowhere in either page's bytes as a thing the
        // parser could have found on its own.
        let rows = painted
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| **p == [200, 40, 40, 255])
            .count();
        assert!(
            rows > 1000,
            "eight rows of that colour are on the picture rather than merely in the tree: {rows}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Press and release on the middle of the box `node` ended up with, and hand back what the engine
    /// made of the release. A test that aims at an element rather than at a number does not have to
    /// know how the user-agent sheet spaced the page in order to find it.
    fn click_at(engine: &mut Engine, node: NodeId) -> InputOutcome {
        let rect = engine
            .box_for(node)
            .expect("the element was given a box")
            .rect;
        let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        engine.handle_input(&InputEvent::PointerDown {
            x,
            y,
            button: 0,
            click_count: 1,
        });
        engine.handle_input(&InputEvent::PointerUp { x, y, button: 0 })
    }

    /// One key, pressed — and, as far as a shell can say, nothing more.
    fn key_press(engine: &mut Engine, key: &str) -> InputOutcome {
        engine.handle_input(&InputEvent::Key {
            key: key.to_string(),
            chars: None,
            code: String::new(),
            mods: Modifiers::default(),
        })
    }

    /// The same key let go afterwards, nothing else held, and no more about it than [`key_press`] says —
    /// including that a real shell reports the modifiers as they stand once the key is up, which the engine
    /// passes on exactly as it is told them.
    fn key_release(engine: &mut Engine, key: &str) -> InputOutcome {
        engine.handle_input(&InputEvent::KeyUp {
            key: key.to_string(),
            code: String::new(),
            mods: Modifiers::default(),
        })
    }

    /// A page's script can refuse what a click was heading for, and that refusal is worth something: the
    /// link the page took over stays exactly where it was, and the reader is not moved.
    #[test]
    fn a_page_that_refuses_a_click_keeps_the_link_where_it_was() {
        let page = "\
            <title>Refused</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <script>\n\
              document.querySelector('a').addEventListener('click', function (e) {\n\
                console.log('the page will do this itself');\n\
                e.preventDefault();\n\
              });\n\
            </script>\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let link = engine
            .element_by_id("onward")
            .expect("the page's one link is in its document");
        assert_eq!(
            click_at(&mut engine, link),
            InputOutcome::Consumed,
            "the page took the click"
        );
        events.append(&mut engine.pump());
        assert!(
            saw(
                &events,
                |e| matches!(e, NavEvent::Console { text, .. } if text == "the page will do this itself")
            ),
            "the handler ran: {:?}",
            console_of(&events)
        );
        assert_eq!(
            engine.page_info().title,
            "Refused",
            "and the tab did not move"
        );
        assert!(
            !engine.page_info().can_back,
            "nor asked for a place to come back to"
        );
        assert!(
            !saw(&events, |e| matches!(e, NavEvent::Started)),
            "the engine did not begin what the page refused: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The three tellings of one gesture arrive in the order the pointer did them: the press, the release
    /// that followed it, and the click when the two landed on one and the same element. A page written
    /// against the pointer rather than against the reader is written against these.
    #[test]
    fn a_page_hears_the_press_then_the_release_then_the_click() {
        let page = "\
            <title>Pointer</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <script>\n\
              ['mousedown', 'mouseup', 'click'].forEach(function (type) {\n\
                document.addEventListener(type, function (e) {\n\
                  console.log(e.type + ' on ' + e.target.id + ' held ' + e.buttons);\n\
                });\n\
              });\n\
            </script>\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let link = engine
            .element_by_id("onward")
            .expect("the page's one link is in its document");
        assert!(matches!(
            click_at(&mut engine, link),
            InputOutcome::Navigate(_)
        ));
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec![
                "Log: mousedown on onward held 1".to_string(),
                "Log: mouseup on onward held 0".to_string(),
                "Log: click on onward held 0".to_string(),
            ],
            "the press, then the release, then the click: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A press is the moment the keyboard ordinarily changes hands, so the press a page refuses leaves the
    /// keyboard with whoever had it. What a page cannot take back is the press itself: the release that
    /// follows it is still the click the link was waiting for.
    #[test]
    fn a_press_the_page_refuses_leaves_the_keyboard_where_it_was() {
        let page = "\
            <title>Held</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>\n\
            <script>\n\
              document.getElementById('onward').addEventListener('mousedown', function (e) {\n\
                e.preventDefault();\n\
                console.log('the page keeps the keyboard');\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let link = engine
            .element_by_id("onward")
            .expect("the page's one link is in its document");
        let rect = engine.box_for(link).expect("the link was given a box").rect;
        let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
        engine.handle_input(&InputEvent::PointerDown {
            x,
            y,
            button: 0,
            click_count: 1,
        });
        events.append(&mut engine.pump());
        assert!(
            engine.focus.is_none(),
            "the press the page refused moved the keyboard nowhere"
        );
        assert!(
            console_of(&events).contains(&"Log: the page keeps the keyboard".to_string()),
            "and the page said so: {:?}",
            console_of(&events)
        );
        assert!(
            matches!(
                engine.handle_input(&InputEvent::PointerUp { x, y, button: 0 }),
                InputOutcome::Navigate(_)
            ),
            "the release that followed was still the click the link was waiting for"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A release is told wherever the pointer happened to be when the reader let go, and refusing one stops
    /// nothing — a release carries no action of the engine's, the navigating belonging to the click.
    #[test]
    fn a_release_is_told_wherever_it_happened_and_stops_nothing() {
        let page = "\
            <title>Released</title>\n\
            <style>a, p { display: block; width: 240px; height: 40px }</style>\n\
            <script>\n\
              document.addEventListener('mouseup', function (e) {\n\
                console.log('released over ' + e.target.id);\n\
                e.preventDefault();\n\
              });\n\
            </script>\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>\n\
            <p id=\"elsewhere\">not a link</p>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let link = engine
            .element_by_id("onward")
            .expect("the page's one link is in its document");
        let away = engine
            .element_by_id("elsewhere")
            .expect("the paragraph below it is in it too");
        let press = engine.box_for(link).expect("the link was given a box").rect;
        let over = engine
            .box_for(away)
            .expect("the paragraph was given a box")
            .rect;
        // Pressed on the link and let go over the paragraph: the release is still told, over the element
        // the pointer was over, and no click follows a press that did not end where it began.
        engine.handle_input(&InputEvent::PointerDown {
            x: press.x + press.w / 2.0,
            y: press.y + press.h / 2.0,
            button: 0,
            click_count: 1,
        });
        assert_eq!(
            engine.handle_input(&InputEvent::PointerUp {
                x: over.x + over.w / 2.0,
                y: over.y + over.h / 2.0,
                button: 0
            }),
            InputOutcome::Consumed
        );
        events.append(&mut engine.pump());
        assert!(
            console_of(&events).contains(&"Log: released over elsewhere".to_string()),
            "the release was told where it happened: {:?}",
            console_of(&events)
        );
        assert_eq!(
            engine.page_info().title,
            "Released",
            "and no click followed the press"
        );
        // Pressed and released on the link itself: the page refused that release too, and the link goes
        // anyway, a link waiting on a click rather than on the release, and the click was never refused.
        assert!(
            matches!(click_at(&mut engine, link), InputOutcome::Navigate(_)),
            "a refused release holds off nothing"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A key is told twice, the second time as its own event rather than as the press over again. It goes to
    /// whoever holds the keyboard by the time it arrives, which after a `Tab` the engine answered is the
    /// element the ring just moved to — a page watching releases is watching the keyboard change hands.
    #[test]
    fn a_key_is_heard_pressed_and_let_go_in_that_order() {
        let page = "\
            <title>Keyboard</title>\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>\n\
            <script>\n\
              ['keydown', 'keyup'].forEach(function (type) {\n\
                document.addEventListener(type, function (e) {\n\
                  console.log(e.type + ' ' + e.key + ' on ' + (e.target.id || 'document'));\n\
                });\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        assert_eq!(
            key_press(&mut engine, "Tab"),
            InputOutcome::Consumed,
            "the ring is the engine's to move, and moving it is the press's answer"
        );
        assert_eq!(
            key_release(&mut engine, "Tab"),
            InputOutcome::Ignored,
            "a release the page said nothing about is still the window's to have"
        );
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec![
                "Log: keydown Tab on document".to_string(),
                "Log: keyup Tab on onward".to_string(),
            ],
            "the press, then the release, each in its own name: {:?}",
            console_of(&events)
        );
        assert_eq!(
            engine.page_info().title,
            "Keyboard",
            "a release navigates nothing of its own"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The release is the one telling that carries nothing of the engine's on it, so a page that refuses one
    /// is not holding off part of its own behaviour. What it does hold off is the release going back to the
    /// window, which is the whole of the default here and what `Consumed` tells the shell it took.
    #[test]
    fn a_page_can_take_the_release_of_a_key_it_was_told_about() {
        let page = "\
            <title>Taken</title>\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>\n\
            <script>\n\
              document.addEventListener('keyup', function (e) {\n\
                e.preventDefault();\n\
                console.log('the release is the page\\'s: ' + e.defaultPrevented);\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        key_press(&mut engine, "Tab");
        events.append(&mut engine.pump());
        let link = engine
            .element_by_id("onward")
            .expect("the page's one link is in its document");
        assert_eq!(
            engine.focus,
            Some(link),
            "the press gave the keyboard to the link"
        );
        events.clear();
        assert_eq!(
            key_release(&mut engine, "Tab"),
            InputOutcome::Consumed,
            "the page took the release, so the window is not also given it"
        );
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec!["Log: the release is the page's: true".to_string()],
            "and said so from inside the event: {:?}",
            console_of(&events)
        );
        assert_eq!(
            engine.focus,
            Some(link),
            "a taken release leaves the keyboard where the press put it"
        );
        assert_eq!(
            engine.page_info().title,
            "Taken",
            "and holds off no navigation, there being none to hold off"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The click reaches the elements *around* the one the pointer landed on, which is how a page written
    /// against a document rather than against a list of elements is written at all.
    #[test]
    fn a_listener_on_one_element_hears_what_happened_inside_it() {
        let page = "\
            <title>Delegated</title>\n\
            <style>li { height: 40px; margin: 0 }</style>\n\
            <ul id=\"menu\"><li id=\"one\">one</li><li id=\"two\">two</li></ul>\n\
            <script>\n\
              document.getElementById('menu').addEventListener('click', function (e) {\n\
                console.log('clicked ' + e.target.textContent + ' inside ' + e.currentTarget.id);\n\
              });\n\
            </script>";
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "page.html"));
        events.clear();
        let two = engine
            .element_by_id("two")
            .expect("the second item is in the document");
        assert_eq!(click_at(&mut engine, two), InputOutcome::Consumed);
        events.append(&mut engine.pump());
        assert!(
            saw(
                &events,
                |e| matches!(e, NavEvent::Console { text, .. } if text == "clicked two inside menu")
            ),
            "the list heard what happened to its item: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A page with nothing to run is not asked whether it minded. There is nobody to tell, and a realm
    /// built to ask the question would be a realm built for a page that cannot answer it.
    #[test]
    fn a_page_with_no_script_is_asked_nothing_when_it_is_clicked() {
        let dir = workspace(&[
            ("one.html", FIRST),
            ("two.html", SECOND),
            ("sheet.css", SHEET),
        ]);
        let (mut engine, _) = open(&address(&dir, "one.html"));
        let motion = InputEvent::PointerMove { x: 40.0, y: 20.0 };
        engine.handle_input(&motion);
        let press = InputEvent::PointerDown {
            x: 40.0,
            y: 20.0,
            button: 0,
            click_count: 1,
        };
        let release = InputEvent::PointerUp {
            x: 40.0,
            y: 20.0,
            button: 0,
        };
        engine.handle_input(&press);
        assert_eq!(
            engine.handle_input(&release),
            InputOutcome::Navigate(address(&dir, "two.html")),
            "with nobody listening, the link is the engine's to follow"
        );
        assert_eq!(
            engine.stats().script_ms,
            0.0,
            "no script ran, so no realm was asked whether the page minded"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// `keydown` comes before the engine's own answer to the key, which is what a page that manages its
    /// own keyboard needs: a focus ring yanked out from under its own handler is the engine disagreeing
    /// with the page in front of the reader.
    #[test]
    fn a_key_the_page_refused_leaves_the_ring_where_it_was() {
        let page = "\
            <title>Keyboard</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <a href=\"two.html\">one</a><a href=\"two.html\">two</a>\n\
            <script>\n\
              document.addEventListener('keydown', function (e) {\n\
                if (e.key === 'Tab' || e.key === 'Escape') {\n\
                  e.preventDefault();\n\
                  console.log('kept: ' + e.key);\n\
                }\n\
              });\n\
            </script>";
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "page.html"));
        // A key the page let go of is still the engine's to hand back, unanswered.
        assert_eq!(
            key_press(&mut engine, "x"),
            InputOutcome::Ignored,
            "nothing here takes text"
        );
        assert_eq!(
            key_press(&mut engine, "Tab"),
            InputOutcome::Consumed,
            "this one the page took"
        );
        events.append(&mut engine.pump());
        assert_eq!(
            engine.focus, None,
            "and the ring stayed away, as the page asked"
        );
        assert!(
            console_of(&events).contains(&"Log: kept: Tab".to_string()),
            "and said so: {:?}",
            console_of(&events)
        );

        // A press gives a link the keyboard, and Escape — also refused — does not take it back.
        let press = InputEvent::PointerDown {
            x: 40.0,
            y: 20.0,
            button: 0,
            click_count: 1,
        };
        engine.handle_input(&press);
        assert!(
            engine.focus.is_some(),
            "the control a press lands on takes the keyboard"
        );
        assert_eq!(key_press(&mut engine, "Escape"), InputOutcome::Consumed);
        events.append(&mut engine.pump());
        assert!(
            engine.focus.is_some(),
            "the page kept the keyboard it asked to keep"
        );
        assert!(
            console_of(&events).contains(&"Log: kept: Escape".to_string()),
            "and said that too: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The element with the keyboard is the one a key belongs to, and the page hears it there rather
    /// than as a key that arrived at the document in general.
    #[test]
    fn a_key_reaches_the_element_that_had_the_keyboard() {
        let page = "\
            <title>Focused</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <a id=\"onward\" href=\"two.html\">one</a>\n\
            <script>\n\
              document.getElementById('onward').addEventListener('keydown', function (e) {\n\
                console.log(e.type + ' ' + e.key + ' on ' + e.target.id + ' phase ' + e.eventPhase);\n\
              });\n\
            </script>";
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, mut events) = open(&address(&dir, "page.html"));
        // Pressed and not released: the focus a press earns is the point of it, and the navigation a
        // release would finish is somebody else's business.
        let press = InputEvent::PointerDown {
            x: 40.0,
            y: 20.0,
            button: 0,
            click_count: 1,
        };
        engine.handle_input(&press);
        events.append(&mut engine.pump());
        assert_eq!(
            key_press(&mut engine, "Enter"),
            InputOutcome::Ignored,
            "the engine still has no use for it"
        );
        events.append(&mut engine.pump());
        assert!(
            saw(
                &events,
                |e| matches!(e, NavEvent::Console { text, .. } if text == "keydown Enter on onward phase 2")
            ),
            "the key went to the element that had the keyboard: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The keyboard changing hands is told to both sides of the move, in the DOM's own order and each
    /// naming the other, and it is told *after* the ring has moved rather than asked beforehand. That is
    /// why a handler refusing one changes nothing: the press or key the page was asked about is what
    /// decided the move, and the move is the answer it was given.
    #[test]
    fn a_moving_keyboard_says_who_lost_it_and_who_took_it() {
        let page = "\
            <title>Moving</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <a id=\"one\" href=\"two.html\">one</a><a id=\"two\" href=\"two.html\">two</a>\n\
            <script>\n\
              var say = function (e) {\n\
                e.preventDefault();\n\
                console.log(e.type + ' ' + e.target.id + ' -> '\n\
                          + (e.relatedTarget ? e.relatedTarget.id : 'nobody'));\n\
              };\n\
              document.addEventListener('focus', say, true);\n\
              document.addEventListener('blur', say, true);\n\
              document.addEventListener('focus', function () {\n\
                console.log('focus reached the document');\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let two = engine
            .element_by_id("two")
            .expect("the page's second link is in its document");
        // `Tab` with nothing focused: the keyboard arrives somewhere and there is nobody to say it left.
        key_press(&mut engine, "Tab");
        events.append(&mut engine.pump());
        assert!(engine.focus.is_some(), "the ring landed on the first link");
        // A press on the other control: the pair, the one that lost it first, each naming the other.
        let rect = engine
            .box_for(two)
            .expect("the second link was given a box")
            .rect;
        engine.handle_input(&InputEvent::PointerDown {
            x: rect.x + rect.w / 2.0,
            y: rect.y + rect.h / 2.0,
            button: 0,
            click_count: 1,
        });
        events.append(&mut engine.pump());
        // And `Escape` hands it back, with no element on the far side to take it.
        key_press(&mut engine, "Escape");
        events.append(&mut engine.pump());
        assert_eq!(
            console_of(&events),
            vec![
                "Log: focus one -> nobody".to_string(),
                "Log: blur one -> two".to_string(),
                "Log: focus two -> one".to_string(),
                "Log: blur two -> nobody".to_string(),
            ],
            "each side of each move told once, and never the document at large: {:?}",
            console_of(&events)
        );
        assert!(
            engine.focus.is_none(),
            "the ring is nowhere, however much the page objected to it moving"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A press on part of the page that cannot take a keyboard — a paragraph, a `<div>` — is the reader
    /// pointing at nothing in particular, and the element holding the keyboard is told it has lost it.
    /// What it is not told is that anything gained it: the keyboard has gone nowhere, and an engine that
    /// named the paragraph, or the `<body>`, as its new holder would be reporting a ring that is not drawn
    /// and a `:focus` that matches nothing.
    #[test]
    fn a_press_where_no_keyboard_can_go_gives_it_back() {
        let page = "\
            <title>Plain</title>\n\
            <style>a, p { display: block; width: 240px; height: 40px }</style>\n\
            <a id=\"one\" href=\"two.html\">one</a>\n\
            <p id=\"plain\">not a control</p>\n\
            <script>\n\
              var say = function (e) { console.log(e.type + ' ' + e.target.id); };\n\
              document.addEventListener('focus', say, true);\n\
              document.addEventListener('blur', say, true);\n\
            </script>";
        let dir = workspace(&[("one.html", page), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let link = engine
            .element_by_id("one")
            .expect("the page's link is in its document");
        let plain = engine
            .element_by_id("plain")
            .expect("so is the paragraph under it");
        // Pressed, twice, and never released: the second press is the one that means somewhere else.
        for node in [link, plain] {
            let rect = engine
                .box_for(node)
                .expect("the element was given a box")
                .rect;
            engine.handle_input(&InputEvent::PointerDown {
                x: rect.x + rect.w / 2.0,
                y: rect.y + rect.h / 2.0,
                button: 0,
                click_count: 1,
            });
            events.append(&mut engine.pump());
        }
        assert_eq!(
            console_of(&events),
            vec!["Log: focus one".to_string(), "Log: blur one".to_string()],
            "the keyboard arrived once and left once, nobody being told it arrived again: {:?}",
            console_of(&events)
        );
        assert!(
            engine.focus.is_none(),
            "a press on a paragraph leaves the keyboard with nobody"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A document being left behind is told nothing, this among it: the element that had the keyboard goes
    /// with the page whose listeners have no moment left to act on the news, and the numbers that element
    /// and the next document's elements are known by belong to two different documents.
    #[test]
    fn a_page_being_left_behind_is_told_nothing_about_its_keyboard() {
        let first = "\
            <title>First</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <a id=\"onward\" href=\"two.html\">to the second</a>\n\
            <script>\n\
              var say = function (e) { console.log(e.type + ' ' + e.target.id); };\n\
              document.addEventListener('focus', say, true);\n\
              document.addEventListener('blur', say, true);\n\
            </script>";
        let dir = workspace(&[("one.html", first), ("two.html", SECOND)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        events.clear();
        let link = engine
            .element_by_id("onward")
            .expect("the page's one link is in its document");
        assert!(
            matches!(click_at(&mut engine, link), InputOutcome::Navigate(_)),
            "the press took the keyboard and the release spent the page on it"
        );
        settle(&mut engine, &mut events);
        assert_eq!(
            console_of(&events),
            vec!["Log: focus onward".to_string()],
            "the keyboard arriving was news while the page still held it: {:?}",
            console_of(&events)
        );
        assert!(
            engine.focus.is_none(),
            "the new document has nothing focused"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A realm is made for one document and goes with it, which is what keeps a page's listeners from
    /// outliving the page that wrote them: the next document's elements are not these elements, and the
    /// ids its rows carry are the parser's, not a promise about which numbers came free.
    #[test]
    fn a_pages_listeners_go_with_the_document_that_wrote_them() {
        let first = "\
            <title>First</title>\n\
            <style>a { display: block; width: 240px; height: 40px }</style>\n\
            <a id=\"hook\" href=\"two.html\">to the second</a>\n\
            <script>\n\
              document.addEventListener('click', function () {\n\
                console.log('the first page was clicked');\n\
              });\n\
            </script>";
        let second = "\
            <title>Second</title>\n\
            <style>p { width: 240px; height: 40px }</style>\n\
            <p id=\"hook\">the one behind the first</p>\n\
            <script>\n\
              document.addEventListener('click', function () {\n\
                console.log('the second page was clicked');\n\
              });\n\
            </script>";
        let dir = workspace(&[("one.html", first), ("two.html", second)]);
        let (mut engine, mut events) = open(&address(&dir, "one.html"));
        // The click that gets the reader to the second page belongs to the first, and its listener is
        // entitled to hear it — that page is still the one on screen while its link is being followed.
        let link = engine
            .element_by_id("hook")
            .expect("the first page's link is in its document");
        assert!(
            matches!(click_at(&mut engine, link), InputOutcome::Navigate(_)),
            "with nothing refusing it, the link is the engine's to follow"
        );
        settle(&mut engine, &mut events);
        assert_eq!(
            engine.page_info().title,
            "Second",
            "the reader is on the second page now"
        );
        events.clear();
        // The second document carries an element of the same id and a listener of its own. Clicking it
        // reaches that listener and only that one: the realm the first page's listener lived in was
        // rebuilt when the second document arrived, and took the first page's listeners with it.
        let para = engine
            .element_by_id("hook")
            .expect("the second page's paragraph carries the same id");
        assert_eq!(click_at(&mut engine, para), InputOutcome::Consumed);
        events.append(&mut engine.pump());
        let said = console_of(&events);
        assert!(
            said.contains(&"Log: the second page was clicked".to_string()),
            "the page on screen heard its own click: {said:?}"
        );
        assert!(
            !said.iter().any(|line| line.contains("the first page")),
            "and the page that is gone did not answer for it: {said:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_script_fills_the_jar_and_reads_it_back() {
        let page = scripted(
            r#"document.cookie = "frits=seen; Path=/";
               document.cookie = "second=two; Path=/";
               console.log("read:" + document.cookie);"#,
        );
        let dir = workspace(&[("page.html", page.as_str())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        // The cookie out of a script is the cookie the same page reads back a line later, and the
        // cookie the network half would send on the next request: one jar, not a script-side copy
        // of one. Both are session cookies, so the clock they are compared against does not
        // matter here and `0` says so without pretending to know what time it is.
        let url = engine.page.url.clone();
        let jar = engine.client.jar();
        let written = jar.get(&url, "frits", 0).map(|c| c.value.clone());
        let second = jar.get(&url, "second", 0).map(|c| c.value.clone());
        assert_eq!(
            written.as_deref(),
            Some("seen"),
            "the jar the network holds is the jar the script wrote to"
        );
        assert_eq!(second.as_deref(), Some("two"), "and holds both of them");
        let read = console_of(&events)
            .into_iter()
            .find(|line| line.starts_with("Log: read:"))
            .expect("the page read its own cookies back");
        assert!(
            read.contains("frits=seen") && read.contains("second=two"),
            "the page read {read:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn local_storage_is_shared_by_tabs_only_within_an_origin() {
        let client = Client::default_client().expect("a profile client");
        let mut first = engine_at(client.clone(), "https://example.test/one");
        let mut same = engine_at(client.clone(), "https://example.test:443/two");
        let mut insecure = engine_at(client.clone(), "http://example.test/");
        let mut other_port = engine_at(client.clone(), "https://example.test:444/");
        let mut other_host = engine_at(client, "https://other.test/");

        assert_eq!(
            first
                .evaluate("localStorage.setItem('theme', 'dark'); localStorage.getItem('theme')")
                .expect("the first tab writes storage"),
            "dark"
        );
        assert_eq!(
            same.evaluate("localStorage.getItem('theme')")
                .expect("the same origin reads it"),
            "dark",
            "a default port does not make a different origin"
        );
        assert_eq!(
            insecure.evaluate("localStorage.getItem('theme')").unwrap(),
            "null"
        );
        assert_eq!(
            other_port
                .evaluate("localStorage.getItem('theme')")
                .unwrap(),
            "null"
        );
        assert_eq!(
            other_host
                .evaluate("localStorage.getItem('theme')")
                .unwrap(),
            "null"
        );

        insecure
            .evaluate("localStorage.setItem('theme', 'light')")
            .expect("the insecure origin writes its own value");
        other_port
            .evaluate("localStorage.setItem('theme', 'port')")
            .expect("the other port writes its own value");
        other_host
            .evaluate("localStorage.setItem('theme', 'host')")
            .expect("the other host writes its own value");
        same.evaluate("localStorage.removeItem('missing'); localStorage.clear()")
            .expect("clearing one origin succeeds");
        assert_eq!(
            first.evaluate("localStorage.getItem('theme')").unwrap(),
            "null",
            "clear affects every tab at the origin"
        );
        assert_eq!(
            insecure.evaluate("localStorage.getItem('theme')").unwrap(),
            "light"
        );
        assert_eq!(
            other_port
                .evaluate("localStorage.getItem('theme')")
                .unwrap(),
            "port"
        );
        assert_eq!(
            other_host
                .evaluate("localStorage.getItem('theme')")
                .unwrap(),
            "host"
        );
    }

    #[test]
    fn session_storage_is_isolated_by_tab_and_partitioned_by_origin() {
        let client = Client::default_client().expect("a profile client");
        let mut first = engine_at(client.clone(), "https://example.test/one");
        let mut second = engine_at(client, "https://example.test/two");

        first
            .evaluate(
                "localStorage.setItem('profile', 'yes'); sessionStorage.setItem('tab', 'first')",
            )
            .expect("the first tab writes both areas");
        assert_eq!(
            second
                .evaluate(
                    "[String(localStorage.getItem('profile')), String(sessionStorage.getItem('tab'))].join('|')"
                )
                .expect("the second tab reads both areas"),
            "yes|null",
            "local storage crosses tabs but session storage does not"
        );
        second
            .evaluate("sessionStorage.setItem('tab', 'second')")
            .expect("the second tab writes its own session value");
        assert_eq!(
            first.evaluate("sessionStorage.getItem('tab')").unwrap(),
            "first"
        );
        assert_eq!(
            second.evaluate("sessionStorage.getItem('tab')").unwrap(),
            "second"
        );

        at_url(&mut first, "https://example.test/next");
        assert_eq!(
            first.evaluate("sessionStorage.getItem('tab')").unwrap(),
            "first",
            "the tab keeps its session value at another path on the same origin"
        );
        at_url(&mut first, "https://other.test/");
        assert_eq!(
            first
                .evaluate(
                    "[String(localStorage.getItem('profile')), String(sessionStorage.getItem('tab'))].join('|')"
                )
                .unwrap(),
            "null|null"
        );
        at_url(&mut first, "https://example.test/next");
        assert_eq!(
            first.evaluate("sessionStorage.getItem('tab')").unwrap(),
            "first"
        );

        second.evaluate("sessionStorage.clear()").unwrap();
        assert_eq!(
            second.evaluate("sessionStorage.getItem('tab')").unwrap(),
            "null"
        );
        assert_eq!(
            first.evaluate("sessionStorage.getItem('tab')").unwrap(),
            "first",
            "clearing one tab's session storage leaves another tab alone"
        );
    }

    #[test]
    fn forms_and_their_named_control_collections_are_available_to_scripts() {
        let page = "<!doctype html><form name=compareProductListing>\
                    <input name=\"products[]\"><input name=\"products[]\"><input name=other>\
                    </form>";
        let dir = workspace(&[("form.html", page)]);
        let (mut engine, _) = open(&address(&dir, "form.html"));
        assert_eq!(
            engine
                .evaluate("document.forms['compareProductListing'].elements['products[]'].length")
                .unwrap(),
            "2"
        );
        assert_eq!(
            engine
                .evaluate("document.forms[0] === document.forms['compareProductListing']")
                .unwrap(),
            "true"
        );
        assert_eq!(
            engine
                .evaluate("document.forms['compareProductListing'].elements.other.tagName")
                .unwrap(),
            "INPUT"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_script_that_moves_the_address_bar_moves_the_tab() {
        let first = r#"<title>First</title><script>console.log("before");
               location.href = "second.html";</script>"#;
        let dir = workspace(&[
            ("first.html", first),
            ("second.html", "<title>Second</title>"),
        ]);
        let (engine, events) = open(&address(&dir, "first.html"));
        assert_eq!(
            engine.page_info().url,
            address(&dir, "second.html"),
            "the tab is on the page the script named"
        );
        assert_eq!(
            engine.page_info().title,
            "Second",
            "and shows what that page is called"
        );
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Started)),
            "a move a script made is a navigation the shell sees like any other"
        );
        let lines = console_of(&events);
        assert!(
            lines.iter().any(|l| l == "Log: before"),
            "the script said what it said first"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A throw ends the script that threw and nothing behind it: the scripts after it are still
    /// queued, still run, and still get their effects applied.
    #[test]
    fn a_page_that_throws_loses_the_script_that_threw_and_nothing_behind_it() {
        // A selector with a sibling combinator is one this engine cannot read, and it throws rather
        // than answering with the empty list it cannot honestly mean — which makes it the one call
        // here that a page can get wrong on purpose.
        let page = r#"<title>Two scripts</title>
             <script>console.log("before"); document.querySelector("ul + li"); console.log("never");</script>
             <script>console.log("second script"); document.title = "The second script got here";</script>
             <ul><li>one</li></ul>"#;
        let dir = workspace(&[("page.html", page)]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            lines.iter().any(|l| l == "Log: before"),
            "the first script ran up to the call it cannot make"
        );
        assert!(
            !lines.iter().any(|l| l.contains("never")),
            "a throw stops the statement after it, which is what a throw is for: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.starts_with("Error: uncaught:")),
            "and it says what went wrong rather than going quiet: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l == "Log: second script"),
            "the document kept the scripts behind the one that failed: {lines:?}"
        );
        assert_eq!(
            engine.page_info().title,
            "The second script got here",
            "and those scripts still reach the engine"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_timer_waits_and_a_timer_cancelled_does_not() {
        let page = scripted(
            r#"var n = 0;
               var id = setInterval(function () {
                 n = n + 1;
                 console.log("tick " + n);
                 if (n === 3) { clearInterval(id); }
               }, 20);
               setTimeout(function () { console.log("once"); }, 5);
               clearTimeout(setTimeout(function () { console.log("never"); }, 300));"#,
        );
        let dir = workspace(&[("page.html", page.as_str())]);
        let (mut engine, mut events) = open(&address(&dir, "page.html"));
        // The clock is the shell's, so a test that wants a timer to have waited has to wait; the
        // pump is what moves it, and nothing inside the engine sleeps on its own.
        let until = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < until {
            events.extend(engine.pump());
            if !engine.has_pending_work() && console_of(&events).iter().any(|l| l == "Log: tick 3")
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines = console_of(&events);
        assert!(
            lines.iter().any(|l| l == "Log: once"),
            "a timeout waited out its delay: {lines:?}"
        );
        for n in 1..=3 {
            assert!(
                lines.iter().any(|l| l == &format!("Log: tick {n}")),
                "an interval fired its {n}th time: {lines:?}"
            );
        }
        assert!(
            !lines.iter().any(|l| l.contains("never")),
            "a timeout cleared before it came due is not a timeout that fired"
        );
        assert!(
            !engine.has_pending_work(),
            "and the clock is empty again once the page has cancelled what it armed"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A classic `<script src>` holds up every script written behind it, the inline ones included,
    /// so the order the console comes out in is the whole of the proof that the fetched script ran
    /// in the place the page wrote it rather than whenever its bytes happened to land. Running
    /// scripts as they arrive would make a page's order depend on which of its files is read
    /// first, which is how a page that works on a fast machine breaks on a slow one.
    #[test]
    fn a_script_in_another_file_runs_where_the_page_wrote_it() {
        let page = "<title>Ordered</title>\n\
             <script>console.log('first, inline');</script>\n\
             <script src=\"app.js\"></script>\n\
             <script>console.log('third, inline');</script>\n";
        // The file's script renames the tab as well as speaking, so the assertions below cover the
        // effects of a script that came in from a file and not only its position in the queue.
        let app = "console.log('second, from the file'); document.title = 'Named by the file';";
        let dir = workspace(&[("page.html", page.as_bytes()), ("app.js", app.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        assert_eq!(
            console_of(&events),
            [
                "Log: first, inline",
                "Log: second, from the file",
                "Log: third, inline"
            ],
            "document order, with the script that had to be fetched in the middle of it"
        );
        assert_eq!(
            engine.page_info().title,
            "Named by the file",
            "a script read off disk renames the tab exactly as one written into the page does"
        );
        assert_eq!(
            engine.page.requests, 2,
            "the page and the script it asked for"
        );
        assert_eq!(
            engine.page.state,
            LoadState::Complete,
            "and the load waited for the script"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_script_inserted_by_a_page_is_fetched_and_tells_its_element_it_loaded() {
        let page = r#"<title>Dynamic</title><script>
            var s = document.createElement('script');
            s.src = 'dynamic.js';
            s.onload = function (event) {
                console.log('loaded:' + event.type + ':' + (event.target === this) + ':' +
                    this.src + ':' + event.cancelable + ':' + event.bubbles);
                this.remove();
            };
            document.head.append(s);
            console.log('inserted:' + s.src);
        </script>"#;
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("dynamic.js", b"console.log('dynamic ran');".as_slice()),
        ]);
        let (mut engine, events) = open(&address(&dir, "page.html"));
        assert_eq!(
            console_of(&events),
            [
                "Log: inserted:dynamic.js",
                "Log: dynamic ran",
                "Log: loaded:load:true:dynamic.js:false:false",
            ],
            "the inserted script runs, then its own load handler hears the result"
        );
        assert_eq!(engine.page.requests, 2, "the page and its dynamic script");
        assert_eq!(engine.page.state, LoadState::Complete);
        assert_eq!(
            engine
                .evaluate("document.getElementsByTagName('script').length")
                .ok()
                .as_deref(),
            Some("1"),
            "the load handler removed the dynamic element without replaying the original script"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_webpack_style_script_loader_completes_and_removes_its_element() {
        let page = r#"<title>Webpack dynamic</title><script>
            var callbacks = [];
            var s = document.createElement('script');
            s.src = 'webpack-chunk.js';
            callbacks.push(function (event) {
                console.log('chunk callback:' + event.type);
            });
            var finish = function (original, event) {
                s.onerror = s.onload = null;
                clearTimeout(timer);
                var waiting = callbacks;
                callbacks = [];
                waiting.forEach(function (callback) { callback(event); });
                s.remove();
                if (original) return original(event);
            };
            var timer = setTimeout(function () {
                finish(0, {type: 'timeout'});
            }, 12000);
            s.onerror = finish.bind(0, s.onerror);
            s.onload = finish.bind(0, s.onload);
            document.head.append(s);
        </script>"#;
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            (
                "webpack-chunk.js",
                b"console.log('webpack chunk ran');".as_slice(),
            ),
        ]);
        let (mut engine, events) = open(&address(&dir, "page.html"));
        assert_eq!(
            console_of(&events),
            ["Log: webpack chunk ran", "Log: chunk callback:load"],
            "the bound loader callback runs after the chunk and cleans up its element"
        );
        assert_eq!(
            engine
                .evaluate("document.getElementsByTagName('script').length")
                .ok()
                .as_deref(),
            Some("1"),
            "only the original inline script remains"
        );
        assert_eq!(engine.page.state, LoadState::Complete);
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn a_failed_dynamic_script_tells_its_element_and_still_finishes_the_page() {
        let page = r#"<title>Dynamic error</title><script>
            var s = document.createElement('script');
            s.src = 'missing-dynamic.js';
            s.onerror = function (event) {
                console.log('error:' + event.type + ':' + (event.target === this) + ':' +
                    event.cancelable + ':' + event.bubbles);
            };
            document.head.appendChild(s);
        </script>"#;
        let dir = workspace(&[("page.html", page.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            lines
                .iter()
                .any(|line| line == "Log: error:error:true:false:false"),
            "the script element received its non-bubbling, non-cancelable error: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("Error:") && line.contains("missing-dynamic.js")),
            "the fetch failure is still reported: {lines:?}"
        );
        assert_eq!(engine.page.state, LoadState::Complete);
        assert!(saw(&events, |event| matches!(event, NavEvent::Finished)));
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn an_inline_script_inserted_by_a_page_runs_without_replaying_the_document_scripts() {
        let page = r#"<title>Inline dynamic</title><script>
            var s = document.createElement('script');
            s.textContent = "console.log('inline dynamic ran')";
            document.head.append(s);
        </script>"#;
        let dir = workspace(&[("page.html", page.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        assert_eq!(console_of(&events), ["Log: inline dynamic ran"]);
        assert_eq!(
            engine.page.requests, 1,
            "an inline insertion needs no fetch"
        );
        assert_eq!(engine.page.state, LoadState::Complete);
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn duplicate_script_urls_keep_their_own_elements_and_listeners() {
        let page = r#"<title>Duplicate dynamic</title><script>
            var make = function (id) {
                var s = document.createElement('script');
                s.id = id;
                s.src = 'same.js';
                s.addEventListener('load', function () {
                    console.log('loaded ' + this.id);
                });
                document.head.append(s);
            };
            make('one');
            make('two');
        </script>"#;
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("same.js", b"console.log('same ran');".as_slice()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert_eq!(
            lines.iter().filter(|line| *line == "Log: same ran").count(),
            2,
            "each script element executes the fetched body: {lines:?}"
        );
        for expected in ["Log: loaded one", "Log: loaded two"] {
            assert!(
                lines.iter().any(|line| line == expected),
                "{lines:?} lacks {expected}"
            );
        }
        assert_eq!(engine.page.requests, 3, "the page and two element requests");
        assert_eq!(engine.page.state, LoadState::Complete);
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A script that is not there is a page missing one script, not a page that failed to load:
    /// the reader stays where they are, the console says which script is missing, and the scripts
    /// written behind it still run. A missing reply still has to be *treated* as an answer — a
    /// queue that waited on a file that will never arrive takes the `load` event with it, and the
    /// tab spins for the rest of the afternoon.
    #[test]
    fn a_script_that_is_not_there_is_said_so_and_holds_nothing_up() {
        let page = "<title>Half a page</title>\n\
             <script src=\"missing.js\"></script>\n\
             <script>\n\
             console.log('the one behind it');\n\
             document.addEventListener('DOMContentLoaded', function () { console.log('ready anyway'); });\n\
             </script>\n";
        let dir = workspace(&[("page.html", page.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("Error:") && l.contains("missing.js")),
            "the page was told which of its scripts it is missing: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l == "Log: the one behind it"),
            "and went on regardless: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l == "Log: ready anyway"),
            "a script that refused to arrive is still an answer, so the document gets ready: {lines:?}"
        );
        let info = engine.page_info();
        assert!(
            !info.loading && info.progress >= 0.999,
            "a missing script leaves no tab loading forever"
        );
        assert_eq!(
            info.title, "Half a page",
            "the page that did arrive keeps its own name"
        );
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Finished)),
            "the load finished, one script short"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The two moments a document can be asked about while nothing is dispatched to the elements
    /// inside it: its own scripts having run, and everything it named having come back. They are two
    /// moments rather than one because a picture is not a reason to hold up a page's scripts, and
    /// `readyState` is what a listener reads to work out which of them it is being told about.
    #[test]
    fn a_document_says_when_its_scripts_are_done_and_when_it_is_whole() {
        let page = "<title>Ready</title><img src=\"pic.png\">\n\
             <script>\n\
             console.log('during: ' + document.readyState);\n\
             document.addEventListener('DOMContentLoaded', function () {\n\
               console.log('ready: ' + document.readyState);\n\
             });\n\
             window.addEventListener('load', function () {\n\
               console.log('whole: ' + document.readyState);\n\
             });\n\
             console.log('after: ' + document.readyState);\n\
             </script>\n";
        let pic = png(2, 2, [40, 120, 40, 255]);
        let dir = workspace(&[("page.html", page.as_bytes()), ("pic.png", pic.as_slice())]);
        let (_, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        for expected in [
            "Log: during: loading",
            "Log: after: loading",
            "Log: ready: interactive",
            "Log: whole: complete",
        ] {
            assert!(
                lines.iter().any(|l| l == expected),
                "{lines:?} has no {expected:?}"
            );
        }
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn reextract_does_not_reload_images_evicted_from_the_pixel_budget() {
        let page = "<title>Budget</title><img src=one.png><img src=two.png><img src=three.png>";
        let one = png(32, 32, [200, 40, 40, 255]);
        let two = png(32, 32, [40, 200, 40, 255]);
        let three = png(32, 32, [40, 40, 200, 255]);
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("one.png", one.as_slice()),
            ("two.png", two.as_slice()),
            ("three.png", three.as_slice()),
        ]);
        let mut engine = Engine::new();
        // Each decoded image is 4096 bytes. The first two are evicted as the third arrives.
        engine.resources = Resources::new(5000);
        let mut events = Vec::new();
        engine
            .load(&LoadRequest::new(address(&dir, "page.html"), 800.0, 600.0))
            .expect("a file address is loadable");
        settle(&mut engine, &mut events);
        assert_eq!(engine.page.requests, 4, "document and three pictures");
        assert_eq!(engine.resources.image_count(), 1, "the budget evicted two");
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, NavEvent::Finished))
                .count(),
            1
        );

        // A DOM walk with no new or changed image is not a reason to fetch the evicted pictures
        // again. In particular, it must not reopen the completed load or emit Finished twice.
        engine.js_reextract();
        settle(&mut engine, &mut events);
        assert_eq!(engine.page.requests, 4, "unchanged images stayed settled");
        assert_eq!(engine.page.state, LoadState::Complete);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, NavEvent::Finished))
                .count(),
            1,
            "an unrelated re-extraction did not finish the page twice"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn image_elements_load_report_state_and_tell_their_own_listeners() {
        let page = r#"<!doctype html><html><body>
             <img id="hero" src="pic.png" width="20" height="30">
             <img id="broken" src="missing.png">
             <script>
               window.imageEvents = [];
               var hero = document.getElementById('hero');
               hero.addEventListener('load', function () {
                 window.imageEvents.push('hero-load:' + hero.naturalWidth + 'x' +
                   hero.naturalHeight + ':' + hero.complete);
               });
               hero.addEventListener('error', function () { window.imageEvents.push('hero-error'); });
               var broken = document.getElementById('broken');
               broken.addEventListener('error', function () {
                 window.imageEvents.push('broken-error:' + broken.complete + ':' + broken.naturalWidth);
               });
               window.dynamic = new Image();
               window.dynamicEvents = [];
               window.dynamic.src = 'dynamic.png';
               window.dynamic.onload = function () {
                 window.dynamicEvents.push('dynamic-load:' + window.dynamic.naturalWidth + 'x' +
                   window.dynamic.naturalHeight);
               };
               window.dynamic.onerror = function () { window.dynamicEvents.push('dynamic-error'); };
               console.log('dom:' + [document.images.length,
                 hero instanceof HTMLImageElement, hero.width, hero.height].join('|'));
             </script>
           </body></html>"#;
        let pic = png(2, 3, [40, 120, 40, 255]);
        let dynamic = png(2, 3, [120, 40, 40, 255]);
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("pic.png", pic.as_slice()),
            ("dynamic.png", dynamic.as_slice()),
        ]);
        let (mut engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            lines.iter().any(|line| line == "Log: dom:2|true|20|30"),
            "the image collection and rendered attributes are visible: {lines:?}"
        );
        let heard = engine
            .evaluate("window.imageEvents.join('|')")
            .expect("read parser image events");
        assert!(
            heard.contains("hero-load:2x3:true"),
            "a decoded parser image reports its intrinsic size and completion: {heard}"
        );
        assert!(
            heard.contains("broken-error:true:0"),
            "a failed image is complete with no intrinsic size: {heard}"
        );
        assert_eq!(
            engine
                .evaluate("window.dynamicEvents.join('|')")
                .expect("read the detached image event"),
            "dynamic-load:2x3",
            "new Image loads even without being appended"
        );
        assert_eq!(
            engine
                .evaluate(
                    "[
                  document.images.length,
                  hero.naturalWidth, hero.naturalHeight, hero.complete,
                  hero.currentSrc === hero.src,
                  broken.complete, broken.naturalWidth,
                  window.dynamic.naturalWidth, window.dynamic.naturalHeight,
                  window.dynamic.complete
                ].join('|')"
                )
                .expect("read final image state"),
            "2|2|3|true|true|true|0|2|3|true"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    // -- async and defer -------------------------------------------------------------------------
    //
    // `async` and `defer` are the page saying which of the two things it is willing to give up:
    // waiting for the bytes, or running in the order it wrote them. An engine that has the whole
    // document in hand already asks for every script the moment it lands, so what the marks are
    // worth here is the waiting they take away — and which queues the document empties before it
    // calls itself ready.

    /// `defer` is the mark on a script the page would rather not wait for, but still wants run in the
    /// order it wrote it and before `DOMContentLoaded`. Both halves matter: run deferred scripts as
    /// they arrive and a page whose two deferred files come back the other way round runs its
    /// initialisation backwards, which is a bug that shows up on somebody else's connection rather
    /// than in review.
    #[test]
    fn a_deferred_script_waits_for_the_page_and_keeps_its_place_in_it() {
        let page = "<title>Deferred</title>\n\
             <script>console.log('first, inline');</script>\n\
             <script defer src=\"second.js\"></script>\n\
             <script defer src=\"third.js\"></script>\n\
             <script>\n\
             console.log('fourth, inline');\n\
             document.addEventListener('DOMContentLoaded', function () { console.log('sixth, ready'); });\n\
             </script>\n";
        let second = "console.log('second, deferred');";
        let third = "console.log('third, deferred');";
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("second.js", second.as_bytes()),
            ("third.js", third.as_bytes()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        let turn = |what: &str| {
            lines
                .iter()
                .position(|l| l.contains(what))
                .unwrap_or_else(|| panic!("{lines:?} has no {what:?}"))
        };
        assert!(
            turn("first, inline") < turn("fourth, inline"),
            "a deferred script holds up nothing written beside it: {lines:?}"
        );
        assert!(
            turn("fourth, inline") < turn("second, deferred"),
            "and it waits for the scripts written behind it as well, which is the other half of \
             the mark: {lines:?}"
        );
        assert_eq!(
            lines[turn("second, deferred") + 1],
            "Log: third, deferred",
            "the two deferred scripts ran in the order the page wrote them, not the order its \
             files came back: {lines:?}"
        );
        assert!(
            turn("third, deferred") < turn("sixth, ready"),
            "`DOMContentLoaded` waiting for the deferred scripts is the reason `defer` exists: {lines:?}"
        );
        assert_eq!(
            engine.page.requests, 3,
            "the page and the two scripts it asked for"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// The half of `defer` above is a rule about two queues rather than about one, and no page
    /// fixture can put them out of step: every script a `file:` page names is asked for in the pump
    /// the document lands in and answered in the next, so the blocking script is always in hand
    /// before the deferred queue is looked at. The state the rule is about is therefore built here —
    /// a blocking script still owed a reply, a deferred one already holding its bytes — because that
    /// is the state one slow server and one fast one put a real page in, and the only state in which
    /// running the deferred queue early is something an engine can get wrong.
    #[test]
    fn a_deferred_script_waits_for_a_blocking_one_still_on_the_wire() {
        let mut engine = Engine::new();
        engine.js_scripts.push_back(JsScript {
            key: "slow.js".into(),
            node: None,
            external: true,
            text: None,
            expected: true,
            module: false,
            module_url: String::new(),
            module_pending: false,
        });
        engine.js_defer.push_back(JsScript {
            key: "ready.js".into(),
            node: None,
            external: true,
            text: Some("console.log('deferred');".into()),
            expected: false,
            module: false,
            module_url: String::new(),
            module_pending: false,
        });
        engine.pump_scripts();
        assert!(
            console_of(&engine.events).is_empty(),
            "a deferred script holds its bytes and its turn while the page waits for a script \
             written above it"
        );
        assert_eq!(
            engine.js_defer.len(),
            1,
            "and stays in the queue that waits for the page"
        );
        assert!(
            !engine.js_ready,
            "a page still waiting for a script has not reached ready"
        );

        // The reply the page was waiting for arrives. Everything queued behind it — the rest of its
        // own scripts, then the deferred ones — goes in the order the page wrote them.
        let front = engine
            .js_scripts
            .front_mut()
            .expect("the blocking script is still queued");
        front.text = Some("console.log('blocking');".into());
        front.expected = false;
        engine.pump_scripts();
        assert_eq!(
            console_of(&engine.events),
            ["Log: blocking", "Log: deferred"],
            "the page's own script ran first and the deferred one followed it"
        );
        assert!(
            engine.js_ready,
            "and only once both queues had run dry did the document call itself ready"
        );
    }

    /// An `async` script is the page saying *do not wait for this one*. In an engine that already
    /// has every byte of the document there is no earlier moment it could have been asked for, so
    /// everything the mark is worth here is the waiting it removes: the document calls itself ready
    /// with the script still out. The load does wait for it, because what `async` gives up is the
    /// order and the waiting, not the page's own household of requests.
    #[test]
    fn an_async_script_runs_when_it_lands_and_nobody_waits_for_it() {
        let page = "<title>Async</title>\n\
             <script async src=\"late.js\"></script>\n\
             <script>\n\
             console.log('inline, and not waiting');\n\
             document.addEventListener('DOMContentLoaded', function () { console.log('ready, and not waiting'); });\n\
             </script>\n";
        let late = "console.log('late, when it landed');\n\
                    window.addEventListener('load', function () { console.log('whole, with it'); });";
        let dir = workspace(&[("page.html", page.as_bytes()), ("late.js", late.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        assert_eq!(
            console_of(&events),
            [
                "Log: inline, and not waiting",
                "Log: ready, and not waiting",
                "Log: late, when it landed",
                "Log: whole, with it",
            ],
            "the document got ready around the script that was still out, and that script still \
             made it in time for the load"
        );
        let info = engine.page_info();
        assert_eq!(
            info.title, "Async",
            "the page kept the name its own script gave it"
        );
        assert!(
            !info.loading && info.progress >= 0.999,
            "and the page finished, async script and all"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Both marks ask for the same thing where a script has no `src`: there is no fetch for either
    /// of them to be about. HTML reads neither, so an inline script marked `async` runs exactly
    /// where it is written — worth pinning down, because sorting on the mark alone would push it
    /// behind scripts the page wrote after it.
    #[test]
    fn a_mark_on_a_script_with_nothing_to_fetch_marks_nothing() {
        let page = "<title>Marks without a fetch</title>\n\
             <script async>console.log('first, marked async');</script>\n\
             <script defer>console.log('second, marked defer');</script>\n\
             <script>console.log('third, marked nothing');</script>\n";
        let dir = workspace(&[("page.html", page.as_bytes())]);
        let (_, events) = open(&address(&dir, "page.html"));
        assert_eq!(
            console_of(&events),
            [
                "Log: first, marked async",
                "Log: second, marked defer",
                "Log: third, marked nothing",
            ],
            "three inline scripts ran in the order they were written, marks and all"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A deferred or async script that is not there is the same accident as a blocking one that is
    /// not there, and it is the worse for happening in a queue that holds `DOMContentLoaded` in its
    /// hand: a deferred script never treated as answered is a page that never becomes ready, over a
    /// script the page had already said it did not want to wait for.
    #[test]
    fn a_deferred_or_async_script_that_is_not_there_is_still_an_answer() {
        let page = "<title>Neither came</title>\n\
             <script async src=\"nope-async.js\"></script>\n\
             <script defer src=\"nope-defer.js\"></script>\n\
             <script>\n\
             document.addEventListener('DOMContentLoaded', function () { console.log('ready'); });\n\
             </script>\n";
        let dir = workspace(&[("page.html", page.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        for missing in ["nope-async.js", "nope-defer.js"] {
            assert!(
                lines
                    .iter()
                    .any(|l| l.starts_with("Error:") && l.contains(missing)),
                "the page was told which of its scripts it is missing: {lines:?}"
            );
        }
        assert!(
            lines.iter().any(|l| l == "Log: ready"),
            "and the document got ready regardless: {lines:?}"
        );
        let info = engine.page_info();
        assert_eq!(
            info.title, "Neither came",
            "the page that did arrive keeps its own name"
        );
        assert!(
            !info.loading && info.progress >= 0.999,
            "and nothing is left waiting on a file that was never there"
        );
        assert!(
            saw(&events, |e| matches!(e, NavEvent::Finished)),
            "the load finished, two scripts short"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Non-JavaScript blocks stay data, while both inline modules and classic scripts execute.
    #[test]
    fn inline_modules_run_and_non_javascript_blocks_stay_data() {
        let page = "<title>Types</title>\n\
             <script type=\"application/json\">console.log('the json ran');</script>\n\
             <script type=\"module\">console.log('the module ran');</script>\n\
             <script type=\"text/javascript\">console.log('the classic ran');</script>\n";
        let dir = workspace(&[("page.html", page.as_bytes())]);
        let (_, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(lines.iter().any(|l| l == "Log: the classic ran"));
        assert!(
            lines.iter().any(|l| l == "Log: the module ran"),
            "{lines:?}"
        );
        assert!(!lines.iter().any(|l| l.contains("json ran")));
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// An external module's static graph is fetched through the engine, then evaluated once all of
    /// its sources are present. The document waits for that graph and finishes normally.
    #[test]
    fn external_module_loads_its_graph_and_finishes() {
        let page = "<title>Modules</title><script type=\"module\" src=\"main.js\"></script>";
        let main = "import { value } from './dep.js'; console.log('module:' + value);";
        let dep = "export const value = 'loaded';";
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("main.js", main.as_bytes()),
            ("dep.js", dep.as_bytes()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(lines.iter().any(|l| l == "Log: module:loaded"), "{lines:?}");
        assert!(!engine.page_info().loading, "{lines:?}");
        assert_eq!(engine.page.requests, 3, "page, root module, and dependency");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// JSON attributes travel with the import request, and the answer becomes a synthetic module.
    #[test]
    fn external_module_loads_a_json_dependency() {
        let page = "<title>JSON module</title><script type=\"module\" src=\"main.js\"></script>";
        let main = "import data from './data.json' with { type: 'json' }; console.log('json:' + data.value);";
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("main.js", main.as_bytes()),
            ("data.json", r#"{"value":"loaded"}"#.as_bytes()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            lines.iter().any(|line| line == "Log: json:loaded"),
            "{lines:?}"
        );
        assert!(!engine.page_info().loading, "{lines:?}");
        assert_eq!(engine.page.requests, 3, "page, root module, and JSON");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Inline modules use the document for relative resolution but have their own cache identity.
    #[test]
    fn inline_module_imports_resolve_against_the_document() {
        let page = "<title>Inline graph</title><script type=\"module\">\
                    import { value } from './dep.js'; console.log('inline:' + value);\
                    </script>";
        let dep = "export const value = 'loaded';";
        let dir = workspace(&[("page.html", page.as_bytes()), ("dep.js", dep.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(lines.iter().any(|l| l == "Log: inline:loaded"), "{lines:?}");
        assert!(!engine.page_info().loading, "{lines:?}");
        assert_eq!(engine.page.requests, 2, "the inline root was not fetched");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// `async` modules use the same graph loader without joining the deferred queue.
    #[test]
    fn async_module_loads_its_graph() {
        let page =
            "<title>Async module</title><script async type=\"module\" src=\"main.js\"></script>";
        let main = "import { value } from './dep.js'; console.log('async:' + value);";
        let dep = "export const value = 'loaded';";
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("main.js", main.as_bytes()),
            ("dep.js", dep.as_bytes()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(lines.iter().any(|l| l == "Log: async:loaded"), "{lines:?}");
        assert!(!engine.page_info().loading, "{lines:?}");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A cycle resolves back to the already parsed root instead of fetching or parsing it again.
    #[test]
    fn module_cycles_reuse_the_root_module() {
        let page = "<title>Cycle</title><script type=\"module\" src=\"main.js\"></script>";
        let main = "import { b } from './b.js'; export const a = 'a'; console.log('main:' + b());";
        let dependency = "import { a } from './main.js'; export function b() { return a; }";
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("main.js", main.as_bytes()),
            ("b.js", dependency.as_bytes()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(lines.iter().any(|l| l == "Log: main:a"), "{lines:?}");
        assert!(!engine.page_info().loading, "{lines:?}");
        assert_eq!(engine.page.requests, 3);
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Two roots can share a dependency without evaluating that dependency twice.
    #[test]
    fn shared_module_dependency_runs_once() {
        let page = "<title>Shared</title>\
                    <script type=\"module\" src=\"one.js\"></script>\
                    <script type=\"module\" src=\"two.js\"></script>";
        let one = "import { value } from './shared.js'; console.log('one:' + value);";
        let two = "import { value } from './shared.js'; console.log('two:' + value);";
        let shared = "console.log('shared'); export const value = 'ok';";
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("one.js", one.as_bytes()),
            ("two.js", two.as_bytes()),
            ("shared.js", shared.as_bytes()),
        ]);
        let (_, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert_eq!(
            lines.iter().filter(|l| *l == "Log: shared").count(),
            1,
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l == "Log: one:ok"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "Log: two:ok"), "{lines:?}");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A redirected module keeps its final address as the base for its own imports. The loopback
    /// server makes the redirect and the different final directory observable on the wire.
    #[test]
    fn redirected_module_imports_resolve_against_the_final_url() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("loopback address").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let html = "<title>Redirect</title><script type=\"module\" src=\"/main.js\"></script>";
        let server = std::thread::spawn(move || {
            let mut paths = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while paths.len() < 4 && Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("accept loopback request: {error}"),
                };
                // The listener is nonblocking so the accept loop can observe its deadline.
                // Accepted streams may inherit that mode on macOS; request headers need a
                // blocking read with a timeout rather than a spurious WouldBlock panic.
                stream
                    .set_nonblocking(false)
                    .expect("blocking request stream");
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .expect("request read timeout");
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let count = stream.read(&mut buffer).expect("read request head");
                    assert!(count > 0, "client closed before sending headers");
                    request.extend_from_slice(&buffer[..count]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&request);
                let path = head
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .expect("request target")
                    .to_string();
                paths.push(path.clone());
                let (status, headers, body) = match path.as_str() {
                    "/page.html" => (
                        "200 OK",
                        "Content-Type: text/html; charset=utf-8".to_string(),
                        html.as_bytes().to_vec(),
                    ),
                    "/main.js" => (
                        "302 Found",
                        "Location: /assets/final.js".to_string(),
                        Vec::new(),
                    ),
                    "/assets/final.js" => (
                        "200 OK",
                        "Content-Type: text/javascript".to_string(),
                        b"import { value } from './dep.js'; console.log(import.meta.url + ':' + value);"
                            .to_vec(),
                    ),
                    "/assets/dep.js" => (
                        "200 OK",
                        "Content-Type: text/javascript".to_string(),
                        b"export const value = 'redirected';".to_vec(),
                    ),
                    _ => ("404 Not Found", String::new(), Vec::new()),
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("response head");
                stream.write_all(&body).expect("response body");
            }
            paths
        });
        let origin = format!("http://127.0.0.1:{port}");
        let (engine, events) = open(&format!("{origin}/page.html"));
        let paths = server.join().expect("loopback module server");
        assert_eq!(
            paths,
            [
                "/page.html",
                "/main.js",
                "/assets/final.js",
                "/assets/dep.js"
            ]
        );
        let lines = console_of(&events);
        assert!(
            lines.contains(&format!("Log: {origin}/assets/final.js:redirected")),
            "{lines:?}"
        );
        assert!(!engine.page_info().loading, "{lines:?}");
    }

    /// Async roots can ask for the same dependency before either one has its answer. That is the
    /// case where a URL cache alone is not enough: the second request must join the first job.
    #[test]
    fn async_modules_coalesce_a_shared_inflight_dependency() {
        let page = "<title>Concurrent modules</title>\
                    <script async type=\"module\" src=\"one.js\"></script>\
                    <script async type=\"module\" src=\"two.js\"></script>";
        let one = "import { value } from './shared.js'; console.log('one:' + value);";
        let two = "import { value } from './shared.js'; console.log('two:' + value);";
        let shared = "console.log('shared'); export const value = 'ok';";
        let dir = workspace(&[
            ("page.html", page.as_bytes()),
            ("one.js", one.as_bytes()),
            ("two.js", two.as_bytes()),
            ("shared.js", shared.as_bytes()),
        ]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert_eq!(
            lines.iter().filter(|line| *line == "Log: shared").count(),
            1,
            "{lines:?}"
        );
        assert!(lines.iter().any(|line| line == "Log: one:ok"), "{lines:?}");
        assert!(lines.iter().any(|line| line == "Log: two:ok"), "{lines:?}");
        assert!(!engine.page_info().loading, "{lines:?}");
        assert_eq!(
            engine.page.requests, 4,
            "document, two roots, and one shared dependency: {lines:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A missing dependency is an answered failure, not an endless pending module or a load event
    /// that never arrives.
    #[test]
    fn a_missing_module_dependency_fails_without_pending_work() {
        let page = "<title>Missing module</title><script type=\"module\" src=\"main.js\"></script>";
        let main = "import './missing.js'; console.log('must not run');";
        let dir = workspace(&[("page.html", page.as_bytes()), ("main.js", main.as_bytes())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            !lines.iter().any(|l| l.contains("must not run")),
            "{lines:?}"
        );
        assert!(lines.iter().any(|l| l.starts_with("Error:")), "{lines:?}");
        assert!(!engine.page_info().loading, "{lines:?}");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// One jar and two views of it: a cookie the server marked `HttpOnly` goes out on the wire and
    /// never near a script, and a script may not write over the one that is there. Refusing both is
    /// the only way the mark means anything in an engine with a single jar, and the page reading
    /// `document.cookie` back is where a leak of it would show up.
    #[test]
    fn a_cookie_the_server_kept_from_scripts_stays_kept() {
        let page = scripted("console.log('read:' + document.cookie); document.cookie = 'token=written-by-the-page';");
        let dir = workspace(&[("page.html", page.as_str())]);
        let url = address(&dir, "page.html");
        let mut engine = Engine::new();
        let parsed = Url::parse(&url).expect("a file address parses");
        // Both go in through the door the network uses — `from_http` is what marks one as the
        // server's own — so the only difference between them is the mark the server put on it.
        engine
            .client
            .jar()
            .set_from_response(&parsed, "plain=visible; Path=/", true, now_secs());
        engine.client.jar().set_from_response(
            &parsed,
            "token=secret; Path=/; HttpOnly",
            true,
            now_secs(),
        );
        let mut events = Vec::new();
        engine
            .load(&LoadRequest::new(&url, 800.0, 600.0))
            .expect("a file address is loadable");
        settle(&mut engine, &mut events);

        let read = console_of(&events)
            .into_iter()
            .find(|line| line.starts_with("Log: read:"))
            .expect("the page read its own cookies");
        assert!(
            read.contains("plain=visible"),
            "the ordinary one is the page's to read: {read}"
        );
        assert!(
            !read.contains("secret"),
            "the `HttpOnly` one is not, on a page that reached it \
             through a script: {read}"
        );
        assert_eq!(
            engine
                .client
                .jar()
                .get(&parsed, "token", now_secs())
                .map(|c| c.value.clone()),
            Some("secret".to_string()),
            "and a script that wrote over an `HttpOnly` cookie wrote nothing at all"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// Time inside the realm is a row of its own in the inspector, which is only worth having if
    /// the number is measured: a page that spent half a second in its own callbacks should not
    /// have it charged to the network, and a page of text and pictures should show nothing there
    /// at all because it never had a realm built for it.
    #[test]
    fn what_a_page_spent_in_the_realm_is_measured_and_nobody_elses_is_charged_for_it() {
        let page = scripted("var total = 0; for (var i = 0; i < 60000; i++) { total += i; } console.log('sum ' + total);");
        let dir = workspace(&[("page.html", page.as_str())]);
        let (engine, events) = open(&address(&dir, "page.html"));
        let stats = engine.stats();
        assert!(
            stats.script_ms > 0.0,
            "a page with a realm in it spent measurable time in it: {stats:?}"
        );
        assert_eq!(
            stats.requests, 1,
            "and none of that time was spent waiting for a server"
        );
        assert!(
            console_of(&events)
                .iter()
                .any(|l| l == "Log: sum 1799970000"),
            "the loop the page wrote is the loop that ran: {:?}",
            console_of(&events)
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    /// A table's columns are where the pointer is sent. The second cell of a row is a box
    /// of its own, beside the first rather than under it — the table's own 2px gap between
    /// them, which is the first thing that makes them two boxes — and a press in the middle
    /// of it belongs to that cell, which is only true because the row was laid out as a grid
    /// and because the row and the table around it are boxes the pointer walk can pass
    /// through on the way.
    #[test]
    fn a_press_lands_on_the_cell_the_columns_put_it_in() {
        let dir = workspace(&[(
            "one.html",
            "<!doctype html><title>Table</title><table><tr><td id=a>first</td><td id=b>second</td></tr></table>",
        )]);
        let (engine, _) = open(&address(&dir, "one.html"));
        let a = engine.element_by_id("a").expect("the first cell has a box");
        let b = engine.element_by_id("b").expect("and so the second");
        let ra = engine.box_for(a).expect("a box for the first").rect;
        let rb = engine.box_for(b).expect("a box for the second").rect;
        assert_eq!(ra.y, rb.y, "one row, one line of cells: {ra:?} {rb:?}");
        assert!(
            (rb.x - (ra.x + ra.w + 2.0)).abs() < 0.01,
            "the second begins where the first ends, gap and all: {ra:?} {rb:?}"
        );

        let hit = engine
            .hit(rb.x + rb.w / 2.0, rb.y + rb.h / 2.0)
            .expect("the second cell is under the pointer");
        assert_eq!(
            hit.node, b,
            "and the pointer stands on it, not on its neighbour"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn script_text_table_matches_every_subtree_without_recursion() {
        let mut engine = Engine::new();
        let doc = &mut engine.page.doc;
        let tag = doc.intern("div");
        let mut parent = NodeId::ROOT;
        for _ in 0..2048 {
            let node = doc.create_element(tag);
            doc.append(parent, node);
            parent = node;
        }
        let first = doc.create_text("first".into());
        doc.append(parent, first);
        let last = doc.create_text("last".into());
        doc.append(parent, last);
        let detached = doc.create_element(tag);
        let detached_text = doc.create_text("detached".into());
        doc.append(detached, detached_text);

        let expected: Vec<String> = (0..doc.nodes.len())
            .map(|index| doc.text_content(NodeId(index as u32)))
            .collect();
        assert_eq!(engine.js_text_content(), expected);
    }

    #[test]
    fn asynchronous_xhr_uses_the_fetch_worker_and_returns_the_response() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("loopback address").port();
        let seen = Arc::new(Mutex::new(String::new()));
        let server_seen = seen.clone();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept XHR");
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("read timeout");
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            let header_end = loop {
                let count = stream.read(&mut buffer).expect("read request head");
                assert!(count > 0, "client closed before sending headers");
                request.extend_from_slice(&buffer[..count]);
                if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
            };
            let head = String::from_utf8_lossy(&request[..header_end]).into_owned();
            let content_length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            while request.len() < header_end + content_length {
                let count = stream.read(&mut buffer).expect("read request body");
                assert!(count > 0, "client closed before sending its body");
                request.extend_from_slice(&buffer[..count]);
            }
            *server_seen.lock().expect("request capture") =
                String::from_utf8_lossy(&request).into_owned();
            let body = b"{\"ok\":true}";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Reply: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).expect("response head");
            stream.write_all(body).expect("response body");
        });

        let page = r#"<title>XHR</title><script>
            var xhr = new XMLHttpRequest();
            xhr.open('POST', 'http://127.0.0.1:PORT/api', true);
            xhr.setRequestHeader('Content-Type', 'text/plain');
            xhr.setRequestHeader('X-Test', 'yes');
            xhr.onreadystatechange = function () {
              if (this.readyState === 4) console.log('state ' + this.status);
            };
            xhr.onerror = function () { console.error('xhr error'); };
            xhr.onload = function () {
              console.log([this.readyState, this.status, this.responseText,
                this.getResponseHeader('X-Reply')].join('|'));
            };
            xhr.send('hello');
            </script>"#
            .replace("PORT", &port.to_string());
        let dir = workspace(&[("page.html", page.as_str())]);
        let (_engine, events) = open(&address(&dir, "page.html"));
        server.join().expect("loopback server");
        let request = seen.lock().expect("request capture").to_ascii_lowercase();
        assert!(request.starts_with("post /api http/1.1"), "{request}");
        assert!(request.contains("content-type: text/plain"), "{request}");
        assert!(request.contains("x-test: yes"), "{request}");
        assert!(request.ends_with("hello"), "{request}");
        let lines = console_of(&events);
        assert!(lines.contains(&"Log: state 200".to_string()), "{lines:?}");
        assert!(
            lines.contains(&"Log: 4|200|{\"ok\":true}|yes".to_string()),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("xhr error")),
            "{lines:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn fetch_uses_the_fetch_worker_and_resolves_json() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("loopback address").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept fetch");
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("read timeout");
            let mut request = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let count = stream.read(&mut buffer).expect("read request");
                assert!(count > 0, "client closed before sending headers");
                request.extend_from_slice(&buffer[..count]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let body = b"{\"ok\":true}";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Reply: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).expect("response head");
            stream.write_all(body).expect("response body");
        });

        let page = r#"<title>Fetch</title><script>
            fetch('http://127.0.0.1:PORT/api', {
              method: 'POST', headers: { 'X-Test': 'yes' }, body: 'hello'
            }).then(function (response) {
              console.log('fetch status:' + response.ok + ':' + response.headers.get('X-Reply'));
              return response.json();
            }).then(function (value) {
              console.log('fetch json:' + value.ok);
            }).catch(function (error) { console.error('fetch error:' + error); });
            </script>"#
            .replace("PORT", &port.to_string());
        let dir = workspace(&[("page.html", page.as_str())]);
        let (_engine, events) = open(&address(&dir, "page.html"));
        server.join().expect("loopback server");
        let lines = console_of(&events);
        assert!(
            lines.contains(&"Log: fetch status:true:yes".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"Log: fetch json:true".to_string()),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("fetch error")),
            "{lines:?}"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn direct_inline_svg_is_decoded_for_layout_without_a_fetch() {
        let page = r#"<!doctype html><svg width="26" height="26" viewBox="0 0 26 26"><path d="M0 0h26v26H0z"/></svg>"#;
        let dir = workspace(&[("page.html", page)]);
        let (mut engine, _events) = open(&address(&dir, "page.html"));
        let images = engine.page_images();
        assert!(
            images
                .values()
                .any(|bits| bits.width == 26 && bits.height == 26),
            "the inline paths must become a picture layout can size and paint"
        );
        assert_eq!(engine.page.requests, 1, "inline SVG needs no image request");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn sinkholed_script_fires_its_error_event_without_console_noise() {
        let page = r#"<title>Blocked</title><script>
            var blocked = document.createElement('script');
            blocked.src = 'http://0.0.0.0/missing.js';
            blocked.onerror = function () { console.log('blocked error event'); };
            document.body.appendChild(blocked);
            console.log('after blocked script');
            </script>"#;
        let dir = workspace(&[("page.html", page)]);
        let (_engine, events) = open(&address(&dir, "page.html"));
        let lines = console_of(&events);
        assert!(
            lines.contains(&"Log: blocked error event".to_string()),
            "{lines:?}"
        );
        assert!(
            lines.contains(&"Log: after blocked script".to_string()),
            "{lines:?}"
        );
        assert!(
            !lines
                .iter()
                .any(|line| line.contains("could not load script") || line.contains("sinkholed")),
            "a policy-blocked host is not reported as an ordinary fetch failure: {lines:?}"
        );
        assert!(sinkholed_script(
            &Url::parse("http://0.0.0.0/").expect("URL")
        ));
        assert!(!sinkholed_script(
            &Url::parse("http://127.0.0.1/").expect("URL")
        ));
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }
    #[test]
    fn dedicated_workers_exchange_messages_through_the_real_engine() {
        let page = r#"<!doctype html><script>
            var result = 'pending', worker = new Worker('worker.js');
            worker.onmessage = function (event) { result = event.data; };
            worker.postMessage({ value: 21 });
            </script>"#;
        let worker = "onmessage = function (event) { postMessage(event.data.value * 2); };";
        let dir = workspace(&[("page.html", page), ("worker.js", worker)]);
        let (mut engine, _events) = open(&address(&dir, "page.html"));
        assert!(
            !engine.has_pending_work(),
            "the reply should have been pumped"
        );
        assert_eq!(engine.evaluate("result").expect("worker result"), "42");
        assert!(
            engine.page.requests >= 2,
            "document and worker were both fetched"
        );
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn worker_loading_and_execution_failures_reach_the_creator() {
        let page = r#"<!doctype html><script>
            var loadError = '', runError = '';
            var missing = new Worker('missing.js');
            missing.onerror = function (event) { loadError = event.message; };
            var broken = new Worker('broken.js');
            broken.onerror = function (event) { runError = event.message; };
            </script>"#;
        let dir = workspace(&[
            ("page.html", page),
            ("broken.js", "throw new Error('worker boom');"),
        ]);
        let (mut engine, _events) = open(&address(&dir, "page.html"));
        let load = engine.evaluate("loadError").expect("load error event");
        let run = engine.evaluate("runError").expect("execution error event");
        assert!(load.contains("could not load worker"), "{load}");
        assert!(run.contains("worker boom"), "{run}");
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn terminating_a_worker_discards_its_queued_messages() {
        let page = r#"<!doctype html><script>
            var result = 'pending', worker = new Worker('worker.js');
            worker.onmessage = function (event) { result = event.data; };
            worker.postMessage('late');
            worker.terminate();
            </script>"#;
        let dir = workspace(&[
            ("page.html", page),
            (
                "worker.js",
                "onmessage = function (event) { postMessage(event.data); };",
            ),
        ]);
        let (mut engine, _events) = open(&address(&dir, "page.html"));
        assert_eq!(
            engine.evaluate("result").expect("terminated result"),
            "pending"
        );
        assert!(!engine.workers.busy());
        assert!(engine.workers.slots.is_empty());
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }
    #[test]
    fn web_socket_exchanges_text_and_binary_frames_over_a_real_socket() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};

        fn read_frame(stream: &mut TcpStream) -> (u8, Vec<u8>) {
            let mut head = [0; 2];
            stream.read_exact(&mut head).expect("client frame head");
            let mut length = usize::from(head[1] & 0x7f);
            if length == 126 {
                let mut extended = [0; 2];
                stream.read_exact(&mut extended).expect("extended length");
                length = usize::from(u16::from_be_bytes(extended));
            } else if length == 127 {
                let mut extended = [0; 8];
                stream.read_exact(&mut extended).expect("extended length");
                length = usize::try_from(u64::from_be_bytes(extended)).expect("frame length");
            }
            assert_ne!(head[1] & 0x80, 0, "client frames must be masked");
            let mut mask = [0; 4];
            stream.read_exact(&mut mask).expect("client mask");
            let mut payload = vec![0; length];
            stream.read_exact(&mut payload).expect("client payload");
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
            (head[0] & 0x0f, payload)
        }

        fn write_frame(stream: &mut TcpStream, opcode: u8, payload: &[u8]) {
            assert!(payload.len() <= 125);
            stream
                .write_all(&[0x80 | opcode, payload.len() as u8])
                .expect("server frame head");
            stream.write_all(payload).expect("server frame payload");
            stream.flush().expect("server frame flush");
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback WebSocket");
        let port = listener.local_addr().expect("loopback address").port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept WebSocket");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("read timeout");
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            let header_end = loop {
                let count = stream.read(&mut buffer).expect("read handshake");
                assert!(count > 0, "client closed during handshake");
                request.extend_from_slice(&buffer[..count]);
                if let Some(at) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                    break at + 4;
                }
            };
            let head = String::from_utf8_lossy(&request[..header_end]);
            let key = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| value.trim().to_string())
                })
                .expect("WebSocket key");
            let accept = crate::websocket::base64_encode(&crate::websocket::sha1(
                format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
            ));
            let response = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: chat\r\n\r\n"
            );
            stream
                .write_all(response.as_bytes())
                .expect("handshake response");
            write_frame(&mut stream, 0x1, b"welcome");
            write_frame(&mut stream, 0x2, &[0, 1, 2, 255]);
            let (opcode, payload) = read_frame(&mut stream);
            assert_eq!(opcode, 1);
            assert_eq!(payload, b"ping");
            let (opcode, payload) = read_frame(&mut stream);
            assert_eq!(opcode, 2);
            assert_eq!(payload, vec![4, 5, 6]);
            write_frame(&mut stream, 0x1, b"pong");
            write_frame(&mut stream, 0x2, &[4, 5, 6]);
            let (opcode, payload) = read_frame(&mut stream);
            assert_eq!(opcode, 8, "client should begin closing");
            write_frame(&mut stream, 0x8, &payload);
        });

        let page = r#"<!doctype html><script>
            var socket = new WebSocket('ws://127.0.0.1:PORT/socket', 'chat'), log = [], messages = 0;
            socket.binaryType = 'arraybuffer';
            socket.onopen = function () {
              log.push('open:' + this.readyState + ':' + this.protocol);
              this.send('ping'); this.send(new Uint8Array([4, 5, 6]));
            };
            socket.onmessage = function (event) {
              messages++;
              if (typeof event.data === 'string') log.push('text:' + event.data);
              else log.push('binary:' + Array.from(new Uint8Array(event.data)).join(','));
              if (messages === 4) this.close(1000, 'done');
            };
            socket.onerror = function () { log.push('error:' + this.__error); };
            socket.onclose = function (event) {
              log.push('close:' + event.code + ':' + event.reason + ':' + event.wasClean);
            };
            </script>"#.replace("PORT", &port.to_string());
        let dir = workspace(&[("page.html", page.as_str())]);
        let (mut engine, _events) = open(&address(&dir, "page.html"));
        server.join().expect("loopback WebSocket server");
        assert_eq!(
            engine
                .evaluate("log.join('|')")
                .expect("WebSocket event log"),
            "open:1:chat|text:welcome|binary:0,1,2,255|text:pong|binary:4,5,6|close:1000:done:true"
        );
        assert!(!engine.sockets.busy());
        std::fs::remove_dir_all(&dir).expect("the fixtures go away");
    }

    #[test]
    fn resource_hints_resolve_dns_and_warm_the_http_cache() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback hints");
        let port = listener.local_addr().expect("loopback address").port();
        let page = format!(
            r#"<!doctype html><title>Hints</title>
               <link rel='dns-prefetch' href='http://127.0.0.1:{port}/dns'>
               <link rel='prefetch' href='/prefetch.txt'>
               <link rel='preload' href='/preload.js' as='script'>
               <script>
                 var link = document.createElement('link');
                 link.rel = 'prefetch'; link.href = '/dynamic.txt';
                 document.body.appendChild(link);
               </script>"#
        );
        let server_page = page.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let server_seen = seen.clone();
        let server = std::thread::spawn(move || {
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let deadline = Instant::now() + Duration::from_secs(5);
            while server_seen.lock().expect("request capture").len() < 4 {
                assert!(Instant::now() < deadline, "hint requests did not arrive");
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_nonblocking(false)
                            .expect("blocking client stream");
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .expect("read timeout");
                        let mut request = [0; 8192];
                        let count = stream.read(&mut request).expect("read request");
                        let request = String::from_utf8_lossy(&request[..count]);
                        let path = request
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .split('?')
                            .next()
                            .unwrap_or("/");
                        assert_ne!(path, "/dns", "DNS prefetch must not send HTTP");
                        let (body, content_type) = match path {
                            "/" => (server_page.as_str(), "text/html; charset=utf-8"),
                            "/prefetch.txt" => ("later", "text/plain; charset=utf-8"),
                            "/dynamic.txt" => ("dynamic", "text/plain; charset=utf-8"),
                            "/preload.js" => (
                                "var preloaded = true;",
                                "application/javascript; charset=utf-8",
                            ),
                            _ => ("", "text/plain; charset=utf-8"),
                        };
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nCache-Control: max-age=60\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        stream
                            .write_all(response.as_bytes())
                            .expect("response head");
                        stream.write_all(body.as_bytes()).expect("response body");
                        server_seen
                            .lock()
                            .expect("request capture")
                            .push(path.to_string());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(error) => panic!("loopback hint server: {error}"),
                }
            }
        });

        let (mut engine, mut events) = open(&format!("http://127.0.0.1:{port}/"));
        server.join().expect("loopback hint server");
        let mut paths = seen.lock().expect("request capture").clone();
        paths.sort();
        assert_eq!(paths, ["/", "/dynamic.txt", "/prefetch.txt", "/preload.js"]);
        assert_eq!(engine.page.requests, 4, "document plus three HTTP hints");
        assert_eq!(engine.page.sub_expected, 1, "only the preload blocks load");
        assert_eq!(engine.page.sub_done, 1);

        // A real script using the preloaded URL must be answered by the HTTP cache, not another
        // connection to the now-closed test server.
        engine.run_script(
            "var script = document.createElement('script'); \
             script.src = '/preload.js'; document.body.appendChild(script);",
        );
        settle(&mut engine, &mut events);
        assert_eq!(
            engine.evaluate("preloaded").expect("preloaded script"),
            "true"
        );
        assert_eq!(seen.lock().expect("request capture").len(), 4);
    }
}
