//! Synchronous geometry for the realm's optimistic DOM.
//!
//! The engine owns the authoritative layout for an unchanged snapshot. While a script is running,
//! however, its DOM writes are deliberately optimistic and the engine cannot apply them until the
//! script returns. This module builds a private DOM from that optimistic tree and runs the same
//! cascade and formatter, so a geometry read does not have to wait for the next engine pump.

use std::collections::BTreeMap;
use std::sync::Arc;

use frits_core::dom::{Document, NodeId};
use frits_core::geometry::{Rect, Sz};
use frits_core::layout::LayoutBox;
use frits_core::paint::ImageBits;
use frits_css::{Origin, StyleEngine, Stylesheet};
use frits_layout::{layout_flow_with_images, Images, TextMeasurer};

use crate::Page;

/// One node in the plain array sent from JavaScript. Node ids remain the realm's ids; the private
/// document assigns dense ids and keeps the mapping separately.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub node: u32,
    pub tag: String,
    pub kind: u8,
    pub parent: u32,
    pub children: Vec<u32>,
    pub attrs: Vec<(String, String)>,
    pub text: String,
}

/// Border box, content box, and scroll extents in layer coordinates.
#[derive(Clone, Debug)]
pub(crate) struct Measurement {
    pub rect: [f64; 4],
    pub content: [f64; 4],
    pub scroll: [f64; 2],
    /// The document's total scroll extent, used to clamp an optimistic `scrollIntoView`.
    pub document_scroll: [f64; 2],
}

fn build(page: &Page, rows: &[Row]) -> Option<(Document, BTreeMap<u32, NodeId>)> {
    let mut doc = Document::new();
    doc.quirks = page.quirks;
    let mut ids = BTreeMap::new();
    for row in rows {
        let id = match row.kind {
            9 => NodeId::ROOT,
            0 | 1 => {
                let tag = doc.intern(&row.tag.to_ascii_lowercase());
                doc.create_element(tag)
            }
            3 => doc.create_text(row.text.clone()),
            8 => doc.create_comment(row.text.clone()),
            10 => doc.create_doctype(row.text.clone()),
            _ => continue,
        };
        ids.insert(row.node, id);
    }
    for row in rows {
        if row.kind == 9 {
            continue;
        }
        let (Some(&parent), Some(&child)) = (ids.get(&row.parent), ids.get(&row.node)) else {
            continue;
        };
        if parent != child {
            doc.append(parent, child);
        }
    }
    for row in rows {
        if row.kind == 9 {
            continue;
        }
        let Some(&id) = ids.get(&row.node) else {
            continue;
        };
        for (name, value) in &row.attrs {
            let name = name.to_ascii_lowercase();
            let atom = doc.intern(&name);
            doc.set_attr(id, atom, value.clone());
        }
    }
    Some((doc, ids))
}

fn styles(page: &Page, doc: &mut Document, rows: &[Row]) {
    let mut sheets = Vec::new();
    for row in rows {
        if row.tag != "style" || (row.kind != 0 && row.kind != 1) {
            continue;
        }
        let css = row
            .children
            .iter()
            .filter_map(|child| rows.iter().find(|candidate| candidate.node == *child))
            .filter(|candidate| candidate.kind == 3)
            .map(|candidate| candidate.text.as_str())
            .collect::<String>();
        if !css.trim().is_empty() {
            sheets.push(css);
        }
    }
    let mut engine = StyleEngine::with_media(page.media);
    for css in sheets {
        engine.add_sheet(Stylesheet::with_origin(&css, Origin::Author, None));
    }
    engine.restyle(doc);
}

fn include(slot: &mut Option<Rect>, rect: Rect) {
    *slot = Some(slot.map_or(rect, |old| old.union(&rect)));
}

fn collect(
    bx: &LayoutBox,
    wanted: NodeId,
    border: &mut Option<Rect>,
    content: &mut Option<Rect>,
    scroll: &mut (f32, f32),
) {
    if bx.node == Some(wanted) {
        include(border, bx.rect);
        include(content, bx.padding);
        let width = if bx.scroll_width > 0.0 {
            bx.scroll_width
        } else {
            (bx.painted.right() - bx.border.x).max(bx.border.w).max(0.0)
        };
        let height = if bx.scroll_height > 0.0 {
            bx.scroll_height
        } else {
            (bx.painted.bottom() - bx.border.y)
                .max(bx.border.h)
                .max(0.0)
        };
        scroll.0 = scroll.0.max(width);
        scroll.1 = scroll.1.max(height);
    }
    for child in &bx.children {
        collect(child, wanted, border, content, scroll);
    }
}

fn svg_number(row: &Row, name: &str) -> Option<f32> {
    row.attrs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .and_then(|(_, value)| {
            let value = value.trim();
            let value = value.strip_suffix("px").unwrap_or(value);
            value
                .parse::<f32>()
                .ok()
                .filter(|number| number.is_finite() && *number > 0.0)
        })
}

/// Intrinsic dimensions for an inline SVG in the private measuring pass. This is deliberately a
/// sizing description, not a second SVG renderer: the engine remains responsible for pixels.
fn svg_size(row: &Row) -> Option<(u32, u32)> {
    let view = row
        .attrs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("viewBox"))
        .and_then(|(_, value)| {
            value
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|part| !part.is_empty())
                .map(|part| part.parse::<f32>().ok())
                .collect::<Option<Vec<_>>>()
        })
        .filter(|values| {
            values.len() == 4
                && values[2].is_finite()
                && values[3].is_finite()
                && values[2] > 0.0
                && values[3] > 0.0
        });
    let (width, height) = if let Some(values) = view {
        (values[2], values[3])
    } else {
        (
            svg_number(row, "width").unwrap_or(300.0),
            svg_number(row, "height").unwrap_or(150.0),
        )
    };
    if width > 4096.0 || height > 4096.0 || width * height > 16_000_000.0 {
        return None;
    }
    Some((width.ceil().max(1.0) as u32, height.ceil().max(1.0) as u32))
}

fn inline_images(doc: &Document, ids: &BTreeMap<u32, NodeId>, rows: &[Row]) -> Images {
    let mut images = Images::default();
    for row in rows {
        if row.tag != "svg" {
            continue;
        }
        let Some(&id) = ids.get(&row.node) else {
            continue;
        };
        let Some((width, height)) = svg_size(row) else {
            continue;
        };
        let key = format!("inline-svg:{:p}:{}", doc, id.0);
        images.insert(
            key.clone(),
            Arc::new(ImageBits {
                width,
                height,
                raster_scale: 1,
                rgba: Arc::new(Vec::new()),
                src: key,
                current_color: None,
            }),
        );
    }
    images
}

/// Measure `requested` in the private optimistic document. `None` means that it generated no box.
pub(crate) fn measure(
    page: &Page,
    requested: u32,
    rows: &[Row],
    text: &mut TextMeasurer,
) -> Option<Measurement> {
    let (mut doc, ids) = build(page, rows)?;
    let wanted = *ids.get(&requested)?;
    styles(page, &mut doc, rows);
    let viewport = Sz::new(page.viewport[0] as f32, page.viewport[1] as f32);
    let images = inline_images(&doc, &ids, rows);
    let (root, stats) = layout_flow_with_images(&doc, viewport, text, &images);
    let (mut border, mut content, mut scroll) = (None, None, (0.0, 0.0));
    collect(&root, wanted, &mut border, &mut content, &mut scroll);
    let border = border?;
    let content = content.unwrap_or(border);
    Some(Measurement {
        rect: [
            border.x as f64,
            border.y as f64,
            border.w as f64,
            border.h as f64,
        ],
        content: [
            content.x as f64,
            content.y as f64,
            content.w as f64,
            content.h as f64,
        ],
        scroll: [scroll.0 as f64, scroll.1 as f64],
        document_scroll: [stats.scroll.w as f64, stats.scroll.h as f64],
    })
}
