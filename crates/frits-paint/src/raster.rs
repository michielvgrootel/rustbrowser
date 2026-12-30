//! The software rasteriser: one display list, walked in order, turned into pixels.
//!
//! Nothing here knows what a box is. [`render`] takes a [`DisplayList`] — whose one
//! promise is that an item comes after another exactly when it paints over it — and
//! draws `items` in sequence onto a premultiplied RGBA buffer, so the picture this
//! produces is the picture the layout and paint-order code meant: what a click
//! answers to at a pixel is what was drawn last over it.
//!
//! # How it draws
//!
//! Every item is one pass over the device pixels of its own bounds, and each pixel
//! takes its coverage from a 4×4 grid of samples inside itself (`SUB` below). That is
//! uniform enough to antialias a rounded corner, a dashed border and a slanted rule
//! with the same handful of lines, and slow enough not to want a GPU for a real page
//! — which is the trade this rasteriser exists to make: a picture a GPU backend can
//! be checked against, produced with no GPU work at all. A plain rectangle with no
//! rounded corner skips the sampling and takes its coverage analytically from the
//! area it overlaps, which is what most of a page is.
//!
//! * Fills, gradients, borders, shadows and rules are all one masked blend: a
//!   coverage function times the item's colour, composited source-over.
//! * [`PaintItem::PushClip`] bounds what follows it: the clip stack is tested per
//!   sample, so a rounded clip cuts a rounded hole rather than its bounding box.
//! * [`PaintItem::PushTextClip`] bounds what follows it by a shape that is not a rectangle: the
//!   glyph sheet's own coverage is read back out as a mask of one byte per device pixel, and every
//!   item inside the scope is multiplied by it. That is all a `background-clip: text` background
//!   turns out to need — the fill, gradient or tiling is the one it already knows how to draw. Each
//!   letter is read through the clip its own word was reached inside, which the quad carries, so the
//!   lines a scroll port has rolled away lend no shape to a background spliced over the port.
//! * [`PaintItem::PushOpacity`] redirects what follows into a scratch buffer of the
//!   same size and composites that buffer back at the group's alpha, which is the
//!   only way a group fades as one unit — children inside it must not darken each
//!   other through the group's transparency.
//! * [`PaintItem::PushTransform`] redirects what follows into a scratch buffer the same way and
//!   composites it back carried through the box's matrix: every device pixel of the frame is
//!   walked back through the plane's map, and the group's own colour lands where the map puts
//!   it. The clips an ancestor opened are held aside while the group is drawn and cut the
//!   warped sheet where it lands, so a transformed subtree turns, scales or slides as one
//!   piece without escaping the ground it lands on. That is the whole of what a `transform`
//!   asks of a painter — one sheet, carried — and it is why a transformed subtree turns,
//!   scales or slides as one piece.
//! * [`PaintItem::PushFixed`] moves what follows onto the frame's own ground: the scroll offset
//!   this frame sits at is not subtracted from it, which is all a background pinned to the window
//!   has ever asked of a rasteriser.
//! * Glyph and image items are sampled blits: they carry their own coverage or their
//!   own pixels, so no shape of this file's making is laid over them. They are still cut by the
//!   clips around them and by the letters of a [`PaintItem::PushTextClip`], since nothing inside
//!   that scope reaches the frame further than the letters it was cut from reach.
//!
//! # What is approximate
//!
//! Shadow blur is a linear falloff over `blur` rather than a Gaussian; a shadow of letters is
//! softened by the mean of the sheet's own texels within half its radius — a box rather than a
//! Gaussian, and reaching eight texels at most, so a very soft one is as soft as eight; the four
//! bevelled border styles are two-tone shading of the specified colour instead of the
//! lightening and darkening of the used one; dashed and dotted dash lengths are 3×
//! and 1× the edge width, for a rule as for an edge; and a wavy rule is a sine one
//! thickness high, the shape CSS leaves to the implementation. A background cut to
//! letters is cut by one byte per device pixel — the glyph sheet's own coverage for that
//! pixel — rather than by a glyph's outline at the sample's own position, which is the same
//! reading the word itself is drawn with. A transformed plane is resampled as one sheet — a
//! slanted edge lands soft over the bilinear tap rather than over the supersampled shape it
//! was drawn from. None of that moves an
//! item in the paint order, and each is noted again where it is drawn.

use frits_core::color::Color;
use frits_core::geometry::{Pt, Rect, Sz};
use frits_core::paint::{
    Atlas, Clip, DisplayList, GlyphQuad, ImageBits, ImageInstance, MaskQuad, PaintItem, TextRun,
};
use frits_core::style::{BgRepeat, BorderStyle, Corners, DecoStyle, RepeatAxis, ShadowPx};
use rustc_hash::FxHashMap;
use std::sync::Arc;

/// Samples per axis inside one device pixel.
const SUB: usize = 4;
/// One device pixel's worth of samples, for turning a hit count into a coverage.
const SUB_AREA: f32 = (SUB * SUB) as f32;

/// One frame: straight-alpha RGBA8, row-major from the top left.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    /// The four bytes of one pixel, `x`/`y` counted in the frame's own pixels.
    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        ]
    }
}

/// Paint a frame at the layer's origin, one device pixel per CSS pixel.
pub fn render(dl: &DisplayList, width: u32, height: u32) -> Frame {
    render_scaled(dl, Pt::ZERO, width, height, 1.0)
}

/// Paint the region of `dl`'s layer that starts at `origin` — in CSS pixels — at
/// `scale` device pixels per CSS pixel, without averaging the result down.
///
/// The returned frame is `ceil(width * scale)` by `ceil(height * scale)`. This is
/// the representation a high-DPI view needs: its logical CSS size can be kept
/// separately while every device pixel remains available to AppKit.
pub fn render_device(dl: &DisplayList, origin: Pt, width: u32, height: u32, scale: f32) -> Frame {
    let (buffer, device_width, device_height, _) = paint_device(dl, origin, width, height, scale);
    // The buffer is already on the device grid. A scale of one makes the final
    // conversion straighten alpha without combining neighbouring pixels.
    buffer.into_frame(device_width, device_height, 1.0)
}

/// Paint the region of `dl`'s layer that starts at `origin` — in CSS pixels — and
/// measures `width` × `height` of them, at `scale` device pixels per CSS pixel.
///
/// The frame that comes back is `width` × `height` whatever the scale: drawing
/// happens on the finer grid and is averaged down, which is what makes a `scale`
/// above 1 an antialiasing choice rather than a different picture. `origin` is the
/// scroll offset — the list is written in layer space, so scrolling is decided here
/// and nowhere earlier.
pub fn render_scaled(dl: &DisplayList, origin: Pt, width: u32, height: u32, scale: f32) -> Frame {
    let (buffer, _, _, scale) = paint_device(dl, origin, width, height, scale);
    buffer.into_frame(width, height, scale)
}

/// Rasterise once on the device grid and return the buffer before either
/// representation is chosen. Keeping this shared prevents the CPU fallback and
/// the CSS-sized snapshot path from drifting into different paint semantics.
fn paint_device(
    dl: &DisplayList,
    origin: Pt,
    width: u32,
    height: u32,
    scale: f32,
) -> (Buf, u32, u32, f32) {
    let scale = if scale.is_finite() {
        scale.clamp(0.01, 16.0)
    } else {
        1.0
    };
    let dw = ((width as f32 * scale).ceil() as u32).max(1);
    let dh = ((height as f32 * scale).ceil() as u32).max(1);
    let mut p = Painter {
        buf: Buf::new(dw, dh),
        clips: Vec::new(),
        masks: Vec::new(),
        atlas: dl.atlas.as_deref(),
        tinted: FxHashMap::default(),
        origin,
        pinned: false,
        scale,
    };
    // The frame is cleared to the canvas colour rather than painted with it: the
    // backdrop is what the layer sits on, not an item on the layer.
    p.buf.clear(dl.backdrop.to_premul_f32());
    let viewport = Rect::new(origin.x, origin.y, width as f32, height as f32);
    let visible = dl.visible(&viewport);
    p.run(&visible);
    (p.buf, dw, dh, scale)
}

/// The walk: the buffer being drawn into, the clip stack it is being drawn through,
/// and the space the list's coordinates are in.
struct Painter<'a> {
    buf: Buf,
    /// Device-space clips, innermost last.
    clips: Vec<Clip>,
    /// The letters a `background-clip: text` is cutting through, innermost last, in device space.
    /// Empty on every page that never asks for the property, which the per-pixel loops below find
    /// out for the price of one `is_empty` — see [`Painter::mask_cov`].
    masks: Vec<Mask>,
    atlas: Option<&'a Atlas>,
    /// Tinted SVG sheets are shared by all placements of the same image and colour in this frame.
    tinted: FxHashMap<(usize, Color), Arc<Vec<u8>>>,
    /// The CSS-space point this frame's top left sits on.
    origin: Pt,
    /// Whether what is being drawn now was measured from the frame rather than from the page. The
    /// one difference between the two is `origin`, which is what [`PaintItem::PushFixed`] puts the
    /// page back between: a background pinned to the window is drawn as though the frame had not
    /// moved, because that is what "pinned" means.
    pinned: bool,
    scale: f32,
}

impl<'a> Painter<'a> {
    /// Draw `items` in order. A `Push…` takes everything up to its matching `Pop…`
    /// with it: the clip stack grows for the duration, or the drawing is redirected
    /// into a group buffer that is composited back when the scope closes.
    fn run(&mut self, items: &[&PaintItem]) {
        let mut i = 0;
        while i < items.len() {
            match &items[i] {
                PaintItem::PushClip(clip) => {
                    let end = scope_end(items, i);
                    let device = self.to_device_clip(clip);
                    self.clips.push(device);
                    self.run(&items[i + 1..end]);
                    self.clips.pop();
                    i = end + 1;
                    continue;
                }
                PaintItem::PushOpacity(alpha) => {
                    let end = scope_end(items, i);
                    let (w, h) = (self.buf.w, self.buf.h);
                    let under = std::mem::replace(&mut self.buf, Buf::new(w, h));
                    self.run(&items[i + 1..end]);
                    let group = std::mem::replace(&mut self.buf, under);
                    self.buf.composite(&group, *alpha);
                    i = end + 1;
                    continue;
                }
                PaintItem::PushTransform(m) => {
                    let end = scope_end(items, i);
                    // The ground the scope opened on: the group is drawn measured from it and
                    // lands measured from the same point carried through the matrix.
                    let at = self.shift();
                    // The clips in force where the scope opened are the page's clips, not the
                    // group's: cutting the group with them before the warp would take away
                    // ink the warp carries back inside the clip, and cut the sheet in a place
                    // the landing never reaches. They are held here and cut the warped sheet
                    // where it lands instead — see [`Painter::warp`].
                    let held = std::mem::take(&mut self.clips);
                    let (w, h) = (self.buf.w, self.buf.h);
                    let under = std::mem::replace(&mut self.buf, Buf::new(w, h));
                    self.run(&items[i + 1..end]);
                    let group = std::mem::replace(&mut self.buf, under);
                    // The clips go back for the warp, which tests the sheet against them as
                    // it lands it. A matrix with no area — `scale(0)` and its kin — collapses
                    // the plane to a line of nothing: the group is drawn into its buffer and
                    // dropped, for no pixel of it can land anywhere.
                    self.clips = held;
                    if det(*m) != 0.0 {
                        self.warp(&group, *m, at);
                    }
                    i = end + 1;
                    continue;
                }
                PaintItem::PushFixed => {
                    let end = scope_end(items, i);
                    let was = std::mem::replace(&mut self.pinned, true);
                    self.run(&items[i + 1..end]);
                    self.pinned = was;
                    i = end + 1;
                    continue;
                }
                PaintItem::PushTextClip(quads) => {
                    let end = scope_end(items, i);
                    // The one clip here that is not a rectangle: the letters are read out of the
                    // glyph sheet once, as a coverage per device pixel, and everything inside pays
                    // that coverage instead of a rect test. The mask is in the frame's pixels, not
                    // in the ground an item inside is measured from, so a `PushFixed` opening in
                    // here costs it nothing — the letters stand where the page put them, and the
                    // frame's pixels are the same pixels wherever the picture inside them is from.
                    let mask = self.text_mask(quads);
                    self.masks.push(mask);
                    self.run(&items[i + 1..end]);
                    self.masks.pop();
                    i = end + 1;
                    continue;
                }
                PaintItem::PopClip
                | PaintItem::PopOpacity
                | PaintItem::PopFixed
                | PaintItem::PopTextClip
                | PaintItem::PopTransform => {
                    // Unreachable from a well-formed list: `scope_end` only hands
                    // back what sits inside an opener, so a stray close here is a
                    // producer bug rather than a pixel to decide about.
                }
                other => self.item(other),
            }
            i += 1;
        }
    }

    /// One item, already known not to open or close a scope.
    fn item(&mut self, it: &PaintItem) {
        match it {
            PaintItem::Fill { rect, color, radii } => {
                let r = self.dev(*rect);
                // `paint_rect` works its coverage out analytically, which is exact for a rectangle
                // and for nothing else; letters cut per sample, so a fill that has letters to stand
                // on goes the way of everything else and is sampled instead.
                if *radii == Corners::ZERO
                    && self.masks.is_empty()
                    && self.clips.iter().all(|c| c.radii == Corners::ZERO)
                {
                    self.paint_rect(r, *color);
                } else {
                    let radii = self.dev_radii(*radii);
                    if !self.paint_rounded_fill(r, *color, radii) {
                        self.paint(r, *color, move |x, y| f32::from(inside(x, y, r, radii)));
                    }
                }
            }
            PaintItem::Gradient {
                rect,
                radii,
                angle,
                stops,
            } => self.paint_gradient(*rect, *radii, *angle, stops),
            PaintItem::Border {
                rect,
                widths,
                styles,
                colors,
                radii,
            } => self.paint_border(*rect, *widths, *styles, *colors, *radii),
            PaintItem::Shadow {
                rect,
                radii,
                shadow,
            } => self.paint_shadow(*rect, *radii, *shadow),
            PaintItem::Line {
                from,
                to,
                width,
                color,
                style,
            } => self.paint_line(*from, *to, *width, *color, *style),
            PaintItem::Text(run) => self.paint_text(run),
            PaintItem::TextShadow { color, blur, quads } => {
                self.paint_text_shadow(*color, *blur, quads)
            }
            PaintItem::Image(img) => self.paint_image(img),
            PaintItem::Tile {
                area,
                pad,
                bits,
                origin,
                size,
                repeat,
            } => self.paint_tiled(*area, *pad, bits, *origin, *size, *repeat),
            PaintItem::PushClip(_)
            | PaintItem::PopClip
            | PaintItem::PushOpacity(_)
            | PaintItem::PopOpacity
            | PaintItem::PushFixed
            | PaintItem::PopFixed
            | PaintItem::PushTextClip(_)
            | PaintItem::PopTextClip
            | PaintItem::PushTransform(_)
            | PaintItem::PopTransform => {}
        }
    }

    // ---------------------------------------------------------------- space

    // Every item's geometry is lifted into device space once, at the top of its own
    // handler, leaving the per-pixel code arithmetic on device coordinates alone.

    /// The CSS-space point the rects being drawn now are measured from: the point this frame sits
    /// on for the page's own paint, and the layer's corner for a background pinned to the frame,
    /// which was measured from there in the first place.
    #[inline]
    fn shift(&self) -> Pt {
        if self.pinned {
            Pt::ZERO
        } else {
            self.origin
        }
    }

    /// A CSS-space rect in this frame's device space.
    #[inline]
    fn dev(&self, r: Rect) -> Rect {
        let (r, at) = (r.norm(), self.shift());
        Rect::new(
            (r.x - at.x) * self.scale,
            (r.y - at.y) * self.scale,
            r.w * self.scale,
            r.h * self.scale,
        )
    }

    #[inline]
    fn dev_len(&self, v: f32) -> f32 {
        v * self.scale
    }

    #[inline]
    fn dev_pt(&self, p: (f32, f32)) -> (f32, f32) {
        let at = self.shift();
        ((p.0 - at.x) * self.scale, (p.1 - at.y) * self.scale)
    }

    fn dev_radii(&self, c: Corners) -> Corners {
        Corners {
            tl: self.dev_len(c.tl),
            tr: self.dev_len(c.tr),
            br: self.dev_len(c.br),
            bl: self.dev_len(c.bl),
        }
    }

    fn to_device_clip(&self, c: &Clip) -> Clip {
        Clip {
            rect: self.dev(c.rect),
            radii: self.dev_radii(c.radii),
        }
    }

    /// Lay a transformed group over the buffer being drawn into: every device pixel of this
    /// buffer is walked back through the matrix into the plane the group was drawn in, and the
    /// group's own colour there — bilinearly sampled, so a slanted edge lands soft rather than
    /// stepped — is composited source-over. A group is one sheet exactly as an opacity group
    /// is; the difference is only the map between the two planes. The group was drawn measured
    /// from `at`, the point the scope opened on, and lands measured from the same point
    /// carried through the matrix.
    ///
    /// The clips in force cut the sheet here, at its landing: a clip is a statement about the
    /// ground the group composites back into, not about the plane the group was drawn in, so
    /// it is read against the destination pixel — the ink's own address on the page — rather
    /// than against the plane point the sample is taken from. The scope that called this held
    /// the clips its ancestors opened aside while the group was drawn, which is what lets a
    /// transformed group neither escape its ancestors' clips nor lose ink the warp carries
    /// back inside them.
    fn warp(&mut self, group: &Buf, m: [f32; 6], at: Pt) {
        let scale = self.scale;
        let (a, b, c, d, tx, ty) = (m[0], m[1], m[2], m[3], m[4], m[5]);
        // A group pixel `s` was drawn at `(p - at) * scale` for a plane point `p`, and the
        // transformed point lands at `(M·p - at) * scale`, which is `s` carried through the
        // linear part of the matrix plus one shift.
        let bx = scale * (a * at.x + c * at.y + tx - at.x);
        let by = scale * (b * at.x + d * at.y + ty - at.y);
        let det = a * d - b * c;
        // Where the group can land: its own four corners carried through the map, and the box
        // around them — a matrix only ever moves a rect's corners, and never beyond the hull
        // of them.
        let gw = group.w as f32;
        let gh = group.h as f32;
        let map = |x: f32, y: f32| (a * x + c * y + bx, b * x + d * y + by);
        let mut lo = map(0.0, 0.0);
        let mut hi = lo;
        for (x, y) in [(gw, 0.0), (0.0, gh), (gw, gh)] {
            let p = map(x, y);
            lo = (lo.0.min(p.0), lo.1.min(p.1));
            hi = (hi.0.max(p.0), hi.1.max(p.1));
        }
        let (w, h) = (self.buf.w, self.buf.h);
        let x0 = (lo.0.max(0.0).floor() as u32).min(w);
        let y0 = (lo.1.max(0.0).floor() as u32).min(h);
        let x1 = (hi.0.ceil().max(0.0) as u32).min(w);
        let y1 = (hi.1.ceil().max(0.0) as u32).min(h);
        // One test that the stack is empty rather than a clip lookup per pixel, for a page
        // that never opened a clip above a plane — which is most of them.
        let cut = !self.clips.is_empty();
        for fy in y0..y1 {
            for fx in x0..x1 {
                // The destination pixel's centre, walked back through the map into the plane.
                let dx = (fx as f32 + 0.5) - bx;
                let dy = (fy as f32 + 0.5) - by;
                let sx = (d * dx - c * dy) / det;
                let sy = (a * dy - b * dx) / det;
                let s = sample(group, sx, sy);
                if s == [0.0; 4] {
                    continue;
                }
                if cut && !self.inside(fx as f32 + 0.5, fy as f32 + 0.5) {
                    continue;
                }
                self.buf.blend(fx, fy, s);
            }
        }
    }

    /// The rows and columns the frame has to visit for a device-space rect: its own
    /// bounds cut down to every live clip, then to the buffer. `None` means no pixel
    /// of this item can be seen.
    fn span(&self, device: Rect) -> Option<(u32, u32, u32, u32)> {
        let mut r = device.norm();
        if r.is_empty() {
            return None;
        }
        for c in &self.clips {
            r = r.intersect(&c.rect)?;
        }
        // Letters bound what is drawn under them as surely as a clip does, and usually far more
        // tightly: the box around a line of words is a small part of the box a background was cut
        // from, so everything inside the scope gets to skip the rest of it.
        for m in &self.masks {
            r = r.intersect(&m.rect)?;
        }
        let x0 = r.x.floor().max(0.0) as u32;
        let y0 = r.y.floor().max(0.0) as u32;
        let x1 = r.right().ceil().min(self.buf.w as f32) as u32;
        let y1 = r.bottom().ceil().min(self.buf.h as f32) as u32;
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        Some((x0, y0, x1, y1))
    }

    /// Whether a device point survives the whole clip stack. Tested per sample by
    /// [`Painter::paint`], which is what lets a rounded clip round.
    #[inline]
    fn inside(&self, x: f32, y: f32) -> bool {
        self.clips.iter().all(|c| inside(x, y, c.rect, c.radii))
    }

    /// How much of a device point the letters around it let through: every mask in force multiplied
    /// together, or all of the point when nothing is cutting — which is the answer the whole of a
    /// page that never asked for `background-clip: text` gives, for the price of one test that a
    /// `Vec` is empty rather than a lookup per sample.
    #[inline]
    fn mask_cov(&self, x: f32, y: f32) -> f32 {
        if self.masks.is_empty() {
            return 1.0;
        }
        self.masks.iter().fold(1.0f32, |acc, m| acc * m.cov(x, y))
    }

    /// The device box one letter of a [`PaintItem::PushTextClip`] covers: its `dst`, cut by the clip
    /// the word was reached inside. `None` is a letter with nothing of itself left — a line a scroll
    /// port rolled away has no shape to lend a background spliced above it, which is what the clip
    /// riding with the quad is there to say (§CSS-BG-3 §3.2, §4.1).
    #[inline]
    fn letter_box(&self, q: &MaskQuad) -> Option<Rect> {
        match q.clip {
            Some(clip) => self.dev(q.quad.dst).intersect(&self.dev(clip)),
            None => Some(self.dev(q.quad.dst)),
        }
    }

    /// The cover a [`PaintItem::PushTextClip`] asks for: the glyph sheet's own alpha, read back out
    /// at every device pixel the `quads` reach and kept as one byte each.
    ///
    /// Nothing is drawn to make it and nothing is approximated. A glyph's edge in the sheet is
    /// already antialiased and already measured in device pixels — it is what the words themselves
    /// are blitted from — so reading it back cuts a background to the very edge the letters have
    /// rather than to a harder one this file would have to invent. What it does not carry is the
    /// shape of a glyph inside one pixel: a pixel of the mask is one texel of the sheet, exactly as
    /// the blit of the word itself reads it.
    ///
    /// Each letter is read through the clip the walk reached it inside, and a letter whose clip left
    /// it none has no shape to give: the lines a scroll port rolled away are not words a page shows,
    /// and a background cut above the port keeps their ink for nothing. A clip takes its share of a
    /// letter the way a square fill does — by the area of the pixel it covers — so a letter half out
    /// of sight is half cut, and not chopped along a pixel row (§CSS-BG-3 §3.2, §4.1).
    ///
    /// Only the frame's own pixels are kept. A box of words running far past the frame is a
    /// paragraph, and a buffer the size of the paragraph to answer what the frame can show would be
    /// the wrong trade: the words outside cannot be seen, and the ones straddling the edge keep the
    /// part of themselves that can.
    fn text_mask(&self, quads: &[MaskQuad]) -> Mask {
        let frame = Rect::new(0.0, 0.0, self.buf.w as f32, self.buf.h as f32);
        let mut bounds: Option<Rect> = None;
        for q in quads {
            let Some(d) = self.letter_box(q) else {
                continue;
            };
            bounds = Some(match bounds {
                Some(b) => b.union(&d),
                None => d,
            });
        }
        let Some(area) = bounds.and_then(|b| b.intersect(&frame)) else {
            return Mask::EMPTY;
        };
        let (x0, y0) = (
            area.x.floor().max(0.0) as u32,
            area.y.floor().max(0.0) as u32,
        );
        let (x1, y1) = (
            area.right().ceil().min(self.buf.w as f32) as u32,
            area.bottom().ceil().min(self.buf.h as f32) as u32,
        );
        let (w, h) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
        let mut mask = Mask {
            rect: Rect::new(x0 as f32, y0 as f32, w as f32, h as f32),
            x0,
            y0,
            w,
            h,
            alpha: vec![0u8; (w as usize) * (h as usize)],
        };
        // No sheet, no letters, and no background cut to them: the words themselves go unpainted for
        // the same reason, so the two agree on what a page with no font has.
        let Some(atlas) = self.atlas else { return mask };
        if w == 0
            || h == 0
            || atlas.width == 0
            || atlas.height == 0
            || atlas.rgba.len() < (atlas.width as usize) * (atlas.height as usize) * 4
        {
            return mask;
        }
        for q in quads {
            // `dst` is the letter's box in layer geometry and `src` the texels of it, which is the
            // same pair [`Painter::blit`] walks for a whole word and mapped the same way: nearest
            // texel, half a pixel in from the device pixel's own middle. What the word was seen
            // through comes along as `see`, so that a letter crossing the clip's edge keeps the
            // share of itself the clip leaves rather than all of it or none.
            let Some(d) = self.letter_box(q) else {
                continue;
            };
            let (s, see) = (q.quad.src.norm(), q.clip.map(|c| self.dev(c).norm()));
            if d.w <= 0.0 || d.h <= 0.0 || s.w <= 0.0 || s.h <= 0.0 {
                continue;
            }
            let Some(part) = d.intersect(&mask.rect) else {
                continue;
            };
            let (gx0, gy0) = (
                part.x.floor().max(x0 as f32) as u32,
                part.y.floor().max(y0 as f32) as u32,
            );
            let (gx1, gy1) = (
                part.right().ceil().min(x1 as f32) as u32,
                part.bottom().ceil().min(y1 as f32) as u32,
            );
            for y in gy0..gy1 {
                let fy = (y as f32 + 0.5 - d.y) / d.h;
                let tv = ((s.y + fy * s.h).clamp(0.0, s.bottom() - 1e-3).max(0.0) as u32)
                    .min(atlas.height - 1);
                for x in gx0..gx1 {
                    let fx = (x as f32 + 0.5 - d.x) / d.w;
                    let tu = ((s.x + fx * s.w).clamp(0.0, s.right() - 1e-3).max(0.0) as u32)
                        .min(atlas.width - 1);
                    // The letter's share of this pixel is further cut by the share of the pixel the
                    // clip leaves — the area, which is how a square fill and a square clip are cut,
                    // so a letter half out of sight is half cut.
                    let mut a = atlas.rgba[((tv * atlas.width + tu) * 4 + 3) as usize];
                    if a != 0 {
                        if let Some(c) = see {
                            let cov = axis_cov(x as f32, c.x, c.right())
                                * axis_cov(y as f32, c.y, c.bottom());
                            a = (a as f32 * cov).round() as u8;
                        }
                        let at = ((y - y0) * w + (x - x0)) as usize;
                        mask.alpha[at] = mask.alpha[at].saturating_add(a);
                    }
                }
            }
        }
        mask
    }

    // -------------------------------------------------------------- blending

    /// One masked blend: `mask` says how much of the device point `(x, y)` the item
    /// covers, the clip stack says how much of that may be seen, the letters of a
    /// [`PaintItem::PushTextClip`] say how much of what is left is ink, and the product is
    /// the alpha laid down. Coverage comes off the four-by-four sample grid. `bounds`
    /// is the device-space box the mask can be non-zero inside.
    fn paint(&mut self, bounds: Rect, color: Color, mask: impl Fn(f32, f32) -> f32) {
        if color.a == 0 {
            return;
        }
        let (x0, y0, x1, y1) = match self.span(bounds) {
            Some(s) => s,
            None => return,
        };
        let src = color.to_premul_f32();
        if self.masks.is_empty() && self.clips.is_empty() {
            for y in y0..y1 {
                for x in x0..x1 {
                    self.paint_samples(x, y, src, &mask);
                }
            }
            return;
        }
        let step = 1.0 / SUB as f32;
        for y in y0..y1 {
            for x in x0..x1 {
                let mut cov = 0.0f32;
                for sy in 0..SUB {
                    let py = y as f32 + (sy as f32 + 0.5) * step;
                    for sx in 0..SUB {
                        let px = x as f32 + (sx as f32 + 0.5) * step;
                        let c = mask(px, py) * self.mask_cov(px, py);
                        if c > 0.0 && self.inside(px, py) {
                            cov += c;
                        }
                    }
                }
                if cov > 0.0 {
                    let cov = (cov / SUB_AREA).min(1.0);
                    self.buf.blend(
                        x,
                        y,
                        [src[0] * cov, src[1] * cov, src[2] * cov, src[3] * cov],
                    );
                }
            }
        }
    }

    /// Sample one otherwise unclipped pixel. The full-coverage fast paths use
    /// this only at their edges, so their interior costs one blend rather than
    /// sixteen evaluations of the same shape.
    #[inline]
    fn paint_samples(&mut self, x: u32, y: u32, src: [f32; 4], mask: impl Fn(f32, f32) -> f32) {
        paint_samples_into(&mut self.buf.px, self.buf.w, x, y, y, src, mask);
    }

    /// The path a square fill under square clips takes: coverage is the area of the
    /// pixel the rectangle overlaps — exact, and no sampling at all, which is also
    /// what makes an integer-aligned fill land as exactly its own colour.
    fn paint_rect(&mut self, device: Rect, color: Color) {
        if color.a == 0 {
            return;
        }
        let (x0, y0, x1, y1) = match self.span(device) {
            Some(s) => s,
            None => return,
        };
        let src = color.to_premul_f32();
        let r = device.norm();
        for y in y0..y1 {
            let cy = axis_cov(y as f32, r.y, r.bottom());
            if cy == 0.0 {
                continue;
            }
            for x in x0..x1 {
                let cov = cy * axis_cov(x as f32, r.x, r.right());
                if cov > 0.0 {
                    self.buf.blend(
                        x,
                        y,
                        [src[0] * cov, src[1] * cov, src[2] * cov, src[3] * cov],
                    );
                }
            }
        }
    }

    /// A rounded fill whose interior is already known to be fully covered.
    /// Only pixels touching an edge or corner go through the original sampler;
    /// clipped and letter-masked fills keep the general path.
    fn paint_rounded_fill(&mut self, device: Rect, color: Color, radii: Corners) -> bool {
        if color.a == 0 || !self.masks.is_empty() || !self.clips.is_empty() {
            return false;
        }
        let r = device.norm();
        let Some((x0, y0, x1, y1)) = self.span(r) else {
            return true;
        };
        let src = color.to_premul_f32();
        for y in y0..y1 {
            for x in x0..x1 {
                if pixel_inside(x, y, r, radii) {
                    self.buf.blend(x, y, src);
                } else {
                    self.paint_samples(x, y, src, |px, py| f32::from(inside(px, py, r, radii)));
                }
            }
        }
        true
    }

    /// Every covered pixel gets a colour of its own — the shape a gradient needs,
    /// where the colour is the per-pixel part and the mask only says where it goes.
    fn paint_shaded(
        &mut self,
        bounds: Rect,
        mask: impl Fn(f32, f32) -> bool,
        shade: impl Fn(f32, f32) -> [f32; 4],
    ) {
        let (x0, y0, x1, y1) = match self.span(bounds) {
            Some(s) => s,
            None => return,
        };
        let step = 1.0 / SUB as f32;
        let unclipped = self.masks.is_empty() && self.clips.is_empty();
        for y in y0..y1 {
            for x in x0..x1 {
                let mut cov = 0.0f32;
                let mut acc = [0.0f32; 4];
                for sy in 0..SUB {
                    let py = y as f32 + (sy as f32 + 0.5) * step;
                    for sx in 0..SUB {
                        let px = x as f32 + (sx as f32 + 0.5) * step;
                        // A background cut to letters keeps the colour the gradient has at the point
                        // and loses the part of itself the letters do not stand on, so the letter's
                        // own coverage weighs the sample rather than deciding it yes or no.
                        let ink = if unclipped {
                            1.0
                        } else {
                            self.mask_cov(px, py)
                        };
                        if ink > 0.0 && mask(px, py) && (unclipped || self.inside(px, py)) {
                            let s = shade(px, py);
                            acc[0] += s[0] * ink;
                            acc[1] += s[1] * ink;
                            acc[2] += s[2] * ink;
                            acc[3] += s[3] * ink;
                            cov += ink;
                        }
                    }
                }
                if cov > 0.0 {
                    // `acc` summed one premultiplied colour per covered sample; the
                    // pixel's colour is that total over the whole grid, uncovered
                    // samples included — that is what makes a half-covered pixel half
                    // as strong rather than full strength.
                    let s = 1.0 / SUB_AREA;
                    self.buf
                        .blend(x, y, [acc[0] * s, acc[1] * s, acc[2] * s, acc[3] * s]);
                }
            }
        }
    }
}

/// The letters a background is being cut to, as one byte of coverage per device pixel
/// (§CSS-BG-3 §2.7). Made once when a [`PaintItem::PushTextClip`] opens — see
/// [`Painter::text_mask`] — because what lies inside the scope can be any of the things this file
/// knows how to draw and each of them wants the same coverage per pixel: one lookup per sample beats
/// walking the glyphs and decoding the sheet again for every item, let alone every sample.
struct Mask {
    /// The device-space box the bytes cover. [`Painter::span`] cuts everything inside the scope to
    /// it, which is what stops a page of words from visiting the pixels none of them stands on.
    rect: Rect,
    /// The frame's own first pixel of the buffer, and the buffer's own width and height.
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    /// One byte per pixel of `rect`, `w` to a row: the glyph sheet's alpha where the letters land,
    /// added together where two letters overlap.
    alpha: Vec<u8>,
}

impl Mask {
    /// Nothing to cut to. A scope with no letters in it lets nothing through, which is the answer a
    /// `background-clip: text` box with no words in it has always had to have: a background cut to
    /// nothing is a background that is not seen.
    const EMPTY: Mask = Mask {
        rect: Rect::ZERO,
        x0: 0,
        y0: 0,
        w: 0,
        h: 0,
        alpha: Vec::new(),
    };

    /// The letters' coverage of one device point: the byte of the pixel the point falls on, and
    /// nothing at all outside the box the letters reach.
    #[inline]
    fn cov(&self, x: f32, y: f32) -> f32 {
        let (ix, iy) = (
            x.floor() as i64 - self.x0 as i64,
            y.floor() as i64 - self.y0 as i64,
        );
        if ix < 0 || iy < 0 || ix >= self.w as i64 || iy >= self.h as i64 {
            return 0.0;
        }
        self.alpha[(iy as u32 * self.w + ix as u32) as usize] as f32 / 255.0
    }
}

/// The first index past the scope opened at `at`. Clips, letter masks and opacity groups share one
/// depth counter because the producer brackets them so: no scope is left open across
/// a close of the other kind.
fn scope_end(items: &[&PaintItem], at: usize) -> usize {
    let mut depth = 0usize;
    let mut i = at;
    while i < items.len() {
        match items[i] {
            PaintItem::PushClip(_)
            | PaintItem::PushOpacity(_)
            | PaintItem::PushFixed
            | PaintItem::PushTextClip(_)
            | PaintItem::PushTransform(_) => depth += 1,
            PaintItem::PopClip
            | PaintItem::PopOpacity
            | PaintItem::PopFixed
            | PaintItem::PopTextClip
            | PaintItem::PopTransform => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    items.len()
}

/// How much of the device pixel starting at `p` the span `lo..hi` overlaps.
#[inline]
fn axis_cov(p: f32, lo: f32, hi: f32) -> f32 {
    ((p + 1.0).min(hi) - p.max(lo)).clamp(0.0, 1.0)
}

/// Whether the device point is inside the rounded rectangle: a point-in-rect test,
/// then — in a corner square only — a point-in-circle one. A radius bigger than half
/// the box is squeezed down to it, the way a corner that cannot be that round still
/// has to look like one.
#[inline]
fn inside(x: f32, y: f32, r: Rect, c: Corners) -> bool {
    if !r.contains(x, y) {
        return false;
    }
    if c == Corners::ZERO {
        return true;
    }
    if r.w <= 0.0 || r.h <= 0.0 {
        return radius_distance(x, y, r, c) <= 0.0;
    }
    // Only the four corner squares need a distance test. Every other point in
    // the rectangle is on a straight edge or in its interior, so testing the
    // corner squares first avoids a square root for the overwhelming majority
    // of samples without changing the rounded shape.
    let hw = (r.w * 0.5).max(0.0);
    let hh = (r.h * 0.5).max(0.0);
    let clamp = |v: f32| v.min(hw).min(hh).max(0.0);
    let tl = clamp(c.tl);
    let tr = clamp(c.tr);
    let br = clamp(c.br);
    let bl = clamp(c.bl);
    let corner = (x < r.x + tl && y < r.y + tl)
        || (x > r.right() - tr && y < r.y + tr)
        || (x > r.right() - br && y > r.bottom() - br)
        || (x < r.x + bl && y > r.bottom() - bl);
    if !corner {
        return true;
    }
    radius_distance(x, y, r, c) <= 0.0
}

/// Whether every sample in a device pixel is inside a shape. The four corners
/// are a conservative test: if one is outside, the caller simply takes the
/// original sample path rather than risking a coverage change.
#[inline]
fn pixel_inside(x: u32, y: u32, r: Rect, c: Corners) -> bool {
    let (left, top) = (x as f32, y as f32);
    let (right, bottom) = (left + 1.0, top + 1.0);
    inside(left, top, r, c)
        && inside(right, top, r, c)
        && inside(left, bottom, r, c)
        && inside(right, bottom, r, c)
}

/// How far the device point is from a rounded rectangle: negative inside, positive
/// outside, measured from the outline. Box shadows fade over this, outward for an
/// outset one and inward for an inset one, so it has to be a distance and not merely
/// an inside/outside test.
#[inline]
fn radius_distance(x: f32, y: f32, r: Rect, c: Corners) -> f32 {
    let hw = (r.w * 0.5).max(0.0);
    let hh = (r.h * 0.5).max(0.0);
    let (cx, cy) = (r.x + hw, r.y + hh);
    let left = x < cx;
    let top = y < cy;
    let radius = if top {
        if left {
            c.tl
        } else {
            c.tr
        }
    } else {
        if left {
            c.bl
        } else {
            c.br
        }
    };
    let radius = radius.min(hw).min(hh).max(0.0);
    let dx = (x - cx).abs() - (hw - radius);
    let dy = (y - cy).abs() - (hh - radius);
    let outside = (dx.max(0.0) * dx.max(0.0) + dy.max(0.0) * dy.max(0.0)).sqrt();
    let within = dx.min(dy.max(0.0)).min(0.0);
    outside + within - radius
}

/// The square case of [`radius_distance`], with the same arithmetic and no
/// per-sample corner selection. Keeping this separate lets the shadow walker
/// choose it once per item rather than once per sample.
#[inline]
fn square_radius_distance(x: f32, y: f32, r: Rect) -> f32 {
    let hw = (r.w * 0.5).max(0.0);
    let hh = (r.h * 0.5).max(0.0);
    let cx = r.x + hw;
    let cy = r.y + hh;
    let dx = (x - cx).abs() - hw;
    let dy = (y - cy).abs() - hh;
    let outside = (dx.max(0.0) * dx.max(0.0) + dy.max(0.0) * dy.max(0.0)).sqrt();
    let within = dx.min(dy.max(0.0)).min(0.0);
    outside + within
}

/// The coverage of one shadow sample. The early returns are the same clamps as
/// the original expression, but avoid a division for fully covered and fully
/// transparent samples.
#[inline]
fn shadow_coverage(x: f32, y: f32, d: f32, r: Rect, radii: Corners, inset: bool, blur: f32) -> f32 {
    if inset {
        if !inside(x, y, r, radii) {
            return 0.0;
        }
        if blur <= 0.0 {
            f32::from(d > 0.0)
        } else if d <= -blur {
            0.0
        } else if d >= blur {
            1.0
        } else {
            (0.5 + 0.5 * d / blur).clamp(0.0, 1.0)
        }
    } else if blur <= 0.0 {
        f32::from(d <= 0.0)
    } else if d <= 0.0 {
        1.0
    } else if d >= blur {
        0.0
    } else {
        1.0 - d / blur
    }
}

/// Distance from a device point to the segment `a`–`b`, for rules of a given width.
fn segment_distance(x: f32, y: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 0.0 {
        (((x - a.0) * vx + (y - a.1) * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (px, py) = (a.0 + vx * t, a.1 + vy * t);
    ((x - px) * (x - px) + (y - py) * (y - py)).sqrt()
}

/// The colour at `t` along a stop list sorted by offset, held premultiplied so that a
/// run through `rgba(0,0,0,0)` darkens the way a browser's does instead of greying
/// through black.
fn sample_stops(stops: &[(f32, [f32; 4])], t: f32) -> [f32; 4] {
    let last = stops.len() - 1;
    if t <= stops[0].0 {
        return stops[0].1;
    }
    if t >= stops[last].0 {
        return stops[last].1;
    }
    for w in stops.windows(2) {
        let (o0, c0) = w[0];
        let (o1, c1) = w[1];
        if t >= o0 && t <= o1 {
            let k = ((t - o0) / (o1 - o0).max(1e-6)).clamp(0.0, 1.0);
            return [
                c0[0] + (c1[0] - c0[0]) * k,
                c0[1] + (c1[1] - c0[1]) * k,
                c0[2] + (c1[2] - c0[2]) * k,
                c0[3] + (c1[3] - c0[3]) * k,
            ];
        }
    }
    stops[last].1
}

/// Mix a colour `k` of the way toward white — the lit half of a bevelled border.
fn lighten(c: Color, k: f32) -> Color {
    let up = |v: u8| (v as f32 + (255.0 - v as f32) * k).min(255.0) as u8;
    Color::rgba(up(c.r), up(c.g), up(c.b), c.a)
}

/// Scale a colour down — the shaded half of a bevelled border.
fn darken(c: Color, k: f32) -> Color {
    let down = |v: u8| (v as f32 * (1.0 - k)).max(0.0) as u8;
    Color::rgba(down(c.r), down(c.g), down(c.b), c.a)
}

impl<'a> Painter<'a> {
    // ------------------------------------------------------------ item bodies
    //
    // Each one lifts what it needs into device space, decides what shape its coverage
    // has, and hands the pixels to one of the three blend passes.

    /// A linear gradient. CSS measures `angle` from "to top" and turns it clockwise,
    /// so the colours run along `(sin, -cos)`. The line they run along passes through
    /// the box's centre and is as long as the box projected onto it, which is what puts
    /// the end colours at the corners of a `45deg` box rather than partway down its
    /// diagonal.
    fn paint_gradient(&mut self, rect: Rect, radii: Corners, angle: f32, stops: &[(f32, Color)]) {
        if stops.is_empty() {
            return;
        }
        let (r, radii) = (self.dev(rect), self.dev_radii(radii));
        let mut line: Vec<(f32, [f32; 4])> =
            stops.iter().map(|(o, c)| (*o, c.to_premul_f32())).collect();
        line.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let angle = angle.to_radians();
        let dir = (angle.sin(), -angle.cos());
        let len = (r.w * dir.0.abs() + r.h * dir.1.abs()).max(1e-3);
        let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        self.paint_shaded(
            r,
            move |x, y| inside(x, y, r, radii),
            move |x, y| {
                let along = (x - cx) * dir.0 + (y - cy) * dir.1;
                sample_stops(&line, (along / len + 0.5).clamp(0.0, 1.0))
            },
        );
    }

    /// A rule of `width`: the pixels within half a width of the segment, broken along its own
    /// length as `style` asks. Text decorations and `<hr>` are both horizontal, but the distance
    /// test costs nothing extra and a rotated decoration comes out right for free — a rotated dash
    /// and a rotated wave with it, since both are measured along the rule rather than along `x`.
    fn paint_line(
        &mut self,
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        color: Color,
        style: DecoStyle,
    ) {
        if width <= 0.0 {
            return;
        }
        let (a, b) = (self.dev_pt(from), self.dev_pt(to));
        let width = self.dev_len(width);
        let half = width * 0.5;
        // The rule's own axes: `along` is how far down the rule a pixel sits and `cross` how far
        // to one side of it, which is what makes a dash a distance along and a wave a distance
        // across whatever way the rule points. A rule of no length has an axis of its own choosing.
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = (dx * dx + dy * dy).sqrt();
        let (ux, uy) = if len > 0.0 {
            (dx / len, dy / len)
        } else {
            (1.0, 0.0)
        };
        let (px, py) = (-uy, ux);
        // Dashes and dots take the lengths an edge of the same weight takes — 3 widths of dash and
        // 1 of gap, 1 of dot and 1 of gap, as in `paint_border`. A wave's shape is the
        // implementation's to choose (§CSS-TEXT-DECOR-4 §2.2); this one swings one width either
        // side of its centre once every four widths, as often as a dash of that weight repeats.
        let dash = match style {
            DecoStyle::Dashed => Some((width * 4.0, width * 3.0)),
            DecoStyle::Dotted => Some((width * 2.0, width)),
            _ => None,
        };
        let swing = if matches!(style, DecoStyle::Wavy) {
            width
        } else {
            0.0
        };
        // `double` is two rules of `width` with a gap of `width` between them, the pair centred
        // where the single rule would have sat — the same thirds a `double` border cuts its band
        // into, worked out here from a segment rather than out of an edge's width. It is therefore
        // the widest of these by far, and how far the ink reaches decides the frame.
        let double = matches!(style, DecoStyle::Double);
        let limit = if double { width * 1.5 } else { half };
        let reach = if double { limit } else { half + swing };
        let bounds = Rect::from_ltrb(
            a.0.min(b.0) - reach,
            a.1.min(b.1) - reach,
            a.0.max(b.0) + reach,
            a.1.max(b.1) + reach,
        );
        self.paint(bounds, color, move |x, y| {
            let (vx, vy) = (x - a.0, y - a.1);
            let (along, cross) = (vx * ux + vy * uy, vx * px + vy * py);
            // A wave is the plain rule with its centre line swung aside, so a pixel is put back by
            // the swing before it is measured against the straight segment. The width, the caps at
            // either end and any dashing then stay exactly the ones a solid rule has.
            let (sx, sy, cross) = if swing > 0.0 {
                let off = swing * (std::f32::consts::TAU * along / (width * 4.0)).sin();
                (x - off * px, y - off * py, cross - off)
            } else {
                (x, y, cross)
            };
            if segment_distance(sx, sy, a, b) > limit {
                return 0.0;
            }
            if let Some((period, ink)) = dash {
                // The pattern is anchored at the rule's own beginning, so a word at either end of
                // a line starts on a dash rather than in the middle of a gap.
                if along.rem_euclid(period) >= ink {
                    return 0.0;
                }
            }
            // The middle of a `double` is the gap between its two rules; every other style fills
            // from its centre out to its own edge.
            if double && cross.abs() < half {
                return 0.0;
            }
            1.0
        });
    }

    /// An unclipped shadow can use the same full-coverage partition as a rounded
    /// fill. Only an outset shadow has a fully covered interior to exploit;
    /// inset shadows keep sampling every pixel because their coverage varies
    /// with depth as well as with the outline.
    #[allow(clippy::too_many_arguments)] // shape, source box, and blur are one paint context
    fn paint_shadow_unclipped(
        &mut self,
        bounds: Rect,
        colour: Color,
        r: Rect,
        radii: Corners,
        shape: Rect,
        shape_radii: Corners,
        inset: bool,
        blur: f32,
    ) {
        if colour.a == 0 {
            return;
        }
        let Some((x0, y0, x1, y1)) = self.span(bounds) else {
            return;
        };
        let src = colour.to_premul_f32();
        let rows = y1 - y0;
        let columns = x1 - x0;
        let workers = if rows >= 16 && u64::from(columns) * u64::from(rows) >= 32_768 {
            std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .clamp(2, 8)
                .min(rows as usize)
        } else {
            1
        };
        let width = self.buf.w;
        let first = (y0 * width) as usize;
        let len = rows as usize * width as usize;
        if workers == 1 {
            paint_shadow_rows(
                &mut self.buf.px[first..first + len],
                width,
                x0,
                x1,
                y0,
                y1,
                src,
                r,
                radii,
                shape,
                shape_radii,
                inset,
                blur,
            );
            return;
        }
        let chunk_rows = rows.div_ceil(workers as u32);
        std::thread::scope(|scope| {
            for (index, chunk) in self.buf.px[first..first + len]
                .chunks_mut(chunk_rows as usize * width as usize)
                .enumerate()
            {
                let chunk_y = y0 + index as u32 * chunk_rows;
                let chunk_end = (chunk_y + chunk_rows).min(y1);
                scope.spawn(move || {
                    paint_shadow_rows(
                        chunk,
                        width,
                        x0,
                        x1,
                        chunk_y,
                        chunk_end,
                        src,
                        r,
                        radii,
                        shape,
                        shape_radii,
                        inset,
                        blur,
                    );
                });
            }
        });
    }

    /// One `box-shadow`, its four distances already measured by the font of the box that casts
    /// it. Its shape is the box shifted by the offsets and grown by the
    /// spread: an outset shadow lands where that shape sits outside the box, an inset
    /// one where the box is *not* covered by it. `blur` becomes a linear ramp along the
    /// distance to the shape's outline instead of a Gaussian — cheaper, monotone, and
    /// soft enough to read as the same thing.
    fn paint_shadow(&mut self, rect: Rect, radii: Corners, shadow: ShadowPx) {
        if shadow.color.a == 0 {
            return;
        }
        let (r, radii) = (self.dev(rect), self.dev_radii(radii));
        let (ox, oy) = (self.dev_len(shadow.x), self.dev_len(shadow.y));
        let (spread, blur) = (
            self.dev_len(shadow.spread),
            self.dev_len(shadow.blur).max(0.0),
        );
        let shape = Rect::new(
            r.x + ox - spread,
            r.y + oy - spread,
            r.w + spread * 2.0,
            r.h + spread * 2.0,
        );
        let grow = |v: f32| (v + spread).max(0.0);
        let shape_radii = Corners {
            tl: grow(radii.tl),
            tr: grow(radii.tr),
            br: grow(radii.br),
            bl: grow(radii.bl),
        };
        // An outset shadow reaches `blur` past its own outline; an inset one never
        // leaves the box it is cast into.
        let bounds = if shadow.inset {
            r
        } else {
            Rect::from_ltrb(
                shape.x - blur,
                shape.y - blur,
                shape.right() + blur,
                shape.bottom() + blur,
            )
        };
        let (inset, colour) = (shadow.inset, shadow.color);
        if self.masks.is_empty() && self.clips.is_empty() {
            self.paint_shadow_unclipped(bounds, colour, r, radii, shape, shape_radii, inset, blur);
            return;
        }
        if shape_radii == Corners::ZERO {
            self.paint(bounds, colour, move |x, y| {
                let d = square_radius_distance(x, y, shape);
                shadow_coverage(x, y, d, r, radii, inset, blur)
            });
        } else {
            self.paint(bounds, colour, move |x, y| {
                let d = radius_distance(x, y, shape, shape_radii);
                shadow_coverage(x, y, d, r, radii, inset, blur)
            });
        }
    }

    /// Paint the common square, solid border without walking every border pixel
    /// through the general bevel sampler. Edge bands are analytic rectangles;
    /// uniform four-edge corners keep the original normalized-distance sampler.
    /// The alignment and clip checks make the partition exact at pixel boundaries.
    fn paint_square_border(
        &mut self,
        outer: Rect,
        inner: Rect,
        widths: [f32; 4],
        styles: [BorderStyle; 4],
        colors: [Color; 4],
        style_at: impl Fn(f32, f32) -> Option<Color> + Copy,
    ) -> bool {
        if inner.w < 0.0
            || inner.h < 0.0
            || widths.iter().any(|width| *width < 0.0)
            || !self.masks.is_empty()
            || !self.clips.iter().all(|clip| {
                clip.radii == Corners::ZERO
                    && [
                        clip.rect.x,
                        clip.rect.y,
                        clip.rect.right(),
                        clip.rect.bottom(),
                    ]
                    .into_iter()
                    .all(|v| (v - v.round()).abs() < 0.0001)
            })
        {
            return false;
        }
        let aligned = |v: f32| (v - v.round()).abs() < 0.0001;
        if ![outer.x, outer.y, outer.right(), outer.bottom()]
            .into_iter()
            .chain(widths)
            .all(aligned)
            || !styles
                .iter()
                .enumerate()
                .all(|(edge, style)| widths[edge] <= 0.0 || *style == BorderStyle::Solid)
        {
            return false;
        }
        let mut active = [0usize; 4];
        let mut active_count = 0usize;
        for (edge, width) in widths.iter().enumerate() {
            if *width > 0.0 {
                active[active_count] = edge;
                active_count += 1;
            }
        }
        if active_count == 1 {
            let edge = active[0];
            let band = match edge {
                0 => Rect::from_ltrb(outer.x, outer.y, outer.right(), outer.y + widths[0]),
                1 => Rect::from_ltrb(
                    outer.right() - widths[1],
                    outer.y,
                    outer.right(),
                    outer.bottom(),
                ),
                2 => Rect::from_ltrb(
                    outer.x,
                    outer.bottom() - widths[2],
                    outer.right(),
                    outer.bottom(),
                ),
                3 => Rect::from_ltrb(outer.x, outer.y, outer.x + widths[3], outer.bottom()),
                _ => return false,
            };
            self.paint_rect(band, colors[edge]);
            return true;
        }
        let width = widths[0];
        if active_count != 4
            || width <= 0.0
            || widths.iter().any(|w| *w != width)
            || inner.w == 0.0
            || inner.h == 0.0
        {
            return false;
        }
        let x0 = outer.x + width;
        let x1 = outer.right() - width;
        let y0 = outer.y + width;
        let y1 = outer.bottom() - width;
        for (band, color) in [
            (Rect::from_ltrb(x0, outer.y, x1, outer.y + width), colors[0]),
            (
                Rect::from_ltrb(outer.right() - width, y0, outer.right(), y1),
                colors[1],
            ),
            (
                Rect::from_ltrb(x0, outer.bottom() - width, x1, outer.bottom()),
                colors[2],
            ),
            (Rect::from_ltrb(outer.x, y0, outer.x + width, y1), colors[3]),
        ] {
            self.paint_rect(band, color);
        }
        for corner in [
            Rect::from_ltrb(outer.x, outer.y, x0, y0),
            Rect::from_ltrb(x1, outer.y, outer.right(), y0),
            Rect::from_ltrb(x1, y1, outer.right(), outer.bottom()),
            Rect::from_ltrb(outer.x, y1, x0, outer.bottom()),
        ] {
            self.paint_shaded(
                corner,
                move |x, y| {
                    inside(x, y, outer, Corners::ZERO)
                        && !inside(x, y, inner, Corners::ZERO)
                        && style_at(x, y).is_some()
                },
                move |x, y| style_at(x, y).map_or([0.0; 4], |color| color.to_premul_f32()),
            );
        }
        true
    }

    /// A border: the band between the box's outer edge and its padding edge, every
    /// pixel taking the style and colour of whichever edge claims it. The claim goes to
    /// the smallest normalised distance — how far in, as a fraction of that edge's own
    /// width — which mitres a corner along its diagonal when two widths match and hands
    /// it to the wider edge when they do not. BG-3 shapes a corner the page has made
    /// *rounded* and says nothing about where two straight borders of unequal width part
    /// company, so this rule is the engine's own and owes no section to anyone.
    fn paint_border(
        &mut self,
        rect: Rect,
        widths: [f32; 4],
        styles: [BorderStyle; 4],
        colors: [Color; 4],
        radii: Corners,
    ) {
        // The producer zeroes the width of a `none | hidden` edge, so a box with
        // nothing to draw costs no pass at all.
        if widths.iter().all(|w| *w <= 0.0) {
            return;
        }
        let (outer, radii) = (self.dev(rect), self.dev_radii(radii));
        let w = [
            self.dev_len(widths[0]),
            self.dev_len(widths[1]),
            self.dev_len(widths[2]),
            self.dev_len(widths[3]),
        ];
        let inner = Rect::from_ltrb(
            outer.x + w[3],
            outer.y + w[0],
            outer.right() - w[1],
            outer.bottom() - w[2],
        );
        // The padding edge continues the outer corner curve, so each radius loses the
        // border beside it — the same shrink the scroll clip takes.
        let cut = |radius: f32, horizontal: f32, vertical: f32| {
            (radius - horizontal.max(vertical)).max(0.0)
        };
        let inner_radii = Corners {
            tl: cut(radii.tl, w[3], w[0]),
            tr: cut(radii.tr, w[1], w[0]),
            br: cut(radii.br, w[1], w[2]),
            bl: cut(radii.bl, w[3], w[2]),
        };
        // Which edge owns the point, and `t` — how far down that edge's band it sits, 0
        // at the outer edge and 1 at the padding edge. Normalising by the edge's width
        // is what lets one rule split every band in half, 1px edge or 10px.
        let edge_at = |x: f32, y: f32| -> Option<(usize, f32)> {
            let d = [
                if w[0] > 0.0 {
                    Some((y - outer.y) / w[0])
                } else {
                    None
                },
                if w[1] > 0.0 {
                    Some((outer.right() - x) / w[1])
                } else {
                    None
                },
                if w[2] > 0.0 {
                    Some((outer.bottom() - y) / w[2])
                } else {
                    None
                },
                if w[3] > 0.0 {
                    Some((x - outer.x) / w[3])
                } else {
                    None
                },
            ];
            let mut best: Option<(usize, f32)> = None;
            for (i, t) in d
                .into_iter()
                .enumerate()
                .filter_map(|(i, t)| t.map(|t| (i, t)))
            {
                if best.is_none_or(|(_, b)| t < b) {
                    best = Some((i, t));
                }
            }
            best
        };
        let style_at = |x: f32, y: f32| -> Option<Color> {
            let (edge, t) = edge_at(x, y)?;
            let (style, color, width) = (styles[edge], colors[edge], w[edge]);
            if color.a == 0 {
                return None;
            }
            // Dashes and dots run along the edge, so the axis that measures them is the
            // one the edge lies on: 3 widths of dash and 1 of gap, 1 of dot and 1 of gap.
            let along = if edge == 1 || edge == 3 { y } else { x };
            let (period, painted) = match style {
                BorderStyle::Dashed => (width * 4.0, width * 3.0),
                BorderStyle::Dotted => (width * 2.0, width),
                _ => return bevel(style, color, edge, t),
            };
            if along.rem_euclid(period) < painted {
                Some(color)
            } else {
                None
            }
        };
        if radii == Corners::ZERO
            && self.paint_square_border(outer, inner, w, styles, colors, style_at)
        {
            return;
        }
        self.paint_shaded(
            outer,
            move |x, y| {
                inside(x, y, outer, radii)
                    && !inside(x, y, inner, inner_radii)
                    && style_at(x, y).is_some()
            },
            move |x, y| style_at(x, y).map_or([0.0; 4], |c| c.to_premul_f32()),
        );
    }
}

/// The colour an edge paints at `t` across its own width. `double` is two lines with a
/// gap the same width between them; `groove` and `inset` sink the top and left,
/// `ridge` and `outset` raise them, and each edge splits into an outer and an inner
/// half — two-tone shading of the specified colour, which is the one place here that
/// approximates the spec instead of implementing it. Anything else is flat.
fn bevel(style: BorderStyle, color: Color, edge: usize, t: f32) -> Option<Color> {
    match style {
        BorderStyle::Double => {
            if t > 1.0 / 3.0 && t < 2.0 / 3.0 {
                None
            } else {
                Some(color)
            }
        }
        BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Inset | BorderStyle::Outset => {
            let sunk = matches!(style, BorderStyle::Groove | BorderStyle::Inset);
            let shadowed = sunk == (edge == 0 || edge == 3);
            let lit = shadowed == (t >= 0.5);
            Some(if lit {
                lighten(color, 0.35)
            } else {
                darken(color, 0.35)
            })
        }
        _ => Some(color),
    }
}

impl<'a> Painter<'a> {
    /// A run of already-shaped glyphs: every quad is blitted from the cell of the
    /// atlas its `src` names and tinted the run's colour, which is taken from the cell's
    /// alpha channel — the convention an atlas producer has to keep. [`crate::list`] fills that
    /// atlas through [`frits_layout::Glyphs`]; a list built by [`crate::list::display_list`] has
    /// no font to ask and no atlas to name, and its runs paint nothing.
    fn paint_text(&mut self, run: &TextRun) {
        let Some(atlas) = self.atlas else { return };
        if run.color.a == 0 {
            return;
        }
        let tint = run.color.to_premul_f32();
        for q in &run.quads {
            let GlyphQuad { dst, src } = *q;
            self.blit(
                atlas.width,
                atlas.height,
                &atlas.rgba,
                src,
                dst,
                move |p| {
                    let coverage = p[3] as f32 / 255.0;
                    [
                        tint[0] * coverage,
                        tint[1] * coverage,
                        tint[2] * coverage,
                        tint[3] * coverage,
                    ]
                },
                false,
            );
        }
    }

    /// A `text-shadow`: the letters again, in the shadow's own colour, softened over `blur`
    /// (§CSS-TEXT-DECOR-3 §4).
    ///
    /// A box shadow has only an outline to fall off from; a shadow of words has an image — the glyph
    /// sheet's own coverage — and this reads it the way [`Painter::blit`] reads it, with one
    /// difference. A pixel of a word takes the one texel it is sampled at; a pixel of a shadow takes
    /// the mean of every texel within half the blur of it. That is a box blur of the coverage, and it
    /// costs a page that wrote no blur exactly what the word itself costs, the kernel being one texel
    /// wide.
    ///
    /// Two things keep the result a shadow rather than a smear. The box a letter is visited over is
    /// grown by the blur, since a soft edge has ink where the letter has none; and a sample that runs
    /// off the part of the sheet the quad carries counts as *nothing* rather than as the nearest texel
    /// repeated, with the mean still taken over the whole kernel — which is what makes the ink fade
    /// out past the letters instead of the letters' edge running off with them.
    ///
    /// The kernel is measured in texels and capped, which is the one place this approximates a blur
    /// rather than is one: a shadow softer than the cap is as soft as the cap and no softer.
    fn paint_text_shadow(&mut self, color: Color, blur: f32, quads: &[GlyphQuad]) {
        const MAX_KERNEL: f32 = 8.0;
        let Some(atlas) = self.atlas else { return };
        if color.a == 0
            || atlas.width == 0
            || atlas.height == 0
            || atlas.rgba.len() < (atlas.width as usize) * (atlas.height as usize) * 4
        {
            return;
        }
        let tint = color.to_premul_f32();
        let reach = (blur * 0.5 * self.scale).max(0.0);
        for q in quads {
            // `d` is where the letter was drawn and `s` the texels of it, the pair [`Painter::blit`]
            // walks; `grown` is that box with the shadow's own softness added to every side.
            let (d, s) = (self.dev(q.dst), q.src.norm());
            if d.w <= 0.0 || d.h <= 0.0 || s.w <= 0.0 || s.h <= 0.0 {
                continue;
            }
            let grown = self.dev(q.dst.outset(blur.max(0.0)));
            let Some((x0, y0, x1, y1)) = self.span(grown) else {
                continue;
            };
            // The kernel's reach in texels, which is its reach in device pixels seen through the
            // scale this letter's own quad is drawn at.
            let k = (reach * (s.w / d.w)).min(MAX_KERNEL) as i32;
            let (n, per) = (((2 * k + 1) * (2 * k + 1)) as f32, 1.0 / 255.0);
            // The part of the sheet this letter is drawn from: everything the mapping can ask for and
            // nothing beyond it.
            let (u0, u1) = (s.x.floor() as i32, s.right().ceil() as i32 - 1);
            let (v0, v1) = (s.y.floor() as i32, s.bottom().ceil() as i32 - 1);
            for y in y0..y1 {
                let fy = (y as f32 + 0.5 - d.y) / d.h;
                let tv = (s.y + fy * s.h).floor() as i32;
                for x in x0..x1 {
                    if !self.inside(x as f32 + 0.5, y as f32 + 0.5) {
                        continue;
                    }
                    let fx = (x as f32 + 0.5 - d.x) / d.w;
                    let tu = (s.x + fx * s.w).floor() as i32;
                    let mut acc = 0u32;
                    for row in (tv - k).max(v0)..=(tv + k).min(v1) {
                        let line = (row as u32 * atlas.width) as usize;
                        for col in (tu - k).max(u0)..=(tu + k).min(u1) {
                            acc += atlas.rgba[(line + col as u32 as usize) * 4 + 3] as u32;
                        }
                    }
                    let coverage = acc as f32 / n * per;
                    if coverage == 0.0 {
                        continue;
                    }
                    let ink = coverage * self.mask_cov(x as f32 + 0.5, y as f32 + 0.5);
                    let px = [tint[0] * ink, tint[1] * ink, tint[2] * ink, tint[3] * ink];
                    if px[3] > 0.0 {
                        self.buf.blend(x, y, px);
                    }
                }
            }
        }
    }

    /// A decoded image into its box: `rect` is how much of the box it was given and
    /// `src` the part of the sheet that survives the `object-fit` the box asked for.
    /// The two are unrelated rectangles — one part of the sheet spread over whatever
    /// room it keeps. Ordinary pictures take the nearest texel; supersampled SVG
    /// pictures use area averaging so their extra detail survives display downscaling.
    fn paint_image(&mut self, img: &ImageInstance) {
        let bits = &img.bits;
        let (rect, src) = (img.rect, bits.raster_source(img.src));
        let (width, height) = (bits.raster_width(), bits.raster_height());
        let filtered = bits.raster_scale > 1;
        if let (Some(current), Some(tint)) = (&bits.current_color, img.tint) {
            // The same decoded sheet is often placed dozens of times with one computed colour.
            // Tint once per image/colour pair in this frame instead of reallocating and walking
            // every supersampled texel for every placement.
            let key = (Arc::as_ptr(bits) as usize, tint);
            let tinted = self
                .tinted
                .entry(key)
                .or_insert_with(|| Arc::new(tint_current(&bits.rgba, current, tint)))
                .clone();
            self.blit(
                width,
                height,
                tinted.as_slice(),
                src,
                rect,
                image_ink,
                filtered,
            );
        } else {
            self.blit(width, height, &bits.rgba, src, rect, image_ink, filtered);
        }
    }

    /// A background picture copied over its box as often as the box will hold — the
    /// tiling of §CSS-BG-3 §2.4, whose one piece of arithmetic that matters is on the
    /// cut. A copy the area has no room for loses the part of the *picture* that falls
    /// outside it, exactly as an `<img>` cropped by `object-fit: cover` does; squeezing the
    /// whole picture into the strip that is left is the difference between a wallpaper and
    /// a smear.
    ///
    /// `size` is how big a copy is drawn and how far the grid steps — the picture's own pixels
    /// until `background-size` says otherwise — and a picture is sampled *into* a copy rather
    /// than stretched by the cut: one texel is `size / picture` CSS pixels of the copy wide, so
    /// an edge that takes part of a copy takes that many texels off the picture, which is one
    /// arithmetic for a 1:1 copy and for an upscaled one.
    ///
    /// A copy is `size` CSS pixels wide whatever the frame's scale, which is what makes a
    /// 16-pixel tile cover sixteen CSS pixels at 2× rather than eight.
    ///
    /// What each axis then does with the copies it is handed is [`RepeatAxis`]'s business and
    /// [`tile_axis`]'s answer: they run off the grid `origin` anchors them to and past the area's
    /// far edge, or stop at the one the page positioned, or are counted against the positioning
    /// area and spaced out over it or scaled to fill it. That grid runs both ways from `origin` —
    /// `background-position` puts one copy and the rest hang off it in either direction, so a
    /// picture pushed across the area still shows the tail of its predecessor at the area's
    /// leading edge rather than a band of bare background colour — and an axis that fills its
    /// area is the one axis with no room left for a position in.
    fn paint_tiled(
        &mut self,
        area: Rect,
        pad: Rect,
        bits: &ImageBits,
        origin: Pt,
        size: Sz,
        repeat: BgRepeat,
    ) {
        let area = area.norm();
        if size.w <= 0.0 || size.h <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
            return;
        }
        let (x, y) = (
            tile_axis(repeat.x, area.x, pad.x, pad.w, origin.x, size.w),
            tile_axis(repeat.y, area.y, pad.y, pad.h, origin.y, size.h),
        );
        // How many texels one CSS pixel of a copy is worth: one apiece when a copy is the
        // picture's own size, which is every tiling nobody sized, and the sampling below
        // settles back to the plain subtraction it was in that case on its own. Asked of the
        // copy as it is finally drawn, which is the size the page gave it everywhere but along
        // an axis that was rounded to fit, where the drawing and the stride went together.
        let (width, height) = (bits.raster_width(), bits.raster_height());
        let (sx, sy) = (width as f32 / x.copy, height as f32 / y.copy);
        let mut row = 0;
        let mut top = y.first;
        while top < area.bottom() && row < y.copies {
            let mut col = 0;
            let mut left = x.first;
            while left < area.right() && col < x.copies {
                let copy = Rect::new(left, top, x.copy, y.copy);
                if let Some(part) = copy.intersect(&area) {
                    // The part of the *picture* the area left standing, in texels: the copy's
                    // own scale applied to how far the area's edge bit into it and to how much
                    // of it is still inside.
                    let src = Rect::new(
                        (part.x - copy.x) * sx,
                        (part.y - copy.y) * sy,
                        part.w * sx,
                        part.h * sy,
                    );
                    self.blit(
                        width,
                        height,
                        &bits.rgba,
                        src,
                        part,
                        image_ink,
                        bits.raster_scale > 1,
                    );
                }
                left += x.pitch;
                col += 1;
            }
            top += y.pitch;
            row += 1;
        }
    }

    /// Blit `src` of a `width × height` RGBA8 sheet into `dst`, a CSS-space box. The
    /// sheet's pixels are already what they are — glyph coverage, image colour — so
    /// `ink` only decides what one texel contributes. Ordinary sheets take a straight
    /// sample; `filtered` area-averages a supersampled vector picture instead, so its
    /// extra resolution survives reduction to the display grid.
    #[allow(clippy::too_many_arguments)] // source geometry, destination, ink, and filtering travel together
    fn blit(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        src: Rect,
        dst: Rect,
        ink: impl Fn([u8; 4]) -> [f32; 4],
        filtered: bool,
    ) {
        if width == 0
            || height == 0
            || rgba.len() < (width as usize) * (height as usize) * 4
            || dst.w <= 0.0
            || dst.h <= 0.0
            || src.w <= 0.0
            || src.h <= 0.0
        {
            return;
        }
        // `dst` is layer geometry; `src` is texel indices and stays exactly as it is.
        let (d, s) = (self.dev(dst), src.norm());
        let (x0, y0, x1, y1) = match self.span(d) {
            Some(s) => s,
            None => return,
        };
        for y in y0..y1 {
            for x in x0..x1 {
                if !self.inside(x as f32 + 0.5, y as f32 + 0.5) {
                    continue;
                }
                let mut px = if filtered {
                    area_sample(rgba, width, height, s, d, x, y, &ink)
                } else {
                    let fx = (x as f32 + 0.5 - d.x) / d.w;
                    let fy = (y as f32 + 0.5 - d.y) / d.h;
                    let tu = ((s.x + fx * s.w).clamp(0.0, s.right() - 1e-3).max(0.0) as u32)
                        .min(width - 1);
                    let tv = ((s.y + fy * s.h).clamp(0.0, s.bottom() - 1e-3).max(0.0) as u32)
                        .min(height - 1);
                    let i = ((tv * width + tu) * 4) as usize;
                    ink([rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]])
                };
                // A sampled blit has no sample grid for a coverage to sit on, so the letters' byte
                // for the pixel stands in for the whole of it — the same reading the word itself is
                // drawn with, which is why a background cut to letters and the letters antialias into
                // one another rather than against one another. The colour rides with the alpha: the
                // four are premultiplied, and scaling one without the others leaves a fringe.
                let ink = self.mask_cov(x as f32 + 0.5, y as f32 + 0.5);
                if ink < 1.0 {
                    for channel in px.iter_mut() {
                        *channel *= ink;
                    }
                }
                if px[3] > 0.0 {
                    self.buf.blend(x, y, px);
                }
            }
        }
    }
}

/// Where a tiling's first copy of a `step`-wide grid begins in an axis whose area starts at
/// `at`, given that the copy the page positioned sits at `anchor` (§CSS-BG-3 §2.4).
///
/// The copies step back from the anchor as far as the grid goes, not just forward from it, so
/// the one that begins before the area is the copy the area cuts rather than a copy the area
/// never sees: a wallpaper pushed twenty pixels along a box still has a copy running off that
/// box's left edge. When the anchor is exactly on `at` — every tiling nobody positioned — the
/// answer is one whole step before the area, and the copy that would begin there has no room
/// left in it to paint; the caller cuts every copy against the area, so it costs one test.
fn grid_start(at: f32, anchor: f32, step: f32) -> f32 {
    at + (anchor - at).rem_euclid(step) - step
}

/// One axis of a tiling, worked out: where its copies begin, how big along that axis one of them
/// is, how far the next one stands, and how many of them there are — `u32::MAX` for as many as
/// reach the area's far edge, which is what a tiling that runs on asks for (§CSS-BG-3 §2.4).
struct Axis {
    first: f32,
    copy: f32,
    pitch: f32,
    copies: u32,
}

impl Axis {
    /// The copy the page positioned and nobody beside it: `no-repeat`, and what `space` and
    /// `round` come back to when the area has no room to space or round anything in.
    fn one(anchor: f32, asked: f32) -> Axis {
        Axis {
            first: anchor,
            copy: asked,
            pitch: asked,
            copies: 1,
        }
    }
}

/// One axis of a background tiling (§CSS-BG-3 §2.4): what `background-repeat` written on this
/// axis means once the room and the size the page asked for are known.
///
/// `paint_at` is where the copies may be drawn — the border box, a background painting under its
/// own border — while `room_at` and `room` are the positioning area the copies are counted
/// against, the padding box. Running a pattern past the first edge and counting the copies that fit
/// the other are two different questions: a tiling that runs on asks the first and never the
/// second, and one that fills its area asks the second and stops there, leaving the border's band
/// to the colour under it. `anchor` is where `background-position` put the copy the page
/// positioned, and `asked` how big `background-size` said a copy is.
fn tile_axis(
    axis: RepeatAxis,
    paint_at: f32,
    room_at: f32,
    room: f32,
    anchor: f32,
    asked: f32,
) -> Axis {
    match axis {
        // The grid the position anchors, stepped back from it as far as it goes: the copies on
        // either side of the positioned one belong to the same pattern, and it is the area's far
        // edge that stops them rather than the picture running out.
        RepeatAxis::Repeat => Axis {
            first: grid_start(paint_at, anchor, asked),
            copy: asked,
            pitch: asked,
            copies: u32::MAX,
        },
        // As many whole copies as the positioning area holds and the room they leave over shared
        // out between them, the first pinned to the area's near edge and the last to its far one.
        // Sharing room out is the whole of the answer, so the page's own position has nothing to
        // say — except where there is only one copy's worth of room, and then it is the copy the
        // page positioned after all.
        RepeatAxis::Space => {
            let whole = (room / asked).floor();
            if whole >= 2.0 {
                let n = whole as u32;
                Axis {
                    first: room_at,
                    copy: asked,
                    pitch: (room - asked) / (n - 1) as f32,
                    copies: n,
                }
            } else {
                Axis::one(anchor, asked)
            }
        }
        // The nearest whole number of copies, each then scaled along this axis until those copies
        // fill the area exactly, gaps and all — the one repeat that bends a picture's own ratio,
        // and only along the axis it was written on. Room for less than one copy is that one copy
        // scaled down to the room rather than a copy cut in half.
        RepeatAxis::Round if room > 0.0 => {
            let n = (room / asked).round().max(1.0) as u32;
            let copy = room / n as f32;
            Axis {
                first: room_at,
                copy,
                pitch: copy,
                copies: n,
            }
        }
        // `no-repeat` — and `round` over an area no wider than the borders that own it, which
        // leaves nothing to round a copy to.
        _ => Axis::one(anchor, asked),
    }
}

/// What one texel of a decoded picture contributes to the frame: the picture's own colour,
/// premultiplied by the picture's own alpha, because that is the only space in which the
/// blending here works. A glyph asks the same question of its coverage — see
/// [`Painter::paint_text`].
/// Replace only the SVG `currentColor` component of a decoded picture.
///
/// The decoder stores that component as white and keeps its effective coverage
/// beside the image. Work in premultiplied space so fixed-colour paths underneath
/// or above it keep their own colour and alpha.
pub(crate) fn tint_current(rgba: &[u8], current: &[u8], tint: Color) -> Vec<u8> {
    let mut out = vec![0u8; rgba.len()];
    let tint_a = tint.a as f32 / 255.0;
    for (i, &coverage) in current.iter().enumerate().take(rgba.len() / 4) {
        let at = i * 4;
        let a = rgba[at + 3] as f32 / 255.0;
        let current_a = (coverage as f32 / 255.0).min(a);
        let out_a = (a - current_a + current_a * tint_a).clamp(0.0, 1.0);
        for channel in 0..3 {
            let base = rgba[at + channel] as f32 / 255.0 * a;
            let colour = match channel {
                0 => tint.r,
                1 => tint.g,
                _ => tint.b,
            } as f32
                / 255.0;
            let premultiplied = (base - current_a + current_a * colour * tint_a).clamp(0.0, out_a);
            out[at + channel] = if out_a > 0.0 {
                (premultiplied / out_a * 255.0).round() as u8
            } else {
                0
            };
        }
        out[at + 3] = (out_a * 255.0).round() as u8;
    }
    out
}

/// Average the part of a source picture covered by one destination device pixel.
/// `ink` has already converted each straight RGBA texel to premultiplied floats,
/// so colours and coverage are averaged in the same space as the destination.
#[allow(clippy::too_many_arguments)] // source geometry, destination pixel, and ink form one sampling context
fn area_sample(
    rgba: &[u8],
    width: u32,
    height: u32,
    src: Rect,
    dst: Rect,
    x: u32,
    y: u32,
    ink: &impl Fn([u8; 4]) -> [f32; 4],
) -> [f32; 4] {
    let left = (x as f32).max(dst.x);
    let right = ((x as f32) + 1.0).min(dst.right());
    let top = (y as f32).max(dst.y);
    let bottom = ((y as f32) + 1.0).min(dst.bottom());
    if left >= right || top >= bottom {
        return [0.0; 4];
    }
    let sx0 = (src.x + (left - dst.x) / dst.w * src.w).clamp(0.0, width as f32);
    let sx1 = (src.x + (right - dst.x) / dst.w * src.w).clamp(0.0, width as f32);
    let sy0 = (src.y + (top - dst.y) / dst.h * src.h).clamp(0.0, height as f32);
    let sy1 = (src.y + (bottom - dst.y) / dst.h * src.h).clamp(0.0, height as f32);
    if sx0 >= sx1 || sy0 >= sy1 {
        return [0.0; 4];
    }
    let tx0 = sx0.floor() as i64;
    let tx1 = (sx1.ceil() as i64 - 1).max(tx0);
    let ty0 = sy0.floor() as i64;
    let ty1 = (sy1.ceil() as i64 - 1).max(ty0);
    let mut acc = [0.0f32; 4];
    let mut total = 0.0f32;
    for ty in ty0..=ty1 {
        let oy = ((ty as f32 + 1.0).min(sy1) - (ty as f32).max(sy0)).max(0.0);
        if oy <= 0.0 {
            continue;
        }
        for tx in tx0..=tx1 {
            let ox = ((tx as f32 + 1.0).min(sx1) - (tx as f32).max(sx0)).max(0.0);
            let weight = ox * oy;
            if weight <= 0.0 {
                continue;
            }
            let i = ((ty as u32 * width + tx as u32) * 4) as usize;
            let pixel = ink([rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]);
            for channel in 0..4 {
                acc[channel] += pixel[channel] * weight;
            }
            total += weight;
        }
    }
    if total > 0.0 {
        for channel in &mut acc {
            *channel /= total;
        }
    }
    acc
}

fn image_ink(p: [u8; 4]) -> [f32; 4] {
    let a = p[3] as f32 / 255.0;
    [
        p[0] as f32 / 255.0 * a,
        p[1] as f32 / 255.0 * a,
        p[2] as f32 / 255.0 * a,
        a,
    ]
}

/// Blend one pixel in a row slice. Keeping this independent of `Buf` lets a
/// scoped worker paint a disjoint row range without sharing mutable state.
#[inline]
fn blend_pixel(pixels: &mut [[f32; 4]], width: u32, x: u32, row: u32, s: [f32; 4]) {
    let d = &mut pixels[(row * width + x) as usize];
    if s[3] == 1.0 {
        *d = s;
        return;
    }
    let keep = 1.0 - s[3];
    d[0] = s[0] + d[0] * keep;
    d[1] = s[1] + d[1] * keep;
    d[2] = s[2] + d[2] * keep;
    d[3] = s[3] + d[3] * keep;
}

/// The unclipped counterpart of [`Painter::paint_samples`], operating on a
/// mutable row slice so it can also be used by scoped raster workers.
#[inline]
fn paint_samples_into(
    pixels: &mut [[f32; 4]],
    width: u32,
    x: u32,
    row: u32,
    sample_y: u32,
    src: [f32; 4],
    mask: impl Fn(f32, f32) -> f32,
) {
    let step = 1.0 / SUB as f32;
    let mut cov = 0.0f32;
    for sy in 0..SUB {
        let py = sample_y as f32 + (sy as f32 + 0.5) * step;
        for sx in 0..SUB {
            let px = x as f32 + (sx as f32 + 0.5) * step;
            let c = mask(px, py);
            if c > 0.0 {
                cov += c;
            }
        }
    }
    if cov > 0.0 {
        let cov = (cov / SUB_AREA).min(1.0);
        blend_pixel(
            pixels,
            width,
            x,
            row,
            [src[0] * cov, src[1] * cov, src[2] * cov, src[3] * cov],
        );
    }
}

/// Paint a contiguous range of complete rows. The slice starts at `y0 * width`;
/// each worker owns its rows, while items themselves remain strictly ordered.
#[allow(clippy::too_many_arguments)]
fn paint_shadow_rows(
    pixels: &mut [[f32; 4]],
    width: u32,
    x0: u32,
    x1: u32,
    y0: u32,
    y1: u32,
    src: [f32; 4],
    r: Rect,
    radii: Corners,
    shape: Rect,
    shape_radii: Corners,
    inset: bool,
    blur: f32,
) {
    let square = shape_radii == Corners::ZERO;
    for y in y0..y1 {
        for x in x0..x1 {
            let full =
                !inset && shape.w > 0.0 && shape.h > 0.0 && pixel_inside(x, y, shape, shape_radii);
            if full {
                blend_pixel(pixels, width, x, y - y0, src);
            } else {
                paint_samples_into(pixels, width, x, y - y0, y, src, |px, py| {
                    let d = if square {
                        square_radius_distance(px, py, shape)
                    } else {
                        radius_distance(px, py, shape, shape_radii)
                    };
                    shadow_coverage(px, py, d, r, radii, inset, blur)
                });
            }
        }
    }
}

/// A premultiplied-float RGBA buffer — the form [`Color::to_premul_f32`] hands over,
/// and the only space in which "blend these two" is one multiply and an add. Floats
/// because an opacity group is composited once and rounding a 50 % grey to 8 bits at
/// every item that touches it would drift.
struct Buf {
    w: u32,
    h: u32,
    px: Vec<[f32; 4]>,
}

impl Buf {
    fn new(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            px: vec![[0.0; 4]; (w as usize) * (h as usize)],
        }
    }

    fn clear(&mut self, c: [f32; 4]) {
        for p in self.px.iter_mut() {
            *p = c;
        }
    }

    /// Source-over. `s` is premultiplied and already carries its coverage.
    #[inline]
    fn blend(&mut self, x: u32, y: u32, s: [f32; 4]) {
        blend_pixel(&mut self.px, self.w, x, y, s);
    }

    /// Lay a finished opacity group over what was drawn before it, as one sheet at
    /// `alpha`. Its pixels are premultiplied, so scaling them by the group's alpha is
    /// all the fading takes.
    fn composite(&mut self, group: &Buf, alpha: f32) {
        let a = alpha.clamp(0.0, 1.0);
        for (d, s) in self.px.iter_mut().zip(group.px.iter()) {
            let s = [s[0] * a, s[1] * a, s[2] * a, s[3] * a];
            let keep = 1.0 - s[3];
            d[0] = s[0] + d[0] * keep;
            d[1] = s[1] + d[1] * keep;
            d[2] = s[2] + d[2] * keep;
            d[3] = s[3] + d[3] * keep;
        }
    }

    /// Straighten, clamp and average down to the frame that was asked for. At scale 1
    /// each CSS pixel is exactly one device pixel, so a fill that landed cleanly lands
    /// on its exact byte value.
    fn into_frame(self, width: u32, height: u32, scale: f32) -> Frame {
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        for cy in 0..height {
            for cx in 0..width {
                let (x0, x1) = block(cx, scale, self.w);
                let (y0, y1) = block(cy, scale, self.h);
                let mut acc = [0.0f32; 4];
                let mut n = 0u32;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let p = self.px[(y * self.w + x) as usize];
                        acc[0] += p[0];
                        acc[1] += p[1];
                        acc[2] += p[2];
                        acc[3] += p[3];
                        n += 1;
                    }
                }
                if n == 0 {
                    continue;
                }
                let f = n as f32;
                let a = (acc[3] / f).clamp(0.0, 1.0);
                // Un-premultiply: the buffer holds colour × alpha, the frame keeps the
                // two apart.
                let byte = |v: f32| {
                    let c = if a > 0.0 {
                        (v / f / a).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    (c * 255.0 + 0.5) as u8
                };
                let i = ((cy * width + cx) * 4) as usize;
                rgba[i] = byte(acc[0]);
                rgba[i + 1] = byte(acc[1]);
                rgba[i + 2] = byte(acc[2]);
                rgba[i + 3] = (a * 255.0 + 0.5) as u8;
            }
        }
        Frame {
            width,
            height,
            rgba,
        }
    }
}

/// The area factor of an affine's linear part — its determinant. Zero is a plane with no
/// area: `scale(0)` and `matrix(0, …)` collapse everything drawn in them to nothing, which is
/// why the walk drops such a group rather than warping it.
fn det(m: [f32; 6]) -> f32 {
    m[0] * m[3] - m[1] * m[2]
}

/// The group's own colour at a plane coordinate, bilinearly blended over the four pixels around
/// it. Whatever falls outside the group's buffer is the empty sheet: a plane pixel with nothing
/// drawn in it lends nothing to the frame.
fn sample(group: &Buf, sx: f32, sy: f32) -> [f32; 4] {
    let x = sx - 0.5;
    let y = sy - 0.5;
    let ix = x.floor();
    let iy = y.floor();
    let fx = x - ix;
    let fy = y - iy;
    let mut acc = [0.0f32; 4];
    for (dx, wx) in [(0.0, 1.0 - fx), (1.0, fx)] {
        for (dy, wy) in [(0.0, 1.0 - fy), (1.0, fy)] {
            let px = (ix + dx) as i64;
            let py = (iy + dy) as i64;
            if px < 0 || py < 0 || px >= group.w as i64 || py >= group.h as i64 {
                continue;
            }
            let p = group.px[(py * group.w as i64 + px) as usize];
            let wgt = wx * wy;
            acc[0] += p[0] * wgt;
            acc[1] += p[1] * wgt;
            acc[2] += p[2] * wgt;
            acc[3] += p[3] * wgt;
        }
    }
    acc
}

/// The device-pixel range belonging to CSS pixel `c` at this `scale`.
#[inline]
fn block(c: u32, scale: f32, limit: u32) -> (u32, u32) {
    let lo = ((c as f32 * scale).floor().max(0.0) as u32).min(limit);
    let hi = (((c + 1) as f32 * scale).ceil().min(limit as f32) as u32).clamp(lo, limit);
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_core::paint::ImageBits;
    use std::sync::Arc;

    const RED: Color = Color::rgb(255, 0, 0);
    const GREEN: Color = Color::rgb(0, 255, 0);
    const BLUE: Color = Color::rgb(0, 0, 255);
    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const BLACK: Color = Color::rgb(0, 0, 0);

    /// A list on a white canvas — an untouched pixel reads as the backdrop.
    fn list(items: Vec<PaintItem>) -> DisplayList {
        let mut dl = DisplayList::new();
        dl.backdrop = Color::WHITE;
        dl.items = items;
        dl
    }

    fn fill(x: f32, y: f32, w: f32, h: f32, color: Color) -> PaintItem {
        PaintItem::Fill {
            rect: Rect::new(x, y, w, h),
            color,
            radii: Corners::ZERO,
        }
    }

    fn clip(x: f32, y: f32, w: f32, h: f32) -> Clip {
        Clip {
            rect: Rect::new(x, y, w, h),
            radii: Corners::ZERO,
        }
    }

    /// The one thing a list promises, checked where it matters: the item that comes
    /// later is the one that shows.
    #[test]
    fn a_later_item_covers_an_earlier_one() {
        let dl = list(vec![
            fill(0.0, 0.0, 10.0, 10.0, RED),
            fill(5.0, 0.0, 10.0, 10.0, BLUE),
        ]);
        let f = render(&dl, 20, 10);
        assert_eq!(
            f.pixel(2, 5),
            [255, 0, 0, 255],
            "only the first fill reaches here"
        );
        assert_eq!(f.pixel(7, 5), [0, 0, 255, 255], "the second fill is on top");
        assert_eq!(f.pixel(15, 5), WHITE, "and neither covers the canvas");
    }

    /// A clip brackets what follows it and nothing before it — the same bracket the
    /// producer pushes around a scroll container's children.
    #[test]
    fn a_clip_bounds_only_what_follows_it() {
        let dl = list(vec![
            fill(0.0, 0.0, 20.0, 20.0, RED),
            PaintItem::PushClip(clip(0.0, 0.0, 8.0, 20.0)),
            fill(4.0, 0.0, 16.0, 20.0, BLUE),
            PaintItem::PopClip,
            fill(2.0, 10.0, 4.0, 4.0, GREEN),
        ]);
        let f = render(&dl, 20, 20);
        assert_eq!(f.pixel(2, 2), [255, 0, 0, 255]);
        assert_eq!(
            f.pixel(6, 2),
            [0, 0, 255, 255],
            "inside the clip the new fill shows"
        );
        assert_eq!(
            f.pixel(14, 2),
            [255, 0, 0, 255],
            "outside it the clipped fill never landed"
        );
        assert_eq!(
            f.pixel(3, 11),
            [0, 255, 0, 255],
            "the pop restored the open canvas"
        );
    }

    #[test]
    fn square_solid_borders_keep_their_mitre_colors() {
        let colors = [RED, GREEN, BLUE, Color::rgb(255, 255, 0)];
        let dl = list(vec![PaintItem::Border {
            rect: Rect::new(0.0, 0.0, 8.0, 8.0),
            widths: [2.0; 4],
            styles: [BorderStyle::Solid; 4],
            colors,
            radii: Corners::ZERO,
        }]);
        let f = render(&dl, 8, 8);
        let at = |x, y| f.pixel(x, y);
        let rgba = |color: Color| [color.r, color.g, color.b, color.a];
        assert_eq!(at(4, 0), rgba(RED), "top band");
        assert_eq!(at(7, 4), rgba(GREEN), "right band");
        assert_eq!(at(4, 7), rgba(BLUE), "bottom band");
        assert_eq!(at(0, 4), rgba(colors[3]), "left band");
        assert_eq!(at(1, 0), rgba(RED), "top owns the top-left triangle");
        assert_eq!(at(0, 1), rgba(colors[3]), "left owns the other triangle");
        assert_eq!(at(6, 0), rgba(RED), "top owns the top-right triangle");
        assert_eq!(at(7, 1), rgba(GREEN), "right owns the other triangle");
        assert_eq!(
            at(7, 6),
            rgba(GREEN),
            "right owns the bottom-right triangle"
        );
        assert_eq!(at(6, 7), rgba(BLUE), "bottom owns the other triangle");
        assert_eq!(at(1, 7), rgba(BLUE), "bottom owns the bottom-left triangle");
        assert_eq!(at(0, 6), rgba(colors[3]), "left owns the other triangle");
    }

    /// Group opacity is a sheet laid over the page, not a thinner version of every
    /// item: two opaque fills inside one group have to be as light where they overlap
    /// as where they do not.
    #[test]
    fn an_opacity_group_fades_as_one_sheet() {
        let dl = list(vec![
            PaintItem::PushOpacity(0.5),
            fill(0.0, 0.0, 10.0, 10.0, BLACK),
            fill(5.0, 0.0, 10.0, 10.0, BLACK),
            PaintItem::PopOpacity,
        ]);
        let f = render(&dl, 20, 10);
        let single = f.pixel(2, 5);
        let overlap = f.pixel(7, 5);
        assert_eq!(
            single, overlap,
            "the second fill cannot darken the first's own span"
        );
        assert!(
            (120..=135).contains(&single[0]),
            "half of white is grey, not white: {single:?}"
        );
    }

    /// An opacity group under a clip is still clipped: the brackets nest and neither
    /// one leaks past the other.
    #[test]
    fn a_group_inside_a_clip_is_still_clipped() {
        let dl = list(vec![
            PaintItem::PushClip(clip(0.0, 0.0, 8.0, 10.0)),
            PaintItem::PushOpacity(0.5),
            fill(0.0, 0.0, 20.0, 10.0, BLACK),
            PaintItem::PopOpacity,
            PaintItem::PopClip,
        ]);
        let f = render(&dl, 20, 10);
        assert!(
            (120..=135).contains(&f.pixel(2, 5)[0]),
            "inside the clip: faded"
        );
        assert_eq!(
            f.pixel(14, 5),
            WHITE,
            "outside it: nothing at all was drawn"
        );
    }

    /// A border is a band, not a box: the content edge keeps the colour underneath, and
    /// nothing of it lands outside the box.
    #[test]
    fn a_border_paints_only_its_band() {
        let dl = list(vec![
            fill(0.0, 0.0, 20.0, 20.0, GREEN),
            PaintItem::Border {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                widths: [4.0, 4.0, 4.0, 4.0],
                styles: [BorderStyle::Solid; 4],
                colors: [RED; 4],
                radii: Corners::ZERO,
            },
        ]);
        let f = render(&dl, 24, 24);
        assert_eq!(f.pixel(10, 2), [255, 0, 0, 255], "top band");
        assert_eq!(f.pixel(2, 10), [255, 0, 0, 255], "left band");
        assert_eq!(f.pixel(10, 17), [255, 0, 0, 255], "bottom band");
        assert_eq!(f.pixel(17, 10), [255, 0, 0, 255], "right band");
        assert_eq!(
            f.pixel(10, 10),
            [0, 255, 0, 255],
            "inside the padding edge is the fill"
        );
        assert_eq!(f.pixel(22, 22), WHITE, "and nothing reaches past the box");
    }

    /// Per-edge widths stay per-edge: a top rule is a top rule, not a picture frame.
    #[test]
    fn each_edge_keeps_its_own_width() {
        let dl = list(vec![PaintItem::Border {
            rect: Rect::new(0.0, 0.0, 20.0, 20.0),
            widths: [8.0, 0.0, 0.0, 0.0],
            styles: [
                BorderStyle::Solid,
                BorderStyle::None,
                BorderStyle::None,
                BorderStyle::None,
            ],
            colors: [RED; 4],
            radii: Corners::ZERO,
        }]);
        let f = render(&dl, 20, 20);
        assert_eq!(f.pixel(10, 3), [255, 0, 0, 255]);
        assert_eq!(f.pixel(10, 12), WHITE, "the band is 8px deep and no deeper");
        assert_eq!(
            f.pixel(2, 18),
            WHITE,
            "and the other three edges asked for nothing"
        );
    }

    /// Two edges of different widths meet at a corner neither owns outright: the wider
    /// one keeps it, which is what the normalised-distance claim is for.
    #[test]
    fn a_wider_edge_keeps_the_corner() {
        let dl = list(vec![PaintItem::Border {
            rect: Rect::new(0.0, 0.0, 20.0, 20.0),
            widths: [10.0, 2.0, 2.0, 2.0],
            styles: [BorderStyle::Solid; 4],
            colors: [RED, GREEN, GREEN, GREEN],
            radii: Corners::ZERO,
        }]);
        let f = render(&dl, 20, 20);
        assert_eq!(
            f.pixel(3, 3),
            [255, 0, 0, 255],
            "the 10px top edge reaches into the corner"
        );
        assert_eq!(
            f.pixel(1, 15),
            [0, 255, 0, 255],
            "under it, the 2px left edge is back"
        );
        assert_eq!(
            f.pixel(18, 10),
            [0, 255, 0, 255],
            "and the right edge is 2px of green"
        );
    }

    /// A rounded corner is not filled, and the arc — not the bounding box — is the edge.
    #[test]
    fn a_rounded_fill_cuts_its_corners() {
        let dl = list(vec![PaintItem::Fill {
            rect: Rect::new(0.0, 0.0, 20.0, 20.0),
            color: RED,
            radii: Corners::all(10.0),
        }]);
        let f = render(&dl, 20, 20);
        assert_eq!(
            f.pixel(10, 10),
            [255, 0, 0, 255],
            "the middle of the circle"
        );
        assert_eq!(f.pixel(0, 0), WHITE, "the corner is outside it");
        assert_eq!(
            f.pixel(0, 10),
            [255, 0, 0, 255],
            "the middle of the edge is inside it"
        );
        assert!(f.pixel(3, 2)[0] > 200, "and the arc runs between the two");
    }

    /// A clip's radii round the hole it cuts rather than being ignored for it.
    #[test]
    fn a_rounded_clip_rounds_what_it_holds() {
        let dl = list(vec![
            fill(0.0, 0.0, 20.0, 20.0, GREEN),
            PaintItem::PushClip(Clip {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                radii: Corners::all(10.0),
            }),
            fill(0.0, 0.0, 20.0, 20.0, RED),
            PaintItem::PopClip,
        ]);
        let f = render(&dl, 20, 20);
        assert_eq!(f.pixel(10, 10), [255, 0, 0, 255]);
        assert_eq!(
            f.pixel(0, 0),
            [0, 255, 0, 255],
            "outside the arc the clip held it back"
        );
    }

    /// A gradient's angle is CSS's: 90deg runs left to right, 0deg runs bottom to top.
    #[test]
    fn a_gradient_runs_the_css_angle() {
        let stops = vec![(0.0, BLACK), (1.0, Color::WHITE)];
        let dl = list(vec![PaintItem::Gradient {
            rect: Rect::new(0.0, 0.0, 20.0, 10.0),
            radii: Corners::ZERO,
            angle: 90.0,
            stops: stops.clone(),
        }]);
        let f = render(&dl, 20, 10);
        assert!(f.pixel(1, 5)[0] < 40, "the first stop leads on the left");
        assert!(
            f.pixel(18, 5)[0] > 215,
            "the last one finishes on the right"
        );
        let (up, down) = (f.pixel(9, 2)[0] as i32, f.pixel(9, 7)[0] as i32);
        assert!(
            (up - down).abs() < 12,
            "a horizontal run does not vary down the box: {up} {down}"
        );

        let dl = list(vec![PaintItem::Gradient {
            rect: Rect::new(0.0, 0.0, 10.0, 20.0),
            radii: Corners::ZERO,
            angle: 0.0,
            stops,
        }]);
        let f = render(&dl, 10, 20);
        assert!(
            f.pixel(5, 1)[0] > 215,
            "0deg is to top, so the last stop is at the top"
        );
        assert!(f.pixel(5, 18)[0] < 40, "and the first is at the bottom");
    }

    /// An outset shadow is its box grown, drawn before the box: the band outside is the
    /// shadow's own, the middle stays the background's.
    #[test]
    fn an_outset_shadow_lands_outside_the_box() {
        let dl = list(vec![
            PaintItem::Shadow {
                rect: Rect::new(10.0, 10.0, 20.0, 20.0),
                radii: Corners::ZERO,
                shadow: ShadowPx {
                    inset: false,
                    x: 0.0,
                    y: 0.0,
                    blur: 0.0,
                    spread: 4.0,
                    color: BLACK,
                },
            },
            fill(10.0, 10.0, 20.0, 20.0, Color::WHITE),
        ]);
        let f = render(&dl, 40, 40);
        assert_eq!(
            f.pixel(8, 20),
            [0, 0, 0, 255],
            "the spread reaches 4px past the box"
        );
        assert_eq!(f.pixel(35, 35), WHITE, "and no further than that");
        assert_eq!(
            f.pixel(20, 20),
            WHITE,
            "the background covers the shadow's own body"
        );
    }

    /// An inset shadow darkens the inside of the edge it is cast from and fades out a
    /// blur's width in — half as dark exactly on the edge, since a blurred edge covers
    /// half of itself.
    #[test]
    fn an_inset_shadow_fades_inward() {
        let dl = list(vec![
            fill(0.0, 0.0, 20.0, 20.0, Color::WHITE),
            PaintItem::Shadow {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                radii: Corners::ZERO,
                shadow: ShadowPx {
                    inset: true,
                    x: 0.0,
                    y: 0.0,
                    blur: 8.0,
                    spread: 0.0,
                    color: BLACK,
                },
            },
        ]);
        let f = render(&dl, 20, 20);
        let (rim, inwards, middle) = (f.pixel(0, 10)[0], f.pixel(2, 10)[0], f.pixel(10, 10)[0]);
        assert!(
            rim < inwards && inwards < middle,
            "the ramp runs inward: {rim} {inwards} {middle}"
        );
        assert!(rim < 160, "and it is a visible band, not a hairline: {rim}");
        assert_eq!(middle, 255, "gone a blur's width in");
    }

    /// A softening the font has left below zero softens nothing: the ramp is a ramp of no width,
    /// and the shadow's edge stays as crisp as one written `0`. The lengths now travel whole to
    /// the painter to be weighed, so a `calc(1em - 4px)` on a small box is a real way for a
    /// shadow to arrive here with a negative softening — the clamp is the reading the style's
    /// docs promise, and this is where it is kept honest.
    #[test]
    fn a_softening_the_font_leaves_below_zero_softens_nothing() {
        let frame = |blur: f32| {
            let dl = list(vec![
                PaintItem::Shadow {
                    rect: Rect::new(10.0, 10.0, 20.0, 20.0),
                    radii: Corners::ZERO,
                    shadow: ShadowPx {
                        inset: false,
                        x: 4.0,
                        y: 0.0,
                        blur,
                        spread: 0.0,
                        color: BLACK,
                    },
                },
                fill(10.0, 10.0, 20.0, 20.0, Color::WHITE),
            ]);
            render(&dl, 40, 40)
        };
        let crisp = frame(-4.0);
        assert_eq!(
            crisp.pixel(33, 20),
            [0, 0, 0, 255],
            "the offset still casts what the box does not cover"
        );
        assert_eq!(
            crisp.pixel(36, 20),
            WHITE,
            "and a softness the font has left below zero leaves the edge as crisp as a written 0"
        );
        let soft = frame(4.0);
        assert!(
            soft.pixel(36, 20)[0] < 255,
            "whereas a written 4px softens the same edge: {}",
            soft.pixel(36, 20)[0]
        );
    }

    /// A glyph quad is a blit: the atlas cell's coverage, in the run's colour.
    #[test]
    fn a_text_run_blits_its_atlas_and_takes_its_colour() {
        let inked = vec![255, 255, 255, 255, 0, 0, 0, 0];
        let mut dl = list(vec![PaintItem::Text(TextRun {
            color: RED,
            quads: vec![GlyphQuad {
                dst: Rect::new(0.0, 0.0, 2.0, 1.0),
                src: Rect::new(0.0, 0.0, 2.0, 1.0),
            }],
            chars: 1,
        })]);
        dl.atlas = Some(Arc::new(Atlas::new(2, 1, inked)));
        let f = render(&dl, 2, 1);
        assert_eq!(
            f.pixel(0, 0),
            [255, 0, 0, 255],
            "the inked cell takes the run's colour"
        );
        assert_eq!(
            f.pixel(1, 0),
            WHITE,
            "an empty cell holds nothing but the canvas"
        );
    }

    /// A shadow of letters is the letters, elsewhere and in another colour: the same quads blitted at
    /// the place the page wrote, under the word that casts them. A word with a shadow costs two inks,
    /// not one word with a fringe (§CSS-TEXT-DECOR-3 §4).
    #[test]
    fn a_shadow_of_letters_lands_where_the_page_put_it() {
        let glyph = |x: f32| GlyphQuad {
            dst: Rect::new(x, 0.0, 1.0, 1.0),
            src: Rect::new(0.0, 0.0, 1.0, 1.0),
        };
        let mut dl = list(vec![
            PaintItem::TextShadow {
                color: BLUE,
                blur: 0.0,
                quads: vec![glyph(2.0)],
            },
            PaintItem::Text(TextRun {
                color: RED,
                quads: vec![glyph(0.0)],
                chars: 1,
            }),
        ]);
        dl.atlas = Some(Arc::new(Atlas::new(1, 1, vec![255, 255, 255, 255])));
        let f = render(&dl, 4, 1);
        assert_eq!(
            f.pixel(0, 0),
            [255, 0, 0, 255],
            "the word stands where it was placed"
        );
        assert_eq!(
            f.pixel(2, 0),
            [0, 0, 255, 255],
            "and its copy stands two pixels along, in the colour the shadow was writ in"
        );
        assert_eq!(
            f.pixel(1, 0),
            WHITE,
            "nothing fills the room the letters are not in"
        );
    }

    /// `blur` is the one thing a shadow of letters can ask that a word never does. The coverage is
    /// then the mean of the texels within half the blur of the pixel rather than the one texel the
    /// pixel is sampled at, so ink reaches past the letters while the letters themselves give some of
    /// theirs back — and the mean is taken over the part of the sheet *this* letter was shaped into,
    /// not over the sheet: the cell next door belongs to another letter, and its ink leaking into this
    /// word's shadow is the difference between a soft edge and a smudged one (§CSS-TEXT-DECOR-3 §4).
    #[test]
    fn a_soft_shadow_spreads_past_the_letters_that_cast_it() {
        const INK: Color = Color::rgb(0, 0, 0);
        // A sheet of four cells, three of them inked — the fourth belongs to whatever letter comes
        // after — and a quad that carries only the first two. The frame is one row of five cells, so
        // cell two sits past the letters and cell four past the neighbour's ink as well.
        let row = |blur: f32| {
            let mut dl = list(vec![PaintItem::TextShadow {
                color: INK,
                blur,
                quads: vec![GlyphQuad {
                    dst: Rect::new(0.0, 0.0, 2.0, 1.0),
                    src: Rect::new(0.0, 0.0, 2.0, 1.0),
                }],
            }]);
            dl.atlas = Some(Arc::new(Atlas::new(
                4,
                1,
                vec![0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 0],
            )));
            render(&dl, 5, 1)
        };
        let (hard, soft) = (row(0.0), row(2.0));
        assert_eq!(
            hard.pixel(0, 0),
            [0, 0, 0, 255],
            "unsoftened, the copy is the word over again"
        );
        assert_eq!(
            hard.pixel(2, 0),
            WHITE,
            "and it stops where the letters stop"
        );
        let edge = soft.pixel(2, 0);
        assert!(
            edge[0] > 210 && edge[0] < 250 && edge[3] == 255,
            "softened, a little of the ink reaches the cell beside the letters — and only what the \
             letters themselves carry, not the inked cell of the neighbour beyond them: {edge:?}"
        );
        assert!(
            soft.pixel(0, 0)[0] > hard.pixel(0, 0)[0],
            "and the letter gives back some of its own ink, the same ink spread thinner: {:?} \
             against {:?}",
            soft.pixel(0, 0),
            hard.pixel(0, 0)
        );
        assert_eq!(
            soft.pixel(4, 0),
            WHITE,
            "while a cell no letter of this word reaches stays as bare as the page behind it"
        );
    }

    /// A background cut to letters keeps as much of itself as the ink keeps: the coverage is read out
    /// of the very texels the word is blitted from, so the background has the letter's own edge —
    /// half-inked edge and all — rather than a harder one this file invented (§CSS-BG-3 §2.7).
    #[test]
    fn a_background_cut_to_letters_lands_where_the_ink_lands() {
        // Three cells of one row: whole ink, half ink, none.
        let sheet = vec![255, 255, 255, 255, 255, 255, 255, 128, 0, 0, 0, 0];
        let mut dl = list(vec![
            PaintItem::PushTextClip(vec![MaskQuad {
                quad: GlyphQuad {
                    dst: Rect::new(0.0, 0.0, 3.0, 1.0),
                    src: Rect::new(0.0, 0.0, 3.0, 1.0),
                },
                clip: None,
            }]),
            fill(0.0, 0.0, 3.0, 1.0, BLUE),
            PaintItem::PopTextClip,
        ]);
        dl.atlas = Some(Arc::new(Atlas::new(3, 1, sheet)));
        let f = render(&dl, 3, 1);
        assert_eq!(
            f.pixel(0, 0),
            [0, 0, 255, 255],
            "a wholly inked letter keeps the whole background"
        );
        let half = f.pixel(1, 0);
        assert!(
            (half[0] as i32 - 127).abs() <= 3
                && (half[2] as i32 - 255).abs() <= 3
                && half[3] == 255,
            "half an inked letter holds half the background: {half:?}"
        );
        assert_eq!(
            f.pixel(2, 0),
            WHITE,
            "and where the letter is not, none of it is left"
        );
    }

    /// The box of the letters is only half of what a background is cut by: inside that box it is the
    /// coverage that decides, so a fill asked for the whole frame keeps the ink, loses the room
    /// between the letters, and — past the bracket — finds the frame open again.
    #[test]
    fn a_letter_cuts_only_the_background_between_its_brackets() {
        // One row of four cells: ink, nothing, ink, nothing. The middle of the letters' own box is a
        // hole the background has to fall into, and so is the last cell, which is the one the item
        // after the bracket takes back.
        let sheet = vec![
            255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0,
        ];
        let mut dl = list(vec![
            PaintItem::PushTextClip(vec![MaskQuad {
                quad: GlyphQuad {
                    dst: Rect::new(0.0, 0.0, 4.0, 1.0),
                    src: Rect::new(0.0, 0.0, 4.0, 1.0),
                },
                clip: None,
            }]),
            fill(0.0, 0.0, 4.0, 2.0, BLUE),
            PaintItem::PopTextClip,
            fill(3.0, 0.0, 1.0, 1.0, GREEN),
        ]);
        dl.atlas = Some(Arc::new(Atlas::new(4, 1, sheet)));
        let f = render(&dl, 4, 2);
        assert_eq!(
            f.pixel(0, 0),
            [0, 0, 255, 255],
            "an inked cell keeps the fill"
        );
        assert_eq!(
            f.pixel(2, 0),
            [0, 0, 255, 255],
            "and so does the next letter"
        );
        assert_eq!(
            f.pixel(1, 0),
            WHITE,
            "between the letters, inside their own box, none of it landed"
        );
        assert_eq!(
            f.pixel(3, 0),
            [0, 255, 0, 255],
            "and past the bracket the frame is open again"
        );
        assert_eq!(
            f.pixel(0, 1),
            WHITE,
            "below the letters, where no letter reaches, nothing is cut"
        );
    }

    /// A box with no words in it has no letters to cut to, and the empty bracket lets nothing through
    /// rather than everything: a background cut to nothing is a background that is not seen.
    #[test]
    fn a_background_cut_to_no_letters_is_a_background_not_seen() {
        let dl = list(vec![
            PaintItem::PushTextClip(Vec::new()),
            fill(0.0, 0.0, 4.0, 4.0, RED),
            PaintItem::PopTextClip,
        ]);
        let f = render(&dl, 4, 4);
        assert_eq!(f.pixel(1, 1), WHITE, "no letters, no ink, no background");
    }

    /// A background cut to no letters is a background not seen, and a background cut to letters
    /// nobody can see is the same thing. A word rolled out of sight by a scroll port is on the list,
    /// and the clip that hid it travels with its letters precisely so that a background spliced above
    /// the port cannot take the shape of ink no page shows (§CSS-BG-3 §3.2, §4.1).
    #[test]
    fn a_background_cut_to_letters_nobody_can_see_is_a_background_not_seen() {
        let mut dl = list(vec![
            PaintItem::PushTextClip(vec![MaskQuad {
                quad: GlyphQuad {
                    dst: Rect::new(0.0, 0.0, 1.0, 2.0),
                    src: Rect::new(0.0, 0.0, 1.0, 2.0),
                },
                // The port lies clean below the letter: none of it was ever drawn.
                clip: Some(Rect::new(0.0, 4.0, 1.0, 2.0)),
            }]),
            fill(0.0, 0.0, 1.0, 2.0, RED),
            PaintItem::PopTextClip,
        ]);
        // Wholly inked cells, so it is the clip and nothing else that empties the cut.
        dl.atlas = Some(Arc::new(Atlas::new(
            1,
            2,
            vec![255, 255, 255, 255, 255, 255, 255, 255],
        )));
        let f = render(&dl, 1, 2);
        assert_eq!(
            f.pixel(0, 0),
            WHITE,
            "the letter is whole but out of sight, so the cut is empty"
        );
        assert_eq!(
            f.pixel(0, 1),
            WHITE,
            "and nothing of the background reached the row beside it"
        );
    }

    /// A letter half out of a scroll port lends half of itself, and the half is really half: the clip
    /// the word was reached inside takes its share of every pixel by area, the way a square fill and a
    /// square clip are cut, so a background cut to a letter whose last row the port has swallowed
    /// halfway fades out over that row instead of being chopped along a pixel row this file chose
    /// (§CSS-BG-3 §3.2, §4.1).
    #[test]
    fn a_letter_half_out_of_sight_lends_only_the_half_that_is_seen() {
        // One column of four wholly inked cells, cut two and a half of them deep: the port's edge
        // falls in the middle of the third row, which is the row this test is about.
        let mut dl = list(vec![
            PaintItem::PushTextClip(vec![MaskQuad {
                quad: GlyphQuad {
                    dst: Rect::new(0.0, 0.0, 1.0, 4.0),
                    src: Rect::new(0.0, 0.0, 1.0, 4.0),
                },
                clip: Some(Rect::new(0.0, 0.0, 1.0, 2.5)),
            }]),
            fill(0.0, 0.0, 1.0, 4.0, BLUE),
            PaintItem::PopTextClip,
        ]);
        dl.atlas = Some(Arc::new(Atlas::new(1, 4, vec![255; 16])));
        let f = render(&dl, 1, 4);
        assert_eq!(
            f.pixel(0, 0),
            [0, 0, 255, 255],
            "the part of the letter inside the port keeps its ink"
        );
        assert_eq!(f.pixel(0, 1), [0, 0, 255, 255], "whole, row after row");
        let edge = f.pixel(0, 2);
        assert!(
            (edge[0] as i32 - 127).abs() <= 3
                && (edge[2] as i32 - 255).abs() <= 3
                && edge[3] == 255,
            "the row the port's edge runs through holds half the background: {edge:?}"
        );
        assert_eq!(
            f.pixel(0, 3),
            WHITE,
            "and below the port the letter lends nothing, however tall it is"
        );
    }

    /// A picture cut to letters travels by the sampled blit, which has no sample grid for a coverage
    /// to sit on, and so takes the letters' byte for the whole pixel. The colour rides with the alpha
    /// because the blit's source is premultiplied: the two scaled apart would leave a fringe.
    #[test]
    fn a_picture_cut_to_letters_takes_its_alpha_and_colour_together() {
        let bits = Arc::new(ImageBits {
            width: 1,
            height: 1,
            raster_scale: 1,
            rgba: Arc::new(vec![255, 0, 0, 255]),
            src: "test.png".to_string(),
            current_color: None,
        });
        let mut dl = list(vec![
            PaintItem::PushTextClip(vec![MaskQuad {
                quad: GlyphQuad {
                    dst: Rect::new(0.0, 0.0, 2.0, 1.0),
                    src: Rect::new(0.0, 0.0, 2.0, 1.0),
                },
                clip: None,
            }]),
            PaintItem::Image(ImageInstance {
                rect: Rect::new(0.0, 0.0, 2.0, 1.0),
                bits,
                src: Rect::new(0.0, 0.0, 1.0, 1.0),
                tint: None,
            }),
            PaintItem::PopTextClip,
        ]);
        dl.atlas = Some(Arc::new(Atlas::new(
            2,
            1,
            vec![255, 255, 255, 255, 0, 0, 0, 0],
        )));
        let f = render(&dl, 2, 1);
        assert_eq!(
            f.pixel(0, 0),
            [255, 0, 0, 255],
            "the inked letter keeps the picture whole"
        );
        assert_eq!(
            f.pixel(1, 0),
            WHITE,
            "and the empty one keeps none of it, fringe or no fringe"
        );
    }

    #[test]
    fn svg_current_color_is_tinted_without_recolouring_fixed_paths() {
        let bits = Arc::new(ImageBits {
            width: 2,
            height: 1,
            raster_scale: 1,
            rgba: Arc::new(vec![255, 0, 0, 255, 255, 255, 255, 255]),
            src: "icon.svg".to_string(),
            current_color: Some(Arc::new(vec![0, 255])),
        });
        let dl = list(vec![PaintItem::Image(ImageInstance {
            rect: Rect::new(0.0, 0.0, 2.0, 1.0),
            bits,
            src: Rect::new(0.0, 0.0, 2.0, 1.0),
            tint: Some(Color::rgb(0, 0, 255)),
        })]);
        let f = render(&dl, 2, 1);
        assert_eq!(f.pixel(0, 0), [255, 0, 0, 255]);
        assert_eq!(f.pixel(1, 0), [0, 0, 255, 255]);
    }

    #[test]
    fn supersampled_images_are_sampled_in_raster_coordinates() {
        // Two intrinsic pixels become four raster pixels. The left half is red
        // and the right half green, so a source rectangle left unscaled would
        // paint the whole destination red.
        let row: [u8; 16] = [
            255, 0, 0, 255, 255, 0, 0, 255, //
            0, 255, 0, 255, 0, 255, 0, 255,
        ];
        let bits = Arc::new(ImageBits {
            width: 2,
            height: 1,
            raster_scale: 2,
            rgba: Arc::new(row.repeat(2)),
            src: "icon.svg".to_string(),
            current_color: None,
        });
        let dl = list(vec![PaintItem::Image(ImageInstance {
            rect: Rect::new(0.0, 0.0, 4.0, 2.0),
            bits: bits.clone(),
            src: Rect::new(0.0, 0.0, 2.0, 1.0),
            tint: None,
        })]);
        let f = render(&dl, 4, 2);
        for y in 0..2u32 {
            assert_eq!(f.pixel(0, y), [255, 0, 0, 255]);
            assert_eq!(f.pixel(1, y), [255, 0, 0, 255]);
            assert_eq!(f.pixel(2, y), [0, 255, 0, 255]);
            assert_eq!(f.pixel(3, y), [0, 255, 0, 255]);
        }

        // Reducing that same picture to one pixel must average its coverage,
        // rather than throwing away the supersampled detail with a nearest texel.
        let dl = list(vec![PaintItem::Image(ImageInstance {
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            bits,
            src: Rect::new(0.0, 0.0, 2.0, 1.0),
            tint: None,
        })]);
        let f = render(&dl, 1, 1);
        assert_eq!(f.pixel(0, 0), [128, 128, 0, 255]);
    }

    /// An image takes the part of itself `object-fit` kept, stretched over its box.
    #[test]
    fn an_image_is_sampled_from_the_part_of_it_it_keeps() {
        let bits = Arc::new(ImageBits {
            width: 2,
            height: 2,
            raster_scale: 1,
            rgba: Arc::new(vec![
                255, 0, 0, 255, 0, 255, 0, 255, //
                0, 0, 255, 255, 255, 255, 255, 255,
            ]),
            src: "test.png".to_string(),
            current_color: None,
        });
        let dl = list(vec![PaintItem::Image(ImageInstance {
            rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            bits: bits.clone(),
            src: Rect::new(0.0, 0.0, 2.0, 2.0),
            tint: None,
        })]);
        let f = render(&dl, 4, 4);
        assert_eq!(f.pixel(0, 0), [255, 0, 0, 255]);
        assert_eq!(f.pixel(3, 0), [0, 255, 0, 255]);
        assert_eq!(f.pixel(0, 3), [0, 0, 255, 255]);
        assert_eq!(f.pixel(3, 3), WHITE);

        // Cropped to one texel, that texel spreads over the whole box.
        let dl = list(vec![PaintItem::Image(ImageInstance {
            rect: Rect::new(0.0, 0.0, 4.0, 4.0),
            bits,
            src: Rect::new(0.0, 0.0, 1.0, 1.0),
            tint: None,
        })]);
        let f = render(&dl, 4, 4);
        assert!(
            (0..16).all(|i| f.rgba[i * 4..i * 4 + 4] == [255, 0, 0, 255][..]),
            "the kept texel fills the box"
        );
    }

    /// A 2×2 sheet: red top-left, green top-right, blue bottom-left, white bottom-right —
    /// four colours a test can tell a copy from another copy's same corner by.
    fn four_cell() -> Arc<ImageBits> {
        Arc::new(ImageBits {
            width: 2,
            height: 2,
            raster_scale: 1,
            rgba: Arc::new(vec![
                255, 0, 0, 255, 0, 255, 0, 255, //
                0, 0, 255, 255, 255, 255, 255, 255,
            ]),
            src: "tile.png".to_string(),
            current_color: None,
        })
    }

    /// A tiling of the 2×2 sheet at the sheet's own size, which is every tiling nobody sized,
    /// over an area that is its own positioning area — a box with no border to paint under.
    fn tile(area: Rect, origin: Pt, repeat: BgRepeat) -> PaintItem {
        tile_at(area, origin, Sz::new(2.0, 2.0), repeat)
    }

    /// As [`tile`], but with each copy drawn `size` wide and tall — what `background-size`
    /// hands the raster, and the reason the sheet is sampled into a copy instead of laid over it.
    fn tile_at(area: Rect, origin: Pt, size: Sz, repeat: BgRepeat) -> PaintItem {
        tile_within(area, area, origin, size, repeat)
    }

    /// As [`tile_at`], with a positioning area `pad` inside the `area` the background paints
    /// over — the pair a bordered box hands the raster, and the two rects an axis that *fills* its
    /// room counts its copies against rather than runs past.
    fn tile_within(area: Rect, pad: Rect, origin: Pt, size: Sz, repeat: BgRepeat) -> PaintItem {
        PaintItem::Tile {
            area,
            pad,
            bits: four_cell(),
            origin,
            size,
            repeat,
        }
    }

    /// A background picture repeats at its own size: two CSS pixels here, so a six-by-four
    /// area is three copies across and two down, and every copy shows the same four cells in
    /// the same order (§CSS-BG-3 §2.4).
    #[test]
    fn a_tiled_background_repeats_at_its_own_size() {
        let dl = list(vec![tile(
            Rect::new(0.0, 0.0, 6.0, 4.0),
            Pt::ZERO,
            BgRepeat::BOTH,
        )]);
        let f = render(&dl, 6, 4);
        for x in (0..6).step_by(2) {
            assert_eq!(
                f.pixel(x, 0),
                [255, 0, 0, 255],
                "every copy starts red at x {x}"
            );
            assert_eq!(f.pixel(x + 1, 0), [0, 255, 0, 255]);
            assert_eq!(
                f.pixel(x, 3),
                [0, 0, 255, 255],
                "the second row down is a copy too"
            );
            assert_eq!(f.pixel(x + 1, 3), WHITE);
        }
    }

    /// The copy the area has no room for loses the part of the picture that falls past the
    /// edge — it is cut, not squeezed. Squeezing would put the sheet's right-hand cells in
    /// the last column; cutting leaves the left-hand ones there, which is what a wallpaper
    /// running off the edge of a box looks like.
    #[test]
    fn a_copy_that_does_not_fit_is_cut_rather_than_squeezed() {
        let dl = list(vec![tile(
            Rect::new(0.0, 0.0, 3.0, 3.0),
            Pt::ZERO,
            BgRepeat::BOTH,
        )]);
        let f = render(&dl, 3, 3);
        assert_eq!(
            f.pixel(2, 0),
            [255, 0, 0, 255],
            "the cut copy still leads with its own corner"
        );
        assert_eq!(
            f.pixel(2, 1),
            [0, 0, 255, 255],
            "and not its neighbour's colour"
        );
        assert_eq!(
            f.pixel(2, 2),
            [255, 0, 0, 255],
            "the copy cut on both edges starts over"
        );
    }

    /// `no-repeat` is the same walk after one copy, starting where the box's padding begins
    /// rather than where its border does — which is why the corner of the area can be bare.
    #[test]
    fn one_copy_starts_where_the_box_told_it_to() {
        let dl = list(vec![tile(
            Rect::new(0.0, 0.0, 6.0, 6.0),
            Pt { x: 1.0, y: 1.0 },
            BgRepeat::NONE,
        )]);
        let f = render(&dl, 6, 6);
        assert_eq!(
            f.pixel(0, 0),
            WHITE,
            "the band before the origin is the colour behind"
        );
        assert_eq!(
            f.pixel(1, 1),
            [255, 0, 0, 255],
            "the copy starts at the origin"
        );
        assert_eq!(
            f.pixel(2, 1),
            [0, 255, 0, 255],
            "and shows its own second cell"
        );
        assert_eq!(f.pixel(3, 3), WHITE, "and it is the only copy");
    }

    /// A picture pushed along its box moves the tiling's grid with it, and the grid runs both
    /// ways from where the position put it (§CSS-BG-3 §2.4). So the area's leading edge shows
    /// the tail of the copy that began before it — a wallpaper shifted right by three pixels
    /// does not begin with three pixels of bare background colour, it begins mid-picture.
    #[test]
    fn a_positioned_tiling_runs_backwards_as_well_as_forwards() {
        let dl = list(vec![tile(
            Rect::new(0.0, 0.0, 6.0, 2.0),
            Pt { x: 3.0, y: 0.0 },
            BgRepeat::BOTH,
        )]);
        let f = render(&dl, 6, 2);
        assert_eq!(
            f.pixel(0, 0),
            [0, 255, 0, 255],
            "the copy that started off the left edge"
        );
        assert_eq!(
            f.pixel(0, 1),
            WHITE,
            "shows its second cell, then its second row"
        );
        assert_eq!(
            f.pixel(1, 0),
            [255, 0, 0, 255],
            "and the stride carries on from there"
        );
        assert_eq!(
            f.pixel(3, 0),
            [255, 0, 0, 255],
            "the copy the page positioned is there too"
        );
        assert_eq!(f.pixel(4, 0), [0, 255, 0, 255]);
        assert_eq!(
            f.pixel(5, 0),
            [255, 0, 0, 255],
            "and the last copy is cut at the far edge"
        );
    }

    /// `no-repeat` takes the anchored copy and no other: pulled past the edge, it loses the
    /// part of itself that falls outside — the column of the picture that survives is the one
    /// still over the box — and no second copy appears to fill the gap it left.
    #[test]
    fn one_copy_pulled_past_the_edge_loses_its_own_part() {
        let dl = list(vec![tile(
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Pt { x: -1.0, y: 0.0 },
            BgRepeat::NONE,
        )]);
        let f = render(&dl, 4, 4);
        assert_eq!(
            f.pixel(0, 0),
            [0, 255, 0, 255],
            "the sheet's right-hand column, not its left"
        );
        assert_eq!(
            f.pixel(1, 0),
            WHITE,
            "and that is the only copy the box gets"
        );
    }

    /// A copy drawn bigger than the sheet it came from shows the picture at that size, not the
    /// sheet's own pixels floating in the middle of it: a 2×2 sheet over four CSS pixels is four
    /// cells of two pixels apiece, sampled nearest-texel like every other scaled picture here.
    #[test]
    fn an_upscaled_copy_spreads_the_picture_over_the_room_it_was_given() {
        let dl = list(vec![tile_at(
            Rect::new(0.0, 0.0, 4.0, 4.0),
            Pt::ZERO,
            Sz::new(4.0, 4.0),
            BgRepeat::NONE,
        )]);
        let f = render(&dl, 4, 4);
        let (r, g, b) = ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]);
        let cells = [
            [r, r, g, g], //
            [r, r, g, g],
            [b, b, WHITE, WHITE],
            [b, b, WHITE, WHITE],
        ];
        for y in 0..4u32 {
            for x in 0..4u32 {
                assert_eq!(
                    f.pixel(x, y),
                    cells[y as usize][x as usize],
                    "one texel over the two pixels it was scaled to, at {x},{y}"
                );
            }
        }
    }

    /// The grid steps by the size the page asked for, not by the file: a 2×2 sheet drawn four
    /// pixels wide covers an eight-by-four area with two copies, not four across.
    #[test]
    fn a_sized_copy_steps_the_grid_at_its_own_size() {
        let dl = list(vec![tile_at(
            Rect::new(0.0, 0.0, 8.0, 4.0),
            Pt::ZERO,
            Sz::new(4.0, 4.0),
            BgRepeat::BOTH,
        )]);
        let f = render(&dl, 8, 4);
        for x in [0, 4] {
            assert_eq!(
                f.pixel(x, 0),
                [255, 0, 0, 255],
                "a copy begins every four pixels, not two"
            );
            assert_eq!(f.pixel(x + 1, 0), [255, 0, 0, 255]);
            assert_eq!(
                f.pixel(x + 2, 0),
                [0, 255, 0, 255],
                "each copy is the picture, scaled"
            );
            assert_eq!(f.pixel(x + 3, 1), [0, 255, 0, 255]);
            assert_eq!(
                f.pixel(x + 3, 3),
                WHITE,
                "and the copies stack in rows of four as well"
            );
        }
    }

    /// Scaled, the seam an area's edge cuts a copy at is measured on the copy's own scale: the
    /// third pixel of a four-pixel-wide copy squeezed into three is already the sheet's second
    /// column, because half a pixel of the copy is a whole texel of the picture. Cutting the
    /// *pixels* instead would leave that third one showing the sheet's first column.
    #[test]
    fn a_cut_copy_loses_its_part_of_the_picture_at_the_scaled_seam() {
        let dl = list(vec![tile_at(
            Rect::new(0.0, 0.0, 3.0, 4.0),
            Pt::ZERO,
            Sz::new(4.0, 4.0),
            BgRepeat::NONE,
        )]);
        let f = render(&dl, 3, 4);
        assert_eq!(
            f.pixel(1, 0),
            [255, 0, 0, 255],
            "the copy's first column is the sheet's first"
        );
        assert_eq!(
            f.pixel(2, 0),
            [0, 255, 0, 255],
            "and the last pixel standing is past the seam"
        );
        assert_eq!(
            f.pixel(2, 2),
            WHITE,
            "which holds down the copy as well as across it"
        );
        assert_eq!(
            f.pixel(0, 3),
            [0, 0, 255, 255],
            "and the row it was cut from is still its own"
        );
    }

    /// Scaled the other way, one pixel of a copy is worth more than one texel and the sample
    /// still lands on a single texel: the pixel's centre decides which, so a 2×2 sheet drawn one
    /// pixel wide shows its bottom-right cell and not a blur of all four — and not the red the
    /// unscaled arithmetic would have picked.
    #[test]
    fn a_downscaled_copy_samples_the_texel_it_lands_on() {
        let dl = list(vec![
            fill(0.0, 0.0, 2.0, 2.0, RED),
            tile_at(
                Rect::new(0.0, 0.0, 2.0, 2.0),
                Pt::ZERO,
                Sz::new(1.0, 1.0),
                BgRepeat::NONE,
            ),
        ]);
        let f = render(&dl, 2, 2);
        assert_eq!(
            f.pixel(0, 0),
            WHITE,
            "the texel the copy's one pixel is centred on"
        );
        assert_eq!(f.pixel(1, 1), [255, 0, 0, 255], "and no copy beyond it");
    }

    /// `repeat-x` is `repeat no-repeat` written as one word: the copies run the area's whole width
    /// and the pattern is one row deep, so the second row down stays the colour behind however far
    /// the area goes down (§CSS-BG-3 §2.4).
    #[test]
    fn repeating_along_one_axis_leaves_the_other_a_single_row() {
        let dl = list(vec![
            fill(0.0, 0.0, 6.0, 4.0, BLACK),
            tile(Rect::new(0.0, 0.0, 6.0, 4.0), Pt::ZERO, BgRepeat::X),
        ]);
        let f = render(&dl, 6, 4);
        for x in (0..6).step_by(2) {
            assert_eq!(
                f.pixel(x, 0),
                [255, 0, 0, 255],
                "a copy starts every two pixels, at {x}"
            );
            assert_eq!(
                f.pixel(x + 1, 1),
                WHITE,
                "and the row shows all four of its cells"
            );
        }
        assert_eq!(
            f.pixel(0, 2),
            [0, 0, 0, 255],
            "and the row below it is the colour behind"
        );
        assert_eq!(
            f.pixel(5, 3),
            [0, 0, 0, 255],
            "right down to the area's far corner"
        );
    }

    /// The same written the other way: copies down, and one column of them across.
    #[test]
    fn repeating_down_one_axis_leaves_the_other_a_single_column() {
        let dl = list(vec![
            fill(0.0, 0.0, 4.0, 6.0, BLACK),
            tile(Rect::new(0.0, 0.0, 4.0, 6.0), Pt::ZERO, BgRepeat::Y),
        ]);
        let f = render(&dl, 4, 6);
        for y in (0..6).step_by(2) {
            assert_eq!(
                f.pixel(0, y),
                [255, 0, 0, 255],
                "a copy starts every two rows, at {y}"
            );
            assert_eq!(
                f.pixel(1, y + 1),
                WHITE,
                "and the column shows all four of its cells"
            );
        }
        assert_eq!(
            f.pixel(2, 0),
            [0, 0, 0, 255],
            "and the column beside it is the colour behind"
        );
    }

    /// `space` takes the copies the positioning area holds whole and shares the room they leave
    /// over out between them, the first pinned to the area's near edge and the last to its far one
    /// (§CSS-BG-3 §2.4). Three four-pixel copies over fourteen pixels therefore stand five pixels
    /// apart and leave a pixel of background colour at each seam — and the position the page wrote
    /// asks nothing, because an axis that fills its area has no room left to put one in.
    #[test]
    fn a_spaced_axis_shares_the_leftover_room_between_its_copies() {
        let dl = list(vec![
            fill(0.0, 0.0, 14.0, 4.0, BLACK),
            tile_at(
                Rect::new(0.0, 0.0, 14.0, 4.0),
                Pt { x: 6.0, y: 0.0 },
                Sz::new(4.0, 4.0),
                BgRepeat {
                    x: RepeatAxis::Space,
                    y: RepeatAxis::NoRepeat,
                },
            ),
        ]);
        let f = render(&dl, 14, 4);
        for x in [0, 5, 10] {
            assert_eq!(
                f.pixel(x, 0),
                [255, 0, 0, 255],
                "a copy begins at {x}, position or none"
            );
            assert_eq!(f.pixel(x + 1, 0), [255, 0, 0, 255]);
            assert_eq!(
                f.pixel(x + 2, 0),
                [0, 255, 0, 255],
                "and is the picture, four pixels wide"
            );
            assert_eq!(
                f.pixel(x, 2),
                [0, 0, 255, 255],
                "down its full height as well"
            );
        }
        assert_eq!(
            f.pixel(4, 0),
            [0, 0, 0, 255],
            "the room between the first two copies"
        );
        assert_eq!(
            f.pixel(9, 0),
            [0, 0, 0, 255],
            "and the room between the last two"
        );
        assert_eq!(
            f.pixel(13, 0),
            [0, 255, 0, 255],
            "the last copy ends on the area's own edge"
        );
    }

    /// Room for one copy is room to share out among nothing, and `space` comes back to the copy the
    /// page positioned — the one case left where its position is asked, and the reason the copy
    /// starts at the pixel the page asked for rather than at the area's edge (§CSS-BG-3 §2.4).
    #[test]
    fn a_spaced_axis_with_room_for_one_copy_is_the_positioned_copy() {
        let dl = list(vec![
            fill(0.0, 0.0, 8.0, 2.0, BLACK),
            tile_within(
                Rect::new(0.0, 0.0, 8.0, 2.0),
                Rect::new(0.0, 0.0, 3.0, 2.0),
                Pt { x: 1.0, y: 0.0 },
                Sz::new(2.0, 2.0),
                BgRepeat {
                    x: RepeatAxis::Space,
                    y: RepeatAxis::NoRepeat,
                },
            ),
        ]);
        let f = render(&dl, 8, 2);
        assert_eq!(
            f.pixel(0, 0),
            [0, 0, 0, 255],
            "the room before the copy is the colour behind"
        );
        assert_eq!(
            f.pixel(1, 0),
            [255, 0, 0, 255],
            "the copy is where the page put it"
        );
        assert_eq!(f.pixel(2, 0), [0, 255, 0, 255]);
        assert_eq!(
            f.pixel(3, 0),
            [0, 0, 0, 255],
            "and no copy runs on into the rest of the area"
        );
        assert_eq!(f.pixel(7, 0), [0, 0, 0, 255], "however far the area goes");
    }

    /// `round` counts the copies as `space` does and then scales them, along its own axis only,
    /// until they fill the area exactly — gaps and all (§CSS-BG-3 §2.4). Five-pixel copies over
    /// twelve pixels fit two of them with a pixel and a half to spare, so two copies of six pixels
    /// are drawn instead: no third copy starts at five, and the area's far edge is picture rather
    /// than background colour.
    #[test]
    fn a_rounded_axis_scales_whole_copies_until_the_area_is_full() {
        let dl = list(vec![
            fill(0.0, 0.0, 12.0, 6.0, BLACK),
            tile_at(
                Rect::new(0.0, 0.0, 12.0, 6.0),
                Pt::ZERO,
                Sz::new(5.0, 5.0),
                BgRepeat {
                    x: RepeatAxis::Round,
                    y: RepeatAxis::Round,
                },
            ),
        ]);
        let f = render(&dl, 12, 6);
        assert_eq!(
            f.pixel(0, 0),
            [255, 0, 0, 255],
            "the first copy, wider than it was asked"
        );
        assert_eq!(
            f.pixel(3, 0),
            [0, 255, 0, 255],
            "its second column now beginning at three"
        );
        assert_eq!(
            f.pixel(5, 0),
            [0, 255, 0, 255],
            "and running to the area's middle"
        );
        assert_eq!(
            f.pixel(6, 0),
            [255, 0, 0, 255],
            "where the second copy starts over"
        );
        assert_eq!(
            f.pixel(11, 5),
            WHITE,
            "and the second fills to the far corner"
        );
        assert_eq!(
            f.pixel(0, 3),
            [0, 0, 255, 255],
            "the height rounded the same way"
        );
    }

    /// An area with room for less than one copy is not an area with room for none: `round` scales
    /// that one copy down to the room it was given (§CSS-BG-3 §2.4). A copy cut at the edge
    /// instead would leave the picture's own right-hand column off the area altogether.
    #[test]
    fn a_rounded_axis_with_room_for_less_than_one_copy_shrinks_it_to_fit() {
        let dl = list(vec![
            fill(0.0, 0.0, 3.0, 3.0, BLACK),
            tile_at(
                Rect::new(0.0, 0.0, 3.0, 3.0),
                Pt::ZERO,
                Sz::new(5.0, 5.0),
                BgRepeat {
                    x: RepeatAxis::Round,
                    y: RepeatAxis::Round,
                },
            ),
        ]);
        let f = render(&dl, 3, 3);
        assert_eq!(
            f.pixel(0, 0),
            [255, 0, 0, 255],
            "the copy still starts with its own corner"
        );
        assert_eq!(
            f.pixel(2, 0),
            [0, 255, 0, 255],
            "and gives the area's far edge its far column"
        );
        assert_eq!(f.pixel(0, 2), [0, 0, 255, 255], "down as well as across");
        assert_eq!(
            f.pixel(2, 2),
            WHITE,
            "the whole picture inside three pixels"
        );
    }

    /// The copies `space` and `round` count are counted against the positioning area and stop
    /// there, while a tiling that runs on paints under the border as well (§CSS-BG-3 §2.4, §4.6).
    /// Eight pixels of padding box inside twelve of border box is four copies of two, and the
    /// border's own band on either side stays the colour behind it.
    #[test]
    fn a_rounded_axis_fills_the_positioning_area_and_not_the_border() {
        let dl = list(vec![
            fill(0.0, 0.0, 12.0, 2.0, BLACK),
            tile_within(
                Rect::new(0.0, 0.0, 12.0, 2.0),
                Rect::new(2.0, 0.0, 8.0, 2.0),
                Pt { x: 2.0, y: 0.0 },
                Sz::new(2.0, 2.0),
                BgRepeat {
                    x: RepeatAxis::Round,
                    y: RepeatAxis::Round,
                },
            ),
        ]);
        let f = render(&dl, 12, 2);
        assert_eq!(
            f.pixel(0, 0),
            [0, 0, 0, 255],
            "the border's band is not the copies' to fill"
        );
        assert_eq!(f.pixel(1, 0), [0, 0, 0, 255]);
        for x in [2, 4, 6, 8] {
            assert_eq!(
                f.pixel(x, 0),
                [255, 0, 0, 255],
                "a copy at {x}, none of them cut"
            );
            assert_eq!(f.pixel(x + 1, 0), [0, 255, 0, 255]);
        }
        assert_eq!(
            f.pixel(10, 0),
            [0, 0, 0, 255],
            "and the band past the padding box is bare too"
        );
    }

    /// `origin` is the scroll offset: it moves the viewport, not the page.
    #[test]
    fn an_origin_moves_the_viewport_not_the_page() {
        let dl = list(vec![fill(0.0, 0.0, 10.0, 10.0, RED)]);
        let f = render_scaled(&dl, Pt { x: 5.0, y: 5.0 }, 10, 10, 1.0);
        assert_eq!(
            f.pixel(2, 2),
            [255, 0, 0, 255],
            "layer 7,7 is still inside the fill"
        );
        assert_eq!(f.pixel(6, 6), WHITE, "layer 11,11 is past its edge");
    }

    /// [`PaintItem::PushFixed`] is the scope that refuses to follow the frame: what it holds is
    /// measured from the frame's own corner, which is all a background pinned to the window has
    /// ever asked of a raster, and the reason a scroll cannot be folded into a list written once
    /// for a whole page.
    #[test]
    fn a_pinned_item_stands_with_the_frame() {
        let dl = list(vec![
            PaintItem::PushFixed,
            fill(0.0, 2.0, 2.0, 2.0, BLUE),
            PaintItem::PopFixed,
            fill(0.0, 6.0, 2.0, 2.0, RED),
        ]);
        // Two pixels down the page: the page's own rect has come up into the frame, and the pinned
        // one has stayed exactly where the frame can see it.
        let f = render_scaled(&dl, Pt { x: 0.0, y: 2.0 }, 4, 8, 1.0);
        assert_eq!(
            f.pixel(0, 3),
            [0, 0, 255, 255],
            "the pinned fill holds the frame's own ground"
        );
        assert_eq!(
            f.pixel(0, 1),
            WHITE,
            "and none of it came up the frame with the page"
        );
        assert_eq!(
            f.pixel(0, 5),
            [255, 0, 0, 255],
            "the page's own fill moved with the frame"
        );
        // At the top of the page the two grounds are one ground, and both rects stand where they
        // stand — which is why a page that has not moved tells the two values nothing apart.
        let f = render_scaled(&dl, Pt::ZERO, 4, 8, 1.0);
        assert_eq!(
            f.pixel(0, 3),
            [0, 0, 255, 255],
            "the pinned fill has nowhere else to be held at the top"
        );
        assert_eq!(
            f.pixel(0, 7),
            [255, 0, 0, 255],
            "and the page's own keeps its own place"
        );
    }

    /// A device-resolution frame keeps the fine grid instead of averaging it
    /// back to one CSS pixel before a high-DPI view stretches it.
    #[test]
    fn a_device_frame_keeps_the_fine_grid() {
        let dl = list(vec![fill(0.0, 0.0, 0.5, 1.0, BLACK)]);
        let device = render_device(&dl, Pt::ZERO, 1, 1, 2.0);
        assert_eq!((device.width, device.height), (2, 2));
        assert_eq!(device.pixel(0, 0), [0, 0, 0, 255]);
        assert_eq!(device.pixel(1, 0), WHITE);

        let css = render_scaled(&dl, Pt::ZERO, 1, 1, 2.0);
        assert_eq!((css.width, css.height), (1, 1));
        assert!((110..=145).contains(&css.pixel(0, 0)[0]));
    }

    /// A half-covered column stays half-covered at either scale — the finer grid
    /// antialiases, it does not change which pixels get painted.
    #[test]
    fn a_half_pixel_edge_stays_half_covered_at_either_scale() {
        let dl = list(vec![fill(0.0, 0.0, 4.5, 10.0, BLACK)]);
        for scale in [1.0, 2.0] {
            let f = render_scaled(&dl, Pt { x: 0.0, y: 0.0 }, 6, 10, scale);
            assert_eq!(
                f.pixel(3, 5),
                [0, 0, 0, 255],
                "fully covered at scale {scale}"
            );
            let half = f.pixel(4, 5)[0];
            assert!(
                (110..=145).contains(&half),
                "half covered at scale {scale}: {half}"
            );
            assert_eq!(
                f.pixel(5, 5),
                WHITE,
                "and the next column is outside at {scale}"
            );
        }
    }

    /// Nothing an item can arrive as is a reason to fail: a zero-width rect, a clear
    /// colour, an empty run and a zero-width rule all pass through drawing nothing.
    #[test]
    fn degenerate_items_draw_nothing_and_harm_nothing() {
        let dl = list(vec![
            fill(0.0, 0.0, 0.0, 10.0, RED),
            fill(5.0, 5.0, 4.0, 4.0, Color::TRANSPARENT),
            PaintItem::Text(TextRun {
                color: RED,
                quads: vec![],
                chars: 0,
            }),
            PaintItem::Line {
                from: (0.0, 0.0),
                to: (0.0, 0.0),
                width: 0.0,
                color: RED,
                style: DecoStyle::Solid,
            },
            PaintItem::PushClip(clip(0.0, 0.0, 8.0, 8.0)),
            PaintItem::PopClip,
        ]);
        let f = render(&dl, 8, 8);
        assert!(
            f.rgba.chunks(4).all(|p| p == WHITE),
            "nothing landed anywhere"
        );
    }

    /// One rule, three pixels thick and forty long, drawn in one of the shapes a decoration can
    /// ask for. All four sit on the same segment — same columns at either end, same middle row —
    /// and differ only in how the ink between them is arranged.
    fn rule(style: DecoStyle) -> PaintItem {
        PaintItem::Line {
            from: (0.0, 5.0),
            to: (40.0, 5.0),
            width: 3.0,
            color: BLACK,
            style,
        }
    }

    /// The lengths of the inked stretches of a row, with the clean columns between them dropped:
    /// a solid rule reads as one stretch of its whole length, a dashed one as a pattern.
    fn stretches(f: &Frame, y: u32, w: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut run = 0u32;
        for x in 0..w {
            if f.pixel(x, y) == WHITE {
                if run > 0 {
                    out.push(run);
                    run = 0;
                }
            } else {
                run += 1;
            }
        }
        if run > 0 {
            out.push(run);
        }
        out
    }

    /// The four shapes `text-decoration-style` has, read off a frame. The lengths of the dashes
    /// are the ones an edge of the same weight dashes at, the pair of a `double` is the same three
    /// thirds a `double` border splits into, and the wave is the one shape the spec leaves to say
    /// nothing about — so what is checked here is that each is the rule it is named for, drawn on
    /// the segment the letters gave it.
    #[test]
    fn a_rule_is_drawn_in_the_shape_the_page_asked_for() {
        let (w, h) = (40u32, 12u32);

        // `solid`: the three rows its own width covers, unbroken end to end, the outer two of them
        // half-covered because a three-pixel rule centred on a row boundary straddles them.
        let f = render(&list(vec![rule(DecoStyle::Solid)]), w, h);
        for y in 3..7u32 {
            assert_eq!(
                stretches(&f, y, w),
                vec![w],
                "a solid rule is unbroken, at row {y}"
            );
        }
        assert_eq!(
            f.pixel(20, 4),
            [0, 0, 0, 255],
            "its middle rows are wholly its own"
        );
        let edge = f.pixel(20, 3)[0];
        assert!(
            (110..=145).contains(&edge),
            "and its edge rows are half: {edge}"
        );
        assert_eq!(
            f.pixel(20, 2),
            WHITE,
            "no thicker than the width it was given"
        );
        assert_eq!(f.pixel(20, 7), WHITE, "on either side of it");

        // `dashed`: three widths of dash and one of gap, counted from the rule's own beginning —
        // nine pixels of ink, three of canvas, from the first letter to the last.
        let f = render(&list(vec![rule(DecoStyle::Dashed)]), w, h);
        assert_eq!(
            stretches(&f, 5, w),
            vec![9, 9, 9, 4],
            "the dash, the gap, and the rule's end"
        );
        assert_eq!(
            stretches(&f, 4, w),
            vec![9, 9, 9, 4],
            "the whole width dashed alike"
        );

        // `dotted`: one width of dot and one of gap, so twice as many marks in the same room.
        let f = render(&list(vec![rule(DecoStyle::Dotted)]), w, h);
        assert_eq!(stretches(&f, 5, w), vec![3; 7], "a dot every two widths");

        // `double`: two rules of its width with a gap of its width between them, the pair centred
        // where the single rule sat — so the middle rows are the gap and both outsides are ink.
        let f = render(&list(vec![rule(DecoStyle::Double)]), w, h);
        assert_eq!(stretches(&f, 2, w), vec![w], "the upper of the two rules");
        assert_eq!(stretches(&f, 7, w), vec![w], "and the lower");
        assert_eq!(
            stretches(&f, 4, w),
            Vec::<u32>::new(),
            "the gap between them is the page's own"
        );
        assert_eq!(
            stretches(&f, 5, w),
            Vec::<u32>::new(),
            "which is where a solid rule sat"
        );

        // `wavy`: the same rule with its centre line swung one width either side. No row of it is
        // straight, it reaches no further than the swing takes it, and it covers more rows than the
        // plain rule does because of the way it goes up and down.
        let f = render(&list(vec![rule(DecoStyle::Wavy)]), w, h);
        for y in [10u32, 11] {
            assert_eq!(
                stretches(&f, y, w),
                Vec::<u32>::new(),
                "half a width plus the swing: {y}"
            );
        }
        let rows = (0..h).filter(|y| !stretches(&f, *y, w).is_empty()).count();
        assert!(
            rows > 3,
            "a wave lies across more rows than a straight rule: {rows}"
        );
        for y in 0..h {
            assert!(
                stretches(&f, y, w).iter().all(|s| *s < w),
                "no row of a wave is unbroken the whole length: row {y}"
            );
        }
    }

    /// A transformed scope carries what follows it onto the page: the plane's map decides where
    /// the group's ink lands, exactly as an opacity group's alpha decides how it lands.
    #[test]
    fn a_transform_moves_what_follows_it() {
        let dl = list(vec![
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]),
            fill(10.0, 10.0, 20.0, 20.0, RED),
            PaintItem::PopTransform,
        ]);
        let frame = render(&dl, 80, 40);
        assert_eq!(
            frame.pixel(40, 10),
            [255, 0, 0, 255],
            "the fill, 30px right of where it was drawn"
        );
        assert_eq!(frame.pixel(59, 29), [255, 0, 0, 255]);
        assert_eq!(
            frame.pixel(10, 10),
            WHITE,
            "and nothing left where the plane drew it"
        );
    }

    #[test]
    fn a_rotation_turns_the_plane() {
        // `translate(30, 0) rotate(90deg)`: the functions multiply left to right, so the
        // rotation is about the plane's own origin and the translation carries the result —
        // a point (x, y) lands at (30 - y, x).
        let dl = list(vec![
            PaintItem::PushTransform([0.0, 1.0, -1.0, 0.0, 30.0, 0.0]),
            fill(0.0, 0.0, 10.0, 10.0, RED),
            PaintItem::PopTransform,
        ]);
        let frame = render(&dl, 64, 32);
        assert_eq!(frame.pixel(25, 5), [255, 0, 0, 255], "the turned square");
        assert_eq!(
            frame.pixel(5, 5),
            WHITE,
            "where the square was drawn is empty"
        );
    }

    #[test]
    fn a_scale_grows_the_plane() {
        let dl = list(vec![
            PaintItem::PushTransform([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]),
            fill(5.0, 5.0, 10.0, 10.0, RED),
            PaintItem::PopTransform,
        ]);
        let frame = render(&dl, 64, 48);
        assert_eq!(frame.pixel(20, 20), [255, 0, 0, 255], "the doubled square");
        assert_eq!(frame.pixel(2, 2), WHITE, "outside what it grew to");
    }

    #[test]
    fn planes_nest_the_way_boxes_nest() {
        let dl = list(vec![
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]),
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 0.0, 20.0]),
            fill(0.0, 0.0, 10.0, 10.0, RED),
            PaintItem::PopTransform,
            PaintItem::PopTransform,
        ]);
        let frame = render(&dl, 64, 48);
        assert_eq!(frame.pixel(30, 20), [255, 0, 0, 255]);
        assert_eq!(frame.pixel(0, 0), WHITE);
    }

    #[test]
    fn an_opacity_group_inside_a_plane_fades_as_one_carried_sheet() {
        let dl = list(vec![
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]),
            PaintItem::PushOpacity(0.5),
            fill(0.0, 0.0, 10.0, 10.0, RED),
            PaintItem::PopOpacity,
            PaintItem::PopTransform,
        ]);
        let frame = render(&dl, 64, 32);
        assert_eq!(
            frame.pixel(35, 5),
            [255, 128, 128, 255],
            "half red over the white canvas, half a plane right"
        );
        assert_eq!(frame.pixel(5, 5), WHITE);
    }

    #[test]
    fn a_matrix_with_no_area_draws_nothing() {
        let dl = list(vec![
            PaintItem::PushTransform([0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
            fill(0.0, 0.0, 10.0, 10.0, RED),
            PaintItem::PopTransform,
        ]);
        let frame = render(&dl, 32, 32);
        assert_eq!(
            frame.pixel(5, 5),
            WHITE,
            "`scale(0)` collapses the plane to nothing"
        );
    }

    #[test]
    fn a_clip_inside_a_plane_cuts_the_plane() {
        let dl = list(vec![
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]),
            PaintItem::PushClip(clip(10.0, 10.0, 10.0, 10.0)),
            fill(0.0, 0.0, 30.0, 30.0, RED),
            PaintItem::PopClip,
            PaintItem::PopTransform,
        ]);
        let frame = render(&dl, 80, 48);
        assert_eq!(
            frame.pixel(45, 15),
            [255, 0, 0, 255],
            "the clip's piece, carried 30px right"
        );
        assert_eq!(
            frame.pixel(55, 15),
            WHITE,
            "and the rest of the fill cut off where the port closed"
        );
    }

    #[test]
    fn a_transformed_group_is_cut_by_the_clip_above_it() {
        // The clip a plane carries is the page's clip, not the group's: the sheet is drawn
        // in the group's own plane and lands carried thirty on, and the clip cuts the sheet
        // where it lands — not the plane before the carry, which would both lose ink the
        // carry walks back inside the clip and let ink out past the far side of it.
        let dl = list(vec![
            PaintItem::PushClip(clip(25.0, 5.0, 10.0, 10.0)),
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]),
            fill(0.0, 0.0, 30.0, 30.0, RED),
            PaintItem::PopTransform,
            PaintItem::PopClip,
        ]);
        let frame = render(&dl, 80, 48);
        // The sheet lands thirty to sixty across, and the clip leaves thirty to thirty-five
        // of it, five to fifteen down.
        assert_eq!(
            frame.pixel(32, 8),
            [255, 0, 0, 255],
            "the sheet where the clip leaves it"
        );
        assert_eq!(frame.pixel(32, 16), WHITE, "below the clip's bottom edge");
        assert_eq!(
            frame.pixel(38, 8),
            WHITE,
            "the sheet past the clip's right edge, which the sheet alone would have covered"
        );
        assert_eq!(
            frame.pixel(57, 8),
            WHITE,
            "and nothing comes back on the far side of the clip, where cutting the plane
             before the carry would have left ink the carry walked away from"
        );
    }

    #[test]
    fn a_clip_above_two_planes_holds_no_ink_the_warps_carry_back_inside_it() {
        // Two nested planes under one clip: the inner group is drawn in its own space, lands
        // carried inside the outer group, and the outer plane carries the whole sheet onto
        // the page — and the clip, which belongs to the page, cuts the sheet where it lands.
        // Cutting the innermost group with the clip before either carry would take away ink
        // both carries walk back inside it.
        let dl = list(vec![
            PaintItem::PushClip(clip(25.0, 5.0, 10.0, 10.0)),
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]),
            PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 0.0, 10.0]),
            fill(0.0, 0.0, 10.0, 10.0, RED),
            PaintItem::PopTransform,
            PaintItem::PopTransform,
            PaintItem::PopClip,
        ]);
        let frame = render(&dl, 80, 48);
        // The sheet lands thirty to forty across and ten to twenty down, and the clip leaves
        // thirty to thirty-five of it, ten to fifteen down.
        assert_eq!(
            frame.pixel(32, 12),
            [255, 0, 0, 255],
            "the sheet where the clip leaves it, which cutting the plane before the
             carries would have left empty"
        );
        assert_eq!(frame.pixel(32, 17), WHITE, "below the clip's bottom edge");
        assert_eq!(
            frame.pixel(42, 12),
            WHITE,
            "the sheet past the clip's right edge"
        );
    }
}
