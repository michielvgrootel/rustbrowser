//! HTML's own presentation: the attributes that are secretly declarations.
//!
//! `valign`, `width`, `bgcolor` and their relatives are not CSS, but HTML §15.3.8 says a user
//! agent must read them as though they had been written in CSS, and §15.2 says where the
//! result sits in the cascade: *"the author-level zero-specificity presentational hints part
//! of the CSS cascade"*. That is an odd place to model, and [`crate::cascade`] takes them in
//! the shape that answers it: this module turns an element's attributes into ordinary
//! [`Declaration`]s, and the cascade slots them at author origin, zero specificity, order
//! zero, *before* the rules it then gathers. A stable sort does the rest — a hint outranks
//! every rule of the user agent sheet and loses to every rule of the page's own, including a
//! zero-specificity rule written first, which is exactly what "at the start of the author
//! cascade" buys. `style=""` still wins, because it outranks every author rule anyway.
//!
//! Two sentences of §15.2 decide what a value becomes, and both are a parse followed by a
//! unit:
//!
//! * *maps to the **pixel length** property* — parse the value as a non-negative integer and
//!   use it as `px`; `cellspacing` and `cellpadding` are read this way.
//! * *maps to the **dimension** property* — parse it as a dimension: a number means `px` and a
//!   percentage means `%`. `width` and `height` are read this way, sometimes *(ignoring zero)*,
//!   where a `0` is not a hint at all and the property is left to say what it would have said.
//!
//! A value that does not parse is not a declaration. HTML's parse error and CSS's invalid
//! declaration have the same outcome — the property keeps the value it had — so `width="wide"`
//! and `valign="whenever"` cost nothing and change nothing, while the obsolete spellings the
//! section still lists (`valign="absmiddle"`) fold onto the keyword they were aliases of.
//!
//! What is *not* here is the rest of §15.3's attribute list: `border`, `frame` and `rules` are
//! about border styles and would repaint the tables that already work, and `hspace`, `vspace` and
//! `<font>`'s `color`/`face`/`size` are phrasing rather than layout. What is here is the part of
//! HTML's presentation this engine lays out: the table, its groups, its rows, its cells, and the
//! size an image or frame was asked for (§15.4.3) — which is why the layout stage never has to go
//! looking at an attribute for a number.

use frits_core::dom::{Document, NodeId};

use crate::parser::Declaration;
use crate::selector::attr;

/// One hint: a property, and the value the attribute stood for already written in CSS syntax.
///
/// Built rather than printed into a stylesheet and re-parsed: an attribute is free-form text,
/// and building the pair keeps a value full of `;` or `}` an ordinary value instead of a
/// declaration boundary.
fn decl(out: &mut Vec<Declaration>, name: &str, value: impl Into<String>) {
    out.push(Declaration {
        name: name.to_string(),
        value: value.into(),
        important: false,
    });
}

/// The declarations `node`'s attributes stand for, in the order HTML's rules read them.
///
/// Nothing here is a rule, so [`crate::cascade::StyleEngine::matched_for`] does not report
/// hints and the inspector's "matched rules" pane shows the page's CSS and not the markup's —
/// the same deal `style=""` makes.
///
/// A hint whose property the layout does not read yet is still recorded: a `<tr height>` is one,
/// since a row takes the height of its tallest cell and the row's own `height` asks for nothing.
/// What the markup wanted is a fact an inspector reports even where the box does not obey it.
pub fn hints(doc: &Document, node: NodeId) -> Vec<Declaration> {
    let mut out = Vec::new();
    let Some(n) = doc.node(node) else { return out };
    // The overwhelmingly common case, answered before any attribute is looked at.
    if n.attrs.is_empty() {
        return out;
    }
    match doc.atom(n.tag) {
        // §15.3.8, in the order the section lists the rules.
        "table" => {
            pixels(&mut out, "border-spacing", attr(doc, node, "cellspacing"));
            length(&mut out, "width", attr(doc, node, "width"), Nonzero::Yes);
            length(&mut out, "height", attr(doc, node, "height"), Nonzero::No);
            background(&mut out, attr(doc, node, "bgcolor"));
        }
        "thead" | "tbody" | "tfoot" | "tr" => {
            aligned(&mut out, doc, node);
            length(&mut out, "height", attr(doc, node, "height"), Nonzero::No);
            background(&mut out, attr(doc, node, "bgcolor"));
        }
        "td" | "th" => {
            aligned(&mut out, doc, node);
            length(&mut out, "width", attr(doc, node, "width"), Nonzero::Yes);
            length(&mut out, "height", attr(doc, node, "height"), Nonzero::Yes);
            // `cellpadding` is written on the table and spent on its cells, which makes it the
            // one hint here that has to leave the element it was read from.
            if let Some(table) = enclosing_table(doc, node) {
                pixels(&mut out, "padding", attr(doc, table, "cellpadding"));
            }
            background(&mut out, attr(doc, node, "bgcolor"));
            if attr(doc, node, "nowrap").is_some() {
                decl(&mut out, "white-space", "nowrap");
            }
        }
        "col" | "colgroup" => {
            length(&mut out, "width", attr(doc, node, "width"), Nonzero::No);
        }
        // §15.4.3: the size an embedded picture was asked for is a hint about its box. It is
        // worth getting right for more than fidelity — a page whose image arrives with a width
        // already on it does not reflow the text under it when the pixels turn up.
        "img" | "embed" | "iframe" | "object" | "video" => {
            length(&mut out, "width", attr(doc, node, "width"), Nonzero::No);
            length(&mut out, "height", attr(doc, node, "height"), Nonzero::No);
        }
        // An image button, and only one: §15.4.3 gives the attributes to `input` in the Image
        // Button state, not to a text field that happens to have a `width` on it.
        "input"
            if attr(doc, node, "type").is_some_and(|t| t.trim().eq_ignore_ascii_case("image")) =>
        {
            length(&mut out, "width", attr(doc, node, "width"), Nonzero::No);
            length(&mut out, "height", attr(doc, node, "height"), Nonzero::No);
        }
        // MathML's mspace is an empty inline-level box whose presentational attributes are
        // dimensions, just like the corresponding HTML embedded-content attributes.
        "mspace" => {
            length(&mut out, "width", attr(doc, node, "width"), Nonzero::No);
            length(&mut out, "height", attr(doc, node, "height"), Nonzero::No);
        }
        "body" => background(&mut out, attr(doc, node, "bgcolor")),
        _ => {}
    }
    out
}

/// `align` and `valign` on a table section, a row or a cell (§15.3.8).
fn aligned(out: &mut Vec<Declaration>, doc: &Document, node: NodeId) {
    if let Some(v) = attr(doc, node, "valign").and_then(vertical) {
        decl(out, "vertical-align", v);
    }
    if let Some(v) = attr(doc, node, "align").and_then(horizontal) {
        decl(out, "text-align", v);
    }
}

/// `valign`, whose four live values are the four keywords of `vertical-align` — and whose
/// obsolete `absmiddle` and `absbottom` meant `middle` and `bottom`, and are read as such.
fn vertical(raw: &str) -> Option<&'static str> {
    match lower(raw).as_str() {
        "top" => Some("top"),
        "middle" | "absmiddle" => Some("middle"),
        "bottom" | "absbottom" => Some("bottom"),
        "baseline" => Some("baseline"),
        _ => None,
    }
}

/// `align`, which spells centring two ways and otherwise names the side.
fn horizontal(raw: &str) -> Option<&'static str> {
    match lower(raw).as_str() {
        "left" => Some("left"),
        "right" => Some("right"),
        "center" | "middle" => Some("center"),
        "justify" => Some("justify"),
        _ => None,
    }
}

/// `bgcolor`, on the page or on a table part.
///
/// HTML parses these as a *legacy color value*: a CSS colour, or the same thing with the `#`
/// left off — the one spelling CSS itself refuses. Anything else is handed to the property's
/// own parser, which is the judge of named colours anyway and drops what it cannot read.
fn background(out: &mut Vec<Declaration>, raw: Option<&str>) {
    let Some(raw) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return;
    };
    if raw.starts_with('#') || !is_hex_colour(raw) {
        decl(out, "background-color", raw);
    } else {
        decl(out, "background-color", format!("#{raw}"));
    }
}

/// A legacy colour that left its `#` behind: 3, 4, 6 or 8 hex digits, and nothing else.
fn is_hex_colour(v: &str) -> bool {
    matches!(v.len(), 3 | 4 | 6 | 8) && v.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether a `0` counts as a hint.
///
/// HTML writes *(ignoring zero)* next to the widths and heights a browser is meant to read as
/// "nothing said": a `<td width="0">` in a browser is a cell as narrow as its content can get,
/// not a cell of zero width with its words hanging out of it.
enum Nonzero {
    Yes,
    No,
}

/// *maps to the dimension property*: a number is a pixel length, a percentage is itself.
fn length(out: &mut Vec<Declaration>, name: &str, raw: Option<&str>, zero: Nonzero) {
    if let Some(value) = raw.and_then(|v| dimension(v, matches!(zero, Nonzero::Yes))) {
        decl(out, name, value);
    }
}

/// *maps to the pixel length property*: a whole number of pixels, or nothing.
fn pixels(out: &mut Vec<Declaration>, name: &str, raw: Option<&str>) {
    let Some(v) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return;
    };
    let v = v.strip_prefix('+').unwrap_or(v);
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        // Trailing junk is a parse error in HTML's integer rules, and a parse error is not a
        // hint — so `cellspacing="4px"` leaves an author's `border-spacing: 4px` standing
        // rather than replacing it with a value the author never wrote.
        return;
    }
    decl(out, name, format!("{v}px"));
}

/// HTML's "rules for parsing dimension values", which allow a number and a unit and little
/// else: `120`, `120px` and `40%` are dimensions; `120 points` and `-3` are not.
fn dimension(raw: &str, ignore_zero: bool) -> Option<String> {
    let v = raw.trim();
    let (digits, unit) = match v.strip_suffix('%') {
        Some(n) => (n, "%"),
        None if v.len() > 2 && v[v.len() - 2..].eq_ignore_ascii_case("px") => {
            (&v[..v.len() - 2], "px")
        }
        None => (v, "px"),
    };
    let digits = digits.trim().strip_prefix('+').unwrap_or(digits.trim());
    let mut dots = false;
    if digits.is_empty()
        || !digits.bytes().all(|b| {
            if b == b'.' {
                !dots && {
                    dots = true;
                    true
                }
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return None;
    }
    let n: f64 = digits.parse().ok()?;
    if n == 0.0 && ignore_zero {
        return None;
    }
    // `40.00%` is the dimension `40%` was, and CSS need not be told the difference.
    Some(if n == n.trunc() && n.abs() < 1e15 {
        format!("{}{}", n as i64, unit)
    } else {
        format!("{n}{unit}")
    })
}

/// Lowercased for the ASCII case-insensitive comparison HTML's attribute values ask for.
fn lower(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// The table a cell belongs to: the nearest element that is one, which is the table whose
/// `cellpadding` the cell pays.
fn enclosing_table(doc: &Document, node: NodeId) -> Option<NodeId> {
    let mut cur = doc.node(node)?.parent;
    while let Some(n) = doc.node(cur) {
        if doc.atom(n.tag) == "table" {
            return Some(cur);
        }
        cur = n.parent;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HTML's "rules for parsing dimension values": a number, a unit, and no room for anything
    /// else. A whole number comes back without its `.0`, because CSS has no use for the answer
    /// `40.00%` that `40%` would not do as well.
    #[test]
    fn a_dimension_is_a_number_and_a_unit() {
        for (raw, want) in [
            ("120", "120px"),
            (" 120 ", "120px"),
            ("120px", "120px"),
            ("120PX", "120px"),
            ("+120", "120px"),
            ("1.50", "1.5px"),
            ("40%", "40%"),
            ("40.00%", "40%"),
            ("0", "0px"),
        ] {
            assert_eq!(dimension(raw, false).as_deref(), Some(want), "`{raw}`");
        }
        for raw in [
            "",
            " ",
            "wide",
            "-3",
            "12px solid",
            "1.2.3",
            "5 0%",
            "1e3",
            "px",
        ] {
            assert_eq!(dimension(raw, false), None, "`{raw}` is not a dimension");
        }
        // *(ignoring zero)* is about the one value, not about the unit it wears.
        for raw in ["0", "0px", "0.0", "0%"] {
            assert_eq!(
                dimension(raw, true),
                None,
                "`{raw}` says nothing where HTML says so"
            );
        }
    }

    /// *maps to the pixel length property* is the stricter of the two number rules — digits, and
    /// a parse error on anything else. An error is not a hint of zero either: it is no
    /// declaration, which leaves whatever the sheets said standing.
    #[test]
    fn a_pixel_length_is_digits_and_nothing_more() {
        let mut out = Vec::new();
        for (raw, want) in [("8", "8px"), ("+8", "8px"), (" 8 ", "8px"), ("0", "0px")] {
            out.clear();
            pixels(&mut out, "padding", Some(raw));
            assert_eq!(out.len(), 1, "`{raw}` is a non-negative integer");
            assert_eq!(out[0].value, want);
            assert!(!out[0].important, "an attribute is never `!important`");
        }
        for raw in ["", "4px", "1.5", "-2", "eight", "4 px"] {
            out.clear();
            pixels(&mut out, "padding", Some(raw));
            assert!(
                out.is_empty(),
                "`{raw}` is a parse error, so it is no declaration"
            );
        }
    }

    /// The keyword attributes are matched the way HTML matches them — ASCII case-insensitive,
    /// surrounding spaces ignored — and keep the obsolete spellings that meant the same thing.
    #[test]
    fn the_keyword_attributes_keep_their_old_spellings() {
        for (raw, want) in [
            ("top", "top"),
            (" MIDDLE ", "middle"),
            ("absmiddle", "middle"),
            ("AbsBottom", "bottom"),
            ("baseline", "baseline"),
        ] {
            assert_eq!(vertical(raw), Some(want), "`{raw}`");
        }
        for raw in ["", "texttop", "centre", "middlest"] {
            assert_eq!(vertical(raw), None, "`{raw}` is not a side HTML maps");
        }
        for (raw, want) in [
            ("left", "left"),
            ("Right", "right"),
            ("center", "center"),
            ("MIDDLE", "center"),
            ("justify", "justify"),
        ] {
            assert_eq!(horizontal(raw), Some(want), "`{raw}`");
        }
        assert_eq!(
            horizontal("char"),
            None,
            "HTML's character alignment is not a `text-align`"
        );
    }

    /// The legacy colour syntax: CSS's, with one licence — the `#` may be left off, which is the
    /// one spelling CSS itself refuses. Anything else goes to the property's own parser.
    #[test]
    fn a_legacy_colour_may_leave_its_hash_behind() {
        let mut out = Vec::new();
        for (raw, want) in [
            ("f00", "#f00"),
            ("ff0000", "#ff0000"),
            ("#f00", "#f00"),
            ("f0f0", "#f0f0"),
            ("red", "red"),
            ("rgb(1 2 3)", "rgb(1 2 3)"),
        ] {
            out.clear();
            background(&mut out, Some(raw));
            assert_eq!(out.len(), 1, "`{raw}` is a colour HTML reads");
            assert_eq!(out[0].value, want, "`{raw}`");
            assert_eq!(out[0].name, "background-color");
        }
        for raw in ["", "   "] {
            out.clear();
            background(&mut out, Some(raw));
            assert!(out.is_empty(), "an empty `bgcolor` is no colour");
        }
        out.clear();
        background(&mut out, None);
        assert!(out.is_empty(), "and no `bgcolor` is no colour either");
    }
}
