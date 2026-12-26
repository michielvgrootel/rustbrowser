//! The display list producer: one depth-first walk of the layout tree that
//! flattens each box into paint items, back to front.
//!
//! The ordering rule the whole file serves: item A comes before item B exactly when
//! A paints under B. Siblings are ordered by [`LayoutBox::paint_key`] — the same
//! rule [`LayoutBox::hit_test`] walks backwards through, so what a click answers to
//! and what the painter draws last over that pixel cannot disagree. A box's own
//! paint sits where CSS puts it inside that sequence: after the children that sank
//! behind it on a negative `z-index`, before the ones it is a background for, unless
//! the box forms a stacking context ([`LayoutBox::is_stacking_context`]), in which
//! case its own background leads and only its own negatives follow it.
//!
//! The ring an `outline` draws is the one item outside that agreement. It belongs to the pass a
//! stacking context closes with — step 10 of §CSS21 Appendix E.2 — and so comes after every box of
//! that layer, including boxes a click would put over it. That is not a contradiction: a ring
//! stands outside the border box a click is answered for, and is no part of what the click hits.
//!
//! # What gets emitted
//!
//! background colours, gradients and pictures, borders (per-edge width, style and colour, on
//! the box's radii), outlines (one ring outside the border box, taking no room in the page and
//! drawn at the end of the layer it belongs to), box shadows, the copies a word's `text-shadow`
//! lays under it, group opacity, the plane a `transform` maps, and the `PushClip` / `PopClip`
//! pair that bounds a scroll container's overflow. What a page's propagated background *clears*
//! comes out separately on [`DisplayList::backdrop`], since the frame is cleared to that colour
//! rather than painted with it; what the same background *holds* — a picture, a gradient — leads
//! the list itself, under every box on the page. See `canvas_source`.
//!
//! A replaced box's picture rides along with the box's own paint, drawn into the content
//! box over its background and under its border, sized there by the `object-fit` the box
//! carries and pinned where its `object-position` says: a letterbox is a smaller rect and
//! a crop a smaller `src`, so neither costs a clip to draw. What does is the corner the
//! box is rounded with, and the edge a position shoves a picture past — the one place the
//! walk pushes a `PushClip` for a box that does not `overflow`. The bits come from
//! [`LayoutBox::image`], which layout filled in — the walk has no document to read a `src`
//! out of and no cache to resolve one against. A background picture's bits come from the
//! `backgrounds` map the caller hands the walk, for the same reason: this half has no network
//! either, and a picture still on the wire is a box that paints its colour.
//!
//! Text comes out too, but only through [`display_list_with_glyphs`]: a run needs glyph quads,
//! and those need a font, which is the business of [`frits_layout::Glyphs`] — the measurer's sheet,
//! filled as the walk reaches each word and handed back as [`DisplayList::atlas`]. The plain
//! [`display_list`] is the same walk with the fonts left at home, which is what a list of
//! rectangles ought to cost. Underlines, strikeouts and overlines ride along with the run for the
//! same reason: where a rule sits and how heavy it is come out of the font alongside the glyphs —
//! the page's `text-underline-offset` being folded into that position by the same call — so a walk
//! without a font emits boxes and nothing else. A word's shadows are shaped by that same call and
//! go down just before the run they were cast from, in the order the page listed them reversed —
//! CSS stacks the first-written on top — and a word with no colour of its own is shaped for them as
//! readily as for a cut above it, since `color: transparent` over a written shadow is a word the
//! page shows (§CSS-TEXT-DECOR-3 §4).
//!
//! The list is not the end of the line: [`crate::raster`] walks it in order and blends
//! it into a frame, and that is what makes the ordering above checkable — the `render`
//! example runs a whole page through both, HTML to PNG, so a paint-order or clip
//! regression becomes a picture rather than an argument.
//!
//! # What does not, and why
//!
//! * **Which part of a decoration is skipped.** Its colour, its weight, its shape, the distance it
//!   keeps from its letters and whether it gives way to the ink of those letters are the page's
//!   business, and all five are read: `text-decoration-color`, `-thickness`, `-style`,
//!   `text-underline-offset` and `text-decoration-skip-ink` all reach [`ComputedStyle`]; a rule the
//!   page set no weight for is drawn at the one its own font carries; a rule the page set no distance
//!   for sits where its own font's metric puts it; and a rule the page set no skipping for stops
//!   short of the descenders it would otherwise be drawn through. What the engine settles for the page
//!   is *where* the gaps go — a rule breaks wherever a letter's ink reaches the stripe it is drawn in,
//!   which is a rule of thumb browsers follow rather than a metric any font carries — and `from-font`
//!   remains the only weight that asks the font at all.
//! * **Where a background picture goes, how big a copy of it is, and what each axis does with
//!   those copies** are the page's business, and all three are answered: the walk settles
//!   `background-position` with the same `<position>` arithmetic that pins an `<img>`'s picture,
//!   `background-size` against the area the copies are counted in, and `background-repeat` per
//!   axis — the copies run on past the area, stop at one, have the room between them shared out,
//!   or are scaled to fill it. What is not answered is **which picture** to draw: none is picked
//!   for the device's own pixels, whatever `image-set(…)` may one day offer.
//! * **Which box a background is worked against** is the page's business as well, and both of the
//!   boxes are read: `background-origin` moves the area a picture's copies are counted from — where
//!   its first copy goes, what a percentage of its position is a share of, and how far its tiling
//!   runs — and `background-clip` moves the area it is painted over and cut back to. Each is the
//!   border, padding or content box, the three of them nested, and a background starts the pair
//!   apart: counted from inside the border, painted as far as it goes. The fourth value
//!   `background-clip` has is read too: `text` lays a background out over the box as any other is
//!   and then cuts it to the shape of the letters lying on the box, which the walk can do now that
//!   a list can carry a mask of glyphs and not only a rect — the words below are shaped first, the
//!   background set down inside their shape, at the rung a background owns (§CSS-BG-3 §2.7). What
//!   the cut is made of is the words a page shows rather than every word on the list: a letter comes
//!   back wearing the clip it was reached inside, because the clip an inner scroll port pushes opens
//!   and closes inside the very stretch the cut is read from while the background goes over the whole
//!   of it — left untold, the lines that port rolled out of sight would lend a background their shape
//!   and the page would show ink where it shows nothing (§CSS-BG-3 §3.2).
//! * **How many backgrounds a box has** is the page's doing too, up to the layers a `background`
//!   value lists between its commas. They go down bottom-up — the layer the longhands reach under
//!   the ones written over it — and each is cut to the area *its own* `background-clip` names and
//!   counted from the area its own `background-origin` names, so one picture can be measured in
//!   the content box while the one under it fills the border box (§CSS-BG-3 §2.7, §2.8). The colour is
//!   the one part that does not travel with a layer: CSS gives it to the last of them, under all
//!   of them.
//! * **Table borders.** The layout tree has no table to hang them on yet: `display: table` lays
//!   itself out as a block. What a background is anchored to is read, on the other hand:
//!   `background-attachment` reaches [`ComputedStyle`], a `fixed` picture is counted against the
//!   window rather than the box it sits in, and it is drawn in the frame's own ground so the page
//!   can scroll on without it. That is also what settles a propagated wallpaper against the window
//!   rather than the whole page it covers, so a `cover` picture on a plain `body` grows with the
//!   frame and not with the document. What the walk cannot do is hold a picture still while the
//!   contents of *one box* scroll, the only scroll offset a page carries being the document's:
//!   `local` is read for the value it is and answers as `scroll` does.
//! * **Which ring there is no drawing for.** Every ring a page asks for in a style this engine
//!   knows is drawn where CSS draws it: last in the layer the box belongs to, over that box's own
//!   words and over the children that overflow into its band, and cut by the scroll ports it was
//!   reached inside — a ring carries the clips it is seen through down to that pass, which runs
//!   once they have all closed (§CSS21 Appendix E.2, step 10). What is not drawn is the ring
//!   `outline-style: auto` asks for: the focus ring a user agent keeps for itself, whose shape,
//!   width and colour are nobody's business but the user agent's. The value is refused where the
//!   sheet is read, so a box styled with it wears no ring at all.

use frits_core::color::Color;
use frits_core::geometry::{Pt, Rect, Sz};
use frits_core::layout::{BoxKind, LayoutBox, LayoutTree};
use frits_core::paint::{
    Backgrounds, Clip, DisplayList, GlyphQuad, ImageBits, ImageInstance, MaskQuad, PaintItem,
    TextRun,
};
use frits_core::style::{
    BgAttachment, BgBox, BgImage, BgLayer, BgSize, BorderStyle, ComputedStyle, Corners, ObjectFit,
    ObjectPosition, Visibility,
};
use frits_layout::Glyphs;
use std::sync::Arc;

/// Flatten a laid-out page into the items of one frame, back to front.
///
/// The list covers the whole page rather than the viewport: the compositor
/// translates the layer by [`LayoutTree::scroll`] instead of the producer folding
/// the offset into every rect, and [`DisplayList::visible`] is where viewport
/// culling happens.
///
/// No text and no background pictures: this is the list without a font and without the
/// page's fetched `url()`s, every item of it made of rects and gradients.
/// [`display_list_with_glyphs`] is the same walk with both, and is what a page that wants
/// its words and its wallpapers painted asks for.
pub fn display_list(tree: &LayoutTree) -> DisplayList {
    display_list_with_glyphs(tree, None, &Backgrounds::default())
}

/// [`display_list`], with the glyph sheet `glyphs` will fill as the walk reaches each word
/// and the fetched background pictures `backgrounds` holds.
///
/// The session is the measurer's, so a glyph that has been rasterised before is a lookup and a
/// glyph that has not is one rasterisation: the first frame of a page pays for its alphabet and
/// every frame after it borrows it. What the walk produces is an ordinary list with
/// [`PaintItem::Text`] in it and [`DisplayList::atlas`] pointing at the sheet those quads name.
///
/// `backgrounds` is keyed by [`BgImage::key`] — the address a `url()` wrote
/// and the sheet it was written in, which is all the walk has to look a picture up by. Filling
/// it, and filling it with the *decoded* picture, is whoever fetched: an address that is still
/// on the wire, failed or never asked for leaves the box painting the colour behind it, which is
/// the same answer a box with no background picture has always had.
pub fn display_list_with_glyphs(
    tree: &LayoutTree,
    glyphs: Option<&mut Glyphs<'_>>,
    backgrounds: &Backgrounds,
) -> DisplayList {
    let mut dl = DisplayList::new();
    // The canvas backdrop, which is not an item: the frame is cleared to it before
    // anything paints. A background cut to letters is the one thing that cannot be a frame's
    // clearing, since a frame is cleared to a colour and to nothing else — that colour comes down as
    // an item with letters to stand on and the frame stays clear (§CSS-BG-3 §2.11.1).
    let canvas = canvas_source(&tree.root);
    let canvas_style = canvas.and_then(|b| b.style.as_ref());
    dl.backdrop = match canvas_style {
        Some(style) if style.background_clip.is_text() => Color::TRANSPARENT,
        Some(style) => style.background_color,
        None => Color::TRANSPARENT,
    };
    let layer = Rect::new(
        0.0,
        0.0,
        tree.scroll_extent.w.max(tree.viewport.w),
        tree.scroll_extent.h.max(tree.viewport.h),
    );
    dl.layer = layer;
    // The window the page is seen through, measured from the ground a pinned background stands on:
    // the frame's own corner. The list is written once for a whole page and a scroll costs the
    // raster alone, so what a `fixed` background is carried down the page with is
    // [`PaintItem::PushFixed`] rather than a scroll offset folded into these rects.
    let window = Rect::new(0.0, 0.0, tree.viewport.w, tree.viewport.h);
    // The rest of what that background holds — a picture, a gradient — is not a colour to clear
    // the frame to, so it goes down as the list's first items: under every box, every clip and
    // every group on the page, which is what a canvas is.
    //
    // Cut to letters it cannot: what a propagated background is cut to is the root's words, which
    // are the page's, and the walk has not been through any of them yet. So it waits, and what it
    // comes down as is spliced back to the head of the list afterwards — the head being where a
    // canvas was always going to be.
    let cut = canvas_style.is_some_and(|s| cuts_to_text(s));
    if !cut {
        if let Some(style) = canvas_style {
            paint_canvas(&mut dl, style, layer, window, backgrounds, &[]);
        }
    }
    let head = dl.items.len();
    let mut glyphs = glyphs;
    let mut rings = Rings::default();
    match glyphs.as_deref_mut() {
        Some(sheet) => {
            paint_box(
                &mut dl,
                &tree.root,
                canvas,
                backgrounds,
                window,
                false,
                cut,
                Some(sheet),
                &mut rings,
            );
        }
        None => {
            paint_box(
                &mut dl,
                &tree.root,
                canvas,
                backgrounds,
                window,
                false,
                cut,
                None,
                &mut rings,
            );
        }
    }
    // The page's own layer closes here, rings and all: the root of the tree is not necessarily the
    // box that forms the page's first stacking context, so whatever the walk left uncollected
    // belongs to this one (§CSS21 Appendix E.2, step 10).
    flush_rings(&mut dl, &mut rings);
    if cut {
        if let Some(style) = canvas_style {
            let quads = letters(&dl.items[head..]);
            let mut front = DisplayList::new();
            paint_canvas(&mut front, style, layer, window, backgrounds, &quads);
            dl.items.splice(head..head, front.items);
        }
    }
    // The walk has asked for every glyph the page holds, so the sheet it filled and the count of
    // what it placed can go on the list it just finished.
    dl.glyph_count = glyphs.as_ref().map_or(0, |sheet| sheet.placed());
    if let Some(sheet) = glyphs {
        dl.atlas = sheet.atlas();
    }
    dl
}

/// The box whose background becomes the canvas: the root's own, or the root's first
/// child's — `body` in every tree the box builder makes — when the root has no
/// background of its own (§CSS-BG-3 §2.11). Whichever it is must not paint that
/// background a second time, which is why the box itself is returned rather than
/// just its style.
///
/// A background is a box's own whether it is a colour or a picture, and a picture counts
/// whether or not it has arrived: a `url()` still on the wire is a background the page declared,
/// and the canvas is what answers for it. Only a fully transparent one — no colour and no
/// picture — lets the propagation travel on to the next box, which is how `body`'s wins in the
/// usual page. What travels is all of it: the colour the frame is cleared to, and the picture or
/// gradient [`paint_canvas`] lays over the canvas.
fn canvas_source(root: &LayoutBox) -> Option<&LayoutBox> {
    let owns_one = |b: &LayoutBox| {
        b.style.as_ref().is_some_and(|s| {
            // A stack travels whole, so a box whose bottom layer carries neither colour nor picture
            // and whose only picture sits a layer up still owns the background the canvas is made
            // from (§CSS-BG-3 §2.11).
            s.background_color.a != 0
                || s.background_image.is_some()
                || !s.background_over.is_empty()
        })
    };
    if owns_one(root) {
        Some(root)
    } else {
        root.children.first().filter(|c| owns_one(c))
    }
}

/// The part of a propagated background that is not a colour, laid over the canvas `area` as the
/// list's first items (§CSS-BG-3 §2.11). A gradient covers the canvas as it covers a box; a
/// picture is tiled across it by the same arithmetic a box's wallpaper gets.
///
/// The one difference is the area a copy is counted against. A box hands its wallpaper its padding
/// box to lay out in; the canvas has no padding, no border and no corner, so the copies are
/// counted against the canvas itself — which is why a `cover` wallpaper on a plain `body` grows to
/// the whole page rather than to the window, and why a percentage of `background-position` is a
/// share of the page's own room. `background-attachment: fixed` is the page writing otherwise: the
/// window is then the area the copies are counted against *and* the area they are carried across,
/// so a `cover` wallpaper is the size the frame is and a frame scrolled to the bottom of the page
/// shows the picture it showed at the top — the page below the window showing none of it, which is
/// how a fixed canvas background looks in a browser's own picture of a whole page. Counting the
/// copies out across that area is the raster's business, and it counts every one of them whether
/// the frame reaches that far or not, which is what a page of forty screens and a two-pixel tile
/// pays for.
fn paint_canvas(
    dl: &mut DisplayList,
    style: &ComputedStyle,
    area: Rect,
    window: Rect,
    backgrounds: &Backgrounds,
    quads: &[MaskQuad],
) {
    // A background cut to letters cannot be the colour the frame is cleared to, because a frame is
    // cleared to a colour and to nothing else: the colour comes down as a fill that has letters to
    // stand on, and whoever set the frame clear leaves it alone (§CSS-BG-3 §2.11.1). The canvas is the
    // root's background with no box left to keep it to, so the words it is cut to are the page's own
    // — every one of them, which is all the root's text amounts to.
    if style.background_clip.is_text() && style.background_color.a != 0 {
        dl.push(PaintItem::PushTextClip(quads.to_vec()));
        dl.push(PaintItem::Fill {
            rect: area,
            color: style.background_color,
            radii: Corners::default(),
        });
        dl.push(PaintItem::PopTextClip);
    }
    // The stack goes down bottom-up — the layer every longhand reaches under whatever a
    // `background` value's commas put over it — which is the order a box's own background goes
    // down as well, the canvas being that background with no box left to keep it to
    // (§CSS-BG-3 §2.11, §2.1).
    let bottom = style.background_layer();
    for layer in std::iter::once(&bottom).chain(style.background_over.iter().rev()) {
        // The canvas's own rect, or the window's: `fixed` is the page asking for the second,
        // both as the room the copies are counted in and as the room they are carried across.
        // The question is asked of the layer rather than of the background, since a stack may
        // pin one picture to the window and leave the one under it standing with the page.
        let fixed = matches!(layer.attachment, BgAttachment::Fixed);
        let area = if fixed { window } else { area };
        if area.w <= 0.0 || area.h <= 0.0 {
            continue;
        }
        // The picture this layer holds, if it holds one: a gradient of its own, or a wallpaper the
        // page is holding. A colour is not one — that is the backdrop the layer is cleared to —
        // and an address the page has not got hold of is not here either, which leaves the canvas
        // the same colour it was before backgrounds had pictures.
        let picture = match layer.image.as_ref() {
            Some(BgImage::LinearGradient { angle, stops }) => Some(PaintItem::Gradient {
                rect: area,
                radii: Corners::default(),
                angle: *angle,
                stops: stops.clone(),
            }),
            Some(BgImage::Url { .. }) => background_picture(layer, backgrounds)
                .map(|bits| tiling(layer, area, area, &bits, style.font.size)),
            None => None,
        };
        let Some(picture) = picture else { continue };
        // A pinned canvas background stands on the frame's own ground rather than the page's, which
        // is what carries the same picture down to whatever part of the page the frame has reached.
        // The ground is entered once there is something to stand on it: a page that asked for a
        // picture it never got writes no bracket around nothing, which is the answer the same page
        // gives with no `fixed` on it at all.
        //
        // The letters are bracketed outside that ground, pinned picture or not: the words were placed
        // on the page and the mask of them is read in the page's own coordinates, wherever the
        // picture between the brackets is measured from.
        let cut = layer.clip.is_text();
        if cut {
            dl.push(PaintItem::PushTextClip(quads.to_vec()));
        }
        if fixed {
            dl.push(PaintItem::PushFixed);
        }
        dl.push(picture);
        if fixed {
            dl.push(PaintItem::PopFixed);
        }
        if cut {
            dl.push(PaintItem::PopTextClip);
        }
    }
}

/// One ring waiting for the outline pass of the stacking context it belongs to.
///
/// That pass runs at the end of the context, once every box inside it has been painted, which is
/// later than the box owning the ring was painted (§CSS21 Appendix E.2, step 10). A ring held back
/// that long has to carry what it was drawn under along with it — hence [`Ring::clips`].
struct Ring {
    /// The ring itself, as the item the painter already knows how to draw: a border of the box's
    /// rect grown by the ring's own width and stand-off, which is drawn inward and lands outside
    /// the box. See [`ring_item`].
    item: PaintItem,
    /// Every scroll port open around the box, outermost first. Those clips closed long before the
    /// pass runs, and a ring that arrives here without them would be drawn whole where the port it
    /// was reached inside had already cut it.
    clips: Vec<Clip>,
}

/// What the walk collects on the way down for the outline pass, and spends on the way up.
#[derive(Default)]
struct Rings {
    /// The rings of the context being walked, in the order the walk reached them.
    pending: Vec<Ring>,
    /// The scroll ports open around the box being walked, outermost first — the stack [`paint_list`]
    /// pushes on entering a port and pops on leaving one. A box that hides nothing adds nothing
    /// here, which is why its ring is cut by the same ports its parent's is.
    open: Vec<Clip>,
}

/// Paint one box and everything inside it: the children that sank behind its own
/// background, then its own background, shadows and border, then its children in
/// paint order, bracketed by the clip its `overflow` sets up, then the words it holds,
/// and — the box being a stacking context — the rings its layer collected.
///
/// `negatives_taken` says an ancestor already painted this box's negative layer —
/// true for a box that neither paints nor clips, since it has no background of its
/// own to hide one behind (see [`LayoutBox::negative_layer`]).
///
/// `cut_above` says a box somewhere over this one is cutting its background to letters, and so wants
/// the shape of every word below it whether that word is inked or not — see [`paint_text`].
///
/// `backgrounds` holds the page's fetched background pictures, by [`BgImage::key`].
///
/// `window` is the viewport measured from the frame's own corner — the area a `fixed` background is
/// counted against instead of the box it belongs to, and the one a `cover` has to get over
/// (§CSS-BG-3 §2.5). Every other wallpaper never looks at it.
///
/// `glyphs` is the sheet to shape text into; `None` keeps the walk to rectangles.
///
/// `rings` carries the outline pass down: the rings of the context this box belongs to, and the
/// scroll ports the box is seen through. A box that forms a context closes the pass with its own
/// flush; one that does not leaves its ring to the context above (§CSS21 Appendix E.2, step 10).
#[allow(clippy::too_many_arguments)] // the box, the ground its backgrounds are measured on, and the
                                     // facts the walk hands every box below: the canvas, the
                                     // pictures, whose letters are wanted, the outline pass
fn paint_box(
    dl: &mut DisplayList,
    b: &LayoutBox,
    canvas: Option<&LayoutBox>,
    backgrounds: &Backgrounds,
    window: Rect,
    negatives_taken: bool,
    cut_above: bool,
    mut glyphs: Option<&mut Glyphs<'_>>,
    rings: &mut Rings,
) {
    // Group opacity has to be settled before anything inside is emitted: the
    // element and its descendants composite as one layer, so overlapping children
    // cannot show through one another (§CSS-COLOR-4 §3.3). Zero opacity drops the
    // subtree outright — none of it can reach the screen. A generated box borrows the
    // value from the element it holds content for, and that element has already
    // opened the group: wrapping the same children twice would fade them twice.
    let element = b.is_element();
    let alpha = if element {
        b.style.as_ref().map_or(1.0, |s| s.opacity)
    } else {
        1.0
    };
    if alpha == 0.0 {
        return;
    }
    // A transform's matrix is the one number on the box the painter can at last act on:
    // everything the box paints — the layer that sank behind it, its own background and
    // border, its children, its words and its ring — is drawn into the plane the box was
    // measured in, and the scope that opens here is what carries that plane onto the page
    // (§CSS-TRANSFORM-1 §3). The plane is the box's own number — [`LayoutBox::plane`], its
    // `transform` folded against its `transform-origin` — and the hit test walks the same
    // number back, so the click lands where the ink does.
    let plane = b.plane();
    if let Some(m) = plane {
        dl.push(PaintItem::PushTransform(m));
    }
    if alpha < 1.0 {
        dl.push(PaintItem::PushOpacity(alpha));
    }

    // The canvas backdrop may have come from this box, in which case its colour
    // already cleared the frame and must not be painted a second time.
    let bg_is_canvas = element && canvas.is_some_and(|c| std::ptr::eq(c, b));
    let order = paint_order(b);
    // The negative `z-index` layer is step 3 of §CSS21 Appendix E.2 and this box's own
    // background is step 4, so the layer goes down first — except inside a stacking
    // context, whose own background is step 2 (step 1 for the root element) and leads.
    // The box whose background became the canvas counts as a context here: the backdrop
    // already cleared the frame under everything on it.
    let context = b.is_stacking_context() || bg_is_canvas;
    let below: Vec<&LayoutBox> = if negatives_taken {
        Vec::new()
    } else {
        b.negative_layer()
    };
    // A background cut to letters cannot go down where the box's own paint would put it: the words
    // it is cut to belong to the boxes below this one, and the walk only has them once it has been
    // through them. So the box is walked with its background half held back, the letters are read off
    // what that walk put down, and the background is set between the two — under the box's own border
    // and over anything that sank behind it, which is the rung a background belongs to
    // (§CSS21 Appendix E.2, §CSS-BG-3 §2.7).
    let held = !bg_is_canvas
        && element
        && b.style
            .as_ref()
            .is_some_and(|s| s.visibility == Visibility::Visible && cuts_to_text(s));
    // Whose letters the walk below has to shape whether they are inked or not: this box's, if it is
    // holding a background cut to them, and any box above it that is holding one already.
    let wanted = cut_above || held;
    let mark = dl.items.len();
    if !context {
        paint_list(
            dl,
            b,
            &below,
            canvas,
            backgrounds,
            window,
            false,
            wanted,
            glyphs.as_deref_mut(),
            rings,
        );
    }
    // Where the held background goes: after whatever sank behind the box, or at the head of the
    // box's own paint inside a stacking context, whose background leads its layer instead of
    // following one.
    let at = if context { mark } else { dl.items.len() };

    if let Some(style) = b.style.as_ref() {
        // A text fragment or anonymous wrapper borrows the parent's style for font
        // metrics and generates no background, border or shadow of its own, so it
        // paints nothing here. What it does cost is its own paint under
        // `visibility: hidden`: a descendant that sets `visibility: visible` paints
        // again, so the walk carries on below it either way.
        if element && style.visibility == Visibility::Visible {
            paint_self(dl, b, style, bg_is_canvas, backgrounds, window, held);
            // The ring is not drawn here, only written down: an outline belongs to the pass a
            // stacking context closes with, which sits over every box of that layer — including
            // the ones this box's own words and its later siblings put down. The clips it is seen
            // through are copied along, that pass having no clip of its own to borrow.
            if let Some(item) = ring_item(b, style) {
                rings.pending.push(Ring {
                    item,
                    clips: rings.open.clone(),
                });
            }
        }
    }

    if context {
        paint_list(
            dl,
            b,
            &below,
            canvas,
            backgrounds,
            window,
            false,
            wanted,
            glyphs.as_deref_mut(),
            rings,
        );
    }
    // The content pass holds no negatives: they were settled above, here or by an
    // ancestor that owns this box's layer.
    let content: Vec<&LayoutBox> = order
        .iter()
        .map(|&i| &b.children[i])
        .filter(|c| c.paint_key(Some(b)).z >= 0)
        .collect();
    paint_list(
        dl,
        b,
        &content,
        canvas,
        backgrounds,
        window,
        true,
        wanted,
        glyphs.as_deref_mut(),
        rings,
    );
    // Words come last: inside whatever clip the parent set, after the boxes they sit between,
    // so a letter paints over its own line and under anything stacked above it.
    paint_text(dl, b, glyphs, wanted);
    // The held background goes down now that the letters have been shaped, into the list at the rung
    // the box's own background owns. What is spliced in sits inside whatever group this box opened
    // and whatever clip its parent set, both of which were pushed before `mark` — which is why this
    // reaches back into a finished stretch of the list instead of walking the box a second time, and
    // why a held background cannot leak out of the box that held it.
    if held {
        if let Some(style) = b.style.as_ref() {
            let quads = letters(&dl.items[mark..]);
            let mut back = DisplayList::new();
            paint_backdrop(
                &mut back,
                b,
                style,
                bg_is_canvas,
                backgrounds,
                window,
                &quads,
            );
            dl.items.splice(at..at, back.items);
        }
    }
    // Step 10 of §CSS21 Appendix E.2: the rings this layer collected are drawn over everything the
    // layer holds, which is what puts a parent's ring over the child that overflows into it and a
    // box's ring over the sibling that came after it. A box that forms no layer of its own has
    // nothing to close here — its ring waits for the context above, as the step says it should.
    if context {
        flush_rings(dl, rings);
    }
    if alpha < 1.0 {
        dl.push(PaintItem::PopOpacity);
    }
    if plane.is_some() {
        dl.push(PaintItem::PopTransform);
    }
}

/// Paint a run of boxes inside the clip `b`'s `overflow` sets up. The scroll port
/// bounds what a box contains and nothing else — a clipper's own background and
/// border paint outside it, which is why a clip push follows the box's own paint
/// instead of leading it — and a run with nothing in it pushes no clip at all.
///
/// `taken` says the negative layer of what gets painted here belongs to an ancestor.
/// It only carries for boxes that hide nothing: one that paints or clips owns the
/// negatives inside it.
///
/// `wanted` says the words below are needed for a cut — see [`paint_box`] and [`paint_text`].
///
/// The clip this box sets up is also pushed onto [`Rings::open`], because every ring the run below
/// writes down is seen through it — and is drawn, the outline pass being at the end of the layer,
/// when nothing is open any more.
#[allow(clippy::too_many_arguments)] // the run, the box whose clip it runs inside, and the
                                     // page-wide facts the walk hands every box below: the canvas,
                                     // the pictures, the window, whose letters are wanted
fn paint_list(
    dl: &mut DisplayList,
    b: &LayoutBox,
    list: &[&LayoutBox],
    canvas: Option<&LayoutBox>,
    backgrounds: &Backgrounds,
    window: Rect,
    taken: bool,
    wanted: bool,
    mut glyphs: Option<&mut Glyphs<'_>>,
    rings: &mut Rings,
) {
    if list.is_empty() {
        return;
    }
    let clip = if b.document_root {
        // The raster viewport is the document root's scroll port. A layer-space clip would move
        // away with the page and blank every frame after the first viewport.
        None
    } else {
        b.scroll_port().map(|rect| Clip {
            rect,
            radii: clip_radii(b),
        })
    };
    if let Some(clip) = clip {
        dl.push(PaintItem::PushClip(clip));
        rings.open.push(clip);
    }
    for c in list {
        paint_box(
            dl,
            c,
            canvas,
            backgrounds,
            window,
            taken && c.hides_nothing(),
            wanted,
            glyphs.as_deref_mut(),
            rings,
        );
    }
    if clip.is_some() {
        dl.push(PaintItem::PopClip);
        rings.open.pop();
    }
}

/// The ring round a box, or `None` when its style asks for none.
///
/// An outline goes round the border box and takes no room in the page, which is why it is the
/// border painter handed a rect grown by the ring's own width and stand-off rather than an item of
/// its own: the ring is drawn inward from what it is given, so given the box plus itself it lands
/// exactly outside the box. Its corner is the box's own corner seen from that far out — a rounded
/// box keeps its curve, a square one its corners, which is what growing the radii along with the
/// rect would not have given.
fn ring_item(b: &LayoutBox, style: &ComputedStyle) -> Option<PaintItem> {
    let ring = style.outline()?;
    let stand = ring.width + ring.offset;
    let radii = style.radii.at(style.font.size);
    Some(PaintItem::Border {
        rect: b.rect.outset(stand),
        widths: [ring.width; 4],
        styles: [ring.style; 4],
        colors: [ring.color; 4],
        radii: if radii.any() {
            radii.outset(stand)
        } else {
            radii
        },
    })
}

/// Draw every ring the layer collected, each inside the clips it was seen through, and leave the
/// collection empty for the layer above. The open clips stay where they are: they belong to
/// ancestors, who still have their own rings to draw.
fn flush_rings(dl: &mut DisplayList, rings: &mut Rings) {
    for ring in rings.pending.drain(..) {
        for clip in ring.clips.iter().copied() {
            dl.push(PaintItem::PushClip(clip));
        }
        dl.push(ring.item);
        for _ in 0..ring.clips.len() {
            dl.push(PaintItem::PopClip);
        }
    }
}

/// The words of one text box, shaped into the sheet and pushed as a single run, followed by the
/// decoration rules the font asked for underneath them.
///
/// Only a leaf text box carries text — an inline or block box owns the leaves below it, and the
/// walk reaches each of those on its own — so this is called once per word and never twice for
/// the same letters. The run borrows the box's own colour: an `<em>` inside a paragraph paints in
/// the colour its cascade settled on, not the paragraph's.
///
/// `wanted` says a background above is being cut to letters, which changes what an uninked word is
/// worth: `color: transparent` over a cut background is not a word left out of the page but the whole
/// of the trick the property is written for — the background seen through the shape of the letters.
/// Such a word is still shaped and still goes on the list, since it is the shape that is wanted and
/// not the ink, and a rasteriser that is handed a run with nothing in its colour draws nothing.
fn paint_text(dl: &mut DisplayList, b: &LayoutBox, glyphs: Option<&mut Glyphs<'_>>, wanted: bool) {
    let Some(glyphs) = glyphs else { return };
    if !matches!(b.kind, BoxKind::Text) || b.text.is_none() {
        return;
    }
    // Invisible either way: `visibility: hidden` hides the words and lets descendants bring
    // theirs back (a box below paints again), and it hides them from a cut above as surely as from
    // the frame. A transparent colour keeps its shape where one is wanted — and a shadow of its own
    // is one thing that wants it, since `color: transparent` over `text-shadow: 2px 2px black` is a
    // word the page shows, in its shadow if nowhere else (§CSS-TEXT-DECOR-3 §4).
    let Some(style) = b.style.as_ref() else {
        return;
    };
    let shaped = wanted || !style.text_shadow.is_empty();
    if style.visibility != Visibility::Visible || (style.color.a == 0 && !shaped) {
        return;
    }
    // The line box carries the baseline the fragment was placed on. A box without one was laid
    // out by something that does not shape text, and has no letters to ask about.
    let Some(line) = b.lines.first() else { return };
    let Some(words) = b.text.as_deref() else {
        return;
    };
    let mut quads: Vec<GlyphQuad> = Vec::new();
    let rules = glyphs.run(
        words,
        &style.font,
        style.text_decoration,
        // `auto` is no distance at all: the rule stays where the font's own metric put it. The
        // figure a written distance is measured by is this box's own font — the size these very
        // letters were shaped at — which is why the distance travelled this far rather than being
        // folded at the declaration, whose cascade had only a font half settled to go by.
        style
            .text_underline_offset
            .map(|l| l.off_font(style.font.size))
            .unwrap_or(0.0),
        style.text_decoration_skip_ink,
        line.rect.x,
        line.rect.y + line.baseline,
        &mut quads,
    );
    if quads.is_empty() {
        // Either the sheet is full or the font has no face for these characters. Both cost the
        // letters and not the page: the list keeps its order either way, and a rule alone over
        // no letters at all is not a decoration but a scratch on the page.
        return;
    }
    // A shadow lies under the words that cast it, so it goes down first; and a list of them goes down
    // last-written-first, because CSS stacks the first of them on top of the rest (§CSS-TEXT-DECOR-3
    // §4). The quads are the run's own moved to where the shadow sits — the same letters, elsewhere
    // — so a shadow cannot drift away from the word it was cast from, and they are not words: a shadow
    // counts no characters. What takes none is the rule under a word: the property reaches text *and*
    // text decorations, and the engine stops at the text.
    //
    // The three distances are weighed here, off this box's own font — the size these very letters are
    // shaped at — rather than where the page wrote them, whose cascade had only a font half settled to
    // go by. For a shadow that came down from a block above there is nothing left to weigh: the entry
    // arrived as the distance that block measured its `.1em` to (§CSS-TEXT-DECOR-3 §4, "three
    // absolute lengths"), and a copy of the smaller words below sits just as far from them as it
    // sat from the words that wrote it. A softening that only turns negative once the font is
    // settled — a `calc()` the grammar could not see the sign of — softens nothing, which the
    // rasteriser already reads the same way.
    for shadow in style.text_shadow.iter().rev() {
        let (dx, dy) = (
            shadow.x.off_font(style.font.size),
            shadow.y.off_font(style.font.size),
        );
        let blur = shadow.blur.off_font(style.font.size).max(0.0);
        let quads = quads
            .iter()
            .map(|q| GlyphQuad {
                dst: Rect::new(q.dst.x + dx, q.dst.y + dy, q.dst.w, q.dst.h),
                src: q.src,
            })
            .collect();
        dl.push(PaintItem::TextShadow {
            color: shadow.color,
            blur,
            quads,
        });
    }
    dl.push(PaintItem::Text(TextRun {
        color: style.color,
        quads,
        chars: words.chars().count(),
    }));
    // A decoration paints with, and over, the text it belongs to (§CSS-TEXT-DECOR-4 §3.1). Where
    // it sits — the font's own position, the page's `text-underline-offset` already added to it —
    // and how thick its font would have it came out of the shaping above; what it looks like came
    // from the page, except in the two places the page may ask for what the font has:
    // `currentColor`, which is the text's own colour, and `auto`, which is the weight this same
    // shaping just measured. There can be more `Line`s here than there are rules: a rule the
    // letters interrupted arrives as the pieces that are left, and each is drawn like any other.
    let color = style.text_decoration_color.unwrap_or(style.color);
    for rule in rules {
        dl.push(PaintItem::Line {
            from: (rule.x, rule.y),
            to: (rule.x + rule.w, rule.y),
            width: style
                .text_decoration_thickness
                .map(|l| l.off_font(style.font.size))
                .unwrap_or(rule.thickness),
            color,
            style: style.text_decoration_style,
        });
    }
}

/// Whether any part of a background has to be cut to letters, and so whether the walk has to collect
/// the words under a box before it can lay that background down (§CSS-BG-3 §2.7). The colour rides
/// on the layer every longhand reaches, which is why that layer's clip is the first one asked.
fn cuts_to_text(style: &ComputedStyle) -> bool {
    style.background_clip.is_text()
        || style
            .background_over
            .iter()
            .any(|layer| layer.clip.is_text())
}

/// The letters a stretch of the list paints, in the order the walk reached them: what a background
/// cut to `text` is cut to. A decoration rule is not a letter, and neither is a word the walk turned
/// into no item at all — hidden, colourless, or shaped by a page with no font to shape with — so this
/// is the list of words the page actually shows, which is the only one a cut can be made from.
///
/// Each letter comes back with the clip it was reached inside, which is what the cut has to be told
/// and the one thing the stretch cannot show on its own: a background is spliced *over* the stretch it
/// is cut to, so the clip a paragraph's own scroll port pushes between the two is gone by the time the
/// background goes down, and the lines the port rolled away would lend their shape for nothing. A clip
/// the walk had already opened before the stretch began needs no telling — it is still open when the
/// background is drawn and the raster honours it — so only the clips opened inside are carried, and
/// those nested in one another are intersected the way the raster intersects them (§CSS-BG-3 §3.2).
fn letters(items: &[PaintItem]) -> Vec<MaskQuad> {
    let mut out = Vec::new();
    let mut clips: Vec<Rect> = Vec::new();
    for item in items {
        match item {
            PaintItem::PushClip(c) => {
                // What a word is seen through is the clips nested around it intersected, because that
                // is what the raster cuts it by. One that leaves nothing behind leaves the words inside
                // it nothing to lend, and an empty rect says so for good: nothing intersects an empty
                // rect, so a clip opened inside a fully clipped one hides its words just as hard.
                let rect = match clips.last() {
                    Some(seen) if !seen.is_empty() => seen.intersect(&c.rect).unwrap_or(Rect::ZERO),
                    Some(_) => Rect::ZERO,
                    None => c.rect,
                };
                clips.push(rect);
            }
            PaintItem::PopClip => {
                clips.pop();
            }
            PaintItem::Text(run) => {
                let clip = clips.last().copied();
                out.extend(run.quads.iter().map(|q| MaskQuad { quad: *q, clip }));
            }
            _ => {}
        }
    }
    out
}

/// The background half of a box's own paint, back to front: the shadows the background is cast from,
/// the colour, and then the stack of pictures bottom-up. The border, the inset shadows and the ring
/// are the half beside it, in [`paint_self`].
///
/// `quads` are the letters lying over the box, and only a layer whose `background-clip` is `text`
/// asks for them: such a layer is laid out over the box as any other is — a gradient runs the box's
/// width, a tiling counts its copies in the box — and is cut to the words afterwards, which is the
/// whole of what the property turns out to want of a painter that can already cut to a rect
/// (§CSS-BG-3 §2.7). The colour is part of the background and so takes the same cut when it is the
/// bottom layer that was given it; the border, the shadows and the ring are not a background and take
/// none, whichever way the page cut one.
///
/// `bg_is_canvas` marks the box whose background became the canvas: it keeps none of it. The colour
/// cleared the frame before this walk started and [`paint_canvas`] laid whatever picture or gradient
/// the background held over it, so painting either here again would put the same wallpaper on the
/// page twice, once to the canvas's size and once to the box's.
///
/// `window` is the viewport measured from the frame's own corner, which is what a `fixed` background
/// is measured against instead of this box (§CSS-BG-3 §2.5).
fn paint_backdrop(
    dl: &mut DisplayList,
    b: &LayoutBox,
    style: &ComputedStyle,
    bg_is_canvas: bool,
    backgrounds: &Backgrounds,
    window: Rect,
    quads: &[MaskQuad],
) {
    let radii = style.radii.at(style.font.size);
    // Which of the box's three areas the background is painted over and cut back to is the page's
    // doing (`background-clip`); the border, the shadows and the ring round it are asked of the box
    // itself, whatever the background was cut to.
    let (paper, paper_radii) = bg_box(b, style, style.background_clip);
    // An outset shadow sits under the background it is cast from, and is not part of it: a page that
    // cuts its background to letters keeps the shadow the same box cast (§CSS-BG-3 §6.1).
    for shadow in style.box_shadow.iter().filter(|s| !s.inset) {
        dl.push(PaintItem::Shadow {
            rect: b.rect,
            radii,
            // The four distances are weighed here, off this box's own settled font — the size its
            // border and background are drawn at — rather than where the page wrote them, whose
            // cascade had only a font half settled to go by. A softening that only turns negative
            // once the font is settled softens nothing, which the rasteriser already reads the
            // same way.
            shadow: shadow.off_font(style.font.size),
        });
    }
    if !bg_is_canvas && style.background_color.a != 0 {
        let cut = style.background_clip.is_text();
        if cut {
            dl.push(PaintItem::PushTextClip(quads.to_vec()));
        }
        dl.push(PaintItem::Fill {
            rect: paper,
            color: style.background_color,
            radii: paper_radii,
        });
        if cut {
            dl.push(PaintItem::PopTextClip);
        }
    }
    // Both kinds of background picture take the same rung of the ladder — they *are* the
    // background, so they cover the colour and are covered by the border — and both belong to the
    // canvas rather than to this box when the box is the one the canvas came from. A picture the
    // page has not got hold of yet (on the wire, refused, never asked for) is not here, and the
    // box paints the colour behind it as it always has.
    if !bg_is_canvas {
        // A background is a stack and it goes down bottom-up: the layer every longhand reaches,
        // then whatever a `background` value's commas stacked over it — which the style carries
        // topmost first, so the walk takes it backwards and the picture underneath gets laid
        // first (§CSS-BG-3 §2.1). Each layer brings its own boxes with it, which is how one page
        // can count a wallpaper from the content box and paint it to the border box while the
        // picture under it is neither, and can cut one layer to letters while the one under it
        // keeps its edges.
        let bottom = style.background_layer();
        for layer in std::iter::once(&bottom).chain(style.background_over.iter().rev()) {
            paint_layer(dl, b, style, layer, backgrounds, window, quads);
        }
    }
}

/// What a box paints with its own paint, back to front: the background half (see
/// [`paint_backdrop`]), inset shadows, the picture of a replaced box and the border. Children, text
/// and the ring are the caller's business.
///
/// `bg_is_canvas` marks the box whose background became the canvas: it keeps none of it. The
/// colour cleared the frame before this walk started and [`paint_canvas`] laid whatever picture or
/// gradient the background held over it, so painting either here again would put the same
/// wallpaper on the page twice, once to the canvas's size and once to the box's.
///
/// `window` is the viewport measured from the frame's own corner, which is what a `fixed`
/// background is measured against instead of this box (§CSS-BG-3 §2.5).
fn paint_self(
    dl: &mut DisplayList,
    b: &LayoutBox,
    style: &ComputedStyle,
    bg_is_canvas: bool,
    backgrounds: &Backgrounds,
    window: Rect,
    held: bool,
) {
    let radii = style.radii.at(style.font.size);
    // The background half of the box's own paint. A box that cuts one of its layers to letters
    // cannot have it laid down here: the words the cut is made from belong to the boxes below this
    // one, and the walk has not been through them yet. `held` says the caller has that half, read
    // the words out of what the walk produced, and set the background down clipped to them where
    // this would have put it — see [`paint_box`].
    if !held {
        paint_backdrop(dl, b, style, bg_is_canvas, backgrounds, window, &[]);
    }
    // An inset shadow is clipped to the padding box, so it lands over the background and under the
    // border that covers the same edge (§CSS-BG-3 §6.1). The outset ones belong to the background
    // half above, being under it, and so travel with it when it is held.
    for shadow in style.box_shadow.iter().filter(|s| s.inset) {
        dl.push(PaintItem::Shadow {
            rect: b.rect,
            radii,
            // Weighed the same way as the outset ones above — same box, same font.
            shadow: shadow.off_font(style.font.size),
        });
    }
    // A replaced box draws its picture into the content box — over the background it was
    // given, under the border that covers the same edge. Where the picture's ratio and the
    // box's disagree, `object-fit` decides which of them gives way (§CSS-IMAGES-3 §4.5):
    // `fill`, the initial value, stretches the picture to the box, and the four fits that
    // keep the picture's ratio trade either the box's spare room or the picture's spare
    // pixels. `object-position` then says where in the box what survives of it lands.
    //
    // A picture is the box's content, and content does not outlive the box fitted for it:
    // the corner the box is rounded with cuts it, and so does the edge a position can
    // shove it past. Both are the same clip, and it is only asked for when there is
    // something to cut — see [`picture_clip`].
    if let Some(bits) = b.image.as_ref() {
        let (rect, src) = fit_picture(
            style.object_fit,
            style.object_position,
            b.content(),
            bits,
            style.font.size,
        );
        match picture_clip(b, style, rect) {
            Some(clip) => {
                dl.push(PaintItem::PushClip(clip));
                dl.push(PaintItem::Image(ImageInstance {
                    rect,
                    bits: bits.clone(),
                    src,
                    tint: bits.current_color.as_ref().map(|_| style.color),
                }));
                dl.push(PaintItem::PopClip);
            }
            None => dl.push(PaintItem::Image(ImageInstance {
                rect,
                bits: bits.clone(),
                src,
                tint: bits.current_color.as_ref().map(|_| style.color),
            })),
        }
    }
    // The border a box of a collapsing table draws is the one the layout settled for it — half of a
    // line its neighbour may have won, in that neighbour's style and colour — and not the one the
    // box's own sheet wrote, which would draw over the room its neighbour was given (§17.6.2).
    let (widths, styles, colors) = match b.used_borders {
        Some(used) => (used.widths, used.styles, used.colors),
        None => (
            painted_widths(style),
            style.border_styles,
            style.border_colors,
        ),
    };
    if widths.iter().any(|w| *w > 0.0) {
        dl.push(PaintItem::Border {
            rect: b.rect,
            widths,
            styles,
            colors,
            radii,
        });
    }
    // An outline is not drawn here. It waits for the pass a stacking context closes with, which
    // the caller collects — see [`ring_item`] and [`paint_box`].
}

/// One layer of a box's background — its gradient or its wallpaper — laid over the box and cut back
/// to the area that layer names (§CSS-BG-3 §2.7).
///
/// Which area that is comes out of the layer and not out of the box, because a stack is free to
/// give each of its layers a different `background-clip` to paint to and a different
/// `background-origin` to be counted from. The border, the shadows and the ring round the box are
/// asked of the box whatever any of the layers was cut to — see [`paint_self`].
///
/// A `fixed` gradient is drawn the size of the window and the box keeps the slice of it that lands
/// inside — which costs a clip, the one thing a wallpaper of this kind is not asked for otherwise:
/// the item knows the one rect it fills, so the part of the window the box may not claim has to be
/// cut away rather than left standing on its neighbours.
fn paint_layer(
    dl: &mut DisplayList,
    b: &LayoutBox,
    style: &ComputedStyle,
    layer: &BgLayer,
    backgrounds: &Backgrounds,
    window: Rect,
    quads: &[MaskQuad],
) {
    let (paper, paper_radii) = bg_box(b, style, layer.clip);
    // A layer cut to letters is bracketed by the letters, outside whatever else this layer asks the
    // raster to cut by: the two are both in force and one costs the other nothing. A box with no
    // words under it still gets the bracket, and nothing gets through it — which is what cutting a
    // background to no letters means. A layer with no picture writes no bracket at all, since there
    // is nothing between it and the next layer to cut.
    let cut = layer.clip.is_text() && layer.image.is_some();
    if cut {
        dl.push(PaintItem::PushTextClip(quads.to_vec()));
    }
    match layer.image.as_ref() {
        Some(BgImage::LinearGradient { angle, stops }) => {
            if matches!(layer.attachment, BgAttachment::Fixed) {
                // The clip is the box's and stands on the page; only the gradient is drawn from
                // the frame's own corner. Nesting the two is what keeps a scrolled frame showing
                // the box where layout put it and the window's colours where the frame reaches.
                dl.push(PaintItem::PushClip(Clip {
                    rect: paper,
                    radii: paper_radii,
                }));
                dl.push(PaintItem::PushFixed);
                dl.push(PaintItem::Gradient {
                    rect: window,
                    radii: Corners::default(),
                    angle: *angle,
                    stops: stops.clone(),
                });
                dl.push(PaintItem::PopFixed);
                dl.push(PaintItem::PopClip);
            } else {
                dl.push(PaintItem::Gradient {
                    rect: paper,
                    radii: paper_radii,
                    angle: *angle,
                    stops: stops.clone(),
                });
            }
        }
        Some(BgImage::Url { .. }) => {
            if let Some(bits) = background_picture(layer, backgrounds) {
                paint_tiling(dl, b, style, layer, &bits, window);
            }
        }
        // A layer with no picture paints nothing and lets the layers below it through, so
        // `background: none, url(a.png)` is a wallpaper one layer down and not no wallpaper.
        None => {}
    }
    if cut {
        dl.push(PaintItem::PopTextClip);
    }
}

/// The picture one layer's `url(…)` names, when the page is holding it.
///
/// Looked up by [`BgImage::key`] — the address as the sheet wrote it, and the sheet — because
/// that is the whole of what this walk can see. Joining the pair into a real address, and
/// fetching what comes out, is whoever owns the network's business; this half only asks
/// whether the picture is here.
fn background_picture(layer: &BgLayer, backgrounds: &Backgrounds) -> Option<Arc<ImageBits>> {
    let key = layer.image.as_ref()?.key()?;
    backgrounds.get(&key).cloned()
}

/// The picture behind a box, laid out over it the way CSS tiling lays one out (§CSS-BG-3
/// §2.4, §2.9): copies of the picture at the size `background-size` asks for — its own pixels
/// until a page says otherwise — side by side and stacked, the first one put where
/// `background-position` puts it inside the area it is counted from — the padding box to start
/// with, not the border box the colour fills — and the rest of them hung off that at the size's
/// own stride, which is why a position moves the whole pattern rather than just its leading copy,
/// and why a size moves it the same way. The copies go across the area the clip names, into the
/// border's own band if the picture reaches that far, because the initial `background-clip` is
/// `border-box` and the colour above which it paints fills the same rect.
///
/// What each axis then does with those copies is `background-repeat`'s, and it travels to the
/// raster as the style wrote it: [`PaintItem::Tile`] is handed the painting area, the positioning
/// area, the size and the two axes, and whoever paints counts the copies from them. A copy the area
/// has no room for is cut at the area's edge rather than squashed to it, and an axis that fills its
/// area instead of running past it counts its copies against the positioning area and stops there,
/// which is why both rects travel. What the walk does add is the clip a rounded corner asks for —
/// tiling cannot cut itself to a curve, and a wallpaper that ran past its box's corner is a
/// wallpaper on its neighbour.
///
/// Which area the copies are counted against and which they are painted over are the page's, and
/// not the same one to start with: `background-origin` moves the first off the padding box and
/// `background-clip` moves the second off the border box, each of them to the border, padding or
/// content box. The pattern is clipped to the area it is painted over, and counted from the area it
/// is measured in, so the two can be asked apart (§CSS-BG-3 §2.7, §2.8).
///
/// `background-attachment: fixed` changes which area the copies are counted against without
/// changing which one they are painted over: the window takes the padding box's place, so a `cover`
/// gets over the window, a percentage is a share of the window's leftover room, and the first copy
/// stands where the position puts it inside the window — while the copies are still carried across
/// this box and cut at its edges. The pattern is then drawn in the frame's own ground —
/// [`PaintItem::PushFixed`] — which is what lets a page scroll under a picture and move the box
/// across it rather than the picture along with the box. The cutting stays with the page: the clip
/// that holds the picture to its box stands outside that ground, so the box moves and the part of
/// the pattern it is shown through moves with it.
fn paint_tiling(
    dl: &mut DisplayList,
    b: &LayoutBox,
    style: &ComputedStyle,
    layer: &BgLayer,
    bits: &Arc<ImageBits>,
    window: Rect,
) {
    // The painting area is what the layer's `background-clip` names and the positioning area what
    // its `background-origin` does; a background starts the pair on the border box and the padding
    // box respectively, which is why the two are asked separately rather than one serving both.
    let (area, area_radii) = bg_box(b, style, layer.clip);
    let (mut pad, _) = bg_box(b, style, layer.origin);
    if area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    // The distances a percentage is a share of are the room the area leaves over once the
    // picture is laid down in it, which is what [`PositionAxis::place`] already settles for
    // `object-position`. `fixed` asks the same questions of the window instead and gets the same
    // answers back — about a different room, and no box's room at all, which is why it leaves
    // `background-origin` out of the counting while keeping the box's own area to be painted
    // over and cut to (§CSS-BG-3 §2.8).
    if matches!(layer.attachment, BgAttachment::Fixed) {
        pad = window;
    }
    let tile = tiling(layer, area, pad, bits, style.font.size);
    // Two scopes, and deliberately nested rather than merged: the corner cuts the page's own way,
    // since the box stands where layout put it, and only the picture inside that cut is drawn from
    // the frame's corner. A pinned layer therefore costs the clip every time, rounded box or not:
    // the item's own rect is the box as the list wrote it, so a pinned layer drawn without one has
    // the frame's ground handed to that rect as well, and a page that has scrolled leaves its
    // background standing where its box used to be.
    let fixed = matches!(layer.attachment, BgAttachment::Fixed);
    let rounded = area_radii.any();
    if fixed || rounded {
        dl.push(PaintItem::PushClip(Clip {
            rect: area,
            radii: area_radii,
        }));
    }
    if fixed {
        dl.push(PaintItem::PushFixed);
    }
    dl.push(tile);
    if fixed {
        dl.push(PaintItem::PopFixed);
    }
    if fixed || rounded {
        dl.push(PaintItem::PopClip);
    }
}

/// The one item a background picture becomes, over the painting area `area` and counted against
/// the positioning area `pad` — the two the page names, `background-clip` the first and
/// `background-origin` the second, and both the canvas for a propagated background, which is the
/// only reason the pair is passed rather than derived here.
///
/// The copies hang off the first one, so the size is settled before the origin and the position
/// is placed against it: [`bg_size`] answers how big a copy is, and what a percentage of
/// `background-position` is a share of is the room that copy leaves over inside `pad` rather than
/// `pad`'s whole side — which is what [`PositionAxis::place`] already settles for an `<img>`'s
/// `object-position`.
///
/// `font` is the size the box the background belongs to wears, which is what measures an `em`
/// written on either the position or the size. The painter is the first place that has it: the
/// cascade applies a declaration before it has settled the font of the element that declaration
/// stands on.
fn tiling(layer: &BgLayer, area: Rect, pad: Rect, bits: &Arc<ImageBits>, font: f32) -> PaintItem {
    let size = bg_size(layer.size, pad, bits, font);
    let pos = layer.position;
    PaintItem::Tile {
        area,
        pad,
        bits: bits.clone(),
        origin: Pt {
            x: pos.x.place(pad.x, pad.w, size.w, font),
            y: pos.y.place(pad.y, pad.h, size.h, font),
        },
        size,
        repeat: layer.repeat,
    }
}

/// How big one copy of a background picture is drawn (§CSS-BG-3 §2.9), given the positioning
/// area `area` the copies go over and the picture's own pixels. The answer is also the grid's
/// stride, which is why a size moves the whole pattern the way a position does.
///
/// A percentage is a share of that area's own side — the plain kind of percentage, measured
/// against the box rather than against the room left over — so [`AxisOffset::at`] is asked the
/// same question with a different reference each time, `font` answering it for an `em` written
/// where a size was. What cannot be answered without the picture is the `auto` axis: a page that
/// gives one side and `auto` the other wants the picture's own ratio kept, and that ratio is only
/// in the decoded file.
///
/// `cover` and `contain` are that ratio asked the way [`fit_picture`] asks it — the scale a
/// texel is worth — but for a copy's size rather than for the part of a box a copy covers: a
/// wallpaper is never cropped to its box, it is tiled out from whatever size it was scaled to.
/// A picture with no pixels has no ratio and no size, and a copy of it paints nothing either
/// way, which is what lets the divisions below go unworried.
fn bg_size(size: BgSize, area: Rect, bits: &ImageBits, font: f32) -> Sz {
    let (pw, ph) = (bits.width as f32, bits.height as f32);
    if pw <= 0.0 || ph <= 0.0 {
        return Sz::ZERO;
    }
    let (fit_w, fit_h) = (area.w / pw, area.h / ph);
    match size {
        BgSize::Auto => Sz::new(pw, ph),
        BgSize::Fit(fit) => {
            // `cover` takes the scale that gets a copy over all of the area, `contain` the one
            // that keeps it inside — and only those two of `object-fit`'s five words reach a
            // `background-size`, which has no box to fill and nothing to crop against.
            let scale = if fit == ObjectFit::Cover {
                fit_w.max(fit_h)
            } else {
                fit_w.min(fit_h)
            };
            Sz::new(pw * scale, ph * scale)
        }
        BgSize::Sides { w, h } => {
            match (w.map(|o| o.at(area.w, font)), h.map(|o| o.at(area.h, font))) {
                (Some(w), Some(h)) => Sz::new(w, h),
                // One side and the picture's own ratio off it, which is the same trade the
                // `Fit` arm makes with both sides left to the ratio.
                (Some(w), None) => Sz::new(w, w * ph / pw),
                (None, Some(h)) => Sz::new(h * pw / ph, h),
                (None, None) => Sz::new(pw, ph),
            }
        }
    }
}

/// Where a picture goes inside the box layout gave it (§CSS-IMAGES-3 §4.5).
///
/// The pair it hands back is the part of the content box the picture covers and the
/// part of the picture that survives the fit, in texels; the rasteriser samples the
/// second into the first. That is why neither a letterbox nor a crop needs a clip to
/// be drawn — the room the picture does not cover is simply not in `rect`, and the
/// pixels the box cannot show are simply not in `src`. `Fill` hands back the whole of
/// each, which is the picture pulled to the box's own ratio.
///
/// The fit decides how big the picture is drawn; `pos` is where that lands along each
/// axis, and the two are deliberately independent — `object-position: bottom` means the
/// same thing to a letterboxed `contain` and to a cropped `cover`, and asking the fit
/// about it would mean answering it five times over.
fn fit_picture(
    fit: ObjectFit,
    pos: ObjectPosition,
    into: Rect,
    bits: &ImageBits,
    font: f32,
) -> (Rect, Rect) {
    let (pw, ph) = (bits.width as f32, bits.height as f32);
    let whole = Rect::new(0.0, 0.0, pw, ph);
    // Nothing to fit, either because there is no picture or because the box has no
    // room: an empty `rect` asks for an empty blit, which is what the raster makes of it.
    if pw <= 0.0 || ph <= 0.0 || into.w <= 0.0 || into.h <= 0.0 {
        return (into, whole);
    }
    if fit == ObjectFit::Fill {
        return (into, whole);
    }
    // The one number a fit that keeps the picture's ratio is decided by: how much a
    // texel is worth. `contain` takes the scale that keeps the picture inside the box
    // and `cover` the one that gets it over all of the box; `none` says a texel is a
    // pixel and `scale-down` refuses the upscale that would otherwise follow.
    let (fit_w, fit_h) = (into.w / pw, into.h / ph);
    let scale = match fit {
        ObjectFit::Contain => fit_w.min(fit_h),
        ObjectFit::Cover => fit_w.max(fit_h),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => fit_w.min(fit_h).min(1.0),
        ObjectFit::Fill => 1.0, // answered above, before any of this arithmetic
    };
    // Then each axis settles for itself, because a picture wider than its box and
    // taller than its box are two different trades — and two different positions too,
    // which is why `left` and `bottom` are not the same decision made twice.
    let (dw, dh) = (pw * scale, ph * scale);
    let (x, w, sx, sw) = fit_axis(
        pos.x.place(into.x, into.w, dw, font),
        into.x,
        into.w,
        dw,
        pw,
    );
    let (y, h, sy, sh) = fit_axis(
        pos.y.place(into.y, into.h, dh, font),
        into.y,
        into.h,
        dh,
        ph,
    );
    (Rect::new(x, y, w, h), Rect::new(sx, sy, sw, sh))
}

/// One axis of [`fit_picture`]: a picture `drawn` wide out of `full` texels, let in at
/// `start` inside a box running from `at` for `span`. A picture no wider than its box is
/// kept whole and sits where the position put it; one wider than it covers all the box
/// and loses the texels that fall outside, at whichever end the position put them — the
/// ends rather than the middle being the difference between `left` and `center`.
fn fit_axis(start: f32, at: f32, span: f32, drawn: f32, full: f32) -> (f32, f32, f32, f32) {
    if drawn <= span {
        return (start, drawn, 0.0, full);
    }
    // A texel is `drawn / full` CSS pixels wide, so the room the box gives the picture
    // is this many of them, and the ones before it are those it slid past on the way.
    let (from, to) = (start.max(at), (start + drawn).min(at + span));
    let shown = (to - from).max(0.0);
    (
        from,
        shown,
        (from - start) * full / drawn,
        shown * full / drawn,
    )
}

/// Border widths as they actually paint, in CSS order (top, right, bottom, left):
/// `border-style: none | hidden` computes the used width to zero (§CSS-BG-3
/// §3.3), so a box that declares widths without a style draws nothing at all.
fn painted_widths(style: &ComputedStyle) -> [f32; 4] {
    let w = style.border_widths.at(style.font.size);
    let mut widths = [w.top, w.right, w.bottom, w.left];
    for (width, edge) in widths.iter_mut().zip(style.border_styles) {
        if matches!(edge, BorderStyle::None | BorderStyle::Hidden) {
            *width = 0.0;
        }
    }
    widths
}

/// How far outside its box a picture may land before the walk reaches for a clip. The
/// rect a fit hands back is the arithmetic of scales and halves, so a picture can come to
/// rest a hair off its box from rounding alone; that is not a picture whose box has run
/// out of room, and a mask is not free to draw.
const SPILL: f32 = 0.1;

/// Whether a picture needs clipping to its box, and what that clip would be: the content
/// box it was fitted into, rounded by whatever is left of the box's corners by the time
/// they reach the picture (§CSS-IMAGES-3 §4.5).
///
/// `None` — no clip, no mask — is the common answer, and the walk would hand nearly every
/// picture on the page one if it did not ask: `fill` hands back exactly the box it was
/// given, and a centred `cover` all but. What does ask is a box with a rounded corner,
/// which cuts the picture with that corner whether the picture wanted it or not, and an
/// `object-position` far enough past an edge to put the picture in the neighbour's room.
fn picture_clip(b: &LayoutBox, style: &ComputedStyle, drawn: Rect) -> Option<Clip> {
    let into = b.content();
    let radii = picture_radii(b, style);
    let inside = drawn.x >= into.x - SPILL
        && drawn.y >= into.y - SPILL
        && drawn.right() <= into.right() + SPILL
        && drawn.bottom() <= into.bottom() + SPILL;
    if !radii.any() && inside {
        return None;
    }
    Some(Clip { rect: into, radii })
}

/// The area of the box one of the two background boxes names, and the corner that area is cut
/// with (§CSS-BG-3 §2.7, §4.1).
///
/// The three are nested, each one eaten by whatever edge stands outside it: the border box is the
/// rect layout drew, the padding box the rect inside the border — the `border` field layout leaves
/// behind — and the content box that again inside the padding. A radius is written on the outer
/// box and shrinks by those same edges on its way in, which is what [`clip_radii`] and
/// [`picture_radii`] settle for the two areas the box keeps inside itself.
///
/// Both properties are asked of the box even of a `fixed` background, whose picture is counted
/// against the window: what `fixed` gives up is the room the copies are measured in, not the
/// part of the box it is allowed to paint over.
fn bg_box(b: &LayoutBox, style: &ComputedStyle, which: BgBox) -> (Rect, Corners) {
    match which {
        // `text` keeps the border box, which is the rect a background is painted to when nothing has
        // said otherwise: cut to letters a background still has to be *laid out* somewhere, since a
        // gradient wants a box to run across and a tiling a box to count its copies over. The
        // cutting itself names no rect and is not this function's to answer — that is the work of
        // [`paint_layer`], which is where the glyphs go in.
        BgBox::BorderBox | BgBox::Text => (b.rect, style.radii.at(style.font.size)),
        BgBox::PaddingBox => (b.border, clip_radii(b)),
        BgBox::ContentBox => (b.content(), picture_radii(b, style)),
    }
}

/// The corner a replaced box's picture is cut to: the box's own radii seen from the
/// content edge, which is as far in as the picture is allowed to go. Everything between
/// the two — the border and the padding, whose widths only layout has settled — eats into
/// the curve before the picture arrives (§CSS-BG-3 §4.2). The two rects layout left
/// behind say how far that is, which spares the walk resolving a single length of its own.
fn picture_radii(b: &LayoutBox, style: &ComputedStyle) -> Corners {
    let (frame, into) = (b.rect, b.content());
    inner_radii(
        style.radii.at(style.font.size),
        [
            into.y - frame.y,
            frame.right() - into.right(),
            frame.bottom() - into.bottom(),
            into.x - frame.x,
        ],
    )
}

/// Radii as they cut something `inset` inside the box they are written on: a radius
/// shrinks by the edges in front of it before it reaches what is being cut, and one the
/// edges have entirely eaten goes square rather than concave (§CSS-BG-3 §4.2). `inset` is
/// [top, right, bottom, left]. Frits keeps circular radii, so a corner takes the wider of
/// the two edges it sits on.
fn inner_radii(corners: Corners, inset: [f32; 4]) -> Corners {
    let edge =
        |radius: f32, horizontal: f32, vertical: f32| (radius - horizontal.max(vertical)).max(0.0);
    Corners {
        tl: edge(corners.tl, inset[3], inset[0]),
        tr: edge(corners.tr, inset[1], inset[0]),
        br: edge(corners.br, inset[1], inset[2]),
        bl: edge(corners.bl, inset[3], inset[2]),
    }
}

/// The radii of the corner `overflow` cuts, which sits on the padding edge: each radius
/// shrinks by the border outside it (§CSS-BG-3 §4.2).
fn clip_radii(b: &LayoutBox) -> Corners {
    let Some(style) = b.style.as_ref() else {
        return Corners::ZERO;
    };
    inner_radii(style.radii.at(style.font.size), painted_widths(style))
}

/// The order the children of `b` paint in, back to front: the same key hit testing
/// sorts siblings by, so the display list and a click cannot disagree about who is
/// on top. `order`, the painting step and `z-index` decide, and the stable sort
/// leaves tree order between boxes whose keys tie.
fn paint_order(b: &LayoutBox) -> Vec<usize> {
    let mut order: Vec<usize> = (0..b.children.len()).collect();
    let sorted = b
        .children
        .windows(2)
        .all(|c| c[0].paint_key(Some(b)) <= c[1].paint_key(Some(b)));
    if !sorted {
        // Stable, so boxes that share a key stay in the order the tree has them.
        order.sort_by_key(|&i| b.children[i].paint_key(Some(b)));
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use frits_core::geometry::{Pt, Sz};
    use frits_core::paint::ImageBits;
    use frits_core::style::{BgRepeat, RepeatAxis};
    use frits_css::{StyleEngine, Stylesheet};
    use frits_layout::TextMeasurer;

    /// The reset every test wants: none of the UA sheet's margins or padding in the
    /// way, so the rects below are the formatting model's doing alone.
    const RESET: &str = "html,body,div,p{margin:0;padding:0;border:0}";

    /// Parse, style and lay out `html` in a viewport `w` wide, wrapped in the
    /// `LayoutTree` a painter is handed, with no picture in the store.
    fn tree(html: &str, css: &str, w: f32) -> LayoutTree {
        tree_with(html, css, w, &frits_layout::Images::default())
    }

    /// As [`tree`], with the page's decoded pictures in hand.
    fn tree_with(html: &str, css: &str, w: f32, images: &frits_layout::Images) -> LayoutTree {
        let mut doc = frits_html::parse(html).doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(&format!("{RESET}{css}")));
        eng.restyle(&mut doc);
        let mut text = TextMeasurer::new();
        let viewport = Sz { w, h: 800.0 };
        let (root, stats) =
            frits_layout::layout_flow_with_images(&doc, viewport, &mut text, images);
        LayoutTree {
            root,
            viewport,
            scroll_extent: stats.scroll,
            scroll: Pt::ZERO,
            boxes: stats.boxes,
            line_boxes: stats.line_boxes,
            micro: 0,
        }
    }

    /// A decoded `w` × `h` picture in the store, under the `src` a test's `<img>` names.
    fn pictures(src: &str, w: u32, h: u32) -> frits_layout::Images {
        let mut images = frits_layout::Images::default();
        images.insert(
            src.to_string(),
            std::sync::Arc::new(ImageBits {
                width: w,
                height: h,
                raster_scale: 1,
                rgba: std::sync::Arc::new(vec![0; (w as usize) * (h as usize) * 4]),
                src: src.to_string(),
                current_color: None,
            }),
        );
        images
    }

    /// The same store, but filed the way a `background-image` looks a picture up: by the
    /// pair its style carries. These tests parse a sheet with no address of its own, so
    /// the pair is the empty base and the name as written.
    fn wallpapers(src: &str, w: u32, h: u32) -> Backgrounds {
        let mut images = pictures(src, w, h);
        let bits = images.remove(src).expect("the store `pictures` just built");
        let style = BgImage::Url {
            src: src.to_string(),
            base: None,
        };
        let mut out = Backgrounds::default();
        out.insert(style.key().expect("a url carries a key"), bits);
        out
    }

    /// As [`tree`], listed with the page's background pictures in hand — the pair the
    /// engine's `relist` builds, and the reason [`display_list`] has a one-argument form.
    fn listed(html: &str, css: &str, backgrounds: &Backgrounds) -> DisplayList {
        display_list_with_glyphs(&tree(html, css, 400.0), None, backgrounds)
    }

    /// The tiled background a list paints, as `(area, origin, size, repeat, picture)`. One per
    /// list, because one per page is what these tests ask for.
    fn tiled(dl: &DisplayList) -> (Rect, Pt, Sz, BgRepeat, String) {
        dl.items
            .iter()
            .find_map(|it| match it {
                PaintItem::Tile {
                    area,
                    bits,
                    origin,
                    size,
                    repeat,
                    ..
                } => Some((*area, *origin, *size, *repeat, bits.src.clone())),
                _ => None,
            })
            .expect("the page asked for a background picture")
    }

    /// The positioning area of that tiling — the rect the copies are counted against, which is the
    /// padding box to start with and not the wider border box the picture is painted over.
    fn positioned_over(dl: &DisplayList) -> Rect {
        dl.items
            .iter()
            .find_map(|it| match it {
                PaintItem::Tile { pad, .. } => Some(*pad),
                _ => None,
            })
            .expect("the page asked for a background picture")
    }

    /// Two wallpapers, filed the way a background looks a picture up, so a page can put one picture
    /// over another and a test can still tell which layer painted which.
    fn stacked(w: u32, h: u32) -> Backgrounds {
        let mut out = Backgrounds::default();
        for src in ["top.png", "bottom.png"] {
            let mut images = pictures(src, w, h);
            let bits = images.remove(src).expect("the store `pictures` just built");
            let style = BgImage::Url {
                src: src.to_string(),
                base: None,
            };
            out.insert(style.key().expect("a url carries a key"), bits);
        }
        out
    }

    /// Every tiled background a list paints, in paint order — which for a stack of layers is
    /// bottom-up, the order the stack is seen through.
    fn tiles(dl: &DisplayList) -> Vec<(String, Rect, Rect, Pt, BgRepeat)> {
        dl.items
            .iter()
            .filter_map(|it| match it {
                PaintItem::Tile {
                    area,
                    pad,
                    bits,
                    origin,
                    repeat,
                    ..
                } => Some((bits.src.clone(), *area, *pad, *origin, *repeat)),
                _ => None,
            })
            .collect()
    }

    /// The list as one short line, so a test can read the paint order straight off
    /// it: `f` fill, `g` gradient, `b` border, `s` shadow, `l` a rule, `t` a run of words, `i` a
    /// replaced box's picture, `p` a tiled background, `[` and `]` a clip, `<` and `>` the shape a
    /// background cut to letters is drawn through, `(` and `)` an opacity group, `{` and `}` the
    /// scope a background pinned to the frame is drawn in, `M` and `m` the plane a `transform`
    /// is drawn in and the page it is carried onto. Every item a list can hold has its letter,
    /// so a test that expects a short line has said everything the page draws. Reachable from
    /// [`glyph_tests`], which asks the same question of a list with words in it.
    pub(super) fn sketch(dl: &DisplayList) -> String {
        dl.items
            .iter()
            .map(|it| match it {
                PaintItem::Fill { .. } => 'f',
                PaintItem::Gradient { .. } => 'g',
                PaintItem::Border { .. } => 'b',
                PaintItem::Shadow { .. } => 's',
                PaintItem::Line { .. } => 'l',
                PaintItem::Text(_) => 't',
                PaintItem::TextShadow { .. } => 'S',
                PaintItem::Image(_) => 'i',
                PaintItem::Tile { .. } => 'p',
                PaintItem::PushClip(_) => '[',
                PaintItem::PopClip => ']',
                PaintItem::PushTextClip(_) => '<',
                PaintItem::PopTextClip => '>',
                PaintItem::PushOpacity(_) => '(',
                PaintItem::PopOpacity => ')',
                PaintItem::PushFixed => '{',
                PaintItem::PopFixed => '}',
                PaintItem::PushTransform(_) => 'M',
                PaintItem::PopTransform => 'm',
            })
            .collect()
    }

    /// Every fill colour, in paint order. Each test gives the boxes it cares about a
    /// colour of their own, which is how a test names a box when items carry no node
    /// id.
    fn fills(dl: &DisplayList) -> Vec<Color> {
        dl.items
            .iter()
            .filter_map(|it| match it {
                PaintItem::Fill { color, .. } => Some(*color),
                _ => None,
            })
            .collect()
    }

    const RED: Color = Color {
        r: 1,
        g: 0,
        b: 0,
        a: 255,
    };
    const GREEN: Color = Color {
        r: 0,
        g: 2,
        b: 0,
        a: 255,
    };
    const BLUE: Color = Color {
        r: 0,
        g: 0,
        b: 3,
        a: 255,
    };

    /// The border box of the box `node` generated — tests reach a rect this way
    /// because a paint item carries geometry, not a node id.
    fn rect_of(b: &LayoutBox, node: frits_core::NodeId, out: &mut Rect) -> bool {
        if b.node == Some(node) {
            *out = b.rect;
            return true;
        }
        b.children.iter().any(|c| rect_of(c, node, out))
    }

    #[test]
    fn a_body_background_clears_the_frame_instead_of_painting() {
        // §CSS-BG-3 §2.11.2: with nothing on the root, `body`'s background becomes the
        // canvas — and body must not paint it again, or the page would be body's box
        // with its margins showing through.
        let dl = display_list(&tree(
            "<div></div>",
            "body{background:#000200}div{width:10px;height:10px;background:#000003}",
            400.0,
        ));
        assert_eq!(dl.backdrop, GREEN);
        assert_eq!(fills(&dl), vec![BLUE], "the canvas colour is not an item");
    }

    #[test]
    fn the_root_background_wins_the_canvas_and_keeps_its_own_box_unpainted() {
        let dl = display_list(&tree(
            "",
            "html{background:#010000}body{background:#000200}",
            400.0,
        ));
        assert_eq!(dl.backdrop, RED);
        assert_eq!(
            fills(&dl),
            vec![GREEN],
            "only the canvas source is suppressed"
        );
    }

    /// §CSS-BG-3 §2.11 again, this time for the part of a background that is not a colour: the
    /// `body`'s wallpaper belongs to the canvas, so it is laid out over the whole layer and
    /// counted against it. The `body`'s own box — a 400 × 10 strip, since that is all the block in
    /// it asks for, in an 800-tall viewport — is not in the answer at all, and neither is a second
    /// copy of the picture painted on that box.
    #[test]
    fn a_body_wallpaper_covers_the_canvas_and_not_the_box_that_named_it() {
        let dl = listed(
            "<div id=a></div>",
            "body{background:url(bg.png) no-repeat}#a{width:10px;height:10px;background:#000003}",
            &wallpapers("bg.png", 8, 8),
        );
        assert_eq!(
            sketch(&dl),
            "pf",
            "the canvas's copy, then the box: {:?}",
            dl.items
        );
        assert_eq!(
            dl.backdrop,
            Color::TRANSPARENT,
            "what propagated held no colour"
        );
        let (area, origin, size, _, src) = tiled(&dl);
        assert_eq!(src, "bg.png");
        assert_eq!(
            area, dl.layer,
            "the copies go over the canvas, not the body's box"
        );
        assert_eq!(
            positioned_over(&dl),
            dl.layer,
            "and are counted against the canvas too"
        );
        assert_eq!(
            origin,
            Pt::ZERO,
            "the first copy at the canvas's own corner"
        );
        assert_eq!(
            size,
            Sz { w: 8.0, h: 8.0 },
            "the picture's own pixels, which no box resized"
        );
    }

    /// The two boxes a background asks about are boxes *of a box*, and the canvas is not one: a
    /// propagated background covers the canvas however the element that named it was bordered or
    /// padded, so `background-origin` and `background-clip` have no edge to work from there and
    /// both areas stay the canvas itself (§CSS-BG-3 §2.11, §4.1, §4.2).
    #[test]
    fn a_propagated_background_leaves_the_two_boxes_on_the_canvas() {
        let counted = |extra: &str| {
            listed(
                "<div id=a></div>",
                &format!(
                    "body{{background:url(bg.png) no-repeat right bottom;{extra}}}\
                     #a{{width:10px;height:10px;background:#000003}}"
                ),
                &wallpapers("bg.png", 8, 8),
            )
        };

        // The canvas as the copies are counted in it: the whole layer, and the far corner of it.
        let dl = counted("");
        let canvas = dl.layer;
        let corner = tiled(&dl).1;
        assert_eq!(tiled(&dl).0, canvas, "the copies go over all of the canvas");
        assert_eq!(positioned_over(&dl), canvas, "and are counted in all of it");
        assert_eq!(
            corner,
            Pt {
                x: canvas.w - 8.0,
                y: canvas.h - 8.0
            },
            "`right bottom` being the canvas's own far corner, a copy's width in"
        );

        // Neither box the page can name has an edge here to move from, so the three answers are
        // the same three — and the shorthand's pair, which does split the two on a box, splits
        // nothing on a canvas.
        for extra in [
            "background-origin:content-box",
            "background-clip:content-box",
            "background-origin:content-box;background-clip:content-box",
            "background:url(bg.png) no-repeat right bottom content-box border-box",
        ] {
            let dl = counted(extra);
            assert_eq!(
                tiled(&dl).0,
                canvas,
                "the painted area stays the canvas: {extra}"
            );
            assert_eq!(
                positioned_over(&dl),
                canvas,
                "and so does the room: {extra}"
            );
            assert_eq!(
                tiled(&dl).1,
                corner,
                "and so where the copy stands: {extra}"
            );
        }
    }

    /// §2.5's other half: `fixed` on a propagated wallpaper is the page asking for the window
    /// instead of for the whole page that wallpaper covers. The picture is then sized to the frame
    /// and carried across no more of the page than the frame holds — so a page twice the frame tall
    /// shows the wallpaper once, which is exactly what a fixed canvas background looks like in a
    /// browser's own picture of a whole page.
    #[test]
    fn a_fixed_canvas_wallpaper_is_sized_to_the_window() {
        let papered = |extra: &str, scrolled: f32| {
            let mut t = tree(
                "<div id=a></div>",
                &format!(
                    "body{{background:url(bg.png) no-repeat center;background-size:cover;\
                     {extra}}}#a{{height:1600px}}"
                ),
                400.0,
            );
            t.scroll = Pt {
                x: 0.0,
                y: scrolled,
            };
            display_list_with_glyphs(&t, None, &wallpapers("bg.png", 8, 8))
        };

        // A page of 1 600 pixels in a frame of 800, and one `cover` answer for each of the two.
        let dl = papered("", 0.0);
        assert_eq!(
            dl.layer,
            Rect::new(0.0, 0.0, 400.0, 1600.0),
            "the canvas is the whole page"
        );
        assert_eq!(
            tiled(&dl).0,
            dl.layer,
            "and the wallpaper goes over all of it"
        );
        assert_eq!(
            tiled(&dl).2,
            Sz::new(1600.0, 1600.0),
            "which is the room a `cover` gets over"
        );

        let dl = papered("background-attachment:fixed", 0.0);
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 400.0, 800.0),
            "`fixed` asks the window, and carries the copies across no more than it"
        );
        assert_eq!(
            tiled(&dl).2,
            Sz::new(800.0, 800.0),
            "a `cover` the size of the frame, and not of the page"
        );

        // And the window is written once rather than once per frame: the ground it is measured from
        // travels with the frame, which is what keeps the picture in the frame instead of left
        // behind at the top of the page.
        let dl = papered("background-attachment:fixed", 250.0);
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 400.0, 800.0),
            "the same window, and still the frame's own"
        );
    }

    /// A `url()` is a background as surely as a colour is, so a root that has nothing else still
    /// wins the canvas — and the `body`'s colour, which is not what the canvas was made from, stays
    /// on the box that declared it. The block gives the root's box a height, which is what makes
    /// the one `p` of the sketch say the picture went to the canvas once, and not also to that box.
    #[test]
    fn a_wallpaper_on_the_root_wins_the_canvas_and_leaves_the_body_its_colour() {
        let dl = listed(
            "<div id=a></div>",
            "html{background:url(bg.png) no-repeat}body{background:#000200}#a{height:10px}",
            &wallpapers("bg.png", 4, 4),
        );
        assert_eq!(
            sketch(&dl),
            "pf",
            "the canvas's copy, then the body's box: {:?}",
            dl.items
        );
        assert_eq!(
            dl.backdrop,
            Color::TRANSPARENT,
            "the root's colour is still transparent"
        );
        assert_eq!(
            tiled(&dl).0,
            dl.layer,
            "the root's picture went to the canvas"
        );
        assert_eq!(
            fills(&dl),
            vec![GREEN],
            "only the canvas source is suppressed"
        );
    }

    /// A gradient propagates the same way, and is the one thing a box that lost its background to
    /// the canvas used to keep: until now the frame could only be cleared to a colour, so the
    /// gradient painted on the box that declared it and stopped at that box's edges.
    #[test]
    fn a_body_gradient_covers_the_canvas_it_cleared() {
        let dl = listed(
            "",
            "body{background:linear-gradient(90deg,#010000,#000200)}",
            &Backgrounds::default(),
        );
        assert_eq!(
            sketch(&dl),
            "g",
            "one gradient, and it is the canvas's: {:?}",
            dl.items
        );
        match &dl.items[0] {
            PaintItem::Gradient { rect, radii, .. } => {
                assert_eq!(
                    *rect, dl.layer,
                    "the gradient covers the canvas, not the body's strip"
                );
                assert!(!radii.any(), "the canvas has no corners to be rounded with");
            }
            other => panic!("the canvas's background, not {other:?}"),
        }
    }

    #[test]
    fn the_higher_z_index_paints_last() {
        let dl = display_list(&tree(
            "<div id=a></div><div id=b></div>",
            "#a,#b{position:absolute;left:0;top:0;width:40px;height:40px}\
             #a{background:#010000}#b{z-index:2;background:#000200}",
            400.0,
        ));
        assert_eq!(sketch(&dl), "ff");
        assert_eq!(fills(&dl), vec![RED, GREEN], "the box on top is drawn last");
    }

    #[test]
    fn a_float_paints_over_the_block_it_intrudes_on() {
        // Tree order here says the opposite: the block is the second child, so
        // flattening the tree in order would bury the float under it.
        let dl = display_list(&tree(
            "<div id=f></div><div id=b></div>",
            "#f{float:left;width:40px;height:40px;background:#010000}\
             #b{height:40px;background:#000200}",
            400.0,
        ));
        assert_eq!(fills(&dl), vec![GREEN, RED]);
    }

    #[test]
    fn a_scroll_container_brackets_what_it_clips() {
        let dl = display_list(&tree(
            "<div id=o><div id=c></div></div>",
            "#o{position:relative;overflow:hidden;width:100px;height:40px;background:#010000}\
             #c{position:absolute;left:0;top:200px;width:10px;height:10px;background:#000200}",
            400.0,
        ));
        // The container paints, then the clip opens over its content: the child
        // five screens down is in the list, and the clip is what hides it.
        assert_eq!(sketch(&dl), "f[f]");
    }

    #[test]
    fn a_box_that_does_not_clip_emits_no_clip() {
        let dl = display_list(&tree(
            "<div id=o><div id=c></div></div>",
            "#o{position:relative;width:100px;height:40px;background:#010000}\
             #c{position:absolute;left:0;top:200px;width:10px;height:10px;background:#000200}",
            400.0,
        ));
        assert_eq!(sketch(&dl), "ff");
    }

    #[test]
    fn the_clip_sits_on_the_padding_box_and_curves_with_the_border() {
        let dl = display_list(&tree(
            "<div id=o><div id=c></div></div>",
            "#o{position:relative;box-sizing:border-box;overflow:hidden;width:100px;height:40px;\
               border:6px solid #000003;border-radius:10px}\
             #c{position:absolute;left:0;top:0;width:10px;height:10px}",
            400.0,
        ));
        let clip = dl
            .items
            .iter()
            .find_map(|it| match it {
                PaintItem::PushClip(c) => Some(*c),
                _ => None,
            })
            .expect("a clipping box pushes a clip");
        assert_eq!(
            clip.rect,
            Rect::new(6.0, 6.0, 88.0, 28.0),
            "clipped at the padding edge"
        );
        // A 10px corner with 6px of border outside it leaves 4px of curve.
        assert_eq!(
            clip.radii,
            Corners {
                tl: 4.0,
                tr: 4.0,
                br: 4.0,
                bl: 4.0
            }
        );
        let radii = dl
            .items
            .iter()
            .find_map(|it| match it {
                PaintItem::Border { radii, .. } => Some(*radii),
                _ => None,
            })
            .expect("the border paints");
        assert_eq!(
            radii,
            Corners {
                tl: 10.0,
                tr: 10.0,
                br: 10.0,
                bl: 10.0
            }
        );
    }

    #[test]
    fn a_border_needs_a_style_to_paint() {
        // Widths alone compute to a used width of zero (§CSS-BG-3 §3.3), so the
        // box draws nothing and the list carries nothing for it.
        let bare = display_list(&tree(
            "<div></div>",
            "div{width:20px;height:20px;border-width:10px}",
            400.0,
        ));
        assert_eq!(sketch(&bare), "");
        let framed = display_list(&tree(
            "<div></div>",
            "div{width:20px;height:20px;border-width:10px;border-style:solid;border-color:#010000}",
            400.0,
        ));
        assert_eq!(sketch(&framed), "b");
        match &framed.items[0] {
            PaintItem::Border { widths, colors, .. } => {
                assert_eq!(widths, &[10.0, 10.0, 10.0, 10.0]);
                assert_eq!(colors, &[RED; 4]);
            }
            other => panic!("expected a border, got {other:?}"),
        }
    }

    #[test]
    fn an_outline_rings_the_box_without_taking_room() {
        let page = |css: &str| display_list(&tree("<div></div>", css, 400.0));
        // A width with no style behind it is no ring at all — the reverse of a border,
        // whose width a missing style takes away (§CSS-UI-4 §3.3).
        assert_eq!(
            sketch(&page("div{width:20px;height:20px;outline-width:4px}")),
            ""
        );

        let ringed = page(
            "div{margin:20px;width:20px;height:20px;background:#000003;outline:4px solid #010000}",
        );
        assert_eq!(
            sketch(&ringed),
            "fb",
            "the box's own colour first, the ring over it"
        );
        let (Some(box_rect), Some(ring)) = (ringed.items[0].bounds(), ringed.items[1].bounds())
        else {
            panic!("expected a fill and a border, got {:?}", ringed.items);
        };
        assert_eq!(
            box_rect,
            Rect::new(20.0, 20.0, 20.0, 20.0),
            "the box did not move for the ring"
        );
        // Four pixels of ring, drawn outward: the item covers the box plus the ring.
        assert_eq!(ring, Rect::new(16.0, 16.0, 28.0, 28.0));
        match &ringed.items[1] {
            PaintItem::Border {
                widths,
                styles,
                colors,
                radii,
                ..
            } => {
                assert_eq!(widths, &[4.0; 4]);
                assert_eq!(styles, &[BorderStyle::Solid; 4]);
                assert_eq!(colors, &[RED; 4]);
                assert_eq!(
                    *radii,
                    Corners::ZERO,
                    "a square box keeps its square corners"
                );
            }
            other => panic!("expected a border, got {other:?}"),
        }
    }

    #[test]
    fn an_outline_stands_off_the_box_on_its_own_initial_values() {
        // Nothing declared but a style: `medium` wide, `currentColor` in colour, and six
        // pixels clear of the border box — the three initial values and the one property
        // `outline` has that `border` does not (§CSS-UI-4 §3.5).
        let dl = display_list(&tree(
            "<div></div>",
            "div{margin:20px;width:20px;height:20px;color:#000003;outline-style:dashed;outline-offset:6px}",
            400.0,
        ));
        match &dl.items[0] {
            PaintItem::Border {
                rect,
                widths,
                styles,
                colors,
                ..
            } => {
                assert_eq!(
                    *rect,
                    Rect::new(11.0, 11.0, 38.0, 38.0),
                    "3px of ring, 6px of gap"
                );
                assert_eq!(widths, &[3.0; 4]);
                assert_eq!(styles, &[BorderStyle::Dashed; 4]);
                assert_eq!(
                    colors, &[BLUE; 4],
                    "the element's own colour, nobody's else's"
                );
            }
            other => panic!("expected a border, got {other:?}"),
        }
    }

    /// A stand-off written before the box's own size and one written after it now stand off the
    /// same distance, because the ring is weighed by the font the box ends up wearing — the size
    /// its border and background are drawn at — and not by the font the cascade happened to have
    /// written when the declaration was applied (§CSS-UI-4 §3.5).
    #[test]
    fn an_outline_offset_written_before_its_own_size_stands_off_as_much_as_after_it() {
        // A 20px box at (40, 40), a ring of `medium` stood off by `1em` of the box's own 10px:
        // 10px of gap and 3px of ring, so the ring's rect is the border box outset by 13.
        let before = display_list(&tree(
            "<div></div>",
            "div{margin:40px;width:20px;height:20px;color:#000003;outline-style:dashed;outline-offset:1em;font-size:10px}",
            400.0,
        ));
        let after = display_list(&tree(
            "<div></div>",
            "div{margin:40px;width:20px;height:20px;color:#000003;font-size:10px;outline-style:dashed;outline-offset:1em}",
            400.0,
        ));
        for (dl, order) in [(&before, "before"), (&after, "after")] {
            match &dl.items[0] {
                PaintItem::Border { rect, widths, .. } => {
                    assert_eq!(
                        *rect,
                        Rect::new(27.0, 27.0, 46.0, 46.0),
                        "the {order} order stands off 10px, the same 1em of the font the box wears"
                    );
                    assert_eq!(widths, &[3.0; 4]);
                }
                other => panic!("expected a border, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_rounded_boxs_outline_follows_its_corner() {
        // The ring is the box's corner seen from outside it, so the curve grows by as much
        // as the rect does — and a box with no corner to follow keeps its corners square.
        let dl = display_list(&tree(
            "<div></div>",
            "div{width:20px;height:20px;border-radius:8px;outline:2px solid #010000}",
            400.0,
        ));
        match &dl.items[0] {
            PaintItem::Border { rect, radii, .. } => {
                assert_eq!(*rect, Rect::new(-2.0, -2.0, 24.0, 24.0));
                assert_eq!(
                    *radii,
                    Corners {
                        tl: 10.0,
                        tr: 10.0,
                        br: 10.0,
                        bl: 10.0
                    }
                );
            }
            other => panic!("expected a border, got {other:?}"),
        }
    }

    /// A radius written before the box's own size and one written after it now round the same
    /// corner, because the curve is weighed by the font the box ends up wearing — the size its
    /// background and border are drawn at — and not by the font the cascade happened to have
    /// written when the declaration was applied (§CSS-BG-3 §4.1).
    #[test]
    fn a_radius_written_before_its_own_size_rounds_as_much_as_after_it() {
        let before = display_list(&tree(
            "<div></div>",
            "div{margin:20px;width:20px;height:20px;background:#000003;border-radius:1em;font-size:30px}",
            400.0,
        ));
        let after = display_list(&tree(
            "<div></div>",
            "div{margin:20px;width:20px;height:20px;background:#000003;font-size:30px;border-radius:1em}",
            400.0,
        ));
        for (dl, order) in [(&before, "before"), (&after, "after")] {
            match &dl.items[0] {
                PaintItem::Fill { radii, .. } => {
                    assert_eq!(
                        *radii,
                        Corners::all(30.0),
                        "the {order} order rounds 1em of the font the box wears, 30px either way"
                    );
                }
                other => panic!("expected a fill, got {other:?}"),
            }
        }
    }

    /// A ring is drawn at the end of the layer it belongs to, which is later than the box owning it
    /// was painted (§CSS21 Appendix E.2, step 10).
    #[test]
    fn a_ring_is_drawn_over_the_box_written_after_it() {
        // Two boxes on the same layer, the second standing where the first one's ring is. Paint
        // order still puts the second over the first, but the ring is the last thing the layer
        // draws — so over the strip they share it is the ring and not the green that shows
        // (§CSS21 Appendix E.2, step 10).
        let dl = display_list(&tree(
            "<div id=a></div><div id=b></div>",
            "#a,#b{position:absolute;top:0;width:20px;height:20px}\
             #a{left:0;outline:4px solid #010000}#b{left:16px;background:#000200}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "fb",
            "the ring does not ride with its own box: {:?}",
            dl.items
        );
        assert_eq!(fills(&dl), vec![GREEN]);
        let last = dl.items.last().expect("a ring");
        assert_eq!(last.bounds(), Some(Rect::new(-4.0, -4.0, 28.0, 28.0)));
        match last {
            PaintItem::Border { colors, .. } => assert_eq!(colors, &[RED; 4]),
            other => panic!("expected the ring, got {other:?}"),
        }
    }

    #[test]
    fn a_ring_rides_over_the_child_that_overflowed_into_it() {
        // A child that leaves the box it sits in and lands on that box's ring. The child comes
        // after its parent's own paint, which is the rule that would bury the ring; the outline
        // pass comes after both, and the ring is what the pixel ends up wearing.
        let dl = display_list(&tree(
            "<div id=p><div id=c></div></div>",
            "#p{position:relative;width:20px;height:20px;outline:4px solid #010000}\
             #c{position:absolute;left:16px;top:0;width:20px;height:20px;background:#000200}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "fb",
            "the child's own colour, then the ring over it: {:?}",
            dl.items
        );
        assert_eq!(
            dl.items.last().unwrap().bounds(),
            Some(Rect::new(-4.0, -4.0, 28.0, 28.0))
        );
    }

    #[test]
    fn a_ring_carries_the_port_that_cut_it() {
        // A ring with half of it out of a scroll port. The pass that draws it runs at the end of
        // the page's layer, long after the port's clip closed, so the ring brings that clip along
        // — otherwise the half the port hides would come back on the far side of the page.
        let dl = display_list(&tree(
            "<div id=o><div id=c></div></div>",
            "#o{position:relative;overflow:hidden;width:60px;height:40px}\
             #c{position:absolute;left:40px;top:10px;width:30px;height:20px;outline:4px solid #010000}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "[][b]",
            "the port's own clip, then the ring inside its copy of it"
        );
        // The ring's own bracket is the last three items; the port's closed two items before it.
        match (&dl.items[dl.items.len() - 3], &dl.items[dl.items.len() - 2]) {
            (PaintItem::PushClip(clip), PaintItem::Border { colors, .. }) => {
                assert_eq!(
                    clip.rect,
                    Rect::new(0.0, 0.0, 60.0, 40.0),
                    "the port, exactly"
                );
                assert_eq!(colors, &[RED; 4], "and it is the ring standing there");
            }
            other => panic!("the ring should stand inside the port's clip, got {other:?}"),
        }
    }

    #[test]
    fn a_replaced_box_paints_the_picture_it_was_given() {
        let images = pictures("p.png", 20, 10);
        // A background, a border and a picture, so the list says in what order they
        // land: the box's own colour, the picture inside the border, the border over the
        // seam between them.
        let dl = display_list(&tree_with(
            "<img src=p.png>",
            "img{display:block;background:#000003;border:2px solid #010000}",
            400.0,
            &images,
        ));
        assert_eq!(
            sketch(&dl),
            "fib",
            "colour, then picture, then the border over its edge"
        );
        match &dl.items[1] {
            PaintItem::Image(img) => {
                // Two pixels of border on each side of a 20×10 picture: the picture
                // fills the content box, not the border box.
                assert_eq!(img.rect, Rect::new(2.0, 2.0, 20.0, 10.0));
                assert_eq!(
                    img.src,
                    Rect::new(0.0, 0.0, 20.0, 10.0),
                    "all of the picture, stretched to fit: `object-fit: fill`"
                );
                assert_eq!((img.bits.width, img.bits.height), (20, 10));
            }
            other => panic!("expected a picture, got {other:?}"),
        }

        // No bits, nothing to blit — the box is still there and still paints its own
        // colour and border, which is what a page with a broken image looks like.
        let empty = display_list(&tree(
            "<p><img src=p.png></p>",
            "img{background:#000003;border:2px solid #010000}",
            400.0,
        ));
        assert_eq!(sketch(&empty), "fb");

        // `visibility: hidden` hides the picture with the rest of the box's own paint,
        // and a box that is not replaced never produces the item at all.
        let hidden = display_list(&tree_with(
            "<p><img src=p.png></p>",
            "img{visibility:hidden}",
            400.0,
            &images,
        ));
        assert_eq!(sketch(&hidden), "");
    }

    /// Where a `pw` × `ph` picture lands in a box the page fixed at `bw` × `bh`, asked
    /// to fit one way and sit in it another. The pair is the part of the box it covers
    /// and the part of the picture it kept, which is the whole of what the walk decided:
    /// the item's rect and its `src`.
    fn placed(fit: &str, pos: &str, pw: u32, ph: u32, bw: f32, bh: f32) -> (Rect, Rect) {
        let images = pictures("p.png", pw, ph);
        let dl = display_list(&tree_with(
            "<img src=p.png>",
            &format!(
                "img{{display:block;width:{bw}px;height:{bh}px;object-fit:{fit};\
                   object-position:{pos}}}"
            ),
            400.0,
            &images,
        ));
        match dl.items.as_slice() {
            [PaintItem::Image(img)] => (img.rect, img.src),
            other => panic!("one picture and nothing else, got {other:?}"),
        }
    }

    /// [`placed`] with the position left unsaid — the middle of the box, which is where
    /// every fit puts a picture when the page asks for nothing.
    fn fitted(fit: &str, pw: u32, ph: u32, bw: f32, bh: f32) -> (Rect, Rect) {
        placed(fit, "center", pw, ph, bw, bh)
    }
    /// An `em` of `object-position` is measured by the font of the box the picture is kept in, and
    /// the cascade has not settled that font when the declaration lands. The distance therefore
    /// travels to the painter, which has the font and the room the fit leaves over both — so a
    /// `font-size` written on either side of the position puts the picture in the same place.
    #[test]
    fn a_pinned_picture_measures_its_em_by_the_box_it_is_pinned_in() {
        let kept = |decl: &str| {
            let images = pictures("p.png", 20, 10);
            let put = |font_first: bool| {
                let css = if font_first {
                    format!("font-size:10px;{decl}")
                } else {
                    format!("{decl};font-size:10px")
                };
                let dl = display_list(&tree_with(
                    "<img src=p.png>",
                    &format!("img{{display:block;width:40px;height:10px;object-fit:none;{css}}}"),
                    400.0,
                    &images,
                ));
                match dl.items.iter().find_map(|it| match it {
                    PaintItem::Image(img) => Some(img.rect),
                    _ => None,
                }) {
                    Some(rect) => rect,
                    None => panic!("one picture and nothing else, got {:?}", dl.items),
                }
            };
            let before = put(false);
            assert_eq!(
                put(true),
                before,
                "`{decl}` written on either side of the font it is measured by"
            );
            before
        };

        // `none` draws a 20 × 10 picture in a box twice as wide, so 20 of room is left over;
        // `right 2em` of a 10px font measures back all of it, which is the same place `left` at
        // nothing puts the picture.
        assert_eq!(
            kept("object-position:right 2em"),
            Rect::new(0.0, 0.0, 20.0, 10.0),
            "two of the box's own em, whichever side the font was written on"
        );
        // A sum keeps every term for the reference that measures it, and the three of them are
        // settled in three different places.
        assert_eq!(
            kept("object-position:left calc(2em + 4px)"),
            Rect::new(24.0, 0.0, 20.0, 10.0),
            "twenty of font and four of nothing but themselves"
        );
    }

    /// The wallpaper's two distances — where the copies start and how big one is — carry an `em`
    /// for the painter to measure, exactly as a fitted picture's do. A percentage of a position is
    /// a share of the room the copies leave over, and a percentage of a size a share of the
    /// positioning area, so a sum of pixels, `em` and a share asks three questions at once.
    #[test]
    fn a_wallpaper_measures_its_em_by_the_box_it_is_tiled_in() {
        let laid = |decl: &str| {
            let put = |font_first: bool| {
                let css = if font_first {
                    format!("font-size:10px;{decl}")
                } else {
                    format!("{decl};font-size:10px")
                };
                let dl = listed(
                    "<div id=a></div>",
                    &format!(
                        "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                         background:rgb(1,0,0) url(bg.png);{css}}}"
                    ),
                    &wallpapers("bg.png", 8, 8),
                );
                let (_, origin, size, _, _) = tiled(&dl);
                (origin, size)
            };
            let before = put(false);
            assert_eq!(
                put(true),
                before,
                "`{decl}` written on either side of the font it is measured by"
            );
            before
        };

        // The copies stand in the padding box, which runs from (2, 2) for 44 × 24; a distance of
        // two em of the box's own 10px font is twenty in from its left edge, and the axis the
        // value gives its own figure to stands at the area's own edge.
        assert_eq!(
            laid("background-position: 2em 0%"),
            (Pt { x: 22.0, y: 2.0 }, Sz::new(8.0, 8.0)),
            "the em of the box the wallpaper is tiled in, not of a font half written"
        );
        // A size is the box's own font too, and one side given leaves the other to the picture's
        // ratio — square here, so twenty the way and twenty the other.
        assert_eq!(
            laid("background-size:2em"),
            (Pt { x: 2.0, y: 2.0 }, Sz::new(20.0, 20.0))
        );
        // All three terms at once: four pixels, one of this box's font, and a quarter of the 36
        // of room an 8-pixel copy leaves inside 44.
        assert_eq!(
            laid("background-position: calc(1em + 4px + 25%) 0%"),
            (Pt { x: 25.0, y: 2.0 }, Sz::new(8.0, 8.0)),
            "pixels, em and a share of what the copies leave over"
        );
    }

    #[test]
    fn a_fitted_picture_gives_up_its_shape_or_its_room() {
        // A 20 × 10 picture — twice as wide as it is tall — in a box three times as
        // wide as it is tall. No fit gets out of that without giving something up, and
        // which of them it is — the box's room or the picture's edges — is the whole
        // difference between the five.
        let (rect, src) = fitted("contain", 20, 10, 30.0, 10.0);
        assert_eq!(
            rect,
            Rect::new(5.0, 0.0, 20.0, 10.0),
            "the picture whole, at its own ratio"
        );
        assert_eq!(
            src,
            Rect::new(0.0, 0.0, 20.0, 10.0),
            "and every texel of it still on show"
        );

        // The same box under `cover`: the picture is worth more per texel, so it is the
        // box that fits inside it — the width is all there is room for, and the rows
        // above and below the middle are the ones that go.
        let (rect, src) = fitted("cover", 20, 10, 30.0, 10.0);
        assert_eq!(
            rect,
            Rect::new(0.0, 0.0, 30.0, 10.0),
            "the whole box under the picture"
        );
        assert!(
            src.x < 1e-4 && (src.w - 20.0).abs() < 1e-4,
            "the width kept: {src:?}"
        );
        let (kept, cut) = (20.0 / 3.0, 5.0 / 3.0);
        assert!(
            (src.h - kept).abs() < 1e-4 && (src.y - cut).abs() < 1e-4,
            "two thirds of the rows kept, a sixth of them cut from each end: {src:?}"
        );

        // `none` scales nothing at all, so a picture bigger than its box is a picture
        // with its edges cut off — on both of them, because the middle is what stays.
        let (rect, src) = fitted("none", 20, 10, 10.0, 5.0);
        assert_eq!(
            rect,
            Rect::new(0.0, 0.0, 10.0, 5.0),
            "no more of the box than the box has"
        );
        assert_eq!(
            src,
            Rect::new(5.0, 2.5, 10.0, 5.0),
            "and no more of the picture than fits"
        );

        // A picture smaller than its box could be blown up to fill it. `contain` would
        // be exactly that, and `scale-down` is the fit that refuses it.
        let (rect, src) = fitted("scale-down", 20, 10, 40.0, 20.0);
        assert_eq!(
            rect,
            Rect::new(10.0, 5.0, 20.0, 10.0),
            "its own size, in the box's middle"
        );
        assert_eq!(
            src,
            Rect::new(0.0, 0.0, 20.0, 10.0),
            "unscaled and uncropped"
        );
        assert_eq!(
            fitted("contain", 20, 10, 40.0, 20.0).0,
            Rect::new(0.0, 0.0, 40.0, 20.0),
            "where `contain` takes the box whole instead"
        );
    }

    #[test]
    fn a_picture_sits_where_the_page_pins_it() {
        // A square picture in a box twice as wide as it is tall: `contain` draws it at
        // its own size, which leaves a strip of the box it does not cover — twenty pixels
        // of room to be moved around in, and nothing to spare off the picture.
        let (rect, src) = placed("contain", "left", 20, 20, 40.0, 20.0);
        assert_eq!(
            rect,
            Rect::new(0.0, 0.0, 20.0, 20.0),
            "against one edge, with all the room at its back"
        );
        assert_eq!(
            src,
            Rect::new(0.0, 0.0, 20.0, 20.0),
            "nothing of the picture given up to get there"
        );
        assert_eq!(
            placed("contain", "right", 20, 20, 40.0, 20.0).0,
            Rect::new(20.0, 0.0, 20.0, 20.0),
            "the other edge, the other side of the room"
        );
        // The distance an edge is given measures inward from it, so `right 5px` stops
        // five short of the far edge rather than five past the near one.
        assert_eq!(
            placed("contain", "right 5px", 20, 20, 40.0, 20.0).0,
            Rect::new(15.0, 0.0, 20.0, 20.0)
        );
        // A percentage is a share of the room the picture leaves over, not of the box:
        // a quarter of the twenty spare, where a quarter of the box would have been ten.
        assert_eq!(
            placed("contain", "25%", 20, 20, 40.0, 20.0).0,
            Rect::new(5.0, 0.0, 20.0, 20.0)
        );

        // The same pins where the fit draws the picture bigger than the box, which is the
        // other trade: the box stays exactly where it is and what moves is which part of
        // the picture survives to fill it.
        let (rect, src) = placed("cover", "top", 20, 20, 40.0, 20.0);
        assert_eq!(
            rect,
            Rect::new(0.0, 0.0, 40.0, 20.0),
            "the box keeps itself, pinned or no"
        );
        assert_eq!(
            src,
            Rect::new(0.0, 0.0, 20.0, 10.0),
            "the top half of the picture"
        );
        assert_eq!(
            placed("cover", "bottom", 20, 20, 40.0, 20.0).1,
            Rect::new(0.0, 10.0, 20.0, 10.0),
            "the bottom half, with the other half slid out of the box instead of out of the picture"
        );

        // Both axes at once, on the fit that scales nothing: a picture twice its box in
        // both directions, and whichever corner the page names is the corner left over.
        assert_eq!(
            placed("none", "left top", 20, 20, 10.0, 10.0).1,
            Rect::new(0.0, 0.0, 10.0, 10.0),
            "the corner the box and the picture share"
        );
        assert_eq!(
            placed("none", "right bottom", 20, 20, 10.0, 10.0).1,
            Rect::new(10.0, 10.0, 10.0, 10.0),
            "and the opposite one"
        );
    }

    #[test]
    fn a_picture_is_cut_to_the_box_it_was_fitted_into() {
        let images = pictures("p.png", 8, 8);
        let page = |css: &str| {
            display_list(&tree_with(
                "<img src=p.png>",
                &format!("img{{display:block;{css}}}"),
                400.0,
                &images,
            ))
        };
        let clip_of = |dl: &DisplayList| {
            dl.items.iter().find_map(|it| match it {
                PaintItem::PushClip(c) => Some(*c),
                _ => None,
            })
        };

        // A picture that fills a square-cornered box has nothing to cut and gets nothing:
        // a clip is a mask the raster pays for, and nearly every picture on a page would
        // buy one for nothing.
        assert_eq!(sketch(&page("width:10px;height:10px")), "i");

        // The same box with its corner rounded off cuts the picture with that corner, at
        // the curve left over once the border outside it has eaten into it — 10px of corner
        // behind 4px of border is a 6px cut — and at the content edge, which is as far in as
        // the picture is allowed to go.
        let framed = page("width:10px;height:10px;border:4px solid #010000;border-radius:10px");
        assert_eq!(
            sketch(&framed),
            "[i]b",
            "the picture inside the clip, the border over it"
        );
        let clip = clip_of(&framed).expect("a rounded picture pushes a clip");
        assert_eq!(
            clip.rect,
            Rect::new(4.0, 4.0, 10.0, 10.0),
            "clipped to the content box"
        );
        assert_eq!(
            clip.radii,
            Corners {
                tl: 6.0,
                tr: 6.0,
                br: 6.0,
                bl: 6.0
            }
        );

        // The same clip with nothing round about it, for the other way a picture ends up
        // where its box is not: `right 5px` measures five in from an edge with only two
        // pixels of room behind it, so three of picture hang out of the box's left side.
        let shoved = page("width:10px;height:10px;object-fit:none;object-position:right 5px");
        assert_eq!(sketch(&shoved), "[i]");
        let clip = clip_of(&shoved).expect("a picture outside its box is clipped to it");
        assert_eq!(clip.rect, Rect::new(0.0, 0.0, 10.0, 10.0));
        assert_eq!(
            clip.radii,
            Corners::ZERO,
            "square corners, and no less a clip for them"
        );
    }

    #[test]
    fn shadows_straddle_the_background() {
        let dl = display_list(&tree(
            "<div></div>",
            "div{width:20px;height:20px;background:#010000;\
               box-shadow:2px 2px 4px 1px #000200, inset 0 0 3px 0 #000003}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "sfs",
            "outset behind the fill, inset in front of it"
        );
        let inset: Vec<bool> = dl
            .items
            .iter()
            .filter_map(|it| match it {
                PaintItem::Shadow { shadow, .. } => Some(shadow.inset),
                _ => None,
            })
            .collect();
        assert_eq!(inset, vec![false, true]);
    }

    /// The four distances are weighed by the font the box ended up wearing, on either side of the
    /// `font-size` that decides them: `box-shadow: 2em 0 1em 2em` on a box told `font-size: 30px`
    /// casts its copy 60px off and softens it 30, whether the shadow was written first or the size
    /// was. Before the lengths travelled to this walk, the first order answered for the 16px the
    /// box starts on — the order artifact §CSS-BG-3 §6.1's lengths are kept whole to avoid.
    #[test]
    fn a_shadow_casts_by_the_font_the_box_ends_up_wearing() {
        let offsets = |css: &str| {
            let dl = display_list(&tree(
                "<div></div>",
                &format!("div{{width:20px;height:20px;{css}}}"),
                400.0,
            ));
            dl.items
                .iter()
                .find_map(|it| match it {
                    PaintItem::Shadow { shadow, .. } => {
                        Some((shadow.x, shadow.y, shadow.blur, shadow.spread))
                    }
                    _ => None,
                })
                .expect("the page asked for a shadow")
        };
        assert_eq!(
            offsets("box-shadow:2em 0 1em 2em;font-size:30px"),
            (60.0, 0.0, 30.0, 60.0)
        );
        assert_eq!(
            offsets("font-size:30px;box-shadow:2em 0 1em 2em"),
            (60.0, 0.0, 30.0, 60.0),
            "the order of two declarations decides nothing about where the shadow sits"
        );
    }

    #[test]
    fn a_gradient_paints_over_the_colour_behind_it() {
        let dl = display_list(&tree(
            "<div></div>",
            "div{width:20px;height:20px;background:#010000;\
               background-image:linear-gradient(90deg,#000200,#000003)}",
            400.0,
        ));
        assert_eq!(sketch(&dl), "fg");
    }

    /// A `background-image: url(…)` whose picture has arrived takes the same rung of the
    /// ladder a gradient takes — over the colour, under the border — and is laid out the way
    /// §CSS-BG-3 §2.4 and §2.9 say: copies of the picture's own size across the border box,
    /// starting at the padding box's corner, so a wallpaper reaches into the border's band.
    #[test]
    fn a_background_picture_lands_between_the_colour_and_the_border() {
        let dl = listed(
            "<div id=a></div>",
            "#a{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
             background:rgb(1,0,0) url(bg.png)}",
            &wallpapers("bg.png", 8, 8),
        );
        assert_eq!(
            sketch(&dl),
            "fpb",
            "colour, picture, border: {:?}",
            dl.items
        );
        let (area, origin, size, repeat, src) = tiled(&dl);
        assert_eq!(src, "bg.png");
        assert_eq!(
            area,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "the border box — the same rect the colour filled"
        );
        assert_eq!(
            origin,
            Pt { x: 2.0, y: 2.0 },
            "the copies start at the padding corner"
        );
        assert_eq!(
            size,
            Sz::new(8.0, 8.0),
            "nobody sized it, so a copy is the picture"
        );
        assert_eq!(
            repeat,
            BgRepeat::BOTH,
            "`repeat` is the initial value, and both axes take it"
        );
    }

    /// `background-position` is a wallpaper's own `<position>`, and the walk answers it with the
    /// same arithmetic that pins an `<img>`'s picture: the picture is laid down inside the
    /// padding box, and the room that leaves over is what a percentage is a share of. Where that
    /// puts the first copy is where the tiling is anchored; the painting area is still the whole
    /// border box, position or no position.
    #[test]
    fn a_wallpaper_sits_where_the_page_pins_it() {
        let pinned_to = |css: &str| {
            let dl = listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                     background:rgb(1,0,0) url(bg.png) {css}}}"
                ),
                &wallpapers("bg.png", 8, 8),
            );
            tiled(&dl)
        };
        // The positioning area is the padding box: 44 × 24 beginning two pixels inside a
        // border box of 48 × 28. An 8 × 8 picture leaves 36 across and 16 down to be shared.
        let (area, origin, _, repeat, _) = pinned_to("no-repeat");
        assert_eq!(
            area,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "positioned or not, it paints the box"
        );
        assert_eq!(
            origin,
            Pt { x: 2.0, y: 2.0 },
            "`0% 0%` is the padding corner"
        );
        assert_eq!(repeat, BgRepeat::NONE);

        let (_, origin, _, _, _) = pinned_to("no-repeat center");
        assert_eq!(
            origin,
            Pt { x: 20.0, y: 10.0 },
            "half the room left over, on both axes"
        );
        let (_, origin, _, _, _) = pinned_to("no-repeat 50% 50%");
        assert_eq!(origin, Pt { x: 20.0, y: 10.0 }, "which is what `center` is");
        let (_, origin, _, _, _) = pinned_to("no-repeat right bottom");
        assert_eq!(
            origin,
            Pt { x: 38.0, y: 18.0 },
            "the whole of the room, against the far edges"
        );
        let (_, origin, _, _, _) = pinned_to("no-repeat right 10px");
        assert_eq!(
            origin,
            Pt { x: 28.0, y: 10.0 },
            "ten of the 36 back from the right edge"
        );
        let (_, origin, _, _, _) = pinned_to("no-repeat 10px 5px");
        assert_eq!(
            origin,
            Pt { x: 12.0, y: 7.0 },
            "a distance is measured in from the near edge"
        );
        let (_, origin, _, _, _) = pinned_to("no-repeat -10px 0");
        assert_eq!(
            origin,
            Pt { x: -8.0, y: 2.0 },
            "and may pull the picture back over that edge"
        );

        // The rest of the copies hang off wherever the position put the first, so a positioned
        // tiling moves the whole pattern rather than leading the pattern with a gap.
        let (_, origin, _, repeat, _) = pinned_to("center");
        assert_eq!(origin, Pt { x: 20.0, y: 10.0 });
        assert_eq!(
            repeat,
            BgRepeat::BOTH,
            "`repeat` is still the initial value, position and all"
        );
    }

    /// `background-repeat` reaches the tiling as the two axes it is written on: `repeat-x` is
    /// `repeat no-repeat` and nothing else, a pair of keywords is one axis each in the order they
    /// were written, and the room an axis fills is the positioning area rather than the border box
    /// the picture paints over — which is why both rects travel (§CSS-BG-3 §2.8).
    #[test]
    fn each_axis_of_the_repeat_travels_with_the_tiling() {
        let repeated = |css: &str| {
            let dl = listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                     background:rgb(1,0,0) url(bg.png) {css}}}"
                ),
                &wallpapers("bg.png", 8, 8),
            );
            (tiled(&dl).3, positioned_over(&dl))
        };

        let (both, pad) = repeated("repeat");
        assert_eq!(both, BgRepeat::BOTH, "one keyword both axes take");
        assert_eq!(
            pad,
            Rect::new(2.0, 2.0, 44.0, 24.0),
            "the room an axis fills is the padding box, inside the box it paints"
        );

        assert_eq!(
            repeated("repeat-x").0,
            BgRepeat::X,
            "`repeat-x` is `repeat no-repeat`"
        );
        assert_eq!(
            repeated("repeat-y").0,
            BgRepeat::Y,
            "and `repeat-y` the other way round"
        );
        assert_eq!(
            repeated("space round").0,
            BgRepeat {
                x: RepeatAxis::Space,
                y: RepeatAxis::Round
            },
            "two keywords are two axes, in the order they were written"
        );
        assert_eq!(
            repeated("no-repeat").0,
            BgRepeat::NONE,
            "and one keyword leaves no axis one"
        );
    }

    /// `background-size` says how big a copy is drawn, and the grid's stride is that same size,
    /// so a size moves the whole pattern the way a position does. A percentage is a share of the
    /// positioning area's own side — the plain kind, not the `background-position` share of the
    /// room left over — and it is the sized copy, not the file, that decides how much room a
    /// position has left to share.
    #[test]
    fn a_sized_wallpaper_copies_the_picture_at_the_size_the_page_asked() {
        let sized_to = |size: &str| {
            let dl = listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                     background:url(bg.png) no-repeat;{size}}}"
                ),
                &wallpapers("bg.png", 8, 8),
            );
            tiled(&dl).2
        };
        // The positioning area is the padding box: 44 × 24. The picture is 8 × 8.
        assert_eq!(sized_to("background-size:16px 8px"), Sz::new(16.0, 8.0));
        assert_eq!(
            sized_to("background-size:22px"),
            Sz::new(22.0, 22.0),
            "one side given leaves the other to the picture's own ratio"
        );
        assert_eq!(
            sized_to("background-size:50%"),
            Sz::new(22.0, 22.0),
            "half the area's own side, not half the room a position would share"
        );
        assert_eq!(sized_to("background-size:50% 25%"), Sz::new(22.0, 6.0));
        assert_eq!(sized_to("background-size:auto 12px"), Sz::new(12.0, 12.0));
        assert_eq!(
            sized_to("background-size:auto auto"),
            Sz::new(8.0, 8.0),
            "which is what a page that sized nothing asked for"
        );
        // `cover` takes the scale that gets a copy over the area and `contain` the one that
        // keeps it inside: 44/8 is 5.5 and 24/8 is 3, and the picture keeps its square.
        assert_eq!(sized_to("background-size:cover"), Sz::new(44.0, 44.0));
        assert_eq!(sized_to("background-size:contain"), Sz::new(24.0, 24.0));

        // A shorthand writes the same size behind its slash, where a second `<position>`
        // might otherwise have been read.
        let dl = listed(
            "<div id=a></div>",
            "#a{width:36px;height:16px;padding:4px;background:url(bg.png) center / contain}",
            &wallpapers("bg.png", 8, 8),
        );
        let (_, origin, size, _, _) = tiled(&dl);
        assert_eq!(
            size,
            Sz::new(24.0, 24.0),
            "`/ contain` is a size, not a second place"
        );
        assert_eq!(
            origin,
            Pt { x: 10.0, y: 0.0 },
            "and the position is settled against it"
        );

        // A copy as big as the area leaves a position nothing to share, so the far corner it
        // was pinned to is the corner the area starts at.
        let dl = listed(
            "<div id=a></div>",
            "#a{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
             background:url(bg.png) no-repeat right bottom;background-size:44px 24px}",
            &wallpapers("bg.png", 8, 8),
        );
        assert_eq!(
            tiled(&dl).1,
            Pt { x: 2.0, y: 2.0 },
            "no room left over, so nowhere to move"
        );
    }

    /// An `auto` side is the picture's own ratio of the side the page did give, and that ratio
    /// is only in the file: a 4 × 8 sheet is twice as tall as it is wide at any size, which is
    /// what turns `cover` into a copy taller than the box it was meant to cover.
    #[test]
    fn an_auto_side_takes_the_picture_s_own_ratio() {
        let sized_to = |size: &str| {
            let dl = listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                     background:url(tall.png) no-repeat;{size}}}"
                ),
                &wallpapers("tall.png", 4, 8),
            );
            tiled(&dl).2
        };
        assert_eq!(sized_to("background-size:50%"), Sz::new(22.0, 44.0));
        assert_eq!(sized_to("background-size:auto 10px"), Sz::new(5.0, 10.0));
        // 44/4 is 11 and 24/8 is 3, and the ratio the picture came in decides the side neither
        // keyword names.
        assert_eq!(sized_to("background-size:cover"), Sz::new(44.0, 88.0));
        assert_eq!(sized_to("background-size:contain"), Sz::new(12.0, 24.0));
    }

    /// `background-attachment: fixed` asks the viewport the questions a wallpaper otherwise asks
    /// its own box — what a `cover` has to get over, what a percentage is a share of, and where
    /// the first copy stands — while the box stays the rect the copies are carried across and cut
    /// to (§CSS-BG-3 §2.5). What travels with the frame instead is the scope the picture is drawn
    /// in, which is the only answer a list written once for a whole page can give: the box keeps
    /// its place on the page and the pattern its place on the screen.
    #[test]
    fn a_fixed_wallpaper_is_counted_against_the_window() {
        let papered = |extra: &str| {
            listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                     background:url(bg.png) no-repeat center;{extra}}}"
                ),
                &wallpapers("bg.png", 8, 8),
            )
        };

        // The box is 48 × 28 and its padding box 44 × 24; the viewport is 400 × 800 and the picture
        // 8 × 8, which is what makes the two origins below a world apart.
        let dl = papered("background-attachment:scroll");
        assert_eq!(
            sketch(&dl),
            "pb",
            "the page's own wallpaper needs no scope of its own"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "painted over the border box"
        );
        assert_eq!(
            positioned_over(&dl),
            Rect::new(2.0, 2.0, 44.0, 24.0),
            "`scroll` counts its copies against the padding box it belongs to"
        );
        assert_eq!(
            tiled(&dl).1,
            Pt { x: 20.0, y: 10.0 },
            "centered in that box"
        );

        // `fixed`: the window is the room now, and the box is only the window the pattern is seen
        // through — the copies still stop at its edges.
        let dl = papered("background-attachment:fixed");
        assert_eq!(
            sketch(&dl),
            "[{p}]b",
            "the picture, drawn in the frame's own ground and cut to its box in the page's"
        );
        assert_eq!(
            positioned_over(&dl),
            Rect::new(0.0, 0.0, 400.0, 800.0),
            "the copies are counted against the viewport, not the box"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "and still painted over the box"
        );
        assert_eq!(
            tiled(&dl).1,
            Pt { x: 196.0, y: 396.0 },
            "`center` is the middle of the window, and the box keeps the piece that lands inside it"
        );

        // And the frame's ground is written once rather than once per frame: the walk is not asked
        // again when a page scrolls, so this same item — scope and all — is what the raster carries
        // down the page and draws as though the frame had never moved.
        let scrolled = |at: f32| {
            let mut t = tree(
                "<div id=a></div>",
                "#a{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                 background:url(bg.png) no-repeat center;background-attachment:fixed}",
                400.0,
            );
            t.scroll = Pt { x: 0.0, y: at };
            display_list_with_glyphs(&t, None, &wallpapers("bg.png", 8, 8))
        };
        let dl = scrolled(250.0);
        assert_eq!(
            sketch(&dl),
            "[{p}]b",
            "the same scope and the same cut, wherever the frame has got to"
        );
        assert_eq!(
            positioned_over(&dl),
            Rect::new(0.0, 0.0, 400.0, 800.0),
            "the same window"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "the same box, where layout left it"
        );
        assert_eq!(
            tiled(&dl).1,
            Pt { x: 196.0, y: 396.0 },
            "and the same piece of the pattern"
        );

        // Which room a `cover` has to get over is the same question asked of the same two areas,
        // and
        // a 48 × 28 box in a 400 × 800 window has two very different answers to it.
        let dl = papered("background-attachment:scroll;background-size:cover");
        assert_eq!(
            tiled(&dl).2,
            Sz::new(44.0, 44.0),
            "over the padding box, 44 × 44 is enough"
        );
        let dl = papered("background-attachment:fixed;background-size:cover");
        assert_eq!(
            tiled(&dl).2,
            Sz::new(800.0, 800.0),
            "over the window it takes a copy that big"
        );
    }

    /// A gradient is a background like any other and asks the same questions of the same two areas.
    /// A `fixed` one costs the walk one thing a wallpaper does not: the item fills the one rect it
    /// is
    /// handed, so drawing it the size of the window means cutting the part of that window a box may
    /// not claim back out of the page again.
    #[test]
    fn a_fixed_gradient_is_drawn_to_the_window_and_cut_to_the_box() {
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{width:100px;height:60px;background:linear-gradient(180deg,#010000,#000200);\
             background-attachment:fixed}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "[{g}]",
            "one gradient, in the frame's ground, cut to the box: {:?}",
            dl.items
        );
        match &dl.items[0] {
            PaintItem::PushClip(clip) => {
                assert_eq!(
                    clip.rect,
                    Rect::new(0.0, 0.0, 100.0, 60.0),
                    "the box keeps its own edges"
                );
            }
            other => panic!("expected the box's clip first, got {other:?}"),
        }
        assert!(
            matches!(dl.items[1], PaintItem::PushFixed),
            "the gradient, and nothing else, stands on the frame's ground: {:?}",
            dl.items
        );
        match &dl.items[2] {
            PaintItem::Gradient { rect, radii, .. } => {
                assert_eq!(
                    *rect,
                    Rect::new(0.0, 0.0, 400.0, 800.0),
                    "the window is its room"
                );
                assert!(
                    !radii.any(),
                    "and the window's corner, which is none at all"
                );
            }
            other => panic!("expected the gradient, got {other:?}"),
        }
    }

    /// The corner cuts the wallpaper the same way it cuts the fill, and the clip is the only
    /// mask the walk reaches for: a square box with the same picture painted no `[` at all.
    #[test]
    fn a_rounded_box_clips_its_wallpaper_to_the_corner() {
        let dl = listed(
            "<div id=a></div>",
            "#a{width:20px;height:20px;border-radius:6px;background:url(bg.png) no-repeat}",
            &wallpapers("bg.png", 8, 8),
        );
        assert_eq!(
            sketch(&dl),
            "[p]",
            "one clip, and it holds the picture alone"
        );
        let (area, origin, _, repeat, _) = tiled(&dl);
        assert_eq!(area, Rect::new(0.0, 0.0, 20.0, 20.0));
        assert_eq!(
            origin,
            Pt { x: 0.0, y: 0.0 },
            "no border and no padding to start past"
        );
        assert_eq!(
            repeat,
            BgRepeat::NONE,
            "`no-repeat` was read out of the shorthand"
        );
        match &dl.items[0] {
            PaintItem::PushClip(clip) => {
                assert_eq!(clip.rect, area, "the mask is the painting area");
                assert_eq!(
                    clip.radii.tl, 6.0,
                    "with the box's own corner, not a smaller one"
                );
            }
            other => panic!("expected the clip first, got {other:?}"),
        }
    }

    /// `background-clip` moves the area the whole of a background is painted over and cut back to.
    /// The three boxes are nested, so each answer is a smaller rect and a corner eaten by the edges
    /// standing outside it — the fill, the gradient and the wallpaper all three take the same one,
    /// and the border, the shadows and the ring are asked of the box whatever the background was
    /// cut to (§CSS-BG-3 §2.7).
    #[test]
    fn a_background_is_cut_to_the_box_the_page_names() {
        // A box of 48 × 28: a 2px border, 4px of padding, and a 6px corner written on the outside.
        // The padding box therefore begins at 2,2 and the content box at 6,6, and the same corner
        // is 6, 4 and 0 as it is seen from each of the three areas.
        let papered = |extra: &str| {
            listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                     border-radius:6px;background:rgb(1,0,0) url(bg.png) no-repeat;{extra}}}"
                ),
                &wallpapers("bg.png", 8, 8),
            )
        };
        let painted = |dl: &DisplayList| match &dl.items[0] {
            PaintItem::Fill { rect, radii, .. } => (*rect, radii.tl),
            other => panic!("expected the colour first, got {other:?}"),
        };
        let cut = |dl: &DisplayList| {
            dl.items
                .iter()
                .find_map(|it| match it {
                    PaintItem::PushClip(clip) => Some((clip.rect, clip.radii.tl)),
                    _ => None,
                })
                .expect("a rounded box clips its wallpaper to the corner")
        };

        // As it starts out: measured from inside the border, painted as far as it goes.
        let dl = papered("");
        assert_eq!(
            sketch(&dl),
            "f[p]b",
            "colour, wallpaper in its corner's clip, border"
        );
        assert_eq!(
            painted(&dl),
            (Rect::new(0.0, 0.0, 48.0, 28.0), 6.0),
            "all of the box"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "the picture paints it too"
        );
        assert_eq!(
            cut(&dl),
            (Rect::new(0.0, 0.0, 48.0, 28.0), 6.0),
            "and the box's own corner"
        );

        let dl = papered("background-clip:padding-box");
        assert_eq!(
            painted(&dl),
            (Rect::new(2.0, 2.0, 44.0, 24.0), 4.0),
            "inside the border, whose 2px ate 2 of the 6px corner on the way in"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(2.0, 2.0, 44.0, 24.0),
            "the picture is cut to it too"
        );
        assert_eq!(
            cut(&dl),
            (Rect::new(2.0, 2.0, 44.0, 24.0), 4.0),
            "mask and area agree"
        );

        let dl = papered("background-clip:content-box");
        assert_eq!(
            painted(&dl),
            (Rect::new(6.0, 6.0, 36.0, 16.0), 0.0),
            "where the content stands, and the corner is gone: 6px of border and padding ate it"
        );
        assert_eq!(tiled(&dl).0, Rect::new(6.0, 6.0, 36.0, 16.0));
        assert_eq!(
            sketch(&dl),
            "fpb",
            "no clip: the corner the box is rounded with is eaten by the way in, and the border \
             still paints over the background the clip stopped short of"
        );

        // A gradient is a background like any other and asks the same question of the same box.
        let shaded = display_list(&tree(
            "<div id=a></div>",
            "#a{width:36px;height:16px;padding:4px;background:rgb(1,0,0) \
             linear-gradient(90deg,#010000,#000003);background-clip:content-box}",
            400.0,
        ));
        match &shaded.items[1] {
            PaintItem::Gradient { rect, radii, .. } => {
                assert_eq!(
                    rect,
                    &Rect::new(4.0, 4.0, 36.0, 16.0),
                    "the content box, padding in"
                );
                assert_eq!(
                    radii.tl, 0.0,
                    "which has no corner to speak of on a square box"
                );
            }
            other => panic!("expected the gradient over the colour, got {other:?}"),
        }
    }

    /// `background-origin` moves the area a picture's copies are counted from — where the first
    /// one stands, what a percentage of its position is a share of, and how big a `cover` has to
    /// get over — while the area it is painted over stays where `background-clip` puts it. A
    /// background starts the two apart, and a page can write both at once: the first box of a
    /// `background` value is the one to count from, the second the one to cut back to
    /// (§CSS-BG-3 §2.7, §2.8).
    #[test]
    fn a_wallpaper_is_counted_from_the_box_the_page_names() {
        let papered = |extra: &str| {
            listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);\
                     background:rgb(1,0,0) url(bg.png) no-repeat;{extra}}}"
                ),
                &wallpapers("bg.png", 8, 8),
            )
        };

        // The three areas the copies can be counted in, and the copy's own corner in each of them.
        let dl = papered("");
        assert_eq!(
            positioned_over(&dl),
            Rect::new(2.0, 2.0, 44.0, 24.0),
            "inside the border"
        );
        assert_eq!(tiled(&dl).1, Pt { x: 2.0, y: 2.0 });
        let dl = papered("background-origin:border-box");
        assert_eq!(
            positioned_over(&dl),
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "all of the box"
        );
        assert_eq!(
            tiled(&dl).1,
            Pt { x: 0.0, y: 0.0 },
            "so the copy starts under the border"
        );
        let dl = papered("background-origin:content-box");
        assert_eq!(
            positioned_over(&dl),
            Rect::new(6.0, 6.0, 36.0, 16.0),
            "the content box"
        );
        assert_eq!(tiled(&dl).1, Pt { x: 6.0, y: 6.0 });
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "and it still paints over the border box, which the origin says nothing about"
        );

        // Where the room is measured decides where a share of it lands: an 8 × 8 copy leaves a
        // different amount over in each of the three areas for `right bottom` to spend.
        let dl = papered("background-origin:border-box;background-position:right bottom");
        assert_eq!(
            tiled(&dl).1,
            Pt { x: 40.0, y: 20.0 },
            "the far corner of all of the box"
        );
        let dl = papered("background-origin:content-box;background-position:right bottom");
        assert_eq!(
            tiled(&dl).1,
            Pt { x: 34.0, y: 14.0 },
            "the far corner of the content, 6px in"
        );
        let dl = papered("background-origin:content-box;background-size:cover");
        assert_eq!(
            tiled(&dl).2,
            Sz::new(36.0, 36.0),
            "a cover fills the room it stands in"
        );

        // Both boxes in one value, which is what a `background` written with two of them means.
        // A layer that names neither starts the pair back apart.
        let dl = papered("background:url(bg.png) no-repeat content-box border-box");
        assert_eq!(
            positioned_over(&dl),
            Rect::new(6.0, 6.0, 36.0, 16.0),
            "the first box counts"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "the second paints"
        );
        let dl = papered("background:url(bg.png) no-repeat");
        assert_eq!(
            positioned_over(&dl),
            Rect::new(2.0, 2.0, 44.0, 24.0),
            "counted from inside"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "painted to the far side"
        );

        // A wallpaper pinned to the window gives up the room it is counted in: the window is the
        // room. The box it may paint over it keeps.
        let dl = papered("background-origin:content-box;background-attachment:fixed");
        assert_eq!(
            sketch(&dl),
            "f[{p}]b",
            "the colour, then the picture in the frame's own ground, cut to the box"
        );
        assert_eq!(
            positioned_over(&dl),
            Rect::new(0.0, 0.0, 400.0, 800.0),
            "the window, whatever box the page counted from"
        );
        assert_eq!(
            tiled(&dl).0,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "the box is still the mask"
        );
    }

    /// A `background` with commas in it is a stack, and the painter walks it bottom-up: the layer
    /// the longhands reach goes first and whatever the page listed above it goes over that, each of
    /// them asked of its own two boxes — one to count its copies in, one to be cut back to. The
    /// colour under all of them follows the last layer of the list, which is the layer CSS gives it
    /// to (§CSS-BG-3 §2.1, §2.7, §2.8).
    #[test]
    fn a_background_stacks_one_wallpaper_over_another() {
        // The same box the two tests above use: 48 × 28 outside, a 2px border, 4px of padding, and
        // the content box beginning at 6,6 and 36 × 16 across.
        let papered = |extra: &str| {
            listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);{extra}}}"
                ),
                &stacked(8, 8),
            )
        };

        let dl = papered(
            "background:url(top.png) no-repeat right bottom content-box, \
             url(bottom.png) border-box",
        );
        assert_eq!(
            sketch(&dl),
            "ppb",
            "no colour in the stack, two wallpapers bottom-up, border"
        );
        let painted = tiles(&dl);
        assert_eq!(painted.len(), 2, "one item for every layer with a picture");
        assert_eq!(
            painted[0].0, "bottom.png",
            "the layer listed last is painted first"
        );
        assert_eq!(
            painted[0].1,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "and it paints all of the box"
        );
        assert_eq!(
            painted[0].2,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "counted from the same"
        );
        assert_eq!(
            painted[0].4,
            BgRepeat::BOTH,
            "its repeat is its own, and left at `repeat`"
        );
        assert_eq!(
            painted[1].0, "top.png",
            "the layer listed first rides over it"
        );
        assert_eq!(
            painted[1].1,
            Rect::new(6.0, 6.0, 36.0, 16.0),
            "cut to its own content box"
        );
        assert_eq!(
            painted[1].2,
            Rect::new(6.0, 6.0, 36.0, 16.0),
            "and counted from it as well"
        );
        assert_eq!(
            painted[1].3,
            Pt { x: 34.0, y: 14.0 },
            "its `right bottom` is the content's"
        );
        assert_eq!(
            painted[1].4,
            BgRepeat::NONE,
            "and its `no-repeat` is its own"
        );

        // A layer with no picture paints nothing and lets the layers under it through, so three
        // commas' worth of layers can be two pictures and a gap between them.
        let dl = papered("background:url(top.png), none, url(bottom.png) rgb(1,0,0)");
        assert_eq!(
            sketch(&dl),
            "fppb",
            "the middle layer writes no item and leaves no hole"
        );
        assert_eq!(tiles(&dl).len(), 2);

        // The colour is the last layer's and goes where that layer's clip puts it, wherever the
        // topmost layer of the same stack is painted.
        let dl = papered("background:url(top.png) border-box, rgb(1,0,0) content-box");
        assert_eq!(
            sketch(&dl),
            "fpb",
            "the bottom layer holds the colour and no picture"
        );
        match &dl.items[0] {
            PaintItem::Fill { rect, .. } => assert_eq!(
                rect,
                &Rect::new(6.0, 6.0, 36.0, 16.0),
                "the bottom layer's content box, not the border box the layer over it paints to"
            ),
            other => panic!("expected the colour first, got {other:?}"),
        }

        // A propagated background carries its whole stack: the canvas is painted from every
        // layer of the box it came from, and that box paints none of them a second time
        // (§CSS-BG-3 §2.11).
        let dl = listed(
            "<div id=a></div>",
            "body{background:url(top.png) no-repeat right bottom, url(bottom.png) rgb(1,0,0)}\
             #a{width:20px;height:20px;background:rgb(0,0,3)}",
            &stacked(8, 8),
        );
        assert_eq!(
            dl.backdrop,
            Color::rgb(1, 0, 0),
            "the frame is cleared to the colour the last layer carries"
        );
        assert_eq!(
            sketch(&dl),
            "ppf",
            "both layers on the canvas, then the box: {:?}",
            dl.items
        );
        let painted = tiles(&dl);
        assert_eq!(
            painted[0].0, "bottom.png",
            "bottom-up, as a box's own stack goes down"
        );
        assert_eq!(
            painted[0].1, dl.layer,
            "the canvas is the area a propagated layer paints"
        );
        assert_eq!(painted[1].0, "top.png");
        assert_eq!(
            painted[1].2, dl.layer,
            "and the room its copies are counted in"
        );
        assert_eq!(
            painted[1].3,
            Pt {
                x: dl.layer.w - 8.0,
                y: dl.layer.h - 8.0
            },
            "so `right bottom` is the far corner of the page and not of the body's box"
        );
    }

    /// One layer of a stack can be pinned to the window while the layer under it goes on standing
    /// with the page: `background-attachment` belongs to a layer and not to a background, so it is
    /// asked of each layer the way its two boxes are. Both directions are written down because a
    /// walk that asked the question of the box gets one of the two wrong whichever way the page
    /// listed them, and the one it gets wrong would be the layer the page bothered to name
    /// (§CSS-BG-3 §2.11).
    #[test]
    fn one_layer_of_a_stack_can_stand_while_the_rest_of_it_moves() {
        let papered = |extra: &str| {
            listed(
                "<div id=a></div>",
                &format!(
                    "#a{{width:36px;height:16px;padding:4px;border:2px solid rgb(3,0,0);{extra}}}"
                ),
                &stacked(8, 8),
            )
        };
        let padding = Rect::new(2.0, 2.0, 44.0, 24.0);
        let window = Rect::new(0.0, 0.0, 400.0, 800.0);
        let (middle, centre_of_the_page) = (Pt { x: 20.0, y: 10.0 }, Pt { x: 196.0, y: 396.0 });

        // The top layer pinned and the one under it left with the page: two grounds in one
        // background, and the box the only thing the two of them still have in common.
        let dl = papered(
            "background:url(top.png) no-repeat center fixed, \
             url(bottom.png) no-repeat center scroll",
        );
        assert_eq!(
            sketch(&dl),
            "p[{p}]b",
            "one layer in the frame's ground, the other in the page's"
        );
        let painted = tiles(&dl);
        assert_eq!(
            painted[0].0, "bottom.png",
            "the layer under it goes down first"
        );
        assert_eq!(painted[0].2, padding, "counted in its own padding box");
        assert_eq!(
            painted[0].3, middle,
            "and centered in that, which is the box's middle"
        );
        assert_eq!(painted[1].0, "top.png", "the pinned layer rides over it");
        assert_eq!(painted[1].2, window, "counted in the window instead");
        assert_eq!(
            painted[1].3, centre_of_the_page,
            "and centered in the page, not in the box"
        );
        assert_eq!(
            painted[1].1,
            Rect::new(0.0, 0.0, 48.0, 28.0),
            "and painted over its own box"
        );

        // The same two layers the other way round, which is the direction that catches a walk
        // reading the attachment off the box: the layer standing still is the one painted first.
        let dl = papered(
            "background:url(top.png) no-repeat center scroll, \
             url(bottom.png) no-repeat center fixed",
        );
        assert_eq!(
            sketch(&dl),
            "[{p}]pb",
            "the pinned layer is the bottom one this time"
        );
        let painted = tiles(&dl);
        assert_eq!(painted[0].0, "bottom.png");
        assert_eq!(painted[0].2, window, "pinned, so the window is its room");
        assert_eq!(painted[0].3, centre_of_the_page);
        assert_eq!(painted[1].0, "top.png");
        assert_eq!(
            painted[1].2, padding,
            "and the layer over it still belongs to the page"
        );
        assert_eq!(painted[1].3, middle);
    }

    /// An address the page has not got hold of — on the wire, refused, never asked for — is
    /// not a hole in the page: the box paints exactly what it painted before backgrounds had
    /// pictures, clip and all.
    #[test]
    fn a_wallpaper_that_never_arrives_paints_the_colour_behind_it() {
        let dl = listed(
            "<div id=a></div>",
            "#a{width:20px;height:20px;background:rgb(1,0,0) url(bg.png);border-radius:6px}",
            &Backgrounds::default(),
        );
        assert_eq!(
            sketch(&dl),
            "f",
            "the colour, and nothing that needs a picture"
        );
    }

    /// The same ask on the canvas, where it is the whole page's: a wallpaper pinned to the frame
    /// that never arrived leaves the layer the colour it was cleared to, and the frame's ground is
    /// entered only once something is to be drawn on it — a bracket around nothing is what the
    /// page writes when the picture is there, and nothing when it is not.
    #[test]
    fn a_pinned_canvas_wallpaper_that_never_arrives_enters_no_ground() {
        let dl = listed(
            "<div id=a></div>",
            "body{background:url(bg.png) fixed}#a{width:20px;height:20px}",
            &Backgrounds::default(),
        );
        assert_eq!(
            sketch(&dl),
            "",
            "no picture, and so no scope either: {:?}",
            dl.items
        );
    }

    #[test]
    fn opacity_wraps_the_whole_subtree() {
        let dl = display_list(&tree(
            "<div id=a><div id=b></div></div>",
            "#a{opacity:.5;width:20px;height:20px;background:#010000}\
             #b{width:10px;height:10px;background:#000200}",
            400.0,
        ));
        assert_eq!(sketch(&dl), "(ff)");
        match &dl.items[0] {
            PaintItem::PushOpacity(a) => assert_eq!(*a, 0.5),
            other => panic!("expected an opacity group, got {other:?}"),
        }
    }

    #[test]
    fn opacity_groups_an_element_once_not_once_per_box_inside_it() {
        // Mixed content invents a wrapper for the text, and both that wrapper and the
        // text run carry `opacity: .5` borrowed from `#a`. `#a` opened the group
        // already, and a second one around the same children would fade them twice.
        let dl = display_list(&tree(
            "<div id=a>text<div id=b></div></div>",
            "#a{opacity:.5;width:40px;height:40px;background:#010000}\
             #b{height:10px;background:#000200}",
            400.0,
        ));
        // One group for `#a`, nothing extra for the wrapper and text run inside it.
        assert_eq!(sketch(&dl), "(ff)");
    }

    #[test]
    fn only_the_element_that_wraps_mixed_content_clips() {
        // The anonymous block mixed content forces carries `overflow: hidden` borrowed
        // from `#o`, but its rect is just the line it holds: clipping to that would cut
        // on the wrapper's edge instead of the element's port.
        let dl = display_list(&tree(
            "<div id=o>text<div id=c></div></div>",
            "#o{position:relative;overflow:hidden;width:40px;height:40px;background:#010000}\
             #c{width:10px;height:10px;background:#000200}",
            400.0,
        ));
        // One port, the element's: the wrapper passes its content through untouched.
        assert_eq!(sketch(&dl), "f[f]");
    }

    #[test]
    fn a_fully_transparent_subtree_paints_nothing() {
        let dl = display_list(&tree(
            "<div id=a><div id=b></div></div>",
            "#a{opacity:0;width:20px;height:20px;background:#010000}\
             #b{width:10px;height:10px;background:#000200}",
            400.0,
        ));
        assert_eq!(sketch(&dl), "");
    }

    #[test]
    fn a_hidden_box_paints_nothing_and_a_visible_child_does() {
        let dl = display_list(&tree(
            "<div id=a><div id=b></div></div>",
            "#a{visibility:hidden;width:20px;height:20px;background:#010000}\
             #b{visibility:visible;width:10px;height:10px;background:#000200}",
            400.0,
        ));
        assert_eq!(fills(&dl), vec![GREEN]);
    }

    /// §17.5.5's list of what `collapse` reaches into the layout of is "row, row group, column, and
    /// column group elements", a cell being notable for its absence from it. Written on a cell the
    /// value is therefore the plain hiding the painter already obeys: the cell's own paint comes off
    /// the list, and the room it stands in stays the table's own business.
    /// The edges go with the rest of the cell, which is the half of §17.5.5 a table makes awkward:
    /// a table's rules are drawn from the cells' own boxes, so a cell that hid its colour but kept
    /// its border would leave a line down the table exactly where its edge stood. The painter never
    /// learned the new value — it asks only whether a box is `Visible`, and `collapse` is not — so
    /// what this holds is the free ride, and that it is the same free ride `hidden` gets.
    #[test]
    fn a_collapsed_cell_takes_its_border_off_the_list_too() {
        let html = "<table><tr><td id=a>words</td><td>others</td></tr></table>";
        let shown = sketch(&display_list(&tree(
            html,
            "#a{border:2px solid #010000}",
            400.0,
        )));
        let hidden = sketch(&display_list(&tree(
            html,
            "#a{visibility:hidden;border:2px solid #010000}",
            400.0,
        )));
        let collapsed = sketch(&display_list(&tree(
            html,
            "#a{visibility:collapse;border:2px solid #010000}",
            400.0,
        )));
        assert_eq!(shown, "b", "a bordered cell is one border item: {shown:?}");
        assert_eq!(
            collapsed, "",
            "and nothing at all when the cell is collapsed: the border goes with the background, \
             not a rule left where the cell's edge stood: {collapsed:?}"
        );
        assert_eq!(
            collapsed, hidden,
            "which is the hiding `hidden` gets, value aside: {collapsed:?} vs {hidden:?}"
        );
    }

    #[test]
    fn a_collapsed_cell_paints_as_a_hidden_one() {
        let html = "<table><tr><td id=a>words</td><td>others</td></tr></table>";
        let shown = fills(&display_list(&tree(html, "#a{background:#010000}", 400.0)));
        let hidden = fills(&display_list(&tree(
            html,
            "#a{visibility:hidden;background:#010000}",
            400.0,
        )));
        let collapsed = fills(&display_list(&tree(
            html,
            "#a{visibility:collapse;background:#010000}",
            400.0,
        )));
        assert!(
            shown.contains(&RED),
            "the cell's own colour is on the list while the cell is visible: {shown:?}"
        );
        assert!(
            !collapsed.contains(&RED),
            "and off the list when the cell is collapsed: {collapsed:?}"
        );
        assert_eq!(
            collapsed, hidden,
            "collapse on a cell is the hiding the painter already knows"
        );
    }

    /// §17.6.2: what a box of a collapsing table paints with is not the border its own style wrote
    /// but the one the layout settled for the line it stands on — half of it, in the style and colour
    /// of whichever neighbour's border won.
    #[test]
    fn a_collapsing_cell_paints_the_border_the_layout_settled_on() {
        let dl = display_list(&tree(
            "<table id=t><tr><td id=a>A</td><td id=b>B</td></tr></table>",
            "table#t{border-collapse:collapse}td{padding:0}#a{border:2px dashed #000003}\
             #b{border:6px solid #010000}",
            400.0,
        ));
        let borders: Vec<([f32; 4], [BorderStyle; 4], [Color; 4])> = dl
            .items
            .iter()
            .filter_map(|it| match it {
                PaintItem::Border {
                    widths,
                    styles,
                    colors,
                    ..
                } => Some((*widths, *styles, *colors)),
                _ => None,
            })
            .collect();
        let widths: Vec<[f32; 4]> = borders.iter().map(|b| b.0).collect();
        assert_eq!(
            widths,
            [[3.0, 3.0, 3.0, 1.0], [1.0, 3.0, 1.0, 1.0], [3.0; 4]],
            "the table's box carrying the outer half of the widest border on each line it bounds, \
             the two cells the inner halves, and the border that lost the line between them taking \
             up no room anywhere: {:?}",
            dl.items
        );
        assert_eq!(
            (borders[1].1[1], borders[1].2[1]),
            (BorderStyle::Solid, RED),
            "the shared edge worn by the border that won it, #a's own dashed blue having lost it"
        );
        assert_eq!(
            (borders[1].1[3], borders[1].2[3]),
            (BorderStyle::Dashed, BLUE),
            "the edge nobody else offered a border to staying #a's own"
        );
    }

    #[test]
    fn the_layer_covers_the_whole_page() {
        let t = tree("<div></div>", "div{width:20px;height:2000px}", 400.0);
        let dl = display_list(&t);
        assert!(dl.layer.h >= 2000.0, "a tall page is one tall layer");
        assert_eq!(dl.layer.w, 400.0, "and never narrower than the viewport");
    }

    /// The property the whole split rests on: hit testing walks the paint order
    /// backwards and the list walks it forwards, so the box a click answers to is
    /// the box painted last over that pixel.
    fn click_and_paint_agree(t: &LayoutTree, x: f32, y: f32) {
        let dl = display_list(t);
        let last = dl
            .items
            .iter()
            .rev()
            .find(|it| it.bounds().is_some_and(|r| r.contains(x, y)))
            .expect("something paints here");
        let mut front = Rect::ZERO;
        rect_of(&t.root, t.hit(x, y).remove(0), &mut front);
        assert_eq!(last.bounds(), Some(front), "the click and the pixels agree");
    }

    #[test]
    fn the_frontmost_box_at_a_point_is_the_last_item_covering_it() {
        click_and_paint_agree(
            &tree(
                "<div id=f></div><div id=b></div>",
                "#f{float:left;width:40px;height:40px;background:#010000}\
                 #b{height:40px;background:#000200}",
                400.0,
            ),
            10.0,
            10.0,
        );
    }

    #[test]
    fn a_negative_child_paints_behind_the_background_it_sits_in() {
        // Step 3 of §CSS21 Appendix E.2 beats step 4: a box with a negative `z-index`
        // goes under the background of a parent that does not form a stacking
        // context, which is why the parent's colour is the last one laid down.
        let t = tree(
            "<div id=p><div id=n></div></div>",
            "#p{position:relative;width:40px;height:40px;background:#010000}\
             #n{position:absolute;left:5px;top:5px;width:30px;height:30px;z-index:-1;background:#000200}",
            400.0,
        );
        assert_eq!(
            fills(&display_list(&t)),
            vec![GREEN, RED],
            "the parent's red covers the child that sank behind it"
        );
        click_and_paint_agree(&t, 10.0, 10.0);
    }

    #[test]
    fn a_stacking_context_keeps_its_negative_child_above_its_background() {
        // The same page with a resolved `z-index` on the parent: the parent is now a
        // stacking context, so its own background is step 1 and the negative child
        // is the first thing painted over it.
        let dl = display_list(&tree(
            "<div id=p><div id=n></div></div>",
            "#p{position:relative;z-index:0;width:40px;height:40px;background:#010000}\
             #n{position:absolute;left:5px;top:5px;width:30px;height:30px;z-index:-1;background:#000200}",
            400.0,
        ));
        assert_eq!(
            fills(&dl),
            vec![RED, GREEN],
            "inside a context the child stays on top"
        );
    }

    #[test]
    fn a_negative_buried_in_an_anonymous_wrapper_still_sinks_under_the_background() {
        // Mixed content puts the out-of-flow box inside an anonymous block, and an
        // anonymous box paints nothing of its own — it borrows the parent's style for
        // font metrics, not for paint — so there is no background in there for the
        // negative to hide behind. It is the nearest box that paints which owns it.
        let t = tree(
            "<div id=p><div id=n></div><p id=x></p></div>",
            "#p{position:relative;width:40px;height:40px;background:#010000}\
             #n{position:absolute;left:5px;top:5px;width:30px;height:30px;z-index:-1;background:#000200}\
             #x{height:10px}",
            400.0,
        );
        assert_eq!(
            fills(&display_list(&t)),
            vec![GREEN, RED],
            "the wrapper paints nothing, so the parent's red still lies over the child"
        );
        click_and_paint_agree(&t, 10.0, 10.0);
    }

    #[test]
    fn a_generated_box_does_not_repaint_the_style_it_borrows() {
        // Text fragments borrow the paragraph's computed style to get the font right,
        // and that style says `background: red`. Only the element paints it — otherwise
        // the list carries one redundant fill per word.
        let dl = display_list(&tree(
            "<p id=t>hello there world</p>",
            "#t{background:#010000}",
            400.0,
        ));
        assert_eq!(
            fills(&dl),
            vec![RED],
            "one fill for the paragraph, none for its words"
        );
    }

    #[test]
    fn flex_items_stack_by_order_then_z_index() {
        // A flex container sorts its items as one run: `order` decides first, and it
        // moves a box that block flow would have left where the markup put it. Flex
        // layout is not delegated yet, so the boxes are placed as blocks — the sort
        // reads the container's `display`, which is what a painter would obey.
        let dl = display_list(&tree(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;width:60px;height:20px}\
             #a{width:30px;height:20px;background:#010000;order:2}\
             #b{width:30px;height:20px;background:#000200;margin-top:-20px}",
            400.0,
        ));
        assert_eq!(
            fills(&dl),
            vec![GREEN, RED],
            "`#a` has the larger `order`, so it paints last"
        );
    }

    #[test]
    fn a_flex_item_stacks_on_its_z_index_alone() {
        // `z-index` applies to a flex item with `position: static`, which in block
        // flow would leave it in tree order — so the click here is the case where
        // the two models part company.
        let t = tree(
            "<div id=c><div id=a></div><div id=b></div></div>",
            "#c{display:flex;width:60px;height:20px}\
             #a{width:30px;height:20px;background:#010000;z-index:1}\
             #b{width:30px;height:20px;background:#000200;margin-top:-20px}",
            400.0,
        );
        let dl = display_list(&t);
        // Both items cover (10, 10); the one that paints last has to be `#a`.
        let last = dl
            .items
            .iter()
            .rev()
            .find(|it| it.bounds().is_some_and(|r| r.contains(10.0, 10.0)))
            .expect("the overlap paints");
        assert!(
            matches!(last, PaintItem::Fill { color, .. } if *color == RED),
            "`#a` stacks by `z-index` alone, got {last:?}"
        );
        click_and_paint_agree(&t, 10.0, 10.0);
    }

    /// The planes a list opens, in paint order — the matrices the rasteriser is handed, one
    /// per transformed box.
    fn planes(dl: &DisplayList) -> Vec<[f32; 6]> {
        dl.items
            .iter()
            .filter_map(|it| match it {
                PaintItem::PushTransform(m) => Some(*m),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_transformed_box_is_painted_in_a_plane_of_its_own() {
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{width:10px;height:10px;background:#000003;transform:translate(30px,40px)}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "Mfm",
            "the plane, the box's fill, and the plane closing: {:?}",
            dl.items
        );
        assert_eq!(
            planes(&dl),
            vec![[1.0, 0.0, 0.0, 1.0, 30.0, 40.0]],
            "a translation is itself however the plane is measured"
        );
    }

    #[test]
    fn an_identity_transform_costs_no_plane() {
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{width:10px;height:10px;background:#000003;transform:matrix(1,0,0,1,0,0)}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "f",
            "the paint a box with no transform at all would have: {:?}",
            dl.items
        );
        assert!(planes(&dl).is_empty());
    }

    #[test]
    fn a_plane_is_measured_from_the_middle_of_the_box() {
        // `transform-origin` defaults to the middle of the border box, and the matrix the
        // cascade settled carries no origin: the walk folds the centre in, so a scale is a
        // scale about the box's own middle. The box wears a 100px left margin, so its
        // border box is (100, 0, 10, 10) and its centre (105, 5).
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{margin:0 0 0 100px;width:10px;height:10px;background:#000003;transform:scale(2)}",
            400.0,
        ));
        assert_eq!(planes(&dl), vec![[2.0, 0.0, 0.0, 2.0, -105.0, -5.0]]);
    }

    #[test]
    fn a_page_can_name_the_point_its_transform_is_measured_from() {
        // `transform-origin: 0 0` puts the origin on the box's top-left corner, so a
        // scale about it grows the box right and down from where layout put it. The box
        // wears a 100px left margin, so its border box is (100, 0, 10, 10) and the origin
        // (100, 0): a scale of 2 about it maps (100, 0) to (100, 0) and (110, 10) to
        // (120, 20) — the plane `[2, 0, 0, 2, -100, 0]`.
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{margin:0 0 0 100px;width:10px;height:10px;background:#000003;transform-origin:0 0;transform:scale(2)}",
            400.0,
        ));
        assert_eq!(planes(&dl), vec![[2.0, 0.0, 0.0, 2.0, -100.0, 0.0]]);
    }

    #[test]
    fn a_percentage_origin_is_a_share_of_the_boxes_own_dimension() {
        // `100%` across is the box's own right edge — not the containing block's, and
        // not the room a picture leaves over: a percentage of a transform's origin is a
        // share of the reference box's width (§CSS-TRANSFORM-1 §5). The box is (100, 0,
        // 10, 10), so the origin is (110, 0) and a scale about it leaves that edge where
        // it is: (110, y) maps to (110, 2y) and (100, y) to (90, 2y).
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{margin:0 0 0 100px;width:10px;height:10px;background:#000003;transform-origin:100% 0;transform:scale(2)}",
            400.0,
        ));
        assert_eq!(planes(&dl), vec![[2.0, 0.0, 0.0, 2.0, -110.0, 0.0]]);
    }

    #[test]
    fn an_em_of_origin_is_measured_by_the_boxes_own_font() {
        // The cascade applied one declaration at a time, so an `em` of an origin travels
        // to the painter the way a picture's does, weighed by the font the box ends up
        // wearing: 2em of the default 16px is 32px in from the box's left edge — the
        // origin (132, 0) for a box at (100, 0), and a scale of 2 about it maps that
        // point to itself.
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{margin:0 0 0 100px;width:10px;height:10px;background:#000003;transform-origin:2em 0;transform:scale(2)}",
            400.0,
        ));
        assert_eq!(planes(&dl), vec![[2.0, 0.0, 0.0, 2.0, -132.0, 0.0]]);
    }

    #[test]
    fn a_transformed_box_carries_its_whole_subtree_into_the_plane() {
        let dl = display_list(&tree(
            "<div id=a><div id=b></div></div>",
            "#a{width:20px;height:20px;background:#000001;transform:translate(30px,0)}\
             #b{width:10px;height:10px;background:#000003}",
            400.0,
        ));
        assert_eq!(
            sketch(&dl),
            "Mffm",
            "the plane, the box's own background leading as the context it is, the child \
             inside it: {:?}",
            dl.items
        );
    }

    /// The whole of the change in one test: a page with a transformed box, walked to a list
    /// and rasterised to pixels — the box's rect where layout put it, its ink where the
    /// matrix says.
    #[test]
    fn a_page_wears_its_transform_as_pixels() {
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{width:10px;height:10px;background:#000003;transform:translate(30px,0)}",
            100.0,
        ));
        let frame = crate::raster::render(&dl, 100, 40);
        // The box was laid out at (0, 0) and its matrix carries the plane 30px right: the
        // ink is at (30, 0) and nowhere at (0, 0).
        assert_eq!(frame.pixel(30, 0), [0, 0, 3, 255]);
        assert_eq!(frame.pixel(39, 9), [0, 0, 3, 255]);
        assert_eq!(frame.pixel(0, 0), [0, 0, 0, 0]);
    }

    /// The origin a page writes, end to end: the same box and the same scale the middle
    /// test above measures — but `transform-origin: 0 0`, so the ink grows from the box's
    /// own top-left corner rather than from its middle.
    #[test]
    fn an_origin_a_page_writes_moves_the_ink_with_it() {
        let dl = display_list(&tree(
            "<div id=a></div>",
            "#a{width:10px;height:10px;background:#000003;transform-origin:0 0;transform:scale(2)}",
            100.0,
        ));
        let frame = crate::raster::render(&dl, 100, 40);
        // The box was laid out at (0, 0) and its origin is its own top-left corner: the
        // plane grows the box right and down to (20, 20). A scale about the middle would
        // have stopped at (15, 15), so (17, 17) carries ink only under the origin the
        // page wrote — and nothing past the corner the plane grew to.
        assert_eq!(frame.pixel(17, 17), [0, 0, 3, 255]);
        assert_eq!(frame.pixel(21, 21), [0, 0, 0, 0]);
    }
}

#[cfg(test)]
mod glyph_tests {
    //! The other tests in this file walk a list of rectangles, which is what a list was before
    //! anything could rasterise a glyph. These ask the questions that need words in the page: does a
    //! page of text come out of the walk as runs over a sheet, does a walk with no font to ask
    //! still come out as the rectangles it always was, and what does a property that cuts a
    //! background to the shape of the letters — `background-clip: text` — ask of a list of items.

    use super::tests::sketch;
    use super::*;
    use frits_core::geometry::{Pt, Sz};
    use frits_core::style::DecoStyle;
    use frits_css::{StyleEngine, Stylesheet};
    use frits_layout::{layout_flow, TextMeasurer};

    const RESET: &str = "html,body,div,p{margin:0;padding:0;border:0}";

    /// Parse, style, lay out and list `html`, holding the measurer open long enough to shape the
    /// words it just measured — the pair the engine's `relist` builds in one go.
    fn listed(html: &str, css: &str) -> DisplayList {
        listed_with_tree(html, css).0
    }

    /// The same page along with the tree it was listed from, for the questions only the layout
    /// can answer: where a word's baseline landed, and how far down a rule may run before it has
    /// left the line box it decorates.
    fn listed_with_tree(html: &str, css: &str) -> (DisplayList, LayoutTree) {
        let mut doc = frits_html::parse(html).doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(&format!("{RESET}{css}")));
        eng.restyle(&mut doc);
        let mut text = TextMeasurer::new();
        let viewport = Sz { w: 400.0, h: 300.0 };
        let (root, stats) = layout_flow(&doc, viewport, &mut text);
        let tree = LayoutTree {
            root,
            viewport,
            scroll_extent: stats.scroll,
            scroll: Pt::ZERO,
            boxes: stats.boxes,
            line_boxes: stats.line_boxes,
            micro: 0,
        };
        let mut glyphs = text.glyphs();
        let dl = display_list_with_glyphs(&tree, Some(&mut glyphs), &Backgrounds::default());
        assert_eq!(
            dl.glyph_count,
            glyphs.placed(),
            "the list counts what the sheet placed"
        );
        (dl, tree)
    }

    fn runs(dl: &DisplayList) -> Vec<&TextRun> {
        dl.items
            .iter()
            .filter_map(|item| match item {
                PaintItem::Text(run) => Some(run),
                _ => None,
            })
            .collect()
    }

    /// Every rule the list drew — `(x, y, w, thickness, colour, shape)`, a decoration's segment in
    /// layer space and the look the page asked for. Nothing else in these pages pushes a `Line`, so
    /// a rule here is a decoration.
    fn rules(dl: &DisplayList) -> Vec<(f32, f32, f32, f32, Color, DecoStyle)> {
        dl.items
            .iter()
            .filter_map(|item| match item {
                PaintItem::Line {
                    from,
                    to,
                    width,
                    color,
                    style,
                } => Some((from.0, from.1, to.0 - from.0, *width, *color, *style)),
                _ => None,
            })
            .collect()
    }

    /// Every word the tree placed: its text, the baseline it stands on, and the fragment box that
    /// holds it. `paint_text` asks the layout for exactly these three things per leaf.
    fn fragments<'b>(b: &'b LayoutBox, out: &mut Vec<(&'b str, f32, Rect)>) {
        if matches!(b.kind, BoxKind::Text) {
            if let (Some(text), Some(line)) = (b.text.as_ref(), b.lines.first()) {
                out.push((text.as_str(), line.rect.y + line.baseline, line.rect));
            }
        }
        for c in &b.children {
            fragments(c, out);
        }
    }

    #[test]
    fn a_page_of_words_becomes_runs_over_a_sheet() {
        let dl = listed(
            "<p>Visible words</p>",
            "p{color:rgb(10,20,30);font-size:24px}",
        );
        let runs = runs(&dl);
        assert_eq!(runs.len(), 2, "one run per word of the line: {runs:?}");
        assert!(runs.iter().all(|r| !r.quads.is_empty() && r.chars > 0));
        // The run paints in the colour the cascade settled on for the element, not on the sheet.
        for run in &runs {
            assert_eq!(run.color, Color::rgb(10, 20, 30));
        }
        let atlas = dl.atlas.clone().expect("quads that name a sheet need one");
        assert!(
            atlas.rgba.iter().any(|byte| *byte > 0),
            "coverage was rasterised into it"
        );
        for run in &runs {
            for q in &run.quads {
                assert!(
                    q.src.x >= 0.0
                        && q.src.y >= 0.0
                        && q.src.right() <= atlas.width as f32
                        && q.src.bottom() <= atlas.height as f32,
                    "every cell a quad names is inside the sheet that came with it"
                );
                assert!(q.dst.w > 0.0 && q.dst.h > 0.0);
            }
        }
        // Words sit after the boxes they belong to, never before them: a paragraph's background
        // is under its letters.
        let text_at = dl
            .items
            .iter()
            .position(|item| matches!(item, PaintItem::Text(_)))
            .expect("a run was pushed");
        assert!(dl.items[..text_at]
            .iter()
            .all(|item| !matches!(item, PaintItem::Text(_))));
    }

    #[test]
    fn a_walk_without_a_font_stays_rectangles() {
        let mut doc = frits_html::parse("<p>Invisible words</p>").doc;
        let mut eng = StyleEngine::new();
        eng.add_sheet(Stylesheet::parse(RESET));
        eng.restyle(&mut doc);
        let mut text = TextMeasurer::new();
        let viewport = Sz { w: 400.0, h: 300.0 };
        let (root, stats) = layout_flow(&doc, viewport, &mut text);
        let tree = LayoutTree {
            root,
            viewport,
            scroll_extent: stats.scroll,
            scroll: Pt::ZERO,
            boxes: stats.boxes,
            line_boxes: stats.line_boxes,
            micro: 0,
        };
        let dl = display_list(&tree);
        assert_eq!(
            dl.glyph_count, 0,
            "nothing was shaped, so nothing is counted"
        );
        assert!(
            dl.atlas.is_none(),
            "a list with no atlas asks the raster for no sheet"
        );
        assert!(runs(&dl).is_empty(), "and no run to blit from it");
        // The rules a decoration needs come out of the same shaping the letters do, so a walk
        // with no font cannot invent them: this list is the rectangles it always was.
        assert!(
            rules(&dl).is_empty(),
            "no font, no underline: {:?}",
            rules(&dl)
        );
    }

    #[test]
    fn an_underlined_word_gets_the_rule_the_font_asked_for() {
        let (dl, tree) = listed_with_tree(
            "<p><u>Inked</u> plain</p>",
            "p{margin:0;font-size:24px;color:rgb(10,20,30);background:rgb(250,250,250)}",
        );
        let mut words = Vec::new();
        fragments(&tree.root, &mut words);
        assert_eq!(words.len(), 2, "one fragment per word: {words:?}");
        assert_eq!(words[0].0, "Inked");
        let r = rules(&dl);
        assert_eq!(r.len(), 1, "one rule, for the underlined word alone: {r:?}");
        let (x, y, w, thickness, color, _) = r[0];
        assert_eq!(
            color,
            Color::rgb(10, 20, 30),
            "a decoration paints in the text's colour"
        );
        assert!(
            thickness >= 1.0,
            "a rule is at least a device pixel: {thickness}"
        );
        assert!(thickness < 6.0, "and not a slab at 24px: {thickness}");
        let (_, baseline, line) = words[0];
        assert!(
            (x - line.x).abs() < 2.0,
            "the rule starts where the word does: {x} vs {line:?}"
        );
        assert!(
            w > 20.0 && w < 120.0,
            "and spans the word, not the sentence: {w}"
        );
        // Under the baseline the letters stand on — so the font's offset kept its sign on the way
        // to screen coordinates — and by a fraction of this size, not a fixed number of pixels.
        assert!(
            y > baseline && y - baseline < 10.8,
            "underline at {y}, baseline at {baseline}"
        );
        assert!(
            y < line.bottom(),
            "and inside the line box it decorates: {y} vs {line:?}"
        );
    }

    /// One rule per decorated word, painted in reading order, and one run to go with each. Six of
    /// these eight words carry a descender, and a page that writes nothing asks for
    /// `text-decoration-skip-ink: auto` with it, so what arrives for a word is often the pieces of
    /// a rule rather than one rule — which is why the counting below is done against the word a
    /// piece is a piece of.
    #[test]
    fn every_word_keeps_its_own_rule_as_the_line_wraps() {
        let (dl, tree) = listed_with_tree(
            "<p><u>alphabet</u> <u>brackets</u> <u>chapters</u> <u>dominoes</u> \
             <u>elephant</u> <u>flooring</u> <u>gymnasium</u> <u>handwriting</u></p>",
            "p{margin:0;font-size:20px}",
        );
        let mut words = Vec::new();
        fragments(&tree.root, &mut words);
        let r = rules(&dl);
        assert_eq!(runs(&dl).len(), words.len(), "one run per decorated word");
        let mut lowest = 0.0f32;
        for (word, baseline, line) in &words {
            // The rules of one word are those below its baseline, within a line's distance of it,
            // and inside its extent: two fragments of one line never overlap across, and the same
            // word reappearing on the next line is a different fragment with a baseline of its own.
            let pieces: Vec<_> = r
                .iter()
                .filter(|(x, y, w, _, _, _)| {
                    *y > *baseline
                        && y - baseline < 9.0
                        && *x >= line.x - 0.5
                        && x + w <= line.right() + 0.5
                })
                .collect();
            assert!(!pieces.is_empty(), "{word}: no rule under it at all: {r:?}");
            for (_, y, _, thickness, _, _) in &pieces {
                assert!(
                    *y < line.bottom(),
                    "{word}: rule at {y} left its line {line:?}"
                );
                assert!(*thickness >= 1.0, "{word}: {thickness}");
                // Pieces of one word's rule are one rule: the same height and the same weight, or
                // the shaping put a second rule under a word that asked for one.
                assert_eq!(*y, pieces[0].1, "{word}: pieces of one rule: {pieces:?}");
                assert_eq!(*thickness, pieces[0].3, "{word}: of one weight: {pieces:?}");
            }
            let covered: f32 = pieces.iter().map(|p| p.2).sum();
            let width = line.right() - line.x;
            assert!(
                width - covered < width / 3.0,
                "{word}: the letters took more of the rule than the rule kept: {pieces:?}"
            );
            // A gap is one letter's ink and the room the rule keeps on either side of it, never a
            // whole syllable: the rule broke where the ink is and not somewhere it fancied.
            for pair in pieces.windows(2) {
                let gap = pair[1].0 - (pair[0].0 + pair[0].2);
                assert!(
                    (0.5..20.0).contains(&gap),
                    "{word}: not a gap a letter left: {pieces:?}"
                );
            }
            let last = pieces[pieces.len() - 1];
            // Painted in reading order: a rule never lands above one that came before it, so a
            // wrapped line decorates line by line rather than in a heap at the top of the page.
            assert!(
                last.1 >= lowest - 0.001,
                "{word}: out of order at {} after {lowest}",
                last.1
            );
            lowest = last.1;
        }
        // The words are longer than this viewport is wide in total, so at least one rule had to
        // come down to a second line — the point of the walk being per fragment, not per box.
        let first_line = words[0].2.y;
        assert!(
            words.iter().any(|(_, _, line)| line.y > first_line),
            "expected a wrap"
        );
    }

    #[test]
    fn a_strikeout_sits_under_where_the_overline_lands() {
        let dl = listed(
            "<p><s>struck</s> <i class=o>crowned</i></p>",
            "p{margin:0;font-size:28px;color:rgb(1,2,3)} .o{text-decoration:overline}",
        );
        let r = rules(&dl);
        assert_eq!(r.len(), 2, "one rule per decorated word: {r:?}");
        let (_, strike, _, _, _, _) = r[0];
        let (_, over, _, _, _, _) = r[1];
        assert!(
            over < strike,
            "the overline is the higher of the two: {over} vs {strike}"
        );
        // Both take the colour of the text they run through, and neither one spans the whole
        // paragraph: a decoration belongs to the word that asked for it.
        for (x, _, w, _, color, _) in &r {
            assert_eq!(
                *color,
                Color::rgb(1, 2, 3),
                "currentColor, which is what it inherited"
            );
            assert!(*w > 20.0 && *w < 160.0, "one word wide from {x}: {w}");
        }
    }

    /// The three longhands of a decoration's look, written in one shorthand: the rule the walk
    /// hands the painter is the one the page described, and not the font's own solid rule in the
    /// text's colour that a page with nothing in it would have got.
    #[test]
    fn a_decoration_takes_the_look_the_page_asked_for() {
        let dl = listed(
            "<p>Ruled</p>",
            "p{margin:0;font-size:24px;color:rgb(10,20,30);\
             text-decoration:underline 3px dashed rgb(200,30,40)}",
        );
        let r = rules(&dl);
        assert_eq!(r.len(), 1, "one rule for the one word: {r:?}");
        let (x, y, w, thickness, color, shape) = r[0];
        assert_eq!(
            color,
            Color::rgb(200, 30, 40),
            "the rule's own colour, not the text's"
        );
        assert_eq!(
            thickness, 3.0,
            "the weight the page asked for, not the font's"
        );
        assert_eq!(shape, DecoStyle::Dashed, "and the shape it asked for");
        assert!(
            w > 20.0,
            "still one word wide, however it is drawn: {x}+{w} at {y}"
        );
    }

    /// A rule the page gave no weight to — `auto`, or `from-font` spelled out — is drawn at the
    /// metric the font carries for it, which is what the shaping measured when it placed the
    /// letters. Spelling the initial value out changes nothing about the rule.
    #[test]
    fn a_weight_that_was_not_asked_for_comes_from_the_font() {
        let plain = rules(&listed(
            "<p>Ruled</p>",
            "p{margin:0;font-size:24px;text-decoration:underline}",
        ));
        let spelled = rules(&listed(
            "<p>Ruled</p>",
            "p{margin:0;font-size:24px;text-decoration:underline from-font}",
        ));
        assert_eq!(plain.len(), 1, "and {} to compare", spelled.len());
        let (_, _, _, plain_w, _, shape) = plain[0];
        let (_, _, _, spelled_w, _, _) = spelled[0];
        assert_eq!(
            plain_w, spelled_w,
            "`from-font` is the initial value, written out"
        );
        assert_eq!(
            shape,
            DecoStyle::Solid,
            "which is a solid rule until the page says otherwise"
        );
        assert!(
            plain_w >= 1.0 && plain_w < 6.0,
            "the font's own weight at 24px: {plain_w}"
        );
    }

    /// The line and its look come down the tree together. `text-decoration-color` is not an
    /// inherited property, but the rule a paragraph asks for runs on over its descendants' words,
    /// and the colour, weight and shape it runs on in are the paragraph's — while the letters
    /// themselves keep the colour their own cascade settled on.
    #[test]
    fn a_rule_keeps_the_look_of_the_box_that_drew_it() {
        let dl = listed(
            "<p>plain <span class=c>inked</span></p>",
            "p{margin:0;font-size:24px;color:rgb(10,20,30);\
             text-decoration:underline double rgb(200,0,0)}\
             .c{color:rgb(0,0,120)}",
        );
        let r = rules(&dl);
        assert_eq!(
            r.len(),
            2,
            "one rule per word of the decorated paragraph: {r:?}"
        );
        for (_, _, _, _, color, shape) in &r {
            assert_eq!(
                *color,
                Color::rgb(200, 0, 0),
                "the paragraph's red, over both words"
            );
            assert_eq!(*shape, DecoStyle::Double, "and the paragraph's shape");
        }
        let inks: Vec<Color> = runs(&dl).iter().map(|run| run.color).collect();
        assert!(
            inks.contains(&Color::rgb(0, 0, 120)),
            "the span's letters still paint in the span's own colour: {inks:?}"
        );
        assert!(
            inks.contains(&Color::rgb(10, 20, 30)),
            "and the paragraph's in the paragraph's"
        );
    }

    /// Where a rule sits is as much the page's to say as what it looks like:
    /// `text-underline-offset` moves an underline by the distance written, and leaves the two rules
    /// that property does not reach — a strikeout and an overline — on the metrics they have. A
    /// moved rule is otherwise the rule it was: the same word, the same weight, the same look.
    #[test]
    fn an_underline_stands_off_the_distance_the_page_asked_for() {
        let ruled = |css: &str| rules(&listed("<p>Ruled</p>", css));
        let plain = ruled("p{margin:0;font-size:24px;text-decoration:underline}");
        let moved = ruled(
            "p{margin:0;font-size:24px;text-decoration:underline;text-underline-offset:12px}",
        );
        assert_eq!(plain.len(), 1, "one rule for the one word: {plain:?}");
        assert_eq!(moved.len(), 1, "{moved:?}");
        let (x, y, w, thickness, color, shape) = plain[0];
        let (new_x, new_y, new_w, new_thickness, new_color, new_shape) = moved[0];
        assert!(
            (new_y - (y + 12.0)).abs() < 0.01,
            "a dozen pixels further down: {y} to {new_y}"
        );
        assert_eq!((new_x, new_w), (x, w), "over the same word it ruled before");
        assert_eq!(new_thickness, thickness, "of the same weight,");
        assert_eq!(
            (new_color, new_shape),
            (color, shape),
            "and the same rule otherwise"
        );

        // An em is this element's own font size, and `auto` spelled out is the same distance as
        // `auto` left out: no distance of the page's, and the font's own position.
        let em = ruled(
            "p{margin:0;font-size:24px;text-decoration:underline;text-underline-offset:0.5em}",
        );
        assert!(
            (em[0].1 - (y + 12.0)).abs() < 0.01,
            "half of twenty-four pixels: {:?}",
            em[0]
        );
        let spelled = ruled(
            "p{margin:0;font-size:24px;text-decoration:underline;text-underline-offset:auto}",
        );
        assert_eq!(
            spelled, plain,
            "`auto` is where the font puts the rule anyway"
        );

        // A strikeout and an overline, written on the same page with the same distance on it, are
        // placed exactly where they would have been without it.
        let struck = rules(&listed("<p><s>Ruled</s></p>", "p{margin:0;font-size:24px}"));
        let struck_off = rules(&listed(
            "<p><s>Ruled</s></p>",
            "p{margin:0;font-size:24px;text-underline-offset:12px}",
        ));
        assert_eq!(
            struck.len(),
            1,
            "the UA sheet strikes `<s>` through: {struck:?}"
        );
        assert_eq!(struck, struck_off, "and a strikeout keeps its own metric");
        let crowned = ruled("p{margin:0;font-size:24px;text-decoration:overline}");
        let crowned_off =
            ruled("p{margin:0;font-size:24px;text-decoration:overline;text-underline-offset:12px}");
        assert_eq!(crowned.len(), 1, "{crowned:?}");
        assert_eq!(crowned, crowned_off, "and so does an overline");

        // And the distance travels with the rule rather than staying with the box that wrote it: a
        // `<span>` with a colour of its own takes the paragraph's stand-off the way it takes the
        // paragraph's red.
        let words = rules(&listed(
            "<p>plain <span class=c>inked</span></p>",
            "p{margin:0;font-size:24px;text-decoration:underline}.c{color:rgb(0,0,120)}",
        ));
        let raised = rules(&listed(
            "<p>plain <span class=c>inked</span></p>",
            "p{margin:0;font-size:24px;text-decoration:underline;text-underline-offset:10px}\
             .c{color:rgb(0,0,120)}",
        ));
        assert_eq!(
            words.len(),
            2,
            "one rule per word of the decorated paragraph: {words:?}"
        );
        assert_eq!(raised.len(), 2, "{raised:?}");
        for (off, still) in raised.iter().zip(words.iter()) {
            assert!(
                (off.1 - still.1 - 10.0).abs() < 0.01,
                "both words stand off the paragraph's distance: {off:?} against {still:?}"
            );
        }
    }
    /// The two distances a page writes for a rule — its weight and its stand-off — are measured by
    /// the font of the box the rule is drawn under, and that font is the element's own. The cascade
    /// has only a font half settled where a declaration is applied, so both travel as lengths to the
    /// shaping that draws the rule: a `font-size` written after them has nothing to say about it, and
    /// a bigger one doubles what they asked for.
    #[test]
    fn a_rule_weighs_and_stands_off_by_the_font_it_is_drawn_under() {
        let ruled = |size: f32, decl: &str| {
            let put = |font_first: bool| {
                let css = if font_first {
                    format!("p{{margin:0;font-size:{size}px;{decl}}}")
                } else {
                    format!("p{{margin:0;{decl};font-size:{size}px}}")
                };
                rules(&listed("<p>Ruled</p>", &css))
            };
            let before = put(false);
            assert_eq!(
                put(true),
                before,
                "`{decl}` written on either side of the font it is measured by"
            );
            before
        };
        let plain = ruled(24.0, "text-decoration:underline");
        let bigger_plain = ruled(48.0, "text-decoration:underline");
        assert_eq!(plain.len(), 1, "{plain:?}");
        let (x, y, w, _, _, _) = plain[0];
        let (_, bigger_y, _, _, _, _) = bigger_plain[0];

        // Half of the box's own font, whichever side the size was written on.
        let weighed = ruled(
            24.0,
            "text-decoration:underline;text-decoration-thickness:0.5em",
        );
        assert_eq!((weighed[0].0, weighed[0].2), (x, w), "over the same word");
        assert!(
            (weighed[0].3 - 12.0).abs() < 0.01,
            "half of twenty-four: {weighed:?}"
        );
        // The same declaration over twice the font draws twice the rule, which is what a fold made
        // before the font landed could not have done.
        let weighed_big = ruled(
            48.0,
            "text-decoration:underline;text-decoration-thickness:0.5em",
        );
        assert!(
            (weighed_big[0].3 - 24.0).abs() < 0.01,
            "half of forty-eight: {weighed_big:?}"
        );

        // A stand-off keeps each term of a sum for its own figure, and the em's is this box's.
        let stood = ruled(
            24.0,
            "text-decoration:underline;text-underline-offset:calc(0.5em + 2px)",
        );
        assert!(
            (stood[0].1 - (y + 14.0)).abs() < 0.01,
            "half of twenty-four, and two: {stood:?}"
        );
        let stood_big = ruled(
            48.0,
            "text-decoration:underline;text-underline-offset:calc(0.5em + 2px)",
        );
        assert!(
            (stood_big[0].1 - (bigger_y + 26.0)).abs() < 0.01,
            "half of forty-eight, and the same two pixels: {stood_big:?}"
        );
    }

    /// `text-decoration-skip-ink`: an underline stops where a descender hangs through it and starts
    /// again past it, which is what a page gets for asking nothing and what `none` asks it not to
    /// do. A strikeout is not this property's to break, and `all` — the word for giving way even in
    /// a font whose own ink runs across its rule — comes to the same pieces here, because this
    /// engine gives way wherever ink reaches the stripe a rule is drawn in.
    #[test]
    fn a_rule_steps_around_the_letters_it_would_cross() {
        let ruled = |skip: &str| {
            let (dl, tree) = listed_with_tree(
                "<p><u>type</u> and <s>struck</s></p>",
                &format!("p{{margin:0;font-size:24px;text-decoration:underline{skip}}}"),
            );
            let mut words = Vec::new();
            fragments(&tree.root, &mut words);
            let words: Vec<(String, f32, Rect)> = words
                .into_iter()
                .map(|(w, b, l)| (w.to_string(), b, l))
                .collect();
            (rules(&dl), words)
        };
        let (auto, words) = ruled("");
        let (whole, _) = ruled(";text-decoration-skip-ink:none");
        let (everywhere, _) = ruled(";text-decoration-skip-ink:all");
        assert_eq!(
            words[0].0, "type",
            "the underlined word comes first: {words:?}"
        );
        let (baseline, line) = (words[0].1, words[0].2);
        // Two fragments of one line never overlap across, so the underline of the first word is the
        // rules below its baseline and inside its extent.
        type Ruled = (f32, f32, f32, f32, Color, DecoStyle);
        let under = |r: &[Ruled]| -> Vec<Ruled> {
            r.iter()
                .filter(|(x, y, w, _, _, _)| {
                    *y > baseline && *x >= line.x - 0.5 && x + w <= line.right() + 0.5
                })
                .copied()
                .collect()
        };
        let (pieces, unbroken) = (under(&auto), under(&whole));
        assert_eq!(
            unbroken.len(),
            1,
            "`none` runs the rule through the letters: {unbroken:?}"
        );
        assert!(
            pieces.len() > 1,
            "a `y` hangs through the rule and leaves it in pieces: {pieces:?}"
        );
        // The same rule at the same height and weight, with room taken out of it where the ink is.
        assert_eq!(
            pieces[0].1, unbroken[0].1,
            "the broken rule sits where the whole one sat"
        );
        assert_eq!(
            pieces[0].3, unbroken[0].3,
            "and at the weight it was drawn at"
        );
        let drawn: f32 = pieces.iter().map(|p| p.2).sum();
        assert!(
            drawn < unbroken[0].2 - 4.0,
            "the pieces together are narrower than the rule they came from: {drawn} of {}",
            unbroken[0].2
        );
        assert_eq!(
            under(&everywhere),
            pieces,
            "`all` gives way wherever `auto` does"
        );
        // A strikeout goes through the body of the word whatever the underline does about ink.
        let struck: Vec<_> = auto
            .iter()
            .filter(|(_, y, ..)| *y < baseline)
            .copied()
            .collect();
        let struck_whole: Vec<_> = whole
            .iter()
            .filter(|(_, y, ..)| *y < baseline)
            .copied()
            .collect();
        assert_eq!(
            struck.len(),
            1,
            "one strikeout, and a whole one: {struck:?}"
        );
        assert_eq!(
            struck, struck_whole,
            "the same whether the underline stepped aside or not"
        );
    }

    /// A background cut to letters is bracketed by the words it was cut to, and the bracket closes
    /// before the box's own border: the walk could not lay the background down where a background
    /// goes until it had been through the boxes below this one for the letters, so it walks the box
    /// with the background held back and puts it into the list at the rung the background owns —
    /// under the border and over whatever sank behind the box (§CSS-BG-3 §2.7, §CSS21 Appendix E.2).
    #[test]
    fn a_background_cut_to_letters_is_bracketed_by_the_words_it_came_from() {
        let dl = listed(
            "<p id=a>set</p>",
            "#a{margin:0;width:120px;background:rgb(1,0,0);background-clip:text}",
        );
        assert_eq!(
            sketch(&dl),
            "<f>t",
            "the colour inside its letters, the letters themselves whole: {:?}",
            dl.items
        );
        let cut = match &dl.items[0] {
            PaintItem::PushTextClip(quads) => quads.clone(),
            other => panic!("the background goes down inside the letters, not outside: {other:?}"),
        };
        let shown = &runs(&dl)[0].quads;
        assert_eq!(
            cut.len(),
            shown.len(),
            "one word, and the cut holds exactly its letters"
        );
        assert!(
            cut.iter()
                .zip(shown)
                .all(|(cut, run)| cut.quad.dst == run.dst && cut.quad.src == run.src),
            "the cut is made of the very quads the words are drawn from, not a copy of their box: \
             {cut:?} against {shown:?}"
        );
        assert!(
            cut.iter().all(|q| q.clip.is_none()),
            "nothing on this page clips a word, so the cut asks for no clip either: {cut:?}"
        );
    }

    /// A word's shadow goes down under the word it was cast from, and a page that wrote several wrote
    /// them topmost first — so they arrive on the list bottom-up, the last the page named laid down
    /// before the first. Each copy is the run's own letters moved to where its shadow sits and given
    /// that shadow's own softness, never a box the size of the word, so a shadow cannot drift away
    /// from the ink it was cast from (§CSS-TEXT-DECOR-3 §4).
    #[test]
    fn a_word_lays_its_shadows_under_itself_last_written_first() {
        let dl = listed(
            "<p id=a>set</p>",
            "#a{margin:0;color:rgb(0,0,0);text-shadow:1px 2px rgb(1,0,0),4px 8px 3px rgb(0,0,1)}",
        );
        assert_eq!(
            sketch(&dl),
            "SSt",
            "two shadows, then the word that casts them: {:?}",
            dl.items
        );
        let cast: Vec<(Color, f32, Vec<GlyphQuad>)> = dl
            .items
            .iter()
            .filter_map(|it| match it {
                PaintItem::TextShadow { color, blur, quads } => {
                    Some((*color, *blur, quads.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(cast.len(), 2, "one item for each shadow the page wrote");
        let letters = &runs(&dl)[0].quads;
        assert!(
            !letters.is_empty(),
            "and the word itself is on the list to be cast from"
        );
        let moved = |x: f32, y: f32| -> Vec<Rect> {
            letters
                .iter()
                .map(|q| Rect::new(q.dst.x + x, q.dst.y + y, q.dst.w, q.dst.h))
                .collect()
        };
        // Painted bottom-up, so the blue the page wrote last is the one laid first.
        assert_eq!(
            cast[0].0,
            Color::rgb(0, 0, 1),
            "the last written goes down under the rest"
        );
        assert_eq!(
            cast[1].0,
            Color::rgb(1, 0, 0),
            "and the first written lies on top of it"
        );
        assert_eq!(
            (cast[0].1, cast[1].1),
            (3.0, 0.0),
            "each keeping its own softness"
        );
        assert_eq!(
            cast[0].2.iter().map(|q| q.dst).collect::<Vec<Rect>>(),
            moved(4.0, 8.0),
            "the word's own letters, stood where this shadow sits"
        );
        assert_eq!(
            cast[1].2.iter().map(|q| q.dst).collect::<Vec<Rect>>(),
            moved(1.0, 2.0),
            "and the same again for the one on top"
        );
        assert!(
            cast.iter().all(|(_, _, qs)| qs.len() == letters.len()
                && qs.iter().zip(letters.iter()).all(|(s, l)| s.src == l.src)),
            "the very texels the word is blitted from, so the two cannot drift apart"
        );
    }

    /// `color: transparent` over a written shadow is a word the page shows — in its shadow if nowhere
    /// else — so the walk shapes it even though nothing will be blitted of it. This is the same
    /// leave-taking `background-clip: text` needed, taken for the same reason: what is wanted is the
    /// shape, and the shape is worth having whether the ink that came with it is any colour or
    /// none (§CSS-TEXT-DECOR-3 §4).
    #[test]
    fn a_word_with_no_ink_of_its_own_still_casts_the_shadow_it_was_writ() {
        let dl = listed(
            "<p id=a>set</p>",
            "#a{margin:0;color:transparent;text-shadow:2px 2px rgb(0,0,1)}",
        );
        assert_eq!(
            sketch(&dl),
            "St",
            "the shadow, and the shape it was cast from: {:?}",
            dl.items
        );
        assert_eq!(
            runs(&dl)[0].color.a,
            0,
            "the words themselves draw nothing at all"
        );
        let cast = match &dl.items[0] {
            PaintItem::TextShadow { color, blur, quads } => (*color, *blur, quads.clone()),
            other => panic!("a shadow is laid under the words, not instead of them: {other:?}"),
        };
        assert_eq!(
            (cast.0, cast.1),
            (Color::rgb(0, 0, 1), 0.0),
            "the colour is the shadow's own"
        );
        let letters = &runs(&dl)[0].quads;
        assert_eq!(
            cast.2.len(),
            letters.len(),
            "as many copies as there are letters"
        );
        assert!(
            cast.2
                .iter()
                .zip(letters.iter())
                .all(|(s, l)| (s.dst.x - (l.dst.x + 2.0)).abs() < 0.01
                    && (s.dst.y - (l.dst.y + 2.0)).abs() < 0.01),
            "each stood two pixels down and two along, which is what the page asked for"
        );
    }

    /// The border, the shadows and the ring of a box are not a background, so a page that cuts its
    /// background to letters still gets a whole ring. What the cut brackets is the colour and the
    /// layers, and nothing the box itself is drawn with.
    #[test]
    fn the_ring_of_a_box_whose_background_is_cut_to_letters_keeps_its_edges() {
        let dl = listed(
            "<p id=a>set</p>",
            "#a{margin:0;width:120px;border:2px solid rgb(0,2,0);background:rgb(1,0,0);background-clip:text}",
        );
        assert_eq!(
            sketch(&dl),
            "<f>bt",
            "the bracket closes before the box's own edge is drawn: {:?}",
            dl.items
        );
    }

    /// The word a page set no colour for is the word this property is written for: `color:
    /// transparent` over `background-clip: text` holds the ink back so that the background shows
    /// through the letters. A colourless word is left off the list as a rule, since it has nothing to
    /// draw with — but where a cut above it wants its shape it is shaped and put down like any other,
    /// inked with a colour that draws nothing.
    #[test]
    fn a_word_with_no_colour_still_lends_its_shape_to_the_cut_above_it() {
        let dl = listed(
            "<p id=a>set</p>",
            "#a{margin:0;width:120px;color:transparent;background:rgb(1,0,0);background-clip:text}",
        );
        assert_eq!(
            sketch(&dl),
            "<f>t",
            "the word stands on the list beside the background it lends its shape to: {:?}",
            dl.items
        );
        let words = runs(&dl);
        assert_eq!(words.len(), 1, "one word, and it is on the list: {words:?}");
        assert!(
            !words[0].quads.is_empty(),
            "shaped like any other word: {:?}",
            words[0]
        );
        assert_eq!(
            words[0].color,
            Color::TRANSPARENT,
            "and inked with nothing, so the cut is what shows"
        );
        // The same word, with nothing above it wanting a shape: the colourless word the page asked
        // for and no more.
        let plain = listed(
            "<p id=a>set</p>",
            "#a{margin:0;width:120px;color:transparent}",
        );
        assert_eq!(
            sketch(&plain),
            "",
            "a colourless word with no cut above it stays off: {:?}",
            plain.items
        );
    }

    /// A background is cut to the words a page *shows*. The words of a scroll port that has rolled a
    /// line out of sight are on the list all the same, and the clip that hid them opens and closes
    /// inside the very stretch the cut is read from — so with the background spliced over the whole of
    /// it, the port would be nothing to the cut, and the background would stand where no letter is.
    /// Each letter therefore comes back wearing the clips it was reached inside, intersected the way
    /// the raster intersects them (§CSS-BG-3 §3.2, §4.1).
    #[test]
    fn letters_rolled_out_of_sight_come_back_wearing_the_port_that_rolled_them() {
        let dl = listed(
            "<div id=a>seen<div class=port>gone</div></div>",
            "#a{margin:0;width:120px;font-size:24px;background:rgb(1,0,0);background-clip:text}\
             .port{overflow:hidden;width:60px;height:6px}",
        );
        assert_eq!(
            sketch(&dl),
            "<f>t[t]",
            "the plain word, the word inside its port, and the background cut to both over them: {:?}",
            dl.items
        );
        let cut = match &dl.items[0] {
            PaintItem::PushTextClip(quads) => quads.clone(),
            other => panic!("the background goes down inside the letters, not outside: {other:?}"),
        };
        let words = runs(&dl);
        assert_eq!(
            words.len(),
            2,
            "one word outside the port, one inside it: {words:?}"
        );
        let (seen, gone) = cut.split_at(words[0].quads.len());
        assert!(
            seen.iter().all(|q| q.clip.is_none()),
            "a word nothing clips is cut as plainly as it is inked: {seen:?}"
        );
        assert!(
            !gone.is_empty(),
            "the word inside the port was shaped all the same: {cut:?}"
        );
        let port = gone[0]
            .clip
            .expect("a letter behind a port carries the port it stands behind");
        assert!(
            gone.iter().all(|q| q.clip == Some(port)),
            "one port, and the same rect for every letter of its line: {gone:?}"
        );
        // The rect is the port the page wrote rather than the line the port hides, and the line does
        // run past it — which is the whole reason the clip had to travel with the letters.
        assert!(
            (port.w - 60.0).abs() < 0.01 && (port.h - 6.0).abs() < 0.01,
            "the scroll port's own box, not the letters' extent: {port:?}"
        );
        assert!(
            gone.iter()
                .all(|q| q.quad.dst.bottom() > port.bottom() + 0.5),
            "and the line it hides runs below it: {gone:?} against {port:?}"
        );
    }

    /// A stack may cut one layer to letters and leave the one under it to its box's edges, the way
    /// it gives them different boxes to count from and paint to and different anchors to stand on
    /// (§CSS-BG-3 §2.1, §2.7, §2.8).
    #[test]
    fn one_layer_of_a_stack_can_be_cut_while_the_one_under_it_is_not() {
        let dl = listed(
            "<p id=a>set</p>",
            "#a{margin:0;width:120px;background:linear-gradient(rgb(1,0,0), rgb(0,0,3)) text, rgb(0,2,0)}",
        );
        assert_eq!(
            sketch(&dl),
            "f<g>t",
            "the colour fills the box and the gradient above it keeps only its letters: {:?}",
            dl.items
        );
    }

    /// A box with no words in it has nothing to be cut to, and a background cut to nothing is a
    /// background that is not seen. The bracket is still there for the raster to honour, empty.
    #[test]
    fn a_box_with_no_words_cuts_its_background_to_nothing() {
        let dl = listed(
            "<div id=a></div>",
            "#a{width:40px;height:20px;background:rgb(1,0,0);background-clip:text}",
        );
        assert_eq!(
            sketch(&dl),
            "<f>",
            "the background goes down, and nothing gets through it"
        );
        match &dl.items[0] {
            PaintItem::PushTextClip(quads) => {
                assert!(
                    quads.is_empty(),
                    "no letters under the box, no letters to cut to: {quads:?}"
                )
            }
            other => panic!("expected the cut to lead the box's own paint, got {other:?}"),
        }
    }

    /// The other end of the same property: a propagated background belongs to the canvas, so the
    /// words it is cut to are the whole page's, and the canvas cannot be cut until the walk has been
    /// through all of them. It goes down at the head of the list all the same, because the head is
    /// where a canvas is; and a colour that has letters to stand on cannot be the colour a frame is
    /// cleared to, since a frame is cleared to a colour and to nothing else (§CSS-BG-3 §2.11.2,
    /// §4.1).
    #[test]
    fn a_canvas_cut_to_letters_waits_for_the_words_of_the_whole_page() {
        let dl = listed(
            "<p>one</p><p>two</p>",
            "body{background:rgb(1,0,0);background-clip:text}",
        );
        assert_eq!(
            dl.backdrop,
            Color::TRANSPARENT,
            "a colour with letters to stand on clears no frame"
        );
        assert_eq!(
            sketch(&dl),
            "<f>tt",
            "the canvas, then the words that lend it their shape: {:?}",
            dl.items
        );
        let cut = match &dl.items[0] {
            PaintItem::PushTextClip(quads) => quads.clone(),
            other => panic!("the canvas goes down inside the page's letters: {other:?}"),
        };
        let letters: usize = runs(&dl).iter().map(|run| run.quads.len()).sum();
        assert_eq!(
            cut.len(),
            letters,
            "every word the page shows lends the canvas part of its shape, both paragraphs included"
        );
        assert!(
            letters > 0,
            "and the page has words to lend: {:?}",
            dl.items
        );
    }

    /// The first shadow on the list as the two numbers this property is about: how far the walk moved
    /// the run's own letters, and how much softness it gave them.
    fn shadow_of(dl: &DisplayList) -> (f32, f32, f32) {
        let letters = &runs(dl)[0].quads;
        assert!(
            !letters.is_empty(),
            "the page has words for a shadow to be cast from"
        );
        match &dl.items[0] {
            PaintItem::TextShadow { blur, quads, .. } => (
                quads[0].dst.x - letters[0].dst.x,
                quads[0].dst.y - letters[0].dst.y,
                *blur,
            ),
            other => panic!("a shadow lies under the words, not instead of them: {other:?}"),
        }
    }

    /// The three distances of a shadow are weighed by the font of the words that cast it, and that
    /// font is only settled once the cascade has finished writing the box — so a `.1em .2em .05em`
    /// written above its own `font-size: 40px` casts its copy 4px away and softens it 2px, which is
    /// what the same two declarations written in the other order have always cast (§CSS-TEXT-DECOR-3
    /// §4: the computed value is "three absolute lengths", and the measuring is the box's own).
    #[test]
    fn a_shadow_written_before_its_size_casts_as_far_as_one_written_after() {
        let before = shadow_of(&listed(
            "<p id=a>set</p>",
            "#a{margin:0;text-shadow:.1em .2em .05em;font-size:40px}",
        ));
        let after = shadow_of(&listed(
            "<p id=a>set</p>",
            "#a{margin:0;font-size:40px;text-shadow:.1em .2em .05em}",
        ));
        assert_eq!(
            before,
            (4.0, 8.0, 2.0),
            "a tenth of the 40px these letters are drawn at, and not of the 16px the cascade had by then"
        );
        assert_eq!(
            before, after,
            "the order the two declarations were written in decides nothing about the copy"
        );
    }

    /// The words a shadow was written on and the words it is drawn under are not always the same
    /// words: `text-shadow` is inherited, and what comes down is each entry's computed value — the
    /// distance the box above measured its `.1em` to. The 10px `<em>` inside a 40px paragraph of
    /// `.1em .2em` has its copy laid 4px and 8px off, the very distances the paragraph cast its own
    /// at, and not a `.1em` of the smaller letters, which would sit a quarter as far away.
    #[test]
    fn a_little_word_casts_the_shadow_the_paragraph_above_measured() {
        let dl = listed(
            "<p id=a><em id=b>set</em></p>",
            "#a{margin:0;font-size:40px;text-shadow:.1em .2em}#b{font-size:10px}",
        );
        let (dx, dy, blur) = shadow_of(&dl);
        assert_eq!(
            (dx, dy),
            (4.0, 8.0),
            "the 4px and 8px the paragraph weighed its `.1em .2em` to"
        );
        assert_ne!(
            dx, 1.0,
            "and not a tenth of the 10px the em's own letters were drawn at"
        );
        assert_eq!(blur, 0.0, "no third length was written anywhere");
    }

    /// A `calc()` whose sign belongs to the font it is finally drawn at is the one softening the
    /// grammar cannot refuse: `calc(1em - 4px)` is 36px of softness on a 40px word and below nothing
    /// at all on a 3px one. A shadow asks for none rather than for a negative — which is what `-2px`
    /// was never allowed to be written as — so the copy still lies where it was asked to, with an edge
    /// as hard as the letters it was cut from.
    #[test]
    fn a_softening_the_font_leaves_below_zero_softens_nothing_at_all() {
        let soft = |size: &str| -> f32 {
            let dl = listed(
                "<p id=a>set</p>",
                &format!(
                    "#a{{margin:0;font-size:{size};text-shadow:2px 0 calc(1em - 4px) rgb(0,0,1)}}",
                ),
            );
            shadow_of(&dl).2
        };
        assert_eq!(
            soft("40px"),
            36.0,
            "the 40px of em the page asked for, less the 4px it subtracted"
        );
        assert_eq!(
            soft("3px"),
            0.0,
            "a pixel short of nothing, so nothing is what the copy's edge gets"
        );
    }

    /// The mirror the two readers have to keep, on one page: a clipping port, and a link inside
    /// it that wears a plane and overhangs the port in layout's own space — the sheet lands
    /// carried thirty on and five down, straddling the port's right edge, and the ground past
    /// that edge is still ground a click can be asked about, because the clipper's painted
    /// union reaches that far. The sweep is the whole claim: at every pixel of the row the
    /// click and the ink are asked the same question about the same point, and the link answers
    /// exactly where its sheet survives the clip, and nowhere else. The pixel past the clip's
    /// edge is where both halves of the mutation show: the painter, cutting the plane before the
    /// carry, would have left ink there, and the walk reading the clips after the walk-back
    /// would have answered to a sheet the page never shows.
    #[test]
    fn the_click_and_the_ink_cannot_disagree_about_what_a_clip_covers() {
        let (dl, tree) = listed_with_tree(
            "<div id=port><a id=link href=\"/next\"></a></div>",
            "html{background:rgb(255,255,255)}#port{overflow:hidden;width:50px;height:20px;background:rgb(0,0,255)}#link{display:block;width:60px;height:10px;background:rgb(255,0,0);transform:translate(30px,5px)}",
        );
        // The link's own box, found the way a painter finds it: the box wearing a plane.
        let link = {
            fn wearing_a_plane(b: &LayoutBox) -> Option<&LayoutBox> {
                if b.style.as_ref().is_some_and(|s| s.transform.is_some()) {
                    return Some(b);
                }
                b.children.iter().find_map(wearing_a_plane)
            }
            wearing_a_plane(&tree.root).expect("the link wore its plane")
        };
        let link_id = link.node.expect("the link owns a node");
        let frame = crate::raster::render(&dl, 100, 30);
        const RED: [u8; 4] = [255, 0, 0, 255];
        // The picture the sweep reads, spelled out first: the port's own blue where the sheet
        // no longer reaches, the sheet's red where the clip leaves it, and past the clip's edge
        // the canvas — which the sheet alone, cut before the carry, would have covered.
        assert_eq!(
            frame.pixel(10, 9),
            [0, 0, 255, 255],
            "the port's own background, where the sheet no longer reaches"
        );
        assert_eq!(
            frame.pixel(40, 9),
            RED,
            "the sheet where the clip leaves it"
        );
        assert_eq!(
            frame.pixel(60, 9),
            [255, 255, 255, 255],
            "and past the clip's edge the canvas, where cutting the plane before the carry would have left ink"
        );
        // One row across the landing, every pixel center: the click is read at the pixel's
        // center too, so the two readers are asked about the same point, and the answer has to
        // be the same. The range runs past both edges of the sheet, so the agreement is pinned
        // where the sheet is, where the clip cuts it, and where neither reaches.
        let row = 9;
        for x in 25..95 {
            let inked = frame.pixel(x, row) == RED;
            let answered = tree
                .hit(x as f32 + 0.5, row as f32 + 0.5)
                .contains(&link_id);
            assert_eq!(
                inked, answered,
                "at x = {x}, row {row}: the click and the ink answer the same about what the clip covers"
            );
        }
    }
}
