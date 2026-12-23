//! `frits-cli` — a browser with the window taken off.
//!
//! The window is the part of a browser that cannot be automated, so everything worth checking
//! about one is worth checking without it. This binary opens an address in the same
//! [`Engine`] a tab uses, drives it to rest, and prints what the engine knows: the events it
//! emitted, the numbers it counted, the text of the document, the links it resolved and the
//! pixels it painted. Nothing here reimplements a stage of the pipeline — every answer comes
//! back through [`frits_core::engine::EngineBackend`], the one contract a shell is allowed to see,
//! which is what makes this a front-end rather than a second engine.
//!
//! Three things it is good for, in order of how often they get used:
//!
//! * **Looking at a page from the outside.** `text` and `links` read the document the parser
//!   built and the addresses the engine resolved, so a wrong answer here is a wrong answer in
//!   the browser.
//! * **A picture of it.** `render` asks for a CPU frame and writes the PNG, which is how a
//!   layout or paint change gets reviewed on a machine with nobody looking at a window.
//! * **A target for tests.** The integration tests in `tests/cli.rs` run this binary the way a
//!   person does, against fixtures on disk, so the contract between the shell and the engine is
//!   covered by something that cannot cheat by reaching inside a crate.
//!
//! ```text
//!   frits-cli load   https://example.com          events, timings, counters
//!   frits-cli text   https://example.com          the document as text
//!   frits-cli links  https://example.com          every link and where it goes
//!   frits-cli render https://example.com -o p.png --scroll 400
//!   frits-cli caps                                 what this build claims it can do
//! ```
//!
//! A page is asked for with an identity as well as a viewport, and the CLI lets a person choose that
//! identity where a window would have built it up over weeks: `--user-agent` is the string put on the
//! wire, `--cookie` plants one cookie in the tab's jar before anything is fetched, and `--cookie-jar`
//! reads a file of them before the load and writes the persistent ones back afterwards.
//!
//! A consent gate is a page that is not the page, and the gates frits knows by host are stepped past on
//! the way in: the callback the site would have been handed once a reader agreed is read out of the
//! document and asked for, which is the request the panel's own button makes, so the print is the page
//! behind the gate rather than the gate. `--stop-at-gates` leaves one standing, and is the one way to
//! see what a site asks rather than what it shows.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use frits_core::dom::{Document, NodeId};
use frits_core::engine::{
    EngineBackend, EngineStats, FrameTarget, LoadRequest, NavEvent, PixelVec,
};
use frits_engine::Engine;
use frits_net::Url;

/// The browser, run once and printed.
#[derive(Parser, Debug)]
#[command(
    name = "frits-cli",
    version,
    about = "Load a page in the native engine and print what it found",
    long_about = "Drives one tab of `frits-engine` to rest and reports what it saw: the events, \
                  the counters, the text, the links, the pixels. The viewport and scroll options \
                  are the ones a window would have set."
)]
struct Cli {
    /// Viewport width in CSS pixels.
    #[arg(long, default_value_t = 1280.0, global = true, value_name = "PX")]
    width: f32,
    /// Viewport height in CSS pixels.
    #[arg(long, default_value_t = 800.0, global = true, value_name = "PX")]
    height: f32,
    /// Device pixels per CSS pixel. Above 1 buys antialiasing, not a bigger picture: the frame
    /// `render` writes is --width x --height whatever this is.
    #[arg(long, default_value_t = 2.0, global = true, value_name = "X")]
    scale: f32,
    /// Scroll this many CSS pixels down before the work is done, the way a wheel would.
    #[arg(long, default_value_t = 0.0, global = true, value_name = "PX")]
    scroll: f32,
    /// How many pumps to allow before giving up on a page that will not come to rest.
    ///
    /// Each pump allows two milliseconds for replies. A one-shot timer beyond that wait is left
    /// to the shell; navigation and pipeline work still count, as do repeating timers.
    #[arg(long, default_value_t = 3000, global = true, value_name = "N")]
    pumps: u32,
    /// Ask for the page with this `User-Agent` instead of the one this build reports.
    ///
    /// A site that answers Frits honestly and a site that answers it nothing are two different facts, and
    /// this is how they get told apart: what comes back under somebody else's name is the page the site
    /// is choosing not to show.
    #[arg(long, global = true, value_name = "STRING")]
    user_agent: Option<String>,
    /// Plant one cookie in the tab's jar before the page is asked for, written as the `Set-Cookie`
    /// header a server would have sent it — `name=value; domain=.example.com; path=/; max-age=31536000`
    /// — and repeatable.
    ///
    /// The address on the command line is the site the cookie is checked against, so a cookie written
    /// for another site is refused here for the reason a browser would refuse it. A cookie with no
    /// `domain=` belongs to the host of that address alone.
    #[arg(long = "cookie", global = true, value_name = "SET-COOKIE")]
    cookies: Vec<String>,
    /// A file of `Set-Cookie` lines — the shape `caps`' own jar writes — to start the tab from, and to
    /// write the tab's persistent cookies back to when it has come to rest.
    ///
    /// Session cookies are not survived, which is the jar's rule and not this flag's: a browser that
    /// forgot them on quit forgets them here too.
    #[arg(long, global = true, value_name = "FILE")]
    cookie_jar: Option<PathBuf>,
    /// Leave the consent gates standing, and report the gate instead of the page behind it.
    ///
    /// A gate is a page that is not the page: it holds the callback the site would have been handed
    /// once a reader agreed, and that callback is what gets asked for. `--stop-at-gates` is the one
    /// way to see the gate itself, which is worth having when the question is what a site asks
    /// rather than what it shows.
    #[arg(long, global = true)]
    stop_at_gates: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Load the page and report: the events it produced, the time each stage took, the counters.
    Load { url: String },
    /// Print the document as text — what a reader would call the page.
    Text { url: String },
    /// Every link, with the address the engine would navigate to.
    Links { url: String },
    /// Paint one frame and write it out as PNG.
    Render {
        url: String,
        /// Where to write it. Defaults to the last part of the address in the current directory.
        #[arg(short, long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// What this build of the engine says it can do.
    Caps,
}

/// The viewport, the scale, the patience and the standing a page is asked for with: the things every
/// subcommand has to hand an engine before it can ask anything of it. The first three are what a window
/// would have set; the last three are what a profile would have accumulated, and what to do about the
/// pages that stand between.
struct View {
    width: f32,
    height: f32,
    scale: f32,
    scroll: f32,
    pumps: u32,
    user_agent: Option<String>,
    cookies: Vec<String>,
    jar: Option<PathBuf>,
    stop_at_gates: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let view = View {
        width: cli.width,
        height: cli.height,
        scale: cli.scale,
        scroll: cli.scroll,
        pumps: cli.pumps,
        user_agent: cli.user_agent,
        cookies: cli.cookies,
        jar: cli.cookie_jar,
        stop_at_gates: cli.stop_at_gates,
    };
    match run(&cli.command, &view) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("frits-cli: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &Command, view: &View) -> Result<(), String> {
    match command {
        Command::Caps => caps(),
        Command::Load { url } => {
            let page = open_past_gates(url, view)?;
            page.report();
            // Kept before the verdict is handed back: a page that ended at a gate still learned whatever
            // it managed to set on the way there, and that is the next run's starting point.
            keep_cookies(&page.engine, view)?;
            page.refuse()
        }
        Command::Text { url } => {
            let page = open_past_gates(url, view)?;
            keep_cookies(&page.engine, view)?;
            page.refuse()?;
            write_stdout(&text(&page))
        }
        Command::Links { url } => {
            let page = open_past_gates(url, view)?;
            keep_cookies(&page.engine, view)?;
            page.refuse()?;
            write_stdout(&links(&page))
        }
        Command::Render { url, out } => {
            let mut page = open_past_gates(url, view)?;
            keep_cookies(&page.engine, view)?;
            page.refuse()?;
            render(&mut page, out.as_deref(), view)
        }
    }
}

fn write_stdout(body: &str) -> Result<(), String> {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    match out.write_all(body.as_bytes()).and_then(|()| out.flush()) {
        // A reader that stopped listening — `frits-cli text … | head` — ended the conversation
        // rather than failing it, so there is nothing to report.
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(format!("cannot write: {e}")),
        Ok(()) => Ok(()),
    }
}

/// One tab, driven to rest.
///
/// The engine is not allowed to block, so opening a page is a loop rather than a call: hand it
/// the request, pump until it says it has nothing left to do, and read the answers afterwards.
/// What it said on the way is kept, because half of what a page did — a title, a redirect, a
/// subresource that failed — only exists as an event.
struct Tab {
    engine: Engine,
    events: Vec<NavEvent>,
    url: String,
    title: String,
    loading: bool,
    /// The load did not come back. The address printed is then the one that was asked for, not
    /// the one the engine is holding — see [`Tab::measure`].
    failed_before: bool,
    scroll: (f32, f32),
    stats: EngineStats,
}

impl Tab {
    /// Ask for `url` and wait for the tab to come to rest, then take its measurements.
    fn open(url: &str, view: &View) -> Result<Tab, String> {
        let mut engine = Engine::new();
        let mut request = LoadRequest::new(url, view.width, view.height);
        request.scale = view.scale;
        if let Some(agent) = &view.user_agent {
            request.user_agent = agent.clone();
        }
        // Whatever standing the reader asked for is in place before anything is fetched, because a
        // cookie planted afterwards is a cookie the first request never carried — and the first request
        // is exactly the one a consent gate or a metered article is judged by.
        plant_cookies(&engine, url, view)?;
        // `load` answers for the address only: a scheme that is not a page at all — `mailto:`,
        // a `javascript:` bookmarklet — is refused here, while an address that is a page and
        // merely fails is a `Failed` event further down.
        engine.load(&request).map_err(|e| format!("{url}: {e}"))?;
        let mut tab = Tab {
            engine,
            events: Vec::new(),
            url: url.to_string(),
            title: String::new(),
            loading: false,
            failed_before: false,
            scroll: (0.0, 0.0),
            stats: EngineStats::default(),
        };
        tab.settle(view.pumps);
        // Decided before the page is measured, because the measurement reads the address off the
        // document that is on screen, and a failed load leaves whatever was on screen before.
        tab.failed_before = tab.engine.page_info().loading || tab.failure().is_some();
        if view.scroll > 0.0 {
            tab.engine.scroll_by(0.0, view.scroll);
            tab.settle(view.pumps);
        }
        tab.measure();
        Ok(tab)
    }

    /// Ask this same tab for another address, keeping the jar it has already earned.
    ///
    /// A new tab would start with a new jar, which is the one thing a gate makes wrong: the whole
    /// point of walking through it is the cookie it leaves behind. What the previous page said is
    /// dropped, so the report afterwards is about the page that was reached and not the walk here.
    fn sail(&mut self, url: &str, view: &View) -> Result<(), String> {
        let mut request = LoadRequest::new(url, view.width, view.height);
        request.scale = view.scale;
        if let Some(agent) = &view.user_agent {
            request.user_agent = agent.clone();
        }
        self.engine
            .load(&request)
            .map_err(|e| format!("{url}: {e}"))?;
        self.events.clear();
        self.title.clear();
        self.failed_before = false;
        self.settle(view.pumps);
        self.failed_before = self.engine.page_info().loading || self.failure().is_some();
        if view.scroll > 0.0 {
            self.engine.scroll_by(0.0, view.scroll);
            self.settle(view.pumps);
        }
        self.measure();
        Ok(())
    }

    /// Pump until the engine has nothing pending within this run's budget, keeping everything it said.
    ///
    /// `has_pending_work_until` is the question and `pump` the only way the answers come out, so the
    /// two have to be interleaved: asking one and then stopping drops the `Finished` of a page
    /// that came to rest in between. The sleep lets the client's thread deliver a reply — it is
    /// patience, not a deadline the page is judged against. Non-timer work still counts after the
    /// budget; a distant one-shot is left for a later shell, while repeating timers keep counting.
    fn settle(&mut self, pumps: u32) {
        let deadline = Instant::now() + Duration::from_millis(u64::from(pumps) * 2);
        for _ in 0..pumps {
            self.events.append(&mut self.engine.pump());
            if !self.engine.has_pending_work_until(deadline) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        eprintln!("frits-cli: still working after {pumps} pumps; `--pumps` raises the limit");
    }

    /// What the tab looks like now that it has stopped changing.
    fn measure(&mut self) {
        let info = self.engine.page_info();
        // The address the engine reports is the one the document it holds was fetched from. A
        // tab whose load failed holds the page it had before — `about:blank` when it never held
        // one — and prints an address the reader never typed. The one that was asked for is the
        // only honest thing left to print, so it survives the measurement.
        if !info.url.is_empty() && !self.failed_before {
            self.url = info.url;
        }
        self.title = info.title;
        self.loading = info.loading;
        self.scroll = (info.scroll_y, info.scroll_max);
        self.stats = self.engine.stats();
    }

    /// The reason this tab is not a page, if it is not one.
    ///
    /// The last word decides. A `Failed` followed by a `Finished` is a redirect that went
    /// through an address that was dead and landed somewhere that is not, and a page that
    /// arrived is a page however it started.
    fn failure(&self) -> Option<&str> {
        if self.loading {
            // A page still loading has not failed; it has run out of patience. Saying so beats
            // printing a half-built document and exiting 0.
            return Some("still loading when the engine came to rest");
        }
        for event in self.events.iter().rev() {
            match event {
                NavEvent::Failed(reason) => return Some(reason),
                NavEvent::Finished => return None,
                _ => {}
            }
        }
        // No verdict at all. The engine is allowed that — a load answered for without a
        // navigation — so it is not reported as a failure.
        None
    }

    /// Exit non-zero on a page that did not arrive, so a script or a test can trust the status.
    fn refuse(&self) -> Result<(), String> {
        match self.failure() {
            // An engine failure already names the address it failed on; saying it twice reads
            // like two different things went wrong. A reason that does not name one — a tab
            // still loading — gets the address this tab was asked to reach.
            Some(reason) if reason.starts_with(&self.url) => Err(reason.to_string()),
            Some(reason) => Err(format!("{}: {reason}", self.url)),
            None => Ok(()),
        }
    }

    /// The one-page summary `load` prints: what happened, what it cost, what was counted.
    fn report(&self) {
        let title = if self.title.is_empty() {
            "(no title)"
        } else {
            self.title.as_str()
        };
        println!("{title}");
        println!("  address  {}", self.url);
        println!("  events   {}", self.event_line());
        println!(
            "  network  {} request{}, {} bytes",
            self.stats.requests,
            if self.stats.requests == 1 { "" } else { "s" },
            self.stats.bytes
        );
        println!(
            "  page     {} nodes, {} elements, {} rules ({} matched), {} boxes, {} lines, {} glyphs",
            self.stats.dom_nodes,
            self.stats.elements,
            self.stats.css_rules,
            self.stats.matched_rules,
            self.stats.layout_boxes,
            self.stats.line_boxes,
            self.stats.glyphs,
        );
        println!("  scrolled {:.0} of {:.0} px", self.scroll.0, self.scroll.1);
        for (stage, timing) in self.stats.timings() {
            println!("  {stage:>8}  {timing}");
        }
    }

    /// The event trail, compressed: repeated progress ticks become one dot, and the stage
    /// events the engine emits for a window's timeline are already on the timing lines.
    fn event_line(&self) -> String {
        let mut parts: Vec<&'static str> = Vec::new();
        let mut progressed = false;
        for event in &self.events {
            let word = match event {
                NavEvent::Started => "started",
                NavEvent::Progress(_) => {
                    if progressed {
                        continue;
                    }
                    progressed = true;
                    "…"
                }
                NavEvent::Finished => "finished",
                NavEvent::Failed(_) => "failed",
                NavEvent::Title(_) => "title",
                NavEvent::UrlChanged(_) => "url",
                NavEvent::History { .. } => "history",
                NavEvent::Scroll { .. } => "scroll",
                NavEvent::LinkHover(_) => "link",
                NavEvent::Console { .. } => "console",
                NavEvent::Audio(_) => "audio",
                NavEvent::OpenTab(_) => "new tab",
                NavEvent::Stage { .. } => "",
            };
            if !word.is_empty() {
                parts.push(word);
            }
        }
        if parts.is_empty() {
            return "(nothing)".to_string();
        }
        parts.join(" -> ")
    }
}

// ---------------------------------------------------------------------------
// The standing a page is asked for with
// ---------------------------------------------------------------------------

/// The clock the jar reads: whole seconds since cookies began being dated, which is what every
/// `Expires` and `Max-Age` in a `Set-Cookie` is a number against.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Put the cookies `--cookie` and `--cookie-jar` named into the tab's jar, before anything is fetched.
///
/// They are checked against the address that was typed, which is what makes this a profile rather than a
/// spoof: a cookie whose `domain=` is not the site being visited is refused here for the same reason the
/// jar refuses one that arrived over the wire, and one that names no domain belongs to that host alone.
/// A jar file that cannot be read stops the command, because being quietly anonymous when somebody asked
/// not to be is the one failure worth being loud about. What the jar did refuse is said, since a profile
/// that does not apply to this site and a profile that was never read look the same from here.
fn plant_cookies(engine: &Engine, url: &str, view: &View) -> Result<(), String> {
    if view.cookies.is_empty() && view.jar.is_none() {
        return Ok(());
    }
    // The address the engine is about to be asked for, parsed the same way it will be: a cookie needs a
    // site to belong to, and an address that is not one is the load's to complain about, not this one's.
    let site = Url::parse(url.trim()).map_err(|e| format!("{url}: {e}"))?;
    let mut lines: Vec<String> = Vec::new();
    if let Some(path) = &view.jar {
        match std::fs::read_to_string(path) {
            Ok(read) => {
                lines.extend(
                    read.lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(str::to_string),
                );
            }
            // A jar that has never been written is the first run of a command rather than a failure of
            // this one: there is nothing to start from, and the file is written back at the end. A file
            // that is there and cannot be read is the other thing — a profile the reader asked for and
            // did not get, which is not something to load a page as if nothing had happened.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        }
    }
    lines.extend(view.cookies.iter().cloned());
    if lines.is_empty() {
        return Ok(());
    }
    let asked = lines.len();
    let mut jar = engine.client().jar();
    let kept = jar.load(&site, &lines, now_secs());
    if kept < asked {
        eprintln!(
            "frits-cli: the jar took {kept} of the {asked} cookie{} planted for {}; the rest belong to \
             another site, have expired, or were not written as a `Set-Cookie` line",
            if asked == 1 { "" } else { "s" },
            site.serialize()
        );
    }
    Ok(())
}

/// Write the tab's persistent cookies back to the jar it was started from, so that the next run of the
/// same command does not start out a stranger.
///
/// Only the cookies with an expiry in them come back, which is the jar's own rule for what a profile
/// holds: a decision a reader made is worth carrying to the next visit, a token for one visit usually
/// is not. Written as `Set-Cookie` lines — the shape the jar reads back with `Jar::load` — so the
/// file stays something a person can open, edit, and argue with.
fn keep_cookies(engine: &Engine, view: &View) -> Result<(), String> {
    let Some(path) = &view.jar else { return Ok(()) };
    let saved = engine.client().jar().export(now_secs());
    let body = if saved.is_empty() {
        String::new()
    } else {
        format!("{}\n", saved.join("\n"))
    };
    std::fs::write(path, body).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    eprintln!(
        "frits-cli: {} cookie{} kept in {}",
        saved.len(),
        if saved.len() == 1 { "" } else { "s" },
        path.display()
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The pages that stand between
// ---------------------------------------------------------------------------

/// Open `url`, and step past the gate if that is what it turned out to be.
///
/// Every subcommand wants the page it was asked for rather than the interstitial in front of it, so
/// this is where all of them start. What was stepped past is said on the way, because a reader
/// comparing two runs of a command needs to know that the second one went somewhere else first.
fn open_past_gates(url: &str, view: &View) -> Result<Tab, String> {
    let mut page = Tab::open(url, view)?;
    if let Some(passed) = pass_gates(&mut page, view)? {
        eprintln!("frits-cli: {passed}");
    }
    Ok(page)
}

/// Step past the gate `tab` is standing on, and name the one that was.
///
/// A consent gate is a page that is not the page: the thing worth reading is behind it, and the gate
/// holds the address the site hands back to once a reader has agreed. The panel that would normally be
/// clicked is drawn by a script this engine does not run, so the callback is read out of the document
/// and asked for directly — which is the same request the panel's own button makes, and the reason the
/// site's cookie arrives without anybody pretending to have clicked anything.
///
/// Which gates there are, and where each leads, is [`frits_gates`]' — the same reading the window in
/// `frits-browser` makes, so the two cannot drift into stepping past different things.
///
/// Only the gates it names are stepped past, and only once: a callback that leads to another gate is
/// reported as the gate it is rather than chased.
fn pass_gates(tab: &mut Tab, view: &View) -> Result<Option<String>, String> {
    if view.stop_at_gates {
        return Ok(None);
    }
    let Some(gate) = frits_gates::gate_of(&tab.url) else {
        return Ok(None);
    };
    // The gate is read off the document and the borrow of the tab ended before it is asked for:
    // sailing the tab needs the tab, and the address is an owned thing by then.
    let callback = {
        let page = tab.engine.page();
        frits_gates::callback_to(&page.doc, &page.url)
    };
    let Some(callback) = callback else {
        // A gate with no callback in it cannot be walked through, and the page it is standing in
        // front of is the honest answer: the gate is what there is.
        return Ok(None);
    };
    tab.sail(&callback, view)?;
    Ok(Some(format!("{gate} stepped past by asking {callback}")))
}

// ---------------------------------------------------------------------------
// Reading the document
// ---------------------------------------------------------------------------

/// Tags whose text is not the page. What they hold is instructions for the renderer or metadata
/// about it; a reader asking for the text of a page is not asking for either.
const SILENT: &[&str] = &["head", "script", "style", "title", "template", "noscript"];

/// Tags that start a line. This is by tag rather than by computed `display` on purpose: what a
/// text dump is for is seeing where the page was broken up, and that is what these are.
const BLOCK: &[&str] = &[
    "html",
    "body",
    "div",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "section",
    "article",
    "header",
    "footer",
    "nav",
    "main",
    "aside",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "td",
    "th",
    "form",
    "fieldset",
    "legend",
    "blockquote",
    "pre",
    "figure",
    "figcaption",
    "address",
    "hr",
];

/// The page as a person reads it: the text, in the order the document gives it, one block per
/// line. Formatting that carries no words is dropped, and a run of blank lines is one.
fn text(tab: &Tab) -> String {
    let doc = &tab.engine.page().doc;
    let mut raw = String::new();
    write_text(doc, doc.html_root().unwrap_or(NodeId::ROOT), &mut raw);
    tidy(&raw)
}

/// Depth-first, in document order, because that is the order the words are meant to be read.
fn write_text(doc: &Document, node: NodeId, out: &mut String) {
    let Some(data) = doc.node(node) else { return };
    let mut descended = true;
    // A block opens a line and closes one. Without the closing half a list runs into the
    // sentence after it, which is precisely the shape a text dump exists to show.
    let mut block = false;
    match data.kind {
        frits_core::dom::NodeKind::Text => {
            let words = squeeze(&data.data);
            if !words.is_empty() {
                out.push_str(&words);
                out.push(' ');
            }
        }
        frits_core::dom::NodeKind::Element => {
            let tag = tag_of(doc, node);
            if SILENT.contains(&tag) {
                return;
            }
            if tag == "br" {
                out.push('\n');
                return;
            }
            block = BLOCK.contains(&tag);
            if block {
                out.push('\n');
                if tag == "li" {
                    out.push_str("- ");
                }
            }
        }
        // A doctype and a comment are both true, and neither one is the page.
        _ => descended = false,
    }
    if descended {
        for child in doc.children(node) {
            write_text(doc, child, out);
        }
    }
    if block {
        out.push('\n');
    }
}

/// Every link on the page with the address the engine would navigate to — the resolved one, not
/// the attribute, which is the same promise the status bubble makes.
fn links(tab: &Tab) -> String {
    let page = tab.engine.page();
    let doc = &page.doc;
    let key = doc.lookup("href");
    let mut out = String::new();
    let mut counted = 0usize;
    for id in doc.descendants(doc.html_root().unwrap_or(NodeId::ROOT)) {
        if tag_of(doc, id) != "a" {
            continue;
        }
        let Some(raw) = key.and_then(|name| doc.attr(id, name)) else {
            continue;
        };
        let target = match Url::parse_relative(raw, Some(&page.url)) {
            Ok(url) => url.serialize(),
            // An address that will not parse still gets listed: a broken href is a fact about
            // the page, and hiding it would make the list a lie by omission.
            Err(_) => raw.to_string(),
        };
        let words = squeeze(&doc.text_content(id));
        let label = if words.is_empty() {
            "(no text)"
        } else {
            words.as_str()
        };
        out.push_str(&format!("  {label}\n      {target}\n"));
        counted += 1;
    }
    eprintln!(
        "{}: {counted} link{}",
        page.url.serialize(),
        if counted == 1 { "" } else { "s" }
    );
    out
}

/// The tag name, as the source wrote it.
fn tag_of(doc: &Document, node: NodeId) -> &str {
    doc.tag_of(node).map_or("", |atom| doc.atom(atom))
}

/// Whitespace as a reader would say it: runs collapse to one space, edges disappear.
fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One block per line, no trailing spaces, no two blank lines in a row.
fn tidy(raw: &str) -> String {
    let mut out = String::new();
    let mut blank = true;
    for line in raw.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank = true;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if !blank {
                out.push('\n');
            }
        }
        out.push_str(line);
        blank = false;
    }
    out.push('\n');
    out
}

// ---------------------------------------------------------------------------
// Painting and capabilities
// ---------------------------------------------------------------------------

/// Paint the frame a window would show and write it out.
///
/// The buffer is the viewport in CSS pixels, so the PNG is the size a page was laid out for and
/// `--scale` is what it costs to antialias it. The scroll the engine is holding — `--scroll`, or
/// whatever a page did about its own fragments — is applied by the raster, which is the only
/// place a scroll offset belongs.
fn render(tab: &mut Tab, out: Option<&std::path::Path>, view: &View) -> Result<(), String> {
    let width = view.width.max(1.0).round() as u32;
    let height = view.height.max(1.0).round() as u32;
    let buffer = PixelVec::blank(width, height, view.scale);
    let frame = tab
        .engine
        .snapshot(FrameTarget::Cpu(buffer))
        .map_err(|e| format!("cannot paint: {e}"))?;
    let pixels = frame.pixels.ok_or("a CPU target answered with no pixels")?;
    let path = out
        .map(PathBuf::from)
        .unwrap_or_else(|| suggested(&tab.url));
    image::save_buffer(
        &path,
        &pixels.onto_white(),
        pixels.width,
        pixels.height,
        image::ColorType::Rgba8,
    )
    .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    println!("{}", tab.url);
    println!(
        "  {} x {} px at {}x, {:.1} ms, {:.1}% of it unlike the page's own background",
        pixels.width,
        pixels.height,
        view.scale,
        frame.micro as f64 / 1000.0,
        f64::from(pixels.non_blank_ratio()) * 100.0
    );
    println!("  -> {}", path.display());
    if tab.scroll.0 > 0.0 {
        // A scroll that did nothing would look exactly like one that worked, so the frame says
        // where it was pinned.
        println!("  scrolled {:.0} of {:.0} px", tab.scroll.0, tab.scroll.1);
    }
    Ok(())
}

/// The name to write to when none was given: the last part of the address, as a PNG beside the
/// page that asked for it. A bare host has no last part, and `page.png` answers for it.
fn suggested(url: &str) -> PathBuf {
    let tail = url.split(['?', '#']).next().unwrap_or(url);
    let last = tail.rsplit('/').next().unwrap_or("");
    let stem = last.split('.').next().unwrap_or("");
    PathBuf::from(format!(
        "{}.png",
        if stem.is_empty() { "page" } else { stem }
    ))
}

/// The capability report, printed as the engine wrote it — including the parts it cannot do,
/// which is the half a shell greys out a menu item from.
fn caps() -> Result<(), String> {
    let engine = Engine::new();
    let report = engine.capabilities();
    let (yes, total) = report.score();
    println!("{} of {} capabilities claimed", yes, total);
    for (name, can) in report.rows() {
        println!("  {}  {name}", if can { "yes" } else { "no" });
    }
    for note in report.notes {
        println!("  note: {note}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A page written to a directory of its own, and handed back canonical — on macOS the temp
    /// directory is a symlink, and a gate's callback is resolved against the address it was
    /// reached by. A name may carry directories, the way the integration tests' fixtures do.
    fn workspace(files: &[(&str, &str)]) -> PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let slot = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("frits-cli-gate-{}-{slot}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("somewhere to write the fixtures");
        for (name, body) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("a directory for the fixture");
            }
            std::fs::write(path, body).expect("a fixture written");
        }
        dir.canonicalize().expect("the directory is readable")
    }

    /// The view a gate is asked with: the viewport the integration tests use and nothing else —
    /// no standing, no jar, and the gates left standing to be walked.
    fn view() -> View {
        View {
            width: 640.0,
            height: 400.0,
            scale: 1.0,
            scroll: 0.0,
            pumps: 3000,
            user_agent: None,
            cookies: Vec::new(),
            jar: None,
            stop_at_gates: false,
        }
    }

    /// The tab standing on `name` in `dir`, driven to rest the way every subcommand drives one.
    fn opened(dir: &Path, name: &str) -> Tab {
        let view = view();
        Tab::open(&format!("file://{}", dir.join(name).display()), &view)
            .expect("the fixture loads")
    }

    /// A gate whose panel never got drawn — the usual case, since the panel is drawn by a script this
    /// engine does not run. Read here out of a tab the engine actually loaded rather than straight
    /// from the parser: the form has to survive the pipeline that got it here, encoding and all.
    #[test]
    fn a_gate_read_out_of_the_page_the_engine_actually_loaded() {
        const SCRIPTED: &str = r#"<!doctype html><title>Privacygate</title>
<body><script>var r = decodeURIComponent('%2Fprivacygate-confirm%3FredirectUri%3D%2Fnieuws%2F255744');</script>"#;
        let dir = workspace(&[("gate.html", SCRIPTED)]);
        let tab = opened(&dir, "gate.html");
        let page = tab.engine.page();
        assert_eq!(
            frits_gates::callback_to(&page.doc, &page.url).as_deref(),
            Some("/privacygate-confirm?redirectUri=/nieuws/255744"),
            "decoded out of the call the script was handed"
        );
    }

    /// The walk itself: the callback is read out of the gate, asked for on the same tab — so the
    /// cookie the gate leaves behind is the one the next page is asked with — and the page behind
    /// the gate is what the tab is standing on afterwards.
    ///
    /// The gate's own host is what [`frits_gates::gate_of`] names, and a `file://` fixture is not one,
    /// so the walk is driven here rather than through [`pass_gates`]; what the shell adds on top is
    /// the name it prints and the switch that stops it.
    #[test]
    fn asking_for_the_callback_lands_on_the_page_behind_the_gate() {
        let dir = workspace(&[(
            "gate.html",
            r#"<!doctype html><title>Privacygate</title>
<body><a href="privacygate-confirm.html?redirectUri=%2Fnieuws">Akkoord</a>"#,
        )]);
        // The page behind the gate, which is where the callback has to land.
        std::fs::write(
            dir.join("privacygate-confirm.html"),
            "<!doctype html><title>the page behind the gate</title><p>read me</p>",
        )
        .expect("the page behind the gate is written");
        let mut tab = opened(&dir, "gate.html");
        let callback = {
            let page = tab.engine.page();
            frits_gates::callback_to(&page.doc, &page.url).expect("the gate holds a callback")
        };
        tab.sail(&callback, &view())
            .expect("the callback is asked for");
        assert!(
            tab.url
                .ends_with("/privacygate-confirm.html?redirectUri=%2Fnieuws"),
            "the tab is on the page the gate handed back to: {}",
            tab.url
        );
        assert_eq!(
            tab.title, "the page behind the gate",
            "and it is the page that is reported, not the walk here"
        );
    }
}
