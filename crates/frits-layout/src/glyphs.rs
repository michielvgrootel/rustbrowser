//! The glyph atlas: what turns a shaped word into pixels, once per glyph.
//!
//! [`crate::TextMeasurer`] already shapes text — layout asks it how wide a word is, and the
//! shaping that answers that question produces the glyph ids and positions this module needs.
//! The one thing measurement throws away is the coverage bitmap, and that is exactly what
//! [`frits_core::paint::PaintItem::Text`] asks for: a run of quads, each naming the cell of an
//! [`frits_core::paint::Atlas`] it is blitted from. This module produces both halves.
//!
//! Two rules make the result cheap enough to paint every frame:
//!
//! * **One cell per glyph.** The cache key is the one `cosmic-text` builds — face, glyph, size,
//!   weight and the subpixel bin of the pen offset — so a glyph seen at the same size and the
//!   same fraction of a pixel is a lookup, not a rasterisation. The cells of a page are its
//!   distinct glyphs, which is tens rather than thousands: text scrolls and repaints from an
//!   atlas that stopped growing on the first frame.
//! * **The sheet outlives the frame.** The atlas belongs to the measurer, not to the display
//!   list, and the [`frits_core::paint::Atlas`] handed to a list is an `Arc` that is only rebuilt
//!   when a cell was added. A frame after a wheel event therefore reuses both the rasterised
//!   glyphs and the buffer they live in.
//!
//! The same shaping answers a second question. `cosmic-text` reads the underline and strikeout
//! offsets and thicknesses out of the font while it shapes, and reports them per decoration span,
//! so [`Glyphs::run`] hands back the [`Rule`]s the style's `text_decoration` bits asked for — in
//! the font's own metrics rather than a fraction of an em someone guessed at. A rule needs no
//! cell, because [`frits_core::paint::PaintItem::Line`] draws a width around a segment and has no
//! texture to name. The one part of a rule a page has its own mind about comes back with it
//! already applied: `text-underline-offset` moves an underline away from the letters the metric put
//! it under, so the painter is handed the position to draw at rather than the metric to adjust.
//!
//! A third part of a rule is settled the same way. `text-decoration-skip-ink` says whether a rule
//! gives way to the ink of the letters it runs under, and that ink is the cell each glyph is blitted
//! from, which this module is holding anyway — so a broken underline comes back as the pieces of it
//! that are left, the same rule laid end to end with a gap where a descender hangs through, and
//! whoever paints them draw segments without ever learning why one of them is missing.
//!
//! The cell stores coverage in its alpha channel and nothing in its colour channels, which is
//! the convention [`frits_core::paint::PaintItem::Text`] is documented against: the raster tints
//! every texel with the run's `color` and uses the alpha as the blend weight. Cells are packed
//! left to right in rows with a one-texel gutter, so a sample that rounds outward still lands on
//! zero rather than on its neighbour's ink.

use std::ops::Range;
use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, CacheKey, FontSystem, LayoutRun, Metrics, Shaping, SwashCache, SwashContent,
    UnderlineStyle, Wrap,
};
use frits_core::geometry::Rect;
use frits_core::paint::{Atlas, GlyphQuad};
use frits_core::style::{FontSpec, SkipInk, DECO_OVERLINE, DECO_THROUGH, DECO_UNDERLINE};
use rustc_hash::FxHashMap;

use crate::text::attrs;

/// Width of the sheet in texels. Wide enough for a row of full-size capitals, narrow enough
/// that a page of text is a few rows of it.
const WIDTH: u32 = 512;
/// Height the sheet starts at, and the ceiling it doubles to. A page that needs more rows of
/// distinct glyphs than that gets the glyphs it fits and a note in [`Glyphs::is_full`].
const START_HEIGHT: u32 = 128;
const MAX_HEIGHT: u32 = 1024;

/// One rasterised glyph: where it lives in the sheet, and how far the pen has to move to put it
/// on the baseline. `top` is the distance *above* the baseline `swash` reported, so it comes off
/// the pen's y to get a screen coordinate.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cell {
    src: Rect,
    left: i32,
    top: i32,
}

/// The sheet and everything that belongs to it, held by [`crate::TextMeasurer`] so it outlives
/// the frame that filled it.
pub(crate) struct Sheet {
    swash: SwashCache,
    cells: FxHashMap<CacheKey, Cell>,
    rgba: Vec<u8>,
    height: u32,
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
    /// The sheet is full: further glyphs are left out rather than dropped on the floor, so the
    /// page paints the words it can and keeps the shape it had.
    full: bool,
    /// The atlas as last handed out. `None` while a cell has been added since, which is what
    /// makes a scroll over an unchanged page cost nothing.
    handed_out: Option<Arc<Atlas>>,
}

impl Default for Sheet {
    fn default() -> Self {
        Self::new()
    }
}

impl Sheet {
    pub(crate) fn new() -> Sheet {
        Sheet {
            swash: SwashCache::new(),
            cells: FxHashMap::default(),
            rgba: Vec::new(),
            height: 0,
            shelf_x: 0,
            shelf_y: 0,
            shelf_h: 0,
            full: false,
            handed_out: None,
        }
    }
}

/// One decoration rule, in the layer space a display list is written in. `y` is the rule's
/// centre rather than its top edge, because [`frits_core::paint::PaintItem::Line`] draws a
/// `width` around a segment; `x` and `w` cover the letters the decoration belongs to, measured
/// as the sum of their advances rather than as their ink, which is what a browser does.
///
/// The `y` comes back where the rule is to be *drawn*, not where the font's metric alone would
/// have put it: the page's `text-underline-offset` has already been added to an underline by
/// [`Glyphs::run`], so whoever paints it has one position to honour and no arithmetic left.
///
/// One rule is not always one `Rule`. Where the page asked a rule to give way to the ink of the
/// letters it runs under — `text-decoration-skip-ink`, which is what a page gets for asking nothing
/// — the rule comes back in its pieces, each at the same `y` and `thickness` and none of them
/// overlapping the next, which is what a [`frits_core::paint::PaintItem::Line`] per piece draws
/// straight through without anyone downstream having to know why there is more than one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rule {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub thickness: f32,
}

/// A session of placing words into the sheet. Built from a [`crate::TextMeasurer`] with
/// [`crate::TextMeasurer::glyphs`], used for one display list, then dropped.
pub struct Glyphs<'a> {
    fonts: &'a mut FontSystem,
    buf: &'a mut Buffer,
    sheet: &'a mut Sheet,
    /// Glyphs placed by the runs asked for so far — the number a display list reports.
    placed: usize,
}

impl<'a> Glyphs<'a> {
    pub(crate) fn new(
        fonts: &'a mut FontSystem,
        buf: &'a mut Buffer,
        sheet: &'a mut Sheet,
    ) -> Self {
        Self {
            fonts,
            buf,
            sheet,
            placed: 0,
        }
    }

    /// Shape `text` and add every glyph it produces to `out`, as if the word started at `x` with
    /// its baseline at `baseline` — both in the layer space a display list is written in.
    ///
    /// The shaping is the same one [`crate::TextMeasurer::measure`] ran to decide the word's
    /// width, which is what makes the letters land where the layout put them: same attributes,
    /// same size, no wrapping, so the two cannot disagree about an advance.
    ///
    /// `decoration` is the style's `text_decoration` bits
    /// ([`frits_core::style::DECO_UNDERLINE`], [`frits_core::style::DECO_THROUGH`],
    /// [`frits_core::style::DECO_OVERLINE`], or'd). Shaping is asked for the rules those bits name
    /// and the returned [`Rule`]s carry the offsets and thicknesses the font itself specifies;
    /// zero bits shape nothing extra and return nothing. How many of them reach the screen, in what
    /// colour, at what weight and in what shape is the painter's business — a page overrules the
    /// weight with `text-decoration-thickness`, or leaves it to the font written here by asking for
    /// `auto` — see [`frits_core::paint::PaintItem::Line`].
    ///
    /// `underline_offset` is the style's `text-underline-offset` folded to px: how much further
    /// from the letters the underline is drawn than the font's own metric would put it, positive
    /// being downwards, away from the word (§CSS-TEXT-DECOR-4 §2.8). `0.0` is `auto`, and an
    /// overline and a strikeout are not this property's to move, so they are placed exactly as
    /// their metrics say whatever it holds.
    ///
    /// `skip_ink` is the style's `text-decoration-skip-ink` (§CSS-TEXT-DECOR-4 §2.10.5): whether an
    /// underline or an overline gives way to the ink of the letters it runs under. Where it does,
    /// one rule comes back as the several pieces of it that are left — same height, same weight,
    /// laid end to end with a gap where a descender hangs through — so whoever paints them has
    /// segments to draw and nothing to work out about the letters above them.
    ///
    /// A glyph the sheet has no room for is left out, which costs a letter and not the page.
    /// The number of glyphs this session placed is on [`Glyphs::placed`].
    #[allow(clippy::too_many_arguments)] // the word, the font it is shaped in, which rules to
                                         // report, how far the underline stands off, whether it breaks for ink, where its pen started
                                         // and the sheet the glyphs land in are seven different questions, and none of them wants a
                                         // struct of its own
    pub fn run(
        &mut self,
        text: &str,
        font: &FontSpec,
        decoration: u8,
        underline_offset: f32,
        skip_ink: SkipInk,
        x: f32,
        baseline: f32,
        out: &mut Vec<GlyphQuad>,
    ) -> Vec<Rule> {
        if text.is_empty() {
            return Vec::new();
        }
        let size = font.size.max(0.01);
        self.buf
            .set_metrics(Metrics::new(size, font.line_box().max(0.01)));
        self.buf.set_size(None, None);
        self.buf.set_wrap(Wrap::None);
        self.buf
            .set_text(text, &decorated(font, decoration), Shaping::Advanced, None);
        self.buf.shape_until_scroll(self.fonts, false);

        // The keys and pen positions of this word's glyphs, taken in one pass over the shaped
        // buffer before the sheet is touched: the run iterator borrows the buffer, and a glyph
        // is placed by mutating it. Each line keeps the range of glyphs it is answerable for, so
        // that its rules can be told which letters they have to get out of the way of.
        let mut pending: Vec<(CacheKey, i32, i32)> = Vec::new();
        let mut lines: Vec<Range<usize>> = Vec::new();
        for line in self.buf.layout_runs() {
            let from = pending.len();
            for glyph in line.glyphs {
                // The integer pen position `cosmic-text` would rasterise at, in layer space.
                // Rounding here instead of keeping the fraction is deliberate: it is what the
                // cache key bins to, so a glyph that lands on the same pixel is the same cell,
                // and the raster is never handed a half-texel source to guess about.
                let at = glyph.physical((x, baseline), 1.0);
                pending.push((at.cache_key, at.x, at.y));
            }
            lines.push(from..pending.len());
        }

        // Place every glyph, keeping the box its ink occupies as it goes. That box is not extra
        // work or extra knowledge: it is where the cell lands on the page, which the quad needs
        // anyway and which is the one thing a rule has to leave alone. A glyph nothing was inked
        // for — a space, or one the sheet had no room for — is `None`, and a rule runs on over it
        // just as it runs on over the gap between two words.
        let mut placed = 0usize;
        let mut inked: Vec<Option<Rect>> = Vec::with_capacity(pending.len());
        for (key, pen_x, pen_y) in pending {
            let ink = match self.cell(key) {
                Some(cell) => {
                    let dst = Rect::new(
                        (pen_x + cell.left) as f32,
                        (pen_y - cell.top) as f32,
                        cell.src.w,
                        cell.src.h,
                    );
                    out.push(GlyphQuad { dst, src: cell.src });
                    placed += 1;
                    Some(dst)
                }
                None => None,
            };
            inked.push(ink);
        }
        self.placed += placed;

        // The rules, in a second read of the same shaping — the sheet has been written to by now,
        // so this pass takes nothing but the line, the metrics the font carries on it and the ink
        // its own letters put down.
        let mut rules = Vec::new();
        if decoration != 0 {
            for (line, glyphs) in self.buf.layout_runs().zip(lines) {
                rules.append(&mut decoration_rules(
                    &line,
                    decoration,
                    underline_offset,
                    skip_ink,
                    x,
                    baseline,
                    &inked[glyphs],
                ));
            }
        }
        rules
    }

    /// The sheet as a display list wants it, or `None` while nothing has been rasterised: a page
    /// with no words carries no atlas, and a run with no atlas paints nothing.
    ///
    /// Cheap when nothing new was added — the same `Arc` comes back, so the list a scroll
    /// rebuilds points at the same buffer as the list it replaced.
    pub fn atlas(&mut self) -> Option<Arc<Atlas>> {
        if self.sheet.cells.is_empty() {
            return None;
        }
        if let Some(atlas) = &self.sheet.handed_out {
            return Some(atlas.clone());
        }
        // Trim to the rows in use: a page of one line of text should not hand a megabyte to a
        // raster whose only interest is the cells a quad names.
        let used = (self.sheet.shelf_y + self.sheet.shelf_h)
            .min(self.sheet.height)
            .max(1);
        let span = (WIDTH * used * 4) as usize;
        let atlas = Arc::new(Atlas::new(WIDTH, used, self.sheet.rgba[..span].to_vec()));
        self.sheet.handed_out = Some(atlas.clone());
        Some(atlas)
    }

    /// Distinct glyphs rasterised so far.
    pub fn cells(&self) -> usize {
        self.sheet.cells.len()
    }

    /// Glyphs placed by the runs this session asked for.
    pub fn placed(&self) -> usize {
        self.placed
    }

    /// True once the sheet ran out of room. What it fitted is still there.
    pub fn is_full(&self) -> bool {
        self.sheet.full
    }

    /// The cell of one glyph, rasterising it the first time it is asked for.
    fn cell(&mut self, key: CacheKey) -> Option<Cell> {
        if let Some(&cell) = self.sheet.cells.get(&key) {
            return Some(cell);
        }
        let raster = self.sheet.swash.get_image(&mut *self.fonts, key);
        // Read out what is needed before the sheet is written to: `swash` owns the image the
        // reference points into, and the atlas is not its to hand out.
        let Some(image) = raster.as_ref() else {
            return None;
        };
        let (width, height) = (image.placement.width, image.placement.height);
        let (left, top) = (image.placement.left, image.placement.top);
        let mask = matches!(image.content, SwashContent::Mask);
        let colored = matches!(image.content, SwashContent::Color);
        if !(mask || colored) || width == 0 || height == 0 {
            // `SubpixelMask` is three samples to the texel and this sheet carries one; an empty
            // placement is a space, which is drawn by not being there.
            return None;
        }
        let data = image.data.clone();
        let (x, y) = self.allocate(width, height)?;
        // Coverage into alpha, colour channels left at zero: the run supplies the colour, and a
        // texel of zero colour cannot leak into the letter beside it.
        let stride = WIDTH as usize;
        for row in 0..height as usize {
            for col in 0..width as usize {
                let from = row * width as usize + col;
                let at = ((y as usize + row) * stride + x as usize + col) * 4;
                if mask {
                    self.sheet.rgba[at + 3] = data[from];
                } else {
                    self.sheet.rgba[at..at + 4].copy_from_slice(&data[from * 4..from * 4 + 4]);
                }
            }
        }
        let cell = Cell {
            src: Rect::new(x as f32, y as f32, width as f32, height as f32),
            left,
            top,
        };
        self.sheet.cells.insert(key, cell);
        self.sheet.handed_out = None;
        Some(cell)
    }

    /// Take a `width × height` block off the sheet, opening a new row when the current one is
    /// full and growing the buffer when the rows run past it. `None` once [`MAX_HEIGHT`] is
    /// reached: an atlas that never says no is a page that eats the machine.
    fn allocate(&mut self, width: u32, height: u32) -> Option<(u32, u32)> {
        let sheet = &mut *self.sheet;
        if width == 0 || height == 0 || width > WIDTH || height > MAX_HEIGHT {
            sheet.full = true;
            return None;
        }
        if sheet.rgba.is_empty() {
            sheet.height = START_HEIGHT.max(height);
            sheet.rgba.resize((WIDTH * sheet.height * 4) as usize, 0);
        }
        if sheet.shelf_x + width > WIDTH {
            sheet.shelf_x = 0;
            sheet.shelf_y += sheet.shelf_h;
            sheet.shelf_h = 0;
        }
        if sheet.shelf_y + height > sheet.height {
            let needed = sheet.shelf_y + height;
            while sheet.height < needed {
                if sheet.height >= MAX_HEIGHT {
                    sheet.full = true;
                    return None;
                }
                sheet.height = (sheet.height * 2).min(MAX_HEIGHT);
            }
            sheet.rgba.resize((WIDTH * sheet.height * 4) as usize, 0);
        }
        let at = (sheet.shelf_x, sheet.shelf_y);
        // The gutter: one texel between cells, so a destination rect that rounds outward samples
        // the edge of a glyph rather than the ink of the next one along.
        sheet.shelf_x += width + 1;
        sheet.shelf_h = sheet.shelf_h.max(height);
        Some(at)
    }
}

/// The attributes a word is shaped with when it is painted: the ones the measurer measured it
/// with, plus the decoration the style asked for.
///
/// Keeping the two in one function is the point — the decoration attributes make the shaper look
/// up the font's underline and strikeout metrics for us, and everything else about the shaping
/// has to stay identical to measurement or the letters would not land where the advance said.
fn decorated(font: &FontSpec, decoration: u8) -> Attrs<'_> {
    let mut a = attrs(font);
    if decoration & DECO_UNDERLINE != 0 {
        a.text_decoration.underline = UnderlineStyle::Single;
    }
    a.text_decoration.strikethrough = decoration & DECO_THROUGH != 0;
    a.text_decoration.overline = decoration & DECO_OVERLINE != 0;
    a
}

/// The rules one shaped line asks for, with the offsets and thicknesses the font carries for it,
/// the stand-off the page asked an underline to keep, and the gaps the letters above it leave.
///
/// This is the arithmetic `cosmic_text::render_decoration` does, in the order it does it, with
/// three differences: a rule comes back as a segment and a width, which is what
/// [`frits_core::paint::PaintItem::Line`] holds rather than the rectangle that function fills; an
/// overline is clamped to the top of its own line box so a generous `line-height` cannot lift the
/// rule off the page and away from the word it belongs to; and a rule the page asked to give way to
/// ink comes back as the pieces of it that are left, which is several of the same rule rather than
/// one wider one.
///
/// `inked` is the inked box of every glyph of this line in the order the line holds them — the same
/// range [`LayoutRun::decorations`] spans index into. Nothing inked is `None`: a space leaves the
/// rule alone because there is nothing there, not because the rule was asked to.
fn decoration_rules(
    line: &LayoutRun<'_>,
    decoration: u8,
    underline_offset: f32,
    skip_ink: SkipInk,
    x: f32,
    baseline: f32,
    inked: &[Option<Rect>],
) -> Vec<Rule> {
    // Where the line box begins, placed on the layer: `cosmic-text` reports the top relative to
    // the buffer it shaped into, and the baseline is the origin `run` was handed, so the
    // distance the iterator itself measured between the two is the distance to move by.
    let top = baseline - (line.line_y - line.line_top);
    let mut out = Vec::new();
    for span in line.decorations {
        let Some((left, right)) = extent(line, &span.glyph_range, x) else {
            continue;
        };
        let (w, size) = (right - left, span.font_size.max(0.01));
        let deco = &span.data;
        let ink = inked.get(span.glyph_range.clone()).unwrap_or(&[]);
        // The metric's own `offset` is in ems and positive upwards, which is why a below-baseline
        // underline comes out of the same subtraction as a through-the-middle strikeout. The page's
        // `text-underline-offset` is in px and counts the other way — further from the letters,
        // which below the baseline means downwards — so it goes back on rather than into the
        // subtraction, and onto this rule alone: an overline and a strikeout are not this
        // property's to move (§CSS-TEXT-DECOR-4 §2.8).
        if decoration & DECO_UNDERLINE != 0 {
            let m = deco.underline_metrics;
            let top = baseline - m.offset * size + underline_offset;
            let below = rule(left, w, top, m.thickness * size);
            out.extend(give_way(below, ink, skip_ink, InkSide::Above));
        }
        // A strikeout is not broken for ink at any value of the property: it is drawn through the
        // body of the word, which is what a strikeout is for (§CSS-TEXT-DECOR-4 §2.10.5).
        if decoration & DECO_THROUGH != 0 {
            let m = deco.strikethrough_metrics;
            out.push(rule(
                left,
                w,
                baseline - m.offset * size,
                m.thickness * size,
            ));
        }
        if decoration & DECO_OVERLINE != 0 {
            // The font's ascent, which a taller line-height leaves where it is, and the
            // underline's thickness, because a font carries no overline metric of its own.
            let y = (baseline - deco.ascent * size).max(top);
            let above = rule(left, w, y, deco.underline_metrics.thickness * size);
            out.extend(give_way(above, ink, skip_ink, InkSide::Below));
        }
    }
    out
}

/// Which side of a rule its letters are on, and so which side their ink reaches it from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InkSide {
    /// An underline: descenders hang down into it from the letters above.
    Above,
    /// An overline: ascenders reach up into it from the letters below.
    Below,
}

/// One rule, given way to the ink it would otherwise be drawn through.
///
/// Where the page wrote [`SkipInk::None`] the rule comes back exactly as it was. Otherwise it is
/// broken wherever a letter's ink reaches the stripe the rule is drawn in, grown towards the
/// letters by half that stripe again: a rule that only brushes a descender is a rule that reads as
/// crossing it, and one that keeps clear of the ink it passes is what a browser draws. Each gap is
/// that inked box grown by one weight of the rule to either side, so the rule stops short of the
/// letter rather than at the edge of its bitmap, and gaps that meet are one gap. A piece of rule
/// under a device pixel long is a piece nobody sees, which is how a rule a letter stands entirely
/// in the way of disappears.
fn give_way(r: Rule, inked: &[Option<Rect>], skip_ink: SkipInk, letters: InkSide) -> Vec<Rule> {
    if skip_ink == SkipInk::None {
        return vec![r];
    }
    // The rule's weight is the unit both distances are measured in: how near its own centre ink has
    // to come before the rule gives way, and how much clear room it leaves either side of the ink
    // it gave way for. `y` is the centre, so `room` above or below it is the stripe and a half
    // again.
    let room = r.thickness;
    let mut gaps: Vec<(f32, f32)> = Vec::new();
    for ink in inked.iter().flatten() {
        let reaches = match letters {
            InkSide::Above => ink.bottom() >= r.y - room,
            InkSide::Below => ink.y <= r.y + room,
        };
        if !reaches {
            continue;
        }
        // Ink beyond the ends of this rule is not its company: a gap only counts where it lands
        // inside the width the rule was measured to cover.
        let (from, to) = (ink.x - room, ink.right() + room);
        if to > r.x && from < r.x + r.w {
            gaps.push((from.max(r.x), to.min(r.x + r.w)));
        }
    }
    if gaps.is_empty() {
        return vec![r];
    }
    // Ink comes in the order the shaping placed it, which a right-to-left line runs backwards; the
    // pieces have to come out left to right whatever the letters did.
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = Vec::new();
    let mut from = r.x;
    for (start, end) in gaps {
        // A gap that starts inside one already taken is the same gap, so the rule does not come
        // back between them.
        if start > from {
            out.push(Rule {
                x: from,
                w: start - from,
                ..r
            });
        }
        from = from.max(end);
    }
    if from < r.x + r.w {
        out.push(Rule {
            x: from,
            w: r.x + r.w - from,
            ..r
        });
    }
    out.retain(|piece| piece.w >= 1.0);
    out
}

/// The inline extent of the glyphs a decoration span covers, in layer space. Min and max rather
/// than first and last because a right-to-left run holds its glyphs the other way round.
fn extent(line: &LayoutRun<'_>, range: &Range<usize>, x: f32) -> Option<(f32, f32)> {
    let glyphs = line.glyphs.get(range.clone())?;
    let (mut left, mut right) = (f32::INFINITY, f32::NEG_INFINITY);
    for g in glyphs {
        left = left.min(x + g.x);
        right = right.max(x + g.x + g.w);
    }
    (right > left).then_some((left, right))
}

/// A rule from a top edge and a thickness, in the centred form a [`PaintItem::Line`] wants.
///
/// [`PaintItem::Line`]: frits_core::paint::PaintItem::Line
fn rule(x: f32, w: f32, top: f32, thickness: f32) -> Rule {
    // A rule thinner than a device pixel is a rule nobody sees, so it is drawn one pixel thick —
    // the floor `cosmic-text`'s own decoration renderer applies, without its rounding up, which
    // would double the weight of a 40px font's underline before the raster had even been scaled.
    let thickness = thickness.max(1.0);
    Rule {
        x,
        y: top + thickness / 2.0,
        w,
        thickness,
    }
}

#[cfg(test)]
mod tests {
    //! The atlas is the one place the engine turns a font into pixels, so the tests ask the
    //! questions a painter would: is there ink where the letters are, does the same glyph cost
    //! the sheet once, and does a word land where the measurer said it would.

    use super::*;
    use crate::text::TextMeasurer;

    fn font(size: f32) -> FontSpec {
        FontSpec {
            size,
            ..FontSpec::default()
        }
    }

    /// Shape a word and take both halves of the answer.
    fn shape(
        measurer: &mut TextMeasurer,
        text: &str,
        size: f32,
    ) -> (Vec<GlyphQuad>, Option<Arc<Atlas>>) {
        let mut quads = Vec::new();
        let mut glyphs = measurer.glyphs();
        glyphs.run(
            text,
            &font(size),
            0,
            0.0,
            SkipInk::Auto,
            12.0,
            48.0,
            &mut quads,
        );
        let atlas = glyphs.atlas();
        (quads, atlas)
    }

    #[test]
    fn a_word_becomes_quads_and_an_atlas() {
        let mut m = TextMeasurer::new();
        assert!(
            m.face_count() > 0,
            "no fonts on this machine to rasterise from"
        );
        let (quads, atlas) = shape(&mut m, "Hello", 32.0);
        assert_eq!(quads.len(), 5, "one quad per letter: {quads:?}");
        let atlas = atlas.expect("inked cells make an atlas");
        assert_eq!(atlas.rgba.len(), (atlas.width * atlas.height * 4) as usize);
        for q in &quads {
            assert!(q.dst.w > 0.0 && q.dst.h > 0.0, "a drawn glyph has a box");
            assert!(
                q.src.x >= 0.0
                    && q.src.y >= 0.0
                    && q.src.right() <= atlas.width as f32
                    && q.src.bottom() <= atlas.height as f32,
                "the cell {:?} has to be inside the atlas",
                q.src
            );
        }
        // The run started at x 12 and the baseline was at 48: the first letter cannot begin
        // left of the pen, and a letter's box starts above the baseline it stands on.
        assert!(quads.iter().all(|q| q.dst.x >= 11.0), "{:?}", quads[0].dst);
        assert!(
            quads.iter().all(|q| q.dst.y < 48.0),
            "quads are drawn down from their top"
        );
    }

    #[test]
    fn coverage_lives_in_alpha_and_the_colour_channels_stay_empty() {
        let mut m = TextMeasurer::new();
        let (_, atlas) = shape(&mut m, "Hx", 40.0);
        let atlas = atlas.expect("two letters ink something");
        let inks = atlas
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] > 0)
            .count();
        assert!(inks > 100, "a 40px capital covers more than {inks} texels");
        assert!(
            atlas
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0),
            "the sheet carries coverage, not colour"
        );
    }

    #[test]
    fn a_glyph_is_rasterised_once_however_often_it_is_used() {
        let mut m = TextMeasurer::new();
        let (words, _) = shape(&mut m, "aaaa", 24.0);
        assert_eq!(words.len(), 4, "four placements");
        let mut glyphs = m.glyphs();
        let cells_before = glyphs.cells();
        let mut again = Vec::new();
        glyphs.run(
            "aaa",
            &font(24.0),
            0,
            0.0,
            SkipInk::Auto,
            0.0,
            24.0,
            &mut again,
        );
        assert_eq!(again.len(), 3);
        assert_eq!(
            glyphs.cells(),
            cells_before,
            "the same pen offsets hit the same cells"
        );
        let mut bigger = Vec::new();
        glyphs.run(
            "aaa",
            &font(48.0),
            0,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut bigger,
        );
        assert!(
            glyphs.cells() > cells_before,
            "a bigger size is a different glyph"
        );
    }

    #[test]
    fn the_sheet_is_only_copied_when_it_grew() {
        let mut m = TextMeasurer::new();
        let mut glyphs = m.glyphs();
        let mut quads = Vec::new();
        glyphs.run(
            "Ink",
            &font(20.0),
            0,
            0.0,
            SkipInk::Auto,
            0.0,
            20.0,
            &mut quads,
        );
        let first = glyphs.atlas().expect("atlas");
        let second = glyphs.atlas().expect("atlas again");
        assert!(
            Arc::ptr_eq(&first, &second),
            "an unchanged sheet is the same buffer"
        );
        glyphs.run(
            "Q",
            &font(64.0),
            0,
            0.0,
            SkipInk::Auto,
            0.0,
            64.0,
            &mut quads,
        );
        let third = glyphs.atlas().expect("a grown sheet");
        assert!(
            !Arc::ptr_eq(&first, &third),
            "a new cell has to reach the painter"
        );
    }

    #[test]
    fn the_words_land_where_the_measurer_put_them() {
        let mut m = TextMeasurer::new();
        let spec = font(32.0);
        let advance = m.width("Hand", &spec);
        let (quads, _) = shape(&mut m, "Hand", 32.0);
        let right = quads.iter().fold(0.0f32, |max, q| max.max(q.dst.right()));
        // The last letter's ink ends somewhere near the end of its advance: a quarter of a
        // letter either side is what the sidebearing and the integer pen can account for.
        assert!(
            right > 12.0 + advance - 32.0 && right < 12.0 + advance + 8.0,
            "ink to {right}, advance said {}",
            12.0 + advance
        );
    }

    #[test]
    fn the_font_hands_back_the_rule_it_wants_under_a_word() {
        let mut m = TextMeasurer::new();
        let spec = font(32.0);
        let advance = m.width("Hand", &spec);
        let mut quads = Vec::new();
        let mut glyphs = m.glyphs();
        let none = glyphs.run("Hand", &spec, 0, 0.0, SkipInk::Auto, 12.0, 48.0, &mut quads);
        assert!(
            none.is_empty(),
            "no decoration bits asked for, no rules offered"
        );
        let under = glyphs.run(
            "Hand",
            &spec,
            DECO_UNDERLINE,
            0.0,
            SkipInk::Auto,
            12.0,
            48.0,
            &mut quads,
        );
        assert_eq!(
            under.len(),
            1,
            "one span of decoration over one word: {under:?}"
        );
        let rule = under[0];
        // Below the baseline the word stands on — the sign of the font's own offset survived the
        // trip into screen coordinates — and nowhere near a whole em below it.
        assert!(
            rule.y > 48.0 && rule.y < 48.0 + 16.0,
            "underline at {rule:?}"
        );
        assert!(
            rule.thickness >= 1.0 && rule.thickness < 6.0,
            "a 32px underline: {rule:?}"
        );
        // It covers the word as the measurer measured it, in advances rather than in ink.
        assert!(
            (rule.x - 12.0).abs() < 2.0,
            "the rule starts at the pen: {rule:?}"
        );
        assert!(
            (rule.w - advance).abs() < advance * 0.1,
            "{} against the advance {}",
            rule.w,
            advance
        );
    }

    #[test]
    fn a_strikeout_goes_through_the_word_and_an_overline_over_it() {
        let mut m = TextMeasurer::new();
        let spec = font(32.0);
        let mut quads = Vec::new();
        let mut glyphs = m.glyphs();
        let through = glyphs.run(
            "Hand",
            &spec,
            DECO_THROUGH,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(through.len(), 1);
        // Through the body of the capitals: above the baseline, and no higher than the letters.
        assert!(
            through[0].y < 48.0 - 4.0 && through[0].y > 48.0 - 20.0,
            "{:?}",
            through[0]
        );
        let over = glyphs.run(
            "Hand",
            &spec,
            DECO_OVERLINE,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(over.len(), 1);
        assert!(
            over[0].y < through[0].y,
            "an overline sits above a strikeout: {:?}",
            over[0]
        );
        assert!(
            over[0].y > 48.0 - 32.0 - 4.0,
            "and stays on its line box: {:?}",
            over[0]
        );
        // Three bits named at once is three rules, and they keep the order the words are in.
        let all = glyphs.run(
            "Hand",
            &spec,
            DECO_UNDERLINE | DECO_THROUGH | DECO_OVERLINE,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(all.len(), 3, "{all:?}");
        let mut ys: Vec<f32> = all.iter().map(|r| r.y).collect();
        ys.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert!(
            ys[0] < ys[1] && ys[1] < ys[2],
            "overline, then strikeout, then underline: {ys:?}"
        );
    }

    #[test]
    fn a_bigger_word_asks_for_a_heavier_rule_at_the_same_distance() {
        let mut m = TextMeasurer::new();
        let mut quads = Vec::new();
        let mut glyphs = m.glyphs();
        let small = glyphs.run(
            "Hand",
            &font(12.0),
            DECO_UNDERLINE,
            0.0,
            SkipInk::Auto,
            0.0,
            12.0,
            &mut quads,
        );
        let big = glyphs.run(
            "Hand",
            &font(48.0),
            DECO_UNDERLINE,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert!(
            big[0].thickness > small[0].thickness,
            "{:?} against {:?}",
            small[0],
            big[0]
        );
        // The offset is in ems, so a rule cannot drift away from the baseline it belongs to as
        // the text grows: each sits a fraction of an em under the baseline it was placed on.
        for (rule, size) in [(small[0], 12.0), (big[0], 48.0)] {
            let below = rule.y - size;
            assert!(
                below > 0.0 && below < size * 0.5,
                "{below} below a {size}px baseline: {rule:?}"
            );
        }
    }

    /// `text-underline-offset`, applied where the metric was read: the underline moves by the
    /// distance asked for — px, away from the letters, either way round — and the two rules that
    /// property does not belong to are placed as though it had never been written.
    ///
    /// `SkipInk::None` throughout, because where a raised rule lands among the letters is the very
    /// thing ink-skipping would break up: this is the test for the distance, not for the gaps.
    #[test]
    fn an_underline_stands_off_the_distance_the_page_asked_for() {
        let mut m = TextMeasurer::new();
        let spec = font(32.0);
        let mut quads = Vec::new();
        let mut glyphs = m.glyphs();
        let plain = glyphs.run(
            "Hand",
            &spec,
            DECO_UNDERLINE,
            0.0,
            SkipInk::None,
            0.0,
            48.0,
            &mut quads,
        );
        let raised = glyphs.run(
            "Hand",
            &spec,
            DECO_UNDERLINE,
            -6.0,
            SkipInk::None,
            0.0,
            48.0,
            &mut quads,
        );
        let lowered = glyphs.run(
            "Hand",
            &spec,
            DECO_UNDERLINE,
            12.0,
            SkipInk::None,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(plain.len(), 1, "{plain:?}");
        assert_eq!(raised.len(), 1, "a negative is a distance like any other");
        // Only the rule's height moves: a rule that stands further off its letters is the same
        // rule, of the same weight, over the same word.
        assert!(
            (raised[0].y - (plain[0].y - 6.0)).abs() < 0.01,
            "{raised:?} against {plain:?}"
        );
        assert!(
            (lowered[0].y - (plain[0].y + 12.0)).abs() < 0.01,
            "{lowered:?} against {plain:?}"
        );
        for rule in [raised[0], lowered[0]] {
            assert_eq!(rule.x, plain[0].x, "the same word under a moved rule");
            assert_eq!(rule.w, plain[0].w);
            assert_eq!(rule.thickness, plain[0].thickness);
        }
        // A strikeout and an overline, asked with the same offset on: neither is this property's.
        let struck = glyphs.run(
            "Hand",
            &spec,
            DECO_THROUGH,
            14.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        let crowned = glyphs.run(
            "Hand",
            &spec,
            DECO_OVERLINE,
            14.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(struck.len(), 1, "{struck:?}");
        assert_eq!(crowned.len(), 1, "{crowned:?}");
        let plain_struck = glyphs.run(
            "Hand",
            &spec,
            DECO_THROUGH,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        let plain_crowned = glyphs.run(
            "Hand",
            &spec,
            DECO_OVERLINE,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(
            struck[0], plain_struck[0],
            "a strikeout keeps its own metric: {struck:?}"
        );
        assert_eq!(
            crowned[0], plain_crowned[0],
            "and so does an overline: {crowned:?}"
        );
    }

    /// The ink of the letters a rule runs through: whole where none of it reaches the stripe the
    /// rule is drawn in, in pieces where some does, and whole again where the page stood the rule
    /// clear of them. A strikeout is drawn through the body of the word at every value of the
    /// property, and `all` is the same rule as `auto` in a font whose ink this engine can
    /// rasterise.
    #[test]
    fn a_rule_gives_way_to_the_ink_of_the_letters_above_it() {
        let mut m = TextMeasurer::new();
        let spec = font(24.0);
        let mut quads = Vec::new();
        let mut glyphs = m.glyphs();
        // "Hand" is ascenders and x-height: nothing of it hangs down into an underline's stripe.
        let clear = glyphs.run(
            "Hand",
            &spec,
            DECO_UNDERLINE,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(clear.len(), 1, "no descender, no gap: {clear:?}");
        // "hanging" drops two letters through the same stripe, so its rule arrives in pieces.
        let broken = glyphs.run(
            "hanging",
            &spec,
            DECO_UNDERLINE,
            0.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert!(
            broken.len() > 1,
            "a `g` makes a rule into pieces: {broken:?}"
        );
        for piece in &broken {
            // The pieces are one rule cut up, not several rules: one height, one weight.
            assert_eq!(
                piece.y, clear[0].y,
                "the pieces sit where the whole rule sits: {broken:?}"
            );
            assert_eq!(
                piece.thickness, clear[0].thickness,
                "and at its weight: {broken:?}"
            );
        }
        for pair in broken.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(
                b.x > a.x + a.w,
                "pieces in order and never over: {broken:?}"
            );
            // A gap is one letter's ink and the room kept either side of it, not half the word.
            assert!(
                b.x - (a.x + a.w) < 20.0,
                "a gap wider than any letter: {broken:?}"
            );
        }
        let inked: f32 = broken.iter().map(|p| p.w).sum();
        let whole = glyphs.run(
            "hanging",
            &spec,
            DECO_UNDERLINE,
            0.0,
            SkipInk::None,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(
            whole.len(),
            1,
            "`none` runs the rule through the letters: {whole:?}"
        );
        assert!(
            inked < whole[0].w,
            "{inked} of {} is the room the letters took",
            whole[0].w
        );
        // Stand the rule twelve pixels lower and the descenders are behind it: the word is ruled
        // end to end again, by the same rule the page asked for.
        let lowered = glyphs.run(
            "hanging",
            &spec,
            DECO_UNDERLINE,
            12.0,
            SkipInk::Auto,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(
            lowered.len(),
            1,
            "nothing stands in the way of a rule that keeps clear: {lowered:?}"
        );
        assert_eq!(
            lowered[0].w, whole[0].w,
            "as wide a rule as the unbroken one"
        );
        // A strikeout goes through the word rather than under it, at every value of the property.
        for skip in [SkipInk::Auto, SkipInk::None, SkipInk::All] {
            let struck = glyphs.run(
                "hanging",
                &spec,
                DECO_THROUGH,
                0.0,
                skip,
                0.0,
                48.0,
                &mut quads,
            );
            assert_eq!(
                struck.len(),
                1,
                "one strikeout, whole, at {skip:?}: {struck:?}"
            );
        }
        // `all` asks for the giving-way even in a font whose own ink would not need it, which is
        // where this engine's `auto` already stands.
        let everywhere = glyphs.run(
            "hanging",
            &spec,
            DECO_UNDERLINE,
            0.0,
            SkipInk::All,
            0.0,
            48.0,
            &mut quads,
        );
        assert_eq!(
            everywhere, broken,
            "`all` is `auto` for a font this engine rasterises"
        );
    }
}
