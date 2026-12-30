//! Own all wgpu work for one engine on one thread.
//!
//! The page worker only submits requests and waits for a bounded reply. A
//! driver call which never returns therefore cannot block AppKit or the page
//! worker: the GPU thread is detached and the engine stops using GPU raster.
//! The layer keepalive is owned by the same worker, after the renderer, so a
//! raw Metal layer cannot expire while wgpu still has a surface which uses it.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frits_core::geometry::Pt;
use frits_core::paint::DisplayList;
use frits_paint::gpu::{GpuError, GpuRenderer};
use frits_paint::Frame;

const COMMAND_TIMEOUT: Duration = Duration::from_millis(250);
// Shader compilation happens once per process and can be considerably slower
// than a frame on a cold Metal driver. Keep initialization bounded without
// mistaking that one-time cost for a permanently unavailable GPU.
const INIT_TIMEOUT: Duration = Duration::from_secs(1);
const STOP_TIMEOUT: Duration = Duration::from_millis(250);

struct RenderRequest {
    id: u64,
    list: Arc<DisplayList>,
    origin: Pt,
    width: u32,
    height: u32,
    scale: f32,
    device: bool,
    metal_layer: Option<usize>,
}

enum Command {
    Render(RenderRequest),
    Stop,
}

enum GpuOutput {
    Cpu(Frame),
    Metal,
}

enum Reply {
    Ready(Result<(), GpuError>),
    Render {
        id: u64,
        result: Result<GpuOutput, GpuError>,
    },
    Stopped,
}

trait GpuOperations: Send {
    fn render(&mut self, request: RenderRequest) -> Result<GpuOutput, GpuError>;
}

struct OwnedOperations<R> {
    renderer: Option<R>,
    _keepalive: Option<Box<dyn Send>>,
}

impl<R> Drop for OwnedOperations<R> {
    fn drop(&mut self) {
        // Take both owners before dropping either. If renderer destruction
        // panics, the local keepalive is still dropped during unwinding, after
        // the renderer has begun teardown and never before it.
        let renderer = self.renderer.take();
        let keepalive = self._keepalive.take();
        drop(renderer);
        drop(keepalive);
    }
}

impl GpuOperations for OwnedOperations<GpuRenderer> {
    fn render(&mut self, request: RenderRequest) -> Result<GpuOutput, GpuError> {
        let renderer = self
            .renderer
            .as_mut()
            .ok_or_else(|| GpuError::Failed("GPU renderer is unavailable".into()))?;
        if let Some(layer) = request.metal_layer {
            renderer
                .render_metal(
                    &request.list,
                    request.origin,
                    request.width,
                    request.height,
                    request.scale,
                    layer,
                )
                .map(|()| GpuOutput::Metal)
        } else if request.device {
            renderer
                .render_device(
                    &request.list,
                    request.origin,
                    request.width,
                    request.height,
                    request.scale,
                )
                .map(GpuOutput::Cpu)
        } else {
            renderer
                .render(
                    &request.list,
                    request.origin,
                    request.width,
                    request.height,
                    request.scale,
                )
                .map(GpuOutput::Cpu)
        }
    }
}

fn run_worker<I>(commands: Receiver<Command>, replies: Sender<Reply>, initialize: I)
where
    I: FnOnce() -> Result<Box<dyn GpuOperations>, GpuError>,
{
    let mut operations = match catch_unwind(AssertUnwindSafe(initialize)) {
        Ok(Ok(operations)) => {
            let _ = replies.send(Reply::Ready(Ok(())));
            operations
        }
        Ok(Err(error)) => {
            let _ = replies.send(Reply::Ready(Err(error)));
            return;
        }
        Err(_) => {
            let _ = replies.send(Reply::Ready(Err(GpuError::Failed(
                "GPU initialization panicked".into(),
            ))));
            return;
        }
    };

    while let Ok(command) = commands.recv() {
        match command {
            Command::Stop => {
                drop(operations);
                let _ = replies.send(Reply::Stopped);
                return;
            }
            Command::Render(request) => {
                let id = request.id;
                let result = catch_unwind(AssertUnwindSafe(|| operations.render(request)));
                let (result, permanent) = match result {
                    Ok(result) => {
                        let permanent = matches!(&result, Err(GpuError::Failed(_)));
                        (result, permanent)
                    }
                    Err(_) => (Err(GpuError::Failed("GPU render panicked".into())), true),
                };
                if replies.send(Reply::Render { id, result }).is_err() || permanent {
                    return;
                }
            }
        }
    }
}

/// The handle lives on the page worker; only `commands` and `replies` cross
/// threads. In particular, no wgpu object is constructed on this thread.
pub(crate) struct GpuRendererWorker {
    commands: Sender<Command>,
    replies: Receiver<Reply>,
    worker: Option<JoinHandle<()>>,
    next_id: u64,
    failed: bool,
    stop_sent: bool,
}

impl GpuRendererWorker {
    pub(crate) fn new(keepalive: Option<Box<dyn Send>>) -> Result<Self, GpuError> {
        Self::with_initializer(move || {
            let renderer = GpuRenderer::new()?;
            Ok(Box::new(OwnedOperations {
                renderer: Some(renderer),
                _keepalive: keepalive,
            }))
        })
    }

    fn with_initializer<I>(initialize: I) -> Result<Self, GpuError>
    where
        I: FnOnce() -> Result<Box<dyn GpuOperations>, GpuError> + Send + 'static,
    {
        let (commands, command_receiver) = channel();
        let (reply_sender, replies) = channel();
        let worker = thread::Builder::new()
            .name("frits-gpu-worker".into())
            .spawn(move || run_worker(command_receiver, reply_sender, initialize))
            .map_err(|error| GpuError::Failed(format!("cannot start GPU worker: {error}")))?;
        let mut handle = Self {
            commands,
            replies,
            worker: Some(worker),
            next_id: 1,
            failed: false,
            stop_sent: false,
        };
        if let Err(error) = handle.wait_ready() {
            handle.failed = true;
            return Err(error);
        }
        Ok(handle)
    }

    fn wait_ready(&mut self) -> Result<(), GpuError> {
        match self.replies.recv_timeout(INIT_TIMEOUT) {
            Ok(Reply::Ready(Ok(()))) => Ok(()),
            Ok(Reply::Ready(Err(error))) => Err(error),
            Ok(Reply::Render { .. } | Reply::Stopped) => Err(GpuError::Failed(
                "GPU worker stopped during initialization".into(),
            )),
            Err(RecvTimeoutError::Timeout) => {
                Err(GpuError::Failed("GPU initialization timed out".into()))
            }
            Err(RecvTimeoutError::Disconnected) => Err(GpuError::Failed(
                "GPU worker stopped during initialization".into(),
            )),
        }
    }

    fn request_stop(&mut self) {
        if !self.stop_sent {
            self.stop_sent = true;
            let _ = self.commands.send(Command::Stop);
        }
    }

    fn fail(&mut self) {
        self.failed = true;
        self.request_stop();
    }

    fn call(&mut self, request: RenderRequest) -> Result<GpuOutput, GpuError> {
        if self.failed {
            return Err(GpuError::Failed("GPU worker is unavailable".into()));
        }
        let id = request.id;
        if self.commands.send(Command::Render(request)).is_err() {
            self.fail();
            return Err(GpuError::Failed("GPU worker stopped".into()));
        }
        let deadline = Instant::now() + COMMAND_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.fail();
                return Err(GpuError::Failed("GPU render timed out".into()));
            }
            match self.replies.recv_timeout(remaining) {
                Ok(Reply::Render {
                    id: reply_id,
                    result,
                }) if reply_id == id => {
                    if matches!(&result, Err(GpuError::Failed(_))) {
                        self.fail();
                    }
                    return result;
                }
                // A timed-out request may eventually reply. Its sequence number
                // prevents that late reply from being installed as a new frame;
                // the shell keeps the previous completed layer attached and only
                // swaps to the target after a matching completion.
                Ok(Reply::Render { .. } | Reply::Ready(_)) => continue,
                Ok(Reply::Stopped) => {
                    self.failed = true;
                    return Err(GpuError::Failed("GPU worker stopped".into()));
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.fail();
                    return Err(GpuError::Failed("GPU render timed out".into()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.failed = true;
                    return Err(GpuError::Failed("GPU worker stopped".into()));
                }
            }
        }
    }

    pub(crate) fn render(
        &mut self,
        list: Arc<DisplayList>,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<Frame, GpuError> {
        self.render_with_device(list, origin, width, height, scale, false)
    }

    pub(crate) fn render_device(
        &mut self,
        list: Arc<DisplayList>,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
    ) -> Result<Frame, GpuError> {
        self.render_with_device(list, origin, width, height, scale, true)
    }

    fn render_with_device(
        &mut self,
        list: Arc<DisplayList>,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
        device: bool,
    ) -> Result<Frame, GpuError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        match self.call(RenderRequest {
            id,
            list,
            origin,
            width,
            height,
            scale,
            device,
            metal_layer: None,
        })? {
            GpuOutput::Cpu(frame) => Ok(frame),
            GpuOutput::Metal => {
                self.fail();
                Err(GpuError::Failed(
                    "GPU worker returned the wrong output".into(),
                ))
            }
        }
    }

    pub(crate) fn render_metal(
        &mut self,
        list: Arc<DisplayList>,
        origin: Pt,
        width: u32,
        height: u32,
        scale: f32,
        layer: usize,
    ) -> Result<(), GpuError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        match self.call(RenderRequest {
            id,
            list,
            origin,
            width,
            height,
            scale,
            device: false,
            metal_layer: Some(layer),
        })? {
            GpuOutput::Metal => Ok(()),
            GpuOutput::Cpu(_) => {
                self.fail();
                Err(GpuError::Failed(
                    "GPU worker returned the wrong output".into(),
                ))
            }
        }
    }
}

impl Drop for GpuRendererWorker {
    fn drop(&mut self) {
        self.request_stop();
        if !self.failed {
            // Normally the acknowledgement means teardown is complete. Never
            // wait indefinitely for a driver stuck in surface or queue destruction.
            let deadline = Instant::now() + STOP_TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match self.replies.recv_timeout(remaining) {
                    Ok(Reply::Stopped) | Err(RecvTimeoutError::Timeout) => break,
                    Ok(Reply::Render { .. } | Reply::Ready(_)) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    fn frame(value: u8) -> Frame {
        Frame {
            width: 1,
            height: 1,
            rgba: vec![value; 4],
        }
    }

    struct BlockingDrop {
        release: Receiver<()>,
    }

    impl Drop for BlockingDrop {
        fn drop(&mut self) {
            let _ = self.release.recv();
        }
    }

    struct FakeOperations {
        render: Box<dyn FnMut(RenderRequest) -> Result<GpuOutput, GpuError> + Send>,
        _drop: Option<BlockingDrop>,
    }

    impl FakeOperations {
        fn new<F>(render: F) -> Self
        where
            F: FnMut(RenderRequest) -> Result<GpuOutput, GpuError> + Send + 'static,
        {
            Self {
                render: Box::new(render),
                _drop: None,
            }
        }
    }

    impl GpuOperations for FakeOperations {
        fn render(&mut self, request: RenderRequest) -> Result<GpuOutput, GpuError> {
            (self.render)(request)
        }
    }

    fn fake_worker<F>(render: F) -> Result<GpuRendererWorker, GpuError>
    where
        F: FnMut(RenderRequest) -> Result<GpuOutput, GpuError> + Send + 'static,
    {
        GpuRendererWorker::with_initializer(move || -> Result<Box<dyn GpuOperations>, GpuError> {
            Ok(Box::new(FakeOperations::new(render)))
        })
    }

    fn render_one(worker: &mut GpuRendererWorker) -> Result<Frame, GpuError> {
        worker.render(Arc::new(DisplayList::new()), Pt::ZERO, 1, 1, 1.0)
    }

    #[test]
    fn initialization_timeout_does_not_wait_for_a_stuck_driver() {
        let (release_sender, release_receiver) = channel::<()>();
        let started = Instant::now();
        let result = GpuRendererWorker::with_initializer(
            move || -> Result<Box<dyn GpuOperations>, GpuError> {
                let _ = release_receiver.recv();
                Err(GpuError::Failed("released initialization".into()))
            },
        );
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(release_sender);
    }

    #[test]
    fn render_timeout_permanently_disables_the_worker() {
        let (release_sender, release_receiver) = channel::<()>();
        let mut worker = fake_worker(move |_| {
            let _ = release_receiver.recv();
            Err(GpuError::Failed("released render".into()))
        })
        .expect("fake worker starts");
        let started = Instant::now();
        let error = render_one(&mut worker).err().expect("timeout");
        assert!(error.to_string().contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(worker.failed);
        let second = render_one(&mut worker).err().expect("disabled worker");
        assert!(second.to_string().contains("unavailable"));
        drop(release_sender);
    }

    #[test]
    fn late_driver_return_cannot_revive_a_timed_out_worker() {
        let (release_sender, release_receiver) = channel::<()>();
        let (started_sender, started_receiver) = channel::<()>();
        let mut worker = fake_worker(move |_| {
            started_sender.send(()).expect("render started");
            let _ = release_receiver.recv();
            Ok(GpuOutput::Cpu(frame(9)))
        })
        .expect("fake worker starts");
        let error = render_one(&mut worker).err().expect("timeout");
        assert!(error.to_string().contains("timed out"));
        assert!(worker.failed);
        assert!(render_one(&mut worker).is_err());
        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("render entered the driver");
        release_sender.send(()).expect("release late render");

        let deadline = Instant::now() + Duration::from_secs(2);
        while !worker.worker.as_ref().expect("worker handle").is_finished() {
            assert!(Instant::now() < deadline, "late driver did not exit");
            thread::sleep(Duration::from_millis(1));
        }
        match worker
            .replies
            .recv_timeout(Duration::from_secs(1))
            .expect("late reply")
        {
            Reply::Render {
                id,
                result: Ok(GpuOutput::Cpu(late)),
            } => {
                assert_eq!(id, 1);
                assert_eq!(late.rgba, frame(9).rgba);
            }
            _ => panic!("unexpected late reply"),
        }
        assert!(matches!(
            worker.replies.recv_timeout(Duration::from_secs(1)),
            Ok(Reply::Stopped)
        ));
    }

    #[test]
    fn surface_failure_permanently_disables_the_worker() {
        let mut worker = fake_worker(|_| Err(GpuError::Failed("surface lost".into())))
            .expect("fake worker starts");
        let error = render_one(&mut worker).err().expect("surface error");
        assert!(error.to_string().contains("surface lost"));
        assert!(worker.failed);
        assert!(render_one(&mut worker).is_err());
    }

    #[test]
    fn panic_is_reported_and_disables_the_worker() {
        let mut worker = fake_worker(|_| panic!("fake GPU panic")).expect("fake worker starts");
        let error = render_one(&mut worker).err().expect("panic reply");
        assert!(error.to_string().contains("panicked"));
        assert!(worker.failed);
        assert!(render_one(&mut worker).is_err());
    }

    #[test]
    fn stale_replies_are_not_installed_for_a_new_request() {
        let (commands, command_receiver) = channel();
        let (reply_sender, replies) = channel();
        let responder = thread::spawn(move || {
            let command = command_receiver.recv().expect("render command");
            let Command::Render(request) = command else {
                panic!("expected render");
            };
            reply_sender
                .send(Reply::Render {
                    id: request.id + 100,
                    result: Ok(GpuOutput::Cpu(frame(9))),
                })
                .expect("stale reply");
            reply_sender
                .send(Reply::Render {
                    id: request.id,
                    result: Ok(GpuOutput::Cpu(frame(7))),
                })
                .expect("current reply");
        });
        let mut worker = GpuRendererWorker {
            commands,
            replies,
            worker: None,
            next_id: 1,
            failed: false,
            stop_sent: false,
        };
        let actual = render_one(&mut worker).expect("current frame");
        assert_eq!(actual.rgba, frame(7).rgba);
        // This test uses a manually wired handle, so do not wait for a stop
        // acknowledgement from the responder after it has returned.
        worker.failed = true;
        drop(worker);
        responder.join().expect("responder");
    }

    #[test]
    fn unsupported_paint_can_be_retried_without_disabling_gpu() {
        let mut calls = 0;
        let mut worker = fake_worker(move |_| {
            calls += 1;
            if calls == 1 {
                Err(GpuError::Unsupported("test effect"))
            } else {
                Ok(GpuOutput::Metal)
            }
        })
        .expect("fake worker starts");
        let list = || Arc::new(DisplayList::new());
        let first = worker.render_metal(list(), Pt::ZERO, 1, 1, 1.0, 1);
        assert!(matches!(first, Err(GpuError::Unsupported(_))));
        assert!(!worker.failed);
        assert!(worker.render_metal(list(), Pt::ZERO, 1, 1, 1.0, 1).is_ok());
    }

    #[test]
    fn stuck_teardown_has_a_bounded_wait() {
        let (release_sender, release_receiver) = channel::<()>();
        let worker = GpuRendererWorker::with_initializer(
            move || -> Result<Box<dyn GpuOperations>, GpuError> {
                Ok(Box::new(FakeOperations {
                    render: Box::new(|_| Ok(GpuOutput::Metal)),
                    _drop: Some(BlockingDrop {
                        release: release_receiver,
                    }),
                }))
            },
        )
        .expect("fake worker starts");
        let started = Instant::now();
        drop(worker);
        assert!(started.elapsed() < Duration::from_secs(2));
        drop(release_sender);
    }

    struct Probe {
        name: &'static str,
        events: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            self.events.lock().expect("event log").push(self.name);
        }
    }

    struct PanicProbe {
        events: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Drop for PanicProbe {
        fn drop(&mut self) {
            self.events.lock().expect("event log").push("renderer");
            panic!("fake renderer teardown panic");
        }
    }

    #[test]
    fn renderer_is_dropped_before_its_keepalive() {
        let events = Arc::new(Mutex::new(Vec::new()));
        {
            let _operations = OwnedOperations {
                renderer: Some(Probe {
                    name: "renderer",
                    events: Arc::clone(&events),
                }),
                _keepalive: Some(Box::new(Probe {
                    name: "keepalive",
                    events: Arc::clone(&events),
                })),
            };
        }
        assert_eq!(
            *events.lock().expect("event log"),
            ["renderer", "keepalive"]
        );
    }

    #[test]
    fn keepalive_is_released_during_renderer_panic() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let operations = OwnedOperations {
            renderer: Some(PanicProbe {
                events: Arc::clone(&events),
            }),
            _keepalive: Some(Box::new(Probe {
                name: "keepalive",
                events: Arc::clone(&events),
            })),
        };
        let result = catch_unwind(AssertUnwindSafe(|| drop(operations)));
        assert!(result.is_err());
        assert_eq!(
            *events.lock().expect("event log"),
            ["renderer", "keepalive"]
        );
    }
}
