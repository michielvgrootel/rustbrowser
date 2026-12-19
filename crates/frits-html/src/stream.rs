//! Bytes to text: deciding which encoding a document is in.
//!
//! The order is the one HTML prescribes, because it is the order that keeps a
//! page readable when its layers disagree: a byte-order mark wins over
//! everything, then the HTTP `Content-Type`, then a `<meta charset>` in the
//! first kilobyte, and finally windows-1252 — the encoding the legacy web
//! actually served when it said nothing.
//!
//! This is deliberately *not* the same as [`frits_net::http::decode_body`], which
//! only knows the HTTP layer. A document's own declaration can override a server
//! that got it wrong, and only the parser is in a position to notice.

use encoding_rs::Encoding;

/// Where the encoding decision came from, for the devtools panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Charset {
    /// A byte-order mark: always wins.
    Bom,
    /// The `charset` parameter of `Content-Type`.
    Http,
    /// A `<meta charset>` or `<meta http-equiv=content-type>` in the head.
    Meta,
    /// Nothing claimed anything; the legacy default.
    Fallback,
}

/// A decoded document: the text plus how we got it.
#[derive(Clone, Debug)]
pub struct HtmlStream {
    pub text: String,
    /// Name of the encoding used, e.g. `"UTF-8"` or `"windows-1252"`.
    pub encoding: &'static str,
    pub charset: Charset,
    /// Set when the document opened with a BOM, whose bytes must not reach the
    /// tokenizer as a zero-width character.
    pub bom: bool,
}

/// The window within which HTML honours a `<meta charset>`.
const SNIFF_WINDOW: usize = 1024;

/// The encoding a BOM announces, if any.
fn bom_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    if bytes.starts_with(&[0xef, 0xbb, 0xbf]) {
        Some(encoding_rs::UTF_8)
    } else if bytes.starts_with(&[0xff, 0xfe]) {
        Some(encoding_rs::UTF_16LE)
    } else if bytes.starts_with(&[0xfe, 0xff]) {
        Some(encoding_rs::UTF_16BE)
    } else {
        None
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > hay.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `charset=` inside one tag, quotes and whitespace tolerated.
fn charset_in_tag(tag: &[u8]) -> Option<String> {
    let upper = tag
        .iter()
        .map(|b| b.to_ascii_uppercase())
        .collect::<Vec<u8>>();
    let at = find(&upper, b"CHARSET=")?;
    let mut rest = &tag[at + "CHARSET=".len()..];
    if let Some(r) = rest.strip_prefix(b"\"").or_else(|| rest.strip_prefix(b"'")) {
        rest = r;
    }
    let end = rest
        .iter()
        .position(|b| {
            matches!(
                b,
                b'"' | b'\'' | b';' | b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/'
            )
        })
        .unwrap_or(rest.len());
    let label = String::from_utf8_lossy(&rest[..end]).into_owned();
    if label.is_empty() || label.len() >= 40 {
        return None;
    }
    Some(label)
}

/// The encoding a `<meta>` tag announces inside the first kilobyte.
///
/// Both spellings are accepted: `<meta charset=x>` and the legacy
/// `<meta http-equiv=content-type content="text/html;charset=x">`. A tag
/// claiming UTF-16 is ignored — by definition it could not have been read as
/// ASCII had the document really been UTF-16 without a BOM.
fn sniff_meta(bytes: &[u8]) -> Option<&'static Encoding> {
    let window = &bytes[..bytes.len().min(SNIFF_WINDOW)];
    let upper = window
        .iter()
        .map(|b| b.to_ascii_uppercase())
        .collect::<Vec<u8>>();
    let mut from = 0usize;
    while let Some(off) = find(&upper[from..], b"<META") {
        let tag_start = from + off;
        let tag_end = find(&upper[tag_start..], b">")
            .map(|e| tag_start + e)
            .unwrap_or(window.len());
        if let Some(label) = charset_in_tag(&window[tag_start..tag_end]) {
            if let Some(enc) = Encoding::for_label(label.as_bytes()) {
                if enc != encoding_rs::UTF_16LE && enc != encoding_rs::UTF_16BE {
                    return Some(enc);
                }
            }
        }
        from = tag_end;
    }
    None
}

/// Decode a response body into text, honouring the declared charset.
///
/// `http_charset` is the `charset` parameter of the response's `Content-Type`,
/// if it had one.
pub fn decode_html(bytes: &[u8], http_charset: Option<&str>) -> HtmlStream {
    let mut body = bytes;
    let (enc, charset, bom) = match bom_encoding(bytes) {
        Some(e) => {
            // The mark itself is a byte-order signal, not a zero-width space.
            body = &bytes[if e == encoding_rs::UTF_8 { 3 } else { 2 }..];
            (e, Charset::Bom, true)
        }
        None => match http_charset.and_then(|l| Encoding::for_label(l.as_bytes())) {
            Some(e) => (e, Charset::Http, false),
            None => match sniff_meta(bytes) {
                Some(e) => (e, Charset::Meta, false),
                None => (encoding_rs::WINDOWS_1252, Charset::Fallback, false),
            },
        },
    };
    let (text, _) = enc.decode_without_bom_handling(body);
    HtmlStream {
        text: text.into_owned(),
        encoding: enc.name(),
        charset,
        bom,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bom_beats_every_claim() {
        let s = decode_html(b"\xef\xbb\xbf<p>hi</p>", Some("windows-1252"));
        assert_eq!(s.charset, Charset::Bom);
        assert_eq!(s.encoding, "UTF-8");
        assert!(
            s.text.starts_with("<p>"),
            "the mark itself must not survive"
        );
        assert!(s.bom);

        let s = decode_html(&[0xff, 0xfe, b'p', 0, 0x00, 0], None);
        assert_eq!(s.encoding, "UTF-16LE");
        assert!(s.text.starts_with('p'));
    }

    #[test]
    fn http_header_beats_meta() {
        let src = b"<meta charset=utf-8><p>\xe9</p>";
        let s = decode_html(src, Some("windows-1252"));
        assert_eq!(s.charset, Charset::Http);
        assert!(s.text.contains("\u{e9}"), "windows-1252 E9 is e-acute");
    }

    #[test]
    fn meta_declares_the_encoding() {
        let src = b"<html><head><meta charset=\"iso-8859-1\"></head><p>\xe9</p>";
        let s = decode_html(src, None);
        assert_eq!(s.charset, Charset::Meta);
        assert_eq!(
            s.encoding, "windows-1252",
            "iso-8859-1 is one of its labels"
        );
        assert!(s.text.contains("\u{e9}"));

        let legacy =
            b"<meta http-equiv=Content-Type content=\"text/html; charset=KOI8-R\">".to_vec();
        let s = decode_html(&legacy, None);
        assert_eq!(s.encoding, "KOI8-R");
    }

    #[test]
    fn a_claimed_utf16_in_meta_is_ignored() {
        // A real UTF-16 document cannot announce itself in ASCII without a BOM.
        let s = decode_html(b"<meta charset=utf-16le><p>plain</p>", None);
        assert_eq!(s.charset, Charset::Fallback);
        assert_eq!(s.encoding, "windows-1252");
    }

    #[test]
    fn a_charset_outside_the_window_is_too_late() {
        let mut src = b"<p>".to_vec();
        src.extend(std::iter::repeat_n(b' ', SNIFF_WINDOW));
        src.extend_from_slice(b"<meta charset=koi8-r>\xe9");
        let s = decode_html(&src, None);
        assert_eq!(s.charset, Charset::Fallback);
    }

    #[test]
    fn silence_falls_back_to_windows_1252() {
        let s = decode_html(b"caf\xe9", None);
        assert_eq!(s.charset, Charset::Fallback);
        assert_eq!(s.text, "caf\u{e9}");
    }

    #[test]
    fn a_label_nothing_decodes_anymore_falls_back() {
        // `encoding_rs` follows the current spec, which refuses to decode
        // UTF-7 at all; an unknown label therefore lands on the legacy default.
        let s = decode_html(b"<meta charset=utf-7>", None);
        assert_eq!(s.encoding, "windows-1252");
        let s = decode_html(b"<meta charset=ibm866>", None);
        assert_eq!(s.encoding, "IBM866");
    }
}
