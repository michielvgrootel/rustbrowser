//! `frits` — the browser window.
//!
//! The engine never blocks and never runs by itself: [`Engine::load`] asks, [`Engine::pump`]
//! answers, and nothing on screen moves unless someone keeps asking. This binary is that someone.
//! One window, one engine, one loop that takes what AppKit has queued, hands it to the engine, and
//! paints what the engine painted — the three moves a tab in any browser makes, with the tabs left
//! out for now.
//!
//! It is a front-end and not a second engine: everything on screen came back through
//! [`frits_core::engine::EngineBackend`], and the pixels the window shows are the same pixels
//! `frits-cli render` writes, which is what lets a window be reviewed on a machine nobody is looking
//! at (`--shot` does exactly that).
//!
//! ```text
//!   frits                                   a blank window, waiting for an address
//!   frits https://example.com               open one now
//!   frits --width 1024 --height 768         the viewport the page is laid out in
//!   frits --shot frame.png --run-ms 8000    paint once at rest, write it, close
//!   frits --stop-at-gates                   leave a consent gate standing
//! ```
//!
//! A consent gate — the page a site puts up before the page — is stepped past rather than read: the
//! address the site hands back to once a reader has agreed is in the gate's own document, so it is
//! asked for and the page behind is what arrives. [`frits_gates`] names the gates and says where each
//! leads, which is the same reading `frits-cli` makes; `--stop-at-gates` is the one way to see a gate
//! itself.
//!
//! The bar takes an address and Return goes to it, with a back button beside it; `⌘L` edits it,
//! `⌘R` reloads, `⌘[` and `⌘]` walk history, `⌘.` stops, `⌘+`, `⌘-` and `⌘0` zoom, the arrows,
//! space and Page keys scroll, `⌘Q` quits. The wheel, a click on a link and a pointer that lights
//! one up go to the engine as [`InputEvent`]s, and what it does with them is its own
//! [`InputOutcome`].
//!
//! Zoom folds into the viewport rather than into the picture: the page is laid out for a window
//! `zoom` times smaller, and the frame that comes back is that smaller viewport, which the page
//! view stretches across the window. So 200% shows half as much of a page as 100% did, twice as
//! large — and is drawn at the pixels the smaller viewport has, which is the price of zooming a
//! raster that paints one pixel to a CSS pixel.
//!
//! Raster is on the CPU because that is what this build has: `capabilities()` answers
//! `gpu_raster: false`, so a frame becomes a `CGImage` in an `NSImage` and AppKit puts it in the
//! page view, rather than being drawn into a Metal layer. The frame is asked for in CSS pixels at
//! the display's own scale, which the raster reads as how finely to draw before averaging down:
//! the scale is an antialiasing choice, and the picture is the size of the window whatever it is.
//!
//! [`Engine::load`]: frits_core::engine::EngineBackend::load
//! [`Engine::pump`]: frits_core::engine::EngineBackend::pump

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;

use frits_core::engine::{
    EngineBackend, FrameTarget, InputEvent, InputOutcome, LoadRequest, Modifiers, NavEvent,
    PageInfo, PixelVec,
};
use frits_engine::Engine;

use objc2::rc::Retained;
use objc2::{AnyThread, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSBackingStoreType,
    NSBezelStyle, NSBox, NSBoxType, NSButton, NSCellImagePosition, NSColor, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSFont, NSImage, NSImageScaling, NSImageView, NSTextField,
    NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSObjectProtocol, NSString};

/// The strip the address bar sits in, in points. The page gets the rest of the window.
const BAR: CGFloat = 40.0;
/// The inset at either end of the strip, the back button's width, and the gap after it.
const EDGE: CGFloat = 8.0;
const BACK: CGFloat = 30.0;
const GAP: CGFloat = 4.0;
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
    long_about = "One window, one tab, one engine. The viewport options are the size a page is \
                  laid out in; the frame the window shows is painted at the display's own scale."
)]
struct Cli {
    /// The address to start on. With none the window opens blank and waits for you to type one.
    url: Option<String>,
    /// Viewport width in CSS pixels — what the page is laid out for.
    #[arg(long, default_value_t = 1280.0, value_name = "PX")]
    width: f32,
    /// Viewport height in CSS pixels.
    #[arg(long, default_value_t = 800.0, value_name = "PX")]
    height: f32,
    /// How finely the frame is drawn before it is averaged down. 0 follows the window's display.
    #[arg(long, default_value_t = 0.0, value_name = "X")]
    scale: f32,
    /// How far the page is zoomed when it opens. 1 is the page's own idea of its size.
    #[arg(long, default_value_t = 1.0, value_name = "X")]
    zoom: f32,
    /// Paint one frame once the page comes to rest, write it here, and close.
    #[arg(long, value_name = "FILE")]
    shot: Option<PathBuf>,
    /// Close after this long however far the page has come. 0 runs until the window closes.
    #[arg(long, default_value_t = 0, value_name = "MS")]
    run_ms: u64,
    /// Leave a consent gate standing instead of stepping past it. A gate is a page that is not the
    /// page, and the address the site hands back to once a reader has agreed is in the document —
    /// so it is asked for and the page behind is what appears. This is the one way to see the gate
    /// itself, which is worth having when the question is what a site asks rather than what it shows.
    #[arg(long)]
    stop_at_gates: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match Tab::open(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("frits: {message}");
            ExitCode::FAILURE
        }
    }
}

/// One tab: the window it is drawn in and the engine that draws it.
///
/// The engine is held here rather than on a thread of its own because the contract says a shell
/// drives it from the main thread, and because every answer it gives ends up in a layer, which is
/// main-thread work anyway.
struct Tab {
    app: Retained<NSApplication>,
    window: Retained<NSWindow>,
    /// The layer-backed view a frame becomes the contents of.
    page: Retained<NSImageView>,
    /// The address bar, held so typing in it can be told apart from typing at the page.
    bar: Retained<NSTextField>,
    /// The back button beside it, held so a press on it can be told apart from a press on the page.
    back: Retained<NSButton>,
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
    /// only goes back where it belongs if the pointer is still over it when it ends.
    held: bool,
    engine: Engine,
    /// The link under the pointer, which the address shown stands aside for while it lasts.
    hover: Option<String>,
    /// The last key the page was told about, kept as AppKit counts keys because that is what a release
    /// arrives with. A release is only a page's to hear if its press was, which is what this remembers: a
    /// Return typed into the bar is answered by the bar, and the letting go of it is the bar's too.
    keyed: Option<u16>,
    /// The viewport the engine was last told about, in CSS pixels.
    viewport: (f32, f32),
    scale: f32,
    /// The scale `--scale` asked for, which outranks whatever display the window lands on.
    forced: Option<f32>,
    /// How far the page is zoomed. 1.0 is the page's own idea of its size; [`laid_out`] is where
    /// it is folded into the viewport.
    zoom: f32,
    /// A frame is owed: something arrived, moved, or changed size.
    dirty: bool,
    /// Where `--shot` asks for the one frame, until it has been written.
    shot: Option<PathBuf>,
    /// Consent gates are stepped past, unless `--stop-at-gates` said to leave them.
    gates: bool,
    /// The gates already stepped past. A walk that ends back on a gate it has been through would
    /// otherwise go round for ever, so each address is walked once.
    stepped: Vec<String>,
    quit: bool,
}

impl Tab {
    /// Build the window, open the address the command line named, and run until it closes.
    fn open(cli: &Cli) -> Result<(), String> {
        let mtm = MainThreadMarker::new().ok_or("has to be started on the main thread")?;
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);

        // The window is the page plus the bar, so `--height` is the height of the page and not of
        // the frame around it — the same promise `frits-cli --height` makes.
        let width = cli.width.max(1.0) as CGFloat;
        let height = cli.height.max(1.0) as CGFloat;
        let window: Retained<NSWindow> = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height + BAR)),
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

        // The page is an image view rather than a layer someone hands a pointer to, because the
        // raster this build has is on the CPU: the engine paints a buffer and AppKit puts it on
        // screen, orientation and all. It is not flipped, so the CSS y of a pointer is the view's
        // height minus the AppKit one.
        let page: Retained<NSImageView> = {
            let view = NSImageView::initWithFrame(
                NSImageView::alloc(mtm),
                CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height)),
            );
            view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            view
        };
        // The bar keeps its height and its place at the top as the window is dragged — which in
        // AppKit's bottom-up coordinates is a flexible bottom margin, not a fixed one. It begins
        // after the back button rather than at the edge of the strip.
        let bar: Retained<NSTextField> = {
            let field = NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                CGRect::new(
                    CGPoint::new(EDGE + BACK + GAP, height + 7.0),
                    CGSize::new(width - (EDGE * 2.0 + BACK + GAP), 26.0),
                ),
            );
            field.setEditable(true);
            field.setSelectable(true);
            field.setBezeled(true);
            field.setFont(Some(&NSFont::systemFontOfSize(13.0)));
            field.setPlaceholderString(Some(&NSString::from_str("Address")));
            field.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewMinYMargin,
            );
            field
        };
        // The back button. It is a button rather than a glyph drawn into the strip because the
        // strip is the window's chrome and a reader should be able to see what it is; the press on
        // it is answered by [`Tab::dispatch`] rather than by a target, because this shell is
        // already the thing that decides what a click was for.
        let back: Retained<NSButton> = {
            let button = NSButton::initWithFrame(
                NSButton::alloc(mtm),
                CGRect::new(CGPoint::new(EDGE, height + 7.0), CGSize::new(BACK, 26.0)),
            );
            button.setBezelStyle(NSBezelStyle::Toolbar);
            button.setBordered(true);
            button.setImagePosition(NSCellImagePosition::ImageOnly);
            match NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("arrow.left"),
                Some(&NSString::from_str("Back")),
            ) {
                Some(image) => button.setImage(Some(&image)),
                // No symbol catalogue to ask, and an arrow is the one thing that has to be there.
                None => button.setTitle(&NSString::from_str("‹")),
            }
            // Its size is its own; its place at the top left is the window's to keep.
            button.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewMaxXMargin
                    | NSAutoresizingMaskOptions::ViewMinYMargin,
            );
            button
        };

        // The scrollbars. They are boxes the shell draws rather than pixels composited into the
        // frame, which keeps them out of the raster: `--shot` still writes the page and not the
        // chrome around it, and `--width` is still what the page is laid out for. The page keeps
        // its whole width and the bars float over its edges the way an overlay one does, at the
        // price of a bar covering a sliver of the page it stands beside.
        let (rail, knob) = scrollbar(
            mtm,
            CGRect::new(
                CGPoint::new(width - SCROLL_W - TRACK_INSET, TRACK_INSET),
                CGSize::new(SCROLL_W, height - TRACK_INSET * 2.0),
            ),
        );
        let (rail_x, knob_x) = scrollbar(
            mtm,
            CGRect::new(
                CGPoint::new(TRACK_INSET, TRACK_INSET),
                CGSize::new(width - TRACK_INSET * 2.0, SCROLL_W),
            ),
        );
        // The vertical strip is pinned to the page's right edge and grows with it — a flexible
        // left margin and a height that is the window's to change, which is what the bar asks
        // for sideways. The horizontal one is pinned to the foot and only ever changes width.
        // Both are laid out again by [`Tab::sync_bars`] on every frame, so a drag of the window
        // is never a frame behind the page it shows.
        rail.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewHeightSizable
                | NSAutoresizingMaskOptions::ViewMinXMargin,
        );
        rail_x.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        // The page goes on the bottom and the bars over it: a scrollbar under the page it is
        // meant to be read against is no scrollbar at all. The horizontal strip is laid down
        // before the vertical one so that the corner the two share belongs to the vertical — a
        // page that scrolls both ways is the only case where they meet, and a corner is a corner.
        root.addSubview(&page);
        root.addSubview(&rail_x);
        root.addSubview(&rail);
        root.addSubview(&bar);
        root.addSubview(&back);

        let mut tab = Tab {
            app,
            window,
            page,
            bar,
            back,
            rail,
            knob,
            rail_x,
            knob_x,
            grab: None,
            grip: 0.0,
            held: false,
            engine: Engine::new(),
            hover: None,
            keyed: None,
            viewport: (cli.width.max(1.0), cli.height.max(1.0)),
            scale: cli.scale.max(1.0).max(2.0),
            forced: (cli.scale > 0.0).then_some(cli.scale),
            // A zoom of 0 is one way of saying none, and one off the end of the ladder is the end
            // of the ladder.
            zoom: (if cli.zoom > 0.0 { cli.zoom } else { 1.0 })
                .clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]),
            dirty: true,
            shot: cli.shot.clone(),
            gates: !cli.stop_at_gates,
            stepped: Vec::new(),
            quit: false,
        };

        tab.window.makeKeyAndOrderFront(None);
        tab.app.activate();

        println!(
            "frits: window {} is {:.0} x {:.0} pt",
            tab.window.windowNumber(),
            width,
            height + BAR
        );
        if let Some(address) = cli.url.as_deref() {
            tab.load(address);
        } else {
            // Nothing to read yet, so the bar is where the keys should go.
            tab.window.makeFirstResponder(Some(&tab.bar));
        }
        tab.run(cli)
    }

    /// The loop: take AppKit's events, run the engine, paint.
    ///
    /// There is no timer here. `nextEventMatchingMask…` with a short deadline *is* the frame clock,
    /// and it is shorter while the engine still has work outstanding — which is the same patience
    /// `frits-cli` uses to drive a page to rest, with a window attached.
    fn run(&mut self, cli: &Cli) -> Result<(), String> {
        let closes = if cli.run_ms > 0 {
            Some(Instant::now() + Duration::from_millis(cli.run_ms))
        } else {
            None
        };
        while !self.quit {
            let wait = if self.engine.has_pending_work() {
                0.001
            } else {
                0.016
            };
            let deadline = NSDate::dateWithTimeIntervalSinceNow(wait);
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
            // The window may have been dragged to a new size, or dragged to a display with a
            // different scale, and either is a new viewport as far as the page is concerned. It
            // has to be told *before* the engine works for this frame rather than after: the
            // layout a resize asks for is the layout the frame is painted from, so a resize told
            // about afterwards paints the old layout into the new frame — and a `--shot` taken on
            // the first iteration would keep it.
            self.sync_viewport();
            self.pump();
            if self.dirty {
                self.paint(false);
            }
            // `--shot` wants the page as it settled, not a frame from halfway there. Only this
            // paint may write the file: asking for an address makes the next frame dirty too,
            // and the frame it paints is an empty document.
            if self.shot.is_some() && !self.engine.has_pending_work() {
                self.paint(true);
                self.quit = true;
            }
            if !self.window.isVisible() || closes.is_some_and(|t| Instant::now() >= t) {
                self.quit = true;
            }
        }
        Ok(())
    }

    /// Run the engine one step and believe what it says.
    fn pump(&mut self) {
        for event in self.engine.pump() {
            match event {
                NavEvent::Title(_) | NavEvent::UrlChanged(_) => {
                    self.dirty = true;
                }
                NavEvent::Finished => {
                    // A page that has come to rest may still be a page that is not the page, and
                    // once it has arrived whole is the only moment that can be told apart.
                    if self.pass_gates() {
                        continue;
                    }
                    let info = self.engine.page_info();
                    let stats = self.engine.stats();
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
                NavEvent::Scroll { .. } => self.dirty = true,
                NavEvent::LinkHover(link) => {
                    self.hover = link;
                    self.dirty = true;
                }
                NavEvent::Failed(reason) => {
                    eprintln!("frits: {reason}");
                    self.dirty = true;
                }
                NavEvent::Console { level, text } => eprintln!("frits: console {level:?}: {text}"),
                // There is one tab, so a page that asks for another gets this one. Saying so beats
                // a click that appears to do nothing.
                NavEvent::OpenTab(url) => {
                    println!("frits: the page asked for a new tab; this one goes to {url}");
                    self.load(&url);
                }
                NavEvent::Progress(_) | NavEvent::Started | NavEvent::History { .. } => {}
                NavEvent::Audio(_) | NavEvent::Stage { .. } => {}
            }
        }
    }

    /// Step past the gate this window just came to rest on, and say whether it did.
    ///
    /// A consent gate is a page that is not the page: the thing worth reading is behind it, and the
    /// gate holds the address the site hands back to once a reader has agreed. The panel that would
    /// normally be clicked is drawn by a script this engine does not run, so the callback is read
    /// out of the document and asked for — the same request the panel's own button makes, and the
    /// reason the site's cookie arrives without anybody pretending to have clicked anything.
    ///
    /// Which gates there are, and where each leads, is [`frits_gates`]' — the same reading `frits-cli`
    /// makes, so a page cannot be behind a gate here and not there. True means the window is now on
    /// its way somewhere else, and there is nothing left to report about the gate.
    ///
    /// Each address is walked once. A callback that leads to another gate is left standing rather
    /// than chased, and a gate that leads back to itself cannot go round for ever.
    fn pass_gates(&mut self) -> bool {
        if !self.gates {
            return false;
        }
        let here = self.url();
        if frits_gates::gate_of(&here).is_none() || self.stepped.contains(&here) {
            return false;
        }
        // Read off the document the borrow of the engine ends before the address is asked for:
        // asking loads the engine, and the address is an owned thing by then.
        let callback = {
            let page = self.engine.page();
            frits_gates::callback_to(&page.doc, &page.url)
        };
        let Some(callback) = callback else {
            // A gate with no callback in it cannot be walked through, and the gate is what there
            // is — it is reported like any other page rather than left blank.
            return false;
        };
        self.stepped.push(here);
        println!("frits: stepping past the gate by asking {callback}");
        self.load(&callback);
        true
    }

    /// Ask the engine for an address, and believe the one it refuses.
    fn load(&mut self, raw: &str) {
        let Some(address) = address(raw) else {
            eprintln!("frits: {raw} is not an address I can open");
            return;
        };
        let mut request = LoadRequest::new(address.clone(), self.viewport.0, self.viewport.1);
        request.scale = self.scale;
        match self.engine.load(&request) {
            Ok(()) => {
                self.hover = None;
                self.dirty = true;
            }
            Err(error) => eprintln!("frits: {address}: {error}"),
        }
    }

    /// One event, either the window's or the page's.
    ///
    /// The page gets the gestures made over it — a click, a wheel — and everything else goes back
    /// to AppKit, which owns the title bar, the window buttons and the field editor the address bar
    /// types into.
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
            // A press that begins on the button is the window's and not the page's, and it is
            // answered here rather than handed on: this shell is already what decides what a click
            // was for. The button is lit for the length of the press, the way one is — and a
            // disabled one is not lit and does not answer, because there is nowhere to go.
            if kind == NSEventType::LeftMouseDown && self.back.isEnabled() && self.over_back(event)
            {
                self.held = true;
                self.back.setHighlighted(true);
                return;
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
            // A press that began on the button goes back only if the pointer is still over it by
            // the time it ends, which is what a reader means by having changed their mind.
            if self.held {
                self.held = false;
                self.back.setHighlighted(false);
                if self.over_back(event) {
                    self.go_back();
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
            // The strip stands over the page's edge, and a pointer over it is not over the page.
            if self.on_bar(event).is_some() {
                return;
            }
            if let Some((x, y)) = self.on_page(event) {
                self.engine.handle_input(&InputEvent::PointerMove { x, y });
                return;
            }
        }
        self.app.sendEvent(event);
    }

    /// Where a pointer is over the page, in CSS pixels. The bar and the title are not the page, and
    /// AppKit counts from the bottom while CSS counts from the top.
    fn on_page(&self, event: &NSEvent) -> Option<(f32, f32)> {
        let point = self
            .page
            .convertPoint_fromView(event.locationInWindow(), None);
        let bounds = self.page.bounds();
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
        let zoom = f64::from(self.zoom);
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
        if self
            .engine
            .handle_input(&InputEvent::Wheel { x, y, dx, dy: -dy })
            == InputOutcome::Consumed
        {
            self.dirty = true;
        }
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
        self.sent(&down)
    }

    fn release(&mut self, event: &NSEvent) -> bool {
        let Some((x, y)) = self.on_page(event) else {
            return false;
        };
        self.sent(&InputEvent::PointerUp { x, y, button: 0 })
    }

    /// Hand an input to the engine, and follow a page that answers by navigating.
    fn sent(&mut self, event: &InputEvent) -> bool {
        match self.engine.handle_input(event) {
            InputOutcome::Navigate(url) => self.load(&url),
            InputOutcome::Consumed => self.dirty = true,
            InputOutcome::Ignored => {}
        }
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
            return match event
                .characters()
                .map(|c| c.to_string().to_lowercase())
                .as_deref()
            {
                Some("l") => {
                    self.window.makeFirstResponder(Some(&self.bar));
                    true
                }
                Some("r") => {
                    self.reload(mods.contains(NSEventModifierFlags::Shift));
                    true
                }
                Some("[") => {
                    self.go_back();
                    true
                }
                Some("]") => {
                    self.dirty = self.engine.forward();
                    true
                }
                Some(".") => {
                    self.engine.stop();
                    true
                }
                Some("q") => {
                    self.quit = true;
                    true
                }
                // The zoom ladder. `⌘=` is the `+` key struck without the shift, and a layout that
                // puts something else on either is still answered by the one beside it.
                Some("+") | Some("=") => {
                    self.set_zoom(zoom_step(self.zoom, true));
                    true
                }
                Some("-") => {
                    self.set_zoom(zoom_step(self.zoom, false));
                    true
                }
                Some("0") => {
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
            // The page is being told about this press, so the release that follows it is the page's to hear
            // as well — which is what [`Tab::keyed`] is for.
            self.keyed = Some(code);
            let key = InputEvent::Key {
                key,
                chars,
                code: physical,
                mods: modifiers(event),
            };
            match self.engine.handle_input(&key) {
                InputOutcome::Navigate(url) => {
                    self.load(&url);
                    return true;
                }
                // The page refused the key, and that is a change a reader may well be able to see: the
                // focus that would have moved stays put, the scroll that would have happened doesn't.
                InputOutcome::Consumed => {
                    self.dirty = true;
                    return true;
                }
                // The key is the window's again, and the scroll is the window's answer to it.
                InputOutcome::Ignored => {}
            }
        }
        let page = self.viewport.1 * 0.9;
        let steps = match code {
            KEY_UP => -LINE,
            KEY_DOWN => LINE,
            KEY_PAGE_UP => -page,
            KEY_PAGE_DOWN | KEY_SPACE => page,
            KEY_HOME => f32::MIN,
            KEY_END => f32::MAX,
            _ => return false,
        };
        self.scroll(steps);
        true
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
        if self.is_typing() || self.keyed != Some(code) {
            return false;
        }
        self.keyed = None;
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
        matches!(self.engine.handle_input(&release), InputOutcome::Consumed)
    }

    /// The reload the keys ask for. `⇧⌘R` is the one that does not trust the cache.
    fn reload(&mut self, ignoring_cache: bool) {
        if !ignoring_cache {
            self.engine.reload();
        } else {
            let mut request = LoadRequest::new(self.url(), self.viewport.0, self.viewport.1);
            request.scale = self.scale;
            request.no_cache = true;
            if self.engine.load(&request).is_err() {
                self.engine.reload();
            }
        }
        self.dirty = true;
    }

    /// The scroll a key asks for, clamped to where the page actually ends.
    fn scroll(&mut self, dy: f32) {
        let here = self.engine.page_info();
        let to = (here.scroll_y + dy).clamp(0.0, here.scroll_max.max(0.0));
        if (to - here.scroll_y).abs() > 0.01 {
            self.engine.scroll_to(0.0, to);
            self.dirty = true;
        }
    }

    /// Whether a pointer is over the back button, in the button's own coordinates.
    fn over_back(&self, event: &NSEvent) -> bool {
        let point = self
            .back
            .convertPoint_fromView(event.locationInWindow(), None);
        inside(point, self.back.bounds())
    }

    /// Which scrollbar a pointer is over, if it is over one.
    fn on_bar(&self, event: &NSEvent) -> Option<Grab> {
        for (which, rail) in [
            (Grab::Vertical, &self.rail),
            (Grab::Horizontal, &self.rail_x),
        ] {
            let point = rail.convertPoint_fromView(event.locationInWindow(), None);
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
        let point = rail.convertPoint_fromView(event.locationInWindow(), None);
        let size = rail.bounds().size;
        match which {
            Grab::Vertical => (size.height - point.y) as f32,
            Grab::Horizontal => point.x as f32,
        }
    }

    /// What the page has to say about one axis: how far it has gone, how much further there is,
    /// and how much of it the viewport shows.
    fn travel(&self, which: Grab) -> (f32, f32, f32) {
        let info = self.engine.page_info();
        match which {
            Grab::Vertical => (info.scroll_y, info.scroll_max, self.viewport.1),
            Grab::Horizontal => (info.scroll_x, info.scroll_max_x, self.viewport.0),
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
        let info = self.engine.page_info();
        let (x, y) = match which {
            Grab::Vertical => (info.scroll_x, to),
            Grab::Horizontal => (to, info.scroll_y),
        };
        self.engine.scroll_to(x, y);
        self.dirty = true;
    }

    /// Back one step, which is what the button and `⌘[` are both asking for.
    fn go_back(&mut self) {
        self.dirty = self.engine.back();
    }

    /// Zoom the page to a rung of the ladder.
    ///
    /// The engine is told at once rather than at the next pass round the loop, because the frame
    /// owed is this one: a zoom that waited a tick would show the old size for a frame.
    fn set_zoom(&mut self, zoom: f32) {
        let zoom = zoom.clamp(ZOOMS[0], ZOOMS[ZOOMS.len() - 1]);
        if (zoom - self.zoom).abs() < 0.0001 {
            return;
        }
        self.zoom = zoom;
        self.sync_viewport();
        self.dirty = true;
        self.sync_chrome();
    }

    /// True while keys belong to the address bar's field editor rather than to the page.
    fn is_typing(&self) -> bool {
        self.window
            .firstResponder()
            .is_some_and(|r| r.isKindOfClass(objc2_app_kit::NSText::class()))
    }

    /// The address of the document on screen, or the one last asked for.
    fn url(&self) -> String {
        let url = self.engine.page_info().url;
        if url.is_empty() {
            "about:blank".to_string()
        } else {
            url
        }
    }

    /// Tell the engine how big the page view is now, when that has changed since last time.
    ///
    /// A window being dragged, or dragged onto another display, is the only thing that changes a
    /// page's viewport in a browser with no devtools, and it is worth noticing: the layout the page
    /// gets is the layout of the window it ends up in.
    fn sync_viewport(&mut self) {
        let bounds = self.page.bounds();
        if bounds.size.width < 1.0 || bounds.size.height < 1.0 {
            return;
        }
        let display = self.window.backingScaleFactor() as f32;
        let (width, height, scale) = laid_out(
            (bounds.size.width, bounds.size.height),
            display,
            self.forced,
            self.zoom,
        );
        if (width - self.viewport.0).abs() > 0.5
            || (height - self.viewport.1).abs() > 0.5
            || (scale - self.scale).abs() > 0.01
        {
            self.viewport = (width, height);
            self.scale = scale;
            self.engine.resize(width, height, scale);
            self.dirty = true;
        }
    }

    /// Paint the frame into the page view's layer, and the page's own words into the title.
    ///
    /// `settled` says this is the frame `--shot` asked for, and only it may write the file.
    fn paint(&mut self, settled: bool) {
        self.dirty = false;
        let (width, height) = self.viewport;
        let scale = self.scale.max(1.0);
        // The frame is asked for in CSS pixels, which is the unit `render_scaled` measures it in:
        // the scale says how finely to draw before averaging down, and is not a magnification.
        // Multiplying the two here asked for a frame `scale` times too wide in both directions,
        // and a page laid out for `width` CSS pixels landed in its top left corner at one device
        // pixel to the CSS pixel — which is also why nothing could ever be zoomed.
        let buffer = PixelVec::blank(
            width.max(1.0).round() as u32,
            height.max(1.0).round() as u32,
            scale,
        );
        let frame = match self.engine.snapshot(FrameTarget::Cpu(buffer)) {
            Ok(frame) => frame,
            Err(error) => {
                eprintln!("frits: cannot paint: {error}");
                return;
            }
        };
        let Some(pixels) = frame.pixels else { return };
        if settled {
            if let Some(path) = self.shot.take() {
                match write_png(&pixels, &path) {
                    Ok(()) => println!("frits: wrote {}", path.display()),
                    Err(error) => eprintln!("frits: {error}"),
                }
            }
        }
        let size = CGSize::new(width as CGFloat, height as CGFloat);
        match picture(&pixels, size) {
            Some(image) => self.page.setImage(Some(&image)),
            None => eprintln!("frits: a frame came back that will not become a picture"),
        }
        self.sync_chrome();
    }

    /// The window's words: what the page is called, where it is, and what the pointer is over.
    fn sync_chrome(&mut self) {
        let info = self.engine.page_info();
        let shown = match &self.hover {
            Some(link) => link.clone(),
            None => info.url.clone(),
        };

        self.window
            .setTitle(&NSString::from_str(if info.title.is_empty() {
                "(no title)"
            } else {
                &info.title
            }));
        self.window.setSubtitle(&NSString::from_str(
            &match (self.zoom - 1.0).abs() < 0.005 {
                // The zoom is only worth saying when it is not the page's own idea of its size, and
                // then only beside the address rather than in place of it.
                true => shown,
                false => format!("{shown} — {:.0}%", self.zoom * 100.0),
            },
        ));
        // A button with nothing behind it to go back to is greyed rather than taken away: the
        // strip keeps its shape, and the reader can see that history is where it would be.
        self.back.setEnabled(info.can_back);
        // The bar belongs to whoever is reading, so it is only rewritten when nobody is typing
        // in it — a page that redirects must not overwrite an address being typed.
        if !self.is_typing() {
            self.bar.setStringValue(&NSString::from_str(&info.url));
        }
        self.sync_bars(&info);
    }

    /// Put the thumbs where the page says they are, and take away a bar with nowhere to go.
    ///
    /// A page that fits in its window cannot be scrolled, and a strip with nothing in it is a lie
    /// about somewhere to go, so a bar is hidden rather than greyed. Hiding the strip takes its
    /// thumb with it, being the thumb's parent, which is why only the strip is asked.
    ///
    /// The thumb is laid out from the same numbers [`Tab::thumb`] answers a press with, turned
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

/// What the engine is told for a page view of this size: the viewport in CSS pixels and the scale
/// the frame is drawn at, once the zoom is folded in.
///
/// The viewport is what does the zooming. The page is laid out for a window `zoom` times smaller,
/// and the frame that comes back is that viewport for the page view to stretch across the window,
/// so 200% shows half as much of a page as 100% did and twice as large.
///
/// The scale rides along so the raster is drawn at the resolution the stretched frame will end up
/// at — the window's own device pixels — and is then averaged down to the viewport. It is an
/// antialiasing choice and not a magnification: the raster measures the frame it is handed in CSS
/// pixels whatever the scale, which is why multiplying the two together here cannot zoom anything.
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
/// The engine's buffer is premultiplied RGBA laid on a canvas that may be transparent, so it goes
/// onto white (`PixelVec::onto_white`) and its alpha byte is then dropped rather than applied twice.
fn picture(frame: &PixelVec, size: CGSize) -> Option<Retained<NSImage>> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&frame.onto_white())))?;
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

/// One frame as a PNG, which is how a window gets reviewed by someone not looking at it.
fn write_png(frame: &PixelVec, path: &Path) -> Result<(), String> {
    image::save_buffer(
        path,
        &frame.onto_white(),
        frame.width,
        frame.height,
        image::ColorType::Rgba8,
    )
    .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
