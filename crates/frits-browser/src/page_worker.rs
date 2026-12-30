//! The engine side of one browser tab.
//!
//! AppKit must stay on the main thread, but parsing, layout, script dispatch and
//! rasterisation do not. This module gives each tab an owning worker and exposes
//! only plain-data commands and updates to the window. No method on the window
//! side waits for the worker: queries are mirrored in `PageState`, and input and
//! frame answers arrive as messages.

use super::{normalize_scale, FritsMetalDelegate};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use frits_core::engine::{
    EngineBackend, EngineStats, FrameTarget, InputEvent, InputOutcome, LoadRequest, NavEvent,
    PageInfo,
};
use frits_engine::Engine;
use frits_net::Client;
use objc2::rc::Retained;
use objc2_quartz_core::CAMetalLayer;

/// The two retained Metal layers and their Foundation delegates owned by a page
/// worker. One is visible while the other is being rendered, so a late driver
/// completion cannot replace the last good picture. AppKit configuration stays
/// on the main thread; the worker only keeps these retains alive for wgpu's raw
/// pointers and the layers' weak delegates.
struct WorkerLayer {
    _layers: Vec<(Retained<CAMetalLayer>, Retained<FritsMetalDelegate>)>,
}

// SAFETY: wgpu-hal 30 explicitly makes its Metal surface Send + Sync and
// documents CAMetalLayer property access off the main thread as sound. This
// wrapper moves only those layers and our FritsMetalDelegates, never an AppKit
// view. Each delegate's only ivar is an AtomicBool and it never receives an
// AppKit object; retain/release and final destruction are Objective-C
// thread-safe operations. No NSWindow or NSScreen is sent to any object.
unsafe impl Send for WorkerLayer {}

const IDLE_PUMP: Duration = Duration::from_millis(16);
const BUSY_PUMP: Duration = Duration::from_millis(1);
/// AppKit may detach a worker which is stuck in script or a graphics driver,
/// but it must never wait for that worker indefinitely while closing a tab.
const SHUTDOWN_ACK_TIMEOUT: Duration = Duration::from_millis(250);
/// Keep a busy producer from making AppKit drain an unbounded backlog.
const MAX_UPDATES_PER_POLL: usize = 64;

/// The window's fallback for a key the page did not consume. The delta is
/// computed by AppKit from the viewport it knows; Home and End are resolved by
/// the engine, whose current scroll extent is authoritative.
#[derive(Clone, Copy, Debug)]
pub(crate) enum KeyScroll {
    Delta(f32),
    Home,
    End,
}

#[derive(Debug)]
enum Command {
    Load(LoadRequest),
    LoadNoCache(LoadRequest),
    Reload,
    Stop,
    Back,
    Forward,
    Resize {
        width: f32,
        height: f32,
        scale: f32,
    },
    ScrollTo {
        x: f32,
        y: f32,
    },
    Input {
        event: InputEvent,
        scroll: Option<KeyScroll>,
    },
    Render(RenderRequest),
    Shutdown,
}

#[derive(Debug)]
struct RenderRequest {
    id: u64,
    width: f32,
    height: f32,
    scale: f32,
    shot: bool,
    metal_layer: Option<usize>,
}

/// A completed frame, prepared for AppKit or PNG output on the worker.
#[derive(Debug)]
pub(crate) struct RenderedFrame {
    /// Device-pixel dimensions of `rgba`.
    pub width: u32,
    pub height: u32,
    /// Logical CSS dimensions used for AppKit's image representation and zoom.
    pub css_width: f32,
    pub css_height: f32,
    /// Opaque RGBA bytes. `onto_white` is deliberately done here, not while
    /// AppKit is dispatching its next event.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(crate) struct Gate {
    pub url: String,
    pub callback: String,
}

#[derive(Debug)]
pub(crate) enum WorkerUpdate {
    State {
        info: PageInfo,
        stats: Box<EngineStats>,
        pending: bool,
        events: Vec<NavEvent>,
        gate: Option<Gate>,
    },
    Input {
        outcome: InputOutcome,
        /// The following state update carries the scroll event. Avoid a second
        /// repaint request when that answer arrives in a later poll.
        scroll: bool,
    },
    LoadResult {
        url: String,
        error: Option<String>,
    },
    History {
        changed: bool,
    },
    Frame {
        id: u64,
        frame: RenderedFrame,
        shot: bool,
    },
    MetalFrame {
        id: u64,
    },
    FrameError {
        id: u64,
        message: String,
        shot: bool,
    },
    Disconnected,
}

/// The window's non-blocking handle to one tab's engine thread.
pub(crate) struct PageWorker {
    tx: Sender<Command>,
    rx: Receiver<WorkerUpdate>,
    worker: Option<JoinHandle<()>>,
    shutdown_rx: Receiver<()>,
    connected: bool,
}

impl PageWorker {
    pub(crate) fn new(
        client: Client,
        metal_layers: Option<Vec<(Retained<CAMetalLayer>, Retained<FritsMetalDelegate>)>>,
    ) -> Result<Self, String> {
        let (tx, commands) = channel();
        let (updates, rx) = channel();
        let (shutdown, shutdown_rx) = channel();
        let metal_layers = metal_layers.map(|layers| WorkerLayer { _layers: layers });
        let worker = thread::Builder::new()
            .name("frits-page".to_string())
            .spawn(move || serve(client, commands, updates, metal_layers, shutdown))
            .map_err(|error| format!("cannot start page worker: {error}"))?;
        Ok(Self {
            tx,
            rx,
            worker: Some(worker),
            shutdown_rx,
            connected: true,
        })
    }

    fn send(&self, command: Command) -> bool {
        self.connected && self.tx.send(command).is_ok()
    }

    pub(crate) fn load(&self, request: LoadRequest) -> bool {
        self.send(Command::Load(request))
    }

    pub(crate) fn load_no_cache(&self, request: LoadRequest) -> bool {
        self.send(Command::LoadNoCache(request))
    }

    pub(crate) fn reload(&self) -> bool {
        self.send(Command::Reload)
    }

    pub(crate) fn stop(&self) -> bool {
        self.send(Command::Stop)
    }

    pub(crate) fn back(&self) -> bool {
        self.send(Command::Back)
    }

    pub(crate) fn forward(&self) -> bool {
        self.send(Command::Forward)
    }

    pub(crate) fn resize(&self, width: f32, height: f32, scale: f32) -> bool {
        self.send(Command::Resize {
            width,
            height,
            scale,
        })
    }

    pub(crate) fn scroll_to(&self, x: f32, y: f32) -> bool {
        self.send(Command::ScrollTo { x, y })
    }

    pub(crate) fn input(&self, event: InputEvent, scroll: Option<KeyScroll>) -> bool {
        self.send(Command::Input { event, scroll })
    }

    pub(crate) fn request_render(
        &self,
        id: u64,
        width: f32,
        height: f32,
        scale: f32,
        shot: bool,
        metal_layer: Option<usize>,
    ) -> bool {
        self.send(Command::Render(RenderRequest {
            id,
            width,
            height,
            scale,
            shot,
            metal_layer,
        }))
    }

    /// Drain answers without ever waiting for the engine thread.
    pub(crate) fn poll(&mut self) -> Vec<WorkerUpdate> {
        let mut out = Vec::new();
        if !self.connected {
            return out;
        }
        loop {
            match self.rx.try_recv() {
                Ok(update) => {
                    out.push(update);
                    if out.len() >= MAX_UPDATES_PER_POLL {
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.connected = false;
                    out.push(WorkerUpdate::Disconnected);
                    break;
                }
            }
        }
        out
    }
}

impl Drop for PageWorker {
    fn drop(&mut self) {
        if self.connected {
            let _ = self.tx.send(Command::Shutdown);
        }
        // Acknowledge only after the worker has dropped its engine and retained
        // Metal objects. A driver or script can still be stuck, so waiting for
        // the thread itself would be just as unbounded as waiting for the ack.
        if self
            .shutdown_rx
            .recv_timeout(SHUTDOWN_ACK_TIMEOUT)
            .is_err_and(|error| error == RecvTimeoutError::Timeout)
        {
            eprintln!("frits: page worker shutdown timed out; detaching it");
        }
        if let Some(worker) = self.worker.take() {
            // Dropping a JoinHandle detaches rather than blocks. Normally the
            // acknowledgement means cleanup is done and this thread is about
            // to exit; a timed-out worker is deliberately left to finish on its own.
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

/// Own the engine for its entire life on this thread. Network fetch threads and
/// the JavaScript realm already have their own threads; this one adds the
/// pipeline and raster work that used to run in AppKit's event loop.
fn serve(
    client: Client,
    commands: Receiver<Command>,
    updates: Sender<WorkerUpdate>,
    // Keep the layer alive until every render using its raw pointer has finished.
    mut metal_layers: Option<WorkerLayer>,
    shutdown: Sender<()>,
) {
    let mut engine = Engine::with_client(client);
    if let Some(layers) = metal_layers.take() {
        // The GPU worker takes this ownership when it initializes. Until then
        // the engine owns it; after a stuck initialization the worker retains
        // it even though the page worker has already exited.
        engine.set_gpu_keepalive(layers);
    }
    // Early returns exit only this closure. They must not skip destruction of
    // the engine and the layer, which owns the raw pointer used by wgpu.
    (|| {
        let mut last_pending = engine.has_pending_work();
        let initial = WorkerUpdate::State {
            info: engine.page_info(),
            stats: Box::new(engine.stats()),
            pending: last_pending,
            events: Vec::new(),
            gate: None,
        };
        if updates.send(initial).is_err() {
            return;
        }

        let mut renders = Vec::new();
        loop {
            let timeout = if engine.has_pending_work() {
                BUSY_PUMP
            } else {
                IDLE_PUMP
            };
            let mut commanded = false;
            match commands.recv_timeout(timeout) {
                Ok(command) => {
                    commanded = true;
                    if !process_command(
                        &mut engine,
                        command,
                        &updates,
                        &mut renders,
                        &mut last_pending,
                    ) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }

            // A burst of wheel or key events is one engine turn, not a reason to
            // let rendering starve the commands behind it.
            loop {
                match commands.try_recv() {
                    Ok(command) => {
                        commanded = true;
                        if !process_command(
                            &mut engine,
                            command,
                            &updates,
                            &mut renders,
                            &mut last_pending,
                        ) {
                            return;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }

            if !pump_and_send(&mut engine, &updates, &mut last_pending, commanded) {
                return;
            }

            for request in renders.drain(..) {
                if !render(&mut engine, request, &updates) {
                    return;
                }
            }
        }
    })();
    // The engine drops its GPU worker before the transferred keepalive field.
    // `metal_layers` is normally None now; retaining this drop makes the order
    // explicit if a future path leaves an owner here.
    drop(engine);
    drop(metal_layers);
    let _ = shutdown.send(());
}

/// Pump the engine and publish the resulting mirror. `force` covers commands
/// whose effects (for example, a scroll offset) do not produce a `NavEvent`.
fn pump_and_send(
    engine: &mut Engine,
    updates: &Sender<WorkerUpdate>,
    last_pending: &mut bool,
    force: bool,
) -> bool {
    let events = engine.pump();
    let pending = engine.has_pending_work();
    let gate = gate_for(engine, &events);
    if force || !events.is_empty() || pending != *last_pending {
        let state = WorkerUpdate::State {
            info: engine.page_info(),
            stats: Box::new(engine.stats()),
            pending,
            events,
            gate,
        };
        if updates.send(state).is_err() {
            return false;
        }
    }
    *last_pending = pending;
    true
}

/// Keep renders in command order. A render queued before a resize, input, or
/// navigation must not run after that later command: the later command would
/// otherwise change the engine's state before the older snapshot is taken.
/// Pump first so the older render sees all work requested before it.
fn process_command(
    engine: &mut Engine,
    command: Command,
    updates: &Sender<WorkerUpdate>,
    renders: &mut Vec<RenderRequest>,
    last_pending: &mut bool,
) -> bool {
    if !matches!(&command, Command::Render(_) | Command::Shutdown) && !renders.is_empty() {
        if !pump_and_send(engine, updates, last_pending, true) {
            return false;
        }
        for request in renders.drain(..) {
            if !render(engine, request, updates) {
                return false;
            }
        }
    }
    apply_command(engine, command, updates, renders)
}

/// Apply one command without waiting for any external resource. The caller
/// pumps after a batch, or before flushing an older render, so events from
/// several commands retain their engine-defined order.
fn apply_command(
    engine: &mut Engine,
    command: Command,
    updates: &Sender<WorkerUpdate>,
    renders: &mut Vec<RenderRequest>,
) -> bool {
    match command {
        Command::Load(request) => {
            let url = request.url.clone();
            let error = engine.load(&request).err().map(|error| error.to_string());
            let _ = updates.send(WorkerUpdate::LoadResult { url, error });
        }
        Command::LoadNoCache(request) => {
            // The old shell fell back to an ordinary reload when a no-cache
            // request was refused; retain that behavior on the worker.
            if engine.load(&request).is_err() {
                engine.reload();
            }
        }
        Command::Reload => engine.reload(),
        Command::Stop => engine.stop(),
        Command::Back => {
            let changed = engine.back();
            let _ = updates.send(WorkerUpdate::History { changed });
        }
        Command::Forward => {
            let changed = engine.forward();
            let _ = updates.send(WorkerUpdate::History { changed });
        }
        Command::Resize {
            width,
            height,
            scale,
        } => engine.resize(width, height, scale),
        Command::ScrollTo { x, y } => engine.scroll_to(x, y),
        Command::Input { event, scroll } => {
            let outcome = engine.handle_input(&event);
            // An ignored key is the window's action, not a new absolute
            // scroll position. Apply it here, after this exact input, so a
            // key repeat cannot reuse a mirrored offset from an earlier
            // answer. Home/End use the engine's current scroll extent rather
            // than the window's stale mirror.
            if matches!(&outcome, InputOutcome::Ignored) {
                if let Some(scroll) = scroll {
                    match scroll {
                        KeyScroll::Delta(dy) => {
                            engine.scroll_by(0.0, dy);
                        }
                        KeyScroll::Home => engine.scroll_to(0.0, 0.0),
                        KeyScroll::End => {
                            let max = engine.page_info().scroll_max.max(0.0);
                            engine.scroll_to(0.0, max);
                        }
                    }
                }
            }
            let scroll_input = matches!(&event, InputEvent::Wheel { .. })
                && matches!(&outcome, InputOutcome::Consumed);
            let _ = updates.send(WorkerUpdate::Input {
                outcome,
                scroll: scroll_input,
            });
        }
        Command::Render(request) => renders.push(request),
        Command::Shutdown => return false,
    }
    true
}

/// Read a consent gate on the engine thread. The document itself never crosses
/// the channel; only the two strings the window needs do.
fn gate_for(engine: &Engine, events: &[NavEvent]) -> Option<Gate> {
    if !events
        .iter()
        .any(|event| matches!(event, NavEvent::Finished))
    {
        return None;
    }
    let page = engine.page();
    let url = page.url.serialize();
    frits_gates::gate_of(&url)?;
    let callback = frits_gates::callback_to(&page.doc, &page.url)?;
    Some(Gate { url, callback })
}

/// Rasterise and prepare one frame here, away from AppKit's main thread.
fn render(engine: &mut Engine, request: RenderRequest, updates: &Sender<WorkerUpdate>) -> bool {
    let width = request.width.max(1.0).round() as u32;
    let height = request.height.max(1.0).round() as u32;
    let scale = normalize_scale(request.scale);
    if !request.shot {
        if let Some(layer) = request.metal_layer {
            match engine.snapshot(FrameTarget::MetalLayer {
                layer,
                width,
                height,
                scale,
            }) {
                Ok(_) => {
                    return updates
                        .send(WorkerUpdate::MetalFrame { id: request.id })
                        .is_ok();
                }
                Err(_) => {
                    // Unsupported paint commands, a lost device, or an unavailable
                    // adapter all retain the existing CPU image path.
                }
            }
        }
    }
    // AppKit needs the device-grid pixels for both the visible fallback and a
    // PNG. `css_width`/`css_height` below retain the logical size separately;
    // the CLI's CSS-sized `EngineBackend::snapshot` contract is untouched.
    match engine.snapshot_device(width, height, scale) {
        Ok(frame) => {
            let Some(pixels) = frame.pixels else {
                return updates
                    .send(WorkerUpdate::FrameError {
                        id: request.id,
                        message: "the engine returned no pixel buffer".to_string(),
                        shot: request.shot,
                    })
                    .is_ok();
            };
            let frame = RenderedFrame {
                width: pixels.width,
                height: pixels.height,
                css_width: request.width,
                css_height: request.height,
                rgba: pixels.onto_white(),
            };
            updates
                .send(WorkerUpdate::Frame {
                    id: request.id,
                    frame,
                    shot: request.shot,
                })
                .is_ok()
        }
        Err(error) => updates
            .send(WorkerUpdate::FrameError {
                id: request.id,
                message: error.to_string(),
                shot: request.shot,
            })
            .is_ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    fn fixture() -> (std::path::PathBuf, String) {
        let slot = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("frits-page-worker-{}-{slot}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("fixture directory");
        let mut html = String::from(
            "<!doctype html><title>Worker page</title><style>div{height:100px}</style>",
        );
        for _ in 0..20 {
            html.push_str("<div>row</div>");
        }
        let path = dir.join("page.html");
        std::fs::write(&path, html).expect("fixture page");
        let path = std::fs::canonicalize(path).expect("canonical fixture path");
        let url =
            frits_net::Url::from_file_path(path.to_str().expect("UTF-8 fixture path")).serialize();
        (dir, url)
    }

    fn key(name: &str) -> InputEvent {
        InputEvent::Key {
            key: name.to_string(),
            chars: None,
            code: name.to_string(),
            mods: Default::default(),
        }
    }

    fn wait_for_load(worker: &mut PageWorker) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            for update in worker.poll() {
                match update {
                    WorkerUpdate::State { events, .. } => {
                        if events
                            .iter()
                            .any(|event| matches!(event, NavEvent::Finished))
                        {
                            return;
                        }
                    }
                    WorkerUpdate::FrameError { message, .. } => {
                        panic!("unexpected frame error: {message}")
                    }
                    _ => {}
                }
            }
            assert!(
                Instant::now() < deadline,
                "the local document did not finish loading"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_for_scroll(worker: &mut PageWorker, predicate: impl Fn(f32) -> bool) -> f32 {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut latest = None;
        loop {
            for update in worker.poll() {
                match update {
                    WorkerUpdate::State { info, .. } => {
                        latest = Some(info.scroll_y);
                        if predicate(info.scroll_y) {
                            return info.scroll_y;
                        }
                    }
                    WorkerUpdate::FrameError { message, .. } => {
                        panic!("unexpected frame error: {message}")
                    }
                    _ => {}
                }
            }
            if Instant::now() >= deadline {
                panic!("scroll did not reach the expected position; last was {latest:?}");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn shutdown_is_acknowledged_after_worker_cleanup() {
        let client = Client::default_client().expect("network client");
        let (commands_tx, commands) = channel();
        let (updates, _updates_rx) = channel();
        let (shutdown, shutdown_rx) = channel();
        let worker = thread::spawn(move || serve(client, commands, updates, None, shutdown));

        commands_tx
            .send(Command::Shutdown)
            .expect("send worker shutdown");
        shutdown_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("worker cleanup acknowledgement");
        worker.join().expect("worker thread");
    }

    #[test]
    fn ignored_keys_scroll_on_the_worker_and_home_end_use_current_extent() {
        let (dir, url) = fixture();
        let client = Client::default_client().expect("network client");
        let mut worker = PageWorker::new(client, None).expect("page worker");
        let mut request = LoadRequest::new(url, 120.0, 80.0);
        request.scale = 1.0;
        assert!(worker.load(request));
        assert!(worker.resize(120.0, 80.0, 1.0));
        wait_for_load(&mut worker);

        // An unhandled key uses the delta supplied with that exact event. The
        // second repeat must build on the worker's first scroll, not a stale
        // window mirror.
        assert!(worker.input(key("F13"), Some(KeyScroll::Delta(40.0))));
        assert!(wait_for_scroll(&mut worker, |y| y >= 40.0) >= 40.0);
        assert!(worker.input(key("F13"), Some(KeyScroll::Delta(40.0))));
        assert!(wait_for_scroll(&mut worker, |y| y >= 80.0) >= 80.0);

        // Home and End are resolved against the engine's current extent.
        assert!(worker.input(key("End"), Some(KeyScroll::End)));
        let end = wait_for_scroll(&mut worker, |y| y > 80.0);
        assert!(end > 80.0);
        assert!(worker.input(key("Home"), Some(KeyScroll::Home)));
        assert!(wait_for_scroll(&mut worker, |y| y <= 0.01).abs() <= 0.01);

        drop(worker);
        std::fs::remove_dir_all(dir).expect("fixture cleanup");
    }

    #[test]
    fn render_answers_keep_their_sequence_ids() {
        let (dir, url) = fixture();
        let client = Client::default_client().expect("network client");
        let mut worker = PageWorker::new(client, None).expect("page worker");
        let mut request = LoadRequest::new(url, 120.0, 80.0);
        request.scale = 1.0;
        assert!(worker.load(request));
        wait_for_load(&mut worker);

        assert!(worker.request_render(41, 120.0, 80.0, 1.0, false, None));
        assert!(worker.request_render(42, 120.0, 80.0, 1.0, false, None));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut ids = Vec::new();
        while ids.len() < 2 && Instant::now() < deadline {
            for update in worker.poll() {
                match update {
                    WorkerUpdate::Frame { id, .. } => ids.push(id),
                    WorkerUpdate::FrameError { message, .. } => {
                        panic!("unexpected frame error: {message}")
                    }
                    _ => {}
                }
            }
            if ids.len() < 2 {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(ids, [41, 42]);
        drop(worker);
        std::fs::remove_dir_all(dir).expect("fixture cleanup");
    }

    #[test]
    fn wheel_input_marks_the_scroll_state_update() {
        let (dir, url) = fixture();
        let client = Client::default_client().expect("network client");
        let mut worker = PageWorker::new(client, None).expect("page worker");
        let mut request = LoadRequest::new(url, 120.0, 80.0);
        request.scale = 1.0;
        assert!(worker.load(request));
        assert!(worker.resize(120.0, 80.0, 1.0));
        wait_for_load(&mut worker);
        assert!(worker.input(
            InputEvent::Wheel {
                x: 10.0,
                y: 10.0,
                dx: 0.0,
                dy: 40.0,
            },
            None,
        ));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut marked = false;
        while !marked && Instant::now() < deadline {
            for update in worker.poll() {
                if let WorkerUpdate::Input { outcome, scroll } = update {
                    assert_eq!(outcome, InputOutcome::Consumed);
                    assert!(scroll, "the state update must drive the repaint");
                    marked = true;
                    break;
                }
            }
            if !marked {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(marked, "the wheel input answer did not arrive");
        drop(worker);
        std::fs::remove_dir_all(dir).expect("fixture cleanup");
    }

    #[test]
    fn worker_loads_scrolls_and_prepares_frames() {
        let (dir, url) = fixture();
        let client = Client::default_client().expect("network client");
        let mut worker = PageWorker::new(client, None).expect("page worker");
        let mut request = LoadRequest::new(url, 120.0, 80.0);
        request.scale = 2.0;
        assert!(worker.load(request));
        assert!(worker.resize(120.0, 80.0, 2.0));

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut finished = false;
        while !finished && Instant::now() < deadline {
            for update in worker.poll() {
                match update {
                    WorkerUpdate::State { events, .. } => {
                        finished |= events
                            .iter()
                            .any(|event| matches!(event, NavEvent::Finished));
                    }
                    WorkerUpdate::FrameError { message, .. } => {
                        panic!("unexpected frame error: {message}")
                    }
                    _ => {}
                }
            }
            if !finished {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(finished, "the local document did not finish loading");

        assert!(worker.scroll_to(0.0, 100.0));
        assert!(worker.request_render(1, 120.0, 80.0, 2.0, false, None));
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut scrolled = false;
        let mut framed = false;
        while !(scrolled && framed) && Instant::now() < deadline {
            for update in worker.poll() {
                match update {
                    WorkerUpdate::State { info, .. } => {
                        scrolled |= info.scroll_y >= 100.0;
                    }
                    WorkerUpdate::Frame { frame, .. } => {
                        assert_eq!((frame.width, frame.height), (240, 160));
                        assert_eq!((frame.css_width, frame.css_height), (120.0, 80.0));
                        assert_eq!(frame.rgba.len(), 240 * 160 * 4);
                        assert!(frame
                            .rgba
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .all(|pixel| pixel[3] == 255));
                        framed = true;
                    }
                    WorkerUpdate::FrameError { message, .. } => {
                        panic!("unexpected frame error: {message}")
                    }
                    _ => {}
                }
            }
            if !(scrolled && framed) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(scrolled, "the worker did not apply the scroll command");
        assert!(framed, "the worker did not return a frame");
        drop(worker);
        std::fs::remove_dir_all(dir).expect("fixture cleanup");
    }
}
