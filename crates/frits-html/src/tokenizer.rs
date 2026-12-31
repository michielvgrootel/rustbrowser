//! The tokenizer: markup text in, tags and text out.
//!
//! A hand-rolled scanner rather than a table of the spec's 70-odd states, but
//! the states it does implement are the ones that change the DOM: raw-text
//! elements (a `<script>` body is code, not markup), `<!-- -->` versus
//! `<!DOCTYPE`, attribute values in three quoting styles, and character
//! references decoded with the forgiveness their position allows.
//!
//! Tag names come out lowercased and attributes deduplicated, which is the
//! shape the tree builder wants anyway.

use crate::entities::{self, Context};

/// One attribute of a start tag, name already lowercased.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    pub name: String,
    pub value: String,
}

impl Attribute {
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Attribute {
        Attribute {
            name: name.into(),
            value: value.into(),
        }
    }
}

/// The `<!DOCTYPE …>` declaration, split the way the quirks rules need it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doctype {
    /// `html` for every modern page.
    pub name: String,
    /// The public identifier, if the declaration carried one.
    pub(crate) public_id: String,
    /// The system identifier — `about:legacy-compat` is the one that matters.
    pub(crate) system_id: String,
    /// Set when the declaration itself asked for quirks (the old "here is a
    /// public identifier, you will like it" declarations).
    pub force_quirks: bool,
}

/// One tokenizer event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    StartTag {
        name: String,
        attrs: Vec<Attribute>,
        self_closing: bool,
    },
    EndTag {
        name: String,
    },
    Text(String),
    Comment(String),
    Doctype(Doctype),
    Eof,
}

/// The elements whose content is text rather than markup. A raw body is
/// verbatim; an RCDATA body still decodes character references.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawTag {
    Script,
    Style,
    Xmp,
    Iframe,
    Noembed,
    Noframes,
    Plaintext,
    Title,
    Textarea,
}

impl RawTag {
    fn name(self) -> &'static str {
        match self {
            RawTag::Script => "script",
            RawTag::Style => "style",
            RawTag::Xmp => "xmp",
            RawTag::Iframe => "iframe",
            RawTag::Noembed => "noembed",
            RawTag::Noframes => "noframes",
            RawTag::Plaintext => "plaintext",
            RawTag::Title => "title",
            RawTag::Textarea => "textarea",
        }
    }

    fn rcdata(self) -> bool {
        matches!(self, RawTag::Title | RawTag::Textarea)
    }

    pub fn of(name: &str) -> Option<RawTag> {
        match name {
            "script" => Some(RawTag::Script),
            "style" => Some(RawTag::Style),
            "xmp" => Some(RawTag::Xmp),
            "iframe" => Some(RawTag::Iframe),
            "noembed" => Some(RawTag::Noembed),
            "noframes" => Some(RawTag::Noframes),
            // `plaintext` really runs to the end of the document; treating it as
            // raw until its end tag keeps the rest of the parser honest about it.
            "plaintext" => Some(RawTag::Plaintext),
            "title" => Some(RawTag::Title),
            "textarea" => Some(RawTag::Textarea),
            _ => None,
        }
    }
}

/// A tokenizer over one decoded document.
pub struct Tokenizer<'a> {
    src: &'a str,
    /// Next byte to read.
    i: usize,
    /// Set while a raw-text body is being consumed.
    raw: Option<RawTag>,
    /// Malformed markup seen so far: byte offset plus a short code, capped so a
    /// pathological document cannot grow this without bound.
    errors: Vec<(usize, &'static str)>,
}

/// Keep at most this many complaints about one document.
const MAX_ERRORS: usize = 64;

#[inline]
fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() || from >= hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&p| &hay[p..p + needle.len()] == needle)
}

const REPLACEMENT: &[u8] = "\u{fffd}".as_bytes();

impl<'a> Tokenizer<'a> {
    /// Wrap a decoded document. A BOM that survived decoding is skipped; it is
    /// a marker, not a character.
    pub fn new(src: &'a str) -> Tokenizer<'a> {
        // A mark survived decoding only if the caller did not use `decode_html`.
        let i = usize::from(src.as_bytes().starts_with(&[0xef, 0xbb, 0xbf])) * 3;
        Tokenizer {
            src,
            i,
            raw: None,
            errors: Vec::new(),
        }
    }

    /// Byte offset the next token will start at — what parse errors report.
    #[inline]
    pub fn position(&self) -> usize {
        self.i
    }

    /// The markup complaints collected so far.
    pub fn errors(&self) -> &[(usize, &'static str)] {
        &self.errors
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.byte(self.i)
    }

    #[inline]
    fn byte(&self, at: usize) -> Option<u8> {
        self.src.as_bytes().get(at).copied()
    }

    fn error(&mut self, at: usize, msg: &'static str) {
        if self.errors.len() < MAX_ERRORS {
            self.errors.push((at, msg));
        }
    }

    /// Skip the single newline that follows `<pre>`, `<listing>` or
    /// `<textarea>`: HTML says it belongs to the tag, not to the content.
    pub fn eat_newline(&mut self) {
        if self.peek() == Some(b'\n') {
            self.i += 1;
        }
    }

    /// The next token. Tokens the spec says to drop are dropped here, so the
    /// tree builder never has to think about them.
    ///
    /// This is an event API rather than an `Iterator`: EOF is a token and callers
    /// may continue polling after it.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Token {
        loop {
            if let Some(raw) = self.raw {
                return self.rawtext(raw);
            }
            return match self.peek() {
                None => Token::Eof,
                Some(b'<') => match self.markup() {
                    Some(t) => t,
                    None => continue,
                },
                Some(_) => self.text(),
            };
        }
    }

    /// Text up to the next `<`, with character references decoded and newlines
    /// normalised.
    fn text(&mut self) -> Token {
        let start = self.i;
        let mut out = Vec::with_capacity(32);
        while let Some(b) = self.peek() {
            match b {
                b'<' if self.starts_markup(self.i) => break,
                b'&' => {
                    let n =
                        entities::consume(&self.src.as_bytes()[self.i..], Context::Text, &mut out);
                    match n {
                        Some(n) => self.i += n,
                        None => {
                            out.push(b'&');
                            self.i += 1;
                        }
                    }
                }
                b'\r' => {
                    out.push(b'\n');
                    self.i += 1;
                    if self.peek() == Some(b'\n') {
                        self.i += 1;
                    }
                }
                0 => {
                    self.error(start, "nul-character");
                    out.extend_from_slice(REPLACEMENT);
                    self.i += 1;
                }
                _ => {
                    out.push(b);
                    self.i += 1;
                }
            }
        }
        if self.i == start {
            // Progress guarantee: a '<' that turned out not to start a token.
            out.push(b'<');
            self.i += 1;
        }
        Token::Text(String::from_utf8_lossy(&out).into_owned())
    }

    /// `<!…>`: a comment, a doctype, or a comment we are inventing because the
    /// markup made no sense.
    fn bang(&mut self, at: usize) -> Token {
        let bytes = self.src.as_bytes();
        if bytes[at + 2..].starts_with(b"--") {
            self.i = at + 4;
            // `<!-->` is an empty comment, not a comment that never ends.
            if self.peek() == Some(b'>') {
                self.i += 1;
                return Token::Comment(String::new());
            }
            let body = self.i;
            let end = self.find_comment_end();
            let text = String::from_utf8_lossy(&bytes[body..end.0]).into_owned();
            self.i = end.1;
            return Token::Comment(text);
        }
        if bytes[at + 2..].len() >= 7 && bytes[at + 2..at + 9].eq_ignore_ascii_case(b"DOCTYPE") {
            self.i = at + 9;
            return Token::Doctype(self.doctype(at));
        }
        self.error(at, "invalid-first-character-of-tag-name");
        self.bogus_comment(at + 2)
    }

    /// Where a comment ends: `-->` or the newer `--!>`, else the EOF.
    fn find_comment_end(&mut self) -> (usize, usize) {
        let bytes = self.src.as_bytes();
        let mut p = self.i;
        while let Some(d) = find(bytes, b"--", p) {
            if bytes.get(d + 2) == Some(&b'>') {
                return (d, d + 3);
            }
            if bytes.get(d + 2) == Some(&b'!') && bytes.get(d + 3) == Some(&b'>') {
                return (d, d + 4);
            }
            p = d + 1;
        }
        self.error(self.i, "eof-before-end-of-comment");
        (bytes.len(), bytes.len())
    }

    /// Everything up to the next `>`, kept as a comment — the recovery for
    /// `<!foo>`, `<?php …>` and friends.
    fn bogus_comment(&mut self, from: usize) -> Token {
        let bytes = self.src.as_bytes();
        let gt = find(bytes, b">", self.i);
        let end = gt.unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[from.min(end)..end]).into_owned();
        self.i = gt.map(|e| e + 1).unwrap_or(bytes.len());
        Token::Comment(text)
    }

    /// The doctype fields, read from just past the `DOCTYPE` keyword.
    fn doctype(&mut self, at: usize) -> Doctype {
        let mut d = Doctype::default();
        self.skip_ws();
        d.name = self.read_name().to_ascii_lowercase();
        self.skip_ws();
        // An optional `PUBLIC`/`SYSTEM` keyword, then up to two quoted
        // identifiers: the public one first, then the system one.
        let keyword = self.read_name().to_ascii_lowercase();
        self.skip_ws();
        let first = self.quoted_if_quoted();
        self.skip_ws();
        let second = self.quoted_if_quoted();
        if keyword == "system" {
            d.system_id = first;
        } else {
            d.public_id = first;
            d.system_id = second;
        }
        if d.name != "html" {
            // Everything from `<!DOCTYPE html3>` to a bare `<!DOCTYPE>`.
            d.force_quirks = true;
            self.error(at, "non-conforming-doctype");
        }
        if !d.public_id.is_empty() && d.system_id.is_empty() {
            // A public identifier on its own is the classic legacy declaration.
            d.force_quirks = true;
            self.error(at, "non-conforming-doctype");
        }
        // An internal subset (`<!DOCTYPE html [ … ]>`) cannot change rendering.
        while self.peek().is_some() && self.peek() != Some(b'>') {
            self.i += 1;
        }
        self.i += usize::from(self.peek() == Some(b'>'));
        d
    }

    /// A quoted string if one starts here, else nothing.
    fn quoted_if_quoted(&mut self) -> String {
        match self.peek() {
            Some(b'"') | Some(b'\'') => self.quoted(),
            _ => String::new(),
        }
    }

    /// True when the `<` at `at` really begins a token. It does not in `a < b`,
    /// and treating it as text there keeps text runs in one piece.
    fn starts_markup(&self, at: usize) -> bool {
        match self.byte(at + 1) {
            Some(b'!') | Some(b'/') | Some(b'?') => true,
            Some(c) => c.is_ascii_alphabetic(),
            None => false,
        }
    }

    /// Dispatch on what follows the `<`. `None` means the markup was ignored.
    fn markup(&mut self) -> Option<Token> {
        let at = self.i;
        match self.byte(at + 1) {
            Some(b'!') => Some(self.bang(at)),
            Some(b'/') => self.end_tag(at),
            Some(b'?') => {
                self.error(at, "unexpected-question-mark");
                Some(self.bogus_comment(at + 1))
            }
            Some(c) if c.is_ascii_alphabetic() => Some(self.start_tag(at)),
            _ => {
                // Not a tag after all: the `<` of `a < b`.
                self.i += 1;
                Some(Token::Text("<".into()))
            }
        }
    }

    /// A start tag and its attributes.
    fn start_tag(&mut self, at: usize) -> Token {
        self.i = at + 1;
        let name = self.read_name().to_ascii_lowercase();
        let mut attrs: Vec<Attribute> = Vec::new();
        let mut self_closing = false;
        loop {
            self.skip_ws();
            match self.peek() {
                None => break,
                Some(b'>') => {
                    self.i += 1;
                    break;
                }
                Some(b'/') => {
                    if self.byte(self.i + 1) == Some(b'>') {
                        self_closing = true;
                        self.i += 2;
                        break;
                    }
                    // A stray slash: dropped, with a note for the inspector.
                    self.error(self.i, "unexpected-solidus-in-tag");
                    self.i += 1;
                }
                _ => {
                    let attr = self.attribute();
                    if attr.name.is_empty() {
                        // Nothing consumable here; skip a byte so we make progress.
                        self.i += 1;
                        continue;
                    }
                    if attrs.iter().any(|a| a.name == attr.name) {
                        self.error(self.i, "duplicate-attribute");
                        continue;
                    }
                    attrs.push(attr);
                }
            }
        }
        if let Some(raw) = RawTag::of(&name) {
            // The next token is the element's body, not markup.
            self.raw = Some(raw);
        }
        Token::StartTag {
            name,
            attrs,
            self_closing,
        }
    }

    /// One `name="value"` pair. Attribute names are not entity-decoded; values
    /// are, with the stricter attribute rules.
    fn attribute(&mut self) -> Attribute {
        let name = self.read_attr_name().to_ascii_lowercase();
        self.skip_ws();
        let mut value = String::new();
        if self.peek() == Some(b'=') {
            self.i += 1;
            self.skip_ws();
            value = self.attr_value();
        }
        Attribute { name, value }
    }

    fn read_attr_name(&mut self) -> String {
        let bytes = self.src.as_bytes();
        let start = self.i;
        while let Some(b) = self.peek() {
            if is_ws(b) || matches!(b, b'=' | b'>' | b'/') {
                break;
            }
            self.i += 1;
        }
        String::from_utf8_lossy(&bytes[start..self.i]).into_owned()
    }

    /// An end tag. Whatever follows the name is ignored up to the `>`, and an
    /// empty name (`</>`) yields nothing at all.
    fn end_tag(&mut self, at: usize) -> Option<Token> {
        self.i = at + 2;
        let name = self.read_name().to_ascii_lowercase();
        while let Some(b) = self.peek() {
            self.i += 1;
            if b == b'>' {
                break;
            }
        }
        if name.is_empty() {
            self.error(at, "missing-end-tag-name");
            return None;
        }
        Some(Token::EndTag { name })
    }

    /// The body of a raw-text element, up to (but not including) its end tag.
    fn rawtext(&mut self, tag: RawTag) -> Token {
        let end = if matches!(tag, RawTag::Plaintext) {
            self.src.len()
        } else {
            self.find_raw_end(tag).unwrap_or(self.src.len())
        };
        let text = self.scan_body(end, tag.rcdata());
        self.raw = None;
        Token::Text(text)
    }

    /// Copy the body out, normalising newlines and (for RCDATA) decoding
    /// character references. `<script>` and `<style>` bodies are code, so `&`
    /// in them stays an ampersand.
    fn scan_body(&mut self, end: usize, rcdata: bool) -> String {
        let bytes = self.src.as_bytes();
        let mut out = Vec::with_capacity(end - self.i);
        while self.i < end {
            let b = bytes[self.i];
            match b {
                b'&' if rcdata => {
                    match entities::consume(&bytes[self.i..], Context::Text, &mut out) {
                        Some(n) => self.i += n,
                        None => {
                            out.push(b'&');
                            self.i += 1;
                        }
                    }
                }
                b'\r' => {
                    out.push(b'\n');
                    self.i += 1;
                    if self.i < end && bytes[self.i] == b'\n' {
                        self.i += 1;
                    }
                }
                0 => {
                    out.extend_from_slice(REPLACEMENT);
                    self.i += 1;
                }
                _ => {
                    out.push(b);
                    self.i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Where `</tag>` starts, if one does. The name must be followed by
    /// whitespace, `/` or `>`, so `</scriptfoo>` is still script content.
    fn find_raw_end(&self, tag: RawTag) -> Option<usize> {
        let bytes = self.src.as_bytes();
        let name = tag.name().as_bytes();
        let mut p = self.i;
        while let Some(off) = find(bytes, b"</", p) {
            let at = off + 2;
            let hits = bytes.len() >= at + name.len()
                && bytes[at..at + name.len()].eq_ignore_ascii_case(name);
            if hits {
                match bytes.get(at + name.len()) {
                    None => return Some(off),
                    Some(&b) if is_ws(b) || b == b'>' || b == b'/' => return Some(off),
                    _ => {}
                }
            }
            p = off + 1;
        }
        None
    }

    /// A run of name bytes. HTML's tag-name state ends only at whitespace, `/`,
    /// `>` or EOF; malformed names such as `<div<div>` retain the `<` as a
    /// parse-error character rather than silently dropping it.
    fn read_name(&mut self) -> String {
        let bytes = self.src.as_bytes();
        let start = self.i;
        while let Some(b) = self.peek() {
            if is_ws(b) || matches!(b, b'/' | b'>') {
                break;
            }
            self.i += 1;
        }
        String::from_utf8_lossy(&bytes[start..self.i]).into_owned()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if !is_ws(b) {
                break;
            }
            self.i += 1;
        }
    }

    /// The value part of an attribute: double-quoted, single-quoted or bare.
    fn attr_value(&mut self) -> String {
        let quote = match self.peek() {
            Some(q @ (b'"' | b'\'')) => {
                self.i += 1;
                q
            }
            Some(b'>') => return String::new(),
            _ => 0,
        };
        let mut out = Vec::with_capacity(16);
        while let Some(b) = self.peek() {
            match b {
                b'&' => match entities::consume(
                    &self.src.as_bytes()[self.i..],
                    Context::Attribute,
                    &mut out,
                ) {
                    Some(n) => self.i += n,
                    None => {
                        out.push(b'&');
                        self.i += 1;
                    }
                },
                b'\r' => {
                    out.push(b'\n');
                    self.i += 1;
                    if self.peek() == Some(b'\n') {
                        self.i += 1;
                    }
                }
                0 => {
                    out.extend_from_slice(REPLACEMENT);
                    self.i += 1;
                }
                _ => {
                    if b == quote {
                        self.i += 1;
                        break;
                    }
                    if quote == 0 && (is_ws(b) || b == b'>') {
                        break;
                    }
                    out.push(b);
                    self.i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// A quoted identifier, as used by `<!DOCTYPE … PUBLIC "…" "…">`.
    fn quoted(&mut self) -> String {
        let quote = self.peek().unwrap_or(b'"');
        self.i += 1;
        let start = self.i;
        let bytes = self.src.as_bytes();
        let end = find(bytes, &[quote], start).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[start..end]).into_owned();
        self.i = (end + 1).min(bytes.len());
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tokenize everything, dropping the trailing `Eof`.
    fn toks(src: &str) -> Vec<Token> {
        let mut t = Tokenizer::new(src);
        let mut out = Vec::new();
        loop {
            let tok = t.next();
            if tok == Token::Eof {
                break;
            }
            out.push(tok);
        }
        out
    }

    fn start(name: &str, attrs: Vec<Attribute>) -> Token {
        Token::StartTag {
            name: name.into(),
            attrs,
            self_closing: false,
        }
    }

    fn end(name: &str) -> Token {
        Token::EndTag { name: name.into() }
    }

    #[test]
    fn simple_nesting() {
        assert_eq!(
            toks("<p>hi</p>"),
            vec![start("p", vec![]), Token::Text("hi".into()), end("p")]
        );
    }

    #[test]
    fn names_are_lowercased_and_attributes_parsed() {
        let got = toks("<DIV CLASS='a  B' data-x=7 hidden >");
        assert_eq!(
            got[0],
            start(
                "div",
                vec![
                    Attribute::new("class", "a  B"),
                    Attribute::new("data-x", "7"),
                    Attribute::new("hidden", ""),
                ]
            )
        );
    }

    #[test]
    fn malformed_html5_names_keep_their_characters() {
        assert_eq!(toks("<div<div>")[0], start("div<div", vec![]));
        assert_eq!(
            toks("<div foo<bar=''>")[0],
            start("div", vec![Attribute::new("foo<bar", "")])
        );
        assert_eq!(
            toks("<div foo=`bar`>")[0],
            start("div", vec![Attribute::new("foo", "`bar`")])
        );
        assert_eq!(
            toks("<div \"foo=''>")[0],
            start("div", vec![Attribute::new("\"foo", "")])
        );
    }

    #[test]
    fn duplicates_keep_the_first_value() {
        let got = toks(r#"<a href="one" HREF="two">x</a>"#);
        assert_eq!(got[0], start("a", vec![Attribute::new("href", "one")]));
    }

    #[test]
    fn self_closing_is_reported_not_applied() {
        // `<br/>` and `<div/>` tokenize the same way: the tree builder decides
        // what a foreign-style slash means for this element.
        assert_eq!(
            toks("<br/>"),
            vec![Token::StartTag {
                name: "br".into(),
                attrs: vec![],
                self_closing: true
            }]
        );
    }

    #[test]
    fn entities_in_text_and_attributes() {
        assert_eq!(toks("<p>a &amp; b</p>")[1], Token::Text("a & b".into()));
        let got = toks(r#"<a href="?a=1&copy=2&amp=3&trade=4">x</a>"#);
        let href = match &got[0] {
            Token::StartTag { attrs, .. } => attrs[0].value.clone(),
            t => panic!("{t:?}"),
        };
        assert_eq!(href, "?a=1\u{a9}=2&=3&trade=4");
    }

    #[test]
    fn a_lone_angle_is_text() {
        assert_eq!(toks("a < b"), vec![Token::Text("a < b".into())]);
        assert_eq!(
            toks("<3"),
            vec![Token::Text("<".into()), Token::Text("3".into())]
        );
    }

    #[test]
    fn comments_and_bogus_markup() {
        assert_eq!(
            toks("<!-- hi --><p>"),
            vec![Token::Comment(" hi ".into()), start("p", vec![])]
        );
        assert_eq!(
            toks("<!-->x"),
            vec![Token::Comment(String::new()), Token::Text("x".into())]
        );
        assert_eq!(toks("<p>a<!--b--!>c</p>")[2], Token::Comment("b".into()));
        // `<!foo>` and `<?xml …?>` become comments, exactly as browsers do.
        assert_eq!(toks("<!foo><p>")[0], Token::Comment("foo".into()));
    }

    #[test]
    fn doctype_fields() {
        let d = match &toks("<!DOCTYPE html>")[0] {
            Token::Doctype(d) => d.clone(),
            t => panic!("{t:?}"),
        };
        assert_eq!(d.name, "html");
        assert!(!d.force_quirks);

        let loose = toks(
            "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01 Transitional//EN\" \
             \"http://www.w3.org/TR/html4/loose.dtd\">",
        );
        match &loose[0] {
            Token::Doctype(d) => {
                assert_eq!(d.public_id, "-//W3C//DTD HTML 4.01 Transitional//EN");
                assert_eq!(d.system_id, "http://www.w3.org/TR/html4/loose.dtd");
                assert!(!d.force_quirks);
            }
            t => panic!("{t:?}"),
        }

        let legacy = toks("<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\">");
        match &legacy[0] {
            Token::Doctype(d) => assert!(d.force_quirks, "a public id alone means quirks"),
            t => panic!("{t:?}"),
        }
    }

    #[test]
    fn script_bodies_are_verbatim() {
        let got = toks("<script>if (a < b && c) { x('</p>'); }</script><p>");
        assert_eq!(got[0], start("script", vec![]));
        assert_eq!(got[1], Token::Text("if (a < b && c) { x('</p>'); }".into()));
        assert_eq!(got[2], end("script"));
        assert_eq!(got[3], start("p", vec![]));
    }

    #[test]
    fn script_body_stops_at_a_real_end_tag() {
        let got = toks("<script>var s = '</scriptx>';</script>");
        assert_eq!(got[1], Token::Text("var s = '</scriptx>';".into()));
        assert_eq!(got[2], end("script"));
    }

    #[test]
    fn title_decodes_entities_but_style_does_not() {
        assert_eq!(
            toks("<title>a &amp; b</title>")[1],
            Token::Text("a & b".into())
        );
        assert_eq!(
            toks("<style>a &amp; b{}</style>")[1],
            Token::Text("a &amp; b{}".into())
        );
    }

    #[test]
    fn empty_raw_body_closes_immediately() {
        assert_eq!(
            toks("<script></script>"),
            vec![
                start("script", vec![]),
                Token::Text(String::new()),
                end("script")
            ]
        );
    }

    #[test]
    fn newlines_are_normalised_and_nul_replaced() {
        assert_eq!(toks("<p>a\r\nb\rc</p>")[1], Token::Text("a\nb\nc".into()));
        assert_eq!(toks("<p>a\0b</p>")[1], Token::Text("a\u{fffd}b".into()));
    }

    #[test]
    fn eat_newline_skips_one_after_pre() {
        let mut t = Tokenizer::new("<pre>\nx\ny</pre>");
        assert_eq!(t.next(), start("pre", vec![]));
        t.eat_newline();
        assert_eq!(t.next(), Token::Text("x\ny".into()));
    }

    #[test]
    fn malformed_end_tags_are_dropped() {
        assert_eq!(
            toks("<p></>x</p>"),
            vec![start("p", vec![]), Token::Text("x".into()), end("p")]
        );
        assert_eq!(toks("<p></ p>x</p>")[1], Token::Text("x".into()));
    }

    #[test]
    fn unterminated_things_end_at_eof() {
        assert_eq!(toks("<p>x<!--open")[2], Token::Comment("open".into()));
        assert_eq!(
            toks("<div class=\"unclosed>x")[0],
            start("div", vec![Attribute::new("class", "unclosed>x")])
        );
        assert_eq!(toks("<p"), vec![start("p", vec![])]);
    }

    #[test]
    fn errors_are_recorded_with_offsets() {
        let mut t = Tokenizer::new("<p>a</>");
        while t.next() != Token::Eof {}
        assert!(t.errors().iter().any(|(_, m)| *m == "missing-end-tag-name"));
    }

    #[test]
    fn a_bom_is_not_content() {
        assert_eq!(toks("\u{feff}<p>x</p>")[0], start("p", vec![]));
    }
}
