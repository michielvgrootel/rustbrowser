//! `frits` — the browser window.
//!
//! Each tab owns an engine on a worker thread: [`Engine::load`] asks and the
//! worker's [`Engine::pump`] answers. AppKit's loop takes queued events, mirrors
//! plain-data state, and installs the frames that workers paint. Each tab has
//! an engine of its own, and they all share one [`Client`], so the cookie jar
//! and the HTTP cache are one browsing context however many tabs are open —
//! which is what [`Engine::with_client`](frits_engine::Engine::with_client) is for.
//!
//! It is a front-end and not a second engine: everything on screen came back through
//! [`frits_core::engine::EngineBackend`], and the pixels the window shows are the same pixels
//! `frits-cli render` writes, which is what lets a window be reviewed on a machine nobody is looking
//! at (`--shot` does exactly that).
//!
//! ```text
//!   frits                                   a blank window, waiting for an address
//!   frits https://example.com               open one now
//!   frits a b c                             open three tabs, one per address
//!   frits --width 1024 --height 768         the viewport the page is laid out in
//!   frits --shot frame.png --run-ms 8000    paint at rest or deadline, write it, close
//!   frits --stop-at-gates                   leave a consent gate standing
//!   frits --bookmarks mine.txt              keep the saved pages somewhere else
//! ```
//!
//! Tabs are ⌘T to open, ⌘W to close, ⌘⇧] and ⌘⇧[ to walk, and ⌘1 to ⌘9 to jump — ⌘0 being the
//! last. A page that asks for another (`target="_blank"`, `window.open`) gets one, which is the
//! thing [`NavEvent::OpenTab`] exists to say.
//!
//! Bookmarks are ⌘D for the page on screen and ⌘B for the bar that shows them. They live in a plain
//! text file — one `address<TAB>title` per line, `#` for a comment — which is the same bargain the
//! cookie jar makes: something a person can open, read, and argue with.
//!
//! A consent gate — the page a site puts up before the page — is stepped past rather than read: the
//! address the site hands back to once a reader has agreed is in the gate's own document, so it is
//! asked for and the page behind is what arrives. [`frits_gates`] names the gates and says where each
//! leads, which is the same reading `frits-cli` makes; `--stop-at-gates` is the one way to see a gate
//! itself.
//!
//! The bar takes an address and Return goes to it, with a back button and a reload beside it and a
//! star that saves the page; `⌘L` edits it, `⌘R` reloads, `⌘[` and `⌘]` walk history, `⌘.` stops, `⌘+`,
//! `⌘-` and `⌘0` zoom, the arrows, space and Page keys scroll, `⌘Q` quits. The wheel, a click on a
//! link and a pointer that lights one up go to the engine as [`InputEvent`]s, and what it does with
//! them is its own [`InputOutcome`].
//!
//! A zoom, a scroll position and a history all belong to a tab and not to the window, so switching
//! tabs swaps all three and repaints: what comes back is the page as that tab left it, not the page
//! as the window last drew.
//!
//! Zoom folds into the viewport rather than into the logical picture: the page is laid out for a
//! window `zoom` times smaller, and its logical frame is that smaller viewport, which the page view
//! stretches across the window. So 200% shows half as much of a page as 100% did, twice as large.
//! The browser keeps the frame on the device grid, so this stretch does not throw away the detail
//! used for high-DPI displays.
//!
//! Supported frames are rasterised by the tab's GPU renderer directly into its
//! `CAMetalLayer`; unsupported effects and machines without an adapter use the
//! existing CPU `NSImage` path. Screenshots use pixel readback rather than direct layer
//! presentation. Both paths use the display's scale, and the browser retains device-resolution
//! pixels for AppKit and PNG output without changing the page's logical layout.
//!
//! [`Engine::load`]: frits_core::engine::EngineBackend::load
//! [`Engine::pump`]: frits_core::engine::EngineBackend::pump

mod page_worker;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clap::Parser;

use frits_core::engine::{
    EngineStats, InputEvent, InputOutcome, LoadRequest, Modifiers, NavEvent, PageInfo,
};
use frits_net::Client;
use page_worker::{Gate, KeyScroll, PageWorker, RenderedFrame, WorkerUpdate};

use objc2::rc::Retained;
use objc2::{
    define_class, msg_send, AnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly,
    Message,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBox, NSBoxType, NSButton,
    NSCellImagePosition, NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSFont,
    NSImage, NSImageScaling, NSImageView, NSTextField, NSView, NSWindow, NSWindowOcclusionState,
    NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSObject, NSObjectProtocol, NSString};
use objc2_metal::MTLPixelFormat;
use objc2_quartz_core::CAMetalLayer;

/// The strip the address bar sits in, in points. The page gets the rest of the window.
const BAR: CGFloat = 40.0;
/// The strip of tabs above it, and the bar of saved pages between the two. Both are chrome and
/// neither is the page: `--height` still means the height of the page.
const TABS: CGFloat = 30.0;
const MARKS: CGFloat = 24.0;
/// The inset at either end of the strip, the back button's width, the reload's, the star's, the new
/// tab's, a tab's close cross, and the gaps between them.
const EDGE: CGFloat = 8.0;
const BACK: CGFloat = 30.0;
const GAP: CGFloat = 4.0;
const RELOAD: CGFloat = 26.0;
const STAR: CGFloat = 26.0;
const PLUS: CGFloat = 26.0;
const CROSS: CGFloat = 15.0;
/// The widest a tab is allowed to be, and the narrowest it is squeezed to while the row still has
/// room to squeeze it that far. A row too full for that is divided between its tabs however thin
/// that makes them: a reader with forty tabs open gets forty thin ones rather than a window that
/// refuses to open them, and a tab off the right of the window is no tab at all.
const TAB_MAX: CGFloat = 180.0;
const TAB_MIN: CGFloat = 88.0;
/// How wide a scrollbar is, and how far short of the page's own edge its track is kept.
const SCROLL_W: CGFloat = 15.0;
const TRACK_INSET: CGFloat = 2.0;
/// The shortest a thumb is drawn. A page a thousand screens long still has something to hold.
const KNOB_MIN: f32 = 32.0;

/// Which of the page's two scrollbars a press belongs to. A page is scrolled down and across,
/// and each has a bar of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Grab {
    Vertical,
    Horizontal,
}
/// The rungs `⌘+` and `⌘-` walk, in the sizes a browser offers rather than in a factor.
const ZOOMS: [f32; 17] = [
    0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0,
];
/// How far one arrow key moves the page. A page key moves most of a viewport instead.
const LINE: f32 = 60.0;
/// The window's Apple keycodes, named once. AppKit hands the loop a code, not a key name.
const KEY_RETURN: u16 = 36;
const KEY_PAD_RETURN: u16 = 76;
const KEY_SPACE: u16 = 49;
const KEY_TAB: u16 = 48;
const KEY_ESCAPE: u16 = 53;
const KEY_BACKSPACE: u16 = 51;
const KEY_LEFT: u16 = 123;
const KEY_RIGHT: u16 = 124;
const KEY_DOWN: u16 = 125;
const KEY_UP: u16 = 126;
const KEY_PAGE_UP: u16 = 116;
const KEY_PAGE_DOWN: u16 = 121;
const KEY_HOME: u16 = 115;
const KEY_END: u16 = 119;

/// What to open, and in what size of window.
#[derive(Parser, Debug)]
#[command(
    name = "frits",
    version,
    about = "Open an address in the frits engine, in a window",
    long_about = "One window, several tabs, one engine each. The viewport options are the size a \
                  page is laid out in; the frame the window shows is painted at the display's own \
                  scale."
)]
struct Cli {
    /// The addresses to start on — one tab each, in the order given. With none the window opens
    /// blank and waits for you to type one.
    #[arg(required = false)]
    urls: Vec<String>,
    /// Viewport width in CSS pixels — what the page is laid out for.
    #[arg(long, default_value_t = 1280.0, value_name = "PX")]
    width: f32,
    /// Viewport height in CSS pixels.
    #[arg(long, default_value_t = 800.0, value_name = "PX")]
    height: f32,
    /// Raster scale before page zoom; 0 follows the window's display.
    #[arg(long, default_value_t = 0.0, value_name = "X")]
    scale: f32,
    /// How far the page is zoomed when it opens. 1 is the page's own idea of its size.
    #[arg(long, default_value_t = 1.0, value_name = "X")]
    zoom: f32,
    /// Paint one frame when the page comes to rest or `--run-ms` expires, write it here, and close.
    #[arg(long, value_name = "FILE")]
    shot: Option<PathBuf>,
    /// Close after this long however far the page has come. 0 runs until the window closes.
    #[arg(long, default_value_t = 0, value_name = "MS")]
    run_ms: u64,
    /// Where the saved pages are kept. The default is the one a macOS application would use, and
    /// it is made on the way in if it is not there.
    #[arg(long, value_name = "FILE")]
    bookmarks: Option<PathBuf>,
    /// Leave the bookmarks bar hidden until ⌘B asks for it.
    #[arg(long)]
    no_bookmarks_bar: bool,
    /// Leave a consent gate standing instead of stepping past it. A gate is a page that is not the
    /// page, and the address the site hands back to once a reader has agreed is in the document —
    /// so it is asked for and the page behind is what appears. This is the one way to see the gate
    /// itself, which is worth having when the question is what a site asks rather than what it shows.
    #[arg(long)]
    stop_at_gates: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match Browser::open(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("frits: {message}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------------
// The saved pages
// ---------------------------------------------------------------------------

/// One saved page: where it is, and what it was called when it was saved.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Bookmark {
    title: String,
    url: String,
}

/// The saved pages, in the order they were saved.
///
/// The file is one `address<TAB>title` per line with `#` for a comment, which is the bargain the
/// cookie jar makes in `frits-cli`: something a person can open, read and argue with, rather than a
/// blob to be regenerated. A line that is not one is skipped rather than fatal, because a bookmark
/// file edited by hand is the normal case here and not the accident.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Bookmarks {
    items: Vec<Bookmark>,
}

impl Bookmarks {
    /// Read the file, or start empty when there is none — a first run has nothing to have saved yet.
    fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("cannot read {}: {error}", path.display())),
        }
    }

    /// Write every bookmark back, making the directory on the way if this is the first.
    fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)
                    .map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
            }
        }
        std::fs::write(path, self.render())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    /// The file as text. A comment is not written back: this file is the browser's to rewrite once
    /// anything has been saved, and a comment in it would be lost the first time that happened.
    fn render(&self) -> String {
        let mut text = String::from("# frits bookmarks — one address and title per line\n");
        for mark in &self.items {
            text.push_str(&mark.url);
            text.push('\t');
            text.push_str(&mark.title);
            text.push('\n');
        }
        text
    }

    /// The text as bookmarks. A line with no address in it is not a bookmark, and a title carrying
    /// a tab or a newline would end the field or the line, so both are cleaned on the way in.
    fn parse(text: &str) -> Self {
        let mut items = Vec::new();
        for line in text.lines() {
            let line = line.trim_end();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (url, title) = match line.split_once('\t') {
                Some((url, title)) => (url, title),
                // No tab means an address with no name, which is still worth keeping.
                None => (line, ""),
            };
            let url = url.trim().to_string();
            if url.is_empty() {
                continue;
            }
            items.push(Bookmark {
                title: plain(title),
                url,
            });
        }
        Self { items }
    }

    /// Whether this address is already saved.
    fn has(&self, url: &str) -> bool {
        self.items.iter().any(|mark| same_address(&mark.url, url))
    }

    /// Save it if it is not, and take it away if it is. True means it is saved now.
    fn toggle(&mut self, title: &str, url: &str) -> bool {
        if let Some(at) = self.items.iter().position(|m| same_address(&m.url, url)) {
            self.items.remove(at);
            false
        } else {
            self.items.push(Bookmark {
                title: plain(title),
                url: url.to_string(),
            });
            true
        }
    }
}

/// A title made safe to write on one line: a tab would end the field and a newline would end the
/// bookmark, and neither is anything a reader meant to keep.
fn plain(text: &str) -> String {
    text.replace(['\t', '\r', '\n'], " ").trim().to_string()
}

/// Two addresses that mean the same page.
///
/// The trailing slash is the difference between `https://example.com` and `https://example.com/`,
/// and a reader would call those one page — so saving one after the other saves one bookmark rather
/// than two. Everything else is compared as written: guessing at case in a path, or at a port that
/// was left off, is how a bookmark ends up pointing somewhere other than the page it was saved from.
fn same_address(a: &str, b: &str) -> bool {
    fn one(text: &str) -> &str {
        text.trim().trim_end_matches('/')
    }
    one(a) == one(b)
}

/// What a page is called where there is no room for both: its title if it has one, and its address
/// if it has none. A strip of blank tabs is not a tab strip.
fn label(title: &str, url: &str) -> String {
    if title.trim().is_empty() {
        url.to_string()
    } else {
        plain(title)
    }
}

/// Where the saved pages live when `--bookmarks` did not say.
///
/// `~/Library/Application Support/frits` is where a macOS application keeps things, and `HOME` is
/// the one place a shell can always ask. With no `HOME` there is nowhere honest to put them, and
/// the bar is empty rather than an error: a browser that would not start because it could not find
/// a home directory is a worse browser than one with no bookmarks in it.
fn bookmarks_file() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    Some(Path::new(&home).join("Library/Application Support/frits/bookmarks"))
}
/// wgpu asks a Metal layer's delegate for a window before acquiring a drawable.
/// Returning an AppKit window from a page worker would violate AppKit's thread
/// rules, so this Foundation object answers those queries itself. Only the
/// visibility bit crosses from AppKit; no `NSWindow` or `NSScreen` is retained
/// or messaged by a worker.
struct FritsMetalDelegateIvars {
    visible: AtomicBool,
}

define_class!(
    // SAFETY: NSObject has no subclassing invariants beyond those provided by
    // `define_class!`; all ivars are thread-safe and no Drop implementation is
    // added to this Rust type.
    #[unsafe(super(NSObject))]
    #[ivars = FritsMetalDelegateIvars]
    struct FritsMetalDelegate;

    impl FritsMetalDelegate {
        /// wgpu expects an object which can answer `occlusionState`. Returning
        /// the delegate itself avoids crossing into NSWindow from a worker.
        #[unsafe(method_id(window))]
        fn window(&self) -> Retained<NSObject> {
            Retained::into_super(self.retain())
        }

        #[unsafe(method(occlusionState))]
        fn occlusion_state(&self) -> usize {
            if self.ivars().visible.load(Ordering::Acquire) {
                1 << 1 // NSWindowOcclusionStateVisible
            } else {
                0
            }
        }
    }

    unsafe impl NSObjectProtocol for FritsMetalDelegate {}
);

impl FritsMetalDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(FritsMetalDelegateIvars {
            visible: AtomicBool::new(false),
        });
        // SAFETY: `this` is allocated with the correct ivars and NSObject's
        // initializer returns a retained instance of the same custom class.
        unsafe { msg_send![super(this), init] }
    }

    /// Copy the main thread's observation and return the previous value.
    fn update(&self, visible: bool) -> bool {
        self.ivars().visible.swap(visible, Ordering::AcqRel)
    }
}

/// Make one of the two independently presentable layers for a tab. The layer's
/// delegate is weak, so both the page and its worker retain the proxy.
fn new_metal_layer() -> (Retained<CAMetalLayer>, Retained<FritsMetalDelegate>) {
    let layer = CAMetalLayer::new();
    layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    let delegate = FritsMetalDelegate::new();
    let _: () = unsafe { msg_send![&*layer, setDelegate: &*delegate] };
    (layer, delegate)
}

/// One tab's own world: an engine, and everything that belongs to that page rather than to the
/// window it happens to be in.
/// The identity and dimensions of one in-flight render. The request ID rejects
/// late answers; the target also prevents a frame from an old viewport being
/// installed after a resize or a tab switch.
#[derive(Clone, Copy, Debug)]
struct PendingFrame {
    id: u64,
    width: f32,
    height: f32,
    scale: f32,
    /// The unattached layer this request renders into. It is swapped into the
    /// visible position only when this exact request completes.
    metal_layer: Option<usize>,
}

impl PendingFrame {
    fn matches(&self, viewport: (f32, f32), scale: f32) -> bool {
        self.width == viewport.0
            && self.height == viewport.1
            && self.scale == normalize_scale(scale)
    }

    fn completes_metal(&self, viewport: (f32, f32), scale: f32, layer: usize) -> bool {
        self.matches(viewport, scale) && self.metal_layer == Some(layer)
    }
}

/// A completed Metal frame remains visible while the next request renders into
/// the other, unattached layer. A late driver completion therefore cannot
/// overwrite the picture the reader is already looking at.
fn metal_frame_visible(ready: bool, _pending: Option<PendingFrame>) -> bool {
    ready
}

///
/// The engine is owned by [`PageWorker`] on this tab's thread. The window keeps
/// only plain-data mirrors of its state, so AppKit never waits for a pump or a
/// raster. What lives here and not on the window is what makes switching tabs a
/// change of page and not a change of picture: the history, the scroll, the zoom
/// and the pointer's business are this page's, and the window keeps none of them.
struct PageState {
    /// Stable identity for ownership across tab removals and index shifts.
    tab_id: u64,
    /// The engine lives on this tab's worker, never on AppKit's thread.
    worker: PageWorker,
    /// The last completed layer for this tab, attached to the shared Metal view.
    /// A late frame from a background tab can never overwrite another tab.
    metal_layer: Retained<CAMetalLayer>,
    /// The other layer, used as the render target while `metal_layer` stays visible.
    metal_layer_next: Retained<CAMetalLayer>,
    /// Foundation-only delegates retained for the worker as well as this page.
    metal_delegate: Retained<FritsMetalDelegate>,
    metal_delegate_next: Retained<FritsMetalDelegate>,
    /// Whether this tab has a completed Metal frame to show.
    metal_ready: bool,
    /// Whether the shared image view has this tab's CPU picture.
    cpu_ready: bool,
    /// The last completed CPU frame, kept per tab for a fast switch back and
    /// for a screenshot deadline that cannot wait for another raster.
    last_frame: Option<RenderedFrame>,
    /// Render requests are independently numbered within this tab. A late
    /// answer for an older request must not finish a newer pending request.
    next_render: u64,
    /// The last state sent by that worker, mirrored for cheap GUI queries.
    info: PageInfo,
    stats: EngineStats,
    pending: bool,
    /// The identity and target of an in-flight frame request; another one waits for its answer.
    frame_pending: Option<PendingFrame>,
    /// Whether the in-flight request is the window's screenshot request.
    shot_pending: Option<u64>,
    /// A consent gate found with the last `Finished` event, if there was one.
    gate: Option<Gate>,
    /// The link under the pointer, which the address shown stands aside for while it lasts.
    hover: Option<String>,
    /// The last key this page was told about, kept as AppKit counts keys because that is what a
    /// release arrives with. A release is only a page's to hear if its press was, which is what this
    /// remembers: a Return typed into the bar is answered by the bar, and the letting go of it is
    /// the bar's too.
    keyed: Option<u16>,
    /// The viewport the engine was last told about, in CSS pixels.
    viewport: (f32, f32),
    /// How far the page is zoomed. 1.0 is the page's own idea of its size; [`laid_out`] is where it
    /// is folded into the viewport.
    zoom: f32,
    /// A frame is owed: something arrived, moved, or changed size.
    dirty: bool,
    /// The gates this tab has already stepped past. A walk that ends back on a gate it has been
    /// through would otherwise go round for ever, so each address is walked once.
    stepped: Vec<String>,
    /// What the tab is called in the strip, which is the page's title once it has one.
    label: String,
    /// The scale this page's frame is drawn at, which is the display's own scale folded into this
    /// tab's zoom. It is a number of this page's because it is a number *of* this page: two tabs at
    /// different zooms on one display raster at two different finenesses.
    scale: f32,
    /// The tab's own button in the strip, and the cross on it. Held so a press on either can be
    /// told apart from a press on the page, the way a press on the back button is.
    tab: Retained<NSButton>,
    cross: Retained<NSButton>,
}

impl PageState {
    /// A tab that has just been opened: an engine of its own, a strip entry of its own, and nothing
    /// loaded yet.
    ///
    /// The client is this window's, cloned rather than built, so the cookie jar and the HTTP cache
    /// are one browsing context however many tabs are open — which is what makes a window of tabs a
    /// session rather than several windows wearing one hat.
    ///
    /// No frame is set on either button. Every piece of chrome in this window is put where it
    /// belongs by [`Browser::layout`], and a constructor that also set a frame would be a second
    /// opinion about where a tab is.
    fn new(mtm: MainThreadMarker, url: &str, client: Client, zoom: f32) -> Result<Self, String> {
        let (metal_layer, metal_delegate) = new_metal_layer();
        let (metal_layer_next, metal_delegate_next) = new_metal_layer();
        let worker = PageWorker::new(
            client,
            Some(vec![
                (metal_layer.clone(), metal_delegate.clone()),
                (metal_layer_next.clone(), metal_delegate_next.clone()),
            ]),
        )?;
        // A tab with nothing in it is still called something, and the cross is the same button as a
        // tab's with a smaller name on it.
        let tab = strip_button(mtm, "", "This tab");
        let cross = strip_button(mtm, "✕", "Close this tab");
        let mut page = Self {
            tab_id: 0,
            worker,
            metal_layer,
            metal_layer_next,
            metal_delegate,
            metal_delegate_next,
            metal_ready: false,
            cpu_ready: false,
            last_frame: None,
            next_render: 0,
            info: PageInfo::default(),
            stats: EngineStats::default(),
            pending: true,
            frame_pending: None,
            shot_pending: None,
            gate: None,
            hover: None,
            keyed: None,
            viewport: (0.0, 0.0),
            zoom: zoom.clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]),
            dirty: true,
            stepped: Vec::new(),
            label: String::new(),
            scale: 1.0,
            tab,
            cross,
        };
        if !url.is_empty() {
            page.label = url.to_string();
        }
        Ok(page)
    }

    /// Where this tab is, and nothing at all before it has been told.
    ///
    /// Empty rather than `about:blank`, because an empty address is the one a reload falls back on
    /// and a blank page dressed up as an address is an address that goes nowhere.
    fn url(&self) -> String {
        self.info.url.clone()
    }
}

/// One window: the strips of chrome above the page, the view the page is drawn in, and every tab
/// open in it.
///
/// The page view and the scrollbars belong to the window and not to a tab, and are re-synced from
/// whichever engine is showing. That is why switching tabs is a repaint and not a rebuild — and why
/// `--shot` still writes the page and not the chrome around it.
struct Browser {
    /// The thread this whole window belongs to. `MainThreadMarker` is `Copy`, so keeping it costs
    /// nothing and saves every method that builds a view from having to ask for it again — and
    /// asking again would be a lie, because there is only ever one main thread here.
    mtm: MainThreadMarker,
    app: Retained<NSApplication>,
    window: Retained<NSWindow>,
    /// The layer-backed view a frame becomes the contents of. Named for what it draws rather than
    /// for what it is, because [`Browser::page`] is the tab being drawn and the two would otherwise
    /// be the same word doing two jobs.
    canvas: Retained<NSImageView>,
    /// A separate layer-backed view for GPU frames. Keeping it beside the image
    /// view lets a CPU fallback appear without rebuilding the window.
    metal_canvas: Retained<NSView>,
    /// Whether the Metal view is currently above the CPU image.
    metal_above_canvas: bool,
    /// The address bar, held so typing in it can be told apart from typing at the page.
    bar: Retained<NSTextField>,
    /// The back button beside it, held so a press on it can be told apart from a press on the page.
    back: Retained<NSButton>,
    /// The reload button between the back button and the star. A press on it is answered by
    /// [`Browser::dispatch`] for the reason the back button's is, and it is never greyed: a page can
    /// be asked for again whether or not it can be left, and a button that refuses to be pressed is
    /// a reader having to work out why.
    reload: Retained<NSButton>,
    /// The star that saves the page on screen, and the plus that opens a tab. Both are answered by
    /// [`Browser::dispatch`] rather than by a target, for the reason the back button is: this shell
    /// is already the thing that decides what a click was for.
    star: Retained<NSButton>,
    plus: Retained<NSButton>,
    /// The bar of saved pages, and the button each saved page is.
    marks: Retained<NSView>,
    marked: Vec<Retained<NSButton>>,
    /// The page's scrollbars: the strip each runs in, and the thumb inside it. `bar` is taken by
    /// the address bar, so these are named for what they are, and the pair that runs across the
    /// foot of the page is told from the vertical by the `_x` the engine gives its numbers.
    rail: Retained<NSBox>,
    knob: Retained<NSBox>,
    rail_x: Retained<NSBox>,
    knob_x: Retained<NSBox>,
    /// Which bar the pointer has hold of. A thumb stays held however far the pointer strays, the
    /// way the back button's press does.
    grab: Option<Grab>,
    /// How far into the thumb the press that began a drag landed, in points along the track, so
    /// that dragging follows the pointer instead of jumping to it.
    grip: f32,
    /// The button is down. The release that ends it is the button's rather than the page's, and it
    /// only does what the button does if the pointer is still over it when it ends.
    held: Option<Held>,
    /// Every tab, in the order they were opened, and which one is showing.
    pages: Vec<PageState>,
    active: usize,
    /// One client for the whole window, and so one cookie jar and one HTTP cache however many tabs
    /// are open. Cloning it shares both, which is the door [`Engine::with_client`] opens.
    client: Client,
    /// The scale `--scale` asked for, which outranks whatever display the window lands on. It is
    /// the window's rather than a tab's because it is a command-line fact about the window; the
    /// scale a frame is actually drawn at is [`PageState::scale`], because that one is the
    /// display's and this tab's zoom multiplied together.
    forced: Option<f32>,
    /// How far a tab begins zoomed, which is what `--zoom` asked for. It is the window's rather
    /// than a tab's because it answers a question about the window; the zoom a tab is at *now* is
    /// [`PageState::zoom`], and the two only agree until a reader presses `⌘+`.
    zoom: f32,
    /// Where `--shot` asks for the one frame, until it has been written.
    shot: Option<PathBuf>,
    /// The tab that owns the outstanding screenshot request. A frame from a
    /// background tab, or from a tab abandoned by a switch, cannot write it.
    shot_tab: Option<u64>,
    /// The tab whose picture is currently installed in the shared AppKit views.
    visible_tab: Option<u64>,
    /// The next stable identity to assign to a tab.
    next_tab_id: u64,
    /// Consent gates are stepped past, unless `--stop-at-gates` said to leave them.
    gates: bool,
    /// The saved pages, where they are kept, and whether the bar is showing. With no `HOME` there
    /// is nowhere to keep them and the bar stays empty rather than the window failing to open.
    bookmarks: Bookmarks,
    marks_path: Option<PathBuf>,
    show_marks: bool,
    /// Whether the page on screen is already saved, which is what the star is lit to say.
    starred: bool,
    /// What the window was last laid out for: its size, how many tabs there are, how many saved
    /// pages are on the bar, and whether the bar is showing.
    ///
    /// [`Browser::layout`] is called every pass round the loop, because a window being dragged is a
    /// window being laid out and a frame is painted from the layout rather than the other way
    /// round. This is what makes that cheap: everything the layout is decided by is remembered, so
    /// a window that has not changed is not laid out again, and sixty frames a second do not ask
    /// AppKit to redraw sixty frames a second.
    laid_out: Option<(CGSize, usize, usize, bool)>,
    quit: bool,
}

/// A piece of the window's own chrome a press can land on: the back button, the reload, the star,
/// the plus, a tab, the cross on a tab, or a saved page.
///
/// Held between the press and the release so that a click which ends somewhere else is a click
/// which was cancelled, and so that a press on the chrome is never mistaken for a press on the
/// page behind it. The tabs and the saved pages are named by their place rather than by a
/// reference, because the strips are laid out again between a press and a release and a place is
/// the one thing that survives being told which tab is showing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Held {
    Back,
    Reload,
    Star,
    Plus,
    Tab(usize),
    Cross(usize),
    Mark(usize),
}

impl Browser {
    /// Build the window, open the address the command line named, and run until it closes.
    fn open(cli: &Cli) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or("has to be started on the main thread")?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

        // One client for every tab in the window, so the cookie jar and the HTTP cache are one
        // browsing context however many tabs are open. Cloning a `Client` shares both, which is
        // the whole of what [`Engine::with_client`] needs and the reason a window of tabs is one
        // session rather than several.
        let client = Client::default_client()
            .map_err(|error| format!("cannot build a network client: {error}"))?;

        // The window is the page plus the strips above it, so `--height` is still the height of the
        // page and not of the frame around it — the same promise `frits-cli --height` makes. The
        // bookmarks bar is not counted here because it comes and goes, and because the window is the
        // reader's and does not grow under them: [`Browser::layout`] takes the bar's band out of the
        // page when the bar is there, and gives it back when it is not.
        let width = cli.width.max(1.0) as CGFloat;
        let height = cli.height.max(1.0) as CGFloat;
        let window: Retained<NSWindow> = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                CGRect::new(
                    CGPoint::new(0.0, 0.0),
                    CGSize::new(width, height + TABS + BAR),
                ),
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe {
            // Closing the window ends the loop below, so the object has to outlive the close.
            window.setReleasedWhenClosed(false);
            window.setTitle(&NSString::from_str("frits"));
            window.center();
        }
        let root = window
            .contentView()
            .ok_or("the window has no content view")?;

        // The CPU fallback is an image view; the sibling Metal view is added
        // above it for direct GPU frames. Neither is flipped, so the CSS y of a
        // pointer is the view's height minus the AppKit one.
        //
        // Every view below is built where it will not be seen and then put where it belongs by
        // [`Browser::layout`], which runs once before the window is shown and once every pass round
        // the loop. One thing deciding where the chrome is, rather than the constructor and the loop
        // agreeing on a rule each: the bookmarks bar appearing above the page moves all three
        // strips, and a rule written twice is a rule one of them forgets.
        let canvas: Retained<NSImageView> = {
            let view = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height)),
            );
            view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
            view
        };
        let metal_canvas: Retained<NSView> = {
            let view = NSView::initWithFrame(
                NSView::alloc(mtm),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height)),
            );
            view.setWantsLayer(true);
            view.setHidden(true);
            view
        };
        // The bar keeps its height and its place at the top as the window is dragged — which in
        // AppKit's bottom-up coordinates is a flexible bottom margin, not a fixed one. It begins
        // after the back button rather than at the edge of the strip.
        let bar: Retained<NSTextField> = {
            let field = NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                CGRect::new(CGPoint::ZERO, CGSize::new(width, 26.0)),
            );
            field.setEditable(true);
            field.setSelectable(true);
            field.setBezeled(true);
            field.setFont(Some(&NSFont::systemFontOfSize(13.0)));
            field.setPlaceholderString(Some(&NSString::from_str("Address")));
            field
        };
        // The back button. It is a button rather than a glyph drawn into the strip because the
        // strip is the window's chrome and a reader should be able to see what it is; the press on
        // it is answered by [`Browser::dispatch`] rather than by a target, because this shell is
        // already the thing that decides what a click was for.
        let back = chrome_button(mtm, "arrow.left", "Back", "‹");
        // The reload, between the back button and the star. They are one family and not the same
        // question: the back button asks for a different page, and this one asks for the same page
        // again — from the top, in the tab that is showing, which is the question `⌘R` already asks.
        // The button exists because a key a reader has not been told about is a key they have to be
        // told about.
        let reload = chrome_button(mtm, "arrow.clockwise", "Reload this page", "⟳");
        // The star saves the page on screen. It is the same button with a different picture — a
        // filled star where the page is saved and an open one where it is not — which is the whole
        // of what it has to say and the only reason a reader would look at it.
        let star = chrome_button(mtm, "star", "Bookmark this page", "☆");
        // The plus opens a tab, because a tab strip with no way to add to it is a row of things
        // that can only be closed.
        let plus = chrome_button(mtm, "plus", "New tab", "+");
        // The saved pages, in the strip under the address bar. A view rather than a row of buttons
        // loose in the window, so that hiding the bar is one `setHidden` and not one per bookmark —
        // and a view rather than a box, because a box puts its subviews in a content view of its own
        // with margins of its own, and a bookmark is worth no margin.
        let marks: Retained<NSView> = NSView::initWithFrame(
            NSView::alloc(mtm),
            CGRect::new(CGPoint::ZERO, CGSize::new(width, MARKS)),
        );

        // The scrollbars. They are boxes the shell draws rather than pixels composited into the
        // frame, which keeps them out of the raster: `--shot` still writes the page and not the
        // chrome around it, and `--width` is still what the page is laid out for. The page keeps
        // its whole width and the bars float over its edges the way an overlay one does, at the
        // price of a bar covering a sliver of the page it stands beside.
        let (rail, knob) = scrollbar(mtm, CGRect::ZERO);
        let (rail_x, knob_x) = scrollbar(mtm, CGRect::ZERO);
        // The page goes on the bottom and the chrome over it: a scrollbar under the page it is
        // meant to be read against is no scrollbar at all. The horizontal strip is laid down
        // before the vertical one so that the corner the two share belongs to the vertical — a
        // page that scrolls both ways is the only case where they meet, and a corner is a corner.
        // The strips are laid down above the page in the order a reader's eye expects to meet them:
        // tabs at the top, then the address bar, then the saved pages.
        root.addSubview(&canvas);
        root.addSubview_positioned_relativeTo(
            &metal_canvas,
            NSWindowOrderingMode::Below,
            Some(&canvas),
        );
        root.addSubview(&rail_x);
        root.addSubview(&rail);
        root.addSubview(&marks);
        root.addSubview(&plus);
        root.addSubview(&star);
        root.addSubview(&reload);
        root.addSubview(&back);
        root.addSubview(&bar);

        let bookmarks = match &cli.bookmarks {
            Some(path) => Bookmarks::load(path).unwrap_or_else(|error| {
                // A bookmarks file this cannot read is a warning and not a failure: the browser still
                // opens, and a reader who wanted those pages can still type their addresses.
                eprintln!("frits: {error}");
                Bookmarks::default()
            }),
            None => Bookmarks::default(),
        };

        // One tab per address the command line named, each with an engine of its own and a share of
        // this window's client. The first is the one showing, because it is the one that was named
        // first, and a window that opens on its third tab has decided something a reader did not ask
        // it to decide.
        let mut pages: Vec<PageState> = Vec::with_capacity(cli.urls.len().max(1));
        let mut next_tab_id = 0;
        for url in &cli.urls {
            let mut page = PageState::new(mtm, url, client.clone(), cli.zoom)?;
            page.tab_id = next_tab_id;
            next_tab_id += 1;
            pages.push(page);
        }
        if pages.is_empty() {
            let mut page = PageState::new(mtm, "", client.clone(), cli.zoom)?;
            page.tab_id = next_tab_id;
            next_tab_id += 1;
            pages.push(page);
        }
        // The tabs and the crosses on them go on the window with everything else, and are put where
        // they belong by [`Browser::layout`] like every other piece of chrome.
        for page in &pages {
            root.addSubview(&page.tab);
            root.addSubview(&page.cross);
        }

        let mut browser = Browser {
            mtm,
            app,
            window,
            canvas,
            metal_canvas,
            metal_above_canvas: false,
            bar,
            back,
            reload,
            star,
            plus,
            marks,
            marked: Vec::new(),
            rail,
            knob,
            rail_x,
            knob_x,
            grab: None,
            grip: 0.0,
            held: None,
            pages,
            active: 0,
            client,
            forced: (cli.scale > 0.0).then_some(cli.scale),
            zoom: cli.zoom,
            shot: cli.shot.clone(),
            shot_tab: None,
            visible_tab: None,
            next_tab_id,
            gates: !cli.stop_at_gates,
            bookmarks,
            marks_path: cli.bookmarks.clone().or_else(bookmarks_file),
            show_marks: !cli.no_bookmarks_bar,
            starred: false,
            laid_out: None,
            quit: false,
        };

        // The tabs and the saved pages are buttons over the strips, so they have to exist before the
        // first layout can put them anywhere.
        browser.sync_tabs();
        browser.sync_marks();
        // Laid out before the window is shown rather than after: a window ordered front with every
        // strip still at the frame it was built with is a window that flashes empty on its way to
        // being right, and the page is told its viewport by the same pass.
        browser.layout();
        browser.sync_viewport();

        browser.window.makeKeyAndOrderFront(None);
        browser.app.activate();

        println!(
            "frits: window {} is {:.0} x {:.0} pt with {} tab{}",
            browser.window.windowNumber(),
            width,
            height + TABS + BAR,
            browser.pages.len(),
            if browser.pages.len() == 1 { "" } else { "s" },
        );
        // Where a reader should begin: on the addresses the command line named, one tab each, and on
        // the address bar if there are none — the bar is where the keys should go when there is
        // nothing else to type into.
        //
        // Every address named is asked for and not only the first, because each one already has a
        // tab of its own and a tab that was named here and never asked for is a tab that opens on
        // "New tab" and stays there, because [`Browser::sync_tabs`] names a tab from what the engine
        // says it is and an engine that was never asked says nothing. The engines are pumped whether
        // or not they are being watched, so the ones behind the first are fetching from the first
        // pass round the loop rather than waiting to be clicked into.
        if cli.urls.is_empty() {
            browser.window.makeFirstResponder(Some(&browser.bar));
        } else {
            for (at, url) in cli.urls.iter().enumerate() {
                browser.load_in(at, url);
            }
        }
        browser.run(cli)
    }

    /// The loop: take AppKit's events, collect every worker's answers, paint.
    ///
    /// There is no timer here. `nextEventMatchingMask…` with a short deadline *is* the frame clock,
    /// and it is shorter while any engine still has work outstanding — which is the same patience
    /// `frits-cli` uses to drive a page to rest, with a window attached.
    ///
    /// Every tab is run and not only the one showing. A tab opened behind another is fetching while
    /// nobody is looking at it, and a page that only starts being fetched when it is looked at is a
    /// page that has been idle since — the engine is the one thing here that does not care whether
    /// it is watched, so it is given the window's whole time and the window gets its page back.
    fn run(&mut self, cli: &Cli) -> Result<(), String> {
        let closes = if cli.run_ms > 0 {
            Some(Instant::now() + Duration::from_millis(cli.run_ms))
        } else {
            None
        };
        while !self.quit {
            // Workers run independently of AppKit. Drain their plain-data
            // answers before deciding what the window needs to do next.
            self.receive();
            let busy = self.pages.iter().any(|page| page.pending);
            let deadline = NSDate::dateWithTimeIntervalSinceNow(if busy { 0.001 } else { 0.016 });
            while let Some(event) = unsafe {
                self.app.nextEventMatchingMask_untilDate_inMode_dequeue(
                    NSEventMask::from_bits_retain(u64::MAX),
                    Some(&deadline),
                    NSDefaultRunLoopMode,
                    true,
                )
            } {
                self.dispatch(&event);
            }
            // Where the chrome is, decided once for the whole window and then read by everything
            // that has to sit in a strip. It comes before the viewport rather than after, because
            // the page view is one of the things laid out here and the page's own idea of its size
            // is what the engine is told.
            self.layout();
            // A resize is a command to the worker, not a synchronous engine
            // call. The next frame request is queued after it on that worker.
            self.sync_viewport();
            self.receive();
            // `--shot` normally wants the page as it settled, not a frame from
            // halfway there. A due shot takes priority over another dirty
            // frame so continuous timers cannot postpone it forever.
            let timed_out = closes.is_some_and(|t| Instant::now() >= t);
            if timed_out {
                if self.shot.is_some() {
                    if self.page().pending {
                        eprintln!(
                            "frits: run deadline reached with work pending; writing current frame"
                        );
                    }
                    self.finish_shot_deadline();
                } else {
                    self.quit = true;
                }
                continue;
            }
            let pending = self.page().pending;
            let shot_ready = shot_due(self.shot.is_some(), pending, false)
                && self.page().frame_pending.is_none();
            if self.page().dirty && !shot_ready {
                self.request_paint(false);
            }
            if shot_ready {
                self.request_paint(true);
            }
            if !self.window.isVisible() {
                self.quit = true;
            }
        }
        Ok(())
    }

    /// Receive every tab's answers without waiting for any worker.
    fn receive(&mut self) {
        let count = self.pages.len();
        for at in 0..count {
            self.receive_tab(at);
        }
    }

    /// Apply one tab's messages in their original order. In particular, a
    /// `State` is installed before its events are handled, so `Finished` sees
    /// the same page information that produced it.
    fn receive_tab(&mut self, at: usize) {
        let updates = self.pages[at].worker.poll();
        for update in updates {
            match update {
                WorkerUpdate::State {
                    info,
                    stats,
                    pending,
                    events,
                    gate,
                } => {
                    {
                        let page = &mut self.pages[at];
                        page.info = info;
                        page.stats = *stats;
                        page.pending = pending;
                        page.gate = gate;
                    }
                    self.handle_events(at, events);
                }
                WorkerUpdate::Input { outcome, scroll } => self.input_answered(at, outcome, scroll),
                WorkerUpdate::LoadResult { url, error } => {
                    if let Some(error) = error {
                        eprintln!("frits: {url}: {error}");
                    }
                    if let Some(page) = self.pages.get_mut(at) {
                        page.dirty = true;
                    }
                }
                WorkerUpdate::History { changed } => {
                    if let Some(page) = self.pages.get_mut(at) {
                        page.dirty |= changed;
                    }
                }
                WorkerUpdate::Frame { id, frame, shot } => self.frame_arrived(at, id, frame, shot),
                WorkerUpdate::MetalFrame { id } => self.metal_frame_arrived(at, id),
                WorkerUpdate::FrameError { id, message, shot } => {
                    self.frame_error(at, id, message, shot)
                }
                WorkerUpdate::Disconnected => self.worker_disconnected(at),
            }
        }
    }

    /// Follow an input answer on the tab that originated it. A tab switch
    /// while a script is running must not redirect that answer to the new tab.
    fn input_answered(&mut self, at: usize, outcome: InputOutcome, scroll: bool) {
        match outcome {
            InputOutcome::Navigate(url) => self.load_in(at, &url),
            InputOutcome::Consumed => {
                if !scroll {
                    if let Some(page) = self.pages.get_mut(at) {
                        page.dirty = true;
                    }
                }
            }
            InputOutcome::Ignored => {
                // The worker has already applied the window's fallback scroll
                // against this exact engine state. The answer only updates the
                // AppKit mirror; it must not issue a second, stale-scroll move.
            }
        }
    }

    /// A direct Metal frame is already in this tab's render layer. Keep the last
    /// completed layer attached until this exact request has finished; then swap
    /// the two layers on AppKit's thread. Only the pending request may do so.
    fn metal_frame_arrived(&mut self, at: usize, id: u64) {
        let current = if let Some(page) = self.pages.get_mut(at) {
            let Some(pending) = page.frame_pending else {
                return;
            };
            if pending.id != id {
                return;
            }
            let next_layer = Retained::as_ptr(&page.metal_layer_next) as usize;
            let completes_visible_frame =
                pending.completes_metal(page.viewport, page.scale, next_layer);
            page.frame_pending = None;
            page.shot_pending = None;
            if completes_visible_frame {
                std::mem::swap(&mut page.metal_layer, &mut page.metal_layer_next);
                std::mem::swap(&mut page.metal_delegate, &mut page.metal_delegate_next);
                page.metal_ready = true;
            } else {
                // A resize or a mismatched target must not expose the rendered
                // layer. Keep the last good picture and schedule a replacement.
                page.dirty = true;
            }
            true
        } else {
            false
        };
        if current && at == self.active {
            self.sync_metal_view();
            self.sync_chrome();
        }
    }

    /// Install a worker-produced frame, or finish a requested screenshot.
    fn frame_arrived(&mut self, at: usize, id: u64, frame: RenderedFrame, shot: bool) {
        let (tab_id, target_is_current) = if let Some(page) = self.pages.get(at) {
            let Some(pending) = page.frame_pending else {
                return;
            };
            if pending.id != id {
                // In particular, do not let an old frame clear a newer render
                // or replace the picture for a tab that has moved on.
                return;
            }
            (page.tab_id, pending.matches(page.viewport, page.scale))
        } else {
            return;
        };

        if !target_is_current {
            // A resize or tab switch changed the target while this CPU frame
            // was being prepared. Keep the previous good CPU picture, but do
            // not install this stale one or write it as a screenshot. Leaving
            // `shot` in place lets the next settled pass request a new one.
            if let Some(page) = self.pages.get_mut(at) {
                page.frame_pending = None;
                page.shot_pending = None;
                // Keep the last good Metal picture if it exists; a stale CPU
                // answer must not turn a transient mismatch into a blank page.
                page.cpu_ready = page.last_frame.is_some();
                page.dirty = true;
            }
            if at == self.active {
                self.sync_metal_view();
            }
            return;
        }

        // A screenshot belongs to the tab and the visible generation that
        // requested it. Switching tabs cancels that ownership in
        // `sync_metal_view`; a late background answer must leave the request
        // available for the newly visible tab instead of writing this picture.
        let owns_shot =
            shot && at == self.active && self.shot_tab == Some(tab_id) && self.shot.is_some();
        let path = if owns_shot { self.shot.take() } else { None };
        if let Some(path) = path {
            match write_png(&frame, &path) {
                Ok(()) => println!("frits: wrote {}", path.display()),
                Err(error) => eprintln!("frits: {error}"),
            }
            self.quit = true;
        }

        let active = at == self.active;
        let image = active.then(|| {
            let size = CGSize::new(frame.css_width as CGFloat, frame.css_height as CGFloat);
            picture(&frame, size)
        });
        let image_ready = matches!(&image, Some(Some(_)));
        if let Some(page) = self.pages.get_mut(at) {
            page.frame_pending = None;
            page.shot_pending = None;
            page.metal_ready = false;
            page.cpu_ready = if active { image_ready } else { true };
            page.last_frame = Some(frame);
        }
        if active {
            match image {
                Some(Some(image)) => self.canvas.setImage(Some(&image)),
                Some(None) => {
                    self.canvas.setImage(None);
                    eprintln!("frits: a frame came back that will not become a picture");
                }
                None => unreachable!("an active frame always has an image attempt"),
            }
            self.sync_metal_view();
            self.sync_chrome();
        }
    }

    /// A failed render completes only its own pending request. An abandoned
    /// screenshot remains queued for the newly visible tab; an owned one is a
    /// failed screenshot and terminates the run as before.
    fn frame_error(&mut self, at: usize, id: u64, message: String, shot: bool) {
        let (tab_id, target_is_current) = if let Some(page) = self.pages.get(at) {
            let Some(pending) = page.frame_pending else {
                return;
            };
            if pending.id != id {
                return;
            }
            (page.tab_id, pending.matches(page.viewport, page.scale))
        } else {
            return;
        };
        if !target_is_current {
            if let Some(page) = self.pages.get_mut(at) {
                page.frame_pending = None;
                page.shot_pending = None;
                page.dirty = true;
            }
            if at == self.active {
                self.sync_metal_view();
            }
            return;
        }
        let owned_shot = if let Some(page) = self.pages.get_mut(at) {
            page.frame_pending = None;
            // The previous completed frame is still valid while the replacement
            // fails; only a successful CPU frame switches the visible path.
            let was_shot = page.shot_pending.take().is_some() || shot;
            was_shot && at == self.active && self.shot_tab == Some(tab_id) && self.shot.is_some()
        } else {
            false
        };
        if at == self.active {
            self.sync_metal_view();
        }
        eprintln!("frits: cannot paint: {message}");
        if owned_shot {
            self.shot.take();
            self.quit = true;
        }
    }

    fn worker_disconnected(&mut self, at: usize) {
        let tab_id = self.pages.get(at).map(|page| page.tab_id);
        let owned_shot = if let Some(page) = self.pages.get_mut(at) {
            page.pending = false;
            page.frame_pending = None;
            let was_shot = page.shot_pending.take().is_some();
            was_shot
                && at == self.active
                && tab_id.is_some()
                && self.shot_tab == tab_id
                && self.shot.is_some()
        } else {
            false
        };
        if at == self.active {
            self.sync_metal_view();
        }
        eprintln!("frits: a page worker stopped");
        if owned_shot {
            self.shot.take();
            self.quit = true;
        }
    }

    /// Handle navigation and other engine events on AppKit's thread.
    fn handle_events(&mut self, at: usize, events: Vec<NavEvent>) {
        if events.is_empty() {
            return;
        }
        for event in events {
            match event {
                NavEvent::Title(title) => {
                    // A tab is called what the page calls itself. Until it has a name to be called
                    // by it is called "New tab", which is what a strip of blanks would say.
                    let page = &mut self.pages[at];
                    page.label = title;
                    page.dirty = true;
                }
                NavEvent::UrlChanged(url) => {
                    let page = &mut self.pages[at];
                    page.label = url;
                    page.dirty = true;
                }
                NavEvent::Finished => {
                    // A page that has come to rest may still be a page that is not the page, and
                    // once it has arrived whole is the only moment that can be told apart.
                    if self.step_gates(at) {
                        continue;
                    }
                    let page = &mut self.pages[at];
                    let info = page.info.clone();
                    let stats = page.stats.clone();
                    // Borrowed rather than moved: the line below says what the page is called too,
                    // and a title given away here is a title borrowed there.
                    page.label = label(&info.title, &info.url);
                    println!(
                        "frits: {} — {} ({} request{}, {} bytes, {} boxes, {} lines, {} glyphs)",
                        info.url,
                        if info.title.is_empty() {
                            "(no title)"
                        } else {
                            &info.title
                        },
                        stats.requests,
                        if stats.requests == 1 { "" } else { "s" },
                        stats.bytes,
                        stats.layout_boxes,
                        stats.line_boxes,
                        stats.glyphs
                    );
                }
                NavEvent::Scroll { .. } => self.pages[at].dirty = true,
                NavEvent::LinkHover(link) => {
                    let page = &mut self.pages[at];
                    page.hover = link;
                    page.dirty = true;
                }
                NavEvent::Failed(reason) => {
                    eprintln!("frits: {reason}");
                    self.pages[at].dirty = true;
                }
                NavEvent::Console { level, text } => eprintln!("frits: console {level:?}: {text}"),
                // A page that asks for a new tab gets one, beside the one being read. That is what
                // a tab is for: sending the request to the tab already on screen would be a click
                // that replaced something the reader did not ask it to replace.
                NavEvent::OpenTab(url) => {
                    println!("frits: the page asked for a new tab: {url}");
                    self.new_tab(Some(&url));
                }
                NavEvent::Progress(_) | NavEvent::Started | NavEvent::History { .. } => {}
                NavEvent::Audio(_) => {}
                NavEvent::Stage { .. } => {
                    // A pipeline pass can be the only thing that changed: an image arriving,
                    // a stylesheet landing, or a script writing the DOM. The engine has already
                    // rebuilt its display list, so the visible tab needs a frame now rather than
                    // waiting for the next title, navigation, or input event.
                    self.pages[at].dirty = true;
                }
            }
        }
        // The strip is told once for the whole pass rather than once per event, because three
        // events in one pass are one change to what the reader sees.
        self.sync_tabs();
    }

    /// Step past the gate the tab at `at` just came to rest on, and say whether it did.
    ///
    /// A consent gate is a page that is not the page: the thing worth reading is behind it, and the
    /// gate holds the address the site hands back to once a reader has agreed. The panel that would
    /// normally be clicked is drawn by a script this engine does not run, so the callback is read
    /// out of the document and asked for — the same request the panel's own button makes, and the
    /// reason the site's cookie arrives without anybody pretending to have clicked anything.
    ///
    /// Which gates there are, and where each leads, is [`frits_gates`]' — the same reading `frits-cli`
    /// makes, so a page cannot be behind a gate here and not there. True means the tab is now on
    /// its way somewhere else, and there is nothing left to report about the gate.
    ///
    /// Each address is walked once, per tab. A callback that leads to another gate is left standing
    /// rather than chased, and a gate that leads back to itself cannot go round for ever.
    fn step_gates(&mut self, at: usize) -> bool {
        if !self.gates {
            return false;
        }
        // The worker read the document and sent only the gate and callback.
        // Taking the answer ends the borrow before the follow-up load is sent.
        let Some(Gate { url, callback }) = self.pages[at].gate.take() else {
            return false;
        };
        if self.pages[at].stepped.contains(&url) {
            return false;
        }
        self.pages[at].stepped.push(url);
        println!("frits: stepping past the gate by asking {callback}");
        self.load_in(at, &callback);
        true
    }

    /// Ask the tab on screen for an address.
    fn load(&mut self, raw: &str) {
        let active = self.active;
        self.load_in(active, raw);
    }

    /// Ask the tab at `at` for an address, and believe the one it refuses.
    ///
    /// The tab is named rather than assumed to be the one showing, because a page can ask for a tab
    /// while another one is on screen — which is the whole of what `NavEvent::OpenTab` is for — and
    /// because a tab opened behind the one showing should not steal it.
    fn load_in(&mut self, at: usize, raw: &str) {
        let Some(page) = self.pages.get_mut(at) else {
            return;
        };
        let Some(address) = address(raw) else {
            eprintln!("frits: {raw} is not an address I can open");
            return;
        };
        let mut request = LoadRequest::new(address.clone(), page.viewport.0, page.viewport.1);
        request.scale = page.scale;
        if page.worker.load(request) {
            page.hover = None;
            page.dirty = true;
        } else {
            eprintln!("frits: the page worker for {address} stopped");
        }
    }

    /// One event, either the window's or the page's.
    ///
    /// The page gets the gestures made over it — a click, a wheel — and everything else goes back
    /// to AppKit, which owns the title bar, the window buttons and the field editor the address bar
    /// types into. The chrome gets what lands on it first, because a press on a tab is a press on
    /// the window and not on the page drawn behind it.
    fn dispatch(&mut self, event: &NSEvent) {
        let kind = event.r#type();
        if kind == NSEventType::KeyDown {
            if self.key(event) {
                return;
            }
        } else if kind == NSEventType::KeyUp {
            if self.let_go(event) {
                return;
            }
        } else if kind == NSEventType::ScrollWheel {
            if self.wheel(event) {
                return;
            }
        } else if kind == NSEventType::LeftMouseDown
            || kind == NSEventType::RightMouseDown
            || kind == NSEventType::OtherMouseDown
        {
            // A press that begins on a piece of chrome is the window's and not the page's, and it
            // is answered here rather than handed on: this shell is already what decides what a
            // click was for. What was pressed is remembered, so that the release is answered by the
            // same thing — and a disabled button is not lit and does not answer, because there is
            // nowhere to go.
            if kind == NSEventType::LeftMouseDown {
                if let Some(what) = self.chrome_at(event) {
                    self.held = Some(what);
                    self.light(what, true);
                    return;
                }
            }
            // A press on a scrollbar is the window's as much as a press on the button is, and it
            // is answered here rather than handed on: the strip stands over the page's own edge,
            // so a page told about it would be told of a click on something it is not drawing.
            if let Some(which) = self.on_bar(event) {
                self.grab_bar(which, event);
                return;
            }
            if self.press(event) {
                return;
            }
        } else if kind == NSEventType::LeftMouseUp
            || kind == NSEventType::RightMouseUp
            || kind == NSEventType::OtherMouseUp
        {
            // A press that began on the chrome goes back only if the pointer is still over that
            // same piece by the time it ends, which is what a reader means by having changed their
            // mind. The mind is checked against the piece that was pressed and not against whatever
            // is under the pointer now, because the strips are laid out again between the two and a
            // tab that slid out from under a held pointer was still the tab that was pressed.
            if let Some(what) = self.held {
                self.held = None;
                self.light(what, false);
                if self.chrome_at(event) == Some(what) {
                    self.act(what);
                }
                return;
            }
            // A thumb let go of is let go of. The drag ends where the pointer is and the page is
            // told of nothing, which is what a reader means by having finished with it.
            if self.grab.take().is_some() {
                return;
            }
            if self.release(event) {
                return;
            }
        } else if kind == NSEventType::MouseMoved || kind == NSEventType::LeftMouseDragged {
            // A thumb the pointer is holding goes where the pointer goes, however far it strays
            // off the strip — the press was the bar's and the drag is the tail of it.
            if let Some(which) = self.grab {
                self.drag_bar(which, event);
                return;
            }
            // The strips stand over the page's edges, and a pointer over one is not over the page.
            // So is a pointer over a tab or over the address bar: none of it is the page.
            if self.on_bar(event).is_some() || self.chrome_at(event).is_some() {
                return;
            }
            if let Some((x, y)) = self.on_page(event) {
                let page = &mut self.pages[self.active];
                page.worker.input(InputEvent::PointerMove { x, y }, None);
            }
        }
        self.app.sendEvent(event);
    }

    /// Where a pointer is over the page, in CSS pixels. The strips and the title are not the page,
    /// and AppKit counts from the bottom while CSS counts from the top.
    fn on_page(&self, event: &NSEvent) -> Option<(f32, f32)> {
        let point = self
            .canvas
            .convertPoint_fromView(event.locationInWindow(), Some(&self.canvas));
        let bounds = self.canvas.bounds();
        if point.x < 0.0
            || point.y < 0.0
            || point.x >= bounds.size.width
            || point.y >= bounds.size.height
        {
            return None;
        }
        // CSS pixels and not points: the page is laid out for a viewport `zoom` times smaller than
        // the view it is drawn in, so one point of the view is that much less of the page. Without
        // this a click at 200% lands on half the thing it was aimed at.
        let zoom = f64::from(self.page().zoom);
        Some((
            (point.x / zoom) as f32,
            ((bounds.size.height - point.y) / zoom) as f32,
        ))
    }

    /// The wheel. The engine decides whether the page can move and says so, which is the only way
    /// to tell a scroll at the bottom of a page from one that worked.
    fn wheel(&mut self, event: &NSEvent) -> bool {
        let Some((x, y)) = self.on_page(event) else {
            return false;
        };
        // A wheel without precise deltas moves in lines; the engine counts CSS pixels.
        let unit = if event.hasPreciseScrollingDeltas() {
            1.0
        } else {
            10.0
        };
        let dx = event.scrollingDeltaX() as f32 * unit;
        let dy = event.scrollingDeltaY() as f32 * unit;
        let page = &mut self.pages[self.active];
        page.worker
            .input(InputEvent::Wheel { x, y, dx, dy: -dy }, None);
        true
    }

    fn press(&mut self, event: &NSEvent) -> bool {
        let Some((x, y)) = self.on_page(event) else {
            return false;
        };
        let button = if event.r#type() == NSEventType::RightMouseDown {
            2
        } else {
            0
        };
        let count = event.clickCount() as u8;
        let down = InputEvent::PointerDown {
            x,
            y,
            button,
            click_count: count,
        };
        self.sent(down)
    }

    fn release(&mut self, event: &NSEvent) -> bool {
        let Some((x, y)) = self.on_page(event) else {
            return false;
        };
        self.sent(InputEvent::PointerUp { x, y, button: 0 })
    }

    /// Hand an input to the engine, and follow a page that answers by navigating.
    fn sent(&mut self, event: InputEvent) -> bool {
        let page = &mut self.pages[self.active];
        page.worker.input(event, None);
        true
    }

    /// A key. True means the window used it; false means it goes to whatever is being typed in.
    fn key(&mut self, event: &NSEvent) -> bool {
        let mods = event.modifierFlags();
        let code = event.keyCode();
        let typing = self.is_typing();

        // Return in the bar is the whole point of the bar — and only while the bar is what is being
        // typed in, since a Return with the page in front of it is a key a page may want to hear.
        if typing && (code == KEY_RETURN || code == KEY_PAD_RETURN) {
            let address = self.bar.stringValue().to_string();
            // Ending the edit first puts the caret back where a reader can watch the page arrive.
            unsafe { self.window.endEditingFor(None) };
            self.load(&address);
            return true;
        }
        if mods.contains(NSEventModifierFlags::Command) {
            // What was struck, lower-cased. `⌘⇧]` and `⌘]` both strike `]`, and the shift is what
            // tells them apart rather than the character — so the shift is read here and not from
            // the character struck.
            let struck = event
                .characters()
                .map(|chars| chars.to_string().to_lowercase())
                .as_deref()
                .and_then(|text| text.chars().next());
            return match struck {
                Some('l') => {
                    self.window.makeFirstResponder(Some(&self.bar));
                    true
                }
                Some('r') => {
                    self.reload(mods.contains(NSEventModifierFlags::Shift));
                    true
                }
                // The strip and the history are both walked with brackets, and which one a reader
                // meant is the shift: `⌘[` and `⌘]` go back and forward through a page, `⌘⇧[` and
                // `⌘⇧]` go through the tabs the pages are in.
                Some('[') if mods.contains(NSEventModifierFlags::Shift) => {
                    self.cycle_tab(false);
                    true
                }
                Some(']') if mods.contains(NSEventModifierFlags::Shift) => {
                    self.cycle_tab(true);
                    true
                }
                Some('[') => {
                    self.go_back();
                    true
                }
                Some(']') => {
                    let active = self.active;
                    self.pages[active].worker.forward();
                    true
                }
                Some('.') => {
                    self.page_mut().worker.stop();
                    true
                }
                Some('q') => {
                    self.quit = true;
                    true
                }
                // A new tab beside the one showing, and the one that was opened is the one that
                // shows: a tab opened and left behind is a tab nobody knows about.
                Some('t') => {
                    self.new_tab(None);
                    true
                }
                // The tab being read goes away, and the window goes with it when that was the last.
                Some('w') => {
                    let active = self.active;
                    self.close_tab(active);
                    true
                }
                // The page on screen is saved, or unsaved if it already is.
                Some('d') => {
                    self.save_page();
                    true
                }
                // The bar that shows the saved pages comes or goes.
                Some('b') => {
                    self.toggle_marks();
                    true
                }
                // The strip. `⌘9` is the last tab however many there are, because a reader who
                // reaches for the end of a strip means the end of it and not the ninth of it.
                Some(digit @ '1'..='8') => {
                    let place = (digit as u32 - u32::from('1')) as usize;
                    self.show_tab(place);
                    true
                }
                Some('9') => {
                    let last = self.pages.len().saturating_sub(1);
                    self.show_tab(last);
                    true
                }
                // The zoom ladder. `⌘=` is the `+` key struck without the shift, and a layout that
                // puts something else on either is still answered by the one beside it.
                Some('+') | Some('=') => {
                    let zoom = self.page().zoom;
                    self.set_zoom(zoom_step(zoom, true));
                    true
                }
                Some('-') => {
                    let zoom = self.page().zoom;
                    self.set_zoom(zoom_step(zoom, false));
                    true
                }
                Some('0') => {
                    self.set_zoom(1.0);
                    true
                }
                _ => false,
            };
        }
        if typing {
            return false;
        }
        // The page hears the key before the window decides what the key was for. A page that refuses
        // `Tab` is managing its own keyboard and gets exactly what it asked for; one that says nothing
        // about `PageDown` leaves the scroll below to the shell, which is what a reader expects of a
        // browser whose page has nothing to type into.
        let chars = event.characters().map(|chars| chars.to_string());
        if let Some((key, physical)) = key_names(event.keyCode(), chars.as_deref()) {
            // The worker answers asynchronously. If it ignores a scrolling
            // key, it performs the window's fallback against its own current
            // engine state; the answer only updates AppKit's mirror.
            let scroll = self.scroll_key(self.active, code);
            let page = self.page_mut();
            page.keyed = Some(code);
            let key = InputEvent::Key {
                key,
                chars,
                code: physical,
                mods: modifiers(event),
            };
            page.worker.input(key, scroll);
            return true;
        }
        false
    }

    /// A key let go. True means the page took the release; false sends it back to AppKit, which is where
    /// every release has gone since this shell began, and where they all still go when the page had no
    /// part in the press.
    ///
    /// Only a key whose press the page was told about is released to it, which is the rule that keeps a
    /// Return typed into the bar from reaching the page as a release with no press behind it: the bar
    /// answered that press, so the bar answers the letting go too.
    fn let_go(&mut self, event: &NSEvent) -> bool {
        let code = event.keyCode();
        if self.is_typing() || self.page().keyed != Some(code) {
            return false;
        }
        self.page_mut().keyed = None;
        let chars = event.characters().map(|chars| chars.to_string());
        let Some((key, physical)) = key_names(code, chars.as_deref()) else {
            return false;
        };
        // The modifiers go as AppKit reports them at this moment, which is after the key came up: the
        // release of a shift says no shift, and a page comparing against that is comparing against the
        // state after its own key rather than the one it pressed in.
        let release = InputEvent::KeyUp {
            key,
            code: physical,
            mods: modifiers(event),
        };
        // Nothing on a release is the window's to answer for the page — no scroll, no caret — so a release
        // the page said nothing about carries straight back to AppKit, and one it took stops here.
        self.page_mut().worker.input(release, None);
        true
    }

    /// The reload the keys ask for. `⇧⌘R` is the one that does not trust the cache.
    fn reload(&mut self, ignoring_cache: bool) {
        if !ignoring_cache {
            self.page_mut().worker.reload();
            self.page_mut().dirty = true;
            return;
        }
        // The viewport and the scale belong to the tab being reloaded and not to the window, which
        // is what makes a reload of a background tab land on the same page the tab was showing.
        let active = self.active;
        let (url, width, height, scale) = {
            let page = &self.pages[active];
            (page.url(), page.viewport.0, page.viewport.1, page.scale)
        };
        let mut request = LoadRequest::new(url, width, height);
        request.scale = scale;
        request.no_cache = true;
        self.pages[active].worker.load_no_cache(request);
        self.pages[active].dirty = true;
    }

    /// Describe the window's fallback for a key. The delta is based on the
    /// viewport, while Home and End are deliberately left for the worker to
    /// resolve from its authoritative scroll extent.
    fn scroll_key(&self, at: usize, code: u16) -> Option<KeyScroll> {
        let page = self.pages.get(at)?;
        let page_height = page.viewport.1 * 0.9;
        Some(match code {
            KEY_UP => KeyScroll::Delta(-LINE),
            KEY_DOWN => KeyScroll::Delta(LINE),
            KEY_PAGE_UP => KeyScroll::Delta(-page_height),
            KEY_PAGE_DOWN | KEY_SPACE => KeyScroll::Delta(page_height),
            KEY_HOME => KeyScroll::Home,
            KEY_END => KeyScroll::End,
            _ => return None,
        })
    }

    /// Which piece of chrome a pointer is over, if it is over one.
    ///
    /// Every piece answers for itself, in its own coordinates, which is what lets a press be told
    /// apart from a drag and a click from the page behind it. The crosses are asked after the tabs
    /// they sit on, because a press meant for a cross is not meant for the tab under it — and a
    /// disabled button is not under the pointer at all, because a reader who cannot press it did not
    /// press it.
    fn chrome_at(&self, event: &NSEvent) -> Option<Held> {
        let here = event.locationInWindow();
        let over =
            |view: &NSView| inside(view.convertPoint_fromView(here, Some(view)), view.bounds());
        // The buttons of the address bar, in the order a reader meets them.
        for (button, what) in [
            (&self.back, Held::Back),
            (&self.reload, Held::Reload),
            (&self.star, Held::Star),
            (&self.plus, Held::Plus),
        ] {
            if button.isEnabled() && over(button) {
                return Some(what);
            }
        }
        // The crosses, before the tabs they sit on.
        for (place, page) in self.pages.iter().enumerate() {
            if page.cross.isEnabled() && over(&page.cross) {
                return Some(Held::Cross(place));
            }
        }
        for (place, page) in self.pages.iter().enumerate() {
            if over(&page.tab) {
                return Some(Held::Tab(place));
            }
        }
        // The saved pages, whose strip is the last of the three.
        for (place, mark) in self.marked.iter().enumerate() {
            if over(mark) {
                return Some(Held::Mark(place));
            }
        }
        None
    }

    /// Light a piece of chrome up, or put it out, for the length of a press.
    fn light(&mut self, what: Held, lit: bool) {
        match what {
            Held::Back => self.back.setHighlighted(lit),
            Held::Reload => self.reload.setHighlighted(lit),
            Held::Star => self.star.setHighlighted(lit),
            Held::Plus => self.plus.setHighlighted(lit),
            Held::Tab(place) | Held::Cross(place) => {
                if let Some(page) = self.pages.get(place) {
                    let view = match what {
                        Held::Cross(_) => &page.cross,
                        _ => &page.tab,
                    };
                    view.setHighlighted(lit);
                }
            }
            Held::Mark(place) => {
                if let Some(mark) = self.marked.get(place) {
                    mark.setHighlighted(lit);
                }
            }
        }
    }

    /// Answer a click that both pressed and lifted on the same piece of chrome.
    fn act(&mut self, what: Held) {
        match what {
            Held::Back => self.go_back(),
            // A click reloads the way `⌘R` does and not the way `⇧⌘R` does. The button says "this
            // page again", and a reader who wanted the cache doubted has a key for saying so.
            Held::Reload => self.reload(false),
            Held::Star => self.save_page(),
            Held::Plus => self.new_tab(None),
            Held::Tab(place) => self.show_tab(place),
            Held::Cross(place) => self.close_tab(place),
            Held::Mark(place) => {
                let url = self.bookmarks.items.get(place).map(|mark| mark.url.clone());
                if let Some(url) = url {
                    self.load(&url);
                }
            }
        }
    }

    /// Which scrollbar a pointer is over, if it is over one.
    fn on_bar(&self, event: &NSEvent) -> Option<Grab> {
        for (which, rail) in [
            (Grab::Vertical, &self.rail),
            (Grab::Horizontal, &self.rail_x),
        ] {
            let point = rail.convertPoint_fromView(event.locationInWindow(), Some(rail));
            if inside(point, rail.bounds()) {
                return Some(which);
            }
        }
        None
    }

    /// The strip and the thumb of one scrollbar.
    fn bar(&self, which: Grab) -> (&Retained<NSBox>, &Retained<NSBox>) {
        match which {
            Grab::Vertical => (&self.rail, &self.knob),
            Grab::Horizontal => (&self.rail_x, &self.knob_x),
        }
    }

    /// How far along a scrollbar's track the pointer is, in points from the end the page starts
    /// at: the top of the vertical strip, the left of the horizontal one. AppKit counts a view
    /// from its bottom and a page from its top, so the vertical bar turns the point over.
    fn along(&self, which: Grab, event: &NSEvent) -> f32 {
        let (rail, _) = self.bar(which);
        let point = rail.convertPoint_fromView(event.locationInWindow(), Some(rail));
        let size = rail.bounds().size;
        match which {
            Grab::Vertical => (size.height - point.y) as f32,
            Grab::Horizontal => point.x as f32,
        }
    }

    /// What the page has to say about one axis: how far it has gone, how much further there is,
    /// and how much of it the viewport shows.
    fn travel(&self, which: Grab) -> (f32, f32, f32) {
        let page = self.page();
        let info = &page.info;
        match which {
            Grab::Vertical => (info.scroll_y, info.scroll_max, page.viewport.1),
            Grab::Horizontal => (info.scroll_x, info.scroll_max_x, page.viewport.0),
        }
    }

    /// Where a thumb sits, as a pair: how far along the track it starts, and how long it is.
    ///
    /// Every press and every frame reads these same two numbers, so what a reader sees and what
    /// they grab are one thing.
    fn thumb(&self, which: Grab) -> (f32, f32) {
        let (scroll, max, view) = self.travel(which);
        thumb_at(scroll, max, view, self.track(which))
    }

    /// The length of a bar's track, in points: the strip's own height or width, whichever way it
    /// runs.
    fn track(&self, which: Grab) -> f32 {
        let (rail, _) = self.bar(which);
        let size = rail.bounds().size;
        match which {
            Grab::Vertical => size.height as f32,
            Grab::Horizontal => size.width as f32,
        }
    }

    /// Take hold of a bar. A press on the thumb drags it from where it was pressed; a press on
    /// the strip beside it puts the thumb under the pointer and carries on dragging, which is
    /// what a reader who has missed the thumb means.
    fn grab_bar(&mut self, which: Grab, event: &NSEvent) {
        let here = self.along(which, event);
        let (start, length) = self.thumb(which);
        self.grip = if (start..start + length).contains(&here) {
            here - start
        } else {
            self.set_scroll(which, (here - length / 2.0).max(0.0));
            length / 2.0
        };
        self.grab = Some(which);
    }

    /// Drag the thumb the pointer is holding to where the pointer is.
    fn drag_bar(&mut self, which: Grab, event: &NSEvent) {
        let here = self.along(which, event);
        self.set_scroll(which, (here - self.grip).max(0.0));
    }

    /// Send the page to the offset a thumb at `start` along the track stands for.
    fn set_scroll(&mut self, which: Grab, start: f32) {
        let (_, max, view) = self.travel(which);
        let track = self.track(which);
        if track <= 0.0 || max <= 0.0 {
            return;
        }
        let to = scroll_at(start, view, max, track);
        let page = &mut self.pages[self.active];
        let info = page.info.clone();
        let (x, y) = match which {
            Grab::Vertical => (info.scroll_x, to),
            Grab::Horizontal => (to, info.scroll_y),
        };
        page.worker.scroll_to(x, y);
        page.dirty = true;
    }

    /// Back one step, which is what the button and `⌘[` are both asking for.
    fn go_back(&mut self) {
        let page = &mut self.pages[self.active];
        page.worker.back();
    }

    /// The tab showing, which is the one every gesture that does not name a tab is for.
    fn page(&self) -> &PageState {
        &self.pages[self.active]
    }

    /// The tab showing, and about to be changed.
    fn page_mut(&mut self) -> &mut PageState {
        &mut self.pages[self.active]
    }

    /// Zoom the page to a rung of the ladder.
    ///
    /// The engine is told at once rather than at the next pass round the loop, because the frame
    /// owed is this one: a zoom that waited a tick would show the old size for a frame.
    ///
    /// The zoom belongs to the tab and not to the window, which is what makes `⌘+` on one tab leave
    /// the others where they were: a window with one zoom is a window that has forgotten most of
    /// the pages in it.
    fn set_zoom(&mut self, zoom: f32) {
        let zoom = zoom.clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]);
        if (zoom - self.page().zoom).abs() < 0.0001 {
            return;
        }
        self.page_mut().zoom = zoom;
        self.sync_viewport();
        self.page_mut().dirty = true;
        self.sync_chrome();
    }

    /// True while keys belong to the address bar's field editor rather than to the page.
    fn is_typing(&self) -> bool {
        self.window
            .firstResponder()
            .is_some_and(|r| r.isKindOfClass(objc2_app_kit::NSText::class()))
    }

    /// Tell the engine how big the page view is now, when that has changed since last time.
    ///
    /// A window being dragged, or dragged onto another display, is the only thing that changes a
    /// page's viewport in a browser with no devtools, and it is worth noticing: the layout the page
    /// gets is the layout of the window it ends up in.
    ///
    /// Only the tab showing is told. A background tab's viewport is whatever it was when it went
    /// behind, and comes back to the size of the window when it is looked at again — which is the
    /// one thing a reader would notice if it were done the other way round.
    fn sync_viewport(&mut self) {
        let bounds = self.canvas.bounds();
        if bounds.size.width < 1.0 || bounds.size.height < 1.0 {
            return;
        }
        let display = self.window.backingScaleFactor() as f32;
        let (width, height, scale) = laid_out(
            (bounds.size.width, bounds.size.height),
            display,
            self.forced,
            self.page().zoom,
        );
        let page = &mut self.pages[self.active];
        if (width - page.viewport.0).abs() > 0.5
            || (height - page.viewport.1).abs() > 0.5
            || (scale - page.scale).abs() > 0.01
        {
            page.viewport = (width, height);
            page.scale = scale;
            page.worker.resize(width, height, scale);
            page.dirty = true;
        }
        self.sync_metal_view();
    }

    /// Write the best completed frame at the run deadline without waiting for
    /// an outstanding worker render. If there is no completed frame, fail
    /// honestly rather than waiting past the deadline or writing another tab's
    /// picture.
    fn finish_shot_deadline(&mut self) {
        let Some(path) = self.shot.take() else {
            self.quit = true;
            return;
        };
        let frame = self.page_mut().last_frame.take();
        if let Some(frame) = frame {
            match write_png(&frame, &path) {
                Ok(()) => println!("frits: wrote {}", path.display()),
                Err(error) => eprintln!("frits: {error}"),
            }
        } else {
            eprintln!(
                "frits: run deadline reached before a frame was available; no screenshot written"
            );
        }
        self.quit = true;
    }

    /// Ask the active tab's worker for a frame. The frame answer installs it in
    /// the page view and updates the page's own words in the title.
    ///
    /// `write_shot` says this is the frame `--shot` asked for, and only it may write the file.
    ///
    /// Only the tab showing is painted. A background tab's engine still runs and still owes frames,
    /// and its frames are asked for when it is looked at — a window that painted every tab every
    /// pass would be doing the work of a compositor for pages nobody is reading.
    fn request_paint(&mut self, write_shot: bool) {
        if self.page().frame_pending.is_some() {
            return;
        }
        // Prepare the layer while the previous frame is still the visible one.
        // This also notices an active-tab change and invalidates an abandoned
        // screenshot before the new request claims ownership.
        self.sync_metal_view();
        let at = self.active;
        let tab_id = self.page().tab_id;
        if write_shot && self.shot.is_some() {
            self.shot_tab = Some(tab_id);
        }
        let (id, width, height, scale, metal_layer) = {
            let page = &mut self.pages[at];
            let (width, height) = page.viewport;
            let scale = normalize_scale(page.scale);
            let id = page.next_render;
            page.next_render = page.next_render.wrapping_add(1);
            page.dirty = false;
            // The worker presents into the unattached layer when possible. The
            // completed layer remains attached until the matching answer arrives.
            // A screenshot skips direct layer presentation so the PNG stays pixel-based.
            let metal_layer = if write_shot {
                None
            } else {
                Some(Retained::as_ptr(&page.metal_layer_next) as usize)
            };
            page.frame_pending = Some(PendingFrame {
                id,
                width,
                height,
                scale,
                metal_layer,
            });
            page.shot_pending = write_shot.then_some(id);
            (id, width, height, scale, metal_layer)
        };
        // The old completed Metal layer stays attached while the other layer
        // renders. A stuck driver can therefore only affect the hidden target.
        self.sync_metal_view();
        let page = &mut self.pages[at];
        if !page
            .worker
            .request_render(id, width, height, scale, write_shot, metal_layer)
        {
            page.frame_pending = None;
            page.shot_pending = None;
            eprintln!("frits: the page worker stopped before painting");
            if write_shot && self.shot_tab == Some(tab_id) {
                self.shot.take();
                self.quit = true;
            }
            self.sync_metal_view();
        }
    }

    /// The window's words: what the page is called, where it is, and what the pointer is over.
    ///
    /// All of it is the page showing's and not the window's. A reader with several tabs open reads
    /// the title of the one they are reading, and a window that said otherwise would be lying about
    /// whichever tab it was not showing.
    fn sync_chrome(&mut self) {
        let page = &self.pages[self.active];
        let info = page.info.clone();
        let shown = match &page.hover {
            Some(link) => link.clone(),
            None => info.url.clone(),
        };
        let zoom = page.zoom;

        self.window
            .setTitle(&NSString::from_str(if info.title.is_empty() {
                "(no title)"
            } else {
                &info.title
            }));
        self.window
            .setSubtitle(&NSString::from_str(&match (zoom - 1.0).abs() < 0.005 {
                // The zoom is only worth saying when it is not the page's own idea of its size, and
                // then only beside the address rather than in place of it.
                true => shown,
                false => format!("{shown} — {:.0}%", zoom * 100.0),
            }));
        // A button with nothing behind it to go back to is greyed rather than taken away: the
        // strip keeps its shape, and the reader can see that history is where it would be.
        self.back.setEnabled(info.can_back);
        // The star is filled where the page is saved and open where it is not, which is the whole of
        // what it has to say and the only reason a reader would look at it.
        self.starred = self.bookmarks.has(&info.url);
        if let Some(image) = symbol(
            if self.starred { "star.fill" } else { "star" },
            if self.starred {
                "Remove this page from the bar"
            } else {
                "Save this page on the bar"
            },
        ) {
            self.star.setImage(Some(&image));
        }
        // The bar belongs to whoever is reading, so it is only rewritten when nobody is typing
        // in it — a page that redirects must not overwrite an address being typed.
        if !self.is_typing() {
            self.bar.setStringValue(&NSString::from_str(&info.url));
        }
        self.sync_bars(&info);
    }

    /// Point the Metal view at the active tab's own layer and keep its drawable
    /// size in device pixels. Background tabs keep their layers alive but are not
    /// allowed to become visible merely because a late frame arrived.
    fn sync_metal_view(&mut self) {
        // The image view and Metal view are shared by all tabs. A switch must
        // therefore install the new tab's own last CPU picture (or no picture)
        // before any late worker answer can be allowed to update the view.
        let active_id = self.page().tab_id;
        if self.visible_tab != Some(active_id) {
            // Keep each tab's in-flight request and sequence number intact.
            // A late answer still belongs to its originating tab and target;
            // clearing it here could make a later request overlook the worker's
            // already-queued render. Only screenshot ownership is window-local.
            for page in &mut self.pages {
                page.shot_pending = None;
            }
            self.visible_tab = Some(active_id);
            // A screenshot belongs to the stable tab identity that requested
            // it, not merely to whichever tab happens to be active on reply.
            self.shot_tab = None;
            let restored = {
                let page = &mut self.pages[self.active];
                // Each tab has its own completed layer; switching tabs must not
                // discard its readiness or hide a GPU-only page until repaint.
                let picture = page.last_frame.as_ref().and_then(|frame| {
                    picture(
                        frame,
                        CGSize::new(frame.css_width as CGFloat, frame.css_height as CGFloat),
                    )
                });
                page.cpu_ready = picture.is_some();
                picture
            };
            self.canvas.setImage(restored.as_deref());
        }
        let Some(root) = self.window.contentView() else {
            return;
        };
        let bounds = self.canvas.bounds();
        let window_visible = self
            .window
            .occlusionState()
            .contains(NSWindowOcclusionState::Visible);
        // AppKit's window access stays here on the main thread. The worker
        // receives only the custom delegate's plain atomic visibility value;
        // it never receives an NSWindow or NSScreen.
        let active = self.active;
        for (index, page) in self.pages.iter_mut().enumerate() {
            // Both layers need a visible delegate while their tab is active: the
            // unattached render target still has to acquire a drawable. Background
            // tabs remain occluded so late frames cannot acquire new drawables.
            let visible = window_visible && index == active;
            page.metal_delegate.update(visible);
            page.metal_delegate_next.update(visible);
        }
        let page = &mut self.pages[self.active];
        let metal_visible = metal_frame_visible(page.metal_ready, page.frame_pending);
        if page.frame_pending.is_none() {
            let frame = CGRect::new(CGPoint::ZERO, bounds.size);
            // Catch up geometry deferred by `layout` after the last render has
            // completed. Do not change either layer while a render is in flight:
            // either operation can implicitly resize a Metal layer.
            self.metal_canvas.setFrame(frame);
            let contents_scale = layer_contents_scale(page.scale, page.zoom);
            for layer in [&page.metal_layer, &page.metal_layer_next] {
                layer.setFrame(frame);
                layer.setContentsScale(contents_scale as CGFloat);
                // wgpu disables this during configure. Re-enable it between frames
                // so an occluded window returns a timeout instead of blocking a worker.
                // The drawable size itself belongs to `surface.configure`.
                layer.setAllowsNextDrawableTimeout(true);
            }
        }
        self.metal_canvas.setLayer(Some(&page.metal_layer));
        // Keep the completed layer in the view hierarchy while the other layer
        // renders. Only a matching completion swaps the attached layer, so an
        // in-flight or late driver frame cannot replace the last good picture.
        let above = metal_visible;
        if self.metal_above_canvas != above {
            let ordering = if above {
                NSWindowOrderingMode::Above
            } else {
                NSWindowOrderingMode::Below
            };
            root.addSubview_positioned_relativeTo(&self.metal_canvas, ordering, Some(&self.canvas));
            self.metal_above_canvas = above;
        }
        self.metal_canvas
            .setHidden(!(metal_visible || page.cpu_ready));
    }

    /// Put every piece of chrome where it belongs, including the active Metal layer.
    fn layout(&mut self) {
        let Some(root) = self.window.contentView() else {
            return;
        };
        let size = root.bounds().size;
        let decided = (size, self.pages.len(), self.marked.len(), self.show_marks);
        if self.laid_out == Some(decided) {
            return;
        }
        // Resizing the shared NSView can implicitly resize its CAMetalLayer.
        // Do that only between renders; wgpu's next configure sets the actual
        // drawable size after the worker has finished with the old one.
        let metal_frame_pending = self.page().frame_pending.is_some();
        self.laid_out = Some(decided);
        let width = size.width.max(0.0);
        let height = size.height.max(0.0);
        // The three strips come off the top of the window in the order a reader meets them, and the
        // page takes what is left. A bar with nothing in it is worth no band of the window, so the
        // page grows into the space it would have taken rather than leaving a strip of window with
        // nothing in it — and the band is reserved only when the bar is really there, because a band
        // reserved for a strip that is hidden is a band of window that is simply empty.
        let shown = self.show_marks && !self.marked.is_empty();
        let marks = if shown { MARKS } else { 0.0 };
        let foot = TABS + BAR + marks;
        let page = (height - foot).max(0.0);
        // How tall the controls in the two lower strips are. One number for both, because a strip
        // whose controls are a different height from its neighbour's has been laid out by someone
        // who was not looking.
        let tall = 26.0;

        // The tabs, in a row across the top of the window and the plus at its far end. Every tab is
        // as wide as every other, because a row of tabs of different lengths is a row nobody can
        // scan; and the row is divided between them rather than allowed to run off the right of the
        // window, because a tab nobody can reach is a tab that does not exist. A row too full to
        // give each tab [`TAB_MIN`] is divided instead: a narrow tab is a worse tab than a short
        // one, and a tab off the edge of the window is no tab at all.
        let count = self.pages.len().max(1);
        let room = (width - EDGE * 2.0 - PLUS - GAP * 2.0).max(0.0);
        let each = tab_width(count, room);
        let strip = height - TABS;
        let mut left = EDGE;
        for page in self.pages.iter_mut() {
            page.tab.setFrame(CGRect::new(
                CGPoint::new(left, strip),
                CGSize::new(each, TABS),
            ));
            // The cross sits at the far end of its own tab, which is where a cross on a tab goes,
            // and it is laid out against the tab's own width rather than against the row's.
            page.cross.setFrame(CGRect::new(
                CGPoint::new(left + each - CROSS - GAP, strip + (TABS - CROSS) / 2.0),
                CGSize::new(CROSS, CROSS),
            ));
            left += each + GAP;
        }
        self.plus.setFrame(CGRect::new(
            CGPoint::new(width - EDGE - PLUS, strip + (TABS - PLUS) / 2.0),
            CGSize::new(PLUS, PLUS),
        ));

        // The address bar's strip: back at the left, the reload beside it, the star beside that,
        // and the field for whatever is left. The field takes the rest of the width rather than a
        // width of its own, because an address is the one thing in the window with no natural
        // length — which also means the two navigation buttons and the star are paid for out of the
        // address bar's width and not out of a strip of its own.
        let strip = height - TABS - BAR;
        let middle = strip + (BAR - tall) / 2.0;
        self.back.setFrame(CGRect::new(
            CGPoint::new(EDGE, middle),
            CGSize::new(BACK, tall),
        ));
        self.reload.setFrame(CGRect::new(
            CGPoint::new(EDGE + BACK + GAP, middle),
            CGSize::new(RELOAD, tall),
        ));
        self.star.setFrame(CGRect::new(
            CGPoint::new(EDGE + BACK + GAP + RELOAD + GAP, middle),
            CGSize::new(STAR, tall),
        ));
        let left = EDGE + BACK + GAP + RELOAD + GAP + STAR + GAP;
        self.bar.setFrame(CGRect::new(
            CGPoint::new(left, middle),
            CGSize::new((width - left - EDGE).max(0.0), tall),
        ));

        // The saved pages, in their strip under the address bar. Each is as wide as its own name,
        // which AppKit will say if asked; a row too long for the window has its tail past the right
        // edge of the strip rather than trimmed to fit, because a bookmark the window is too small
        // to show is still a bookmark the reader saved.
        self.marks.setFrame(CGRect::new(
            CGPoint::new(0.0, height - foot),
            CGSize::new(width, marks),
        ));
        self.marks.setHidden(!shown);
        let mut left = EDGE;
        for mark in self.marked.iter() {
            mark.sizeToFit();
            let wide = mark.frame().size.width.clamp(TAB_MIN, TAB_MAX);
            mark.setFrame(CGRect::new(
                CGPoint::new(left, (marks - tall) / 2.0),
                CGSize::new(wide, tall),
            ));
            left += wide + GAP;
        }

        // The page, and the two bars that float over its edges. They come last so that a window
        // resized is a window whose bars are in the right place by the time it is drawn, and so
        // that the vertical bar stops short of the horizontal one at the corner the two share.
        self.canvas.setFrame(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(width, page),
        ));
        if !metal_frame_pending {
            self.metal_canvas.setFrame(CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(width, page),
            ));
        }
        self.rail.setFrame(CGRect::new(
            CGPoint::new(width - SCROLL_W - TRACK_INSET, TRACK_INSET),
            CGSize::new(SCROLL_W, (page - TRACK_INSET * 2.0).max(0.0)),
        ));
        self.rail_x.setFrame(CGRect::new(
            CGPoint::new(TRACK_INSET, TRACK_INSET),
            CGSize::new((width - TRACK_INSET * 2.0 - SCROLL_W).max(0.0), SCROLL_W),
        ));
        self.sync_metal_view();
    }
    /// Say to every tab what it is called, and which one of them is showing.
    ///
    /// A tab is called what the page calls itself, and its address while it has no name to be
    /// called by — which is what [`label`] decides, once, for every place a tab is named. A tab
    /// that has arrived nowhere is called "New tab" rather than left blank, because a strip of
    /// blanks is not a strip a reader can tell their pages apart in.
    ///
    /// The one showing is lit and the others are not, which is the whole of how a strip says where
    /// the reader is; and every tab carries its cross, and not only the one showing, because a
    /// cross that only appeared where the reader was looking could not close the tab they had
    /// walked away from.
    fn sync_tabs(&mut self) {
        for (at, page) in self.pages.iter_mut().enumerate() {
            let info = page.info.clone();
            let name = if info.url.is_empty() && info.title.is_empty() {
                "New tab".to_string()
            } else {
                label(&info.title, &info.url)
            };
            page.label = name;
            page.tab.setTitle(&NSString::from_str(&page.label));
            page.tab.setToolTip(Some(&NSString::from_str(&info.url)));
            // Which tab is showing is said by the weight of its name and not by a lit button: a
            // press lights a button, and a tab lit because it was showing could not also be lit
            // because it was being pressed. The two are different properties, which is the whole
            // reason they are not the same one.
            let weight = if at == self.active {
                NSFont::boldSystemFontOfSize(13.0)
            } else {
                NSFont::systemFontOfSize(13.0)
            };
            page.tab.setFont(Some(&weight));
        }
    }

    /// Put a button on the bar for every saved page, in the order they were saved.
    ///
    /// The bar is rebuilt rather than edited: a bookmark taken away leaves a hole where its button
    /// was, and a hole in a strip is a strip that has stopped saying what is in it. A handful of
    /// buttons thrown away and made again is never noticed, and it means the bar and the file can
    /// never disagree about what is in it.
    fn sync_marks(&mut self) {
        for mark in self.marked.drain(..) {
            mark.removeFromSuperview();
        }
        for item in &self.bookmarks.items {
            let button = strip_button(self.mtm, &item.title, &item.url);
            self.marks.addSubview(&button);
            self.marked.push(button);
        }
    }

    /// Open a tab beside the one showing, and show it.
    ///
    /// The address is optional: `⌘T` and the plus ask for a blank tab, and a page that asks for one
    /// (`target="_blank"`, `window.open`) hands one an address to begin on. Either way the new tab
    /// is the one that shows, because a tab opened and left behind is a tab nobody knows about.
    ///
    /// It begins at the size of the window rather than at nothing. A page laid out for a viewport
    /// zero pixels wide is a page that has to be laid out again before it can be read, and the
    /// window's size is known here, so the engine is told at once.
    fn new_tab(&mut self, url: Option<&str>) {
        let mut page =
            match PageState::new(self.mtm, url.unwrap_or(""), self.client.clone(), self.zoom) {
                Ok(page) => page,
                Err(error) => {
                    eprintln!("frits: {error}");
                    return;
                }
            };
        page.tab_id = self.next_tab_id;
        self.next_tab_id = self.next_tab_id.wrapping_add(1);
        let bounds = self.canvas.bounds();
        let display = self.window.backingScaleFactor() as f32;
        let (width, height, scale) = laid_out(
            (bounds.size.width, bounds.size.height),
            display,
            self.forced,
            page.zoom,
        );
        page.viewport = (width, height);
        page.scale = scale;
        page.worker.resize(width, height, scale);
        if let Some(root) = self.window.contentView() {
            root.addSubview(&page.tab);
            root.addSubview(&page.cross);
        }
        self.pages.push(page);
        self.active = self.pages.len() - 1;
        // The shared views still contain the old tab. Force the next sync to
        // restore this tab's cache (or clear the views) before it is shown.
        self.visible_tab = None;
        self.shot_tab = None;
        self.sync_metal_view();
        self.sync_tabs();
        match url {
            Some(url) => self.load_in(self.active, url),
            // A blank tab has nothing to read, so the keys belong to the bar: the one place a
            // reader can begin, and the place this window begins in when it has nothing to open.
            // The bar is emptied first, because a bar still showing the last tab's address is a bar
            // that would open that page again rather than one to begin from — and it is emptied
            // here rather than left to [`Browser::sync_chrome`], which will not write over a bar
            // the reader is typing in, and this one now is.
            None => {
                self.bar.setStringValue(&NSString::from_str(""));
                self.window.makeFirstResponder(Some(&self.bar));
            }
        }
        self.sync_chrome();
    }

    /// Take a tab away, and show the one that was beside it.
    ///
    /// The last tab going takes the window with it, because a window with no tab in it is a window
    /// with nothing to show and no way to ask for one — and because a reader who closes their last
    /// tab has said they are finished, which is what `⌘W` has meant since there were tabs.
    fn close_tab(&mut self, at: usize) {
        if self.pages.len() == 1 {
            self.quit = true;
            return;
        }
        if at >= self.pages.len() {
            return;
        }
        let was = at;
        self.pages.remove(at);
        // Closing the active tab can keep the same numeric index while changing
        // the tab itself, so index-only change detection is not enough here.
        self.visible_tab = None;
        self.shot_tab = None;
        // The tab that was beside the one gone is the one that shows when the one showing was the
        // one gone: a reader who closes the tab they are reading means to go on to the next. A tab
        // gone from behind leaves the showing where it was, which is the whole point of closing a
        // tab you are not looking at; and one gone from before it slides the showing along, so the
        // tab showing is still the tab showing and not a different one in the same place.
        if was == self.active {
            self.active = was.min(self.pages.len() - 1);
        } else if was < self.active {
            self.active -= 1;
        }
        self.sync_tabs();
        self.sync_viewport();
        self.page_mut().dirty = true;
    }

    /// Show the tab at `place`, which is what a click on its button and `⌘1` both ask for.
    ///
    /// Nothing is thrown away and nothing is rebuilt: the page view keeps its frame and the
    /// scrollbars keep their place, and what changes is which engine the window is listening to.
    /// That is why switching tabs is a repaint and not a rebuild — and why `--shot` still writes
    /// the page and not the chrome around it.
    fn show_tab(&mut self, place: usize) {
        if place >= self.pages.len() || place == self.active {
            return;
        }
        self.active = place;
        // The window's size is the size of every tab's viewport, and a tab that went behind while
        // the window was being dragged comes back to the size the window is now.
        self.sync_viewport();
        self.sync_metal_view();
        self.page_mut().dirty = true;
        self.sync_tabs();
        self.sync_chrome();
    }

    /// Walk the strip, which is what `⌘⇧]` and `⌘⇧[` are both asking for.
    ///
    /// It wraps, because a strip a reader can walk off the end of has an end they cannot get back
    /// from without the mouse — and because the last tab is as much a tab as the first.
    fn cycle_tab(&mut self, forward: bool) {
        if self.pages.len() < 2 {
            return;
        }
        let count = self.pages.len();
        let place = if forward {
            (self.active + 1) % count
        } else {
            (self.active + count - 1) % count
        };
        self.show_tab(place);
    }

    /// Save the page on screen, or take it off the bar if it is already there.
    ///
    /// The bookmark is the page's own name and the page's own address, because a bookmark is a way
    /// back and a way back with no name on it is a place the reader has to remember. What the page
    /// calls itself is the name it was given, and not the name this shell would have made up.
    ///
    /// A file this cannot write is a warning and not a failure: the page is still on screen, and
    /// the bar still says what it said, until the window closes.
    fn save_page(&mut self) {
        // The page's own name and the page's own address, read together: a bookmark is a way back,
        // and a way back with no name on it is a place the reader has to remember. What the page
        // calls itself is the name it is saved under, and not the name this shell would have made up.
        let (url, title) = {
            let info = self.page().info.clone();
            (info.url.trim().to_string(), label(&info.title, &info.url))
        };
        if url.is_empty() {
            // A tab that has arrived nowhere has nothing to save, and a bookmark for a blank page
            // is a way back to where the reader already is.
            return;
        }
        let Some(path) = self.marks_path.clone() else {
            // With no `HOME` there is nowhere honest to put them, and a reader who asked for a
            // bookmark is owed a reason rather than a silence.
            eprintln!("frits: nowhere to keep the saved pages, so this one is not saved");
            return;
        };
        let kept = self.bookmarks.toggle(&title, &url);
        match self.bookmarks.save(&path) {
            Ok(()) => println!("frits: {} {}", if kept { "saved" } else { "unsaved" }, url),
            Err(error) => eprintln!("frits: {error}"),
        }
        self.sync_marks();
        self.sync_chrome();
    }

    /// Show the bar of saved pages, or hide it.
    ///
    /// What is kept is the reader's own wish, and the bar is shown when that wish and a bar with
    /// something in it agree: a strip of window with nothing in it is worth no band of the window,
    /// which is what [`Browser::layout`] decides and not this. Whether the bar is showing is not
    /// written down anywhere, because a bar a reader has to ask for twice is a bar they will stop
    /// asking for.
    fn toggle_marks(&mut self) {
        self.show_marks = !self.show_marks;
        self.sync_chrome();
    }
    /// Put the thumbs where the page says they are, and take away a bar with nowhere to go.
    ///
    /// A page that fits in its window cannot be scrolled, and a strip with nothing in it is a lie
    /// about somewhere to go, so a bar is hidden rather than greyed. Hiding the strip takes its
    /// thumb with it, being the thumb's parent, which is why only the strip is asked.
    ///
    /// The thumb is laid out from the same numbers [`Browser::thumb`] answers a press with, turned
    /// over for the vertical bar because AppKit counts a view from the bottom and a page from the
    /// top. The two are kept in step by reading one function rather than by agreeing on a rule.
    fn sync_bars(&self, info: &PageInfo) {
        for which in [Grab::Vertical, Grab::Horizontal] {
            let (rail, knob) = self.bar(which);
            let (start, length) = self.thumb(which);
            let size = rail.bounds().size;
            let max = match which {
                Grab::Vertical => info.scroll_max,
                Grab::Horizontal => info.scroll_max_x,
            };
            rail.setHidden(max <= 0.5);
            let (origin, extent) = match which {
                // The engine counts in CSS pixels and AppKit in points, and the two meet here.
                Grab::Vertical => (
                    CGPoint::new(0.0, size.height - start as f64 - length as f64),
                    CGSize::new(size.width, length as f64),
                ),
                Grab::Horizontal => (
                    CGPoint::new(start as f64, 0.0),
                    CGSize::new(length as f64, size.height),
                ),
            };
            knob.setFrameOrigin(origin);
            knob.setFrameSize(extent);
        }
    }
}

/// A piece of the window's own chrome, with the system's picture of a thing on it.
///
/// A borderless button with no bezel is a piece of chrome rather than a control: the strip is the
/// window's own and a reader should be able to see what can be pressed on it, but a bezel around
/// every glyph is a toolbar pretending to be something else. What carries the meaning instead is
/// the tooltip, which is the only place a picture can say what it is for.
///
/// A system with no such picture gets the character this shell would have drawn, because a button
/// with nothing on it cannot be aimed at.
///
/// No frame is set and no autoresizing mask: every piece of chrome in this window is put where it
/// belongs by [`Browser::layout`], and a constructor that also set a frame would be a second
/// opinion about where a back button is.
fn chrome_button(
    mtm: MainThreadMarker,
    name: &str,
    tooltip: &str,
    fallback: &str,
) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(NSButton::alloc(mtm), CGRect::ZERO);
    // Not bordered, and no bezel named: a piece of the window's own chrome is not a control
    // sitting on top of it, and the bezel style this would otherwise have to name is deprecated
    // for exactly that reason — the style is not used when `bordered` is false anyway.
    button.setBordered(false);
    button.setToolTip(Some(&NSString::from_str(tooltip)));
    // Image only, so a picture with a stray space in front of it is still a picture and not a
    // picture beside a word this button does not have.
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    match symbol(name, tooltip) {
        Some(image) => button.setImage(Some(&image)),
        None => button.setTitle(&NSString::from_str(fallback)),
    }
    button
}

/// A tab, the cross on it, or a saved page: a button whose whole business is what it is called.
///
/// The name is its title and the address is its tooltip, and nothing else is on it. A tab with a
/// bezel and a background of its own is a button pretending to be a page; a tab that is a word and
/// a place is what a strip of tabs is made of.
///
/// No frame is set, for the reason [`chrome_button`] sets none. [`Browser::layout`] is the one
/// place that says where a tab is, and a tab too wide for its share of the row is narrowed there
/// rather than argued about here.
fn strip_button(mtm: MainThreadMarker, title: &str, tooltip: &str) -> Retained<NSButton> {
    let button = NSButton::initWithFrame(NSButton::alloc(mtm), CGRect::ZERO);
    // Not bordered and no bezel, for the reason [`chrome_button`] gives: a tab is a word and a
    // place, and a bezel around it is a button pretending to be a page.
    button.setBordered(false);
    button.setTitle(&NSString::from_str(title));
    button.setToolTip(Some(&NSString::from_str(tooltip)));
    button
}

/// The system's picture of a thing, and nothing when this system has no such thing.
///
/// Nothing rather than a blank picture, so that a caller can say what goes there instead: the back
/// button falls back to `‹`, the reload to `⟳`, and the star to `☆`, and which is which is the
/// caller's business and not this function's.
fn symbol(name: &str, description: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(name),
        Some(&NSString::from_str(description)),
    )
}

/// A scrollbar: the strip it runs in, and the thumb that slides along it.
///
/// Both are boxes the shell draws rather than an `NSScroller`, for the reason the back button is
/// a button whose press is answered by hand: the numbers a scrollbar shows are the engine's, and
/// one that answered to AppKit instead would be a second opinion about where the page is. The
/// thumb is a subview of the strip, so hiding the strip takes the thumb with it.
fn scrollbar(mtm: MainThreadMarker, frame: CGRect) -> (Retained<NSBox>, Retained<NSBox>) {
    // Round to the thinner of the two ways a box runs, so a thumb is a pill and a strip has ends
    // rather than square corners — whichever of the two bars it is.
    let thin = frame.size.width.min(frame.size.height);
    let filled = |fill: &NSColor| {
        let view = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        view.setBoxType(NSBoxType::Custom);
        view.setBorderWidth(0.0);
        view.setCornerRadius(thin / 2.0);
        view.setFillColor(fill);
        view
    };
    let rail = filled(&NSColor::quaternaryLabelColor());
    let knob = filled(&NSColor::secondaryLabelColor());
    rail.addSubview(&knob);
    (rail, knob)
}

/// Whether a point is inside a view, given the point in that view's own coordinates. AppKit
/// counts a view from its bottom left and a page from its top, which is why every caller here
/// converts before asking rather than comparing against the window's.
fn inside(point: CGPoint, bounds: CGRect) -> bool {
    point.x >= 0.0 && point.y >= 0.0 && point.x < bounds.size.width && point.y < bounds.size.height
}

/// How wide one tab is when `count` of them share `room` pixels.
///
/// The row is divided between them rather than allowed to run off the right of the window, because
/// a tab nobody can reach is a tab that does not exist, and every tab is as wide as every other,
/// because a row of tabs of different lengths is a row nobody can scan. A share narrower than
/// [`TAB_MIN`] or wider than [`TAB_MAX`] is clamped to the nearer of those — but a row clamped *up*
/// past its share is a row that no longer fits, and a tab too narrow to read is a worse tab than a
/// short one, so when the clamp would overflow the room the raw share is used and the narrowness
/// is accepted rather than the row being allowed to run off the window.
fn tab_width(count: usize, room: CGFloat) -> CGFloat {
    if count == 0 || room <= 0.0 {
        return 0.0;
    }
    let share = room / count as CGFloat;
    let each = share.clamp(TAB_MIN, TAB_MAX);
    if each * count as CGFloat > room {
        share
    } else {
        each
    }
}

/// Where a thumb sits on a track, as a pair: how far along it starts, and how long it is.
///
/// The thumb owns as much of the track as the viewport owns of the page, and never less than
/// [`KNOB_MIN`], so a page a thousand screens long still has something to hold on to. What is
/// left of the track is the travel, and the page's own share of that is where the thumb goes. A
/// page with nowhere to go keeps its thumb at the start of the strip.
fn thumb_at(scroll: f32, max: f32, view: f32, track: f32) -> (f32, f32) {
    let length = (track * view / (view + max.max(0.0))).clamp(KNOB_MIN, track);
    let start = if max > 0.0 {
        (track - length) * (scroll / max)
    } else {
        0.0
    };
    (start, length)
}

/// The scroll offset a thumb at `start` along a track stands for — the inverse of [`thumb_at`],
/// and kept exact against it so that a thumb dragged to a point and read back is that point.
fn scroll_at(start: f32, view: f32, max: f32, track: f32) -> f32 {
    if track <= 0.0 || max <= 0.0 {
        return 0.0;
    }
    start * (view + max) / track
}

/// A key press, as the page would be told of it — or nothing when the shell cannot say what was
/// pressed.
///
/// The two names are the ones the specification gives a key: the one a page compares against, and the
/// one that says which piece of the keyboard it came from. Named keys are named from the physical key,
/// because `Tab` produces no character and every layout disagrees about where `q` is; anything else is
/// the character the layout made, which is what a page reading `e.key` to decide whether the reader is
/// typing `j` wants. A key with neither — a modifier on its own, a function key this window has no use
/// for, a dead key waiting for the next one — is not reported at all: a page told about a key nobody
/// pressed is worse served than one left asking.
fn key_names(code: u16, chars: Option<&str>) -> Option<(String, String)> {
    let named = |key: &str| Some((key.to_string(), key.to_string()));
    match code {
        KEY_TAB => named("Tab"),
        KEY_ESCAPE => named("Escape"),
        KEY_RETURN => named("Enter"),
        KEY_PAD_RETURN => Some(("Enter".into(), "NumpadEnter".into())),
        KEY_BACKSPACE => named("Backspace"),
        KEY_SPACE => Some((" ".into(), "Space".into())),
        KEY_LEFT => named("ArrowLeft"),
        KEY_RIGHT => named("ArrowRight"),
        KEY_UP => named("ArrowUp"),
        KEY_DOWN => named("ArrowDown"),
        KEY_PAGE_UP => named("PageUp"),
        KEY_PAGE_DOWN => named("PageDown"),
        KEY_HOME => named("Home"),
        KEY_END => named("End"),
        // The `code` is left empty for a typed key on purpose: AppKit counts keys by Apple keycode,
        // which is not the code a page reads, and a code this shell invented is one a page cannot
        // match against anything.
        _ => {
            let text = chars?.trim();
            let one = text.chars().next()?;
            // The control characters AppKit reports for a bare key are what a text field would have
            // eaten, not a name a page compares against.
            if text.chars().count() == 1 && !one.is_control() {
                Some((one.to_string(), String::new()))
            } else {
                None
            }
        }
    }
}

/// The modifiers held, as a page reads them. AppKit's Control is the page's `ctrl`, and its Command is
/// the page's `meta`; the two are only the same name by accident.
fn modifiers(event: &NSEvent) -> Modifiers {
    let flags = event.modifierFlags();
    Modifiers {
        shift: flags.contains(NSEventModifierFlags::Shift),
        ctrl: flags.contains(NSEventModifierFlags::Control),
        alt: flags.contains(NSEventModifierFlags::Option),
        meta: flags.contains(NSEventModifierFlags::Command),
    }
}

/// The address to ask for, or none when what was typed is not one.
///
/// A bar with no scheme in it is nearly always a host, so that is what it becomes. A word that
/// cannot be a host is not a search either — there is no search engine behind this bar — so it is
/// refused rather than sent somewhere the reader did not ask to go.
fn address(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if text.contains("://")
        || text.starts_with("data:")
        || text.starts_with("file:")
        || text.starts_with("about:")
    {
        return Some(text.to_string());
    }
    let host = text.split('/').next().unwrap_or("");
    if host.contains('.') || host == "localhost" {
        Some(format!("https://{text}"))
    } else {
        None
    }
}

/// One rung along the zoom ladder, and which one `⌘+` or `⌘-` lands on from where `zoom` stands.
///
/// Stepping is by rung rather than by a factor because that is what a reader expects of `⌘+`: the
/// same sizes every time, and the ends of the ladder rather than past them. A zoom that is not on
/// the ladder — a `--zoom` that is no rung — steps from the rung below it going up and the rung
/// above it going down, so the walk is monotonic either way.
fn zoom_step(zoom: f32, up: bool) -> f32 {
    let at = if up {
        ZOOMS
            .iter()
            .rposition(|rung| *rung <= zoom + 0.0001)
            .unwrap_or(0)
    } else {
        ZOOMS
            .iter()
            .position(|rung| *rung >= zoom - 0.0001)
            .unwrap_or(ZOOMS.len() - 1)
    };
    let next = if up {
        (at + 1).min(ZOOMS.len() - 1)
    } else {
        at.saturating_sub(1)
    };
    ZOOMS[next]
}

fn normalize_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(0.01, 16.0)
    } else {
        1.0
    }
}

/// The layer's points-to-pixels ratio for a viewport laid out at `zoom`.
/// `page.scale` already contains that zoom, so dividing it back out gives the
/// ratio which makes the layer drawable match the renderer's device grid.
fn layer_contents_scale(scale: f32, zoom: f32) -> f32 {
    normalize_scale(scale) / zoom.max(0.01)
}

/// What the engine is told for a page view of this size: the viewport in CSS pixels and the scale
/// the frame is drawn at, once the zoom is folded in.
///
/// The viewport is what does the zooming. The page is laid out for a window `zoom` times smaller,
/// and the frame that comes back is that viewport for the page view to stretch across the window,
/// so 200% shows half as much of a page as 100% did and twice as large.
///
/// The scale rides along so the raster is drawn at the resolution the stretched frame will end up
/// at — the window's own device pixels. It is not a magnification: the raster measures the frame
/// it is handed in CSS pixels whatever the scale, which is why multiplying the two together here
/// cannot zoom anything. The browser keeps those device pixels; the CLI's CSS-sized snapshot API
/// remains responsible for any averaging down.
fn laid_out(
    view: (CGFloat, CGFloat),
    display: f32,
    forced: Option<f32>,
    zoom: f32,
) -> (f32, f32, f32) {
    let scale = forced.unwrap_or(display).max(1.0) * zoom;
    (view.0 as f32 / zoom, view.1 as f32 / zoom, scale)
}

/// A frame as something a layer can hold.
///
/// The worker has already laid the engine's premultiplied buffer onto white and
/// prepared opaque RGBA bytes, so AppKit only wraps them in a picture. `frame.width` and
/// `frame.height` are device pixels while `size` is the logical CSS size; keeping those units
/// separate lets AppKit display a high-DPI frame without resampling a smaller image first.
fn picture(frame: &RenderedFrame, size: CGSize) -> Option<Retained<NSImage>> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&frame.rgba)))?;
    let space = CGColorSpace::new_device_rgb()?;
    let image = unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            width * 4,
            Some(&space),
            CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0),
            Some(&provider),
            std::ptr::null(),
            false,
            // The frame is device RGB on the display it will be shown on, so there is nothing to
            // convert and nothing to interpolate: one texel in, one pixel out.
            CGColorRenderingIntent(0),
        )
    }?;
    Some(NSImage::initWithCGImage_size(
        NSImage::alloc(),
        &image,
        size,
    ))
}

/// Whether a requested screenshot should be written on this pass.
///
/// Pending work alone is not a reason to wait forever: a timer can keep it pending past the run
/// deadline, and the requested file must still be written when that deadline arrives.
fn shot_due(requested: bool, pending: bool, timed_out: bool) -> bool {
    requested && (!pending || timed_out)
}

/// One prepared frame as a PNG, which is how a window gets reviewed by someone not looking at it.
fn write_png(frame: &RenderedFrame, path: &Path) -> Result<(), String> {
    image::save_buffer(
        path,
        &frame.rgba,
        frame.width,
        frame.height,
        image::ColorType::Rgba8,
    )
    .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metal_delegate_is_thread_safe() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Retained<FritsMetalDelegate>>();
    }

    #[test]
    fn a_pending_metal_render_keeps_the_last_completed_frame_visible() {
        let pending = PendingFrame {
            id: 7,
            width: 320.0,
            height: 200.0,
            scale: 2.0,
            metal_layer: Some(8),
        };
        assert!(metal_frame_visible(true, Some(pending)));
        assert!(metal_frame_visible(true, None));
        assert!(!metal_frame_visible(false, Some(pending)));
        assert!(pending.completes_metal((320.0, 200.0), 2.0, 8));
        assert!(!pending.completes_metal((320.0, 200.0), 2.0, 9));
        assert!(!pending.completes_metal((321.0, 200.0), 2.0, 8));
    }

    /// A key is named for the piece of the keyboard it was struck on where it has a name, and for the
    /// character the layout made of it where it has none — and a key that is neither is not mentioned to
    /// the page at all.
    #[test]
    fn a_key_is_named_for_the_key_or_for_the_character_it_made() {
        // Named for the key itself, with a code a page can match against. `Tab` and `Escape` produce no
        // character worth reporting, which is exactly why they need a name.
        assert_eq!(
            key_names(KEY_TAB, Some("\t")),
            Some(("Tab".into(), "Tab".into()))
        );
        assert_eq!(
            key_names(KEY_ESCAPE, Some("\u{1b}")),
            Some(("Escape".into(), "Escape".into()))
        );
        assert_eq!(
            key_names(KEY_DOWN, Some("\u{f701}")),
            Some(("ArrowDown".into(), "ArrowDown".into()))
        );
        // The two returns are the same key to a page and a different piece of the keyboard.
        assert_eq!(
            key_names(KEY_RETURN, Some("\r")),
            Some(("Enter".into(), "Enter".into()))
        );
        assert_eq!(
            key_names(KEY_PAD_RETURN, Some("\r")),
            Some(("Enter".into(), "NumpadEnter".into()))
        );
        // Space is a character a page compares against *and* a key it names, and it is the only one.
        assert_eq!(
            key_names(KEY_SPACE, Some(" ")),
            Some((" ".into(), "Space".into()))
        );
        // A typed key is the character the layout made, and no code is claimed for it.
        assert_eq!(key_names(14, Some("e")), Some(("e".into(), String::new())));
        // A lone modifier, a dead key, a function key this shell has no use for, and a control character
        // are not keys a page is told about.
        for (code, chars) in [
            (63, Some("")),
            (10, None),
            (122, Some("F1")),
            (104, Some("\u{1}")),
        ] {
            assert_eq!(
                key_names(code, chars),
                None,
                "keycode {code} is no key to report"
            );
        }
    }

    /// The zoom shrinks the viewport, and the scale keeps the raster at the resolution the
    /// stretched frame will end up at — so the buffer the two make is the view at the display's
    /// scale whatever the zoom has gone to, and the page shows less of itself the further it goes.
    #[test]
    fn a_zoomed_page_is_laid_out_smaller_and_painted_bigger() {
        let view = (1280.0, 800.0);
        // Unzoomed, the page is laid out for the view it is in, at the display's own scale.
        assert_eq!(laid_out(view, 2.0, None, 1.0), (1280.0, 800.0, 2.0));
        // Twice the size is half the page, and twice the pixels to a CSS pixel.
        assert_eq!(laid_out(view, 2.0, None, 2.0), (640.0, 400.0, 4.0));
        // The buffer the two make is the view at the display's scale, at every rung.
        for zoom in [0.5, 0.9, 1.0, 1.5, 2.5] {
            let (width, height, scale) = laid_out(view, 2.0, None, zoom);
            assert!((width * scale - 2560.0).abs() < 0.01, "width at {zoom}");
            assert!((height * scale - 1600.0).abs() < 0.01, "height at {zoom}");
        }
        // A forced scale outranks the display, and the zoom still folds into it.
        assert_eq!(laid_out(view, 2.0, Some(1.0), 2.0), (640.0, 400.0, 2.0));
    }

    #[test]
    fn metal_layer_scale_matches_the_device_grid_at_every_zoom() {
        let view = (1280.0, 800.0);
        for (display, forced, zoom) in [
            (2.0, None, 1.0),
            (2.0, Some(1.0), 1.0),
            (1.0, None, 0.5),
            (2.0, None, 0.5),
            (2.0, None, 2.0),
            (2.0, Some(1.0), 2.0),
        ] {
            let (width, _, scale) = laid_out(view, display, forced, zoom);
            let base = forced.unwrap_or(display).max(1.0);
            assert!(
                (layer_contents_scale(scale, zoom) - base).abs() < 0.001,
                "layer scale at display {display}, forced {forced:?}, zoom {zoom}"
            );
            assert!(
                (width * normalize_scale(scale) - view.0 as f32 * base).abs() < 0.01,
                "device width at display {display}, forced {forced:?}, zoom {zoom}"
            );
        }
    }

    /// The ladder is walked a rung at a time, stops at its ends, and walks from the rung beside it
    /// when the zoom is not on one.
    #[test]
    fn the_zoom_ladder_is_walked_a_rung_at_a_time() {
        assert_eq!(zoom_step(1.0, true), 1.1);
        assert_eq!(zoom_step(1.0, false), 0.9);
        assert_eq!(zoom_step(1.1, false), 1.0);
        // Off the ladder: the rung below going up, the rung above going down.
        assert_eq!(zoom_step(3.7, true), 4.0);
        assert_eq!(zoom_step(3.7, false), 3.0);
        // The ends hold rather than running past.
        assert_eq!(zoom_step(5.0, true), 5.0);
        assert_eq!(zoom_step(0.25, false), 0.25);
    }

    /// A thumb owns as much of the track as the viewport owns of the page, and the function that
    /// places it and the one that reads it back are exact inverses — which is what makes a thumb
    /// dragged to a point stay where it was dropped rather than slide out from under the pointer.
    #[test]
    fn a_thumb_owns_its_share_of_the_track_and_can_be_read_back() {
        // A 2800px page in a 600px viewport has 2200px of travel, so the viewport owns 600 of
        // every 2800 of the page and the thumb owns that share of the track.
        let (view, max, track) = (600.0, 2200.0, 596.0);
        let (start, length) = thumb_at(0.0, max, view, track);
        assert_eq!(start, 0.0, "the top of the page is the top of the track");
        assert!(
            (length - 127.71).abs() < 0.01,
            "the thumb owns its share of the track: {length}"
        );
        // The far end of the page is the far end of the track, less the thumb itself.
        let (end, _) = thumb_at(max, max, view, track);
        assert!(
            (end - (track - length)).abs() < 0.01,
            "the bottom of the page lands at the bottom of the track: {end}"
        );
        // Halfway down the page is halfway along the travel.
        let (half, _) = thumb_at(max / 2.0, max, view, track);
        assert!(
            (half - (track - length) / 2.0).abs() < 0.01,
            "halfway is halfway: {half}"
        );
        // And the reading back is the writing, at every point on the travel.
        for step in 0..=10 {
            let here = (track - length) * step as f32 / 10.0;
            let back = scroll_at(here, view, max, track);
            let (again, _) = thumb_at(back, max, view, track);
            assert!(
                (again - here).abs() < 0.01,
                "a thumb at {here} was read back as {back} and laid at {again}"
            );
        }
    }

    /// A page far taller than the window still has a thumb to hold on to, and a page that fits in
    /// its window has nowhere to go at all.
    #[test]
    fn a_thumb_never_shrinks_below_its_hold_and_a_page_that_fits_has_no_travel() {
        // Ten thousand screens of page: the share would be a hair, and the hold is what is drawn.
        let (_, length) = thumb_at(0.0, 100_000.0, 600.0, 596.0);
        assert_eq!(
            length, KNOB_MIN,
            "a very long page is still holdable: {length}"
        );
        // A page that fits is laid along the whole track and sits at the start of it.
        let (start, length) = thumb_at(0.0, 0.0, 600.0, 596.0);
        assert_eq!(
            (start, length),
            (0.0, 596.0),
            "nowhere to go: {start}, {length}"
        );
        // A track that is not there, or a page with nowhere to go, scrolls nothing rather than
        // dividing by either.
        assert_eq!(scroll_at(10.0, 600.0, 2200.0, 0.0), 0.0);
        assert_eq!(scroll_at(10.0, 600.0, 0.0, 596.0), 0.0);
    }

    /// A row of tabs is divided between them, held to a width a tab can be read at, and given up
    /// on rather than allowed to run off the right of the window.
    #[test]
    fn a_row_of_tabs_is_divided_and_clamped_rather_than_running_off_the_window() {
        // One tab in a wide window: as wide as a tab is ever allowed to be, and no wider.
        assert_eq!(tab_width(1, 1200.0), TAB_MAX);
        // Four tabs in a window with exactly room for them at the widest: divided evenly, and the
        // row fits, so the division stands.
        assert_eq!(tab_width(4, 720.0), 180.0);
        // Two tabs in a narrow window: each share is above the least, so nothing is clamped and the
        // row still fits.
        assert_eq!(tab_width(2, 200.0), 100.0);
        // Ten tabs in the same room: the share is below the least, and clamping up would push the
        // row off the window — so the row is divided and the narrowness is accepted, because a tab
        // too narrow to read is a worse tab than a tab off the edge of the window.
        let narrow = tab_width(10, 720.0);
        assert!(
            narrow < TAB_MIN && narrow * 10.0 <= 720.0,
            "ten tabs in 720 came out {narrow}"
        );
        // A row with no room in it, and a row with nothing in it, are not divided into something.
        assert_eq!(tab_width(3, 0.0), 0.0);
        assert_eq!(tab_width(0, 720.0), 0.0);
    }

    /// A requested shot waits for a settled page, but not past the run deadline when a timer or
    /// another piece of pending work keeps the engine busy.
    #[test]
    fn a_requested_shot_is_written_when_idle_or_at_the_run_deadline() {
        assert!(shot_due(true, false, false), "an idle page can be captured");
        assert!(
            shot_due(true, true, true),
            "the deadline captures the current frame despite pending work"
        );
        assert!(
            !shot_due(true, true, false),
            "pending work before the deadline does not capture halfway through"
        );
        assert!(
            !shot_due(false, false, true),
            "a deadline alone does not request a file"
        );
    }

    /// A page is called by the name it gave itself, and by its address when it gave itself none.
    #[test]
    fn a_page_is_named_after_itself_and_falls_back_to_its_address() {
        // A name with a stray space or a line ending in it is made safe to write on one line,
        // because a tab would end the field and a newline would end the bookmark.
        assert_eq!(label("  A page\t\n", "https://example.test/"), "A page");
        // A page with no name is called by its address, which is the only thing left to call it by.
        assert_eq!(label("", "https://example.test/"), "https://example.test/");
        assert_eq!(
            label("   ", "https://example.test/"),
            "https://example.test/"
        );
        // Nothing at all is nothing, rather than a word or an address.
        assert_eq!(label("", ""), "");
    }

    /// Two addresses are the same page when they differ only in what the page did not ask for.
    #[test]
    fn two_addresses_are_the_same_page_when_they_differ_only_in_what_the_page_did_not_ask_for() {
        // A trailing slash is the difference between `https://example.test` and
        // `https://example.test/`, and a reader would call those one page — so saving one after the
        // other saves one bookmark rather than two.
        assert!(same_address(
            "https://example.test/a/",
            "https://example.test/a"
        ));
        assert!(same_address(
            "https://example.test",
            "https://example.test/"
        ));
        // A stray space around an address is not a different address.
        assert!(same_address(
            "  https://example.test/a  ",
            "https://example.test/a"
        ));
        // Everything else is compared as written: a different path is a different page however
        // alike the rest of it is.
        assert!(!same_address(
            "https://example.test/a",
            "https://example.test/b"
        ));
        // And an empty address is not every address.
        assert!(!same_address("", "https://example.test/a"));
    }
}
