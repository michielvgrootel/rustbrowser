//! The seam between the shell and *any* engine implementation.
//!
//! `frits-engine` (the native pipeline) and `frits-webkit` (Apple's engine behind
//! `WKWebView`) both implement [`EngineBackend`], so the AppKit shell in
//! `frits-browser` never knows which one a tab uses — it can mix them across
//! tabs. Everything crossing this seam is plain data, which is also what makes
//! the engine testable from `frits-cli` without a window.

pub type Result<T> = std::result::Result<T, EngineError>;

#[derive(Debug)]
pub enum EngineError {
    /// The backend refused the URL (unsupported scheme, policy, …).
    Unsupported(String),
    Network(String),
    Parse(String),
    /// The renderer could not be created (no GPU, no bundle, …).
    Init(String),
    /// A feature this backend documents as unavailable was requested.
    Unimplemented(&'static str),
    Js(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::Unsupported(s) => write!(f, "unsupported: {s}"),
            EngineError::Network(s) => write!(f, "network error: {s}"),
            EngineError::Parse(s) => write!(f, "parse error: {s}"),
            EngineError::Init(s) => write!(f, "initialisation failed: {s}"),
            EngineError::Unimplemented(s) => write!(f, "not implemented: {s}"),
            EngineError::Js(s) => write!(f, "javascript error: {s}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Why a navigation started — affects referrer and history handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadReason {
    UrlBar,
    Link,
    Reload,
    Back,
    Forward,
    Form,
    Script,
}

/// One navigation request handed to a backend.
#[derive(Clone, Debug)]
pub struct LoadRequest {
    pub url: String,
    pub reason: LoadReason,
    /// Viewport in CSS pixels.
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub user_agent: String,
    /// Referrer for link-initiated loads.
    pub referrer: Option<String>,
    /// Bypass caches (only honoured by the native engine's fetcher).
    pub no_cache: bool,
}

impl LoadRequest {
    pub fn new(url: impl Into<String>, width: f32, height: f32) -> Self {
        Self {
            url: url.into(),
            reason: LoadReason::UrlBar,
            width,
            height,
            scale: 2.0,
            user_agent: crate::DEFAULT_USER_AGENT.to_string(),
            referrer: None,
            no_cache: false,
        }
    }
}

/// Keyboard / pointer / wheel input, normalised so both backends see the same
/// shape.
#[derive(Clone, Debug)]
pub enum InputEvent {
    PointerMove {
        x: f32,
        y: f32,
    },
    PointerDown {
        x: f32,
        y: f32,
        button: u8,
        click_count: u8,
    },
    PointerUp {
        x: f32,
        y: f32,
        button: u8,
    },
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    Key {
        /// Named key ("Enter", "Tab", "ArrowDown") or a single character.
        key: String,
        /// Text the key produced, if any.
        chars: Option<String>,
        /// Physical code ("KeyA") when the shell knows it.
        code: String,
        mods: Modifiers,
    },
    /// The same key coming back up, which the shell hears as an event of its own. It is a variant rather
    /// than a field on the press for the reason `PointerUp` is not `PointerDown` with a flag added: the
    /// two arrive at different moments and a page waiting for one should not have to filter the other
    /// out. There is no `chars` — letting go of a key writes nothing.
    KeyUp {
        /// The key being let go, named exactly as the press named it.
        key: String,
        /// Physical code ("KeyA") when the shell knows it.
        code: String,
        /// What was held down as it came up. This is the state *after* the release: a shift that has
        /// been let go is not a shift still held, which is how a page tells the release of a modifier
        /// from the release of a letter typed while holding it.
        mods: Modifiers,
    },
    /// Tab/window became (or stopped being) key.
    Focus(bool),
    Visibility(bool),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

/// What the shell should do after an input event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputOutcome {
    /// Engine consumed it (caret moved, button pressed, …).
    Consumed,
    /// Engine ignored it; the shell may handle it (shortcuts, gestures).
    Ignored,
    /// The event triggered a navigation (e.g. a link click).
    Navigate(String),
}

/// Anything a backend wants the shell to know about.
#[derive(Clone, Debug)]
pub enum NavEvent {
    Started,
    Progress(f32),
    Finished,
    Failed(String),
    Title(String),
    UrlChanged(String),
    History {
        can_back: bool,
        can_forward: bool,
    },
    Scroll {
        y: f32,
        max: f32,
    },
    /// `<a>` under the pointer, for the status bubble.
    LinkHover(Option<String>),
    /// `console.log` and friends, shown in the shell's console panel.
    Console {
        level: ConsoleLevel,
        text: String,
    },
    /// Audio/video started or stopped — the tab shows a speaker badge.
    Audio(bool),
    /// Page asked to open a new tab (`target="_blank"`).
    OpenTab(String),
    /// Native-only: a pipeline stage finished, for the stage timeline.
    Stage {
        stage: &'static str,
        micro: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleLevel {
    Log,
    Warn,
    Error,
    Info,
}

/// Snapshot output: an RGBA8 buffer the caller owns.
#[derive(Clone, Debug, PartialEq)]
pub struct PixelVec {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    /// Row-major RGBA8, `width * height * 4` bytes.
    pub rgba: Vec<u8>,
}

impl PixelVec {
    pub fn blank(width: u32, height: u32, scale: f32) -> Self {
        Self {
            width,
            height,
            scale,
            rgba: vec![0; (width * height * 4) as usize],
        }
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.rgba.get(i).copied().unwrap_or(0),
            self.rgba.get(i + 1).copied().unwrap_or(0),
            self.rgba.get(i + 2).copied().unwrap_or(0),
            self.rgba.get(i + 3).copied().unwrap_or(0),
        ]
    }

    pub fn fill(&mut self, rgba: [u8; 4]) {
        for chunk in self.rgba.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&rgba);
        }
    }

    /// This frame laid onto white, as the flat RGBA8 a picture wants.
    ///
    /// A page that names no canvas background paints onto a transparent one, because in a window
    /// the reader's canvas is the window — and a PNG has no window to show through. Laying it on
    /// white is what a browser's canvas looks like when nobody has painted one, and it is the
    /// difference between a file that opens as a page and one that opens as a blank rectangle.
    /// The window wants the same answer: its frame is premultiplied over a canvas that may be
    /// nothing, so it goes onto white before the alpha byte is dropped rather than applied twice.
    ///
    /// The frame is premultiplied, which makes this one blend rather than a division: a texel
    /// contributes what it holds and white fills the part of it nothing covered.
    pub fn onto_white(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rgba.len());
        for pixel in self.rgba.as_chunks::<4>().0 {
            let cover = pixel[3] as u32;
            // A premultiplied texel over white is itself plus the white the texel left uncovered.
            let bare = 255 - cover;
            for channel in &pixel[..3] {
                out.push((u32::from(*channel) + bare).min(255) as u8);
            }
            out.push(255);
        }
        out
    }

    /// Fraction of pixels differing from the most common colour. The smoke
    /// tests use this to prove a page is not a blank rectangle.
    pub fn non_blank_ratio(&self) -> f32 {
        if self.width == 0 || self.height == 0 {
            return 0.0;
        }
        let mut hist: std::collections::HashMap<[u8; 4], u64> = Default::default();
        for px in self.rgba.as_chunks::<4>().0 {
            *hist.entry(*px).or_insert(0) += 1;
        }
        let total = (self.width * self.height) as f64;
        match hist.values().max() {
            Some(mode) => (1.0 - *mode as f64 / total) as f32,
            None => 0.0,
        }
    }

    /// True when at least `min` of the pixels differ from the background.
    pub fn is_non_blank(&self, min: f32) -> bool {
        self.non_blank_ratio() >= min
    }
}

/// Where a snapshot should go.
#[derive(Clone, Debug)]
pub enum FrameTarget {
    /// CPU buffer (headless, `frits-cli render`, tests).
    Cpu(PixelVec),
    /// An existing `CAMetalLayer`, passed as an opaque pointer so this stays
    /// `Send + Debug`. The native Metal renderer wraps it with
    /// `wgpu::SurfaceTargetUnsafe::CoreAnimationLayer`.
    MetalLayer {
        /// `*mut c_void` as `usize`; must remain valid until the engine's Metal
        /// surface is dropped (the browser retains it for each tab worker).
        layer: usize,
        width: u32,
        height: u32,
        scale: f32,
    },
}

/// What a `snapshot()` call produced.
#[derive(Clone, Debug, Default)]
pub struct FrameInfo {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    /// Backend's own render time for this frame.
    pub micro: u64,
    /// Pixel buffer, present when the target was `FrameTarget::Cpu`.
    pub pixels: Option<PixelVec>,
}

/// Capability report. The shell renders this honestly in the page-info panel
/// instead of pretending the native engine can do everything WebKit can.
#[derive(Clone, Debug)]
pub struct EngineCapabilities {
    pub html5_parser: bool,
    pub css_cascade: bool,
    pub css_flexbox: bool,
    pub css_grid: bool,
    pub text_shaping: bool,
    pub images: bool,
    pub gpu_raster: bool,
    pub javascript: bool,
    pub dom_events: bool,
    pub forms: bool,
    pub cookies: bool,
    pub http_cache: bool,
    pub compressed_http: bool,
    /// `<video>` via CoreMedia/AVPlayer bridging.
    pub media_video: bool,
    /// Media Source Extensions (required by YouTube).
    pub media_mse: bool,
    /// Encrypted Media Extensions / Widevine.
    pub media_drm: bool,
    pub webgl: bool,
    pub webaudio: bool,
    pub webgpu: bool,
    pub wasm: bool,
    pub service_workers: bool,
    pub accessibility: bool,
    pub devtools: bool,
    /// Free-text caveats shown verbatim in the UI.
    pub notes: &'static [&'static str],
}

impl EngineCapabilities {
    /// Rows for the "engine" inspector: (label, supported).
    pub fn rows(&self) -> Vec<(&'static str, bool)> {
        vec![
            ("HTML5 parser", self.html5_parser),
            ("CSS cascade", self.css_cascade),
            ("Flexbox", self.css_flexbox),
            ("Grid", self.css_grid),
            ("Text shaping", self.text_shaping),
            ("Images", self.images),
            ("GPU raster", self.gpu_raster),
            ("JavaScript", self.javascript),
            ("DOM events", self.dom_events),
            ("Forms", self.forms),
            ("Cookies", self.cookies),
            ("HTTP cache", self.http_cache),
            ("Compressed HTTP", self.compressed_http),
            ("Video", self.media_video),
            ("MSE", self.media_mse),
            ("EME / DRM", self.media_drm),
            ("WebGL", self.webgl),
            ("WebAudio", self.webaudio),
            ("WebGPU", self.webgpu),
            ("WASM", self.wasm),
            ("Service workers", self.service_workers),
            ("Accessibility", self.accessibility),
            ("DevTools", self.devtools),
        ]
    }

    /// `n/m` — the headline number in the inspector.
    pub fn score(&self) -> (usize, usize) {
        let rows = self.rows();
        (rows.iter().filter(|(_, ok)| *ok).count(), rows.len())
    }
}

/// Per-load measurements. Both backends fill what they can; the shell shows
/// `—` for the rest rather than inventing numbers.
#[derive(Clone, Debug)]
pub struct EngineStats {
    pub engine: crate::EngineKind,
    pub dom_nodes: usize,
    pub elements: usize,
    pub css_rules: usize,
    pub matched_rules: usize,
    pub layout_boxes: usize,
    pub line_boxes: usize,
    pub glyphs: usize,
    pub images: usize,
    pub requests: usize,
    pub bytes: usize,
    pub cache_hits: usize,
    pub network_ms: f64,
    pub parse_ms: f64,
    pub style_ms: f64,
    pub layout_ms: f64,
    pub paint_ms: f64,
    pub script_ms: f64,
    pub total_ms: f64,
    /// Backend-specific counters (e.g. "taffy nodes", "shaping cache hits").
    pub extra: Vec<(String, String)>,
}

impl Default for EngineStats {
    fn default() -> Self {
        Self {
            engine: crate::EngineKind::Native,
            dom_nodes: 0,
            elements: 0,
            css_rules: 0,
            matched_rules: 0,
            layout_boxes: 0,
            line_boxes: 0,
            glyphs: 0,
            images: 0,
            requests: 0,
            bytes: 0,
            cache_hits: 0,
            network_ms: 0.0,
            parse_ms: 0.0,
            style_ms: 0.0,
            layout_ms: 0.0,
            paint_ms: 0.0,
            script_ms: 0.0,
            total_ms: 0.0,
            extra: Vec::new(),
        }
    }
}

impl EngineStats {
    /// What "render time" means here: the pipeline stages, no network.
    pub fn render_ms(&self) -> f64 {
        self.parse_ms + self.style_ms + self.layout_ms + self.paint_ms
    }

    pub fn layout_stats(&self) -> crate::layout::LayoutStats {
        crate::layout::LayoutStats {
            boxes: self.layout_boxes,
            line_boxes: self.line_boxes,
            micro: (self.layout_ms * 1000.0) as u64,
        }
    }

    /// Rows for the inspector panel, e.g. `("layout", "3.21 ms")`.
    pub fn timings(&self) -> Vec<(&'static str, String)> {
        let f = |v: f64| format!("{:.2} ms", v);
        vec![
            ("network", f(self.network_ms)),
            ("parse", f(self.parse_ms)),
            ("style", f(self.style_ms)),
            ("layout", f(self.layout_ms)),
            ("paint", f(self.paint_ms)),
            ("script", f(self.script_ms)),
            ("total", f(self.total_ms)),
        ]
    }
}

/// Live state the shell mirrors into its toolbar and tab strip.
#[derive(Clone, Debug, Default)]
pub struct PageInfo {
    pub url: String,
    pub title: String,
    pub progress: f32,
    pub loading: bool,
    pub can_back: bool,
    pub can_forward: bool,
    pub audio_playing: bool,
    /// How far down the page has been scrolled, and how much further down there is to go.
    pub scroll_y: f32,
    pub scroll_max: f32,
    /// The same pair sideways. A page wider than the window is scrolled here, and the bar a
    /// reader drags is the one across the foot of it.
    pub scroll_x: f32,
    pub scroll_max_x: f32,
}

/// The one trait a rendering backend must satisfy.
///
/// Object-safe and `Send`: a shell can own a backend directly (as the CLI does)
/// or move it to a dedicated engine thread (as the AppKit browser does). The
/// browser's worker calls [`EngineBackend::pump`] without blocking AppKit.
pub trait EngineBackend: Send {
    fn kind(&self) -> crate::EngineKind;

    /// Static truth about what this backend can do.
    fn capabilities(&self) -> EngineCapabilities;

    // ---- navigation ----
    fn load(&mut self, req: &LoadRequest) -> Result<()>;
    fn reload(&mut self);
    fn stop(&mut self);
    fn back(&mut self) -> bool;
    fn forward(&mut self) -> bool;
    fn resize(&mut self, width: f32, height: f32, scale: f32);

    // ---- scrolling and input ----
    fn scroll_by(&mut self, dx: f32, dy: f32);
    fn scroll_to(&mut self, x: f32, y: f32);
    fn handle_input(&mut self, ev: &InputEvent) -> InputOutcome;

    /// Drive the engine one step: run expired timers, drain network and paint
    /// results, return what happened. Must not block.
    fn pump(&mut self) -> Vec<NavEvent>;

    /// True while work is pending, so the shell can throttle its timer.
    fn has_pending_work(&self) -> bool;

    // ---- output ----
    fn snapshot(&mut self, target: FrameTarget) -> Result<FrameInfo>;
    fn stats(&self) -> EngineStats;
    fn page_info(&self) -> PageInfo;

    /// Evaluate script in the page realm (automation + console). WebKit forwards
    /// to `evaluateJavaScript:`; native evaluates inside `frits-js`.
    fn evaluate(&mut self, source: &str) -> Result<String>;

    /// Downcast hook for backend extras (e.g. the `WKWebView` pointer the shell
    /// needs for native context menus and full-screen video).
    fn as_any(&self) -> &dyn std::any::Any;
}

/// Build a [`LoadRequest`] with sane defaults for a viewport.
pub fn request_for(url: &str, width: f32, height: f32) -> LoadRequest {
    LoadRequest::new(url, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_vec_blank_detection() {
        let mut px = PixelVec::blank(4, 4, 1.0);
        assert!(!px.is_non_blank(0.01));
        px.rgba[0] = 255;
        assert!(px.is_non_blank(0.01));
        assert_eq!(px.pixel(0, 0)[0], 255);
        px.fill([1, 2, 3, 4]);
        assert_eq!(px.pixel(3, 3), [1, 2, 3, 4]);
        assert!(!px.is_non_blank(0.5));
    }

    #[test]
    fn a_frame_laid_on_white_gives_white_only_what_the_texel_left_uncovered() {
        let mut px = PixelVec::blank(2, 1, 1.0);
        // Premultiplied half-covered red: it holds 128 of 255 red, and the other half is the
        // white nothing covered, so what reaches the paper is red at full strength.
        px.rgba[0..4].copy_from_slice(&[128, 0, 0, 128]);
        // Opaque blue is already finished and stays itself.
        px.rgba[4..8].copy_from_slice(&[0, 0, 255, 255]);

        let out = px.onto_white();

        assert_eq!(out.len(), 8, "one run per pixel, alpha and all");
        assert_eq!(&out[0..4], &[255, 127, 127, 255], "red over white");
        assert_eq!(&out[4..8], &[0, 0, 255, 255], "opaque is left alone");
        assert!(
            out[3..].iter().step_by(4).all(|c| *c == 255),
            "the finished picture is opaque, as a PNG on white must be"
        );
    }

    #[test]
    fn a_blank_frame_is_white_and_an_empty_one_is_still_empty() {
        let white = PixelVec::blank(2, 1, 1.0).onto_white();
        assert_eq!(white, vec![255; 8], "nothing painted reads as the canvas");
        assert!(
            PixelVec::blank(0, 0, 1.0).onto_white().is_empty(),
            "no pixels, no bytes"
        );
    }

    #[test]
    fn stats_and_caps_helpers() {
        let s = EngineStats {
            parse_ms: 1.0,
            layout_ms: 2.5,
            ..EngineStats::default()
        };
        assert!((s.render_ms() - 3.5).abs() < 1e-9);
        assert_eq!(s.timings().len(), 7);
        assert_eq!(s.layout_stats().micro, 2500);
        let caps = EngineCapabilities::native();
        assert_eq!(caps.score().1, caps.rows().len());
        assert!(!caps.media_mse, "native must not claim MSE");
        let wk = EngineCapabilities::webkit();
        assert!(wk.media_mse && wk.media_drm && wk.webgl);
    }

    #[test]
    fn errors_display_and_requests() {
        assert_eq!(
            EngineError::Network("dns".into()).to_string(),
            "network error: dns"
        );
        let r = request_for("https://tweakers.net", 1280.0, 800.0);
        assert_eq!(r.scale, 2.0);
        assert!(r.user_agent.contains("Frits"));
    }
}
