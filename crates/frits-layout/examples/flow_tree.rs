//! Lay a page out and print the box tree `layout_flow` produced:
//!
//! ```text
//! cargo run -p frits-layout --example flow_tree -- [page.html [page.css [width]]]
//! ```
//!
//! With no arguments it lays out a small built-in page, so it also works as a
//! smoke test of the formatting model. There is no browser shell yet (`frits-cli`
//! is still a stub), which is why this lives here: it is the shortest path from
//! markup to the numbers the flow engine decided on.

use frits_core::dom::Document;
use frits_core::geometry::Sz;
use frits_core::layout::LayoutBox;
use frits_css::{StyleEngine, Stylesheet};
use frits_layout::{layout_flow, TextMeasurer};

/// Enough page to exercise line breaking, a float, an atomic inline and both
/// flavours of positioning, without needing a file at hand.
const DEMO_HTML: &str = "\
<div id=page>
  <div id=side>side</div>
  <p>Some <em>emphasised</em> text that has to wrap, and then a break.<br>Done.</p>
  <span id=chip>chip</span> after the inline-block.
  <div id=note>note</div>
</div>";

const DEMO_CSS: &str = "\
#page { width: 320px; padding: 8px; border: 2px solid; position: relative }
#side { float: left; width: 80px; height: 60px; margin-right: 8px }
#chip { display: inline-block; width: 40px; height: 24px; background: #ccc }
#note { position: absolute; right: 0; bottom: 0; width: 60px; height: 20px }\
";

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
    let (root, stats) = layout_flow(&doc, Sz { w: width, h: 800.0 }, &mut text);
    dump(&root, &doc, 0);
    println!(
        "\n{} boxes, {} line boxes, scroll size {} x {}",
        stats.boxes, stats.line_boxes, stats.scroll.w, stats.scroll.h
    );
}

/// One box per line: what it is, where it landed, its paint layer, and its text
/// when it has any.
fn dump(b: &LayoutBox, doc: &Document, depth: usize) {
    let id_atom = doc.lookup("id");
    let (name, id, text) = match b.node {
        Some(node) => {
            let name = doc
                .tag_of(node)
                .map(|a| doc.atom(a).to_string())
                .unwrap_or_else(|| "(anonymous)".into());
            let id = id_atom
                .and_then(|a| doc.attr(node, a))
                .map(|v| format!("#{v}"))
                .unwrap_or_default();
            let text = doc
                .node(node)
                .map(|n| n.data.trim())
                .filter(|t| !t.is_empty())
                .map(|t| format!("  {:?}", shorten(t, 28)))
                .unwrap_or_default();
            (name, id, text)
        }
        None => (String::from("(anonymous)"), String::new(), String::new()),
    };
    let lines = if b.lines.is_empty() {
        String::new()
    } else {
        format!("  lines={}", b.lines.len())
    };
    // Which paint layer the box lands in, so a stacked page can be read from here
    // without dumping the display list beside it. `order` is left out because it
    // only stacks inside a flex or grid container, which a box on its own cannot
    // say — the display list asks with the parent in hand.
    let key = b.paint_key(None);
    let paint = if key.z == 0 {
        format!("  paint={}", key.step)
    } else {
        format!("  paint={}({:+})", key.step, key.z)
    };
    let r = b.rect;
    println!(
        "{:width$}{name}{id}  {:?}  [{}, {} {}x{}]{text}{lines}{paint}",
        "",
        b.kind,
        r.x,
        r.y,
        r.w,
        r.h,
        width = depth * 2
    );
    for c in &b.children {
        dump(c, doc, depth + 1);
    }
}

fn shorten(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if out.chars().count() < s.chars().count() {
        out.push('…');
    }
    out
}
