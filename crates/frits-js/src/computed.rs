//! Computed-style answers for the script realm.
//!
//! The engine and the realm deliberately exchange snapshots rather than DOM pointers. This module
//! rebuilds a private DOM from the snapshot, applies its embedded style sheets with the real
//! cascade, and overlays the one element's current optimistic attributes. Script-created elements
//! are created in that private DOM too, so their UA and inline styles do not depend on a later
//! engine snapshot.

use std::collections::BTreeMap;

use frits_core::{
    dom::{Document, NodeId, NodeKind},
    style::{Display, Position, Visibility},
    Color,
};
use frits_css::{Origin, StyleEngine, Stylesheet};

use crate::{Element, Page, NO_NODE};

fn node_kind(row: &Element) -> Option<NodeKind> {
    match row.kind {
        0 | 1 => Some(NodeKind::Element),
        3 => Some(NodeKind::Text),
        8 => Some(NodeKind::Comment),
        10 => Some(NodeKind::Doctype),
        _ => None,
    }
}

fn rebuild(page: &Page) -> (Document, BTreeMap<u32, NodeId>, Vec<String>) {
    let rows = if page.node_rows.is_empty() {
        &page.elements
    } else {
        &page.node_rows
    };
    let mut doc = Document::new();
    doc.quirks = page.quirks;
    let mut ids = BTreeMap::new();
    for row in rows {
        let Some(kind) = node_kind(row) else { continue };
        let id = match kind {
            NodeKind::Document => continue,
            NodeKind::Element => {
                let tag = doc.intern(&row.tag.to_ascii_lowercase());
                doc.create_element(tag)
            }
            NodeKind::Text => doc.create_text(row.text.clone()),
            NodeKind::Comment => doc.create_comment(row.text.clone()),
            NodeKind::Doctype => doc.create_doctype(row.text.clone()),
        };
        ids.insert(row.node, id);
    }
    for row in rows {
        let Some(&parent) = ids.get(&row.node) else {
            continue;
        };
        let children = if row.child_nodes.is_empty() {
            &row.children
        } else {
            &row.child_nodes
        };
        for child in children {
            if let Some(&child) = ids.get(child) {
                doc.append(parent, child);
            }
        }
    }
    // Hand-written element snapshots use NO_NODE for the outer live element and omit the document
    // row. A full node snapshot has a Document row and retains detached nodes instead.
    if !rows.iter().any(|row| row.kind == 9) {
        for row in rows {
            if row.parent == NO_NODE {
                if let Some(&id) = ids.get(&row.node) {
                    if !doc.ancestors(id).contains(&NodeId::ROOT) {
                        doc.append(NodeId::ROOT, id);
                    }
                }
            }
        }
    }
    let mut sheets = Vec::new();
    for row in rows {
        if node_kind(row) != Some(NodeKind::Element) || row.tag != "style" {
            continue;
        }
        let css = if row.child_nodes.is_empty() {
            row.text.clone()
        } else {
            row.child_nodes
                .iter()
                .filter_map(|node| rows.iter().find(|candidate| candidate.node == *node))
                .filter(|candidate| node_kind(candidate) == Some(NodeKind::Text))
                .map(|candidate| candidate.text.as_str())
                .collect()
        };
        if !css.trim().is_empty() {
            sheets.push(css);
        }
    }
    (doc, ids, sheets)
}

fn replace_attrs(doc: &mut Document, id: NodeId, attrs: &[(String, String)]) {
    if let Some(node) = doc.node_mut(id) {
        node.attrs.clear();
        node.id_attr = None;
        node.classes.clear();
        node.inline_style = None;
    }
    for (name, value) in attrs {
        let name = name.to_ascii_lowercase();
        let name = doc.intern(&name);
        doc.set_attr(id, name, value.clone());
    }
}

fn connected(doc: &Document, mut id: NodeId) -> bool {
    for _ in 0..=doc.nodes.len() {
        if id == NodeId::ROOT {
            return true;
        }
        let Some(node) = doc.node(id) else {
            return false;
        };
        if node.parent.is_null() {
            return false;
        }
        id = node.parent;
    }
    false
}

fn tag_is(doc: &Document, id: NodeId, tag: &str) -> bool {
    doc.tag_of(id).is_some_and(|atom| doc.atom(atom) == tag)
}

fn ensure_body(doc: &mut Document) -> NodeId {
    if let Some(body) = doc
        .descendants(NodeId::ROOT)
        .into_iter()
        .find(|&id| tag_is(doc, id, "body") && connected(doc, id))
    {
        return body;
    }
    let html = doc
        .descendants(NodeId::ROOT)
        .into_iter()
        .find(|&id| tag_is(doc, id, "html") && connected(doc, id))
        .unwrap_or_else(|| {
            let atom = doc.intern("html");
            let id = doc.create_element(atom);
            doc.append(NodeId::ROOT, id);
            id
        });
    let atom = doc.intern("body");
    let body = doc.create_element(atom);
    doc.append(html, body);
    body
}

fn colour(colour: Color) -> String {
    if colour.a == 255 {
        format!("rgb({}, {}, {})", colour.r, colour.g, colour.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            colour.r,
            colour.g,
            colour.b,
            colour.a as f32 / 255.0
        )
    }
}

fn display(display: Display) -> &'static str {
    match display {
        Display::Inline => "inline",
        Display::Block => "block",
        Display::InlineBlock => "inline-block",
        Display::Flex => "flex",
        Display::Grid => "grid",
        Display::InlineFlex => "inline-flex",
        Display::InlineGrid => "inline-grid",
        Display::ListItem => "list-item",
        Display::Table => "table",
        Display::TableRowGroup => "table-row-group",
        Display::TableHeaderGroup => "table-header-group",
        Display::TableFooterGroup => "table-footer-group",
        Display::TableRow => "table-row",
        Display::TableCell => "table-cell",
        Display::FlowRoot => "flow-root",
        Display::Contents => "contents",
        Display::None => "none",
    }
}

fn position(position: Position) -> &'static str {
    match position {
        Position::Static => "static",
        Position::Relative => "relative",
        Position::Absolute => "absolute",
        Position::Fixed => "fixed",
        Position::Sticky => "sticky",
    }
}

fn visibility(visibility: Visibility) -> &'static str {
    match visibility {
        Visibility::Visible => "visible",
        Visibility::Hidden => "hidden",
        Visibility::Collapse => "collapse",
    }
}

fn value(style: &frits_core::style::ComputedStyle, property: &str) -> String {
    match property {
        "display" => display(style.display).to_string(),
        "background-color" => colour(style.background_color),
        "color" => colour(style.color),
        "visibility" => visibility(style.visibility).to_string(),
        "position" => position(style.position).to_string(),
        _ => String::new(),
    }
}

/// Resolve one CSS property against the page's current snapshot.
///
/// `attrs` is the realm's complete, optimistic attribute list for the element. `parent` lets a
/// newly inserted element participate in the cascade immediately. A node which is not in the
/// snapshot is temporary and is placed under the snapshotted body when it has no live parent;
/// this is only a style-query tree and never changes the engine's document.
pub(crate) fn property(
    page: &Page,
    node: u32,
    parent: u32,
    tag: &str,
    property: &str,
    attrs: &[(String, String)],
) -> String {
    let (mut doc, mut ids, sheets) = rebuild(page);
    let id = if let Some(&id) = ids.get(&node) {
        id
    } else {
        let tag = doc.intern(if tag.is_empty() { "div" } else { tag });
        let id = doc.create_element(tag);
        ids.insert(node, id);
        id
    };
    replace_attrs(&mut doc, id, attrs);

    let live_parent = ids.get(&parent).copied().filter(|&id| connected(&doc, id));
    if let Some(parent) = live_parent {
        let old_parent = doc
            .node(id)
            .map(|node| node.parent)
            .unwrap_or(frits_core::dom::NULL);
        if old_parent != parent {
            doc.append(parent, id);
        }
    }
    if !connected(&doc, id) {
        let body = ensure_body(&mut doc);
        doc.append(body, id);
    }

    let mut engine = StyleEngine::with_media(page.media);
    for css in sheets {
        engine.add_sheet(Stylesheet::with_origin(&css, Origin::Author, None));
    }
    let _ = engine.restyle(&mut doc);
    doc.computed
        .get(id.0 as usize)
        .and_then(|style| style.as_deref())
        .map(|style| value(style, property))
        .unwrap_or_default()
}
