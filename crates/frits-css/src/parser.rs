//! Stylesheet parsing: rules, declarations and at-rules.
//!
//! The parser is deliberately forgiving, because that is what CSS on the real
//! web requires: a malformed *declaration* is dropped and its neighbours survive,
//! a malformed *selector* drops that one entry of the list, and only a malformed
//! *block* costs a rule. Nothing here panics or bails out of a sheet — a page
//! with one typo must still render.
//!
//! Values are kept as raw trimmed text ([`Declaration`]). Two things decide a
//! value that this layer cannot know: `var()` substitution is element-scoped, so
//! substituting at parse time would break inheritance; and `em`/`%` need the
//! element's own font size and containing block. See [`crate::properties`] for
//! where raw text becomes typed.

use crate::selector::Selector;
use crate::values;

/// Where a sheet came from, which is the first tie-breaker of the cascade.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Origin {
    /// The engine's built-in defaults.
    #[default]
    UserAgent = 0,
    /// User stylesheets — the level exists so author sheets can be sandwiched.
    User = 1,
    /// The page's `<style>`, `<link rel=stylesheet>` and `style=""`.
    Author = 2,
}

/// One `name: value[ !important]` pair.
///
/// `name` is lowercased except for custom properties, whose names are
/// case-sensitive. `value` keeps its original spelling (`var(…)`, `1.5em`,
/// `#FFF`) and has `!important` peeled off into [`Declaration::important`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub value: String,
    pub important: bool,
}

impl Declaration {
    /// A custom property (`--main-color`).
    pub fn is_custom(&self) -> bool {
        self.name.starts_with("--")
    }
}

/// A style rule: its selector list and its declarations in source order.
#[derive(Clone, Debug, Default)]
pub struct StyleRule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

/// One keyframe of `@keyframes`; `offset` is 0..1 (`from` = 0, `to` = 1).
#[derive(Clone, Debug)]
pub struct Keyframe {
    pub offsets: Vec<f32>,
    pub declarations: Vec<Declaration>,
}

/// An at-rule, parsed to the depth the pipeline needs.
#[derive(Clone, Debug)]
pub enum AtRule {
    /// `@media (min-width: 600px) { … }` — the query stays text and is
    /// evaluated per restyle by [`crate::cascade`].
    Media {
        query: String,
        rules: Vec<CssRule>,
    },
    /// `@supports (display: grid) { … }` — evaluated by `features::supported`.
    Supports {
        condition: String,
        rules: Vec<CssRule>,
    },
    FontFace(Vec<Declaration>),
    Keyframes {
        name: String,
        frames: Vec<Keyframe>,
    },
    /// `@import url("x.css") print;` — the engine fetches and re-parses.
    Import {
        url: String,
        query: String,
    },
    /// Anything else (`@page`, `@container`, `@layer`, `@font-feature-values`):
    /// remembered so diagnostics can name it, then ignored.
    Ignored {
        name: String,
    },
}

/// Any node of a stylesheet.
#[derive(Clone, Debug)]
pub enum CssRule {
    Style(StyleRule),
    At(AtRule),
}

/// A parsed stylesheet.
#[derive(Clone, Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<CssRule>,
    pub origin: Origin,
    /// The sheet's own URL, resolved against by `@import` and `url()`.
    pub base_url: Option<String>,
}

impl Stylesheet {
    /// Parse a sheet. Never fails: bad parts are dropped, the rest survives.
    pub fn parse(src: &str) -> Stylesheet {
        // Comments are stripped first, exactly as the CSS tokenizer drops them:
        // a `;` inside `/* … */` must not end a declaration, and a comment must
        // not survive inside a value.
        let clean = strip_comments(src);
        Stylesheet {
            rules: SheetParser::new(&clean).rules(false),
            origin: Origin::Author,
            base_url: None,
        }
    }

    /// Parse with an origin and base URL attached.
    pub fn with_origin(src: &str, origin: Origin, base_url: Option<&str>) -> Stylesheet {
        let mut sheet = Stylesheet::parse(src);
        sheet.origin = origin;
        sheet.base_url = base_url.map(|s| s.to_string());
        sheet
    }

    /// Count of style rules — feeds `EngineStats`.
    pub fn style_rule_count(&self) -> usize {
        self.rules.iter().fold(0, |n, r| n + r.style_rule_count())
    }
}

impl CssRule {
    /// Rules in this subtree, including nested ones.
    pub fn style_rule_count(&self) -> usize {
        match self {
            CssRule::Style(_) => 1,
            CssRule::At(AtRule::Media { rules, .. })
            | CssRule::At(AtRule::Supports { rules, .. }) => {
                rules.iter().map(CssRule::style_rule_count).sum()
            }
            CssRule::At(_) => 0,
        }
    }

    /// Visit every style rule, with `true` when it sits inside a conditional
    /// group (which the cascade must then test).
    pub fn visit<F: FnMut(&StyleRule, bool)>(&self, nested: bool, f: &mut F) {
        match self {
            CssRule::Style(s) => f(s, nested),
            CssRule::At(AtRule::Media { rules, .. })
            | CssRule::At(AtRule::Supports { rules, .. }) => {
                for r in rules {
                    r.visit(true, f);
                }
            }
            CssRule::At(_) => {}
        }
    }
}

/// Parse a `style="…"` attribute or a `<style>` block's declarations.
pub fn parse_declarations(src: &str) -> Vec<Declaration> {
    declarations_in(&strip_comments(src))
}

// ---------------------------------------------------------------------------
// Scanner
// ---------------------------------------------------------------------------

struct SheetParser<'a> {
    s: &'a [u8],
    i: usize,
    src: &'a str,
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn is_ident_byte(c: u8) -> bool {
    c >= 0x80 || c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'\\')
}

impl<'a> SheetParser<'a> {
    fn new(src: &'a str) -> SheetParser<'a> {
        SheetParser {
            s: src.as_bytes(),
            i: 0,
            src,
        }
    }

    fn at_end(&self) -> bool {
        self.i >= self.s.len()
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }

    fn slice(&self, from: usize, to: usize) -> &'a str {
        &self.src[from..to]
    }

    /// Whitespace, comments, and the `<!--` / `-->` wrappers that show up in
    /// hand-written `<style>` blocks.
    fn trivia(&mut self) {
        loop {
            while self.i < self.s.len() && is_ws(self.s[self.i]) {
                self.i += 1;
            }
            if self.s.get(self.i) == Some(&b'/') && self.s.get(self.i + 1) == Some(&b'*') {
                self.i = find_comment_end(self.s, self.i + 2).unwrap_or(self.s.len());
                continue;
            }
            if self.starts_with(b"<!--") {
                self.i += 4;
                continue;
            }
            if self.starts_with(b"-->") {
                self.i += 3;
                continue;
            }
            return;
        }
    }

    fn starts_with(&self, pat: &[u8]) -> bool {
        self.s[self.i..].starts_with(pat)
    }

    /// Read a rule prelude: everything up to the next top-level `{`, `;` or `}`.
    /// The delimiter is left in place for the caller to decide what it means.
    fn prelude(&mut self) -> &'a str {
        let start = self.i;
        let mut depth = 0i32;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            match c {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b'"' | b'\'' => {
                    self.skip_string(c);
                    continue;
                }
                b'\\' => self.i += 1,
                b'/' if self.s.get(self.i + 1) == Some(&b'*') => {
                    self.i = find_comment_end(self.s, self.i + 2).unwrap_or(self.s.len());
                    continue;
                }
                b';' | b'{' | b'}' if depth <= 0 => break,
                _ => {}
            }
            self.i += 1;
        }
        self.slice(start, self.i).trim()
    }

    /// Consume a `{ … }` block and hand back its inner text.
    fn block(&mut self) -> Option<&'a str> {
        if self.peek() != Some(b'{') {
            return None;
        }
        let inner_start = self.i + 1;
        let mut depth = 0i32;
        while self.i < self.s.len() {
            let c = self.s[self.i];
            match c {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        let inner = self.slice(inner_start, self.i);
                        self.i += 1;
                        return Some(inner);
                    }
                }
                b'"' | b'\'' => {
                    self.skip_string(c);
                    continue;
                }
                b'\\' => self.i += 1,
                b'/' if self.s.get(self.i + 1) == Some(&b'*') => {
                    self.i = find_comment_end(self.s, self.i + 2).unwrap_or(self.s.len());
                    continue;
                }
                _ => {}
            }
            self.i += 1;
        }
        // Unterminated block: browsers treat the rest of the sheet as its content.
        Some(self.slice(inner_start, self.s.len()))
    }

    /// At a quote; consume through the closing one, honouring escapes.
    fn skip_string(&mut self, quote: u8) {
        self.i += 1;
        while self.i < self.s.len() {
            match self.s[self.i] {
                b'\\' => self.i += 1,
                b'\n' => return, // an unterminated string ends at the newline
                c if c == quote => {
                    self.i += 1;
                    return;
                }
                _ => {}
            }
            self.i += 1;
        }
    }

    fn ident(&mut self) -> &'a str {
        let start = self.i;
        while let Some(c) = self.peek() {
            if !is_ident_byte(c) {
                break;
            }
            self.i += 1;
            if c == b'\\' {
                self.i += 1;
            }
        }
        self.slice(start, self.i)
    }
}

fn find_comment_end(s: &[u8], from: usize) -> Option<usize> {
    s[from..]
        .windows(2)
        .position(|w| w == b"*/")
        .map(|p| from + p + 2)
}

/// Drop every comment, leaving a space (and the newlines) where it was, so that
/// line numbers survive and `/* ; */` cannot end a declaration.
fn strip_comments(src: &str) -> String {
    // A leading byte-order mark is not part of the sheet: browsers drop it before
    // tokenising, and as a character it would open the first selector with
    // something no selector can begin with.
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
                out.push(c);
                i += 1;
            }
            None if c == b'/' && b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    if b[i] == b'\n' {
                        out.push(b'\n');
                    }
                    i += 1;
                }
                i += 2;
                out.push(b' ');
            }
            None => {
                if c == b'"' || c == b'\'' {
                    quote = Some(c);
                }
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

impl<'a> SheetParser<'a> {
    /// Parse a list of rules. `nested` means we are inside a conditional group,
    /// where a `}` ends the list instead of being a stray token.
    fn rules(&mut self, nested: bool) -> Vec<CssRule> {
        let mut out = Vec::new();
        loop {
            self.trivia();
            if self.at_end() {
                break;
            }
            if self.peek() == Some(b'}') {
                self.i += 1;
                if nested {
                    break;
                }
                continue;
            }
            if self.peek() == Some(b'@') {
                if let Some(r) = self.at_rule() {
                    out.push(r);
                }
                continue;
            }
            if let Some(r) = self.style_rule() {
                out.push(r);
            }
        }
        out
    }

    fn style_rule(&mut self) -> Option<CssRule> {
        let prelude = self.prelude();
        let inner = match self.peek() {
            Some(b'{') => self.block()?,
            // `a;` or a stray `;` — no block, nothing to keep.
            _ => {
                if !self.at_end() {
                    self.i += 1;
                }
                return None;
            }
        };
        let selectors = Selector::parse_list(prelude);
        if selectors.is_empty() {
            return None;
        }
        Some(CssRule::Style(StyleRule {
            selectors,
            declarations: declarations_in(inner),
        }))
    }

    fn at_rule(&mut self) -> Option<CssRule> {
        self.i += 1; // '@'
        let name = self.ident().to_ascii_lowercase();
        let prelude = self.prelude().to_string();
        let block = if self.peek() == Some(b'{') {
            self.block()
        } else {
            if !self.at_end() {
                self.i += 1; // the ';' that ends `@import …;`
            }
            None
        };
        // Both helpers take `&str` with the sheet's lifetime, so `block` is
        // already free of the `&mut self` borrow by the time we call them.
        match name.as_str() {
            "media" | "layer" | "scope" => Some(CssRule::At(AtRule::Media {
                // `@layer`/`@scope` nesting is preserved; treating their content
                // as always active is the honest approximation for now.
                query: if name == "media" {
                    prelude
                } else {
                    String::new()
                },
                rules: match block {
                    Some(t) => SheetParser::new(t).rules(true),
                    None => Vec::new(),
                },
            })),
            "supports" => Some(CssRule::At(AtRule::Supports {
                condition: prelude,
                rules: match block {
                    Some(t) => SheetParser::new(t).rules(true),
                    None => Vec::new(),
                },
            })),
            "font-face" => Some(CssRule::At(AtRule::FontFace(match block {
                Some(t) => declarations_in(t),
                None => Vec::new(),
            }))),
            n if n == "keyframes" || n.ends_with("-keyframes") => {
                Some(CssRule::At(AtRule::Keyframes {
                    name: crate::values::unquote(prelude.trim()),
                    frames: match block {
                        Some(t) => keyframes(t),
                        None => Vec::new(),
                    },
                }))
            }
            "import" => {
                let (url, query) = import_parts(&prelude);
                Some(CssRule::At(AtRule::Import { url, query }))
            }
            _ => Some(CssRule::At(AtRule::Ignored { name })),
        }
    }
}

/// `@import url("a.css") print;` → `("a.css", "print")`.
fn import_parts(prelude: &str) -> (String, String) {
    let lower = prelude.to_ascii_lowercase();
    if let Some(at) = lower.find("url(") {
        let after = &prelude[at + 4..];
        let end = after.find(')').unwrap_or(after.len());
        return (
            crate::values::unquote(after[..end].trim()),
            after[end..]
                .trim()
                .trim_start_matches(')')
                .trim()
                .to_string(),
        );
    }
    for q in ['"', '\''] {
        if let Some(rest) = prelude.strip_prefix(q) {
            let end = rest.find(q).unwrap_or(rest.len());
            return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
        }
    }
    (String::new(), String::new())
}

/// The `{ from { … } 50% { … } }` body of `@keyframes`.
fn keyframes(inner: &str) -> Vec<Keyframe> {
    let mut p = SheetParser::new(inner);
    let mut out = Vec::new();
    loop {
        p.trivia();
        if p.at_end() {
            break;
        }
        if p.peek() == Some(b'}') {
            p.i += 1;
            continue;
        }
        let selectors = p.prelude().to_string();
        let body = match p.peek() {
            Some(b'{') => p.block(),
            _ => {
                if !p.at_end() {
                    p.i += 1;
                }
                continue;
            }
        };
        let Some(body) = body else { continue };
        let offsets: Vec<f32> = crate::values::split_top(&selectors, ',')
            .into_iter()
            .filter_map(keyframe_offset)
            .collect();
        if offsets.is_empty() {
            continue;
        }
        out.push(Keyframe {
            offsets,
            declarations: declarations_in(body),
        });
    }
    out
}

fn keyframe_offset(sel: &str) -> Option<f32> {
    if sel.eq_ignore_ascii_case("from") {
        return Some(0.0);
    }
    if sel.eq_ignore_ascii_case("to") {
        return Some(1.0);
    }
    let percent = sel.trim_end().ends_with('%');
    let n = crate::values::parse_float(sel.trim_end_matches('%').trim())?;
    Some(if percent { n / 100.0 } else { n }.clamp(0.0, 1.0))
}

// ---------------------------------------------------------------------------
// Declarations
// ---------------------------------------------------------------------------

fn declarations_in(inner: &str) -> Vec<Declaration> {
    crate::values::split_top(inner, ';')
        .into_iter()
        .filter_map(declaration)
        .collect()
}

/// One `name: value [!important]`, or `None` if it is not one.
fn declaration(text: &str) -> Option<Declaration> {
    let colon = first_top_level(text, b':')?;
    let raw_name = text[..colon].trim();
    if raw_name.is_empty() {
        return None;
    }
    // Custom property names are case-sensitive and their values are stored
    // verbatim, whitespace included, for `var()` to splice in later.
    let custom = raw_name.starts_with("--");
    let name = if custom {
        raw_name.to_string()
    } else {
        raw_name.to_ascii_lowercase()
    };
    let mut value = &text[colon + 1..];
    let mut important = false;
    if let Some(bang) = last_top_level(value, b'!') {
        if value[bang + 1..].trim().eq_ignore_ascii_case("important") {
            important = true;
            value = &value[..bang];
        }
    }
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    Some(Declaration {
        name,
        value: value.to_string(),
        important,
    })
}

/// Byte index of the first `needle` outside parentheses and quotes.
fn first_top_level(text: &str, needle: u8) -> Option<usize> {
    let b = text.as_bytes();
    let (mut depth, mut quote, mut escaped) = (0i32, None, false);
    for (i, &c) in b.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                b'\\' => escaped = true,
                b'"' | b'\'' => quote = Some(c),
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                c if c == needle && depth <= 0 => return Some(i),
                _ => {}
            },
        }
    }
    None
}

fn last_top_level(text: &str, needle: u8) -> Option<usize> {
    let b = text.as_bytes();
    let (mut depth, mut quote, mut escaped, mut found) = (0i32, None, false, None);
    for (i, &c) in b.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                b'\\' => escaped = true,
                b'"' | b'\'' => quote = Some(c),
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                c if c == needle && depth <= 0 => found = Some(i),
                _ => {}
            },
        }
    }
    found
}

// ---------------------------------------------------------------------------
// Media queries
// ---------------------------------------------------------------------------

/// The state a media query is tested against. The engine refreshes this on
/// resize, zoom and colour-scheme change, then restyles.
#[derive(Clone, Copy, Debug)]
pub struct MediaCtx {
    pub width: f32,
    pub height: f32,
    pub dppx: f32,
    pub dark: bool,
    pub reduced_motion: bool,
    pub fine_pointer: bool,
    pub hover_possible: bool,
}

impl Default for MediaCtx {
    fn default() -> MediaCtx {
        MediaCtx {
            width: 800.0,
            height: 600.0,
            dppx: 1.0,
            dark: false,
            reduced_motion: false,
            fine_pointer: true,
            hover_possible: true,
        }
    }
}

/// Does `@media <query>` apply? Commas are OR, `and` is AND, `not` negates.
/// An unparseable query does not apply, matching the spec's error handling.
pub fn media_matches(query: &str, ctx: &MediaCtx) -> bool {
    if query.trim().is_empty() {
        return true;
    }
    query.split(',').any(|q| one_query(q.trim(), ctx))
}

fn one_query(q: &str, ctx: &MediaCtx) -> bool {
    let mut rest = q.trim();
    let mut negate = false;
    loop {
        if let Some(r) = strip_kw(rest, "not") {
            negate = true;
            rest = r;
        } else if let Some(r) = strip_kw(rest, "only") {
            rest = r;
        } else {
            break;
        }
    }
    let applies = query_body(rest, ctx);
    applies != negate
}

/// The query with its `not`/`only` prefix removed: does the body describe us?
fn query_body(mut rest: &str, ctx: &MediaCtx) -> bool {
    if !rest.starts_with('(') {
        let (word, tail) = split_word(rest);
        if !word.is_empty() {
            if !(word.eq_ignore_ascii_case("all") || word.eq_ignore_ascii_case("screen")) {
                return false;
            }
            rest = tail;
        }
    }
    loop {
        rest = rest.trim();
        if rest.is_empty() {
            break;
        }
        if let Some(r) = strip_kw(rest, "and") {
            rest = r;
        }
        let (cond, tail) = read_condition(rest);
        let Some(cond) = cond else { return false };
        if !feature(cond, ctx) {
            return false;
        }
        rest = tail;
    }
    true
}

/// `not`/`only`/`and` followed by whitespace or `(`.
fn strip_kw<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = strip_prefix_ci(s, kw)?;
    match rest.as_bytes().first() {
        None => Some(""),
        Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'(') | Some(b'{') => Some(rest.trim_start()),
        _ => None,
    }
}

fn strip_prefix_ci<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    if s.len() >= kw.len() && s[..kw.len()].eq_ignore_ascii_case(kw) {
        Some(&s[kw.len()..])
    } else {
        None
    }
}

fn split_word(s: &str) -> (&str, &str) {
    match s.find(char::is_whitespace) {
        Some(at) => (&s[..at], s[at..].trim_start()),
        None => (s, ""),
    }
}

/// Read one media condition: a balanced `(...)` group, or a bare ident.
fn read_condition(s: &str) -> (Option<&str>, &str) {
    let b = s.as_bytes();
    if b.first() == Some(&b'(') {
        let mut depth = 0i32;
        let mut quote = None;
        for (i, &c) in b.iter().enumerate() {
            match quote {
                Some(q) => {
                    if c == q {
                        quote = None;
                    }
                }
                None => match c {
                    b'"' | b'\'' => quote = Some(c),
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            return (Some(&s[..=i]), &s[i + 1..]);
                        }
                    }
                    _ => {}
                },
            }
        }
        return (None, "");
    }
    let (word, rest) = split_word(s);
    if word.is_empty() {
        (None, "")
    } else {
        (Some(word), rest)
    }
}

fn feature(cond: &str, ctx: &MediaCtx) -> bool {
    let Some(inner) = cond
        .trim()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
    else {
        // A bare ident in feature position is a misplaced media type.
        return false;
    };
    let inner = inner.trim();
    if inner.is_empty() {
        return false;
    }
    // Grouped conditions: `((min-width: 100px) and (color))`.
    if inner.starts_with('(') {
        return media_matches(inner, ctx);
    }
    // Level-4 range syntax: `(width >= 1160px)`, `(width < 500px)`,
    // `(100px <= width <= 200px)`. The colon form below is the level-3 spelling
    // of the same comparison; a comparison operator in feature position is the
    // level-4 one, and pages written for current browsers use it throughout.
    if let Some(applies) = range_query(inner, ctx) {
        return applies;
    }
    let Some(at) = first_top_level(inner, b':') else {
        return bare_feature(inner, ctx);
    };
    let name = inner[..at].trim().to_ascii_lowercase();
    let want = inner[at + 1..].trim();
    if want.is_empty() {
        return false;
    }
    eval_feature(&name, want, ctx)
}

/// The four comparison operators a level-4 range is written with.
const RANGE_OPS: [&str; 4] = [">=", "<=", ">", "<"];

fn is_range_op(tok: &str) -> bool {
    RANGE_OPS.contains(&tok)
}

/// Put whitespace around range operators without touching quoted text. The
/// tokenizer below deliberately works on whitespace-delimited tokens; this is
/// the small amount of normalization needed for CSS's optional whitespace.
fn pad_range_operators(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut quote = None;
    let mut i = 0;
    while i < input.len() {
        let Some(ch) = input[i..].chars().next() else {
            break;
        };
        if let Some(delimiter) = quote {
            out.push(ch);
            i += ch.len_utf8();
            if ch == '\\' && i < input.len() {
                let Some(escaped) = input[i..].chars().next() else {
                    break;
                };
                out.push(escaped);
                i += escaped.len_utf8();
            } else if ch == delimiter {
                quote = None;
            }
            continue;
        }
        if matches!(ch, '"' | '\'') {
            quote = Some(ch);
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if matches!(ch, '>' | '<') {
            let len = if input[i + 1..].starts_with('=') {
                2
            } else {
                1
            };
            out.push(' ');
            out.push_str(&input[i..i + len]);
            out.push(' ');
            i += len;
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Media Queries Level 4 range syntax: `<feature> <op> <value>` and the two-sided
/// `<value> <op> <feature> <op> <value>`. `None` when the inside is not one, so
/// anything else — the colon form, a bare feature — keeps its own path.
fn range_query(inner: &str, ctx: &MediaCtx) -> Option<bool> {
    // CSS allows the comparison operators to touch either side of a range:
    // `(width>=62rem)` and `(100px<=width<=200px)` are valid alongside the
    // more readable spaced spelling. Pad the operators before tokenizing so
    // both forms take the same path.
    let padded = pad_range_operators(inner);
    let toks: Vec<&str> = padded.split_whitespace().collect();
    match toks.as_slice() {
        [name, op, value] if is_range_op(op) => {
            let have = feature_value(name, ctx)?;
            let want = px(value)?;
            Some(compare(op, have, want))
        }
        [lo, op, name, op2, value] if is_range_op(op) && is_range_op(op2) => {
            let low = px(lo)?;
            let have = feature_value(name, ctx)?;
            let high = px(value)?;
            // The left comparison reads value-first (`100px <= width`), the right
            // feature-first (`width <= 200px`).
            Some(compare(op, low, have) && compare(op2, have, high))
        }
        _ => None,
    }
}

fn compare(op: &str, have: f32, want: f32) -> bool {
    match op {
        ">=" => have >= want,
        "<=" => have <= want,
        ">" => have > want,
        _ => have < want,
    }
}

/// The value a bare feature name stands for inside a range. The `min-`/`max-`
/// spellings are level-3 names and belong to the colon form; a range writes the
/// feature bare.
fn feature_value(name: &str, ctx: &MediaCtx) -> Option<f32> {
    match name.to_ascii_lowercase().as_str() {
        "width" | "device-width" => Some(ctx.width),
        "height" | "device-height" => Some(ctx.height),
        _ => None,
    }
}

fn bare_feature(name: &str, ctx: &MediaCtx) -> bool {
    match name.to_ascii_lowercase().as_str() {
        "color" | "scripting" | "update" | "pointer" | "any-pointer" => true,
        "hover" | "any-hover" => ctx.hover_possible,
        "animation" | "transition" => !ctx.reduced_motion,
        "aspect-ratio" | "device-aspect-ratio" => true,
        // Everything else needs a value to mean anything.
        _ => false,
    }
}

/// Evaluate one `name: value` media feature. Unknown features are false, so a
/// query about a future feature simply does not apply.
fn eval_feature(name: &str, want: &str, ctx: &MediaCtx) -> bool {
    match name {
        "width" | "min-width" | "max-width" | "device-width" | "min-device-width"
        | "max-device-width" => cmp_len(name, ctx.width, want),
        "height" | "min-height" | "max-height" | "device-height" | "min-device-height"
        | "max-device-height" => cmp_len(name, ctx.height, want),
        "orientation" => want.eq_ignore_ascii_case(if ctx.width >= ctx.height {
            "landscape"
        } else {
            "portrait"
        }),
        "aspect-ratio" | "device-aspect-ratio" => cmp_ratio(name, ctx, want),
        "prefers-color-scheme" => {
            want.eq_ignore_ascii_case(if ctx.dark { "dark" } else { "light" })
        }
        "prefers-reduced-motion" => match want.to_ascii_lowercase().as_str() {
            "reduce" => ctx.reduced_motion,
            "no-preference" => !ctx.reduced_motion,
            _ => false,
        },
        "prefers-contrast" | "prefers-reduced-transparency" | "prefers-reduced-data" => {
            want.eq_ignore_ascii_case("no-preference")
        }
        "hover" | "any-hover" => {
            if want.eq_ignore_ascii_case("none") {
                !ctx.hover_possible
            } else {
                ctx.hover_possible
            }
        }
        "pointer" | "any-pointer" => {
            if want.eq_ignore_ascii_case("none") {
                false
            } else if want.eq_ignore_ascii_case("fine") {
                ctx.fine_pointer
            } else {
                want.eq_ignore_ascii_case("coarse") && !ctx.fine_pointer
            }
        }
        "color" => cmp_num(name, 8.0, want),
        "monochrome" | "grid" => cmp_num(name, 0.0, want),
        "scan" => want.eq_ignore_ascii_case("progressive"),
        "update" | "any-update" => want.eq_ignore_ascii_case("fast"),
        "scripting" => want.eq_ignore_ascii_case("yes"),
        "display-mode" => want.eq_ignore_ascii_case("browser"),
        "inverted-colors" | "forced-colors" => want.eq_ignore_ascii_case("none"),
        "dynamic-range" => want.eq_ignore_ascii_case("standard"),
        "color-gamut" => want.eq_ignore_ascii_case("srgb"),
        "overflow-block" => want.eq_ignore_ascii_case("scroll"),
        "overflow-inline" => want.eq_ignore_ascii_case("scrollable"),
        "resolution" | "min-resolution" | "max-resolution" => match dppx(want) {
            Some(v) => bounded(name, ctx.dppx, v),
            None => false,
        },
        "device-pixel-ratio"
        | "min-device-pixel-ratio"
        | "max-device-pixel-ratio"
        | "-webkit-device-pixel-ratio"
        | "-webkit-min-device-pixel-ratio"
        | "-webkit-max-device-pixel-ratio" => match values::parse_float(want) {
            Some(v) => bounded(name, ctx.dppx, v),
            None => false,
        },
        _ => false,
    }
}

/// `min-`/`max-` prefixes turn an equality into a range test.
fn bounded(name: &str, have: f32, want: f32) -> bool {
    if name.starts_with("min-") {
        have >= want
    } else if name.starts_with("max-") {
        have <= want
    } else {
        (have - want).abs() < 0.5
    }
}

fn cmp_len(name: &str, have: f32, want: &str) -> bool {
    match px(want) {
        Some(v) => bounded(name, have, v),
        None => false,
    }
}

fn cmp_num(name: &str, have: f32, want: &str) -> bool {
    match values::parse_float(want) {
        Some(v) => bounded(name, have, v),
        None => false,
    }
}

fn cmp_ratio(name: &str, ctx: &MediaCtx, want: &str) -> bool {
    let have = ctx.width / ctx.height.max(f32::EPSILON);
    let mut parts = want.split('/');
    let a = parts.next().and_then(values::parse_float);
    let b = match parts.next() {
        Some(p) => values::parse_float(p),
        None => Some(1.0),
    };
    match (a, b) {
        (Some(a), Some(b)) if b != 0.0 => bounded(name, have, a / b),
        _ => false,
    }
}

/// A media-query length in px; `em`/`rem` are the initial 16px.
fn px(s: &str) -> Option<f32> {
    let (n, unit) = values::split_number(s)?;
    match unit {
        "" | "px" => Some(n),
        "em" | "rem" => Some(n * 16.0),
        other => values::abs_px(n, other),
    }
}

fn dppx(s: &str) -> Option<f32> {
    let (n, unit) = values::split_number(s)?;
    Some(match unit {
        "" | "dppx" => n,
        "dpi" => n / 96.0,
        "dpcm" => n * 2.54 / 96.0,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// `@supports`
// ---------------------------------------------------------------------------

/// Evaluate an `@supports` condition. `decl_ok(name, value)` answers whether the
/// engine understands a declaration; that knowledge lives in [`crate::properties`].
pub fn supports(cond: &str, decl_ok: &dyn Fn(&str, &str) -> bool) -> bool {
    let c = cond.trim();
    if c.is_empty() {
        return false;
    }
    if let Some(rest) = strip_kw(c, "not") {
        return !supports(rest, decl_ok);
    }
    // `or` binds looser than `and`.
    if let Some((a, b)) = split_logic(c, "or") {
        return supports(a, decl_ok) || supports(b, decl_ok);
    }
    if let Some((a, b)) = split_logic(c, "and") {
        return supports(a, decl_ok) && supports(b, decl_ok);
    }
    let Some(inner) = c.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
        return false;
    };
    let inner = inner.trim();
    // `(not (display: grid))`, `((display: grid))` — recurse instead of
    // mistaking the wrapper for a declaration.
    if inner.starts_with('(') || strip_kw(inner, "not").is_some() {
        return supports(inner, decl_ok);
    }
    // `selector(.a > .b)` and `font-tech(…)` are not evaluated yet.
    let Some(at) = first_top_level(inner, b':') else {
        return false;
    };
    let name = inner[..at].trim().to_ascii_lowercase();
    let value = inner[at + 1..].trim();
    !name.is_empty() && !value.is_empty() && decl_ok(&name, value)
}

/// Split at the first depth-zero ` or ` / ` and `.
fn split_logic<'a>(s: &'a str, kw: &str) -> Option<(&'a str, &'a str)> {
    let b = s.as_bytes();
    let (mut depth, mut quote) = (0i32, None);
    for i in 0..b.len() {
        match quote {
            Some(q) => {
                if b[i] == q {
                    quote = None;
                }
            }
            None => match b[i] {
                b'"' | b'\'' => quote = Some(b[i]),
                b'(' => depth += 1,
                b')' => depth -= 1,
                b' ' if depth == 0 => {
                    if let Some(rest) = strip_prefix_ci(&s[i + 1..], kw) {
                        if rest
                            .as_bytes()
                            .first()
                            .is_none_or(|c| c.is_ascii_whitespace())
                        {
                            return Some((s[..i].trim(), rest.trim_start()));
                        }
                    }
                }
                _ => {}
            },
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style_of(rules: &[CssRule]) -> StyleRule {
        for r in rules {
            if let CssRule::Style(s) = r {
                return s.clone();
            }
        }
        panic!("no style rule in {rules:?}");
    }

    #[test]
    fn a_leading_byte_order_mark_is_not_part_of_the_sheet() {
        // Real stylesheets arrive with a BOM in front — Windows editors and some
        // CDNs save one — and it must not become the first character of the first
        // selector.
        let s = Stylesheet::parse("\u{feff}p { color: red }");
        assert_eq!(s.rules.len(), 1);
        let r = style_of(&s.rules);
        assert_eq!(r.declarations.len(), 1);
        assert_eq!(r.declarations[0].name, "color");
        // Only the very first mark is dropped; a second one is an ordinary
        // character, and the selector it mars is dropped with the rest of the
        // rule — the sheet survives.
        let s = Stylesheet::parse("\u{feff}\u{feff}p { color: red }");
        assert!(s.rules.is_empty());
    }

    #[test]
    fn rules_declarations_and_important() {
        let s =
            Stylesheet::parse("/* lead */ a, b > c { color: red; ; margin: 0 auto !IMPORTANT }");
        assert_eq!(s.rules.len(), 1);
        let r = style_of(&s.rules);
        assert_eq!(r.selectors.len(), 2);
        assert_eq!(r.declarations.len(), 2);
        assert_eq!(
            (
                r.declarations[0].name.as_str(),
                r.declarations[0].value.as_str()
            ),
            ("color", "red")
        );
        assert!(!r.declarations[0].important);
        assert!(
            r.declarations[1].important,
            "`!important` is peeled off the value"
        );
        assert_eq!(r.declarations[1].value, "0 auto");
    }

    #[test]
    fn a_bad_part_only_costs_itself() {
        // Empty value drops one declaration, an invalid selector drops one rule,
        // and an unterminated block still yields what it can.
        let s =
            Stylesheet::parse("a { color:; font-size: 12px } b > { color: red } c { color: blue");
        assert_eq!(
            s.rules.len(),
            2,
            "the rule with the bad selector list is gone"
        );
        let first = style_of(&s.rules);
        assert_eq!(first.declarations.len(), 1);
        assert_eq!(first.declarations[0].name, "font-size");
        let CssRule::Style(last) = &s.rules[1] else {
            panic!("expected a style rule")
        };
        assert_eq!(last.selectors[0].parts.len(), 1);
    }

    #[test]
    fn strings_comments_and_wrappers() {
        let s = Stylesheet::parse(
            "<!-- a { content: \"} not a close\"; background: url(\"a}.png\") /* x */ }\n-->\nb { color: red }",
        );
        assert_eq!(s.rules.len(), 2);
        let r = style_of(&s.rules);
        assert_eq!(r.declarations[0].value, "\"} not a close\"");
        assert_eq!(r.declarations[1].value, "url(\"a}.png\")");
    }

    #[test]
    fn custom_properties_keep_case_and_content() {
        let s = Stylesheet::parse(":root { --Main-Color:  #FFF  ; --gone: ; color: RED }");
        let r = style_of(&s.rules);
        assert_eq!(r.declarations.len(), 2, "an empty custom value is dropped");
        assert_eq!(
            r.declarations[0].name, "--Main-Color",
            "custom names are case-sensitive"
        );
        assert!(r.declarations[0].is_custom());
        assert_eq!(r.declarations[0].value, "#FFF");
        assert_eq!(
            r.declarations[1].name, "color",
            "property names are lowercased"
        );
    }

    #[test]
    fn inline_style_lists_declarations() {
        let d = parse_declarations("color: red !important; ;font-size:12px");
        assert_eq!(d.len(), 2);
        assert!(d[0].important);
        assert_eq!(d[1].value, "12px");
    }

    #[test]
    fn media_queries() {
        let small = MediaCtx {
            width: 400.0,
            ..MediaCtx::default()
        };
        let big = MediaCtx {
            width: 1000.0,
            height: 500.0,
            dppx: 2.0,
            ..MediaCtx::default()
        };
        assert!(media_matches("", &small));
        assert!(media_matches("all", &small));
        assert!(!media_matches("print", &small));
        assert!(media_matches("not print", &small));
        assert!(!media_matches("screen and (min-width: 600px)", &small));
        assert!(media_matches("screen and (min-width: 600px), print", &big));
        assert!(
            media_matches("(min-width: 20em)", &big),
            "em is 16px in a media query"
        );
        assert!(!media_matches("(max-width: 20em)", &big));
        assert!(media_matches(
            "(min-width: 100px) and (max-width: 2000px)",
            &big
        ));
        assert!(media_matches(
            "((min-width: 100px) and (orientation: landscape))",
            &big
        ));
        assert!(media_matches("(orientation: landscape)", &big));
        assert!(media_matches("(min-resolution: 2dppx)", &big));
        assert!(!media_matches("(prefers-color-scheme: dark)", &big));
        assert!(media_matches(
            "(prefers-color-scheme: dark)",
            &MediaCtx {
                dark: true,
                ..MediaCtx::default()
            }
        ));
        assert!(
            !media_matches("(some-future-feature: 1)", &big),
            "unknown features do not apply"
        );
        assert!(
            !media_matches("garbage (", &big),
            "an unbalanced query does not apply"
        );
    }

    #[test]
    fn range_syntax_media_queries() {
        let mid = MediaCtx {
            width: 1280.0,
            height: 800.0,
            ..MediaCtx::default()
        };
        // One-sided ranges, the spelling current browsers use throughout.
        assert!(media_matches("(width >= 1160px)", &mid));
        assert!(media_matches("(width >= 1280px)", &mid));
        assert!(!media_matches("(width > 1280px)", &mid));
        assert!(!media_matches("(width >= 1540px)", &mid));
        assert!(media_matches("(width < 1540px)", &mid));
        assert!(!media_matches("(width <= 1000px)", &mid));
        assert!(media_matches("(height >= 800px)", &mid));
        assert!(!media_matches("(height > 800px)", &mid));
        // NU.nl and other current sheets often omit the optional whitespace.
        assert!(media_matches("(width>=1160px)", &mid));
        assert!(!media_matches("(width>1280px)", &mid));
        assert!(media_matches("only screen and (width>=992px)", &mid));
        assert!(media_matches("screen and (width>=62rem)", &mid));
        // Two-sided ranges.
        let narrow = MediaCtx {
            width: 150.0,
            ..MediaCtx::default()
        };
        let wide = MediaCtx {
            width: 250.0,
            ..MediaCtx::default()
        };
        assert!(media_matches("(100px <= width <= 200px)", &narrow));
        assert!(!media_matches("(100px <= width <= 200px)", &wide));
        assert!(media_matches("(100px<=width<=200px)", &narrow));
        assert!(!media_matches("(100px<=width<=200px)", &wide));
        assert!(media_matches("(100px <=width<= 200px)", &narrow));
        // Ranges compose with the rest of a query, and group like the colon form.
        assert!(media_matches(
            "(width >= 1000px) and (width < 1500px)",
            &mid
        ));
        assert!(media_matches("((width >= 1160px))", &mid));
        // The level-3 spelling of the same comparison still answers.
        assert!(media_matches("(min-width: 1160px)", &mid));
        assert!(!media_matches("(min-width: 1540px)", &mid));
        // A range over a feature this engine has no value for does not apply.
        assert!(!media_matches("(aspect-ratio >= 1/1)", &mid));
    }

    #[test]
    fn at_rules_are_kept_or_dropped_without_breaking_the_sheet() {
        let s = Stylesheet::parse(
            "@import url(a.css) screen; @charset \"utf-8\";\
             @font-face { font-family: X; src: url(x.woff2) }\
             @keyframes spin { from { transform: rotate(0deg) } 50%, 75% { opacity: .5 } to { transform: rotate(360deg) } }\
             @media (min-width: 10px) { @media (max-width: 2000px) { a { color: red } } }\
             @unknown-blob { b { color: red } } c { color: blue }",
        );
        assert_eq!(s.rules.len(), 7);
        let CssRule::At(AtRule::Import { url, query }) = &s.rules[0] else {
            panic!("expected @import")
        };
        assert_eq!((url.as_str(), query.as_str()), ("a.css", "screen"));
        assert!(matches!(&s.rules[1], CssRule::At(AtRule::Ignored { name }) if name == "charset"));
        let CssRule::At(AtRule::FontFace(decls)) = &s.rules[2] else {
            panic!("expected @font-face")
        };
        assert_eq!(decls.len(), 2);
        let CssRule::At(AtRule::Keyframes { name, frames }) = &s.rules[3] else {
            panic!("expected @keyframes")
        };
        assert_eq!(name, "spin");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1].offsets, vec![0.5, 0.75]);
        assert_eq!(frames[2].declarations[0].name, "transform");
        let CssRule::At(AtRule::Media { query, rules }) = &s.rules[4] else {
            panic!("expected @media")
        };
        assert_eq!(query, "(min-width: 10px)");
        assert_eq!(rules.len(), 1, "conditional groups nest");
        assert_eq!(s.style_rule_count(), 2, "one nested rule plus `c`");
        assert!(
            matches!(&s.rules[5], CssRule::At(AtRule::Ignored { name }) if name == "unknown-blob")
        );
        assert_eq!(
            style_of(&s.rules[6..]).declarations[0].value,
            "blue",
            "the sheet keeps parsing"
        );
    }

    #[test]
    fn supports_conditions_ask_the_engine() {
        let s = Stylesheet::parse(
            "@supports (display: grid) and (not (display: inline-grid)) { a { color: red } }",
        );
        let CssRule::At(AtRule::Supports { condition, rules }) = &s.rules[0] else {
            panic!("expected @supports");
        };
        assert_eq!(rules.len(), 1);
        let only_grid = |n: &str, v: &str| n == "display" && v == "grid";
        assert!(supports(condition, &only_grid));
        assert!(!supports(condition, &|_: &str, _: &str| false));
        assert!(supports("(color: red) or (nonsense: 1)", &|_, _| true));
        assert!(
            !supports("selector(.a > .b)", &|_, _| true),
            "not evaluated yet"
        );
    }
}
