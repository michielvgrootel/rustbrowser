//! frits-core — shared vocabulary types for the Frits engine.
//!
//! Every pipeline stage (`frits-net` -> `frits-html` -> `frits-css` -> `frits-js` ->
//! `frits-layout` -> `frits-paint`) speaks the types in this crate, and so do the
//! pluggable backends (`frits-webkit` and the native `frits-engine` pipeline).
//! Keeping them here is what makes the engine modular: no stage depends on
//! another stage's internals, only on these types plus [`EngineBackend`].

pub mod color;
pub mod dom;
pub mod engine;
pub mod geometry;
pub mod layout;
pub mod paint;
pub mod style;

pub use color::Color;
pub use dom::{Document, NodeId, NodeKind, Quirks};
pub use engine::{
    ConsoleLevel, EngineBackend, EngineCapabilities, EngineError, EngineStats, FrameInfo,
    FrameTarget, InputEvent, InputOutcome, LoadReason, LoadRequest, Modifiers, NavEvent, PageInfo,
    PixelVec, Result,
};
pub use geometry::{Edges, Pt, Rect, Sz};
pub use layout::{BoxKind, LayoutBox, LayoutStats, LayoutTree, LineBox};
pub use paint::{Atlas, Clip, DisplayList, GlyphQuad, ImageBits, PaintItem, TextRun};
pub use style::{ComputedStyle, Display, Length, Position, ResolveCtx};

/// Interned string handle. Tags and attribute names are compared far more often
/// than they are created, so the DOM stores `u32` ids and only the document
/// owns the text.
pub type Atom = u32;

/// Which engine implementation a tab is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EngineKind {
    /// The native Frits pipeline implemented by the `frits-*` crates.
    Native,
    /// Apple's engine, driven through `WKWebView` (see `frits-webkit`).
    WebKit,
}

impl EngineKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EngineKind::Native => "native",
            EngineKind::WebKit => "webkit",
        }
    }

    pub fn parse(s: &str) -> Option<EngineKind> {
        match s.to_ascii_lowercase().as_str() {
            "native" | "frits" => Some(EngineKind::Native),
            "webkit" | "system" | "wk" => Some(EngineKind::WebKit),
            _ => None,
        }
    }
}

impl std::fmt::Display for EngineKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Device pixel ratio. Retina displays report 2.0.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Scale(pub f32);

impl Scale {
    #[inline]
    pub fn to_dev(self, css_px: f32) -> f32 {
        css_px * self.0
    }
    #[inline]
    pub fn from_dev(self, dev_px: f32) -> f32 {
        dev_px / self.0
    }
}

/// Sent to every origin. The native engine does not masquerade as Chrome: it
/// reports itself, which makes it easy to see where a site gates on the UA.
pub const DEFAULT_USER_AGENT: &str = concat!(
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 ",
    "(KHTML, like Gecko) Frits/0.1 Safari/605.1.15"
);

/// Version marker of the UA stylesheet shipped inside `frits-css`. It goes up when a rule of that
/// sheet changes what a page looks like, so that a picture that came out different can be blamed
/// on the sheet rather than on the page.
///
/// `frits-ua-4` gave the table family and the block-level HTML elements their `display`, which had been
/// left to the initial value — the sheet's own doc in `frits-css` says what that cost a page before.
/// `frits-ua-5` is HTML's own presentation of a table: the cell's `padding: 1px`, the header's
/// `font-weight: bold` and the row's `vertical-align: middle` (§HTML15.3.8). The last of those is the one
/// that moves the words of every table on the page — cells centre in their row, as they do in a browser,
/// instead of standing on one baseline as CSS's initial value would have them.
/// `frits-ua-6` gives forms the browser's zero top margin instead of paragraph margins.
/// `frits-ua-7` gives MathML and its `mspace` element their inline-level presentation.
pub const UA_SHEET_VERSION: &str = "frits-ua-7";

/// Default viewport used by the CLI when the caller does not pass one.
pub const DEFAULT_VIEWPORT: (f32, f32) = (1280.0, 800.0);

impl EngineCapabilities {
    /// Honest picture of the native engine: real HTML5, cascade, flex/grid,
    /// shaping and Metal raster; a small JS interpreter; no MSE/EME/WebGL.
    pub fn native() -> Self {
        Self {
            html5_parser: true,
            css_cascade: true,
            css_flexbox: true,
            css_grid: true,
            text_shaping: true,
            images: true,
            gpu_raster: true,
            javascript: true,
            dom_events: true,
            forms: false,
            cookies: true,
            http_cache: true,
            compressed_http: true,
            media_video: false,
            media_mse: false,
            media_drm: false,
            webgl: false,
            webaudio: false,
            webgpu: false,
            wasm: false,
            service_workers: false,
            accessibility: false,
            devtools: true,
            notes: &[
                "JavaScript is FritsJS, a tree-walking interpreter: DOM APIs, events, fetch, \
                 timers, JSON and localStorage; no classes, proxies or typed arrays.",
                "No WebGL or WebAudio, so map- and audio-heavy sites stay partially broken.",
                "No MSE or EME: adaptive streaming and DRM video cannot work here by design.",
                "Form controls render and take focus but do not submit.",
            ],
        }
    }

    /// Apple's engine as delivered by `WKWebView`.
    pub fn webkit() -> Self {
        Self {
            html5_parser: true,
            css_cascade: true,
            css_flexbox: true,
            css_grid: true,
            text_shaping: true,
            images: true,
            gpu_raster: true,
            javascript: true,
            dom_events: true,
            forms: true,
            cookies: true,
            http_cache: true,
            compressed_http: true,
            media_video: true,
            media_mse: true,
            media_drm: true,
            webgl: true,
            webaudio: true,
            webgpu: true,
            wasm: true,
            service_workers: true,
            accessibility: true,
            devtools: true,
            notes: &[
                "Rendered by WebKit in its own processes; our shell supplies the UI, tabs, \
                 profiles and the per-tab engine choice.",
                "Per-stage timings come from WebKit's own telemetry where available and stay \
                 blank where it does not expose them.",
            ],
        }
    }

    /// Static profile for a backend kind.
    pub fn for_kind(kind: EngineKind) -> Self {
        match kind {
            EngineKind::Native => Self::native(),
            EngineKind::WebKit => Self::webkit(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_kind_roundtrip() {
        assert_eq!(EngineKind::parse("WebKit"), Some(EngineKind::WebKit));
        assert_eq!(EngineKind::parse("frits"), Some(EngineKind::Native));
        assert_eq!(EngineKind::parse("blink"), None);
        assert_eq!(EngineKind::Native.to_string(), "native");
        assert_eq!(
            EngineCapabilities::for_kind(EngineKind::WebKit).score().0,
            23
        );
        assert_eq!(EngineCapabilities::native().score().1, 23);
    }

    #[test]
    fn user_agent_identifies_frits() {
        assert!(DEFAULT_USER_AGENT.contains("Frits/0.1"));
        assert!(DEFAULT_USER_AGENT.starts_with("Mozilla/5.0 (Macintosh"));
        assert_eq!(UA_SHEET_VERSION, "frits-ua-7");
    }
}
