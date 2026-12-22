//! §Flexbox and §Grid — the translation between this crate's computed style and
//! the `taffy` algorithms that place flex and grid items.
//!
//! The layout walk that hands a container's subtree to taffy lives in
//! [`crate::flow`]; what lives here is the part that needs nothing but the style
//! itself: turning one `frits_core` computed style into the `taffy::Style` the
//! delegate reads, for the container and for each of its items. Keeping it apart
//! keeps the delegate's vocabulary out of the flow walk, and the flow walk's
//! containing-block arithmetic out of here.
//!
//! Two kinds of value need care in the translation:
//!
//! * **Shares** (`Percent`) are handed over as written. A percentage the delegate
//!   resolves against the axis it belongs to — which is what the flow walk does
//!   too, through [`ResolveCtx`], but only for the axis it is handed.
//! * **Everything else unresolved** (`em`, `rem`, `vw`, `calc`, …) is resolved
//!   here, where the font and the viewport are in scope, and handed over as the
//!   length it settles to.

use frits_core::geometry::Edges;
use frits_core::style::{
    Align, BoxSizing, ComputedStyle, Display, FlexDirection, GridAutoFlow, GridLine,
    GridRepeatFill, GridSizing, GridTemplate, GridTemplateAreas, GridTrack, Intrinsic, Length,
    Overflow, ResolveCtx, Sides,
};
use taffy::style_helpers::{line as tline, span as tspan};
use taffy::{
    AlignContent, AlignItems, BoxSizing as TBoxSizing, Dimension, Display as TDisplay,
    FlexDirection as TFlexDirection, FlexWrap, GridAutoFlow as TGridAutoFlow, GridPlacement,
    GridTemplateComponent, GridTemplateRepetition, LengthPercentage, LengthPercentageAuto,
    Line as TLine, MaxTrackSizingFunction, MinTrackSizingFunction, Overflow as TOverflow,
    Position as TPosition, Rect as TRect, RepetitionCount, Size as TSize, Style as TStyle,
    TrackSizingFunction,
};

/// The style a flex or grid container hands the delegate.
///
/// The decorations arrive already resolved — the flow walk has settled `padding`
/// and `border` against the box's own containing block before it gets here — so
/// they are handed over as the lengths they are.
pub(crate) fn container_style(
    st: &ComputedStyle,
    ctx: &ResolveCtx,
    padding: Edges,
    border: Edges,
) -> TStyle {
    TStyle {
        display: if st.display == Display::Grid {
            TDisplay::Grid
        } else {
            TDisplay::Flex
        },
        flex_direction: match st.flex_direction {
            FlexDirection::Row => TFlexDirection::Row,
            FlexDirection::RowReverse => TFlexDirection::RowReverse,
            FlexDirection::Column => TFlexDirection::Column,
            FlexDirection::ColumnReverse => TFlexDirection::ColumnReverse,
        },
        flex_wrap: if st.flex_wrap {
            FlexWrap::Wrap
        } else {
            FlexWrap::NoWrap
        },
        // §Flexbox §8.2: the justification keywords the sheet wrote. The values
        // with no meaning here — `baseline`, and the engine's default `stretch`,
        // which the CSS initial value `flex-start` overrides — answer that.
        justify_content: match st.justify_content {
            Align::Start => AlignContent::FLEX_START,
            Align::Center => AlignContent::CENTER,
            Align::End => AlignContent::FLEX_END,
            Align::SpaceBetween => AlignContent::SPACE_BETWEEN,
            Align::SpaceAround => AlignContent::SPACE_AROUND,
            Align::SpaceEvenly => AlignContent::SPACE_EVENLY,
            _ => AlignContent::FLEX_START,
        },
        align_items: match st.align_items {
            Align::Stretch => AlignItems::STRETCH,
            Align::Start => AlignItems::FLEX_START,
            Align::Center => AlignItems::CENTER,
            Align::End => AlignItems::FLEX_END,
            Align::Baseline => AlignItems::BASELINE,
            _ => AlignItems::NORMAL,
        },
        // §Grid §10.5 / §Flexbox §8.4: the axis the tracks or the lines are
        // packed across, which is the container's own business and not any item's.
        // The engine's `stretch` is the `normal` both of those containers resolve
        // the initial value to, so a container that writes nothing hands over the
        // word it has always had.
        align_content: match st.align_content {
            Align::Stretch => AlignContent::STRETCH,
            Align::Start => AlignContent::FLEX_START,
            Align::Center => AlignContent::CENTER,
            Align::End => AlignContent::FLEX_END,
            Align::SpaceBetween => AlignContent::SPACE_BETWEEN,
            Align::SpaceAround => AlignContent::SPACE_AROUND,
            Align::SpaceEvenly => AlignContent::SPACE_EVENLY,
            // `baseline` and `auto` have no meaning on this axis.
            _ => AlignContent::NORMAL,
        },
        // §Grid §10.3: the inline-axis alignment a grid item takes when it writes
        // no `justify-self` of its own. A flex container never reads it — §Flexbox
        // §8.3 has nothing to hand it on the main axis — so it travels for the
        // grid alone, and the engine's `Auto`, standing in for `legacy`, is the
        // delegate's `normal` that lets a replaced item size itself as `start`.
        justify_items: match st.justify_items {
            Align::Stretch => AlignItems::STRETCH,
            Align::Start => AlignItems::FLEX_START,
            Align::Center => AlignItems::CENTER,
            Align::End => AlignItems::FLEX_END,
            Align::Baseline => AlignItems::BASELINE,
            _ => AlignItems::NORMAL,
        },
        // §Flexbox §7.1 / §Grid §10.1: the gap the parser settled into pixels,
        // row first and column second, as the computed style stores it.
        // `normal` is the zero gap here — §Grid §9's reading of the word on a
        // subgrid, the parent grid's own gutters, is settled in the flow walk,
        // which hands the adopted gutters over before the delegate reads this
        // style.
        gap: TSize {
            width: LengthPercentage::length(st.gap.1.unwrap_or(0.0)),
            height: LengthPercentage::length(st.gap.0.unwrap_or(0.0)),
        },
        // §Grid §7.2: the template is only the grid's business. A flex container
        // that happens to carry one gets none handed over, exactly as the
        // delegate would ignore it.
        grid_template_columns: if st.display == Display::Grid {
            standalone(&st.grid_template_columns, ctx, true)
        } else {
            Vec::new()
        },
        grid_template_rows: if st.display == Display::Grid {
            standalone(&st.grid_template_rows, ctx, false)
        } else {
            Vec::new()
        },
        // §Grid §7.5: implicit tracks have their own lists. An empty list is
        // the initial `auto`, and the delegate cycles a non-empty list when it
        // creates more tracks than the sheet named. Flex never reads either.
        grid_auto_rows: if st.display == Display::Grid {
            auto_tracks(&st.grid_auto_rows, ctx, false)
        } else {
            Vec::new()
        },
        grid_auto_columns: if st.display == Display::Grid {
            auto_tracks(&st.grid_auto_columns, ctx, true)
        } else {
            Vec::new()
        },
        // §Grid §7.7: the flow direction is the grid's business alone, as the
        // template is — a flex container that carries one gets the initial value
        // handed over, exactly as the delegate would ignore it.
        grid_auto_flow: if st.display == Display::Grid {
            tauto_flow(st.grid_auto_flow)
        } else {
            TGridAutoFlow::Row
        },
        // §Grid §7.2: the template's line names travel beside the tracks, one
        // set per grid line, for the delegate to resolve placements against —
        // and a flex container that carries them gets none handed over, exactly
        // as it gets no tracks.
        grid_template_column_names: if st.display == Display::Grid {
            st.grid_template_column_names.clone()
        } else {
            Vec::new()
        },
        grid_template_row_names: if st.display == Display::Grid {
            st.grid_template_row_names.clone()
        } else {
            Vec::new()
        },
        // §Grid §7.3: the named areas are the grid's business alone, as the
        // template and its names are — a flex container that carries one gets
        // none handed over, exactly as it gets no tracks.
        grid_template_areas: if st.display == Display::Grid {
            st.grid_template_areas.as_ref().map(template_areas)
        } else {
            None
        },
        padding: rect4(padding),
        border: rect4(border),
        box_sizing: box_sizing(st),
        overflow: taffy::Point {
            x: toverflow(st.overflow_x),
            y: toverflow(st.overflow_y),
        },
        min_size: TSize {
            width: lpa(st.min_width, ctx),
            height: lpa(st.min_height, ctx),
        },
        max_size: TSize {
            width: lpa(st.max_width, ctx),
            height: lpa(st.max_height, ctx),
        },
        ..TStyle::default()
    }
}

/// The style one item of a flex or grid container hands the delegate.
///
/// §Flexbox §2.10 blockifies an item and §Grid §6.1 places it in its grid area:
/// the item is a block-level box whatever its `display` said, and statically
/// positioned whatever its `position` said — an out-of-flow child never became
/// an item at all. `ratio` is the aspect ratio the flow walk settled (the
/// declared one, or a replaced box's picture's own), and `replaced` /
/// `is_table` tell the delegate what the item's content is made of, so the
/// measure callback is only asked for the flow case.
pub(crate) fn item_style(
    st: &ComputedStyle,
    ctx: &ResolveCtx,
    padding: Edges,
    border: Edges,
    ratio: Option<f32>,
    replaced: bool,
    is_table: bool,
) -> TStyle {
    TStyle {
        display: TDisplay::Block,
        position: TPosition::Static,
        size: TSize {
            width: dim(st.width, ctx),
            height: dim(st.height, ctx),
        },
        min_size: TSize {
            width: lpa(st.min_width, ctx),
            height: lpa(st.min_height, ctx),
        },
        max_size: TSize {
            width: lpa(st.max_width, ctx),
            height: lpa(st.max_height, ctx),
        },
        margin: margins(&st.margin, ctx),
        padding: rect4(padding),
        border: rect4(border),
        box_sizing: box_sizing(st),
        aspect_ratio: ratio,
        overflow: taffy::Point {
            x: toverflow(st.overflow_x),
            y: toverflow(st.overflow_y),
        },
        item_is_replaced: replaced,
        item_is_table: is_table,
        // §Flexbox §8.3 / §Grid §10.4: `auto`, and the engine's default `stretch`,
        // defer to the container's `align-items` — the delegate's `None` is
        // exactly that deferral. The values that say something of their own
        // override it; the spacing keywords have no meaning on this axis and
        // defer like `auto` does.
        align_self: match st.align_self {
            Align::Start => Some(AlignItems::FLEX_START),
            Align::Center => Some(AlignItems::CENTER),
            Align::End => Some(AlignItems::FLEX_END),
            Align::Baseline => Some(AlignItems::BASELINE),
            Align::Auto | Align::Stretch | Align::SpaceBetween | Align::SpaceAround => None,
            Align::SpaceEvenly => None,
        },
        // §Grid §10.3: the item's own inline-axis alignment inside its grid area.
        // `auto` defers to the container's `justify-items` — the delegate's
        // `None` is exactly that deferral — and the spacing keywords have no
        // meaning on this axis and defer like `auto` does. A flex container never
        // reads the word, so an item of one that wears it is ignored there the
        // way its grid placement is.
        justify_self: match st.justify_self {
            Align::Start => Some(AlignItems::FLEX_START),
            Align::Center => Some(AlignItems::CENTER),
            Align::End => Some(AlignItems::FLEX_END),
            Align::Baseline => Some(AlignItems::BASELINE),
            Align::Stretch => Some(AlignItems::STRETCH),
            Align::Auto | Align::SpaceBetween | Align::SpaceAround | Align::SpaceEvenly => None,
        },
        flex_grow: st.flex_grow,
        flex_shrink: st.flex_shrink,
        flex_basis: dim(st.flex_basis, ctx),
        // §Grid §8.3: the four placement edges. The delegate reads these for a
        // grid item and the flex algorithm never does — an item's style is built
        // without the container in scope, and a flex item that carries one is
        // ignored by the flex layout exactly as the delegate ignores it.
        grid_row: TLine {
            start: tplacement(&st.grid_row_start),
            end: tplacement(&st.grid_row_end),
        },
        grid_column: TLine {
            start: tplacement(&st.grid_column_start),
            end: tplacement(&st.grid_column_end),
        },
        ..TStyle::default()
    }
}

/// §Grid §8.3: one placement edge, into the delegate's vocabulary. A line
/// number is handed over as the index it is — the delegate counts a negative
/// one from the end of the explicit grid itself, and reads a `0` as the `auto`
/// the parser has already refused — and a span clamps to the tracks it can
/// cover. A name travels as the name it is: the delegate counts the lines
/// wearing it at placement time, and a lone name travels as `0`, its reading
/// of a name with no number beside it — the first line wearing it, which is
/// also the shape it resolves a named area's edge with now that §Grid §7.3
/// lets a template write areas.
fn tplacement(l: &GridLine) -> GridPlacement<String> {
    match l {
        GridLine::Auto => GridPlacement::Auto,
        GridLine::Line(n) => tline(*n),
        GridLine::Span(n) => tspan(*n),
        GridLine::Named(name, n) => GridPlacement::NamedLine(name.clone(), *n),
        GridLine::NamedSpan(name, n) => GridPlacement::NamedSpan(name.clone(), *n),
    }
}

/// §Grid §7.3: the named areas, into the delegate's vocabulary. The parser has
/// already counted the template out into each area's four edges — §3.1's
/// lines numbered from one — and the edges are handed over as they are: the
/// delegate reads them to resolve a lone name to the edge of the area wearing
/// it, and §7.3.2's `<name>-start`/`<name>-end` lines to the same edges, while
/// the template's own size tells it how much of the grid the areas cover.
fn template_areas(a: &GridTemplateAreas) -> taffy::GridTemplateAreas<String> {
    taffy::GridTemplateAreas {
        areas: a
            .areas
            .iter()
            .map(|area| taffy::GridTemplateArea {
                name: area.name.clone(),
                row_start: area.row_start,
                row_end: area.row_end,
                column_start: area.column_start,
                column_end: area.column_end,
            })
            .collect(),
        row_count: a.row_count,
        column_count: a.column_count,
    }
}

/// §Grid §7.7: the flow direction, into the delegate's vocabulary.
fn tauto_flow(f: GridAutoFlow) -> TGridAutoFlow {
    match f {
        GridAutoFlow::Row => TGridAutoFlow::Row,
        GridAutoFlow::RowDense => TGridAutoFlow::RowDense,
        GridAutoFlow::Column => TGridAutoFlow::Column,
        GridAutoFlow::ColumnDense => TGridAutoFlow::ColumnDense,
    }
}

fn box_sizing(st: &ComputedStyle) -> TBoxSizing {
    if st.box_sizing == BoxSizing::BorderBox {
        TBoxSizing::BorderBox
    } else {
        TBoxSizing::ContentBox
    }
}

fn rect4(e: Edges) -> TRect<LengthPercentage> {
    TRect {
        top: LengthPercentage::length(e.top),
        right: LengthPercentage::length(e.right),
        bottom: LengthPercentage::length(e.bottom),
        left: LengthPercentage::length(e.left),
    }
}

fn margins(m: &Sides, ctx: &ResolveCtx) -> TRect<LengthPercentageAuto> {
    TRect {
        top: lpa(m.top, ctx),
        right: lpa(m.right, ctx),
        bottom: lpa(m.bottom, ctx),
        left: lpa(m.left, ctx),
    }
}

/// §10.5: `auto` stays `auto` — for a margin that is the share of leftover space
/// the item takes for itself (§Flexbox §8.1), for a minimum the absence of a
/// bound. A fixed length or a percentage is handed over as written; every other
/// unit is resolved here, where the font and the viewport are in scope.
fn lpa(l: Length, ctx: &ResolveCtx) -> LengthPercentageAuto {
    match l {
        Length::Auto => LengthPercentageAuto::auto(),
        Length::Px(v) => LengthPercentageAuto::length(v),
        Length::Percent(p) => LengthPercentageAuto::percent(p),
        // An intrinsic minimum or maximum has no length to hand over; `auto` is
        // the delegate's own answer for those — its automatic minimum size is
        // the content, which is what `min-content` asks for here too.
        Length::Intrinsic(_) => LengthPercentageAuto::auto(),
        other => LengthPercentageAuto::length(other.resolve(ctx).unwrap_or(0.0)),
    }
}

/// A `width`, `height` or `flex-basis`: `auto` stays `auto`, a share is handed
/// over as written for the delegate to resolve against its own axis, and an
/// intrinsic sizing keyword reaches the delegate's own vocabulary.
fn dim(l: Length, ctx: &ResolveCtx) -> Dimension {
    match l {
        Length::Auto => Dimension::auto(),
        Length::Px(v) => Dimension::length(v),
        Length::Percent(p) => Dimension::percent(p),
        Length::Intrinsic(Intrinsic::MinContent) => Dimension::min_content(),
        Length::Intrinsic(Intrinsic::MaxContent) => Dimension::max_content(),
        Length::Intrinsic(Intrinsic::FitContent) => Dimension::fit_content(),
        other => Dimension::length(other.resolve(ctx).unwrap_or(0.0)),
    }
}

/// §11.1: taffy knows no `auto` overflow — a scroll port that decides for itself
/// still scrolls when the content overflows it, so `auto` answers `scroll`.
fn toverflow(o: Overflow) -> TOverflow {
    match o {
        Overflow::Visible => TOverflow::Visible,
        Overflow::Clip => TOverflow::Clip,
        Overflow::Hidden => TOverflow::Hidden,
        Overflow::Scroll | Overflow::Auto => TOverflow::Scroll,
    }
}

/// §Grid §7.2/§9: one axis's template, into the delegate's vocabulary. A
/// standalone list translates term by term, [`tracks`] having the translating;
/// a subgrid keyword that still wears it here has no parent grid to adopt
/// tracks from — the flow walk answers the subgrid where the parent is in
/// scope, and a keyword that reaches the delegate untouched is §7.2's own
/// answer for a grid with no parent to answer to: the initial value, `none`,
/// and the grid lays out as a standalone one.
fn standalone(
    t: &GridTemplate,
    ctx: &ResolveCtx,
    columns: bool,
) -> Vec<GridTemplateComponent<String>> {
    match t {
        GridTemplate::Standalone(list) => tracks(list, ctx, columns),
        GridTemplate::Subgrid(_) => Vec::new(),
    }
}

/// Translate tracks adopted by a subgrid against the parent grid's context.
/// percentages must not be left for the child delegate to resolve against the
/// subgrid's own box. During an indefinite intrinsic pass an ordinary
/// percentage behaves as `auto`, while a fit-content limit stays uncapped.
pub(crate) fn tracks_adopted(
    list: &[GridTrack],
    ctx: &ResolveCtx,
    columns: bool,
) -> Vec<GridTemplateComponent<String>> {
    let axis_ctx = fit_content_axis_ctx(ctx, columns);
    let resolved: Vec<GridTrack> = list
        .iter()
        .map(|track| resolve_adopted_track(track, &axis_ctx))
        .collect();
    tracks(&resolved, &axis_ctx, columns)
}

fn resolve_adopted_track(track: &GridTrack, ctx: &ResolveCtx) -> GridTrack {
    match track {
        GridTrack::One(sizing) => GridTrack::One(resolve_adopted_sizing(*sizing, ctx)),
        GridTrack::MinMax(a, b) => GridTrack::MinMax(
            resolve_adopted_sizing(*a, ctx),
            resolve_adopted_sizing(*b, ctx),
        ),
        GridTrack::FitContent(limit) => GridTrack::FitContent(match limit {
            Length::Auto | Length::Intrinsic(_) => *limit,
            _ => match resolve_adopted_length(*limit, ctx) {
                Some(value) => Length::Px(value),
                None => Length::Px(f32::INFINITY),
            },
        }),
        GridTrack::AutoRepeat { fill, tracks } => GridTrack::AutoRepeat {
            fill: *fill,
            tracks: tracks
                .iter()
                .map(|track| resolve_adopted_track(track, ctx))
                .collect(),
        },
    }
}

/// Resolve a length adopted from a parent grid. A track percentage is `auto`
/// while its own axis is indefinite, even when its coefficient is zero: generic
/// `Length::resolve` folds `0%` to zero for properties where zero is always
/// definite, but Taffy's grid track resolver keeps it indefinite.
fn resolve_adopted_length(length: Length, ctx: &ResolveCtx) -> Option<f32> {
    if let Length::Percent(0.0) = length {
        if ctx.containing_w <= 0.0 && ctx.containing_h.is_none() {
            return None;
        }
    }
    length.resolve(ctx)
}

fn resolve_adopted_sizing(sizing: GridSizing, ctx: &ResolveCtx) -> GridSizing {
    match sizing {
        GridSizing::Fr(_) => sizing,
        GridSizing::Length(length @ (Length::Auto | Length::Intrinsic(_))) => {
            GridSizing::Length(length)
        }
        GridSizing::Length(length) => match resolve_adopted_length(length, ctx) {
            Some(value) => GridSizing::Length(Length::Px(value)),
            None => GridSizing::Length(Length::Auto),
        },
    }
}

/// §Grid §7.5: one implicit track list, translated into the sizing functions
/// the delegate cycles through when it creates implicit tracks. The parser never
/// admits a repetition here; an `AutoRepeat` that arrives through a hand-built
/// style falls back to `auto`, as a nested repetition does in `track_component`.
fn auto_tracks(list: &[GridTrack], ctx: &ResolveCtx, columns: bool) -> Vec<TrackSizingFunction> {
    list.iter()
        .map(|t| match t {
            GridTrack::One(s) => TrackSizingFunction {
                min: min_sizing(*s, ctx),
                max: max_sizing(*s, ctx),
            },
            GridTrack::MinMax(a, b) => TrackSizingFunction {
                min: min_sizing(*a, ctx),
                max: max_sizing(*b, ctx),
            },
            GridTrack::FitContent(limit) => fit_content_track(*limit, ctx, columns),
            GridTrack::AutoRepeat { .. } => TrackSizingFunction {
                min: MinTrackSizingFunction::auto(),
                max: MaxTrackSizingFunction::auto(),
            },
        })
        .collect()
}

/// §Grid §7.2: one track list, translated into the min/max pair the delegate sizes
/// each track from.
///
/// A single sizing term is its own floor and its own ceiling, which is what a
/// `<track-size>` on its own means; `minmax(a, b)` splits the two. A share can
/// only be a ceiling — see [`GridSizing::Fr`] — so it answers `auto` on the
/// floor, leaving the track the content-based minimum §Grid §7.2.1 gives it.
///
/// The flow walk reads this for a subgrid's adopted tracks too — the tracks it
/// hands the delegate are the parent's own, term for term, and they translate
/// by the same road as any other list's. `columns` selects the inline-axis
/// reference used by a fit-content() calc limit.
pub(crate) fn tracks(
    list: &[GridTrack],
    ctx: &ResolveCtx,
    columns: bool,
) -> Vec<GridTemplateComponent<String>> {
    list.iter()
        .map(|t| track_component(t, ctx, columns))
        .collect()
}

/// One term of the list, into the delegate's vocabulary.
///
/// §Grid §7.2.3.2's fill repetition travels as the repetition it is: the
/// delegate counts the repetitions from the container's own size when it sizes
/// the grid, and the fill keyword tells it what to do with the repetitions no
/// item lands in — `auto-fill` keeping them, `auto-fit` collapsing them after
/// placement. The repetition's lines wear no names, the parser having given it
/// none, and its inner tracks — the fixed sizes §7.2.3.1 asks for, never
/// another repetition — are sized as any other term's.
fn track_component(
    t: &GridTrack,
    ctx: &ResolveCtx,
    columns: bool,
) -> GridTemplateComponent<String> {
    match t {
        GridTrack::One(s) => GridTemplateComponent::Single(TrackSizingFunction {
            min: min_sizing(*s, ctx),
            max: max_sizing(*s, ctx),
        }),
        GridTrack::MinMax(a, b) => GridTemplateComponent::Single(TrackSizingFunction {
            min: min_sizing(*a, ctx),
            max: max_sizing(*b, ctx),
        }),
        GridTrack::FitContent(limit) => {
            GridTemplateComponent::Single(fit_content_track(*limit, ctx, columns))
        }
        GridTrack::AutoRepeat { fill, tracks } => {
            GridTemplateComponent::Repeat(GridTemplateRepetition {
                count: match fill {
                    GridRepeatFill::Fill => RepetitionCount::AutoFill,
                    GridRepeatFill::Fit => RepetitionCount::AutoFit,
                },
                tracks: tracks
                    .iter()
                    .map(|inner| match inner {
                        GridTrack::One(s) => TrackSizingFunction {
                            min: min_sizing(*s, ctx),
                            max: max_sizing(*s, ctx),
                        },
                        GridTrack::MinMax(a, b) => TrackSizingFunction {
                            min: min_sizing(*a, ctx),
                            max: max_sizing(*b, ctx),
                        },
                        GridTrack::FitContent(limit) => fit_content_track(*limit, ctx, columns),
                        // §7.2.3.1: an auto-repetition's inner list is
                        // `<fixed-size>` tracks, never another repetition —
                        // the parser has refused the shape that would nest
                        // one, and a term that somehow carried one would size
                        // as content, `auto`'s answer.
                        GridTrack::AutoRepeat { .. } => TrackSizingFunction {
                            min: MinTrackSizingFunction::auto(),
                            max: MaxTrackSizingFunction::auto(),
                        },
                    })
                    .collect(),
                line_names: Vec::new(),
            })
        }
    }
}

/// The percentage reference for one grid axis. The other axis must not become
/// a fallback reference: row percentages use the block size and column
/// percentages the inline size.
fn fit_content_axis_ctx(ctx: &ResolveCtx, columns: bool) -> ResolveCtx {
    if columns {
        ResolveCtx {
            containing_w: ctx.containing_w,
            containing_h: None,
            ..*ctx
        }
    } else {
        ResolveCtx {
            containing_w: 0.0,
            containing_h: ctx.containing_h,
            ..*ctx
        }
    }
}

/// Whether a mixed `calc()` fit-content limit still needs the grid's resulting
/// size. A percentage-only calc is already represented by Taffy's deferred
/// percentage variant; a mixed calc has no such representation in the stock
/// tree, so the flow walk resolves it in a second pass.
pub(crate) fn has_deferred_fit_content_calc(
    list: &[GridTrack],
    ctx: &ResolveCtx,
    columns: bool,
) -> bool {
    list.iter().any(|track| match track {
        GridTrack::FitContent(limit @ Length::Calc { .. }) => {
            let mixed = matches!(
                limit,
                Length::Calc { px, em, percent } if *percent != 0.0 && (*px != 0.0 || *em != 0.0)
            );
            mixed && limit.resolve(&fit_content_axis_ctx(ctx, columns)).is_none()
        }
        GridTrack::AutoRepeat { tracks, .. } => has_deferred_fit_content_calc(tracks, ctx, columns),
        _ => false,
    })
}

/// `fit-content(limit)` is a whole track size: its minimum is automatic and
/// its maximum is the content-sized ceiling capped by `limit`. A percentage
/// stays a percentage so Taffy resolves it against the grid's inner size on
/// the track's own axis.
fn fit_content_track(limit: Length, ctx: &ResolveCtx, columns: bool) -> TrackSizingFunction {
    let axis_ctx = fit_content_axis_ctx(ctx, columns);
    let max = match limit {
        Length::Percent(p) => MaxTrackSizingFunction::fit_content_percent(p),
        Length::Calc { px, em, percent } if percent != 0.0 && px == 0.0 && em == 0.0 => {
            MaxTrackSizingFunction::fit_content_percent(percent)
        }
        Length::Auto | Length::Intrinsic(_) => MaxTrackSizingFunction::auto(),
        other => match other.resolve(&axis_ctx) {
            Some(value) => MaxTrackSizingFunction::fit_content_px(value),
            // An indefinite percentage makes a mixed calc indefinite. Keep
            // fit-content's intrinsic contribution semantics with an uncapped
            // ceiling; the flow walk resolves the limit after learning the
            // grid's resulting content-box size. Never invent a zero ceiling.
            None => MaxTrackSizingFunction::fit_content_px(f32::INFINITY),
        },
    };
    TrackSizingFunction {
        min: MinTrackSizingFunction::auto(),
        max,
    }
}

/// The floor of a track. Every unit is resolved here, where the font and the
/// viewport are in scope, exactly as [`lpa`] does for a minimum.
fn min_sizing(s: GridSizing, ctx: &ResolveCtx) -> MinTrackSizingFunction {
    match s {
        // §Grid §7.2.1: a share outside a `minmax()` implies an automatic minimum
        // — `minmax(auto, <flex>)` — and the delegate's `auto` is that minimum.
        // A share is never a floor.
        GridSizing::Fr(_) => MinTrackSizingFunction::auto(),
        GridSizing::Length(l) => match l {
            Length::Auto => MinTrackSizingFunction::auto(),
            Length::Zero | Length::Px(_) => {
                MinTrackSizingFunction::length(l.resolve(ctx).unwrap_or(0.0))
            }
            Length::Percent(p) => MinTrackSizingFunction::percent(p),
            Length::Intrinsic(Intrinsic::MinContent) => MinTrackSizingFunction::min_content(),
            Length::Intrinsic(Intrinsic::MaxContent) => MinTrackSizingFunction::max_content(),
            // `fit-content()` needs a limit argument to mean anything; with none
            // here it falls back to the content, as `auto` does.
            Length::Intrinsic(Intrinsic::FitContent) => MinTrackSizingFunction::auto(),
            other => MinTrackSizingFunction::length(other.resolve(ctx).unwrap_or(0.0)),
        },
    }
}

/// The ceiling of a track — the one side a share can answer for.
fn max_sizing(s: GridSizing, ctx: &ResolveCtx) -> MaxTrackSizingFunction {
    match s {
        GridSizing::Fr(n) => MaxTrackSizingFunction::fr(n),
        GridSizing::Length(l) => match l {
            Length::Auto => MaxTrackSizingFunction::auto(),
            Length::Zero | Length::Px(_) => {
                MaxTrackSizingFunction::length(l.resolve(ctx).unwrap_or(0.0))
            }
            Length::Percent(p) => MaxTrackSizingFunction::percent(p),
            Length::Intrinsic(Intrinsic::MinContent) => MaxTrackSizingFunction::min_content(),
            Length::Intrinsic(Intrinsic::MaxContent) => MaxTrackSizingFunction::max_content(),
            Length::Intrinsic(Intrinsic::FitContent) => MaxTrackSizingFunction::auto(),
            other => MaxTrackSizingFunction::length(other.resolve(ctx).unwrap_or(0.0)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indefinite_fit_content_calc_stays_uncapped_for_the_intrinsic_pass() {
        let ctx = ResolveCtx {
            containing_w: 200.0,
            containing_h: None,
            font_size: 16.0,
            ..ResolveCtx::default()
        };
        let limit = Length::Calc {
            px: 25.0,
            em: 0.0,
            percent: 0.25,
        };
        let track = fit_content_track(limit, &ctx, false);
        assert!(track.max.is_fit_content());
        assert_eq!(
            track.max.fit_content_limit(None, |_, _| 0.0),
            Some(f32::INFINITY),
            "an unresolved percentage must not become a zero-pixel ceiling"
        );
        assert!(has_deferred_fit_content_calc(
            std::slice::from_ref(&GridTrack::FitContent(limit)),
            &ctx,
            false
        ));
        assert!(
            !has_deferred_fit_content_calc(
                std::slice::from_ref(&GridTrack::FitContent(limit)),
                &ctx,
                true
            ),
            "the inline axis has a definite reference in this context"
        );
    }

    #[test]
    fn adopted_zero_percentages_stay_indefinite_on_both_axes() {
        for (columns, ctx) in [
            (
                true,
                ResolveCtx {
                    containing_w: 0.0,
                    containing_h: Some(200.0),
                    ..ResolveCtx::default()
                },
            ),
            (
                false,
                ResolveCtx {
                    containing_w: 200.0,
                    containing_h: None,
                    ..ResolveCtx::default()
                },
            ),
        ] {
            let adopted = tracks_adopted(
                &[
                    GridTrack::One(GridSizing::Length(Length::Percent(0.0))),
                    GridTrack::FitContent(Length::Percent(0.0)),
                ],
                &ctx,
                columns,
            );
            let GridTemplateComponent::Single(ordinary) = &adopted[0] else {
                panic!("the ordinary adopted track was not a single sizing function");
            };
            assert!(
                ordinary.max.is_auto(),
                "an indefinite axis must treat 0% as auto, not as a zero-pixel ceiling"
            );
            let GridTemplateComponent::Single(fit) = &adopted[1] else {
                panic!("the fit-content adopted track was not a single sizing function");
            };
            assert!(fit.max.is_fit_content());
            assert_eq!(
                fit.max.fit_content_limit(None, |_, _| 0.0),
                Some(f32::INFINITY),
                "the fit-content limit must remain uncapped during the intrinsic pass"
            );
        }
    }
}
