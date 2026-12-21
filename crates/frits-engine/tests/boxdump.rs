//! Where do the boxes go: dump the laid-out tree of a capture with its geometry, so a page
//! that renders blank can be asked what happened to every box between the DOM and the paint.
//!
//!     TW_FILE=file:///tmp/tw.html cargo test -p frits-engine --test boxdump -- --nocapture

use frits_core::dom::{Document, NodeId};
use frits_core::engine::LoadRequest;
use frits_core::layout::LayoutBox;
use frits_core::{Atom, EngineBackend};
use frits_engine::Engine;

fn walk(
    box_: &LayoutBox,
    doc: &Document,
    class: Option<Atom>,
    depth: usize,
    out: &mut String,
    seen: &mut usize,
) {
    *seen += 1;
    let tag = box_
        .node
        .and_then(|n| doc.tag_of(n))
        .map(|a| doc.atom(a).to_string())
        .unwrap_or_else(|| "-".to_string());
    let cls = box_
        .node
        .and_then(|n| class.and_then(|c| doc.attr(n, c)))
        .unwrap_or("");
    let display = box_
        .style
        .as_ref()
        .map(|s| format!("{:?}", s.display))
        .unwrap_or_else(|| "-".to_string());
    let basis = box_
        .style
        .as_ref()
        .map(|s| format!("{:?}", s.flex_basis))
        .unwrap_or_else(|| "-".to_string());
    out.push_str(&format!(
        "{:indent$}{tag}.{cls} {:?} display={display} basis={basis}\n",
        "",
        box_.rect,
        indent = depth * 2
    ));
    for child in &box_.children {
        walk(child, doc, class, depth + 1, out, seen);
    }
}

#[test]
fn dump_boxes() {
    let url = std::env::var("TW_FILE").unwrap_or_else(|_| "file:///tmp/tw-c-b2.html".to_string());
    // A diagnostic for a capture that lives in /tmp, not a suite test: on a machine
    // without it there is nothing to dump and nothing to fail.
    if url.starts_with("file://") {
        let path = &url["file://".len()..];
        if !std::path::Path::new(path).exists() {
            println!("no capture at {url}; set TW_FILE to one to dump it");
            return;
        }
    }
    let mut engine = Engine::new();
    let request = LoadRequest::new(&url, 1280.0, 800.0);
    engine.load(&request).expect("load starts");
    let mut events = 0usize;
    let mut idle = 0usize;
    for i in 0..5000 {
        let evs = engine.pump();
        if i < 8 {
            for e in &evs {
                println!("event {i}: {e:?}");
            }
        }
        events += evs.len();
        if engine.has_pending_work() {
            idle = 0;
        } else if idle > 50 {
            // Quiet for a hundred milliseconds with nothing left to do: at rest.
            break;
        } else {
            idle += 1;
        }
        // The settle of the CLI: the fetches run on other threads, and a loop that spins
        // faster than they can answer breaks out while the document is still in flight.
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let page = engine.page();
    println!(
        "events={events}, state={:?}, requests={}, style_stats={:?}",
        page.state, page.requests, page.style_stats
    );
    let tree = page.tree.as_ref().expect("a laid-out tree");
    let doc = &page.doc;
    let class = doc.lookup("class");
    let mut out = String::new();
    let mut seen = 0usize;
    walk(&tree.root, doc, class, 0, &mut out, &mut seen);
    println!(
        "boxes walked: {seen}, scroll extent: {:?}",
        tree.scroll_extent
    );
    println!("{out}");

    // The cascade is right and the box tree is wrong, so compare the two trees the
    // engine builds: the flow tree (pre-layout) and the laid-out one above.
    let flow = frits_layout::BoxTree::build(doc, NodeId::ROOT);
    let mut flow_ankeiler = 0usize;
    for node in &flow.arena {
        if let Some(id) = node.node {
            if doc
                .tag_of(id)
                .is_some_and(|t| doc.atom(t) == "twk-ankeiler")
            {
                flow_ankeiler += 1;
            }
        }
    }
    println!(
        "flow tree: {} boxes, twk-ankeiler boxes: {flow_ankeiler}",
        flow.arena.len()
    );

    // The box tree cannot see a `display: contents` node or one the cascade skipped,
    // so ask the DOM what computed for the nodes whose boxes went missing.
    let mut dom = String::new();
    dom_walk(doc, NodeId::ROOT, &class, &mut dom);
    println!("{dom}");
}

fn dom_walk(doc: &Document, id: NodeId, class: &Option<Atom>, out: &mut String) {
    let mut cur = doc.node(id).map(|n| n.first);
    while let Some(node) = cur {
        if let Some(n) = doc.node(node) {
            if let Some(tag) = doc.tag_of(node) {
                let cls = class.and_then(|c| doc.attr(node, c)).unwrap_or("");
                let tag_str = doc.atom(tag);
                if cls.contains("ankeiler")
                    || cls.contains("editorial")
                    || cls.contains("fp-grid")
                    || cls.contains("page-grid")
                    || cls.contains("plain")
                    || cls.contains("site-logo")
                    || cls.contains("category-browser")
                    || cls.contains("tf")
                {
                    let parent = n.parent;
                    let ptag = doc
                        .tag_of(parent)
                        .map(|t| doc.atom(t).to_string())
                        .unwrap_or_else(|| "-".to_string());
                    let pcls = class.and_then(|c| doc.attr(parent, c)).unwrap_or("");
                    let computed = doc.computed.get(node.0 as usize).cloned();
                    match computed {
                        Some(Some(style)) => {
                            out.push_str(&format!(
                                "{tag_str}.{cls} display={:?} width={:?} transform={:?} row={:?} col={:?} cols={:?} rows={:?} basis={:?} <in {ptag}.{pcls}>\n",
                                style.display,
                                style.width,
                                style.transform,
                                style.grid_row_start,
                                style.grid_column_start,
                                style.grid_template_columns,
                                style.grid_template_rows,
                                style.flex_basis
                            ))
                        }
                        Some(None) => {
                            out.push_str(&format!("{tag_str}.{cls} UNSTYLED <in {ptag}.{pcls}>\n"))
                        }
                        None => out.push_str(&format!(
                            "{tag_str}.{cls} no computed slot <in {ptag}.{pcls}>\n"
                        )),
                    }
                }
                dom_walk(doc, node, class, out);
            }
        }
        cur = doc.node(node).map(|n| n.next);
    }
}

#[allow(dead_code)]
fn _types(_: NodeId) {}
