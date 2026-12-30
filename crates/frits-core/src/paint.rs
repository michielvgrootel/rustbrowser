//! The display list: the hand-off between `frits-layout` (which produces it)
//! and `frits-paint` (which rasterises it on the GPU).
//!
//! Deliberately flat and pre-resolved — no style lookups, selector matching or
//! shaping while painting. Text arrives already shaped as glyph quads plus one
//! RGBA atlas, so the painter uploads one texture and issues instanced draws.

use crate::color::Color;
use crate::geometry::{Pt, Rect, Sz};
use crate::style::{BgRepeat, BorderStyle, Corners, DecoStyle, ShadowPx};
use std::sync::Arc;

/// Uploaded glyph sheet: raw RGBA8, row-major.
#[derive(Debug)]
pub struct Atlas {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<Vec<u8>>,
}

impl Atlas {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        debug_assert_eq!(rgba.len(), (width * height * 4) as usize);
        Self {
            width,
            height,
            rgba: Arc::new(rgba),
        }
    }

    /// Byte size — reported by `frits-cli render`.
    pub fn bytes(&self) -> usize {
        self.rgba.len()
    }
}

/// An image that layout already decoded and scaled.
#[derive(Debug)]
pub struct ImageBits {
    /// Intrinsic width in CSS pixels. For a raster image this is also its decoded
    /// pixel width; a supersampled SVG keeps its viewBox size here.
    pub width: u32,
    /// Intrinsic height in CSS pixels, with the same meaning as `width`.
    pub height: u32,
    /// Raster texels per intrinsic CSS pixel. Vector pictures use this to retain
    /// detail when they are painted at a larger size or on a high-DPI display.
    pub raster_scale: u32,
    pub rgba: Arc<Vec<u8>>,
    /// Source URL, kept for the `images loaded` stat.
    pub src: String,
    /// Coverage belonging to SVG `currentColor` paths. The RGBA image stores those
    /// paths as white; painting can replace just this component with the element's
    /// computed colour without changing fixed-colour paths in the same picture.
    pub current_color: Option<Arc<Vec<u8>>>,
}

impl ImageBits {
    #[inline]
    pub fn raster_width(&self) -> u32 {
        self.width.saturating_mul(self.raster_scale.max(1))
    }

    #[inline]
    pub fn raster_height(&self) -> u32 {
        self.height.saturating_mul(self.raster_scale.max(1))
    }

    /// Convert a rectangle in intrinsic picture coordinates to raster texels.
    pub fn raster_source(&self, src: Rect) -> Rect {
        let scale = self.raster_scale.max(1) as f32;
        Rect::new(src.x * scale, src.y * scale, src.w * scale, src.h * scale)
    }
}

/// The page's fetched background pictures, keyed by [`crate::style::BgImage::key`] — the
/// address a `url()` wrote and the stylesheet that wrote it.
///
/// Not keyed by address, because the walk that reads this map has no URL parser and no
/// stylesheet to consult: the pair its style carries is the whole of what it can see, and
/// the same name in two sheets is two different pictures. Whoever fetches joins the pair
/// into an address, downloads that, and files the decoded result back under the key.
pub type Backgrounds = rustc_hash::FxHashMap<String, Arc<ImageBits>>;

/// A glyph to blit: `dst` in layer space, `src` in atlas pixels.
#[derive(Clone, Copy, Debug)]
pub struct GlyphQuad {
    pub dst: Rect,
    pub src: Rect,
}

/// One letter of a [`PaintItem::PushTextClip`]: the quad a word is blitted from, and the clip that
/// word was seen through when the walk reached it (§CSS-BG-3 §2.7, §3.2).
///
/// The clip travels with the quad because a background cut to letters is laid down *before* the boxes
/// that clip its words: the lines of a paragraph inside a scroll port are on the list, and so is the
/// clip that hides the lines beyond it, but the background spliced over the paragraph stands outside
/// both. Left to itself a cut would take the shape of letters no page can show — the very lines the
/// port rolled out of sight — and the background would show through where the words do not reach.
/// `None` where nothing clipped the word, which is every word of a page that clips nothing.
#[derive(Clone, Copy, Debug)]
pub struct MaskQuad {
    pub quad: GlyphQuad,
    /// The clips that were open around the word, intersected: what the word is seen through, in the
    /// same layer coordinates as [`GlyphQuad::dst`].
    pub clip: Option<Rect>,
}

/// A run of glyphs sharing one colour (one instanced draw).
#[derive(Debug)]
pub struct TextRun {
    pub color: Color,
    pub quads: Vec<GlyphQuad>,
    /// Approximate source character count, for stats.
    pub chars: usize,
}

/// A rasterised image instance.
#[derive(Debug)]
pub struct ImageInstance {
    pub rect: Rect,
    pub bits: Arc<ImageBits>,
    /// The part of the picture this instance shows, in intrinsic picture units:
    /// whatever `object-fit` gave up — the box's spare room or the picture's spare
    /// pixels — is out of it. The painter scales this to the raster's texels.
    pub src: Rect,
    /// Colour for an SVG picture's `currentColor` component, if it has one.
    pub tint: Option<Color>,
}

/// A clip region: content pushed inside is intersected with `rect` (rounded
/// when `radii` is non-zero).
#[derive(Clone, Copy, Debug)]
pub struct Clip {
    pub rect: Rect,
    pub radii: Corners,
}

/// A single paint command, in paint order.
#[derive(Debug)]
pub enum PaintItem {
    /// Solid, optionally rounded, fill.
    Fill {
        rect: Rect,
        color: Color,
        radii: Corners,
    },
    /// Outset or inset box shadow, its four distances already measured by the font of the box
    /// that casts it — the rasteriser has no font of its own to weigh a term with.
    Shadow {
        rect: Rect,
        radii: Corners,
        shadow: ShadowPx,
    },
    /// Linear gradient fill; `angle` is CSS degrees (0deg = to top).
    Gradient {
        rect: Rect,
        radii: Corners,
        angle: f32,
        stops: Vec<(f32, Color)>,
    },
    /// Border box: per-edge widths / styles / colours (top,right,bottom,left).
    Border {
        rect: Rect,
        widths: [f32; 4],
        styles: [BorderStyle; 4],
        colors: [Color; 4],
        radii: Corners,
    },
    /// Underline / overline / line-through / `<hr>`: a rule of `width` centred on the segment,
    /// drawn in the `style` the page asked for. `Double` is the whole of one decoration — the pair
    /// of rules and the gap between them — rather than a decoration that came to the list twice,
    /// and `Dashed`, `Dotted` and `Wavy` break that same rule along its own length instead of
    /// drawing a second one. Either way a decoration is one item, and one rung of the paint order.
    Line {
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        color: Color,
        style: DecoStyle,
    },
    /// Already-shaped glyphs.
    Text(TextRun),
    /// A `text-shadow`: the letters of a [`PaintItem::Text`] again, moved to where the shadow sits,
    /// drawn in the shadow's own colour and softened over `blur` (§CSS-TEXT-DECOR-3 §4).
    ///
    /// Its own item rather than another run, because a shadow is not words: it counts no characters,
    /// and what a soft edge costs is its own business — the same blit at the same texels would leave a
    /// crisp ghost where the page asked for a blur. The quads are the run's own with `dst` moved, so a
    /// shadow cannot drift away from the letters it was cast from, and the whole item goes down *under*
    /// the run it belongs to — a list of them arriving bottom-up, since CSS stacks the first written
    /// on top.
    TextShadow {
        color: Color,
        blur: f32,
        quads: Vec<GlyphQuad>,
    },
    /// Already-decoded image.
    Image(ImageInstance),
    /// A decoded picture repeated over `area` — a `background-image` that tiles (§CSS-BG-3
    /// §2.4). `size` is how big one copy is drawn and how far apart the copies stand: the
    /// picture's own width and height until `background-size` says otherwise, and then that, with
    /// the picture sampled to fit rather than squeezed at the cut. The copies are laid out on the
    /// grid `origin` anchors, and cut off at `area`'s edges: the copy that does not fit is a
    /// smaller piece of the picture rather than a squashed one. The grid runs both ways from
    /// `origin`, because `origin` is where `background-position` put the picture and the copies on
    /// either side of it belong to the same pattern. `repeat` is what each axis then does with the
    /// copies it is handed: every one of them, or one, or as many as fit with the room between
    /// them shared out, or as many as fit scaled to fill. Rounding is not this item's business —
    /// a rounded box clips it.
    ///
    /// `pad` is the positioning area the copies are counted against — the box `background-origin`
    /// names, or the viewport wherever `background-attachment` pins the picture to that instead —
    /// and `area` the rect a background is painted over and cut back to, the box
    /// `background-clip` names. One rect for a box with neither border nor padding, and a page
    /// that wrote neither; asked apart only by the two axes that fill an area instead of running
    /// past it, whose room is the positioning area and none of the clip's business.
    Tile {
        area: Rect,
        pad: Rect,
        bits: Arc<ImageBits>,
        origin: Pt,
        size: Sz,
        repeat: BgRepeat,
    },
    /// Enter a clip region.
    PushClip(Clip),
    /// Leave the innermost clip region.
    PopClip,
    /// Group opacity applied until [`PaintItem::PopOpacity`].
    PushOpacity(f32),
    PopOpacity,
    /// Enter the frame's own ground: everything until the matching [`PaintItem::PopFixed`] is drawn
    /// where the frame sits on the layer rather than where the layer sits under the frame — one
    /// scroll offset, and the whole of what a `background-attachment: fixed` picture stands still
    /// for. The list is written once for a page and the frame after a wheel event costs the raster
    /// something and nothing else, so the offset cannot be folded into these rects ahead of time.
    PushFixed,
    /// Leave [`PaintItem::PushFixed`].
    PopFixed,
    /// Cut what follows to the shape of some already-shaped glyphs: `quads` are the letters of every
    /// word under the box whose `background-clip: text` is doing the cutting, in the same page
    /// coordinates a [`PaintItem::Text`] carries them in, and each carries the part of the glyph
    /// sheet it was shaped into *and* the clip that word was standing behind when the walk reached it
    /// (§CSS-BG-3 §2.7, §3.2). A background is laid out first as though its area were the box the
    /// layer names and only then cut to these, which is why a gradient or a tiling keeps the geometry
    /// the box gave it and loses everything that falls between the letters.
    ///
    /// The one clip of this list that is not a rectangle: a fill, a gradient or a tiling inside this
    /// scope keeps its own edges and loses the coverage of the glyphs it does not stand on. The
    /// scope is only ever opened round a background — the border, shadows and ring of the box the
    /// words belong to are outside it, because a background is what `background-clip` is about.
    PushTextClip(Vec<MaskQuad>),
    /// Leave [`PaintItem::PushTextClip`].
    PopTextClip,
    /// Enter the plane a `transform` maps: everything up to the matching
    /// [`PaintItem::PopTransform`] is drawn in the plane the box was measured in — its own
    /// background, border, layer, children, words and ring — and the plane is carried onto
    /// the page where the scope closes, by the matrix the scope carries: the column-major
    /// affine `[a, b, c, d, tx, ty]` the style settled on, with the `transform-origin` the
    /// walk folds in. The clips an ancestor opened bound the carried sheet where it lands,
    /// not the plane before the carry. A matrix with no area — `scale(0)` and its kin —
    /// collapses the plane to nothing, and the group drawn in it is dropped.
    PushTransform([f32; 6]),
    /// Leave [`PaintItem::PushTransform`].
    PopTransform,
}

impl PaintItem {
    /// Bounding box, used to cull items outside the viewport.
    pub fn bounds(&self) -> Option<Rect> {
        match self {
            PaintItem::Shadow { rect, shadow, .. } => {
                let rect = rect.norm();
                if shadow.inset {
                    Some(rect)
                } else {
                    let spread = shadow.spread;
                    let shape = Rect::new(
                        rect.x + shadow.x - spread,
                        rect.y + shadow.y - spread,
                        rect.w + spread * 2.0,
                        rect.h + spread * 2.0,
                    )
                    .norm();
                    let blur = shadow.blur.max(0.0);
                    Some(Rect::from_ltrb(
                        shape.x - blur,
                        shape.y - blur,
                        shape.right() + blur,
                        shape.bottom() + blur,
                    ))
                }
            }
            PaintItem::Fill { rect, .. }
            | PaintItem::Gradient { rect, .. }
            | PaintItem::Border { rect, .. } => Some(*rect),
            PaintItem::Line {
                from,
                to,
                width,
                style,
                ..
            } => {
                let width = (*width).max(0.0);
                let reach = match style {
                    DecoStyle::Double | DecoStyle::Wavy => width * 1.5,
                    _ => width * 0.5,
                };
                Some(Rect::from_ltrb(
                    from.0.min(to.0) - reach,
                    from.1.min(to.1) - reach,
                    from.0.max(to.0) + reach,
                    from.1.max(to.1) + reach,
                ))
            }
            PaintItem::Text(run) => {
                let mut acc: Option<Rect> = None;
                for q in &run.quads {
                    let dst = q.dst.norm();
                    acc = Some(match acc {
                        Some(r) => r.union(&dst),
                        None => dst,
                    });
                }
                acc
            }
            PaintItem::Image(img) => Some(img.rect),
            // The letters' own box, as far as the shadow's softness reaches.
            PaintItem::TextShadow { blur, quads, .. } => {
                let blur = (*blur).max(0.0);
                let mut acc: Option<Rect> = None;
                for q in quads {
                    let grown = q.dst.outset(blur).norm();
                    acc = Some(match acc {
                        Some(r) => r.union(&grown),
                        None => grown,
                    });
                }
                acc
            }
            PaintItem::Tile { area, .. } => Some(*area),
            PaintItem::PushClip(c) => Some(c.rect),
            // The letters' own extent, which is all of the area a background cut to them can reach —
            // and only the part of each letter its clip lets be seen (§CSS-BG-3 §3.2).
            PaintItem::PushTextClip(quads) => {
                let mut acc: Option<Rect> = None;
                for q in quads {
                    let seen = match q.clip {
                        Some(clip) => q.quad.dst.intersect(&clip),
                        None => Some(q.quad.dst),
                    };
                    let Some(dst) = seen else { continue };
                    acc = Some(match acc {
                        Some(r) => r.union(&dst),
                        None => dst,
                    });
                }
                acc
            }
            PaintItem::PopTextClip => None,
            PaintItem::PopClip
            | PaintItem::PushOpacity(_)
            | PaintItem::PopOpacity
            | PaintItem::PushFixed
            | PaintItem::PopFixed
            | PaintItem::PushTransform(_)
            | PaintItem::PopTransform => None,
        }
    }
}

/// Everything needed to draw one frame at one scroll offset.
#[derive(Default)]
pub struct DisplayList {
    pub items: Vec<PaintItem>,
    /// Layer size in CSS pixels (may exceed the viewport, hence scrollable).
    pub layer: Rect,
    /// The colour of the canvas background — the root's, or `body`'s when the root has none —
    /// which the frame is cleared to rather than painted with. Whatever else that background
    /// holds, a picture or a gradient, arrives at the head of [`DisplayList::items`] instead: it
    /// is painted over the canvas, not cleared to it.
    pub backdrop: Color,
    pub atlas: Option<Arc<Atlas>>,
    /// Counters surfaced through `EngineStats`.
    pub glyph_count: usize,
    pub image_count: usize,
}

impl DisplayList {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn push(&mut self, item: PaintItem) {
        self.items.push(item);
    }

    /// Items intersecting `viewport`. A paint scope is kept whole so culling cannot
    /// leave its opener or closer behind: clips, opacity groups, fixed backgrounds,
    /// text masks and transformed planes all need their contents in paint order. In
    /// particular, a transformed plane can carry an item anywhere, and fixed items
    /// are measured from the frame rather than the page.
    pub fn visible(&self, viewport: &Rect) -> Vec<&PaintItem> {
        let viewport = viewport.norm();
        let mut depth = 0usize;
        let mut out = Vec::with_capacity(self.items.len());
        for it in &self.items {
            match it {
                PaintItem::PushClip(_)
                | PaintItem::PushOpacity(_)
                | PaintItem::PushFixed
                | PaintItem::PushTextClip(_)
                | PaintItem::PushTransform(_) => depth += 1,
                PaintItem::PopClip
                | PaintItem::PopOpacity
                | PaintItem::PopFixed
                | PaintItem::PopTextClip
                | PaintItem::PopTransform => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth > 0 {
                out.push(it);
                continue;
            }
            match it.bounds() {
                Some(b) => {
                    if b.norm().intersect(&viewport).is_some() {
                        out.push(it);
                    }
                }
                None => out.push(it),
            }
        }
        out
    }

    /// Structural summary for `frits-cli render --json`.
    pub fn stats(&self) -> Vec<(&'static str, usize)> {
        let mut s = [0usize; 8];
        for it in &self.items {
            let i = match it {
                PaintItem::Fill { .. } => 0,
                PaintItem::Border { .. } => 1,
                PaintItem::Gradient { .. } => 2,
                PaintItem::Shadow { .. } => 3,
                PaintItem::Line { .. } => 4,
                PaintItem::Text(_) => 5,
                PaintItem::Image(_) => 6,
                PaintItem::Tile { .. } => 7,
                _ => continue,
            };
            s[i] += 1;
        }
        vec![
            ("fills", s[0]),
            ("borders", s[1]),
            ("gradients", s[2]),
            ("shadows", s[3]),
            ("lines", s[4]),
            ("text runs", s[5]),
            ("images", s[6]),
            ("tiles", s[7]),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn culling_keeps_clip_pairs() {
        let mut dl = DisplayList::new();
        let far = Rect::new(9000.0, 9000.0, 10.0, 10.0);
        dl.push(PaintItem::Fill {
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
            color: Color::BLACK,
            radii: Corners::ZERO,
        });
        dl.push(PaintItem::Fill {
            rect: far,
            color: Color::BLACK,
            radii: Corners::ZERO,
        });
        dl.push(PaintItem::PushClip(Clip {
            rect: Rect::new(0.0, 0.0, 50.0, 50.0),
            radii: Corners::ZERO,
        }));
        dl.push(PaintItem::Fill {
            rect: far,
            color: Color::WHITE,
            radii: Corners::ZERO,
        });
        dl.push(PaintItem::PopClip);
        let vis = dl.visible(&Rect::new(0.0, 0.0, 800.0, 600.0));
        // visible fill + the whole clip group, culled offscreen fill dropped
        assert_eq!(vis.len(), 4);
        assert_eq!(dl.stats()[0].1, 3);
        assert_eq!(dl.stats()[0].0, "fills");
    }

    /// A background cut to letters reaches only the letters a page can show: the cut's own extent —
    /// what a click is tested against — is each word's box cut by the clip that word was reached
    /// inside, and a word a scroll port rolled away adds nothing to it (§CSS-BG-3 §3.2, §4.1).
    #[test]
    fn a_cut_to_letters_reaches_only_the_letters_a_page_shows() {
        let letter = |x: f32, clip: Option<Rect>| MaskQuad {
            quad: GlyphQuad {
                dst: Rect::new(x, 0.0, 4.0, 8.0),
                src: Rect::new(0.0, 0.0, 4.0, 8.0),
            },
            clip,
        };
        let cut = |quads: Vec<MaskQuad>| PaintItem::PushTextClip(quads).bounds();
        let port = Rect::new(0.0, 0.0, 8.0, 8.0);
        // A word behind the port and a word nothing clips: the cut reaches both of them whole.
        assert_eq!(
            cut(vec![letter(0.0, Some(port)), letter(12.0, None)]),
            Some(Rect::new(0.0, 0.0, 16.0, 8.0))
        );
        // A word the port's edge runs through: the cut stops at that edge and not at the letter's.
        assert_eq!(
            cut(vec![letter(0.0, Some(port)), letter(6.0, Some(port))]),
            Some(Rect::new(0.0, 0.0, 8.0, 8.0))
        );
        // A word clean past the edge: it was never drawn, so it adds nothing to what the cut covers.
        assert_eq!(
            cut(vec![letter(0.0, Some(port)), letter(12.0, Some(port))]),
            Some(Rect::new(0.0, 0.0, 4.0, 8.0))
        );
        // And a cut made of nothing but rolled-away letters has no extent at all: there is nothing on
        // the page that the background is, for a click or anything else.
        assert_eq!(cut(vec![letter(12.0, Some(port))]), None);
    }

    /// A transformed plane keeps its scope whole: the matrix decides where the group lands, so
    /// an item whose untransformed bounds fall outside the viewport is still one the plane can
    /// carry into it, and culling it here would cull ink the frame is owed.
    #[test]
    fn culling_keeps_a_transformed_plane_whole() {
        let mut dl = DisplayList::new();
        dl.push(PaintItem::PushTransform([1.0, 0.0, 0.0, 1.0, 30.0, 0.0]));
        dl.push(PaintItem::Fill {
            rect: Rect::new(9000.0, 9000.0, 10.0, 10.0),
            color: Color::BLACK,
            radii: Corners::ZERO,
        });
        dl.push(PaintItem::PopTransform);
        let vis = dl.visible(&Rect::new(0.0, 0.0, 800.0, 600.0));
        assert_eq!(vis.len(), 3, "the whole scope, transform and all");
    }

    #[test]
    fn culling_keeps_every_paint_scope_whole() {
        let mut dl = DisplayList::new();
        let fill = |x| PaintItem::Fill {
            rect: Rect::new(x, 0.0, 10.0, 10.0),
            color: Color::BLACK,
            radii: Corners::ZERO,
        };
        dl.push(fill(0.0));
        dl.push(fill(9000.0));
        for (open, close) in [
            (PaintItem::PushOpacity(0.5), PaintItem::PopOpacity),
            (PaintItem::PushFixed, PaintItem::PopFixed),
            (PaintItem::PushTextClip(Vec::new()), PaintItem::PopTextClip),
        ] {
            dl.push(open);
            dl.push(fill(9000.0));
            dl.push(close);
        }
        let vis = dl.visible(&Rect::new(0.0, 0.0, 100.0, 100.0));
        assert_eq!(vis.len(), 10, "one visible fill and three whole scopes");
    }

    #[test]
    fn line_bounds_and_atlas_size() {
        let it = PaintItem::Line {
            from: (5.0, 5.0),
            to: (1.0, 9.0),
            width: 1.0,
            color: Color::BLACK,
            style: DecoStyle::Solid,
        };
        assert_eq!(it.bounds(), Some(Rect::new(0.5, 4.5, 5.0, 5.0)));
        let a = Atlas::new(2, 1, vec![0u8; 8]);
        assert_eq!(a.bytes(), 8);
    }
}
