//! Lay a page out, flatten it to a display list and paint it into a PNG:
//!
//! ```text
//! cargo run -p frits-paint --example render -- [page.html [page.css [width [out.png [scale]]]]]
//! ```
//!
//! `-` in the first two slots keeps the built-in page, so a run with no arguments at all
//! and `cargo run -p frits-paint --example render -- - - 400 page.png 2` paint the same
//! thing.
//!
//! The whole pipeline in one command, with nothing but the engine in the middle: HTML
//! in, layout box tree, display list, pixels. `paint_list` prints the same list as text
//! for answering "what paints where"; this one answers "what does it look like", which
//! is how a paint-order or clip regression becomes visible instead of arguable.
//!
//! With no arguments it paints a built-in page that puts the interesting cases at once
//! — a negative `z-index` under a parent that forms no stacking context, a float with
//! text wrapped beside it, a scroll port cutting its child, an opacity group, rounded
//! corners, a gradient and a shadow.
//!
//! Text is absent on purpose: glyph quads need an [`frits_core::paint::Atlas`] and
//! nothing rasterises glyphs into one yet, so the list carries no `Text` items. Boxes,
//! borders, gradients, shadows, clips and groups all paint.

use frits_core::geometry::{Pt, Sz};
use frits_core::layout::LayoutTree;
use frits_css::{StyleEngine, Stylesheet};
use frits_layout::{layout_flow, TextMeasurer};
use frits_paint::{display_list, render_scaled};

const DEMO_HTML: &str = "\
<div id=page>
  <div id=back>behind the page</div>
  <div id=side>float</div>
  <p>Text that has to wrap beside the float and carry on underneath it.</p>
  <div id=rnd></div>
  <div id=fade><i></i><i></i></div>
  <div id=cut><div id=far></div></div>
</div>";

const DEMO_CSS: &str = "\
#page { position: relative; width: 320px; padding: 8px; border: 2px solid #444444;\n\
        background: linear-gradient(180deg, rgba(238,238,238,.7), rgba(204,204,204,.7)) }\n\
#back { position: absolute; z-index: -1; left: 0; top: 0; width: 260px; height: 60px; background: #aa0000 }\n\
#side { float: left; width: 80px; height: 60px; margin-right: 8px; background: #00aa00; opacity: .6 }\n\
#rnd  { clear: both; width: 120px; height: 40px; margin: 8px 0; border-radius: 20px;\n        background: #2255cc; box-shadow: 3px 3px 6px rgba(0,0,0,.5) }\n\
#fade { opacity: .5; width: 200px; height: 30px }\n\
#fade i { display: block; float: left; width: 60px; height: 30px; background: #000000 }\n\
#fade i+i { margin-left: -20px; background: #ff0000 }\n\
#cut  { overflow: hidden; width: 60px; height: 20px; background: #0000aa; border-radius: 6px }\n\
#far  { width: 100px; height: 40px; margin-left: 40px; background: #aaaa00 }";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let read = |i: usize, fallback: &str| -> String {
        match args.get(i) {
            // `-` is the built-in page, so a later argument can be named without a file.
            Some(path) if path != "-" => {
                std::fs::read_to_string(path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
            }
            _ => fallback.to_string(),
        }
    };
    let (html, css) = (read(0, DEMO_HTML), read(1, DEMO_CSS));
    let width = args.get(2).map_or(400.0, |s| {
        s.parse::<f32>().unwrap_or_else(|_| panic!("bad width {s}"))
    });
    let out = args.get(3).map_or("page.png".to_string(), |s| s.clone());
    let scale = args.get(4).map_or(2.0, |s| {
        s.parse::<f32>().unwrap_or_else(|_| panic!("bad scale {s}"))
    });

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

    let dl = display_list(&tree);
    // The frame covers the whole layer, so a page taller than the viewport is painted
    // all of rather than cut at the fold. Scrolling would be `tree.scroll` as `origin`.
    let (w, h) = (
        dl.layer.w.ceil().max(1.0) as u32,
        dl.layer.h.ceil().max(1.0) as u32,
    );
    let frame = render_scaled(&dl, tree.scroll, w, h, scale);
    let image = image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba)
        .expect("the frame's bytes match its size");
    image
        .save(&out)
        .unwrap_or_else(|e| panic!("cannot write {out}: {e}"));
    println!(
        "{out}: {w}x{h} at {scale}x, {} items, {} glyphs, {} images",
        dl.items.len(),
        dl.glyph_count,
        dl.image_count
    );
}
