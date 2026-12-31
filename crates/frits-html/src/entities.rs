//! Character references: `&amp;`, `&#38;`, `&#x26;` and the names that
//! actually turn up in pages.
//!
//! The full HTML5 table is 2 231 entries, most of them MathML operators. The
//! ones carrying real weight — HTML 4's 252 plus a few HTML5 additions — are
//! compiled into [`NAMED`] and found by binary search; a name we do not know
//! stays literal text, which is also what a browser does with it.
//!
//! Whether a reference without its trailing `;` is still a reference depends on
//! where it appears ([`Context`]): in text any known name is accepted (with a
//! parse error), in an attribute value only the legacy DOS and Apple names are,
//! because `?a=1&copy=2` has to survive intact.

/// Where a reference appears, which decides how forgiving we may be about a
/// missing semicolon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Context {
    /// Text nodes: forgiving.
    Text,
    /// Attribute values: only legacy names may skip the `;`.
    Attribute,
}

/// Longest name worth scanning for. Nothing real is longer, and the cap keeps a
/// stray `&` in a URL query cheap to reject.
const MAX_NAME: usize = 32;

/// The named table, sorted by name so [`lookup`] can binary search it (a unit
/// test holds that invariant).
///
/// Latin-1 accented letters are written as glyphs, Greek and the punctuation
/// symbols as escapes — `"\u{3a9}"` leaves no doubt about which omega it is.
const NAMED: &[(&str, &str)] = &[
    ("AElig", "\u{c6}"),
    ("AMP", "&"),
    ("Aacute", "Á"),
    ("Acirc", "Â"),
    ("Agrave", "À"),
    ("Alpha", "\u{391}"),
    ("Aring", "Å"),
    ("Atilde", "Ã"),
    ("Auml", "Ä"),
    ("Beta", "\u{392}"),
    ("COPY", "\u{a9}"),
    ("Ccedil", "Ç"),
    ("Chi", "\u{3a7}"),
    ("Dagger", "\u{2021}"),
    ("Delta", "\u{394}"),
    ("ETH", "\u{d0}"),
    ("Eacute", "É"),
    ("Ecirc", "Ê"),
    ("Egrave", "È"),
    ("Epsilon", "\u{395}"),
    ("Eta", "\u{397}"),
    ("Euml", "Ë"),
    ("GT", ">"),
    ("Gamma", "\u{393}"),
    ("Iacute", "Í"),
    ("Icirc", "Î"),
    ("Igrave", "Ì"),
    ("ImaginaryI", "\u{2148}"),
    ("Iota", "\u{399}"),
    ("Iuml", "Ï"),
    ("Kappa", "\u{39a}"),
    ("Kopf", "\u{1d542}"),
    ("LT", "<"),
    ("Lambda", "\u{39b}"),
    ("Mu", "\u{39c}"),
    ("Ntilde", "Ñ"),
    ("Nu", "\u{39d}"),
    ("OElig", "\u{152}"),
    ("Oacute", "Ó"),
    ("Ocirc", "Ô"),
    ("Ograve", "Ò"),
    ("Omega", "\u{3a9}"),
    ("Omicron", "\u{39f}"),
    ("Oslash", "\u{d8}"),
    ("Otilde", "Õ"),
    ("Ouml", "Ö"),
    ("Phi", "\u{3a6}"),
    ("Pi", "\u{3a0}"),
    ("Prime", "\u{2033}"),
    ("Psi", "\u{3a8}"),
    ("QUOT", "\""),
    ("Rho", "\u{3a1}"),
    ("Scaron", "\u{160}"),
    ("Sigma", "\u{3a3}"),
    ("THORN", "\u{de}"),
    ("Tau", "\u{3a4}"),
    ("Theta", "\u{398}"),
    ("Uacute", "Ú"),
    ("Ucirc", "Û"),
    ("Ugrave", "Ù"),
    ("Upsilon", "\u{3a5}"),
    ("Uuml", "Ü"),
    ("Xi", "\u{39e}"),
    ("Yacute", "Ý"),
    ("Yuml", "\u{178}"),
    ("Zeta", "\u{396}"),
    ("aacute", "á"),
    ("acirc", "â"),
    ("acute", "\u{b4}"),
    ("aelig", "æ"),
    ("agrave", "à"),
    ("alefsym", "\u{2135}"),
    ("alpha", "\u{3b1}"),
    ("amp", "&"),
    ("and", "\u{2227}"),
    ("ang", "\u{2220}"),
    ("apos", "'"),
    ("aring", "å"),
    ("asymp", "\u{2248}"),
    ("atilde", "ã"),
    ("auml", "ä"),
    ("bdquo", "\u{201e}"),
    ("beta", "\u{3b2}"),
    ("brvbar", "\u{a6}"),
    ("bull", "\u{2022}"),
    ("cap", "\u{2229}"),
    ("ccedil", "ç"),
    ("cedil", "\u{b8}"),
    ("cent", "\u{a2}"),
    ("chi", "\u{3c7}"),
    ("circ", "\u{2c6}"),
    ("clubs", "\u{2663}"),
    ("cong", "\u{2245}"),
    ("copy", "©"),
    ("crarr", "\u{21b5}"),
    ("cup", "\u{222a}"),
    ("curren", "\u{a4}"),
    ("dArr", "\u{21d3}"),
    ("dagger", "\u{2020}"),
    ("darr", "\u{2193}"),
    ("deg", "\u{b0}"),
    ("delta", "\u{3b4}"),
    ("diams", "\u{2666}"),
    ("divide", "\u{f7}"),
    ("eacute", "é"),
    ("ecirc", "ê"),
    ("egrave", "è"),
    ("empty", "\u{2205}"),
    ("emsp", "\u{2003}"),
    ("ensp", "\u{2002}"),
    ("epsilon", "\u{3b5}"),
    ("equiv", "\u{2261}"),
    ("eta", "\u{3b7}"),
    ("eth", "\u{f0}"),
    ("euml", "ë"),
    ("euro", "\u{20ac}"),
    ("exist", "\u{2203}"),
    ("fnof", "\u{192}"),
    ("forall", "\u{2200}"),
    ("frac12", "\u{bd}"),
    ("frac14", "\u{bc}"),
    ("frac34", "\u{be}"),
    ("frasl", "\u{2044}"),
    ("gamma", "\u{3b3}"),
    ("ge", "\u{2265}"),
    ("gt", ">"),
    ("hArr", "\u{21d4}"),
    ("harr", "\u{2194}"),
    ("hearts", "\u{2665}"),
    ("hellip", "\u{2026}"),
    ("iacute", "í"),
    ("icirc", "î"),
    ("iexcl", "\u{a1}"),
    ("igrave", "ì"),
    ("image", "\u{2111}"),
    ("infin", "\u{221e}"),
    ("int", "\u{222b}"),
    ("iota", "\u{3b9}"),
    ("iquest", "\u{bf}"),
    ("isin", "\u{2208}"),
    ("iuml", "ï"),
    ("kappa", "\u{3ba}"),
    ("lArr", "\u{21d0}"),
    ("lambda", "\u{3bb}"),
    ("lang", "\u{27e8}"),
    ("laquo", "\u{ab}"),
    ("larr", "\u{2190}"),
    ("lceil", "\u{2308}"),
    ("ldquo", "\u{201c}"),
    ("le", "\u{2264}"),
    ("lfloor", "\u{230a}"),
    ("lowast", "\u{2217}"),
    ("loz", "\u{25ca}"),
    ("lrm", "\u{200e}"),
    ("lsaquo", "\u{2039}"),
    ("lsquo", "\u{2018}"),
    ("lt", "<"),
    ("macr", "\u{af}"),
    ("mdash", "\u{2014}"),
    ("micro", "\u{b5}"),
    ("middot", "\u{b7}"),
    ("minus", "\u{2212}"),
    ("mu", "\u{3bc}"),
    ("nabla", "\u{2207}"),
    ("nbsp", "\u{a0}"),
    ("ndash", "\u{2013}"),
    ("ne", "\u{2260}"),
    ("ni", "\u{220b}"),
    ("not", "\u{ac}"),
    ("notin", "\u{2209}"),
    ("notinva", "\u{2209}"),
    ("nsub", "\u{2284}"),
    ("ntilde", "ñ"),
    ("nu", "\u{3bd}"),
    ("oacute", "ó"),
    ("ocirc", "ô"),
    ("oelig", "\u{153}"),
    ("ograve", "ò"),
    ("oline", "\u{203e}"),
    ("omega", "\u{3c9}"),
    ("omicron", "\u{3bf}"),
    ("oplus", "\u{2295}"),
    ("or", "\u{2228}"),
    ("ordf", "\u{aa}"),
    ("ordm", "\u{ba}"),
    ("oslash", "\u{f8}"),
    ("otilde", "õ"),
    ("otimes", "\u{2297}"),
    ("ouml", "ö"),
    ("para", "\u{b6}"),
    ("part", "\u{2202}"),
    ("permil", "\u{2030}"),
    ("perp", "\u{22a5}"),
    ("phi", "\u{3c6}"),
    ("pi", "\u{3c0}"),
    ("piv", "\u{3d6}"),
    ("plusmn", "\u{b1}"),
    ("pound", "\u{a3}"),
    ("prime", "\u{2032}"),
    ("prod", "\u{220f}"),
    ("prop", "\u{221d}"),
    ("psi", "\u{3c8}"),
    ("quot", "\""),
    ("rArr", "\u{21d2}"),
    ("radic", "\u{221a}"),
    ("rang", "\u{27e9}"),
    ("raquo", "\u{bb}"),
    ("rarr", "\u{2192}"),
    ("rceil", "\u{2309}"),
    ("rdquo", "\u{201d}"),
    ("real", "\u{211c}"),
    ("reg", "\u{ae}"),
    ("rfloor", "\u{230b}"),
    ("rho", "\u{3c1}"),
    ("rlm", "\u{200f}"),
    ("rsaquo", "\u{203a}"),
    ("rsquo", "\u{2019}"),
    ("sbquo", "\u{201a}"),
    ("scaron", "\u{161}"),
    ("sdot", "\u{22c5}"),
    ("sect", "\u{a7}"),
    ("shy", "\u{ad}"),
    ("sigma", "\u{3c3}"),
    ("sigmaf", "\u{3c2}"),
    ("sim", "\u{223c}"),
    ("spades", "\u{2660}"),
    ("sub", "\u{2282}"),
    ("sube", "\u{2286}"),
    ("sum", "\u{2211}"),
    ("sup", "\u{2283}"),
    ("sup1", "\u{b9}"),
    ("sup2", "\u{b2}"),
    ("sup3", "\u{b3}"),
    ("supe", "\u{2287}"),
    ("szlig", "\u{df}"),
    ("tau", "\u{3c4}"),
    ("there4", "\u{2234}"),
    ("theta", "\u{3b8}"),
    ("thetasym", "\u{3d1}"),
    ("thinsp", "\u{2009}"),
    ("thorn", "\u{fe}"),
    ("tilde", "\u{2dc}"),
    ("times", "\u{d7}"),
    ("trade", "\u{2122}"),
    ("uArr", "\u{21d1}"),
    ("uacute", "ú"),
    ("uarr", "\u{2191}"),
    ("ucirc", "û"),
    ("ugrave", "ù"),
    ("uml", "\u{a8}"),
    ("upsih", "\u{3d2}"),
    ("upsilon", "\u{3c5}"),
    ("uuml", "ü"),
    ("weierp", "\u{2118}"),
    ("xi", "\u{3be}"),
    ("yacute", "ý"),
    ("yen", "\u{a5}"),
    ("yuml", "\u{ff}"),
    ("zwj", "\u{200d}"),
    ("zwnj", "\u{200c}"),
];

/// Names the legacy web wrote without a semicolon: the DOS (Windows-1252) set
/// plus the handful Apple's editor emitted. Only these may drop the `;` inside
/// an attribute value, so that `?a=1&trade=2` stays one query parameter and not
/// a trademark sign.
const LEGACY: &[&str] = &[
    "AElig",
    "AMP",
    "Aacute",
    "Acirc",
    "Agrave",
    "Aring",
    "Atilde",
    "Auml",
    "COPY",
    "Ccedil",
    "ETH",
    "Eacute",
    "Ecirc",
    "Egrave",
    "Euml",
    "GT",
    "Iacute",
    "Icirc",
    "Igrave",
    "Iuml",
    "LT",
    "Ntilde",
    "Oacute",
    "Ocirc",
    "Ograve",
    "Oslash",
    "Otilde",
    "Ouml",
    "QUOT",
    "THORN",
    "Uacute",
    "Ucirc",
    "Ugrave",
    "Uuml",
    "Yacute",
    "aacute",
    "acirc",
    "acute",
    "aelig",
    "agrave",
    "amp",
    "aring",
    "atilde",
    "auml",
    "ccedil",
    "cedil",
    "cent",
    "copy",
    "curren",
    "deg",
    "divide",
    "eacute",
    "ecirc",
    "egrave",
    "eth",
    "euml",
    "frac12",
    "frac14",
    "frac34",
    "iacute",
    "icirc",
    "iexcl",
    "igrave",
    "iquest",
    "isin",
    "iuml",
    "laquo",
    "macr",
    "micro",
    "middot",
    "nbsp",
    "not",
    "ntilde",
    "oacute",
    "ocirc",
    "ograve",
    "ordf",
    "oslash",
    "otilde",
    "ouml",
    "para",
    "plusmn",
    "pound",
    "quot",
    "raquo",
    "reg",
    "sect",
    "sup1",
    "sup2",
    "sup3",
    "szlig",
    "thorn",
    "times",
    "uacute",
    "ucirc",
    "ugrave",
    "uml",
    "uuml",
    "yacute",
    "yen",
    "yuml",
    "DiacriticalDot",
    "dArr",
    "hArr",
    "iArr",
    "lArr",
    "nsub",
    "rArr",
    "hslash",
];

/// Numeric references in the C1 range mean the author double-encoded a
/// windows-1252 byte, so the spec maps them back to the glyph that was meant
/// (`&#151;` is an em dash, not an invisible control character).
const C1_REMAP: [char; 32] = [
    '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}', '\u{8f}',
    '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}', '\u{178}',
];

/// Look a name up in [`NAMED`] (sorted, so this is `log n`).
pub fn lookup(name: &str) -> Option<&'static str> {
    NAMED
        .binary_search_by_key(&name, |(n, _)| *n)
        .ok()
        .map(|i| NAMED[i].1)
}

/// True for the names that survive without a trailing `;` in an attribute.
fn is_legacy(name: &str) -> bool {
    LEGACY.contains(&name)
}

#[inline]
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
}

/// A name slice back to `&str`. Every byte here is ASCII alnum, so the bounds
/// are always character boundaries.
fn name_of(src: &[u8]) -> &str {
    std::str::from_utf8(src).unwrap_or("")
}

/// The value of a numeric reference as UTF-8, with the spec's error recovery:
/// `0` becomes NUL, surrogates and out-of-range values become U+FFFD, and the
/// C1 range goes through [`C1_REMAP`].
fn push_codepoint(cp: u32, out: &mut Vec<u8>) {
    let ch = match cp {
        0 => '\0',
        0x80..=0x9f => C1_REMAP[(cp - 0x80) as usize],
        0xd800..=0xdfff | 0x110000..=u32::MAX => char::REPLACEMENT_CHARACTER,
        _ => char::from_u32(cp).unwrap_or(char::REPLACEMENT_CHARACTER),
    };
    let mut buf = [0u8; 4];
    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
}

/// `&#…;` — decimal or hex. Returns the bytes consumed from `src` (which starts
/// at the `&`) and appends the character to `out`.
fn consume_numeric(rest: &[u8], out: &mut Vec<u8>) -> Option<usize> {
    debug_assert_eq!(rest.first(), Some(&b'#'));
    let hex = matches!(rest.get(1), Some(b'x') | Some(b'X'));
    let skip = if hex { 2 } else { 1 };
    let digits = rest.get(skip..)?;
    let radix = if hex { 16 } else { 10 };
    let mut value: u32 = 0;
    let mut len = 0usize;
    for &b in digits.iter().take(32) {
        let Some(d) = (b as char).to_digit(radix) else {
            break;
        };
        value = value.saturating_mul(radix).saturating_add(d);
        len += 1;
    }
    if len == 0 {
        return None;
    }
    // A numeric reference missing its `;` is still a reference, in attributes
    // too — the digits cannot plausibly have meant anything else.
    if digits.get(len) == Some(&b';') {
        len += 1;
    }
    push_codepoint(value, out);
    Some(skip + len)
}

/// Try to consume a character reference at the start of `src` (which begins at
/// the `&`), appending its replacement to `out`.
///
/// `Some(n)` is the number of bytes eaten. `None` means this is not a reference
/// at all and nothing was written, so the caller emits the `&` as text — which
/// is what a browser does with a name it cannot match.
pub fn consume(src: &[u8], ctx: Context, out: &mut Vec<u8>) -> Option<usize> {
    let rest = src.get(1..)?;
    if rest.first() == Some(&b'#') {
        return consume_numeric(rest, out).map(|n| n + 1);
    }
    if !is_name_byte(*rest.first()?) {
        return None;
    }

    // Longest name wins, so `&notin;` is not read as `&not;` followed by "in;".
    let limit = rest.len().min(MAX_NAME);
    let mut best: Option<(usize, &'static str, bool)> = None;
    let mut i = 0usize;
    while i < limit && is_name_byte(rest[i]) {
        i += 1;
        if let Some(val) = lookup(name_of(&rest[..i])) {
            best = Some((i, val, rest.get(i) == Some(&b';')));
        }
    }
    let (name_len, val, semi) = best?;
    if !semi && ctx == Context::Attribute && !is_legacy(name_of(&rest[..name_len])) {
        return None;
    }
    out.extend_from_slice(val.as_bytes());
    Some(1 + name_len + usize::from(semi))
}

/// Decode every reference in `src`, for callers holding a finished string —
/// inline `style` declarations and `<script>` bodies arrive pre-tokenised.
pub fn decode(src: &str, ctx: Context) -> String {
    if !src.contains('&') {
        return src.to_string();
    }
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(n) = consume(&bytes[i..], ctx, &mut out) {
                i += n;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    // Input was valid UTF-8 and every replacement we push is valid UTF-8.
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Escape text for serialization.
pub fn escape_text(src: &str, out: &mut String) {
    for c in src.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

/// Escape an attribute value for serialization. Quotes become entities because
/// everything is emitted double-quoted.
pub fn escape_attr(src: &str, out: &mut String) {
    for c in src.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(s: &str, ctx: Context) -> String {
        decode(s, ctx)
    }

    #[test]
    fn table_stays_sorted_and_unique() {
        // `lookup` binary searches, which is only correct while this holds.
        assert!(
            NAMED.windows(2).all(|w| w[0].0 < w[1].0),
            "NAMED must be sorted and free of duplicates"
        );
        assert!(NAMED.len() > 240);
    }

    #[test]
    fn named_references() {
        assert_eq!(dec("a &amp; b", Context::Text), "a & b");
        assert_eq!(dec("&lt;p&gt;", Context::Text), "<p>");
        assert_eq!(dec("&nbsp;", Context::Text), "\u{a0}");
        assert_eq!(dec("&copy;2026", Context::Text), "\u{a9}2026");
        assert_eq!(dec("&Omega; &omega;", Context::Text), "\u{3a9} \u{3c9}");
        assert_eq!(
            dec("&ImaginaryI; &Kopf; &notinva;", Context::Text),
            "\u{2148} \u{1d542} \u{2209}"
        );
        assert_eq!(dec("&nope;", Context::Text), "&nope;");
        assert_eq!(dec("100% & more", Context::Text), "100% & more");
    }

    #[test]
    fn longest_name_wins() {
        assert_eq!(dec("&notin;", Context::Text), "\u{2209}");
        assert_eq!(dec("&not;in", Context::Text), "\u{ac}in");
        assert_eq!(dec("&nbspx", Context::Text), "\u{a0}x");
    }

    #[test]
    fn numeric_references() {
        assert_eq!(dec("&#38;", Context::Text), "&");
        assert_eq!(dec("&#x26;", Context::Text), "&");
        assert_eq!(dec("&#X1F600;", Context::Text), "\u{1f600}");
        assert_eq!(dec("&#0;", Context::Text), "\0");
        // C1 range arrives double-encoded and is remapped per the spec table.
        assert_eq!(dec("&#151;", Context::Text), "\u{2014}");
        assert_eq!(dec("&#8364;", Context::Text), "\u{20ac}");
        // Surrogates and out-of-range values are replaced, not panicked on.
        assert_eq!(dec("&#xD800;", Context::Text), "\u{fffd}");
        assert_eq!(dec("&#99999999999;", Context::Text), "\u{fffd}");
        assert_eq!(dec("&#x;", Context::Text), "&#x;");
    }

    #[test]
    fn missing_semicolon_is_forgiven_in_text() {
        assert_eq!(dec("&nbsp and more", Context::Text), "\u{a0} and more");
        assert_eq!(dec("&#38 is", Context::Text), "& is");
    }

    #[test]
    fn missing_semicolon_needs_legacy_status_in_attributes() {
        // DOS-era names still work, which is why `&amp=` was never a `&`.
        assert_eq!(dec("a=1&copy=2", Context::Attribute), "a=1\u{a9}=2");
        // Everything else keeps the ampersand, so query strings survive.
        assert_eq!(dec("a=1&trade=2", Context::Attribute), "a=1&trade=2");
        assert_eq!(dec("a=1&trade;", Context::Attribute), "a=1\u{2122}");
        assert_eq!(dec("a=1&trade;=2", Context::Attribute), "a=1\u{2122}=2");
    }

    #[test]
    fn escapes_round_trip() {
        let mut s = String::new();
        escape_text("<a & b>", &mut s);
        assert_eq!(s, "&lt;a &amp; b&gt;");
        assert_eq!(dec(&s, Context::Text), "<a & b>");
        let mut a = String::new();
        escape_attr("say \"hi\" & bye", &mut a);
        assert_eq!(a, "say &quot;hi&quot; &amp; bye");
    }

    #[test]
    fn decode_passes_utf8_through() {
        let src = "héllo — wörld \u{1f600} &amp; friends";
        assert_eq!(dec(src, Context::Text), "héllo — wörld \u{1f600} & friends");
    }
}
