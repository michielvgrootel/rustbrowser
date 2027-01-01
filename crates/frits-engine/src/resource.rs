//! What the page has fetched: stylesheets, decoded images, and resource hints.
//!
//! These arrive asynchronously, so the store is also the bookkeeping that stops
//! the engine asking twice: every URL is in exactly one of four states —
//! **held**, **pending**, **failed**, or **none of the above** — and only the
//! last one is worth a request. That set difference is what
//! [`Resources::want_sheet`], [`Resources::want_image`], and the crate-private hint queries answer,
//! and it is why
//! a page whose stylesheet 404s stays quiet instead of refetching it on every
//! pump.
//!
//! Stylesheets are held as *text*, not parsed: the cascade owns parsing, and a
//! sheet whose `@media` stops matching must not have to be re-fetched to be read
//! again. Images are held as [`ImageBits`] — decoded RGBA behind an `Arc`, which
//! is what [`frits_core::paint::PaintItem::Image`] wants and what lets the same
//! favicon used twelve times cost one allocation.
//!
//! Only images carry a budget. Explicitly eager or high-priority pictures are
//! retained for the first frame; other eviction is FIFO by insertion rather
//! than LRU, so the oldest lazy picture is the predictable one to drop.

use frits_core::paint::ImageBits;
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;

/// Decode an encoded image into the RGBA a display list draws.
///
/// Runs on the fetch thread, never the pump thread: decoding a 4000×3000 JPEG
/// costs tens of milliseconds, and `pump` has a frame budget to keep.
pub fn decode_image(bytes: &[u8], src: &str) -> Result<Arc<ImageBits>, String> {
    if bytes.is_empty() {
        return Err(format!("{src}: empty body"));
    }
    if crate::svg::is_svg(bytes, src) {
        return crate::svg::decode(bytes, src);
    }
    let rgba = image::load_from_memory(bytes)
        .map_err(|e| format!("{src}: {e}"))?
        .to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    if width == 0 || height == 0 {
        return Err(format!("{src}: zero-sized image"));
    }
    Ok(Arc::new(ImageBits {
        width,
        height,
        raster_scale: 1,
        rgba: Arc::new(rgba.into_raw()),
        src: src.to_string(),
        current_color: None,
    }))
}

/// How many decoded image bytes to hold before the oldest go.
pub const DEFAULT_IMAGE_BUDGET: usize = 64 << 20;

/// The fetched-but-not-yet-painted half of a page.
#[derive(Debug)]
pub struct Resources {
    /// Resolved URL → sheet text.
    sheets: FxHashMap<String, String>,
    images: FxHashMap<String, Arc<ImageBits>>,
    /// Image insertion order, for FIFO eviction.
    order: Vec<String>,
    pending_sheets: FxHashSet<String>,
    pending_images: FxHashSet<String>,
    pending_hints: FxHashSet<String>,
    done_hints: FxHashSet<String>,
    failed_hints: FxHashSet<String>,
    failed_sheets: FxHashSet<String>,
    failed_images: FxHashSet<String>,
    image_bytes: usize,
    image_budget: usize,
    /// Explicitly eager or high-priority pictures retained during eviction.
    protected_images: FxHashSet<String>,
    /// Payload bytes of everything that came through here, decoded or not.
    pub bytes: usize,
    /// Images decoded, including ones eviction has since dropped.
    pub decoded: usize,
}

impl Default for Resources {
    fn default() -> Self {
        Self::new(DEFAULT_IMAGE_BUDGET)
    }
}

impl Resources {
    pub fn new(image_budget: usize) -> Resources {
        Resources {
            sheets: FxHashMap::default(),
            images: FxHashMap::default(),
            order: Vec::new(),
            pending_sheets: FxHashSet::default(),
            pending_images: FxHashSet::default(),
            pending_hints: FxHashSet::default(),
            done_hints: FxHashSet::default(),
            failed_hints: FxHashSet::default(),
            failed_sheets: FxHashSet::default(),
            failed_images: FxHashSet::default(),
            image_bytes: 0,
            image_budget,
            protected_images: FxHashSet::default(),
            bytes: 0,
            decoded: 0,
        }
    }

    // ---- stylesheets ----

    /// Sheet text, if we have it.
    pub fn sheet(&self, url: &str) -> Option<&str> {
        self.sheets.get(url).map(|s| s.as_str())
    }

    pub fn sheet_count(&self) -> usize {
        self.sheets.len()
    }

    pub fn failed_sheet_count(&self) -> usize {
        self.failed_sheets.len()
    }

    /// Is a request for `url` worth making? No once it is held, in flight, or
    /// already known to have failed.
    pub fn want_sheet(&self, url: &str) -> bool {
        !self.sheets.contains_key(url)
            && !self.pending_sheets.contains(url)
            && !self.failed_sheets.contains(url)
    }

    /// Claim `url` before spawning its request.
    pub fn mark_sheet_pending(&mut self, url: &str) {
        self.pending_sheets.insert(url.to_string());
    }

    /// Take a fetched sheet; false when it changed nothing.
    pub fn put_sheet(&mut self, url: &str, text: String) -> bool {
        self.pending_sheets.remove(url);
        self.failed_sheets.remove(url);
        self.bytes += text.len();
        if self.sheets.get(url).is_some_and(|old| *old == text) {
            return false;
        }
        self.sheets.insert(url.to_string(), text);
        true
    }

    /// Remember a failure so the next restyle does not ask again.
    pub fn fail_sheet(&mut self, url: &str) {
        self.pending_sheets.remove(url);
        self.failed_sheets.insert(url.to_string());
    }

    // ---- resource hints ----

    /// Resource hints have their own identity because a DNS lookup and an HTTP fetch for the
    /// same address are different operations. The key includes the hint kind at the engine boundary.
    pub(crate) fn want_hint(&self, key: &str) -> bool {
        !self.pending_hints.contains(key)
            && !self.done_hints.contains(key)
            && !self.failed_hints.contains(key)
    }

    pub(crate) fn mark_hint_pending(&mut self, key: &str) {
        self.pending_hints.insert(key.to_string());
    }

    pub(crate) fn finish_hint(&mut self, key: &str) {
        self.pending_hints.remove(key);
        self.failed_hints.remove(key);
        self.done_hints.insert(key.to_string());
    }

    pub(crate) fn fail_hint(&mut self, key: &str) {
        self.pending_hints.remove(key);
        self.done_hints.remove(key);
        self.failed_hints.insert(key.to_string());
    }
}

impl Resources {
    // ---- images ----

    pub fn image(&self, url: &str) -> Option<Arc<ImageBits>> {
        self.images.get(url).cloned()
    }

    pub fn image_count(&self) -> usize {
        self.images.len()
    }

    pub fn image_bytes(&self) -> usize {
        self.image_bytes
    }

    pub fn want_image(&self, url: &str) -> bool {
        !self.images.contains_key(url)
            && !self.pending_images.contains(url)
            && !self.failed_images.contains(url)
    }

    pub fn mark_image_pending(&mut self, url: &str) {
        self.pending_images.insert(url.to_string());
    }

    pub fn image_pending(&self, url: &str) -> bool {
        self.pending_images.contains(url)
    }

    pub fn image_failed(&self, url: &str) -> bool {
        self.failed_images.contains(url)
    }

    /// Take a decoded image, evicting the oldest unprotected image until the
    /// budget holds again.
    pub fn put_image(&mut self, bits: Arc<ImageBits>) {
        self.put_image_inner(bits, false);
    }

    /// The engine marks pictures the document explicitly asked to load eagerly
    /// or at high priority; they must survive to the first painted frame.
    pub(crate) fn put_image_with_priority(&mut self, bits: Arc<ImageBits>, preserve: bool) {
        self.put_image_inner(bits, preserve);
    }

    fn put_image_inner(&mut self, bits: Arc<ImageBits>, preserve: bool) {
        let url = bits.src.clone();
        self.pending_images.remove(&url);
        self.failed_images.remove(&url);
        self.decoded += 1;
        if preserve {
            self.protected_images.insert(url.clone());
        }
        if self.images.insert(url.clone(), bits).is_none() {
            self.order.push(url);
        }
        self.recount();
        while self.image_bytes > self.image_budget {
            let Some(index) = self
                .order
                .iter()
                .position(|url| !self.protected_images.contains(url))
            else {
                break;
            };
            let oldest = self.order.remove(index);
            self.images.remove(&oldest);
            self.recount();
        }
    }

    pub fn fail_image(&mut self, url: &str) {
        self.pending_images.remove(url);
        self.failed_images.insert(url.to_string());
    }

    /// The byte total is derived, so an eviction can never drift from the map.
    fn recount(&mut self) {
        self.image_bytes = self.images.values().map(|b| b.rgba.len()).sum();
    }

    /// A navigation abandons the old page's in-flight subresources: their replies
    /// get dropped by generation, so nothing may stay marked pending.
    pub fn forget_pending(&mut self) {
        self.pending_sheets.clear();
        self.pending_images.clear();
        self.pending_hints.clear();
        self.done_hints.clear();
        self.failed_hints.clear();
        // Priority belongs to the document that requested it; a cached image
        // from the old document must not remain privileged forever.
        self.protected_images.clear();
    }

    /// The "clear browsing data" path for this page's fetched state.
    pub fn clear(&mut self) {
        self.sheets.clear();
        self.images.clear();
        self.order.clear();
        self.protected_images.clear();
        self.pending_sheets.clear();
        self.pending_images.clear();
        self.pending_hints.clear();
        self.done_hints.clear();
        self.failed_hints.clear();
        self.failed_sheets.clear();
        self.failed_images.clear();
        self.image_bytes = 0;
    }
}

/// An encoded RGBA PNG, for tests that need bytes a real decoder accepts.
#[cfg(test)]
fn png(w: u32, h: u32) -> Vec<u8> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    let pixels = [10u8, 20, 30, 255].repeat((w * h) as usize);
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(&pixels, w, h, image::ColorType::Rgba8.into())
        .expect("encoding a buffer we control");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(src: &str, w: u32, h: u32) -> Arc<ImageBits> {
        Arc::new(ImageBits {
            width: w,
            height: h,
            raster_scale: 1,
            rgba: Arc::new(vec![0; (w as usize) * (h as usize) * 4]),
            src: src.to_string(),
            current_color: None,
        })
    }

    #[test]
    fn a_url_is_requested_once_across_its_four_states() {
        let mut r = Resources::default();
        assert!(r.want_sheet("a.css"));
        r.mark_sheet_pending("a.css");
        assert!(
            !r.want_sheet("a.css"),
            "in flight is not worth another request"
        );
        assert!(r.put_sheet("a.css", "p{}".into()));
        assert!(!r.want_sheet("a.css"), "held is not worth a request");
        assert!(
            !r.put_sheet("a.css", "p{}".into()),
            "the same text changed nothing"
        );
        assert!(r.want_sheet("b.css"));
        r.fail_sheet("b.css");
        assert!(!r.want_sheet("b.css"), "a failed sheet stays failed");
        assert_eq!(r.failed_sheet_count(), 1);
        assert!(
            r.put_sheet("b.css", "q{}".into()),
            "a reload can still replace it"
        );
        assert_eq!(r.sheet_count(), 2);
    }

    #[test]
    fn the_image_budget_evicts_the_oldest_first() {
        // 4 bytes a pixel, so a 32x32 image is 4096 of them and a 16x16 is 1024.
        let mut r = Resources::new(5200);
        r.put_image(bits("old.png", 32, 32));
        assert_eq!(r.image_bytes(), 4096);
        r.put_image(bits("new.png", 16, 16));
        assert!(r.image("old.png").is_some(), "both fit");
        r.put_image(bits("next.png", 32, 32));
        assert!(r.image("old.png").is_none(), "the oldest went");
        assert!(r.image("next.png").is_some());
        assert!(r.image_bytes() <= 5200);
        assert_eq!(r.decoded, 3, "decoded counts what we saw, not what we hold");
    }

    #[test]
    fn eager_images_survive_lazy_eviction() {
        let mut r = Resources::new(9000);
        r.put_image_with_priority(bits("eager.png", 32, 32), true);
        r.put_image(bits("lazy.png", 32, 32));
        r.put_image(bits("new.png", 32, 32));
        assert!(r.image("eager.png").is_some(), "the eager picture stays");
        assert!(r.image("lazy.png").is_none(), "the older lazy picture goes");
        assert!(r.image("new.png").is_some());
        assert_eq!(r.image_bytes(), 8192);
    }

    #[test]
    fn a_replaced_image_does_not_double_count_its_slot() {
        let mut r = Resources::default();
        r.put_image(bits("a.png", 4, 4));
        r.put_image(bits("a.png", 4, 4));
        assert_eq!(r.image_count(), 1);
        assert_eq!(r.order.len(), 1);
        assert_eq!(r.image_bytes(), 64);
    }

    #[test]
    fn navigation_clears_pending_but_keeps_the_cache() {
        let mut r = Resources::default();
        r.put_sheet("k.css", "a{}".into());
        r.mark_sheet_pending("g.css");
        r.mark_image_pending("g.png");
        r.forget_pending();
        assert_eq!(
            r.sheet("k.css"),
            Some("a{}"),
            "revisiting should stay cheap"
        );
        assert!(
            r.want_sheet("g.css") && r.want_image("g.png"),
            "a new page may ask"
        );
        r.clear();
        assert_eq!(r.sheet_count(), 0);
        assert_eq!(r.image_count(), 0);
    }

    #[test]
    fn decoding_goes_from_encoded_to_rgba() {
        let bytes = png(2, 3);
        let img = decode_image(&bytes, "t.png").expect("a png we made ourselves");
        assert_eq!((img.width, img.height), (2, 3));
        assert_eq!(img.src, "t.png");
        assert_eq!(img.rgba.len(), 2 * 3 * 4);
        assert!(decode_image(b"not an image", "x.png").is_err());
        assert!(decode_image(b"", "x.png").is_err());
    }
}
