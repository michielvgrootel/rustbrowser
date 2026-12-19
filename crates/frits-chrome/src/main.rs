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
//! ```
//!
//! The bar takes an address and Return goes to it; `⌘L` edits it, `⌘R` reloads, `⌘[` and `⌘]` walk
//! history, `⌘.` stops, the arrows, space and Page keys scroll, `⌘Q` quits. The wheel, a click on a
//! link and a pointer that lights one up go to the engine as [`InputEvent`]s, and what it does with
//! them is its own [`InputOutcome`].
//!
//! Raster is on the CPU because that is what this build has: `capabilities()` answers
//! `gpu_raster: false`, so a frame becomes a `CGImage` in an `NSImage` and AppKit puts it in the
//! page view, rather than being drawn into a Metal layer. It is asked for at the window's own
//! device scale, which is what keeps text crisp on a Retina display.
//!
//! [`Engine::load`]: frits_core::engine::EngineBackend::load
//! [`Engine::pump`]: frits_core::engine::EngineBackend::pump

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;

use frits_core::engine::{
    EngineBackend, FrameTarget, InputEvent, InputOutcome, LoadRequest, Modifiers, NavEvent,
    PixelVec,
};
use frits_engine::Engine;

use objc2::rc::Retained;
use objc2::{AnyThread, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSBackingStoreType,
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSFont, NSImage, NSImageScaling,
    NSImageView, NSTextField, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSObjectProtocol, NSString};

/// The strip the address bar sits in, in points. The page gets the rest of the window.
const BAR: CGFloat = 40.0;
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
    /// Device pixels per CSS pixel to paint at. 0 follows the window's display.
    #[arg(long, default_value_t = 0.0, value_name = "X")]
    scale: f32,
    /// Paint one frame once the page comes to rest, write it here, and close.
    #[arg(long, value_name = "FILE")]
    shot: Option<PathBuf>,
    /// Close after this long however far the page has come. 0 runs until the window closes.
    #[arg(long, default_value_t = 0, value_name = "MS")]
    run_ms: u64,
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
    /// A frame is owed: something arrived, moved, or changed size.
    dirty: bool,
    /// Where `--shot` asks for the one frame, until it has been written.
    shot: Option<PathBuf>,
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
        // AppKit's bottom-up coordinates is a flexible bottom margin, not a fixed one.
        let bar: Retained<NSTextField> = {
            let field = NSTextField::initWithFrame(
                NSTextField::alloc(mtm),
                CGRect::new(
                    CGPoint::new(8.0, height + 7.0),
                    CGSize::new(width - 16.0, 26.0),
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

        root.addSubview(&page);
        root.addSubview(&bar);

        let mut tab = Tab {
            app,
            window,
            page,
            bar,
            engine: Engine::new(),
            hover: None,
            keyed: None,
            viewport: (cli.width.max(1.0), cli.height.max(1.0)),
            scale: cli.scale.max(1.0).max(2.0),
            forced: (cli.scale > 0.0).then_some(cli.scale),
            dirty: true,
            shot: cli.shot.clone(),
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
            self.pump();
            // The window may have been dragged to a new size, or dragged to a display with a
            // different scale. Either is a new viewport as far as the page is concerned.
            self.sync_viewport();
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
            if self.press(event) {
                return;
            }
        } else if kind == NSEventType::LeftMouseUp
            || kind == NSEventType::RightMouseUp
            || kind == NSEventType::OtherMouseUp
        {
            if self.release(event) {
                return;
            }
        } else if kind == NSEventType::MouseMoved || kind == NSEventType::LeftMouseDragged {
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
        Some((point.x as f32, (bounds.size.height - point.y) as f32))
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
                    self.dirty = self.engine.back();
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
        let scale = self.forced.unwrap_or(display).max(1.0);
        let (width, height) = (bounds.size.width as f32, bounds.size.height as f32);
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
        // Asked for at device scale, because `snapshot` rasterises at the size of the buffer it is
        // handed: a CSS-sized frame on a 2x display is a picture of the page, not the page.
        let buffer = PixelVec::blank(
            (width * scale).max(1.0).round() as u32,
            (height * scale).max(1.0).round() as u32,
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
        self.window.setSubtitle(&NSString::from_str(&shown));
        // The bar belongs to whoever is reading, so it is only rewritten when nobody is typing
        // in it — a page that redirects must not overwrite an address being typed.
        if !self.is_typing() {
            self.bar.setStringValue(&NSString::from_str(&info.url));
        }
    }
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

/// A frame as something a layer can hold.
///
/// The engine's buffer is premultiplied RGBA laid on a canvas that may be transparent, so it goes
/// onto white first (`flatten`) and its alpha byte is then dropped rather than applied twice.
fn picture(frame: &PixelVec, size: CGSize) -> Option<Retained<NSImage>> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&flatten(frame))))?;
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

/// The engine's frame laid onto white, exactly as `frits-cli render` does it.
fn flatten(frame: &PixelVec) -> Vec<u8> {
    let mut out = Vec::with_capacity(frame.rgba.len());
    for pixel in frame.rgba.chunks_exact(4) {
        let cover = pixel[3] as u32;
        let bare = 255 - cover;
        for channel in &pixel[..3] {
            out.push((u32::from(*channel) + bare).min(255) as u8);
        }
        out.push(255);
    }
    out
}

/// One frame as a PNG, which is how a window gets reviewed by someone not looking at it.
fn write_png(frame: &PixelVec, path: &Path) -> Result<(), String> {
    image::save_buffer(
        path,
        &flatten(frame),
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
}
