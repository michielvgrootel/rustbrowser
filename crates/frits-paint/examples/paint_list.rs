//! Lay a page out, flatten it to a display list and print the items back to front:
//!
//! ```text
//! cargo run -p frits-paint --example paint_list -- [page.html [page.css [width]]]
//! ```
//!
//! The list *is* the paint order — the first item is furthest back — so this is how
//! a stacking question gets answered by eye: what paints where, which box opens
//! which clip, where an opacity group begins. `frits-layout`'s `flow_tree` example
//! prints the box tree beside it, and the paint keys it prints are the order this
//! one comes out in; hit testing walks the same keys backwards, so the frontmost
//! box at a point is the last covering item here.
//!
//! With no arguments it uses a small built-in page that puts each painting rule on
//! show — a negative `z-index` under a parent that forms no stacking context, a
//! float, a scroll port, an opacity group, a background under each of the three
//! `background-attachment` values, one whose background is cut to and counted from its content
//! box, and one whose background is a stack of two layers, the top one counted and cut to the
//! content box and the one under it tiled across the border box — so it doubles as a smoke test.
//! The page holds one
//! 4 × 4 checkerboard under `//w.png`: a wallpaper that was never fetched paints
//! nothing, and then the four rules above would print nothing to tell them apart.

use frits_core::geometry::{Pt, Rect, Sz};
use frits_core::layout::LayoutTree;
use frits_core::paint::{Backgrounds, DisplayList, ImageBits, PaintItem};
use frits_core::style::{BgImage, BgRepeat, DecoStyle, RepeatAxis};
use frits_css::{StyleEngine, Stylesheet};
use frits_layout::{layout_flow, TextMeasurer};
use frits_paint::display_list_with_glyphs;
use std::sync::Arc;

/// Enough page to show every rule at once, without needing a file at hand. The last
/// four rules are one wallpaper read four ways: pinned to the viewport from `body` and
/// from a box, tiled with the page, and tiled with its own box. `#stack` is the same
/// wallpaper twice over in one declaration, which is how a page asks for two layers.
const DEMO_HTML: &str = "\
<body>
<div id=page>
  <div id=back>behind the page</div>
  <div id=side>float</div>
  <p>Text that has to wrap beside the float and carry on underneath it.</p>
  <div id=cut><div id=wall2></div><div id=far></div></div>
  <div id=box></div>
  <div id=stack></div>
  <div id=wall></div>
  <div id=tall></div>
</div>
</body>";

const DEMO_CSS: &str = "\
body  { background: #ffffff url(//w.png) fixed 0 0/40px 40px }
#page { position: relative; width: 320px; min-height: 600px; padding: 8px; border: 2px solid #444444; background: #eeeeee }
#back { position: absolute; z-index: -1; left: 0; top: 0; width: 260px; height: 60px; background: #aa0000 }
#side { float: left; width: 80px; height: 60px; margin-right: 8px; background: #00aa00; opacity: .6 }
#cut  { overflow: hidden; width: 60px; height: 20px; background: #0000aa }
#far  { width: 100px; height: 40px; margin-left: 40px; background: #aaaa00 }
#box  { width: 60px; height: 20px; padding: 6px; border: 4px solid #44444488; \
         background: #ff00ff url(//w.png) no-repeat right bottom; \
         background-origin: content-box; background-clip: content-box }
#stack { width: 60px; height: 20px; padding: 6px; border: 4px solid #44444488; \
         background: url(//w.png) no-repeat right bottom content-box, \
                     #00aaaa url(//w.png) 0 0/20px 20px }
#wall { position: absolute; inset: 0; background: #00000000 url(//w.png) fixed 0 0/40px 40px }
#wall2 { position: absolute; inset: 0; background: #00000000 url(//w.png) local 0 0/40px 40px }
#tall { clear: both; width: 40px; height: 600px; background: #00000000 url(//w.png) 0 0/40px 40px }";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (html, css, width) = match args.as_slice() {
        [] => (DEMO_HTML.to_string(), DEMO_CSS.to_string(), 400.0),
        _ => {
            let read = |i: usize, fallback: &str| -> String {
                match args.get(i) {
                    Some(path) => std::fs::read_to_string(path)
                        .unwrap_or_else(|e| panic!("cannot read {path}: {e}")),
                    None => fallback.to_string(),
                }
            };
            let w = args
                .get(2)
                .map(|s| s.parse::<f32>().unwrap_or_else(|_| panic!("bad width {s}")))
                .unwrap_or(800.0);
            (read(0, ""), read(1, ""), w)
        }
    };

    let mut doc = frits_html::parse(&html).doc;
    let mut eng = StyleEngine::new();
    eng.add_sheet(Stylesheet::parse(&css));
    eng.restyle(&mut doc);

    let mut text = TextMeasurer::new();
    let viewport = Sz { w: width, h: 800.0 };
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

    let dl = display_list_with_glyphs(&tree, None, &wallpaper());
    let layer = dl.layer;
    println!(
        "layer {}x{}  backdrop {}  {} items",
        layer.w,
        layer.h,
        dl.backdrop,
        dl.items.len()
    );
    for (i, it) in dl.items.iter().enumerate() {
        println!("{i:>3}  {}", describe(it));
    }
    println!("\norder: {}", sketch(&dl));
}

/// The one picture the built-in page holds: a 4 × 4 checkerboard, small enough that
/// the copies and the stride between them show up in the rects printed above. Filed
/// as whoever fetches files a picture — under [`BgImage::key`], the address as the
/// sheet wrote it and the sheet it was written in, which for a page read out of a
/// string is no sheet at all.
fn wallpaper() -> Backgrounds {
    let (width, height) = (4u32, 4u32);
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let shade: u8 = if (x + y) % 2 == 0 { 240 } else { 88 };
            let i = ((y * width + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[shade, shade, shade, 255]);
        }
    }
    let src = "//w.png";
    let key = BgImage::Url {
        src: src.to_string(),
        base: None,
    }
    .key()
    .expect("a url carries a key");
    let mut pictures = Backgrounds::default();
    pictures.insert(
        key,
        Arc::new(ImageBits {
            width,
            height,
            raster_scale: 1,
            rgba: Arc::new(rgba),
            src: src.to_string(),
            current_color: None,
        }),
    );
    pictures
}

/// One item on one line: what it puts down, and where.
fn describe(it: &PaintItem) -> String {
    match it {
        PaintItem::Fill { rect, color, radii } => {
            format!("fill    {}{}  {color}", at(*rect), round(radii.tl))
        }
        PaintItem::Gradient {
            rect, angle, stops, ..
        } => format!(
            "gradient{}  {angle}deg, {} stop{}",
            at(*rect),
            stops.len(),
            if stops.len() == 1 { "" } else { "s" }
        ),
        PaintItem::Border {
            rect,
            widths,
            colors,
            ..
        } => format!(
            "border  {}  w {} {} {} {}  {colors:?}",
            at(*rect),
            widths[0],
            widths[1],
            widths[2],
            widths[3],
        ),
        PaintItem::Shadow { rect, shadow, .. } => format!(
            "shadow  {}  {}{},{} blur {} spread {}  {}",
            at(*rect),
            if shadow.inset { "inset " } else { "" },
            shadow.x,
            shadow.y,
            shadow.blur,
            shadow.spread,
            shadow.color
        ),
        PaintItem::Line {
            from,
            to,
            width,
            color,
            style,
        } => format!(
            "line    [{}, {}] to [{}, {}] w {width}  {color}{}",
            from.0,
            from.1,
            to.0,
            to.1,
            deco_note(*style)
        ),
        PaintItem::Text(run) => format!(
            "text    {} glyph{} over {} chars",
            run.quads.len(),
            plural(run.quads.len()),
            run.chars
        ),
        PaintItem::TextShadow { color, blur, quads } => format!(
            "t-shadow {} glyph{}  {color} blur {blur}",
            quads.len(),
            plural(quads.len())
        ),
        PaintItem::Image(img) => format!("image   {}  {}", at(img.rect), img.bits.src),
        PaintItem::Tile {
            area,
            bits,
            origin,
            size,
            repeat,
            ..
        } => format!(
            "tile    {}  {} copy {}x{} from [{}, {}]{}",
            at(*area),
            bits.src,
            size.w,
            size.h,
            origin.x,
            origin.y,
            repeat_note(*repeat)
        ),
        PaintItem::PushClip(c) => format!("clip in {}{}", at(c.rect), round(c.radii.tl)),
        PaintItem::PopClip => "clip out".to_string(),
        PaintItem::PushTextClip(quads) => {
            format!("cut in {} glyph{}", quads.len(), plural(quads.len()))
        }
        PaintItem::PopTextClip => "cut out".to_string(),
        PaintItem::PushOpacity(a) => format!("fade in {a}"),
        PaintItem::PopOpacity => "fade out".to_string(),
        PaintItem::PushFixed => "pin in".to_string(),
        PaintItem::PopFixed => "pin out".to_string(),
        PaintItem::PushTransform(m) => format!("plane in {m:?}"),
        PaintItem::PopTransform => "plane out".to_string(),
    }
}

/// The one-letter reading of a list, so a long page still fits on a line: `f` fill,
/// `g` gradient, `b` border, `s` shadow, `S` the shadow of a word, `l` line, `t` text, `i` image, `p`
/// a tiled background, `[` and `]` a clip, `<` and `>` the shape a background cut to letters is drawn
/// through, `(` and `)` an opacity group, `{` and `}` the scope a
/// background pinned to the frame is drawn in, `M` and `m` the plane a `transform` is drawn in.
fn sketch(dl: &DisplayList) -> String {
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

fn at(r: Rect) -> String {
    format!("[{}, {} {}x{}]", r.x, r.y, r.w, r.h)
}

/// A note for a corner radius, since a rounded fill or clip would otherwise read
/// exactly like a square one here.
fn round(r: f32) -> String {
    if r == 0.0 {
        String::new()
    } else {
        format!("  r{r}")
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

/// What shape a rule is drawn in — and nothing at all when it is `solid`, which is the rule every
/// decoration starts from and the one this line already reads as an unbroken one.
fn deco_note(style: DecoStyle) -> &'static str {
    match style {
        DecoStyle::Solid => "",
        DecoStyle::Double => ", double",
        DecoStyle::Dotted => ", dotted",
        DecoStyle::Dashed => ", dashed",
        DecoStyle::Wavy => ", wavy",
    }
}

/// What a tiling's two axes do with the copies they are handed — and nothing at all when both
/// take `repeat`, which is the tiling every background starts from and the one this line already
/// reads as one copy after another.
fn repeat_note(repeat: BgRepeat) -> String {
    if repeat == BgRepeat::BOTH {
        String::new()
    } else if repeat == BgRepeat::NONE {
        ", once".to_string()
    } else {
        format!(", {} {}", axis_word(repeat.x), axis_word(repeat.y))
    }
}

/// One axis of `background-repeat`, in the one word a page would have written it in.
fn axis_word(axis: RepeatAxis) -> &'static str {
    match axis {
        RepeatAxis::Repeat => "repeating",
        RepeatAxis::NoRepeat => "once",
        RepeatAxis::Space => "spaced",
        RepeatAxis::Round => "rounded",
    }
}
