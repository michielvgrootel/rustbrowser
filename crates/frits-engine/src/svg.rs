//! The small SVG image reader used for icon sprites.
//!
//! SVG is XML, but the HTML parser already has the foreign-content rules needed
//! here and keeps the engine from carrying a second markup parser. Path data is
//! rasterised by `zeno`, the same coverage rasteriser used for glyph outlines.

use frits_core::dom::{Document, NodeId, NodeKind};
use frits_core::paint::ImageBits;
use frits_core::Color;
use std::sync::Arc;
use zeno::{Fill, Mask, Transform};

/// Vector pictures are rasterised above their viewBox size so small icons and
/// detailed logos remain smooth when painted or viewed on a high-DPI display.
const SVG_RASTER_SCALE: u32 = 4;
const MAX_SVG_RASTER_DIMENSION: u32 = 4096;
const MAX_SVG_RASTER_PIXELS: u64 = 4_000_000;

/// Is this an SVG payload rather than a raster image?
pub fn is_svg(bytes: &[u8], src: &str) -> bool {
    let path = src
        .split(['?', '#'])
        .next()
        .unwrap_or(src)
        .to_ascii_lowercase();
    if path.ends_with(".svg") || src.starts_with("data:image/svg+xml") {
        return true;
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let text = text.trim_start_matches('\u{feff}').trim_start();
    text.starts_with("<svg") || text.starts_with("<?xml") && text.contains("<svg")
}

#[derive(Clone)]
struct PaintStyle {
    fill: String,
    fill_rule: Fill,
    opacity: f32,
}

impl Default for PaintStyle {
    fn default() -> Self {
        Self {
            // An inline icon inherits its host's colour. A standalone SVG's
            // initial colour is black, which is also the engine's default tint.
            fill: "currentColor".to_string(),
            fill_rule: Fill::NonZero,
            opacity: 1.0,
        }
    }
}

struct Canvas {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    current: Vec<u8>,
    mask: Vec<u8>,
    has_current: bool,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        let len = width as usize * height as usize;
        Self {
            width,
            height,
            rgba: vec![0; len * 4],
            current: vec![0; len],
            mask: vec![0; len],
            has_current: false,
        }
    }

    /// Source-over one path mask. `current` paths are stored as white and their
    /// effective coverage is kept separately for the painter's tint pass.
    fn paint(&mut self, mask: &[u8], color: Color, current: bool, opacity: f32) {
        let source = if current { Color::WHITE } else { color };
        let src = [
            channel_color(source, 0) as f32 / 255.0,
            channel_color(source, 1) as f32 / 255.0,
            channel_color(source, 2) as f32 / 255.0,
        ];
        let source_alpha = if current { 1.0 } else { color.a as f32 / 255.0 };
        for (i, &coverage) in mask.iter().enumerate() {
            // Empty spans are common for detailed icons. They leave both the colour and the
            // currentColor coverage untouched, so do not do floating-point work for them.
            if coverage == 0 {
                continue;
            }
            let coverage = coverage as f32 / 255.0 * opacity;
            if coverage <= 0.0 {
                continue;
            }
            let old = self.current[i] as f32 / 255.0;
            if current {
                self.has_current = true;
            }
            let alpha = coverage * source_alpha;
            if alpha <= 0.0 {
                continue;
            }
            let at = i * 4;
            let dst_a = self.rgba[at + 3] as f32 / 255.0;
            let out_a = alpha + dst_a * (1.0 - alpha);
            if out_a > 0.0 {
                for (dst, source) in self.rgba[at..at + 3].iter_mut().zip(src.iter()) {
                    let old = *dst as f32 / 255.0;
                    let value = (*source * alpha + old * dst_a * (1.0 - alpha)) / out_a;
                    *dst = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
                self.rgba[at + 3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            self.current[i] = if current {
                (alpha + old * (1.0 - alpha)).clamp(0.0, 1.0) * 255.0
            } else {
                (old * (1.0 - alpha)).clamp(0.0, 1.0) * 255.0
            } as u8;
        }
    }
}

fn channel_color(color: Color, channel: usize) -> u8 {
    match channel {
        0 => color.r,
        1 => color.g,
        2 => color.b,
        _ => color.a,
    }
}

fn attr<'a>(doc: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
    doc.node(id)?
        .attrs
        .iter()
        .find(|(atom, _)| doc.atom(*atom).eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn number(raw: &str) -> Option<f32> {
    let raw = raw.trim();
    let raw = raw.strip_suffix("px").unwrap_or(raw);
    raw.parse::<f32>().ok().filter(|v| v.is_finite())
}

fn view_box(doc: &Document, target: NodeId, root: NodeId) -> Result<[f32; 4], String> {
    if let Some(raw) = attr(doc, target, "viewBox").or_else(|| attr(doc, root, "viewBox")) {
        let values: Vec<f32> = raw
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|part| !part.is_empty())
            .map(number)
            .collect::<Option<_>>()
            .ok_or_else(|| "invalid SVG viewBox".to_string())?;
        if values.len() == 4 && values[2] > 0.0 && values[3] > 0.0 {
            return Ok([values[0], values[1], values[2], values[3]]);
        }
    }
    let dimension = |name: &str, fallback: f32| {
        attr(doc, target, name)
            .or_else(|| attr(doc, root, name))
            .and_then(number)
            .filter(|v| *v > 0.0)
            .unwrap_or(fallback)
    };
    Ok([
        0.0,
        0.0,
        dimension("width", 300.0),
        dimension("height", 150.0),
    ])
}

fn inherited(doc: &Document, id: NodeId, parent: &PaintStyle) -> PaintStyle {
    let mut style = parent.clone();
    if let Some(fill) = attr(doc, id, "fill") {
        style.fill = fill.to_string();
    }
    if let Some(rule) = attr(doc, id, "fill-rule") {
        style.fill_rule = if rule.trim().eq_ignore_ascii_case("evenodd") {
            Fill::EvenOdd
        } else {
            Fill::NonZero
        };
    }
    if let Some(opacity) = attr(doc, id, "opacity").and_then(number) {
        style.opacity *= opacity.clamp(0.0, 1.0);
    }
    if let Some(opacity) = attr(doc, id, "fill-opacity").and_then(number) {
        style.opacity *= opacity.clamp(0.0, 1.0);
    }
    style
}

fn paint_of(style: &PaintStyle) -> Result<Option<(Color, bool)>, String> {
    let raw = style.fill.trim();
    if raw.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    if raw.eq_ignore_ascii_case("currentcolor") {
        return Ok(Some((Color::WHITE, true)));
    }
    frits_css::parse_color(raw, Some(Color::WHITE))
        .map(|color| Some((color, false)))
        .ok_or_else(|| format!("unsupported SVG fill `{raw}`"))
}

#[derive(Debug)]
enum PathToken {
    Command(char),
    Number(String),
}

fn path_arity(command: char) -> Option<usize> {
    Some(match command {
        'M' | 'm' | 'L' | 'l' | 'T' | 't' => 2,
        'H' | 'h' | 'V' | 'v' => 1,
        'C' | 'c' => 6,
        'S' | 's' | 'Q' | 'q' => 4,
        'A' | 'a' => 7,
        'Z' | 'z' => 0,
        _ => return None,
    })
}

fn number_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    if matches!(bytes.get(i), Some(b'+' | b'-')) {
        i += 1;
    }
    let mut digits = 0;
    while bytes.get(i).is_some_and(u8::is_ascii_digit) {
        digits += 1;
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            digits += 1;
            i += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let exponent = i;
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let first = i;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == first {
            i = exponent;
        }
    }
    Some(i)
}

fn path_tokens(data: &str) -> Option<Vec<PathToken>> {
    let bytes = data.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() || bytes[i] == b',' {
            i += 1;
            continue;
        }
        if bytes[i].is_ascii_alphabetic() {
            tokens.push(PathToken::Command(bytes[i] as char));
            i += 1;
            continue;
        }
        let end = number_end(bytes, i)?;
        if end == i {
            return None;
        }
        tokens.push(PathToken::Number(data[i..end].to_string()));
        i = end;
    }
    Some(tokens)
}

/// Make implicit repeated parameter groups explicit. `zeno`'s SVG reader
/// handles the first arc group but not the next one without a command letter;
/// writing the groups out is valid SVG and keeps that reader's semantics.
fn normalize_path(data: &str) -> String {
    let Some(tokens) = path_tokens(data) else {
        return data.to_string();
    };
    let mut out = String::new();
    let mut current = None;
    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            PathToken::Command(command) => {
                out.push(*command);
                current = (!matches!(command, 'Z' | 'z')).then_some(*command);
                i += 1;
            }
            PathToken::Number(_) => {
                let Some(command) = current else {
                    return data.to_string();
                };
                let Some(arity) = path_arity(command) else {
                    return data.to_string();
                };
                if arity == 0 || i + arity > tokens.len() {
                    return data.to_string();
                }
                for token in &tokens[i..i + arity] {
                    let PathToken::Number(number) = token else {
                        return data.to_string();
                    };
                    out.push(' ');
                    out.push_str(number);
                }
                i += arity;
                if i < tokens.len() && matches!(&tokens[i], PathToken::Number(_)) {
                    out.push(if command == 'M' {
                        'L'
                    } else if command == 'm' {
                        'l'
                    } else {
                        command
                    });
                }
            }
        }
    }
    out
}

fn render_path(
    canvas: &mut Canvas,
    data: &str,
    transform: Transform,
    style: &PaintStyle,
) -> Result<(), String> {
    let Some((color, current)) = paint_of(style)? else {
        return Ok(());
    };
    if data.trim().is_empty() {
        return Ok(());
    }
    let normalized = normalize_path(data);
    // Zeno writes only the spans it covers. Clear the reusable allocation so a previous path
    // cannot leak coverage into the empty part of this one.
    let mut mask = std::mem::take(&mut canvas.mask);
    mask.fill(0);
    Mask::new(normalized.as_str())
        .size(canvas.width, canvas.height)
        .transform(Some(transform))
        .style(style.fill_rule)
        .render_into(&mut mask, None);
    canvas.paint(&mask, color, current, style.opacity);
    canvas.mask = mask;
    Ok(())
}

fn shape_path(doc: &Document, id: NodeId, tag: &str) -> Option<String> {
    let number_attr =
        |name: &str, default: f32| attr(doc, id, name).and_then(number).unwrap_or(default);
    match tag {
        "rect" => {
            let (x, y) = (number_attr("x", 0.0), number_attr("y", 0.0));
            let (w, h) = (number_attr("width", 0.0), number_attr("height", 0.0));
            (w > 0.0 && h > 0.0).then(|| format!("M{x} {y}h{w}v{h}H{x}Z"))
        }
        "circle" | "ellipse" => {
            let (cx, cy) = (number_attr("cx", 0.0), number_attr("cy", 0.0));
            let (rx, ry) = if tag == "circle" {
                let r = number_attr("r", 0.0);
                (r, r)
            } else {
                (number_attr("rx", 0.0), number_attr("ry", 0.0))
            };
            if rx <= 0.0 || ry <= 0.0 {
                return None;
            }
            let k = 0.552_284_8;
            Some(format!(
                "M{} {}C{} {} {} {} {} {}C{} {} {} {} {} {}C{} {} {} {} {} {}C{} {} {} {} {} {}Z",
                cx + rx,
                cy,
                cx + rx,
                cy + k * ry,
                cx + k * rx,
                cy + ry,
                cx,
                cy + ry,
                cx - k * rx,
                cy + ry,
                cx - rx,
                cy + k * ry,
                cx - rx,
                cy,
                cx - rx,
                cy - k * ry,
                cx - k * rx,
                cy - ry,
                cx,
                cy - ry,
                cx + k * rx,
                cy - ry,
                cx + rx,
                cy - k * ry,
                cx + rx,
                cy,
            ))
        }
        "polygon" | "polyline" => {
            let points = attr(doc, id, "points")?;
            let values: Vec<f32> = points
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|part| !part.is_empty())
                .map(number)
                .collect::<Option<_>>()?;
            if values.len() < 4 || !values.len().is_multiple_of(2) {
                return None;
            }
            let mut path = format!("M{} {}", values[0], values[1]);
            for pair in values.as_chunks::<2>().0.iter().skip(1) {
                path.push_str(&format!("L{} {}", pair[0], pair[1]));
            }
            if tag == "polygon" {
                path.push('Z');
            }
            Some(path)
        }
        _ => None,
    }
}

fn render_children(
    doc: &Document,
    parent: NodeId,
    style: &PaintStyle,
    canvas: &mut Canvas,
    transform: Transform,
    depth: usize,
) -> Result<(), String> {
    for child in doc.children(parent) {
        render_node(doc, child, style, canvas, transform, depth + 1)?;
    }
    Ok(())
}

fn render_node(
    doc: &Document,
    id: NodeId,
    parent: &PaintStyle,
    canvas: &mut Canvas,
    transform: Transform,
    depth: usize,
) -> Result<(), String> {
    if depth > 32 {
        return Err("SVG reference nesting is too deep".to_string());
    }
    let Some(node) = doc.node(id) else {
        return Ok(());
    };
    if node.kind != NodeKind::Element {
        return Ok(());
    }
    let tag = doc.atom(node.tag);
    match tag {
        "defs" | "clippath" | "mask" | "pattern" | "marker" | "title" | "desc" | "metadata"
        | "style" => Ok(()),
        "symbol" => Ok(()),
        "g" | "svg" => {
            let style = inherited(doc, id, parent);
            render_children(doc, id, &style, canvas, transform, depth)
        }
        "path" => {
            let style = inherited(doc, id, parent);
            if let Some(data) = attr(doc, id, "d") {
                render_path(canvas, data, transform, &style)?;
            }
            // The HTML tree builder can leave a self-closing foreign path open
            // when another path follows it. Those are parser siblings in SVG
            // terms, so walk the nested nodes instead of dropping them.
            render_children(doc, id, parent, canvas, transform, depth)
        }
        "rect" | "circle" | "ellipse" | "polygon" | "polyline" => {
            let style = inherited(doc, id, parent);
            if let Some(data) = shape_path(doc, id, tag) {
                render_path(canvas, &data, transform, &style)?;
            }
            render_children(doc, id, parent, canvas, transform, depth)
        }
        "use" => {
            let href = attr(doc, id, "href")
                .or_else(|| attr(doc, id, "xlink:href"))
                .unwrap_or("");
            let Some(fragment) = href.strip_prefix('#') else {
                return Err("external nested SVG use is not supported".to_string());
            };
            let target = doc
                .descendants(NodeId::ROOT)
                .into_iter()
                .find(|candidate| attr(doc, *candidate, "id") == Some(fragment))
                .ok_or_else(|| format!("SVG reference `#{fragment}` was not found"))?;
            let style = inherited(doc, id, parent);
            let target_tag = doc.tag_of(target).map(|a| doc.atom(a)).unwrap_or("");
            let target_style = inherited(doc, target, &style);
            if matches!(target_tag, "symbol" | "g" | "svg") {
                return render_children(doc, target, &target_style, canvas, transform, depth);
            }
            render_node(doc, target, &style, canvas, transform, depth)
        }
        "text" | "image" | "foreignobject" => Err(format!("SVG <{tag}> is not supported")),
        "line" => Ok(()),
        _ => {
            let style = inherited(doc, id, parent);
            render_children(doc, id, &style, canvas, transform, depth)
        }
    }
}

/// Decode an SVG document or one symbol selected by the URL fragment.
pub fn decode(bytes: &[u8], src: &str) -> Result<Arc<ImageBits>, String> {
    let text = std::str::from_utf8(bytes).map_err(|e| format!("{src}: {e}"))?;
    let parsed = frits_html::parse(text);
    let doc = &parsed.doc;
    let root = doc
        .descendants(NodeId::ROOT)
        .into_iter()
        .find(|id| doc.tag_of(*id).is_some_and(|tag| doc.atom(tag) == "svg"))
        .ok_or_else(|| format!("{src}: no SVG root"))?;
    let fragment = frits_net::Url::parse(src)
        .ok()
        .and_then(|url| url.fragment)
        .or_else(|| {
            src.split_once('#')
                .map(|(_, fragment)| fragment.to_string())
        })
        .unwrap_or_default();
    let target = if fragment.is_empty() {
        root
    } else {
        doc.descendants(NodeId::ROOT)
            .into_iter()
            .find(|id| attr(doc, *id, "id") == Some(fragment.as_str()))
            .ok_or_else(|| format!("{src}: SVG fragment `#{fragment}` was not found"))?
    };
    let view = view_box(doc, target, root).map_err(|e| format!("{src}: {e}"))?;
    if view[2] * view[3] > 16_000_000.0 {
        return Err(format!("{src}: SVG dimensions are too large"));
    }
    let width = view[2].ceil().max(1.0) as u32;
    let height = view[3].ceil().max(1.0) as u32;
    if width > MAX_SVG_RASTER_DIMENSION || height > MAX_SVG_RASTER_DIMENSION {
        return Err(format!("{src}: SVG dimensions are too large"));
    }
    // Keep the intrinsic dimensions for layout, but give the painter more texels
    // than the viewBox asks for. Large, already-detailed pictures get a smaller
    // scale (or none) so supersampling cannot turn into an unbounded allocation.
    let mut raster_scale = SVG_RASTER_SCALE
        .min(MAX_SVG_RASTER_DIMENSION / width)
        .min(MAX_SVG_RASTER_DIMENSION / height)
        .max(1);
    while raster_scale > 1
        && (width as u64) * (height as u64) * (raster_scale * raster_scale) as u64
            > MAX_SVG_RASTER_PIXELS
    {
        raster_scale -= 1;
    }
    let raster_width = width * raster_scale;
    let raster_height = height * raster_scale;
    let sx = raster_width as f32 / view[2];
    let sy = raster_height as f32 / view[3];
    let transform = Transform::new(sx, 0.0, 0.0, sy, -view[0] * sx, -view[1] * sy);
    let mut canvas = Canvas::new(raster_width, raster_height);
    let style = inherited(doc, target, &PaintStyle::default());
    render_children(doc, target, &style, &mut canvas, transform, 0)
        .map_err(|e| format!("{src}: {e}"))?;
    // An empty SVG is still a valid transparent image. Its intrinsic dimensions are useful to
    // layout and to `naturalWidth`/`naturalHeight` even when there is no ink to rasterise.
    Ok(Arc::new(ImageBits {
        width,
        height,
        raster_scale,
        rgba: Arc::new(canvas.rgba),
        src: src.to_string(),
        current_color: canvas.has_current.then(|| Arc::new(canvas.current)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_path_and_keeps_current_color_coverage() {
        let image = decode(
            br#"<svg viewBox="0 0 2 1"><path d="M0 0h2v1H0z"/></svg>"#,
            "icon.svg",
        )
        .expect("a simple SVG");
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(image.raster_scale, 4);
        assert_eq!((image.raster_width(), image.raster_height()), (8, 4));
        assert_eq!(image.rgba.len(), 8 * 4 * 4);
        assert!(image
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [255, 255, 255, 255]));
        let current = image.current_color.as_ref().unwrap();
        assert_eq!(current.len(), 8 * 4);
        assert!(current.iter().all(|coverage| *coverage == 255));
    }

    #[test]
    fn fixed_colour_paths_are_not_part_of_the_tint_mask() {
        let image = decode(
            br##"<svg viewBox="0 0 2 1"><path fill="#ff0000" d="M0 0h1v1H0z"/><path d="M1 0h1v1H1z"/></svg>"##,
            "icon.svg",
        )
        .expect("two differently coloured paths");
        assert_eq!(&image.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&image.rgba[image.rgba.len() - 4..], &[255, 255, 255, 255]);
        let current = image.current_color.as_ref().unwrap();
        assert_eq!(current[0], 0);
        assert_eq!(current[current.len() - 1], 255);
    }

    #[test]
    fn a_url_fragment_selects_a_sprite_symbol() {
        let image = decode(
            br##"<svg><symbol id="one" viewBox="0 0 1 1"><path fill="#ff0000" d="M0 0h1v1H0z"/></symbol><symbol id="two" viewBox="0 0 2 1"><path fill="#00ff00" d="M0 0h2v1H0z"/></symbol></svg>"##,
            "sprite.svg#two",
        )
        .expect("the requested symbol");
        assert_eq!((image.width, image.height), (2, 1));
        assert_eq!(&image.rgba[..4], &[0, 255, 0, 255]);
        assert!(image.current_color.is_none());
    }

    #[test]
    fn an_empty_svg_is_a_transparent_image_with_intrinsic_dimensions() {
        let image = decode(
            br#"<svg width="42" height="42" xmlns="http://www.w3.org/2000/svg"></svg>"#,
            "empty.svg",
        )
        .expect("an empty SVG is a valid transparent picture");
        assert_eq!((image.width, image.height), (42, 42));
        assert!(image.rgba.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn repeated_arc_groups_are_explicit_before_rasterisation() {
        let path = "M0 0A1 1 0 0 1 2 2 3 3 0 0 1 4 4";
        let normalized = normalize_path(path);
        assert!(
            zeno::validate_svg(&normalized).is_ok(),
            "normalised path should validate: {normalized}"
        );
        let svg = format!("<svg viewBox=\"0 0 4 4\"><path d=\"{path}\"/></svg>");
        let image = decode(svg.as_bytes(), "arcs.svg").expect("repeated arcs");
        assert!(image.rgba.iter().any(|byte| *byte != 0));
    }
}
