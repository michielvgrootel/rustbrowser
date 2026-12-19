//! Text measurement: the only place in the engine that talks to a font.
//!
//! [`TextMeasurer`] wraps a `cosmic-text` [`FontSystem`] plus one reusable
//! [`Buffer`] and answers the two questions block/inline layout asks about text:
//! how wide is this piece, and how tall is the line box it produces. Shaping
//! (kerning, ligatures, font fallback for scripts the family does not cover) is
//! real; *where* to break a line is not delegated to cosmic-text — the inline
//! formatter in [`crate::flow`] owns byte offsets, so it splits text into
//! pieces itself and only asks for their metrics.
//!
//! A [`FontSystem`] parses every system font on first use, which costs tens of
//! milliseconds, so a measurer belongs to a [`crate::LayoutEngine`] and is
//! reused across restyles rather than built per layout pass.

use cosmic_text::{
    Attrs, Buffer, Family, FontSystem, Metrics, Shaping, Style as CtStyle, Weight, Wrap,
};
use frits_core::style::{FontSpec, FontStyle as CssFontStyle, Hyphens, WordBreak};
use rustc_hash::FxHashMap;

use crate::glyphs::{Glyphs, Sheet};
use crate::hyphen::HYPHEN;

/// Metrics of one shaped line.
///
/// `ascent`/`descent` are measured from the baseline of the glyphs actually
/// present; `height` is the line box height the font asks for under `font`'s
/// `line-height`. Inline layout adds the leading on top of this.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FragMetrics {
    /// Advance width of the measured text.
    pub w: f32,
    /// Distance from the top of the line box down to the baseline.
    pub ascent: f32,
    /// Distance from the baseline down to the bottom of the line box.
    pub descent: f32,
    /// Height of one line box (`line-height` applied).
    pub height: f32,
}

/// Key of the width cache: a hash of the text plus a hash of every font
/// attribute that can change an advance.
type CacheKey = (u64, u64);

/// Shapes text and measures it.
pub struct TextMeasurer {
    fonts: FontSystem,
    buf: Buffer,
    cache: FxHashMap<CacheKey, FragMetrics>,
    hits: u64,
    misses: u64,
    /// The glyph sheet, built the first time a word is painted rather than the first time a
    /// page is measured: a headless layout pass has no use for coverage bits.
    sheet: Sheet,
}

impl Default for TextMeasurer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextMeasurer {
    /// Load the system fonts. Expensive — build one per engine, not per pass.
    pub fn new() -> Self {
        let fonts = FontSystem::new();
        // `Buffer` rejects a zero line height; this instance is only a scratch
        // space and every measurement resets the metrics first.
        let buf = Buffer::new_empty(Metrics::new(16.0, 16.0));
        Self {
            fonts,
            buf,
            cache: FxHashMap::default(),
            hits: 0,
            misses: 0,
            sheet: Sheet::new(),
        }
    }

    /// The glyph sheet, open for a session: shape words into it with [`Glyphs::run`] and hand
    /// the result to a display list with [`Glyphs::atlas`].
    ///
    /// It borrows the measurer rather than being owned by the caller, because the sheet and the
    /// font database are the same ones the width cache was filled from — a glyph measured for
    /// layout and painted in the same frame is rasterised once, and the next frame asks for the
    /// same cells and finds them already there.
    pub fn glyphs(&mut self) -> Glyphs<'_> {
        Glyphs::new(&mut self.fonts, &mut self.buf, &mut self.sheet)
    }

    /// Font faces the system offered us. Zero means no fonts were found, so
    /// every measurement falls back to the synthetic metrics in `Self::shape`.
    pub fn face_count(&mut self) -> usize {
        self.fonts.db_mut().len()
    }

    /// Metrics of `text` on a single, unwrapped line.
    ///
    /// `text` must not contain a newline: cosmic-text reports the width of the
    /// *widest* line, which would measure a multi-line paragraph as one line.
    /// Callers in `crate::flow` hand this one unbreakable piece at a time.
    pub fn measure(&mut self, text: &str, font: &FontSpec) -> FragMetrics {
        if text.is_empty() {
            let mut m = self.probe(font);
            m.w = 0.0;
            return m;
        }
        let key = cache_key(text, font);
        if let Some(&m) = self.cache.get(&key) {
            self.hits += 1;
            return m;
        }
        self.misses += 1;
        let m = self.shape(text, font);
        self.cache.insert(key, m);
        m
    }

    /// Advance width of `text` on one line.
    #[inline]
    pub fn width(&mut self, text: &str, font: &FontSpec) -> f32 {
        self.measure(text, font).w
    }

    /// The line box `font` produces with nothing on it.
    ///
    /// An empty line box still occupies one `line-height`, and a block whose
    /// inline content is empty lays out from these metrics, so they are
    /// measured rather than guessed.
    pub fn line_metrics(&mut self, font: &FontSpec) -> FragMetrics {
        self.probe(font)
    }

    /// Width of the longest unbreakable run in `text`: the min-content width of
    /// a text run, which shrink-to-fit sizing needs.
    ///
    /// `break_anywhere` is `overflow-wrap: anywhere`, or `word-break: break-all`
    /// (and the deprecated `break-word` that acts as it): the effects of
    /// `word-break` are taken into account when computing intrinsic sizes
    /// (§CSS-TEXT-3 §5.1), and a run that may be cut between any two characters is
    /// only as wide as its widest one, so a box that wraps its text can be that
    /// narrow. `overflow-wrap: break-word` is deliberately not — it is a last
    /// resort for a line that has run out, and a box sized to its content still
    /// has to be wide enough for the whole word.
    ///
    /// The cut is taken between characters, which is where the line breaker
    /// takes it too; with no cluster table, a mark and the letter it belongs to
    /// are measured apart here, the same approximation the breaker works under.
    ///
    /// `word-spacing` takes no share of this either: a word gap is what a
    /// line breaks at, and a line broken at a gap holds none of it
    /// (§CSS-TEXT-4 §8.1).
    ///
    /// Hyphenation is the one thing that does reach in here: §CSS-TEXT-4 §6.3's
    /// note that hyphenation opportunities are considered when calculating
    /// min-content sizes — the narrowest a word can be squeezed to is its widest
    /// fragment, and every fragment but the last wears the hyphen the break leaves
    /// behind it. The soft hyphen is never ink, so it is lifted out of each piece
    /// here as it is before the piece is ever drawn.
    ///
    /// So does `word-break: normal`'s reach into UAX #14 (§CSS-TEXT-3 §5.1): where the algorithm
    /// offers a break between a piece's own characters — between two ideographs, say — the piece
    /// may be set across more than one line, so its min-content width is its widest fragment, not
    /// the whole run. A CJK sentence written without spaces is therefore only as narrow as its
    /// widest character. `keep-all` forbids those breaks and so keeps the run whole.
    pub fn min_content_width(
        &mut self,
        text: &str,
        font: &FontSpec,
        break_anywhere: bool,
        hyphens: Hyphens,
        word_break: WordBreak,
    ) -> f32 {
        let mut max = 0.0f32;
        let mut buf = [0u8; 4];
        for piece in text.split(char::is_whitespace) {
            // §CSS-TEXT-4 §6.3: what the piece will be drawn as, and where a line
            // may break inside it — the conditional hyphens and the dictionary's,
            // per the `hyphens` the piece was written under.
            let (piece, cuts) = crate::hyphen::opportunities(piece, hyphens);
            if piece.is_empty() {
                continue;
            }
            // §CSS-TEXT-3 §5.1: under `word-break: normal` UAX #14 may also offer a break
            // between the piece's own characters — the one that lets a CJK run, written without
            // spaces, be set across more than one line. `keep-all` forbids those, and
            // `break-all`/`break-word` are already cut at every character in the branch below.
            let lb = crate::linebreak::opportunities(&piece, word_break);
            let w = if break_anywhere {
                let mut widest = 0.0f32;
                for c in piece.chars() {
                    let cw = self.width(c.encode_utf8(&mut buf), font);
                    if cw > widest {
                        widest = cw;
                    }
                }
                widest
            } else if !lb.is_empty() {
                // The widest fragment between two UAX #14 opportunities decides, and UAX #14
                // leaves no mark behind the break, so the fragments are weighed bare. The piece
                // after the last opportunity is weighed with it.
                let mut widest = 0.0f32;
                let mut start = 0usize;
                for &cut in lb.iter() {
                    let fw = self.width(&piece[start..cut], font);
                    widest = widest.max(fw);
                    start = cut;
                }
                widest.max(self.width(&piece[start..], font))
            } else if cuts.is_empty() {
                self.width(&piece, font)
            } else {
                // The widest fragment decides, hyphen included: every fragment the loop
                // parts is a fragment a line breaks at, so every one of them wears the
                // mark the break was left with — and it is the fragment as it will be
                // drawn that is weighed. The piece after the last opportunity wears none.
                let mut widest = 0.0f32;
                let mut start = 0usize;
                for &cut in cuts.iter() {
                    let fw = self.width(&format!("{}{}", &piece[start..cut], HYPHEN), font);
                    widest = widest.max(fw);
                    start = cut;
                }
                widest.max(self.width(&piece[start..], font))
            };
            if w > max {
                max = w;
            }
        }
        max
    }

    /// Width cache counters, reported in layout stats.
    pub fn cache_stats(&self) -> (u64, u64) {
        (self.hits, self.misses)
    }

    /// Entries currently held by the width cache.
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    /// Drop the width cache (font list or zoom changed).
    pub fn flush_cache(&mut self) {
        self.cache.clear();
    }

    /// Metrics of a run that shapes no glyphs, so an empty line box still has a
    /// baseline and a height.
    fn probe(&mut self, font: &FontSpec) -> FragMetrics {
        self.shape("Hxgl", font)
    }

    /// One shaping pass, bypassing the cache, with wrapping switched off so the
    /// whole string stays on a single line.
    fn shape(&mut self, text: &str, font: &FontSpec) -> FragMetrics {
        let size = font.size.max(0.01);
        let line_h = font.line_box().max(0.01);
        self.buf.set_metrics(Metrics::new(size, line_h));
        self.buf.set_size(None, None);
        self.buf.set_wrap(Wrap::None);
        self.buf
            .set_text(text, &attrs(font), Shaping::Advanced, None);
        self.buf.shape_until_scroll(&mut self.fonts, false);

        let mut out = FragMetrics::default();
        for run in self.buf.layout_runs() {
            let ascent = run.line_y - run.line_top;
            let descent = run.line_height - ascent;
            out.w = out.w.max(run.line_w);
            out.ascent = out.ascent.max(ascent);
            out.descent = out.descent.max(descent);
            out.height += run.line_height;
        }
        if out.height == 0.0 {
            // Nothing shaped (empty string, or a family with no faces at all):
            // the line box is still one `line-height`, baseline at the font's
            // typical ascent, which is 0.8em for the Latin metrics this stands in.
            out.height = line_h;
            let ascent = (size * 0.8).min(line_h);
            out.ascent = ascent;
            out.descent = line_h - ascent;
        }
        out
    }
}

/// CSS font attributes -> cosmic-text attributes.
///
/// Shared with [`crate::glyphs`]: measuring a word and rasterising its glyphs have to ask the
/// font for the same thing, or the letters would not land where the advance said they would.
///
/// Word gaps are not asked of the shaper: cosmic-text's attributes carry tracking alone, and
/// `word-spacing` (§CSS-TEXT-4 §8.1) is the line breaker's to widen — it adds the distance the box
/// asks for to the gap atoms it places, on top of the space the font itself gives.
pub(crate) fn attrs(font: &FontSpec) -> Attrs<'_> {
    let family = match font.families.first() {
        Some(name) => Family::Name(name.as_str()),
        None => Family::SansSerif,
    };
    let style = match font.style {
        CssFontStyle::Normal => CtStyle::Normal,
        CssFontStyle::Italic | CssFontStyle::Oblique => CtStyle::Italic,
    };
    let mut a = Attrs::new()
        .family(family)
        .weight(Weight(font.weight))
        .style(style)
        .metrics(Metrics::new(font.size.max(0.01), font.line_box().max(0.01)));
    let tracking = font.tracking();
    if tracking != 0.0 {
        // cosmic-text tracks in ems; CSS `letter-spacing` is an absolute length, and the length here
        // has just been weighed by this very font — either the one the declaration was written
        // under, or the pixels a box above measured it at and handed down.
        a = a.letter_spacing(tracking / font.size.max(0.01));
    }
    a
}

/// Hash the text, then mix in the font attributes that change an advance.
fn cache_key(text: &str, font: &FontSpec) -> CacheKey {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    text.hash(&mut h);
    let text_hash = h.finish();
    let mut h = rustc_hash::FxHasher::default();
    for f in &font.families {
        f.hash(&mut h);
    }
    font.size.to_bits().hash(&mut h);
    font.weight.hash(&mut h);
    (font.style as u8).hash(&mut h);
    // The tracked distance rather than the length it was written as: a 10px span that inherited
    // `.5em` of a 40px paragraph shapes the same advance as one that wrote the `20px` itself, and
    // two shapes of the same distance have no business being measured twice.
    font.tracking().to_bits().hash(&mut h);
    (text_hash, h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_core::style::{Length, LineHeight};

    fn font(size: f32) -> FontSpec {
        FontSpec {
            size,
            ..FontSpec::default()
        }
    }

    #[test]
    fn measures_real_glyphs() {
        let mut m = TextMeasurer::new();
        let small = m.measure("Hello, world", &font(16.0));
        let big = m.measure("Hello, world", &font(32.0));
        assert!(small.w > 40.0, "expected a real advance, got {}", small.w);
        assert!(
            (big.w / small.w - 2.0).abs() < 0.05,
            "doubling the size must double the advance: {} vs {}",
            small.w,
            big.w
        );
        assert!(small.ascent > 0.0 && small.descent > 0.0);
        assert!(
            (small.height - 16.0 * 1.2).abs() < 0.01,
            "line-height: normal is 1.2em"
        );
    }

    #[test]
    fn explicit_line_height_wins() {
        let mut m = TextMeasurer::new();
        let mut f = font(16.0);
        f.line_height = LineHeight::Length(Length::Px(30.0));
        let lm = m.line_metrics(&f);
        assert_eq!(lm.height, 30.0);
        assert!(lm.ascent > 0.0 && (lm.ascent + lm.descent - 30.0).abs() < 0.01);
    }

    #[test]
    fn empty_text_still_takes_a_line() {
        let mut m = TextMeasurer::new();
        let e = m.measure("", &font(20.0));
        assert_eq!(e.w, 0.0);
        assert_eq!(e.height, 24.0);
        assert!(e.ascent > 0.0 && e.ascent <= e.height);
    }

    #[test]
    fn weight_and_style_change_the_advance() {
        let mut m = TextMeasurer::new();
        let mut f = font(16.0);
        let regular = m.measure("Typography", &f);
        f.weight = 700;
        let bold = m.measure("Typography", &f);
        assert!(
            bold.w > regular.w,
            "bold has to be wider: {} vs {}",
            regular.w,
            bold.w
        );
        f.weight = 400;
        f.style = CssFontStyle::Italic;
        let italic = m.measure("Typography", &f);
        assert_ne!(
            italic.w, regular.w,
            "italic must not hash-collide with regular"
        );
    }

    #[test]
    fn letter_spacing_adds_up() {
        let mut m = TextMeasurer::new();
        let mut f = font(16.0);
        let tight = m.width("aaaa", &f);
        f.letter_spacing = Length::Px(4.0);
        let loose = m.width("aaaa", &f);
        // Four letters, so cosmic-text's between-glyph tracking lands three
        // times; the engine wants one trail per character, applied by the
        // caller, so a loose run just has to come out clearly wider here.
        assert!(loose > tight + 8.0, "{} vs {}", tight, loose);
    }

    /// The length is weighed by the font that shapes, which is the whole point of keeping it a length
    /// this far down: the same `letter-spacing: .5em` written on a 16px box and on a 24px one are two
    /// different distances, and the two distances stand in the ratio of the two fonts.
    #[test]
    fn an_em_of_tracking_is_weighed_by_the_font_that_shapes() {
        let mut m = TextMeasurer::new();
        let word = "aaaaa";
        let mut gaps = |size: f32, spacing: Length| {
            let mut f = font(size);
            let before = m.width(word, &f);
            f.letter_spacing = spacing;
            m.width(word, &f) - before
        };
        let at16 = gaps(16.0, Length::Em(0.5));
        let at24 = gaps(24.0, Length::Em(0.5));
        assert!(
            (at24 / at16 - 1.5).abs() < 0.02,
            "half of 24px is half again of half of 16px, so the same written length has to grow \
             with the font: {at16} → {at24}"
        );

        // …and pixels are the same distance wherever they came from, which is the shape a box that
        // inherited one arrives with.
        let small = gaps(10.0, Length::Px(20.0));
        let large = gaps(40.0, Length::Px(20.0));
        assert!(
            (small - large).abs() < 0.01,
            "20px between two glyphs of a 10px word and of a 40px one is the same 20px: \
             {small} vs {large}"
        );
    }

    #[test]
    fn cache_serves_repeats_and_can_be_flushed() {
        let mut m = TextMeasurer::new();
        let f = font(16.0);
        let a = m.width("repeat", &f);
        let b = m.width("repeat", &f);
        assert_eq!(a, b);
        assert!(
            m.cache_stats().0 >= 1,
            "the second measure has to hit the cache"
        );
        assert_eq!(m.cache_len(), 1);
        m.flush_cache();
        assert_eq!(m.cache_len(), 0);
        // Counters stay cumulative across a flush: they report the measurer's
        // whole life to the stats panel, not just the current pass.
        assert!(m.cache_stats().0 >= 1);
    }
}
