//! The glyph atlas: what turns a shaped word into pixels, once per glyph.
//!
//! [`crate::TextMeasurer`] already shapes text — layout asks it how wide a word is, and the
//! shaping that answers that question produces the glyph ids and positions this module needs.
//! The one thing measurement throws away is the coverage bitmap, and that is exactly what
//! [`orb_core::paint::PaintItem::Text`] asks for: a run of quads, each naming the cell of an
//! [`orb_core::paint::Atlas`] it is blitted from. This module produces both halves.
//!
//! Two rules make the result cheap enough to paint every frame:
//!
//! * **One cell per glyph.** The cache key is the one `cosmic-text` builds — face, glyph, size,
//!   weight and the subpixel bin of the pen offset — so a glyph seen at the same size and the
//!   same fraction of a pixel is a lookup, not a rasterisation. The cells of a page are its
//!   distinct glyphs, which is tens rather than thousands: text scrolls and repaints from an
//!   atlas that stopped growing on the first frame.
//! * **The sheet outlives the frame.** The atlas belongs to the measurer, not to the display
//!   list, and the [`orb_core::paint::Atlas`] handed to a list is an `Arc` that is only rebuilt
//!   when a cell was added. A frame after a wheel event therefore reuses both the rasterised
//!   glyphs and the buffer they live in.
//!
//! The cell stores coverage in its alpha channel and nothing in its colour channels, which is
//! the convention [`orb_core::paint::PaintItem::Text`] is documented against: the raster tints
//! every texel with the run's `color` and uses the alpha as the blend weight. Cells are packed
//! left to right in rows with a one-texel gutter, so a sample that rounds outward still lands on
//! zero rather than on its neighbour's ink.

use std::sync::Arc;

use cosmic_text::{
    Buffer, CacheKey, FontSystem, Metrics, Shaping, SwashCache, SwashContent, Wrap,
};
use orb_core::geometry::Rect;
use orb_core::paint::{Atlas, GlyphQuad};
use orb_core::style::FontSpec;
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
    pub(crate) fn new(fonts: &'a mut FontSystem, buf: &'a mut Buffer, sheet: &'a mut Sheet) -> Self {
        Self { fonts, buf, sheet, placed: 0 }
    }

    /// Shape `text` and add every glyph it produces to `out`, as if the word started at `x` with
    /// its baseline at `baseline` — both in the layer space a display list is written in.
    ///
    /// The shaping is the same one [`crate::TextMeasurer::measure`] ran to decide the word's
    /// width, which is what makes the letters land where the layout put them: same attributes,
    /// same size, no wrapping, so the two cannot disagree about an advance.
    ///
    /// Returns the glyphs placed. A glyph the sheet has no room for is left out, which costs a
    /// letter and not the page.
    pub fn run(
        &mut self,
        text: &str,
        font: &FontSpec,
        x: f32,
        baseline: f32,
        out: &mut Vec<GlyphQuad>,
    ) -> usize {
        if text.is_empty() {
            return 0;
        }
        let size = font.size.max(0.01);
        self.buf.set_metrics(Metrics::new(size, font.line_box().max(0.01)));
        self.buf.set_size(None, None);
        self.buf.set_wrap(Wrap::None);
        self.buf.set_text(text, &attrs(font), Shaping::Advanced, None);
        self.buf.shape_until_scroll(self.fonts, false);

        // The keys and pen positions of this word's glyphs, taken in one pass over the shaped
        // buffer before the sheet is touched: the run iterator borrows the buffer, and a glyph
        // is placed by mutating it.
        let mut pending: Vec<(CacheKey, i32, i32)> = Vec::new();
        for line in self.buf.layout_runs() {
            for glyph in line.glyphs {
                // The integer pen position `cosmic-text` would rasterise at, in layer space.
                // Rounding here instead of keeping the fraction is deliberate: it is what the
                // cache key bins to, so a glyph that lands on the same pixel is the same cell,
                // and the raster is never handed a half-texel source to guess about.
                let at = glyph.physical((x, baseline), 1.0);
                pending.push((at.cache_key, at.x, at.y));
            }
        }

        let mut placed = 0usize;
        for (key, pen_x, pen_y) in pending {
            let Some(cell) = self.cell(key) else { continue };
            out.push(GlyphQuad {
                dst: Rect::new(
                    (pen_x + cell.left) as f32,
                    (pen_y - cell.top) as f32,
                    cell.src.w,
                    cell.src.h,
                ),
                src: cell.src,
            });
            placed += 1;
        }
        self.placed += placed;
        placed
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
        let used = (self.sheet.shelf_y + self.sheet.shelf_h).min(self.sheet.height).max(1);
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
        let Some(image) = raster.as_ref() else { return None };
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

#[cfg(test)]
mod tests {
    //! The atlas is the one place the engine turns a font into pixels, so the tests ask the
    //! questions a painter would: is there ink where the letters are, does the same glyph cost
    //! the sheet once, and does a word land where the measurer said it would.

    use super::*;
    use crate::text::TextMeasurer;

    fn font(size: f32) -> FontSpec {
        FontSpec { size, ..FontSpec::default() }
    }

    /// Shape a word and take both halves of the answer.
    fn shape(measurer: &mut TextMeasurer, text: &str, size: f32) -> (Vec<GlyphQuad>, Option<Arc<Atlas>>) {
        let mut quads = Vec::new();
        let mut glyphs = measurer.glyphs();
        glyphs.run(text, &font(size), 12.0, 48.0, &mut quads);
        let atlas = glyphs.atlas();
        (quads, atlas)
    }

    #[test]
    fn a_word_becomes_quads_and_an_atlas() {
        let mut m = TextMeasurer::new();
        assert!(m.face_count() > 0, "no fonts on this machine to rasterise from");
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
        assert!(quads.iter().all(|q| q.dst.y < 48.0), "quads are drawn down from their top");
    }

    #[test]
    fn coverage_lives_in_alpha_and_the_colour_channels_stay_empty() {
        let mut m = TextMeasurer::new();
        let (_, atlas) = shape(&mut m, "Hx", 40.0);
        let atlas = atlas.expect("two letters ink something");
        let inks = atlas.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(inks > 100, "a 40px capital covers more than {inks} texels");
        assert!(
            atlas.rgba.chunks_exact(4).all(|p| p[0] == 0 && p[1] == 0 && p[2] == 0),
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
        glyphs.run("aaa", &font(24.0), 0.0, 24.0, &mut again);
        assert_eq!(again.len(), 3);
        assert_eq!(glyphs.cells(), cells_before, "the same pen offsets hit the same cells");
        let mut bigger = Vec::new();
        glyphs.run("aaa", &font(48.0), 0.0, 48.0, &mut bigger);
        assert!(glyphs.cells() > cells_before, "a bigger size is a different glyph");
    }

    #[test]
    fn the_sheet_is_only_copied_when_it_grew() {
        let mut m = TextMeasurer::new();
        let mut glyphs = m.glyphs();
        let mut quads = Vec::new();
        glyphs.run("Ink", &font(20.0), 0.0, 20.0, &mut quads);
        let first = glyphs.atlas().expect("atlas");
        let second = glyphs.atlas().expect("atlas again");
        assert!(Arc::ptr_eq(&first, &second), "an unchanged sheet is the same buffer");
        glyphs.run("Q", &font(64.0), 0.0, 64.0, &mut quads);
        let third = glyphs.atlas().expect("a grown sheet");
        assert!(!Arc::ptr_eq(&first, &third), "a new cell has to reach the painter");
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
}

