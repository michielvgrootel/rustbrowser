//! Computed style: the contract between `frits-css` (which produces it) and
//! `frits-layout` / `frits-paint` (which consume it).
//!
//! Lengths are stored *unresolved* ([`Length`]): percentages and `em` need the
//! containing block / font size, which only exist during layout. Layout calls
//! [`Length::resolve`] at the point of use, exactly as the spec describes.

use crate::color::Color;
use crate::geometry::Edges;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Display {
    #[default]
    Inline,
    Block,
    InlineBlock,
    Flex,
    Grid,
    /// Inline outer display with a flex inner display.
    InlineFlex,
    /// Inline outer display with a grid inner display.
    InlineGrid,
    ListItem,
    Table,
    /// `table-row-group` — the body of a table: the rows between its head and its foot.
    ///
    /// It exists because the parser puts an implied `<tbody>` around the rows of every table it is
    /// handed, and an element this enum has no answer for falls back to `display: inline` — which made
    /// the whole of a table's contents disappear inside an inline box, taking the words with them.
    TableRowGroup,
    /// `table-header-group` — the rows at the head of a table.
    ///
    /// §9.2.4 gives this, [`Display::TableFooterGroup`] and [`Display::TableRowGroup`] the same
    /// layout and exactly one difference between them: the rows of a head are laid out above the
    /// body's and the rows of a foot below them, in whichever order the page wrote the three. That
    /// ordering belongs to `frits-layout`'s table section, which is the only thing that knows a table
    /// from a `<div>`.
    TableHeaderGroup,
    /// `table-footer-group` — the rows at the foot of a table, under every row of the body.
    TableFooterGroup,
    TableRow,
    TableCell,
    /// `display: flow-root` — establishes a block formatting context.
    FlowRoot,
    Contents,
    None,
}

impl Display {
    /// True when the box generates a principal block-level box.
    pub fn is_block_level(&self) -> bool {
        matches!(
            self,
            Display::Block
                | Display::Flex
                | Display::Grid
                | Display::Table
                | Display::FlowRoot
                | Display::ListItem
        )
    }
    pub fn generates_boxes(&self) -> bool {
        !matches!(self, Display::None | Display::Contents)
    }
    pub fn is_inline(&self) -> bool {
        matches!(
            self,
            Display::Inline
                | Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
                | Display::ListItem
        )
    }
    /// The outer display is inline-level, excluding `list-item`'s special marker box.
    pub fn is_inline_level(&self) -> bool {
        matches!(
            self,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid
        )
    }
    /// Atomic inline-level boxes establish their own formatting context.
    pub fn is_atomic_inline(&self) -> bool {
        matches!(
            self,
            Display::InlineBlock | Display::InlineFlex | Display::InlineGrid
        )
    }
    /// Whether the inner layout algorithm is flex or grid, regardless of the outer display.
    pub fn is_flex_or_grid(&self) -> bool {
        matches!(
            self,
            Display::Flex | Display::Grid | Display::InlineFlex | Display::InlineGrid
        )
    }
    /// Whether the inner layout algorithm is grid, regardless of the outer display.
    pub fn is_grid(&self) -> bool {
        matches!(self, Display::Grid | Display::InlineGrid)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

impl Position {
    pub fn is_out_of_flow(&self) -> bool {
        matches!(self, Position::Absolute | Position::Fixed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Overflow {
    #[default]
    Visible,
    Hidden,
    Scroll,
    Auto,
    Clip,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Float {
    #[default]
    None,
    Left,
    Right,
    InlineStart,
    InlineEnd,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TextAlign {
    #[default]
    Start,
    Left,
    Right,
    Center,
    Justify,
    End,
}

/// `text-wrap`: the only keyword that refuses the breaker is `nowrap` — the run
/// stays on one line whatever the room says. `wrap` and the balancing keywords
/// the draft adds all leave the breaker free, so they fold to the same variant.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TextWrap {
    #[default]
    Wrap,
    Nowrap,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WhiteSpace {
    #[default]
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    PreLine,
    BreakSpaces,
}

impl WhiteSpace {
    /// Collapse runs of whitespace and strip newlines?
    pub fn collapses(&self) -> bool {
        matches!(
            self,
            WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::BreakSpaces
        )
    }
    /// Preserve hard line breaks?
    pub fn preserves_newlines(&self) -> bool {
        matches!(
            self,
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine
        )
    }
    /// Allow soft wrapping?
    pub fn wraps(&self) -> bool {
        matches!(
            self,
            WhiteSpace::Normal
                | WhiteSpace::PreWrap
                | WhiteSpace::PreLine
                | WhiteSpace::BreakSpaces
        )
    }
}

/// `overflow-wrap`: what becomes of a word too wide for the line it is written on.
///
/// A break here is not a soft wrap opportunity in the ordinary sense — it is the last resort taken
/// once the word has nowhere else to go, which is why `BreakWord` and `Anywhere` differ by exactly
/// one question: does the word fill a line on its own (§CSS-TEXT-3 §5.4)?
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum OverflowWrap {
    /// The word rides over the edge of the line, whole.
    #[default]
    Normal,
    /// A word that no line of this width would hold may break between any two characters. A word
    /// that merely does not fit what is left of *this* line still moves whole to the next one.
    BreakWord,
    /// As `BreakWord`, and the break opportunity is there whether or not the word would fill a
    /// line of its own — so the word breaks where the line runs out. It is also the only one of
    /// the three that reaches intrinsic sizing: a box that shrink-wraps this text may be as
    /// narrow as its widest character, where `BreakWord` keeps the whole word as the measure.
    Anywhere,
}

/// `word-break`: whether a line may break within a word, and where (§CSS-TEXT-3 §5.1).
///
/// Where `overflow-wrap` asks what becomes of a word that has nowhere to go, this property asks
/// the question one step earlier: is a word a thing a line may not cross at all, or a run of
/// characters a line may break between any two of? A word is a run between two spaces, but it is
/// not necessarily unbreakable inside: `Normal` lets UAX #14 break it wherever the Unicode line
/// breaking algorithm allows — between the ideographs of a CJK run, say — `BreakAll` breaks it at
/// every character, and `KeepAll` forbids the letter-to-letter breaks `Normal` would allow. The
/// deprecated `BreakWord` acts as `overflow-wrap: anywhere` whatever the sheet says of that
/// property.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum WordBreak {
    /// Words break according to their customary rules: between words, and within one wherever the
    /// Unicode line breaking algorithm (UAX #14) allows it — between the ideographs of a CJK run,
    /// say, though never between the letters of a Latin word.
    #[default]
    Normal,
    /// Breaking is allowed within words: a break opportunity sits between every two characters,
    /// so a word that does not fit what is left of the line is cut where the line runs out and
    /// its tail goes down to the next. Like `overflow-wrap: anywhere` it reaches intrinsic
    /// sizing: a box that shrink-wraps this text may be as narrow as its widest character.
    BreakAll,
    /// Breaking is forbidden within words. Where [`WordBreak::Normal`] lets UAX #14 break a run
    /// of CJK between its ideographs, this forbids exactly those letter-to-letter breaks, so a
    /// sentence written without spaces stays whole and rides over the edge of its line. A Latin
    /// word, which UAX #14 already keeps whole, is unaffected. The rules themselves live in
    /// `frits-layout`'s `linebreak` module.
    KeepAll,
    /// The deprecated keyword, kept for compatibility with legacy content: the same effect as
    /// `word-break: normal` and `overflow-wrap: anywhere` together, whatever the sheet says of
    /// `overflow-wrap`.
    BreakWord,
}

/// `hyphens`: whether words may be broken at hyphenation opportunities, and by what
/// (§CSS-TEXT-4 §6.3.1).
///
/// Where [`WordBreak`] asks whether a line may break between any two characters and
/// [`OverflowWrap`] asks what becomes of a word that has nowhere to go, this property asks
/// whether a word may break where hyphenation says it may, and with what mark. The engine
/// knows two sources of those places: the conditional hyphen — U+00AD SOFT HYPHEN, `&shy;`
/// in a page — which [`Manual`] and [`Auto`] both honour, and a dictionary of patterns,
/// which [`Auto`] adds. A word that carries a conditional hyphen of its own is hyphenated
/// at those alone, §6.3.1's rule; [`None`] takes neither. The soft hyphen is never ink
/// under any of the three — it is a control character for line breaking, shown only as the
/// hyphen the break leaves behind it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Hyphens {
    /// Words are not hyphenated, even where a conditional hyphen says they may be.
    None,
    /// Words are hyphenated only where a conditional hyphen (U+00AD) sits — §6.3.1's
    /// initial value.
    #[default]
    Manual,
    /// Words are hyphenated at the places the engine's dictionary finds, in addition to any
    /// conditional hyphen — which a word carrying one of its own is hyphenated at alone.
    Auto,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BorderStyle {
    #[default]
    None,
    Hidden,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl BorderStyle {
    pub fn paints(&self) -> bool {
        !matches!(self, BorderStyle::None | BorderStyle::Hidden)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BoxSizing {
    #[default]
    ContentBox,
    BorderBox,
}

/// Which of the two border models lays a table's borders out (§CSS21 §17.6).
///
/// The two are not interchangeable: `separate` gives every box of the table a border of its
/// own and parts the boxes by `border-spacing` (§17.6.1), while `collapse` takes the spacing
/// away, gives the table no padding of its own, and makes each line between two boxes one line
/// fought over by the boxes that share it (§17.6.2).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BorderCollapse {
    /// §17.6.1: each box keeps its own border, and `border-spacing` is the gap between them.
    /// The initial value.
    #[default]
    Separate,
    /// §17.6.2: adjacent boxes share one border, and it is the winner of the borders offered
    /// to that edge that is drawn — and sized — along the whole of it.
    Collapse,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    Collapse,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    Oblique,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum FlexDirection {
    #[default]
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Align {
    /// `auto` — defer to the parent's `align-items`.
    Auto,
    #[default]
    Stretch,
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    Baseline,
}

/// A `<length>` / `<percentage>` / keyword combo as stored in computed style.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Length {
    #[default]
    Auto,
    Px(f32),
    /// 0..1 fraction of the reference size (`resolve` multiplies).
    Percent(f32),
    Em(f32),
    Rem(f32),
    Ex(f32),
    Ch(f32),
    Vw(f32),
    Vh(f32),
    Vmin(f32),
    Vmax(f32),
    /// `calc()` that could not be fully folded: px + em + percent (0..1), each term kept for the
    /// reference it belongs to. `rem` and the viewport terms fold at the cascade, where the root's
    /// font and the viewport are already settled; an `em` is not folded there because the element's
    /// own font is still being settled — the cascade applies one declaration at a time.
    Calc {
        px: f32,
        em: f32,
        percent: f32,
    },
    /// `fit-content` / `max-content` / `min-content`.
    Intrinsic(Intrinsic),
    Zero,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Intrinsic {
    MinContent,
    MaxContent,
    FitContent,
}

/// One term of a `grid-template-columns` / `grid-template-rows` list (§Grid §7.2).
///
/// The value is kept as the sheet wrote it. A percentage and an `em` have no
/// reference until the grid is laid out, and a share has nothing to be a share
/// of until the leftover space is known, so neither can be settled here: the
/// delegate resolves each against the container's inner size when it sizes the
/// tracks. `crate::taffy` turns one of these into the min/max pair the delegate
/// reads.
///
/// A fixed-count `repeat()` is not a variant of its own: the parser counts the
/// repetition out into the tracks it names, which is exact because the count is
/// the sheet's own number and nothing waits on the grid to answer for it. The
/// fill keywords are a variant of their own for the opposite reason — their
/// count is the container's own, which no declaration has a road to, so the
/// term travels as the repetition the sheet wrote it and the delegate counts it
/// when it sizes the grid. The template's line names are not a variant either
/// — a name names the seam between tracks rather than a track, and travels
/// beside the list as
/// [`grid_template_column_names`](ComputedStyle::grid_template_column_names).
#[derive(Clone, PartialEq, Debug)]
pub enum GridTrack {
    /// A track sized by a single value.
    One(GridSizing),
    /// `minmax(a, b)`: a floor and a ceiling, each a length or a share.
    MinMax(GridSizing, GridSizing),
    /// `fit-content(<length-percentage>)`: an automatic minimum and a
    /// content-sized ceiling capped by the limit. This is a whole
    /// `<track-size>`, not a `<track-breadth>`, so it cannot be a `minmax()`
    /// argument or one of an auto-repeat's fixed sizes.
    FitContent(Length),
    /// `repeat(auto-fill, ...)` / `repeat(auto-fit, ...)` — §Grid §7.2.3.2's
    /// repetition, kept unexpanded: the count is the container's own, settled
    /// when the grid sizes its tracks, so nothing here can count the repetition
    /// out. The inner list is the `<fixed-size>` tracks §7.2.3.1's
    /// `<auto-repeat>` asks for, and §7.2's `<auto-track-list>` asks that every
    /// other term of the list be one too — a template that breaks either rule
    /// is refused at parse rather than handed on to be quietly ignored.
    AutoRepeat {
        fill: GridRepeatFill,
        tracks: Vec<GridTrack>,
    },
}

/// Which of §Grid §7.2.3.2's two fill keywords an unexpanded `repeat()` wears.
///
/// The two count their repetitions the same way — the grid does the counting,
/// from the container's own size — and differ only in what becomes of the
/// repetitions no item lands in once the items are placed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GridRepeatFill {
    /// `auto-fill`: the repetitions no item lands in keep their tracks.
    Fill,
    /// `auto-fit`: the repetitions no item lands in collapse to nothing after
    /// placement, gutters and all.
    Fit,
}

/// The value of `grid-template-columns` / `grid-template-rows` (§Grid §7.2):
/// either a track list, or the `subgrid` keyword with the line names it writes.
///
/// §7.2's grammar gives the value four forms — `none`, a `<track-list>`, an
/// `<auto-track-list>`, and `subgrid <line-name-list>?` — and the first three
/// are one thing here: a list of [`GridTrack`] terms, `none` being the empty
/// one. The fourth is another: the keyword says the grid adopts the spanned
/// portion of its parent grid in that axis (§9), rather than sizing tracks of
/// its own, so it wears no tracks — only the `<line-name-list>` that names the
/// subgrid's lines locally, kept as the sheet wrote it, one set per line of the
/// subgrid's explicit grid from line one, the excess of it to be truncated to
/// the span when the span is known (§9). The names a *track list* wrote travel
/// beside the list in
/// [`grid_template_column_names`](ComputedStyle::grid_template_column_names);
/// the subgrid's are part of the keyword's own value, because §7.2's grammar
/// makes them so.
#[derive(Clone, PartialEq, Debug)]
pub enum GridTemplate {
    /// `<track-list>` / `<auto-track-list>` — the sheet's tracks, term by term.
    /// The empty list is `none`, the initial value, which leaves a grid to its
    /// implicit tracks.
    Standalone(Vec<GridTrack>),
    /// `subgrid <line-name-list>?` (§Grid §9): the axis adopts its parent
    /// grid's tracks, and the inner list is the local line names, one set per
    /// line from the subgrid's first. An axis that is not subgridded is a
    /// standalone axis, and each axis of a grid answers for itself — §3.4
    /// admits a subgrid in either axis or in both.
    Subgrid(Vec<Vec<String>>),
}

impl Default for GridTemplate {
    /// `none` — no explicit tracks and no adopted ones.
    fn default() -> Self {
        GridTemplate::Standalone(Vec::new())
    }
}

/// One side of a track's sizing: a length, or a share of the leftover space.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GridSizing {
    /// A `<length>`, a `<percentage>`, `auto`, `min-content` or `max-content`.
    Length(Length),
    /// `Nfr` — a share of what is left once the definite tracks are sized.
    /// Only a maximum: §Grid §7.2.1 admits `<flex [0,∞]>` as a track's share and
    /// implies `minmax(auto, <flex>)` outside a `minmax()`, so an `fr` never
    /// answers for a floor.
    Fr(f32),
}

/// One edge of a grid item's placement (§Grid §8.3): the line its grid area
/// starts or ends at.
///
/// Kept as the sheet wrote it. A line number counts the grid's lines — the
/// seams between tracks — positive from the start edge of the explicit grid and
/// negative from its end, and only the grid, at placement time, knows how many
/// lines there are, so neither a negative number nor a span can be settled
/// here. A name names a line the template wrote one for, and which of the lines
/// wearing it — the first, the nth, the last — is the grid's to answer at
/// placement time too. `crate::taffy` turns one of these into the delegate's
/// placement.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum GridLine {
    /// `auto`: the auto-placement algorithm decides (§Grid §8.5).
    #[default]
    Auto,
    /// A line number: positive from the start of the explicit grid, negative
    /// from its end. `0` is no line — §Grid §3.1 numbers lines from one — and
    /// is refused at parse.
    Line(i16),
    /// `span N`: cover `N` tracks from the start line.
    Span(u16),
    /// A `<custom-ident>`: a line's name, and which of the lines wearing it.
    /// `0` is a name with no number beside it — §Grid §8.3 reads a lone name as
    /// the integer one written beside it, the first line wearing it — and a
    /// negative one counts back from the end of the explicit grid, as a plain
    /// number does.
    Named(String, i16),
    /// `span <custom-ident>`, or `span N <custom-ident>`: cover tracks until
    /// the nth line wearing the name — §Grid §8.3's span counted by name
    /// rather than by number, the integer defaulting to one.
    NamedSpan(String, u16),
}

/// `grid-auto-flow` (§Grid §7.7): the axis auto-placed items flow along, and
/// whether a later item may reach back to fill an earlier hole.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum GridAutoFlow {
    /// `row`: fill each row in turn, adding rows as necessary. The initial
    /// value, and what a bare `dense` flows along.
    #[default]
    Row,
    /// `row dense` / `dense`: as `row`, but later items may fill holes left
    /// by larger ones.
    RowDense,
    /// `column`: fill each column in turn, adding columns as necessary.
    Column,
    /// `column dense`: as `column`, but later items may fill holes left by
    /// larger ones.
    ColumnDense,
}

/// One named grid area (§Grid §7.3): the cells of a `grid-template-areas`
/// template that wear one name, counted out into the four grid lines its edges
/// stand on — §3.1's numbering from one, so the lines are the cells the area
/// covers plus one at each end. A name wears `<name>-start` and `<name>-end`
/// on each of them (§7.3.2), line names the delegate resolves placements
/// against like any other.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GridArea {
    /// The area's name — the template string's own code points, which §7.3's
    /// tokenizer admits wider than `<ident>` syntax: `1st` is a name like any
    /// other.
    pub name: String,
    /// The row line the area starts at, and [`GridArea::row_end`] the one it
    /// ends at.
    pub row_start: u16,
    /// The row line the area ends at.
    pub row_end: u16,
    /// The column line the area starts at, and [`GridArea::column_end`] the
    /// one it ends at.
    pub column_start: u16,
    /// The column line the area ends at.
    pub column_end: u16,
}

/// The named areas `grid-template-areas` wrote (§Grid §7.3), with the size of
/// the area template in tracks: a row per string, a column per cell. The
/// template can be larger than the reach of the named areas — a `.` cell
/// wears no name but still makes a row or column — so its size is counted out
/// here rather than derived from the areas, which is what keeps a template of
/// nothing but `.` cells from answering for no grid at all.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GridTemplateAreas {
    /// The named areas, each counted out into its four edges.
    pub areas: Vec<GridArea>,
    /// The number of rows the template wrote — one per string.
    pub row_count: u16,
    /// The number of columns the template wrote — one per cell.
    pub column_count: u16,
}

/// Everything a length can be relative to at resolution time.
#[derive(Clone, Copy, Debug, Default)]
pub struct ResolveCtx {
    /// Containing block width (percent widths, `em` references).
    pub containing_w: f32,
    /// Containing block height; `None` = indefinite, so percent heights act
    /// like `auto`.
    pub containing_h: Option<f32>,
    /// This element's font-size, for `em`/`ex`/`ch`.
    pub font_size: f32,
    /// Root font-size, for `rem`.
    pub root_font_size: f32,
    pub viewport_w: f32,
    pub viewport_h: f32,
}

impl Length {
    pub const ZERO: Length = Length::Px(0.0);

    /// Resolve to px. `None` = `auto` or an indefinite percentage.
    pub fn resolve(&self, ctx: &ResolveCtx) -> Option<f32> {
        match *self {
            Length::Auto | Length::Intrinsic(_) => None,
            Length::Zero => Some(0.0),
            Length::Px(v) => Some(v),
            Length::Percent(p) => {
                if p == 0.0 {
                    Some(0.0)
                } else if ctx.containing_w > 0.0 {
                    Some(p * ctx.containing_w)
                } else {
                    ctx.containing_h.map(|h| p * h)
                }
            }
            Length::Em(v) => Some(v * ctx.font_size),
            Length::Rem(v) => Some(v * ctx.root_font_size),
            Length::Ex(v) => Some(v * ctx.font_size * 0.5),
            Length::Ch(v) => Some(v * ctx.font_size * 0.5),
            Length::Vw(v) => Some(v * ctx.viewport_w / 100.0),
            Length::Vh(v) => Some(v * ctx.viewport_h / 100.0),
            Length::Vmin(v) => Some(v * ctx.viewport_w.min(ctx.viewport_h) / 100.0),
            Length::Vmax(v) => Some(v * ctx.viewport_w.max(ctx.viewport_h) / 100.0),
            Length::Calc { px, em, percent } => {
                let base = if percent == 0.0 {
                    0.0
                } else if ctx.containing_w > 0.0 {
                    percent * ctx.containing_w
                } else {
                    ctx.containing_h.map(|h| percent * h)?
                };
                Some(px + em * ctx.font_size + base)
            }
        }
    }

    /// Resolve with an explicit percentage reference (used for width
    /// percentages, which resolve against the containing block width even when
    /// the element's own width is auto).
    pub fn resolve_against(&self, ctx: &ResolveCtx, reference: f32) -> Option<f32> {
        match *self {
            Length::Auto | Length::Intrinsic(_) => None,
            Length::Percent(p) => Some(p * reference),
            other => other.resolve(ctx),
        }
    }

    #[inline]
    pub fn is_auto(&self) -> bool {
        matches!(self, Length::Auto)
    }

    /// `auto`, or a length of zero: how a `min-*` bound says "no bound". This is
    /// not `is_auto` — the initial value of `min-width`/`min-height` is `0`, so a
    /// style that never mentions them arrives here.
    #[inline]
    pub fn is_no_bound(&self) -> bool {
        match *self {
            Length::Auto | Length::Zero => true,
            Length::Px(v) => v == 0.0,
            _ => false,
        }
    }

    /// Fixed px or `None` — the layout fast path.
    #[inline]
    pub fn px(&self) -> Option<f32> {
        match *self {
            Length::Px(v) => Some(v),
            Length::Zero => Some(0.0),
            _ => None,
        }
    }

    /// The distance measured by `font` — the size of the box the value was written on — for the
    /// properties that store a length unresolved and have no box to measure a share against: a
    /// border's weight, a rule's thickness and its stand-off, and the distance and softening of a
    /// shadow of letters. A percentage is read as a share of
    /// this same font, which is the reference §CSS-TEXT-DECOR-4 §2.4 gives a decoration thickness
    /// and the one this engine has always given an underline's stand-off.
    ///
    /// `rem` and the viewport terms never reach here: the cascade folds them, their references
    /// being the root's font and the window, both settled before a declaration is applied. `auto`,
    /// the intrinsic keywords and `None` answers are no distance at all, and a reader of this has
    /// already refused them.
    #[inline]
    pub fn off_font(&self, font: f32) -> f32 {
        match *self {
            Length::Zero => 0.0,
            Length::Px(v) => v,
            Length::Em(v) => v * font,
            // Half an `em` is what `resolve` makes of both, so half an `em` is what the font weighs.
            Length::Ex(v) | Length::Ch(v) => v * font * 0.5,
            Length::Percent(p) => p * font,
            Length::Calc { px, em, percent } => px + (em + percent) * font,
            _ => 0.0,
        }
    }

    /// The same measurement answered as the length it computes to: `letter-spacing`'s computed value
    /// is "an absolute length" (§CSS-TEXT-3 §7.2), so this is the figure a box below takes on rather
    /// than the term it was written as. The `font` it asks for is never the one of the box that
    /// inherits it — it is the font of the box that wrote the declaration, or has already measured
    /// the length off its own font and holds the pixels this returns.
    #[inline]
    pub fn made_absolute(&self, font: f32) -> Length {
        // A zero arrives as the zero every other path makes — `initial` routes through the same fold
        // as `inherit`, and a property stepped back to its initial value has to land on the same
        // length the style struct starts with.
        let px = self.off_font(font);
        if px == 0.0 {
            Length::Zero
        } else {
            Length::Px(px)
        }
    }
}

/// Per-side lengths (padding, margin) where any side may be `auto`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sides {
    pub top: Length,
    pub right: Length,
    pub bottom: Length,
    pub left: Length,
}

impl Sides {
    pub fn all(v: Length) -> Self {
        Sides {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    pub const AUTO: Sides = Sides {
        top: Length::Auto,
        right: Length::Auto,
        bottom: Length::Auto,
        left: Length::Auto,
    };

    /// CSS `margin: a [b [c [d]]]` shorthand.
    pub fn from_1_4(vals: &[Length]) -> Self {
        match vals.len() {
            1 => Self::all(vals[0]),
            2 => Sides {
                top: vals[0],
                right: vals[1],
                bottom: vals[0],
                left: vals[1],
            },
            3 => Sides {
                top: vals[0],
                right: vals[1],
                bottom: vals[2],
                left: vals[1],
            },
            4 => Sides {
                top: vals[0],
                right: vals[1],
                bottom: vals[2],
                left: vals[3],
            },
            _ => Sides::default(),
        }
    }

    /// Resolve all four sides (indefinite becomes 0 — the CSS fallback for
    /// paddings and non-`auto` margins).
    pub fn resolve(&self, ctx: &ResolveCtx) -> Edges {
        let z = |l: Length| l.resolve(ctx).unwrap_or(0.0);
        Edges {
            top: z(self.top),
            right: z(self.right),
            bottom: z(self.bottom),
            left: z(self.left),
        }
    }

    pub fn has_auto(&self) -> bool {
        self.top.is_auto() || self.right.is_auto() || self.bottom.is_auto() || self.left.is_auto()
    }
}

/// Four `<line-width>`s that have not been measured: `border-width` and its longhands, held as
/// [`Length`]s so that an `em` is weighed by the font of the box the border is drawn round. The
/// cascade applies one declaration at a time, so a `font-size` written beside a width may not have
/// landed when the width is; the fold belongs to whoever has the box's own font, which is
/// [`Widths::at`]. There are two slots' worth of terms rather than three because a `<line-width>`
/// is a length and not a `<length-percentage>` (§CSS-BG-3 §3.3) — a share of nothing is refused by
/// the parser rather than carried here.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Widths {
    pub top: Length,
    pub right: Length,
    pub bottom: Length,
    pub left: Length,
}

impl Widths {
    /// No border on any side, which is what the four widths start at: a box needs a style before it
    /// needs a width, and `medium` is only ever what a style arriving without one asks for.
    pub const ZERO: Widths = Widths {
        top: Length::Zero,
        right: Length::Zero,
        bottom: Length::Zero,
        left: Length::Zero,
    };

    pub fn all(v: Length) -> Self {
        Widths {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    /// CSS `border-width: a [b [c [d]]]`.
    pub fn from_1_4(vals: &[Length]) -> Self {
        match vals.len() {
            1 => Self::all(vals[0]),
            2 => Widths {
                top: vals[0],
                right: vals[1],
                bottom: vals[0],
                left: vals[1],
            },
            3 => Widths {
                top: vals[0],
                right: vals[1],
                bottom: vals[2],
                left: vals[1],
            },
            4 => Widths {
                top: vals[0],
                right: vals[1],
                bottom: vals[2],
                left: vals[3],
            },
            _ => Widths::ZERO,
        }
    }

    /// The four widths as pixels, `font` being the size of the box they are drawn round.
    pub fn at(&self, font: f32) -> Edges {
        Edges {
            top: self.top.off_font(font),
            right: self.right.off_font(font),
            bottom: self.bottom.off_font(font),
            left: self.left.off_font(font),
        }
    }

    /// The same four seen as one array, in the order the layout indexes them.
    pub fn arr(&self, font: f32) -> [f32; 4] {
        let w = self.at(font);
        [w.top, w.right, w.bottom, w.left]
    }
}

/// Four corner radii that have not been measured: `border-radius` and its four longhands, held as
/// [`Length`]s so that an `em` is weighed by the font of the box the corners are drawn on. The
/// cascade applies one declaration at a time, so a `font-size` written beside a radius may not
/// have landed when the radius is; the fold belongs to whoever has the box's own font, which is
/// [`Radii::at`]. Elliptical radii collapse to the horizontal one, the way [`Corners`] has always
/// had them, and a percentage — whose reference is the box's own size, which the declaration has
/// no road to — is refused by the parser rather than carried here.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radii {
    pub tl: Length,
    pub tr: Length,
    pub br: Length,
    pub bl: Length,
}

impl Radii {
    pub const ZERO: Radii = Radii {
        tl: Length::Zero,
        tr: Length::Zero,
        br: Length::Zero,
        bl: Length::Zero,
    };

    /// The four curves as pixels, `font` being the size of the box they are drawn on — the fold
    /// [`Widths::at`] is to the border widths.
    pub fn at(&self, font: f32) -> Corners {
        Corners {
            tl: self.tl.off_font(font),
            tr: self.tr.off_font(font),
            br: self.br.off_font(font),
            bl: self.bl.off_font(font),
        }
    }
}

/// Corner radii in pixels (elliptical radii collapse to the horizontal one): the measured half of
/// [`Radii`], what the display list carries and the painter draws with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Corners {
    pub tl: f32,
    pub tr: f32,
    pub br: f32,
    pub bl: f32,
}

impl Corners {
    pub const ZERO: Corners = Corners {
        tl: 0.0,
        tr: 0.0,
        br: 0.0,
        bl: 0.0,
    };
    pub const fn all(v: f32) -> Self {
        Corners {
            tl: v,
            tr: v,
            br: v,
            bl: v,
        }
    }
    pub fn any(&self) -> bool {
        self.tl > 0.0 || self.tr > 0.0 || self.br > 0.0 || self.bl > 0.0
    }
    /// The same four curves seen from `by` pixels outside the box — the arc an outline
    /// follows when it stands off a rounded corner. Meaningless on a square box, whose
    /// outline keeps its square corners, so callers ask [`Corners::any`] first.
    pub fn outset(&self, by: f32) -> Corners {
        Corners {
            tl: self.tl + by,
            tr: self.tr + by,
            br: self.br + by,
            bl: self.bl + by,
        }
    }
}

/// An outline as it is ready to paint: a ring round the border box, `offset` pixels
/// outside it, in a colour the element's own `color` has already answered for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub width: f32,
    pub style: BorderStyle,
    pub color: Color,
    pub offset: f32,
}

/// `line-height` as §CSS21 §10.8 writes it: the keyword, a bare ratio, or a length.
///
/// Which of the three it is cannot be said by a pixel figure, because the three hand
/// different things to a box that inherits them. A ratio is a ratio all the way down: each
/// box it reaches multiplies its *own* font size (§10.8, "the computed value of a `<number>`
/// is this number"). A length has already computed to an absolute one ("a number, `normal`,
/// or the absolute length"), so a smaller box under a `line-height: 2em` of a 30px paragraph
/// takes the 60px it computed to rather than measuring `2em` off its own smaller font.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum LineHeight {
    /// `normal`: the font's own leading, which this engine reads as 1.2em.
    #[default]
    Normal,
    /// A unitless number, kept whole so a box that inherits it multiplies its own size
    /// instead of taking the pixels the box that wrote it happened to have.
    Number(f32),
    /// A `<length>` or `<percentage>`, whose font-relative terms wait for the font of the
    /// box the declaration was written on.
    Length(Length),
}

impl LineHeight {
    /// The height of one line box of a font this size. A length is measured off the font it
    /// was written against, which is `font` for the box that wrote it and, by way of
    /// [`LineHeight::inherit`], already pixels for any box below.
    pub fn measure(&self, font: f32) -> f32 {
        match *self {
            LineHeight::Normal => font * 1.2,
            LineHeight::Number(n) => n * font,
            LineHeight::Length(l) => l.off_font(font),
        }
    }

    /// What travels down to a box below. The length has computed against the font it was
    /// written under and arrives as pixels; the number is still the number it always was.
    pub fn inherit(&self, from_font: f32) -> LineHeight {
        match *self {
            LineHeight::Length(l) => LineHeight::Length(l.made_absolute(from_font)),
            other => other,
        }
    }
}

/// Text styling. `families` is the `font-family` list, most specific first.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub families: Vec<String>,
    pub size: f32,
    pub weight: u16,
    pub style: FontStyle,
    /// `line-height`, in the shape §10.8 gives it: see [`LineHeight`].
    pub line_height: LineHeight,
    /// `letter-spacing`, kept as the `<length>` it was written as. §CSS-TEXT-3 §7.2 computes it to
    /// "an absolute length", and the font that makes it absolute is the one the box wearing it ends
    /// up with — which the cascade has often not settled yet, a `font-size` written after this
    /// declaration being one declaration it applies at a time. The length therefore waits for
    /// [`FontSpec::tracking`], and a box below is handed the pixels it computed to rather than the
    /// term again.
    pub letter_spacing: Length,
    /// `word-spacing`, kept as the `<length-percentage>` it was written as. §CSS-TEXT-4 §8.1 gives it
    /// `normal | <length-percentage>` and computes it to "an absolute length and/or a percentage",
    /// and the font that makes the length absolute — or takes the share of — is the one the box
    /// wearing it ends up with, which the cascade has often not settled yet. The figure therefore
    /// waits for [`FontSpec::word_gap`], and a box below is handed the distance the box above
    /// measured rather than the term again — except a share, which §8.1's own note keeps intact for
    /// the used font-size of the box that ends up wearing it.
    pub word_spacing: Length,
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            families: vec!["Helvetica Neue".into(), "Helvetica".into(), "Arial".into()],
            size: 16.0,
            weight: 400,
            style: FontStyle::Normal,
            line_height: LineHeight::Normal,
            letter_spacing: Length::Zero,
            word_spacing: Length::Zero,
        }
    }
}

impl FontSpec {
    /// Pixel height of one line box, honouring `line-height: normal`.
    pub fn line_box(&self) -> f32 {
        self.line_height.measure(self.size)
    }

    /// The distance `letter-spacing` asks for between two glyphs of this font — the length above
    /// weighed by the font that shapes them, which is this box's own size where the declaration was
    /// written and already pixels for a box that inherited it.
    pub fn tracking(&self) -> f32 {
        self.letter_spacing.off_font(self.size)
    }

    /// The distance `word-spacing` asks for between two words of this font — the figure above weighed
    /// by the font that sets them, which is this box's own size where the declaration was written:
    /// pixels for a box that inherited a distance, and a share of this very size for one that
    /// inherited §8.1's "intact" percentage. It is extra spacing on top of the inter-word spacing
    /// the font itself gives a space, and a negative value narrows the gap the way a negative
    /// tracking crowds the letters.
    pub fn word_gap(&self) -> f32 {
        self.word_spacing.off_font(self.size)
    }

    /// CSS font weight -> bold-enough-for-synthetic-bold flag.
    pub fn is_bold(&self) -> bool {
        self.weight >= 600
    }
}

/// How the picture of a replaced box fills the box it was given (§CSS-IMAGES-3
/// §4.5). Every value but `Fill` keeps the picture's own ratio and gives up
/// something for it: the box's leftover room, or the picture's leftover pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ObjectFit {
    /// Stretch the picture to the box, ratio be damned — the initial value, and what
    /// a page gets when it says nothing.
    #[default]
    Fill,
    /// The whole picture inside the box: the room the scaled picture does not cover
    /// stays the box's own.
    Contain,
    /// The whole box under the picture: the pixels that fall outside it are cut away.
    Cover,
    /// The picture at the size it came, centred, cut back to whatever the box holds.
    None,
    /// `None`, unless that would make the picture bigger than it is — then `Contain`.
    ScaleDown,
}

/// Which edge of the box one axis of [`ObjectPosition`] measures from. The CSS
/// keywords come in pairs — `left`/`right` across, `top`/`bottom` down — and the pair
/// only says which end; the axis is whichever the keyword was written on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pin {
    /// The middle of the box, which is what `center` says and what an axis the value
    /// never spoke for falls back to.
    #[default]
    Center,
    /// `left` or `top`.
    Start,
    /// `right` or `bottom`.
    End,
}

/// How far in from the edge a picture is set. A length, plus a share of the room the
/// picture leaves over: the percentage here is not a share of the box but of what is
/// left once the picture is drawn, which is nobody's business until the picture has
/// been scaled (§CSS-IMAGES-3 §4.6) — so it stays a share rather than
/// being folded into the length like every other percentage on the style.
///
/// The length is held in two slots for the same reason. An `em` written here is measured by the
/// font of the box the picture is set in, and the cascade is applying one declaration at a time,
/// so a `font-size` written beside it may not have landed yet — the fold belonged to whoever has
/// that font, which is [`AxisOffset::at`]. `rem` and the viewport terms still arrive folded, their
/// references being settled before any declaration is; `ex` and `ch` are folded into the `em` slot
/// because that is the measure [`Length::resolve`] gives them.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct AxisOffset {
    pub px: f32,
    /// Terms measured by the font of the box the picture is set in, as [`Length::Em`] keeps them.
    pub em: f32,
    /// 0..1 of the spare room, as [`Length::Percent`] keeps 0..1 of its reference.
    pub share: f32,
}

impl AxisOffset {
    /// The distance, once the painter says how much room the picture leaves over and how big a
    /// font the box it is set in wears. The spare room goes negative when the picture is the bigger
    /// of the two, and a pinned-to-the-end picture is then pulled further past the start — which is
    /// how a percentage crops instead of letterboxing, without any special case for it.
    pub fn at(&self, spare: f32, font: f32) -> f32 {
        self.px + self.em * font + self.share * spare
    }
}

/// One axis of where the kept part of a replaced box's picture sits in its box.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct PositionAxis {
    pub pin: Pin,
    /// How far in from the pinned edge. `center` is a place, not an edge to measure
    /// from, so the parser never gives it one.
    pub off: Option<AxisOffset>,
}

impl PositionAxis {
    /// Where a picture `drawn` wide begins inside the box that runs from `at` for
    /// `span`. Nothing here knows whether the picture then overruns the box or leaves
    /// it half empty — that is the fit's doing, and this answers both the same way.
    /// `font` is the size the box wears, which is what measures an `em` of the distance.
    pub fn place(&self, at: f32, span: f32, drawn: f32, font: f32) -> f32 {
        let spare = span - drawn;
        match self.pin {
            Pin::Start => at + self.off.map(|o| o.at(spare, font)).unwrap_or(0.0),
            Pin::End => at + spare - self.off.map(|o| o.at(spare, font)).unwrap_or(0.0),
            // The middle, which has no edge to be measured in from: an offset written
            // against `center` belongs to the other axis, and the parser puts it there.
            Pin::Center => at + spare / 2.0,
        }
    }
}

/// `object-position`: where the picture a fit has kept sits in the box it was kept for
/// (§CSS-IMAGES-3 §4.6). The initial value is the middle of the box on
/// both axes, which is what every fit has been doing since it was written.
///
/// `background-position` is the same `<position>` written out again — same keywords, same
/// distances, and the same rule that a percentage is a share of the room the picture leaves
/// over rather than of the box — so it is carried in this type too and answered by the same
/// [`PositionAxis::place`]. Only the initial value differs, and that is [`ObjectPosition::CORNER`].
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct ObjectPosition {
    pub x: PositionAxis,
    pub y: PositionAxis,
}

impl ObjectPosition {
    /// `background-position`'s initial value, `0% 0%`: the positioning area's own top-left
    /// corner (§CSS-BG-3 §2.6). A share of the room left over is nothing, so a pinned-to-the-
    /// start edge with no distance is that corner written the other way — and it is decidedly
    /// not `default()`, which is the middle that `object-position` starts from.
    pub const CORNER: ObjectPosition = ObjectPosition {
        x: PositionAxis {
            pin: Pin::Start,
            off: None,
        },
        y: PositionAxis {
            pin: Pin::Start,
            off: None,
        },
    };
}

/// How far a background reaches, and what it is measured against: the three boxes of a box, each
/// one inside the last (§CSS-BG-3 §2.7, §2.8).
///
/// The same three words answer two questions, which is why one enum serves the two properties.
/// As `background-origin` the box is the area a picture is positioned within and tiled across; as
/// `background-clip` it is the area the background is painted within and cut back to. A background
/// starts out answering the two apart — measured from inside the border, painted as far as the
/// border goes — which is why they have separate initial values rather than one default.
///
/// `background-clip`'s fourth keyword, `text`, is not one of the three: it cuts a background to the
/// shape of the letters over the box rather than to one of the box's own edges, so it names no
/// rectangle, and `background-origin` — whose entire business is which rectangle to measure from —
/// has no use for it. It is a clip's answer alone (§CSS-BG-3 §2.7).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BgBox {
    /// The whole box, border included: the area a background is painted to.
    #[default]
    BorderBox,
    /// Inside the border — the area a background is measured from, and the one a scroll container
    /// clips its own overflow to (§CSS-OVERFLOW-3 §2).
    PaddingBox,
    /// Inside the border and the padding both, where the box's content stands.
    ContentBox,
    /// `background-clip: text`: the background is laid out as though its area were the border box,
    /// then cut to the glyphs of the words the box holds. Nothing of it lands on the frame where the
    /// box has no letter for it to land on — the border, the shadows and the ring round the box
    /// aside, none of which is a background and none of which the page asked to cut.
    Text,
}

impl BgBox {
    /// The box a background is counted against when nothing has said otherwise: the padding box, so
    /// a picture starts its tiling inside the border rather than under it (§CSS-BG-3 §2.8).
    pub const ORIGIN: BgBox = BgBox::PaddingBox;
    /// The box a background is painted to when nothing has said otherwise — all of it, border and
    /// all, which is why a box's background colour shows under a translucent
    /// border (§CSS-BG-3 §2.7).
    pub const CLIP: BgBox = BgBox::BorderBox;

    /// Whether this is the clip that cuts a background to letters rather than to a box edge. The
    /// other three name a rect the walk has in front of it; this one names the words over the box,
    /// which the walk only has once it has been through them.
    pub fn is_text(&self) -> bool {
        *self == BgBox::Text
    }
}

/// `background-size`: how big one copy of a background picture is drawn, and therefore how
/// wide the tiling's stride is (§CSS-BG-3 §2.9). The initial value is the picture's own
/// pixels, which is every copy this engine has ever drawn.
///
/// The distances are [`AxisOffset`] again, but read against another reference than the one a
/// position uses them for: a percentage here is a plain share of the positioning area's own
/// side, not a share of the room the picture leaves over. Both kinds wait for the painter,
/// which is the only thing that has the area — and, for an `auto` axis, the picture's own
/// ratio, which is the one answer here that cannot be given without the picture.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum BgSize {
    /// `auto auto`, and the initial value: a copy is the picture as it came.
    #[default]
    Auto,
    /// `cover` or `contain`: the picture's own ratio, scaled over the positioning area or
    /// kept inside it. Two of [`ObjectFit`]'s five words, asked for the size of a copy rather
    /// than for the part of a box that copy covers — a wallpaper is never cropped to its box,
    /// it is tiled from whatever size it was scaled to.
    Fit(ObjectFit),
    /// A width and a height, either of them `auto` and therefore whatever the picture's own
    /// ratio makes of the other. `auto` on both is [`BgSize::Auto`], which is why the parser
    /// answers with that rather than a pair of nothing.
    Sides {
        w: Option<AxisOffset>,
        h: Option<AxisOffset>,
    },
}

/// One axis of `background-repeat`: what happens to the copies along it once the first of them
/// has been put where `background-position` put it (§CSS-BG-3 §2.6).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RepeatAxis {
    /// Copies at the size they were given, shoulder to shoulder and cut at the area's edge. The
    /// initial value, and the only one of these four a page could ask for while the property was
    /// one bool.
    #[default]
    Repeat,
    /// The one copy the position put here, and no others.
    NoRepeat,
    /// As many copies as the area holds without cutting one, with the room they leave shared out
    /// between them and the outer edges of the first and last pinned to the area's own. There is
    /// no room to share out among one copy, so an area that holds only one has this answer turn
    /// into [`RepeatAxis::NoRepeat`] and the page's position is asked after all.
    Space,
    /// As many copies as the area holds, and then those copies scaled along this axis until they
    /// fill it exactly, gaps and all. The one repeat that can bend a picture's own ratio, and
    /// only along the axis it was written on; an area with room for less than one copy gets that
    /// one copy scaled down to it rather than a copy cut in half.
    Round,
}

/// `background-repeat`: what each axis of a tiling does with the copies it is handed
/// (§CSS-BG-3 §2.4). `repeat repeat` to begin with, which is a picture covering its box.
///
/// `repeat-x` and `repeat-y` are not tilings of their own but pairs — `repeat no-repeat` and
/// `no-repeat repeat` — which is why the style holds two axes and whoever parses the shorthand
/// writes a pair for those two words rather than the tiling carrying a third kind of repeat.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct BgRepeat {
    pub x: RepeatAxis,
    pub y: RepeatAxis,
}

impl BgRepeat {
    /// `repeat repeat`, the initial value: the copies run the area's whole width and stack down
    /// it as far as it goes.
    pub const BOTH: BgRepeat = BgRepeat {
        x: RepeatAxis::Repeat,
        y: RepeatAxis::Repeat,
    };
    /// `repeat no-repeat`: copies across, and one row of them.
    pub const X: BgRepeat = BgRepeat {
        x: RepeatAxis::Repeat,
        y: RepeatAxis::NoRepeat,
    };
    /// `no-repeat repeat`: copies down, and one column of them.
    pub const Y: BgRepeat = BgRepeat {
        x: RepeatAxis::NoRepeat,
        y: RepeatAxis::Repeat,
    };
    /// `no-repeat no-repeat`: the copy the page positioned, and nobody beside it.
    pub const NONE: BgRepeat = BgRepeat {
        x: RepeatAxis::NoRepeat,
        y: RepeatAxis::NoRepeat,
    };
}

/// `background-attachment`: which area a background picture is counted against, and which one it
/// stands still for (§CSS-BG-3 §2.5). The initial value anchors the picture to its own box, which
/// is the only reading a box that cannot scroll and a page that has not moved can give.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BgAttachment {
    /// The picture is fixed with regard to the box it belongs to: the padding box is what the
    /// copies are counted against and the border box what they are carried across. The box moving
    /// — the page scrolling under it — takes the picture with it, and on the canvas that is the
    /// whole page moving.
    #[default]
    Scroll,
    /// The picture is fixed with regard to the viewport. The viewport is then the area the copies
    /// are counted against — what a `cover` gets over, what a percentage is a share of, and where
    /// the first copy stands — while the box stays the rect they are painted over and cut to. A
    /// page that scrolls under such a picture moves the box across the pattern rather than the
    /// pattern along with the box.
    Fixed,
    /// The picture is fixed with regard to the box's own contents and scrolls with them. Only a box
    /// with contents of its own to scroll tells this apart from [`BgAttachment::Scroll`], and this
    /// engine's scroll offset is the document's rather than any box's, so the two are one picture
    /// here — which is why `local` is read for the value it is rather than refused as one this
    /// engine has not got.
    Local,
}

/// What `background-image` can hold in this engine.
#[derive(Clone, Debug, PartialEq)]
pub enum BgImage {
    /// A picture named by address. Two strings rather than one, because `url(bg.png)`
    /// says which file is meant only to whoever knows where the declaration was written
    /// (§CSS-VALUES-3 §3.4.1: a relative URL resolves against the stylesheet that
    /// carries it, or against the document when the declaration is the page's own), and
    /// this crate has no URL parser and no business having one. Whoever fetches joins the
    /// pair; [`BgImage::key`] is how whoever paints finds the fetched picture again.
    Url {
        src: String,
        base: Option<std::sync::Arc<str>>,
    },
    /// `linear-gradient(angle_deg, stop0, stop1, …)`; stops carry 0..1 offsets.
    LinearGradient {
        angle: f32,
        stops: Vec<(f32, Color)>,
    },
}

impl BgImage {
    /// The address and the sheet it was written in, for a `url()` and nothing for a
    /// gradient.
    pub fn url(&self) -> Option<(&str, Option<&str>)> {
        match self {
            BgImage::Url { src, base } => Some((src, base.as_deref())),
            BgImage::LinearGradient { .. } => None,
        }
    }

    /// The key a fetched picture is filed under for this declaration: the sheet's URL and
    /// what the sheet wrote, with a separator between them that no address can hold —
    /// a URL parser refuses control characters, so the two halves cannot be confused for
    /// one another and one sheet's `bg.png` cannot borrow another sheet's picture.
    ///
    /// `None` for a gradient, which needs no picture fetched and so no key.
    pub fn key(&self) -> Option<String> {
        let (src, base) = self.url()?;
        let mut key = String::with_capacity(src.len() + base.map_or(0, str::len) + 1);
        if let Some(base) = base {
            key.push_str(base);
        }
        key.push('\0');
        key.push_str(src);
        Some(key)
    }
}

/// One layer of a background: what a `background` value says about one picture, and where in the
/// box that picture goes (§CSS-BG-3 §2.6).
///
/// A background is a stack, and the value lists it topmost first — `background: a.png, b.png` is
/// `a` over `b` — so one layer on its own says nothing about the ones under it. This engine keeps
/// the bottom layer spread out among [`ComputedStyle`]'s seven `background_*` fields, because that
/// is what every longhand writes to and what a page with one layer means, and the layers above it
/// in [`ComputedStyle::background_over`], which only a shorthand's commas can fill: a longhand has
/// one value and no way of saying which layer of the stack it belongs to.
///
/// The colour is deliberately not among these seven. CSS's grammar gives it to the last layer and
/// only the last one (`<final-bg-layer>`), and it fills the area under every picture in the stack
/// rather than riding with any of them, so it stays the longhand it has always been.
#[derive(Clone, Debug, PartialEq)]
pub struct BgLayer {
    /// This layer's own picture. A layer without one is not a hole punched in the layers under it:
    /// it paints nothing and lets them through, which is what makes `background: none, url(a.png)`
    /// a wallpaper rather than no wallpaper.
    pub image: Option<BgImage>,
    /// Where in this layer's positioning area its first copy stands, and where its tiling is
    /// therefore anchored (§CSS-BG-3 §2.6).
    pub position: ObjectPosition,
    /// How big this layer's copies are drawn, and therefore how far apart they stand
    /// (§CSS-BG-3 §2.9).
    pub size: BgSize,
    /// What each of this layer's axes does with the copies it is handed (§CSS-BG-3 §2.4).
    pub repeat: BgRepeat,
    /// Which area this layer stands still for. `fixed` is asked of the layer and not of the
    /// background as a whole, which is why it travels with the layer (§CSS-BG-3 §2.5).
    pub attachment: BgAttachment,
    /// The area this layer's copies are counted from (§CSS-BG-3 §2.8).
    pub origin: BgBox,
    /// The area this layer is painted over and cut back to (§CSS-BG-3 §2.7).
    pub clip: BgBox,
}

impl BgLayer {
    /// A layer no token has been read for: every part at the initial value CSS gives it, which is
    /// also the whole of what `background: none` says about one layer. The two boxes are the pair a
    /// background starts apart — counted from inside the border, painted as far as it goes — so
    /// unlike the rest they are not one default shared between them.
    pub fn initial() -> BgLayer {
        BgLayer {
            image: None,
            position: ObjectPosition::CORNER,
            size: BgSize::Auto,
            repeat: BgRepeat::BOTH,
            attachment: BgAttachment::Scroll,
            origin: BgBox::ORIGIN,
            clip: BgBox::CLIP,
        }
    }
}

/// One `box-shadow` entry: where a copy of the box is cast and how far its edge is softened, as
/// the lengths the page wrote rather than the pixels they come to (§CSS-BG-3 §6.1).
///
/// The four distances are kept in the shape they were written in because the cascade applies one
/// declaration as it comes to it, and the element's own font is exactly what a declaration written
/// beside this one may still change: folding here would make `box-shadow: 2em` answer for a
/// `font-size` written after it while the same `2em` written before it answered for the size the
/// box started on. Whoever builds the display list weighs them with [`Length::off_font`] against
/// the casting box's own settled size — the font its border and background are drawn at — so the
/// order of two declarations says nothing about where the shadow sits. A negative offset or a
/// negative spread is a real distance and travels whole; a softening that only turns negative once
/// the font is settled — a `calc()` the grammar could not see the sign of — softens nothing, which
/// is the rasteriser's reading already.
///
/// Unlike a shadow of letters this property is not inherited, so there is no computed-value fold
/// for a box below to take on: the terms a CSS-wide keyword hands on are the terms the box that
/// wrote them wrote, and the box wearing them measures them off its own font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoxShadow {
    pub inset: bool,
    pub x: Length,
    pub y: Length,
    pub blur: Length,
    pub spread: Length,
    pub color: Color,
}

/// One `box-shadow` entry with its four lengths measured by the font of the box that casts it —
/// the shape [`crate::paint::PaintItem::Shadow`] carries to the rasteriser, which has no font of
/// its own to weigh a term with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowPx {
    pub inset: bool,
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
}

impl BoxShadow {
    /// The four distances answered as the font of the box that casts the shadow measured them,
    /// each folding the way [`Length::off_font`] folds a single length — against the settled size
    /// of the box the shadow is cast from, and not the half-written one the declaration landed
    /// beside.
    #[inline]
    pub fn off_font(&self, font: f32) -> ShadowPx {
        ShadowPx {
            inset: self.inset,
            x: self.x.off_font(font),
            y: self.y.off_font(font),
            blur: self.blur.off_font(font),
            spread: self.spread.off_font(font),
            color: self.color,
        }
    }
}

/// One `text-shadow` entry: the same letters again, where the shadow sits (§CSS-TEXT-DECOR-3 §4).
///
/// A shadow of letters has no `spread` to grow an edge and no `inset` to turn one inward — it is a
/// copy rather than the shadow of a box — so what is left beside where it sits is how far its own
/// edge is softened. The colour is the one the page wrote, `currentColor` having been settled by the
/// cascade like any other, and it is *not* the colour of the words: a shadow is drawn where the words
/// are not, and is drawn whether they were inked at all or not.
///
/// The three distances are the lengths the page wrote rather than the pixels they come to, because
/// the section's computed value is "three absolute lengths" and the property is inherited. A
/// `.1em` cast by a 40px paragraph therefore travels down to the `<em>` inside it as the 4px the
/// paragraph measured — see [`TextShadow::made_absolute`] — and whoever draws the copy weighs what it
/// holds with [`Length::off_font`]: the box's own settled size for a shadow written on that box, and
/// already pixels for one that came down from a box above.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextShadow {
    pub x: Length,
    pub y: Length,
    /// How far this copy's own edge is softened. Never negative as the page wrote it — the grammar
    /// refuses one — which leaves a `calc()` that only turns negative once the font settles, and the
    /// painter takes no softness from that.
    pub blur: Length,
    pub color: Color,
}

impl TextShadow {
    /// The three distances answered as the font that wrote them measured them, which is the shape a
    /// box below takes on. Each one folds the way [`Length::made_absolute`] folds a single length,
    /// against the font of the box that wrote the shadow rather than the font of the box inheriting
    /// it — the `font` asked for here is never the inheritor's.
    #[inline]
    pub fn made_absolute(&self, font: f32) -> TextShadow {
        TextShadow {
            x: self.x.made_absolute(font),
            y: self.y.made_absolute(font),
            blur: self.blur.made_absolute(font),
            color: self.color,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Clear {
    #[default]
    None,
    Left,
    Right,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TextTransform {
    #[default]
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum VerticalAlign {
    #[default]
    Baseline,
    Top,
    Middle,
    Bottom,
    TextTop,
    TextBottom,
    Sub,
    Super,
    /// `<length>` and `<percentage>`: "Raise (positive value) or lower (negative value) the box by
    /// this distance (a percentage of the 'line-height' value)", the property's table adding
    /// "Percentages: refer to the 'line-height' of the element itself".
    ///
    /// The distance travels as the `Length` the page wrote instead of being folded to pixels like the
    /// `f32` fields usually are, because a percentage in one is measured off the box's own
    /// `line-height`: the cascade applies one declaration as it comes to it, so folding there would
    /// answer for whichever of `line-height` and `vertical-align` the page happened to write first —
    /// and a `calc` sum has a pixel term to keep alongside the share. The layout folds it, both
    /// properties having settled by then — `frits_layout`'s `len_line`, read by `box_rise` where every
    /// value of this property is folded into the rise a box is given.
    Length(Length),
}

/// Which of §CSS21 §17.5.2's two column algorithms lays a table out.
///
/// `auto` is §17.5.2.2's automatic algorithm: every cell of every row has its say about the
/// column it stands in, and the table is as wide as the columns that came out.
///
/// `fixed` is §17.5.2.1's: the columns are settled from the column layer and the first row
/// alone, every later row is told to fit what it was given, and the section's own precondition
/// is that the table's `width` is not `auto` — there has to be a width for the columns to be
/// divided out of. §17.5.2 lets a user agent run the fixed algorithm on a table of `width: auto`
/// anyway once it has worked one out for itself; this engine does not, and measures such a table
/// by the automatic algorithm like any other.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TableLayout {
    #[default]
    Auto,
    Fixed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Text,
    Move,
    NotAllowed,
}

/// `text-decoration-line` stored as bits so the struct stays `Copy`-ish light.
pub const DECO_UNDERLINE: u8 = 1;
pub const DECO_OVERLINE: u8 = 2;
pub const DECO_THROUGH: u8 = 4;

/// `text-decoration-style`: the shape a rule is drawn in (§CSS-TEXT-DECOR-4 §2.2).
///
/// `Double` is one decoration rather than two, which is why it is a style and not a fourth line
/// bit: the pair and the room between them are the rule's own geometry, drawn from one item.
/// `Wavy` is the one shape the spec leaves to the implementation — it says only that it waves —
/// and this engine draws a sine one thickness above and below the rule's own position, one period
/// to every four thicknesses.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum DecoStyle {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
    Wavy,
}

/// `text-decoration-skip-ink`: whether a rule gives way to the ink of the letters it runs under,
/// or runs on through them (§CSS-TEXT-DECOR-4 §2.10.5).
///
/// `Auto` is the initial value and what a browser draws: an underline stops short of the descender
/// it would otherwise be drawn through, and starts again on the other side of it. `None` writes the
/// rule the whole width of the text it belongs to whatever the letters do. `All` asks for the
/// giving-way even in a font whose ink is drawn across its own rule — a distinction that lives in
/// certain CJK fonts, and one this engine has nothing to distinguish, since its `Auto` already
/// breaks wherever a letter's ink reaches the rule.
///
/// An underline and an overline are what get skipped. A strikeout is drawn through the body of the
/// word, which is what a strikeout is for, and no value of this property asks it to step aside.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SkipInk {
    #[default]
    Auto,
    None,
    All,
}

/// Everything layout and paint need to know about one element.
///
/// Produced by `frits-css`' cascade (UA sheet -> author sheets -> `style=""`),
/// stored in `Document::computed`, read by `frits-layout` and `frits-paint`.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    // ---- box generation ----
    pub display: Display,
    pub position: Position,
    /// `top/right/bottom/left` offsets for positioned boxes.
    pub inset: Sides,
    pub z_index: Option<i32>,
    pub order: i32,
    pub float: Float,
    pub clear: Clear,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub visibility: Visibility,
    pub opacity: f32,
    pub box_sizing: BoxSizing,

    // ---- sizing ----
    pub width: Length,
    pub height: Length,
    /// §10.4/§10.7: `auto` — "no bound of my own". The block path reads that the
    /// same as a zero floor (a minimum of either clamps nothing), but a delegated
    /// flex or grid sizing reads the two differently: `auto` is the absence of a
    /// constraint, which is what lets a flex item's automatic minimum size be its
    /// content.
    pub min_width: Length,
    pub min_height: Length,
    pub max_width: Length,
    pub max_height: Length,
    pub aspect_ratio: Option<f32>,
    pub margin: Sides,
    pub padding: Sides,

    // ---- borders ----
    /// Index order: top, right, bottom, left. Kept as `<line-width>`s still to be measured, since
    /// an `em` of one is weighed by this box's own font.
    pub border_widths: Widths,
    /// Index order: top, right, bottom, left.
    pub border_styles: [BorderStyle; 4],
    pub border_colors: [Color; 4],
    /// `border-radius`'s four corners, held as the lengths the page wrote them in and weighed by
    /// this box's own font when the painter reads them — see [`Radii`].
    pub radii: Radii,
    /// The gap a table leaves between its cells, and between its cells and its own
    /// border (§CSS21 §17.6.1) — the separated border model, which is the only one this
    /// engine lays out. One property written as one or two lengths (`border-spacing: h v`),
    /// held as two axes the way `overflow` is held as two, and as the lengths the page wrote
    /// them in: an `em` is weighed by the table's own settled font when the layout reads the
    /// pair, the way [`border_widths`] is, and a negative one — a real distance the page
    /// wrote, as [`outline_offset`] keeps its negatives — is read as no gap there rather than
    /// stored as one.
    ///
    /// Zero, which is the CSS initial value: the two pixels an HTML table comes with are
    /// the user-agent sheet's doing, so a `display: table` written on a `<div>` is gapless
    /// and a `<table>` is not.
    pub border_spacing_x: Length,
    pub border_spacing_y: Length,
    /// Which border model the table's borders follow (§CSS21 §17.6). The spacing above only means
    /// something to `separate`: §17.6.2 is blunt that a collapsing table's `border-spacing` "is
    /// ignored (treated as '0')", that the table "has no padding of its own", and that the border
    /// of each cell is shared with its neighbours rather than standing beside it.
    ///
    /// Inherited: the spec's own table of properties says so (§17.6.2), and the layout reads the
    /// model off whichever table it is laying out, so the inheritance is what reaches a table with no
    /// rule written on it — a `<table>` standing inside a cell of a collapsing one collapses its own
    /// borders too, the model having come down to it the way `color` does, and a page saying
    /// `separate` on that inner table being the only thing that parts its cells again.
    pub border_collapse: BorderCollapse,
    /// Which of the two column algorithms lays this table out (§CSS21 §17.5.2). Not inherited:
    /// the columns are the table's own business, so a `table-layout` written on the `<div>`
    /// around it says nothing about the table inside it.
    pub table_layout: TableLayout,

    // ---- outline ----
    // A border that takes no room: it goes round the border box and layout never hears
    // of it, which is why it is one width, one style and one colour rather than four
    // (§CSS-UI-4 §3.1).
    pub outline_width: Length,
    pub outline_style: BorderStyle,
    /// `None` is `currentColor` — the initial value, which only whoever knows the
    /// element's own colour can settle, so [`ComputedStyle::outline`] does it.
    pub outline_color: Option<Color>,
    /// How far the ring stands off the border box, in each direction (§CSS-UI-4 §3.5). The
    /// grammar is a `<length>` and nothing else — no keyword, no share of anything — so the
    /// term is kept as it was written and weighed by the box's own font when
    /// [`ComputedStyle::outline`] answers, the way [`outline_width`] is: a stand-off written
    /// before the box's size had settled stands off as much as one written after it, and a
    /// negative stand-off is a real distance — the ring may be drawn back inside the box it
    /// rings.
    ///
    /// Not inherited, so there is no computed-value fold for a box below to take: the
    /// stand-off of a ring belongs to the ring, and the cascade that applied the declaration
    /// had only a font half settled to go by.
    pub outline_offset: Length,

    // ---- paint ----
    pub color: Color,
    pub background_color: Color,
    pub background_image: Option<BgImage>,
    /// `background-repeat`: what each axis does with the copies — `repeat repeat`, so a picture
    /// fills its box, until a page says otherwise (§CSS-BG-3 §2.4).
    pub background_repeat: BgRepeat,
    /// Where in the box the first copy of that picture is put, and where the tiling is
    /// therefore anchored (§CSS-BG-3 §2.6). The same `<position>` as `object_position`, and
    /// answered by the same arithmetic; what differs is the starting place — `0% 0%`, the
    /// positioning area's corner, not its middle — and that the picture is a wallpaper rather
    /// than the box's own content, so the box is under no obligation to keep it.
    pub background_position: ObjectPosition,
    /// How big each of those copies is drawn, which is also how far apart they stand
    /// (§CSS-BG-3 §2.9). `auto auto` to begin with: the picture's own pixels.
    pub background_size: BgSize,
    /// Which areas those two ask about — the box's own, or the viewport's — and so which of them a
    /// picture stands still for while the page moves (§CSS-BG-3 §2.5).
    pub background_attachment: BgAttachment,
    /// Which box the two above are asked against: the area the copies are counted from, and so the
    /// one a percentage of `background_position` is a share of (§CSS-BG-3 §2.8).
    pub background_origin: BgBox,
    /// How far the background is painted before it is cut back — the same three boxes, asked for
    /// the paint rather than for the measuring (§CSS-BG-3 §2.7). `text` is the fourth keyword CSS
    /// has here, and the one this painter cannot do: cutting a background to the shape of the
    /// letters over it wants a mask of those letters.
    pub background_clip: BgBox,
    /// The layers a `background` value stacked over the one every `background_*` longhand reaches:
    /// `background: a.png, b.png` is a stack of two, of which this holds `a` — topmost first, the
    /// way the value lists them — while the seven fields above hold `b` and the colour both
    /// (§CSS-BG-3 §2.1).
    ///
    /// Only the shorthand can fill it. A longhand has one value and no way of naming the layer it
    /// belongs to, so the longhands stay what they have always been, writers of the bottom layer;
    /// and a `background` that names one layer clears this again. It is empty for nearly every box
    /// on nearly every page, which is why the bottom layer is spread through the fields above
    /// rather than kept in here along with the rest.
    pub background_over: Vec<BgLayer>,
    pub box_shadow: Vec<BoxShadow>,
    /// Column-major 2D affine matrix `[a, b, c, d, tx, ty]`.
    pub transform: Option<[f32; 6]>,
    /// `transform-origin`: the point the matrix above is measured from. The same
    /// `<position>` `background-position` is written in and settled by — the spec's own
    /// computed-value note for the property is "see background-position"
    /// (§CSS-TRANSFORM-1 §5) — with one difference of meaning: a percentage here is a
    /// share of the box's own border box rather than of the room a picture leaves over,
    /// which is a question for whoever has the box, and the painter answers it with the
    /// box's own width and height. The initial value is the middle of the box on both
    /// axes, which is `ObjectPosition::default()` and what every box that never writes
    /// the property is measured from.
    pub transform_origin: ObjectPosition,
    pub cursor: Cursor,
    // ---- replaced content ----
    /// How the picture of a replaced box fills the box layout gave it. Layout has
    /// already settled the box's own size — `object-fit` is the picture's business,
    /// and the picture lives in the paint tree, so nothing here moves.
    pub object_fit: ObjectFit,
    /// Where in the box that picture then sits, once its fit has kept what it keeps.
    /// The same arrangement: the middle of the box on both axes is the initial value,
    /// and no amount of it moves a single box of the page.
    pub object_position: ObjectPosition,

    // ---- text ----
    pub font: FontSpec,
    pub text_align: TextAlign,
    pub white_space: WhiteSpace,
    /// `text-wrap`: `nowrap` keeps this box's text on a single line.
    pub text_wrap: TextWrap,
    /// `-webkit-line-clamp`: the maximum number of lines a legacy
    /// `-webkit-box` container may generate. `None` is the initial value.
    pub line_clamp: Option<usize>,
    /// `overflow-wrap`: whether a word no line will hold breaks mid-word (§CSS-TEXT-3 §5.4).
    pub overflow_wrap: OverflowWrap,
    /// `word-break`: whether lines may break between any two characters within a word
    /// (§CSS-TEXT-3 §5.1).
    pub word_break: WordBreak,
    /// `hyphens`: whether words may be broken at hyphenation opportunities, and by what
    /// (§CSS-TEXT-4 §6.3.1). Inherited, and worn by the line breaker, which owns the word's
    /// places to break as it owns the word's gaps.
    pub hyphens: Hyphens,
    /// `text-indent`: the blank space left before the first line a block container flows (§CSS21 §16.1).
    ///
    /// A [`Length`] kept in the shape it was written in, and weighed by [`Length::off_font`] where the
    /// lines are broken — by the font of the block that wears it, which is the figure §16.1 means. A
    /// `2em` written above its own `font-size: 30px` therefore indents by the 60px the block settles
    /// on, and not by the 32px the cascade would have folded it to one declaration early. What comes
    /// down a tree is the distance the block above measured, not the term: §16.1 makes the computed
    /// value an absolute length, so [`ComputedStyle::inherit_from`] folds it with
    /// [`Length::made_absolute`], and `copy_property` in `frits-css` folds it for the CSS-wide keywords.
    ///
    /// No percentage reaches this field: §16.1 measures one against the width of the containing block,
    /// which is a figure the block that wears the indent does not carry — its own content width is one
    /// box smaller — and [`Length::off_font`] would weigh it off the font, which is a different
    /// question. The parse declines one for that reason rather than keeping it.
    pub text_indent: Length,
    pub text_decoration: u8,
    /// `text-decoration-style`: the shape those rules are drawn in (§CSS-TEXT-DECOR-4 §2.2).
    pub text_decoration_style: DecoStyle,
    /// `text-decoration-color`. `None` is `currentColor` — the initial value, which only whoever
    /// knows the element's own colour can settle, exactly as [`ComputedStyle::outline_color`] is.
    pub text_decoration_color: Option<Color>,
    /// `text-decoration-thickness` kept a length, or `None` for `auto` and `from-font`: the weight
    /// the font carries for that rule, which is the one `frits_layout::Glyphs` measured alongside
    /// the letters (§CSS-TEXT-DECOR-4 §2.4). Both this and the stand-off below are measured by the
    /// font of the box the rule is drawn under, which the cascade has not settled when the
    /// declaration lands — so they travel as a [`Length`] and are weighed by [`Length::off_font`].
    pub text_decoration_thickness: Option<Length>,
    /// `text-underline-offset`: how much further from the letters the underline sits
    /// than the font's own metric put it, positive being downwards, since that is the direction a
    /// rule travels away from the word it belongs to (§CSS-TEXT-DECOR-4 §2.8). `None` is `auto`,
    /// which asks for the position the shaping measured and nothing beyond it.
    ///
    /// An underline is all this moves. An overline and a strikeout keep the position their metrics
    /// give them, which is what browsers do with this property and what the spec leaves it to.
    pub text_underline_offset: Option<Length>,
    /// `text-decoration-skip-ink`: whether a rule steps around the ink of the letters it runs
    /// under, or is drawn straight through them (§CSS-TEXT-DECOR-4 §2.10.5). The initial value is
    /// [`SkipInk::Auto`] — the rule steps around them.
    ///
    /// This is the rule's own doing rather than an inherited property, and like the colour, the
    /// weight and the shape it travels with the rule. An underline and an overline are what it
    /// reaches; a strikeout goes through the middle of the word whatever it says.
    pub text_decoration_skip_ink: SkipInk,
    /// `text-shadow`, first-written first: the copies laid under a run of words, in the order the
    /// page listed them meaning the first of them lies on top of the rest (§CSS-TEXT-DECOR-3 §4).
    /// Empty is `none`, the initial value, and the property is inherited — a paragraph's shadow
    /// belongs to the words inside it as much as their colour does. Each entry carries the lengths it
    /// was written as, so the copies of a subtree all hold the distance the box that wrote them
    /// measured — see [`TextShadow`].
    pub text_shadow: Vec<TextShadow>,
    pub text_transform: TextTransform,
    pub vertical_align: VerticalAlign,
    /// `list-style-type: none` turns this off.
    pub list_marker: bool,

    // ---- flex/grid (forwarded to taffy) ----
    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Length,
    pub justify_content: Align,
    pub align_items: Align,
    pub align_self: Align,
    /// `align-content` (§Grid §10.5, §Flexbox §8.4) — where the grid's tracks,
    /// or the flex container's lines, stand on the axis they are packed across.
    /// The initial value is `normal`, which the parser's keyword table gives the
    /// same `stretch` it gives the word everywhere else, and which both of those
    /// containers resolve it to anyway.
    pub align_content: Align,
    /// `justify-items` (§Grid §10.3) — the inline-axis alignment a grid item
    /// takes when it writes no [`justify_self`](Self::justify_self) of its own.
    /// The initial value is `legacy`, a word this engine's [`Align`] carries no
    /// name for and which behaves as `normal`; [`Align::Auto`] stands in for it
    /// here, being the word that says nothing of its own.
    pub justify_items: Align,
    /// `justify-self` (§Grid §10.3) — one grid item's own inline-axis alignment
    /// inside its grid area. `auto` defers to
    /// [`justify_items`](Self::justify_items), the way [`align_self`](Self::align_self)
    /// defers to [`align_items`](Self::align_items).
    pub justify_self: Align,
    /// (row gap, column gap). `None` is `normal` — the initial value, which on
    /// an ordinary grid is the zero gap it was before it had a name, and on a
    /// subgrid the parent grid's own gutters (§Grid §9), which only the grid
    /// can answer for: the word travels unanswered until the parent is in
    /// scope, and a gutters the subgrid writes itself are its own whatever the
    /// parent's are.
    pub gap: (Option<f32>, Option<f32>),
    /// `grid-template-columns` (§Grid §7.2): the sheet's track list, or the
    /// `subgrid` keyword with its line names. The empty list is `none`, the
    /// initial value. Read by the flow walk for a grid container — which is
    /// also where a subgrid is answered for, the tracks it adopting needing the
    /// parent's template and the item's placement in it — and by the delegate
    /// for a standalone list alone.
    pub grid_template_columns: GridTemplate,
    /// `grid-template-rows`, and the same reading as [`grid_template_columns`](Self::grid_template_columns).
    pub grid_template_rows: GridTemplate,
    /// The line names `grid-template-columns` wrote (§Grid §7.2), one set per
    /// grid line: the set before a track names the line its track starts at,
    /// the trailing set the line after the last. Empty when the template names
    /// no line, exactly as an unnamed template leaves it; a named template
    /// carries one set per line, so the list is one longer than the tracks.
    /// The names are the sheet's own, kept for the delegate to resolve
    /// placements against.
    pub grid_template_column_names: Vec<Vec<String>>,
    /// `grid-template-rows`' line names, and the same reading as
    /// [`grid_template_column_names`](Self::grid_template_column_names).
    pub grid_template_row_names: Vec<Vec<String>>,
    /// The named areas `grid-template-areas` wrote (§Grid §7.3): the cells of
    /// the template that wear a name, counted out at parse time into the four
    /// edges of each area, for the delegate to resolve placements against — a
    /// lone name reads the edge of the area wearing it, and §7.3.2's
    /// `<name>-start`/`<name>-end` lines read with it. `None` is `none`, the
    /// initial value: a template with no named areas. A template of nothing
    /// but `.` cells is not that — its areas are none, but it still counts
    /// the grid's rows and columns out, and the count travels with it. Read
    /// by the delegate for a grid container alone.
    pub grid_template_areas: Option<GridTemplateAreas>,
    /// `grid-row-start`, as the sheet wrote it (§Grid §8.3). The four placement
    /// longhands are what the `grid-row`, `grid-column` and `grid-area`
    /// shorthands set; the delegate reads them for a grid item and the flex
    /// algorithm never does.
    pub grid_row_start: GridLine,
    /// `grid-row-end`, and the same reading as [`grid_row_start`](Self::grid_row_start).
    pub grid_row_end: GridLine,
    /// `grid-column-start`, and the same reading as [`grid_row_start`](Self::grid_row_start).
    pub grid_column_start: GridLine,
    /// `grid-column-end`, and the same reading as [`grid_row_start`](Self::grid_row_start).
    pub grid_column_end: GridLine,
    /// `grid-auto-rows` (§Grid §7.5): the sizes of implicit rows, kept as the
    /// track terms the sheet wrote. The empty list is the initial value, `auto`;
    /// a non-empty list cycles through the implicit rows in order. Read by the
    /// delegate for a grid container alone.
    pub grid_auto_rows: Vec<GridTrack>,
    /// `grid-auto-columns`, and the same reading as
    /// [`grid_auto_rows`](Self::grid_auto_rows), for implicit columns.
    pub grid_auto_columns: Vec<GridTrack>,
    /// `grid-auto-flow` (§Grid §7.7), the container's side of auto-placement:
    /// the axis auto-placed items flow along. Read by the delegate for a grid
    /// container alone.
    pub grid_auto_flow: GridAutoFlow,
}

impl Default for ComputedStyle {
    /// The CSS initial values (the cascade layers UA + author sheets on top).
    fn default() -> Self {
        Self {
            display: Display::Inline,
            position: Position::Static,
            inset: Sides::AUTO,
            z_index: None,
            order: 0,
            float: Float::None,
            clear: Clear::None,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            visibility: Visibility::Visible,
            opacity: 1.0,
            box_sizing: BoxSizing::ContentBox,
            width: Length::Auto,
            height: Length::Auto,
            // §10.4/§10.7: the initial value of `min-width`/`min-height` is
            // `auto`, not zero. The block path clamps with either and gets the
            // same answer, but `auto` is the one a delegated flex or grid
            // algorithm reads as "no bound of my own" — which is what keeps a
            // flex item's automatic minimum size its content.
            min_width: Length::Auto,
            min_height: Length::Auto,
            max_width: Length::Auto,
            max_height: Length::Auto,
            aspect_ratio: None,
            // `auto` margins are something an author asks for; the initial value
            // is `0`. Leaving them `auto` here centres every block that has a
            // width, which is not how CSS starts out.
            margin: Sides::all(Length::ZERO),
            padding: Sides::all(Length::Zero),
            border_widths: Widths::ZERO,
            border_styles: [BorderStyle::None; 4],
            border_colors: [Color::BLACK; 4],
            radii: Radii::ZERO,
            // The initial `border-spacing` is no gap at all: a table of CSS's own making —
            // a `display: table` written onto a `<div>` — has its cells touching. The two
            // pixels an HTML table comes with are the user-agent sheet's doing.
            border_spacing_x: Length::Zero,
            border_spacing_y: Length::Zero,
            // Every table starts in §17.6.1's separated model; the collapsing one is what a page
            // asks for by name, and nothing in the user-agent sheet asks for it.
            border_collapse: BorderCollapse::Separate,
            // Every table is measured by §17.5.2.2's automatic algorithm until a page says
            // otherwise; `table-layout` has no rule in the user-agent sheet to say it with.
            table_layout: TableLayout::Auto,
            // `outline-width` starts at `medium` and still paints nothing: without a
            // style there is no ring, whatever width it is written with.
            outline_width: Length::Px(3.0),
            outline_style: BorderStyle::None,
            outline_color: None,
            // No stand-off to begin with: the ring stands on the border box until a page
            // asks it to stand clear (§CSS-UI-4 §3.5).
            outline_offset: Length::Zero,
            color: Color::BLACK,
            background_color: Color::TRANSPARENT,
            background_image: None,
            background_repeat: BgRepeat::BOTH,
            background_position: ObjectPosition::CORNER,
            // The picture's own pixels, which is the only size that needs nothing asked of
            // the box or the picture.
            background_size: BgSize::Auto,
            // The picture and its box move together, which is the arrangement nobody has to write
            // down and the one a box that cannot scroll has to make do with.
            background_attachment: BgAttachment::Scroll,
            // Measured from inside the border, painted as far as the border goes — the one pair of
            // answers a background starts out with apart.
            background_origin: BgBox::ORIGIN,
            background_clip: BgBox::CLIP,
            // One layer to a background until a shorthand's commas ask for more, and the bottom
            // one is what the seven fields above already hold.
            background_over: Vec::new(),
            box_shadow: Vec::new(),
            transform: None,
            // The middle of the box on both axes, which is the origin a transform is
            // measured from until a page says otherwise — and what every box that never
            // writes the property is measured from, as it always has been.
            transform_origin: ObjectPosition::default(),
            cursor: Cursor::Default,
            // The picture takes the box as it comes, which is the only fit that needs
            // no room of its own to talk about.
            object_fit: ObjectFit::Fill,
            // Middle of the box on both axes, which is where a picture with nowhere
            // else to be goes.
            object_position: ObjectPosition::default(),
            font: FontSpec::default(),
            text_align: TextAlign::Start,
            white_space: WhiteSpace::Normal,
            text_wrap: TextWrap::Wrap,
            line_clamp: None,
            overflow_wrap: OverflowWrap::Normal,
            word_break: WordBreak::Normal,
            // §6.3.1's initial value: the soft hyphen is honoured, the dictionary is not.
            hyphens: Hyphens::Manual,
            text_indent: Length::Zero,
            text_decoration: 0,
            text_decoration_style: DecoStyle::Solid,
            text_decoration_color: None,
            text_decoration_thickness: None,
            text_underline_offset: None,
            text_decoration_skip_ink: SkipInk::Auto,
            text_shadow: Vec::new(),
            text_transform: TextTransform::None,
            vertical_align: VerticalAlign::Baseline,
            list_marker: true,
            flex_direction: FlexDirection::Row,
            flex_wrap: false,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            justify_content: Align::Start,
            align_items: Align::Stretch,
            align_self: Align::Auto,
            // §Grid §10.5 / §Flexbox §8.4: `normal` behaves as `stretch` on a
            // flex or grid container, which is the word the parser gives it.
            align_content: Align::Stretch,
            // §Grid §10.3: `legacy` behaves as `normal`, and `Auto` is the word
            // that carries no alignment of its own — the delegate's `normal`,
            // which is also what leaves a replaced item to size itself as
            // `start` rather than stretch across the area it was given.
            justify_items: Align::Auto,
            // §Grid §10.3: `auto` defers to the container's `justify-items`.
            justify_self: Align::Auto,
            // §Grid §9: `normal` is the initial value, and on a subgrid it is
            // the parent grid's gutters — a figure no declaration has a road
            // to, so it travels as `None` until the grid can answer for it.
            gap: (None, None),
            // §Grid §7.2: the initial value of both templates is `none` — no
            // explicit tracks at all, which is what leaves a grid to its
            // implicit ones.
            grid_template_columns: GridTemplate::Standalone(Vec::new()),
            grid_template_rows: GridTemplate::Standalone(Vec::new()),
            // §Grid §7.2: no names until a template writes them, and a template
            // that names no line carries none.
            grid_template_column_names: Vec::new(),
            grid_template_row_names: Vec::new(),
            // §Grid §7.3: the initial value is `none` — no named areas at all.
            grid_template_areas: None,
            grid_row_start: GridLine::Auto,
            grid_row_end: GridLine::Auto,
            grid_column_start: GridLine::Auto,
            grid_column_end: GridLine::Auto,
            // §Grid §7.5: an empty auto-track list is the initial `auto`, the
            // same fallback the delegate uses when no list was written.
            grid_auto_rows: Vec::new(),
            grid_auto_columns: Vec::new(),
            grid_auto_flow: GridAutoFlow::Row,
        }
    }
}

impl ComputedStyle {
    /// True when nothing of this box's own paints: no background colour, image or
    /// shadow, no border edge that actually draws — `border-style: none | hidden`
    /// computes the used width to zero (§CSS-BG-3 §3.3) — and no outline round it.
    /// `visibility: hidden` costs the box its own paint too, whatever it declares.
    ///
    /// A box like this has no background for something to hide behind, which is what
    /// decides whose negative `z-index` layer it passes through — see
    /// [`crate::layout::LayoutBox::negative_layer`].
    pub fn paints_nothing(&self) -> bool {
        if self.visibility != Visibility::Visible {
            return true;
        }
        let w = self.border_widths.at(self.font.size);
        let framed = [
            (w.top, self.border_styles[0]),
            (w.right, self.border_styles[1]),
            (w.bottom, self.border_styles[2]),
            (w.left, self.border_styles[3]),
        ]
        .into_iter()
        .any(|(width, edge)| {
            width > 0.0 && !matches!(edge, BorderStyle::None | BorderStyle::Hidden)
        });
        self.background_color.a == 0
            && self.background_image.is_none()
            // A layer written over the bottom one paints whatever the bottom one leaves, so an
            // otherwise bare box with a stack on it is not a box that paints nothing.
            && self.background_over.is_empty()
            && self.box_shadow.is_empty()
            && !framed
            // An outline paints even where a border of the same width would not: it
            // takes no room, so there is no used width for a style to zero out.
            && self.outline().is_none()
    }

    /// The bottom layer of the box's background, gathered from the seven fields every longhand
    /// writes to. A box with one layer has only this one; a box with a stack has this one under
    /// [`ComputedStyle::background_over`], and whoever paints the whole of it starts here — a
    /// background's pictures go down bottom-up, the order the stack is seen through
    /// (§CSS-BG-3 §2.1).
    pub fn background_layer(&self) -> BgLayer {
        BgLayer {
            image: self.background_image.clone(),
            position: self.background_position,
            size: self.background_size,
            repeat: self.background_repeat,
            attachment: self.background_attachment,
            origin: self.background_origin,
            clip: self.background_clip,
        }
    }

    /// The style of a box the cascade never styled: an anonymous box, generated to
    /// hold content a block container cannot hold as it stands (§CSS21 §9.4.2).
    ///
    /// Nobody ever pointed a selector at such a box, so under the cascade it owns
    /// nothing but what CSS hands down by inheritance: `parent` is the element
    /// whose content it holds, and only that element's inherited properties come
    /// across. Everything that has to be *specified* to apply at all — margin,
    /// padding, border, the size, `position` and its insets, `float`, `z-index`,
    /// `opacity`, `overflow`, the background — stays at the initial value a page
    /// starts from. Borrowing those instead, which is what a generated box gets for
    /// wanting the parent's font, costs real layout: an anonymous block would
    /// indent itself by its parent's margin a second time, size itself out of the
    /// parent's border box rather than its content, clip with the parent's
    /// `overflow`, and — `position: relative` and all — claim the parent's
    /// absolutely positioned descendants as its own.
    ///
    /// Built from [`ComputedStyle::default()`] and then handed the inherited list,
    /// so a property added to this struct starts out *not* borrowed here, which is
    /// the safe side to be wrong on.
    pub fn generated_from(parent: &ComputedStyle) -> Self {
        let mut s = Self {
            // An anonymous box that neighbours block-level siblings is a block box,
            // whatever the container it was generated for displays as.
            display: Display::Block,
            ..ComputedStyle::default()
        };
        s.inherit_from(parent);
        s
    }

    /// Copy the inherited properties of `parent` into `self`, run before this
    /// element's own declarations are applied by the cascade.
    pub fn inherit_from(&mut self, parent: &ComputedStyle) {
        self.color = parent.color;
        self.cursor = parent.cursor;
        self.visibility = parent.visibility;
        // §17.6.2 inherits the border model, and it is the only table property the section does:
        // the model decides how every border of everything inside the table is drawn, so a value
        // left on the table alone would have to be hunted back out of the tree by whoever lays a
        // cell's border down.
        self.border_collapse = parent.border_collapse;
        self.text_align = parent.text_align;
        self.white_space = parent.white_space;
        self.overflow_wrap = parent.overflow_wrap;
        self.word_break = parent.word_break;
        self.hyphens = parent.hyphens;
        // An indent of `2em` on a 40px block is 80px of blank space by the time it is a computed value
        // (§CSS21 §16.1), and a 10px block below inherits that computed value: the 80px, and not a fresh
        // `2em` of its own 10px, which would indent it by 20px — a quarter of what was asked. A
        // percentage is the section's other computed value — "the percentage as specified" — and so
        // travels as the share it was written as: the width it is a share of is the containing block's,
        // which only the box that wears it has a road to, and no fold here has any business touching it.
        self.text_indent = match parent.text_indent {
            share @ Length::Percent(_) => share,
            l => l.made_absolute(parent.font.size),
        };
        self.text_transform = parent.text_transform;
        self.vertical_align = parent.vertical_align;
        self.list_marker = parent.list_marker;
        // text-decoration does not inherit per spec but *propagates* visually
        // through inline descendants; inheriting matches what users see.
        self.text_decoration = parent.text_decoration;
        // The look of the rule travels with the rule for the same reason. None of these five is an
        // inherited property either, but the line a block asks for runs on over its descendants'
        // words, and the colour, weight, shape, stand-off and ink-skipping it runs on in are the
        // block's — which is why `<p style="text-decoration: underline red">` underlines a coloured
        // `<span>` in red rather than in the span's own.
        self.text_decoration_style = parent.text_decoration_style;
        self.text_decoration_color = parent.text_decoration_color;
        self.text_decoration_thickness = parent.text_decoration_thickness;
        self.text_underline_offset = parent.text_underline_offset;
        self.text_decoration_skip_ink = parent.text_decoration_skip_ink;
        // A shadow of words belongs to the words as much as their colour does: `<p style="text-shadow:
        // …">` shadows the words of the `<em>` inside it, which is why this is an inherited property
        // and the copies travel down the tree rather than being read of the box that painted them.
        // What travels is each entry's computed value, and the section's is "three absolute
        // lengths": a `.1em` cast by a 40px paragraph is 4px by the time the 10px `<em>` below takes
        // it on, and not a `.1em` of the smaller letters — the same fold `text_indent` above and
        // `letter-spacing` below take, answered three times over because one property carries three
        // lengths inside each entry of its list rather than one field beside the rest.
        self.text_shadow = parent
            .text_shadow
            .iter()
            .map(|s| s.made_absolute(parent.font.size))
            .collect();
        self.font.families = parent.font.families.clone();
        self.font.size = parent.font.size;
        self.font.weight = parent.font.weight;
        self.font.style = parent.font.style;
        // A line-height inherits in the shape §10.8 gives each value: the ratio travels as the ratio
        // it is, so a 10px span under a 40px paragraph of `line-height: 2` gets 20px lines and not the
        // 80px its parent measured, while a length has already computed to the absolute length the
        // parent measured and comes down as that many pixels.
        self.font.line_height = parent.font.line_height.inherit(parent.font.size);
        // A tracking of `.5em` on a 40px paragraph is 20px by the time it is a computed value, and a
        // 10px span below inherits that computed value — the 20px, not a fresh `.5em` of its own 10px.
        self.font.letter_spacing = parent.font.letter_spacing.made_absolute(parent.font.size);
        // A word gap of `.5em` on a 40px paragraph is 20px by the time it is a computed value, and
        // the 10px span below inherits that computed value — the same fold `letter-spacing` takes.
        // A share is §8.1's exception and travels as the share it was written as: the used
        // font-size it is a share of belongs to the box that wears it, the reason `text-indent`'s
        // share above travels untouched.
        self.font.word_spacing = match parent.font.word_spacing {
            share @ Length::Percent(_) => share,
            l => l.made_absolute(parent.font.size),
        };
    }

    #[inline]
    pub fn underlined(&self) -> bool {
        self.text_decoration & DECO_UNDERLINE != 0
    }

    /// Any visible border on any edge.
    pub fn has_border(&self) -> bool {
        self.border_styles.iter().any(|s| s.paints())
    }

    /// The outline as it will paint, or `None` when there is no ring to draw.
    ///
    /// A style decides that, not a width: `outline-style: none` — the initial value —
    /// means no outline whatever `outline-width` says, and a width of zero leaves a ring
    /// with nothing to draw with (§CSS-UI-4 §3.3). The colour is the one place the
    /// initial value cannot be written down ahead of time, so `currentColor` is settled
    /// here, from the element's own `color`. The stand-off is weighed here too, against
    /// the same settled font the width is — a ring written before its box's size had
    /// settled stands off as much as one written after it.
    pub fn outline(&self) -> Option<Outline> {
        let width = self.outline_width.off_font(self.font.size);
        if !self.outline_style.paints() || width <= 0.0 {
            return None;
        }
        Some(Outline {
            width,
            style: self.outline_style,
            color: self.outline_color.unwrap_or(self.color),
            offset: self.outline_offset.off_font(self.font.size),
        })
    }

    /// `display`, overflow, float, position etc. that force a new block
    /// formatting context.
    pub fn establishes_bfc(&self) -> bool {
        matches!(
            self.display,
            Display::FlowRoot
                | Display::Flex
                | Display::Grid
                | Display::Table
                // §9.4.1 names a table cell alongside these. It is the box a float has to
                // be kept inside: a cell whose column is a measured width would otherwise
                // have its words pushed aside by a float in the cell beside it, and its
                // row would never learn the height the float asked for.
                | Display::TableCell
                | Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
        ) || self.float != Float::None
            || self.position.is_out_of_flow()
            || self.overflow_x != Overflow::Visible
            || self.overflow_y != Overflow::Visible
    }

    /// Element paints its own background (drives background propagation from
    /// `html`/`body`).
    pub fn paints_background(&self) -> bool {
        !self.background_color.is_transparent() || self.background_image.is_some()
    }

    /// Clip content to the padding box?
    ///
    /// `auto` counts: §11.1.1 gives it the same overflow behaviour as `scroll`, the
    /// two differing only in whether a scrollbar is drawn.
    pub fn clips(&self) -> bool {
        [self.overflow_x, self.overflow_y]
            .iter()
            .any(|o| !matches!(o, Overflow::Visible))
    }

    /// Border widths as an array indexed top/right/bottom/left, measured by this box's own font.
    #[inline]
    pub fn border_width_arr(&self) -> [f32; 4] {
        self.border_widths.arr(self.font.size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> ResolveCtx {
        ResolveCtx {
            containing_w: 1000.0,
            containing_h: Some(500.0),
            font_size: 16.0,
            root_font_size: 16.0,
            viewport_w: 1280.0,
            viewport_h: 800.0,
        }
    }

    #[test]
    fn a_url_background_carries_the_sheet_it_was_written_in() {
        let in_sheet = BgImage::Url {
            src: "../img/bg.png".into(),
            base: Some("https://example.com/css/site.css".into()),
        };
        assert_eq!(
            in_sheet.key().as_deref(),
            Some("https://example.com/css/site.css\0../img/bg.png"),
            "the address and where it was written, in one key"
        );
        // A declaration with no sheet — the UA sheet, or `style="…"` — is not the same
        // request as a sheet's `bg.png`, and the key says so even where the names match.
        let no_sheet = BgImage::Url {
            src: "bg.png".into(),
            base: None,
        };
        assert_eq!(no_sheet.key().as_deref(), Some("\0bg.png"));
        assert_ne!(no_sheet.key(), in_sheet.key());
        assert_eq!(no_sheet.url(), Some(("bg.png", None)));
        let gradient = BgImage::LinearGradient {
            angle: 0.0,
            stops: vec![],
        };
        assert_eq!(gradient.key(), None, "a gradient has nothing to fetch");
        assert_eq!(gradient.url(), None);
    }

    #[test]
    fn length_resolution() {
        let c = ctx();
        assert_eq!(Length::Px(12.0).resolve(&c), Some(12.0));
        assert_eq!(Length::Percent(0.5).resolve(&c), Some(500.0));
        assert_eq!(Length::Em(1.5).resolve(&c), Some(24.0));
        assert_eq!(Length::Rem(2.0).resolve(&c), Some(32.0));
        assert_eq!(Length::Vw(10.0).resolve(&c), Some(128.0));
        assert_eq!(Length::Auto.resolve(&c), None);
        assert_eq!(
            Length::Calc {
                px: 10.0,
                em: 0.0,
                percent: 0.25
            }
            .resolve(&c),
            Some(260.0)
        );
        // the `em` term of a sum waits for the font a lone `em` would have taken
        assert_eq!(
            Length::Calc {
                px: 10.0,
                em: 1.5,
                percent: 0.0
            }
            .resolve(&c),
            Some(34.0),
            "ten plus one and a half of this box's 16px font"
        );
        assert_eq!(
            Length::Calc {
                px: 4.0,
                em: 2.0,
                percent: 0.25
            }
            .resolve(&c),
            Some(286.0),
            "each of the three terms off its own figure"
        );
        // percentage against an indefinite block is `auto`
        let mut ind = ctx();
        ind.containing_h = None;
        ind.containing_w = 0.0;
        assert_eq!(Length::Percent(0.5).resolve(&ind), None);
        // width percentages still resolve when the element width is auto
        assert_eq!(
            Length::Percent(0.1).resolve_against(&ind, 800.0),
            Some(80.0)
        );
    }

    #[test]
    fn inheritance_copies_text_props_only() {
        let parent = ComputedStyle {
            color: Color::rgb(1, 2, 3),
            font: FontSpec {
                size: 13.0,
                ..FontSpec::default()
            },
            text_align: TextAlign::Center,
            margin: Sides::all(Length::Px(8.0)),
            ..ComputedStyle::default()
        };
        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        assert_eq!(child.color, Color::rgb(1, 2, 3));
        assert_eq!(child.font.size, 13.0);
        assert_eq!(child.text_align, TextAlign::Center);
        assert_eq!(
            child.margin,
            Sides::all(Length::ZERO),
            "margin does not inherit"
        );
        assert!(!child.paints_background());
    }
    #[test]
    fn a_generated_box_borrows_only_what_css_inherits() {
        // The box tree builds this style for an anonymous box: the box exists to
        // hold an element's content, not to be that element again.
        let mut parent = ComputedStyle::default();
        parent.font.size = 20.0;
        parent.white_space = WhiteSpace::Pre;
        parent.visibility = Visibility::Hidden;
        parent.margin = Sides::all(Length::Px(30.0));
        parent.padding = Sides::all(Length::Px(20.0));
        parent.position = Position::Relative;
        parent.overflow_x = Overflow::Hidden;
        parent.opacity = 0.5;
        parent.background_color = Color::rgb(9, 9, 9);
        let gen = ComputedStyle::generated_from(&parent);
        // What a run of bare text needs in order to look like that text: the font,
        // and the `white-space` that decides how its spaces collapse.
        assert_eq!(gen.font.size, 20.0);
        assert_eq!(gen.white_space, WhiteSpace::Pre);
        assert_eq!(gen.visibility, Visibility::Hidden);
        // And what only the element was ever given. `position` is the expensive
        // one: a generated box that reads it starts claiming the element's
        // absolutely positioned descendants as its own containing block.
        assert_eq!(gen.display, Display::Block);
        assert_eq!(gen.position, Position::Static);
        assert_eq!(gen.margin, Sides::all(Length::ZERO));
        assert_eq!(gen.padding, Sides::all(Length::Zero));
        assert_eq!(gen.overflow_x, Overflow::Visible);
        assert_eq!(gen.opacity, 1.0);
        assert!(!gen.paints_background());
        assert!(gen.paints_nothing());
    }

    #[test]
    fn zero_valued_initials_are_not_auto() {
        let s = ComputedStyle::default();
        // `Length`'s own default is `auto`, which suits `width` and the insets but
        // not the properties whose initial value is zero — an `auto` margin there
        // centres every block that has a width.
        assert_eq!(s.margin, Sides::all(Length::ZERO));
        assert_eq!(s.padding, Sides::all(Length::Zero));
        // §10.4/§10.7 are the exception: `min-width`/`min-height` start at `auto`,
        // which the block path reads like a zero floor and a delegated flex or
        // grid sizing reads as no bound at all.
        assert!(s.min_width.is_auto() && s.min_height.is_auto());
        assert!(s.width.is_auto() && s.max_width.is_auto());
        assert!(s.inset.left.is_auto() && s.inset.top.is_auto());
    }

    #[test]
    fn bfc_and_clip_predicates() {
        let mut s = ComputedStyle::default();
        assert!(!s.establishes_bfc());
        s.float = Float::Left;
        assert!(s.establishes_bfc());
        s.overflow_x = Overflow::Hidden;
        assert!(s.clips());
        // `auto` is a scroll container as much as `scroll` is; only `visible` lets
        // overflow past the box.
        s.overflow_x = Overflow::Auto;
        assert!(s.clips());
        s.overflow_x = Overflow::Visible;
        assert!(!s.clips());
        assert!(!s.has_border());
        s.border_styles[0] = BorderStyle::Solid;
        assert!(s.has_border());
        assert_eq!(s.border_width_arr()[0], 0.0);
    }

    #[test]
    fn an_outline_waits_for_a_style_and_counts_as_painting() {
        let mut s = ComputedStyle::default();
        // The initial `outline-width` is `medium` and the initial `outline-style` is
        // `none`: a width the painter has no ring to use.
        assert_eq!(s.outline_width, Length::Px(3.0));
        assert_eq!(s.outline(), None);
        assert!(
            s.paints_nothing(),
            "a page that declares no ring is a page with no ring"
        );

        s.outline_style = BorderStyle::Dotted;
        let ring = s.outline().expect("a style makes a ring");
        assert_eq!(ring.width, 3.0);
        assert_eq!(ring.offset, 0.0);
        assert_eq!(
            ring.color, s.color,
            "`currentColor` is the initial `outline-color`"
        );
        // A ring is the box's own paint: it has something for a child to sit behind.
        assert!(!s.paints_nothing());

        s.outline_color = Some(Color::rgb(1, 2, 3));
        assert_eq!(
            s.outline().expect("still a ring").color,
            Color::rgb(1, 2, 3)
        );
        s.outline_width = Length::Zero;
        assert_eq!(
            s.outline(),
            None,
            "a ring with no width has nothing to draw with"
        );
        assert!(s.paints_nothing(), "and so is a box that paints nothing");
    }

    /// The ring's weight is a `<line-width>` that has not been measured, and the figure it is
    /// measured by is this box's own font. `outline()` therefore reads the length rather than a
    /// figure the cascade left behind, so the same written ring grows with the box it rings.
    #[test]
    fn a_ring_weighs_its_em_by_the_box_it_rings() {
        let mut s = ComputedStyle {
            outline_style: BorderStyle::Solid,
            outline_width: Length::Calc {
                px: 2.0,
                em: 0.5,
                percent: 0.0,
            },
            font: FontSpec {
                size: 20.0,
                ..FontSpec::default()
            },
            ..ComputedStyle::default()
        };
        assert_eq!(
            s.outline().expect("a ring").width,
            12.0,
            "half of this box's twenty, and two pixels"
        );
        s.font.size = 40.0;
        assert_eq!(
            s.outline().expect("still a ring").width,
            22.0,
            "the same length written down, the bigger of two fonts"
        );
        s.outline_width = Length::Zero;
        assert_eq!(s.outline(), None, "and no width at all is no ring");
    }

    /// §CSS21 §10.8 gives `line-height` three shapes and they do not agree about what a box
    /// below inherits. A number is the computed value the spec keeps as a number, so each box
    /// it reaches multiplies its own size; a length has computed to an absolute one, so the
    /// pixels the writing box measured travel downwards instead of being re-measured.
    #[test]
    fn a_line_height_inherits_in_the_shape_it_was_written_in() {
        let length = LineHeight::Length(Length::Em(2.0));
        assert_eq!(
            length.measure(30.0),
            60.0,
            "the box that wrote it: `em` off its own font"
        );
        assert_eq!(
            length.inherit(30.0),
            LineHeight::Length(Length::Px(60.0)),
            "what travels down is the 60px the length computed to"
        );
        assert_eq!(
            length.inherit(30.0).measure(10.0),
            60.0,
            "a 10px box under it keeps those 60px rather than taking 2em of its own"
        );

        let ratio = LineHeight::Number(2.0);
        assert_eq!(
            ratio.inherit(40.0),
            ratio,
            "the ratio is its own computed value, so it travels whole"
        );
        assert_eq!(ratio.measure(40.0), 80.0);
        assert_eq!(
            ratio.measure(10.0),
            20.0,
            "and the smaller box multiplies its own size, which is the whole point of the shape"
        );

        // A share is a length here (§10.8: percentages refer to the current font size), so it
        // follows the length's rule and not the ratio's.
        let share = LineHeight::Length(Length::Percent(1.5));
        assert_eq!(share.measure(40.0), 60.0, "150% of the box that wrote it");
        assert_eq!(
            share.inherit(40.0).measure(10.0),
            60.0,
            "still 60px one box down"
        );

        assert_eq!(LineHeight::Normal.inherit(40.0), LineHeight::Normal);
        assert_eq!(
            LineHeight::Normal.measure(10.0),
            12.0,
            "`normal` is the font's own leading"
        );

        let spec = FontSpec {
            size: 30.0,
            line_height: LineHeight::Number(2.0),
            ..FontSpec::default()
        };
        assert_eq!(
            spec.line_box(),
            60.0,
            "a line box is measured by the font it belongs to"
        );
    }

    /// §CSS-TEXT-3 §7.2 computes `letter-spacing` to "an absolute length": the term is weighed once,
    /// by the box that wrote it, and what a box below inherits is the distance that weighing came
    /// to. It is the rule `line-height`'s length arm follows and not its ratio arm — a smaller box
    /// does not get to weigh the `em` again off its own smaller font.
    #[test]
    fn a_letter_spacing_inherits_the_distance_and_not_the_term() {
        assert_eq!(
            Length::Em(0.5).off_font(40.0),
            20.0,
            "the box that wrote it weighs the term off its own font"
        );
        assert_eq!(
            Length::Em(0.5).made_absolute(40.0),
            Length::Px(20.0),
            "and the value that travels down is that many pixels"
        );

        let mut parent = ComputedStyle::default();
        parent.font.size = 40.0;
        parent.font.letter_spacing = Length::Em(0.5);
        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        // Inheritance carries the size down with everything else; this box then settles on its own,
        // which is the order the cascade works in and the reason the term could not travel.
        child.font.size = 10.0;
        assert_eq!(
            child.font.tracking(),
            20.0,
            "the 20px the paragraph measured, and not 5px of this box's own 10px"
        );

        // The reader has one question to ask and asks it of the font, so a distance that arrived by
        // inheritance and one that was written down are the same field in the same shape.
        let mut written = ComputedStyle::default();
        written.font.size = 10.0;
        written.font.letter_spacing = Length::Px(20.0);
        assert_eq!(written.font.tracking(), child.font.tracking());

        assert_eq!(
            Length::Zero.made_absolute(40.0),
            Length::Zero,
            "a zero stays the zero the style struct starts on, which is what stepping a property back \
             to its initial value has to land on"
        );
    }

    /// §CSS-TEXT-4 §8.1 computes `word-spacing` to "an absolute length and/or a percentage": the
    /// length half inherits the distance the box that wrote it measured — the rule `letter-spacing`
    /// follows — and the share half travels as the share it was written as, for the used font-size
    /// of the box that wears it to take, the way `text-indent`'s does.
    #[test]
    fn a_word_spacing_inherits_the_distance_and_not_the_term() {
        let mut parent = ComputedStyle::default();
        parent.font.size = 40.0;
        parent.font.word_spacing = Length::Em(0.5);
        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        // Inheritance carries the size down with everything else; this box then settles on its own,
        // which is the order the cascade works in and the reason the term could not travel.
        child.font.size = 10.0;
        assert_eq!(
            child.font.word_gap(),
            20.0,
            "the 20px the paragraph measured, and not 5px of this box's own 10px"
        );

        // §8.1's note keeps a share intact on the way down, "resolved against the used font-size of
        // the current element" — so the box below weighs it off its own smaller font, not the one
        // the paragraph was written in.
        let mut share_parent = ComputedStyle::default();
        share_parent.font.size = 40.0;
        share_parent.font.word_spacing = Length::Percent(0.5);
        let mut share_child = ComputedStyle::default();
        share_child.inherit_from(&share_parent);
        share_child.font.size = 10.0;
        assert_eq!(
            share_child.font.word_spacing,
            Length::Percent(0.5),
            "the share travels as the share it was written as"
        );
        assert_eq!(
            share_child.font.word_gap(),
            5.0,
            "and half of the 10px it now wears is 5px, not 20px of the paragraph's"
        );
    }

    /// §CSS21 §16.1 computes `text-indent` to "the percentage as specified or the absolute length", and
    /// the length half of that comes down a tree as the distance the block that wrote it measured — the
    /// rule `letter-spacing` follows, and for the same reason: a block below has a font of its own for
    /// an `em` to be weighed off, and it is not the one the declaration was talking about.
    #[test]
    fn a_text_indent_inherits_the_distance_and_not_the_term() {
        let mut parent = ComputedStyle::default();
        parent.font.size = 40.0;
        parent.text_indent = Length::Em(2.0);
        assert_eq!(
            parent.text_indent.off_font(parent.font.size),
            80.0,
            "the block that wrote the term is the one that weighs it"
        );

        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        // Inheritance carries the size down with everything else, and this block then settles on its
        // own — the order the cascade works in, and the reason the term could not travel.
        child.font.size = 10.0;
        assert_eq!(
            child.text_indent,
            Length::Px(80.0),
            "what comes down is the 80px, and not an `em` for the smaller block to weigh again"
        );
        assert_eq!(
            child.text_indent.off_font(child.font.size),
            80.0,
            "and the line breaker weighing the length it holds leaves it where it landed"
        );

        // A block that wrote the pixels down itself and one that inherited the distance a term came to
        // are the same field in the same shape, so the reader asks one question of both.
        let mut written = ComputedStyle::default();
        written.font.size = 10.0;
        written.text_indent = Length::Px(80.0);
        assert_eq!(
            written.text_indent.off_font(written.font.size),
            child.text_indent.off_font(child.font.size)
        );
    }

    /// §16.1 computes `text-indent` to "the percentage as specified or the absolute length", and the
    /// percentage half of that comes down a tree as the share it was written as: the width it is a
    /// share of belongs to the box that wears it — its containing block's — and neither the fold nor
    /// the font has any business with it. A block below resolves the same share against the width of
    /// the box it is placed in, which is a question for the line breaker, not for the door.
    #[test]
    fn a_text_indent_percentage_inherits_as_the_share_it_was_written_as() {
        let mut parent = ComputedStyle::default();
        parent.font.size = 40.0;
        parent.text_indent = Length::Percent(0.5);

        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        child.font.size = 10.0;
        assert_eq!(
            child.text_indent,
            Length::Percent(0.5),
            "the share travels whole, and not as the 20px a font would have weighed it to"
        );

        // The two halves of the section's computed value, side by side: a length comes down as the
        // distance the block that wrote it measured, and a share as the share.
        let mut parent = ComputedStyle::default();
        parent.font.size = 40.0;
        parent.text_indent = Length::Em(2.0);
        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        assert_eq!(
            child.text_indent,
            Length::Px(80.0),
            "the length half still computes to the distance"
        );
    }

    /// The same fold taken three distances at once. `text-shadow` is inherited — the shadow of a
    /// paragraph belongs to the words of the `<em>` inside it — and §CSS-TEXT-DECOR-3 §4 gives each
    /// entry's computed value as "three absolute lengths", so what comes down is the distance the box
    /// above cast its shadow at rather than the term it wrote that distance in.
    #[test]
    fn a_text_shadow_inherits_the_distance_and_not_the_term() {
        let mut parent = ComputedStyle::default();
        parent.font.size = 40.0;
        parent.text_shadow = vec![TextShadow {
            x: Length::Em(0.1),
            y: Length::Em(0.2),
            blur: Length::Em(0.05),
            color: Color::rgb(1, 2, 3),
        }];
        assert_eq!(
            parent.text_shadow[0].x.off_font(parent.font.size),
            4.0,
            "the box that wrote the term is the one that weighs it"
        );

        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        child.font.size = 10.0;
        assert_eq!(
            child.text_shadow[0].x.off_font(child.font.size),
            4.0,
            "the 4px the paragraph measured, and not a tenth of the smaller letters"
        );
        assert_eq!(
            (
                child.text_shadow[0].x,
                child.text_shadow[0].y,
                child.text_shadow[0].blur
            ),
            (Length::Px(4.0), Length::Px(8.0), Length::Px(2.0)),
            "all three arrive as the distances, and none of them as an `em`"
        );
        assert_eq!(
            child.text_shadow[0].color,
            Color::rgb(1, 2, 3),
            "the colour was never a length to begin with and travels as it was written"
        );

        // A shadow written in pixels and one that arrived as the distance a term came to are the same
        // entry, so the painter asks one question of both.
        let mut written = ComputedStyle::default();
        written.font.size = 10.0;
        written.text_shadow = vec![TextShadow {
            x: Length::Px(4.0),
            y: Length::Px(8.0),
            blur: Length::Px(2.0),
            color: Color::rgb(1, 2, 3),
        }];
        assert_eq!(written.text_shadow, child.text_shadow);

        // A zero keeps the shape every other path makes it on, and an offset may lean back over the
        // letters it copies — only a softening has no room to.
        parent.text_shadow = vec![TextShadow {
            x: Length::Zero,
            y: Length::Em(-0.2),
            blur: Length::Zero,
            color: Color::rgb(0, 0, 0),
        }];
        let mut child = ComputedStyle::default();
        child.inherit_from(&parent);
        assert_eq!(
            (child.text_shadow[0].x, child.text_shadow[0].blur),
            (Length::Zero, Length::Zero),
            "a zero distance arrives as the zero every other path makes"
        );
        assert_eq!(
            child.text_shadow[0].y,
            Length::Px(-8.0),
            "an offset may lean back the other way, and does so as far as the box above measured"
        );
    }
}
