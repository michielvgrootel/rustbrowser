//! Declaration → [`ComputedStyle`]: value parsing, shorthand expansion and the
//! CSS-wide keywords.
//!
//! Nothing here knows about selectors. The cascade hands over one declaration at
//! a time plus the element-local facts ([`ValueCtx`]) a value cannot be finalised
//! without: the font size `1em` multiplies by, the root size for `rem`, the
//! colour `currentColor` points back at.
//!
//! An unrecognised property or an invalid value is reported as `false` and the
//! caller drops the declaration — exactly what a browser does with a property it
//! does not support.

use frits_core::color::Color;
use frits_core::style::{
    Align, AxisOffset, BgAttachment, BgBox, BgImage, BgLayer, BgRepeat, BgSize, BorderCollapse,
    BorderStyle, BoxShadow, BoxSizing, Clear, ComputedStyle, Cursor, DecoStyle, Display,
    FlexDirection, Float, FontStyle, GridArea, GridAutoFlow, GridLine, GridRepeatFill, GridSizing,
    GridTemplate, GridTemplateAreas, GridTrack, Hyphens, Intrinsic, Length, LineHeight, ObjectFit,
    ObjectPosition, Overflow, OverflowWrap, Pin, Position, PositionAxis, Radii, RepeatAxis,
    ResolveCtx, Sides, SkipInk, TableLayout, TextAlign, TextShadow, TextTransform, TextWrap,
    VerticalAlign, Visibility, WhiteSpace, Widths, WordBreak, DECO_OVERLINE, DECO_THROUGH,
    DECO_UNDERLINE,
};
use std::sync::Arc;

use crate::parser::Declaration;
use crate::values::{self, LengthRef};

/// What an element's own state contributes to the values it is given.
#[derive(Clone, Debug)]
pub struct ValueCtx {
    /// The font size `em` multiplies against. The cascade sets this to the
    /// parent's size before the element's declarations run and refreshes it
    /// right after `font-size` lands, so `font-size: 12px; padding: 1em` means
    /// 12px of padding.
    pub font_size: f32,
    /// The root's size, for `rem`.
    pub root_font_size: f32,
    /// `larger` / `smaller` multiply this.
    pub parent_font_size: f32,
    /// `bolder` / `lighter` step from this.
    pub parent_weight: u16,
    /// What `currentColor` means here.
    pub current_color: Color,
    pub viewport_w: f32,
    pub viewport_h: f32,
    /// The address of the sheet the declaration being applied was written in, and `None`
    /// for a declaration this engine cannot place — the UA sheet, or a sheet parsed from
    /// a string with no address of its own. A `url()` is relative to exactly this
    /// (§CSS-VALUES-3 §3.4.1), so a value cannot be finalised without it; it
    /// travels as an `Arc<str>` because the cascade hands one out per declaration, and a
    /// `String` per declaration is a lot of allocating to say one URL.
    pub sheet_url: Option<Arc<str>>,
}

impl Default for ValueCtx {
    fn default() -> ValueCtx {
        ValueCtx {
            font_size: 16.0,
            root_font_size: 16.0,
            parent_font_size: 16.0,
            parent_weight: 400,
            current_color: Color::BLACK,
            viewport_w: 0.0,
            viewport_h: 0.0,
            sheet_url: None,
        }
    }
}

impl ValueCtx {
    fn lref(&self) -> LengthRef {
        LengthRef {
            rem_px: self.root_font_size,
            vw: self.viewport_w,
            vh: self.viewport_h,
        }
    }

    /// The percentage reference is a layout fact, so it is deliberately absent
    /// here: percentages stay unresolved and [`Length::resolve`] declines them.
    fn resolve_ctx(&self) -> ResolveCtx {
        ResolveCtx {
            containing_w: 0.0,
            containing_h: None,
            font_size: self.font_size,
            root_font_size: self.root_font_size,
            viewport_w: self.viewport_w,
            viewport_h: self.viewport_h,
        }
    }

    /// A `<length-percentage>` kept relative, for fields that store a [`Length`].
    fn len(&self, s: &str) -> Option<Length> {
        values::parse_length_at(s, &self.lref())
    }

    /// A `<length>` folded to pixels, for the fields that are a plain `f32`.
    /// A percentage has no reference at computed-value time, so it is not px.
    fn px(&self, s: &str) -> Option<f32> {
        self.len(s)?.resolve(&self.resolve_ctx())
    }

    fn color(&self, s: &str) -> Option<Color> {
        values::parse_color(s, Some(self.current_color))
    }
}

/// The CSS-wide keywords, accepted by every property.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wide {
    Inherit,
    Initial,
    Unset,
    /// `revert` / `revert-layer` need the origin history of the cascade, which
    /// this layer does not have: [`crate::cascade`] answers them itself and routes
    /// only the other keywords down here, so landing in this arm means there is no
    /// earlier origin to fall back to.
    Revert,
}

fn wide(v: &str) -> Option<Wide> {
    match v.trim().to_ascii_lowercase().as_str() {
        "inherit" => Some(Wide::Inherit),
        "initial" => Some(Wide::Initial),
        "unset" => Some(Wide::Unset),
        "revert" | "revert-layer" => Some(Wide::Revert),
        _ => None,
    }
}

/// Apply one declaration to `style`.
///
/// `parent` is the parent's already-computed style, needed by `inherit`,
/// `unset`, `larger` and `bolder`. `false` means "not understood", which the
/// cascade treats as an invalid declaration to be ignored.
pub fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    decl: &Declaration,
    ctx: &mut ValueCtx,
) -> bool {
    if decl.is_custom() {
        // Custom properties are the cascade's business: they are substituted
        // into other values, never stored on the style struct.
        return false;
    }
    let name = decl.name.as_str();
    // The one prefixed spelling this engine answers to. `-webkit-background-clip: text` is how the
    // background-cut-to-letters trick is written in the pages that use it, and a browser that reads
    // only the unprefixed name paints those pages one flat block; folding the name onto the property
    // it names is all a prefix of this kind asks for, since the value's grammar is the property's
    // own. Everything below — the CSS-wide keywords, `@supports` — then means the same thing
    // spelled either way.
    let name = if name == "-webkit-background-clip" {
        "background-clip"
    } else {
        name
    };
    let value = decl.value.trim();
    // `all` is tested before the CSS-wide keywords: its only values share their
    // spelling with them and mean "every property", not "this one".
    if name == "all" {
        return all(style, parent, value);
    }
    if let Some(w) = wide(value) {
        let fresh = ComputedStyle::default();
        return match w {
            Wide::Inherit => copy(style, parent, name),
            Wide::Initial => copy(style, &fresh, name),
            Wide::Unset if is_inherited(name) => copy(style, parent, name),
            Wide::Unset => copy(style, &fresh, name),
            Wide::Revert => false,
        };
    }
    let ok = set(style, name, value, ctx);
    if ok {
        // Later declarations see the new em base, weight and current colour.
        ctx.font_size = style.font.size;
        ctx.parent_weight = style.font.weight;
        ctx.current_color = style.color;
    }
    ok
}

/// `all: inherit | initial | unset` — every property this engine knows.
fn all(style: &mut ComputedStyle, parent: &ComputedStyle, value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    // `revert` is the cascade's to answer, since only it knows the origins; on its
    // own this layer has nothing to fall back to, so the declaration is refused.
    if !matches!(value.as_str(), "inherit" | "initial" | "unset") {
        return false;
    }
    let fresh = ComputedStyle::default();
    for name in KNOWN {
        let from_parent = value == "inherit" || (value == "unset" && is_inherited(name));
        let src = if from_parent { parent } else { &fresh };
        copy(style, src, name);
    }
    true
}

/// Does the engine understand `property: value`? This backs `@supports`, so the
/// answer comes out of the same code path a real declaration would take.
pub fn supports_declaration(name: &str, value: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    if name.starts_with("--") {
        // Any value at all is a valid custom property value.
        return true;
    }
    let decl = Declaration {
        name,
        value: value.to_string(),
        important: false,
    };
    let mut style = ComputedStyle::default();
    let mut ctx = ValueCtx::default();
    apply(&mut style, &ComputedStyle::default(), &decl, &mut ctx)
}

/// One longhand or shorthand, dispatched by property name.
fn set(style: &mut ComputedStyle, name: &str, v: &str, ctx: &mut ValueCtx) -> bool {
    for group in [set_box, set_border, set_paint, set_text, set_flex] {
        if let Some(ok) = group(style, name, v, ctx) {
            return ok;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// `inherit` / `initial` / `unset` / `all`
// ---------------------------------------------------------------------------

/// Is `name` an inherited property? (`unset` and `all:` both ask.)
///
/// The `text-decoration*` names, `text-underline-offset` and `text-decoration-skip-ink` are the
/// ones CSS does *not* inherit; they answer yes here because [`ComputedStyle::inherit_from`] carries
/// the line and its look down together, and `unset` has to agree with what inheritance already did.
pub fn is_inherited(name: &str) -> bool {
    matches!(
        name,
        // §17.6.2's border model is the one table property the spec inherits, because it decides
        // how every border inside the table is drawn rather than sitting on the table alone.
        "border-collapse"
            | "color"
            | "cursor"
            | "visibility"
            | "text-align"
            | "white-space"
            | "overflow-wrap"
            | "word-wrap"
            | "word-break"
            | "hyphens"
            | "text-indent"
            | "text-transform"
            | "vertical-align"
            | "text-decoration"
            | "text-decoration-line"
            | "text-decoration-style"
            | "text-decoration-color"
            | "text-decoration-thickness"
            | "text-decoration-skip-ink"
            | "text-underline-offset"
            | "text-shadow"
            | "list-style"
            | "list-style-type"
            | "font"
            | "font-family"
            | "font-size"
            | "font-weight"
            | "font-style"
            | "font-variant"
            | "line-height"
            | "letter-spacing"
            | "word-spacing"
    )
}

/// Move one property (longhand or shorthand) from `src` into `style`.
///
/// One table serves three keywords: `inherit` copies from the parent, `initial`
/// copies from a fresh [`ComputedStyle`] (whose defaults *are* the CSS initial
/// values), and `unset` picks between the two. Returns false for names this
/// engine does not know, so an unknown property stays unknown.
fn copy(style: &mut ComputedStyle, src: &ComputedStyle, name: &str) -> bool {
    match name {
        // ---- box generation ----
        "display" => style.display = src.display,
        "position" => style.position = src.position,
        "inset" => style.inset = src.inset,
        "inset-inline" => {
            style.inset.left = src.inset.left;
            style.inset.right = src.inset.right;
        }
        "inset-inline-start" => style.inset.left = src.inset.left,
        "inset-inline-end" => style.inset.right = src.inset.right,
        "inset-block" => {
            style.inset.top = src.inset.top;
            style.inset.bottom = src.inset.bottom;
        }
        "inset-block-start" => style.inset.top = src.inset.top,
        "inset-block-end" => style.inset.bottom = src.inset.bottom,
        "top" => style.inset.top = src.inset.top,
        "right" => style.inset.right = src.inset.right,
        "bottom" => style.inset.bottom = src.inset.bottom,
        "left" => style.inset.left = src.inset.left,
        "z-index" => style.z_index = src.z_index,
        "order" => style.order = src.order,
        "float" => style.float = src.float,
        "clear" => style.clear = src.clear,
        "overflow" => {
            style.overflow_x = src.overflow_x;
            style.overflow_y = src.overflow_y;
        }
        "overflow-x" => style.overflow_x = src.overflow_x,
        "overflow-y" => style.overflow_y = src.overflow_y,
        "visibility" => style.visibility = src.visibility,
        "opacity" => style.opacity = src.opacity,
        "box-sizing" => style.box_sizing = src.box_sizing,
        // ---- sizing ----
        "width" => style.width = src.width,
        "height" => style.height = src.height,
        "min-width" => style.min_width = src.min_width,
        "min-height" => style.min_height = src.min_height,
        "max-width" => style.max_width = src.max_width,
        "inline-size" => style.width = src.width,
        "block-size" => style.height = src.height,
        "min-inline-size" => style.min_width = src.min_width,
        "max-inline-size" => style.max_width = src.max_width,
        "min-block-size" => style.min_height = src.min_height,
        "max-block-size" => style.max_height = src.max_height,
        "max-height" => style.max_height = src.max_height,
        "aspect-ratio" => style.aspect_ratio = src.aspect_ratio,
        "margin" => style.margin = src.margin,
        "margin-inline" => {
            style.margin.left = src.margin.left;
            style.margin.right = src.margin.right;
        }
        "margin-inline-start" => style.margin.left = src.margin.left,
        "margin-inline-end" => style.margin.right = src.margin.right,
        "margin-block" => {
            style.margin.top = src.margin.top;
            style.margin.bottom = src.margin.bottom;
        }
        "margin-block-start" => style.margin.top = src.margin.top,
        "margin-block-end" => style.margin.bottom = src.margin.bottom,
        "margin-top" => style.margin.top = src.margin.top,
        "margin-right" => style.margin.right = src.margin.right,
        "margin-bottom" => style.margin.bottom = src.margin.bottom,
        "margin-left" => style.margin.left = src.margin.left,
        "padding" => style.padding = src.padding,
        "padding-inline" => {
            style.padding.left = src.padding.left;
            style.padding.right = src.padding.right;
        }
        "padding-inline-start" => style.padding.left = src.padding.left,
        "padding-inline-end" => style.padding.right = src.padding.right,
        "padding-block" => {
            style.padding.top = src.padding.top;
            style.padding.bottom = src.padding.bottom;
        }
        "padding-block-start" => style.padding.top = src.padding.top,
        "padding-block-end" => style.padding.bottom = src.padding.bottom,
        "padding-top" => style.padding.top = src.padding.top,
        "padding-right" => style.padding.right = src.padding.right,
        "padding-bottom" => style.padding.bottom = src.padding.bottom,
        "padding-left" => style.padding.left = src.padding.left,
        // ---- borders ----
        "border" => {
            style.border_widths = src.border_widths;
            style.border_styles = src.border_styles;
            style.border_colors = src.border_colors;
        }
        "border-width" => style.border_widths = src.border_widths,
        "border-top-width" => style.border_widths.top = src.border_widths.top,
        "border-right-width" => style.border_widths.right = src.border_widths.right,
        "border-bottom-width" => style.border_widths.bottom = src.border_widths.bottom,
        "border-left-width" => style.border_widths.left = src.border_widths.left,
        "border-style" => style.border_styles = src.border_styles,
        "border-top-style" => style.border_styles[0] = src.border_styles[0],
        "border-right-style" => style.border_styles[1] = src.border_styles[1],
        "border-bottom-style" => style.border_styles[2] = src.border_styles[2],
        "border-left-style" => style.border_styles[3] = src.border_styles[3],
        "border-color" => style.border_colors = src.border_colors,
        "border-top-color" => style.border_colors[0] = src.border_colors[0],
        "border-right-color" => style.border_colors[1] = src.border_colors[1],
        "border-bottom-color" => style.border_colors[2] = src.border_colors[2],
        "border-left-color" => style.border_colors[3] = src.border_colors[3],
        "border-radius" => style.radii = src.radii,
        "border-top-left-radius" => style.radii.tl = src.radii.tl,
        "border-top-right-radius" => style.radii.tr = src.radii.tr,
        "border-bottom-right-radius" => style.radii.br = src.radii.br,
        "border-bottom-left-radius" => style.radii.bl = src.radii.bl,
        // One property, both axes: `border-spacing` is no shorthand of a horizontal and a
        // vertical longhand, so `inherit` and `all:` move the pair together.
        "border-spacing" => {
            style.border_spacing_x = src.border_spacing_x;
            style.border_spacing_y = src.border_spacing_y;
        }
        "border-collapse" => style.border_collapse = src.border_collapse,
        "table-layout" => style.table_layout = src.table_layout,
        // ---- outline ----
        "outline" => {
            style.outline_width = src.outline_width;
            style.outline_style = src.outline_style;
            style.outline_color = src.outline_color;
            style.outline_offset = src.outline_offset;
        }
        "outline-width" => style.outline_width = src.outline_width,
        "outline-style" => style.outline_style = src.outline_style,
        "outline-color" => style.outline_color = src.outline_color,
        "outline-offset" => style.outline_offset = src.outline_offset,
        // ---- paint ----
        "color" => style.color = src.color,
        "background" => {
            style.background_color = src.background_color;
            style.background_image = src.background_image.clone();
            style.background_repeat = src.background_repeat;
            style.background_position = src.background_position;
            style.background_size = src.background_size;
            style.background_attachment = src.background_attachment;
            style.background_origin = src.background_origin;
            style.background_clip = src.background_clip;
            // The shorthand speaks for the whole stack, so its CSS-wide keywords carry the layers
            // written over the bottom one with the rest of the parts: `initial` leaves the single
            // layer every box starts with, and `inherit` brings a parent's whole stack down.
            style.background_over = src.background_over.clone();
        }
        "background-color" => style.background_color = src.background_color,
        "background-image" => style.background_image = src.background_image.clone(),
        "background-repeat" => style.background_repeat = src.background_repeat,
        "background-position" => style.background_position = src.background_position,
        "background-size" => style.background_size = src.background_size,
        "background-attachment" => style.background_attachment = src.background_attachment,
        "background-origin" => style.background_origin = src.background_origin,
        "background-clip" => style.background_clip = src.background_clip,
        "box-shadow" => style.box_shadow = src.box_shadow.clone(),
        "transform" => style.transform = src.transform,
        "transform-origin" => style.transform_origin = src.transform_origin,
        "cursor" => style.cursor = src.cursor,
        "object-fit" => style.object_fit = src.object_fit,
        "object-position" => style.object_position = src.object_position,
        // ---- text ----
        "font" => style.font = src.font.clone(),
        "font-family" => style.font.families = src.font.families.clone(),
        "font-size" => style.font.size = src.font.size,
        "font-weight" => style.font.weight = src.font.weight,
        "font-style" | "font-variant" => style.font.style = src.font.style,
        // The three whose computed value is a figure the box that wrote it settled its font over. What
        // `inherit`, `unset`, `all:` and `revert` hand on is that computed value and not the term it
        // was written as, so a `line-height: 1.5em`, a `letter-spacing: .5em` or a `word-spacing:
        // .5em` of a 40px paragraph comes to a 10px span as the 60px and the 20px and the 20px they
        // computed to — the same figures inheritance already brings down, and not as an `em` for the
        // span to weigh off its own font. A bare `line-height: 2` is not one of these: a ratio
        // computes to itself.
        "line-height" => {
            style.font.line_height = src.font.line_height.inherit(src.font.size);
        }
        "letter-spacing" => {
            style.font.letter_spacing = src.font.letter_spacing.made_absolute(src.font.size);
        }
        // A word gap folds the way its tracking neighbour does, except the share: §CSS-TEXT-4 §8.1's
        // note keeps percentages intact for the used font-size of the box that ends up wearing them,
        // the way `text-indent`'s share below travels as the share it was written as.
        "word-spacing" => {
            style.font.word_spacing = match src.font.word_spacing {
                share @ Length::Percent(_) => share,
                l => l.made_absolute(src.font.size),
            };
        }
        "text-align" => style.text_align = src.text_align,
        "-webkit-line-clamp" => style.line_clamp = src.line_clamp,
        "white-space" => style.white_space = src.white_space,
        // `word-wrap` is the name the draft gave the property, and pages still write it.
        "overflow-wrap" | "word-wrap" => style.overflow_wrap = src.overflow_wrap,
        "word-break" => style.word_break = src.word_break,
        "hyphens" => style.hyphens = src.hyphens,
        // An indent folds at this same door for the same reason the three above do — its computed value is
        // the distance the block that wrote it measured (§CSS21 §16.1) — but it sits here among the text
        // properties rather than up with the font's, so the fold has to be repeated rather than shared.
        // A percentage is §16.1's other computed value — "the percentage as specified" — and travels
        // as the share it was written as: the width it is a share of belongs to the box that wears it,
        // which the door has no road to.
        "text-indent" => {
            style.text_indent = match src.text_indent {
                share @ Length::Percent(_) => share,
                l => l.made_absolute(src.font.size),
            };
        }
        "text-decoration" => {
            style.text_decoration = src.text_decoration;
            style.text_decoration_style = src.text_decoration_style;
            style.text_decoration_color = src.text_decoration_color;
            style.text_decoration_thickness = src.text_decoration_thickness;
        }
        "text-decoration-line" => style.text_decoration = src.text_decoration,
        "text-decoration-style" => style.text_decoration_style = src.text_decoration_style,
        "text-decoration-color" => style.text_decoration_color = src.text_decoration_color,
        "text-decoration-thickness" => {
            style.text_decoration_thickness = src.text_decoration_thickness;
        }
        "text-underline-offset" => style.text_underline_offset = src.text_underline_offset,
        "text-decoration-skip-ink" => {
            style.text_decoration_skip_ink = src.text_decoration_skip_ink;
        }
        // The same computed value the three above have, and the same fold at this door — answered
        // three times over per entry, because this property carries its lengths inside a list of
        // shadows rather than in a field of its own. A `.1em` cast by a 40px paragraph comes to a 10px
        // span through `inherit`, `unset`, `all: inherit` or `revert` as the 4px the paragraph
        // measured, exactly as inheritance brings it down, and not as an `em` for the span's own
        // smaller letters to weigh.
        "text-shadow" => {
            style.text_shadow = src
                .text_shadow
                .iter()
                .map(|s| s.made_absolute(src.font.size))
                .collect();
        }
        "text-transform" => style.text_transform = src.text_transform,
        "vertical-align" => style.vertical_align = src.vertical_align,
        "list-style" | "list-style-type" => style.list_marker = src.list_marker,
        // ---- flex / grid ----
        "flex-direction" => style.flex_direction = src.flex_direction,
        "flex-wrap" => style.flex_wrap = src.flex_wrap,
        "flex-flow" => {
            style.flex_direction = src.flex_direction;
            style.flex_wrap = src.flex_wrap;
        }
        "flex" => {
            style.flex_grow = src.flex_grow;
            style.flex_shrink = src.flex_shrink;
            style.flex_basis = src.flex_basis;
        }
        "flex-grow" => style.flex_grow = src.flex_grow,
        "flex-shrink" => style.flex_shrink = src.flex_shrink,
        "flex-basis" => style.flex_basis = src.flex_basis,
        "justify-content" => style.justify_content = src.justify_content,
        "align-items" => style.align_items = src.align_items,
        "align-self" => style.align_self = src.align_self,
        // Not inherited (§Grid §10.3, §Grid §10.5, §Flexbox §8.4), but copied
        // like every other known property: `revert` and `all: revert` replay the
        // lower origins through this table, and a property missing from it is a
        // property that cannot be reverted.
        "align-content" => style.align_content = src.align_content,
        "justify-items" => style.justify_items = src.justify_items,
        "justify-self" => style.justify_self = src.justify_self,
        // §Align §5.2, §6.3 and §7.3: each shorthand speaks for two slots, so
        // `revert` written under the name a page gave the shorthand has to
        // answer for both of them together. None of the three is in `KNOWN` —
        // the six slots they write are, and `all:` reaches them through those
        // alone, the rule the list is kept by.
        "place-content" => {
            style.align_content = src.align_content;
            style.justify_content = src.justify_content;
        }
        "place-items" => {
            style.align_items = src.align_items;
            style.justify_items = src.justify_items;
        }
        "place-self" => {
            style.align_self = src.align_self;
            style.justify_self = src.justify_self;
        }
        "gap" => style.gap = src.gap,
        "row-gap" => style.gap.0 = src.gap.0,
        "column-gap" => style.gap.1 = src.gap.1,
        // §Grid §7.4: the shorthand speaks for the two templates and the areas
        // together, so copying it copies what it set — both templates with the
        // names they wrote, and the areas.
        "grid-template" => {
            style.grid_template_rows = src.grid_template_rows.clone();
            style.grid_template_row_names = src.grid_template_row_names.clone();
            style.grid_template_columns = src.grid_template_columns.clone();
            style.grid_template_column_names = src.grid_template_column_names.clone();
            style.grid_template_areas = src.grid_template_areas.clone();
        }
        // Not inherited (§Grid §7.2), but copied like every other known property so
        // that `all: revert` and `revert` can put a template back. The line
        // names ride with the template they name.
        "grid-template-columns" => {
            style.grid_template_columns = src.grid_template_columns.clone();
            style.grid_template_column_names = src.grid_template_column_names.clone();
        }
        "grid-template-rows" => {
            style.grid_template_rows = src.grid_template_rows.clone();
            style.grid_template_row_names = src.grid_template_row_names.clone();
        }
        // §Grid §7.3: the named areas ride with the template that wrote them.
        "grid-template-areas" => style.grid_template_areas = src.grid_template_areas.clone(),
        // The placement longhands (§Grid §8.3) and the flow (§Grid §7.7), and the
        // shorthands that set them (§Grid §8.4) — copying a shorthand copies what
        // it set, and `all:` reaches them through the four longhands alone.
        "grid-row-start" => style.grid_row_start = src.grid_row_start.clone(),
        "grid-row-end" => style.grid_row_end = src.grid_row_end.clone(),
        "grid-column-start" => style.grid_column_start = src.grid_column_start.clone(),
        "grid-column-end" => style.grid_column_end = src.grid_column_end.clone(),
        "grid-auto-rows" => style.grid_auto_rows = src.grid_auto_rows.clone(),
        "grid-auto-columns" => style.grid_auto_columns = src.grid_auto_columns.clone(),
        "grid-auto-flow" => style.grid_auto_flow = src.grid_auto_flow,
        "grid-row" => {
            style.grid_row_start = src.grid_row_start.clone();
            style.grid_row_end = src.grid_row_end.clone();
        }
        "grid-column" => {
            style.grid_column_start = src.grid_column_start.clone();
            style.grid_column_end = src.grid_column_end.clone();
        }
        "grid-area" => {
            style.grid_row_start = src.grid_row_start.clone();
            style.grid_column_start = src.grid_column_start.clone();
            style.grid_row_end = src.grid_row_end.clone();
            style.grid_column_end = src.grid_column_end.clone();
        }
        _ => return false,
    }
    true
}

/// Copy one property — longhand or shorthand — out of `src`.
///
/// This is the public form of the internal `copy` helper, and the reason the
/// cascade can answer `revert`: it recomputes the style the lower origins would
/// have produced and asks for exactly the property `revert` names.
pub fn copy_property(style: &mut ComputedStyle, src: &ComputedStyle, name: &str) -> bool {
    if name == "all" {
        return copy_known(style, src);
    }
    copy(style, src, name)
}

/// Copy every property this engine knows, which is what `all: revert` means.
pub fn copy_known(style: &mut ComputedStyle, src: &ComputedStyle) -> bool {
    for name in KNOWN {
        copy(style, src, name);
    }
    true
}

/// Every property `all:` may reset — longhands, because resetting a shorthand
/// and resetting its longhands mean the same thing. The one exception is `background`
/// itself: the layers a `background` value stacked over the bottom one are reached by no
/// longhand of theirs, so `all:` has to name the shorthand to reset them with the rest.
const KNOWN: &[&str] = &[
    "display",
    "position",
    "top",
    "right",
    "bottom",
    "left",
    "z-index",
    "order",
    "float",
    "clear",
    "overflow-x",
    "overflow-y",
    "visibility",
    "opacity",
    "box-sizing",
    "width",
    "height",
    "min-width",
    "min-height",
    "max-width",
    "inline-size",
    "block-size",
    "min-inline-size",
    "max-inline-size",
    "min-block-size",
    "max-block-size",
    "padding-inline",
    "padding-inline-start",
    "padding-inline-end",
    "padding-block",
    "padding-block-start",
    "padding-block-end",
    "margin-inline",
    "margin-inline-start",
    "margin-inline-end",
    "margin-block",
    "margin-block-start",
    "margin-block-end",
    "inset-inline",
    "inset-inline-start",
    "inset-inline-end",
    "inset-block",
    "inset-block-start",
    "inset-block-end",
    "max-height",
    "aspect-ratio",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-top-style",
    "border-right-style",
    "border-bottom-style",
    "border-left-style",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
    "border-spacing",
    "border-collapse",
    "table-layout",
    "outline-width",
    "outline-style",
    "outline-color",
    "outline-offset",
    "color",
    "background",
    "background-color",
    "background-image",
    "background-repeat",
    "background-position",
    "background-size",
    "background-attachment",
    "background-origin",
    "background-clip",
    "box-shadow",
    "transform",
    "transform-origin",
    "cursor",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "line-height",
    "letter-spacing",
    "word-spacing",
    "text-align",
    "-webkit-line-clamp",
    "white-space",
    "overflow-wrap",
    "word-break",
    "hyphens",
    "text-indent",
    "text-decoration-line",
    "text-decoration-style",
    "text-decoration-color",
    "text-decoration-thickness",
    "text-decoration-skip-ink",
    "text-underline-offset",
    "text-shadow",
    "text-transform",
    "vertical-align",
    "list-style-type",
    "object-fit",
    "object-position",
    "flex-direction",
    "flex-wrap",
    "flex-flow",
    "flex-grow",
    "flex-shrink",
    "flex-basis",
    "justify-content",
    "align-items",
    "align-self",
    "align-content",
    "justify-items",
    "justify-self",
    "row-gap",
    "column-gap",
    "grid-template-columns",
    "grid-template-rows",
    "grid-template-areas",
    "grid-row-start",
    "grid-row-end",
    "grid-column-start",
    "grid-column-end",
    "grid-auto-rows",
    "grid-auto-columns",
    "grid-auto-flow",
];

// ---------------------------------------------------------------------------
// Value helpers
// ---------------------------------------------------------------------------

/// Look a keyword up and store it; false when the value is not that keyword.
fn kw_into<T: Copy>(t: &str, table: &[(&str, T)], set: impl FnOnce(T)) -> bool {
    match values::kw(t, table) {
        Some(v) => {
            set(v);
            true
        }
        None => false,
    }
}

fn len_into(ctx: &ValueCtx, t: &str, set: impl FnOnce(Length)) -> bool {
    match ctx.len(t) {
        Some(l) => {
            set(l);
            true
        }
        None => false,
    }
}

fn color_into(ctx: &ValueCtx, t: &str, set: impl FnOnce(Color)) -> bool {
    match ctx.color(t) {
        Some(c) => {
            set(c);
            true
        }
        None => false,
    }
}

/// One to four `<length-percentage>`s in the CSS shorthand order
/// (`top / right / bottom / left`, with the usual mirroring).
fn sides(ctx: &ValueCtx, t: &str, allow_auto: bool) -> Option<Sides> {
    let parts = values::split_ws(t);
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut vals = Vec::with_capacity(parts.len());
    for p in parts {
        // `split_ws` keeps `calc(10px + 5px)` in one piece.
        let l = ctx.len(p)?;
        if !allow_auto && matches!(l, Length::Auto) {
            return None;
        }
        vals.push(l);
    }
    Some(Sides::from_1_4(&vals))
}

/// `padding-inline: 1rem 2rem` — one to two lengths mirrored onto the pair of
/// sides the writing mode reads along its inline axis, start first and end
/// second. The engine wears a single writing mode, horizontal-tb left-to-right,
/// so the inline pair is left-right and the block pair top-bottom; a lone value
/// answers for both, the way every other box shorthand mirrors one.
fn inline_pair(ctx: &ValueCtx, t: &str, allow_auto: bool) -> Option<[Length; 2]> {
    let parts = values::split_ws(t);
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let mut vals = Vec::with_capacity(parts.len());
    for p in parts {
        let l = ctx.len(p)?;
        if !allow_auto && matches!(l, Length::Auto) {
            return None;
        }
        vals.push(l);
    }
    let second = vals.get(1).copied().unwrap_or(vals[0]);
    Some([vals[0], second])
}

/// `border-width: thin 2px` — one to four `<line-width>`s (a length or `thin`/`medium`/`thick`),
/// mirrored out to the four edges the way every other box shorthand does.
fn edge_widths(ctx: &ValueCtx, t: &str) -> Option<Widths> {
    let parts = values::split_ws(t);
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut widths = Vec::with_capacity(parts.len());
    for p in parts {
        // `split_ws` keeps `calc(1em + 2px)` in one piece.
        widths.push(line_width_len(ctx, p)?);
    }
    Some(Widths::from_1_4(&widths))
}

/// `thin`/`medium`/`thick`, the three keywords `<line-width>` accepts.
fn line_width(t: &str) -> Option<f32> {
    Some(match t {
        "thin" => 1.0,
        "medium" => MEDIUM,
        "thick" => 5.0,
        _ => return None,
    })
}

/// `medium`, and with it the initial `outline-width` — a width that paints nothing on
/// its own, since a ring needs a style before it needs a width.
const MEDIUM: f32 = 3.0;

/// Like [`len_into`] but rejects `auto`, which padding and borders forbid.
fn len_fixed_into(ctx: &ValueCtx, t: &str, set: impl FnOnce(Length)) -> bool {
    match ctx.len(t) {
        Some(l) if !matches!(l, Length::Auto) && !matches!(l, Length::Intrinsic(_)) => {
            set(l);
            true
        }
        _ => false,
    }
}

/// `16 / 9`, `1.5`, `ratio(16 / 9)` — one number is what the style stores.
fn parse_ratio(s: &str) -> Option<f32> {
    let s = s.trim();
    let s = if s.ends_with(')') {
        let inner = s.split_once('(')?.1;
        inner[..inner.rfind(')')?].trim()
    } else {
        s
    };
    match s.split_once('/') {
        Some((a, b)) => {
            let a = values::parse_float(a)?;
            let b = values::parse_float(b)?;
            if b == 0.0 {
                None
            } else {
                Some(a / b)
            }
        }
        None => values::parse_float(s),
    }
}

// ---------------------------------------------------------------------------
// Box generation and sizing
// ---------------------------------------------------------------------------

const DISPLAY: &[(&str, Display)] = &[
    ("none", Display::None),
    ("block", Display::Block),
    ("inline", Display::Inline),
    ("inline-block", Display::InlineBlock),
    ("flow-root", Display::FlowRoot),
    ("flex", Display::Flex),
    ("inline-flex", Display::InlineFlex),
    ("grid", Display::Grid),
    ("inline-grid", Display::InlineGrid),
    // The legacy `-webkit-box` used by line-clamped titles is a block-level
    // container in the pages this engine renders.
    ("-webkit-box", Display::Block),
    ("contents", Display::Contents),
    // `list-item` and the table family each generate their own box kind.
    ("list-item", Display::ListItem),
    ("table", Display::Table),
    // The three group displays differ from each other only in where their rows end up within the
    // table: the head's above the body's, the foot's below (§9.2.4). Table layout reads that
    // difference off the display, so the keywords keep their own variants.
    ("table-row-group", Display::TableRowGroup),
    ("table-header-group", Display::TableHeaderGroup),
    ("table-footer-group", Display::TableFooterGroup),
    ("table-row", Display::TableRow),
    ("table-cell", Display::TableCell),
];

const POSITION: &[(&str, Position)] = &[
    ("static", Position::Static),
    ("relative", Position::Relative),
    ("absolute", Position::Absolute),
    ("fixed", Position::Fixed),
    ("sticky", Position::Sticky),
];

const OVERFLOW: &[(&str, Overflow)] = &[
    ("visible", Overflow::Visible),
    ("hidden", Overflow::Hidden),
    ("scroll", Overflow::Scroll),
    ("auto", Overflow::Auto),
    ("clip", Overflow::Clip),
];

const FLOAT: &[(&str, Float)] = &[
    ("none", Float::None),
    ("left", Float::Left),
    ("right", Float::Right),
    ("inline-start", Float::InlineStart),
    ("inline-end", Float::InlineEnd),
];

const CLEAR: &[(&str, Clear)] = &[
    ("none", Clear::None),
    ("left", Clear::Left),
    ("right", Clear::Right),
    ("both", Clear::Both),
];

const VISIBILITY: &[(&str, Visibility)] = &[
    ("visible", Visibility::Visible),
    ("hidden", Visibility::Hidden),
    ("collapse", Visibility::Collapse),
];

const BOX_SIZING: &[(&str, BoxSizing)] = &[
    ("content-box", BoxSizing::ContentBox),
    ("border-box", BoxSizing::BorderBox),
];

/// §CSS21 §17.5.2: the two column algorithms, `auto` being the automatic one of §17.5.2.2 and
/// `fixed` the well-defined one of §17.5.2.1.
const TABLE_LAYOUT: &[(&str, TableLayout)] =
    &[("auto", TableLayout::Auto), ("fixed", TableLayout::Fixed)];

/// §CSS21 §17.6: the two border models. `separate` is §17.6.1, in which every box of the table
/// keeps its own border and `border-spacing` parts them; `collapse` is §17.6.2, in which the boxes
/// share the lines between them and the widest border offered to a line is drawn along it.
const BORDER_COLLAPSE: &[(&str, BorderCollapse)] = &[
    ("separate", BorderCollapse::Separate),
    ("collapse", BorderCollapse::Collapse),
];

const OBJECT_FIT: &[(&str, ObjectFit)] = &[
    ("fill", ObjectFit::Fill),
    ("contain", ObjectFit::Contain),
    ("cover", ObjectFit::Cover),
    ("none", ObjectFit::None),
    ("scale-down", ObjectFit::ScaleDown),
];

fn set_box(style: &mut ComputedStyle, name: &str, v: &str, ctx: &mut ValueCtx) -> Option<bool> {
    let k = v.to_ascii_lowercase();
    let t = k.trim();
    Some(match name {
        "display" => kw_into(t, DISPLAY, |d| style.display = d),
        "position" => kw_into(t, POSITION, |p| style.position = p),
        // `inset: 10px 0` — all four offsets at once, `auto` allowed (it is the
        // initial value of every one of them), with CSS's 1-to-4 mirroring.
        "inset" => match sides(ctx, t, true) {
            Some(new) => {
                style.inset = new;
                true
            }
            None => false,
        },
        // `auto` is a legal inset and the initial value of every offset.
        "top" => len_into(ctx, t, |l| style.inset.top = l),
        "right" => len_into(ctx, t, |l| style.inset.right = l),
        "bottom" => len_into(ctx, t, |l| style.inset.bottom = l),
        "left" => len_into(ctx, t, |l| style.inset.left = l),
        "inset-inline" => match inline_pair(ctx, t, true) {
            Some([start, end]) => {
                style.inset.left = start;
                style.inset.right = end;
                true
            }
            None => false,
        },
        "inset-inline-start" => len_into(ctx, t, |l| style.inset.left = l),
        "inset-inline-end" => len_into(ctx, t, |l| style.inset.right = l),
        "inset-block" => match inline_pair(ctx, t, true) {
            Some([start, end]) => {
                style.inset.top = start;
                style.inset.bottom = end;
                true
            }
            None => false,
        },
        "inset-block-start" => len_into(ctx, t, |l| style.inset.top = l),
        "inset-block-end" => len_into(ctx, t, |l| style.inset.bottom = l),
        "z-index" => match t {
            "auto" => {
                style.z_index = None;
                true
            }
            _ => match values::parse_int(t) {
                Some(z) => {
                    style.z_index = Some(z);
                    true
                }
                None => false,
            },
        },
        "order" => match values::parse_int(t) {
            Some(o) => {
                style.order = o;
                true
            }
            None => false,
        },
        "float" => kw_into(t, FLOAT, |f| style.float = f),
        "clear" => kw_into(t, CLEAR, |c| style.clear = c),
        "overflow" => {
            // `overflow: hidden auto` sets the two axes; one value sets both.
            let parts = values::split_ws(t);
            let x = match values::kw(parts[0], OVERFLOW) {
                Some(x) => x,
                None => return Some(false),
            };
            let y = match parts.get(1) {
                Some(second) => match values::kw(second, OVERFLOW) {
                    Some(y) => y,
                    None => return Some(false),
                },
                None => x,
            };
            style.overflow_x = x;
            style.overflow_y = y;
            true
        }
        "overflow-x" => kw_into(t, OVERFLOW, |o| style.overflow_x = o),
        "overflow-y" => kw_into(t, OVERFLOW, |o| style.overflow_y = o),
        "visibility" => kw_into(t, VISIBILITY, |o| style.visibility = o),
        "opacity" => match values::parse_fraction(t) {
            Some(o) => {
                style.opacity = o.clamp(0.0, 1.0);
                true
            }
            None => false,
        },
        "box-sizing" => kw_into(t, BOX_SIZING, |b| style.box_sizing = b),
        "width" => len_into(ctx, t, |l| style.width = l),
        "height" => len_into(ctx, t, |l| style.height = l),
        "min-width" => len_into(ctx, t, |l| style.min_width = l),
        "min-height" => len_into(ctx, t, |l| style.min_height = l),
        // `max-width: none` is the initial value and means "no limit", which
        // this engine stores as `auto`.
        "max-width" => len_into(ctx, kw_or(t, "none", "auto"), |l| style.max_width = l),
        "max-height" => len_into(ctx, kw_or(t, "none", "auto"), |l| style.max_height = l),
        // §6.6's logical sizes: the inline axis answers for the width and the
        // block axis for the height, in the one writing mode the engine wears.
        "inline-size" => len_into(ctx, t, |l| style.width = l),
        "block-size" => len_into(ctx, t, |l| style.height = l),
        "min-inline-size" => len_into(ctx, t, |l| style.min_width = l),
        "max-inline-size" => len_into(ctx, kw_or(t, "none", "auto"), |l| style.max_width = l),
        "min-block-size" => len_into(ctx, t, |l| style.min_height = l),
        "max-block-size" => len_into(ctx, kw_or(t, "none", "auto"), |l| style.max_height = l),
        "aspect-ratio" => {
            if t == "auto" {
                style.aspect_ratio = None;
                true
            } else {
                match parse_ratio(t) {
                    Some(r) => {
                        style.aspect_ratio = Some(r);
                        true
                    }
                    None => false,
                }
            }
        }
        "margin" => match sides(ctx, t, true) {
            Some(new) => {
                style.margin = new;
                true
            }
            None => false,
        },
        "margin-top" => len_into(ctx, t, |l| style.margin.top = l),
        "margin-right" => len_into(ctx, t, |l| style.margin.right = l),
        "margin-bottom" => len_into(ctx, t, |l| style.margin.bottom = l),
        "margin-left" => len_into(ctx, t, |l| style.margin.left = l),
        "margin-inline" => match inline_pair(ctx, t, true) {
            Some([start, end]) => {
                style.margin.left = start;
                style.margin.right = end;
                true
            }
            None => false,
        },
        "margin-inline-start" => len_into(ctx, t, |l| style.margin.left = l),
        "margin-inline-end" => len_into(ctx, t, |l| style.margin.right = l),
        "margin-block" => match inline_pair(ctx, t, true) {
            Some([start, end]) => {
                style.margin.top = start;
                style.margin.bottom = end;
                true
            }
            None => false,
        },
        "margin-block-start" => len_into(ctx, t, |l| style.margin.top = l),
        "margin-block-end" => len_into(ctx, t, |l| style.margin.bottom = l),
        // Padding takes no `auto` and no intrinsic keyword.
        "padding" => match sides(ctx, t, false) {
            Some(new) => {
                style.padding = new;
                true
            }
            None => false,
        },
        "padding-top" => len_fixed_into(ctx, t, |l| style.padding.top = l),
        "padding-right" => len_fixed_into(ctx, t, |l| style.padding.right = l),
        "padding-bottom" => len_fixed_into(ctx, t, |l| style.padding.bottom = l),
        "padding-left" => len_fixed_into(ctx, t, |l| style.padding.left = l),
        // §6.6's logical insets: this engine wears one writing mode, horizontal-tb
        // left-to-right, so the inline pair is left-right and the block pair
        // top-bottom, and these are the physical sides wearing a name that reads
        // along the writing mode instead of around the box.
        "padding-inline" => match inline_pair(ctx, t, false) {
            Some([start, end]) => {
                style.padding.left = start;
                style.padding.right = end;
                true
            }
            None => false,
        },
        "padding-inline-start" => len_fixed_into(ctx, t, |l| style.padding.left = l),
        "padding-inline-end" => len_fixed_into(ctx, t, |l| style.padding.right = l),
        "padding-block" => match inline_pair(ctx, t, false) {
            Some([start, end]) => {
                style.padding.top = start;
                style.padding.bottom = end;
                true
            }
            None => false,
        },
        "padding-block-start" => len_fixed_into(ctx, t, |l| style.padding.top = l),
        "padding-block-end" => len_fixed_into(ctx, t, |l| style.padding.bottom = l),
        _ => return None,
    })
}

/// Read `t` as `to` when it equals `from`, else as itself.
fn kw_or<'a>(t: &'a str, from: &str, to: &'a str) -> &'a str {
    if t == from {
        to
    } else {
        t
    }
}

// ---------------------------------------------------------------------------
// Borders
// ---------------------------------------------------------------------------

const BORDER_STYLE: &[(&str, BorderStyle)] = &[
    ("none", BorderStyle::None),
    ("hidden", BorderStyle::Hidden),
    ("solid", BorderStyle::Solid),
    ("dashed", BorderStyle::Dashed),
    ("dotted", BorderStyle::Dotted),
    ("double", BorderStyle::Double),
    ("groove", BorderStyle::Groove),
    ("ridge", BorderStyle::Ridge),
    ("inset", BorderStyle::Inset),
    ("outset", BorderStyle::Outset),
];

/// `[top, right, bottom, left]` indexes into a 1..4 value list, applying the
/// shorthand mirroring (`1px 2px` means top/bottom 1, left/right 2).
fn index_map(n: usize) -> [usize; 4] {
    match n {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        _ => [0, 1, 2, 3],
    }
}

fn edge_styles(t: &str) -> Option<[BorderStyle; 4]> {
    let parts = values::split_ws(t);
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut v = Vec::with_capacity(parts.len());
    for p in parts {
        v.push(values::kw(p, BORDER_STYLE)?);
    }
    let idx = index_map(v.len());
    Some([v[idx[0]], v[idx[1]], v[idx[2]], v[idx[3]]])
}

fn edge_colors(ctx: &ValueCtx, t: &str) -> Option<[Color; 4]> {
    let parts = values::split_ws(t);
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut v = Vec::with_capacity(parts.len());
    for p in parts {
        v.push(ctx.color(p)?);
    }
    let idx = index_map(v.len());
    Some([v[idx[0]], v[idx[1]], v[idx[2]], v[idx[3]]])
}

/// A `<line-width>` kept as a [`Length`]: the three keywords, or a `<length>` whose font-relative
/// terms wait for the font of the box the border is drawn round. `rem` and the viewport terms fold
/// here, the root's font and the window being settled before a declaration is applied. What is not
/// a length is refused: a percentage has no `<line-width>` to be a share of (§CSS-BG-3 §3.3), and
/// neither has `auto` or one of the intrinsic keywords.
fn line_width_len(ctx: &ValueCtx, t: &str) -> Option<Length> {
    if let Some(w) = line_width(t) {
        return Some(Length::Px(w));
    }
    let l = ctx.len(t)?;
    if matches!(
        l,
        Length::Rem(_) | Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_)
    ) {
        return Some(Length::Px(l.resolve(&ctx.resolve_ctx())?));
    }
    match l {
        Length::Px(_) | Length::Zero | Length::Em(_) | Length::Ex(_) | Length::Ch(_) => Some(l),
        Length::Calc { px, em, percent } if percent == 0.0 => {
            Some(Length::Calc { px, em, percent })
        }
        _ => None,
    }
}

/// A `<line-width>` — the three keywords or a length the box's own font has yet to be weighed by.
fn edge_into(ctx: &ValueCtx, t: &str, set: impl FnOnce(Length)) -> bool {
    match line_width_len(ctx, t) {
        Some(w) => {
            set(w);
            true
        }
        None => false,
    }
}

fn set_width(style: &mut ComputedStyle, side: usize, w: Length) {
    match side {
        0 => style.border_widths.top = w,
        1 => style.border_widths.right = w,
        2 => style.border_widths.bottom = w,
        _ => style.border_widths.left = w,
    }
}

/// The first `/`-free token of `10px / 20px`-style values.
fn first_token(t: &str) -> &str {
    t.split('/')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .next()
        .unwrap_or("")
}

/// `border-radius: 10px 0 / 20px`. The four corners are kept as the lengths the page wrote them
/// in, weighed later by the box's own font; a percentage (which needs the box's own size, a road
/// the declaration has no to it) is refused rather than guessed, as it always has been, and the
/// vertical half of an elliptical radius is dropped.
fn radii(ctx: &ValueCtx, t: &str) -> Option<Radii> {
    let horiz = t.split('/').next()?.trim();
    let parts = values::split_ws(horiz);
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut v = Vec::with_capacity(parts.len());
    for p in parts {
        v.push(rounding(ctx, p)?);
    }
    let idx = index_map(v.len());
    Some(Radii {
        tl: v[idx[0]],
        tr: v[idx[1]],
        br: v[idx[2]],
        bl: v[idx[3]],
    })
}

/// One `border-*-radius` longhand: a `<length>` kept the way [`rounding`] keeps it, into the one
/// corner the longhand names.
fn corner_into(ctx: &ValueCtx, t: &str, set: impl FnOnce(Length)) -> bool {
    match rounding(ctx, t) {
        Some(l) => {
            set(l);
            true
        }
        None => false,
    }
}

fn set_border(style: &mut ComputedStyle, name: &str, v: &str, ctx: &mut ValueCtx) -> Option<bool> {
    let k = v.to_ascii_lowercase();
    let t = k.trim();
    Some(match name {
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            return Some(border_shorthand(style, name, t, ctx))
        }
        "border-width" => match edge_widths(ctx, t) {
            Some(w) => {
                style.border_widths = w;
                true
            }
            None => false,
        },
        "border-top-width" => edge_into(ctx, t, |w| style.border_widths.top = w),
        "border-right-width" => edge_into(ctx, t, |w| style.border_widths.right = w),
        "border-bottom-width" => edge_into(ctx, t, |w| style.border_widths.bottom = w),
        "border-left-width" => edge_into(ctx, t, |w| style.border_widths.left = w),
        "border-style" => match edge_styles(t) {
            Some(s) => {
                style.border_styles = s;
                true
            }
            None => false,
        },
        "border-top-style" => kw_into(t, BORDER_STYLE, |s| style.border_styles[0] = s),
        "border-right-style" => kw_into(t, BORDER_STYLE, |s| style.border_styles[1] = s),
        "border-bottom-style" => kw_into(t, BORDER_STYLE, |s| style.border_styles[2] = s),
        "border-left-style" => kw_into(t, BORDER_STYLE, |s| style.border_styles[3] = s),
        "border-color" => match edge_colors(ctx, t) {
            Some(c) => {
                style.border_colors = c;
                true
            }
            None => false,
        },
        "border-top-color" => color_into(ctx, t, |c| style.border_colors[0] = c),
        "border-right-color" => color_into(ctx, t, |c| style.border_colors[1] = c),
        "border-bottom-color" => color_into(ctx, t, |c| style.border_colors[2] = c),
        "border-left-color" => color_into(ctx, t, |c| style.border_colors[3] = c),
        "border-radius" => match radii(ctx, t) {
            Some(r) => {
                style.radii = r;
                true
            }
            None => false,
        },
        "border-top-left-radius" => corner_into(ctx, first_token(t), |l| style.radii.tl = l),
        "border-top-right-radius" => corner_into(ctx, first_token(t), |l| style.radii.tr = l),
        "border-bottom-right-radius" => corner_into(ctx, first_token(t), |l| style.radii.br = l),
        "border-bottom-left-radius" => corner_into(ctx, first_token(t), |l| style.radii.bl = l),
        // The gap of the separated border model (§CSS21 §17.6.1) — the gap `border-collapse:
        // collapse` takes away again, which is the layout's business rather than this one's. One
        // length for both axes, or a horizontal and a vertical, and `<length>`s only: a percentage
        // of nothing means nothing here, which [`parting`] refuses along with any other share.
        "border-spacing" => {
            let parts = values::split_ws(t);
            if parts.is_empty() || parts.len() > 2 {
                return Some(false);
            }
            let x = match parting(ctx, parts[0]) {
                Some(x) => x,
                None => return Some(false),
            };
            let y = match parts.get(1) {
                Some(second) => match parting(ctx, second) {
                    Some(y) => y,
                    None => return Some(false),
                },
                None => x,
            };
            // A negative gap is a real distance the page wrote and travels whole; the layout is
            // where it is read as no gap rather than an overlap, a font's business a `calc`'s
            // sign makes it in any case.
            style.border_spacing_x = x;
            style.border_spacing_y = y;
            true
        }
        // Which of §CSS21 §17.5.2's two column algorithms the table is laid out by. Two keywords
        // and nothing else; the section asks for a width on the table before `fixed` means
        // anything, which is the layout's business rather than the parser's.
        "table-layout" => kw_into(t, TABLE_LAYOUT, |l| style.table_layout = l),
        // Which of §CSS21 §17.6's two border models the table follows. Two keywords and nothing
        // else; what the model does to the table's spacing, padding and borders is §17.6.2's and
        // the layout's, not the value's.
        "border-collapse" => kw_into(t, BORDER_COLLAPSE, |c| style.border_collapse = c),
        // ---- outline ----
        // The border that takes no room, so one value of each rather than four edges, and
        // `outline-offset` beside them — which `border` has no need of, a border being
        // where the box already is (§CSS-UI-4 §3.1).
        "outline" => return Some(outline_shorthand(style, t, ctx)),
        "outline-width" => edge_into(ctx, t, |w| style.outline_width = w),
        "outline-style" => kw_into(t, BORDER_STYLE, |s| style.outline_style = s),
        "outline-color" => color_into(ctx, t, |c| style.outline_color = Some(c)),
        "outline-offset" => match offsetting(ctx, t) {
            Some(l) => {
                style.outline_offset = l;
                true
            }
            None => false,
        },
        _ => return None,
    })
}

/// `border: 1px solid red` — width, style and colour in any order, each optional
/// (`border: 2px` and `border: solid` are both valid CSS).
fn border_shorthand(style: &mut ComputedStyle, name: &str, t: &str, ctx: &ValueCtx) -> bool {
    if t == "none" || t == "hidden" {
        // Nothing to paint, and no layout contribution either: a border that
        // cannot be seen must not take up room, which is what users observe.
        for i in 0..4 {
            style.border_styles[i] = if t == "none" {
                BorderStyle::None
            } else {
                BorderStyle::Hidden
            };
            set_width(style, i, Length::Zero);
            style.border_colors[i] = ctx.current_color;
        }
        return true;
    }
    let edges: &[usize] = match name {
        "border" => &[0, 1, 2, 3],
        "border-top" => &[0],
        "border-right" => &[1],
        "border-bottom" => &[2],
        _ => &[3],
    };
    let parts = values::split_ws(t);
    if parts.is_empty() {
        return false;
    }
    for tok in parts {
        if let Some(s) = values::kw(tok, BORDER_STYLE) {
            for i in edges {
                style.border_styles[*i] = s;
            }
            continue;
        }
        if let Some(c) = ctx.color(tok) {
            for i in edges {
                style.border_colors[*i] = c;
            }
            continue;
        }
        match line_width_len(ctx, tok) {
            Some(w) => {
                for i in edges {
                    set_width(style, *i, w);
                }
            }
            // A token that is none of the three makes the whole declaration
            // invalid, so nothing half-applied survives.
            None => return false,
        }
    }
    true
}

/// `outline: 2px dashed red` — width, style and colour in any order, each optional,
/// exactly as `border` takes them.
///
/// Two things set it apart. It resets the two longhands it does not mention
/// (§CSS-UI-4 §3.1): a border's width is a thing the layout has already spent by the time
/// a second declaration arrives, while an outline's is only ever a painting instruction,
/// so carrying a stale one over costs nothing but a ring of the wrong weight. And it says
/// nothing about `outline-offset`, which is not part of the shorthand and stays where the
/// page put it.
fn outline_shorthand(style: &mut ComputedStyle, t: &str, ctx: &ValueCtx) -> bool {
    if t == "none" {
        // No ring whatever the width, and the two longhands the shorthand owns go back to
        // where CSS starts out — `medium` and `currentColor`, neither of which paints.
        style.outline_style = BorderStyle::None;
        style.outline_width = Length::Px(MEDIUM);
        style.outline_color = None;
        return true;
    }
    let mut width: Option<Length> = None;
    let mut line: Option<BorderStyle> = None;
    let mut color: Option<Color> = None;
    for tok in values::split_ws(t) {
        if let Some(s) = values::kw(tok, BORDER_STYLE) {
            line = Some(s);
        } else if let Some(c) = ctx.color(tok) {
            color = Some(c);
        } else if let Some(w) = line_width_len(ctx, tok) {
            width = Some(w);
        } else {
            // A token that is none of the three invalidates the whole declaration, so
            // nothing half-applied survives — the same rule `border` shorthands follow.
            return false;
        }
    }
    if line.is_none() && width.is_none() && color.is_none() {
        return false;
    }
    style.outline_width = width.unwrap_or(Length::Px(MEDIUM));
    style.outline_style = line.unwrap_or(BorderStyle::None);
    style.outline_color = color;
    true
}

// ---------------------------------------------------------------------------
// Paint: colour, background, shadow, transform
// ---------------------------------------------------------------------------

/// `background-attachment`: the three areas a background picture is pinned to, and the one of them
/// that is not the box it belongs to (§CSS-BG-3 §2.5).
const BG_ATTACHMENT: &[(&str, BgAttachment)] = &[
    ("scroll", BgAttachment::Scroll),
    ("fixed", BgAttachment::Fixed),
    ("local", BgAttachment::Local),
];

/// The three boxes a background is measured against and painted to — the `<visual-box>` both
/// `background-origin` and `background-clip` are written with (§CSS-BG-3 §2.7, §2.8). These three
/// are `background-origin`'s whole vocabulary: it asks which rect to measure a picture from, and a
/// rect is what all three are.
const BG_BOX: &[(&str, BgBox)] = &[
    ("border-box", BgBox::BorderBox),
    ("padding-box", BgBox::PaddingBox),
    ("content-box", BgBox::ContentBox),
];

/// The same three, and `background-clip`'s own fourth word (§CSS-BG-3 §2.7): `text`, which cuts the
/// background to the shape of the letters lying over the box rather than to any edge of it. It is
/// the one clip here that names no rect, which is why `background-origin` above has no use for it
/// and why `background-origin: text` is as much no value as `background-origin: 3px`.
const BG_CLIP: &[(&str, BgBox)] = &[
    ("border-box", BgBox::BorderBox),
    ("padding-box", BgBox::PaddingBox),
    ("content-box", BgBox::ContentBox),
    ("text", BgBox::Text),
];

const CURSOR: &[(&str, Cursor)] = &[
    ("auto", Cursor::Default),
    ("default", Cursor::Default),
    ("cell", Cursor::Default),
    ("crosshair", Cursor::Default),
    ("help", Cursor::Default),
    ("wait", Cursor::Default),
    ("progress", Cursor::Default),
    ("pointer", Cursor::Pointer),
    ("hand", Cursor::Pointer),
    ("context-menu", Cursor::Pointer),
    ("copy", Cursor::Pointer),
    ("link", Cursor::Pointer),
    ("alias", Cursor::Pointer),
    ("text", Cursor::Text),
    ("vertical-text", Cursor::Text),
    ("move", Cursor::Move),
    ("grab", Cursor::Move),
    ("grabbing", Cursor::Move),
    ("all-scroll", Cursor::Move),
    ("not-allowed", Cursor::NotAllowed),
    ("no-drop", Cursor::NotAllowed),
];

fn set_paint(style: &mut ComputedStyle, name: &str, v: &str, ctx: &mut ValueCtx) -> Option<bool> {
    let k = v.to_ascii_lowercase();
    let t = k.trim();
    Some(match name {
        "color" => color_into(ctx, t, |c| style.color = c),
        "background-color" => color_into(ctx, t, |c| style.background_color = c),
        "background-image" => {
            if t == "none" {
                style.background_image = None;
                true
            } else {
                match parse_bg_image(v, ctx) {
                    Some(img) => {
                        style.background_image = Some(img);
                        true
                    }
                    None => false,
                }
            }
        }
        "background-repeat" => {
            let parts = values::split_ws(t);
            // One `<repeat-style>` and nothing beside it: one keyword both axes take, one
            // keyword per axis, or one of the two that name a single axis and leave the other
            // at `repeat`.
            match repeat_style(&parts) {
                Some((wide, rep)) if wide == parts.len() => {
                    style.background_repeat = rep;
                    true
                }
                // A third token, or one that names no axis: `repeat-x repeat-y` between them
                // spells both and CSS lets neither stand behind the other.
                _ => false,
            }
        }
        "background-attachment" => kw_into(t, BG_ATTACHMENT, |a| style.background_attachment = a),
        // The two boxes a background works between: the one its copies are counted against, and the
        // one it is painted to before it is cut. The same three words, asking two questions.
        "background-origin" => kw_into(t, BG_BOX, |a| style.background_origin = a),
        // `text` is this property's own fourth word and not the other one's, which is the whole
        // difference between the two lists beside it.
        "background-clip" => kw_into(t, BG_CLIP, |a| style.background_clip = a),
        "background" => return Some(background(style, v, ctx)),
        "box-shadow" => {
            if t == "none" {
                style.box_shadow.clear();
                true
            } else {
                match box_shadows(v, ctx) {
                    Some(s) => {
                        style.box_shadow = s;
                        true
                    }
                    None => false,
                }
            }
        }
        // The same shape a box shadow is, minus the two things a box shadow can do to an edge: a copy
        // of letters has no edge to spread and none to turn inward, and `inset` is refused with the
        // fourth length beside it (§CSS-TEXT-DECOR-3 §4).
        "text-shadow" => {
            if t == "none" {
                style.text_shadow.clear();
                true
            } else {
                match text_shadows(v, ctx) {
                    Some(s) => {
                        style.text_shadow = s;
                        true
                    }
                    None => false,
                }
            }
        }
        "transform" => {
            if t == "none" {
                style.transform = None;
                true
            } else {
                match transform(v, ctx) {
                    Some(m) => {
                        style.transform = Some(m);
                        true
                    }
                    None => false,
                }
            }
        }
        // The point a transform is measured from: the `<position>` next door, settled
        // by the same arithmetic, with negatives allowed and the share a question for
        // whoever has the box.
        "transform-origin" => return Some(transform_origin(style, v, ctx)),
        "cursor" => kw_into(t, CURSOR, |c| style.cursor = c),
        // Which of these keywords `object-fit` takes. Where the kept part of the
        // picture then sits is a whole `<position>` of its own, next door.
        "object-fit" => kw_into(t, OBJECT_FIT, |f| style.object_fit = f),
        "object-position" => return Some(object_position(style, v, ctx)),
        "background-position" => return Some(background_position(style, v, ctx)),
        "background-size" => return Some(background_size(style, v, ctx)),
        _ => return None,
    })
}

/// Whether a `<position>`'s distances may be negative — see [`position`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Negative {
    No,
    Yes,
}

/// `object-position: left 10px top 20%` — the two axes the kept part of a picture is
/// pinned along (§CSS-IMAGES-3 §4.6).
fn object_position(style: &mut ComputedStyle, raw: &str, ctx: &ValueCtx) -> bool {
    let parts = values::split_ws(raw.trim());
    match position(&parts, ctx, Negative::No) {
        Some(at) => {
            style.object_position = at;
            true
        }
        None => false,
    }
}

/// `background-position: right 10px` — where in the box the first copy of a background
/// picture goes, and therefore where the tiling is anchored (§CSS-BG-3 §2.6).
///
/// The value is a `<position>`, which is to say the same grammar `object-position` is
/// written in and the same arithmetic that settles it. The one difference is that a
/// wallpaper is not the box's own content and is quite allowed to hang over its edge, so
/// a distance here may be negative where an `<img>`'s may not.
fn background_position(style: &mut ComputedStyle, raw: &str, ctx: &ValueCtx) -> bool {
    let parts = values::split_ws(raw.trim());
    match position(&parts, ctx, Negative::Yes) {
        Some(at) => {
            style.background_position = at;
            true
        }
        None => false,
    }
}

/// `background-size: 50% 20px` — how big one copy of a background picture is drawn, and
/// therefore how far apart its neighbours stand (§CSS-BG-3 §2.9).
fn background_size(style: &mut ComputedStyle, raw: &str, ctx: &ValueCtx) -> bool {
    let parts = values::split_ws(raw.trim());
    match bg_size_value(&parts, ctx) {
        Some(size) => {
            style.background_size = size;
            true
        }
        None => false,
    }
}

/// The `<bg-size>` both `background-size` and the shorthand read (§CSS-BG-3 §2.9): `cover`,
/// `contain`, or one or two of `auto` and `<length-percentage>`.
///
/// A second value nobody wrote is `auto`, which is what makes one token a whole value and
/// `background-size: 100px` a width with the picture's own ratio hanging off it. A pair of
/// `auto` comes back as [`BgSize::Auto`] rather than as a pair of nothing, because the initial
/// value already has a spelling and two of them is one more than a test needs to know.
fn bg_size_value(toks: &[&str], ctx: &ValueCtx) -> Option<BgSize> {
    if toks.is_empty() || toks.len() > 2 {
        return None;
    }
    // The two keywords that ask for the picture's own ratio instead of a distance are whole
    // values and never one axis of a pair: `cover 20px` is a size nobody writes.
    if toks.len() == 1 {
        match toks[0].to_ascii_lowercase().as_str() {
            "cover" => return Some(BgSize::Fit(ObjectFit::Cover)),
            "contain" => return Some(BgSize::Fit(ObjectFit::Contain)),
            _ => {}
        }
    }
    // The distances are the same `<length-percentage>` a `<position>` takes, and just as
    // unwilling to go below zero — what differs is what a percentage of one is a share *of*,
    // which is a question for whoever has the positioning area.
    let mut sides: [Option<AxisOffset>; 2] = [None, None];
    for (axis, tok) in sides.iter_mut().zip(toks) {
        let low = tok.to_ascii_lowercase();
        *axis = if low == "auto" {
            None
        } else {
            Some(axis_offset(&low, ctx, Negative::No)?)
        };
    }
    if sides[0].is_none() && sides[1].is_none() {
        return Some(BgSize::Auto);
    }
    Some(BgSize::Sides {
        w: sides[0],
        h: sides[1],
    })
}

/// The `<position>` both of those are written in (§CSS-VALUES-3 §7.3).
///
/// The grammar's one trick is that a length belongs to the side keyword *in front of*
/// it rather than to whichever axis it happens to land on, so a keyword has to read the
/// token behind it before either axis can settle: `left 10px` is ten across, `top 10px`
/// is ten down, and `center 10px` is ten down too because `center` is not an edge a
/// distance can be measured from and so has already spent itself on the x axis. An axis
/// the value never speaks for is the middle of the box, which is what makes a lone
/// `bottom` mean centred across and pinned down.
fn position(parts: &[&str], ctx: &ValueCtx, negative: Negative) -> Option<ObjectPosition> {
    if parts.is_empty() {
        return None;
    }
    // The two axes in the order `ObjectPosition` keeps them: x, then y.
    let mut axis: [Option<PositionAxis>; 2] = [None, None];
    let mut i = 0;
    while i < parts.len() {
        let tok = parts[i].to_ascii_lowercase();
        // Which edge the keyword pins to and which axis it speaks for — `center` is the
        // middle of the one still open, since a page writing it alone has one in mind.
        let (pin, side) = match tok.as_str() {
            "left" => (Pin::Start, Some(true)),
            "right" => (Pin::End, Some(true)),
            "top" => (Pin::Start, Some(false)),
            "bottom" => (Pin::End, Some(false)),
            "center" => (Pin::Center, None),
            _ => {
                // A lone `<length-percentage>`, measured in from the start edge of the
                // first axis the value has not settled.
                let off = axis_offset(&tok, ctx, negative)?;
                let open = axis.iter().position(Option::is_none)?;
                axis[open] = Some(PositionAxis {
                    pin: Pin::Start,
                    off: Some(off),
                });
                i += 1;
                continue;
            }
        };
        // The distance a side keyword may carry, which is its own axis's and not a
        // second value for the other one. A keyword that cannot take one — or whose
        // next token turns out to be another keyword — simply takes nothing.
        let off = match side {
            Some(_) => parts
                .get(i + 1)
                .and_then(|next| axis_offset(next, ctx, negative)),
            None => None,
        };
        let at = match side {
            Some(horizontal) => usize::from(!horizontal),
            // The middle of whichever axis is still open — and if both are settled,
            // there is no middle left to be named.
            None => axis.iter().position(Option::is_none)?,
        };
        if axis[at].is_some() {
            // `left right` says which edge twice over and which edge never.
            return None;
        }
        axis[at] = Some(PositionAxis { pin, off });
        i += if off.is_some() { 2 } else { 1 };
    }
    Some(ObjectPosition {
        // An axis the value never spoke for is the middle of the box.
        x: axis[0].unwrap_or_default(),
        y: axis[1].unwrap_or_default(),
    })
}

/// One `<length-percentage>` of a `<position>`. Pixels, `rem` and the viewport units have their
/// value where the declaration is applied, since the root's font and the window are both settled
/// by then — but an `em` does not, the cascade having still to settle the font of the element the
/// value lands on, and a percentage does not either, because what it is a share of is the room the
/// picture leaves over rather than the box. Both therefore travel to the painter, which is the one
/// that has the box's font and that room both (§CSS-IMAGES-3 §4.6). Whether a
/// negative one is a value at all is the property's business, not the unit's, and
/// `background-position` says yes where `object-position` says no.
fn axis_offset(raw: &str, ctx: &ValueCtx, negative: Negative) -> Option<AxisOffset> {
    let signed = negative == Negative::Yes;
    // A property that forbids negatives forbids every term of a sum, not merely their total: the
    // total of a sum with an `em` in it cannot be known before the font is, and an offset that
    // went below zero would pull a picture pinned to the far edge past the near one — which the
    // painter is written never to have to consider.
    let kept = |px: f32, em: f32, share: f32| {
        (signed || (px >= 0.0 && em >= 0.0 && share >= 0.0)).then_some(AxisOffset { px, em, share })
    };
    let l = ctx.len(raw)?;
    // `rem` and the viewport units are the two terms that do have their value here: the root's
    // font and the window are both settled before a declaration is applied, so these fold and
    // need no slot of their own.
    if matches!(
        l,
        Length::Rem(_) | Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_)
    ) {
        return kept(l.resolve(&ctx.resolve_ctx())?, 0.0, 0.0);
    }
    match l {
        Length::Percent(p) => kept(0.0, 0.0, p),
        Length::Em(v) => kept(0.0, v, 0.0),
        // `ex` and `ch` are half an `em` to [`Length::resolve`], so they join the slot that is
        // measured by the same font rather than being folded by a font still being written.
        Length::Ex(v) | Length::Ch(v) => kept(0.0, v * 0.5, 0.0),
        Length::Calc { px, em, percent } => kept(px, em, percent),
        Length::Zero => kept(0.0, 0.0, 0.0),
        Length::Px(v) => kept(v, 0.0, 0.0),
        _ => None,
    }
}

/// `background: #fff url(x.png) no-repeat center / cover`.
///
/// The position and the size are both kept: one puts the first copy, the other says how big a
/// copy is and how far apart they stand. The repeat is kept as well, and once: a layer carrying
/// two of them is thrown away whole, which is what CSS does with it — and the attachment the same
/// way, since a layer pinned to two things at once is no layer either. A box is kept too, and up to
/// two of them: the first is the origin the copies are counted against and the clip they are cut
/// back to both at once, and a second says what to clip to rather than what to count against. A
/// third is a value CSS does not have, and throws the layer.
///
/// What a shorthand says is the whole of a layer, and everything it does not say is that part's
/// initial value over again (§CSS-BG-3 §2.10): a `background: red` also says `background-image:
/// none`, `background-repeat: repeat`, `background-position: 0% 0%` and `background-size: auto`. So
/// a page that writes `background-size: cover` and then `background: url(a.png)` gets a picture at
/// the file's own size, and one that paints a colour over a wallpaper loses the wallpaper — which
/// is what a browser does, and what a page writing the two means by it. `background: none` was the
/// one value that already worked this way, and is now simply the case of a value naming nothing.
///
/// Commas make a stack of layers, topmost first, and every one of them is read: the last goes on
/// the style where a single layer has always gone, since that is the layer the longhands reach and
/// the one the colour belongs to, and the rest go on over it in [`ComputedStyle::background_over`],
/// in the order the page listed them. One layer is what nearly every page writes, and is the case
/// none of this changes; two are what a page means when it wants a picture over a picture. A layer
/// this engine cannot read takes the whole declaration with it, the way a second `<repeat-style>`
/// inside one layer has always taken the value.
///
/// The stack is therefore built beside the style and handed over once every layer has been read,
/// which is also what keeps a bad value from costing the parts before it: a `background` that turns
/// out to be no value at all leaves the style as it was rather than half a layer down. `outline`
/// has reset this way all along; `border` has not, because a border's widths are measurements the
/// layout has spent by the time a second declaration arrives, and an outline's are not.
fn background(style: &mut ComputedStyle, raw: &str, ctx: &ValueCtx) -> bool {
    // The commas separate layers and are nothing else: `split_top` minds the parentheses, so a
    // `url(…)` with a comma in its address is one picture and no new layer. An empty piece between
    // two of them is let go the way `box-shadow` has always let one go, since a page that wrote
    // `background: red,` meant the layer it wrote and no second one beside it.
    let mut stack: Vec<BgLayer> = Vec::new();
    // The colour and which layer of the list carried it. CSS's grammar gives a colour to the last
    // layer and to none before it — its `<final-bg-layer>` — and what that colour fills is the area
    // under every picture in the stack rather than the layer it was written on, which is why it
    // waits beside the stack instead of riding inside a [`BgLayer`].
    let mut colour: Option<(usize, Color)> = None;
    for text in values::split_top(raw, ',') {
        let Some((layer, painted)) = bg_layer(text, ctx) else {
            return false;
        };
        if let Some(c) = painted {
            colour = Some((stack.len(), c));
        }
        stack.push(layer);
    }
    // The last of the list is the bottom of the stack: the layer seen through all the others, and
    // the one the seven fields hold. A value that named no layer at all is no value, which is what
    // a page writing `background:` and nothing after the colon is left with.
    let Some(bottom) = stack.pop() else {
        return false;
    };
    // Popping leaves the bottom layer's own index behind as the list's length, so this is the
    // question of whether the colour arrived on the one layer allowed to carry it.
    if colour.is_some_and(|(layer, _)| layer != stack.len()) {
        return false;
    }
    style.background_color = colour.map_or(Color::TRANSPARENT, |(_, c)| c);
    style.background_image = bottom.image;
    style.background_repeat = bottom.repeat;
    style.background_position = bottom.position;
    style.background_size = bottom.size;
    style.background_attachment = bottom.attachment;
    style.background_origin = bottom.origin;
    style.background_clip = bottom.clip;
    // What is left is everything written over that bottom layer, still topmost first — the order
    // the page listed them in and a reader sees them, and the reverse of how they are painted.
    style.background_over = stack;
    true
}

/// One layer of a `background` value: what stands between two of its commas or, a value with no
/// comma in it being a stack of one, the whole of the value. Every part a layer can name is read in
/// whatever order the page wrote them in and kept in a [`BgLayer`] beside the style, which this
/// touches and writes nothing of.
///
/// The `/` between a position and a size means the same glued (`center/cover`) or spaced
/// (`center / cover`), so it is given room of its own before the tokens are read — `split_top`
/// minds the parentheses again, so the slashes a URL carries inside its `url(…)` are none of its
/// business.
///
/// `None` is a layer this engine has no reading of, and a value carrying one is no value: the whole
/// declaration goes, not the layer alone. The colour comes back beside the layer rather than inside
/// it, since which layer of a stack may carry one is a question only the stack can answer.
fn bg_layer(text: &str, ctx: &ValueCtx) -> Option<(BgLayer, Option<Color>)> {
    let mut layer = BgLayer::initial();
    let mut colour: Option<Color> = None;
    let text = values::split_top(text, '/').join(" / ");
    let toks = values::split_ws(&text);
    let mut recognised = false;
    // Whether this layer's `<position>` has had its turn and whether the `/` after it has
    // been passed, both of which matter because the same `<length-percentage>` is a place on
    // one side of that slash and a size on the other: `center / 50%` asks for the middle of
    // the box and then a picture half as wide as it, and the `50%` is no second place.
    // `<repeat-style>`, `<attachment>` and `<box>` are the third, fourth and fifth parts of one:
    // The first two are read once each: a layer that turns up with two of either is not a layer at
    // all. Two box tokens go in a pair — origin, then clip — so a third is the one that is not a
    // layer, `text` counting toward the two even though it fills the clip's slot alone.
    let (mut placed, mut past_slash, mut sizes, mut repeated, mut attached, mut boxed, mut cut) =
        (false, false, 2usize, false, false, 0u8, false);
    // The size tokens, kept as they arrive because a pair means something neither half does
    // on its own — `50% auto` is a width and the picture's ratio, not two separate answers.
    let mut sized: [&str; 2] = ["", ""];
    let mut nsized = 0usize;
    let mut i = 0;
    while i < toks.len() {
        let tok = toks[i];
        let low = tok.to_ascii_lowercase();
        if !placed {
            if let Some((wide, at)) = leading_position(&toks[i..], ctx) {
                layer.position = at;
                placed = true;
                i += wide;
                recognised = true;
                continue;
            }
            // Not a position, then, and on to the single-token grammars below. Among them
            // are the size keywords arriving with no slash to hang them on — `background:
            // cover` — which is not a size CSS recognizes and so is let through as the word
            // it is rather than read as a size the declaration never arranged to carry.
        } else if past_slash && sizes > 0 {
            // The size, which says how big each copy is drawn and how far apart its
            // neighbours stand. The pair is settled as it arrives, so `center / cover` lands
            // on the first token and `center / 50% 20px` on the second; a pair that turns out
            // to mean nothing — `cover 20px` — leaves the first answer standing rather than
            // losing both.
            if matches!(low.as_str(), "auto" | "cover" | "contain")
                || axis_offset(&low, ctx, Negative::No).is_some()
            {
                sized[nsized] = tok;
                nsized += 1;
                sizes -= 1;
                if let Some(size) = bg_size_value(&sized[..nsized], ctx) {
                    layer.size = size;
                }
                i += 1;
                recognised = true;
                continue;
            }
        } else if low == "/" {
            past_slash = true;
            i += 1;
            recognised = true;
            continue;
        }
        if low == "none" {
            layer.image = None;
        } else if let Some(img) = bg_url(tok, ctx) {
            layer.image = Some(img);
        } else if low.starts_with("linear-gradient(") {
            layer.image = Some(parse_gradient(tok, ctx)?);
        } else if is_repeat_word(&low) {
            // What each axis does with the copies it is handed. Two tokens when the axes were
            // answered apart — `repeat round` — and one when they were not, `repeat-x` naming
            // both axes from a single word. The token behind is read as an axis and as nothing
            // else: `repeat center` is a repeat and a position, which is why this cannot simply
            // take two wherever it feels like it.
            match repeat_style(&toks[i..]) {
                Some((wide, rep)) if !repeated => {
                    layer.repeat = rep;
                    repeated = true;
                    i += wide;
                    recognised = true;
                    continue;
                }
                // One `<repeat-style>` to a layer is what makes a layer one: a second, or a
                // `repeat-x` with an axis written behind it, is a value CSS does not have.
                _ => return None,
            }
        } else if let Some(a) = values::kw(&low, BG_ATTACHMENT) {
            // What the copies are anchored to, and one of them to a layer: `fixed scroll` between
            // them names two things for one picture to stand still for, and CSS has no such value.
            if attached {
                return None;
            }
            layer.attachment = a;
            attached = true;
        } else if let Some(c) = ctx.color(tok) {
            colour = Some(c);
        } else if let Some(b) = values::kw(&low, BG_CLIP) {
            // `<visual-box>`, and the fourth word only a clip may take. A layer has room for two box
            // tokens, `text` counting as one of them; the first `<visual-box>` is the origin the
            // copies are counted from and the clip they are cut back to both at once, and a second,
            // coming after the origin that filled, is read as the clip alone.
            //
            // `text` fills the clip slot and nothing else: it names no rect, so it cannot fill the
            // origin's, and a `<visual-box>` arriving beside it still says where the copies are
            // counted from — `content-box text` and `text content-box` are one background written
            // twice. A second `text`, or a box word left with nothing but a clip already spoken for,
            // is a value CSS does not have, and a value it does not have drops the layer whole.
            if boxed + cut as u8 >= 2 {
                return None;
            }
            if b.is_text() {
                if cut {
                    return None;
                }
                layer.clip = BgBox::Text;
                cut = true;
            } else if boxed == 0 {
                layer.origin = b;
                if !cut {
                    layer.clip = b;
                }
                boxed += 1;
            } else if cut {
                return None;
            } else {
                layer.clip = b;
                boxed += 1;
            }
        } else if matches!(
            low.as_str(),
            "top" | "bottom" | "left" | "right" | "center" | "cover" | "contain" | "auto" | "/"
        ) {
            // A position or size this loop has already spent or talked itself out of: read off the
            // value, and off the declaration's back.
        } else {
            return None;
        }
        recognised = true;
        i += 1;
    }
    // A layer that recognised no token is no layer: the empty stretch of a value between two of its
    // commas, or a value made of a word this grammar has no part for. `None` from here costs the
    // whole declaration, the layers read before it included — a stack with a layer missing from it
    // is not the stack the page described, and painting the layers that were readable would be
    // painting a background nobody asked for.
    recognised.then_some((layer, colour))
}

/// The `<position>` a `background` shorthand's tokens open with, and how many of them it
/// took (§CSS-BG-3 §2.6).
///
/// Longest first, because a position is between one and four tokens long and the tokens
/// behind it belong to other properties: `center no-repeat` is a position and a repeat, and
/// taking three tokens would read a `no-repeat` that is not there. A value that parses as
/// nothing — `red`, `url(a.png)`, `fixed` — is not a position at all, which is how the
/// shorthand tells the two apart without a keyword list of its own.
fn leading_position(toks: &[&str], ctx: &ValueCtx) -> Option<(usize, ObjectPosition)> {
    for wide in (1..=toks.len().min(4)).rev() {
        if let Some(at) = position(&toks[..wide], ctx, Negative::Yes) {
            return Some((wide, at));
        }
    }
    None
}

/// One axis of a `<repeat-style>`: the keywords that can hold an axis of a pair, which is not
/// every keyword the property takes (§CSS-BG-3 §2.4).
fn repeat_axis(word: &str) -> Option<RepeatAxis> {
    match word {
        "repeat" => Some(RepeatAxis::Repeat),
        "no-repeat" => Some(RepeatAxis::NoRepeat),
        "space" => Some(RepeatAxis::Space),
        "round" => Some(RepeatAxis::Round),
        _ => None,
    }
}

/// Whether a token is a repeat keyword at all, pair-worthy or not — how the shorthand knows a
/// second one has arrived, and that the layer with two of them is not a layer.
fn is_repeat_word(word: &str) -> bool {
    repeat_axis(word).is_some() || matches!(word, "repeat-x" | "repeat-y")
}

/// The `<repeat-style>` a value opens with, and how many of its tokens that took
/// (§CSS-BG-3 §2.4): one keyword both axes take, one keyword for each axis, or one of the two
/// keywords that name a single axis and leave the other at `repeat`.
///
/// `repeat-x` and `repeat-y` are one token and never one axis of a pair: they each name both
/// axes between them, so neither can stand behind the other, nor behind a second copy of itself.
/// That is why the pair is read from the keywords that hold one axis rather than from all six
/// that name one — and why a value that opens with one of the two answers with one token, leaving
/// whatever stands behind it for the caller to find wanting.
///
/// A second axis nobody wrote is the first over again, which is what makes a lone `space` the
/// tiling `space space` and `repeat-x` not the tiling `repeat repeat`.
fn repeat_style(toks: &[&str]) -> Option<(usize, BgRepeat)> {
    let low = toks.first()?.to_ascii_lowercase();
    if low == "repeat-x" {
        return Some((1, BgRepeat::X));
    } else if low == "repeat-y" {
        return Some((1, BgRepeat::Y));
    }
    let x = repeat_axis(&low)?;
    if let Some(second) = toks.get(1) {
        if let Some(y) = repeat_axis(&second.to_ascii_lowercase()) {
            return Some((2, BgRepeat { x, y }));
        }
    }
    Some((1, BgRepeat { x, y: x }))
}

/// `background-image: url(a.png)` or `linear-gradient(…)`, first layer only.
fn parse_bg_image(raw: &str, ctx: &ValueCtx) -> Option<BgImage> {
    let first = values::split_top(raw, ',')
        .into_iter()
        .next()?
        .trim()
        .to_string();
    if first.eq_ignore_ascii_case("none") {
        return None;
    }
    if first.to_ascii_lowercase().contains("gradient(") {
        parse_gradient(&first, ctx)
    } else {
        bg_url(&first, ctx)
    }
}

/// `url(a.png)` as a [`BgImage`], with the sheet it was written in kept alongside it.
///
/// The address is not joined here: that needs a URL parser, which is `frits-net`'s and
/// not this crate's. What is kept is enough to join it later without guessing —
/// [`BgImage::key`] is the pair whoever paints looks a fetched picture up by.
fn bg_url(raw: &str, ctx: &ValueCtx) -> Option<BgImage> {
    Some(BgImage::Url {
        src: values::parse_url(raw)?,
        base: ctx.sheet_url.clone(),
    })
}

/// `linear-gradient(45deg, red, #fff 50%)` — the angle is the CSS one (0 points
/// `to top`), stops keep their 0..1 offset, and unspecified offsets are spread
/// evenly the way the spec's filling rules do.
fn parse_gradient(raw: &str, ctx: &ValueCtx) -> Option<BgImage> {
    let raw = raw.trim();
    let inner = values::strip_func(raw, "linear-gradient")
        .or_else(|| values::strip_func(raw, "-webkit-linear-gradient"))?;
    let parts = values::split_top(inner, ',');
    if parts.len() < 2 {
        return None;
    }
    let mut angle = 180.0_f32;
    let mut rest = parts.as_slice();
    let head = parts[0].trim().to_ascii_lowercase();
    let named = match head.as_str() {
        "to top" => Some(0.0),
        "to right" => Some(90.0),
        "to bottom" => Some(180.0),
        "to left" => Some(270.0),
        "to top right" | "to right top" => Some(45.0),
        "to bottom right" | "to right bottom" => Some(135.0),
        "to bottom left" | "to left bottom" => Some(225.0),
        "to top left" | "to left top" => Some(315.0),
        _ => None,
    };
    if let Some(a) = named.or_else(|| values::parse_angle(&head)) {
        angle = a;
        rest = &parts[1..];
    }
    let mut raw_stops: Vec<(Option<f32>, Color)> = Vec::new();
    for p in rest {
        let toks = values::split_ws(p);
        let (color_part, with_offset) = match toks.len() {
            0 => return None,
            1 => (toks[0], false),
            _ => (p[..p.rfind(toks[toks.len() - 1])?].trim(), true),
        };
        let color = ctx.color(color_part)?;
        // A length offset is an absolute distance along the gradient axis, which
        // `BgImage` cannot represent; such a stop falls back to even spacing.
        let off = if with_offset {
            match toks
                .last()
                .and_then(|o| o.strip_suffix('%'))
                .map(values::parse_float)
            {
                Some(Some(p)) => Some(p / 100.0),
                _ => None,
            }
        } else {
            None
        };
        raw_stops.push((off, color));
    }
    let n = raw_stops.len();
    let stops = raw_stops
        .into_iter()
        .enumerate()
        .map(|(i, (off, c))| {
            let o = off.unwrap_or(if n < 2 {
                0.0
            } else {
                i as f32 / (n as f32 - 1.0)
            });
            (o.clamp(0.0, 1.0), c)
        })
        .collect();
    Some(BgImage::LinearGradient { angle, stops })
}

/// `box-shadow: inset 0 2px 4px rgb(0 0 0 / .4), 0 0 0 1px red`.
///
/// The four lengths keep the shape they were written in, and a `rem` or a viewport term is the only
/// kind folded here — its reference settled before any declaration is. What is kept is weighed by
/// the box the shadow is cast from, whose font the cascade had only half settled when this ran: see
/// [`frits_core::style::BoxShadow`].
fn box_shadows(raw: &str, ctx: &ValueCtx) -> Option<Vec<BoxShadow>> {
    let mut out = Vec::new();
    for part in values::split_top(raw, ',') {
        let mut shadow = BoxShadow {
            inset: false,
            x: Length::Zero,
            y: Length::Zero,
            blur: Length::Zero,
            spread: Length::Zero,
            color: ctx.current_color,
        };
        let mut nums: Vec<Length> = Vec::new();
        for tok in values::split_ws(part) {
            if tok.eq_ignore_ascii_case("inset") {
                shadow.inset = true;
                continue;
            }
            // Colour names and lengths never look alike, so one pass is enough.
            if let Some(c) = ctx.color(tok) {
                shadow.color = c;
                continue;
            }
            nums.push(shading(ctx, tok)?);
        }
        if nums.len() < 2 || nums.len() > 4 {
            return None;
        }
        shadow.x = nums[0];
        shadow.y = nums[1];
        if nums.len() > 2 {
            shadow.blur = nums[2];
        }
        if nums.len() > 3 {
            shadow.spread = nums[3];
        }
        out.push(shadow);
    }
    Some(out)
}

/// `text-shadow: 1px 2px 3px #f00, 0 0 5px` — the copies a run of words lays under itself, in the
/// order the page listed them, which is the order CSS stacks them: first written, topmost (§CSS-TEXT-
/// DECOR-3 §4). Two offsets, an optional softening, an optional colour that is `currentColor` when
/// the page writes none. What the grammar has neither of is a box shadow's `inset` or its fourth
/// length, and a negative softening is refused with them: a copy of letters has no edge to work on.
///
/// The three lengths keep the shape they were written in, and a `rem` or a viewport term is the only
/// kind folded here — its reference settled before any declaration is. What is kept is weighed by the
/// box whose words are drawn, and folded against the box that wrote it whenever the entry is inherited
/// or handed on by a CSS-wide keyword: see [`frits_core::style::TextShadow`].
fn text_shadows(raw: &str, ctx: &ValueCtx) -> Option<Vec<TextShadow>> {
    let mut out = Vec::new();
    for part in values::split_top(raw, ',') {
        let mut shadow = TextShadow {
            x: Length::Zero,
            y: Length::Zero,
            blur: Length::Zero,
            color: ctx.current_color,
        };
        let mut nums: Vec<Length> = Vec::new();
        for tok in values::split_ws(part) {
            // The one word a box shadow would have taken and this one may not: `inset` makes no more
            // sense on a copy than a spread does, and a page writing it gets the whole declaration
            // refused rather than a shadow that quietly ignores it.
            if tok.eq_ignore_ascii_case("inset") {
                return None;
            }
            // Colour names and lengths never look alike, so one pass is enough.
            if let Some(c) = ctx.color(tok) {
                shadow.color = c;
                continue;
            }
            nums.push(shadowing(ctx, tok)?);
        }
        if nums.len() < 2 || nums.len() > 3 {
            return None;
        }
        shadow.x = nums[0];
        shadow.y = nums[1];
        if let Some(soft) = nums.get(2) {
            if no_softening(soft) {
                return None;
            }
            shadow.blur = *soft;
        }
        out.push(shadow);
    }
    Some(out)
}

/// Whether a softening can never come out of the font it is weighed at on the positive side — the
/// reading `-2px` used to be refused by, taken off the length now that the length is what is stored.
///
/// A `calc(1em - 4px)` is not one of these: its sign belongs to the font the shadow is finally drawn
/// at, which is the one question a declaration cannot answer. Such a softening reaches the painter,
/// and the painter takes no softness from a number below zero.
fn no_softening(l: &Length) -> bool {
    match *l {
        Length::Px(v) | Length::Em(v) | Length::Ex(v) | Length::Ch(v) => v < 0.0,
        Length::Calc { px, em, .. } => px <= 0.0 && em <= 0.0 && (px < 0.0 || em < 0.0),
        _ => false,
    }
}

/// `transform: translate(4px, 0) rotate(45deg) scale(2)` folded into the
/// column-major affine `[a, b, c, d, tx, ty]` that paint expects, by
/// multiplying the functions left to right as CSS does.
fn transform(raw: &str, ctx: &ValueCtx) -> Option<[f32; 6]> {
    let ident = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut m = ident;
    for (name, args) in functions(raw)? {
        let a = args.trim();
        let parts = values::split_top(a, ',');
        let first = parts.first().copied().unwrap_or("");
        let m2 = match name.as_str() {
            "translate" | "translate3d" => {
                let x = ctx.px(parts.first().copied().unwrap_or(""))?;
                let y = match parts.get(1) {
                    Some(second) => ctx.px(second)?,
                    None => 0.0,
                };
                [1.0, 0.0, 0.0, 1.0, x, y]
            }
            "translatex" => [1.0, 0.0, 0.0, 1.0, ctx.px(first)?, 0.0],
            "translatey" => [1.0, 0.0, 0.0, 1.0, 0.0, ctx.px(first)?],
            "scale" => {
                let x = values::parse_float(first)?;
                let y = match parts.get(1) {
                    Some(second) => values::parse_float(second)?,
                    None => x,
                };
                [x, 0.0, 0.0, y, 0.0, 0.0]
            }
            "scalex" => [values::parse_float(first)?, 0.0, 0.0, 1.0, 0.0, 0.0],
            "scaley" => [1.0, 0.0, 0.0, values::parse_float(first)?, 0.0, 0.0],
            "rotate" => {
                let r = values::parse_angle(first)?.to_radians();
                [r.cos(), r.sin(), -r.sin(), r.cos(), 0.0, 0.0]
            }
            "skew" => {
                let x = values::parse_angle(first)?.to_radians().tan();
                let y = match parts.get(1) {
                    Some(second) => values::parse_angle(second)?.to_radians().tan(),
                    None => 0.0,
                };
                [1.0, y, x, 1.0, 0.0, 0.0]
            }
            "skewx" => [
                1.0,
                0.0,
                values::parse_angle(first)?.to_radians().tan(),
                1.0,
                0.0,
                0.0,
            ],
            "skewy" => [
                1.0,
                values::parse_angle(first)?.to_radians().tan(),
                0.0,
                1.0,
                0.0,
                0.0,
            ],
            "matrix" if parts.len() == 6 => [
                values::parse_float(parts[0])?,
                values::parse_float(parts[1])?,
                values::parse_float(parts[2])?,
                values::parse_float(parts[3])?,
                values::parse_float(parts[4])?,
                values::parse_float(parts[5])?,
            ],
            // 3D functions need a perspective matrix this engine does not have;
            // the declaration is treated as unsupported, so nothing is skewed by
            // a half-applied transform.
            _ => return None,
        };
        m = mul(m, m2);
    }
    Some(m)
}

/// `transform-origin: right 10px bottom` — the point a box's transform is measured
/// from (§CSS-TRANSFORM-1 §5). The value is the `<position>` `background-position` is
/// written in and settled by, and the property's own computed-value note says as much
/// — "see background-position" — so it travels as the same [`ObjectPosition`] and is
/// settled by the same arithmetic. Two things differ: an origin may sit outside its box
/// on either side, so a distance here may be negative; and a percentage is a share of
/// the box's own border box rather than of the room a picture leaves over, which is a
/// question for whoever has the box (§CSS-VALUES-3 §7.3).
fn transform_origin(style: &mut ComputedStyle, raw: &str, ctx: &ValueCtx) -> bool {
    let parts = values::split_ws(raw.trim());
    match position(&parts, ctx, Negative::Yes) {
        Some(at) => {
            style.transform_origin = at;
            true
        }
        None => false,
    }
}

/// Split `rotate(1deg) translate(2px, 3px)` into `(name, args)` pairs.
fn functions(raw: &str) -> Option<Vec<(String, String)>> {
    let b = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b',') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'-' || b[i] == b'_') {
            i += 1;
        }
        if i >= b.len() || b[i] != b'(' {
            return None;
        }
        let name = raw[start..i].to_ascii_lowercase();
        let arg_start = i + 1;
        let mut depth = 0i32;
        while i < b.len() {
            match b[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        out.push((name, raw[arg_start..i].to_string()));
        i += 1;
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// `m` followed by `n` in the `[a, b, c, d, tx, ty]` layout paint expects.
fn mul(m: [f32; 6], n: [f32; 6]) -> [f32; 6] {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

const TEXT_ALIGN: &[(&str, TextAlign)] = &[
    ("start", TextAlign::Start),
    ("left", TextAlign::Left),
    ("right", TextAlign::Right),
    ("center", TextAlign::Center),
    ("justify", TextAlign::Justify),
    ("end", TextAlign::End),
    ("match-parent", TextAlign::Start),
];

const WHITE_SPACE: &[(&str, WhiteSpace)] = &[
    ("normal", WhiteSpace::Normal),
    ("nowrap", WhiteSpace::Nowrap),
    ("pre", WhiteSpace::Pre),
    ("pre-wrap", WhiteSpace::PreWrap),
    ("pre-line", WhiteSpace::PreLine),
    ("break-spaces", WhiteSpace::BreakSpaces),
];

/// `text-wrap`'s keywords. A keyword this table does not know is a declaration
/// to be ignored, which lands the box on the initial value the balancing
/// keywords would fold to anyway, so only the two that matter are here.
const TEXT_WRAP: &[(&str, TextWrap)] = &[("wrap", TextWrap::Wrap), ("nowrap", TextWrap::Nowrap)];

/// `overflow-wrap`'s keywords. `break-all` is `word-break`'s value (§CSS-TEXT-3 §5.1), where the
/// breaker honours it; written here it is refused rather than taken for its neighbours.
const OVERFLOW_WRAP: &[(&str, OverflowWrap)] = &[
    ("normal", OverflowWrap::Normal),
    ("break-word", OverflowWrap::BreakWord),
    ("anywhere", OverflowWrap::Anywhere),
];

/// `word-break`'s keywords (§CSS-TEXT-3 §5.1), the last of them the deprecated one: for
/// compatibility with legacy content it has the same effect as `word-break: normal` and
/// `overflow-wrap: anywhere` together, whatever the sheet says of that property.
const WORD_BREAK: &[(&str, WordBreak)] = &[
    ("normal", WordBreak::Normal),
    ("break-all", WordBreak::BreakAll),
    ("keep-all", WordBreak::KeepAll),
    ("break-word", WordBreak::BreakWord),
];

/// `hyphens`'s keywords (§CSS-TEXT-4 §6.3.1): whether words may be broken at hyphenation
/// opportunities, and by what. `break-all` and friends are `word-break`'s values and are
/// refused here rather than taken for their neighbours.
const HYPHENS: &[(&str, Hyphens)] = &[
    ("none", Hyphens::None),
    ("manual", Hyphens::Manual),
    ("auto", Hyphens::Auto),
];

const FONT_STYLE: &[(&str, FontStyle)] = &[
    ("normal", FontStyle::Normal),
    ("italic", FontStyle::Italic),
    ("oblique", FontStyle::Oblique),
];

const TEXT_TRANSFORM: &[(&str, TextTransform)] = &[
    ("none", TextTransform::None),
    ("uppercase", TextTransform::Uppercase),
    ("lowercase", TextTransform::Lowercase),
    ("capitalize", TextTransform::Capitalize),
];

/// `text-decoration-style`, which is five keywords and nothing else (§CSS-TEXT-DECOR-4 §2.2) —
/// `auto` belongs to `text-decoration-thickness` and to `text-decoration-skip-ink`, not here.
const DECO_STYLE: &[(&str, DecoStyle)] = &[
    ("solid", DecoStyle::Solid),
    ("double", DecoStyle::Double),
    ("dotted", DecoStyle::Dotted),
    ("dashed", DecoStyle::Dashed),
    ("wavy", DecoStyle::Wavy),
];

/// `text-decoration-skip-ink`: whether an underline or an overline gives way to the ink of the
/// letters it runs under (§CSS-TEXT-DECOR-4 §2.10.5). `auto` is the initial value, `none` runs the
/// rule through the letters, and `all` asks for the giving-way even in a font whose own ink is
/// drawn across its rule — which is what this engine already does for `auto`, so the two arrive at
/// the same rule here while the page's word for it is kept.
const SKIP_INK: &[(&str, SkipInk)] = &[
    ("auto", SkipInk::Auto),
    ("none", SkipInk::None),
    ("all", SkipInk::All),
];

const VERTICAL_ALIGN: &[(&str, VerticalAlign)] = &[
    ("baseline", VerticalAlign::Baseline),
    ("top", VerticalAlign::Top),
    ("middle", VerticalAlign::Middle),
    ("bottom", VerticalAlign::Bottom),
    ("sub", VerticalAlign::Sub),
    ("super", VerticalAlign::Super),
    // The remaining values §CSS21 §17.5.3 refuses to a table cell — "these values do not apply to
    // cells; the cell is aligned at the baseline instead" — arrive as what they are rather than as
    // the answer one kind of box gives them: an *inline* box set to one wants the content area of
    // the box it is aligned against, which is the line breaker's business, and the cell's refusal is
    // the layout's. It is kept with the rest of the cell's reading of the property — `cell_align`.
    ("text-top", VerticalAlign::TextTop),
    ("text-bottom", VerticalAlign::TextBottom),
];

const WEIGHT: &[(&str, u16)] = &[
    ("normal", 400),
    ("bold", 700),
    ("100", 100),
    ("200", 200),
    ("300", 300),
    ("400", 400),
    ("500", 500),
    ("600", 600),
    ("700", 700),
    ("800", 800),
    ("900", 900),
];

const FONT_SIZE_KW: &[(&str, f32)] = &[
    ("xx-small", 9.0),
    ("x-small", 10.0),
    ("small", 13.0),
    ("medium", 16.0),
    ("large", 18.0),
    ("x-large", 24.0),
    ("xx-large", 32.0),
    ("xxx-large", 48.0),
];

fn set_text(style: &mut ComputedStyle, name: &str, v: &str, ctx: &mut ValueCtx) -> Option<bool> {
    let k = v.to_ascii_lowercase();
    let t = k.trim();
    Some(match name {
        "font-family" => {
            let families = font_families(v);
            if families.is_empty() {
                false
            } else {
                style.font.families = families;
                true
            }
        }
        "font-size" => return Some(font_size(style, t, ctx)),
        "font-weight" => return Some(font_weight(style, t, ctx)),
        "font-style" => kw_into(t, FONT_STYLE, |s| style.font.style = s),
        // Only `normal` vs `small-caps` is modelled; there is no small-caps draw.
        "font-variant" => t == "normal" || t == "small-caps",
        "line-height" => return Some(line_height(style, t, ctx)),
        "letter-spacing" => match t {
            // The initial value, and the only keyword §7.2's grammar holds besides a `<length>`: the
            // glyphs keep the room the font gives them, which is no distance to add.
            "normal" => {
                style.font.letter_spacing = Length::Zero;
                true
            }
            _ => match spacing(ctx, t) {
                Some(l) => {
                    style.font.letter_spacing = l;
                    true
                }
                None => false,
            },
        },
        // §CSS-TEXT-4 §8.1 gives `word-spacing` `normal | <length-percentage>`, and what it keeps
        // stays unweighed for the font of the box that wears it: the length waits for
        // [`frits_core::style::FontSpec::word_gap`], and the share for the used font-size §8.1's note
        // resolves it against. The reader is the line breaker, which widens the word gaps it places
        // by that figure; the shaper is not, for cosmic-text's attributes carry tracking alone.
        "word-spacing" => match t {
            "normal" => {
                style.font.word_spacing = Length::Zero;
                true
            }
            _ => match font_relative(ctx, t) {
                Some(l) => {
                    style.font.word_spacing = l;
                    true
                }
                None => false,
            },
        },
        "font" => return Some(font_shorthand(style, v, ctx)),
        "text-align" => kw_into(t, TEXT_ALIGN, |a| style.text_align = a),
        "-webkit-line-clamp" => match t {
            "none" => {
                style.line_clamp = None;
                true
            }
            _ => match values::parse_int(t) {
                Some(n) if n >= 0 => {
                    style.line_clamp = Some(n as usize);
                    true
                }
                _ => false,
            },
        },
        "white-space" => kw_into(t, WHITE_SPACE, |w| style.white_space = w),
        "text-wrap" => kw_into(t, TEXT_WRAP, |w| style.text_wrap = w),
        "overflow-wrap" | "word-wrap" => kw_into(t, OVERFLOW_WRAP, |w| style.overflow_wrap = w),
        "word-break" => kw_into(t, WORD_BREAK, |w| style.word_break = w),
        "hyphens" => kw_into(t, HYPHENS, |h| style.hyphens = h),
        "text-indent" => match indention(ctx, t) {
            Some(l) => {
                style.text_indent = l;
                true
            }
            None => false,
        },
        "text-transform" => kw_into(t, TEXT_TRANSFORM, |x| style.text_transform = x),
        "vertical-align" => {
            if let Some(a) = values::kw(t, VERTICAL_ALIGN) {
                style.vertical_align = a;
                true
            } else {
                match ctx.len(t) {
                    // A distance, kept the `Length` the page wrote rather than folded to pixels:
                    // §10.8.1 measures a percentage in one off "the 'line-height' of the element
                    // itself", which this pass cannot know — it applies a declaration as it comes to
                    // it, and `line-height` may be the next one — and `calc(4px + 50%)` is the same
                    // ask with a pixel term riding alongside the share. `frits_layout`'s `len_line`
                    // folds either, both properties having settled by then. `auto` and the intrinsic
                    // keywords a length parses to are no distance at all.
                    Some(len) if !matches!(len, Length::Auto | Length::Intrinsic(_)) => {
                        style.vertical_align = VerticalAlign::Length(len);
                        true
                    }
                    _ => false,
                }
            }
        }
        "text-decoration" => return Some(text_decoration(style, t, ctx)),
        "text-decoration-line" => return Some(decoration_line(style, t)),
        "text-decoration-style" => kw_into(t, DECO_STYLE, |s| style.text_decoration_style = s),
        "text-decoration-color" => {
            // Kept apart from a colour so that `currentColor` — the initial value, and the only
            // one that cannot be written down before the element's own `color` is settled — stays
            // `None` and is read as such by the painter, exactly as `outline-color` is.
            color_into(ctx, t, |c| style.text_decoration_color = Some(c))
        }
        "text-decoration-thickness" => match decoration_thickness(ctx, t) {
            Some(px) => {
                style.text_decoration_thickness = px;
                true
            }
            None => false,
        },
        "text-underline-offset" => match decoration_offset(ctx, t) {
            Some(px) => {
                style.text_underline_offset = px;
                true
            }
            None => false,
        },
        // Its own property rather than part of the shorthand below, which is what the spec says of
        // it: `text-decoration: underline` sets a rule and says nothing about where it breaks.
        "text-decoration-skip-ink" => kw_into(t, SKIP_INK, |s| style.text_decoration_skip_ink = s),
        "list-style" | "list-style-type" => {
            // Only the marker on/off distinction is modelled.
            style.list_marker = !values::split_ws(t).contains(&"none");
            true
        }
        "list-style-image" => {
            style.list_marker = t != "none";
            true
        }
        "list-style-position" => t == "inside" || t == "outside",
        _ => return None,
    })
}

/// `font-size` becomes px immediately: every other length on the element is
/// relative to it, and `em` needs a number to multiply.
fn font_size(style: &mut ComputedStyle, t: &str, ctx: &ValueCtx) -> bool {
    if let Some(px) = values::kw(t, FONT_SIZE_KW) {
        style.font.size = px;
        return true;
    }
    let size = match t {
        "larger" => ctx.parent_font_size * 1.2,
        "smaller" => ctx.parent_font_size / 1.2,
        _ => {
            // `em`, `%` and `calc()` fold against the size the cascade handed
            // over, which is the parent's until this declaration lands.
            match ctx.px(t) {
                Some(p) if p > 0.0 => p,
                _ => return false,
            }
        }
    };
    style.font.size = size;
    true
}

fn font_weight(style: &mut ComputedStyle, t: &str, ctx: &ValueCtx) -> bool {
    let w = match t {
        "bolder" => next_weight(ctx.parent_weight, 1),
        "lighter" => next_weight(ctx.parent_weight, -1),
        _ => match values::kw(t, WEIGHT) {
            Some(w) => w,
            None => return false,
        },
    };
    style.font.weight = w;
    true
}

/// `bolder` / `lighter` walk the 100..900 ladder.
fn next_weight(from: u16, steps: i32) -> u16 {
    const LADDER: [u16; 9] = [100, 200, 300, 400, 500, 600, 700, 800, 900];
    let mut idx = LADDER.iter().position(|w| *w >= from).unwrap_or(4);
    for _ in 0..steps.abs() {
        idx = if steps > 0 {
            (idx + 1).min(LADDER.len() - 1)
        } else {
            idx.saturating_sub(1)
        };
    }
    LADDER[idx]
}

/// `line-height`: §CSS21 §10.8 gives the property three shapes — the keyword, a bare number and a
/// length — and this keeps all three, because they are not the same promise.
fn line_height(style: &mut ComputedStyle, t: &str, ctx: &ValueCtx) -> bool {
    if t == "normal" {
        style.font.line_height = LineHeight::Normal;
        return true;
    }
    // A unitless number is read ahead of the length parser, which refuses it — a non-zero number
    // with no unit is no length at all. It is kept as the ratio instead of being folded against
    // `style.font.size` on the spot, for two reasons that are really one: the boxes that multiply
    // it are every box it inherits into, not just this one, and this box's own size is not settled
    // until the block has been read. `line-height: 2; font-size: 30px` is no different a
    // declaration to write than the other way round, and both now mean 60px lines.
    if let Some(n) = values::parse_float(t) {
        if !n.is_finite() {
            // A ratio travels into every box below, so a `NaN` or an infinity would travel with it.
            return false;
        }
        style.font.line_height = LineHeight::Number(n);
        return true;
    }
    // A calc whose terms are all unitless numbers is still a ratio, not a
    // pixel length. Check the source for units before the length parser folds
    // `1.2` and `1.2px` into the same representation.
    if let Some(inner) = values::strip_func(t, "calc") {
        if !inner.chars().any(|c| c.is_alphabetic() || c == '%') {
            if let Some(c) = values::parse_calc(inner) {
                if c.percent == 0.0
                    && c.em == 0.0
                    && c.rem == 0.0
                    && c.vw == 0.0
                    && c.vh == 0.0
                    && c.vmin == 0.0
                    && c.vmax == 0.0
                    && c.px.is_finite()
                {
                    style.font.line_height = LineHeight::Number(c.px);
                    return true;
                }
            }
        }
    }
    // A length or a percentage: [`font_relative`] keeps the font's terms unmeasured, folds the
    // `rem` and viewport terms whose references are already settled, and — new here, since §10.8
    // lists `<percentage>` among the values — lets a share through, which measures off this box's
    // own size ("percentages refer to the current font size").
    match font_relative(ctx, t) {
        Some(l) => {
            style.font.line_height = LineHeight::Length(l);
            true
        }
        None => false,
    }
}

/// The comma list of `font-family`, quotes removed. Generic names stay in the
/// list so the font resolver can fall back through them.
fn font_families(s: &str) -> Vec<String> {
    values::split_top(s, ',')
        .into_iter()
        .map(values::unquote)
        .filter(|p| !p.is_empty())
        .collect()
}

/// `font: italic bold 14px/1.5 "Helvetica Neue", sans-serif`.
///
/// Size and family list are the mandatory parts; style, variant, weight and
/// stretch are the leading keywords. `font-size` inside the shorthand resolves
/// exactly like the longhand does.
fn font_shorthand(style: &mut ComputedStyle, raw: &str, ctx: &ValueCtx) -> bool {
    let t = raw.trim();
    if matches!(
        t.to_ascii_lowercase().as_str(),
        "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
    ) {
        // System fonts: keeping the inherited face is the honest approximation.
        return true;
    }
    let parts = values::split_ws(t);
    let mut i = 0;
    let mut face_style = None;
    let mut weight = None;
    while i < parts.len() {
        let low = parts[i].to_ascii_lowercase();
        if low == "italic" || low == "oblique" {
            face_style = values::kw(&low, FONT_STYLE);
            i += 1;
            continue;
        }
        if values::kw(&low, WEIGHT).is_some() || low == "bolder" || low == "lighter" {
            weight = Some(low);
            i += 1;
            continue;
        }
        // `normal`, `small-caps` and the stretch keywords store nothing here, so
        // they only have to be recognisable.
        if matches!(
            low.as_str(),
            "normal"
                | "small-caps"
                | "ultra-condensed"
                | "extra-condensed"
                | "condensed"
                | "semi-condensed"
                | "semi-expanded"
                | "expanded"
                | "extra-expanded"
                | "ultra-expanded"
        ) {
            i += 1;
            continue;
        }
        break;
    }
    if i >= parts.len() {
        return false;
    }
    let size_token = parts[i].to_ascii_lowercase();
    let (size_src, inline_lh) = match size_token.split_once('/') {
        Some((s, lh)) => (s.to_string(), Some(lh.to_string())),
        None => (size_token.clone(), None),
    };
    let mut j = i + 1;
    let mut lh = inline_lh;
    // `14px / 1.5` writes the slash as its own token.
    if lh.is_none() && parts.get(j).copied() == Some("/") {
        lh = parts.get(j + 1).map(|s| s.to_string());
        j += 2;
    }
    let families = font_families(&parts[j..].join(" "));
    if families.is_empty() {
        return false;
    }
    // Size first: a unitless line-height multiplies the size this just set.
    if !font_size(style, &size_src, ctx) {
        return false;
    }
    if let Some(l) = lh {
        if !line_height(style, l.trim(), ctx) {
            return false;
        }
    }
    if let Some(s) = face_style {
        style.font.style = s;
    }
    if let Some(w) = weight {
        if !font_weight(style, &w, ctx) {
            return false;
        }
    }
    style.font.families = families;
    true
}

/// The four parts a `text-decoration` shorthand writes, gathered before any of them reaches the
/// style, so a value that turns out to mean nothing halfway through leaves nothing behind.
///
/// What the value does not name is written too, at its initial value (§CSS-TEXT-DECOR-4 §2.6) —
/// which is how `text-decoration: underline` following a `text-decoration-color: red` asks for a
/// rule in `currentColor` again, and how `text-decoration: wavy red` with no line in it draws no
/// rule at all: `none` is that part's initial value.
///
/// Four parts, and four only: what a rule stands off from its letters is not one of what this
/// shorthand writes (§CSS-TEXT-DECOR-4 §2.6), so a `text-decoration: underline` written below a
/// `text-underline-offset` leaves that stand-off exactly where the page put it.
struct DecoRule {
    lines: u8,
    style: DecoStyle,
    color: Option<Color>,
    thickness: Option<Length>,
}

impl DecoRule {
    /// Every part at its initial value, which is also the whole of what `text-decoration: none`
    /// says.
    fn initial() -> DecoRule {
        DecoRule {
            lines: 0,
            style: DecoStyle::Solid,
            color: None,
            thickness: None,
        }
    }

    /// Hand the finished rule to the style — every part of it, the ones the value left out
    /// included.
    fn write_to(self, style: &mut ComputedStyle) {
        style.text_decoration = self.lines;
        style.text_decoration_style = self.style;
        style.text_decoration_color = self.color;
        style.text_decoration_thickness = self.thickness;
    }
}

/// `text-decoration: underline` and the full shorthand (`underline wavy red 2px`): a line, a
/// shape, a colour and a weight, in any order, each token known by what it parses as, since the
/// grammar lets them come in any of them (§CSS-TEXT-DECOR-4 §2.6).
fn text_decoration(style: &mut ComputedStyle, t: &str, ctx: &ValueCtx) -> bool {
    let parts = values::split_ws(t);
    if parts.is_empty() {
        return false;
    }
    let mut rule = DecoRule::initial();
    for p in parts {
        match p {
            "none" => rule.lines = 0,
            "underline" => rule.lines |= DECO_UNDERLINE,
            "overline" => rule.lines |= DECO_OVERLINE,
            "line-through" => rule.lines |= DECO_THROUGH,
            other => {
                if let Some(s) = values::kw(other, DECO_STYLE) {
                    rule.style = s;
                } else if let Some(px) = decoration_thickness(ctx, other) {
                    rule.thickness = px;
                } else if let Some(c) = ctx.color(other) {
                    rule.color = Some(c);
                } else {
                    return false;
                }
            }
        }
    }
    rule.write_to(style);
    true
}

/// `text-decoration-line`: which rules to draw, or'd into the bits a [`ComputedStyle`] carries
/// (§CSS-TEXT-DECOR-4 §2.1). A token that names a shape, a colour or a weight belongs to one of
/// this property's siblings and is refused here — the shorthand is where those are read.
fn decoration_line(style: &mut ComputedStyle, t: &str) -> bool {
    let parts = values::split_ws(t);
    if parts.is_empty() {
        return false;
    }
    let mut bits = 0u8;
    for p in parts {
        match p {
            "none" => bits = 0,
            "underline" => bits |= DECO_UNDERLINE,
            "overline" => bits |= DECO_OVERLINE,
            "line-through" => bits |= DECO_THROUGH,
            _ => return false,
        }
    }
    style.text_decoration = bits;
    true
}

/// `text-decoration-thickness`: the weight a rule is drawn at, or the one the font carries for it
/// (§CSS-TEXT-DECOR-4 §2.4). `Some(None)` is `auto` or `from-font` — the value was understood, and
/// what it asks for is the metric the shaping already measured, so there is nothing to store.
fn decoration_thickness(ctx: &ValueCtx, t: &str) -> Option<Option<Length>> {
    if matches!(t, "auto" | "from-font") {
        return Some(None);
    }
    Some(Some(font_relative(ctx, t)?))
}

/// `text-underline-offset`: how far the underline stands off the position the font's own metric
/// gave it (§CSS-TEXT-DECOR-4 §2.8). `Some(None)` is `auto`, which is understood and asks for
/// nothing beyond that position, so there is nothing to store either.
///
/// Where the weight above refuses one, a negative is a value here: a rule drawn back up into the
/// descenders of the word it belongs to is what a page tightening its underlines asks for.
fn decoration_offset(ctx: &ValueCtx, t: &str) -> Option<Option<Length>> {
    if t == "auto" {
        return Some(None);
    }
    Some(Some(font_relative(ctx, t)?))
}

/// A `<length-percentage>` whose percentage is a share of the element's own font size rather than
/// of the box around it — the reference both a rule's weight and its stand-off take, and the one
/// [`ValueCtx::px`] has no such reference for, which is why it declines one.
///
/// An `em` is measured by that same figure, and it is not settled where this is applied: the font
/// belongs to the element, and the cascade is one declaration into writing it. The distance
/// therefore travels to whoever draws the rule, which measures it with [`Length::off_font`] — the
/// fold that used to happen here is what made a `font-size` written after the declaration a different
/// rule. `rem` and the viewport terms fold where they stand, their references settled before any
/// declaration is.
fn font_relative(ctx: &ValueCtx, t: &str) -> Option<Length> {
    let l = ctx.len(t)?;
    if matches!(
        l,
        Length::Rem(_) | Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_)
    ) {
        return l.resolve(&ctx.resolve_ctx()).map(Length::Px);
    }
    match l {
        Length::Px(_)
        | Length::Zero
        | Length::Percent(_)
        | Length::Em(_)
        | Length::Ex(_)
        | Length::Ch(_)
        | Length::Calc { .. } => Some(l),
        _ => None,
    }
}

/// What the six properties below keep of a `<length>`: the terms [`font_relative`] keeps, and
/// nothing that asks for a share of anything.
///
/// Each of the six refuses a share for a reason of its own — [`spacing`] because §CSS-TEXT-3 §7.2
/// names no reference a `150%` would be taken of, [`shadowing`] because §CSS-TEXT-DECOR-3 §4
/// gives a shadow's distances no percentage in the grammar at all, [`shading`] because §CSS-BG-3
/// §6.1 gives a box shadow's four lengths `<length>` and nothing else, [`offsetting`] because
/// §CSS-UI-4 §3.5 gives a ring's stand-off the same grammar, [`parting`] because §CSS21 §17.6.1
/// gives the separated model's gap `<length> {1,2}` and nothing else, and [`rounding`] because
/// §CSS-BG-3 §4.1's percentage needs the box's own size, which this value has no road to either —
/// but what they hold on to is the same handful of terms. [`indention`] was the seventh, until the
/// road to §16.1's containing block was built: a `text-indent` percentage is kept now, and folded
/// one box up where it is worn.
///
/// A bare `1.5` is refused by all six: that spelling belongs to `line-height`, and a distance of
/// one and a half pixels would be a wrong answer to a question the page never asked.
fn length_no_share(ctx: &ValueCtx, t: &str) -> Option<Length> {
    match font_relative(ctx, t)? {
        Length::Percent(_) => None,
        Length::Calc { percent, .. } if percent != 0.0 => None,
        l => Some(l),
    }
}

/// `letter-spacing`'s `<length>` (§CSS-TEXT-3 §7.2): the terms [`font_relative`] keeps, and nothing
/// that asks for a share of anything.
///
/// A share is the whole difference between the two grammars. A decoration thickness is a
/// `<length-percentage>` whose percentage means a share of the element's own font, so the helper
/// above holds one for it; §7.2 names no reference for a percentage here, which makes `150%` a
/// declaration to drop rather than one to lend a reference to. A bare `1.5` is refused by the same
/// reading — that spelling belongs to `line-height`, and a tracking of one and a half pixels would
/// be a wrong answer to a question the page never asked.
///
/// What is kept stays unmeasured, to be weighed by the font of the box that wears it: see
/// [`frits_core::style::FontSpec::tracking`]. `rem` and the viewport terms are already folded by
/// [`font_relative`], their references settled before any declaration is.
fn spacing(ctx: &ValueCtx, t: &str) -> Option<Length> {
    length_no_share(ctx, t)
}

/// `text-indent`'s `<length>` or `<percentage>` (§CSS21 §16.1): the terms [`font_relative`] keeps,
/// and no share inside a `calc`.
///
/// §16.1 does name a reference for a share here — "the width of the containing block" — and leaves
/// the percentage standing in the computed value, so `50%` is a real declaration. What the engine
/// lacked was a road to that width from the declaration; the road runs one box up, and the line
/// breaker has it: the share travels as a share and is resolved against the containing block the
/// indented block was placed in. A `calc` carrying a percentage still goes, though — its share
/// would need the same road mixed with the font's terms, and a bare share answers the grammar. A
/// bare `1.5` is refused as [`spacing`] refuses it, and `normal` belongs to the two spacings rather
/// than here.
///
/// What is kept travels unmeasured to whoever breaks the lines: the length half is weighed off the
/// font of the block it indents, and the share off the width of the block around it — see
/// frits-layout's `inline_container`, and [`frits_core::style::ComputedStyle::text_indent`] for the
/// fold inheritance makes on the way down.
fn indention(ctx: &ValueCtx, t: &str) -> Option<Length> {
    match font_relative(ctx, t)? {
        Length::Calc { percent, .. } if percent != 0.0 => None,
        l => Some(l),
    }
}

/// `text-shadow`'s three `<length>`s (§CSS-TEXT-DECOR-3 §4): the terms [`font_relative`] keeps, and
/// no percentage either.
///
/// This refusal is the plainest of the three, because the section's grammar has no `<percentage>` in
/// it at all — a shadow's offsets and its softening are lengths, and the computed value is three
/// absolute lengths. So `10%` is not a value this engine is short of a reference for; it is a value
/// the property does not take, and the whole shadow goes with it as `inset` and a fourth length do.
///
/// What is kept is weighed by the box whose words are drawn — the three distances of one entry always
/// by the same font, since a copy of letters cannot sit half an `em` from words measured in another.
/// See [`frits_core::style::TextShadow`], which is also where the fold against the *writing* box happens
/// for an entry that is inherited or handed on by a CSS-wide keyword.
fn shadowing(ctx: &ValueCtx, t: &str) -> Option<Length> {
    length_no_share(ctx, t)
}

/// `box-shadow`'s four `<length>`s (§CSS-BG-3 §6.1): the terms [`font_relative`] keeps, and no
/// percentage either.
///
/// This refusal is [`shadowing`]'s again in another property: the grammar is `inset? &&
/// <length>{2,4} && <color>?`, and `<length>` is a length — the section names no reference a share
/// would be taken of. So `10%` is not a value this engine is short of a reference for; it is a
/// value the property does not take, and it takes the whole shadow down with it as a too-few
/// length does. A negative offset or spread is a real distance and stays one.
///
/// What is kept is weighed by the box the shadow is cast from — the size its border and background
/// are drawn at — because the cascade that applied the declaration had only a font half settled to
/// go by, and a page may write `font-size` after `box-shadow` as readily as before it. See
/// [`frits_core::style::BoxShadow`], which is also where the four distances are answered as pixels
/// for the display list.
fn shading(ctx: &ValueCtx, t: &str) -> Option<Length> {
    length_no_share(ctx, t)
}

/// `outline-offset`'s `<length>` (§CSS-UI-4 §3.5): the terms [`font_relative`] keeps, and no
/// percentage, keyword or share of anything.
///
/// The grammar is a `<length>` and nothing else, so this refusal is [`shading`]'s again in yet
/// another property: `10%` is not a value this engine is short of a reference for; it is a value
/// the property does not take, and a declaration to drop like `auto` or a bare number — and no
/// keyword either, since a stand-off is not a `<line-width>`. A negative stand-off is a real
/// distance — the ring may be drawn back inside the box it rings — and stays one, and a `calc`
/// whose sign only the font can settle is a real stand-off on any box big enough for it.
///
/// What is kept is weighed by the box the ring is drawn round — the size its border and
/// background are drawn at — because the cascade that applied the declaration had only a font
/// half settled to go by. See [`frits_core::style::ComputedStyle::outline`], which answers the
/// ring's four parts in pixels for the painter.
fn offsetting(ctx: &ValueCtx, t: &str) -> Option<Length> {
    length_no_share(ctx, t)
}

/// `border-spacing`'s one or two `<length>`s (§CSS21 §17.6.1): the terms [`font_relative`] keeps,
/// and no percentage, keyword or share of anything.
///
/// The grammar is `<length> {1,2}`, so this refusal is [`offsetting`]'s again in another property:
/// a share of nothing means nothing here, and `medium` is no distance a page wrote. A negative gap
/// is a real distance and travels whole — the layout reads it as no gap rather than an overlap,
/// which is a reading rather than a refusal, and one a `calc`'s sign forces: `calc(1em - 4px)` is
/// a gap on a table big enough for it and no gap on a smaller one, and only the font can say
/// which.
///
/// What is kept is weighed by the table the gap is laid out at — the size its borders and cells
/// are drawn at — because the cascade that applied the declaration had only a font half settled to
/// go by. See frits-layout's `border_spacing`, which answers the pair in pixels for the layout.
fn parting(ctx: &ValueCtx, t: &str) -> Option<Length> {
    length_no_share(ctx, t)
}

/// `border-radius`'s `<length>` (§CSS-BG-3 §4.1): the terms [`font_relative`] keeps, and no
/// percentage, keyword or share of anything.
///
/// A percentage is the one refusal here with a box's own size behind it — §4.4 does name a
/// reference for a share of a corner, the box's width or height — and this engine still refuses
/// one, as it always has: the reference belongs to the box the corner is drawn on, which the
/// declaration has no road to, the reading [`indention`] takes of §16.1's width. What is kept is
/// weighed by the box the corner is drawn on — the size its border and background are drawn at —
/// because the cascade that applied the declaration had only a font half settled to go by. See
/// [`frits_core::style::Radii::at`], which answers the four curves in pixels for the painter.
fn rounding(ctx: &ValueCtx, t: &str) -> Option<Length> {
    length_no_share(ctx, t)
}

// ---------------------------------------------------------------------------
// Flex and grid
// ---------------------------------------------------------------------------

const FLEX_DIRECTION: &[(&str, FlexDirection)] = &[
    ("row", FlexDirection::Row),
    ("row-reverse", FlexDirection::RowReverse),
    ("column", FlexDirection::Column),
    ("column-reverse", FlexDirection::ColumnReverse),
];

const ALIGN: &[(&str, Align)] = &[
    ("normal", Align::Stretch),
    ("stretch", Align::Stretch),
    ("start", Align::Start),
    ("flex-start", Align::Start),
    ("center", Align::Center),
    ("end", Align::End),
    ("flex-end", Align::End),
    ("space-between", Align::SpaceBetween),
    ("space-around", Align::SpaceAround),
    ("space-evenly", Align::SpaceEvenly),
    ("baseline", Align::Baseline),
    ("auto", Align::Auto),
];

fn set_flex(style: &mut ComputedStyle, name: &str, v: &str, ctx: &mut ValueCtx) -> Option<bool> {
    let k = v.to_ascii_lowercase();
    let t = k.trim();
    let raw = v.trim();
    Some(match name {
        "flex-direction" => kw_into(t, FLEX_DIRECTION, |d| style.flex_direction = d),
        "flex-wrap" => match t {
            "nowrap" => {
                style.flex_wrap = false;
                true
            }
            // `wrap-reverse` needs a direction flag this struct has not got yet;
            // at least it stops being a single line.
            "wrap" | "wrap-reverse" => {
                style.flex_wrap = true;
                true
            }
            _ => false,
        },
        // §10.3.1: the shorthand takes its direction and its wrap in either order,
        // each of them once and either of them alone. A component it cannot read
        // refuses the declaration whole, so the two settle into locals before any
        // of them reaches the style.
        "flex-flow" => {
            let mut dir: Option<FlexDirection> = None;
            let mut wrap: Option<bool> = None;
            let mut parts = 0usize;
            for part in t.split_whitespace() {
                let dir_kw = FLEX_DIRECTION
                    .iter()
                    .find(|(k, _)| *k == part)
                    .map(|(_, d)| *d);
                match (dir_kw, part) {
                    (Some(d), _) => {
                        if dir.is_some() {
                            return Some(false);
                        }
                        dir = Some(d);
                    }
                    (None, "nowrap") => {
                        if wrap.is_some() {
                            return Some(false);
                        }
                        wrap = Some(false);
                    }
                    (None, "wrap" | "wrap-reverse") => {
                        if wrap.is_some() {
                            return Some(false);
                        }
                        wrap = Some(true);
                    }
                    (None, _) => return Some(false),
                }
                parts += 1;
            }
            if parts == 0 {
                return Some(false);
            }
            if let Some(d) = dir {
                style.flex_direction = d;
            }
            if let Some(w) = wrap {
                style.flex_wrap = w;
            }
            true
        }
        "flex" => return Some(flex_shorthand(style, t, ctx)),
        "flex-grow" | "flex-shrink" => match values::parse_float(t) {
            Some(n) if n >= 0.0 => {
                if name == "flex-grow" {
                    style.flex_grow = n;
                } else {
                    style.flex_shrink = n;
                }
                true
            }
            _ => false,
        },
        "flex-basis" => len_into(ctx, t, |l| style.flex_basis = l),
        "justify-content" => kw_into(t, ALIGN, |a| style.justify_content = a),
        // §Grid §10.3 and §Grid §10.5, with §Flexbox §8.4 for the lines: six
        // properties and six slots. Three of them were sharing — `justify-items`
        // and `justify-self` wrote `justify_content`, the container's distribution
        // of its leftover space, and `align-content` wrote `align_items`, the
        // item's own place across the line — so a grid that asked to pack its
        // tracks to the middle was asked instead to centre its items, and one
        // that asked to centre its items was asked to pack its tracks.
        "justify-items" => kw_into(t, ALIGN, |a| style.justify_items = a),
        "justify-self" => kw_into(t, ALIGN, |a| style.justify_self = a),
        "align-items" => kw_into(t, ALIGN, |a| style.align_items = a),
        "align-content" => kw_into(t, ALIGN, |a| style.align_content = a),
        "align-self" => kw_into(t, ALIGN, |a| style.align_self = a),
        // §Align §5.2, §6.3 and §7.3: each shorthand reads the block-axis
        // component first and the inline-axis one second, and a component
        // written once is written for both axes. Neither half may be left half
        // applied — a component the engine cannot read refuses the declaration
        // whole, the way `flex-flow` does — and since both slots are always
        // written together there is no longhand here for the shorthand to
        // reset. The three names are not in `KNOWN` for the same reason `flex`,
        // `gap` and `grid-template` are not: the six slots they write are.
        "place-content" | "place-items" | "place-self" => {
            let mut parts = t.split_whitespace();
            let first = match parts.next().and_then(|p| values::kw(p, ALIGN)) {
                Some(a) => a,
                None => return Some(false),
            };
            let second = match parts.next() {
                Some(p) => match values::kw(p, ALIGN) {
                    Some(a) => a,
                    None => return Some(false),
                },
                // A component written once is written for both axes, so the
                // second falls back to the first and not to the initial value.
                None => first,
            };
            if parts.next().is_some() {
                return Some(false);
            }
            match name {
                "place-content" => {
                    style.align_content = first;
                    style.justify_content = second;
                }
                "place-items" => {
                    style.align_items = first;
                    style.justify_items = second;
                }
                _ => {
                    style.align_self = first;
                    style.justify_self = second;
                }
            }
            true
        }
        "gap" => {
            let parts = values::split_ws(t);
            let row = gap_value(ctx, parts[0])?;
            let col = match parts.get(1) {
                Some(second) => gap_value(ctx, second)?,
                None => row,
            };
            style.gap = (row, col);
            true
        }
        "row-gap" => match gap_value(ctx, t) {
            Some(g) => {
                style.gap.0 = g;
                true
            }
            None => false,
        },
        "column-gap" => match gap_value(ctx, t) {
            Some(g) => {
                style.gap.1 = g;
                true
            }
            None => false,
        },
        // §Grid §7.4: the shorthand reads the value as written — the area
        // strings keep their case, §7.3's names being case-sensitive — beside
        // the lowered form the lone `none` keyword is read from.
        "grid-template" => grid_template_shorthand(style, v, t, ctx),
        "grid-template-columns" => match grid_tracks(ctx, t) {
            Some((list, names)) => {
                style.grid_template_columns = list;
                style.grid_template_column_names = names;
                true
            }
            None => false,
        },
        "grid-template-rows" => match grid_tracks(ctx, t) {
            Some((list, names)) => {
                style.grid_template_rows = list;
                style.grid_template_row_names = names;
                true
            }
            None => false,
        },
        // §Grid §7.5: implicit tracks take a `<track-size>+` list of their own,
        // not the explicit template's `none`, line names, repetitions or subgrid.
        "grid-auto-rows" => match grid_auto_tracks(ctx, t) {
            Some(list) => {
                style.grid_auto_rows = list;
                true
            }
            None => false,
        },
        "grid-auto-columns" => match grid_auto_tracks(ctx, t) {
            Some(list) => {
                style.grid_auto_columns = list;
                true
            }
            None => false,
        },
        // §Grid §7.3: `none` is the word for a template with no named areas;
        // any other value is the template strings, and the strings' case is
        // the area names' case — which is why the strings are read from the
        // value as written, and only the keyword from the lowered form.
        // `none` answers `Some(None)`: valid, and no template.
        "grid-template-areas" => {
            let parsed = if t == "none" {
                Some(None)
            } else {
                grid_template_areas(v).map(Some)
            };
            match parsed {
                Some(areas) => {
                    style.grid_template_areas = areas;
                    true
                }
                None => false,
            }
        }
        "grid-row-start" => match grid_line(raw) {
            Some(l) => {
                style.grid_row_start = l;
                true
            }
            None => false,
        },
        "grid-row-end" => match grid_line(raw) {
            Some(l) => {
                style.grid_row_end = l;
                true
            }
            None => false,
        },
        "grid-column-start" => match grid_line(raw) {
            Some(l) => {
                style.grid_column_start = l;
                true
            }
            None => false,
        },
        "grid-column-end" => match grid_line(raw) {
            Some(l) => {
                style.grid_column_end = l;
                true
            }
            None => false,
        },
        "grid-row" => match grid_line_pair(raw) {
            Some((start, end)) => {
                style.grid_row_start = start;
                style.grid_row_end = end;
                true
            }
            None => false,
        },
        "grid-column" => match grid_line_pair(raw) {
            Some((start, end)) => {
                style.grid_column_start = start;
                style.grid_column_end = end;
                true
            }
            None => false,
        },
        "grid-area" => match grid_area(raw) {
            Some((row_start, col_start, row_end, col_end)) => {
                style.grid_row_start = row_start;
                style.grid_column_start = col_start;
                style.grid_row_end = row_end;
                style.grid_column_end = col_end;
                true
            }
            None => false,
        },
        "grid-auto-flow" => match grid_auto_flow(t) {
            Some(f) => {
                style.grid_auto_flow = f;
                true
            }
            None => false,
        },
        _ => return None,
    })
}

/// `grid-auto-rows` / `grid-auto-columns`' `<track-size>+` list (§Grid §7.5).
/// Unlike an explicit template, the value has no `none`, line names, `repeat()`
/// or `subgrid`: every term is one implicit track's size, and the delegate
/// cycles through the list when more implicit tracks are needed. A `minmax()`
/// floor must be inflexible — a share there is not the grammar's `<track-size>`.
fn grid_auto_tracks(ctx: &ValueCtx, t: &str) -> Option<Vec<GridTrack>> {
    let parts: Vec<&str> = split_track_parts(t)
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut tracks = Vec::with_capacity(parts.len());
    for part in parts {
        if part.starts_with('[') || values::strip_func(part, "repeat").is_some() {
            return None;
        }
        let track = grid_track(ctx, part)?;
        tracks.push(track);
    }
    Some(tracks)
}

/// A `grid-template-columns` / `grid-template-rows` list (§Grid §7.2), with
/// the line names the template wrote.
///
/// `none` is the empty list, which is the initial value and leaves a grid to its
/// implicit tracks. The terms are split on whitespace, which is safe because
/// [`split_track_parts`] keeps a `[...]` name set and a parenthesised run —
/// `minmax(100px, 1fr)` — each in one piece, because a name set is one term of
/// the list the way a function is.
///
/// The fill keywords of §7.2.3.2 travel as the repetition they are: their
/// count is the container's own — the grid counts it when it sizes the tracks —
/// so the term is not counted out into tracks here but kept as
/// [`GridTrack::AutoRepeat`], and §7.2.3.1's rules travel with it: at most one
/// per list, and every track in the list a `<fixed-size>`, §7.2's
/// `<auto-track-list>` asking nothing else of one. A template that breaks
/// either rule is no track list the grammar has, and is refused with the
/// declaration rather than handed on to be quietly ignored.
///
/// The value's fourth form is §7.2's `subgrid <line-name-list>?`, which
/// [`grid_subgrid`] answers for: the keyword wears no tracks at all, so the
/// list comes back as [`GridTemplate::Subgrid`] and the names beside it stay
/// empty — the subgrid's own line names are part of the keyword's value, as
/// §7.2's grammar makes them.
fn grid_tracks(ctx: &ValueCtx, t: &str) -> Option<(GridTemplate, Vec<Vec<String>>)> {
    if t == "none" {
        return Some((GridTemplate::Standalone(Vec::new()), Vec::new()));
    }
    let parts: Vec<&str> = split_track_parts(t)
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    // §7.2: the keyword stands alone or before the `<line-name-list>` it names
    // the subgrid's lines with, and a value that wears it anywhere else —
    // beside a track, twice over — is no form of the grammar's, so any term
    // wearing it sends the whole value to the form that reads it.
    if parts.contains(&"subgrid") {
        let names = grid_subgrid(&parts)?;
        return Some((GridTemplate::Subgrid(names), Vec::new()));
    }
    let mut tracks = Vec::new();
    // One set of names per grid line, in line order: the set before a track
    // names the line its track starts at, the trailing set the line after the
    // last. Left empty while the template names no line at all.
    let mut names: Vec<Vec<String>> = Vec::new();
    let mut pending: Option<Vec<String>> = None;
    let mut named = false;
    // §7.2.3.1: at most one auto-repetition in a list, and one that brings the
    // whole list under `<auto-track-list>` — every track a fixed size.
    let mut auto_repeated = false;
    for part in parts {
        if part.starts_with('[') {
            // §7.2's `<line-names>`: one set before a track, or one after the
            // last — two sets in a row are two sets where the grammar has one.
            if pending.is_some() || !part.ends_with(']') {
                return None;
            }
            pending = Some(parse_line_names(&part[1..part.len() - 1])?);
            named = true;
            continue;
        }
        match values::strip_func(part, "repeat") {
            Some(inner) => {
                let args = split_top_level_commas(inner);
                if args.len() != 2 {
                    return None;
                }
                match repeat_fill(args[0]) {
                    // §7.2.3.2's repetition, kept unexpanded: the lines inside
                    // it wear no names, the count not being known here, so the
                    // term takes one name set — the one written for the line it
                    // starts at — and no more.
                    Some(fill) => {
                        if auto_repeated {
                            return None;
                        }
                        auto_repeated = true;
                        let list = grid_auto_repeat_tracks(ctx, args[1])?;
                        tracks.push(GridTrack::AutoRepeat { fill, tracks: list });
                        names.push(pending.take().unwrap_or_default());
                    }
                    // A track — or a repetition, counted out into the tracks it
                    // names. The line before it takes the set written for it, if
                    // any; the lines inside a counted-out repetition wear no
                    // names, §7.2.3's inner list having none to hang here and
                    // the expansion carrying no repetition's own name sets.
                    None => {
                        let list = grid_repeat(ctx, inner)?;
                        let count = list.len();
                        names.push(pending.take().unwrap_or_default());
                        for _ in 1..count {
                            names.push(Vec::new());
                        }
                        tracks.extend(list);
                    }
                }
            }
            None => {
                tracks.push(grid_track(ctx, part)?);
                names.push(pending.take().unwrap_or_default());
            }
        }
    }
    if tracks.is_empty() {
        // Names without a track are no track list — §7.2's grammar asks for at
        // least one track size, and `none` is the word for no tracks at all.
        return None;
    }
    if auto_repeated && !tracks.iter().all(is_fixed_track) {
        // §7.2's `<auto-track-list>`: a list carrying an auto-repetition holds
        // nothing but fixed sizes — a share, an `auto` or an intrinsic keyword
        // beside one, the repetition's own and every other term's alike, makes
        // no list the grammar has.
        return None;
    }
    if !named {
        return Some((GridTemplate::Standalone(tracks), Vec::new()));
    }
    // A named template carries one set per line — one more than it has tracks —
    // the trailing one the set written after the last track, or none.
    names.push(pending.take().unwrap_or_default());
    Some((GridTemplate::Standalone(tracks), names))
}

/// `subgrid <line-name-list>?` (§Grid §7.2/§9) — the value's fourth form,
/// answered for as far as the declaration can answer for it.
///
/// The keyword stands alone, or before the `<line-name-list>` that names the
/// subgrid's lines locally — [`grid_tracks`] has established it is the only
/// term the value wears. The list is `[ <line-names> | <name-repeat> ]+`:
/// name sets as a template writes them, and repetitions of them — §7.2's
/// `<name-repeat>` is `repeat( [ <integer [1,∞]> | auto-fill ] , <line-names>+
/// )`, "for adding line names to subgrids". A repetition's count is a number
/// the sheet wrote, so the sets inside it are counted out here exactly, the
/// way a fixed `repeat()` is counted out into tracks; its `auto-fill` form is
/// refused rather than kept, §7.2.6.2 counting those repetitions out to the
/// subgrid's own span — the parent grid's answer, which no declaration has a
/// road to, the same reason §7.2.3.2's fill keywords waited for the grid to
/// count them. A repetition with no name set inside is no `<name-repeat>`, and
/// a term that is neither a name set nor a repetition is a track size the
/// grammar gives the keyword no company with.
///
/// The excess of the list is kept rather than cut: §7.2's "excess `<line-names>`
/// are ignored" is a used-value rule, and the span that decides the excess is
/// the parent's to answer — the value travels as the sheet wrote it, and the
/// truncation waits for the grid (§9).
fn grid_subgrid(parts: &[&str]) -> Option<Vec<Vec<String>>> {
    let mut names: Vec<Vec<String>> = Vec::new();
    for &part in &parts[1..] {
        if let Some(inner) = values::strip_func(part, "repeat") {
            let args = split_top_level_commas(inner);
            if args.len() != 2 {
                return None;
            }
            let count = match args[0].trim().to_ascii_lowercase().as_str() {
                // §7.2.6.2's count is the subgrid's own span, which the parent
                // grid settles — a declaration has no road to it.
                "auto-fill" | "auto-fit" => return None,
                _ => {
                    let n = values::parse_int(args[0])?;
                    if n < 1 {
                        return None;
                    }
                    let c = usize::try_from(n).ok()?;
                    if c > GRID_REPEAT_MAX_TRACKS {
                        return None;
                    }
                    c
                }
            };
            // `<line-names>+`: at least one set inside the repetition.
            let mut inner_sets: Vec<Vec<String>> = Vec::new();
            for set in split_track_parts(args[1]) {
                if set.is_empty() {
                    continue;
                }
                inner_sets.push(parse_name_set(set)?);
            }
            if inner_sets.is_empty() {
                return None;
            }
            for _ in 0..count {
                for set in &inner_sets {
                    names.push(set.clone());
                }
            }
        } else if part.starts_with('[') {
            names.push(parse_name_set(part)?);
        } else {
            // A track size or any other term beside the keyword.
            return None;
        }
    }
    Some(names)
}

/// One `[...]` term of a `<line-name-list>`, brackets and all — the same shape
/// a template's name sets arrive in, and the same refusals: an unterminated
/// bracket is a term that does not parse.
fn parse_name_set(part: &str) -> Option<Vec<String>> {
    if part.len() < 2 || !part.ends_with(']') {
        return None;
    }
    parse_line_names(&part[1..part.len() - 1])
}

/// `grid-template-areas` (§Grid §7.3): `none | <string>+`, the named areas a
/// grid draws its layout from.
///
/// A row per string, a column per cell: every string tokenizes into named
/// cells — a run of ident code points, the name the cell wears — null cells,
/// a run of one or more `.`, and nothing, whitespace; any other character is
/// a trash token, and a trash token makes the declaration invalid. The names
/// are the string's own code points: §7.3's tokenizer admits names `<ident>`
/// syntax would not — `1st` is a cell like any other — and the strings' case
/// is the area names' case, which is why this reads the value as written.
///
/// The cells of one name are a single named grid area, and §7.3 asks that
/// they fill a single rectangle — a name whose cells are non-rectangular or
/// disconnected is refused with the declaration. What is kept is each area's
/// four edges as grid lines, §3.1's numbering from one, counted out here the
/// way a `repeat()` is counted out into tracks: the delegate reads the edges
/// to resolve placements against — a lone name to the edge of the area
/// wearing it, `<name>-start` and `<name>-end` (§7.3.2) with it — and needs
/// nothing settled here that the grid would settle differently.
///
/// Escapes are no part of an area name here: the engine's strings carry no
/// escape sequences to carry, so a `\` is a trash token like any other.
fn grid_template_areas(v: &str) -> Option<GridTemplateAreas> {
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    for part in values::split_ws(v) {
        let b = part.as_bytes();
        if b.len() < 2 || !matches!(b[0], b'"' | b'\'') || b[b.len() - 1] != b[0] {
            // §7.3's grammar is `<string>+`: a term that is not a string — or
            // one whose quote never closes — is no part of the template.
            return None;
        }
        rows.push(template_row(&part[1..part.len() - 1])?);
    }
    // §7.3: all strings must define the same number of cell tokens, and at
    // least one cell token — rows of different lengths make no rectangle, and
    // a template of nothing at all is `none` spelled the long way.
    let columns = rows.first()?.len();
    if columns == 0 || !rows.iter().all(|row| row.len() == columns) {
        return None;
    }
    let row_count = u16::try_from(rows.len()).ok()?;
    let column_count = u16::try_from(columns).ok()?;
    Some(GridTemplateAreas {
        areas: collect_area_boxes(rows)?,
        row_count,
        column_count,
    })
}

/// The cells of one name, counted out into the bounding box they must fill —
/// §7.3 asks that they fill a single rectangle, and as many cells as the box
/// they span has means exactly the box is filled, while fewer means the
/// name's cells are not one rectangle at all.
fn collect_area_boxes(rows: Vec<Vec<Option<String>>>) -> Option<Vec<GridArea>> {
    let mut boxes: Vec<(String, usize, usize, usize, usize, usize)> = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            let Some(name) = cell else { continue };
            match boxes.iter_mut().find(|(n, ..)| n == name) {
                Some((_, min_r, min_c, max_r, max_c, cells)) => {
                    *min_r = (*min_r).min(r);
                    *min_c = (*min_c).min(c);
                    *max_r = (*max_r).max(r);
                    *max_c = (*max_c).max(c);
                    *cells += 1;
                }
                None => boxes.push((name.clone(), r, c, r, c, 1)),
            }
        }
    }
    let mut areas = Vec::with_capacity(boxes.len());
    for (name, min_r, min_c, max_r, max_c, cells) in boxes {
        if cells != (max_r - min_r + 1) * (max_c - min_c + 1) {
            return None;
        }
        areas.push(GridArea {
            name,
            // §3.1 numbers the lines from one: a cell at row `r` stands
            // between the lines `r + 1` and `r + 2`.
            row_start: u16::try_from(min_r + 1).ok()?,
            row_end: u16::try_from(max_r + 2).ok()?,
            column_start: u16::try_from(min_c + 1).ok()?,
            column_end: u16::try_from(max_c + 2).ok()?,
        });
    }
    Some(areas)
}

/// One template string's cells — §7.3's tokenizer: a run of ident code points
/// a named cell, a run of one or more `.` a null cell, whitespace nothing,
/// and any other character a trash token the declaration cannot wear.
fn template_row(inner: &str) -> Option<Vec<Option<String>>> {
    let mut row: Vec<Option<String>> = Vec::new();
    let mut name = String::new();
    let mut dots = 0usize;
    for c in inner.chars() {
        if c.is_ascii_whitespace() {
            flush_cell(&mut row, &mut name, &mut dots);
        } else if c == '.' {
            if !name.is_empty() {
                flush_cell(&mut row, &mut name, &mut dots);
            }
            dots += 1;
        } else if is_area_ident_char(c) {
            if dots > 0 {
                flush_cell(&mut row, &mut name, &mut dots);
            }
            name.push(c);
        } else {
            return None;
        }
    }
    flush_cell(&mut row, &mut name, &mut dots);
    Some(row)
}

/// One cell's worth of accumulator, settled into the row: a name's run a
/// named cell, a run of dots a null cell, and a half-finished cell nothing.
fn flush_cell(row: &mut Vec<Option<String>>, name: &mut String, dots: &mut usize) {
    if !name.is_empty() {
        row.push(Some(core::mem::take(name)));
    } else if *dots > 0 {
        *dots = 0;
        row.push(None);
    }
}

/// §7.3's cell names are runs of ident code points — letters and digits of
/// any script, `-` and `_` — which is wider than `<ident>` syntax: a name may
/// begin with a digit, §7.3's own note giving `1st` as one.
fn is_area_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}

/// `grid-template` (§Grid §7.4) — the shorthand that sets the row template, the
/// column template and the named areas in one declaration.
///
/// §7.4's value is `<'grid-template-rows'> / <'grid-template-columns'>`: the
/// rows on one side of the one slash, the columns on the other, and a lone
/// `none` for the template with no tracks and no areas at all. A shorthand
/// resets what it speaks for, so the declaration puts the three longhands — the
/// two templates and the areas — back to their initial values before it wears
/// the two sides it was given: the rows side settles `grid-template-rows` and
/// the names it wrote, the columns side `grid-template-columns` and its names,
/// and the areas are whatever the rows side wore inline, `none` where it wore
/// none.
///
/// The rows side is `<'grid-template-rows'>` with §7.3's area strings among its
/// terms: a quoted string is a row of the area template, and the terms beside
/// it — track sizes, line names, repetitions — are the row track list, the same
/// list `grid-template-rows` reads. The strings keep their case, §7.3's area
/// names being case-sensitive, while the track terms fold to the lower case the
/// two longhand properties read theirs in. The columns side is a plain
/// `<'grid-template-columns'>`, track list or `subgrid`, with no area strings:
/// areas are rows, and there is no axis for them sideways.
fn grid_template_shorthand(style: &mut ComputedStyle, v: &str, t: &str, ctx: &ValueCtx) -> bool {
    // §7.4's lone keyword: no tracks and no areas, the three longhands' initial
    // values together.
    if t == "none" {
        style.grid_template_rows = GridTemplate::Standalone(Vec::new());
        style.grid_template_row_names = Vec::new();
        style.grid_template_columns = GridTemplate::Standalone(Vec::new());
        style.grid_template_column_names = Vec::new();
        style.grid_template_areas = None;
        return true;
    }
    // One slash and only one, no `/` of an area string or a bracket counted: the
    // rows on its left, the columns on its right, neither side empty.
    let (rows, cols) = match split_template_slash(v) {
        Some(parts) => parts,
        None => return false,
    };
    let (rows_template, row_names, areas) = match grid_template_rows_side(ctx, rows) {
        Some(parsed) => parsed,
        None => return false,
    };
    let cols_lower = cols.trim().to_ascii_lowercase();
    let (cols_template, col_names) = match grid_tracks(ctx, &cols_lower) {
        Some(parsed) => parsed,
        None => return false,
    };
    style.grid_template_rows = rows_template;
    style.grid_template_row_names = row_names;
    style.grid_template_columns = cols_template;
    style.grid_template_column_names = col_names;
    style.grid_template_areas = areas;
    true
}

/// The rows side of a `grid-template` shorthand: `<'grid-template-rows'>` with
/// §7.3's area strings among its terms.
///
/// The terms split into the area strings — quoted, and kept with their case —
/// and the track terms beside them. The area strings are the area template,
/// counted out the way `grid-template-areas` counts them; the track terms are
/// the row track list, read by [`grid_tracks`] the way `grid-template-rows`
/// reads it. A rows side of area strings and nothing else leaves the rows at
/// `none`, the areas standing on their own the way §7.3 lets them; a rows side
/// of neither is no rows side at all.
fn grid_template_rows_side(
    ctx: &ValueCtx,
    v: &str,
) -> Option<(GridTemplate, Vec<Vec<String>>, Option<GridTemplateAreas>)> {
    let mut areas: Vec<&str> = Vec::new();
    let mut tracks: Vec<&str> = Vec::new();
    for part in split_template_terms(v) {
        if is_area_string(part) {
            areas.push(part);
        } else {
            tracks.push(part);
        }
    }
    let areas = match areas.is_empty() {
        true => None,
        false => Some(grid_template_areas(&areas.join(" "))?),
    };
    let (template, names) = if tracks.is_empty() {
        areas.as_ref()?;
        (GridTemplate::Standalone(Vec::new()), Vec::new())
    } else {
        let lower = tracks.join(" ").to_ascii_lowercase();
        grid_tracks(ctx, &lower)?
    };
    Some((template, names, areas))
}

/// Split a `grid-template` value at its one top-level `/` — the rows on the
/// left, the columns on the right. A `/` inside an area string, a `[...]` name
/// set or a `fn(...)` run is no separator, and a value with no slash at all — or
/// more than one — is no `<'grid-template-rows'> / <'grid-template-columns'>`.
fn split_template_slash(t: &str) -> Option<(&str, &str)> {
    let b = t.as_bytes();
    let (mut depth, mut quote) = (0usize, None);
    let mut found = None::<usize>;
    for (i, &c) in b.iter().enumerate() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                b'"' | b'\'' => quote = Some(c),
                b'[' | b'(' => depth += 1,
                b']' | b')' => depth = depth.saturating_sub(1),
                b'/' if depth == 0 => {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(i);
                }
                _ => {}
            },
        }
    }
    let at = found?;
    let rows = &t[..at];
    let cols = &t[at + 1..];
    if rows.trim().is_empty() || cols.trim().is_empty() {
        return None;
    }
    Some((rows, cols))
}

/// Split a `grid-template` side into its terms: whitespace separates them, and
/// a quoted area string, a `[...]` name set and a `fn(...)` run each stay one
/// piece — the two keepers [`split_track_parts`] and [`values::split_ws`] are
/// between, together here because a rows side wears area strings and track
/// terms at once.
fn split_template_terms(t: &str) -> Vec<&str> {
    let b = t.as_bytes();
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0usize, None, None::<usize>);
    for i in 0..b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                    // As in `values::split_ws`, adjacent area strings are
                    // separate tokens even when a minifier removed the space.
                    if depth == 0 && matches!(b.get(i + 1).copied(), Some(b'"' | b'\'')) {
                        if let Some(st) = start.take() {
                            out.push(&t[st..=i]);
                        }
                    }
                }
            }
            None => match c {
                b'"' | b'\'' => {
                    quote = Some(c);
                    start = Some(start.unwrap_or(i));
                }
                b'[' | b'(' => {
                    depth += 1;
                    start = Some(start.unwrap_or(i));
                }
                b']' | b')' => {
                    depth = depth.saturating_sub(1);
                    start = Some(start.unwrap_or(i));
                }
                _ if depth == 0 && (c as char).is_ascii_whitespace() => {
                    if let Some(st) = start.take() {
                        out.push(&t[st..i]);
                    }
                }
                _ => start = Some(start.unwrap_or(i)),
            },
        }
    }
    if let Some(st) = start {
        out.push(&t[st..]);
    }
    out
}

/// Is this term one of §7.3's area strings — a quoted run, quotes and all? A
/// track term is never quoted, so the quote is all the difference the rows side
/// has to tell the two kinds of term by.
fn is_area_string(part: &str) -> bool {
    let b = part.as_bytes();
    b.len() >= 2 && matches!(b[0], b'"' | b'\'') && b[b.len() - 1] == b[0]
}

/// Split a track list into its terms: whitespace separates them, and a `[...]`
/// name set stays one piece — as a `fn(...)` run does in [`values::split_ws`] —
/// because a name set is one term of the list the way a function is. An
/// unclosed bracket or paren leaves its term unterminated, which the callers
/// refuse as a term that does not parse.
fn split_track_parts(t: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0usize, None::<usize>);
    for (i, c) in t.char_indices() {
        match c {
            '[' | '(' => {
                depth += 1;
                start = Some(start.unwrap_or(i));
            }
            ']' | ')' => {
                depth = depth.saturating_sub(1);
                start = Some(start.unwrap_or(i));
            }
            _ if depth == 0 && c.is_ascii_whitespace() => {
                if let Some(st) = start.take() {
                    out.push(&t[st..i]);
                }
            }
            _ => start = Some(start.unwrap_or(i)),
        }
    }
    if let Some(st) = start {
        out.push(&t[st..]);
    }
    out
}

/// The names inside one `[...]` set — §Grid §7.2's `<line-names>`,
/// `'[' <custom-ident>* ']'`: each term a name, the empty set a set that names
/// nothing. A set arrives with its brackets stripped, one term of the list.
fn parse_line_names(inner: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for part in values::split_ws(inner) {
        if part.is_empty() {
            continue;
        }
        out.push(grid_ident(part)?);
    }
    Some(out)
}

/// A `<custom-ident>` — a line's name, in §Grid §7.2's `<line-names>` and
/// §8.3's `<grid-line>` alike. Not a number, and not one of the keywords the
/// properties themselves wear: §8.3 excludes `span` and `auto` from every
/// `<grid-line>` it gives, `none` is the word a template uses to say it has no
/// tracks, and the CSS-wide keywords are no `<custom-ident>` anywhere. What is
/// left is the sheet's own word for the line, kept as the value carries it.
fn grid_ident(t: &str) -> Option<String> {
    if t.is_empty() || t.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if t.contains(['[', ']', '(', ')']) {
        return None;
    }
    if [
        "auto",
        "span",
        "none",
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
    ]
    .iter()
    .any(|keyword| t.eq_ignore_ascii_case(keyword))
    {
        None
    } else {
        Some(t.to_string())
    }
}

/// One term of a track list: a single sizing, `minmax(a, b)`, or
/// `fit-content(<length-percentage>)`.
fn grid_track(ctx: &ValueCtx, part: &str) -> Option<GridTrack> {
    if let Some(inner) = values::strip_func(part, "fit-content") {
        let args = split_top_level_commas(inner);
        if args.len() != 1 {
            return None;
        }
        let limit = ctx.len(args[0])?;
        // §Grid §7.2's fit-content() takes one non-negative
        // `<length-percentage>`, not auto, an intrinsic keyword, or a share.
        if matches!(limit, Length::Auto | Length::Intrinsic(_)) || !nonnegative_track_length(limit)
        {
            return None;
        }
        return Some(GridTrack::FitContent(limit));
    }
    if let Some(inner) = values::strip_func(part, "minmax") {
        let args = split_top_level_commas(inner);
        if args.len() != 2 {
            return None;
        }
        let min = grid_sizing(ctx, args[0])?;
        let max = grid_sizing(ctx, args[1])?;
        // `<track-size>`'s minmax floor is an `<inflexible-breadth>`, not a
        // flexible share or the function-only `fit-content()` form.
        if !is_inflexible_breadth(&min) {
            return None;
        }
        return Some(GridTrack::MinMax(min, max));
    }
    Some(GridTrack::One(grid_sizing(ctx, part)?))
}

/// The most tracks one repetition may count out. §Grid §7.2.3 admits
/// `<integer [1,∞]>` as the count and says nothing of a bound, but the parser
/// counts the repetition out into tracks here, so the bound is the engine's own:
/// a count past it is refused, as a negative count is, rather than asked for.
const GRID_REPEAT_MAX_TRACKS: usize = 10_000;

/// `repeat(N, <track-list>)` — §Grid §7.2.3's fixed form, counted out into the
/// tracks it names.
///
/// The count is a number the sheet wrote and the inner list is tracks the
/// parser already reads, so the expansion is exact and nothing is settled here
/// that the grid would settle differently. The fill keywords are the notation's
/// other form — [`grid_tracks`] routes them to [`GridTrack::AutoRepeat`] before
/// they reach here, their count being the container's own rather than the
/// sheet's; a first argument that is neither a number nor one of them fails
/// [`values::parse_int`] here as any other word would.
///
/// Two refusals the notation itself gives: the count is `<integer [1,∞]>`, so a
/// count below one is no count, and the notation "can't be nested", so a
/// `repeat()` in the inner list is refused. Two refusals the engine's own shape
/// adds: the repetition is counted out into tracks here, so a count past
/// [`GRID_REPEAT_MAX_TRACKS`] is refused rather than asked for — and a name set
/// in the inner list is refused with it, the repetition's name sets being
/// positional across its repetitions, the last set of one collapsing with the
/// first of the next, a shape the engine's expanded form does not carry.
fn grid_repeat(ctx: &ValueCtx, inner: &str) -> Option<Vec<GridTrack>> {
    let args = split_top_level_commas(inner);
    if args.len() != 2 {
        return None;
    }
    let n = values::parse_int(args[0])?;
    if n < 1 {
        return None;
    }
    let count = usize::try_from(n).ok()?;
    let mut list = Vec::new();
    for part in split_track_parts(args[1]) {
        if part.is_empty() {
            continue;
        }
        if part.starts_with('[') || values::strip_func(part, "repeat").is_some() {
            return None;
        }
        list.push(grid_track(ctx, part)?);
    }
    if list.is_empty() {
        return None;
    }
    let total = count.checked_mul(list.len())?;
    if total > GRID_REPEAT_MAX_TRACKS {
        return None;
    }
    let mut out = Vec::with_capacity(total);
    for _ in 0..count {
        out.extend_from_slice(&list);
    }
    Some(out)
}

/// §Grid §7.2.3.1's two fill keywords — the first argument of a `repeat()`
/// that is not a number. The value arrives lowered, and the comparison is
/// lowered with it, so `AUTO-FILL` is the keyword it looks like.
fn repeat_fill(arg: &str) -> Option<GridRepeatFill> {
    match arg.trim().to_ascii_lowercase().as_str() {
        "auto-fill" => Some(GridRepeatFill::Fill),
        "auto-fit" => Some(GridRepeatFill::Fit),
        _ => None,
    }
}

/// `repeat(auto-fill, ...)` / `repeat(auto-fit, ...)`'s inner list — §Grid
/// §7.2.3.1's `<auto-repeat>`: `[ <line-names>? <fixed-size> ]+ <line-names>?`.
///
/// The inner tracks are the `<fixed-size>`s the form asks for — a definite
/// breadth, or a `minmax()` a definite breadth stands at one end of — and a
/// term that is not one is refused here: a share, an `auto` or an intrinsic
/// keyword gives the grid nothing to count repetitions with. A `repeat()` in
/// the inner list is refused as the notation's nesting always is, and a name
/// set as inside a counted-out repetition: the unexpanded term carries no
/// repetition's own name sets, the lines inside it not being numbered until
/// the grid counts them.
fn grid_auto_repeat_tracks(ctx: &ValueCtx, inner: &str) -> Option<Vec<GridTrack>> {
    let mut list = Vec::new();
    for part in split_track_parts(inner) {
        if part.is_empty() {
            continue;
        }
        if part.starts_with('[') || values::strip_func(part, "repeat").is_some() {
            return None;
        }
        let track = grid_track(ctx, part)?;
        if !is_fixed_track(&track) {
            return None;
        }
        list.push(track);
    }
    if list.is_empty() {
        return None;
    }
    Some(list)
}

/// §7.2's `<fixed-breadth>`: a `<length-percentage>` — every unit this engine
/// folds to a length or to a share of a reference, and neither `auto`, nor an
/// intrinsic keyword, nor a flex.
fn is_fixed_breadth(s: &GridSizing) -> bool {
    !matches!(
        s,
        GridSizing::Fr(_)
            | GridSizing::Length(Length::Auto)
            | GridSizing::Length(Length::Intrinsic(_))
    )
}

/// §7.2's `<inflexible-breadth>`: a `<fixed-breadth>`, or `auto`, `min-content`
/// or `max-content` — every track breadth but a share.
fn is_inflexible_breadth(s: &GridSizing) -> bool {
    is_fixed_breadth(s)
        || matches!(
            s,
            GridSizing::Length(Length::Auto)
                | GridSizing::Length(Length::Intrinsic(
                    Intrinsic::MinContent | Intrinsic::MaxContent
                ))
        )
}

/// §7.2.3.1's `<fixed-size>`: a `<fixed-breadth>`, or a `minmax()` with a
/// `<fixed-breadth>` floor and any `<track-breadth>` ceiling, or an
/// `<inflexible-breadth>` floor and a `<fixed-breadth>` ceiling. §7.2.3.2's
/// repetitions are counted from sizes the grid can settle, and §7.2's
/// `<auto-track-list>` holds nothing else — every track of a list carrying an
/// auto-repetition, the repetition's own and every other term's alike, is one.
fn is_fixed_track(t: &GridTrack) -> bool {
    match t {
        GridTrack::One(s) => is_fixed_breadth(s),
        GridTrack::MinMax(a, b) => {
            is_fixed_breadth(a) || (is_inflexible_breadth(a) && is_fixed_breadth(b))
        }
        GridTrack::FitContent(_) => false,
        GridTrack::AutoRepeat { tracks, .. } => tracks.iter().all(is_fixed_track),
    }
}

/// One side of a track's sizing: `Nfr`, or a length, percentage or keyword.
///
/// A negative share is refused — §Grid §7.2.1 weighs a flexible track's factor
/// and admits only `<flex [0,∞]>`, so a negative one has no reading here.
/// `0fr` is kept: it is a share of nothing, which is a different answer from a
/// term the grammar does not have.
fn grid_sizing(ctx: &ValueCtx, t: &str) -> Option<GridSizing> {
    let lower = t.to_ascii_lowercase();
    if let Some(share) = lower.strip_suffix("fr") {
        let n = values::parse_float(share.trim())?;
        return if n.is_finite() && n >= 0.0 {
            Some(GridSizing::Fr(n))
        } else {
            None
        };
    }
    let length = ctx.len(&lower)?;
    // `<length-percentage [0,∞]>` admits no negative breadth. A calc with
    // mixed references can be checked by the delegate; an unambiguously
    // negative one is refused here. Bare `fit-content` is not a track breadth:
    // only the function form with its limit argument belongs to the grammar.
    if matches!(length, Length::Intrinsic(Intrinsic::FitContent))
        || !nonnegative_track_length(length)
    {
        return None;
    }
    Some(GridSizing::Length(length))
}

/// Whether a parsed length can be a non-negative track breadth. The numeric
/// components of a calc are kept separately because their references differ;
/// reject only when every component is non-positive and at least one is negative.
fn nonnegative_track_length(length: Length) -> bool {
    match length {
        Length::Px(v)
        | Length::Percent(v)
        | Length::Em(v)
        | Length::Rem(v)
        | Length::Ex(v)
        | Length::Ch(v)
        | Length::Vw(v)
        | Length::Vh(v)
        | Length::Vmin(v)
        | Length::Vmax(v) => v.is_finite() && v >= 0.0,
        Length::Calc { px, em, percent } => {
            px.is_finite()
                && em.is_finite()
                && percent.is_finite()
                && !(px <= 0.0
                    && em <= 0.0
                    && percent <= 0.0
                    && (px < 0.0 || em < 0.0 || percent < 0.0))
        }
        Length::Auto | Length::Intrinsic(_) | Length::Zero => true,
    }
}

/// One side of a placement shorthand (§Grid §8.4): a `<grid-line>`, and the
/// `auto` the grammar gives an omitted side.
///
/// The two sides are split on the slash. When the second is omitted and the
/// first is a lone `<custom-ident>`, §8.4 sets the end longhand to that name
/// too — a name alone says both edges stand on the line it names; any other
/// first value leaves the end `auto`.
fn grid_line_pair(t: &str) -> Option<(GridLine, GridLine)> {
    let mut sides = t.split('/');
    let start = grid_line(sides.next()?)?;
    let end = match sides.next() {
        None => named_again(&start),
        Some(end) => grid_line(end)?,
    };
    if sides.next().is_some() {
        return None;
    }
    Some((start, end))
}

/// §8.4's omitted-end rule: an omitted end longhand repeats a lone
/// `<custom-ident>` start, and is `auto` for every other start.
fn named_again(start: &GridLine) -> GridLine {
    match start {
        GridLine::Named(name, 0) => GridLine::Named(name.clone(), 0),
        _ => GridLine::Auto,
    }
}

/// The four longhands `grid-area` sets, in the order the shorthand resolves
/// them — row-start, column-start, row-end, column-end, counter-clockwise and
/// not the way `margin` runs (§Grid §8.4). A side the value does not reach is
/// `auto` — unless the start it follows is a lone `<custom-ident>`, which §8.4
/// repeats across the end beside it — and one value that is a name alone fills
/// all four with.
fn grid_area(t: &str) -> Option<(GridLine, GridLine, GridLine, GridLine)> {
    let mut sides = t.split('/');
    let row_start = grid_line(sides.next()?)?;
    let (col_start, row_end, col_end) = match (sides.next(), sides.next(), sides.next()) {
        // One value: a lone name fills all four (§8.4), and a lone number
        // reaches row-start alone.
        (None, _, _) => match &row_start {
            GridLine::Named(name, 0) => {
                let named = GridLine::Named(name.clone(), 0);
                (named.clone(), named.clone(), named)
            }
            _ => (GridLine::Auto, GridLine::Auto, GridLine::Auto),
        },
        (Some(cs), None, _) => {
            let cs = grid_line(cs)?;
            let re = named_again(&row_start);
            let ce = named_again(&cs);
            (cs, re, ce)
        }
        (Some(cs), Some(re), None) => {
            let cs = grid_line(cs)?;
            let re = grid_line(re)?;
            let ce = named_again(&cs);
            (cs, re, ce)
        }
        (Some(cs), Some(re), Some(ce)) => (grid_line(cs)?, grid_line(re)?, grid_line(ce)?),
    };
    if sides.next().is_some() {
        return None;
    }
    Some((row_start, col_start, row_end, col_end))
}

/// One `<grid-line>` (§Grid §8.3): `auto`, a line number, a line's name, or a
/// span — of whole tracks, or to the nth line wearing a name.
///
/// A line number counts the grid's lines from either end — §Grid §3.1 numbers
/// them from one, so `0` is no line and makes the declaration invalid, and a
/// negative one counts back from the end of the explicit grid, which only the
/// grid can answer for. A name names a line the template wrote one for, and
/// §8.3 counts the lines wearing it: a name alone is the first, a name beside
/// an integer the nth of them, a negative integer counting back as a plain
/// number does. A `span` covers whole tracks — by number, or to the nth line
/// wearing a name, the integer defaulting to one.
///
/// §8.3 excludes `span` and `auto` from the `<custom-ident>` every one of its
/// productions wears, and [`grid_ident`] keeps the rest of the keywords the
/// properties use out of the names too.
fn grid_line(t: &str) -> Option<GridLine> {
    let parts = values::split_ws(t);
    match parts.as_slice() {
        [one] => grid_line_one(one),
        [kw, n] if kw.eq_ignore_ascii_case("span") => {
            if let Some(k) = values::parse_int(n) {
                if k < 1 {
                    return None;
                }
                return u16::try_from(k).ok().map(GridLine::Span);
            }
            grid_ident(n).map(|name| GridLine::NamedSpan(name, 1))
        }
        [a, b] => grid_line_two(a, b),
        [kw, a, b] if kw.eq_ignore_ascii_case("span") => grid_span_two(a, b),
        _ => None,
    }
}

/// `[ <integer> && <custom-ident>? ]` — §8.3's nth line wearing a name, the two
/// in either order. Zero is no line, as it is nowhere in §8.3's grammar.
fn grid_line_two(a: &str, b: &str) -> Option<GridLine> {
    let (n, name) = if let Some(n) = values::parse_int(a) {
        (n, b)
    } else {
        (values::parse_int(b)?, a)
    };
    if n == 0 {
        return None;
    }
    let name = grid_ident(name)?;
    i16::try_from(n).ok().map(|n| GridLine::Named(name, n))
}

/// `span && [ <integer> || <custom-ident> ]` — §8.3's span counted to the nth
/// line wearing a name, the two in either order; a span of a name alone is the
/// first line wearing it, the integer defaulting to one.
fn grid_span_two(a: &str, b: &str) -> Option<GridLine> {
    let (n, name) = if let Some(n) = values::parse_int(a) {
        (n, b)
    } else {
        (values::parse_int(b)?, a)
    };
    if n < 1 {
        return None;
    }
    let name = grid_ident(name)?;
    u16::try_from(n).ok().map(|k| GridLine::NamedSpan(name, k))
}

fn grid_line_one(t: &str) -> Option<GridLine> {
    if t.eq_ignore_ascii_case("auto") {
        return Some(GridLine::Auto);
    }
    if let Some(n) = values::parse_int(t) {
        if n == 0 {
            return None;
        }
        return i16::try_from(n).ok().map(GridLine::Line);
    }
    // A lone `<custom-ident>`: the first line wearing the name, which §8.3
    // reads as the integer one written beside it. The zero says a name with no
    // number beside it — the shape the delegate resolves an area's edge with,
    // now that §7.3 lets a template write areas.
    grid_ident(t).map(|name| GridLine::Named(name, 0))
}

/// `grid-auto-flow` (§Grid §7.7): `[ row | column ] || dense`. A bare `dense`
/// flows along rows, the axis the algorithm starts on.
fn grid_auto_flow(t: &str) -> Option<GridAutoFlow> {
    match values::split_ws(t).as_slice() {
        ["row"] => Some(GridAutoFlow::Row),
        ["column"] => Some(GridAutoFlow::Column),
        ["dense"] | ["row", "dense"] => Some(GridAutoFlow::RowDense),
        ["column", "dense"] => Some(GridAutoFlow::ColumnDense),
        _ => None,
    }
}

/// Split on the commas that separate a function's arguments, leaving any comma
/// inside a nested function alone. `minmax(100px, 1fr)` has one at the top level;
/// a `calc()` inside an argument would not.
fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

/// One value of `gap` / `row-gap` / `column-gap`: a length in pixels, or
/// `normal` — the `None` the computed style keeps the word as. §Grid §9 gives
/// `normal` a second reading on a subgrid — the parent grid's own gutters —
/// which is why the word cannot fold here to the zero it means on an ordinary
/// grid: the fold would spend the word before the parent is in scope to read
/// it against, and a subgrid that wrote nothing would part its tracks by the
/// parent's gutters no more than by a zero it never asked for.
fn gap_value(ctx: &ValueCtx, t: &str) -> Option<Option<f32>> {
    if t == "normal" {
        return Some(None);
    }
    ctx.px(t).map(Some)
}

/// `flex: 1` means `1 1 0`, `flex: auto` means `1 1 auto`, `flex: none` means
/// `0 0 auto`; two or three values set grow, shrink and basis directly.
fn flex_shorthand(style: &mut ComputedStyle, t: &str, ctx: &ValueCtx) -> bool {
    let parts = values::split_ws(t);
    if parts.is_empty() || parts.len() > 3 {
        return false;
    }
    if parts.len() == 1 {
        return match parts[0] {
            "none" => {
                style.flex_grow = 0.0;
                style.flex_shrink = 0.0;
                style.flex_basis = Length::Auto;
                true
            }
            "auto" => {
                style.flex_grow = 1.0;
                style.flex_shrink = 1.0;
                style.flex_basis = Length::Auto;
                true
            }
            "initial" => {
                style.flex_grow = 0.0;
                style.flex_shrink = 1.0;
                style.flex_basis = Length::Auto;
                true
            }
            one => match values::parse_float(one) {
                // A bare grow makes the basis `0`, which is what makes
                // `flex: 1` distribute space instead of content.
                Some(g) if g >= 0.0 => {
                    style.flex_grow = g;
                    style.flex_shrink = 1.0;
                    style.flex_basis = Length::Zero;
                    true
                }
                Some(_) => false,
                None => match ctx.len(one) {
                    Some(basis) => {
                        style.flex_grow = 0.0;
                        style.flex_shrink = 1.0;
                        style.flex_basis = basis;
                        true
                    }
                    None => false,
                },
            },
        };
    }
    let grow = match values::parse_float(parts[0]) {
        Some(g) if g >= 0.0 => g,
        _ => return false,
    };
    let (shrink, basis_src) = if parts.len() == 3 {
        match values::parse_float(parts[1]) {
            Some(s) if s >= 0.0 => (s, parts[2]),
            _ => return false,
        }
    } else {
        (1.0, parts[1])
    };
    let basis = if basis_src == "auto" {
        Length::Auto
    } else {
        match ctx.len(basis_src) {
            Some(l) => l,
            None => return false,
        }
    };
    style.flex_grow = grow;
    style.flex_shrink = shrink;
    style.flex_basis = basis;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_declarations;

    /// §CSS-TEXT-4: `text-wrap` has one keyword that refuses the breaker; a
    /// keyword it does not know is an ignored declaration, which lands the box
    /// on the same initial value the balancing keywords would fold to.
    #[test]
    fn text_wrap_reads_its_refusal() {
        let nowrap = applied_from(&ComputedStyle::default(), &["text-wrap: nowrap"]);
        assert_eq!(nowrap.text_wrap, TextWrap::Nowrap);
        let wrap = applied_from(&ComputedStyle::default(), &["text-wrap: wrap"]);
        assert_eq!(wrap.text_wrap, TextWrap::Wrap);
        let mut style = ComputedStyle::default();
        let mut ctx = ValueCtx::default();
        let decls = parse_declarations("text-wrap: balance");
        assert!(
            !apply(&mut style, &ComputedStyle::default(), &decls[0], &mut ctx),
            "a keyword the table does not know is an ignored declaration"
        );
        assert_eq!(style.text_wrap, TextWrap::Wrap);
    }

    /// The `flex-flow` shorthand reads its direction and its wrap in either
    /// order, each of them once; a component it cannot read refuses the
    /// declaration whole.
    #[test]
    fn flex_flow_reads_its_two_components() {
        let column = applied_from(&ComputedStyle::default(), &["flex-flow: column"]);
        assert_eq!(column.flex_direction, FlexDirection::Column);
        assert!(!column.flex_wrap, "a lone direction leaves the wrap alone");
        let wrap_first = applied_from(&ComputedStyle::default(), &["flex-flow: wrap column"]);
        assert_eq!(
            wrap_first.flex_direction,
            FlexDirection::Column,
            "the order of the two components is free"
        );
        assert!(wrap_first.flex_wrap);
        let row_wrap = applied_from(&ComputedStyle::default(), &["flex-flow: row wrap"]);
        assert_eq!(row_wrap.flex_direction, FlexDirection::Row);
        assert!(row_wrap.flex_wrap);
        let over_longhand = applied_from(
            &ComputedStyle::default(),
            &["flex-direction: column", "flex-flow: row wrap"],
        );
        assert_eq!(
            over_longhand.flex_direction,
            FlexDirection::Row,
            "the shorthand later in the sheet answers for the longhand before it"
        );
        assert!(over_longhand.flex_wrap);
        let mut style = ComputedStyle::default();
        let mut ctx = ValueCtx::default();
        let decls = parse_declarations("flex-flow: sideways");
        assert!(
            !apply(&mut style, &ComputedStyle::default(), &decls[0], &mut ctx),
            "a component the shorthand cannot read refuses the declaration whole"
        );
        assert_eq!(
            style.flex_direction,
            FlexDirection::Row,
            "the refusal leaves the style as it was"
        );
        assert!(!style.flex_wrap);
    }

    /// Apply declarations the way the cascade does: the element's own font size
    /// and current colour carry over from one declaration to the next.
    fn applied_from(parent: &ComputedStyle, lines: &[&str]) -> ComputedStyle {
        let mut ctx = ValueCtx {
            font_size: parent.font.size,
            root_font_size: parent.font.size,
            parent_font_size: parent.font.size,
            parent_weight: parent.font.weight,
            current_color: parent.color,
            ..ValueCtx::default()
        };
        let mut style = ComputedStyle::default();
        style.inherit_from(parent);
        for line in lines {
            let decls = parse_declarations(line);
            assert_eq!(
                decls.len(),
                1,
                "`{line}` must parse as exactly one declaration"
            );
            assert!(
                apply(&mut style, parent, &decls[0], &mut ctx),
                "`{line}` should be understood"
            );
            ctx.font_size = style.font.size;
            ctx.current_color = style.color;
            ctx.parent_weight = style.font.weight;
        }
        style
    }

    fn applied(lines: &[&str]) -> ComputedStyle {
        applied_from(&ComputedStyle::default(), lines)
    }

    /// One declaration and its verdict, for the values that must be refused.
    fn verdict(line: &str) -> bool {
        let decls = parse_declarations(line);
        assert_eq!(
            decls.len(),
            1,
            "`{line}` must parse as exactly one declaration"
        );
        let mut style = ComputedStyle::default();
        apply(
            &mut style,
            &ComputedStyle::default(),
            &decls[0],
            &mut ValueCtx::default(),
        )
    }

    /// `overflow-wrap` has one question to answer — which words may be cut — and the name the
    /// draft left behind answers it too. `break-all` belongs to `word-break` (§CSS-TEXT-3 §5.1),
    /// so it is refused here rather than taken for its neighbours.
    #[test]
    fn overflow_wrap_says_which_words_may_be_cut() {
        assert_eq!(
            applied(&["overflow-wrap: break-word"]).overflow_wrap,
            OverflowWrap::BreakWord
        );
        assert_eq!(
            applied(&["overflow-wrap: anywhere"]).overflow_wrap,
            OverflowWrap::Anywhere
        );
        assert_eq!(
            applied(&["word-wrap: break-word"]).overflow_wrap,
            OverflowWrap::BreakWord,
            "the draft's name means the same thing"
        );
        assert_eq!(
            applied_from(&applied(&["overflow-wrap: anywhere"]), &["color: red"]).overflow_wrap,
            OverflowWrap::Anywhere,
            "and it is inherited: a paragraph's cut words are the words inside it"
        );
        for bad in [
            "overflow-wrap: break-all",
            "overflow-wrap: break-words",
            "word-wrap: maybe",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
    }

    /// `word-break` says where lines may break within a word: `break-all` puts a break
    /// opportunity between every two characters, `keep-all` forbids breaking within words the
    /// breaker already keeps whole, and the deprecated `break-word` acts as `overflow-wrap:
    /// anywhere` whatever the sheet says of that property (§CSS-TEXT-3 §5.1).
    #[test]
    fn word_break_says_where_lines_may_break_within_a_word() {
        assert_eq!(
            applied(&["word-break: break-all"]).word_break,
            WordBreak::BreakAll
        );
        assert_eq!(
            applied(&["word-break: keep-all"]).word_break,
            WordBreak::KeepAll
        );
        assert_eq!(
            applied(&["word-break: normal"]).word_break,
            WordBreak::Normal,
            "the initial value, written out"
        );
        assert_eq!(
            applied(&["word-break: break-word"]).word_break,
            WordBreak::BreakWord,
            "the deprecated keyword is still a keyword"
        );
        assert_eq!(
            applied_from(&applied(&["word-break: break-all"]), &["color: red"]).word_break,
            WordBreak::BreakAll,
            "and it is inherited: a paragraph's cut words are the words inside it"
        );
        for bad in [
            "word-break: anywhere",
            "word-break: break-words",
            "word-break: maybe",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
    }

    /// `hyphens` says whether words may be broken at hyphenation opportunities, and by what:
    /// the conditional hyphen under `manual`, the dictionary's under `auto`, neither under
    /// `none` (§CSS-TEXT-4 §6.3.1). The initial value is `manual` — the soft hyphen is
    /// honoured, the dictionary is not.
    #[test]
    fn hyphens_says_where_words_may_break() {
        assert_eq!(applied(&["hyphens: auto"]).hyphens, Hyphens::Auto);
        assert_eq!(
            applied(&["hyphens: manual"]).hyphens,
            Hyphens::Manual,
            "the initial value, written out"
        );
        assert_eq!(applied(&["hyphens: none"]).hyphens, Hyphens::None);
        assert_eq!(
            ComputedStyle::default().hyphens,
            Hyphens::Manual,
            "the initial value is `manual`: the soft hyphen is honoured, the dictionary is not"
        );
        assert_eq!(
            applied_from(&applied(&["hyphens: auto"]), &["color: red"]).hyphens,
            Hyphens::Auto,
            "and it is inherited: a paragraph's hyphenation is the words inside it"
        );
        for bad in [
            "hyphens: anywhere",
            "hyphens: break-all",
            "hyphens: maybe",
            "hyphens: 2",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
    }

    #[test]
    fn longhands_shorthands_and_refusals() {
        let s = applied(&["display: flex", "margin: 1px 2%", "width: calc(100% - 2em)"]);
        assert_eq!(s.display, Display::Flex);
        assert_eq!(
            applied(&["display: inline-flex"]).display,
            Display::InlineFlex
        );
        assert_eq!(
            applied(&["display: inline-grid"]).display,
            Display::InlineGrid
        );
        assert_eq!(s.margin.top, Length::Px(1.0));
        assert_eq!(
            s.margin.left,
            Length::Percent(0.02),
            "the 2-value mirroring"
        );
        assert_eq!(
            s.width,
            Length::Calc {
                px: 0.0,
                em: -2.0,
                percent: 1.0
            }
        );

        let s = applied(&[
            "margin: 10px auto",
            "max-width: none",
            "overflow: hidden auto",
        ]);
        assert!(s.margin.has_auto());
        assert!(s.max_width.is_auto(), "`none` means no limit");
        assert_eq!(s.overflow_x, Overflow::Hidden);
        assert_eq!(s.overflow_y, Overflow::Auto);

        for bad in [
            "padding: auto",
            "width: 1.5",
            "display: flexbox",
            "opacity: fifty",
            "position: sticky-ish",
            "margin: 1px 2px 3px 4px 5px",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
    }

    #[test]
    fn inset_shorthand_is_the_four_offsets_together() {
        let s = applied(&["position: absolute", "inset: 1px 2px 3px 4px"]);
        assert_eq!(s.inset.top, Length::Px(1.0));
        assert_eq!(
            s.inset.right,
            Length::Px(2.0),
            "the shorthand order is clockwise from the top"
        );
        assert_eq!(s.inset.bottom, Length::Px(3.0));
        assert_eq!(s.inset.left, Length::Px(4.0));

        let s = applied(&["inset: 0"]);
        assert_eq!(s.inset.left, Length::Zero, "one value sets every edge");
        assert_eq!(
            s.inset.top,
            Length::Zero,
            "and a bare `0` is an offset, not `auto`"
        );

        // `auto` is the initial value of an offset, so unlike `padding: auto` this
        // shorthand has to take it — and a vertical percentage resolves against
        // the containing block's height, which is layout's job, not the parser's.
        let s = applied(&["inset: auto 10%"]);
        assert!(s.inset.top.is_auto());
        assert_eq!(
            s.inset.left,
            Length::Percent(0.1),
            "the 2-value mirroring repeats top/bottom and left/right"
        );
        assert_eq!(s.inset.right, Length::Percent(0.1));

        assert!(!verdict("inset: 1px 2px 3px 4px 5px"));
        assert!(!verdict("inset: nowhere"));
    }

    #[test]
    fn logical_insets_read_along_the_writing_mode() {
        // §6.6's logical properties wear the writing mode's axes as names: in a
        // horizontal-tb left-to-right mode the inline pair is left-right and the
        // block pair top-bottom, and a lone value answers for both ends.
        let s = applied(&["padding-inline: 1rem 2rem"]);
        assert_eq!(s.padding.left, Length::Rem(1.0));
        assert_eq!(s.padding.right, Length::Rem(2.0));
        assert_eq!(
            s.padding.top,
            Length::Zero,
            "the block axes keep their initial"
        );

        let s = applied(&["padding-inline: 3rem"]);
        assert_eq!(s.padding.left, Length::Rem(3.0));
        assert_eq!(
            s.padding.right,
            Length::Rem(3.0),
            "a lone value answers for both"
        );

        let s = applied(&["padding-inline-start: 1rem", "padding-block-end: 2rem"]);
        assert_eq!(s.padding.left, Length::Rem(1.0));
        assert_eq!(s.padding.bottom, Length::Rem(2.0));

        let s = applied(&["margin-inline: auto 0", "inset-inline: 4px 8px"]);
        assert!(
            s.margin.left.is_auto(),
            "a margin takes auto on either axis"
        );
        assert_eq!(s.margin.right, Length::Zero);
        assert_eq!(s.inset.left, Length::Px(4.0));
        assert_eq!(s.inset.right, Length::Px(8.0));

        let s = applied(&[
            "inline-size: 100%",
            "block-size: 20px",
            "min-inline-size: max-content",
        ]);
        assert_eq!(s.width, Length::Percent(1.0));
        assert_eq!(s.height, Length::Px(20.0));
        assert_eq!(s.min_width, Length::Intrinsic(Intrinsic::MaxContent));

        for bad in [
            "padding-inline: auto",
            "padding-inline: 1px 2px 3px",
            "margin-inline: nowhere",
            "inline-size: 2",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
    }

    #[test]
    fn em_and_rem_mean_different_things_per_field() {
        let s = applied(&[
            "font-size: 10px",
            "padding: 2em",
            "text-indent: 1em",
            "line-height: 1.5",
        ]);
        assert_eq!(
            s.padding.top,
            Length::Em(2.0),
            "a Length field stays relative"
        );
        assert_eq!(
            s.text_indent,
            Length::Em(1.0),
            "an indent keeps its shape for the block that wears it, the `10px` of the rule beside it \
             being no answer until the block has one"
        );
        assert_eq!(
            s.font.line_height,
            LineHeight::Number(1.5),
            "a unitless line-height keeps the ratio it is, rather than the 15px this box happens to measure"
        );
        assert_eq!(
            s.font.line_box(),
            15.0,
            "and the box it was written on measures it off its own size"
        );
        // `rem` belongs to the root, whatever this element's size is.
        let s = applied(&["font-size: 40px", "margin: 1rem"]);
        assert_eq!(
            s.margin.top,
            Length::Rem(1.0),
            "layout divides by the root size later"
        );
        assert_eq!(
            s.margin.right,
            Length::Rem(1.0),
            "one value sets all four sides"
        );
    }

    #[test]
    fn font_shorthand_carries_every_part() {
        let s = applied(&["font: italic bold 12px/2 \"Times New Roman\", serif"]);
        assert_eq!(s.font.size, 12.0);
        assert_eq!(
            s.font.line_height,
            LineHeight::Number(2.0),
            "the unitless number is kept as the ratio, which the size it rode with multiplies"
        );
        assert_eq!(s.font.line_box(), 24.0, "12px of it is 24px of line");
        assert_eq!(s.font.weight, 700);
        assert_eq!(s.font.style, FontStyle::Italic);
        assert_eq!(s.font.families[0], "Times New Roman");
        assert_eq!(s.font.families[1], "serif");
        assert!(!verdict("font: italic bold"), "no size and no family list");
        assert!(!verdict("font: 12px"));
    }

    /// §CSS21 §10.8 gives `line-height` `<number> | <length> | <percentage> | normal`, and the
    /// three non-keyword shapes are three different promises, so the parser keeps all three
    /// rather than folding them into pixels on the spot.
    #[test]
    fn a_line_height_is_kept_in_the_shape_the_spec_wrote_it_in() {
        assert_eq!(
            applied(&["line-height: normal"]).font.line_height,
            LineHeight::Normal,
            "the keyword leaves the leading to the font"
        );
        for (text, want) in [
            ("line-height: 1.5", LineHeight::Number(1.5)),
            ("line-height: 0", LineHeight::Number(0.0)),
            ("line-height: calc(1.2)", LineHeight::Number(1.2)),
            (
                "line-height: calc(14 / 11)",
                LineHeight::Number(14.0 / 11.0),
            ),
            (
                "line-height: calc(1.2px)",
                LineHeight::Length(Length::Px(1.2)),
            ),
            ("line-height: 20px", LineHeight::Length(Length::Px(20.0))),
            ("line-height: 2em", LineHeight::Length(Length::Em(2.0))),
            // A share is a value of this property and used to be refused outright, because the
            // fold had no reference to measure it against and the refusal was read as the
            // property's own reading. It has one at last, and it is this box's font size.
            (
                "line-height: 150%",
                LineHeight::Length(Length::Percent(1.5)),
            ),
            ("line-height: 1ex", LineHeight::Length(Length::Ex(1.0))),
        ] {
            assert_eq!(applied(&[text]).font.line_height, want, "`{text}`");
        }

        // `rem` and the viewport units keep the references they were given before any box was
        // styled, so they are folded where they land and never reach a line box as a term.
        let s = applied(&["font-size: 40px", "line-height: 2rem"]);
        assert_eq!(
            s.font.line_height,
            LineHeight::Length(Length::Px(32.0)),
            "a `rem` is the root's, not this box's"
        );

        // A number that is not a number, and a keyword the property does not have.
        for text in [
            "line-height: tall",
            "line-height: auto",
            "line-height: NaN",
            "line-height: infinity",
        ] {
            assert!(!verdict(text), "`{text}` is not a line-height");
        }
    }

    /// The `em` of a line-height and the `em` of a share are both measured by the box the
    /// declaration was written on, and that box's size is only settled once the block has been
    /// read — so the order of two declarations in it cannot be allowed to pick the answer.
    #[test]
    fn a_line_height_written_before_its_own_size_means_the_same_as_after_it() {
        for lines in [
            ["line-height: 2em", "font-size: 30px"],
            ["font-size: 30px", "line-height: 2em"],
        ] {
            let s = applied(&lines);
            assert_eq!(
                s.font.line_box(),
                60.0,
                "{lines:?}: two `em` of the size the block settles on, whichever came first"
            );
        }
        for lines in [
            ["line-height: 150%", "font-size: 40px"],
            ["font-size: 40px", "line-height: 150%"],
        ] {
            let s = applied(&lines);
            assert_eq!(
                s.font.line_box(),
                60.0,
                "{lines:?}: a share of the same late figure"
            );
        }
        // A ratio does not even need the size, which is why it can travel.
        let s = applied(&["line-height: 2", "font-size: 30px"]);
        assert_eq!(s.font.line_height, LineHeight::Number(2.0));
        assert_eq!(s.font.line_box(), 60.0);
    }

    /// §CSS-TEXT-3 §7.2 gives `letter-spacing` `normal | <length>` and computes it to "an absolute
    /// length" — a length, then, and one that stays unweighed until a font is on hand to make it
    /// absolute. A share is the one thing its grammar does not offer.
    #[test]
    fn a_letter_spacing_is_kept_as_the_length_it_was_written_as() {
        assert_eq!(
            applied(&["letter-spacing: normal"]).font.letter_spacing,
            Length::Zero,
            "the keyword leaves the glyphs the room the font already gives them"
        );
        for (text, want) in [
            ("letter-spacing: 4px", Length::Px(4.0)),
            ("letter-spacing: -2px", Length::Px(-2.0)),
            ("letter-spacing: .5em", Length::Em(0.5)),
            ("letter-spacing: 1ex", Length::Ex(1.0)),
            (
                "letter-spacing: calc(1em + 2px)",
                Length::Calc {
                    px: 2.0,
                    em: 1.0,
                    percent: 0.0,
                },
            ),
        ] {
            assert_eq!(
                applied(&[text]).font.letter_spacing,
                want,
                "`{text}` is kept whole for the font to weigh"
            );
        }

        // `rem` is the root's measure and the viewport the window's, both settled before this box was
        // styled, so those fold where they land — as they do for every other property.
        let s = applied(&["font-size: 40px", "letter-spacing: 2rem"]);
        assert_eq!(
            s.font.letter_spacing,
            Length::Px(32.0),
            "2rem is the root's 16px, not this box's 40"
        );

        // A share has no reference to be a share of (§7.2 names none), and a bare number is the
        // spelling `line-height` keeps for itself.
        for text in [
            "letter-spacing: 150%",
            "letter-spacing: 1.5",
            "letter-spacing: calc(1em + 10%)",
            "letter-spacing: auto",
            "letter-spacing: wide",
        ] {
            assert!(!verdict(text), "`{text}` is not a letter-spacing");
        }

        // The keyword that starts both properties off is understood by both, and both keep what it
        // computes to: zero, the length the style struct starts on.
        assert_eq!(
            applied(&["word-spacing: normal"]).font.word_spacing,
            Length::Zero
        );
    }

    /// §CSS-TEXT-4 §8.1 gives `word-spacing` `normal | <length-percentage>` and computes it to "an
    /// absolute length and/or a percentage" — a length kept whole for the font of the box that wears
    /// it to weigh, and a share kept as a share, since §8.1's note resolves it against the used
    /// font-size of the element it applies to.
    #[test]
    fn a_word_spacing_is_kept_as_the_length_or_share_it_was_written_as() {
        assert_eq!(
            applied(&["word-spacing: normal"]).font.word_spacing,
            Length::Zero,
            "the keyword computes to zero"
        );
        for (text, want) in [
            ("word-spacing: 4px", Length::Px(4.0)),
            ("word-spacing: -2px", Length::Px(-2.0)),
            ("word-spacing: .5em", Length::Em(0.5)),
            ("word-spacing: 50%", Length::Percent(0.5)),
            (
                "word-spacing: calc(1em + 2px)",
                Length::Calc {
                    px: 2.0,
                    em: 1.0,
                    percent: 0.0,
                },
            ),
            (
                "word-spacing: calc(1em + 10%)",
                Length::Calc {
                    px: 0.0,
                    em: 1.0,
                    percent: 0.1,
                },
            ),
        ] {
            assert_eq!(
                applied(&[text]).font.word_spacing,
                want,
                "`{text}` is kept whole for the font to weigh"
            );
        }

        // `rem` is the root's measure and the viewport the window's, both settled before this box was
        // styled, so those fold where they land — as they do for every other property.
        let s = applied(&["font-size: 40px", "word-spacing: 2rem"]);
        assert_eq!(
            s.font.word_spacing,
            Length::Px(32.0),
            "2rem is the root's 16px, not this box's 40"
        );

        // A share is weighed by the used font-size §8.1 names — here the box's own, already settled.
        assert_eq!(
            applied(&["font-size: 30px", "word-spacing: 50%"])
                .font
                .word_gap(),
            15.0
        );

        // A bare number is the spelling `line-height` keeps for itself, and the keywords above belong
        // to neither property.
        for text in [
            "word-spacing: 1.5",
            "word-spacing: auto",
            "word-spacing: wide",
        ] {
            assert!(!verdict(text), "`{text}` is not a word-spacing");
        }
    }

    /// The `em` of a word gap is weighed by the box that wears it, and that box's size is only settled
    /// once its block has been read — so two declarations of one block cannot be allowed to disagree
    /// about the distance by the order they happen to be written in.
    #[test]
    fn a_word_spacing_written_before_its_own_size_means_the_same_as_after_it() {
        for lines in [
            ["word-spacing: 2em", "font-size: 30px"],
            ["font-size: 30px", "word-spacing: 2em"],
        ] {
            let s = applied(&lines);
            assert_eq!(
                s.font.word_gap(),
                60.0,
                "{lines:?}: two `em` of the size the block settles on, whichever came first"
            );
        }
    }

    /// The `em` of a tracking is weighed by the box that wears it, and that box's size is only settled
    /// once its block has been read — so two declarations of one block cannot be allowed to disagree
    /// about the distance by the order they happen to be written in.
    #[test]
    fn a_letter_spacing_written_before_its_own_size_means_the_same_as_after_it() {
        for lines in [
            ["letter-spacing: 2em", "font-size: 30px"],
            ["font-size: 30px", "letter-spacing: 2em"],
        ] {
            let s = applied(&lines);
            assert_eq!(
                s.font.tracking(),
                60.0,
                "{lines:?}: two `em` of the size the block settles on, whichever came first"
            );
        }
        // A `calc()` whose `em` rides alongside a pixel term waits for the same font.
        for lines in [
            ["letter-spacing: calc(1em + 4px)", "font-size: 30px"],
            ["font-size: 30px", "letter-spacing: calc(1em + 4px)"],
        ] {
            let s = applied(&lines);
            assert_eq!(s.font.tracking(), 34.0, "{lines:?}");
        }
    }

    /// §CSS21 §16.1 gives `text-indent` a `<length>` or a `<percentage>` and computes it to "the
    /// percentage as specified or the absolute length". Both halves stay here unweighed until a
    /// block with a font and a containing block of its own breaks a line under it: the length waits
    /// for the block's font, and the share for the width of the block around it.
    #[test]
    fn a_text_indent_is_kept_as_the_length_it_was_written_as() {
        assert_eq!(
            ComputedStyle::default().text_indent,
            Length::Zero,
            "the initial value is a zero indent, not an absent one"
        );
        for (text, want) in [
            ("text-indent: 24px", Length::Px(24.0)),
            ("text-indent: -24px", Length::Px(-24.0)),
            ("text-indent: 2em", Length::Em(2.0)),
            ("text-indent: 1ex", Length::Ex(1.0)),
            ("text-indent: 3ch", Length::Ch(3.0)),
            ("text-indent: 50%", Length::Percent(0.5)),
            ("text-indent: 0%", Length::Percent(0.0)),
            (
                "text-indent: calc(1em + 4px)",
                Length::Calc {
                    px: 4.0,
                    em: 1.0,
                    percent: 0.0,
                },
            ),
        ] {
            assert_eq!(
                applied(&[text]).text_indent,
                want,
                "`{text}` is kept whole for the block to weigh"
            );
        }

        // `rem` is the root's measure, settled before this box was styled, so it folds where it lands.
        let s = applied(&["font-size: 40px", "text-indent: 2rem"]);
        assert_eq!(
            s.text_indent,
            Length::Px(32.0),
            "2rem is the root's 16px, not this box's 40"
        );

        // §16.1's percentage has its road now — the containing block's width, one box up — but a
        // `calc` carrying a share mixes that road with the font's terms, and the fold answers a bare
        // share. A bare number is the spelling `line-height` keeps for itself, and `normal` belongs
        // to the two spacings rather than here.
        for text in [
            "text-indent: calc(1em + 10%)",
            "text-indent: 1.5",
            "text-indent: auto",
            "text-indent: normal",
        ] {
            assert!(!verdict(text), "`{text}` is not a text-indent");
        }
    }

    /// The font an indent is measured in belongs to the block that wears it, and that font is only
    /// settled once the whole of the block's declarations have been read — so an `em` written above its
    /// own `font-size` cannot be allowed to indent by less than the same `em` written below it.
    #[test]
    fn a_text_indent_written_before_its_own_size_means_the_same_as_after_it() {
        for lines in [
            ["text-indent: 2em", "font-size: 30px"],
            ["font-size: 30px", "text-indent: 2em"],
        ] {
            let s = applied(&lines);
            assert_eq!(
                s.text_indent.off_font(s.font.size),
                60.0,
                "{lines:?}: two `em` of the size the block settles on, whichever came first"
            );
        }
        // A `calc()` whose `em` rides alongside a pixel term waits for the same font.
        for lines in [
            ["text-indent: calc(1em + 4px)", "font-size: 30px"],
            ["font-size: 30px", "text-indent: calc(1em + 4px)"],
        ] {
            let s = applied(&lines);
            assert_eq!(s.text_indent.off_font(s.font.size), 34.0, "{lines:?}");
        }
        // §16.1 allows the indent to be negative, and it is still the block's own font that says how
        // far back the first line goes.
        let s = applied(&["text-indent: -1em", "font-size: 30px"]);
        assert_eq!(s.text_indent.off_font(s.font.size), -30.0);
    }

    #[test]
    fn a_picture_fit_is_a_keyword_of_its_own() {
        for (text, want) in [
            ("fill", ObjectFit::Fill),
            ("contain", ObjectFit::Contain),
            ("cover", ObjectFit::Cover),
            ("none", ObjectFit::None),
            ("scale-down", ObjectFit::ScaleDown),
        ] {
            let line = format!("object-fit: {text}");
            let s = applied(&[line.as_str()]);
            assert_eq!(
                s.object_fit, want,
                "`{text}` is one of the five the property takes"
            );
        }

        // `stretch` is a keyword of `resize` and `image-set`, not of this property, and
        // a length is not a way of saying how a picture should fit.
        assert!(!verdict("object-fit: stretch"));
        assert!(!verdict("object-fit: 10px"));

        // It rides with the box whose picture it is, so it does not come down the tree
        // with the font: a `<p>` that sets a fit leaves the `<img>`s below it alone.
        let parent = applied(&["object-fit: cover"]);
        let child = ComputedStyle::generated_from(&parent);
        assert_eq!(
            child.object_fit,
            ObjectFit::Fill,
            "not an inherited property"
        );
    }

    /// One axis of the `object-position` a value ought to settle to: which edge it pins
    /// the picture to, and how far in from it. `None` is the edge itself; a `(px, share)`
    /// is the length and the share of the room the picture leaves over — an offset written
    /// in `em` is not one of these, and says so in full where it is tested.
    fn pinned(pin: Pin, off: Option<(f32, f32)>) -> PositionAxis {
        PositionAxis {
            pin,
            off: off.map(|(px, share)| AxisOffset { px, em: 0.0, share }),
        }
    }

    /// `object-position` is a `<position>`, which says the same place in more than one
    /// way: a keyword for the edge, a length for the distance in from it, and an axis the
    /// value never mentions left at the middle of the box.
    #[test]
    fn a_picture_is_pinned_to_the_edge_it_is_given() {
        let at = |text: &str| applied(&[&format!("object-position: {text}")]).object_position;
        let middle = pinned(Pin::Center, None);

        // One keyword settles one axis and leaves the other the middle, which is what
        // makes a lone `top` mean across the box and down against its edge.
        assert_eq!(
            at("center"),
            ObjectPosition {
                x: middle,
                y: middle
            }
        );
        assert_eq!(
            at("top"),
            ObjectPosition {
                x: middle,
                y: pinned(Pin::Start, None)
            },
            "the whole horizontal middle, and the top edge"
        );
        assert_eq!(
            at("left bottom"),
            ObjectPosition {
                x: pinned(Pin::Start, None),
                y: pinned(Pin::End, None)
            }
        );

        // A distance belongs to the edge written in front of it, which is all that tells
        // `left 10px` from `top 10px` — ten across against ten down.
        assert_eq!(
            at("left 10px"),
            ObjectPosition {
                x: pinned(Pin::Start, Some((10.0, 0.0))),
                y: middle
            }
        );
        assert_eq!(
            at("top 10px"),
            ObjectPosition {
                x: middle,
                y: pinned(Pin::Start, Some((10.0, 0.0)))
            }
        );
        // `center` is a place rather than an edge a distance could be measured from, so
        // the distance after it is the other axis's — which is what `center 10px` means.
        assert_eq!(
            at("center 10px"),
            at("top 10px"),
            "the middle takes no distance"
        );
        // Both edges with a distance of their own, and the value that says nothing about
        // edges at all: each axis measured in from its own start.
        assert_eq!(
            at("right 10px bottom 20%"),
            ObjectPosition {
                x: pinned(Pin::End, Some((10.0, 0.0))),
                y: pinned(Pin::End, Some((0.0, 0.2)))
            }
        );
        assert_eq!(
            at("25% 50%"),
            ObjectPosition {
                x: pinned(Pin::Start, Some((0.0, 0.25))),
                y: pinned(Pin::Start, Some((0.0, 0.5)))
            }
        );

        // The percentage is kept a share rather than folded, because what it is a share
        // of is the room a fit leaves over and no size on the style knows that yet. An `em`
        // is kept for the same kind of reason: the font it belongs to is the element's own,
        // and the cascade is one declaration into writing it.
        let measured = applied(&["object-position: left 2em", "font-size: 12px"]);
        assert_eq!(
            measured.object_position.x.off,
            Some(AxisOffset {
                px: 0.0,
                em: 2.0,
                share: 0.0
            }),
            "two of the element's own em, measured by a font not yet written"
        );

        // The refusals: an axis pinned to two edges, a distance the property does not
        // take, and a word that is a keyword of some other property.
        assert!(
            !verdict("object-position: left right"),
            "one edge or the other, not both"
        );
        assert!(!verdict("object-position: top bottom"));
        assert!(
            !verdict("object-position: -5px"),
            "a distance in from an edge is not negative"
        );
        assert!(
            !verdict("object-position: middle"),
            "there is no `middle`; there is `center`"
        );
        assert!(
            !verdict("object-position: 10px 10px 10px"),
            "three lengths are not a position"
        );
        assert!(
            verdict("object-position: center"),
            "the initial value is still a value"
        );

        // And, like the fit beside it, it belongs to the one picture it was written for.
        let parent = applied(&["object-position: right bottom"]);
        let child = ComputedStyle::generated_from(&parent);
        assert_eq!(
            child.object_position,
            ObjectPosition::default(),
            "not an inherited property"
        );
    }
    /// The two terms of a `<position>` the cascade cannot answer for are kept rather than folded:
    /// an `em` belongs to the font of the box the picture is set in, and a share to the room the
    /// picture leaves over. What that cascade does know — pixels, the root's font, the window —
    /// still arrives folded, so the third slot of an offset is only ever an `em`'s.
    #[test]
    fn a_position_keeps_the_em_and_the_share_for_the_painter_that_has_both() {
        let before = |text: &str| {
            applied(&[&format!("background-position: {text}"), "font-size: 30px"])
                .background_position
                .x
                .off
        };
        let after = |text: &str| {
            applied(&["font-size: 30px", &format!("background-position: {text}")])
                .background_position
                .x
                .off
        };
        // A distance written on either side of the font it is measured by arrives the same, the
        // sum no longer having answered for a font on its way out of the door.
        for text in ["2em", "calc(2em + 50%)", "calc(1em + 4px)"] {
            assert_eq!(before(text), after(text), "`{text}` written either side");
        }
        assert_eq!(
            before("2em"),
            Some(AxisOffset {
                px: 0.0,
                em: 2.0,
                share: 0.0
            }),
            "a lone em is one term of its own, not a figure folded by whichever font was in hand"
        );
        assert_eq!(
            before("calc(2em + 50%)"),
            Some(AxisOffset {
                px: 0.0,
                em: 2.0,
                share: 0.5
            }),
            "each term of a sum keeps the reference that measures it"
        );
        assert_eq!(
            before("calc(1em + 4px)"),
            Some(AxisOffset {
                px: 4.0,
                em: 1.0,
                share: 0.0
            })
        );
        // `ex` and `ch` are half an `em` to [`Length::resolve`], so they are measured by the same
        // font and wait in the same slot for it.
        assert_eq!(
            before("4ex"),
            Some(AxisOffset {
                px: 0.0,
                em: 2.0,
                share: 0.0
            }),
            "two of the same em the ex is half of"
        );
        // What the cascade does settle is still folded where it stands: the root's font is known
        // before a declaration is applied, whatever the element's own ends up as.
        assert_eq!(
            before("2rem"),
            Some(AxisOffset {
                px: 32.0,
                em: 0.0,
                share: 0.0
            }),
            "rem is the root's, and the root has been styled already"
        );
        assert_eq!(
            before("10px"),
            Some(AxisOffset {
                px: 10.0,
                em: 0.0,
                share: 0.0
            })
        );

        // A property that forbids negatives forbids a negative `em` term alongside the rest of
        // them: the total of such a sum cannot be known before the font is, and the painter is
        // written for an offset that never goes below zero. `background-position` takes the whole
        // distance, having said yes to a picture hanging over an edge all along.
        assert!(
            !verdict("object-position: calc(50px - 1em)"),
            "an em the painter could find bigger than the pixels beside it"
        );
        assert_eq!(
            before("calc(50px - 1em)"),
            Some(AxisOffset {
                px: 50.0,
                em: -1.0,
                share: 0.0
            }),
            "a wallpaper is as good as its word for hanging over"
        );

        // The same three slots carry a `background-size`, whose percentage is a share of the
        // positioning area rather than of the room left over — a question for the same painter.
        assert_eq!(
            applied(&["background-size: 2em 1em", "font-size: 30px"]).background_size,
            BgSize::Sides {
                w: Some(AxisOffset {
                    px: 0.0,
                    em: 2.0,
                    share: 0.0
                }),
                h: Some(AxisOffset {
                    px: 0.0,
                    em: 1.0,
                    share: 0.0
                })
            },
            "both sides of a size wait for the same font"
        );
    }

    /// `background-position` is the same `<position>` written out again, so most of what the
    /// test above settles settles it too. Two things are its own: where it starts from, and
    /// what it does with a distance below zero — a wallpaper is not the box's own content and
    /// is quite allowed to hang over the edge, which is the whole point of a negative offset.
    #[test]
    fn a_wallpaper_goes_where_the_page_puts_it() {
        let at =
            |text: &str| applied(&[&format!("background-position: {text}")]).background_position;
        let middle = pinned(Pin::Center, None);

        assert_eq!(
            at("right bottom"),
            ObjectPosition {
                x: pinned(Pin::End, None),
                y: pinned(Pin::End, None)
            }
        );
        assert_eq!(
            at("right 10px bottom"),
            ObjectPosition {
                x: pinned(Pin::End, Some((10.0, 0.0))),
                y: pinned(Pin::End, None)
            }
        );
        // The initial value is the corner — `0% 0%`, a share of the room left over being
        // nothing — and emphatically not the middle `object-position` starts at.
        assert_eq!(
            ComputedStyle::default().background_position,
            ObjectPosition::CORNER
        );

        // The distance the neighbouring property refuses.
        assert_eq!(
            at("-10px 20px"),
            ObjectPosition {
                x: pinned(Pin::Start, Some((-10.0, 0.0))),
                y: pinned(Pin::Start, Some((20.0, 0.0)))
            },
            "a picture pulled back over the edge it was measured from"
        );
        assert!(
            !verdict("object-position: -10px"),
            "and an `<img>`'s picture stays put"
        );
        assert!(
            !verdict("background-position: left right"),
            "one edge or the other"
        );
        assert!(
            !verdict("background-position: middle"),
            "there is no `middle`; there is `center`"
        );

        // The shorthand, which is where a position is usually written. The size on the far side
        // of the `/` is kept alongside it now — glued to the position or standing on its own,
        // either way — and what it is kept for is the next test.
        let at =
            |text: &str| applied(&[&format!("background: url(a.png) {text}")]).background_position;
        assert_eq!(
            at("center"),
            ObjectPosition {
                x: middle,
                y: middle
            },
            "one token"
        );
        assert_eq!(
            at("right bottom no-repeat"),
            ObjectPosition {
                x: pinned(Pin::End, None),
                y: pinned(Pin::End, None)
            },
            "two tokens, and the `no-repeat` behind them is not a third"
        );
        let s = applied(&["background: url(a.png) no-repeat center / cover"]);
        assert_eq!(
            s.background_position,
            ObjectPosition {
                x: middle,
                y: middle
            }
        );
        assert_eq!(
            s.background_repeat,
            BgRepeat::NONE,
            "and the rest of the shorthand still arrived"
        );
        assert_eq!(
            s.background_size,
            BgSize::Fit(ObjectFit::Cover),
            "and the size behind the slash is kept, not dropped"
        );
        assert_eq!(
            applied(&["background: url(a.png) center/cover"]).background_position,
            ObjectPosition {
                x: middle,
                y: middle
            },
            "the same value with the `/` glued to it"
        );
        assert_eq!(
            applied(&["background: url(a.png) 25% / 50% 20px"]).background_position,
            ObjectPosition {
                x: pinned(Pin::Start, Some((0.0, 0.25))),
                y: middle
            },
            "one token of position, then the slash, then two of size"
        );
        assert_eq!(
            applied(&["background: url(a.png) 25% / 50% 20px"]).background_size,
            BgSize::Sides {
                w: Some(AxisOffset {
                    px: 0.0,
                    em: 0.0,
                    share: 0.5
                }),
                h: Some(AxisOffset {
                    px: 20.0,
                    em: 0.0,
                    share: 0.0
                })
            },
            "and the two size tokens are read as one pair, not as two answers"
        );

        // A shorthand is the whole of a layer, so every part this value does not name goes back to
        // where CSS starts it: `none` and `url(a.png)` differ in the picture and in nothing else.
        let s = applied(&["background-position: right bottom", "background: none"]);
        assert_eq!(s.background_position, ObjectPosition::CORNER);
        let s = applied(&["background-size: cover", "background: url(a.png)"]);
        assert_eq!(
            s.background_size,
            BgSize::Auto,
            "a `background` that names no size says `auto`, rather than saying nothing"
        );
        let s = applied(&["background-size: cover", "background: none"]);
        assert_eq!(
            s.background_size,
            BgSize::Auto,
            "and `none` says the same, with no picture"
        );

        // A lone distance in a shorthand is a position — which it always was in CSS and was
        // not here, where `50%` matched none of the words the loop knew and failed the rule.
        assert_eq!(
            applied(&["background: url(a.png) 50%"]).background_position,
            ObjectPosition {
                x: pinned(Pin::Start, Some((0.0, 0.5))),
                y: middle
            },
            "across the box at half its room, down at the middle of it"
        );
        assert!(
            verdict("background: cover"),
            "and a size with no slash is still a known word"
        );
        assert_eq!(
            applied(&["background: url(a.png) cover"]).background_size,
            BgSize::Auto,
            "recognised as the word it is, not read as a size: CSS puts one behind a slash"
        );
    }

    /// `background-size`, the other half of where a wallpaper goes: how big one copy is, and so
    /// how far its neighbours stand. The distances are the `<length-percentage>` a `<position>`
    /// takes, negatives included on neither side, and `auto` on an axis is the picture's own
    /// ratio — a fact about the file, which is why the answer stays a share until the painter has
    /// the picture in hand.
    #[test]
    fn a_wallpaper_is_as_big_as_the_page_says() {
        let off = |px: f32, share: f32| AxisOffset { px, em: 0.0, share };
        let size = |text: &str| applied(&[&format!("background-size: {text}")]).background_size;

        assert_eq!(ComputedStyle::default().background_size, BgSize::Auto);
        assert_eq!(size("cover"), BgSize::Fit(ObjectFit::Cover));
        assert_eq!(size("contain"), BgSize::Fit(ObjectFit::Contain));
        assert_eq!(
            size("COVER"),
            BgSize::Fit(ObjectFit::Cover),
            "a keyword like any other"
        );
        assert_eq!(
            size("20px 40%"),
            BgSize::Sides {
                w: Some(off(20.0, 0.0)),
                h: Some(off(0.0, 0.4))
            },
            "a distance and a share, the share of the area's own side rather than of spare room"
        );
        assert_eq!(
            size("50%"),
            BgSize::Sides {
                w: Some(off(0.0, 0.5)),
                h: None
            },
            "an axis nobody wrote is `auto`, and the ratio fills it in later"
        );
        assert_eq!(
            size("auto 10px"),
            BgSize::Sides {
                w: None,
                h: Some(off(10.0, 0.0))
            }
        );
        assert_eq!(
            size("auto auto"),
            BgSize::Auto,
            "which is what nobody sizing anything said"
        );
        assert_eq!(
            size("0px"),
            BgSize::Sides {
                w: Some(off(0.0, 0.0)),
                h: None
            },
            "zero is a size, and one the painter paints nothing for"
        );

        // What it refuses: a copy of negative width (`<length-percentage [0,∞]>`), a third axis,
        // and the keywords that are whole values rather than one side of a pair.
        assert!(
            !verdict("background-size: -10px"),
            "a copy has no negative width"
        );
        assert!(!verdict("background-size: 10px -20px"));
        assert!(
            !verdict("background-size: 10px 20px 30px"),
            "two axes at most"
        );
        assert!(
            !verdict("background-size: cover 20px"),
            "`cover` is a whole value, not an axis"
        );
        assert!(
            !verdict("background-size: fill"),
            "`fill` is an `object-fit` word, not a size"
        );
        assert!(!verdict("background-size: auto auto auto"));

        // Like its neighbour, it belongs to the one box it was written for.
        let parent = applied(&["background-size: cover"]);
        let child = ComputedStyle::generated_from(&parent);
        assert_eq!(
            child.background_size,
            BgSize::Auto,
            "not an inherited property"
        );

        // The shorthand, which reaches the same answer by way of its slash — one token, a pair,
        // glued to the position or spaced from it.
        assert_eq!(
            applied(&["background: url(a.png) center / contain"]).background_size,
            BgSize::Fit(ObjectFit::Contain)
        );
        assert_eq!(
            applied(&["background: url(a.png) 10px / 25% auto"]).background_size,
            BgSize::Sides {
                w: Some(off(0.0, 0.25)),
                h: None
            },
            "the pair read together, with the `auto` on the far side of it"
        );
        assert_eq!(
            applied(&["background: url(a.png) center/50%"]).background_size,
            BgSize::Sides {
                w: Some(off(0.0, 0.5)),
                h: None
            },
            "glued to the position is the same slash"
        );
        assert_eq!(
            applied(&["background: url(a.png) center / cover 20px"]).background_size,
            BgSize::Fit(ObjectFit::Cover),
            "a pair that means nothing leaves the answer the first token gave"
        );
    }

    /// `background-repeat` says what each axis does with the copies it is handed, and the value is
    /// one keyword both axes take, one keyword per axis, or one of the two keywords that name a
    /// single axis and leave the other at `repeat` (§CSS-BG-3 §2.4). Those two are the only ones
    /// that cannot stand behind another keyword: `repeat-x repeat-y` names both axes between them,
    /// and CSS lets neither of them answer for the other.
    #[test]
    fn a_wallpaper_repeats_as_far_as_the_page_asks() {
        let repeated =
            |text: &str| applied(&[&format!("background-repeat: {text}")]).background_repeat;

        assert_eq!(ComputedStyle::default().background_repeat, BgRepeat::BOTH);
        assert_eq!(repeated("repeat"), BgRepeat::BOTH);
        assert_eq!(repeated("no-repeat"), BgRepeat::NONE);
        assert_eq!(
            repeated("space"),
            BgRepeat {
                x: RepeatAxis::Space,
                y: RepeatAxis::Space
            },
            "one keyword is both axes taking it"
        );
        assert_eq!(
            repeated("ROUND"),
            BgRepeat {
                x: RepeatAxis::Round,
                y: RepeatAxis::Round
            }
        );
        assert_eq!(
            repeated("repeat-x"),
            BgRepeat::X,
            "`repeat-x` is `repeat no-repeat`"
        );
        assert_eq!(
            repeated("repeat-y"),
            BgRepeat::Y,
            "and `repeat-y` the other way round"
        );
        assert_eq!(
            repeated("no-repeat round"),
            BgRepeat {
                x: RepeatAxis::NoRepeat,
                y: RepeatAxis::Round
            },
            "two keywords are two axes, in the order they were written"
        );
        assert_eq!(
            repeated("round space"),
            BgRepeat {
                x: RepeatAxis::Round,
                y: RepeatAxis::Space
            },
            "and the order is part of the answer, not the pair of words"
        );

        // What it refuses: a third axis, a word that names none, and the one pair of keywords that
        // each already answer both axes on their own.
        assert!(
            !verdict("background-repeat: repeat repeat repeat"),
            "two axes at most"
        );
        assert!(!verdict("background-repeat: space no-repeat round"));
        assert!(
            !verdict("background-repeat: repeat-x repeat-y"),
            "neither of the two-axis keywords can stand behind another"
        );
        assert!(
            !verdict("background-repeat: repeat stretch"),
            "`stretch` is nobody's repeat"
        );

        // The shorthand reaches the same answer, and takes the pair wherever in the layer the page
        // put it — the token behind being an axis and nothing else, since a layer carries a
        // `<position>` and a `<repeat-style>` in any order.
        assert_eq!(
            applied(&["background: url(a.png) repeat-x"]).background_repeat,
            BgRepeat::X,
            "one word naming both axes"
        );
        assert_eq!(
            applied(&["background: url(a.png) space round center"]).background_repeat,
            BgRepeat {
                x: RepeatAxis::Space,
                y: RepeatAxis::Round
            },
            "a pair, with the position behind it still a position"
        );
        assert_eq!(
            applied(&["background: url(a.png) repeat center"]).background_repeat,
            BgRepeat::BOTH,
            "`center` is the layer's position, not its second axis"
        );
        assert!(
            !verdict("background: url(a.png) repeat-x no-repeat"),
            "one repeat to a layer is what makes a layer one"
        );

        // `background: none` puts the tiling back where it started, and the property belongs to
        // the one box it was written for.
        let s = applied(&["background-repeat: space", "background: none"]);
        assert_eq!(
            s.background_repeat,
            BgRepeat::BOTH,
            "every part of the layer starts over"
        );
        let parent = applied(&["background-repeat: round"]);
        assert_eq!(
            ComputedStyle::generated_from(&parent).background_repeat,
            BgRepeat::BOTH
        );
    }

    /// `background-attachment` says what a wallpaper is pinned to, and three keywords answer it
    /// (§CSS-BG-3 §2.5): the box it belongs to, the viewport, or that box's own contents. The last
    /// is a value this engine reads and cannot yet tell from the first, since the only thing that
    /// scrolls here is the page. Reading it is what keeps such a line from costing the page its
    /// wallpaper, which is all a page writing it means by it.
    #[test]
    fn a_wallpaper_is_pinned_to_what_the_page_asks() {
        let pinned = |text: &str| {
            applied(&[&format!("background-attachment: {text}")]).background_attachment
        };

        assert_eq!(
            ComputedStyle::default().background_attachment,
            BgAttachment::Scroll
        );
        assert_eq!(pinned("scroll"), BgAttachment::Scroll);
        assert_eq!(pinned("fixed"), BgAttachment::Fixed);
        assert_eq!(
            pinned("LOCAL"),
            BgAttachment::Local,
            "the keyword is caseless like the rest"
        );
        assert!(
            !verdict("background-attachment: 3px"),
            "no length pins a picture to anything"
        );
        assert!(
            !verdict("background-attachment: fixed scroll"),
            "one anchor to a layer"
        );
        assert!(
            !verdict("background-attachment: local window"),
            "`window` is nobody's attachment"
        );

        // The shorthand reaches the same keyword wherever in the layer the page wrote it, and a
        // layer carrying two anchors is no layer at all.
        assert_eq!(
            applied(&["background: url(a.png) fixed"]).background_attachment,
            BgAttachment::Fixed
        );
        assert_eq!(
            applied(&["background: fixed url(a.png) no-repeat center / cover"])
                .background_attachment,
            BgAttachment::Fixed,
            "an anchor written before the picture it belongs to"
        );
        assert_eq!(
            applied(&["background: url(a.png) center / cover local"]).background_attachment,
            BgAttachment::Local,
            "and an anchor behind the size does not become a size"
        );
        assert!(
            !verdict("background: url(a.png) fixed scroll"),
            "one attachment to a layer is what makes a layer one"
        );

        // `background` writes the anchor whether the value named it or not, and the CSS-wide
        // keywords carry it with the rest of the layer.
        let s = applied(&["background-attachment: fixed", "background: url(a.png)"]);
        assert_eq!(
            s.background_attachment,
            BgAttachment::Scroll,
            "every part starts over"
        );
        let parent = applied(&["background: url(a.png) fixed"]);
        let s = applied_from(&parent, &["background: initial"]);
        assert_eq!(
            s.background_attachment,
            BgAttachment::Scroll,
            "`initial` resets it with the rest"
        );
        let s = applied_from(&parent, &["background: inherit"]);
        assert_eq!(
            s.background_attachment,
            BgAttachment::Fixed,
            "and `inherit` brings it down"
        );

        // A wallpaper is the box's own and does not travel to the boxes inside it.
        assert!(!is_inherited("background-attachment"));
        let parent = applied(&["background-attachment: fixed"]);
        assert_eq!(
            ComputedStyle::generated_from(&parent).background_attachment,
            BgAttachment::Scroll,
            "a child papered over its parent's wallpaper and keeps its own"
        );
    }

    /// `background-origin` names the box a background is counted against — the area the first copy
    /// is put inside, the area the tiling covers, and the one a percentage of
    /// `background-position` is a share of. Three keywords answer it. CSS's fourth, `text`, belongs
    /// to `background-clip` alone: it names no rect for anything to be counted from, which is the
    /// whole question this property asks (§CSS-BG-3 §2.7, §2.8).
    #[test]
    fn a_background_is_counted_from_the_box_the_page_asks() {
        let from = |text: &str| applied(&[&format!("background-origin: {text}")]).background_origin;
        assert_eq!(from("border-box"), BgBox::BorderBox);
        assert_eq!(from("padding-box"), BgBox::PaddingBox);
        assert_eq!(from("content-box"), BgBox::ContentBox);
        assert_eq!(
            from("CONTENT-BOX"),
            BgBox::ContentBox,
            "the keyword is caseless like the rest"
        );
        assert!(
            !verdict("background-origin: text"),
            "`text` is a clip's answer, not an origin's"
        );
        assert!(!verdict("background-origin: 3px"), "no length names a box");
        assert!(
            !verdict("background-origin: padding-box border-box"),
            "one box to a declaration"
        );
        assert!(
            !verdict("background-origin: padding-box padding-box"),
            "and the same box twice is the two the shorthand has, not the one it does not"
        );
    }

    /// `background-clip` says how far the background is painted before it is cut back. The three
    /// boxes are `background-origin`'s own, but the pair starts apart: a background
    /// is measured from inside the border and painted as far as the border goes, which is why a
    /// colour shows under a translucent one. The fourth keyword, `text`, is this property's alone:
    /// it cuts the background to the shape of the letters lying over the box, and is as little an
    /// answer `background-origin` could take as a length is (§CSS-BG-3 §2.7).
    #[test]
    fn a_background_is_cut_to_the_box_the_page_asks() {
        let to = |text: &str| applied(&[&format!("background-clip: {text}")]).background_clip;
        assert_eq!(
            to("border-box"),
            BgBox::BorderBox,
            "and that is where it starts out too"
        );
        assert_eq!(to("padding-box"), BgBox::PaddingBox);
        assert_eq!(to("content-box"), BgBox::ContentBox);
        assert_eq!(
            to("PADDING-BOX"),
            BgBox::PaddingBox,
            "the keyword is caseless like the rest"
        );
        assert_eq!(
            to("text"),
            BgBox::Text,
            "the fourth box is no box, and no origin's answer"
        );
        assert_eq!(to("TEXT"), BgBox::Text, "caseless like the three beside it");
        assert!(
            to("text").is_text() && !to("border-box").is_text(),
            "and the walk asks which of the two it is told"
        );
        assert_eq!(
            applied(&["-webkit-background-clip: text"]).background_clip,
            BgBox::Text,
            "the pages that write this property at all write it under the name they shipped it with"
        );
        assert!(!verdict("background-clip: 3px"), "no length names a box");
        assert!(
            !verdict("background-clip: padding-box border-box"),
            "one box to a declaration"
        );

        // The two boxes are a pair a background starts apart and a page writes together; neither
        // travels to the boxes inside it.
        let s = applied(&[
            "background-origin: content-box",
            "background-clip: content-box",
        ]);
        assert_eq!(s.background_origin, BgBox::ContentBox);
        assert_eq!(s.background_clip, BgBox::ContentBox);
        for name in ["background-origin", "background-clip"] {
            assert!(
                !is_inherited(name),
                "a background is the box's own, and `{name}` says so"
            );
        }
        let parent = applied(&["background-clip: content-box"]);
        assert_eq!(
            ComputedStyle::generated_from(&parent).background_clip,
            BgBox::CLIP,
            "a child papered over its parent's wallpaper and keeps its own"
        );
    }

    /// `text` inside a `background` value fills the clip's slot and never the origin's, since it
    /// names no rect for a picture to be counted from. That makes it order-free beside the boxes that
    /// do — `content-box text` and `text content-box` are one background written twice — and it makes
    /// a second `text` one clip too many. Like the two boxes and the anchor, it belongs to the layer
    /// it was written on and to none of the others (§CSS-BG-3 §2.1).
    #[test]
    fn a_shorthand_cuts_one_layer_of_its_stack_to_letters() {
        let s = applied(&["background: url(a.png) text"]);
        assert_eq!(s.background_clip, BgBox::Text, "the clip took the word");
        assert_eq!(s.background_origin, BgBox::ORIGIN, "and the origin did not");

        for written in [
            "background: url(a.png) content-box text",
            "background: url(a.png) text content-box",
        ] {
            let s = applied(&[written]);
            assert_eq!(
                s.background_origin,
                BgBox::ContentBox,
                "`content-box` still says where the copies are counted from: {written}"
            );
            assert_eq!(
                s.background_clip,
                BgBox::Text,
                "and `text` still says what the picture is cut to: {written}"
            );
        }

        assert!(
            !verdict("background: url(a.png) text text"),
            "one layer has one clip to give it"
        );
        assert!(
            !verdict("background: url(a.png) content-box padding-box text"),
            "and three boxes are still more than a layer has room for"
        );

        let s = applied(&["background: linear-gradient(red, blue) text, url(b.png)"]);
        assert_eq!(
            s.background_over.len(),
            1,
            "the cut rides with the layer that was written with it"
        );
        assert_eq!(
            s.background_over[0].clip,
            BgBox::Text,
            "the top layer was the one asked"
        );
        assert_eq!(
            s.background_clip,
            BgBox::CLIP,
            "and the one under it keeps the box's own edges"
        );
    }

    /// A `background` writes a layer, and a layer has eight parts whether the value named them or
    /// not: each part a value leaves out is that part's initial value over again (§CSS-BG-3 §2.10).
    /// Two things fall out of writing a layer whole rather than patching one. A longhand behind the
    /// shorthand still has its own turn, because a reset is not an override. And a value that turns
    /// out to be no value leaves the style as it was, the parts its own tokens had read included —
    /// half a layer is no declaration, and a bad token at the end of a line does not empty a box.
    #[test]
    fn a_background_writes_the_whole_layer() {
        let url = |src: &str| {
            Some(BgImage::Url {
                src: src.into(),
                base: None,
            })
        };
        let space = BgRepeat {
            x: RepeatAxis::Space,
            y: RepeatAxis::Space,
        };

        // The one part the value named, and the seven it did not: all eight land, and those seven
        // did not land where CSS starts a layer.
        let s = applied(&[
            "background-color: rgb(1, 2, 3)",
            "background-image: url(a.png)",
            "background-repeat: space",
            "background-position: right bottom",
            "background-size: cover",
            "background-attachment: fixed",
            "background-origin: content-box",
            "background-clip: padding-box",
            "background: rgb(9, 9, 9)",
        ]);
        assert_eq!(
            s.background_color,
            Color::rgb(9, 9, 9),
            "the part it did name"
        );
        assert_eq!(
            s.background_image, None,
            "and no wallpaper left standing under it"
        );
        assert_eq!(
            s.background_repeat,
            BgRepeat::BOTH,
            "back to a tiling both ways"
        );
        assert_eq!(
            s.background_position,
            ObjectPosition::CORNER,
            "back to the corner"
        );
        assert_eq!(
            s.background_size,
            BgSize::Auto,
            "back to the file's own size"
        );
        assert_eq!(
            s.background_attachment,
            BgAttachment::Scroll,
            "back to its own box"
        );
        assert_eq!(
            s.background_origin,
            BgBox::ORIGIN,
            "back to counting copies from inside the border"
        );
        assert_eq!(
            s.background_clip,
            BgBox::CLIP,
            "back to painting as far as the border goes"
        );

        // A box the shorthand names is the pair both ways round: one box answers the two together,
        // and a second comes after the origin already filled and says what to cut back to.
        let s = applied(&["background: url(a.png) content-box"]);
        assert_eq!(
            s.background_origin,
            BgBox::ContentBox,
            "counted from where the content stands"
        );
        assert_eq!(
            s.background_clip,
            BgBox::ContentBox,
            "and cut back to the same"
        );
        let s = applied(&["background: url(a.png) content-box border-box"]);
        assert_eq!(
            s.background_origin,
            BgBox::ContentBox,
            "the first box is the one to count"
        );
        assert_eq!(
            s.background_clip,
            BgBox::BorderBox,
            "the second is the one to paint to, and it may well be the whole box"
        );
        // The two boxes the grammar has, and no more.
        let s = applied(&[
            "background: url(a.png) padding-box",
            "background-clip: content-box",
        ]);
        assert_eq!(
            s.background_origin,
            BgBox::PaddingBox,
            "a shorthand writes a layer and a longhand behind it has its own turn"
        );
        assert_eq!(s.background_clip, BgBox::ContentBox);
        assert!(
            !verdict("background: content-box padding-box border-box"),
            "three boxes are more than the two CSS has room for in a layer"
        );

        // Two shorthands in a row, and the second starts a layer rather than patching the first.
        let s = applied(&["background: url(a.png) round", "background: url(b.png)"]);
        assert_eq!(s.background_image, url("b.png"));
        assert_eq!(
            s.background_repeat,
            BgRepeat::BOTH,
            "the `round` went back with the picture"
        );

        // A reset is not an override: a longhand written behind the shorthand is a later
        // declaration, and wins the way any later declaration does.
        let s = applied(&["background: url(a.png)", "background-size: cover"]);
        assert_eq!(s.background_size, BgSize::Fit(ObjectFit::Cover));
        assert_eq!(
            s.background_image,
            url("a.png"),
            "and the picture the shorthand put stands"
        );

        // What a value that is no value leaves behind: nothing, its own half-read tokens and the
        // reset waiting behind them both included.
        let mut s = applied(&["background-color: rgb(1, 2, 3)", "background-repeat: space"]);
        let bad = parse_declarations("background: url(a.png) round nonsense");
        assert_eq!(bad.len(), 1, "one declaration, whatever it is worth");
        assert!(!apply(
            &mut s,
            &ComputedStyle::default(),
            &bad[0],
            &mut ValueCtx::default()
        ));
        assert_eq!(s.background_color, Color::rgb(1, 2, 3));
        assert_eq!(s.background_repeat, space);
        assert_eq!(
            s.background_image, None,
            "and the picture named before the bad token is no more painted than the rest"
        );

        // The CSS-wide keywords of the shorthand carry all eight parts with them, the size among
        // them — it was the one part they left behind.
        let parent = applied(&["background: url(a.png) right bottom / cover repeat-x content-box"]);
        let s = applied_from(&parent, &["background-size: cover", "background: initial"]);
        assert_eq!(
            s.background_size,
            BgSize::Auto,
            "`initial` resets the size with the rest"
        );
        assert_eq!(
            s.background_origin,
            BgBox::ORIGIN,
            "and the box the copies are counted against with it"
        );
        let s = applied_from(&parent, &["background: inherit"]);
        assert_eq!(
            s.background_size,
            BgSize::Fit(ObjectFit::Cover),
            "and `inherit` brings it down from the parent"
        );
        assert_eq!(
            s.background_origin,
            BgBox::ContentBox,
            "the box the parent's layer was written with among it"
        );
    }

    /// A `background` value with commas in it is not one layer with stray punctuation on it but a
    /// stack of them, topmost first, and every one is read: the last lands where a single layer has
    /// always landed — the layer the longhands reach, and the one the colour belongs to — and the
    /// rest stand over it, each carrying the position, size, repeat, anchor and pair of boxes
    /// written for it and for no other layer (§CSS-BG-3 §2.1).
    #[test]
    fn a_background_value_lists_a_stack_of_layers() {
        let url = |src: &str| {
            Some(BgImage::Url {
                src: src.into(),
                base: None,
            })
        };
        fn src(image: &Option<BgImage>) -> Option<&str> {
            image.as_ref().and_then(|i| i.url()).map(|(s, _)| s)
        }
        let pinned = |pin| PositionAxis { pin, off: None };

        // A value with no comma in it is a stack of one, and that one layer is the seven fields.
        let s = applied(&["background: url(a.png) red"]);
        assert!(
            s.background_over.is_empty(),
            "no commas, no layer over the bottom one"
        );
        assert_eq!(s.background_image, url("a.png"));
        assert_eq!(s.background_color, Color::rgb(255, 0, 0));

        // Two, and the layer the page wrote first is the one a reader sees first: it rides
        // over the second, which is the layer the fields hold.
        let two = "background: url(top.png) no-repeat right bottom, url(bottom.png) #f00";
        let s = applied(&[two]);
        assert_eq!(
            src(&s.background_image),
            Some("bottom.png"),
            "the last layer is the bottom"
        );
        assert_eq!(
            s.background_color,
            Color::rgb(255, 0, 0),
            "and the colour belongs to it"
        );
        assert_eq!(
            s.background_over.len(),
            1,
            "one layer written over that one"
        );
        assert_eq!(src(&s.background_over[0].image), Some("top.png"));
        assert_eq!(
            s.background_over[0].repeat,
            BgRepeat::NONE,
            "the repeat that layer carried"
        );
        assert_eq!(
            s.background_over[0].position,
            ObjectPosition {
                x: pinned(Pin::End),
                y: pinned(Pin::End)
            },
            "and the `right bottom` it carried with it"
        );
        assert_eq!(
            s.background_repeat,
            BgRepeat::BOTH,
            "the bottom layer keeps its own repeat"
        );
        assert_eq!(
            s.background_size,
            BgSize::Auto,
            "and its own size, and its own boxes"
        );
        assert_eq!(s.background_origin, BgBox::ORIGIN);
        assert_eq!(s.background_clip, BgBox::CLIP);

        // Three layers, each with boxes of its own, the pair going in the order the grammar
        // has them: origin first, then the box to clip to.
        let three = "background: url(a.png) content-box, url(b.png) padding-box border-box, \
                     url(c.png) fixed";
        let s = applied(&[three]);
        assert_eq!(
            s.background_over.len(),
            2,
            "two layers over the one the fields hold"
        );
        assert_eq!(
            src(&s.background_over[0].image),
            Some("a.png"),
            "topmost first, as listed"
        );
        assert_eq!(s.background_over[0].origin, BgBox::ContentBox);
        assert_eq!(
            s.background_over[0].clip,
            BgBox::ContentBox,
            "one box answers both questions"
        );
        assert_eq!(s.background_over[1].origin, BgBox::PaddingBox);
        assert_eq!(
            s.background_over[1].clip,
            BgBox::BorderBox,
            "two answer them apart"
        );
        assert_eq!(src(&s.background_image), Some("c.png"));
        assert_eq!(
            s.background_attachment,
            BgAttachment::Fixed,
            "the anchor a layer carries is that layer's own"
        );
        assert_eq!(
            s.background_over[1].attachment,
            BgAttachment::Scroll,
            "and not the one the layer under it was written with"
        );

        // A colour belongs to the last layer of the list and to none before it — CSS's grammar
        // calls that last one `<final-bg-layer>` — and a colour in the wrong place is no value at
        // all, which costs the whole background rather than the layer it happened to be on.
        assert!(
            !verdict("background: red, url(a.png)"),
            "a colour with a layer under it"
        );
        assert!(
            verdict("background: url(a.png), red"),
            "the same colour last of them is ordinary"
        );
        // One layer this engine cannot read takes the layers that read cleanly down with it.
        assert!(!verdict(
            "background: url(a.png), url(b.png) content-box padding-box border-box"
        ));

        // The CSS-wide keywords of the shorthand carry the stack with the rest of its parts.
        let parent = applied(&["background: url(a.png) content-box, url(b.png)"]);
        let s = applied_from(&parent, &["background: inherit"]);
        assert_eq!(
            s.background_over.len(),
            1,
            "`inherit` brings the parent's whole stack down"
        );
        assert_eq!(s.background_over[0].origin, BgBox::ContentBox);
        let s = applied_from(&parent, &["background: initial"]);
        assert!(
            s.background_over.is_empty(),
            "`initial` is the one layer every box starts with"
        );

        // `all:` carries the stack too, and only by way of the shorthand: no longhand of the
        // background's reaches a layer written over the one those longhands own.
        let mut s = applied(&["background: url(a.png), url(b.png)"]);
        let all = parse_declarations("all: initial");
        assert!(apply(
            &mut s,
            &ComputedStyle::default(),
            &all[0],
            &mut ValueCtx::default()
        ));
        assert!(
            s.background_over.is_empty(),
            "`all: initial` clears the layers no longhand of its own resets"
        );

        // A second shorthand speaks for the whole background, so a one-layer value arriving over a
        // stack leaves nothing of the layers the earlier one stacked up.
        let s = applied(&[
            "background: url(a.png), url(b.png)",
            "background: url(c.png)",
        ]);
        assert!(
            s.background_over.is_empty(),
            "a later shorthand clears the stack with the rest"
        );
        assert_eq!(s.background_image, url("c.png"));

        // A longhand behind a stack writes the bottom layer and leaves the layers over it standing,
        // since it has one value and no way of naming the layer it was meant for.
        let s = applied(&[
            "background: url(a.png), url(b.png)",
            "background-size: cover",
        ]);
        assert_eq!(
            s.background_over.len(),
            1,
            "the longhand reaches the bottom layer only"
        );
        assert_eq!(s.background_size, BgSize::Fit(ObjectFit::Cover));
        assert_eq!(
            s.background_over[0].size,
            BgSize::Auto,
            "and nothing of the layer over it"
        );
    }

    /// `border-spacing` (§CSS21 §17.6.1) is the gap of the separated border model, and one
    /// property rather than two: a single length parts the cells on both axes, a second
    /// gives the rows a gap of their own. Lengths only, since a share of nothing settles
    /// nothing; and a negative one is a real distance the page wrote, read as no gap by the
    /// layout rather than refused here.
    #[test]
    fn border_spacing_folds_one_or_two_lengths_into_two_axes() {
        let s = applied(&["border-spacing: 6px"]);
        assert_eq!(s.border_spacing_x, Length::Px(6.0));
        assert_eq!(
            s.border_spacing_y,
            Length::Px(6.0),
            "one length sets both axes"
        );

        let s = applied(&["border-spacing: 6px 2px"]);
        assert_eq!(s.border_spacing_x, Length::Px(6.0));
        assert_eq!(
            s.border_spacing_y,
            Length::Px(2.0),
            "the second belongs to the rows"
        );

        // A keyword, a share, and an axis too many: none a value, so none a declaration.
        assert!(!verdict("border-spacing: medium"));
        assert!(!verdict("border-spacing: 10%"));
        assert!(!verdict("border-spacing: 4px 4px 4px"));

        // A negative gap is a real distance the page wrote and travels whole; the layout is
        // where it is read as no gap rather than as an overlap.
        let s = applied(&["border-spacing: -8px"]);
        assert_eq!(s.border_spacing_x, Length::Px(-8.0));
        assert_eq!(s.border_spacing_y, Length::Px(-8.0));

        // `all:` reaches it, which is what the one entry among the known properties buys.
        let s = applied(&["border-spacing: 6px", "all: initial"]);
        assert_eq!(s.border_spacing_x, Length::Zero);
        assert_eq!(s.border_spacing_y, Length::Zero);
    }

    /// The two gaps reach the computed style as the lengths the page wrote them in, for the reason
    /// a shadow's distances do: the cascade applies one declaration as it comes to it, and the
    /// table's own font — what an `em` is a share of — is exactly what a declaration written
    /// beside `border-spacing` may still change. §17.6.1's grammar is `<length> {1,2}` with no
    /// percentage in it, so a share is a declaration to drop, and a negative one is a real
    /// distance that travels whole to the layout, which reads it as no gap.
    #[test]
    fn a_border_spacing_keeps_the_lengths_the_page_wrote_in() {
        let s = applied(&["border-spacing: 1em 2ex"]);
        assert_eq!(
            (s.border_spacing_x, s.border_spacing_y),
            (Length::Em(1.0), Length::Ex(2.0)),
            "an `em` is not weighed where it is written, whose font is still being written too"
        );
        let s = applied(&["border-spacing: calc(.1em + 2px) 3ch"]);
        assert_eq!(
            (s.border_spacing_x, s.border_spacing_y),
            (
                Length::Calc {
                    px: 2.0,
                    em: 0.1,
                    percent: 0.0
                },
                Length::Ch(3.0)
            ),
            "a `calc` keeps the term a declaration cannot measure"
        );
        let s = applied(&["border-spacing: 1rem 2rem"]);
        assert_eq!(
            (s.border_spacing_x, s.border_spacing_y),
            (Length::Px(16.0), Length::Px(32.0)),
            "a `rem` belongs to the root, which is settled before anything is"
        );

        assert!(
            !verdict("border-spacing: 10%"),
            "the grammar has no percentage to take a share of"
        );
        assert!(
            !verdict("border-spacing: 1.5"),
            "a bare number is `line-height`'s spelling, and no distance here"
        );
        assert!(
            !verdict("border-spacing: auto"),
            "`auto` is no distance a page wrote"
        );
        assert!(
            !verdict("border-spacing: medium"),
            "no keyword either — a gap is not a `<line-width>`"
        );
    }

    /// `border-collapse` (§CSS21 §17.6) is one of two keywords and nothing else: which of the two
    /// border models the table's borders follow. `separate` is the initial value and §17.6.1, the
    /// model every table here was laid out by before the property existed; `collapse` is §17.6.2.
    /// What the collapsing model then does to the table's spacing and padding is the layout's
    /// business, so nothing here reaches for `border-spacing` to check it.
    #[test]
    fn border_collapse_names_one_of_the_two_border_models() {
        let s = applied(&["border-collapse: collapse"]);
        assert_eq!(s.border_collapse, BorderCollapse::Collapse);

        let s = applied(&["border-collapse: SEPARATE"]);
        assert_eq!(
            s.border_collapse,
            BorderCollapse::Separate,
            "a keyword is case-insensitive"
        );

        // The initial value is the separated model, whatever the table's `border-spacing` says —
        // the two properties are independent, one naming the model and the other a gap only the
        // first of them uses.
        let s = applied(&["border-spacing: 6px"]);
        assert_eq!(s.border_collapse, BorderCollapse::Separate);

        // Anything else is no border model.
        assert!(!verdict("border-collapse: collapsing"));
        assert!(!verdict("border-collapse: 0"));
        assert!(!verdict("border-collapse: collapse separate"));

        // `all:` reaches it, and its initial value is the separated model.
        let s = applied(&["border-collapse: collapse", "all: initial"]);
        assert_eq!(s.border_collapse, BorderCollapse::Separate);

        // Inherited (§17.6.2's table of properties), which is what carries the model from the table
        // down to the cells whose borders it decides.
        assert!(
            is_inherited("border-collapse"),
            "the property is inherited, and the copy table knows it"
        );
        let parent = ComputedStyle {
            border_collapse: BorderCollapse::Collapse,
            ..ComputedStyle::default()
        };
        let s = applied_from(&parent, &[]);
        assert_eq!(
            s.border_collapse,
            BorderCollapse::Collapse,
            "a cell with nothing written on it follows its table"
        );
        let s = applied_from(&parent, &["border-collapse: separate"]);
        assert_eq!(
            s.border_collapse,
            BorderCollapse::Separate,
            "and a box may take itself back out of it"
        );
    }

    /// `table-layout` (§CSS21 §17.5.2) is one of two keywords and nothing else: which of the two
    /// column algorithms lays the table out. The initial value is `auto`, the algorithm of
    /// §17.5.2.2, which is what every table here was laid out by before the property existed.
    #[test]
    fn table_layout_names_one_of_the_two_column_algorithms() {
        let s = applied(&["table-layout: fixed"]);
        assert_eq!(s.table_layout, TableLayout::Fixed);

        let s = applied(&["table-layout: FIXED"]);
        assert_eq!(
            s.table_layout,
            TableLayout::Fixed,
            "a keyword is case-insensitive"
        );

        // Anything else is no column algorithm: a length, a share, a second keyword.
        assert!(!verdict("table-layout: 100px"));
        assert!(!verdict("table-layout: 25%"));
        assert!(!verdict("table-layout: fixed auto"));

        // `all:` reaches it, and its initial value is the automatic algorithm.
        let s = applied(&["table-layout: fixed", "all: initial"]);
        assert_eq!(s.table_layout, TableLayout::Auto);

        // Not inherited: the columns are the table's own business, so a table inside a `fixed`
        // div is no more fixed than a div inside a `fixed` table.
        assert!(!is_inherited("table-layout"));
    }

    #[test]
    fn an_outline_takes_width_style_and_colour_in_any_order() {
        let s = applied(&["outline: 2px dashed #ff0000"]);
        assert_eq!(s.outline_width, Length::Px(2.0));
        assert_eq!(s.outline_style, BorderStyle::Dashed);
        assert_eq!(s.outline_color, Some(Color::rgb(255, 0, 0)));

        // Each of the three is optional, and the two the shorthand leaves out go back to
        // where CSS starts out instead of carrying over from the declaration before it.
        let s = applied(&["outline-width: 8px", "outline: solid"]);
        assert_eq!(
            s.outline_width,
            Length::Px(3.0),
            "`outline: solid` resets the width to `medium`"
        );
        assert_eq!(s.outline_style, BorderStyle::Solid);
        assert_eq!(
            s.outline_color, None,
            "and the colour back to `currentColor`"
        );

        // The four longhands, the stand-off among them.
        let s = applied(&["outline: 1px dotted", "outline-offset: -4px"]);
        assert_eq!(s.outline_style, BorderStyle::Dotted);
        assert_eq!(
            s.outline_offset,
            Length::Px(-4.0),
            "a ring may be pulled inside the box"
        );
        let s = applied(&[
            "outline-style: double",
            "outline-color: rgb(0, 2, 0)",
            "outline-width: thick",
        ]);
        assert_eq!(
            s.outline_width,
            Length::Px(5.0),
            "`thick` is a width like any other"
        );
        assert_eq!(s.outline_color, Some(Color::rgb(0, 2, 0)));

        // `currentColor` answers to the colour the element has by then, and `none` takes
        // the ring away without disturbing the stand-off, which is not its to own.
        let s = applied(&["color: #000200", "outline: currentcolor solid"]);
        assert_eq!(s.outline_color, Some(Color::rgb(0, 2, 0)));
        let s = applied(&[
            "outline-offset: 6px",
            "outline: 4px solid #ff0000",
            "outline: none",
        ]);
        assert_eq!(s.outline_style, BorderStyle::None);
        assert_eq!(s.outline_width, Length::Px(3.0));
        assert_eq!(s.outline_color, None);
        assert_eq!(
            s.outline_offset,
            Length::Px(6.0),
            "the shorthand says nothing about the stand-off"
        );

        // Refused, and the whole declaration with it: a style this engine has not got —
        // the focus ring a user agent draws is the user agent's — a shape that is nobody's,
        // and a width that is neither a keyword nor a length.
        assert!(!verdict("outline-style: auto"));
        assert!(!verdict("outline: 2px wavy red"));
        assert!(!verdict("outline-width: huge"));
        assert!(!verdict("outline-color: notacolor"));
    }

    /// The stand-off reaches the computed style as the length the page wrote it in, for the reason
    /// a shadow's distances do: the cascade applies one declaration as it comes to it, and the
    /// element's own font — what an `em` is a share of — is exactly what a declaration written
    /// beside `outline-offset` may still change. §CSS-UI-4 §3.5's grammar is a `<length>` with no
    /// percentage in it, so a share is a declaration to drop, and a negative stand-off is a real
    /// distance — the ring may be drawn back inside the box it rings.
    #[test]
    fn an_outline_offset_keeps_the_length_the_page_wrote_in() {
        let s = applied(&["outline-offset: 2em"]);
        assert_eq!(
            s.outline_offset,
            Length::Em(2.0),
            "an `em` is not weighed where it is written, whose font is still being written too"
        );
        let s = applied(&["outline-offset: 1ex"]);
        assert_eq!(
            s.outline_offset,
            Length::Ex(1.0),
            "the letter an `ex` is measured by"
        );
        let s = applied(&["outline-offset: calc(.1em + 2px)"]);
        assert_eq!(
            s.outline_offset,
            Length::Calc {
                px: 2.0,
                em: 0.1,
                percent: 0.0
            },
            "a `calc` keeps the term a declaration cannot measure"
        );
        let s = applied(&["outline-offset: 1rem"]);
        assert_eq!(
            s.outline_offset,
            Length::Px(16.0),
            "a `rem` belongs to the root, which is settled before anything is"
        );
        let s = applied(&["outline-offset: -4px"]);
        assert_eq!(
            s.outline_offset,
            Length::Px(-4.0),
            "a ring may be pulled inside the box"
        );
        // A stand-off whose sign only the font can settle is not refused here: it is a real
        // stand-off on any box big enough for it, and the painter is where it turns out to be none.
        assert!(
            verdict("outline-offset: calc(1em - 4px)"),
            "the sign of a `calc` is the font's business, not the declaration's"
        );

        assert!(
            !verdict("outline-offset: 10%"),
            "the grammar has no percentage to take a share of"
        );
        assert!(
            !verdict("outline-offset: 1.5"),
            "a bare number is `line-height`'s spelling, and no distance here"
        );
        assert!(
            !verdict("outline-offset: auto"),
            "`auto` is no distance a page wrote"
        );
        assert!(
            !verdict("outline-offset: thin"),
            "no keyword either — a stand-off is not a `<line-width>`"
        );
    }

    /// `outline-offset` above its own `font-size` and `outline-offset` below it now stand off the
    /// same distance, because neither is measured at the declaration — where the cascade has only
    /// a font half written to go by — but by the box the ring is drawn round, whose settled size
    /// is the one its border and background are drawn at. The property is not inherited, so there
    /// is no fold one box up for a box below to take on, and the two orders land on the same
    /// stand-off here.
    #[test]
    fn an_outline_offset_written_before_its_own_size_stands_off_as_much_as_after_it() {
        let before = applied(&[
            "outline-style: solid",
            "outline-offset: 2em",
            "font-size: 30px",
        ]);
        let after = applied(&[
            "font-size: 30px",
            "outline-offset: 2em",
            "outline-style: solid",
        ]);
        assert_eq!(
            before.outline_offset, after.outline_offset,
            "the order of two declarations decides the shape of neither"
        );
        assert_eq!(
            before.outline().map(|o| o.offset),
            Some(60.0),
            "and weighed at the font the box settled on, both orders stand off the distance asked for"
        );
        assert_eq!(after.outline().map(|o| o.offset), Some(60.0));
    }

    /// A decoration's four parts in one shorthand, in any order, and the longhands the shorthand
    /// shares them with. As with a background, a value says what it says and nothing more: each
    /// part it leaves out is that part's initial value over again, and a rule the page set no
    /// weight for keeps the one its own font carries (§CSS-TEXT-DECOR-4 §2.1–§2.6).
    #[test]
    fn a_decoration_writes_its_line_its_shape_its_colour_and_its_weight() {
        // Every part, in an order a page would not necessarily choose.
        let s = applied(&["text-decoration: rgb(200, 0, 0) 2px wavy underline"]);
        assert_eq!(s.text_decoration, DECO_UNDERLINE);
        assert_eq!(s.text_decoration_style, DecoStyle::Wavy);
        assert_eq!(s.text_decoration_color, Some(Color::rgb(200, 0, 0)));
        assert_eq!(s.text_decoration_thickness, Some(Length::Px(2.0)));

        // Two lines and nothing else: the other three parts go back to where CSS starts a rule,
        // rather than carrying over from the declaration in front of them.
        let s = applied(&[
            "text-decoration: red 4px solid underline",
            "text-decoration: overline line-through",
        ]);
        assert_eq!(s.text_decoration, DECO_OVERLINE | DECO_THROUGH);
        assert_eq!(
            s.text_decoration_color, None,
            "`currentColor` is the initial colour"
        );
        assert_eq!(
            s.text_decoration_thickness, None,
            "and `auto` the initial weight"
        );
        assert_eq!(
            s.text_decoration_style,
            DecoStyle::Solid,
            "as `solid` is the initial shape"
        );

        // A reset is not an override: a longhand written behind the shorthand is a later
        // declaration, and wins the way any later declaration does.
        let s = applied(&[
            "text-decoration: underline",
            "text-decoration-color: rgb(0, 0, 200)",
        ]);
        assert_eq!(s.text_decoration_color, Some(Color::rgb(0, 0, 200)));
        assert_eq!(
            s.text_decoration, DECO_UNDERLINE,
            "and the line the shorthand put stands"
        );
        let s = applied(&[
            "text-decoration: underline wavy",
            "text-decoration-line: line-through",
        ]);
        assert_eq!(s.text_decoration, DECO_THROUGH);
        assert_eq!(
            s.text_decoration_style,
            DecoStyle::Wavy,
            "a line says nothing about a shape"
        );

        // The weight is a length of a kind of its own: a percentage is a share of the element's
        // font size, and `from-font` is the metric the font carries, spelled out. Both the share and
        // the em are kept for that font, which is the element's own and may still be a declaration
        // away from landing.
        let s = applied(&["font-size: 20px", "text-decoration-thickness: 10%"]);
        assert_eq!(
            s.text_decoration_thickness,
            Some(Length::Percent(0.1)),
            "ten percent, of a font twenty when the box is drawn"
        );
        let s = applied(&["text-decoration-thickness: 0.25em", "font-size: 20px"]);
        assert_eq!(
            s.text_decoration_thickness,
            Some(Length::Em(0.25)),
            "an em is this element's own size, and waits for it"
        );
        let s = applied(&[
            "text-decoration-thickness: 6px",
            "text-decoration-thickness: from-font",
        ]);
        assert_eq!(
            s.text_decoration_thickness, None,
            "`from-font` asks the font, not the page"
        );

        // `currentColor` is a colour here as anywhere else, and answers to the element's own.
        let s = applied(&["color: rgb(1, 2, 3)", "text-decoration-color: currentColor"]);
        assert_eq!(s.text_decoration_color, Some(Color::rgb(1, 2, 3)));

        // The line and its look come down the tree together, because the rule a block asks for
        // runs on over its descendants' words.
        let parent = applied(&["text-decoration: underline dotted rgb(0, 200, 0) 2px"]);
        let s = applied_from(&parent, &[]);
        assert_eq!(s.text_decoration, DECO_UNDERLINE);
        assert_eq!(s.text_decoration_style, DecoStyle::Dotted);
        assert_eq!(s.text_decoration_color, Some(Color::rgb(0, 200, 0)));
        assert_eq!(
            s.text_decoration_thickness,
            Some(Length::Px(2.0)),
            "the weight with the rest of it"
        );

        // Refused, and the whole declaration with it: a shape that is nobody's, a weight that is
        // neither a keyword nor a length, and a shape written where only a line is read.
        assert!(!verdict("text-decoration-style: squiggly"));
        assert!(!verdict("text-decoration-thickness: thick"));
        assert!(!verdict("text-decoration-line: wavy"));
        assert!(!verdict("text-decoration: underline sideways"));

        // What a value that is no value leaves behind: nothing, its own half-read parts and the
        // reset waiting behind them both included.
        let mut s = applied(&[
            "text-decoration: underline solid",
            "text-decoration-color: red",
        ]);
        let bad = parse_declarations("text-decoration: underline wavy nonsense");
        assert_eq!(bad.len(), 1, "one declaration, whatever it is worth");
        assert!(!apply(
            &mut s,
            &ComputedStyle::default(),
            &bad[0],
            &mut ValueCtx::default()
        ));
        assert_eq!(s.text_decoration_color, Some(Color::rgb(255, 0, 0)));
        assert_eq!(s.text_decoration_style, DecoStyle::Solid);
        assert_eq!(
            s.text_decoration, DECO_UNDERLINE,
            "and the line before the bad token stands"
        );
    }

    /// `text-underline-offset` — the one part of where a rule sits that the page gets to say, and
    /// deliberately not one of the shorthand's parts (§CSS-TEXT-DECOR-4 §2.6, and see
    /// [`DecoRule`]). A length, a share of the element's own font size, or `auto` to leave the rule
    /// exactly where its own font's metric puts it.
    #[test]
    fn an_underline_offset_is_a_distance_the_page_writes() {
        // A length of any kind, and a negative among them: a rule pulled back up towards the
        // letters it was standing off from is a value, not a mistake.
        let s = applied(&["text-underline-offset: 6px"]);
        assert_eq!(s.text_underline_offset, Some(Length::Px(6.0)));
        let s = applied(&["text-underline-offset: -2px"]);
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Px(-2.0)),
            "a rule drawn back into the descenders"
        );
        let s = applied(&["font-size: 20px", "text-underline-offset: 10%"]);
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Percent(0.1)),
            "ten percent, of a font twenty when the rule is drawn"
        );
        let s = applied(&["font-size: 20px", "text-underline-offset: 0.5em"]);
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Em(0.5)),
            "an em is this element's own size, and waits for it"
        );
        let s = applied(&["font-size: 20px", "text-underline-offset: calc(1em + 2px)"]);
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Calc {
                px: 2.0,
                em: 1.0,
                percent: 0.0
            }),
            "and a calc of the two keeps each term for itself"
        );

        // `auto` is the initial value: understood, and asking for the position the font already
        // gave rather than a distance of the page's.
        let s = applied(&["text-underline-offset: 6px", "text-underline-offset: auto"]);
        assert_eq!(
            s.text_underline_offset, None,
            "`auto` is no distance written down"
        );

        // Not one of the shorthand's four: `text-decoration` writes neither this nor its reset, so
        // a page can set a stand-off once and rule with the shorthand after it.
        let s = applied(&[
            "text-underline-offset: 4px",
            "text-decoration: underline red 2px",
        ]);
        assert_eq!(
            s.text_decoration, DECO_UNDERLINE,
            "the shorthand wrote what it covers"
        );
        assert_eq!(s.text_decoration_color, Some(Color::rgb(255, 0, 0)));
        assert_eq!(s.text_decoration_thickness, Some(Length::Px(2.0)));
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Px(4.0)),
            "and left the stand-off where it was"
        );

        // The distance belongs to the box that drew the rule and travels with it, the way the
        // colour, the weight and the shape do.
        let parent = applied(&["text-decoration: underline", "text-underline-offset: 8px"]);
        let s = applied_from(&parent, &[]);
        assert_eq!(s.text_decoration, DECO_UNDERLINE);
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Px(8.0)),
            "the rule runs on over its descendants"
        );
        let s = applied_from(&parent, &["text-underline-offset: auto"]);
        assert_eq!(
            s.text_underline_offset, None,
            "until one of them says otherwise"
        );
        let s = applied_from(&parent, &["text-underline-offset: unset"]);
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Px(8.0)),
            "and `unset` agrees with what it inherited"
        );

        // Refused, with the whole declaration after them: a keyword that is not `auto`, a number
        // with no unit on it, and a keyword belonging to a sibling property.
        assert!(!verdict("text-underline-offset: below"));
        assert!(!verdict("text-underline-offset: 6"));
        assert!(!verdict("text-underline-offset: from-font"));

        // And a bad value leaves the distance that was there before it exactly as it was.
        let mut s = applied(&["text-underline-offset: 5px"]);
        let bad = parse_declarations("text-underline-offset: thick");
        assert_eq!(bad.len(), 1, "one declaration, whatever it is worth");
        assert!(!apply(
            &mut s,
            &ComputedStyle::default(),
            &bad[0],
            &mut ValueCtx::default()
        ));
        assert_eq!(
            s.text_underline_offset,
            Some(Length::Px(5.0)),
            "a refused value writes nothing"
        );
    }
    /// Both of the distances a rule carries are measured by the element's own font — a thickness's
    /// percentage because §CSS-TEXT-DECOR-4 §2.4 says so, and an `em` because it is an `em`. Neither
    /// reference is settled where a declaration is applied, so both are stored as written; `rem`,
    /// whose reference is settled, still folds.
    #[test]
    fn a_rule_keeps_both_of_its_distances_for_the_font_that_draws_it() {
        let pair = |text: &str, font_first: bool| {
            let lines = if font_first {
                ["font-size: 30px", text]
            } else {
                [text, "font-size: 30px"]
            };
            let s = applied(&lines);
            (s.text_decoration_thickness, s.text_underline_offset)
        };
        for text in [
            "text-decoration-thickness: 0.5em",
            "text-underline-offset: calc(1em + 2px)",
            "text-decoration-thickness: 20%",
        ] {
            assert_eq!(
                pair(text, false),
                pair(text, true),
                "`{text}` written on either side of the font"
            );
        }
        assert_eq!(
            pair("text-decoration-thickness: 0.5em", false).0,
            Some(Length::Em(0.5)),
            "half of a font the cascade had not written yet"
        );
        assert_eq!(
            pair("text-underline-offset: 20%", false).1,
            Some(Length::Percent(0.2)),
            "a share of the font, kept a share"
        );
        assert_eq!(
            pair("text-underline-offset: calc(1em + 2px)", false).1,
            Some(Length::Calc {
                px: 2.0,
                em: 1.0,
                percent: 0.0
            })
        );
        assert_eq!(
            pair("text-decoration-thickness: 1rem", false).0,
            Some(Length::Px(16.0)),
            "the root's, settled before this box's own font was"
        );
        // `auto` and `from-font` are still no distance written down.
        assert_eq!(
            pair("text-decoration-thickness: from-font", false).0,
            None,
            "the metric the font carries"
        );
        assert_eq!(pair("text-underline-offset: auto", false).1, None);
    }

    /// `text-decoration-skip-ink`: three keywords, none of them a length, and — like the stand-off
    /// above — deliberately not one of the shorthand's parts (§CSS-TEXT-DECOR-4 §2.6, §2.10.5). It
    /// belongs to the rule rather than to the box, so it travels with the rule the way the colour,
    /// the weight, the shape and the distance do.
    #[test]
    fn a_rule_says_whether_it_gives_way_to_ink() {
        assert_eq!(
            ComputedStyle::default().text_decoration_skip_ink,
            SkipInk::Auto,
            "`auto` is the value a page gets for writing nothing"
        );
        let asked = [
            ("auto", SkipInk::Auto),
            ("none", SkipInk::None),
            ("all", SkipInk::All),
        ];
        for (value, wanted) in asked {
            let decl = format!("text-decoration-skip-ink: {value}");
            let s = applied(&[decl.as_str()]);
            assert_eq!(
                s.text_decoration_skip_ink, wanted,
                "`{value}` is the word for it"
            );
        }
        let s = applied(&["text-decoration-skip-ink: NONE"]);
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::None,
            "a keyword is a keyword uppercased"
        );

        // Not one of the shorthand's: a rule written after this says nothing about where it breaks.
        let s = applied(&[
            "text-decoration-skip-ink: none",
            "text-decoration: underline red 2px",
        ]);
        assert_eq!(
            s.text_decoration, DECO_UNDERLINE,
            "the shorthand wrote what it covers"
        );
        assert_eq!(s.text_decoration_color, Some(Color::rgb(255, 0, 0)));
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::None,
            "and left the giving-way alone"
        );
        // The other way round reads the same: this property names no line, so it leaves the line
        // the shorthand drew standing as it was.
        let s = applied(&[
            "text-decoration: underline",
            "text-decoration-skip-ink: none",
        ]);
        assert_eq!(
            s.text_decoration, DECO_UNDERLINE,
            "the rule the shorthand drew stands"
        );
        assert_eq!(s.text_decoration_skip_ink, SkipInk::None);

        // Where the rule goes, its giving-way goes with it.
        let parent = applied(&[
            "text-decoration: underline",
            "text-decoration-skip-ink: none",
        ]);
        let s = applied_from(&parent, &[]);
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::None,
            "the rule runs on over its descendants"
        );
        let s = applied_from(&parent, &["text-decoration-skip-ink: all"]);
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::All,
            "until one of them says otherwise"
        );
        let s = applied_from(&parent, &["text-decoration-skip-ink: unset"]);
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::None,
            "and `unset` agrees with the rule"
        );
        let s = applied_from(
            &ComputedStyle::default(),
            &[
                "text-decoration-skip-ink: none",
                "text-decoration-skip-ink: unset",
            ],
        );
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::Auto,
            "with nothing inherited, it is `auto`"
        );

        // Refused, with the declaration after them: this is no distance, no number, and no keyword
        // the spec has not since taken back out.
        assert!(!verdict("text-decoration-skip-ink: 2px"));
        assert!(!verdict("text-decoration-skip-ink: 1"));
        assert!(!verdict("text-decoration-skip-ink: from-style"));
        assert!(!verdict("text-decoration-skip-ink: sometimes"));
        // A refused value writes nothing, and `all:` knows the name the way it knows every
        // longhand.
        let mut s = applied(&["text-decoration-skip-ink: none"]);
        let bad = parse_declarations("text-decoration-skip-ink: everywhere");
        assert_eq!(bad.len(), 1, "one declaration, whatever it is worth");
        assert!(!apply(
            &mut s,
            &ComputedStyle::default(),
            &bad[0],
            &mut ValueCtx::default()
        ));
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::None,
            "a refused value writes nothing"
        );
        let s = applied(&["text-decoration-skip-ink: none", "all: initial"]);
        assert_eq!(
            s.text_decoration_skip_ink,
            SkipInk::Auto,
            "reset with every other longhand"
        );
    }

    #[test]
    fn border_shorthand_accepts_any_token_order() {
        let s = applied(&["border: 2px solid rgb(1, 2, 3)", "border-top: dotted"]);
        assert_eq!(s.border_widths.top, Length::Px(2.0));
        assert_eq!(s.border_styles[0], BorderStyle::Dotted);
        assert_eq!(
            s.border_styles[1],
            BorderStyle::Solid,
            "other edges keep their style"
        );
        assert_eq!(s.border_colors[2], Color::rgb(1, 2, 3));
        assert!(s.has_border());

        let s = applied(&["border: medium none"]);
        assert!(!s.has_border(), "an invisible border paints nothing");
        assert!(!verdict("border: 1px solid purple-ish"));

        let s = applied(&["border-width: thin 10px", "border-radius: 4px 8px"]);
        assert_eq!(s.border_widths.top, Length::Px(1.0));
        assert_eq!(s.border_widths.left, Length::Px(10.0));
        assert_eq!(
            s.radii,
            Radii {
                tl: Length::Px(4.0),
                tr: Length::Px(8.0),
                br: Length::Px(4.0),
                bl: Length::Px(8.0)
            }
        );
    }

    /// The four corners reach the computed style as the lengths the page wrote them in, for the
    /// reason a shadow's distances do: the cascade applies one declaration as it comes to it, and
    /// the box's own font — what an `em` is a share of — is exactly what a declaration written
    /// beside `border-radius` may still change. A percentage is refused as it always has been: its
    /// reference is the box's own size, which the declaration has no road to (§CSS-BG-3 §4.1).
    #[test]
    fn a_border_radius_keeps_the_lengths_the_page_wrote_in() {
        let s = applied(&["border-radius: 1em 2ex 3ch calc(.1em + 2px)"]);
        assert_eq!(
            (s.radii.tl, s.radii.tr, s.radii.br, s.radii.bl),
            (
                Length::Em(1.0),
                Length::Ex(2.0),
                Length::Ch(3.0),
                Length::Calc {
                    px: 2.0,
                    em: 0.1,
                    percent: 0.0
                }
            ),
            "an `em` is not weighed where it is written, whose font is still being written too"
        );
        let s = applied(&["border-radius: 1rem"]);
        assert_eq!(
            (s.radii.tl, s.radii.tr, s.radii.br, s.radii.bl),
            (
                Length::Px(16.0),
                Length::Px(16.0),
                Length::Px(16.0),
                Length::Px(16.0)
            ),
            "a `rem` belongs to the root, which is settled before anything is"
        );

        assert!(
            !verdict("border-radius: 10%"),
            "a percentage's reference is the box's own size, which the declaration has no road to"
        );
        assert!(
            !verdict("border-radius: 1.5"),
            "a bare number is `line-height`'s spelling, and no distance here"
        );
        assert!(
            !verdict("border-radius: auto"),
            "`auto` is no distance a page wrote"
        );
        assert!(
            !verdict("border-radius: 4px 4px 4px 4px 4px"),
            "and an axis too many is no corner"
        );
    }
    /// `<line-width>` is a length and not a share of anything, so a border's weight keeps an `em`
    /// for the font of the box the border is drawn round and refuses a percentage outright. Pixels,
    /// the three keywords and `rem` — whose reference is the root's, settled before a declaration is
    /// applied — are figures where they stand.
    #[test]
    fn a_border_weight_keeps_its_em_and_refuses_a_share() {
        let width = |text: &str, font_first: bool| {
            let lines = if font_first {
                ["font-size: 30px", text]
            } else {
                [text, "font-size: 30px"]
            };
            applied(&lines).border_widths
        };
        for text in ["border-width: 2em", "border-width: calc(2em + 4px)"] {
            assert_eq!(
                width(text, false),
                width(text, true),
                "`{text}` written on either side of the font"
            );
        }
        assert_eq!(
            width("border-width: 2em", false),
            Widths::all(Length::Em(2.0)),
            "two of a font the cascade had not written yet"
        );
        assert_eq!(
            width("border-top-width: calc(1em + 4px)", false).top,
            Length::Calc {
                px: 4.0,
                em: 1.0,
                percent: 0.0
            },
            "the pixels keeping themselves and the em keeping its font"
        );
        assert_eq!(width("border-width: thin", false).top, Length::Px(1.0));
        assert_eq!(
            width("border-width: 2rem", false).top,
            Length::Px(32.0),
            "two of the root's 16, not of this box's 30"
        );
        // A share of nothing: `<line-width>` takes no percentage, so both of these are refused
        // outright rather than carried along to be measured later.
        assert!(
            !verdict("border-width: 10%"),
            "a weight is no share of a box"
        );
        assert!(!verdict("border-width: calc(1em + 10%)"));
        assert!(!verdict("border-width: auto"), "`auto` is no width");

        // An outline's weight is the same `<line-width>` written once, and it waits the same way.
        assert_eq!(
            applied(&["outline-width: 1em", "font-size: 30px"]).outline_width,
            Length::Em(1.0)
        );
        assert_eq!(
            applied(&["outline: 1em solid", "font-size: 30px"]).outline_width,
            Length::Em(1.0),
            "the shorthand carries it as the longhand does"
        );
    }

    #[test]
    fn background_shadow_and_transform() {
        let s = applied(&["background: #fff url(a.png) no-repeat center / cover"]);
        assert_eq!(s.background_color, Color::rgb(255, 255, 255));
        assert_eq!(
            s.background_image,
            Some(BgImage::Url {
                src: "a.png".into(),
                base: None
            }),
            "no sheet to be relative to, so nothing is kept alongside it"
        );
        assert_eq!(
            s.background_repeat,
            BgRepeat::NONE,
            "`no-repeat` was read out of the shorthand"
        );

        let s = applied(&["background: linear-gradient(90deg, red, blue 25%, green)"]);
        match s.background_image {
            Some(BgImage::LinearGradient { angle, ref stops }) => {
                assert_eq!(angle, 90.0);
                assert_eq!(stops.len(), 3);
                assert_eq!(stops[1], (0.25, Color::rgb(0, 0, 255)));
                assert_eq!(stops[2].0, 1.0, "the trailing stop lands at the end");
            }
            other => panic!("expected a gradient, got {other:?}"),
        }

        let s = applied(&["box-shadow: inset 0 2px 4px 1px rgb(0 0 0 / 0.5), 0 1px red"]);
        assert_eq!(s.box_shadow.len(), 2);
        assert!(s.box_shadow[0].inset);
        assert_eq!(
            (s.box_shadow[0].blur, s.box_shadow[0].spread),
            (Length::Px(4.0), Length::Px(1.0))
        );
        assert_eq!(s.box_shadow[1].color, Color::rgb(255, 0, 0));
        // Two numbers only, so blur and spread stay zero; a lone length is not a
        // shadow at all.
        assert!(verdict("box-shadow: 0 0"));
        assert!(!verdict("box-shadow: 4px"));

        let s = applied(&["transform: translate(10px, 5px) scale(2)"]);
        let m = s.transform.expect("a matrix");
        assert_eq!(
            m,
            [2.0, 0.0, 0.0, 2.0, 10.0, 5.0],
            "scale does not scale the offset"
        );
    }

    /// The four distances reach the computed style as the lengths the page wrote them in, for the
    /// reason a shadow of letters' three do: the cascade applies one declaration as it comes to
    /// it, and the element's own font — what an `em` is a share of — is exactly what a declaration
    /// written beside `box-shadow` may still change. §6.1's grammar is `<length>{2,4}` with no
    /// percentage in it, so a share goes with the shadow it belongs to just as a too-few length
    /// does; a negative offset or spread is a real distance and stays one (§CSS-BG-3 §6.1).
    #[test]
    fn a_box_shadow_keeps_the_lengths_the_page_wrote_in() {
        let s = applied(&["box-shadow: .1em .2em 4px 1px"]);
        assert_eq!(
            (
                s.box_shadow[0].x,
                s.box_shadow[0].y,
                s.box_shadow[0].blur,
                s.box_shadow[0].spread
            ),
            (
                Length::Em(0.1),
                Length::Em(0.2),
                Length::Px(4.0),
                Length::Px(1.0)
            ),
            "an `em` is not weighed where it is written, whose font is still being written too"
        );
        let s = applied(&["box-shadow: 1ex 2ch"]);
        assert_eq!(
            (s.box_shadow[0].x, s.box_shadow[0].y),
            (Length::Ex(1.0), Length::Ch(2.0)),
            "the two other letters the distance can be measured by"
        );
        let s = applied(&["box-shadow: calc(.1em + 2px) 0"]);
        assert_eq!(
            s.box_shadow[0].x,
            Length::Calc {
                px: 2.0,
                em: 0.1,
                percent: 0.0
            },
            "a `calc` keeps the term a declaration cannot measure"
        );
        let s = applied(&["box-shadow: 1rem 2rem"]);
        assert_eq!(
            (s.box_shadow[0].x, s.box_shadow[0].y),
            (Length::Px(16.0), Length::Px(32.0)),
            "a `rem` belongs to the root, which is settled before anything is"
        );
        // A shadow may be drawn back up into the box it is cast from, and a spread may shrink the
        // shape it is grown from: both are distances the page asked for and travel whole.
        let s = applied(&["box-shadow: -2px -3px 0 -4px"]);
        assert_eq!(
            (s.box_shadow[0].x, s.box_shadow[0].y, s.box_shadow[0].spread),
            (Length::Px(-2.0), Length::Px(-3.0), Length::Px(-4.0))
        );
        // A softening whose sign only the font can settle is not refused here: it is a real
        // softness on any box big enough for it, and the painter is where it turns out to be none.
        assert!(
            verdict("box-shadow: 0 0 calc(1em - 4px)"),
            "the sign of a `calc` is the font's business, not the declaration's"
        );

        assert!(
            !verdict("box-shadow: 10% 0"),
            "the grammar has no percentage to take a share of"
        );
        assert!(
            !verdict("box-shadow: 0 0 0 10%"),
            "not even for the spread of the shape"
        );
        assert!(
            !verdict("box-shadow: 1.5 1.5"),
            "a bare number is `line-height`'s spelling, and no distance here"
        );
        assert!(
            !verdict("box-shadow: auto 0"),
            "`auto` is no distance a page wrote"
        );
        assert!(
            !verdict("box-shadow: 1px 1px, 0 0 10%"),
            "one shadow the grammar refuses is the whole list refused"
        );
    }

    /// `box-shadow` above its own `font-size` and `box-shadow` below it now mean the same distance,
    /// because neither is measured at the declaration — where the cascade has only a font half
    /// written to go by — but by the box that wears the shadow, whose settled size is the one its
    /// border and background are drawn at. That weighing is what `frits-paint`'s shadow tests read
    /// off the display list; the property is not inherited, so there is no fold one box up for a
    /// box below to take on, and the two orders land on the same shape here.
    #[test]
    fn a_box_shadow_written_before_its_own_size_holds_the_same_length_as_after_it() {
        let before = applied(&["box-shadow: 2em 1em", "font-size: 30px"]);
        let after = applied(&["font-size: 30px", "box-shadow: 2em 1em"]);
        assert_eq!(
            before.box_shadow, after.box_shadow,
            "the order of two declarations decides the shape of neither"
        );
        assert_eq!(
            (
                before.box_shadow[0].x.off_font(30.0),
                before.box_shadow[0].y.off_font(30.0),
            ),
            (60.0, 30.0),
            "and weighed at the font the box settled on, both are the distance asked for"
        );
    }

    /// The three distances reach the computed style as the lengths the page wrote them in: `em`,
    /// `ex`, `ch` and the `em` term of a `calc()` all keep their shape, and only the terms whose
    /// reference is settled before any declaration is written — `rem` and the viewport ones — come to
    /// pixels on the way. What the grammar has no percentage in keeps none of either: §4 gives a
    /// shadow's offsets and its softening lengths and nothing else, so `10%` goes with the shadow it
    /// belongs to just as `inset` and a fourth length do (§CSS-TEXT-DECOR-3 §4).
    #[test]
    fn a_shadow_keeps_the_lengths_the_page_wrote_in() {
        let s = applied(&["text-shadow: .1em .2em"]);
        assert_eq!(
            (s.text_shadow[0].x, s.text_shadow[0].y),
            (Length::Em(0.1), Length::Em(0.2)),
            "an `em` is not weighed where it is written, whose font is still being written too"
        );
        let s = applied(&["text-shadow: 1ex 2ch"]);
        assert_eq!(
            (s.text_shadow[0].x, s.text_shadow[0].y),
            (Length::Ex(1.0), Length::Ch(2.0)),
            "the two other letters the distance can be measured by"
        );
        let s = applied(&["text-shadow: calc(.1em + 2px) 0"]);
        assert_eq!(
            s.text_shadow[0].x,
            Length::Calc {
                px: 2.0,
                em: 0.1,
                percent: 0.0
            },
            "a `calc` keeps the term a declaration cannot measure"
        );
        let s = applied(&["text-shadow: 1rem 2rem"]);
        assert_eq!(
            (s.text_shadow[0].x, s.text_shadow[0].y),
            (Length::Px(16.0), Length::Px(32.0)),
            "a `rem` belongs to the root, which is settled before anything is"
        );

        assert!(
            !verdict("text-shadow: 10% 0"),
            "the grammar has no percentage to take a share of"
        );
        assert!(
            !verdict("text-shadow: 0 0 10%"),
            "not even for the softening of an edge"
        );
        assert!(
            !verdict("text-shadow: 1.5 1.5"),
            "a bare number is `line-height`'s spelling, and no distance here"
        );
        assert!(
            !verdict("text-shadow: 0 0 -2px"),
            "a copy of letters has no edge to soften backwards"
        );
        assert!(
            !verdict("text-shadow: 0 0 calc(0px - 1em)"),
            "nor has one to soften backwards at whatever font it is finally drawn at"
        );
        assert!(
            !verdict("text-shadow: 1px 1px, 0 0 10%"),
            "one shadow the grammar refuses is the whole list refused"
        );

        // A softening whose sign only the font can settle is not one of these: it is a real softness
        // on any box big enough for it, and the painter is where it turns out to be none.
        assert!(
            verdict("text-shadow: 0 0 calc(1em - 4px)"),
            "the sign of a `calc` is the font's business, not the declaration's"
        );
    }

    /// `text-shadow` above its own `font-size` and `text-shadow` below it now mean the same distance,
    /// because neither is measured at the declaration — where the cascade has only a font half written
    /// to go by — but by the box that wears the shadow. That box is the one whose letters the copy is
    /// cut from, so weighing there is also the only place the answer could have come from; where the
    /// copy lands on the page is what `frits-paint`'s shadow tests read off the display list.
    #[test]
    fn a_shadow_written_before_its_size_holds_the_same_length_as_after_it() {
        let before = applied(&["text-shadow: .1em .2em .05em", "font-size: 40px"]);
        let after = applied(&["font-size: 40px", "text-shadow: .1em .2em .05em"]);
        assert_eq!(
            before.text_shadow, after.text_shadow,
            "the order of two declarations decides the shape of neither"
        );
        assert_eq!(
            (
                before.text_shadow[0].x.off_font(40.0),
                before.text_shadow[0].y.off_font(40.0),
                before.text_shadow[0].blur.off_font(40.0),
            ),
            (4.0, 8.0, 2.0),
            "and weighed at the font the box settled on, all three are the distance asked for"
        );
    }

    /// `text-shadow` takes a box shadow's shape and none of its edges: two offsets, an optional
    /// softening, an optional colour, and a list of them when the page writes commas — the first
    /// written lying on top of the rest (§CSS-TEXT-DECOR-3 §4). `currentColor` is what a page gets
    /// for the colour it does not write, `none` is the whole list emptied, and the two things a box
    /// shadow can do to an edge are refused here rather than read and ignored.
    #[test]
    fn a_word_casts_the_shadows_the_page_wrote() {
        let s = applied(&["text-shadow: 1px 2px 3px rgb(255,0,0), 0 0 red"]);
        assert_eq!(
            s.text_shadow.len(),
            2,
            "the list is read whole, not just its first shadow"
        );
        assert_eq!(
            (
                s.text_shadow[0].x,
                s.text_shadow[0].y,
                s.text_shadow[0].blur
            ),
            (Length::Px(1.0), Length::Px(2.0), Length::Px(3.0))
        );
        assert_eq!(s.text_shadow[0].color, Color::rgb(255, 0, 0));
        assert_eq!(
            s.text_shadow[1].blur,
            Length::Zero,
            "no third length, no softening"
        );

        // No colour written is `currentColor`, which is the colour the words themselves are inked in.
        let parent = ComputedStyle {
            color: Color::rgb(0, 0, 255),
            ..ComputedStyle::default()
        };
        let s = applied_from(&parent, &["text-shadow: 2px 2px"]);
        assert_eq!(
            s.text_shadow[0].color,
            Color::rgb(0, 0, 255),
            "the shadow takes the words' colour"
        );

        // Inherited, because a paragraph's shadow belongs to the words of the `<em>` inside it.
        let parent = ComputedStyle {
            text_shadow: vec![TextShadow {
                x: Length::Px(1.0),
                y: Length::Px(2.0),
                blur: Length::Zero,
                color: Color::rgb(1, 2, 3),
            }],
            ..ComputedStyle::default()
        };
        assert!(
            is_inherited("text-shadow"),
            "the property is inherited, and the copy table knows it"
        );
        let s = applied_from(&parent, &["color: rgb(0,0,0)"]);
        assert_eq!(
            s.text_shadow, parent.text_shadow,
            "and it travels down the tree with the words"
        );

        assert!(
            verdict("text-shadow: none"),
            "the initial value is a list with nothing in it"
        );
        let s = applied(&["text-shadow: 1px 1px red", "text-shadow: none"]);
        assert!(
            s.text_shadow.is_empty(),
            "`none` empties what was written before it"
        );

        assert!(!verdict("text-shadow: 4px"), "one length is not a shadow");
        assert!(
            !verdict("text-shadow: inset 0 0"),
            "a copy of letters has no inside to cast to"
        );
        assert!(
            !verdict("text-shadow: 0 0 1px 2px"),
            "nor an edge to spread"
        );
        assert!(
            !verdict("text-shadow: 0 0 -1px"),
            "and no softness can be un-softened"
        );
    }

    #[test]
    fn three_d_functions_are_not_half_applied() {
        let s = applied(&["transform: rotate(90deg)"]);
        let m = s.transform.expect("a matrix");
        assert!(m[0].abs() < 1e-5 && (m[1] - 1.0).abs() < 1e-5);
        // `translate3d` keeps a 2-D meaning, so it folds to a translation.
        let s = applied(&["transform: translate3d(1px, 2px, 3px)"]);
        assert_eq!(s.transform, Some([1.0, 0.0, 0.0, 1.0, 1.0, 2.0]));
        // Anything that really needs a perspective matrix is refused outright.
        assert!(!verdict("transform: rotate3d(1, 1, 0, 45deg)"));
        assert!(!verdict("transform: translate(1px, 2px) perspective(3px)"));
        assert!(!verdict("transform: matrix(1, 2, 3)"));
    }

    /// `transform-origin` is the `<position>` the spec says it is computed as — "see
    /// background-position" (§CSS-TRANSFORM-1 §5) — with negatives allowed, since an
    /// origin may sit outside its box on either side. What a percentage is a share *of*
    /// is the reader's business: the box's own width and height, which the paint tests in
    /// `frits-paint` answer. These ask the questions the declaration itself can answer:
    /// which axis a value lands on, and which values are no value at all.
    #[test]
    fn a_transform_origin_is_a_position_with_negatives() {
        // Two distances: first across, second down, from the top-left corner.
        let s = applied(&["transform-origin: 25% 75%"]);
        assert_eq!(s.transform_origin.x.place(0.0, 100.0, 0.0, 16.0), 25.0);
        assert_eq!(s.transform_origin.y.place(0.0, 200.0, 0.0, 16.0), 150.0);

        // One value: the second is assumed to be `center`.
        let s = applied(&["transform-origin: 10px"]);
        assert_eq!(s.transform_origin.x.place(0.0, 100.0, 0.0, 16.0), 10.0);
        assert_eq!(s.transform_origin.y.place(0.0, 200.0, 0.0, 16.0), 100.0);

        // The keywords are places, and a distance written beside a side keyword belongs
        // to that keyword's own axis: `right 10px` is ten in from the right edge,
        // `bottom` the far edge below it.
        let s = applied(&["transform-origin: right 10px bottom"]);
        assert_eq!(s.transform_origin.x.place(0.0, 100.0, 0.0, 16.0), 90.0);
        assert_eq!(s.transform_origin.y.place(0.0, 200.0, 0.0, 16.0), 200.0);

        // A negative one is a real distance here, and a percentage may run past the far
        // edge: an origin is not asked to stay inside its box.
        let s = applied(&["transform-origin: -10px 125%"]);
        assert_eq!(s.transform_origin.x.place(0.0, 100.0, 0.0, 16.0), -10.0);
        assert_eq!(s.transform_origin.y.place(0.0, 200.0, 0.0, 16.0), 250.0);

        // An `em` is measured by the box's own font — the same late measurement the
        // pictures take, the cascade having settled the font by the time the reader asks.
        let s = applied(&["font-size: 20px", "transform-origin: 2em"]);
        assert_eq!(s.transform_origin.x.place(0.0, 100.0, 0.0, 20.0), 40.0);
        assert_eq!(s.transform_origin.y.place(0.0, 200.0, 0.0, 20.0), 100.0);

        // A bare `0` is a distance like any other — the SVG user-agent rule is written
        // with it — and the initial value, written out, is the middle.
        let s = applied(&["transform-origin: 0 0"]);
        assert_eq!(s.transform_origin.x.place(0.0, 100.0, 0.0, 16.0), 0.0);
        assert_eq!(s.transform_origin.y.place(0.0, 200.0, 0.0, 16.0), 0.0);
        let s = applied(&["transform-origin: 50% 50%"]);
        assert_eq!(s.transform_origin.x.place(0.0, 100.0, 0.0, 16.0), 50.0);
        assert_eq!(s.transform_origin.y.place(0.0, 200.0, 0.0, 16.0), 100.0);

        // Two of the same axis, or a third one: no `<position>` CSS-VALUES-3 has. The
        // third value is a z axis this engine has no reader for, and is refused along
        // with the 3-D transform functions it would belong to.
        assert!(!verdict("transform-origin: left right"));
        assert!(!verdict("transform-origin: 10px 20px 30px"));
        assert!(!verdict("transform-origin: 10px 20px 5px"));
    }

    #[test]
    fn css_wide_keywords() {
        let parent = applied(&["color: red", "font-size: 20px", "display: flex"]);
        // `inherit` reaches past the default for both an inherited and a
        // non-inherited property.
        let s = applied_from(&parent, &["display: inherit", "width: inherit"]);
        assert_eq!(s.display, Display::Flex);
        assert!(s.width.is_auto());
        // `initial` ignores the parent.
        let s = applied_from(&parent, &["color: initial"]);
        assert_eq!(s.color, ComputedStyle::default().color);
        // `unset` follows the property's own inheritance.
        let s = applied_from(&parent, &["color: unset", "display: unset"]);
        assert_eq!(s.color, parent.color, "color inherits, so unset inherits");
        assert_eq!(
            s.display,
            Display::Inline,
            "display does not, so unset resets"
        );
        // `revert` would need the origin history; the declaration is dropped.
        assert!(!verdict("color: revert"));
    }

    #[test]
    fn all_resets_everything_known() {
        let parent = applied(&["color: red", "display: flex", "margin: 8px"]);
        let s = applied_from(
            &parent,
            &[
                "margin: 3px",
                "width: 40px",
                "font-size: 11px",
                "all: initial",
            ],
        );
        assert_eq!(s.color, ComputedStyle::default().color);
        assert_eq!(s.display, Display::Inline);
        assert_eq!(
            s.margin,
            Sides::all(Length::ZERO),
            "margin's initial value is 0, not auto"
        );
        assert!(s.width.is_auto());
        assert_eq!(s.font.size, 16.0);
        assert!(!verdict("all: both"));
        assert!(!verdict("all: revert"), "no earlier origin to revert to");
    }

    #[test]
    fn flex_box_and_inheritance() {
        let s = applied(&["display: flex", "flex: 2 1 40%", "gap: 8px"]);
        assert_eq!(s.flex_grow, 2.0);
        assert_eq!(s.flex_shrink, 1.0);
        assert_eq!(s.flex_basis, Length::Percent(0.4));
        assert_eq!(s.gap, (Some(8.0), Some(8.0)));
        // §Grid §9: `normal` travels as the word it is — on a subgrid the word
        // is the parent grid's own gutters, and folding it to a zero here would
        // spend it before the parent is in scope to read it against.
        assert_eq!(applied(&["gap: normal"]).gap, (None, None));
        assert_eq!(applied(&["gap: normal 8px"]).gap, (None, Some(8.0)));

        let s = applied(&["flex: 1"]);
        assert_eq!(
            (s.flex_grow, s.flex_shrink, s.flex_basis),
            (1.0, 1.0, Length::Zero)
        );
        let s = applied(&["flex: none"]);
        assert_eq!(s.flex_basis, Length::Auto);
        assert!(!verdict("flex: -1"));
        assert_eq!(
            applied(&["flex-direction: column"]).flex_direction,
            FlexDirection::Column
        );
        assert_eq!(
            applied(&["justify-content: space-between"]).justify_content,
            Align::SpaceBetween
        );
        assert_eq!(applied(&["align-self: end"]).align_self, Align::End);
        // §Grid §10.3, §Grid §10.5 and §Flexbox §8.4: six properties, six slots.
        // Three of them were sharing — `justify-items` and `justify-self` wrote
        // `justify_content`, the container's distribution of its leftover space,
        // and `align-content` wrote `align_items`, the item's own place across
        // the line — so a grid that asked to pack its tracks to the middle was
        // asked instead to centre its items, and one that asked to centre its
        // items was asked to pack its tracks.
        let six = applied(&[
            "justify-content: space-between",
            "justify-items: end",
            "justify-self: center",
            "align-items: end",
            "align-content: center",
            "align-self: end",
        ]);
        assert_eq!(six.justify_content, Align::SpaceBetween);
        assert_eq!(six.justify_items, Align::End);
        assert_eq!(six.justify_self, Align::Center);
        assert_eq!(six.align_items, Align::End);
        assert_eq!(six.align_content, Align::Center);
        assert_eq!(six.align_self, Align::End);
        // The three write slots nothing else writes, and the words they accept
        // are the same six the rest of the family takes.
        assert_eq!(
            applied(&["align-content: space-evenly"]).align_content,
            Align::SpaceEvenly
        );
        assert_eq!(
            applied(&["justify-items: baseline"]).justify_items,
            Align::Baseline
        );
        assert_eq!(applied(&["justify-self: start"]).justify_self, Align::Start);
    }

    /// §Align §5.2, §6.3 and §7.3: the three shorthands each read a block-axis
    /// component and an inline-axis one, in that order, and a component written
    /// once is written for both axes.
    #[test]
    fn the_three_place_shorthands_read_their_two_components() {
        let content = applied(&["place-content: center space-between"]);
        assert_eq!(content.align_content, Align::Center);
        assert_eq!(content.justify_content, Align::SpaceBetween);
        // The order is the spec's and not the alphabet's, so these two are two
        // different declarations and not one of them written twice.
        let turned = applied(&["place-content: space-between center"]);
        assert_eq!(turned.align_content, Align::SpaceBetween);
        assert_eq!(turned.justify_content, Align::Center);

        let items = applied(&["place-items: end"]);
        assert_eq!(items.align_items, Align::End);
        assert_eq!(
            items.justify_items,
            Align::End,
            "a component written once is written for both axes"
        );

        let selfs = applied(&["place-self: auto center"]);
        assert_eq!(selfs.align_self, Align::Auto);
        assert_eq!(selfs.justify_self, Align::Center);

        // A component the engine cannot read refuses the declaration whole, the
        // way `flex-flow` does, so no half of a shorthand reaches the style.
        assert!(!verdict("place-content: center sideways"));
        assert!(!verdict("place-items: sideways"));
        assert!(!verdict("place-self: center center center"));
        let mut style = applied(&["align-content: end", "justify-content: start"]);
        let mut ctx = ValueCtx::default();
        let decls = parse_declarations("place-content: center sideways");
        assert!(
            !apply(&mut style, &ComputedStyle::default(), &decls[0], &mut ctx),
            "a component the shorthand cannot read refuses the declaration whole"
        );
        assert_eq!(style.align_content, Align::End);
        assert_eq!(
            style.justify_content,
            Align::Start,
            "the refusal moved neither slot"
        );
    }

    /// §Grid §7.2: a template is a list of tracks, and each is kept in the shape the
    /// sheet wrote it in. A percentage and an `em` have no reference until the grid
    /// is laid out, and a share has nothing to be a share of until the leftover
    /// space is known — so neither is folded here, any more than the rest of the
    /// lengths in this file are.
    #[test]
    fn grid_templates_keep_the_tracks_the_sheet_wrote() {
        let cols = |text: &str| match applied(&[&format!("grid-template-columns: {text}")])
            .grid_template_columns
        {
            GridTemplate::Standalone(list) => list,
            other => panic!("`{text}` wore no track list: {other:?}"),
        };
        assert_eq!(
            ComputedStyle::default().grid_template_columns,
            GridTemplate::Standalone(Vec::new()),
            "the initial value is `none`"
        );
        assert!(cols("none").is_empty(), "written out, it says the same");
        assert_eq!(
            cols("60px 90px"),
            vec![
                GridTrack::One(GridSizing::Length(Length::Px(60.0))),
                GridTrack::One(GridSizing::Length(Length::Px(90.0))),
            ],
            "one term per track"
        );
        assert_eq!(
            cols("1fr 3fr"),
            vec![
                GridTrack::One(GridSizing::Fr(1.0)),
                GridTrack::One(GridSizing::Fr(3.0)),
            ],
            "a share is kept as the share it is"
        );
        assert_eq!(
            cols("auto min-content max-content"),
            vec![
                GridTrack::One(GridSizing::Length(Length::Auto)),
                GridTrack::One(GridSizing::Length(Length::Intrinsic(
                    frits_core::style::Intrinsic::MinContent
                ))),
                GridTrack::One(GridSizing::Length(Length::Intrinsic(
                    frits_core::style::Intrinsic::MaxContent
                ))),
            ]
        );
        // A share of the container stays a share: what it is a share of is the
        // grid's inner size, which no declaration has a road to.
        assert_eq!(
            cols("50%"),
            vec![GridTrack::One(GridSizing::Length(Length::Percent(0.5)))]
        );
        // `minmax` is a floor and a ceiling on the one track, and the space inside
        // it does not split the list — which is what makes the whole of it two
        // tracks and not three.
        assert_eq!(
            cols("minmax(50px, 1fr) 100px"),
            vec![
                GridTrack::MinMax(GridSizing::Length(Length::Px(50.0)), GridSizing::Fr(1.0)),
                GridTrack::One(GridSizing::Length(Length::Px(100.0))),
            ]
        );
        // The row template is the same grammar on the other axis.
        assert_eq!(
            applied(&["grid-template-rows: 20px 1fr"]).grid_template_rows,
            GridTemplate::Standalone(vec![
                GridTrack::One(GridSizing::Length(Length::Px(20.0))),
                GridTrack::One(GridSizing::Fr(1.0)),
            ])
        );

        // §Grid §7.2.3: a fixed `repeat()` is counted out at parse time — the count
        // is the sheet's own number and the inner list is tracks the parser already
        // reads, so the expansion is exact and the tracks keep the shape the sheet
        // wrote them in.
        assert_eq!(
            cols("repeat(2, 1fr)"),
            vec![
                GridTrack::One(GridSizing::Fr(1.0)),
                GridTrack::One(GridSizing::Fr(1.0)),
            ],
            "the list repeats once more"
        );
        assert_eq!(
            cols("repeat(2, 60px 90px)"),
            vec![
                GridTrack::One(GridSizing::Length(Length::Px(60.0))),
                GridTrack::One(GridSizing::Length(Length::Px(90.0))),
                GridTrack::One(GridSizing::Length(Length::Px(60.0))),
                GridTrack::One(GridSizing::Length(Length::Px(90.0))),
            ],
            "a list inside the count repeats whole"
        );

        // §Grid §7.2's `<line-names>`: the names travel beside the tracks, one
        // set per grid line — the set before a track names the line its track
        // starts at, the trailing set the line after the last. A template that
        // names no line carries no names at all.
        let names = |text: &str| {
            applied(&[&format!("grid-template-columns: {text}")]).grid_template_column_names
        };
        assert!(
            names("60px 90px").is_empty(),
            "an unnamed template names nothing"
        );
        assert!(names("none").is_empty(), "and `none` names nothing either");
        assert_eq!(
            names("[first] 60px [middle] 90px [last]"),
            vec![
                vec!["first".to_string()],
                vec!["middle".to_string()],
                vec!["last".to_string()],
            ],
            "one set per line, the three lines a two-track template has"
        );
        assert_eq!(
            names("60px [a] 1fr"),
            vec![vec![], vec!["a".to_string()], vec![]],
            "a line the sheet names mid-list keeps its place among the unnamed"
        );
        assert_eq!(
            names("[a b] 60px"),
            vec![vec!["a".to_string(), "b".to_string()], vec![]],
            "a set may wear more than one name, and the far line none"
        );
        assert_eq!(
            names("[] 60px []"),
            vec![Vec::<String>::new(), Vec::<String>::new()],
            "an empty set names nothing, and is still a set"
        );
        assert_eq!(
            names("[a] repeat(2, 60px) [b]"),
            vec![vec!["a".to_string()], vec![], vec!["b".to_string()],],
            "the repetition's own lines wear no names"
        );
        // The row template takes names on the other axis, the same way.
        assert_eq!(
            applied(&["grid-template-rows: [top] 20px [bottom]"]).grid_template_row_names,
            vec![vec!["top".to_string()], vec!["bottom".to_string()]]
        );

        // What is refused: a fill repetition in a shape §7.2.3.1 does not have
        // — a track that is not a fixed size, the shapes the grammar does have
        // traveling unexpanded and kept in `grid_fill_repetitions_travel_unexpanded`
        // below; a count the notation does not admit — zero, a negative, one
        // past the engine's own bound; a `repeat()` nested inside another,
        // which §7.2.3 says the notation cannot be; a name set inside a
        // repetition, whose sets are positional across its repetitions and
        // which the engine's expanded form does not carry; two name sets where
        // the grammar has one; an unclosed set; a set wearing a keyword; a
        // negative share; a `minmax` with one argument; and a term of none of
        // the shapes above.
        for bad in [
            "grid-template-columns: repeat(auto-fill, 1fr)",
            "grid-template-columns: repeat(0, 1fr)",
            "grid-template-columns: repeat(-1, 60px)",
            "grid-template-columns: repeat(10001, 1fr)",
            "grid-template-columns: repeat(2)",
            "grid-template-columns: repeat(2, repeat(2, 1fr))",
            "grid-template-columns: repeat(2, [a] 60px)",
            "grid-template-columns: auto-fill 1fr",
            "grid-template-columns: auto-fit 100px",
            "grid-template-columns: [a] [b] 60px",
            "grid-template-columns: [a] 60px [b] [c] 1fr",
            "grid-template-columns: [a 60px",
            "grid-template-columns: [a]",
            "grid-template-columns: [auto] 60px",
            "grid-template-columns: [inherit] 60px",
            "grid-template-columns: [span] 60px",
            "grid-template-columns: -1fr",
            "grid-template-columns: minmax(1fr)",
            "grid-template-columns: sideways",
            "grid-template-columns: 10px sideways",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
        assert!(verdict("grid-template-columns: 0fr"), "a share of nothing");
    }

    /// §Grid §7.2's `fit-content()` is a whole track size with a limit, not
    /// another `<track-breadth>`. It therefore works in explicit and implicit
    /// lists and in a counted repetition, but not as a `minmax()` argument or
    /// an auto-repetition's fixed size.
    #[test]
    fn grid_fit_content_tracks_keep_their_limit() {
        let rows = applied(&[
            "grid-auto-rows: fit-content(20px) FIT-CONTENT(50%) fit-content(calc(10px + 20%))",
        ]);
        assert_eq!(
            rows.grid_auto_rows,
            vec![
                GridTrack::FitContent(Length::Px(20.0)),
                GridTrack::FitContent(Length::Percent(0.5)),
                GridTrack::FitContent(Length::Calc {
                    px: 10.0,
                    em: 0.0,
                    percent: 0.2,
                }),
            ]
        );

        let cols = applied(&[
            "grid-template-columns: fit-content(40px) repeat(2, fit-content(50%))",
            "grid-auto-columns: fit-content(30px)",
        ]);
        match cols.grid_template_columns {
            GridTemplate::Standalone(list) => assert_eq!(
                list,
                vec![
                    GridTrack::FitContent(Length::Px(40.0)),
                    GridTrack::FitContent(Length::Percent(0.5)),
                    GridTrack::FitContent(Length::Percent(0.5)),
                ]
            ),
            other => panic!("the columns wore no track list: {other:?}"),
        }
        assert_eq!(
            cols.grid_auto_columns,
            vec![GridTrack::FitContent(Length::Px(30.0))]
        );

        for bad in [
            "grid-auto-rows: fit-content",
            "grid-auto-rows: fit-content()",
            "grid-auto-rows: fit-content(auto)",
            "grid-auto-rows: fit-content(min-content)",
            "grid-auto-rows: fit-content(1fr)",
            "grid-auto-rows: fit-content(-10px)",
            "grid-auto-rows: fit-content(10px, 20px)",
            "grid-auto-rows: minmax(auto, fit-content(10px))",
            "grid-auto-columns: minmax(fit-content(10px), 20px)",
            "grid-template-columns: repeat(auto-fill, fit-content(10px))",
            "grid-template-columns: fit-content(10px) repeat(auto-fill, 20px)",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused whole");
        }
        assert!(verdict(
            "grid-template-columns: repeat(2, fit-content(10px))"
        ));
    }

    /// §Grid §7.5: implicit tracks keep a `<track-size>+` list on each axis.
    /// The empty list is the initial `auto`; `initial` and `all: initial` put
    /// that sentinel back, and template-only syntax is not an auto-track list.
    #[test]
    fn grid_auto_tracks_keep_their_list_on_each_axis() {
        let d = ComputedStyle::default();
        assert!(d.grid_auto_rows.is_empty());
        assert!(d.grid_auto_columns.is_empty());

        let rows = applied(&["grid-auto-rows: 20px 1fr minmax(10px, 2fr) 50% auto"]);
        assert_eq!(
            rows.grid_auto_rows,
            vec![
                GridTrack::One(GridSizing::Length(Length::Px(20.0))),
                GridTrack::One(GridSizing::Fr(1.0)),
                GridTrack::MinMax(GridSizing::Length(Length::Px(10.0)), GridSizing::Fr(2.0),),
                GridTrack::One(GridSizing::Length(Length::Percent(0.5))),
                GridTrack::One(GridSizing::Length(Length::Auto)),
            ]
        );
        let columns = applied(&["grid-auto-columns: 30px min-content max-content 2em"]);
        assert_eq!(
            columns.grid_auto_columns,
            vec![
                GridTrack::One(GridSizing::Length(Length::Px(30.0))),
                GridTrack::One(GridSizing::Length(
                    Length::Intrinsic(Intrinsic::MinContent,)
                )),
                GridTrack::One(GridSizing::Length(
                    Length::Intrinsic(Intrinsic::MaxContent,)
                )),
                GridTrack::One(GridSizing::Length(Length::Em(2.0))),
            ]
        );

        let reset = applied(&["grid-auto-rows: 20px", "grid-auto-rows: initial"]);
        assert!(reset.grid_auto_rows.is_empty());
        let reset = applied(&[
            "grid-auto-rows: 20px",
            "grid-auto-columns: 30px",
            "all: initial",
        ]);
        assert!(reset.grid_auto_rows.is_empty());
        assert!(reset.grid_auto_columns.is_empty());

        for bad in [
            "grid-auto-rows: none",
            "grid-auto-rows: repeat(2, 20px)",
            "grid-auto-rows: [row] 20px",
            "grid-auto-rows: subgrid",
            "grid-auto-rows: -1fr",
            "grid-auto-rows: -20px",
            "grid-auto-rows: fit-content",
            "grid-auto-rows: minmax(1fr, 100px)",
            "grid-auto-columns: -10%",
            "grid-auto-columns: 30px sideways",
            "grid-auto-columns: minmax(30px)",
            "grid-auto-columns: minmax(fit-content, 100px)",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused whole");
        }
    }

    /// §Grid §7.2.3.2: the fill keywords travel as the repetition they are —
    /// the count is the container's own, settled when the grid sizes its
    /// tracks, so nothing is counted out here and the term keeps the shape the
    /// sheet wrote it in. §7.2.3.1's rules travel with them: the inner list is
    /// `<fixed-size>` tracks only, one repetition per list at most, and every
    /// other term of the list fixed too — §7.2's `<auto-track-list>`.
    #[test]
    fn grid_fill_repetitions_travel_unexpanded() {
        let cols = |text: &str| match applied(&[&format!("grid-template-columns: {text}")])
            .grid_template_columns
        {
            GridTemplate::Standalone(list) => list,
            other => panic!("`{text}` wore no track list: {other:?}"),
        };
        assert_eq!(
            cols("repeat(auto-fill, 100px)"),
            vec![GridTrack::AutoRepeat {
                fill: GridRepeatFill::Fill,
                tracks: vec![GridTrack::One(GridSizing::Length(Length::Px(100.0)))],
            }],
            "the repetition is kept as the repeat it is"
        );
        assert_eq!(
            cols("repeat(AUTO-FIT, 100px)"),
            vec![GridTrack::AutoRepeat {
                fill: GridRepeatFill::Fit,
                tracks: vec![GridTrack::One(GridSizing::Length(Length::Px(100.0)))],
            }],
            "the keyword is the keyword whatever its case"
        );
        // §7.2.3.1's `<fixed-size>`: the spec's own example shape — a floor
        // and a share — and an inner list of more than one track.
        assert_eq!(
            cols("repeat(auto-fill, minmax(100px, 1fr))"),
            vec![GridTrack::AutoRepeat {
                fill: GridRepeatFill::Fill,
                tracks: vec![GridTrack::MinMax(
                    GridSizing::Length(Length::Px(100.0)),
                    GridSizing::Fr(1.0),
                )],
            }],
            "a floor and a share is a fixed size the form admits"
        );
        assert_eq!(
            cols("repeat(auto-fit, 60px 90px)"),
            vec![GridTrack::AutoRepeat {
                fill: GridRepeatFill::Fit,
                tracks: vec![
                    GridTrack::One(GridSizing::Length(Length::Px(60.0))),
                    GridTrack::One(GridSizing::Length(Length::Px(90.0))),
                ],
            }],
            "the inner list repeats as a whole"
        );
        // A fixed term beside one is fine — §7.2.3.1's `<fixed-repeat>` and
        // `<fixed-size>` tracks — as is a name set before the repetition: the
        // name names the line the repetition starts at, and the lines inside
        // it wear none, the count not being known here.
        assert_eq!(cols("100px repeat(auto-fill, 50px)").len(), 2);
        let st = applied(&["grid-template-columns: [a] repeat(auto-fill, 100px) 50px"]);
        assert_eq!(
            st.grid_template_column_names,
            vec![vec!["a".to_string()], vec![], vec![]],
            "one set for the repetition's own term, one for the track after it, and the trailing one"
        );
        // What is refused: a term that is not a fixed size — a share, an
        // `auto`, an intrinsic keyword, a `minmax()` a share stands at the
        // wrong end of; a second repetition, §7.2.3.1 admitting one; a fixed
        // repetition beside one whose inner tracks are not fixed either; and
        // the notation's own refusals — no comma, an empty inner list, a
        // nested `repeat()`, a name set inside.
        for bad in [
            "grid-template-columns: repeat(auto-fill, 1fr)",
            "grid-template-columns: repeat(auto-fill, auto)",
            "grid-template-columns: repeat(auto-fill, min-content)",
            "grid-template-columns: repeat(auto-fill, minmax(1fr, 100px))",
            "grid-template-columns: repeat(auto-fill, minmax(auto, min-content))",
            "grid-template-columns: repeat(auto-fill, 100px) repeat(auto-fit, 50px)",
            "grid-template-columns: 1fr repeat(auto-fill, 100px)",
            "grid-template-columns: repeat(2, 1fr) repeat(auto-fill, 50px)",
            "grid-template-columns: repeat(auto-fill)",
            "grid-template-columns: repeat(auto-fill, )",
            "grid-template-columns: repeat(auto-fill, repeat(2, 50px))",
            "grid-template-columns: repeat(auto-fill, 100px [a])",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
        assert!(verdict("grid-template-columns: repeat(auto-fill, 100px)"));
        assert!(verdict(
            "grid-template-columns: 100px repeat(auto-fill, 50px)"
        ));
    }

    /// §Grid §7.2/§9: `subgrid <line-name-list>?` is the value's fourth form —
    /// the keyword wears no tracks of its own, and the line names travel as
    /// part of the keyword's value, §7.2's grammar making them so. A
    /// `<name-repeat>` whose count is the sheet's own number is counted out
    /// here, as a fixed `repeat()` is counted out into tracks; the `auto-fill`
    /// form waits for the grid, §7.2.6.2 counting it out to the subgrid's own
    /// span, which no declaration has a road to.
    #[test]
    fn the_subgrid_keyword_travels_as_the_keyword_it_is() {
        let tpl = |text: &str| {
            applied(&[&format!("grid-template-columns: {text}")]).grid_template_columns
        };
        assert_eq!(
            tpl("subgrid"),
            GridTemplate::Subgrid(Vec::new()),
            "the keyword alone, with no line names"
        );
        assert_eq!(
            tpl("SUBGRID [a] [b]"),
            GridTemplate::Subgrid(vec![vec!["a".to_string()], vec!["b".to_string()]]),
            "the keyword is the keyword whatever its case, and the names travel with it"
        );
        assert_eq!(
            tpl("subgrid []"),
            GridTemplate::Subgrid(vec![Vec::new()]),
            "an empty set is still a set — §7.2.6.2's own example writes one"
        );
        assert_eq!(
            tpl("subgrid repeat(2, [a])"),
            GridTemplate::Subgrid(vec![vec!["a".to_string()], vec!["a".to_string()]]),
            "the sheet's own count is counted out, as a fixed repeat is"
        );
        assert_eq!(
            tpl("subgrid repeat(2, [a] [b])"),
            GridTemplate::Subgrid(vec![
                vec!["a".to_string()],
                vec!["b".to_string()],
                vec!["a".to_string()],
                vec!["b".to_string()],
            ]),
            "a list inside the repetition repeats whole"
        );
        assert_eq!(
            tpl("subgrid [x] repeat(2, [a])"),
            GridTemplate::Subgrid(vec![
                vec!["x".to_string()],
                vec!["a".to_string()],
                vec!["a".to_string()],
            ]),
            "a list and a repetition in one `<line-name-list>`"
        );
        // The names beside the list stay empty: the subgrid's are part of the
        // keyword's value, not a template's.
        assert!(
            applied(&["grid-template-columns: subgrid [a]"])
                .grid_template_column_names
                .is_empty(),
            "the subgrid's names are the keyword's own"
        );
        // The same grammar on the rows axis — §3.4 admits a subgrid in either
        // axis or in both, and each axis answers for itself.
        assert_eq!(
            applied(&["grid-template-rows: subgrid"]).grid_template_rows,
            GridTemplate::Subgrid(Vec::new())
        );

        // What is refused: the keyword beside a track — §7.2's grammar gives it
        // no company; the keyword twice; an `auto-fill` name repetition, whose
        // count is the subgrid's own span and no declaration's; a repetition's
        // count below one or past the engine's own bound; a repetition with no
        // name set inside, or with a track or another repetition inside; a term
        // that is neither a name set nor a repetition; an unclosed set.
        for bad in [
            "grid-template-columns: subgrid 100px",
            "grid-template-columns: 100px subgrid",
            "grid-template-columns: subgrid 1fr",
            "grid-template-columns: subgrid subgrid",
            "grid-template-columns: subgrid repeat(auto-fill, [a])",
            "grid-template-columns: subgrid repeat(auto-fit, [a])",
            "grid-template-columns: subgrid repeat(0, [a])",
            "grid-template-columns: subgrid repeat(-1, [a])",
            "grid-template-columns: subgrid repeat(10001, [a])",
            "grid-template-columns: subgrid repeat(2)",
            "grid-template-columns: subgrid repeat(2, )",
            "grid-template-columns: subgrid repeat(2, 100px)",
            "grid-template-columns: subgrid repeat(2, repeat(2, [a]))",
            "grid-template-columns: subgrid sideways",
            "grid-template-columns: subgrid [a",
            "grid-template-rows: subgrid 100px",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
        assert!(verdict("grid-template-columns: subgrid [a] [b]"));
    }

    #[test]
    fn grid_placement_preserves_names_but_not_keyword_case() {
        let named = applied(&["grid-area: leftContent"]);
        assert_eq!(
            named.grid_row_start,
            GridLine::Named("leftContent".into(), 0)
        );
        assert_eq!(
            named.grid_column_end,
            GridLine::Named("leftContent".into(), 0)
        );
        let keywords = applied(&["grid-row-start: AUTO", "grid-column-start: SPAN 2"]);
        assert_eq!(keywords.grid_row_start, GridLine::Auto);
        assert_eq!(keywords.grid_column_start, GridLine::Span(2));
    }

    #[test]
    fn adjacent_grid_area_strings_are_independent_rows() {
        let longhand = applied(&["grid-template-areas: \"head head\"\"nav main\""]);
        let shorthand = applied(&["grid-template: 'head head''nav main'/60px 90px"]);
        assert_eq!(longhand.grid_template_areas, shorthand.grid_template_areas);
        assert_eq!(
            longhand
                .grid_template_areas
                .as_ref()
                .expect("the longhand kept its rows")
                .row_count,
            2
        );
    }

    /// §Grid §7.4: `grid-template` sets the row template, the column template
    /// and the named areas in one declaration. The rows side wears
    /// `<'grid-template-rows'>` with §7.3's area strings among its terms, the
    /// columns side `<'grid-template-columns'>`, and a lone `none` puts the
    /// three longhands back to their initial values together.
    #[test]
    fn the_grid_template_shorthand_sets_the_two_templates_and_the_areas() {
        let tpl = |text: &str| applied(&[&format!("grid-template: {text}")]);
        // §7.4's lone keyword: no tracks, no areas, the initial values together.
        let initial = tpl("none");
        assert_eq!(
            initial.grid_template_rows,
            GridTemplate::Standalone(Vec::new()),
            "`none` leaves the rows at `none`"
        );
        assert_eq!(
            initial.grid_template_columns,
            GridTemplate::Standalone(Vec::new()),
            "`none` leaves the columns at `none`"
        );
        assert_eq!(initial.grid_template_areas, None, "`none` leaves no areas");
        assert!(initial.grid_template_row_names.is_empty());
        assert!(initial.grid_template_column_names.is_empty());
        // The two sides of the slash, each a track list of its own.
        let both = tpl("100px 1fr / 50px 2fr");
        match both.grid_template_rows {
            GridTemplate::Standalone(list) => assert_eq!(
                list,
                vec![
                    GridTrack::One(GridSizing::Length(Length::Px(100.0))),
                    GridTrack::One(GridSizing::Fr(1.0)),
                ],
                "the rows side is `grid-template-rows`"
            ),
            other => panic!("the rows wore no track list: {other:?}"),
        }
        match both.grid_template_columns {
            GridTemplate::Standalone(list) => assert_eq!(
                list,
                vec![
                    GridTrack::One(GridSizing::Length(Length::Px(50.0))),
                    GridTrack::One(GridSizing::Fr(2.0)),
                ],
                "the columns side is `grid-template-columns`"
            ),
            other => panic!("the columns wore no track list: {other:?}"),
        }
        assert_eq!(both.grid_template_areas, None, "no area strings, no areas");
        // The rows side wears §7.3's area strings beside the row tracks, and the
        // strings' case is the area names' case.
        let areas = tpl("'Head head' 20px 'nav Main' 40px / 60px 90px");
        let template_areas = areas
            .grid_template_areas
            .as_ref()
            .expect("the inline area strings set the areas");
        let names: Vec<&str> = template_areas
            .areas
            .iter()
            .map(|a| a.name.as_str())
            .collect();
        assert!(
            names.contains(&"Head"),
            "the string's case is the name's case"
        );
        assert!(names.contains(&"Main"), "and the second string's too");
        assert!(names.contains(&"nav"));
        assert_eq!(template_areas.row_count, 2, "a row per string");
        assert_eq!(template_areas.column_count, 2, "a column per cell");
        match areas.grid_template_rows {
            GridTemplate::Standalone(list) => assert_eq!(
                list,
                vec![
                    GridTrack::One(GridSizing::Length(Length::Px(20.0))),
                    GridTrack::One(GridSizing::Length(Length::Px(40.0))),
                ],
                "the terms beside the strings are the row track list"
            ),
            other => panic!("the rows wore no track list: {other:?}"),
        }
        // The area `Main`, counted out into its four edges as `grid-template-areas`
        // counts it: the second row, the second column.
        let main = template_areas
            .areas
            .iter()
            .find(|a| a.name == "Main")
            .expect("the area `Main`");
        assert_eq!(
            (
                main.row_start,
                main.row_end,
                main.column_start,
                main.column_end
            ),
            (2, 3, 2, 3),
            "the area's four edges, §3.1's numbering from one"
        );
    }

    /// The rows side of a `grid-template` wears the forms `<'grid-template-rows'>`
    /// has — area strings standing alone, `subgrid`, line names — and a shorthand
    /// resets what it speaks for, so one with no area strings puts
    /// `grid-template-areas` back to `none`. What is refused is the value the
    /// grammar does not have: no slash, an empty side, two slashes, an
    /// unterminated string, ragged areas, a term of no shape on either side.
    #[test]
    fn the_grid_template_shorthand_wears_the_rows_side_forms_it_is_given() {
        let tpl = |text: &str| applied(&[&format!("grid-template: {text}")]);
        // Area strings and nothing else: the rows stay at `none`, the areas
        // standing on their own the way §7.3 lets them.
        let only_areas = tpl("'a a' 'b b' / 1fr 1fr");
        assert_eq!(
            only_areas.grid_template_rows,
            GridTemplate::Standalone(Vec::new()),
            "areas alone leave the rows at `none`"
        );
        assert!(
            only_areas.grid_template_areas.is_some(),
            "the areas still write"
        );
        // §7.2's fourth form travels through the shorthand too: the rows side
        // wears `subgrid`, the columns side its own track list.
        let sub = tpl("subgrid / 1fr 2fr");
        assert_eq!(
            sub.grid_template_rows,
            GridTemplate::Subgrid(Vec::new()),
            "the rows side wears the keyword"
        );
        match sub.grid_template_columns {
            GridTemplate::Standalone(list) => assert_eq!(list.len(), 2),
            other => panic!("the columns wore no track list: {other:?}"),
        }
        // The rows side keeps the line names `grid-template-rows` keeps.
        let named = tpl("[first] 60px / 90px");
        assert_eq!(
            named.grid_template_row_names,
            vec![vec!["first".to_string()], Vec::new()],
            "the line name rides with the rows as it rides with `grid-template-rows`"
        );
        // A shorthand resets what it speaks for.
        let reset = applied(&["grid-template-areas: 'a b'", "grid-template: 1fr / 1fr"]);
        assert_eq!(
            reset.grid_template_areas, None,
            "a `grid-template` with no area strings resets the areas"
        );
        for bad in [
            "grid-template: 1fr",
            "grid-template: 1fr 1fr",
            "grid-template: 1fr / ",
            "grid-template:  / 1fr",
            "grid-template: 1fr / 2fr / 3fr",
            "grid-template: 'a",
            "grid-template: 'a' 'b c' / 1fr",
            "grid-template: @ / 1fr",
            "grid-template: 1fr / @",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
        assert!(verdict("grid-template: 100px / 50px"));
        assert!(verdict("grid-template: none"));
        // The `copy` door the CSS-wide keywords reach copies what the shorthand
        // set, so it answers them rather than dropping the declaration.
        assert!(verdict("grid-template: initial"));
        assert!(verdict("grid-template: inherit"));
    }

    /// §Grid §7.3: `grid-template-areas` is counted out at parse time into the
    /// four edges of each named area — a row per string, a column per cell, the
    /// cells of one name filling a single rectangle — with the template's own
    /// size counted beside them, so a template of nothing but `.` cells still
    /// counts the grid out. The strings' case is the area names' case, and a
    /// name may be wider than `<ident>` syntax — §7.3's own note gives `1st`.
    #[test]
    fn grid_template_areas_keep_the_areas_the_sheet_wrote() {
        let areas =
            |text: &str| applied(&[&format!("grid-template-areas: {text}")]).grid_template_areas;
        assert!(
            ComputedStyle::default().grid_template_areas.is_none(),
            "the initial value is `none`"
        );
        assert!(areas("none").is_none(), "written out, it says the same");
        assert!(
            areas("NONE").is_none(),
            "and the keyword is case-insensitive"
        );
        assert_eq!(
            areas("\"head head\" \"nav main\""),
            Some(GridTemplateAreas {
                areas: vec![
                    GridArea {
                        name: "head".to_string(),
                        row_start: 1,
                        row_end: 2,
                        column_start: 1,
                        column_end: 3,
                    },
                    GridArea {
                        name: "nav".to_string(),
                        row_start: 2,
                        row_end: 3,
                        column_start: 1,
                        column_end: 2,
                    },
                    GridArea {
                        name: "main".to_string(),
                        row_start: 2,
                        row_end: 3,
                        column_start: 2,
                        column_end: 3,
                    },
                ],
                row_count: 2,
                column_count: 2,
            }),
            "a row per string, a column per cell, the edges counted from one"
        );
        // A template can be larger than the reach of its named areas: a `.`
        // cell wears no name but still makes a column, and a template of
        // nothing but `.` cells is no `none` — it counts the grid out all the
        // same.
        assert_eq!(
            areas("\"a .\""),
            Some(GridTemplateAreas {
                areas: vec![GridArea {
                    name: "a".to_string(),
                    row_start: 1,
                    row_end: 2,
                    column_start: 1,
                    column_end: 2,
                }],
                row_count: 1,
                column_count: 2,
            }),
            "the null cell still makes a column"
        );
        assert_eq!(
            areas("\". .\""),
            Some(GridTemplateAreas {
                areas: Vec::new(),
                row_count: 1,
                column_count: 2,
            }),
            "a template of nothing but `.` cells is not `none`"
        );
        // Single-quoted strings are strings, and the case of a name is the
        // string's own: `Head` is not `head`, and `1st` is a name §7.3's note
        // gives, though `<ident>` syntax would not admit it.
        assert_eq!(
            areas("'Head'"),
            Some(GridTemplateAreas {
                areas: vec![GridArea {
                    name: "Head".to_string(),
                    row_start: 1,
                    row_end: 2,
                    column_start: 1,
                    column_end: 2,
                }],
                row_count: 1,
                column_count: 1,
            }),
            "the string's case is the area's name"
        );
        assert!(areas("\"1st\"").is_some(), "a name may begin with a digit");
        assert!(
            areas("\"a..b\"").is_some(),
            "a run of dots is one null cell"
        );
        // A later declaration settles the property over the earlier one.
        assert_eq!(
            applied(&["grid-template-areas: \"a\"", "grid-template-areas: none"])
                .grid_template_areas,
            None,
            "and a later `none` puts the template back"
        );

        // What is refused: rows of different lengths, a string with no cell at
        // all, terms that are not strings, a trash token — any character the
        // tokenizer does not admit — a name's cells that do not fill a single
        // rectangle, and a string whose quote never closes.
        for bad in [
            "grid-template-areas: \"a\" \"b c\"",
            "grid-template-areas: \"\"",
            "grid-template-areas: a b",
            "grid-template-areas: \"a\" b",
            "grid-template-areas: \"a@b\"",
            "grid-template-areas: \"a a\" \"a .\"",
            "grid-template-areas: \"a a\" \". a\"",
            "grid-template-areas: \"a b",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
    }

    /// §Grid §8.3/§8.4: a placement edge is kept as the sheet wrote it — a line
    /// number from either end, a span of whole tracks, a line's name and which
    /// of the lines wearing it, or `auto` — and the shorthands expand the way
    /// §8.4 says: `grid-row`/`grid-column` take one or two sides across the
    /// slash, an omitted end repeating a lone name, and `grid-area` resolves
    /// row-start, column-start, row-end, column-end, a side the value does not
    /// reach being `auto` unless the start it follows is a lone name — and one
    /// value that is a name alone fills all four with.
    #[test]
    fn grid_placement_keeps_the_lines_the_sheet_wrote() {
        let d = ComputedStyle::default();
        assert_eq!(
            d.grid_row_start,
            GridLine::Auto,
            "the initial value is `auto`"
        );
        assert_eq!(d.grid_column_end, GridLine::Auto);
        assert_eq!(
            d.grid_auto_flow,
            GridAutoFlow::Row,
            "the initial flow is `row`"
        );

        let s = applied(&["grid-row: 2 / 4"]);
        assert_eq!(s.grid_row_start, GridLine::Line(2));
        assert_eq!(s.grid_row_end, GridLine::Line(4));
        assert_eq!(
            s.grid_column_start,
            GridLine::Auto,
            "a row says nothing of a column"
        );

        let s = applied(&["grid-column: -1"]);
        assert_eq!(
            s.grid_column_start,
            GridLine::Line(-1),
            "counted back from the end"
        );
        assert_eq!(
            s.grid_column_end,
            GridLine::Auto,
            "the omitted side is `auto`"
        );

        let s = applied(&["grid-row: span 2"]);
        assert_eq!(s.grid_row_start, GridLine::Span(2));
        assert_eq!(s.grid_row_end, GridLine::Auto);

        // A longhand sets its one edge and leaves the other alone.
        let s = applied(&["grid-row-start: 3", "grid-column-end: span 2"]);
        assert_eq!(s.grid_row_start, GridLine::Line(3));
        assert_eq!(s.grid_row_end, GridLine::Auto);
        assert_eq!(s.grid_column_start, GridLine::Auto);
        assert_eq!(s.grid_column_end, GridLine::Span(2));

        // `grid-area` resolves counter-clockwise — row-start, column-start,
        // row-end, column-end — and not the way `margin` runs.
        let s = applied(&["grid-area: 2 / 1 / 4 / 3"]);
        assert_eq!(s.grid_row_start, GridLine::Line(2));
        assert_eq!(s.grid_column_start, GridLine::Line(1));
        assert_eq!(s.grid_row_end, GridLine::Line(4));
        assert_eq!(s.grid_column_end, GridLine::Line(3));
        let s = applied(&["grid-area: 2 / 4"]);
        assert_eq!(s.grid_row_start, GridLine::Line(2));
        assert_eq!(s.grid_column_start, GridLine::Line(4));
        assert_eq!(s.grid_row_end, GridLine::Auto);
        assert_eq!(s.grid_column_end, GridLine::Auto);
        // One value reaches row-start alone; the one value that fills all four
        // is a name, and §8.4 fills them with it.
        let s = applied(&["grid-area: 2"]);
        assert_eq!(s.grid_row_start, GridLine::Line(2));
        assert_eq!(s.grid_column_start, GridLine::Auto);
        assert_eq!(s.grid_row_end, GridLine::Auto);
        assert_eq!(s.grid_column_end, GridLine::Auto);

        // §Grid §8.3's names: a lone name is the first line wearing it — the
        // zero says a name with no number beside it — a name beside an integer
        // the nth of them, in either order, and a `span` may be counted to the
        // nth named line with the integer defaulting to one.
        let s = applied(&["grid-column: main"]);
        assert_eq!(s.grid_column_start, GridLine::Named("main".into(), 0));
        assert_eq!(
            s.grid_column_end,
            GridLine::Named("main".into(), 0),
            "the omitted end repeats the lone name (§8.4)"
        );
        let s = applied(&["grid-column-start: main 2"]);
        assert_eq!(s.grid_column_start, GridLine::Named("main".into(), 2));
        assert_eq!(
            s.grid_column_end,
            GridLine::Auto,
            "a longhand sets its one edge"
        );
        let s = applied(&["grid-row-end: -1 main"]);
        assert_eq!(
            s.grid_row_end,
            GridLine::Named("main".into(), -1),
            "counted back"
        );
        let s = applied(&["grid-row: span main"]);
        assert_eq!(s.grid_row_start, GridLine::NamedSpan("main".into(), 1));
        assert_eq!(s.grid_row_end, GridLine::Auto);
        let s = applied(&["grid-column-start: span 2 main"]);
        assert_eq!(s.grid_column_start, GridLine::NamedSpan("main".into(), 2));
        // A lone name fills all four of `grid-area` with (§8.4), and an omitted
        // end repeats the lone name beside it.
        let s = applied(&["grid-area: main"]);
        assert_eq!(s.grid_row_start, GridLine::Named("main".into(), 0));
        assert_eq!(s.grid_column_start, GridLine::Named("main".into(), 0));
        assert_eq!(s.grid_row_end, GridLine::Named("main".into(), 0));
        assert_eq!(s.grid_column_end, GridLine::Named("main".into(), 0));
        let s = applied(&["grid-area: main / 2"]);
        assert_eq!(s.grid_row_start, GridLine::Named("main".into(), 0));
        assert_eq!(s.grid_column_start, GridLine::Line(2));
        assert_eq!(
            s.grid_row_end,
            GridLine::Named("main".into(), 0),
            "row-end repeats row-start's name"
        );
        assert_eq!(
            s.grid_column_end,
            GridLine::Auto,
            "column-start is no name, so its end is `auto`"
        );

        // `grid-auto-flow`: the axis, and whether holes may be filled back.
        assert_eq!(
            applied(&["grid-auto-flow: column"]).grid_auto_flow,
            GridAutoFlow::Column
        );
        assert_eq!(
            applied(&["grid-auto-flow: dense"]).grid_auto_flow,
            GridAutoFlow::RowDense,
            "a bare `dense` flows along rows"
        );
        assert_eq!(
            applied(&["grid-auto-flow: row dense"]).grid_auto_flow,
            GridAutoFlow::RowDense
        );
        assert_eq!(
            applied(&["grid-auto-flow: column dense"]).grid_auto_flow,
            GridAutoFlow::ColumnDense
        );

        // What is refused: line zero, which is no line; a span of less than one
        // track; a name wearing a keyword the property uses itself — `auto`,
        // `span` — or a bracketed set, which is the template's shape and no
        // placement's; two names where the grammar has one value; a third
        // slash; and a flow of no keyword the grammar has.
        for bad in [
            "grid-row: 0",
            "grid-row: 1 / 0",
            "grid-column: span 0",
            "grid-column: span -2",
            "grid-row: span",
            "grid-column: auto main",
            "grid-row: 0 main",
            "grid-column: main main",
            "grid-column: span auto",
            "grid-column: [main] 2",
            "grid-area: main / main / main / main / main",
            "grid-row: 1 / 2 / 3",
            "grid-auto-flow: sideways",
            "grid-auto-flow: row column",
        ] {
            assert!(!verdict(bad), "`{bad}` must be refused, not half-applied");
        }
        assert!(verdict("grid-row: auto"), "the initial value, written out");
        assert!(
            verdict("grid-area: auto / span 2"),
            "a span on the far side"
        );
    }

    #[test]
    fn supports_declaration_uses_the_same_code() {
        assert!(supports_declaration("display", "grid"));
        assert!(supports_declaration("--x", "anything at all"));
        assert!(supports_declaration("BORDER", "1px SOLID RED"));
        assert!(!supports_declaration("display", "table-column-x"));
        assert!(!supports_declaration("not-a-property", "1px"));
        assert!(!supports_declaration("color", ""));
    }
}
